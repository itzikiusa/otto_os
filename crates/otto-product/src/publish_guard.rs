//! Optimistic-concurrency guard & structured 3-way merge for publishing a
//! rewrite back to Jira / Confluence (OT-32.02).
//!
//! Confluence pages carry a `version` Otto records at sync time and checks
//! before it overwrites the page. Jira descriptions have no such number, and
//! the issue's `fields.updated` moves on every comment (Otto's own posted
//! questions included), which would make every publish after "Post questions"
//! a false conflict. So the base is the description itself: the Markdown Otto
//! last saw (recorded in the newest `source` / `published` row's `raw_json`)
//! is compared with the live description, converted by the same ADF→Markdown
//! path, right before the overwrite.
//!
//! When the remote changed since the saved base, [`three_way_merge_markdown`]
//! performs a structured block/paragraph 3-way merge (`base`, `local`,
//! `remote`): disjoint section edits are cleanly auto-merged, while concurrent
//! edits to the same region produce explicit [`MergeConflictHunk`] entries and
//! block publishing until reviewed.
//!
//! A `published` row with no description means Otto does NOT know what Jira
//! holds (the re-read after the write failed, or the row predates this
//! guard): the publish refuses until a Refresh records a `source` row again,
//! instead of silently falling back to last-writer-wins.

use std::collections::{BTreeSet, HashMap};

use otto_core::{Error, Id, Result};
use otto_state::ProductStoryVersion;
use serde::{Deserialize, Serialize};

use crate::service::ProductService;

/// The prefix of the 409 a publish returns when the Jira issue changed since
/// Otto last synced it. The UI keys its "Refresh" offer on the 409 status.
pub(crate) const JIRA_CHANGED: &str = "the issue changed in Jira since Otto last synced it";

/// The refusal when the newest synced row is a publish whose result Otto
/// could not read back. Also a 409, so the UI's "Refresh" offer applies.
pub(crate) const JIRA_UNCONFIRMED: &str =
    "Otto could not confirm what is in Jira after the last publish. Refresh the story first, then publish again";

// ---------------------------------------------------------------------------
// Structured 3-way merge types (OT-32.02)
// ---------------------------------------------------------------------------

/// High-level outcome of a 3-way story merge against a saved base.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeStatus {
    /// Remote matches the saved base; local changes can publish directly.
    CleanNoRemoteChange,
    /// Local and remote edited disjoint fields/sections; cleanly auto-merged.
    AutoMerged,
    /// Both sides edited at least one overlapping field or paragraph; review required.
    ConflictsRequireReview,
}

/// One conflicting paragraph/section where both `local` and `remote` diverged
/// from `base`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeConflictHunk {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
    pub base: String,
    pub local: String,
    pub remote: String,
    pub start_block: usize,
}

/// One segment in the merged document stream so callers and UIs can highlight
/// auto-merged additions vs conflicts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MergeSegment {
    Unchanged { text: String },
    LocalOnly { text: String },
    RemoteOnly { text: String },
    Convergent { text: String },
    Conflict { hunk: MergeConflictHunk },
}

/// Result of 3-way merging markdown bodies (`base`, `local`, `remote`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreeWayMergeResult {
    pub status: MergeStatus,
    /// Merged markdown. When `conflicts` is non-empty, conflicting regions are
    /// bracketed with `<<<<<<< local` / `||||||| base` / `=======` / `>>>>>>> remote`
    /// markers so no edit is silently lost.
    pub merged_md: String,
    pub segments: Vec<MergeSegment>,
    pub conflicts: Vec<MergeConflictHunk>,
    pub auto_merged_local: usize,
    pub auto_merged_remote: usize,
    pub convergent_edits: usize,
}

/// Resolution choice for a single conflict hunk during post-offline review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "choice", rename_all = "snake_case")]
pub enum ConflictChoice {
    KeepLocal,
    KeepRemote,
    KeepBoth,
    Custom { text: String },
}

/// User decision resolving one [`MergeConflictHunk`] by `conflict_id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConflictResolution {
    pub conflict_id: String,
    #[serde(flatten)]
    pub resolution: ConflictChoice,
}

/// Independent story fields compared in a full story 3-way merge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorySnapshotFields {
    pub title: String,
    pub body_md: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<String>,
}

/// Per-field decision summary for independent story fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldMergeDecision {
    pub field: String,
    /// `"unchanged"` | `"kept_local"` | `"kept_remote"` | `"auto_merged"` | `"conflict"`
    pub outcome: String,
    pub detail: String,
}

/// Conflict on a scalar story field (such as `title`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldConflict {
    pub field: String,
    pub base: String,
    pub local: String,
    pub remote: String,
}

/// Full 3-way merge preview across independent fields (`title`, `tags`) and
/// paragraph-level `body_md`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoryMergeResult {
    pub status: MergeStatus,
    pub has_conflicts: bool,
    pub requires_review: bool,
    pub can_auto_publish: bool,
    pub merged: StorySnapshotFields,
    pub field_decisions: Vec<FieldMergeDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_conflict: Option<FieldConflict>,
    pub body_merge: ThreeWayMergeResult,
    pub summary: String,
    /// Exact remote body/description observed during this merge preview so a
    /// subsequent conflict-resolved publish can verify the remote has not
    /// drifted again before writing (OT-32.02).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_body_md: Option<String>,
    /// Exact remote Confluence page version observed during this merge preview.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_version: Option<i64>,
}

// ---------------------------------------------------------------------------
// Base-version helpers
// ---------------------------------------------------------------------------

/// The Jira description recorded in a version row's `raw_json` (import and
/// refresh write the issue summary including `description`; a publish writes
/// `{"description": …}` with what Jira held right after the write). `None`
/// for rows that carry none (published before this guard existed).
pub(crate) fn raw_jira_description(raw_json: Option<&str>) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(raw_json?)
        .ok()?
        .get("description")?
        .as_str()
        .map(str::to_string)
}

/// The newer of the newest `source` and newest `published` row (by
/// `version_no`): whichever Otto saw last is the publish's base.
pub(crate) fn newest_synced(
    source: Option<ProductStoryVersion>,
    published: Option<ProductStoryVersion>,
) -> Option<ProductStoryVersion> {
    match (source, published) {
        (Some(s), Some(p)) => Some(if p.version_no > s.version_no { p } else { s }),
        (s, p) => s.or(p),
    }
}

/// The base a Jira publish compares the live description with, from the
/// newest synced row (see [`newest_synced`]):
/// - no synced row at all (never imported/refreshed nor published) → `Ok(None)`:
///   the publish proceeds as designed;
/// - a row with a recorded description → that description;
/// - a `source` row without one (a story split off by Otto, a sync from
///   before descriptions were recorded) → `Ok(None)`, the old behaviour;
/// - a `published` row without one → refuse ([`JIRA_UNCONFIRMED`]): Otto
///   wrote to Jira and never saw the result, so it cannot tell a teammate's
///   later edit from its own.
pub(crate) fn jira_publish_base(newest: Option<&ProductStoryVersion>) -> Result<Option<String>> {
    let Some(v) = newest else {
        return Ok(None);
    };
    match raw_jira_description(v.raw_json.as_deref()) {
        Some(d) => Ok(Some(d)),
        None if v.kind == "published" => Err(Error::Conflict(JIRA_UNCONFIRMED.into())),
        None => Ok(None),
    }
}

/// Whether a Refresh of a Jira story must record a `source` row even though
/// the description did not change: the newest synced row is a `published`
/// row with no description, which [`jira_publish_base`] refuses on. Without
/// a new row the refusal would outlive every Refresh.
pub(crate) fn refresh_rearms_jira_guard(
    source: Option<&ProductStoryVersion>,
    published: Option<&ProductStoryVersion>,
) -> bool {
    published.is_some_and(|p| {
        source.is_none_or(|s| p.version_no > s.version_no)
            && raw_jira_description(p.raw_json.as_deref()).is_none()
    })
}

/// `Some(conflict)` when the live description differs from the base Otto
/// last synced; `None` when they match.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn jira_publish_conflict(base: &str, live: &str) -> Option<Error> {
    (base.trim_end() != live.trim_end()).then(|| {
        Error::Conflict(format!(
            "{JIRA_CHANGED}; refresh the story, review the changes, then publish again"
        ))
    })
}

/// Verify that a Jira description has not drifted again since the exact remote
/// revision the user reviewed during conflict resolution (OT-32.02).
pub(crate) fn jira_reviewed_remote_drift(reviewed_remote: &str, live: &str) -> Option<Error> {
    (reviewed_remote.trim_end() != live.trim_end()).then(|| {
        Error::Conflict(format!(
            "{JIRA_CHANGED} again after your merge review; refresh the story, review the newer remote changes, then publish again"
        ))
    })
}

/// Evaluate a Jira publish using structured 3-way merge (`base`, `local`,
/// `remote`). Disjoint edits auto-merge cleanly; overlapping edits to the same
/// paragraph/section return a 409 Conflict citing the conflicting sections.
pub(crate) fn jira_publish_merge(
    base: &str,
    local: &str,
    remote: &str,
) -> Result<ThreeWayMergeResult> {
    let merge = three_way_merge_markdown(base, local, remote);
    if merge.conflicts.is_empty() {
        return Ok(merge);
    }
    let sections: Vec<String> = merge
        .conflicts
        .iter()
        .map(|c| {
            c.section
                .clone()
                .unwrap_or_else(|| format!("paragraph {}", c.start_block + 1))
        })
        .collect();
    Err(Error::Conflict(format!(
        "{JIRA_CHANGED} ({} conflicting section(s): {}); refresh the story, review the changes, then publish again",
        merge.conflicts.len(),
        sections.join(", ")
    )))
}

// ---------------------------------------------------------------------------
// 3-way markdown & field merge engine
// ---------------------------------------------------------------------------

fn normalize_newlines(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}

fn is_heading_line(line: &str) -> bool {
    let trimmed = line.trim_start();
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    (1..=6).contains(&hashes) && trimmed.as_bytes().get(hashes) == Some(&b' ')
}

/// Split markdown into logical paragraph / heading blocks so independent
/// sections align cleanly across offline local and remote edits.
fn split_markdown_blocks(text: &str) -> Vec<String> {
    let norm = normalize_newlines(text);
    let mut blocks: Vec<String> = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    let mut in_fence = false;

    let flush = |current: &mut Vec<&str>, blocks: &mut Vec<String>| {
        if !current.is_empty() {
            let block = current.join("\n");
            if !block.trim().is_empty() {
                blocks.push(block);
            }
            current.clear();
        }
    };

    for line in norm.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            current.push(line);
            continue;
        }
        if in_fence {
            current.push(line);
            continue;
        }
        if trimmed.is_empty() {
            flush(&mut current, &mut blocks);
            continue;
        }
        if is_heading_line(line) {
            flush(&mut current, &mut blocks);
            blocks.push(trimmed.to_string());
            continue;
        }
        current.push(line.trim_end());
    }
    flush(&mut current, &mut blocks);
    blocks
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BlockEdit {
    base_start: usize,
    base_end: usize,
    replacement: Vec<String>,
}

/// Exact LCS diff from `base` blocks to `target` blocks, producing ordered,
/// non-overlapping [`BlockEdit`] hunks anchored on `base` indices.
fn diff_blocks(base: &[String], target: &[String]) -> Vec<BlockEdit> {
    let n = base.len();
    let m = target.len();
    // Suffix DP table so backtracking yields deterministic leftmost matches.
    let mut dp = vec![vec![0usize; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if base[i] == target[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }

    let mut anchors: Vec<(usize, usize)> = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if base[i] == target[j] {
            anchors.push((i, j));
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    anchors.push((n, m));

    let mut edits = Vec::new();
    let (mut bi, mut ti) = (0, 0);
    for (ai, aj) in anchors {
        if bi < ai || ti < aj {
            edits.push(BlockEdit {
                base_start: bi,
                base_end: ai,
                replacement: target[ti..aj].to_vec(),
            });
        }
        bi = ai.saturating_add(1);
        ti = aj.saturating_add(1);
    }
    edits
}

fn edits_overlap(a: &BlockEdit, b: &BlockEdit) -> bool {
    let a_ins = a.base_start == a.base_end;
    let b_ins = b.base_start == b.base_end;
    if a_ins && b_ins {
        return a.base_start == b.base_start;
    }
    if a_ins {
        return a.base_start >= b.base_start && a.base_start <= b.base_end;
    }
    if b_ins {
        return b.base_start >= a.base_start && b.base_start <= a.base_end;
    }
    a.base_start < b.base_end && b.base_start < a.base_end
}

fn apply_edits_to_span(
    base: &[String],
    span_start: usize,
    span_end: usize,
    edits: &[&BlockEdit],
) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = span_start;
    for e in edits {
        if cur < e.base_start {
            out.extend_from_slice(&base[cur..e.base_start]);
        }
        out.extend(e.replacement.iter().cloned());
        cur = e.base_end;
    }
    if cur < span_end {
        out.extend_from_slice(&base[cur..span_end]);
    }
    out
}

fn join_blocks(blocks: &[String]) -> String {
    blocks.join("\n\n")
}

fn format_conflict_markers(hunk: &MergeConflictHunk) -> String {
    format!(
        "<<<<<<< local\n{}\n||||||| base\n{}\n=======\n{}\n>>>>>>> remote",
        hunk.local, hunk.base, hunk.remote
    )
}

fn update_section(section: &mut Option<String>, block: &str) {
    if is_heading_line(block) {
        *section = Some(block.trim().to_string());
    }
}

/// Structured 3-way merge of markdown story bodies against a saved `base`.
///
/// - When `remote` matches `base`, preserves `local` verbatim with status
///   [`MergeStatus::CleanNoRemoteChange`].
/// - When `local` and `remote` edit disjoint sections/paragraphs, cleanly
///   combines both sides with status [`MergeStatus::AutoMerged`].
/// - When both sides modify the same region differently, emits explicit
///   [`MergeConflictHunk`] entries and sets [`MergeStatus::ConflictsRequireReview`].
pub fn three_way_merge_markdown(base: &str, local: &str, remote: &str) -> ThreeWayMergeResult {
    let base_norm = normalize_newlines(base);
    let local_norm = normalize_newlines(local);
    let remote_norm = normalize_newlines(remote);

    if base_norm.trim_end() == remote_norm.trim_end() {
        let local_changed = base_norm.trim_end() != local_norm.trim_end();
        let seg = if local_changed {
            MergeSegment::LocalOnly {
                text: local.to_string(),
            }
        } else {
            MergeSegment::Unchanged {
                text: local.to_string(),
            }
        };
        return ThreeWayMergeResult {
            status: MergeStatus::CleanNoRemoteChange,
            merged_md: local.to_string(),
            segments: vec![seg],
            conflicts: Vec::new(),
            auto_merged_local: usize::from(local_changed),
            auto_merged_remote: 0,
            convergent_edits: 0,
        };
    }

    if base_norm.trim_end() == local_norm.trim_end() {
        return ThreeWayMergeResult {
            status: MergeStatus::AutoMerged,
            merged_md: remote.to_string(),
            segments: vec![MergeSegment::RemoteOnly {
                text: remote.to_string(),
            }],
            conflicts: Vec::new(),
            auto_merged_local: 0,
            auto_merged_remote: 1,
            convergent_edits: 0,
        };
    }

    let base_blocks = split_markdown_blocks(&base_norm);
    let local_blocks = split_markdown_blocks(&local_norm);
    let remote_blocks = split_markdown_blocks(&remote_norm);

    let local_edits = diff_blocks(&base_blocks, &local_blocks);
    let remote_edits = diff_blocks(&base_blocks, &remote_blocks);

    let mut segments: Vec<MergeSegment> = Vec::new();
    let mut conflicts: Vec<MergeConflictHunk> = Vec::new();
    let mut rendered_blocks: Vec<String> = Vec::new();
    let mut auto_merged_local = 0usize;
    let mut auto_merged_remote = 0usize;
    let mut convergent_edits = 0usize;
    let mut current_section: Option<String> = None;

    let (mut b_pos, mut li, mut ri) = (0usize, 0usize, 0usize);

    while b_pos < base_blocks.len() || li < local_edits.len() || ri < remote_edits.len() {
        let l_next = local_edits.get(li).map_or(usize::MAX, |e| e.base_start);
        let r_next = remote_edits.get(ri).map_or(usize::MAX, |e| e.base_start);
        let next = l_next.min(r_next).min(base_blocks.len());

        if b_pos < next {
            for blk in &base_blocks[b_pos..next] {
                update_section(&mut current_section, blk);
                rendered_blocks.push(blk.clone());
                segments.push(MergeSegment::Unchanged { text: blk.clone() });
            }
            b_pos = next;
        }

        let has_l = local_edits.get(li).is_some_and(|e| e.base_start == b_pos);
        let has_r = remote_edits.get(ri).is_some_and(|e| e.base_start == b_pos);
        if !has_l && !has_r {
            if b_pos < base_blocks.len() {
                let blk = &base_blocks[b_pos];
                update_section(&mut current_section, blk);
                rendered_blocks.push(blk.clone());
                segments.push(MergeSegment::Unchanged { text: blk.clone() });
                b_pos += 1;
            } else {
                break;
            }
            continue;
        }

        let overlap = match (local_edits.get(li), remote_edits.get(ri)) {
            (Some(le), Some(re)) if has_l && has_r => edits_overlap(le, re),
            (Some(le), Some(re)) if has_l => edits_overlap(le, re),
            (Some(le), Some(re)) if has_r => edits_overlap(re, le),
            _ => false,
        };

        if has_l && !overlap {
            let le = &local_edits[li];
            for blk in &le.replacement {
                update_section(&mut current_section, blk);
                rendered_blocks.push(blk.clone());
                segments.push(MergeSegment::LocalOnly { text: blk.clone() });
            }
            auto_merged_local += 1;
            b_pos = le.base_end;
            li += 1;
        } else if has_r && !overlap {
            let re = &remote_edits[ri];
            for blk in &re.replacement {
                update_section(&mut current_section, blk);
                rendered_blocks.push(blk.clone());
                segments.push(MergeSegment::RemoteOnly { text: blk.clone() });
            }
            auto_merged_remote += 1;
            b_pos = re.base_end;
            ri += 1;
        } else {
            // Overlapping region touched by both local and remote: absorb any
            // transitively overlapping edits into one coherent region.
            let span_start = b_pos;
            let mut span_end = b_pos;
            let mut l_group: Vec<&BlockEdit> = Vec::new();
            let mut r_group: Vec<&BlockEdit> = Vec::new();

            loop {
                let mut progressed = false;
                if let Some(le) = local_edits.get(li) {
                    let touches = le.base_start < span_end
                        || (le.base_start == span_end
                            && (l_group.is_empty()
                                || r_group.iter().any(|re| edits_overlap(le, re))));
                    if touches {
                        span_end = span_end.max(le.base_end);
                        l_group.push(le);
                        li += 1;
                        progressed = true;
                    }
                }
                if let Some(re) = remote_edits.get(ri) {
                    let touches = re.base_start < span_end
                        || (re.base_start == span_end
                            && (r_group.is_empty()
                                || l_group.iter().any(|le| edits_overlap(le, re))));
                    if touches {
                        span_end = span_end.max(re.base_end);
                        r_group.push(re);
                        ri += 1;
                        progressed = true;
                    }
                }
                if !progressed {
                    break;
                }
            }

            let base_chunk = &base_blocks[span_start..span_end];
            let local_chunk = apply_edits_to_span(&base_blocks, span_start, span_end, &l_group);
            let remote_chunk = apply_edits_to_span(&base_blocks, span_start, span_end, &r_group);

            if local_chunk == remote_chunk {
                for blk in &local_chunk {
                    update_section(&mut current_section, blk);
                    rendered_blocks.push(blk.clone());
                    segments.push(MergeSegment::Convergent { text: blk.clone() });
                }
                convergent_edits += 1;
            } else {
                let hunk = MergeConflictHunk {
                    id: format!("conflict-{}", conflicts.len() + 1),
                    section: current_section.clone(),
                    base: join_blocks(base_chunk),
                    local: join_blocks(&local_chunk),
                    remote: join_blocks(&remote_chunk),
                    start_block: span_start,
                };
                rendered_blocks.push(format_conflict_markers(&hunk));
                segments.push(MergeSegment::Conflict { hunk: hunk.clone() });
                conflicts.push(hunk);
            }
            b_pos = span_end;
        }
    }

    let status = if conflicts.is_empty() {
        MergeStatus::AutoMerged
    } else {
        MergeStatus::ConflictsRequireReview
    };

    ThreeWayMergeResult {
        status,
        merged_md: join_blocks(&rendered_blocks),
        segments,
        conflicts,
        auto_merged_local,
        auto_merged_remote,
        convergent_edits,
    }
}

/// Apply user review choices to resolve every conflict hunk in a
/// [`ThreeWayMergeResult`]. Refuses if any conflict hunk lacks a resolution.
pub fn resolve_merge_conflicts(
    merge: &ThreeWayMergeResult,
    resolutions: &[ConflictResolution],
) -> Result<String> {
    let by_id: HashMap<&str, &ConflictChoice> = resolutions
        .iter()
        .map(|r| (r.conflict_id.as_str(), &r.resolution))
        .collect();

    let mut missing: Vec<&str> = Vec::new();
    for hunk in &merge.conflicts {
        if !by_id.contains_key(hunk.id.as_str()) {
            missing.push(hunk.id.as_str());
        }
    }
    if !missing.is_empty() {
        return Err(Error::Conflict(format!(
            "cannot finalize merge while conflict(s) remain unresolved: {}",
            missing.join(", ")
        )));
    }

    let mut out_blocks: Vec<String> = Vec::new();
    for seg in &merge.segments {
        match seg {
            MergeSegment::Unchanged { text }
            | MergeSegment::LocalOnly { text }
            | MergeSegment::RemoteOnly { text }
            | MergeSegment::Convergent { text } => {
                if !text.trim().is_empty() {
                    out_blocks.push(text.clone());
                }
            }
            MergeSegment::Conflict { hunk } => {
                let choice = by_id[hunk.id.as_str()];
                let resolved = match choice {
                    ConflictChoice::KeepLocal => hunk.local.clone(),
                    ConflictChoice::KeepRemote => hunk.remote.clone(),
                    ConflictChoice::KeepBoth => {
                        match (hunk.local.is_empty(), hunk.remote.is_empty()) {
                            (true, false) => hunk.remote.clone(),
                            (false, true) => hunk.local.clone(),
                            (true, true) => String::new(),
                            (false, false) => format!("{}\n\n{}", hunk.local, hunk.remote),
                        }
                    }
                    ConflictChoice::Custom { text } => text.clone(),
                };
                if !resolved.trim().is_empty() {
                    out_blocks.push(resolved);
                }
            }
        }
    }
    Ok(join_blocks(&out_blocks))
}

fn parse_tag_set(raw: Option<&str>) -> BTreeSet<String> {
    raw.unwrap_or_default()
        .split(',')
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect()
}

fn format_tag_set(tags: &BTreeSet<String>) -> Option<String> {
    if tags.is_empty() {
        None
    } else {
        Some(tags.iter().cloned().collect::<Vec<_>>().join(", "))
    }
}

/// 3-way merge independent story fields (`title`, `tags`) AND paragraph-level
/// `body_md` against a saved `base` after offline work.
///
/// Preserve independent edits such as a local title change, a remote tag
/// change and disjoint paragraph edits. Highlight overlapping fields and
/// paragraphs and set `requires_review = true` and `can_auto_publish = false`.
pub fn merge_story_snapshots(
    base: &StorySnapshotFields,
    local: &StorySnapshotFields,
    remote: &StorySnapshotFields,
) -> StoryMergeResult {
    let mut field_decisions: Vec<FieldMergeDecision> = Vec::new();

    // 1. Title (independent scalar field).
    let (merged_title, title_conflict) = if local.title.trim() == remote.title.trim() {
        let outcome = if local.title.trim() == base.title.trim() {
            "unchanged"
        } else {
            "auto_merged"
        };
        field_decisions.push(FieldMergeDecision {
            field: "title".into(),
            outcome: outcome.into(),
            detail: "title matches across local and remote".into(),
        });
        (local.title.clone(), None)
    } else if remote.title.trim() == base.title.trim() {
        field_decisions.push(FieldMergeDecision {
            field: "title".into(),
            outcome: "kept_local".into(),
            detail: "kept offline local title edit (remote unchanged)".into(),
        });
        (local.title.clone(), None)
    } else if local.title.trim() == base.title.trim() {
        field_decisions.push(FieldMergeDecision {
            field: "title".into(),
            outcome: "kept_remote".into(),
            detail: "kept remote title edit (local unchanged)".into(),
        });
        (remote.title.clone(), None)
    } else {
        field_decisions.push(FieldMergeDecision {
            field: "title".into(),
            outcome: "conflict".into(),
            detail: "both local and remote edited the title".into(),
        });
        (
            local.title.clone(),
            Some(FieldConflict {
                field: "title".into(),
                base: base.title.clone(),
                local: local.title.clone(),
                remote: remote.title.clone(),
            }),
        )
    };

    // 2. Tags (independent set field: union additions, apply deletions).
    let base_tags = parse_tag_set(base.tags.as_deref());
    let local_tags = parse_tag_set(local.tags.as_deref());
    let remote_tags = parse_tag_set(remote.tags.as_deref());
    let merged_tags = if base.tags.is_none() && local.tags.is_none() && remote.tags.is_none() {
        None
    } else {
        let mut combined = base_tags.clone();
        for t in base_tags.difference(&local_tags) {
            combined.remove(t);
        }
        for t in base_tags.difference(&remote_tags) {
            combined.remove(t);
        }
        for t in local_tags.difference(&base_tags) {
            combined.insert(t.clone());
        }
        for t in remote_tags.difference(&base_tags) {
            combined.insert(t.clone());
        }
        let outcome = if local_tags == base_tags && remote_tags == base_tags {
            "unchanged"
        } else if remote_tags == base_tags {
            "kept_local"
        } else if local_tags == base_tags {
            "kept_remote"
        } else {
            "auto_merged"
        };
        field_decisions.push(FieldMergeDecision {
            field: "tags".into(),
            outcome: outcome.into(),
            detail: format!("merged tag set ({} tag(s))", combined.len()),
        });
        format_tag_set(&combined)
    };

    // 3. Body markdown (paragraph/section 3-way merge).
    let body_merge = three_way_merge_markdown(&base.body_md, &local.body_md, &remote.body_md);
    let body_outcome = match body_merge.status {
        MergeStatus::CleanNoRemoteChange if body_merge.auto_merged_local == 0 => "unchanged",
        MergeStatus::CleanNoRemoteChange => "kept_local",
        MergeStatus::AutoMerged => "auto_merged",
        MergeStatus::ConflictsRequireReview => "conflict",
    };
    field_decisions.push(FieldMergeDecision {
        field: "body_md".into(),
        outcome: body_outcome.into(),
        detail: if body_merge.conflicts.is_empty() {
            format!(
                "{} local section(s), {} remote section(s) merged cleanly",
                body_merge.auto_merged_local, body_merge.auto_merged_remote
            )
        } else {
            format!(
                "{} conflicting paragraph/section hunk(s) require review",
                body_merge.conflicts.len()
            )
        },
    });

    let has_conflicts = title_conflict.is_some() || !body_merge.conflicts.is_empty();
    let remote_touched = body_merge.status != MergeStatus::CleanNoRemoteChange
        || remote.title.trim() != base.title.trim()
        || remote_tags != base_tags;
    let status = if has_conflicts {
        MergeStatus::ConflictsRequireReview
    } else if remote_touched {
        MergeStatus::AutoMerged
    } else {
        MergeStatus::CleanNoRemoteChange
    };
    let requires_review = has_conflicts || status == MergeStatus::AutoMerged;
    let can_auto_publish = !has_conflicts;

    let summary = match status {
        MergeStatus::CleanNoRemoteChange => "Remote is unchanged since last sync.".into(),
        MergeStatus::AutoMerged => format!(
            "Cleanly auto-merged independent local and remote changes ({} local, {} remote body section(s)).",
            body_merge.auto_merged_local, body_merge.auto_merged_remote
        ),
        MergeStatus::ConflictsRequireReview => {
            let n = body_merge.conflicts.len() + usize::from(title_conflict.is_some());
            format!("{n} conflict(s) require manual review before publishing.")
        }
    };

    StoryMergeResult {
        status,
        has_conflicts,
        requires_review,
        can_auto_publish,
        merged: StorySnapshotFields {
            title: merged_title,
            body_md: body_merge.merged_md.clone(),
            tags: merged_tags,
        },
        field_decisions,
        title_conflict,
        body_merge,
        summary,
        remote_body_md: Some(remote.body_md.clone()),
        remote_version: None,
    }
}

impl ProductService {
    /// The Jira description Otto last synced for a story — see
    /// [`jira_publish_base`] for when it is `None` and when it refuses.
    pub(crate) async fn synced_jira_description(&self, story_id: &Id) -> Result<Option<String>> {
        let source = self.repo.latest_version_of_kind(story_id, "source").await?;
        let published = self
            .repo
            .latest_version_of_kind(story_id, "published")
            .await?;
        jira_publish_base(newest_synced(source, published).as_ref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    fn row(version_no: i64, kind: &str, raw: Option<&str>) -> ProductStoryVersion {
        ProductStoryVersion {
            id: format!("v{version_no}"),
            story_id: "s".into(),
            version_no,
            kind: kind.into(),
            title: "t".into(),
            body_md: String::new(),
            raw_json: raw.map(str::to_string),
            change_notes: None,
            created_by: "u".into(),
            created_at: Utc::now(),
        }
    }

    #[test]
    fn raw_jira_description_reads_import_and_publish_rows() {
        assert_eq!(
            raw_jira_description(Some(r#"{"key":"P-1","description":"Body"}"#)).as_deref(),
            Some("Body")
        );
        assert_eq!(raw_jira_description(Some(r#"{"version":3}"#)), None);
        assert_eq!(raw_jira_description(None), None);
        assert_eq!(raw_jira_description(Some("not json")), None);
    }

    #[test]
    fn newest_synced_prefers_the_higher_version_no() {
        let s = row(2, "source", Some(r#"{"description":"old"}"#));
        let p = row(5, "published", Some(r#"{"description":"new"}"#));
        assert_eq!(
            newest_synced(Some(s.clone()), Some(p.clone())).unwrap().id,
            "v5"
        );
        let s_newer = row(7, "source", None);
        assert_eq!(newest_synced(Some(s_newer), Some(p)).unwrap().id, "v7");
        assert_eq!(newest_synced(Some(s), None).unwrap().id, "v2");
        assert!(newest_synced(None, None).is_none());
    }

    #[test]
    fn a_publish_otto_could_not_read_back_refuses_instead_of_overwriting() {
        // The re-read after the last publish failed: no description recorded.
        let p = row(4, "published", None);
        match jira_publish_base(Some(&p)) {
            Err(Error::Conflict(m)) => assert_eq!(m, JIRA_UNCONFIRMED),
            other => panic!("expected the unconfirmed refusal, got {other:?}"),
        }
        // Newer than an armed source row: still refused (it is the newest).
        let s = row(2, "source", Some(r#"{"description":"old"}"#));
        let newest = newest_synced(Some(s), Some(p));
        assert!(jira_publish_base(newest.as_ref()).is_err());
    }

    #[test]
    fn never_synced_and_armed_bases_are_distinct_from_unconfirmed() {
        // Never synced: no row at all → the first publish proceeds.
        assert_eq!(jira_publish_base(None).unwrap(), None);
        // A source row without a description (a split story) → old behaviour.
        assert_eq!(
            jira_publish_base(Some(&row(1, "source", None))).unwrap(),
            None
        );
        // A publish Otto read back → compared.
        let p = row(3, "published", Some(r#"{"description":"Body"}"#));
        assert_eq!(
            jira_publish_base(Some(&p)).unwrap().as_deref(),
            Some("Body")
        );
        let s = row(1, "source", Some(r#"{"description":"Synced"}"#));
        assert_eq!(
            jira_publish_base(Some(&s)).unwrap().as_deref(),
            Some("Synced")
        );
    }

    #[test]
    fn refresh_rearms_only_after_an_unconfirmed_publish() {
        let armed_src = row(2, "source", Some(r#"{"description":"x"}"#));
        let blind_pub = row(3, "published", None);
        assert!(refresh_rearms_jira_guard(
            Some(&armed_src),
            Some(&blind_pub)
        ));
        assert!(refresh_rearms_jira_guard(None, Some(&blind_pub)));
        // A later source row already re-armed it.
        let later_src = row(4, "source", Some(r#"{"description":"y"}"#));
        assert!(!refresh_rearms_jira_guard(
            Some(&later_src),
            Some(&blind_pub)
        ));
        // A publish that was read back needs no extra row.
        let seen_pub = row(3, "published", Some(r#"{"description":"x"}"#));
        assert!(!refresh_rearms_jira_guard(
            Some(&armed_src),
            Some(&seen_pub)
        ));
        assert!(!refresh_rearms_jira_guard(Some(&armed_src), None));
    }

    #[test]
    fn jira_conflict_only_when_the_live_description_moved() {
        assert!(jira_publish_conflict("Body\n", "Body").is_none());
        match jira_publish_conflict("Body", "Body edited in Jira") {
            Some(Error::Conflict(m)) => assert!(m.starts_with(JIRA_CHANGED)),
            other => panic!("expected a conflict, got {other:?}"),
        }
    }

    #[test]
    fn three_way_merge_auto_merges_disjoint_sections_cleanly() {
        let base = "\
## Overview

Users can reset their password via email.

## Acceptance Criteria

- Reset link expires in 15 minutes.

## Rollout Notes

Deploy behind flag.";

        let local = "\
## Overview

Users can reset their password via email or SMS.

## Acceptance Criteria

- Reset link expires in 15 minutes.

## Rollout Notes

Deploy behind flag.";

        let remote = "\
## Overview

Users can reset their password via email.

## Acceptance Criteria

- Reset link expires in 15 minutes.

## Rollout Notes

Deploy behind flag and monitor auth metrics.";

        let res = three_way_merge_markdown(base, local, remote);
        assert_eq!(res.status, MergeStatus::AutoMerged);
        assert!(res.conflicts.is_empty());
        assert_eq!(res.auto_merged_local, 1);
        assert_eq!(res.auto_merged_remote, 1);
        assert!(res.merged_md.contains("via email or SMS."));
        assert!(res.merged_md.contains("monitor auth metrics."));
        assert!(!res.merged_md.contains("<<<<<<<"));
    }

    #[test]
    fn three_way_merge_highlights_conflicting_paragraph_and_preserves_independent_edits() {
        let base = StorySnapshotFields {
            title: "Password Reset".into(),
            tags: Some("auth, security".into()),
            body_md: "\
## Overview

Users reset passwords by email.

## Security Rules

Lock account after 5 failed attempts.

## Rollout

Staged rollout at 10%."
                .into(),
        };

        // Offline local user edited independent title, Overview, AND Security Rules.
        let local = StorySnapshotFields {
            title: "Self-Service Password Reset".into(),
            tags: Some("auth, security, self-service".into()),
            body_md: "\
## Overview

Users reset passwords by email with localized copy.

## Security Rules

Lock account after 3 failed attempts for 30 minutes.

## Rollout

Staged rollout at 10%."
                .into(),
        };

        // Teammate edited independent tags, Rollout, AND the same Security Rules paragraph.
        let remote = StorySnapshotFields {
            title: "Password Reset".into(),
            tags: Some("auth, security, compliance".into()),
            body_md: "\
## Overview

Users reset passwords by email.

## Security Rules

Lock account after 5 failed attempts and alert SOC.

## Rollout

Staged rollout at 25% with canary alerts."
                .into(),
        };

        let merged = merge_story_snapshots(&base, &local, &remote);
        assert_eq!(merged.status, MergeStatus::ConflictsRequireReview);
        assert!(merged.has_conflicts);
        assert!(merged.requires_review);
        assert!(!merged.can_auto_publish);

        // Independent fields survived cleanly!
        assert_eq!(merged.merged.title, "Self-Service Password Reset");
        assert_eq!(
            merged.merged.tags.as_deref(),
            Some("auth, compliance, security, self-service")
        );
        assert!(merged.title_conflict.is_none());

        // Independent paragraphs survived cleanly!
        assert!(merged.merged.body_md.contains("with localized copy."));
        assert!(merged.merged.body_md.contains("25% with canary alerts."));

        // Only the overlapping Security Rules paragraph conflicted!
        assert_eq!(merged.body_merge.conflicts.len(), 1);
        let hunk = &merged.body_merge.conflicts[0];
        assert_eq!(hunk.id, "conflict-1");
        assert_eq!(hunk.section.as_deref(), Some("## Security Rules"));
        assert!(hunk.base.contains("5 failed attempts."));
        assert!(hunk.local.contains("3 failed attempts for 30 minutes."));
        assert!(hunk.remote.contains("alert SOC."));
        assert!(merged.merged.body_md.contains("<<<<<<< local"));
        assert!(merged.merged.body_md.contains(">>>>>>> remote"));
    }

    #[test]
    fn three_way_merge_accepts_convergent_edits_without_conflict() {
        let base = "## Limits\n\nMax upload is 5 MB.";
        let local = "## Limits\n\nMax upload is 25 MB.";
        let remote = "## Limits\n\nMax upload is 25 MB.";

        let res = three_way_merge_markdown(base, local, remote);
        assert_eq!(res.status, MergeStatus::AutoMerged);
        assert!(res.conflicts.is_empty());
        assert_eq!(res.convergent_edits, 1);
        assert!(res.merged_md.contains("25 MB."));
    }

    #[test]
    fn resolve_merge_conflicts_requires_all_hunks_resolved_and_builds_clean_markdown() {
        let base = "## Summary\n\nOld text.\n\n## Rules\n\nLimit is 5.";
        let local = "## Summary\n\nLocal summary.\n\n## Rules\n\nLimit is 3.";
        let remote = "## Summary\n\nOld text.\n\n## Rules\n\nLimit is 10.";

        let res = three_way_merge_markdown(base, local, remote);
        assert_eq!(res.conflicts.len(), 1);

        // Refuses empty resolution set.
        let err = resolve_merge_conflicts(&res, &[]).unwrap_err();
        assert!(matches!(err, Error::Conflict(m) if m.contains("conflict-1")));

        // Custom resolution preserves independent local summary + reviewed rule.
        let final_md = resolve_merge_conflicts(
            &res,
            &[ConflictResolution {
                conflict_id: "conflict-1".into(),
                resolution: ConflictChoice::Custom {
                    text: "Limit is 3 for new accounts and 10 for verified accounts.".into(),
                },
            }],
        )
        .unwrap();
        assert!(final_md.contains("Local summary."));
        assert!(final_md.contains("Limit is 3 for new accounts"));
        assert!(!final_md.contains("<<<<<<<"));
    }

    #[test]
    fn jira_publish_merge_auto_merges_disjoint_and_rejects_overlapping_with_jira_changed() {
        let base = "## Scope\n\nBase scope.\n\n## Notes\n\nBase notes.";
        let local = "## Scope\n\nUpdated scope.\n\n## Notes\n\nBase notes.";
        let remote_disjoint = "## Scope\n\nBase scope.\n\n## Notes\n\nRemote note.";
        let merged = jira_publish_merge(base, local, remote_disjoint).unwrap();
        assert_eq!(merged.status, MergeStatus::AutoMerged);
        assert!(merged.merged_md.contains("Updated scope."));
        assert!(merged.merged_md.contains("Remote note."));

        let remote_conflict = "## Scope\n\nRemote scope.\n\n## Notes\n\nBase notes.";
        let err = jira_publish_merge(base, local, remote_conflict).unwrap_err();
        match err {
            Error::Conflict(m) => {
                assert!(m.starts_with(JIRA_CHANGED), "{m}");
                assert!(m.contains("## Scope"), "{m}");
            }
            other => panic!("expected Conflict, got {other:?}"),
        }
    }
}
