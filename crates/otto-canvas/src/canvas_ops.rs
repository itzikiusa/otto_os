//! Canvas Studio focused workflow operations:
//! - OT-34.23: Preview changes to a D2 diagram before replacing its source
//! - OT-34.24: Preserve manual Canvas node positions during partial regeneration
//! - OT-34.25: Link a selected Canvas region to a specific review discussion

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// OT-34.23 — Preview changes to a D2 diagram before replacing its source
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct D2LineChange {
    pub line_number: usize,
    /// `added` | `removed` | `modified`.
    pub kind: String,
    pub before: Option<String>,
    pub after: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct D2ChangePreview {
    pub current_version_seq: i64,
    pub has_changes: bool,
    pub added_nodes: Vec<String>,
    pub removed_nodes: Vec<String>,
    pub added_edges: Vec<String>,
    pub removed_edges: Vec<String>,
    pub line_changes: Vec<D2LineChange>,
    pub balanced_braces: bool,
    pub warnings: Vec<String>,
}

/// Non-destructive D2 diagram edit preview session: preview proposed D2 source,
/// apply to commit the next version, or cancel to preserve the working copy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct D2EditPreviewSession {
    pub current_version_seq: i64,
    pub working_source: String,
    pub proposed_source: Option<String>,
    pub version_history: BTreeMap<i64, String>,
}

impl D2EditPreviewSession {
    pub fn new(initial_version_seq: i64, initial_source: &str) -> Self {
        let mut history = BTreeMap::new();
        history.insert(initial_version_seq, initial_source.to_string());
        Self {
            current_version_seq: initial_version_seq,
            working_source: initial_source.to_string(),
            proposed_source: None,
            version_history: history,
        }
    }

    pub fn stage_preview(&mut self, proposed: &str) -> D2ChangePreview {
        self.proposed_source = Some(proposed.to_string());
        preview_d2_changes(self.current_version_seq, &self.working_source, proposed)
    }

    /// Cancel the staged preview — working copy and prior versions remain untouched.
    pub fn cancel_preview(&mut self) -> &str {
        self.proposed_source = None;
        &self.working_source
    }

    /// Apply the staged preview, advancing to a new version while retaining
    /// prior versions in `version_history`.
    pub fn apply_preview(&mut self) -> Option<i64> {
        let next = self.proposed_source.take()?;
        let next_seq = self.current_version_seq + 1;
        self.working_source = next.clone();
        self.current_version_seq = next_seq;
        self.version_history.insert(next_seq, next);
        Some(next_seq)
    }

    pub fn version(&self, seq: i64) -> Option<&str> {
        self.version_history.get(&seq).map(String::as_str)
    }
}

/// Build a semantic & line-level preview diff between current and proposed D2
/// diagram sources before replacing the scene source.
pub fn preview_d2_changes(
    current_version_seq: i64,
    current_source: &str,
    proposed_source: &str,
) -> D2ChangePreview {
    let (cur_nodes, cur_edges) = extract_d2_symbols(current_source);
    let (new_nodes, new_edges) = extract_d2_symbols(proposed_source);

    let added_nodes: Vec<String> = new_nodes.difference(&cur_nodes).cloned().collect();
    let removed_nodes: Vec<String> = cur_nodes.difference(&new_nodes).cloned().collect();
    let added_edges: Vec<String> = new_edges.difference(&cur_edges).cloned().collect();
    let removed_edges: Vec<String> = cur_edges.difference(&new_edges).cloned().collect();

    let cur_lines: Vec<&str> = current_source.lines().collect();
    let new_lines: Vec<&str> = proposed_source.lines().collect();
    let max_lines = cur_lines.len().max(new_lines.len());
    let mut line_changes = Vec::new();
    for i in 0..max_lines {
        match (cur_lines.get(i), new_lines.get(i)) {
            (Some(a), Some(b)) if a != b => line_changes.push(D2LineChange {
                line_number: i + 1,
                kind: "modified".into(),
                before: Some((*a).to_string()),
                after: Some((*b).to_string()),
            }),
            (None, Some(b)) => line_changes.push(D2LineChange {
                line_number: i + 1,
                kind: "added".into(),
                before: None,
                after: Some((*b).to_string()),
            }),
            (Some(a), None) => line_changes.push(D2LineChange {
                line_number: i + 1,
                kind: "removed".into(),
                before: Some((*a).to_string()),
                after: None,
            }),
            _ => {}
        }
    }

    let balanced_braces = braces_balanced(proposed_source);
    let mut warnings = Vec::new();
    if !balanced_braces {
        warnings.push("Proposed D2 source has unbalanced `{` / `}` braces.".into());
    }
    if proposed_source.trim().is_empty() && !current_source.trim().is_empty() {
        warnings.push("Proposed change clears the entire D2 diagram.".into());
    }

    D2ChangePreview {
        current_version_seq,
        has_changes: current_source != proposed_source,
        added_nodes,
        removed_nodes,
        added_edges,
        removed_edges,
        line_changes,
        balanced_braces,
        warnings,
    }
}

fn extract_d2_symbols(src: &str) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut nodes = BTreeSet::new();
    let mut edges = BTreeSet::new();
    for raw in src.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() || line == "}" || line == "{" {
            continue;
        }
        if let Some(op) = ["<->", "->", "<-", "--"]
            .iter()
            .find(|op| line.contains(**op))
        {
            let edge_sig = line.split(':').next().unwrap_or(line).trim().to_string();
            edges.insert(edge_sig.clone());
            for part in edge_sig.split(*op) {
                let id = part.trim().trim_end_matches('{').trim();
                if !id.is_empty() {
                    nodes.insert(id.to_string());
                }
            }
        } else if let Some((lhs, _)) = line.split_once(':') {
            let id = lhs.trim().trim_end_matches('{').trim();
            if !id.is_empty() && !id.starts_with("style.") {
                nodes.insert(id.to_string());
            }
        } else {
            let id = line.trim_end_matches('{').trim();
            if !id.is_empty() {
                nodes.insert(id.to_string());
            }
        }
    }
    (nodes, edges)
}

fn braces_balanced(src: &str) -> bool {
    let mut depth = 0i32;
    for ch in src.chars() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            _ => {}
        }
    }
    depth == 0
}

// ---------------------------------------------------------------------------
// OT-34.24 — Preserve manual Canvas node positions during partial regeneration
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanvasNodeGeom {
    pub id: String,
    pub label: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    #[serde(default)]
    pub manually_positioned: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PartialRegenMergeResult {
    pub merged_nodes: Vec<CanvasNodeGeom>,
    pub preserved_ids: Vec<String>,
    pub repositioned_ids: Vec<String>,
    pub added_ids: Vec<String>,
    pub removed_ids: Vec<String>,
}

/// Merge a partial Canvas regeneration into the current board while preserving
/// exact `(x, y)` coordinates of every manually positioned (or explicitly
/// pinned) node. Matches by `id` first, then falls back to `label` if the
/// generator renamed the internal id. Newly generated nodes that collide with a
/// preserved node are shifted cleanly downward so nothing overlaps.
pub fn preserve_manual_node_positions(
    current: &[CanvasNodeGeom],
    regenerated: &[CanvasNodeGeom],
    pinned_ids: &[&str],
) -> PartialRegenMergeResult {
    let pinned: BTreeSet<&str> = pinned_ids.iter().copied().collect();
    let by_id: BTreeMap<&str, &CanvasNodeGeom> =
        current.iter().map(|n| (n.id.as_str(), n)).collect();
    let by_label: BTreeMap<&str, &CanvasNodeGeom> =
        current.iter().map(|n| (n.label.as_str(), n)).collect();

    let mut merged = Vec::with_capacity(regenerated.len());
    let mut preserved_ids = Vec::new();
    let mut repositioned_ids = Vec::new();
    let mut added_ids = Vec::new();
    let mut matched_current_ids = BTreeSet::new();

    for regen in regenerated {
        let existing = by_id
            .get(regen.id.as_str())
            .copied()
            .or_else(|| by_label.get(regen.label.as_str()).copied());

        if let Some(prev) = existing {
            matched_current_ids.insert(prev.id.as_str());
            let should_preserve = prev.manually_positioned
                || pinned.contains(prev.id.as_str())
                || pinned.contains(regen.id.as_str());
            if should_preserve {
                preserved_ids.push(regen.id.clone());
                merged.push(CanvasNodeGeom {
                    id: regen.id.clone(),
                    label: regen.label.clone(),
                    x: prev.x,
                    y: prev.y,
                    width: prev.width,
                    height: prev.height,
                    manually_positioned: true,
                });
            } else {
                repositioned_ids.push(regen.id.clone());
                merged.push(regen.clone());
            }
        } else {
            added_ids.push(regen.id.clone());
            merged.push(regen.clone());
        }
    }

    // Resolve overlaps for newly added non-manual nodes against preserved nodes.
    let preserved_boxes: Vec<(f64, f64, f64, f64)> = merged
        .iter()
        .filter(|n| n.manually_positioned)
        .map(|n| (n.x, n.y, n.width, n.height))
        .collect();

    for node in &mut merged {
        if node.manually_positioned {
            continue;
        }
        let mut guard = 0usize;
        while guard < 16 && overlaps_any(node, &preserved_boxes) {
            node.y += node.height.max(60.0) + 24.0;
            guard += 1;
        }
    }

    let removed_ids: Vec<String> = current
        .iter()
        .filter(|n| !matched_current_ids.contains(n.id.as_str()))
        .map(|n| n.id.clone())
        .collect();

    PartialRegenMergeResult {
        merged_nodes: merged,
        preserved_ids,
        repositioned_ids,
        added_ids,
        removed_ids,
    }
}

/// Extract shape nodes from an Excalidraw JSON source string (`{ "elements": [...] }`)
/// along with any manual-position pins recorded in `base_doc["manual_positions"]` or
/// `el["customData"]["manuallyPositioned"]`.
fn extract_excalidraw_nodes(source: &str, manual_ids: &BTreeSet<String>) -> Vec<CanvasNodeGeom> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(source) else {
        return Vec::new();
    };
    let Some(elements) = val.get("elements").and_then(|e| e.as_array()) else {
        return Vec::new();
    };
    // Build containerId -> text label lookup for bound labels.
    let mut bound_labels: BTreeMap<&str, String> = BTreeMap::new();
    for el in elements {
        if el.get("isDeleted").and_then(|v| v.as_bool()) == Some(true) {
            continue;
        }
        if let (Some(cid), Some(txt)) = (
            el.get("containerId").and_then(|v| v.as_str()),
            el.get("text").and_then(|v| v.as_str()),
        ) {
            if !txt.trim().is_empty() {
                bound_labels.insert(cid, txt.trim().to_string());
            }
        }
    }

    let mut nodes = Vec::new();
    for el in elements {
        if el.get("isDeleted").and_then(|v| v.as_bool()) == Some(true) {
            continue;
        }
        let kind = el.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if matches!(kind, "arrow" | "line" | "freedraw") {
            continue;
        }
        if kind == "text" && el.get("containerId").and_then(|v| v.as_str()).is_some() {
            continue;
        }
        let Some(id) = el.get("id").and_then(|v| v.as_str()) else {
            continue;
        };
        let (Some(x), Some(y)) = (
            el.get("x").and_then(|v| v.as_f64()),
            el.get("y").and_then(|v| v.as_f64()),
        ) else {
            continue;
        };
        let width = el.get("width").and_then(|v| v.as_f64()).unwrap_or(120.0);
        let height = el.get("height").and_then(|v| v.as_f64()).unwrap_or(60.0);
        let label = bound_labels
            .get(id)
            .cloned()
            .or_else(|| {
                el.get("text")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| id.to_string());
        let flagged = manual_ids.contains(id)
            || el
                .get("customData")
                .and_then(|c| c.get("manuallyPositioned"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
        nodes.push(CanvasNodeGeom {
            id: id.to_string(),
            label,
            x,
            y,
            width,
            height,
            manually_positioned: flagged,
        });
    }
    nodes
}

/// Merge a regenerated Excalidraw `source` JSON string against the previous scene
/// document (`base_doc`), preserving exact `(x, y)` coordinates of manually
/// positioned nodes and shifting colliding newly generated nodes so nothing
/// overlaps. Returns the merged JSON string (or `next_source` unchanged if not
/// an Excalidraw elements object or if no nodes were manually positioned).
pub fn merge_excalidraw_source_preserving_manual_positions(
    base_doc: &serde_json::Value,
    next_source: &str,
) -> String {
    let Some(prev_source) = base_doc.get("source").and_then(|v| v.as_str()) else {
        return next_source.to_string();
    };
    let mut manual_ids: BTreeSet<String> = BTreeSet::new();
    if let Some(arr) = base_doc.get("manual_positions").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(id) = item.as_str() {
                manual_ids.insert(id.to_string());
            }
        }
    } else if let Some(obj) = base_doc.get("manual_positions").and_then(|v| v.as_object()) {
        for k in obj.keys() {
            manual_ids.insert(k.clone());
        }
    }

    let current_nodes = extract_excalidraw_nodes(prev_source, &manual_ids);
    if !current_nodes.iter().any(|n| n.manually_positioned) {
        return next_source.to_string();
    }
    let regen_nodes = extract_excalidraw_nodes(next_source, &BTreeSet::new());
    if regen_nodes.is_empty() {
        return next_source.to_string();
    }
    let pinned_refs: Vec<&str> = manual_ids.iter().map(String::as_str).collect();
    let merged = preserve_manual_node_positions(&current_nodes, &regen_nodes, &pinned_refs);

    let Ok(mut next_val) = serde_json::from_str::<serde_json::Value>(next_source) else {
        return next_source.to_string();
    };
    let Some(elements) = next_val.get_mut("elements").and_then(|v| v.as_array_mut()) else {
        return next_source.to_string();
    };
    let merged_by_id: BTreeMap<&str, &CanvasNodeGeom> = merged
        .merged_nodes
        .iter()
        .map(|n| (n.id.as_str(), n))
        .collect();

    // Track dx/dy per container so bound text labels move with their container!
    let mut deltas: BTreeMap<String, (f64, f64)> = BTreeMap::new();
    for el in elements.iter_mut() {
        let Some(id) = el.get("id").and_then(|v| v.as_str()).map(str::to_string) else {
            continue;
        };
        if let Some(m) = merged_by_id.get(id.as_str()) {
            let old_x = el.get("x").and_then(|v| v.as_f64()).unwrap_or(m.x);
            let old_y = el.get("y").and_then(|v| v.as_f64()).unwrap_or(m.y);
            let dx = m.x - old_x;
            let dy = m.y - old_y;
            if dx.abs() > 1e-6 || dy.abs() > 1e-6 {
                deltas.insert(id.clone(), (dx, dy));
            }
            if let Some(obj) = el.as_object_mut() {
                obj.insert("x".into(), serde_json::json!(m.x));
                obj.insert("y".into(), serde_json::json!(m.y));
                if m.manually_positioned {
                    let cd = obj
                        .entry("customData")
                        .or_insert_with(|| serde_json::json!({}));
                    if let Some(cd_obj) = cd.as_object_mut() {
                        cd_obj.insert("manuallyPositioned".into(), serde_json::json!(true));
                    }
                }
            }
        }
    }
    if !deltas.is_empty() {
        for el in elements.iter_mut() {
            if let Some(cid) = el.get("containerId").and_then(|v| v.as_str()) {
                if let Some(&(dx, dy)) = deltas.get(cid) {
                    let ox = el.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
                    let oy = el.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
                    if let Some(obj) = el.as_object_mut() {
                        obj.insert("x".into(), serde_json::json!(ox + dx));
                        obj.insert("y".into(), serde_json::json!(oy + dy));
                    }
                }
            }
        }
    }

    serde_json::to_string(&next_val).unwrap_or_else(|_| next_source.to_string())
}

fn overlaps_any(node: &CanvasNodeGeom, boxes: &[(f64, f64, f64, f64)]) -> bool {
    const PAD: f64 = 12.0;
    boxes.iter().any(|&(bx, by, bw, bh)| {
        node.x < bx + bw + PAD
            && node.x + node.width + PAD > bx
            && node.y < by + bh + PAD
            && node.y + node.height + PAD > by
    })
}

// ---------------------------------------------------------------------------
// OT-34.25 — Link a selected Canvas region to a specific review discussion
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanvasRegionBounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanvasRegionDiscussionLink {
    pub link_id: String,
    pub scene_id: String,
    pub version_seq: i64,
    /// Stable saved Canvas revision ID (`canvas_scene_versions.id`) bound to this region link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_id: Option<String>,
    pub discussion_id: String,
    pub discussion_title: String,
    pub region: CanvasRegionBounds,
    pub node_ids: Vec<String>,
    pub note: String,
    pub deep_link_uri: String,
}

/// Format a stable deep link URI binding a Canvas scene version + selected
/// region bounding box to a specific review discussion.
pub fn format_region_deep_link(
    scene_id: &str,
    version_seq: i64,
    region: &CanvasRegionBounds,
    discussion_id: &str,
) -> String {
    format_region_deep_link_with_revision(scene_id, version_seq, None, region, discussion_id)
}

/// Format a deep link URI optionally embedding the stable saved revision ID (`&rev=<id>`).
pub fn format_region_deep_link_with_revision(
    scene_id: &str,
    version_seq: i64,
    version_id: Option<&str>,
    region: &CanvasRegionBounds,
    discussion_id: &str,
) -> String {
    let base = format!(
        "otto://canvas/{scene_id}@v{version_seq}#region={:.1},{:.1},{:.1},{:.1}&discussion={discussion_id}",
        region.x, region.y, region.width, region.height
    );
    match version_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(vid) => format!("{base}&rev={vid}"),
        None => base,
    }
}

/// Create a validated link between a selected Canvas region and a review
/// discussion. Rejects empty region bounds or blank discussion IDs.
#[allow(clippy::too_many_arguments)]
pub fn create_region_discussion_link(
    link_id: &str,
    scene_id: &str,
    version_seq: i64,
    discussion_id: &str,
    discussion_title: &str,
    region: CanvasRegionBounds,
    node_ids: Vec<String>,
    note: &str,
) -> Result<CanvasRegionDiscussionLink, String> {
    create_region_discussion_link_with_revision(
        link_id,
        scene_id,
        version_seq,
        None,
        discussion_id,
        discussion_title,
        region,
        node_ids,
        note,
    )
}

/// Create a validated link bound to a specific saved Canvas revision ID.
#[allow(clippy::too_many_arguments)]
pub fn create_region_discussion_link_with_revision(
    link_id: &str,
    scene_id: &str,
    version_seq: i64,
    version_id: Option<String>,
    discussion_id: &str,
    discussion_title: &str,
    region: CanvasRegionBounds,
    node_ids: Vec<String>,
    note: &str,
) -> Result<CanvasRegionDiscussionLink, String> {
    if discussion_id.trim().is_empty() {
        return Err("discussion_id cannot be empty".into());
    }
    if !(region.width.is_finite()
        && region.height.is_finite()
        && region.width > 0.0
        && region.height > 0.0)
    {
        return Err("selected Canvas region must have positive width and height".into());
    }
    let clean_vid = version_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let deep_link_uri = format_region_deep_link_with_revision(
        scene_id,
        version_seq,
        clean_vid.as_deref(),
        &region,
        discussion_id.trim(),
    );
    Ok(CanvasRegionDiscussionLink {
        link_id: link_id.to_string(),
        scene_id: scene_id.to_string(),
        version_seq,
        version_id: clean_vid,
        discussion_id: discussion_id.trim().to_string(),
        discussion_title: discussion_title.trim().to_string(),
        region,
        node_ids,
        note: note.trim().to_string(),
        deep_link_uri,
    })
}

/// Non-destructive draft manager for Canvas region links so cancelling link
/// creation leaves the working board and existing v1/v2 links intact.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CanvasRegionLinkRegistry {
    pub committed: Vec<CanvasRegionDiscussionLink>,
    pub draft: Option<CanvasRegionDiscussionLink>,
}

impl CanvasRegionLinkRegistry {
    pub fn stage_draft(&mut self, link: CanvasRegionDiscussionLink) {
        self.draft = Some(link);
    }

    pub fn cancel_draft(&mut self) {
        self.draft = None;
    }

    pub fn commit_draft(&mut self) -> Option<CanvasRegionDiscussionLink> {
        let link = self.draft.take()?;
        self.committed.push(link.clone());
        Some(link)
    }

    pub fn links_for_version(&self, version_seq: i64) -> Vec<&CanvasRegionDiscussionLink> {
        self.committed
            .iter()
            .filter(|l| l.version_seq == version_seq)
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Unit tests (OT-34.23 .. OT-34.25)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ot_34_23_preview_d2_changes_and_cancel_preserves_working_copy() {
        let v1 = "api -> db: query\n";
        let v2 = "api -> cache: lookup\ncache -> db: miss\n";

        let mut session = D2EditPreviewSession::new(1, v1);
        let preview = session.stage_preview(v2);
        assert!(preview.has_changes);
        assert!(preview.balanced_braces);
        assert!(preview.added_nodes.contains(&"cache".to_string()));
        assert!(!preview.line_changes.is_empty());

        // Cancel first -> working copy stays at v1.
        let after_cancel = session.cancel_preview();
        assert_eq!(after_cancel, v1);
        assert_eq!(session.current_version_seq, 1);

        // Now stage and apply -> commits v2 while v1 stays accessible.
        session.stage_preview(v2);
        let new_seq = session.apply_preview();
        assert_eq!(new_seq, Some(2));
        assert_eq!(session.version(1), Some(v1));
        assert_eq!(session.version(2), Some(v2));
    }

    #[test]
    fn ot_34_24_preserve_manual_canvas_node_positions_on_partial_regen() {
        let v1 = vec![
            CanvasNodeGeom {
                id: "n-auth".into(),
                label: "Auth Service".into(),
                x: 420.0,
                y: 260.0,
                width: 180.0,
                height: 80.0,
                manually_positioned: true,
            },
            CanvasNodeGeom {
                id: "n-db".into(),
                label: "Postgres".into(),
                x: 100.0,
                y: 100.0,
                width: 160.0,
                height: 70.0,
                manually_positioned: false,
            },
        ];
        // Partial regeneration proposes new auto-layout coords + adds a Cache node colliding with Auth.
        let regen = vec![
            CanvasNodeGeom {
                id: "n-auth".into(),
                label: "Auth Service".into(),
                x: 20.0,
                y: 20.0,
                width: 180.0,
                height: 80.0,
                manually_positioned: false,
            },
            CanvasNodeGeom {
                id: "n-db".into(),
                label: "Postgres".into(),
                x: 120.0,
                y: 140.0,
                width: 160.0,
                height: 70.0,
                manually_positioned: false,
            },
            CanvasNodeGeom {
                id: "n-cache".into(),
                label: "Redis Cache".into(),
                x: 420.0,
                y: 260.0,
                width: 160.0,
                height: 70.0,
                manually_positioned: false,
            },
        ];

        let merged = preserve_manual_node_positions(&v1, &regen, &[]);
        assert_eq!(merged.preserved_ids, vec!["n-auth"]);
        assert_eq!(merged.repositioned_ids, vec!["n-db"]);
        assert_eq!(merged.added_ids, vec!["n-cache"]);

        let auth = merged
            .merged_nodes
            .iter()
            .find(|n| n.id == "n-auth")
            .unwrap();
        assert_eq!(auth.x, 420.0);
        assert_eq!(auth.y, 260.0);
        assert!(auth.manually_positioned);

        // Newly added node was shifted so it does not overlap the preserved Auth node.
        let cache = merged
            .merged_nodes
            .iter()
            .find(|n| n.id == "n-cache")
            .unwrap();
        assert!(cache.y > 260.0);
    }

    #[test]
    fn ot_34_25_link_canvas_region_to_review_discussion_with_cancel() {
        let mut reg = CanvasRegionLinkRegistry::default();
        let v1_link = create_region_discussion_link(
            "rl-1",
            "scene-7",
            1,
            "disc-101",
            "Retry backoff debate",
            CanvasRegionBounds {
                x: 120.0,
                y: 80.0,
                width: 320.0,
                height: 200.0,
            },
            vec!["n-auth".into()],
            "Review error path inside selected region",
        )
        .expect("valid v1 link");
        reg.stage_draft(v1_link.clone());
        assert!(reg.commit_draft().is_some());

        // Stage a v2 link and cancel -> v1 link preserved, draft cleared.
        let v2_draft = create_region_discussion_link(
            "rl-2",
            "scene-7",
            2,
            "disc-202",
            "Cache invalidation",
            CanvasRegionBounds {
                x: 400.0,
                y: 200.0,
                width: 240.0,
                height: 160.0,
            },
            vec!["n-cache".into()],
            "Draft note",
        )
        .expect("valid v2 draft");
        reg.stage_draft(v2_draft);
        reg.cancel_draft();
        assert!(reg.draft.is_none());
        assert_eq!(reg.committed.len(), 1);
        assert_eq!(reg.links_for_version(1).len(), 1);
        assert!(v1_link.deep_link_uri.contains(
            "otto://canvas/scene-7@v1#region=120.0,80.0,320.0,200.0&discussion=disc-101"
        ));
    }
}
