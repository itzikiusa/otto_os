//! Design Hall review, versioning, responsive comparison, pin anchoring,
//! approval readiness, mirror divergence, and consistent-content variant
//! comparison engines (OT-34.04, OT-34.05, OT-34.06, OT-34.07, OT-34.08,
//! OT-34.12).
//!
//! REST routes mounted under `/api/v1` via [`crate::http::router`]:
//!   - `GET  /design/artifacts/{id}/review/story-refs`         (ws viewer)
//!   - `GET  /design/artifacts/{id}/review/approval-readiness` (ws viewer)
//!   - `POST /design/artifacts/{id}/review/mirror-divergence`  (ws viewer)

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use otto_core::auth::AuthUser;
use otto_core::domain::WorkspaceRole;
use otto_core::{Error, Id};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::comments::{CommentFilter, CommentPin, DesignComment};
use crate::http::DesignCtx;
use crate::mirror::{is_adopted, is_mirrored};
use crate::types::{DesignArtifact, DesignLink, DesignVersion};

// ---------------------------------------------------------------------------
// OT-34.04 — Story attachment version reference tracking
// ---------------------------------------------------------------------------

/// Resolved artifact version reference for a story attachment link.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoryAttachmentVersionRef {
    pub link_id: Id,
    pub story_id: Id,
    pub artifact_id: Id,
    pub policy: String,
    /// Actual version currently held by the story attachment (distinguished from
    /// `link.policy` when an imported attachment is adopted and edited locally).
    pub referenced_version_id: Option<Id>,
    pub referenced_seq: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_attachment_version_id: Option<Id>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_attachment_seq: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_version_id: Option<Id>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_seq: Option<i64>,
    pub head_version_id: Option<Id>,
    pub head_seq: Option<i64>,
    pub approved_version_id: Option<Id>,
    pub approved_seq: Option<i64>,
    pub is_behind_head: bool,
    pub prior_versions_accessible: Vec<i64>,
    pub summary: String,
}

/// Non-destructive draft session for updating a story attachment's pinned version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoryRefEditDraft {
    pub original_policy: String,
    pub original_pinned_version_id: Option<Id>,
    pub draft_policy: String,
    pub draft_pinned_version_id: Option<Id>,
    pub cancelled: bool,
}

impl StoryRefEditDraft {
    pub fn begin(policy: &str, pinned_version_id: Option<Id>) -> Self {
        Self {
            original_policy: policy.to_string(),
            original_pinned_version_id: pinned_version_id.clone(),
            draft_policy: policy.to_string(),
            draft_pinned_version_id: pinned_version_id,
            cancelled: false,
        }
    }

    pub fn stage_change(&mut self, next_policy: &str, next_pinned_version_id: Option<Id>) {
        self.draft_policy = next_policy.to_string();
        self.draft_pinned_version_id = next_pinned_version_id;
        self.cancelled = false;
    }

    /// Cancel the staged edit and restore the original policy & pinned version.
    pub fn cancel(&mut self) -> (String, Option<Id>) {
        self.draft_policy = self.original_policy.clone();
        self.draft_pinned_version_id = self.original_pinned_version_id.clone();
        self.cancelled = true;
        (
            self.original_policy.clone(),
            self.original_pinned_version_id.clone(),
        )
    }

    /// Commit the staged edit.
    pub fn commit(self) -> (String, Option<Id>) {
        (self.draft_policy, self.draft_pinned_version_id)
    }
}

/// Resolve the actual version currently held by an imported/synced story
/// attachment (distinguished from the link's policy).
fn resolve_source_attachment_version(
    artifact: &DesignArtifact,
    versions: &[DesignVersion],
    link: &DesignLink,
) -> Option<(Id, i64)> {
    let imp = artifact.meta.get("imported_from");
    let imp_story = imp.and_then(|v| v.get("story_id")).and_then(|v| v.as_str());
    let is_attachment_source = artifact.source_kind.as_deref() == Some("product_attachment")
        || imp.and_then(|v| v.get("kind")).and_then(|v| v.as_str()) == Some("product_attachment");
    if !is_attachment_source {
        return None;
    }
    if let Some(s) = imp_story {
        if s != link.dst_id {
            return None;
        }
    }

    // 1. Exact SHA match against the last imported/synced source attachment bytes.
    if let Some(src_sha) = imp
        .and_then(|v| v.get("source_sha256"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    {
        if let Some(v) = versions
            .iter()
            .filter(|v| v.blob_sha256 == src_sha)
            .max_by_key(|v| v.seq)
        {
            return Some((v.id.clone(), v.seq));
        }
    }

    // 2. Fallback: latest version created by import/sync from the story attachment.
    if let Some(v) = versions
        .iter()
        .filter(|v| matches!(v.kind.as_str(), "import" | "sync"))
        .max_by_key(|v| v.seq)
    {
        return Some((v.id.clone(), v.seq));
    }

    // 3. Fallback: explicit source version stamped on the link when imported.
    if let Some(src_vid) = link.src_version_id.as_deref() {
        if let Some(v) = versions.iter().find(|v| v.id == src_vid) {
            return Some((v.id.clone(), v.seq));
        }
    }
    None
}

/// Resolve which exact artifact version each story link references,
/// distinguishing the source attachment's actual synced revision from the link
/// policy when an imported attachment is adopted and edited locally.
pub fn resolve_story_attachment_refs(
    artifact: &DesignArtifact,
    versions: &[DesignVersion],
    links: &[DesignLink],
) -> Vec<StoryAttachmentVersionRef> {
    let seq_by_id: HashMap<&str, i64> = versions.iter().map(|v| (v.id.as_str(), v.seq)).collect();
    let mut accessible_seqs: Vec<i64> = versions.iter().map(|v| v.seq).collect();
    accessible_seqs.sort_unstable();
    accessible_seqs.dedup();

    let head_seq = artifact
        .head_version_id
        .as_deref()
        .and_then(|id| seq_by_id.get(id).copied())
        .or(artifact.head_seq);
    let approved_seq = artifact
        .approved_version_id
        .as_deref()
        .and_then(|id| seq_by_id.get(id).copied());

    let mut out = Vec::new();
    for link in links {
        if link.dst_kind != "story" && link.dst_kind != "attachment" {
            continue;
        }
        let (policy_vid, policy_seq) = match link.policy.as_str() {
            "pinned" => {
                let vid = link
                    .pinned_version_id
                    .clone()
                    .or_else(|| link.src_version_id.clone());
                let seq = vid.as_deref().and_then(|id| seq_by_id.get(id).copied());
                (vid, seq)
            }
            "follow_approved" => {
                let vid = artifact.approved_version_id.clone();
                let seq = approved_seq;
                (vid, seq)
            }
            _ => {
                let vid = artifact.head_version_id.clone();
                let seq = head_seq;
                (vid, seq)
            }
        };

        let source_att = resolve_source_attachment_version(artifact, versions, link);
        let (src_att_vid, src_att_seq) = match source_att {
            Some((vid, seq)) => (Some(vid), Some(seq)),
            None => (None, None),
        };

        // For an imported story attachment that has been adopted (or whose source
        // attachment bytes still hold an older revision than the Hall head), the
        // story attachment actually holds `src_att_seq` even if the link policy
        // was created as `follow_latest`!
        let uses_source_att = src_att_seq.is_some()
            && link.policy != "pinned"
            && (is_adopted(artifact) || src_att_seq != policy_seq);
        let (ref_vid, ref_seq) = if uses_source_att {
            (src_att_vid.clone(), src_att_seq)
        } else {
            (policy_vid.clone(), policy_seq)
        };

        let is_behind_head = match (ref_seq, head_seq) {
            (Some(r), Some(h)) => h > r,
            _ => false,
        };
        let summary = if uses_source_att {
            match (ref_seq, head_seq) {
                (Some(r), Some(h)) if h > r => {
                    format!("Story attachment at v{r} (Design Hall head v{h} not synced)")
                }
                (Some(r), _) => format!("Story attachment synced at v{r}"),
                _ => "No saved version referenced".to_string(),
            }
        } else {
            match (link.policy.as_str(), ref_seq, head_seq) {
                ("pinned", Some(r), Some(h)) if h > r => {
                    format!("Pinned to v{r} (behind head v{h})")
                }
                ("pinned", Some(r), _) => format!("Pinned to v{r}"),
                ("follow_approved", Some(r), Some(h)) if h > r => {
                    format!("Follows approved v{r} (head is v{h})")
                }
                ("follow_approved", Some(r), _) => format!("Follows approved v{r}"),
                (_, Some(r), _) => format!("Follows latest v{r}"),
                _ => "No saved version referenced".to_string(),
            }
        };

        out.push(StoryAttachmentVersionRef {
            link_id: link.id.clone(),
            story_id: link.dst_id.clone(),
            artifact_id: artifact.id.clone(),
            policy: link.policy.clone(),
            referenced_version_id: ref_vid,
            referenced_seq: ref_seq,
            source_attachment_version_id: src_att_vid,
            source_attachment_seq: src_att_seq,
            policy_version_id: policy_vid,
            policy_seq,
            head_version_id: artifact.head_version_id.clone(),
            head_seq,
            approved_version_id: artifact.approved_version_id.clone(),
            approved_seq,
            is_behind_head,
            prior_versions_accessible: accessible_seqs.clone(),
            summary,
        });
    }
    out
}

// ---------------------------------------------------------------------------
// OT-34.05 — Synchronized responsive variant scroll comparison
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScrollSectionAnchor {
    pub id: String,
    pub top_px: f64,
    pub height_px: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResponsiveVariantPane {
    pub label: String,
    pub version_seq: i64,
    pub viewport_width: u32,
    pub viewport_height: u32,
    pub content_height: f64,
    #[serde(default)]
    pub anchors: Vec<ScrollSectionAnchor>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SynchronizedScrollResult {
    pub source_scroll_top: f64,
    pub target_scroll_top: f64,
    pub normalized_ratio: f64,
    pub matched_anchor_id: Option<String>,
    pub mode: String,
}

/// Map a scroll position from `source` responsive variant to `target` responsive
/// variant. Uses matching section anchors when available for piecewise-linear
/// alignment across different breakpoints (e.g. phone vs desktop), and falls
/// back to proportional scroll ratio when no anchors match.
pub fn sync_responsive_scroll(
    source: &ResponsiveVariantPane,
    target: &ResponsiveVariantPane,
    source_scroll_top: f64,
) -> SynchronizedScrollResult {
    let src_max = (source.content_height - f64::from(source.viewport_height)).max(0.0);
    let dst_max = (target.content_height - f64::from(target.viewport_height)).max(0.0);
    let clamped_src = source_scroll_top.clamp(0.0, src_max);
    let ratio = if src_max > 0.0 {
        (clamped_src / src_max).clamp(0.0, 1.0)
    } else {
        0.0
    };

    // Anchor-based piecewise alignment when both panes share section anchors.
    let target_by_id: HashMap<&str, &ScrollSectionAnchor> =
        target.anchors.iter().map(|a| (a.id.as_str(), a)).collect();
    let mut paired: Vec<(&ScrollSectionAnchor, &ScrollSectionAnchor)> = source
        .anchors
        .iter()
        .filter_map(|sa| target_by_id.get(sa.id.as_str()).map(|ta| (sa, *ta)))
        .collect();
    paired.sort_by(|a, b| a.0.top_px.total_cmp(&b.0.top_px));

    if !paired.is_empty() {
        for (sa, ta) in &paired {
            let sa_end = sa.top_px + sa.height_px.max(1.0);
            if clamped_src >= sa.top_px && clamped_src <= sa_end {
                let local_t = ((clamped_src - sa.top_px) / sa.height_px.max(1.0)).clamp(0.0, 1.0);
                let mapped = (ta.top_px + local_t * ta.height_px.max(1.0)).clamp(0.0, dst_max);
                return SynchronizedScrollResult {
                    source_scroll_top: round2(clamped_src),
                    target_scroll_top: round2(mapped),
                    normalized_ratio: round4(ratio),
                    matched_anchor_id: Some(sa.id.clone()),
                    mode: "anchor".to_string(),
                };
            }
        }
    }

    let mapped = (ratio * dst_max).clamp(0.0, dst_max);
    SynchronizedScrollResult {
        source_scroll_top: round2(clamped_src),
        target_scroll_top: round2(mapped),
        normalized_ratio: round4(ratio),
        matched_anchor_id: None,
        mode: "proportional".to_string(),
    }
}

// ---------------------------------------------------------------------------
// OT-34.06 — Keep annotation pins anchored after an element moves
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayoutBox {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ElementAnchoredPin {
    pub comment_id: Id,
    pub version_seq: i64,
    pub stage_x: f64,
    pub stage_y: f64,
    pub element_id: Option<String>,
    /// Local normalized position inside the anchored element (0..=1).
    pub local_u: f64,
    pub local_v: f64,
    pub detached: bool,
}

/// Encode an element anchor into `CommentPin.frame` cleanly so it survives
/// persistence without any schema change: `<frame>#el:<id>@<u4>,<v4>`.
pub fn encode_pin_anchor_frame(
    base_frame: Option<&str>,
    element_id: &str,
    local_u: f64,
    local_v: f64,
) -> String {
    let prefix = base_frame.unwrap_or("");
    let u = round4(local_u.clamp(0.0, 1.0));
    let v = round4(local_v.clamp(0.0, 1.0));
    format!("{prefix}#el:{element_id}@{u:.4},{v:.4}")
}

/// Parse an encoded element anchor from `CommentPin.frame`.
pub fn decode_pin_anchor_frame(frame: &str) -> Option<(Option<String>, String, f64, f64)> {
    let (prefix, rest) = frame.split_once("#el:")?;
    let (el_id, coords) = rest.rsplit_once('@')?;
    let (u_str, v_str) = coords.split_once(',')?;
    let u = u_str.parse::<f64>().ok()?;
    let v = v_str.parse::<f64>().ok()?;
    if el_id.is_empty() || !u.is_finite() || !v.is_finite() {
        return None;
    }
    let base = if prefix.is_empty() {
        None
    } else {
        Some(prefix.to_string())
    };
    Some((
        base,
        el_id.to_string(),
        u.clamp(0.0, 1.0),
        v.clamp(0.0, 1.0),
    ))
}

/// Create an element-anchored pin from a stage pin and the target element's box.
pub fn anchor_pin_to_element(
    comment_id: &str,
    version_seq: i64,
    pin: &CommentPin,
    element_id: &str,
    element_box: &LayoutBox,
    stage: &LayoutBox,
) -> ElementAnchoredPin {
    let px = pin.x.clamp(0.0, 1.0) * stage.width + stage.x;
    let py = pin.y.clamp(0.0, 1.0) * stage.height + stage.y;
    let local_u = if element_box.width > 0.0 {
        ((px - element_box.x) / element_box.width).clamp(0.0, 1.0)
    } else {
        0.5
    };
    let local_v = if element_box.height > 0.0 {
        ((py - element_box.y) / element_box.height).clamp(0.0, 1.0)
    } else {
        0.5
    };
    ElementAnchoredPin {
        comment_id: comment_id.to_string(),
        version_seq,
        stage_x: round4(pin.x.clamp(0.0, 1.0)),
        stage_y: round4(pin.y.clamp(0.0, 1.0)),
        element_id: Some(element_id.to_string()),
        local_u: round4(local_u),
        local_v: round4(local_v),
        detached: false,
    }
}

/// Recompute every pin's stage coordinates after elements move or resize between
/// versions. Pins whose anchored element moved follow the element smoothly;
/// pins whose element disappeared stay at their last known stage position and
/// are marked `detached = true`.
pub fn reanchor_pins_after_move(
    pins: &[ElementAnchoredPin],
    after_boxes: &BTreeMap<String, LayoutBox>,
    stage: &LayoutBox,
) -> Vec<ElementAnchoredPin> {
    pins.iter()
        .map(|pin| {
            let Some(el_id) = pin.element_id.as_deref() else {
                return pin.clone();
            };
            let Some(next_box) = after_boxes.get(el_id) else {
                let mut detached = pin.clone();
                detached.detached = true;
                return detached;
            };
            let abs_x = next_box.x + pin.local_u.clamp(0.0, 1.0) * next_box.width;
            let abs_y = next_box.y + pin.local_v.clamp(0.0, 1.0) * next_box.height;
            let next_stage_x = if stage.width > 0.0 {
                ((abs_x - stage.x) / stage.width).clamp(0.0, 1.0)
            } else {
                pin.stage_x
            };
            let next_stage_y = if stage.height > 0.0 {
                ((abs_y - stage.y) / stage.height).clamp(0.0, 1.0)
            } else {
                pin.stage_y
            };
            ElementAnchoredPin {
                comment_id: pin.comment_id.clone(),
                version_seq: pin.version_seq,
                stage_x: round4(next_stage_x),
                stage_y: round4(next_stage_y),
                element_id: pin.element_id.clone(),
                local_u: pin.local_u,
                local_v: pin.local_v,
                detached: false,
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// OT-34.07 — Unresolved feedback carried into an approval request
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CarriedFeedbackThread {
    pub comment_id: Id,
    pub author_name: String,
    pub body_preview: String,
    pub origin_version_id: Option<Id>,
    pub origin_version_seq: Option<i64>,
    pub reply_count: usize,
    pub carried_from_prior_version: bool,
    pub has_pin: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalReadinessReport {
    pub artifact_id: Id,
    pub target_version_id: Option<Id>,
    pub target_version_seq: Option<i64>,
    pub open_thread_count: usize,
    pub carried_over_count: usize,
    pub resolved_thread_count: usize,
    pub can_approve_cleanly: bool,
    pub unresolved_threads: Vec<CarriedFeedbackThread>,
    pub summary: String,
}

/// Evaluate all top-level comment threads to identify unresolved feedback
/// carried into an approval request (distinguishing threads created on prior
/// versions such as v1 from threads created on the target version v2).
pub fn evaluate_approval_readiness(
    artifact_id: &str,
    target_version_id: Option<&str>,
    target_version_seq: Option<i64>,
    comments: &[DesignComment],
) -> ApprovalReadinessReport {
    let mut reply_counts: HashMap<&str, usize> = HashMap::new();
    for c in comments {
        if let Some(pid) = c.parent_id.as_deref() {
            *reply_counts.entry(pid).or_insert(0) += 1;
        }
    }

    let mut unresolved = Vec::new();
    let mut resolved_count = 0usize;
    let mut carried_over_count = 0usize;

    for c in comments {
        if c.parent_id.is_some() {
            continue;
        }
        if c.resolved {
            resolved_count += 1;
            continue;
        }
        let carried = match (c.version_seq, target_version_seq) {
            (Some(origin_seq), Some(target_seq)) => origin_seq < target_seq,
            _ => match (c.version_id.as_deref(), target_version_id) {
                (Some(oid), Some(tid)) => oid != tid,
                _ => false,
            },
        };
        if carried {
            carried_over_count += 1;
        }
        let preview: String = c.body.chars().take(140).collect();
        unresolved.push(CarriedFeedbackThread {
            comment_id: c.id.clone(),
            author_name: c.author_name.clone(),
            body_preview: preview,
            origin_version_id: c.version_id.clone(),
            origin_version_seq: c.version_seq,
            reply_count: reply_counts.get(c.id.as_str()).copied().unwrap_or(0),
            carried_from_prior_version: carried,
            has_pin: c.pin.is_some() || c.pin_3d.is_some(),
        });
    }

    let open_thread_count = unresolved.len();
    let can_approve_cleanly = open_thread_count == 0;
    let summary = if can_approve_cleanly {
        "All review feedback is resolved — ready to approve.".to_string()
    } else if carried_over_count > 0 {
        format!(
            "{open_thread_count} unresolved feedback thread(s), including {carried_over_count} carried over from an earlier version."
        )
    } else {
        format!("{open_thread_count} unresolved feedback thread(s) on this version.")
    };

    ApprovalReadinessReport {
        artifact_id: artifact_id.to_string(),
        target_version_id: target_version_id.map(str::to_string),
        target_version_seq,
        open_thread_count,
        carried_over_count,
        resolved_thread_count: resolved_count,
        can_approve_cleanly,
        unresolved_threads: unresolved,
        summary,
    }
}

// ---------------------------------------------------------------------------
// OT-34.08 — Warn when editing a mirror diverges from its source
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorDivergenceReport {
    pub artifact_id: Id,
    pub is_mirror: bool,
    pub is_adopted: bool,
    pub source_kind: Option<String>,
    pub source_id: Option<Id>,
    pub diverges_from_source: bool,
    pub working_sha256: String,
    pub source_sha256: String,
    pub changed_lines: usize,
    pub severity: String,
    pub warning: Option<String>,
    pub recommended_action: String,
}

/// Compare a working edit against the mirror's source bytes and report whether
/// editing will diverge from the upstream Canvas board or story attachment.
pub fn assess_mirror_divergence(
    artifact: &DesignArtifact,
    working_content: &str,
    source_content: &str,
) -> MirrorDivergenceReport {
    let mirror = is_mirrored(artifact);
    let adopted = is_adopted(artifact);
    let working_sha256 = sha256_hex(working_content.as_bytes());
    let source_sha256 = sha256_hex(source_content.as_bytes());
    let diverges = working_sha256 != source_sha256;
    let changed_lines = count_changed_lines(source_content, working_content);

    let (severity, warning, recommended_action) = if artifact.source_kind.is_none() {
        ("none", None, "save_normally")
    } else if mirror && diverges {
        (
            "blocking",
            Some(format!(
                "Editing this mirror diverges from its upstream {} ({changed_lines} line(s) changed). Cancel to keep the synced copy, or adopt it to fork cleanly.",
                artifact.source_kind.as_deref().unwrap_or("source")
            )),
            "adopt_or_cancel",
        )
    } else if adopted && diverges {
        (
            "warning",
            Some(format!(
                "Working copy diverges from upstream {} by {changed_lines} line(s); upstream changes arrive as side versions.",
                artifact.source_kind.as_deref().unwrap_or("source")
            )),
            "review_before_save",
        )
    } else {
        ("none", None, "in_sync")
    };

    MirrorDivergenceReport {
        artifact_id: artifact.id.clone(),
        is_mirror: mirror,
        is_adopted: adopted,
        source_kind: artifact.source_kind.clone(),
        source_id: artifact.source_id.clone(),
        diverges_from_source: diverges,
        working_sha256,
        source_sha256,
        changed_lines,
        severity: severity.to_string(),
        warning,
        recommended_action: recommended_action.to_string(),
    }
}

// ---------------------------------------------------------------------------
// OT-34.12 — Compare design variants using consistent sample content
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SampleContentPack {
    pub name: String,
    pub slots: BTreeMap<String, String>,
}

impl SampleContentPack {
    pub fn realistic() -> Self {
        let mut slots = BTreeMap::new();
        slots.insert(
            "title".into(),
            "Launch faster with shared design tokens".into(),
        );
        slots.insert(
            "subtitle".into(),
            "Keep brand colors, spacing, and components aligned across every studio.".into(),
        );
        slots.insert("cta_primary".into(), "Start review".into());
        slots.insert("cta_secondary".into(), "Compare versions".into());
        slots.insert("author".into(), "Alex Rivera".into());
        slots.insert("price".into(), "$49 / month".into());
        slots.insert("timestamp".into(), "Updated 2 hours ago".into());
        Self {
            name: "realistic".into(),
            slots,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NormalizedVariantComparison {
    pub pack_name: String,
    pub left_normalized: String,
    pub right_normalized: String,
    pub slots_applied_left: Vec<String>,
    pub slots_applied_right: Vec<String>,
    pub structurally_identical_after_normalization: bool,
    pub changed_lines_after_normalization: usize,
}

/// Inject consistent sample content into `{{slot}}` placeholders and
/// `data-slot="slot">...<` HTML tags across both design variants so comparison
/// isolates layout/styling differences from copy variance.
pub fn compare_variants_with_sample_content(
    left_source: &str,
    right_source: &str,
    pack: &SampleContentPack,
) -> NormalizedVariantComparison {
    let (left_norm, left_slots) = apply_sample_content(left_source, pack);
    let (right_norm, right_slots) = apply_sample_content(right_source, pack);
    let changed = count_changed_lines(&left_norm, &right_norm);
    NormalizedVariantComparison {
        pack_name: pack.name.clone(),
        structurally_identical_after_normalization: left_norm == right_norm,
        left_normalized: left_norm,
        right_normalized: right_norm,
        slots_applied_left: left_slots,
        slots_applied_right: right_slots,
        changed_lines_after_normalization: changed,
    }
}

fn apply_sample_content(source: &str, pack: &SampleContentPack) -> (String, Vec<String>) {
    let mut out = source.to_string();
    let mut applied = Vec::new();
    for (slot, val) in &pack.slots {
        let token = format!("{{{{{slot}}}}}");
        let mut hit = false;
        if out.contains(&token) {
            out = out.replace(&token, val);
            hit = true;
        }
        // Also normalize HTML elements annotated with `data-slot="<slot>"`.
        let attr_dq = format!("data-slot=\"{slot}\"");
        if out.contains(&attr_dq) {
            out = replace_data_slot_inner(&out, &attr_dq, val);
            hit = true;
        }
        if hit {
            applied.push(slot.clone());
        }
    }
    (out, applied)
}

/// Replace the visible text inside a `data-slot="..."` element through its
/// matching close tag while preserving nested inline markup (e.g.
/// `<h1 data-slot="title"><strong>One</strong></h1>` becomes
/// `<h1 data-slot="title"><strong>Sample</strong></h1>`).
fn replace_data_slot_inner(html: &str, attr_marker: &str, replacement: &str) -> String {
    let mut result = String::with_capacity(html.len());
    let mut cursor = 0usize;
    while let Some(rel_idx) = html[cursor..].find(attr_marker) {
        let marker_pos = cursor + rel_idx;
        let open_lt = match html[cursor..marker_pos].rfind('<') {
            Some(rel_lt) => cursor + rel_lt,
            None => break,
        };
        let Some(gt_rel) = html[marker_pos..].find('>') else {
            break;
        };
        let content_start = marker_pos + gt_rel + 1;
        let tag_header = &html[open_lt + 1..content_start - 1];
        if tag_header.trim_end().ends_with('/') {
            // Self-closing tag: nothing inside.
            result.push_str(&html[cursor..content_start]);
            cursor = content_start;
            continue;
        }
        let tag_name = tag_header
            .split(|c: char| c.is_ascii_whitespace() || c == '/')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if tag_name.is_empty() {
            result.push_str(&html[cursor..content_start]);
            cursor = content_start;
            continue;
        }

        // Find the matching closing tag `</tag_name>`, tracking nested same-tag depth.
        let mut depth = 1usize;
        let mut scan = content_start;
        let mut close_start = None;
        while scan < html.len() {
            let Some(lt_rel) = html[scan..].find('<') else {
                break;
            };
            let lt = scan + lt_rel;
            let Some(end_gt_rel) = html[lt..].find('>') else {
                break;
            };
            let gt = lt + end_gt_rel;
            let raw = html[lt + 1..gt].trim();
            if let Some(close_rest) = raw.strip_prefix('/') {
                let cname = close_rest
                    .split(|c: char| c.is_ascii_whitespace())
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if cname == tag_name {
                    depth -= 1;
                    if depth == 0 {
                        close_start = Some(lt);
                        break;
                    }
                }
            } else if !raw.starts_with('!') && !raw.ends_with('/') {
                let oname = raw
                    .split(|c: char| c.is_ascii_whitespace() || c == '/')
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if oname == tag_name {
                    depth += 1;
                }
            }
            scan = gt + 1;
        }

        let Some(inner_end) = close_start else {
            break;
        };
        let inner = &html[content_start..inner_end];
        let normalized_inner = replace_inner_text_preserving_tags(inner, replacement);
        result.push_str(&html[cursor..content_start]);
        result.push_str(&normalized_inner);
        cursor = inner_end;
    }
    result.push_str(&html[cursor..]);
    result
}

/// Replace non-empty text segments inside `inner` HTML with `replacement` once
/// (clearing any subsequent text segments) while preserving all nested tags.
fn replace_inner_text_preserving_tags(inner: &str, replacement: &str) -> String {
    if !inner.contains('<') {
        return replacement.to_string();
    }
    let mut out = String::with_capacity(inner.len() + replacement.len());
    let mut replaced = false;
    let mut i = 0usize;
    while i < inner.len() {
        if inner.as_bytes()[i] == b'<' {
            if let Some(gt_rel) = inner[i..].find('>') {
                out.push_str(&inner[i..=i + gt_rel]);
                i += gt_rel + 1;
            } else {
                out.push_str(&inner[i..]);
                break;
            }
        } else {
            let next_lt = inner[i..].find('<').map(|r| i + r).unwrap_or(inner.len());
            let text_seg = &inner[i..next_lt];
            if !text_seg.trim().is_empty() {
                if !replaced {
                    out.push_str(replacement);
                    replaced = true;
                }
            } else {
                out.push_str(text_seg);
            }
            i = next_lt;
        }
    }
    if !replaced {
        out.push_str(replacement);
    }
    out
}

// ---------------------------------------------------------------------------
// REST sub-router
// ---------------------------------------------------------------------------

struct ReviewErr(Error);

impl From<Error> for ReviewErr {
    fn from(e: Error) -> Self {
        Self(e)
    }
}

impl IntoResponse for ReviewErr {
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

type ReviewResult<T> = std::result::Result<T, ReviewErr>;

#[derive(Deserialize)]
struct IdPath {
    id: Id,
}

#[derive(Deserialize, Default)]
struct ReadinessQuery {
    #[serde(default)]
    version_id: Option<Id>,
}

#[derive(Deserialize)]
struct MirrorDivergenceReq {
    working_content: String,
    #[serde(default)]
    source_content: Option<String>,
}

#[derive(Deserialize)]
struct SyncScrollReq {
    source: ResponsiveVariantPane,
    target: ResponsiveVariantPane,
    source_scroll_top: f64,
}

#[derive(Deserialize)]
struct ReanchorPinsReq {
    after_boxes: BTreeMap<String, LayoutBox>,
    stage: LayoutBox,
    #[serde(default)]
    pins: Option<Vec<ElementAnchoredPin>>,
}

#[derive(Deserialize)]
struct SampleCompareReq {
    left_source: String,
    right_source: String,
    #[serde(default)]
    pack: Option<SampleContentPack>,
}

/// Review helper routes relative to `/api/v1`.
pub fn routes() -> Router<Arc<dyn DesignCtx>> {
    Router::new()
        .route(
            "/design/artifacts/{id}/review/story-refs",
            get(story_refs_route),
        )
        .route(
            "/design/artifacts/{id}/review/approval-readiness",
            get(approval_readiness_route),
        )
        .route(
            "/design/artifacts/{id}/review/mirror-divergence",
            post(mirror_divergence_route),
        )
        .route(
            "/design/artifacts/{id}/review/sync-scroll",
            post(sync_scroll_route),
        )
        .route(
            "/design/artifacts/{id}/review/reanchor-pins",
            post(reanchor_pins_route),
        )
        .route(
            "/design/artifacts/{id}/review/sample-compare",
            post(sample_compare_route),
        )
}

async fn story_refs_route(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
) -> ReviewResult<Response> {
    let svc = ctx.design();
    let art = svc.store().require_artifact(&id).await?;
    ctx.roles()
        .check(&user, &art.workspace_id, WorkspaceRole::Viewer)
        .await?;
    let versions = svc.store().list_versions(&art.id, None, 200, 0).await?;
    let links = svc.store().links_out(&art.id).await?;
    let refs = resolve_story_attachment_refs(&art, &versions, &links);
    Ok(Json(refs).into_response())
}

async fn approval_readiness_route(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
    Query(q): Query<ReadinessQuery>,
) -> ReviewResult<Response> {
    let svc = ctx.design();
    let art = svc.store().require_artifact(&id).await?;
    ctx.roles()
        .check(&user, &art.workspace_id, WorkspaceRole::Viewer)
        .await?;
    let target_vid = q.version_id.or_else(|| art.head_version_id.clone());
    let target_seq = match target_vid.as_deref() {
        Some(vid) => svc.store().get_version(vid).await?.map(|v| v.seq),
        None => art.head_seq,
    };
    let comments = svc
        .store()
        .list_comments(&art.id, &CommentFilter::default())
        .await?;
    let report = evaluate_approval_readiness(&art.id, target_vid.as_deref(), target_seq, &comments);
    Ok(Json(report).into_response())
}

async fn mirror_divergence_route(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
    Json(req): Json<MirrorDivergenceReq>,
) -> ReviewResult<Response> {
    let svc = ctx.design();
    let art = svc.store().require_artifact(&id).await?;
    ctx.roles()
        .check(&user, &art.workspace_id, WorkspaceRole::Viewer)
        .await?;
    let source_content = match req.source_content {
        Some(s) => s,
        None => {
            let (_ver, bytes) = svc.head_content(&art).await?;
            String::from_utf8_lossy(&bytes).into_owned()
        }
    };
    let report = assess_mirror_divergence(&art, &req.working_content, &source_content);
    Ok(Json(report).into_response())
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn round4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    hex::encode(h.finalize())
}

fn count_changed_lines(a: &str, b: &str) -> usize {
    let la: Vec<&str> = a.lines().collect();
    let lb: Vec<&str> = b.lines().collect();
    let max_len = la.len().max(lb.len());
    let mut changed = 0usize;
    for i in 0..max_len {
        if la.get(i) != lb.get(i) {
            changed += 1;
        }
    }
    changed
}

// ---------------------------------------------------------------------------
// Unit tests (OT-34.04 .. OT-34.08, OT-34.12)
// ---------------------------------------------------------------------------

async fn sync_scroll_route(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
    Json(req): Json<SyncScrollReq>,
) -> ReviewResult<Response> {
    let svc = ctx.design();
    let art = svc.store().require_artifact(&id).await?;
    ctx.roles()
        .check(&user, &art.workspace_id, WorkspaceRole::Viewer)
        .await?;
    Ok(Json(sync_responsive_scroll(
        &req.source,
        &req.target,
        req.source_scroll_top,
    ))
    .into_response())
}

async fn reanchor_pins_route(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
    Json(req): Json<ReanchorPinsReq>,
) -> ReviewResult<Response> {
    let svc = ctx.design();
    let art = svc.store().require_artifact(&id).await?;
    ctx.roles()
        .check(&user, &art.workspace_id, WorkspaceRole::Viewer)
        .await?;
    let pins = match req.pins {
        Some(p) => p,
        None => {
            let comments = svc
                .store()
                .list_comments(&art.id, &CommentFilter::default())
                .await?;
            comments
                .into_iter()
                .filter_map(|c| {
                    let pin = c.pin?;
                    let (element_id, local_u, local_v) = pin
                        .frame
                        .as_deref()
                        .and_then(decode_pin_anchor_frame)
                        .map(|(_, el, u, v)| (Some(el), u, v))
                        .unwrap_or((None, 0.5, 0.5));
                    Some(ElementAnchoredPin {
                        comment_id: c.id,
                        version_seq: c.version_seq.unwrap_or(1),
                        stage_x: pin.x,
                        stage_y: pin.y,
                        element_id,
                        local_u,
                        local_v,
                        detached: false,
                    })
                })
                .collect()
        }
    };
    Ok(Json(reanchor_pins_after_move(
        &pins,
        &req.after_boxes,
        &req.stage,
    ))
    .into_response())
}

async fn sample_compare_route(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
    Json(req): Json<SampleCompareReq>,
) -> ReviewResult<Response> {
    let svc = ctx.design();
    let art = svc.store().require_artifact(&id).await?;
    ctx.roles()
        .check(&user, &art.workspace_id, WorkspaceRole::Viewer)
        .await?;
    let pack = req.pack.unwrap_or_else(SampleContentPack::realistic);
    Ok(Json(compare_variants_with_sample_content(
        &req.left_source,
        &req.right_source,
        &pack,
    ))
    .into_response())
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use serde_json::json;

    use super::*;

    fn sample_artifact(source_kind: Option<&str>, adopted: bool) -> DesignArtifact {
        let now = Utc::now();
        DesignArtifact {
            id: "art-1".into(),
            project_id: None,
            workspace_id: "ws-1".into(),
            studio: "site".into(),
            format: "html".into(),
            mime: "text/html".into(),
            title: "Checkout Flow".into(),
            status: "review".into(),
            head_version_id: Some("ver-2".into()),
            head_seq: Some(2),
            approved_version_id: Some("ver-1".into()),
            tags: vec![],
            thumb_blob: None,
            meta: if adopted {
                json!({ "adopted": true })
            } else {
                json!({})
            },
            source_kind: source_kind.map(str::to_string),
            source_id: source_kind.map(|_| "src-99".to_string()),
            created_by: "u-1".into(),
            created_by_kind: "user".into(),
            created_session_id: None,
            created_at: now,
            updated_at: now,
            created_by_name: None,
            last_editor_id: None,
            last_editor_kind: None,
            last_editor_name: None,
            story_ids: vec!["STORY-42".into()],
            created_session_title: None,
        }
    }

    fn sample_versions() -> Vec<DesignVersion> {
        let now = Utc::now();
        vec![
            DesignVersion {
                id: "ver-2".into(),
                artifact_id: "art-1".into(),
                seq: 2,
                parent_version_id: Some("ver-1".into()),
                branch: "main".into(),
                blob_sha256: "b2".into(),
                size_bytes: 200,
                kind: "named".into(),
                author_kind: "user".into(),
                author_id: "u-1".into(),
                session_id: None,
                message: "v2 layout polish".into(),
                provenance: json!({}),
                created_at: now,
                author_name: Some("Alex".into()),
            },
            DesignVersion {
                id: "ver-1".into(),
                artifact_id: "art-1".into(),
                seq: 1,
                parent_version_id: None,
                branch: "main".into(),
                blob_sha256: "b1".into(),
                size_bytes: 180,
                kind: "named".into(),
                author_kind: "user".into(),
                author_id: "u-1".into(),
                session_id: None,
                message: "v1 approved baseline".into(),
                provenance: json!({}),
                created_at: now,
                author_name: Some("Alex".into()),
            },
        ]
    }

    #[test]
    fn ot_34_04_story_attachment_version_ref_and_cancelled_edit() {
        let art = sample_artifact(None, false);
        let versions = sample_versions();
        let link = DesignLink {
            id: "lnk-1".into(),
            src_artifact_id: "art-1".into(),
            src_version_id: Some("ver-1".into()),
            src_node: None,
            dst_kind: "story".into(),
            dst_id: "STORY-42".into(),
            dst_node: None,
            rel: "implements".into(),
            policy: "pinned".into(),
            pinned_version_id: Some("ver-1".into()),
            origin: "explicit".into(),
            broken: false,
            meta: json!({}),
            created_by: "u-1".into(),
            created_at: Utc::now(),
        };

        let refs = resolve_story_attachment_refs(&art, &versions, std::slice::from_ref(&link));
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].referenced_seq, Some(1));
        assert_eq!(refs[0].head_seq, Some(2));
        assert!(refs[0].is_behind_head);
        assert_eq!(refs[0].prior_versions_accessible, vec![1, 2]);

        // Stage a draft edit to retarget to v2, then cancel -> preserves v1 pin.
        let mut draft = StoryRefEditDraft::begin(&link.policy, link.pinned_version_id.clone());
        draft.stage_change("pinned", Some("ver-2".into()));
        let (policy_after_cancel, pinned_after_cancel) = draft.cancel();
        assert_eq!(policy_after_cancel, "pinned");
        assert_eq!(pinned_after_cancel.as_deref(), Some("ver-1"));
        assert!(draft.cancelled);
    }

    #[test]
    fn ot_34_05_responsive_variants_sync_scroll_positions() {
        let phone_v1 = ResponsiveVariantPane {
            label: "Phone v1".into(),
            version_seq: 1,
            viewport_width: 390,
            viewport_height: 800,
            content_height: 2400.0,
            anchors: vec![
                ScrollSectionAnchor {
                    id: "hero".into(),
                    top_px: 0.0,
                    height_px: 600.0,
                },
                ScrollSectionAnchor {
                    id: "pricing".into(),
                    top_px: 600.0,
                    height_px: 1000.0,
                },
            ],
        };
        let desktop_v2 = ResponsiveVariantPane {
            label: "Desktop v2".into(),
            version_seq: 2,
            viewport_width: 1280,
            viewport_height: 800,
            content_height: 1800.0,
            anchors: vec![
                ScrollSectionAnchor {
                    id: "hero".into(),
                    top_px: 0.0,
                    height_px: 400.0,
                },
                ScrollSectionAnchor {
                    id: "pricing".into(),
                    top_px: 400.0,
                    height_px: 600.0,
                },
            ],
        };

        // Midpoint of pricing section on phone (600 + 500 = 1100) maps to midpoint on desktop (400 + 300 = 700).
        let synced = sync_responsive_scroll(&phone_v1, &desktop_v2, 1100.0);
        assert_eq!(synced.mode, "anchor");
        assert_eq!(synced.matched_anchor_id.as_deref(), Some("pricing"));
        assert_eq!(synced.target_scroll_top, 700.0);
    }

    #[test]
    fn ot_34_06_annotation_pins_stay_anchored_after_element_move() {
        let stage = LayoutBox {
            x: 0.0,
            y: 0.0,
            width: 1000.0,
            height: 800.0,
        };
        let btn_v1 = LayoutBox {
            x: 100.0,
            y: 200.0,
            width: 200.0,
            height: 80.0,
        };
        let pin = CommentPin {
            x: 0.2, // 200px -> center X of btn_v1
            y: 0.3, // 240px -> center Y of btn_v1
            frame: None,
        };
        let anchored_v1 = anchor_pin_to_element("c-1", 1, &pin, "cta-btn", &btn_v1, &stage);
        assert_eq!(anchored_v1.local_u, 0.5);
        assert_eq!(anchored_v1.local_v, 0.5);

        let encoded = encode_pin_anchor_frame(
            Some("hero"),
            "cta-btn",
            anchored_v1.local_u,
            anchored_v1.local_v,
        );
        let decoded = decode_pin_anchor_frame(&encoded).expect("decode anchor");
        assert_eq!(decoded.0.as_deref(), Some("hero"));
        assert_eq!(decoded.1, "cta-btn");

        // In v2, the button moved to (500, 400).
        let mut boxes_v2 = BTreeMap::new();
        boxes_v2.insert(
            "cta-btn".to_string(),
            LayoutBox {
                x: 500.0,
                y: 400.0,
                width: 200.0,
                height: 80.0,
            },
        );
        let moved = reanchor_pins_after_move(std::slice::from_ref(&anchored_v1), &boxes_v2, &stage);
        assert!(!moved[0].detached);
        assert_eq!(moved[0].stage_x, 0.6); // (500 + 100) / 1000
        assert_eq!(moved[0].stage_y, 0.55); // (400 + 40) / 800
                                            // Original v1 pin remains intact.
        assert_eq!(anchored_v1.stage_x, 0.2);
        assert_eq!(anchored_v1.stage_y, 0.3);
    }

    #[test]
    fn ot_34_07_unresolved_feedback_carried_into_approval() {
        let now = Utc::now();
        let open_v1 = DesignComment {
            id: "c-v1".into(),
            artifact_id: "art-1".into(),
            workspace_id: "ws-1".into(),
            version_id: Some("ver-1".into()),
            version_seq: Some(1),
            parent_id: None,
            author_kind: "user".into(),
            author_id: "u-2".into(),
            author_name: "Maya".into(),
            session_id: None,
            body: "Increase CTA contrast in dark mode".into(),
            pin: Some(CommentPin {
                x: 0.4,
                y: 0.5,
                frame: None,
            }),
            pin_3d: None,
            resolved: false,
            resolved_by: None,
            resolved_by_name: None,
            resolved_at: None,
            edited_at: None,
            created_at: now,
            updated_at: now,
        };
        let resolved_v2 = DesignComment {
            id: "c-v2".into(),
            version_id: Some("ver-2".into()),
            version_seq: Some(2),
            resolved: true,
            body: "Fixed spacing".into(),
            ..open_v1.clone()
        };

        let report =
            evaluate_approval_readiness("art-1", Some("ver-2"), Some(2), &[open_v1, resolved_v2]);
        assert!(!report.can_approve_cleanly);
        assert_eq!(report.open_thread_count, 1);
        assert_eq!(report.carried_over_count, 1);
        assert_eq!(report.resolved_thread_count, 1);
        assert!(report.unresolved_threads[0].carried_from_prior_version);
    }

    #[test]
    fn ot_34_08_warn_when_editing_mirror_diverges_from_source() {
        let mirror = sample_artifact(Some("canvas_scene"), false);
        let source_v1 = "a -> b\nb -> c\n";
        let edited_v2 = "a -> b\nb -> d\n";
        let div = assess_mirror_divergence(&mirror, edited_v2, source_v1);
        assert!(div.is_mirror);
        assert!(div.diverges_from_source);
        assert_eq!(div.severity, "blocking");
        assert_eq!(div.changed_lines, 1);
        assert!(div.warning.is_some());

        // Cancelling the edit keeps working copy equal to source -> zero divergence.
        let after_cancel = assess_mirror_divergence(&mirror, source_v1, source_v1);
        assert!(!after_cancel.diverges_from_source);
        assert_eq!(after_cancel.severity, "none");
    }

    #[test]
    fn ot_34_12_compare_variants_with_consistent_sample_content() {
        let v1 = r#"<section class="card"><h1 data-slot="title">Draft A</h1><button>{{cta_primary}}</button></section>"#;
        let v2 = r#"<section class="card"><h1 data-slot="title">Completely Different Copy</h1><button>{{cta_primary}}</button></section>"#;
        let pack = SampleContentPack::realistic();
        let cmp = compare_variants_with_sample_content(v1, v2, &pack);
        assert!(cmp.structurally_identical_after_normalization);
        assert_eq!(cmp.changed_lines_after_normalization, 0);
        assert!(cmp.slots_applied_left.contains(&"title".to_string()));
        assert!(cmp.slots_applied_right.contains(&"cta_primary".to_string()));

        // Nested inline markup inside a data-slot must be normalized cleanly
        // through the matching close tag without leaking original text!
        let nested_a = r#"<section><h1 data-slot="title"><strong>One</strong></h1><footer>Keep</footer></section>"#;
        let nested_b = r#"<section><h1 data-slot="title"><strong>Two</strong></h1><footer>Keep</footer></section>"#;
        let nested_cmp = compare_variants_with_sample_content(nested_a, nested_b, &pack);
        assert!(
            nested_cmp.structurally_identical_after_normalization,
            "left={} right={}",
            nested_cmp.left_normalized, nested_cmp.right_normalized
        );
        assert!(!nested_cmp.left_normalized.contains("One"));
        assert!(!nested_cmp.right_normalized.contains("Two"));
        assert!(nested_cmp
            .left_normalized
            .contains("<strong>Launch faster with shared design tokens</strong>"));
        assert!(nested_cmp.left_normalized.contains("<footer>Keep</footer>"));
    }

    #[test]
    fn ot_34_04_adopted_imported_story_attachment_resolves_actual_source_version() {
        let mut art = sample_artifact(Some("product_attachment"), true);
        art.meta = serde_json::json!({
            "imported_from": {
                "kind": "product_attachment",
                "id": "att-1",
                "story_id": "STORY-42",
                "source_sha256": "sha-v1"
            }
        });
        let now = chrono::Utc::now();
        let v1 = DesignVersion {
            id: "ver-1".into(),
            artifact_id: art.id.clone(),
            seq: 1,
            parent_version_id: None,
            kind: "import".into(),
            branch: "main".into(),
            blob_sha256: "sha-v1".into(),
            size_bytes: 100,
            message: "Imported from story".into(),
            author_kind: "system".into(),
            author_id: "import".into(),
            session_id: None,
            provenance: json!({}),
            author_name: None,
            created_at: now,
        };
        let v2 = DesignVersion {
            id: "ver-2".into(),
            artifact_id: art.id.clone(),
            seq: 2,
            parent_version_id: Some("ver-1".into()),
            kind: "commit".into(),
            branch: "main".into(),
            blob_sha256: "sha-v2-local-edit".into(),
            size_bytes: 120,
            message: "Local Design Hall edit".into(),
            author_kind: "user".into(),
            author_id: "u1".into(),
            session_id: None,
            provenance: json!({}),
            author_name: None,
            created_at: now,
        };
        let link = DesignLink {
            id: "link-1".into(),
            src_artifact_id: art.id.clone(),
            src_version_id: Some("ver-1".into()),
            src_node: None,
            rel: "attached_to".into(),
            dst_kind: "story".into(),
            dst_id: "STORY-42".into(),
            dst_node: None,
            policy: "follow_latest".into(),
            pinned_version_id: None,
            origin: "explicit".into(),
            broken: false,
            meta: json!({}),
            created_by: "u1".into(),
            created_at: now,
        };

        let refs = resolve_story_attachment_refs(&art, &[v1, v2], &[link]);
        assert_eq!(refs.len(), 1);
        assert_eq!(
            refs[0].referenced_seq,
            Some(1),
            "story attachment still holds v1, not Hall head v2"
        );
        assert_eq!(refs[0].source_attachment_seq, Some(1));
        assert_eq!(refs[0].policy_seq, Some(2));
        assert_eq!(refs[0].head_seq, Some(2));
        assert!(refs[0].is_behind_head);
        assert!(refs[0].summary.contains("v1") && refs[0].summary.contains("v2"));
    }
}
