//! Attachments, mockups, pre-analysis access gaps, scope estimates, release
//! notes traceability, and admin-setup readiness intelligence:
//! - OT-32.12: Mark attachments replaced since the latest analysis
//! - OT-32.13: Compare mockup revisions beside affected acceptance criteria
//! - OT-32.18: Show source document access gaps before analysis
//! - OT-32.23: Compare estimates before and after a scope revision
//! - OT-32.24: Link release notes back to delivered issue outcomes
//! - OT-32.25: Identify stories waiting only on an administrative setup step
//!
//! Strictly local/read-only: preserves local edits and sends zero external updates.

use std::collections::{BTreeMap, BTreeSet};

use otto_issues::JiraLink;
use serde::{Deserialize, Serialize};

use crate::discovery_intel::QuestionSnapshot;
use crate::plan_impact::{extract_requirements, significant_tokens};
use crate::story_quality::classify_requirement_lifecycle;

// ---------------------------------------------------------------------------
// OT-32.12 — Mark attachments replaced since the latest analysis
// ---------------------------------------------------------------------------

/// Lightweight snapshot of an attachment at a point in time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentSnapshot {
    pub id: String,
    pub filename: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    pub size_bytes: i64,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision_label: Option<String>,
}

/// Change classification for an attachment relative to the latest analysis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentDriftStatus {
    Unchanged,
    ReplacedSinceAnalysis,
    AddedSinceAnalysis,
    RemovedSinceAnalysis,
}

/// One attachment drift record (OT-32.12).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentDriftItem {
    pub filename: String,
    pub status: AttachmentDriftStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub analyzed_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub analyzed_revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_revision: Option<String>,
    pub detail: String,
}

/// Report of attachments replaced/added/removed since the latest analysis (OT-32.12).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplacedAttachmentsReport {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_analysis_at: Option<String>,
    pub replaced_count: usize,
    pub added_count: usize,
    pub removed_count: usize,
    pub analysis_stale: bool,
    pub items: Vec<AttachmentDriftItem>,
    pub external_update_sent: bool,
}

/// Compare attachments present at the latest analysis against current local &
/// newer remote fixture attachments (OT-32.12).
pub fn detect_replaced_attachments(
    latest_analysis_at: Option<&str>,
    analyzed_attachments: &[AttachmentSnapshot],
    current_attachments: &[AttachmentSnapshot],
) -> ReplacedAttachmentsReport {
    let analyzed_by_name: BTreeMap<String, &AttachmentSnapshot> = analyzed_attachments
        .iter()
        .map(|a| (a.filename.trim().to_ascii_lowercase(), a))
        .collect();
    let current_by_name: BTreeMap<String, &AttachmentSnapshot> = current_attachments
        .iter()
        .map(|a| (a.filename.trim().to_ascii_lowercase(), a))
        .collect();

    let mut items = Vec::new();

    for (key, cur) in &current_by_name {
        if let Some(prev) = analyzed_by_name.get(key) {
            let hash_changed =
                prev.sha256.is_some() && cur.sha256.is_some() && prev.sha256 != cur.sha256;
            let id_changed = prev.id != cur.id;
            let size_changed = prev.size_bytes != cur.size_bytes;
            let newer_ts = !cur.updated_at.is_empty() && cur.updated_at > prev.updated_at;
            let rev_changed = prev.revision_label.is_some()
                && cur.revision_label.is_some()
                && prev.revision_label != cur.revision_label;

            if hash_changed || id_changed || size_changed || newer_ts || rev_changed {
                items.push(AttachmentDriftItem {
                    filename: cur.filename.clone(),
                    status: AttachmentDriftStatus::ReplacedSinceAnalysis,
                    analyzed_id: Some(prev.id.clone()),
                    current_id: Some(cur.id.clone()),
                    analyzed_revision: prev.revision_label.clone(),
                    current_revision: cur.revision_label.clone(),
                    detail: format!(
                        "Replaced since latest analysis ({} -> {}). Re-run analysis or review impacted criteria.",
                        prev.revision_label.as_deref().unwrap_or(&prev.id),
                        cur.revision_label.as_deref().unwrap_or(&cur.id)
                    ),
                });
            } else {
                items.push(AttachmentDriftItem {
                    filename: cur.filename.clone(),
                    status: AttachmentDriftStatus::Unchanged,
                    analyzed_id: Some(prev.id.clone()),
                    current_id: Some(cur.id.clone()),
                    analyzed_revision: prev.revision_label.clone(),
                    current_revision: cur.revision_label.clone(),
                    detail: "Unchanged since latest analysis".into(),
                });
            }
        } else {
            let added_after_analysis = latest_analysis_at
                .is_none_or(|ts| cur.updated_at.is_empty() || cur.updated_at.as_str() > ts);
            items.push(AttachmentDriftItem {
                filename: cur.filename.clone(),
                status: if added_after_analysis {
                    AttachmentDriftStatus::AddedSinceAnalysis
                } else {
                    AttachmentDriftStatus::Unchanged
                },
                analyzed_id: None,
                current_id: Some(cur.id.clone()),
                analyzed_revision: None,
                current_revision: cur.revision_label.clone(),
                detail: "Added after the latest analysis snapshot".into(),
            });
        }
    }

    for (key, prev) in &analyzed_by_name {
        if !current_by_name.contains_key(key) {
            items.push(AttachmentDriftItem {
                filename: prev.filename.clone(),
                status: AttachmentDriftStatus::RemovedSinceAnalysis,
                analyzed_id: Some(prev.id.clone()),
                current_id: None,
                analyzed_revision: prev.revision_label.clone(),
                current_revision: None,
                detail: "Removed since the latest analysis snapshot".into(),
            });
        }
    }

    let replaced_count = items
        .iter()
        .filter(|i| i.status == AttachmentDriftStatus::ReplacedSinceAnalysis)
        .count();
    let added_count = items
        .iter()
        .filter(|i| i.status == AttachmentDriftStatus::AddedSinceAnalysis)
        .count();
    let removed_count = items
        .iter()
        .filter(|i| i.status == AttachmentDriftStatus::RemovedSinceAnalysis)
        .count();

    ReplacedAttachmentsReport {
        latest_analysis_at: latest_analysis_at.map(ToString::to_string),
        replaced_count,
        added_count,
        removed_count,
        analysis_stale: replaced_count > 0 || added_count > 0 || removed_count > 0,
        items,
        external_update_sent: false,
    }
}

// ---------------------------------------------------------------------------
// OT-32.13 — Compare mockup revisions beside affected acceptance criteria
// ---------------------------------------------------------------------------

/// One mockup revision snapshot (e.g. v1 vs v2 of a wireframe/screen).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MockupRevisionSnapshot {
    pub name: String,
    pub revision: String,
    pub sha256: String,
    #[serde(default)]
    pub elements: Vec<String>,
    #[serde(default)]
    pub notes: String,
}

/// One acceptance criterion linked to a changed mockup revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AffectedMockupCriterion {
    pub criterion_id: String,
    pub criterion_text: String,
    pub matched_terms: Vec<String>,
    pub review_required: bool,
}

/// Side-by-side comparison of two mockup revisions alongside affected ACs (OT-32.13).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MockupRevisionComparison {
    pub mockup_name: String,
    pub base_revision: String,
    pub latest_revision: String,
    pub changed: bool,
    pub added_elements: Vec<String>,
    pub removed_elements: Vec<String>,
    pub notes_changed: bool,
    pub affected_criteria: Vec<AffectedMockupCriterion>,
    pub unaffected_criteria_count: usize,
    pub external_update_sent: bool,
}

/// Compare two mockup revisions beside the story's acceptance criteria so
/// reviewers see visual deltas right next to the impacted criteria (OT-32.13).
pub fn compare_mockup_revisions_with_criteria(
    local_draft_md: &str,
    base: &MockupRevisionSnapshot,
    latest: &MockupRevisionSnapshot,
) -> MockupRevisionComparison {
    let base_set: BTreeSet<String> = base
        .elements
        .iter()
        .map(|e| e.trim().to_ascii_lowercase())
        .collect();
    let latest_set: BTreeSet<String> = latest
        .elements
        .iter()
        .map(|e| e.trim().to_ascii_lowercase())
        .collect();

    let added_elements: Vec<String> = latest
        .elements
        .iter()
        .filter(|e| !base_set.contains(&e.trim().to_ascii_lowercase()))
        .cloned()
        .collect();
    let removed_elements: Vec<String> = base
        .elements
        .iter()
        .filter(|e| !latest_set.contains(&e.trim().to_ascii_lowercase()))
        .cloned()
        .collect();
    let notes_changed = base.notes.trim() != latest.notes.trim();
    let changed = base.sha256 != latest.sha256
        || !added_elements.is_empty()
        || !removed_elements.is_empty()
        || notes_changed;

    let mut delta_tokens = significant_tokens(&latest.name);
    for el in added_elements.iter().chain(removed_elements.iter()) {
        delta_tokens.extend(significant_tokens(el));
    }
    if notes_changed {
        delta_tokens.extend(significant_tokens(&latest.notes));
    }

    let reqs = extract_requirements(local_draft_md);
    let mut affected = Vec::new();
    let mut unaffected = 0usize;
    let stem = latest
        .name
        .split('.')
        .next()
        .unwrap_or(&latest.name)
        .to_ascii_lowercase();

    for req in reqs {
        let req_tokens = significant_tokens(&req.text);
        let mut matched: Vec<String> = delta_tokens.intersection(&req_tokens).cloned().collect();
        if !stem.is_empty()
            && req.text.to_ascii_lowercase().contains(&stem)
            && !matched.contains(&stem)
        {
            matched.push(stem.clone());
        }
        if !matched.is_empty() {
            affected.push(AffectedMockupCriterion {
                criterion_id: req.id,
                criterion_text: req.text,
                matched_terms: matched,
                review_required: changed,
            });
        } else {
            unaffected += 1;
        }
    }

    MockupRevisionComparison {
        mockup_name: latest.name.clone(),
        base_revision: base.revision.clone(),
        latest_revision: latest.revision.clone(),
        changed,
        added_elements,
        removed_elements,
        notes_changed,
        affected_criteria: affected,
        unaffected_criteria_count: unaffected,
        external_update_sent: false,
    }
}

/// Normalize a mockup filename into its base family stem by stripping file
/// extension and trailing revision suffixes (`-v1`, `_v2`, `-rev2`, `(2)`).
/// Unrelated mockups (e.g. `checkout.png` vs `settings.png`) produce distinct
/// keys so they are never paired as revisions of each other (OT-32.13).
pub fn normalize_mockup_family(filename: &str) -> String {
    let base = filename
        .rsplit('/')
        .next()
        .unwrap_or(filename)
        .trim()
        .to_ascii_lowercase();
    let stem = match base.rsplit_once('.') {
        Some((s, _)) if !s.is_empty() => s,
        _ => base.as_str(),
    };
    let mut s = stem.trim().to_string();
    loop {
        let trimmed = s.trim_end();
        let next = if let Some(idx) = trimmed.rfind(['-', '_', ' ', '.']) {
            let tail = &trimmed[idx + 1..];
            let is_ver = (tail.starts_with('v')
                && tail.len() > 1
                && tail[1..].chars().all(|c| c.is_ascii_digit()))
                || (tail.starts_with("rev")
                    && tail.len() > 3
                    && tail[3..].chars().all(|c| c.is_ascii_digit()))
                || matches!(tail, "final" | "draft" | "updated" | "latest" | "copy");
            if is_ver && idx > 0 {
                trimmed[..idx].to_string()
            } else {
                break;
            }
        } else if trimmed.ends_with(')') {
            if let Some(open) = trimmed.rfind('(') {
                let inner = &trimmed[open + 1..trimmed.len() - 1];
                if !inner.is_empty() && inner.chars().all(|c| c.is_ascii_digit()) && open > 0 {
                    trimmed[..open].trim_end().to_string()
                } else {
                    break;
                }
            } else {
                break;
            }
        } else {
            break;
        };
        s = next;
    }
    s.trim().to_string()
}

fn push_unique_element(out: &mut Vec<String>, seen: &mut BTreeSet<String>, raw: &str) {
    if out.len() >= 64 {
        return;
    }
    let cleaned: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = cleaned.trim();
    if trimmed.len() < 2 || trimmed.len() > 120 {
        return;
    }
    let key = trimmed.to_ascii_lowercase();
    if seen.insert(key) {
        out.push(trimmed.to_string());
    }
}

fn strip_html_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}

/// Deterministically extract UI element labels from text-backed mockup formats
/// (HTML, SVG, Mermaid, Excalidraw, Scene3D, Markdown) so in-place refinements
/// retain real structural deltas across revisions (OT-32.13).
pub fn extract_mockup_elements(mime: &str, text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    let m = mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    match m.as_str() {
        "text/html" | "image/svg+xml" => {
            let lower = text.to_ascii_lowercase();
            // Extract inner text of key semantic UI tags.
            for tag in [
                "button", "label", "h1", "h2", "h3", "h4", "a", "title", "text", "legend", "th",
            ] {
                let open_pat = format!("<{tag}");
                let close_pat = format!("</{tag}>");
                let mut pos = 0;
                while let Some(rel_start) = lower[pos..].find(&open_pat) {
                    let start = pos + rel_start;
                    let after_name = start + open_pat.len();
                    let boundary_ok = lower
                        .as_bytes()
                        .get(after_name)
                        .is_some_and(|b| b.is_ascii_whitespace() || *b == b'>' || *b == b'/');
                    if !boundary_ok {
                        pos = after_name;
                        continue;
                    }
                    let Some(rel_gt) = lower[after_name..].find('>') else {
                        break;
                    };
                    let content_start = after_name + rel_gt + 1;
                    let Some(rel_close) = lower[content_start..].find(&close_pat) else {
                        pos = content_start;
                        continue;
                    };
                    let inner = strip_html_tags(&text[content_start..content_start + rel_close]);
                    push_unique_element(&mut out, &mut seen, &inner);
                    pos = content_start + rel_close + close_pat.len();
                }
            }
            // Extract placeholder / aria-label / name attributes (e.g. promo code input).
            for attr in ["placeholder=\"", "aria-label=\"", "title=\"", "name=\""] {
                let mut pos = 0;
                while let Some(rel) = lower[pos..].find(attr) {
                    let val_start = pos + rel + attr.len();
                    let Some(rel_end) = text[val_start..].find('"') else {
                        break;
                    };
                    let val = &text[val_start..val_start + rel_end];
                    let pretty = val.replace(['_', '-'], " ");
                    push_unique_element(&mut out, &mut seen, &pretty);
                    pos = val_start + rel_end + 1;
                }
            }
        }
        "text/vnd.mermaid" => {
            for line in text.lines() {
                let trimmed = line.trim();
                if let Some(rest) = trimmed.strip_prefix("participant ") {
                    push_unique_element(&mut out, &mut seen, rest);
                }
                for (open, close) in [('[', ']'), ('(', ')'), ('{', '}')] {
                    let mut rest = trimmed;
                    while let Some(s) = rest.find(open) {
                        let after = &rest[s + 1..];
                        let Some(e) = after.find(close) else { break };
                        push_unique_element(&mut out, &mut seen, &after[..e]);
                        rest = &after[e + 1..];
                    }
                }
            }
        }
        "application/vnd.excalidraw+json" | "application/vnd.otto.scene3d+json" => {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(text) {
                for key in ["elements", "objects", "nodes"] {
                    if let Some(arr) = val.get(key).and_then(|v| v.as_array()) {
                        for item in arr {
                            for field in ["text", "label", "name"] {
                                if let Some(s) = item.get(field).and_then(|v| v.as_str()) {
                                    push_unique_element(&mut out, &mut seen, s);
                                }
                            }
                        }
                    }
                }
            }
        }
        _ => {
            for line in text.lines() {
                let cleaned = line.trim().trim_start_matches(['#', '-', '*', ' ']);
                push_unique_element(&mut out, &mut seen, cleaned);
            }
        }
    }
    out
}

/// Select a true `(before, after)` revision pair from a story's attachments
/// (OT-32.13):
/// 1. In-place refinement on a single mockup/design attachment that retained
///    `meta_json.revision_history` with >= 2 entries.
/// 2. Separate rows belonging to the SAME mockup family (`checkout-v1.html` and
///    `checkout-v2.html`, or same `meta_json.mockup_group`).
///
/// Unrelated images (e.g. `login.png` and `settings.png`) never pair.
pub fn select_mockup_revision_pair(
    attachments: &[otto_state::ProductAttachment],
) -> Option<(MockupRevisionSnapshot, MockupRevisionSnapshot)> {
    let is_mockup = |a: &otto_state::ProductAttachment| {
        a.kind == "mockup"
            || a.kind == "design"
            || a.filename.rsplit('.').next().is_some_and(|ext| {
                matches!(
                    ext.to_ascii_lowercase().as_str(),
                    "png" | "jpg" | "jpeg" | "svg" | "html" | "mmd" | "excalidraw"
                )
            })
    };

    let mut mockups: Vec<&otto_state::ProductAttachment> =
        attachments.iter().filter(|a| is_mockup(a)).collect();
    mockups.sort_by_key(|a| a.updated_at);

    // 1. Prefer the most recently updated mockup with in-place revision history (>= 2).
    for att in mockups.iter().rev() {
        let Some(raw) = att.meta_json.as_deref() else {
            continue;
        };
        let Ok(meta) = serde_json::from_str::<serde_json::Value>(raw) else {
            continue;
        };
        let Some(hist_val) = meta.get("revision_history") else {
            continue;
        };
        if let Ok(hist) = serde_json::from_value::<Vec<MockupRevisionSnapshot>>(hist_val.clone()) {
            if hist.len() >= 2 {
                let base = hist[hist.len() - 2].clone();
                let latest = hist[hist.len() - 1].clone();
                return Some((base, latest));
            }
        }
    }

    // 2. Otherwise pair separate rows ONLY when they belong to the same mockup family.
    let mut families: BTreeMap<String, Vec<&otto_state::ProductAttachment>> = BTreeMap::new();
    for att in mockups {
        let group = att
            .meta_json
            .as_deref()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
            .and_then(|v| {
                v.get("mockup_group")
                    .and_then(|g| g.as_str())
                    .map(|s| s.trim().to_ascii_lowercase())
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| normalize_mockup_family(&att.filename));
        if !group.is_empty() {
            families.entry(group).or_default().push(att);
        }
    }

    let snapshot_of =
        |a: &otto_state::ProductAttachment, rev_idx: usize| -> MockupRevisionSnapshot {
            let meta = a
                .meta_json
                .as_deref()
                .and_then(|r| serde_json::from_str::<serde_json::Value>(r).ok())
                .unwrap_or(serde_json::Value::Null);
            let elements = meta
                .get("elements")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(str::trim))
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let notes = meta
                .get("notes")
                .or_else(|| meta.get("summary"))
                .or_else(|| meta.get("description"))
                .and_then(|v| v.as_str())
                .unwrap_or(&a.filename)
                .to_string();
            let revision = meta
                .get("version")
                .or_else(|| meta.get("revision"))
                .and_then(|v| v.as_str())
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("v{}", rev_idx + 1));
            MockupRevisionSnapshot {
                name: a.filename.clone(),
                revision,
                sha256: a.sha256.clone().unwrap_or_else(|| a.id.clone()),
                elements,
                notes,
            }
        };

    for (_family, mut rows) in families {
        if rows.len() >= 2 {
            rows.sort_by_key(|a| a.created_at);
            let base = snapshot_of(rows[0], 0);
            let latest = snapshot_of(rows[rows.len() - 1], rows.len() - 1);
            return Some((base, latest));
        }
    }

    None
}

// ---------------------------------------------------------------------------
// OT-32.18 — Show source document access gaps before analysis
// ---------------------------------------------------------------------------

/// Input descriptor for one source document referenced by a story.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceDocumentRef {
    pub kind: String,
    pub reference: String,
    pub accessible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_reason: Option<String>,
}

/// One source document access gap surfaced before analysis starts (OT-32.18).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceAccessGap {
    pub kind: String,
    pub reference: String,
    pub status: String,
    pub reason: String,
    pub impact_on_analysis: String,
    pub remediation: String,
}

/// Pre-analysis source access preflight report (OT-32.18).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceAccessPreflight {
    pub total_sources: usize,
    pub accessible_count: usize,
    pub gap_count: usize,
    pub ready_with_full_context: bool,
    pub gaps: Vec<SourceAccessGap>,
    pub external_update_sent: bool,
}

/// Inspect all referenced source documents (Jira, Confluence, attachments,
/// repo branches, Figma links) and expose access gaps BEFORE analysis runs (OT-32.18).
pub fn check_source_access_gaps(sources: &[SourceDocumentRef]) -> SourceAccessPreflight {
    let mut gaps = Vec::new();
    let mut accessible_count = 0usize;

    for src in sources {
        if src.accessible {
            accessible_count += 1;
            continue;
        }
        let lower_reason = src
            .error_reason
            .as_deref()
            .unwrap_or("")
            .to_ascii_lowercase();
        let is_unknown = src.http_status.is_none()
            && (lower_reason.contains("not been checked")
                || lower_reason.contains("unchecked")
                || lower_reason.contains("not verified")
                || lower_reason.contains("unknown"));
        let (status, remediation) = if is_unknown {
            (
                "unknown",
                "Verify read access to this linked document before running analysis, or paste an approved excerpt locally.",
            )
        } else {
            match src.http_status {
                Some(401) => (
                    "unauthenticated",
                    "Reconnect the account token in Settings → Integrations before running analysis.",
                ),
                Some(403) => (
                    "permission_denied",
                    "Request read permission on the referenced page/project or paste an approved excerpt locally.",
                ),
                Some(404) => (
                    "not_found",
                    "Verify the link or attachment still exists; update or remove the stale reference.",
                ),
                _ => (
                    "unavailable",
                    "Check connectivity or attach a local copy so analysis agents can ground against it.",
                ),
            }
        };
        let reason = src
            .error_reason
            .clone()
            .unwrap_or_else(|| format!("Source {} is not accessible ({status})", src.reference));
        let impact = format!(
            "Analysis agents cannot read {} ({}); criteria citing it will be flagged as unverified assumptions.",
            src.kind, src.reference
        );
        gaps.push(SourceAccessGap {
            kind: src.kind.clone(),
            reference: src.reference.clone(),
            status: status.to_string(),
            reason,
            impact_on_analysis: impact,
            remediation: remediation.to_string(),
        });
    }

    SourceAccessPreflight {
        total_sources: sources.len(),
        accessible_count,
        gap_count: gaps.len(),
        ready_with_full_context: gaps.is_empty(),
        gaps,
        external_update_sent: false,
    }
}

/// Extract linked external document references (Confluence pages, RFC links,
/// Figma/doc URLs) mentioned in story markdown so pre-analysis preflight can
/// report unknown/unchecked access instead of silently assuming full context (OT-32.18).
pub fn extract_linked_source_refs(body_md: &str, primary_key: &str) -> Vec<SourceDocumentRef> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    if !primary_key.trim().is_empty() {
        seen.insert(primary_key.trim().to_ascii_uppercase());
    }

    for line in body_md.lines() {
        for raw_word in line.split_whitespace() {
            let cleaned = raw_word.trim_matches(|c: char| {
                matches!(
                    c,
                    '(' | ')' | '[' | ']' | '<' | '>' | ',' | '.' | ';' | '"' | '\''
                )
            });
            // Handle markdown link syntax `[label](https://...)`
            let url = cleaned
                .split("](")
                .nth(1)
                .map(|u| u.trim_end_matches(')'))
                .unwrap_or(cleaned);
            let lower = url.to_ascii_lowercase();
            if lower.starts_with("http://") || lower.starts_with("https://") {
                let kind = if lower.contains("/wiki/") || lower.contains("confluence") {
                    "confluence_page"
                } else if lower.contains("/browse/") || lower.contains("jira") {
                    "jira_issue"
                } else if lower.contains("figma.com") {
                    "figma_design"
                } else {
                    "linked_document"
                };
                if seen.insert(lower) {
                    out.push(SourceDocumentRef {
                        kind: kind.to_string(),
                        reference: url.to_string(),
                        accessible: false,
                        http_status: None,
                        error_reason: Some(
                            "Access has not been checked yet before analysis".to_string(),
                        ),
                    });
                }
            }
        }
        // Detect Confluence RFC references like `RFC-402` or `Confluence RFC-402`
        for raw_word in line.split(|c: char| !c.is_ascii_alphanumeric() && c != '-') {
            let up = raw_word.to_ascii_uppercase();
            if let Some(rest) = up.strip_prefix("RFC-") {
                if !rest.is_empty()
                    && rest.bytes().all(|b| b.is_ascii_digit())
                    && seen.insert(up.clone())
                {
                    out.push(SourceDocumentRef {
                        kind: "confluence_page".to_string(),
                        reference: up,
                        accessible: false,
                        http_status: None,
                        error_reason: Some(
                            "Access has not been checked yet before analysis".to_string(),
                        ),
                    });
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// OT-32.23 — Compare estimates before and after a scope revision
// ---------------------------------------------------------------------------

/// One scope change that drove an estimate shift.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeEstimateDriver {
    pub change_kind: String,
    pub requirement_id: String,
    pub summary: String,
}

/// Before/after estimate comparison across a scope revision (OT-32.23).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScopeEstimateComparison {
    pub unit: String,
    pub baseline_estimate: f64,
    pub revised_estimate: f64,
    pub delta: f64,
    pub delta_pct: f64,
    pub direction: String,
    pub risk_level: String,
    pub added_requirements: usize,
    pub removed_requirements: usize,
    pub drivers: Vec<ScopeEstimateDriver>,
    pub external_update_sent: bool,
}

fn parse_estimate_from_md(md: &str) -> Option<(f64, String)> {
    for line in md.lines() {
        let lower = line.to_ascii_lowercase();
        let mentions_est = lower.contains("estimate")
            || lower.contains("story point")
            || lower.contains("points")
            || lower.contains("effort")
            || lower.contains("sizing");
        if !mentions_est {
            continue;
        }
        // T-shirt sizes
        for (sz, pts) in [
            ("xl", 13.0),
            ("xs", 1.0),
            ("l", 8.0),
            ("m", 5.0),
            ("s", 3.0),
        ] {
            if lower.split(|c: char| !c.is_alphanumeric()).any(|w| w == sz)
                && (lower.contains("size") || lower.contains("t-shirt") || lower.contains("sizing"))
            {
                return Some((pts, "points".into()));
            }
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        for (i, w) in words.iter().enumerate() {
            let cleaned = w.trim_matches(|c: char| !c.is_ascii_digit() && c != '.');
            if let Ok(val) = cleaned.parse::<f64>() {
                let next = words.get(i + 1).copied().unwrap_or("").to_ascii_lowercase();
                let unit = if next.starts_with("day") || next == "d" {
                    "days"
                } else if next.starts_with("hour") || next.starts_with("hr") || next == "h" {
                    "hours"
                } else {
                    "points"
                };
                return Some((val, unit.to_string()));
            }
        }
    }
    None
}

fn is_estimate_metadata_line(text: &str) -> bool {
    let trimmed = text.trim();
    let lower = trimmed.to_ascii_lowercase();
    (lower.starts_with("estimate:")
        || lower.starts_with("story points:")
        || lower.starts_with("points:")
        || lower.starts_with("effort:")
        || lower.starts_with("sizing:")
        || lower.starts_with("size:"))
        && parse_estimate_from_md(trimmed).is_some()
}

/// Compare pre-revision and post-revision scope estimates and explain which
/// added or removed requirements drove the delta (OT-32.23).
pub fn compare_scope_estimates(
    baseline_md: &str,
    revised_md: &str,
    baseline_override: Option<f64>,
    revised_override: Option<f64>,
) -> ScopeEstimateComparison {
    let base_parsed = parse_estimate_from_md(baseline_md);
    let rev_parsed = parse_estimate_from_md(revised_md);
    let unit = rev_parsed
        .as_ref()
        .or(base_parsed.as_ref())
        .map(|(_, u)| u.clone())
        .unwrap_or_else(|| "points".into());

    let base_reqs: Vec<_> = extract_requirements(baseline_md)
        .into_iter()
        .filter(|r| !is_estimate_metadata_line(&r.text))
        .collect();
    let rev_reqs: Vec<_> = extract_requirements(revised_md)
        .into_iter()
        .filter(|r| !is_estimate_metadata_line(&r.text))
        .collect();

    let baseline_estimate = baseline_override
        .or_else(|| base_parsed.map(|(v, _)| v))
        .unwrap_or_else(|| base_reqs.len().max(1) as f64);
    let revised_estimate = revised_override
        .or_else(|| rev_parsed.map(|(v, _)| v))
        .unwrap_or_else(|| rev_reqs.len().max(1) as f64);

    let base_texts: BTreeSet<String> = base_reqs
        .iter()
        .map(|r| r.text.trim().to_ascii_lowercase())
        .collect();
    let rev_texts: BTreeSet<String> = rev_reqs
        .iter()
        .map(|r| r.text.trim().to_ascii_lowercase())
        .collect();

    let mut drivers = Vec::new();
    let mut added_count = 0usize;
    let mut removed_count = 0usize;

    for r in &rev_reqs {
        if !base_texts.contains(&r.text.trim().to_ascii_lowercase()) {
            added_count += 1;
            drivers.push(ScopeEstimateDriver {
                change_kind: "added".into(),
                requirement_id: r.id.clone(),
                summary: r.text.chars().take(120).collect(),
            });
        }
    }
    for r in &base_reqs {
        if !rev_texts.contains(&r.text.trim().to_ascii_lowercase()) {
            removed_count += 1;
            drivers.push(ScopeEstimateDriver {
                change_kind: "removed".into(),
                requirement_id: r.id.clone(),
                summary: r.text.chars().take(120).collect(),
            });
        }
    }

    let delta = revised_estimate - baseline_estimate;
    let delta_pct = if baseline_estimate.abs() < f64::EPSILON {
        if delta > 0.0 {
            100.0
        } else {
            0.0
        }
    } else {
        ((delta / baseline_estimate) * 1000.0).round() / 10.0
    };
    let direction = if delta > f64::EPSILON {
        "increased"
    } else if delta < -f64::EPSILON {
        "decreased"
    } else {
        "unchanged"
    };
    let risk_level = if delta_pct >= 50.0 {
        "high"
    } else if delta_pct >= 20.0 {
        "medium"
    } else {
        "low"
    };

    ScopeEstimateComparison {
        unit,
        baseline_estimate,
        revised_estimate,
        delta,
        delta_pct,
        direction: direction.to_string(),
        risk_level: risk_level.to_string(),
        added_requirements: added_count,
        removed_requirements: removed_count,
        drivers,
        external_update_sent: false,
    }
}

// ---------------------------------------------------------------------------
// OT-32.24 — Link release notes back to delivered issue outcomes
// ---------------------------------------------------------------------------

/// One traced link between a release-note entry and a delivered issue outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseNoteOutcomeLink {
    pub release_note: String,
    pub issue_key: String,
    pub outcome_id: String,
    pub outcome_text: String,
    pub match_reason: String,
}

/// Release notes ↔ delivered outcomes traceability report (OT-32.24).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseNotesTraceabilityReport {
    pub story_key: String,
    pub links: Vec<ReleaseNoteOutcomeLink>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tentative_links: Vec<ReleaseNoteOutcomeLink>,
    pub unlinked_notes: Vec<String>,
    pub undocumented_outcomes: Vec<String>,
    pub withdrawn_leaks: Vec<String>,
    pub delivered_outcome_coverage_pct: u8,
    pub external_update_sent: bool,
}

/// Map release note bullets back to delivered issue outcomes while catching
/// unlinked notes, missing delivered outcomes, and leaked withdrawn items (OT-32.24).
///
/// Requires explicit delivery evidence (`completed` lifecycle state) before
/// counting an outcome as delivered. Release notes matching only unfinished
/// `active` requirements are recorded separately in `tentative_links` and do
/// NOT count toward `delivered_outcome_coverage_pct`.
pub fn link_release_notes_to_outcomes(
    release_notes_md: &str,
    story_key: &str,
    local_draft_md: &str,
    remote_fixture_md: Option<&str>,
) -> ReleaseNotesTraceabilityReport {
    let lifecycle = classify_requirement_lifecycle(local_draft_md, remote_fixture_md);
    // Delivered outcomes MUST carry explicit completion/delivery evidence — NEVER
    // silently promote unfinished `active` work or `withdrawn` items to delivered!
    let delivered = lifecycle.completed.clone();
    let active_unfinished = lifecycle.active.clone();

    let notes: Vec<String> = release_notes_md
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with("- ") || l.starts_with("* ") || l.starts_with("• "))
        .map(|l| l.trim_start_matches(['-', '*', '•']).trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();

    let mut links = Vec::new();
    let mut tentative_links = Vec::new();
    let mut unlinked_notes = Vec::new();
    let mut withdrawn_leaks = Vec::new();
    let mut covered_outcomes = BTreeSet::new();

    for note in &notes {
        let n_tokens = significant_tokens(note);
        // Check if this release note accidentally advertises a withdrawn requirement!
        if let Some(w) = lifecycle
            .withdrawn
            .iter()
            .find(|w| significant_tokens(&w.text).intersection(&n_tokens).count() >= 2)
        {
            withdrawn_leaks.push(format!(
                "Release note “{}” appears to mention withdrawn requirement “{}”.",
                note.chars().take(80).collect::<String>(),
                w.text.chars().take(80).collect::<String>()
            ));
            continue;
        }

        let explicit_key = !story_key.is_empty()
            && note
                .to_ascii_uppercase()
                .contains(&story_key.to_ascii_uppercase());

        let best_delivered = delivered
            .iter()
            .map(|o| {
                let overlap = significant_tokens(&o.text).intersection(&n_tokens).count();
                (o, overlap)
            })
            .max_by_key(|(_, ov)| *ov);

        match best_delivered {
            Some((outcome, ov)) if ov >= 2 || (explicit_key && ov >= 1) => {
                covered_outcomes.insert(outcome.id.clone());
                links.push(ReleaseNoteOutcomeLink {
                    release_note: note.clone(),
                    issue_key: story_key.to_string(),
                    outcome_id: outcome.id.clone(),
                    outcome_text: outcome.text.clone(),
                    match_reason: if explicit_key {
                        format!("Cites {story_key} and matches {ov} delivered outcome term(s)")
                    } else {
                        format!("Matches {ov} delivered outcome terms")
                    },
                });
            }
            _ => {
                // Check if it only matches an unfinished active requirement: keep tentative & unconfirmed!
                let best_active = active_unfinished
                    .iter()
                    .map(|o| {
                        let overlap = significant_tokens(&o.text).intersection(&n_tokens).count();
                        (o, overlap)
                    })
                    .max_by_key(|(_, ov)| *ov);
                if let Some((outcome, ov)) =
                    best_active.filter(|(_, ov)| *ov >= 2 || (explicit_key && *ov >= 1))
                {
                    tentative_links.push(ReleaseNoteOutcomeLink {
                        release_note: note.clone(),
                        issue_key: story_key.to_string(),
                        outcome_id: outcome.id.clone(),
                        outcome_text: outcome.text.clone(),
                        match_reason: format!(
                            "Tentative match ({ov} term(s)) against active unfinished requirement — no delivery evidence yet"
                        ),
                    });
                } else {
                    unlinked_notes.push(note.clone());
                }
            }
        }
    }

    let undocumented_outcomes: Vec<String> = delivered
        .iter()
        .filter(|o| !covered_outcomes.contains(&o.id))
        .map(|o| format!("{}: {}", o.id, o.text))
        .collect();

    let coverage_pct = if delivered.is_empty() {
        0
    } else {
        ((covered_outcomes.len() * 100) / delivered.len()) as u8
    };

    ReleaseNotesTraceabilityReport {
        story_key: story_key.to_string(),
        links,
        tentative_links,
        unlinked_notes,
        undocumented_outcomes,
        withdrawn_leaks,
        delivered_outcome_coverage_pct: coverage_pct,
        external_update_sent: false,
    }
}

// ---------------------------------------------------------------------------
// OT-32.25 — Identify stories waiting only on an administrative setup step
// ---------------------------------------------------------------------------

/// One administrative setup blocker identified on a story.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminSetupStep {
    pub source: String,
    pub category: String,
    pub description: String,
}

/// Readiness assessment indicating whether ONLY admin setup blocks a story (OT-32.25).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminSetupReadinessReport {
    pub waiting_only_on_admin_setup: bool,
    pub admin_setup_steps: Vec<AdminSetupStep>,
    pub non_admin_blockers: Vec<String>,
    pub summary: String,
    pub external_update_sent: bool,
}

const ADMIN_SETUP_PATTERNS: &[(&str, &[&str])] = &[
    (
        "access_and_iam",
        &[
            "iam",
            "access request",
            "permission",
            "role grant",
            "service account",
            "jira permission",
            "sso",
        ],
    ),
    (
        "provisioning_and_infra",
        &[
            "provision",
            "dns",
            "ssl",
            "certificate",
            "firewall",
            "allowlist",
            "whitelist",
            "sandbox credentials",
            "kms key",
            "webhook registration",
        ],
    ),
    (
        "legal_and_procurement",
        &[
            "legal sign-off",
            "procurement",
            "license",
            "vendor onboarding",
            "security questionnaire",
            "billing account",
            "app store review",
            "dpa",
        ],
    ),
];

fn match_admin_category(text: &str) -> Option<&'static str> {
    let lower = text.to_ascii_lowercase();
    for (cat, kws) in ADMIN_SETUP_PATTERNS {
        if kws.iter().any(|k| lower.contains(k)) {
            return Some(cat);
        }
    }
    None
}

/// Determine whether a story's engineering/product work is unblocked and it is
/// waiting ONLY on administrative setup steps (OT-32.25).
pub fn evaluate_admin_setup_only(
    local_draft_md: &str,
    remote_fixture_md: Option<&str>,
    open_questions: &[QuestionSnapshot],
    links: &[JiraLink],
) -> AdminSetupReadinessReport {
    let mut admin_steps = Vec::new();
    let mut non_admin_blockers = Vec::new();

    // 1. Inspect open questions
    for q in open_questions {
        let st = q.status.trim().to_ascii_lowercase();
        if matches!(
            st.as_str(),
            "answered" | "dismissed" | "resolved" | "closed"
        ) {
            continue;
        }
        if let Some(cat) = match_admin_category(&q.text) {
            admin_steps.push(AdminSetupStep {
                source: format!("question:{}", q.id),
                category: cat.to_string(),
                description: q.text.clone(),
            });
        } else {
            non_admin_blockers.push(format!("Open question ({}): {}", q.id, q.text));
        }
    }

    // 2. Inspect unresolved blocking links
    for link in links {
        let rel = link.rel.to_ascii_lowercase();
        let st = link.status.to_ascii_lowercase();
        let unresolved = !matches!(st.as_str(), "done" | "closed" | "resolved" | "shipped");
        if !unresolved
            || !(rel.contains("blocked") || rel.contains("depend") || rel.contains("wait"))
        {
            continue;
        }
        if let Some(cat) = match_admin_category(&link.summary) {
            admin_steps.push(AdminSetupStep {
                source: format!("ticket:{}", link.key),
                category: cat.to_string(),
                description: format!("{}: {}", link.key, link.summary),
            });
        } else {
            non_admin_blockers.push(format!(
                "Unresolved blocking ticket {}: {} ({})",
                link.key, link.summary, link.status
            ));
        }
    }

    // 3. Inspect waiting/blocker lines in draft and remote revision
    let mut scan_lines = |md: &str, src: &str| {
        for line in md.lines() {
            let trimmed = line.trim();
            let lower = trimmed.to_ascii_lowercase();
            let looks_waiting = lower.contains("waiting on")
                || lower.contains("blocked on")
                || lower.contains("pending ")
                || lower.contains("needs setup")
                || lower.starts_with("- [ ]");
            if !looks_waiting {
                continue;
            }
            if let Some(cat) = match_admin_category(trimmed) {
                if !admin_steps.iter().any(|s| s.description == trimmed) {
                    admin_steps.push(AdminSetupStep {
                        source: src.to_string(),
                        category: cat.to_string(),
                        description: trimmed.to_string(),
                    });
                }
            } else if lower.contains("blocked on") || lower.contains("waiting on") {
                non_admin_blockers.push(format!("{src}: {trimmed}"));
            }
        }
    };
    scan_lines(local_draft_md, "local_draft");
    if let Some(remote) = remote_fixture_md {
        scan_lines(remote, "remote_revision");
    }

    let waiting_only_on_admin_setup = !admin_steps.is_empty() && non_admin_blockers.is_empty();
    let summary = if waiting_only_on_admin_setup {
        format!(
            "Ready to proceed once {} administrative setup step(s) complete — no product or engineering blockers remain.",
            admin_steps.len()
        )
    } else if !non_admin_blockers.is_empty() {
        format!(
            "Blocked by {} product/engineering item(s) (plus {} admin setup step(s)).",
            non_admin_blockers.len(),
            admin_steps.len()
        )
    } else {
        "No administrative setup blockers detected.".into()
    };

    AdminSetupReadinessReport {
        waiting_only_on_admin_setup,
        admin_setup_steps: admin_steps,
        non_admin_blockers,
        summary,
        external_update_sent: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ot_32_12_marks_attachments_replaced_since_latest_analysis() {
        let analyzed = vec![AttachmentSnapshot {
            id: "att-1".into(),
            filename: "checkout-flow.png".into(),
            sha256: Some("aaa111".into()),
            size_bytes: 12000,
            updated_at: "2026-12-18T10:00:00Z".into(),
            revision_label: Some("v1".into()),
        }];
        let current = vec![AttachmentSnapshot {
            id: "att-2".into(),
            filename: "checkout-flow.png".into(),
            sha256: Some("bbb222".into()),
            size_bytes: 15400,
            updated_at: "2026-12-20T09:00:00Z".into(),
            revision_label: Some("v2".into()),
        }];
        let report = detect_replaced_attachments(Some("2026-12-18T12:00:00Z"), &analyzed, &current);
        assert!(report.analysis_stale);
        assert_eq!(report.replaced_count, 1);
        assert_eq!(
            report.items[0].status,
            AttachmentDriftStatus::ReplacedSinceAnalysis
        );
        assert!(!report.external_update_sent);
    }

    #[test]
    fn ot_32_13_compares_mockup_revisions_beside_affected_acceptance_criteria() {
        let draft = "\
## Acceptance Criteria
- AC-1: Checkout flow displays promo code input and subtotal breakdown.
- AC-2: Audit log persists user IP address on login.
";
        let base = MockupRevisionSnapshot {
            name: "checkout-flow.png".into(),
            revision: "v1".into(),
            sha256: "aaa".into(),
            elements: vec!["Subtotal breakdown".into()],
            notes: "Initial checkout layout".into(),
        };
        let latest = MockupRevisionSnapshot {
            name: "checkout-flow.png".into(),
            revision: "v2".into(),
            sha256: "bbb".into(),
            elements: vec!["Subtotal breakdown".into(), "Promo code input".into()],
            notes: "Added promo code input field".into(),
        };
        let cmp = compare_mockup_revisions_with_criteria(draft, &base, &latest);
        assert!(cmp.changed);
        assert_eq!(cmp.added_elements, vec!["Promo code input"]);
        assert_eq!(cmp.affected_criteria.len(), 1);
        assert_eq!(cmp.affected_criteria[0].criterion_id, "AC-1");
        assert_eq!(cmp.unaffected_criteria_count, 1);
        assert!(!cmp.external_update_sent);
    }

    #[test]
    fn ot_32_18_shows_source_document_access_gaps_before_analysis() {
        let sources = vec![
            SourceDocumentRef {
                kind: "jira_issue".into(),
                reference: "APP-100".into(),
                accessible: true,
                http_status: Some(200),
                error_reason: None,
            },
            SourceDocumentRef {
                kind: "confluence_page".into(),
                reference: "RFC-402 Security Architecture".into(),
                accessible: false,
                http_status: Some(403),
                error_reason: Some("403 Forbidden".into()),
            },
        ];
        let pre = check_source_access_gaps(&sources);
        assert!(!pre.ready_with_full_context);
        assert_eq!(pre.accessible_count, 1);
        assert_eq!(pre.gap_count, 1);
        assert_eq!(pre.gaps[0].status, "permission_denied");
        assert!(!pre.external_update_sent);
    }

    #[test]
    fn ot_32_23_compares_estimates_before_and_after_scope_revision() {
        let base = "Estimate: 5 points\n## AC\n- AC-1: Export CSV invoices.";
        let revised = "Estimate: 8 points\n## AC\n- AC-1: Export CSV invoices.\n- AC-2: Add SFTP scheduled delivery.";
        let cmp = compare_scope_estimates(base, revised, None, None);
        assert_eq!(cmp.baseline_estimate, 5.0);
        assert_eq!(cmp.revised_estimate, 8.0);
        assert_eq!(cmp.delta, 3.0);
        assert_eq!(cmp.direction, "increased");
        assert_eq!(cmp.risk_level, "high");
        assert_eq!(cmp.added_requirements, 1);
        assert!(!cmp.external_update_sent);
    }

    #[test]
    fn ot_32_24_links_release_notes_to_delivered_outcomes_and_catches_withdrawn_leaks() {
        let draft = "\
- [x] AC-1: Export monthly invoices as CSV with tax breakdown.
- [x] AC-2: Filter invoices by settlement currency.
- ~~AC-3: Fax invoices automatically to accounting~~ [withdrawn]
";
        let notes = "\
- Added CSV invoice export with tax breakdown (APP-100).
- Added automatic fax delivery for accounting invoices.
";
        let report = link_release_notes_to_outcomes(notes, "APP-100", draft, None);
        assert_eq!(report.links.len(), 1);
        assert!(report.tentative_links.is_empty());
        assert_eq!(report.withdrawn_leaks.len(), 1);
        assert_eq!(report.undocumented_outcomes.len(), 1);
        assert!(!report.external_update_sent);
    }

    #[test]
    fn ot_32_24_unfinished_story_keeps_tentative_matches_separate_from_delivered_coverage() {
        let draft = "- [ ] AC-1: Export monthly invoices as CSV.";
        let notes = "- Export monthly invoices as CSV.";
        let report = link_release_notes_to_outcomes(notes, "APP-100", draft, None);
        assert!(
            report.links.is_empty(),
            "unfinished work must not count as delivered"
        );
        assert_eq!(report.tentative_links.len(), 1);
        assert_eq!(report.delivered_outcome_coverage_pct, 0);
        assert!(!report.external_update_sent);
    }

    #[test]
    fn ot_32_18_marks_unchecked_linked_rfc_unknown_alongside_cached_body() {
        let refs = extract_linked_source_refs(
            "Cached body referencing RFC-402 and https://acme.atlassian.net/wiki/spaces/ENG/pages/123",
            "APP-100",
        );
        assert_eq!(refs.len(), 2);
        let pre = check_source_access_gaps(&refs);
        assert!(!pre.ready_with_full_context);
        assert!(pre.gaps.iter().all(|g| g.status == "unknown"));
    }

    #[test]
    fn ot_32_25_identifies_stories_waiting_only_on_admin_setup() {
        let draft = "- [ ] Waiting on IAM service account and sandbox credentials provisioning.";
        let links = vec![JiraLink {
            rel: "is blocked by".into(),
            key: "IT-55".into(),
            summary: "Provision firewall allowlist and SSL certificate".into(),
            status: "Open".into(),
            issue_type: "Task".into(),
        }];
        let report = evaluate_admin_setup_only(draft, None, &[], &links);
        assert!(report.waiting_only_on_admin_setup);
        assert_eq!(report.admin_setup_steps.len(), 2);
        assert!(report.non_admin_blockers.is_empty());
        assert!(!report.external_update_sent);
    }
}
