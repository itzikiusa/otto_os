//! The impact preview (`POST /design/artifacts/{id}/brand/impact`): which
//! artifacts read this kit (`uses_tokens` links into it), which tokens each of
//! them references, and which of those a proposed kit document changes —
//! BEFORE the change is saved (proposal §3.3: "affects 14 artifacts in 4
//! studios").
//!
//! A consumer references a token by name, in any text format:
//!   - `token:<group>.<name>` (the Design Hall reference form; a type style's
//!     sub-property `token:type.display.size` counts as `type.display`);
//!   - the CSS custom property `--brand-<group>-<name>` (`var(--brand-color-primary)`).
//!
//! A consumer that links to the kit but names no single token gets the WHOLE
//! kit applied (a site theme), so every change reaches it.
//!
//! The IO (loading the kit's versions and each consumer's head) lives in the
//! route (`brand::http`); everything here is pure and unit-tested.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::{DateTime, Utc};
use otto_core::Id;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::contrast::ContrastReport;
use super::doc::{css_var, BrandModel, GROUPS};
use crate::types::DesignArtifact;

/// Token references collected per consumer document (bounded).
const MAX_REFS_PER_DOC: usize = 2_000;

/// Persisted status marker for explicit per-artifact brand override exceptions.
pub const APPROVED_EXCEPTION_STATUS: &str = "approved_exception";

fn default_exception_status() -> String {
    APPROVED_EXCEPTION_STATUS.to_string()
}

/// Explicit per-artifact exception persisted on a brand kit so intentional
/// overrides are never silently clobbered during brand token propagation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovedException {
    pub artifact_id: Id,
    /// Specific tokens exempted from propagation (empty = whole-artifact override).
    #[serde(default)]
    pub tokens: Vec<String>,
    /// Optional explicit override values preserved for exempted tokens.
    #[serde(default)]
    pub override_values: BTreeMap<String, String>,
    /// Human-reviewable justification for keeping this override.
    pub reason: String,
    /// Always `"approved_exception"` when persisted.
    #[serde(default = "default_exception_status")]
    pub status: String,
    pub approved_by: Id,
    pub approved_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kit_version_id: Option<Id>,
}

impl ApprovedException {
    /// Whether this exception covers `token` (empty `tokens` + empty `override_values`
    /// means whole-artifact override).
    pub fn covers_token(&self, token: &str) -> bool {
        if self.tokens.is_empty() && self.override_values.is_empty() {
            return true;
        }
        self.tokens.iter().any(|t| t == token) || self.override_values.contains_key(token)
    }
}

/// Read persisted `approved_exception` entries from `kit.meta["brand_exceptions"]`.
pub fn parse_exceptions(kit_meta: &Value) -> BTreeMap<Id, ApprovedException> {
    let Some(obj) = kit_meta.get("brand_exceptions").and_then(Value::as_object) else {
        return BTreeMap::new();
    };
    let mut out = BTreeMap::new();
    for (aid, raw) in obj {
        if let Ok(mut exc) = serde_json::from_value::<ApprovedException>(raw.clone()) {
            if exc.artifact_id.is_empty() {
                exc.artifact_id = aid.clone();
            }
            if exc.status.is_empty() {
                exc.status = APPROVED_EXCEPTION_STATUS.into();
            }
            out.insert(aid.clone(), exc);
        }
    }
    out
}

/// Build the `meta` patch object for persisting `brand_exceptions`.
pub fn exceptions_meta_patch(exceptions: &BTreeMap<Id, ApprovedException>) -> Value {
    let mut map = serde_json::Map::new();
    for (aid, exc) in exceptions {
        if let Ok(v) = serde_json::to_value(exc) {
            map.insert(aid.clone(), v);
        }
    }
    json!({ "brand_exceptions": Value::Object(map) })
}

/// Detect inline token override declarations inside a consumer document:
/// - HTML attribute: `data-brand-override="color.primary,radius.card"`
/// - JSON key: `"brand_overrides": ["color.primary"]`
pub fn inline_override_tokens(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    // 1. HTML `data-brand-override="..."`
    let mut from = 0usize;
    while let Some(pos) = text[from..].find("data-brand-override=") {
        let start = from + pos + "data-brand-override=".len();
        from = start;
        let rest = &text[start..];
        let Some(quote) = rest.chars().next() else {
            break;
        };
        if quote == '"' || quote == '\'' {
            if let Some(end) = rest[1..].find(quote) {
                for tok in rest[1..1 + end].split([',', ' ']) {
                    let t = tok.trim();
                    if let Some((g, _)) = t.split_once('.') {
                        if GROUPS.contains(&g) {
                            out.insert(t.to_string());
                        }
                    }
                }
                from = start + 1 + end + 1;
            }
        }
    }
    // 2. JSON `"brand_overrides": [...]` or `"brand_overrides": { "color.primary": "#..." }`
    if let Ok(val) = serde_json::from_str::<Value>(text) {
        collect_json_overrides(&val, &mut out);
    }
    out
}

fn collect_json_overrides(v: &Value, out: &mut BTreeSet<String>) {
    match v {
        Value::Object(map) => {
            if let Some(ov) = map.get("brand_overrides") {
                match ov {
                    Value::Array(arr) => {
                        for item in arr {
                            if let Some(s) = item.as_str() {
                                let t = s.trim();
                                if let Some((g, _)) = t.split_once('.') {
                                    if GROUPS.contains(&g) {
                                        out.insert(t.to_string());
                                    }
                                }
                            }
                        }
                    }
                    Value::Object(m) => {
                        for k in m.keys() {
                            let t = k.trim();
                            if let Some((g, _)) = t.split_once('.') {
                                if GROUPS.contains(&g) {
                                    out.insert(t.to_string());
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            for child in map.values() {
                collect_json_overrides(child, out);
            }
        }
        Value::Array(arr) => {
            for child in arr {
                collect_json_overrides(child, out);
            }
        }
        _ => {}
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct BrandImpactReq {
    /// The proposed kit: a JSON object or its text. Omitted = the current head
    /// (a plain "who uses this kit" listing, no changes).
    #[serde(default)]
    pub content: Option<Value>,
}

/// Request to set/update an explicit `approved_exception` for a dependent artifact.
#[derive(Debug, Clone, Deserialize)]
pub struct SetBrandExceptionReq {
    /// Tokens exempted from propagation (empty = whole-artifact override).
    #[serde(default)]
    pub tokens: Vec<String>,
    #[serde(default)]
    pub override_values: BTreeMap<String, String>,
    pub reason: String,
}

/// Request to preview (`apply: false`) or execute (`apply: true`) a brand
/// propagation plan across dependent artifacts.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct BrandPropagateReq {
    /// Proposed kit document; omitted = current head.
    #[serde(default)]
    pub content: Option<Value>,
    /// Optional baseline kit version id to diff `content` against (e.g. the
    /// pre-save baseline reviewed in the impact preview before saving a new head
    /// on a kit with no approved version yet).
    #[serde(default)]
    pub base_version_id: Option<Id>,
    /// Dry-run preview unless `apply == true`.
    #[serde(default)]
    pub apply: bool,
    #[serde(default)]
    pub commit_message: Option<String>,
    /// Optional subset of dependent artifact IDs to propagate.
    #[serde(default)]
    pub artifact_ids: Option<Vec<Id>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenChange {
    /// `group.name`, e.g. `color.primary`.
    pub token: String,
    /// `changed` | `added` | `removed`.
    pub change: String,
    /// Canonical value before / after (`#5B3DF5`, `14px`, `64/72/800` …).
    pub before: Option<String>,
    pub after: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StudioCount {
    pub studio: String,
    pub count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrandConsumer {
    pub artifact: DesignArtifact,
    /// The consumer's link policy: `follow_approved` (moves when a kit
    /// version is approved) | `follow_latest` (moves on every save) | `pinned`.
    pub policy: String,
    pub pinned_version_id: Option<Id>,
    /// Tokens the consumer's head references by name (sorted).
    pub tokens: Vec<String>,
    /// References no single token → the whole kit applies to it.
    pub whole_kit: bool,
    /// The changed tokens this consumer would see (sorted).
    pub affected: Vec<String>,
    /// `false` when the head couldn't be read as text (binary, too large).
    pub scanned: bool,
    /// Persisted explicit override exception for this artifact, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_exception: Option<ApprovedException>,
    /// Changed tokens covered by `approved_exception` or inline overrides.
    #[serde(default)]
    pub overridden_tokens: Vec<String>,
    /// Changed tokens that will actually propagate (i.e. `affected` minus `overridden_tokens`).
    #[serde(default)]
    pub propagated_tokens: Vec<String>,
    /// Planned propagation action: `propagate_requires_approval` | `propagate_on_save` |
    /// `preserve_exception` | `pinned_skip` | `unaffected`.
    #[serde(default)]
    pub propagation_action: String,
    /// Whether propagating this change produces a new version requiring explicit approval.
    #[serde(default)]
    pub requires_approval: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PropagationItem {
    pub artifact_id: Id,
    pub title: String,
    pub studio: String,
    pub policy: String,
    pub action: String,
    pub propagated_tokens: Vec<String>,
    pub preserved_overrides: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_exception: Option<ApprovedException>,
    pub requires_approval: bool,
    pub preview_summary: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PropagationPlan {
    pub kit_id: Id,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_version_id: Option<Id>,
    pub changes: Vec<TokenChange>,
    pub items: Vec<PropagationItem>,
    pub to_propagate_count: i64,
    pub preserved_exception_count: i64,
    pub pinned_count: i64,
    pub requires_approval_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PropagatedArtifact {
    pub artifact_id: Id,
    pub version_id: Id,
    pub version_seq: i64,
    pub status: String,
    pub requires_approval: bool,
    pub propagated_tokens: Vec<String>,
    pub preserved_overrides: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrandPropagateResp {
    pub applied: bool,
    pub kit_id: Id,
    pub plan: PropagationPlan,
    pub updated_artifacts: Vec<PropagatedArtifact>,
    pub preserved_exceptions: Vec<Id>,
    pub skipped_pinned: Vec<Id>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrandImpactResp {
    pub kit_id: Id,
    /// What the proposal is compared with: `approved` (what consumers
    /// follow) | `head` (no approved version yet) | `none` (empty kit).
    pub base: String,
    pub base_version_id: Option<Id>,
    pub base_seq: Option<i64>,
    pub changes: Vec<TokenChange>,
    /// Every visible, non-archived consumer.
    pub artifact_count: i64,
    pub studio_count: i64,
    pub by_studio: Vec<StudioCount>,
    /// Consumers that would see at least one change.
    pub affected_count: i64,
    pub affected_studio_count: i64,
    pub affected_by_studio: Vec<StudioCount>,
    pub consumers: Vec<BrandConsumer>,
    /// Consumers in workspaces the caller can't view (counted, never listed).
    pub hidden_count: i64,
    /// WCAG contrast of the PROPOSED kit's colours.
    pub contrast: ContrastReport,
    pub warnings: Vec<String>,
    /// Reviewable propagation plan showing updates, preserved exceptions, and approval requirements.
    #[serde(default)]
    pub propagation_plan: PropagationPlan,
}

/// Token-level diff of two kits (sorted by token).
pub fn diff(old: &BrandModel, new: &BrandModel) -> Vec<TokenChange> {
    let (a, b) = (old.flat(), new.flat());
    let mut out = Vec::new();
    let keys: BTreeSet<&String> = a.keys().chain(b.keys()).collect();
    for k in keys {
        let (before, after) = (a.get(k), b.get(k));
        let change = match (before, after) {
            (Some(x), Some(y)) if x == y => continue,
            (Some(_), Some(_)) => "changed",
            (None, Some(_)) => "added",
            (Some(_), None) => "removed",
            (None, None) => continue,
        };
        out.push(TokenChange {
            token: k.clone(),
            change: change.into(),
            before: before.cloned(),
            after: after.cloned(),
        });
    }
    out
}

/// CSS custom property → token key for every token of the given kits
/// (`--brand-color-primary` → `color.primary`; a type style's three
/// sub-properties → `type.<name>`).
pub fn css_index(models: &[&BrandModel]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for m in models {
        for c in &m.colors {
            out.insert(css_var("color", &c.name), format!("color.{}", c.name));
        }
        for f in &m.fonts {
            out.insert(css_var("font", &f.name), format!("font.{}", f.name));
        }
        for t in &m.types {
            let base = css_var("type", &t.name);
            for suffix in ["size", "line", "weight"] {
                out.insert(format!("{base}-{suffix}"), format!("type.{}", t.name));
            }
        }
        for r in &m.radius {
            out.insert(css_var("radius", &r.name), format!("radius.{}", r.name));
        }
        for s in &m.space {
            out.insert(css_var("space", &s.name), format!("space.{}", s.name));
        }
    }
    out
}

fn ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

/// The tokens a consumer document names: `token:<group>.<name>[.<sub>]`
/// (group must be a kit group) and any `--brand-…` property the kit defines.
pub fn token_refs(text: &str, css: &HashMap<String, String>) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut hits = 0usize;
    let bytes = text.as_bytes();
    // `token:group.name`
    let mut from = 0usize;
    while let Some(i) = text[from..].find("token:") {
        let at = from + i;
        from = at + "token:".len();
        if at > 0 && ident_byte(bytes[at - 1]) {
            continue; // `mytoken:` — not ours
        }
        let mut end = from;
        while end < bytes.len() && (ident_byte(bytes[end]) || bytes[end] == b'.') {
            end += 1;
        }
        let tail = &text[from..end];
        let mut parts = tail.split('.').filter(|p| !p.is_empty());
        if let (Some(g), Some(n)) = (parts.next(), parts.next()) {
            if GROUPS.contains(&g) {
                out.insert(format!("{g}.{n}"));
            }
        }
        hits += 1;
        if hits >= MAX_REFS_PER_DOC {
            return out;
        }
    }
    // `--brand-group-name`
    let mut from = 0usize;
    while let Some(i) = text[from..].find("--brand-") {
        let at = from + i;
        from = at + "--brand-".len();
        if at > 0 && ident_byte(bytes[at - 1]) {
            continue;
        }
        let mut end = from;
        while end < bytes.len() && ident_byte(bytes[end]) {
            end += 1;
        }
        let ident = &text[at..end];
        if let Some(key) = css.get(ident) {
            out.insert(key.clone());
        }
        hits += 1;
        if hits >= MAX_REFS_PER_DOC {
            break;
        }
    }
    out
}

/// One consumer's row without an explicit exception (backwards-compatible helper).
pub fn consumer(
    artifact: DesignArtifact,
    policy: String,
    pinned_version_id: Option<Id>,
    text: Option<&str>,
    css: &HashMap<String, String>,
    changed: &BTreeSet<String>,
) -> BrandConsumer {
    consumer_with_exception(
        artifact,
        policy,
        pinned_version_id,
        text,
        css,
        changed,
        None,
    )
}

/// One consumer's row, incorporating any persisted `approved_exception` and
/// inline overrides so intentional per-artifact overrides are preserved rather
/// than silently clobbered.
#[allow(clippy::too_many_arguments)]
pub fn consumer_with_exception(
    artifact: DesignArtifact,
    policy: String,
    pinned_version_id: Option<Id>,
    text: Option<&str>,
    css: &HashMap<String, String>,
    changed: &BTreeSet<String>,
    approved_exception: Option<ApprovedException>,
) -> BrandConsumer {
    let refs = text.map(|t| token_refs(t, css)).unwrap_or_default();
    let inline_overrides = text.map(inline_override_tokens).unwrap_or_default();
    let whole_kit = refs.is_empty();
    let affected: Vec<String> = if whole_kit {
        changed.iter().cloned().collect()
    } else {
        refs.intersection(changed).cloned().collect()
    };

    let mut overridden_tokens = Vec::new();
    let mut propagated_tokens = Vec::new();
    for tok in &affected {
        let covered_by_exc = approved_exception
            .as_ref()
            .is_some_and(|e| e.covers_token(tok));
        if covered_by_exc || inline_overrides.contains(tok) {
            overridden_tokens.push(tok.clone());
        } else {
            propagated_tokens.push(tok.clone());
        }
    }

    let (propagation_action, requires_approval) = if affected.is_empty() {
        ("unaffected".to_string(), false)
    } else if policy == "pinned" {
        ("pinned_skip".to_string(), false)
    } else if propagated_tokens.is_empty() {
        ("preserve_exception".to_string(), false)
    } else if policy == "follow_latest" {
        // Even follow_latest creates a changed version requiring review approval
        // when propagated explicitly, while still distinguishing live-follow policy.
        ("propagate_on_save".to_string(), true)
    } else {
        ("propagate_requires_approval".to_string(), true)
    };

    BrandConsumer {
        artifact,
        policy,
        pinned_version_id,
        tokens: refs.into_iter().collect(),
        whole_kit,
        affected,
        scanned: text.is_some(),
        approved_exception,
        overridden_tokens,
        propagated_tokens,
        propagation_action,
        requires_approval,
    }
}

/// Build a reviewable [`PropagationPlan`] from token changes and consumer rows.
pub fn build_propagation_plan(
    kit_id: &Id,
    base_version_id: Option<Id>,
    changes: &[TokenChange],
    consumers: &[BrandConsumer],
) -> PropagationPlan {
    let change_map: HashMap<&str, &TokenChange> =
        changes.iter().map(|c| (c.token.as_str(), c)).collect();
    let mut items = Vec::with_capacity(consumers.len());
    let mut to_propagate_count = 0i64;
    let mut preserved_exception_count = 0i64;
    let mut pinned_count = 0i64;
    let mut requires_approval_count = 0i64;

    for c in consumers {
        if c.affected.is_empty() {
            continue;
        }
        match c.propagation_action.as_str() {
            "propagate_requires_approval" | "propagate_on_save" => to_propagate_count += 1,
            "preserve_exception" => preserved_exception_count += 1,
            "pinned_skip" => pinned_count += 1,
            _ => {}
        }
        if c.requires_approval {
            requires_approval_count += 1;
        }
        let detail = |toks: &[String]| -> String {
            toks.iter()
                .map(|t| match change_map.get(t.as_str()) {
                    Some(ch) => match (&ch.before, &ch.after) {
                        (Some(b), Some(a)) => format!("{t} ({b} → {a})"),
                        (None, Some(a)) => format!("{t} (+{a})"),
                        (Some(b), None) => format!("{t} (-{b})"),
                        _ => t.clone(),
                    },
                    None => t.clone(),
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        let preview_summary = match c.propagation_action.as_str() {
            "pinned_skip" => format!(
                "Pinned to kit version {}; skipped ({})",
                c.pinned_version_id.as_deref().unwrap_or("locked"),
                detail(&c.affected)
            ),
            "preserve_exception" => format!(
                "Preserves approved_exception for {}{}",
                detail(&c.overridden_tokens),
                c.approved_exception
                    .as_ref()
                    .map(|e| format!(" — {}", e.reason))
                    .unwrap_or_default()
            ),
            _ => {
                let mut s = format!(
                    "Propagates {}; changed version requires approval",
                    detail(&c.propagated_tokens)
                );
                if !c.overridden_tokens.is_empty() {
                    s.push_str(&format!(
                        " (preserves override: {})",
                        c.overridden_tokens.join(", ")
                    ));
                }
                s
            }
        };
        items.push(PropagationItem {
            artifact_id: c.artifact.id.clone(),
            title: c.artifact.title.clone(),
            studio: c.artifact.studio.clone(),
            policy: c.policy.clone(),
            action: c.propagation_action.clone(),
            propagated_tokens: c.propagated_tokens.clone(),
            preserved_overrides: c.overridden_tokens.clone(),
            approved_exception: c.approved_exception.clone(),
            requires_approval: c.requires_approval,
            preview_summary,
        });
    }

    PropagationPlan {
        kit_id: kit_id.clone(),
        base_version_id,
        changes: changes.to_vec(),
        items,
        to_propagate_count,
        preserved_exception_count,
        pinned_count,
        requires_approval_count,
    }
}

fn sanitize_css_decl_value(v: &str) -> String {
    v.chars()
        .filter(|c| (*c as u32) >= 32 && !matches!(c, ';' | '{' | '}' | '<' | '>' | '\\'))
        .collect::<String>()
        .trim()
        .chars()
        .take(200)
        .collect()
}

fn token_css_var_name(token: &str) -> Option<String> {
    let (group, name) = token.split_once('.')?;
    if group.is_empty() || name.is_empty() {
        return None;
    }
    Some(css_var(group, name))
}

fn build_css_var_declarations(
    resolved: &serde_json::Map<String, Value>,
    preserved: &serde_json::Map<String, Value>,
) -> String {
    let mut lines = Vec::new();
    for (tok, val) in resolved {
        if preserved.contains_key(tok) {
            continue;
        }
        if let (Some(var_name), Some(raw)) = (token_css_var_name(tok), val.as_str()) {
            let clean = sanitize_css_decl_value(raw);
            if !clean.is_empty() {
                lines.push(format!("  {var_name}: {clean};"));
            }
        }
    }
    for (tok, val) in preserved {
        if let Some(raw) = val.as_str() {
            if raw == "preserved" {
                continue;
            }
            if let Some(var_name) = token_css_var_name(tok) {
                let clean = sanitize_css_decl_value(raw);
                if !clean.is_empty() {
                    lines.push(format!("  {var_name}: {clean};"));
                }
            }
        }
    }
    if lines.is_empty() {
        String::new()
    } else {
        format!(":root {{\n{}\n}}", lines.join("\n"))
    }
}

/// Locate the exact `(start, end)` byte span of an existing propagation marker
/// so re-propagation replaces ONLY that marker and preserves all surrounding
/// content (including edits or footers added after a prior propagation).
fn find_propagation_marker_span(text: &str) -> Option<(usize, usize)> {
    const MARKERS: &[(&str, &str)] = &[
        ("<style data-otto-brand-propagation=\"true\">", "</style>"),
        (
            "/* otto-brand-propagation:start */",
            "/* otto-brand-propagation:end */",
        ),
        ("<!-- otto-brand-propagation:", "-->"),
        ("/* otto-brand-propagation:", "*/"),
    ];
    for (start_pat, end_pat) in MARKERS {
        if let Some(start) = text.find(start_pat) {
            let after_start = start + start_pat.len();
            if let Some(rel_end) = text[after_start..].find(end_pat) {
                let end = after_start + rel_end + end_pat.len();
                return Some((start, end));
            }
        }
    }
    None
}

/// Apply propagated token updates to a dependent artifact's document bytes
/// while strictly preserving any overridden tokens / explicit override values.
/// Returns updated bytes ready for committing as a new version in `review` status.
pub fn apply_propagation_to_bytes(
    format: &str,
    original: &[u8],
    kit_id: &str,
    changes: &[TokenChange],
    propagated_tokens: &[String],
    preserved_overrides: &[String],
    exception: Option<&ApprovedException>,
) -> Vec<u8> {
    let prop_set: BTreeSet<&str> = propagated_tokens.iter().map(String::as_str).collect();
    let preserved_set: BTreeSet<&str> = preserved_overrides.iter().map(String::as_str).collect();
    let mut resolved = serde_json::Map::new();
    for ch in changes {
        if prop_set.contains(ch.token.as_str()) && !preserved_set.contains(ch.token.as_str()) {
            if let Some(after) = &ch.after {
                resolved.insert(ch.token.clone(), Value::String(after.clone()));
            }
        }
    }
    let mut preserved = serde_json::Map::new();
    for tok in preserved_overrides {
        let val = exception
            .and_then(|e| e.override_values.get(tok))
            .cloned()
            .unwrap_or_else(|| "preserved".into());
        preserved.insert(tok.clone(), Value::String(val));
    }

    // JSON documents (`otto-site`, `excalidraw`, `scene3d`, etc.) record the
    // propagated token snapshot non-destructively (consumed by Theme resolution)
    // without touching overridden keys.
    if let Ok(mut doc) = serde_json::from_slice::<Value>(original) {
        if let Some(obj) = doc.as_object_mut() {
            obj.insert(
                "_brand_propagation".into(),
                json!({
                    "kit_id": kit_id,
                    "resolved_tokens": Value::Object(resolved.clone()),
                    "preserved_overrides": Value::Object(preserved.clone()),
                    "requires_approval": true,
                }),
            );
            if let Ok(out) = serde_json::to_vec_pretty(&doc) {
                return out;
            }
        }
    }

    // Text/HTML/SVG/CSS documents: emit real rendered CSS custom properties
    // (`--brand-<group>-<name>`) inside a bounded propagation block, replacing
    // ONLY the previous marker span so all surrounding content (including edits
    // or footers after a prior propagation) is preserved verbatim.
    if let Ok(text) = std::str::from_utf8(original) {
        let payload = json!({
            "kit_id": kit_id,
            "propagated": resolved,
            "preserved_overrides": preserved,
        });
        let css_vars = build_css_var_declarations(&resolved, &preserved);
        let block = if format == "css" {
            if css_vars.is_empty() {
                format!(
                    "/* otto-brand-propagation:start */\n/* otto-brand-propagation: {payload} */\n/* otto-brand-propagation:end */"
                )
            } else {
                format!(
                    "/* otto-brand-propagation:start */\n{css_vars}\n/* otto-brand-propagation: {payload} */\n/* otto-brand-propagation:end */"
                )
            }
        } else if css_vars.is_empty() {
            format!(
                "<style data-otto-brand-propagation=\"true\">/* otto-brand-propagation: {payload} */</style>"
            )
        } else {
            format!(
                "<style data-otto-brand-propagation=\"true\">\n{css_vars}\n/* otto-brand-propagation: {payload} */\n</style>"
            )
        };

        if let Some((start, end)) = find_propagation_marker_span(text) {
            let mut out = String::with_capacity(text.len() + block.len());
            out.push_str(&text[..start]);
            out.push_str(&block);
            out.push_str(&text[end..]);
            return out.into_bytes();
        }

        if format != "css" {
            if let Some(head_close) = text.find("</head>") {
                let mut out = String::with_capacity(text.len() + block.len() + 2);
                out.push_str(&text[..head_close]);
                out.push_str(&block);
                out.push('\n');
                out.push_str(&text[head_close..]);
                return out.into_bytes();
            }
        }

        let mut out = String::with_capacity(text.len() + block.len() + 2);
        out.push_str(text);
        if !text.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&block);
        out.push('\n');
        return out.into_bytes();
    }

    original.to_vec()
}

/// Count by studio: most first, then by name.
pub fn studio_counts<'a>(studios: impl Iterator<Item = &'a str>) -> Vec<StudioCount> {
    let mut m: BTreeMap<&str, i64> = BTreeMap::new();
    for s in studios {
        *m.entry(s).or_default() += 1;
    }
    let mut out: Vec<StudioCount> = m
        .into_iter()
        .map(|(studio, count)| StudioCount {
            studio: studio.to_string(),
            count,
        })
        .collect();
    out.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.studio.cmp(&b.studio)));
    out
}

/// Assemble the response from the rows the route gathered.
#[allow(clippy::too_many_arguments)]
pub fn summarize(
    kit_id: Id,
    base: &str,
    base_version: Option<(Id, i64)>,
    changes: Vec<TokenChange>,
    mut consumers: Vec<BrandConsumer>,
    hidden_count: i64,
    contrast: ContrastReport,
    warnings: Vec<String>,
) -> BrandImpactResp {
    // Affected first, then most recently updated.
    consumers.sort_by(|a, b| {
        a.affected
            .is_empty()
            .cmp(&b.affected.is_empty())
            .then_with(|| b.artifact.updated_at.cmp(&a.artifact.updated_at))
    });
    let by_studio = studio_counts(consumers.iter().map(|c| c.artifact.studio.as_str()));
    let affected_by_studio = studio_counts(
        consumers
            .iter()
            .filter(|c| !c.affected.is_empty())
            .map(|c| c.artifact.studio.as_str()),
    );
    let (base_version_id, base_seq) = match base_version {
        Some((id, seq)) => (Some(id), Some(seq)),
        None => (None, None),
    };
    let propagation_plan =
        build_propagation_plan(&kit_id, base_version_id.clone(), &changes, &consumers);
    BrandImpactResp {
        kit_id,
        base: base.to_string(),
        base_version_id,
        base_seq,
        changes,
        artifact_count: consumers.len() as i64,
        studio_count: by_studio.len() as i64,
        affected_count: consumers.iter().filter(|c| !c.affected.is_empty()).count() as i64,
        affected_studio_count: affected_by_studio.len() as i64,
        by_studio,
        affected_by_studio,
        consumers,
        hidden_count,
        contrast,
        warnings,
        propagation_plan,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};
    use serde_json::json;

    fn kit(primary: &str, card: f64) -> BrandModel {
        BrandModel::from_value(&json!({
            "color": { "primary": { "$value": primary }, "ink": { "$value": "#14122B" } },
            "type": { "display": { "size": 64, "line": 72, "weight": 800 } },
            "radius": { "card": { "$value": card } }
        }))
    }

    /// Built from JSON so read-only joined fields (`#[serde(default)]`) that
    /// the store adds over time never break the fixture.
    fn art(id: &str, studio: &str, minute: u32) -> DesignArtifact {
        let t = Utc.with_ymd_and_hms(2026, 9, 23, 12, minute, 0).unwrap();
        serde_json::from_value(json!({
            "id": id,
            "project_id": null,
            "workspace_id": "w",
            "studio": studio,
            "format": "otto-site",
            "mime": "application/vnd.otto.site+json",
            "title": id,
            "status": "draft",
            "head_version_id": null,
            "head_seq": null,
            "approved_version_id": null,
            "tags": [],
            "thumb_blob": null,
            "meta": null,
            "source_kind": null,
            "source_id": null,
            "created_by": "u",
            "created_by_kind": "user",
            "created_session_id": null,
            "created_at": t,
            "updated_at": t
        }))
        .unwrap()
    }

    #[test]
    fn diff_reports_changed_added_removed() {
        let old = kit("#5B3DF5", 14.0);
        let mut new = kit("#0F9D8A", 14.0);
        new.space.push(super::super::doc::PxTok {
            name: "md".into(),
            px: 16.0,
            description: None,
        });
        new.types.clear();
        let d = diff(&old, &new);
        assert_eq!(
            d,
            vec![
                TokenChange {
                    token: "color.primary".into(),
                    change: "changed".into(),
                    before: Some("#5B3DF5".into()),
                    after: Some("#0F9D8A".into()),
                },
                TokenChange {
                    token: "space.md".into(),
                    change: "added".into(),
                    before: None,
                    after: Some("16px".into()),
                },
                TokenChange {
                    token: "type.display".into(),
                    change: "removed".into(),
                    before: Some("64/72/800".into()),
                    after: None,
                },
            ]
        );
        assert!(diff(&old, &old).is_empty());
    }

    #[test]
    fn token_refs_cover_both_reference_forms() {
        let k = kit("#5B3DF5", 14.0);
        let css = css_index(&[&k]);
        let site = r#"{"brand":"otto://design/KIT","hero":{"bg":"token:color.primary","radius":"token:radius.card"},
            "h1":{"size":"token:type.display.size"},"x":"mytoken:color.ink","y":"token:nope.thing","z":"token:color"}"#;
        let refs = token_refs(site, &css);
        assert_eq!(
            refs.into_iter().collect::<Vec<_>>(),
            vec!["color.primary", "radius.card", "type.display"]
        );
        let html = "<style>.cta{background:var(--brand-color-primary);border-radius:var(--brand-radius-card)}\
                    h1{font-size:var(--brand-type-display-size)} .x{color:var(--brand-color-unknown)} a{--my--brand-color-ink:1}</style>";
        let refs = token_refs(html, &css);
        assert_eq!(
            refs.into_iter().collect::<Vec<_>>(),
            vec!["color.primary", "radius.card", "type.display"]
        );
    }

    #[test]
    fn consumers_see_only_what_they_reference_unless_whole_kit() {
        let old = kit("#5B3DF5", 14.0);
        let new = kit("#0F9D8A", 14.0);
        let changes = diff(&old, &new);
        let changed: BTreeSet<String> = changes.iter().map(|c| c.token.clone()).collect();
        let css = css_index(&[&old, &new]);

        let hero = consumer(
            art("hero", "site", 1),
            "follow_approved".into(),
            None,
            Some("token:color.primary token:radius.card"),
            &css,
            &changed,
        );
        assert_eq!(hero.tokens, vec!["color.primary", "radius.card"]);
        assert_eq!(hero.affected, vec!["color.primary"]);
        assert!(!hero.whole_kit && hero.scanned);

        let card = consumer(
            art("card", "3d", 2),
            "pinned".into(),
            Some("v4".into()),
            Some("var(--brand-radius-card)"),
            &css,
            &changed,
        );
        assert!(card.affected.is_empty(), "radius didn't change");

        let theme = consumer(
            art("theme", "site", 3),
            "follow_latest".into(),
            None,
            Some("{}"),
            &css,
            &changed,
        );
        assert!(theme.whole_kit);
        assert_eq!(theme.affected, vec!["color.primary"]);

        let png = consumer(
            art("png", "graphics", 4),
            "follow_approved".into(),
            None,
            None,
            &css,
            &changed,
        );
        assert!(!png.scanned && png.whole_kit && !png.affected.is_empty());

        let resp = summarize(
            "kit".into(),
            "approved",
            Some(("v4id".into(), 4)),
            changes,
            vec![card, hero, theme, png],
            2,
            super::super::contrast::report(&new),
            vec![],
        );
        assert_eq!(resp.artifact_count, 4);
        assert_eq!(resp.studio_count, 3);
        assert_eq!(resp.affected_count, 3);
        assert_eq!(resp.affected_studio_count, 2);
        assert_eq!(
            resp.by_studio[0],
            StudioCount {
                studio: "site".into(),
                count: 2
            }
        );
        assert_eq!(resp.hidden_count, 2);
        assert_eq!(resp.base_seq, Some(4));
        // Affected consumers first (newest first among them), unaffected last.
        let order: Vec<&str> = resp
            .consumers
            .iter()
            .map(|c| c.artifact.id.as_str())
            .collect();
        assert_eq!(order, vec!["png", "theme", "hero", "card"]);
        let v = serde_json::to_value(&resp).unwrap();
        assert_eq!(v["changes"][0]["token"], "color.primary");
        assert!(v["contrast"]["colors"].is_array());
    }

    #[test]
    fn studio_counts_sort_by_count_then_name() {
        let c = studio_counts(["site", "3d", "site", "frames", "3d", "site"].into_iter());
        let flat: Vec<(String, i64)> = c.into_iter().map(|s| (s.studio, s.count)).collect();
        assert_eq!(
            flat,
            vec![("site".into(), 3), ("3d".into(), 2), ("frames".into(), 1)]
        );
    }

    #[test]
    fn propagation_plan_preserves_approved_exceptions_and_requires_approval_for_updates() {
        let old = kit("#5B3DF5", 14.0);
        let new = kit("#0F9D8A", 14.0);
        let changes = diff(&old, &new);
        let changed: BTreeSet<String> = changes.iter().map(|c| c.token.clone()).collect();
        let css = css_index(&[&old, &new]);

        let exc = ApprovedException {
            artifact_id: "marketing-hero".into(),
            tokens: vec!["color.primary".into()],
            override_values: BTreeMap::from([("color.primary".into(), "#1E1E2E".into())]),
            reason: "Dark launch campaign uses obsidian primary".into(),
            status: APPROVED_EXCEPTION_STATUS.into(),
            approved_by: "u-lead".into(),
            approved_at: Utc.with_ymd_and_hms(2026, 9, 24, 10, 0, 0).unwrap(),
            kit_version_id: Some("v4".into()),
        };

        // Screen 1: explicit persisted approved_exception -> preserved, not clobbered.
        let hero_exempt = consumer_with_exception(
            art("marketing-hero", "site", 1),
            "follow_approved".into(),
            None,
            Some("token:color.primary token:radius.card"),
            &css,
            &changed,
            Some(exc.clone()),
        );
        assert_eq!(hero_exempt.propagation_action, "preserve_exception");
        assert!(!hero_exempt.requires_approval);
        assert!(hero_exempt.propagated_tokens.is_empty());
        assert_eq!(hero_exempt.overridden_tokens, vec!["color.primary"]);

        // Screen 2: ordinary dependent screen -> propagates color.primary, requires approval.
        let billing = consumer_with_exception(
            art("billing-screen", "frames", 2),
            "follow_approved".into(),
            None,
            Some("<button style=\"background:var(--brand-color-primary)\">Pay</button>"),
            &css,
            &changed,
            None,
        );
        assert_eq!(billing.propagation_action, "propagate_requires_approval");
        assert!(billing.requires_approval);
        assert_eq!(billing.propagated_tokens, vec!["color.primary"]);

        // Screen 3: inline override attribute -> preserved without clobbering.
        let inline_override = consumer_with_exception(
            art("promo-banner", "frames", 3),
            "follow_approved".into(),
            None,
            Some(
                "<section data-brand-override=\"color.primary\" style=\"color:var(--brand-color-primary)\"></section>",
            ),
            &css,
            &changed,
            None,
        );
        assert_eq!(inline_override.propagation_action, "preserve_exception");
        assert_eq!(inline_override.overridden_tokens, vec!["color.primary"]);

        let resp = summarize(
            "kit".into(),
            "approved",
            Some(("v4".into(), 4)),
            changes.clone(),
            vec![hero_exempt, billing, inline_override],
            0,
            super::super::contrast::report(&new),
            vec![],
        );
        let plan = &resp.propagation_plan;
        assert_eq!(plan.to_propagate_count, 1);
        assert_eq!(plan.preserved_exception_count, 2);
        assert_eq!(plan.requires_approval_count, 1);

        // Round-trip exception persistence in kit meta.
        let mut map = BTreeMap::new();
        map.insert(exc.artifact_id.clone(), exc.clone());
        let meta = exceptions_meta_patch(&map);
        let parsed = parse_exceptions(&meta);
        assert_eq!(parsed.get("marketing-hero"), Some(&exc));

        // Propagated JSON output keeps preserved overrides intact.
        let updated = apply_propagation_to_bytes(
            "otto-site",
            br#"{"type":"otto-site","pages":[]}"#,
            "kit",
            &changes,
            &["color.primary".into()],
            &["radius.card".into()],
            None,
        );
        let parsed_doc: Value = serde_json::from_slice(&updated).unwrap();
        assert_eq!(
            parsed_doc["_brand_propagation"]["resolved_tokens"]["color.primary"],
            "#0F9D8A"
        );
        assert_eq!(
            parsed_doc["_brand_propagation"]["preserved_overrides"]["radius.card"],
            "preserved"
        );
        assert_eq!(parsed_doc["_brand_propagation"]["requires_approval"], true);
    }

    #[test]
    fn repeated_propagation_preserves_intervening_footer_and_renders_css_vars() {
        let base_html =
            "<main><button style=\"background:var(--brand-color-primary)\">Pay</button></main>";
        let first_changes = vec![TokenChange {
            token: "color.primary".into(),
            change: "changed".into(),
            before: Some("#5B3DF5".into()),
            after: Some("#0F9D8A".into()),
        }];

        // 1. First propagation emits rendered CSS custom properties inside a bounded style block.
        let v2_bytes = apply_propagation_to_bytes(
            "html",
            base_html.as_bytes(),
            "kit-1",
            &first_changes,
            &["color.primary".into()],
            &[],
            None,
        );
        let v2 = String::from_utf8(v2_bytes).unwrap();
        assert!(v2.contains("--brand-color-primary: #0F9D8A;"), "v2={v2}");
        assert!(v2.contains("<button style=\"background:var(--brand-color-primary)\">Pay</button>"));

        // 2. Designer appends a footer AFTER the generated marker.
        let v2_with_footer = format!("{v2}<footer>Keep this footer intact</footer>\n");

        // 3. Second propagation updates the token again; footer MUST survive verbatim!
        let second_changes = vec![TokenChange {
            token: "color.primary".into(),
            change: "changed".into(),
            before: Some("#0F9D8A".into()),
            after: Some("#E11D48".into()),
        }];
        let v3_bytes = apply_propagation_to_bytes(
            "html",
            v2_with_footer.as_bytes(),
            "kit-1",
            &second_changes,
            &["color.primary".into()],
            &[],
            None,
        );
        let v3 = String::from_utf8(v3_bytes).unwrap();
        assert!(
            v3.contains("<footer>Keep this footer intact</footer>"),
            "intervening footer after prior marker must be preserved: {v3}"
        );
        assert!(v3.contains("--brand-color-primary: #E11D48;"), "v3={v3}");
        assert!(
            !v3.contains("--brand-color-primary: #0F9D8A;"),
            "stale token must be replaced: {v3}"
        );
        assert_eq!(
            v3.matches("data-otto-brand-propagation=\"true\"").count(),
            1,
            "must not duplicate propagation blocks"
        );

        // 4. Legacy HTML comment marker followed by a footer is also replaced in-place without truncation.
        let legacy = "<main>Hello</main>\n<!-- otto-brand-propagation: {\"kit_id\":\"kit-1\"} -->\n<footer>Legacy Footer</footer>";
        let migrated = String::from_utf8(apply_propagation_to_bytes(
            "html",
            legacy.as_bytes(),
            "kit-1",
            &second_changes,
            &["color.primary".into()],
            &[],
            None,
        ))
        .unwrap();
        assert!(
            migrated.contains("<footer>Legacy Footer</footer>"),
            "{migrated}"
        );
        assert!(
            migrated.contains("--brand-color-primary: #E11D48;"),
            "{migrated}"
        );
        assert!(
            !migrated.contains("<!-- otto-brand-propagation:"),
            "{migrated}"
        );

        // 5. Explicit override exception preserves its override color instead of applying the new brand color.
        let exc = ApprovedException {
            artifact_id: "hero".into(),
            tokens: vec!["color.primary".into()],
            override_values: BTreeMap::from([("color.primary".into(), "#1E1E2E".into())]),
            reason: "Dark launch hero".into(),
            status: APPROVED_EXCEPTION_STATUS.into(),
            approved_by: "u1".into(),
            approved_at: Utc::now(),
            kit_version_id: None,
        };
        let preserved_html = String::from_utf8(apply_propagation_to_bytes(
            "html",
            base_html.as_bytes(),
            "kit-1",
            &second_changes,
            &["color.primary".into()],
            &["color.primary".into()],
            Some(&exc),
        ))
        .unwrap();
        assert!(
            preserved_html.contains("--brand-color-primary: #1E1E2E;"),
            "{preserved_html}"
        );
        assert!(!preserved_html.contains("#E11D48"), "{preserved_html}");
    }
}
