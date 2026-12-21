//! Approved-design traceability & visual/structural deviation detection
//! (OT-34.01).
//!
//! Links an artifact's **approved** version (`approved_version_id`) to a
//! deterministic structural & visual baseline across responsive viewports
//! (e.g., phone and desktop widths), then compares implementation fixtures /
//! renders against that baseline to flag material deviations (missing actions,
//! token drift, layout/dimension shifts, visual hash drift) while explicitly
//! ignoring approved dynamic content (such as live user names, timestamps, or
//! dynamic feed slots) with an auditable trail.
//!
//! Pure comparator + HTML/`otto-site` extractors live here alongside the REST
//! sub-router merged into [`crate::http::router`]:
//!   - `POST /design/artifacts/{id}/trace/baseline` (ws editor)
//!   - `GET  /design/artifacts/{id}/trace`          (ws viewer)
//!   - `POST /design/artifacts/{id}/trace/compare`  (ws editor)

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::{DateTime, Utc};
use otto_core::auth::AuthUser;
use otto_core::domain::WorkspaceRole;
use otto_core::{Error, Id};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::http::DesignCtx;
use crate::service::{bound_json, merge_meta, MAX_META_BYTES};
use crate::store::NewSignal;

/// Keep at most this many recent trace reports in `artifact.meta["design_trace"]`.
const MAX_STORED_REPORTS: usize = 8;

fn default_true() -> bool {
    true
}

// ---------------------------------------------------------------------------
// Domain types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ElementBounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackedElement {
    /// Stable semantic identifier (`id`, `data-testid`, or node key).
    pub id: String,
    /// Element kind: `action` | `button` | `submit` | `cta` | `link` | `input` | `heading` | `region` | `text`.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounds: Option<ElementBounds>,
    /// Bound brand/design tokens on this element (e.g. `color.primary` -> `#5B3DF5`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tokens: BTreeMap<String, String>,
    /// Marked directly in the design as approved dynamic content.
    #[serde(default)]
    pub dynamic_approved: bool,
    /// Whether the element is visible at this viewport.
    #[serde(default = "default_true")]
    pub visible: bool,
}

impl TrackedElement {
    /// Whether this element represents an interactive user action whose removal
    /// is always a material critical deviation.
    pub fn is_action(&self) -> bool {
        let kind = self.kind.to_ascii_lowercase();
        if matches!(kind.as_str(), "action" | "button" | "submit" | "cta") {
            return true;
        }
        self.role.as_deref().is_some_and(|r| {
            matches!(
                r.to_ascii_lowercase().as_str(),
                "button" | "menuitem" | "submit" | "action"
            )
        })
    }
}

/// Explicit rule approving dynamic content that may vary between renders
/// without being flagged as a design deviation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DynamicRegionRule {
    /// Exact element id to exempt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_id: Option<String>,
    /// Prefix match on element id (e.g. `feed-item-`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id_prefix: Option<String>,
    /// Match by ARIA/semantic role (e.g. `status`, `timer`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default = "default_true")]
    pub ignore_text: bool,
    #[serde(default)]
    pub ignore_bounds: bool,
    #[serde(default = "default_true")]
    pub ignore_visual_hash: bool,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_by: Option<String>,
}

impl DynamicRegionRule {
    pub fn matches(&self, el: &TrackedElement) -> bool {
        let id_ok = self
            .target_id
            .as_deref()
            .is_some_and(|target| target == el.id);
        let prefix_ok = self
            .id_prefix
            .as_deref()
            .is_some_and(|pfx| !pfx.is_empty() && el.id.starts_with(pfx));
        let role_ok = self.role.as_deref().is_some_and(|role| {
            el.role
                .as_deref()
                .is_some_and(|er| er.eq_ignore_ascii_case(role))
        });
        id_ok || prefix_ok || role_ok
    }
}

/// Captured structural & visual snapshot at a single viewport width/height.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ViewportSnapshot {
    /// Viewport name, e.g. `phone`, `tablet`, `desktop`.
    pub name: String,
    pub width: u32,
    pub height: u32,
    /// Optional perceptual or SHA-256 visual render hash.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visual_hash: Option<String>,
    /// Optional visual hash computed after masking out approved dynamic regions.
    /// When present on both baseline and implementation snapshots, any mismatch
    /// indicates static visual drift outside approved dynamic slots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub masked_visual_hash: Option<String>,
    /// Viewport-level resolved design tokens.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tokens: BTreeMap<String, String>,
    #[serde(default)]
    pub elements: Vec<TrackedElement>,
}

/// Deterministic baseline fingerprint anchored to an approved artifact version.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignBaseline {
    pub artifact_id: Id,
    pub approved_version_id: Id,
    pub approved_seq: i64,
    pub content_sha256: String,
    /// Deterministic SHA-256 over the normalized static structure, actions, and tokens.
    pub baseline_sha256: String,
    pub captured_at: DateTime<Utc>,
    pub viewports: Vec<ViewportSnapshot>,
    #[serde(default)]
    pub dynamic_rules: Vec<DynamicRegionRule>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviationPolicy {
    pub position_tolerance_px: f64,
    pub dimension_tolerance_px: f64,
    pub dimension_tolerance_pct: f64,
    pub require_all_actions: bool,
    pub flag_visual_hash_drift: bool,
}

impl Default for DeviationPolicy {
    fn default() -> Self {
        Self {
            position_tolerance_px: 4.0,
            dimension_tolerance_px: 4.0,
            dimension_tolerance_pct: 0.05,
            require_all_actions: true,
            flag_visual_hash_drift: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviationSeverity {
    Critical,
    Major,
    Minor,
    Info,
}

impl DeviationSeverity {
    pub fn is_material(self) -> bool {
        matches!(self, DeviationSeverity::Critical | DeviationSeverity::Major)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviationKind {
    MissingAction,
    MissingViewport,
    MissingElement,
    TokenDrift,
    LayoutShift,
    DimensionDrift,
    VisualHashDrift,
    LabelDrift,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Deviation {
    pub viewport: String,
    pub kind: DeviationKind,
    pub severity: DeviationSeverity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub element_id: Option<String>,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual: Option<String>,
}

/// Audit record for a difference that was intentionally ignored because it
/// belongs to an approved dynamic content slot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IgnoredDynamicChange {
    pub viewport: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub element_id: Option<String>,
    pub aspect: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewportDeviationSummary {
    pub viewport: String,
    pub width: u32,
    pub height: u32,
    pub passed: bool,
    pub material_deviations: usize,
    pub missing_actions: usize,
    pub ignored_dynamic_changes: usize,
}

/// Implementation trace input submitted for comparison against an approved baseline.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImplementationTrace {
    /// Reference identifying the implementation under test (e.g. PR URL, commit SHA, artifact id).
    pub implementation_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub implementation_artifact_id: Option<Id>,
    pub viewports: Vec<ViewportSnapshot>,
}

/// Full deviation comparison report linking approved baseline to implementation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviationReport {
    pub artifact_id: Id,
    pub approved_version_id: Id,
    pub approved_seq: i64,
    pub baseline_sha256: String,
    pub implementation_ref: String,
    pub compared_at: DateTime<Utc>,
    pub has_material_deviations: bool,
    /// `pass` | `deviations_detected`.
    pub status: String,
    pub viewport_results: Vec<ViewportDeviationSummary>,
    pub deviations: Vec<Deviation>,
    pub ignored_dynamic: Vec<IgnoredDynamicChange>,
}

/// Compact summary persisted inside `artifact.meta["design_trace"]`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DesignTraceState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<DesignBaseline>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_report: Option<DeviationReport>,
    #[serde(default)]
    pub reports: Vec<DeviationReport>,
}

// ---------------------------------------------------------------------------
// Requests
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
pub struct CaptureBaselineReq {
    /// Explicit responsive snapshots (e.g. phone 390x844 + desktop 1440x900).
    /// When omitted, extracted deterministically from the approved artifact content.
    #[serde(default)]
    pub viewports: Vec<ViewportSnapshot>,
    #[serde(default)]
    pub dynamic_rules: Vec<DynamicRegionRule>,
}

#[derive(Debug, Deserialize)]
pub struct CompareTraceReq {
    pub implementation_ref: String,
    #[serde(default)]
    pub implementation_artifact_id: Option<Id>,
    pub viewports: Vec<ViewportSnapshot>,
    #[serde(default)]
    pub policy: Option<DeviationPolicy>,
    /// Additional approved dynamic rules scoped to this comparison.
    #[serde(default)]
    pub extra_dynamic_rules: Vec<DynamicRegionRule>,
}

// ---------------------------------------------------------------------------
// Deterministic fingerprinting & extractors
// ---------------------------------------------------------------------------

fn round2(v: f64) -> i64 {
    (v * 100.0).round() as i64
}

fn matching_dynamic_rule<'a>(
    el: &TrackedElement,
    rules: &'a [DynamicRegionRule],
) -> Option<&'a DynamicRegionRule> {
    rules.iter().find(|r| r.matches(el))
}

fn is_text_dynamic(el: &TrackedElement, rules: &[DynamicRegionRule]) -> Option<String> {
    if el.dynamic_approved {
        return Some("element marked approved dynamic".into());
    }
    matching_dynamic_rule(el, rules)
        .filter(|r| r.ignore_text)
        .map(|r| r.reason.clone())
}

fn is_bounds_dynamic(el: &TrackedElement, rules: &[DynamicRegionRule]) -> Option<String> {
    matching_dynamic_rule(el, rules)
        .filter(|r| r.ignore_bounds)
        .map(|r| r.reason.clone())
}

fn viewport_allows_dynamic_visual_variance(
    vp: &ViewportSnapshot,
    rules: &[DynamicRegionRule],
) -> Option<String> {
    for el in &vp.elements {
        if el.dynamic_approved {
            return Some(format!(
                "approved dynamic content in '{}' permits visual hash variance",
                el.id
            ));
        }
        if let Some(r) = matching_dynamic_rule(el, rules).filter(|r| r.ignore_visual_hash) {
            return Some(r.reason.clone());
        }
    }
    None
}

/// Compute a deterministic SHA-256 baseline fingerprint over static structure,
/// interactive actions, viewport sizes, and design tokens — intentionally
/// excluding text inside approved dynamic regions so dynamic data never
/// destabilizes the baseline hash.
pub fn compute_baseline_fingerprint(
    viewports: &[ViewportSnapshot],
    dynamic_rules: &[DynamicRegionRule],
) -> String {
    let mut normalized_vps: Vec<Value> = viewports
        .iter()
        .map(|vp| {
            let mut els: Vec<Value> = vp
                .elements
                .iter()
                .map(|el| {
                    let dyn_text = is_text_dynamic(el, dynamic_rules).is_some();
                    let bounds = el.bounds.as_ref().map(|b| {
                        json!([round2(b.x), round2(b.y), round2(b.width), round2(b.height)])
                    });
                    json!({
                        "id": el.id,
                        "kind": el.kind,
                        "role": el.role,
                        "visible": el.visible,
                        "dynamic_approved": el.dynamic_approved || dyn_text,
                        "label": if dyn_text { Value::Null } else { json!(el.label) },
                        "bounds": bounds,
                        "tokens": el.tokens,
                    })
                })
                .collect();
            els.sort_by(|a, b| {
                a["id"]
                    .as_str()
                    .unwrap_or("")
                    .cmp(b["id"].as_str().unwrap_or(""))
            });
            json!({
                "name": vp.name,
                "width": vp.width,
                "height": vp.height,
                "tokens": vp.tokens,
                "elements": els,
            })
        })
        .collect();
    normalized_vps.sort_by(|a, b| {
        a["name"]
            .as_str()
            .unwrap_or("")
            .cmp(b["name"].as_str().unwrap_or(""))
    });
    let canonical = serde_json::to_vec(&normalized_vps).unwrap_or_default();
    let digest = Sha256::digest(&canonical);
    hex::encode(digest)
}

/// Build an approved-design baseline object.
pub fn build_baseline(
    artifact_id: Id,
    approved_version_id: Id,
    approved_seq: i64,
    content_sha256: String,
    viewports: Vec<ViewportSnapshot>,
    dynamic_rules: Vec<DynamicRegionRule>,
) -> DesignBaseline {
    let baseline_sha256 = compute_baseline_fingerprint(&viewports, &dynamic_rules);
    DesignBaseline {
        artifact_id,
        approved_version_id,
        approved_seq,
        content_sha256,
        baseline_sha256,
        captured_at: Utc::now(),
        viewports,
        dynamic_rules,
    }
}

/// Extract a deterministic [`ViewportSnapshot`] from an HTML artifact string.
/// Recognizes `id="..."`, `data-testid="..."`, `data-otto-dynamic="approved|true"`,
/// `<button>`, `role="button"`, and `var(--brand-...)` token references.
pub fn snapshot_from_html(
    name: &str,
    width: u32,
    height: u32,
    html: &str,
    visual_hash: Option<String>,
) -> ViewportSnapshot {
    let mut elements = Vec::new();
    let mut tokens = BTreeMap::new();

    // Collect viewport-level CSS brand tokens `var(--brand-group-name)`.
    let mut scan = 0usize;
    while let Some(pos) = html[scan..].find("--brand-") {
        let start = scan + pos + "--brand-".len();
        let rest = &html[start..];
        let len = rest
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_')
            .count();
        if len > 0 {
            let raw = &rest[..len];
            if let Some((g, n)) = raw.split_once('-') {
                tokens.insert(format!("{g}.{n}"), format!("var(--brand-{raw})"));
            }
        }
        scan = start + len;
    }

    // Parse opening tags to identify tracked controls and dynamic regions.
    let mut idx = 0usize;
    let mut auto_seq = 0usize;
    while let Some(open) = html[idx..].find('<') {
        let tag_start = idx + open;
        let Some(close_rel) = html[tag_start..].find('>') else {
            break;
        };
        let tag_end = tag_start + close_rel;
        let raw_tag = html[tag_start + 1..tag_end].trim();
        idx = tag_end + 1;
        if raw_tag.is_empty() || raw_tag.starts_with('/') || raw_tag.starts_with('!') {
            continue;
        }
        let tag_name = raw_tag
            .split(|c: char| c.is_ascii_whitespace() || c == '/')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if !matches!(
            tag_name.as_str(),
            "button" | "a" | "input" | "section" | "div" | "span" | "h1" | "h2" | "header" | "main"
        ) {
            continue;
        }
        let testid = extract_attr(raw_tag, "data-testid");
        let elem_id = extract_attr(raw_tag, "id");
        let role = extract_attr(raw_tag, "role");
        let dyn_attr = extract_attr(raw_tag, "data-otto-dynamic");
        let dynamic_approved = dyn_attr
            .as_deref()
            .is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "true" | "approved" | "1"));
        let is_btn = tag_name == "button"
            || role
                .as_deref()
                .is_some_and(|r| r.eq_ignore_ascii_case("button"));

        if testid.is_none() && elem_id.is_none() && !is_btn && !dynamic_approved {
            continue;
        }
        auto_seq += 1;
        let id = testid
            .or(elem_id)
            .unwrap_or_else(|| format!("{tag_name}-{auto_seq}"));
        let close_marker = format!("</{tag_name}>");
        let label = html[idx..]
            .find(&close_marker)
            .map(|end_rel| strip_tags(&html[idx..idx + end_rel]).trim().to_string())
            .filter(|s| !s.is_empty());

        let kind = if is_btn {
            "action".to_string()
        } else if tag_name == "a" {
            "link".to_string()
        } else if tag_name == "input" {
            "input".to_string()
        } else if tag_name == "h1" || tag_name == "h2" {
            "heading".to_string()
        } else {
            "region".to_string()
        };

        elements.push(TrackedElement {
            id,
            kind,
            label,
            role,
            bounds: None,
            tokens: BTreeMap::new(),
            dynamic_approved,
            visible: !raw_tag.contains("hidden"),
        });
    }

    ViewportSnapshot {
        name: name.to_string(),
        width,
        height,
        visual_hash,
        masked_visual_hash: None,
        tokens,
        elements,
    }
}

/// Extract a deterministic [`ViewportSnapshot`] from an `otto-site` JSON document.
pub fn snapshot_from_site_json(
    name: &str,
    width: u32,
    height: u32,
    doc: &Value,
    visual_hash: Option<String>,
) -> ViewportSnapshot {
    let mut elements = Vec::new();
    let mut tokens = BTreeMap::new();

    if let Some(pages) = doc.get("pages").and_then(Value::as_array) {
        for page in pages {
            let page_id = page.get("id").and_then(Value::as_str).unwrap_or("page");
            if let Some(sections) = page.get("sections").and_then(Value::as_array) {
                for sec in sections {
                    let sec_id = sec.get("id").and_then(Value::as_str).unwrap_or("section");
                    let full_id = format!("{page_id}.{sec_id}");
                    let props = sec.get("props").and_then(Value::as_object);
                    let dynamic_approved = sec
                        .get("approved_dynamic")
                        .or_else(|| sec.get("dynamic"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let mut el_tokens = BTreeMap::new();
                    if let Some(p) = props {
                        for (k, v) in p {
                            if let Some(s) = v.as_str().and_then(|s| s.strip_prefix("token:")) {
                                el_tokens.insert(k.clone(), s.to_string());
                                tokens.insert(s.to_string(), format!("token:{s}"));
                            }
                        }
                        if let Some(cta) = p
                            .get("cta")
                            .or_else(|| p.get("primaryAction"))
                            .and_then(Value::as_str)
                        {
                            elements.push(TrackedElement {
                                id: format!("{full_id}.cta"),
                                kind: "action".into(),
                                label: Some(cta.to_string()),
                                role: Some("button".into()),
                                bounds: None,
                                tokens: el_tokens.clone(),
                                dynamic_approved: false,
                                visible: true,
                            });
                        }
                    }
                    elements.push(TrackedElement {
                        id: full_id,
                        kind: "region".into(),
                        label: props
                            .and_then(|p| p.get("title").or_else(|| p.get("heading")))
                            .and_then(Value::as_str)
                            .map(str::to_string),
                        role: sec.get("kind").and_then(Value::as_str).map(str::to_string),
                        bounds: None,
                        tokens: el_tokens,
                        dynamic_approved,
                        visible: true,
                    });
                }
            }
        }
    }

    ViewportSnapshot {
        name: name.to_string(),
        width,
        height,
        visual_hash,
        masked_visual_hash: None,
        tokens,
        elements,
    }
}

fn extract_attr(tag: &str, name: &str) -> Option<String> {
    let needle = format!("{name}=");
    let pos = tag.find(&needle)?;
    let rest = &tag[pos + needle.len()..];
    let quote = rest.chars().next()?;
    if quote == '"' || quote == '\'' {
        let inner = &rest[1..];
        let end = inner.find(quote)?;
        Some(inner[..end].to_string())
    } else {
        let end = rest
            .find(|c: char| c.is_ascii_whitespace() || c == '/')
            .unwrap_or(rest.len());
        Some(rest[..end].to_string())
    }
}

fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut inside = false;
    for ch in s.chars() {
        match ch {
            '<' => inside = true,
            '>' => inside = false,
            _ if !inside => out.push(ch),
            _ => {}
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Core deviation comparator
// ---------------------------------------------------------------------------

fn compare_viewport_properties(
    base_vp: &ViewportSnapshot,
    impl_vp: &ViewportSnapshot,
    policy: &DeviationPolicy,
    deviations: &mut Vec<Deviation>,
) {
    // 1. Viewport dimensions check.
    let dw = (f64::from(impl_vp.width) - f64::from(base_vp.width)).abs();
    let dh = (f64::from(impl_vp.height) - f64::from(base_vp.height)).abs();
    if dw > policy.dimension_tolerance_px || dh > policy.dimension_tolerance_px {
        deviations.push(Deviation {
            viewport: base_vp.name.clone(),
            kind: DeviationKind::DimensionDrift,
            severity: DeviationSeverity::Major,
            element_id: None,
            message: format!(
                "viewport '{}' dimensions drifted from {}x{} to {}x{}",
                base_vp.name, base_vp.width, base_vp.height, impl_vp.width, impl_vp.height
            ),
            expected: Some(format!("{}x{}", base_vp.width, base_vp.height)),
            actual: Some(format!("{}x{}", impl_vp.width, impl_vp.height)),
        });
    }

    // 2. Viewport-level design token bindings.
    for (tok, expected_val) in &base_vp.tokens {
        match impl_vp.tokens.get(tok) {
            Some(actual_val) if actual_val == expected_val => {}
            actual => deviations.push(Deviation {
                viewport: base_vp.name.clone(),
                kind: DeviationKind::TokenDrift,
                severity: DeviationSeverity::Major,
                element_id: None,
                message: format!("token '{tok}' drifted at viewport '{}'", base_vp.name),
                expected: Some(expected_val.clone()),
                actual: actual.cloned(),
            }),
        }
    }
}

/// Compare an [`ImplementationTrace`] against an approved [`DesignBaseline`].
///
/// Checks every viewport (e.g., phone + desktop), flagging:
/// - missing/hidden interactive actions (`MissingAction`, `Critical`),
/// - missing viewports or static elements (`MissingViewport` / `MissingElement`, `Major`),
/// - token drift (`TokenDrift`, `Major`),
/// - layout shifts and dimension drift beyond policy tolerances,
/// - visual hash drift (while ignoring variance explained solely by approved dynamic content).
pub fn compare_implementation(
    baseline: &DesignBaseline,
    trace: &ImplementationTrace,
    policy: &DeviationPolicy,
    extra_rules: &[DynamicRegionRule],
) -> DeviationReport {
    let mut rules = baseline.dynamic_rules.clone();
    rules.extend_from_slice(extra_rules);

    let impl_by_vp: HashMap<&str, &ViewportSnapshot> = trace
        .viewports
        .iter()
        .map(|vp| (vp.name.as_str(), vp))
        .collect();

    let mut deviations = Vec::new();
    let mut ignored_dynamic = Vec::new();
    let mut viewport_results = Vec::with_capacity(baseline.viewports.len());

    for base_vp in &baseline.viewports {
        let vp_dev_start = deviations.len();
        let vp_ign_start = ignored_dynamic.len();

        let Some(impl_vp) = impl_by_vp.get(base_vp.name.as_str()).copied() else {
            deviations.push(Deviation {
                viewport: base_vp.name.clone(),
                kind: DeviationKind::MissingViewport,
                severity: DeviationSeverity::Major,
                element_id: None,
                message: format!(
                    "viewport '{}' ({}x{}) missing from implementation trace",
                    base_vp.name, base_vp.width, base_vp.height
                ),
                expected: Some(format!("{}x{}", base_vp.width, base_vp.height)),
                actual: None,
            });
            viewport_results.push(ViewportDeviationSummary {
                viewport: base_vp.name.clone(),
                width: base_vp.width,
                height: base_vp.height,
                passed: false,
                material_deviations: 1,
                missing_actions: base_vp
                    .elements
                    .iter()
                    .filter(|e| e.visible && e.is_action())
                    .count(),
                ignored_dynamic_changes: 0,
            });
            continue;
        };

        compare_viewport_properties(base_vp, impl_vp, policy, &mut deviations);

        // 3. Element & action comparison.
        let impl_els: HashMap<&str, &TrackedElement> = impl_vp
            .elements
            .iter()
            .map(|e| (e.id.as_str(), e))
            .collect();

        for base_el in &base_vp.elements {
            if !base_el.visible {
                continue;
            }
            let Some(impl_el) = impl_els.get(base_el.id.as_str()).copied() else {
                if base_el.is_action() && policy.require_all_actions {
                    deviations.push(Deviation {
                        viewport: base_vp.name.clone(),
                        kind: DeviationKind::MissingAction,
                        severity: DeviationSeverity::Critical,
                        element_id: Some(base_el.id.clone()),
                        message: format!(
                            "approved action '{}'{} is missing at viewport '{}'",
                            base_el.id,
                            base_el
                                .label
                                .as_deref()
                                .map(|l| format!(" ({l})"))
                                .unwrap_or_default(),
                            base_vp.name
                        ),
                        expected: Some(
                            base_el
                                .label
                                .clone()
                                .unwrap_or_else(|| base_el.kind.clone()),
                        ),
                        actual: None,
                    });
                } else if is_text_dynamic(base_el, &rules).is_none() {
                    deviations.push(Deviation {
                        viewport: base_vp.name.clone(),
                        kind: DeviationKind::MissingElement,
                        severity: DeviationSeverity::Major,
                        element_id: Some(base_el.id.clone()),
                        message: format!(
                            "approved element '{}' is missing at viewport '{}'",
                            base_el.id, base_vp.name
                        ),
                        expected: Some(base_el.kind.clone()),
                        actual: None,
                    });
                } else if let Some(reason) = is_text_dynamic(base_el, &rules) {
                    ignored_dynamic.push(IgnoredDynamicChange {
                        viewport: base_vp.name.clone(),
                        element_id: Some(base_el.id.clone()),
                        aspect: "element_presence".into(),
                        reason,
                    });
                }
                continue;
            };

            if !impl_el.visible {
                if base_el.is_action() && policy.require_all_actions {
                    deviations.push(Deviation {
                        viewport: base_vp.name.clone(),
                        kind: DeviationKind::MissingAction,
                        severity: DeviationSeverity::Critical,
                        element_id: Some(base_el.id.clone()),
                        message: format!(
                            "approved action '{}' is hidden at viewport '{}'",
                            base_el.id, base_vp.name
                        ),
                        expected: Some("visible".into()),
                        actual: Some("hidden".into()),
                    });
                } else {
                    deviations.push(Deviation {
                        viewport: base_vp.name.clone(),
                        kind: DeviationKind::MissingElement,
                        severity: DeviationSeverity::Major,
                        element_id: Some(base_el.id.clone()),
                        message: format!(
                            "approved element '{}' is hidden at viewport '{}'",
                            base_el.id, base_vp.name
                        ),
                        expected: Some("visible".into()),
                        actual: Some("hidden".into()),
                    });
                }
                continue;
            }

            if base_el.is_action() && policy.require_all_actions && !impl_el.is_action() {
                deviations.push(Deviation {
                    viewport: base_vp.name.clone(),
                    kind: DeviationKind::MissingAction,
                    severity: DeviationSeverity::Critical,
                    element_id: Some(base_el.id.clone()),
                    message: format!(
                        "approved action '{}' became non-interactive ('{}') at viewport '{}'",
                        base_el.id, impl_el.kind, base_vp.name
                    ),
                    expected: Some(base_el.kind.clone()),
                    actual: Some(impl_el.kind.clone()),
                });
            }

            // Label / text comparison (respecting approved dynamic content).
            if base_el.label != impl_el.label {
                if let Some(reason) = is_text_dynamic(base_el, &rules) {
                    ignored_dynamic.push(IgnoredDynamicChange {
                        viewport: base_vp.name.clone(),
                        element_id: Some(base_el.id.clone()),
                        aspect: "label".into(),
                        reason,
                    });
                } else {
                    deviations.push(Deviation {
                        viewport: base_vp.name.clone(),
                        kind: DeviationKind::LabelDrift,
                        severity: DeviationSeverity::Minor,
                        element_id: Some(base_el.id.clone()),
                        message: format!(
                            "label changed on '{}' at viewport '{}'",
                            base_el.id, base_vp.name
                        ),
                        expected: base_el.label.clone(),
                        actual: impl_el.label.clone(),
                    });
                }
            }

            // Element-level token drift.
            for (tok, expected_val) in &base_el.tokens {
                match impl_el.tokens.get(tok) {
                    Some(actual_val) if actual_val == expected_val => {}
                    actual => deviations.push(Deviation {
                        viewport: base_vp.name.clone(),
                        kind: DeviationKind::TokenDrift,
                        severity: DeviationSeverity::Major,
                        element_id: Some(base_el.id.clone()),
                        message: format!(
                            "token '{tok}' on '{}' drifted at viewport '{}'",
                            base_el.id, base_vp.name
                        ),
                        expected: Some(expected_val.clone()),
                        actual: actual.cloned(),
                    }),
                }
            }

            // Geometry / bounds comparison.
            if let (Some(bb), Some(ib)) = (&base_el.bounds, &impl_el.bounds) {
                let dx = (ib.x - bb.x).abs();
                let dy = (ib.y - bb.y).abs();
                let dw = (ib.width - bb.width).abs();
                let dh = (ib.height - bb.height).abs();
                let dw_pct = if bb.width > 0.0 { dw / bb.width } else { 0.0 };
                let dh_pct = if bb.height > 0.0 { dh / bb.height } else { 0.0 };
                if dx > policy.position_tolerance_px || dy > policy.position_tolerance_px {
                    if let Some(reason) = is_bounds_dynamic(base_el, &rules) {
                        ignored_dynamic.push(IgnoredDynamicChange {
                            viewport: base_vp.name.clone(),
                            element_id: Some(base_el.id.clone()),
                            aspect: "layout_shift".into(),
                            reason,
                        });
                    } else {
                        let severity = if dx > policy.position_tolerance_px * 3.0
                            || dy > policy.position_tolerance_px * 3.0
                        {
                            DeviationSeverity::Major
                        } else {
                            DeviationSeverity::Minor
                        };
                        deviations.push(Deviation {
                            viewport: base_vp.name.clone(),
                            kind: DeviationKind::LayoutShift,
                            severity,
                            element_id: Some(base_el.id.clone()),
                            message: format!(
                                "element '{}' shifted by ({dx:.1}px, {dy:.1}px) at viewport '{}'",
                                base_el.id, base_vp.name
                            ),
                            expected: Some(format!("({:.1}, {:.1})", bb.x, bb.y)),
                            actual: Some(format!("({:.1}, {:.1})", ib.x, ib.y)),
                        });
                    }
                }
                if (dw > policy.dimension_tolerance_px && dw_pct > policy.dimension_tolerance_pct)
                    || (dh > policy.dimension_tolerance_px
                        && dh_pct > policy.dimension_tolerance_pct)
                {
                    if let Some(reason) = is_bounds_dynamic(base_el, &rules) {
                        ignored_dynamic.push(IgnoredDynamicChange {
                            viewport: base_vp.name.clone(),
                            element_id: Some(base_el.id.clone()),
                            aspect: "dimensions".into(),
                            reason,
                        });
                    } else {
                        deviations.push(Deviation {
                            viewport: base_vp.name.clone(),
                            kind: DeviationKind::DimensionDrift,
                            severity: DeviationSeverity::Major,
                            element_id: Some(base_el.id.clone()),
                            message: format!(
                                "element '{}' size drifted from {:.1}x{:.1} to {:.1}x{:.1} at viewport '{}'",
                                base_el.id, bb.width, bb.height, ib.width, ib.height, base_vp.name
                            ),
                            expected: Some(format!("{:.1}x{:.1}", bb.width, bb.height)),
                            actual: Some(format!("{:.1}x{:.1}", ib.width, ib.height)),
                        });
                    }
                }
            }
        }

        // 4. Visual hash comparison:
        //    - When both snapshots supply `masked_visual_hash` (computed with approved
        //      dynamic regions excluded), compare them directly so static visual drift is
        //      always caught even alongside dynamic changes.
        //    - Otherwise fall back to raw `visual_hash`, suppressing drift only when an
        //      approved dynamic element in this viewport actually changed and allows
        //      visual hash variance (never suppressing unexplained drift when dynamic
        //      slots did not change).
        if policy.flag_visual_hash_drift {
            if let (Some(base_masked), Some(impl_masked)) =
                (&base_vp.masked_visual_hash, &impl_vp.masked_visual_hash)
            {
                if base_masked != impl_masked {
                    deviations.push(Deviation {
                        viewport: base_vp.name.clone(),
                        kind: DeviationKind::VisualHashDrift,
                        severity: DeviationSeverity::Major,
                        element_id: None,
                        message: format!(
                            "static visual render hash (excluding approved dynamic regions) drifted at viewport '{}'",
                            base_vp.name
                        ),
                        expected: Some(base_masked.clone()),
                        actual: Some(impl_masked.clone()),
                    });
                } else if let (Some(base_hash), Some(impl_hash)) =
                    (&base_vp.visual_hash, &impl_vp.visual_hash)
                {
                    if base_hash != impl_hash {
                        let dyn_reason = viewport_allows_dynamic_visual_variance(base_vp, &rules);
                        ignored_dynamic.push(IgnoredDynamicChange {
                            viewport: base_vp.name.clone(),
                            element_id: None,
                            aspect: "visual_hash".into(),
                            reason: dyn_reason.unwrap_or_else(|| {
                                "visual hash delta isolated to masked approved dynamic regions"
                                    .into()
                            }),
                        });
                    }
                }
            } else if let (Some(base_hash), Some(impl_hash)) =
                (&base_vp.visual_hash, &impl_vp.visual_hash)
            {
                if base_hash != impl_hash {
                    let vp_structural_devs = deviations[vp_dev_start..]
                        .iter()
                        .any(|d| d.severity.is_material());
                    let dyn_reason = viewport_allows_dynamic_visual_variance(base_vp, &rules);
                    let had_ignored_dyn = ignored_dynamic.len() > vp_ign_start;
                    if !vp_structural_devs && had_ignored_dyn && dyn_reason.is_some() {
                        ignored_dynamic.push(IgnoredDynamicChange {
                            viewport: base_vp.name.clone(),
                            element_id: None,
                            aspect: "visual_hash".into(),
                            reason: dyn_reason.unwrap_or_else(|| {
                                "visual hash delta isolated to approved dynamic content".into()
                            }),
                        });
                    } else {
                        deviations.push(Deviation {
                            viewport: base_vp.name.clone(),
                            kind: DeviationKind::VisualHashDrift,
                            severity: DeviationSeverity::Major,
                            element_id: None,
                            message: format!(
                                "unexplained visual render hash drift at viewport '{}'",
                                base_vp.name
                            ),
                            expected: Some(base_hash.clone()),
                            actual: Some(impl_hash.clone()),
                        });
                    }
                }
            }
        }

        let vp_devs = &deviations[vp_dev_start..];
        let material = vp_devs.iter().filter(|d| d.severity.is_material()).count();
        let missing_actions = vp_devs
            .iter()
            .filter(|d| d.kind == DeviationKind::MissingAction)
            .count();
        viewport_results.push(ViewportDeviationSummary {
            viewport: base_vp.name.clone(),
            width: base_vp.width,
            height: base_vp.height,
            passed: material == 0,
            material_deviations: material,
            missing_actions,
            ignored_dynamic_changes: ignored_dynamic.len() - vp_ign_start,
        });
    }

    let has_material_deviations = deviations.iter().any(|d| d.severity.is_material());
    DeviationReport {
        artifact_id: baseline.artifact_id.clone(),
        approved_version_id: baseline.approved_version_id.clone(),
        approved_seq: baseline.approved_seq,
        baseline_sha256: baseline.baseline_sha256.clone(),
        implementation_ref: trace.implementation_ref.clone(),
        compared_at: Utc::now(),
        has_material_deviations,
        status: if has_material_deviations {
            "deviations_detected".into()
        } else {
            "pass".into()
        },
        viewport_results,
        deviations,
        ignored_dynamic,
    }
}

// ---------------------------------------------------------------------------
// HTTP routes
// ---------------------------------------------------------------------------

struct TraceErr(Error);

impl From<Error> for TraceErr {
    fn from(e: Error) -> Self {
        TraceErr(e)
    }
}

impl IntoResponse for TraceErr {
    fn into_response(self) -> Response {
        let status = match &self.0 {
            Error::NotFound(_) => StatusCode::NOT_FOUND,
            Error::Unauthorized => StatusCode::UNAUTHORIZED,
            Error::Forbidden(_) => StatusCode::FORBIDDEN,
            Error::Conflict(_) => StatusCode::CONFLICT,
            Error::Invalid(_) => StatusCode::BAD_REQUEST,
            Error::PayloadTooLarge(_) => StatusCode::PAYLOAD_TOO_LARGE,
            Error::UnsupportedMedia(_) => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Error::Upstream(_) => StatusCode::BAD_GATEWAY,
            Error::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        (status, Json(crate::mirror::problem(&self.0))).into_response()
    }
}

type TraceResult<T> = std::result::Result<T, TraceErr>;

#[derive(Deserialize)]
struct IdPath {
    id: Id,
}

/// Traceability routes relative to `/api/v1`.
pub fn routes() -> Router<Arc<dyn DesignCtx>> {
    Router::new()
        .route("/design/artifacts/{id}/trace", get(get_trace_route))
        .route(
            "/design/artifacts/{id}/trace/baseline",
            post(capture_baseline_route),
        )
        .route(
            "/design/artifacts/{id}/trace/compare",
            post(compare_trace_route),
        )
}

fn read_trace_state(meta: &Value) -> DesignTraceState {
    meta.get("design_trace")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}

async fn get_trace_route(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
) -> TraceResult<Response> {
    let svc = ctx.design();
    let art = svc.store().require_artifact(&id).await?;
    ctx.roles()
        .check(&user, &art.workspace_id, WorkspaceRole::Viewer)
        .await?;
    Ok(Json(read_trace_state(&art.meta)).into_response())
}

async fn capture_baseline_route(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
    Json(req): Json<CaptureBaselineReq>,
) -> TraceResult<Response> {
    let svc = ctx.design();
    let mut art = svc.store().require_artifact(&id).await?;
    ctx.roles()
        .check(&user, &art.workspace_id, WorkspaceRole::Editor)
        .await?;
    let approved_vid = art.approved_version_id.clone().ok_or_else(|| {
        Error::Conflict(format!(
            "design artifact {} must have an approved version before capturing a baseline",
            art.id
        ))
    })?;
    let ver = svc
        .store()
        .get_version(&approved_vid)
        .await?
        .ok_or_else(|| Error::NotFound(format!("design version {approved_vid}")))?;
    let bytes = svc.version_bytes(&ver).await?;

    let viewports = if !req.viewports.is_empty() {
        req.viewports
    } else if art.format == "html" {
        let html = String::from_utf8_lossy(&bytes);
        vec![
            snapshot_from_html("phone", 390, 844, &html, None),
            snapshot_from_html("desktop", 1440, 900, &html, None),
        ]
    } else if art.format == "otto-site" {
        let doc: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
        vec![
            snapshot_from_site_json("phone", 390, 844, &doc, None),
            snapshot_from_site_json("desktop", 1440, 900, &doc, None),
        ]
    } else {
        return Err(TraceErr(Error::Invalid(
            "provide viewports explicitly for non-HTML/non-site artifacts".into(),
        )));
    };

    let baseline = build_baseline(
        art.id.clone(),
        ver.id.clone(),
        ver.seq,
        ver.blob_sha256.clone(),
        viewports,
        req.dynamic_rules,
    );
    let mut state = read_trace_state(&art.meta);
    state.baseline = Some(baseline.clone());
    let patch =
        json!({ "design_trace": serde_json::to_value(&state).unwrap_or_else(|_| json!({})) });
    merge_meta(&mut art.meta, patch)?;
    art.meta = bound_json(art.meta, MAX_META_BYTES, "meta")?;
    svc.store().write_artifact_meta(&art).await?;
    Ok((StatusCode::CREATED, Json(baseline)).into_response())
}

async fn compare_trace_route(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
    Json(req): Json<CompareTraceReq>,
) -> TraceResult<Response> {
    let svc = ctx.design();
    let mut art = svc.store().require_artifact(&id).await?;
    ctx.roles()
        .check(&user, &art.workspace_id, WorkspaceRole::Editor)
        .await?;
    let mut state = read_trace_state(&art.meta);
    let baseline = state.baseline.clone().ok_or_else(|| {
        Error::Conflict(format!(
            "design artifact {} has no captured approved baseline yet",
            art.id
        ))
    })?;
    let trace = ImplementationTrace {
        implementation_ref: req.implementation_ref.trim().to_string(),
        implementation_artifact_id: req.implementation_artifact_id.clone(),
        viewports: req.viewports,
    };
    if trace.implementation_ref.is_empty() {
        return Err(TraceErr(Error::Invalid(
            "implementation_ref must not be empty".into(),
        )));
    }
    let policy = req.policy.unwrap_or_default();
    let report = compare_implementation(&baseline, &trace, &policy, &req.extra_dynamic_rules);

    // Record critique_finding signal when material visual/structural deviations occur.
    if report.has_material_deviations {
        let _ = svc
            .store()
            .insert_signal(NewSignal {
                workspace_id: art.workspace_id.clone(),
                artifact_id: art.id.clone(),
                version_id: Some(baseline.approved_version_id.clone()),
                kind: "critique_finding".into(),
                actor_kind: "system".into(),
                actor_id: "design-trace".into(),
                session_id: None,
                payload: json!({
                    "implementation_ref": report.implementation_ref,
                    "material_count": report.deviations.iter().filter(|d| d.severity.is_material()).count(),
                    "missing_actions": report.deviations.iter().filter(|d| d.kind == DeviationKind::MissingAction).count(),
                }),
            })
            .await;
    }

    state.latest_report = Some(report.clone());
    state.reports.insert(0, report.clone());
    state.reports.truncate(MAX_STORED_REPORTS);
    let patch =
        json!({ "design_trace": serde_json::to_value(&state).unwrap_or_else(|_| json!({})) });
    merge_meta(&mut art.meta, patch)?;
    art.meta = bound_json(art.meta, MAX_META_BYTES, "meta")?;
    svc.store().write_artifact_meta(&art).await?;

    Ok(Json(report).into_response())
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_viewport(
        name: &str,
        width: u32,
        height: u32,
        include_submit_action: bool,
        greeting: &str,
        primary_color: &str,
        visual_hash: &str,
    ) -> ViewportSnapshot {
        let mut elements = vec![
            TrackedElement {
                id: "hero-heading".into(),
                kind: "heading".into(),
                label: Some("Welcome back".into()),
                role: Some("heading".into()),
                bounds: Some(ElementBounds {
                    x: 24.0,
                    y: 32.0,
                    width: f64::from(width) - 48.0,
                    height: 44.0,
                }),
                tokens: BTreeMap::from([("color.ink".into(), "#14122B".into())]),
                dynamic_approved: false,
                visible: true,
            },
            TrackedElement {
                id: "user-greeting".into(),
                kind: "text".into(),
                label: Some(greeting.into()),
                role: Some("status".into()),
                bounds: Some(ElementBounds {
                    x: 24.0,
                    y: 84.0,
                    width: 240.0,
                    height: 22.0,
                }),
                tokens: BTreeMap::new(),
                dynamic_approved: true,
                visible: true,
            },
        ];
        if include_submit_action {
            elements.push(TrackedElement {
                id: "primary-checkout-cta".into(),
                kind: "action".into(),
                label: Some("Continue".into()),
                role: Some("button".into()),
                bounds: Some(ElementBounds {
                    x: 24.0,
                    y: 140.0,
                    width: if width < 600 { 342.0 } else { 220.0 },
                    height: 44.0,
                }),
                tokens: BTreeMap::from([("color.primary".into(), primary_color.into())]),
                dynamic_approved: false,
                visible: true,
            });
        }
        ViewportSnapshot {
            name: name.into(),
            width,
            height,
            visual_hash: Some(visual_hash.into()),
            masked_visual_hash: None,
            tokens: BTreeMap::from([("color.primary".into(), primary_color.into())]),
            elements,
        }
    }

    #[test]
    fn trace_detects_missing_action_at_phone_and_desktop_while_ignoring_approved_dynamic_content() {
        let baseline = build_baseline(
            "art-checkout".into(),
            "ver-approved-3".into(),
            3,
            "sha-approved-3".into(),
            vec![
                fixture_viewport(
                    "phone",
                    390,
                    844,
                    true,
                    "Hi Alice · 09:15",
                    "#5B3DF5",
                    "vh-p1",
                ),
                fixture_viewport(
                    "desktop",
                    1440,
                    900,
                    true,
                    "Hi Alice · 09:15",
                    "#5B3DF5",
                    "vh-d1",
                ),
            ],
            vec![DynamicRegionRule {
                target_id: Some("user-greeting".into()),
                id_prefix: None,
                role: None,
                ignore_text: true,
                ignore_bounds: false,
                ignore_visual_hash: true,
                reason: "Personalized greeting and live clock".into(),
                approved_by: Some("designer-1".into()),
            }],
        );

        // Matching implementation with DIFFERENT approved dynamic content & visual hash
        // passes cleanly without material deviations.
        let matching_impl = ImplementationTrace {
            implementation_ref: "pr#42@abc123".into(),
            implementation_artifact_id: None,
            viewports: vec![
                fixture_viewport(
                    "phone",
                    390,
                    844,
                    true,
                    "Hi Bob · 17:42",
                    "#5B3DF5",
                    "vh-p2-dynamic",
                ),
                fixture_viewport(
                    "desktop",
                    1440,
                    900,
                    true,
                    "Hi Bob · 17:42",
                    "#5B3DF5",
                    "vh-d2-dynamic",
                ),
            ],
        };
        let pass_report =
            compare_implementation(&baseline, &matching_impl, &DeviationPolicy::default(), &[]);
        assert!(
            !pass_report.has_material_deviations,
            "dynamic greeting should be ignored: {:?}",
            pass_report.deviations
        );
        assert_eq!(pass_report.status, "pass");
        assert!(pass_report.viewport_results.iter().all(|v| v.passed));
        assert!(
            pass_report
                .ignored_dynamic
                .iter()
                .any(|i| i.viewport == "phone" && i.element_id.as_deref() == Some("user-greeting")),
            "must record audit entry for ignored dynamic content"
        );
        assert!(
            pass_report
                .ignored_dynamic
                .iter()
                .any(|i| i.viewport == "desktop" && i.aspect == "visual_hash"),
            "must explain why dynamic visual hash variance was ignored"
        );

        // Now drop the primary action at phone width (while keeping desktop intact and changing dynamic text):
        let missing_phone_action = ImplementationTrace {
            implementation_ref: "pr#43@def456".into(),
            implementation_artifact_id: None,
            viewports: vec![
                fixture_viewport(
                    "phone",
                    390,
                    844,
                    false,
                    "Hi Carol · 18:01",
                    "#5B3DF5",
                    "vh-p3",
                ),
                fixture_viewport(
                    "desktop",
                    1440,
                    900,
                    true,
                    "Hi Carol · 18:01",
                    "#5B3DF5",
                    "vh-d3",
                ),
            ],
        };
        let fail_report = compare_implementation(
            &baseline,
            &missing_phone_action,
            &DeviationPolicy::default(),
            &[],
        );
        assert!(fail_report.has_material_deviations);
        assert_eq!(fail_report.status, "deviations_detected");
        assert!(fail_report.deviations.iter().any(|d| {
            d.viewport == "phone"
                && d.kind == DeviationKind::MissingAction
                && d.severity == DeviationSeverity::Critical
                && d.element_id.as_deref() == Some("primary-checkout-cta")
        }));
        let phone_res = fail_report
            .viewport_results
            .iter()
            .find(|v| v.viewport == "phone")
            .unwrap();
        let desktop_res = fail_report
            .viewport_results
            .iter()
            .find(|v| v.viewport == "desktop")
            .unwrap();
        assert!(!phone_res.passed);
        assert_eq!(phone_res.missing_actions, 1);
        assert!(desktop_res.passed);
        assert_eq!(desktop_res.missing_actions, 0);
    }

    #[test]
    fn trace_flags_token_layout_and_dimension_drift() {
        let baseline = build_baseline(
            "art-card".into(),
            "ver-1".into(),
            1,
            "sha-1".into(),
            vec![fixture_viewport(
                "desktop", 1440, 900, true, "Hi", "#5B3DF5", "vh-1",
            )],
            vec![],
        );
        let mut drifted_vp = fixture_viewport("desktop", 1440, 900, true, "Hi", "#E11D48", "vh-2");
        drifted_vp.elements[2].bounds = Some(ElementBounds {
            x: 80.0,
            y: 220.0,
            width: 340.0,
            height: 44.0,
        });
        let report = compare_implementation(
            &baseline,
            &ImplementationTrace {
                implementation_ref: "commit@bad".into(),
                implementation_artifact_id: None,
                viewports: vec![drifted_vp],
            },
            &DeviationPolicy::default(),
            &[],
        );
        assert!(report.has_material_deviations);
        assert!(report
            .deviations
            .iter()
            .any(|d| d.kind == DeviationKind::TokenDrift));
        assert!(report
            .deviations
            .iter()
            .any(|d| d.kind == DeviationKind::LayoutShift));
        assert!(report
            .deviations
            .iter()
            .any(|d| d.kind == DeviationKind::DimensionDrift));
        assert!(report
            .deviations
            .iter()
            .any(|d| d.kind == DeviationKind::VisualHashDrift));
    }

    #[test]
    fn html_extractor_parses_actions_tokens_and_dynamic_slots() {
        let html = r#"
            <main style="color:var(--brand-color-primary)">
                <div data-testid="live-clock" data-otto-dynamic="approved">12:04</div>
                <button data-testid="sign-in-btn">Sign in</button>
            </main>
        "#;
        let vp = snapshot_from_html("phone", 390, 844, html, Some("hash-a".into()));
        assert_eq!(
            vp.tokens.get("color.primary").map(String::as_str),
            Some("var(--brand-color-primary)")
        );
        let clock = vp.elements.iter().find(|e| e.id == "live-clock").unwrap();
        assert!(clock.dynamic_approved);
        let btn = vp.elements.iter().find(|e| e.id == "sign-in-btn").unwrap();
        assert!(btn.is_action());
        assert_eq!(btn.label.as_deref(), Some("Sign in"));
    }

    #[test]
    fn baseline_fingerprint_is_invariant_to_approved_dynamic_text() {
        let vp_a = fixture_viewport("phone", 390, 844, true, "Morning Alice", "#5B3DF5", "h1");
        let vp_b = fixture_viewport("phone", 390, 844, true, "Evening Bob", "#5B3DF5", "h2");
        let h_a = compute_baseline_fingerprint(&[vp_a], &[]);
        let h_b = compute_baseline_fingerprint(&[vp_b], &[]);
        assert_eq!(h_a, h_b);
    }

    #[tokio::test]
    async fn trace_http_routes_require_approved_version_and_persist_reports() {
        use axum::body::Body;
        use axum::http::{Method, Request};
        use http_body_util::BodyExt;
        use otto_core::auth::{BoxFuture, RoleChecker};
        use otto_core::domain::User;
        use tower::ServiceExt;

        struct Allow;
        impl RoleChecker for Allow {
            fn check<'a>(
                &'a self,
                _user: &'a User,
                _workspace_id: &'a Id,
                _min: WorkspaceRole,
            ) -> BoxFuture<'a, otto_core::Result<()>> {
                Box::pin(async { Ok(()) })
            }
        }
        #[derive(Clone)]
        struct Ctx {
            pool: otto_state::DbPool,
            dir: Arc<tempfile::TempDir>,
            roles: Arc<dyn RoleChecker>,
        }
        impl DesignCtx for Ctx {
            fn design(&self) -> crate::DesignService {
                crate::DesignService::new(self.pool.clone(), self.dir.path(), None)
            }
            fn roles(&self) -> &Arc<dyn RoleChecker> {
                &self.roles
            }
        }

        let ctx = Ctx {
            pool: otto_state::db::test_pool().await,
            dir: Arc::new(tempfile::tempdir().unwrap()),
            roles: Arc::new(Allow),
        };
        let user = User {
            id: "u1".into(),
            username: "u1".into(),
            display_name: "U1".into(),
            is_root: false,
            disabled: false,
            created_at: Utc::now(),
        };
        let app = crate::http::router(Arc::new(ctx)).layer(Extension(AuthUser(user)));
        let call = |method: Method, uri: &str, body: Option<Value>| {
            let app = app.clone();
            let uri = uri.to_string();
            async move {
                let mut req = Request::builder().method(method).uri(uri);
                let b = match body {
                    Some(v) => {
                        req = req.header("content-type", "application/json");
                        Body::from(v.to_string())
                    }
                    None => Body::empty(),
                };
                let resp = app.oneshot(req.body(b).unwrap()).await.unwrap();
                let st = resp.status();
                let bytes = resp.into_body().collect().await.unwrap().to_bytes();
                (
                    st,
                    serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null),
                )
            }
        };

        let html = r#"<main><div data-testid="greeting" data-otto-dynamic="approved">Hi Alice</div><button data-testid="pay-btn">Pay</button></main>"#;
        let (st, created) = call(
            Method::POST,
            "/design/artifacts",
            Some(json!({ "workspace_id": "w1", "format": "html", "studio": "frames", "title": "Pay", "content": html })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        let aid = created["artifact"]["id"].as_str().unwrap().to_string();

        // Unapproved artifact cannot capture baseline (409).
        let (st, _) = call(
            Method::POST,
            &format!("/design/artifacts/{aid}/trace/baseline"),
            Some(json!({})),
        )
        .await;
        assert_eq!(st, StatusCode::CONFLICT);

        // Approve v1, then capture baseline automatically from HTML at phone + desktop widths.
        let (st, _) = call(
            Method::POST,
            &format!("/design/artifacts/{aid}/approve"),
            Some(json!({})),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let (st, base) = call(
            Method::POST,
            &format!("/design/artifacts/{aid}/trace/baseline"),
            Some(json!({})),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{base}");
        assert_eq!(base["approved_seq"], 1);
        assert_eq!(base["viewports"].as_array().unwrap().len(), 2);

        // Compare an implementation missing `pay-btn` on phone while changing approved dynamic greeting.
        let impl_phone = snapshot_from_html(
            "phone",
            390,
            844,
            r#"<main><div data-testid="greeting" data-otto-dynamic="approved">Hi Bob</div></main>"#,
            None,
        );
        let impl_desktop = snapshot_from_html(
            "desktop",
            1440,
            900,
            r#"<main><div data-testid="greeting" data-otto-dynamic="approved">Hi Bob</div><button data-testid="pay-btn">Pay</button></main>"#,
            None,
        );
        let (st, rep) = call(
            Method::POST,
            &format!("/design/artifacts/{aid}/trace/compare"),
            Some(json!({
                "implementation_ref": "pr#108",
                "viewports": [impl_phone, impl_desktop]
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{rep}");
        assert_eq!(rep["has_material_deviations"], true);
        assert_eq!(rep["deviations"][0]["kind"], "missing_action");
        assert_eq!(rep["deviations"][0]["viewport"], "phone");

        // Persisted trace state is readable via GET.
        let (st, stored) = call(Method::GET, &format!("/design/artifacts/{aid}/trace"), None).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(stored["latest_report"]["implementation_ref"], "pr#108");
    }

    #[test]
    fn trace_flags_noninteractive_replacement_of_approved_action_on_one_viewport() {
        let baseline = build_baseline(
            "art-checkout".into(),
            "ver-approved-1".into(),
            1,
            "sha-1".into(),
            vec![
                fixture_viewport("phone", 390, 844, true, "Hi Alice", "#5B3DF5", "vh-p1"),
                fixture_viewport("desktop", 1440, 900, true, "Hi Alice", "#5B3DF5", "vh-d1"),
            ],
            vec![],
        );

        // Replace the visible button with a visible non-interactive span retaining
        // the exact same ID and label on phone only; desktop keeps the button.
        let mut phone_impl =
            fixture_viewport("phone", 390, 844, true, "Hi Alice", "#5B3DF5", "vh-p1");
        let cta = phone_impl
            .elements
            .iter_mut()
            .find(|e| e.id == "primary-checkout-cta")
            .unwrap();
        cta.kind = "text".into();
        cta.role = None;

        let desktop_impl =
            fixture_viewport("desktop", 1440, 900, true, "Hi Alice", "#5B3DF5", "vh-d1");

        let report = compare_implementation(
            &baseline,
            &ImplementationTrace {
                implementation_ref: "pr#55@span-swap".into(),
                implementation_artifact_id: None,
                viewports: vec![phone_impl, desktop_impl],
            },
            &DeviationPolicy::default(),
            &[],
        );

        assert!(report.has_material_deviations);
        assert_eq!(report.status, "deviations_detected");
        assert!(
            report.deviations.iter().any(|d| {
                d.viewport == "phone"
                    && d.kind == DeviationKind::MissingAction
                    && d.severity == DeviationSeverity::Critical
                    && d.element_id.as_deref() == Some("primary-checkout-cta")
            }),
            "same-ID non-interactive replacement must be flagged as MissingAction: {:?}",
            report.deviations
        );
        let phone_res = report
            .viewport_results
            .iter()
            .find(|v| v.viewport == "phone")
            .unwrap();
        let desktop_res = report
            .viewport_results
            .iter()
            .find(|v| v.viewport == "desktop")
            .unwrap();
        assert!(!phone_res.passed);
        assert_eq!(phone_res.missing_actions, 1);
        assert!(desktop_res.passed);
        assert_eq!(desktop_res.missing_actions, 0);
    }

    #[test]
    fn trace_flags_static_visual_drift_alongside_dynamic_slot() {
        let mut base_phone = fixture_viewport(
            "phone",
            390,
            844,
            true,
            "Hi Alice · 09:15",
            "#5B3DF5",
            "vh-p1",
        );
        let baseline = build_baseline(
            "art-home".into(),
            "ver-2".into(),
            2,
            "sha-2".into(),
            vec![base_phone.clone()],
            vec![DynamicRegionRule {
                target_id: Some("user-greeting".into()),
                id_prefix: None,
                role: None,
                ignore_text: true,
                ignore_bounds: false,
                ignore_visual_hash: true,
                reason: "Personalized greeting".into(),
                approved_by: Some("designer-1".into()),
            }],
        );

        // Case A: Dynamic greeting is UNCHANGED, only a static background image changed visual_hash.
        // Must NOT be suppressed by the mere presence of a dynamic slot!
        let static_bg_change = fixture_viewport(
            "phone",
            390,
            844,
            true,
            "Hi Alice · 09:15",
            "#5B3DF5",
            "vh-p1-static-bg-changed",
        );
        let rep_a = compare_implementation(
            &baseline,
            &ImplementationTrace {
                implementation_ref: "pr#56@bg-drift".into(),
                implementation_artifact_id: None,
                viewports: vec![static_bg_change],
            },
            &DeviationPolicy::default(),
            &[],
        );
        assert!(
            rep_a.has_material_deviations,
            "static visual drift with unchanged dynamic slot must not be suppressed"
        );
        assert!(rep_a
            .deviations
            .iter()
            .any(|d| d.kind == DeviationKind::VisualHashDrift && d.viewport == "phone"));

        // Case B: Masked visual hashes isolate static regions even when the dynamic greeting changes.
        base_phone.masked_visual_hash = Some("masked-static-v1".into());
        let masked_baseline = build_baseline(
            "art-home".into(),
            "ver-2".into(),
            2,
            "sha-2".into(),
            vec![base_phone],
            vec![],
        );

        // Dynamic greeting changed AND static background changed -> masked hash differs -> flagged.
        let mut impl_static_drift = fixture_viewport(
            "phone",
            390,
            844,
            true,
            "Hi Bob · 10:00",
            "#5B3DF5",
            "vh-p2-both-changed",
        );
        impl_static_drift.masked_visual_hash = Some("masked-static-drifted".into());
        let rep_b = compare_implementation(
            &masked_baseline,
            &ImplementationTrace {
                implementation_ref: "pr#57@masked-drift".into(),
                implementation_artifact_id: None,
                viewports: vec![impl_static_drift],
            },
            &DeviationPolicy::default(),
            &[],
        );
        assert!(rep_b.has_material_deviations);
        assert!(rep_b
            .deviations
            .iter()
            .any(|d| d.kind == DeviationKind::VisualHashDrift));

        // Dynamic greeting changed ONLY -> masked static hash matches -> passes with audit record.
        let mut impl_dynamic_only = fixture_viewport(
            "phone",
            390,
            844,
            true,
            "Hi Bob · 10:00",
            "#5B3DF5",
            "vh-p2-dynamic-only",
        );
        impl_dynamic_only.masked_visual_hash = Some("masked-static-v1".into());
        let rep_c = compare_implementation(
            &masked_baseline,
            &ImplementationTrace {
                implementation_ref: "pr#58@dynamic-only".into(),
                implementation_artifact_id: None,
                viewports: vec![impl_dynamic_only],
            },
            &DeviationPolicy::default(),
            &[],
        );
        assert!(!rep_c.has_material_deviations);
        assert!(rep_c
            .ignored_dynamic
            .iter()
            .any(|i| i.aspect == "visual_hash"));
    }
}
