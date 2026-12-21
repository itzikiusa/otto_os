//! Self-improvement governance & safety controls (OT-33.18 .. OT-33.21):
//!
//! - **OT-33.18**: Split a proposed skill/memory edit into individually
//!   reviewable instruction hunks so a reviewer can approve a subset cleanly.
//! - **OT-33.19**: Fingerprint and track rejected suggestions so future
//!   self-improvement runs suppress repeated proposals.
//! - **OT-33.20**: Resolve which sessions/threads motivated a proposed memory
//!   rewrite with titles, timestamps, skills used, and excerpts.
//! - **OT-33.21**: Exclude selected private projects (by workspace ID, project
//!   name, or path prefix) from improvement sampling and live evolution.

use std::collections::{HashMap, HashSet};

use otto_core::agent_runtime::RuntimeSession;
use otto_core::domain::{ImprovementEdit, ImprovementEditKind, Session};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::proposal::ProposedEdit;

// ---------------------------------------------------------------------------
// OT-33.18: Individual instruction edit hunk approval
// ---------------------------------------------------------------------------

/// One contiguous instruction change inside a proposed edit (`before` -> `after`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InstructionHunk {
    pub id: String,
    pub index: usize,
    pub before_start_line: usize,
    pub before_end_line: usize,
    pub after_start_line: usize,
    pub after_end_line: usize,
    pub before_lines: Vec<String>,
    pub after_lines: Vec<String>,
    pub summary: String,
}

/// Complete hunk breakdown of a proposed edit for selective reviewer approval.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HunkReviewPlan {
    pub edit_id: String,
    pub target_ref: String,
    pub before_sha256: String,
    pub after_sha256: String,
    /// Deterministic SHA-256 fingerprint binding this exact server hunk plan
    /// (before/after hashes + every hunk's id and line bounds) so approval
    /// cannot silently apply against a mismatched or collapsed hunk breakdown.
    #[serde(default)]
    pub plan_sha256: String,
    pub hunks: Vec<InstructionHunk>,
}

/// Result of applying a reviewer-selected subset of hunks.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PartialApprovalResult {
    pub edit_id: String,
    pub target_ref: String,
    pub approved_hunk_ids: Vec<String>,
    pub skipped_hunk_ids: Vec<String>,
    pub merged_content: String,
    pub merged_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum DiffOp {
    Keep(usize, usize),
    Delete(usize),
    Insert(usize),
}

fn lcs_ops(before: &[&str], a_off: usize, after: &[&str], b_off: usize, ops: &mut Vec<DiffOp>) {
    let an = before.len();
    let bm = after.len();
    let mut lcs = vec![vec![0u32; bm + 1]; an + 1];
    for i in (0..an).rev() {
        for j in (0..bm).rev() {
            lcs[i][j] = if before[i] == after[j] {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    let (mut i, mut j) = (0usize, 0usize);
    while i < an && j < bm {
        if before[i] == after[j] {
            ops.push(DiffOp::Keep(a_off + i, b_off + j));
            i += 1;
            j += 1;
        } else if lcs[i + 1][j] >= lcs[i][j + 1] {
            ops.push(DiffOp::Delete(a_off + i));
            i += 1;
        } else {
            ops.push(DiffOp::Insert(b_off + j));
            j += 1;
        }
    }
    while i < an {
        ops.push(DiffOp::Delete(a_off + i));
        i += 1;
    }
    while j < bm {
        ops.push(DiffOp::Insert(b_off + j));
        j += 1;
    }
}

/// Myers O(ND) shortest-edit-script diff for large regions (e.g. 1,500+ line
/// files with a handful of scattered edits) without allocating an O(N*M) table.
/// Returns `None` only if edit distance exceeds `max_d`.
fn myers_ops(
    a: &[&str],
    a_off: usize,
    b: &[&str],
    b_off: usize,
    max_d: usize,
) -> Option<Vec<DiffOp>> {
    let n = a.len();
    let m = b.len();
    let max_d = max_d.min(n + m);
    let offset = max_d as isize;
    let mut v = vec![0usize; 2 * max_d + 1];
    let mut trace: Vec<Vec<usize>> = Vec::new();

    let mut found_d = None;
    'outer: for d in 0..=max_d {
        trace.push(v.clone());
        let d_i = d as isize;
        let mut k = -d_i;
        while k <= d_i {
            let k_idx = (k + offset) as usize;
            let mut x = if k == -d_i || (k != d_i && v[k_idx - 1] < v[k_idx + 1]) {
                v[k_idx + 1]
            } else {
                v[k_idx - 1] + 1
            };
            let mut y = (x as isize - k) as usize;
            while x < n && y < m && a[x] == b[y] {
                x += 1;
                y += 1;
            }
            v[k_idx] = x;
            if x >= n && y >= m {
                found_d = Some(d);
                break 'outer;
            }
            k += 2;
        }
    }

    let d_final = found_d?;
    let mut rev_ops = Vec::with_capacity(n + m);
    let mut x = n;
    let mut y = m;
    for d in (1..=d_final).rev() {
        let prev_v = &trace[d];
        let d_i = d as isize;
        let k = x as isize - y as isize;
        let k_idx = (k + offset) as usize;
        let prev_k = if k == -d_i || (k != d_i && prev_v[k_idx - 1] < prev_v[k_idx + 1]) {
            k + 1
        } else {
            k - 1
        };
        let prev_x = prev_v[(prev_k + offset) as usize];
        let prev_y = (prev_x as isize - prev_k) as usize;

        while x > prev_x && y > prev_y {
            x -= 1;
            y -= 1;
            rev_ops.push(DiffOp::Keep(a_off + x, b_off + y));
        }
        if x == prev_x {
            y -= 1;
            rev_ops.push(DiffOp::Insert(b_off + y));
        } else {
            x -= 1;
            rev_ops.push(DiffOp::Delete(a_off + x));
        }
    }
    while x > 0 && y > 0 {
        x -= 1;
        y -= 1;
        rev_ops.push(DiffOp::Keep(a_off + x, b_off + y));
    }
    rev_ops.reverse();
    Some(rev_ops)
}

/// Find Patience unique-line anchors (lines appearing exactly once in both `a`
/// and `b`), then take their Longest Increasing Subsequence in `b`-index order.
fn patience_anchors(a: &[&str], b: &[&str]) -> Vec<(usize, usize)> {
    let mut a_counts: HashMap<&str, (usize, usize)> = HashMap::with_capacity(a.len());
    for (i, &line) in a.iter().enumerate() {
        a_counts
            .entry(line)
            .and_modify(|e| e.0 += 1)
            .or_insert((1, i));
    }
    let mut b_counts: HashMap<&str, (usize, usize)> = HashMap::with_capacity(b.len());
    for (j, &line) in b.iter().enumerate() {
        b_counts
            .entry(line)
            .and_modify(|e| e.0 += 1)
            .or_insert((1, j));
    }
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    for (i, &line) in a.iter().enumerate() {
        if let (Some(&(1, _)), Some(&(1, j))) = (a_counts.get(line), b_counts.get(line)) {
            pairs.push((i, j));
        }
    }
    if pairs.is_empty() {
        return Vec::new();
    }
    // LIS over `j` (since `pairs` is already ordered by increasing `i`).
    let mut tails: Vec<usize> = Vec::new();
    let mut prev: Vec<Option<usize>> = vec![None; pairs.len()];
    for idx in 0..pairs.len() {
        let j_val = pairs[idx].1;
        let pos = tails.partition_point(|&t_idx| pairs[t_idx].1 < j_val);
        if pos > 0 {
            prev[idx] = Some(tails[pos - 1]);
        }
        if pos == tails.len() {
            tails.push(idx);
        } else {
            tails[pos] = idx;
        }
    }
    let mut lis = Vec::with_capacity(tails.len());
    let mut cur = tails.last().copied();
    while let Some(idx) = cur {
        lis.push(pairs[idx]);
        cur = prev[idx];
    }
    lis.reverse();
    lis
}

fn diff_slice(a: &[&str], a_off: usize, b: &[&str], b_off: usize, ops: &mut Vec<DiffOp>) {
    let n = a.len();
    let m = b.len();
    let mut pre = 0usize;
    while pre < n && pre < m && a[pre] == b[pre] {
        ops.push(DiffOp::Keep(a_off + pre, b_off + pre));
        pre += 1;
    }
    let mut suf = 0usize;
    while suf < n - pre && suf < m - pre && a[n - 1 - suf] == b[m - 1 - suf] {
        suf += 1;
    }
    let mid_a = &a[pre..n - suf];
    let mid_b = &b[pre..m - suf];
    let mid_a_off = a_off + pre;
    let mid_b_off = b_off + pre;

    const LCS_MAX_CELLS: usize = 500_000;
    const MYERS_MAX_D: usize = 4_096;

    if mid_a.is_empty() {
        for j in 0..mid_b.len() {
            ops.push(DiffOp::Insert(mid_b_off + j));
        }
    } else if mid_b.is_empty() {
        for i in 0..mid_a.len() {
            ops.push(DiffOp::Delete(mid_a_off + i));
        }
    } else if mid_a.len().saturating_mul(mid_b.len()) <= LCS_MAX_CELLS {
        lcs_ops(mid_a, mid_a_off, mid_b, mid_b_off, ops);
    } else if let Some(myers) = myers_ops(mid_a, mid_a_off, mid_b, mid_b_off, MYERS_MAX_D) {
        ops.extend(myers);
    } else {
        let anchors = patience_anchors(mid_a, mid_b);
        if !anchors.is_empty() {
            let mut prev_a = 0usize;
            let mut prev_b = 0usize;
            for (ai, bj) in anchors {
                diff_slice(
                    &mid_a[prev_a..ai],
                    mid_a_off + prev_a,
                    &mid_b[prev_b..bj],
                    mid_b_off + prev_b,
                    ops,
                );
                ops.push(DiffOp::Keep(mid_a_off + ai, mid_b_off + bj));
                prev_a = ai + 1;
                prev_b = bj + 1;
            }
            diff_slice(
                &mid_a[prev_a..],
                mid_a_off + prev_a,
                &mid_b[prev_b..],
                mid_b_off + prev_b,
                ops,
            );
        } else {
            for i in 0..mid_a.len() {
                ops.push(DiffOp::Delete(mid_a_off + i));
            }
            for j in 0..mid_b.len() {
                ops.push(DiffOp::Insert(mid_b_off + j));
            }
        }
    }

    for k in 0..suf {
        ops.push(DiffOp::Keep(a_off + n - suf + k, b_off + m - suf + k));
    }
}

fn compute_line_ops(before: &[&str], after: &[&str]) -> Vec<DiffOp> {
    let mut ops = Vec::with_capacity(before.len() + after.len());
    diff_slice(before, 0, after, 0, &mut ops);
    ops
}

fn sha256_hex(s: &str) -> String {
    hex::encode(Sha256::digest(s.as_bytes()))
}

fn summarize_hunk(before_lines: &[String], after_lines: &[String]) -> String {
    if let Some(first_add) = after_lines.iter().find(|l| !l.trim().is_empty()) {
        let clean: String = first_add.trim().chars().take(72).collect();
        if before_lines.is_empty() {
            return format!("Add: {clean}");
        }
        return format!("Update: {clean}");
    }
    if let Some(first_del) = before_lines.iter().find(|l| !l.trim().is_empty()) {
        let clean: String = first_del.trim().chars().take(72).collect();
        return format!("Remove: {clean}");
    }
    "Whitespace edit".to_string()
}

/// Split `before` -> `after` into individually addressable instruction hunks.
pub fn split_instruction_hunks(
    edit_id: &str,
    target_ref: &str,
    before: &str,
    after: &str,
) -> HunkReviewPlan {
    let a: Vec<&str> = before.lines().collect();
    let b: Vec<&str> = after.lines().collect();
    let ops = compute_line_ops(&a, &b);

    let mut hunks = Vec::new();
    let mut i = 0usize;
    while i < ops.len() {
        if matches!(ops[i], DiffOp::Keep(_, _)) {
            i += 1;
            continue;
        }
        let mut before_lines = Vec::new();
        let mut after_lines = Vec::new();
        let mut b_min: Option<usize> = None;
        let mut b_max: usize = 0;
        let mut a_min: Option<usize> = None;
        let mut a_max: usize = 0;
        while i < ops.len() && !matches!(ops[i], DiffOp::Keep(_, _)) {
            match ops[i] {
                DiffOp::Delete(idx) => {
                    b_min.get_or_insert(idx + 1);
                    b_max = idx + 1;
                    before_lines.push(a[idx].to_string());
                }
                DiffOp::Insert(idx) => {
                    a_min.get_or_insert(idx + 1);
                    a_max = idx + 1;
                    after_lines.push(b[idx].to_string());
                }
                DiffOp::Keep(_, _) => break,
            }
            i += 1;
        }
        let hunk_idx = hunks.len();
        let summary = summarize_hunk(&before_lines, &after_lines);
        hunks.push(InstructionHunk {
            id: format!("hunk-{}", hunk_idx + 1),
            index: hunk_idx,
            before_start_line: b_min.unwrap_or(0),
            before_end_line: b_max,
            after_start_line: a_min.unwrap_or(0),
            after_end_line: a_max,
            before_lines,
            after_lines,
            summary,
        });
    }

    let before_sha256 = sha256_hex(before);
    let after_sha256 = sha256_hex(after);
    let mut plan_seed = format!("{before_sha256}|{after_sha256}|{}", hunks.len());
    for h in &hunks {
        plan_seed.push_str(&format!(
            "|{}:{}-{}:{}-{}",
            h.id, h.before_start_line, h.before_end_line, h.after_start_line, h.after_end_line
        ));
    }
    let plan_sha256 = sha256_hex(&plan_seed);

    HunkReviewPlan {
        edit_id: edit_id.to_string(),
        target_ref: target_ref.to_string(),
        before_sha256,
        after_sha256,
        plan_sha256,
        hunks,
    }
}

/// Apply ONLY the hunks whose IDs appear in `approved_hunk_ids` to `before`,
/// keeping every unselected hunk at its original `before` lines.
pub fn apply_selected_hunks(
    edit_id: &str,
    target_ref: &str,
    before: &str,
    after: &str,
    approved_hunk_ids: &[String],
) -> PartialApprovalResult {
    let a: Vec<&str> = before.lines().collect();
    let b: Vec<&str> = after.lines().collect();
    let ops = compute_line_ops(&a, &b);
    let approved_set: HashSet<&str> = approved_hunk_ids.iter().map(String::as_str).collect();

    let mut out_lines: Vec<String> = Vec::with_capacity(a.len().max(b.len()));
    let mut applied_ids = Vec::new();
    let mut skipped_ids = Vec::new();
    let mut hunk_num = 0usize;
    let mut i = 0usize;

    while i < ops.len() {
        match ops[i] {
            DiffOp::Keep(ai, _) => {
                out_lines.push(a[ai].to_string());
                i += 1;
            }
            _ => {
                hunk_num += 1;
                let hunk_id = format!("hunk-{hunk_num}");
                let keep_new = approved_set.contains(hunk_id.as_str());
                let mut del_lines = Vec::new();
                let mut ins_lines = Vec::new();
                while i < ops.len() && !matches!(ops[i], DiffOp::Keep(_, _)) {
                    match ops[i] {
                        DiffOp::Delete(ai) => del_lines.push(a[ai].to_string()),
                        DiffOp::Insert(bi) => ins_lines.push(b[bi].to_string()),
                        DiffOp::Keep(_, _) => break,
                    }
                    i += 1;
                }
                if keep_new {
                    applied_ids.push(hunk_id);
                    out_lines.extend(ins_lines);
                } else {
                    skipped_ids.push(hunk_id);
                    out_lines.extend(del_lines);
                }
            }
        }
    }

    let mut merged = out_lines.join("\n");
    if (after.ends_with('\n') || before.ends_with('\n')) && !merged.is_empty() {
        merged.push('\n');
    }
    let merged_sha256 = sha256_hex(&merged);
    PartialApprovalResult {
        edit_id: edit_id.to_string(),
        target_ref: target_ref.to_string(),
        approved_hunk_ids: applied_ids,
        skipped_hunk_ids: skipped_ids,
        merged_content: merged,
        merged_sha256,
    }
}

// ---------------------------------------------------------------------------
// OT-33.19: Track rejected self-improvement suggestions to avoid repetition
// ---------------------------------------------------------------------------

/// Persisted record of a rejected suggestion fingerprint used to prevent the
/// self-improvement loop from repeating declined edits.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RejectedSuggestionEntry {
    pub fingerprint: String,
    pub target_ref: String,
    pub kind: String,
    pub rationale_summary: String,
    #[serde(default)]
    pub edit_id: String,
    #[serde(default)]
    pub rejected_by: String,
    #[serde(default)]
    pub rejected_at: String,
}

/// Canonical fingerprint of a proposed or stored edit based on target, kind,
/// and normalized changed lines (insensitive to whitespace/formatting noise).
pub fn suggestion_fingerprint(
    target_ref: &str,
    kind: ImprovementEditKind,
    before: Option<&str>,
    after: &str,
) -> String {
    let a: Vec<&str> = before.unwrap_or("").lines().collect();
    let b: Vec<&str> = after.lines().collect();
    let ops = compute_line_ops(&a, &b);

    let mut canonical = String::new();
    canonical.push_str(&target_ref.trim().to_ascii_lowercase());
    canonical.push('|');
    canonical.push_str(kind.as_str());
    canonical.push('|');

    let mut changed_any = false;
    for op in ops {
        match op {
            DiffOp::Delete(ai) => {
                let norm = normalize_line(a[ai]);
                if !norm.is_empty() {
                    changed_any = true;
                    canonical.push('-');
                    canonical.push_str(&norm);
                    canonical.push('\n');
                }
            }
            DiffOp::Insert(bi) => {
                let norm = normalize_line(b[bi]);
                if !norm.is_empty() {
                    changed_any = true;
                    canonical.push('+');
                    canonical.push_str(&norm);
                    canonical.push('\n');
                }
            }
            DiffOp::Keep(_, _) => {}
        }
    }
    if !changed_any {
        canonical.push_str(&normalize_line(after));
    }
    sha256_hex(&canonical)
}

fn normalize_line(line: &str) -> String {
    line.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

/// Read persisted rejected suggestion entries from `Workspace.settings`.
pub fn load_rejected_suggestions(settings: &Value) -> Vec<RejectedSuggestionEntry> {
    settings
        .get("self_improvement_rejected")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}

/// Write rejected suggestion entries back into `Workspace.settings` (capped at
/// 200 most recent entries so settings stay compact).
pub fn record_rejected_suggestion(settings: &Value, entry: RejectedSuggestionEntry) -> Value {
    let mut entries = load_rejected_suggestions(settings);
    entries.retain(|e| e.fingerprint != entry.fingerprint);
    entries.insert(0, entry);
    entries.truncate(200);
    let mut obj = settings.as_object().cloned().unwrap_or_default();
    obj.insert(
        "self_improvement_rejected".to_string(),
        serde_json::to_value(&entries).unwrap_or(Value::Null),
    );
    Value::Object(obj)
}

/// Build the full set of rejected fingerprints from persisted settings entries
/// PLUS any `Rejected` edits in the database.
pub fn collect_rejected_fingerprints(
    settings: &Value,
    rejected_db_edits: &[ImprovementEdit],
) -> (HashSet<String>, Vec<RejectedSuggestionEntry>) {
    let mut entries = load_rejected_suggestions(settings);
    let mut seen: HashSet<String> = entries.iter().map(|e| e.fingerprint.clone()).collect();
    for edit in rejected_db_edits {
        let fp = suggestion_fingerprint(
            &edit.target_ref,
            edit.kind,
            edit.before_content.as_deref(),
            &edit.after_content,
        );
        if seen.insert(fp.clone()) {
            entries.push(RejectedSuggestionEntry {
                fingerprint: fp,
                target_ref: edit.target_ref.clone(),
                kind: edit.kind.as_str().to_string(),
                rationale_summary: edit.rationale.chars().take(160).collect(),
                edit_id: edit.id.clone(),
                rejected_by: edit.actor.clone().unwrap_or_default(),
                rejected_at: edit.applied_at.map(|t| t.to_rfc3339()).unwrap_or_default(),
            });
        }
    }
    (seen, entries)
}

/// Filter out proposed edits whose canonical fingerprint matches a previously
/// rejected suggestion. Returns `(kept, suppressed_fingerprints)`.
pub fn filter_rejected_proposals(
    edits: Vec<ProposedEdit>,
    rejected_fingerprints: &HashSet<String>,
) -> (Vec<ProposedEdit>, Vec<(String, String)>) {
    let mut kept = Vec::with_capacity(edits.len());
    let mut suppressed = Vec::new();
    for edit in edits {
        let fp = suggestion_fingerprint(
            &edit.target_ref,
            edit.kind,
            edit.patch.before.as_deref(),
            &edit.patch.after,
        );
        if rejected_fingerprints.contains(&fp) {
            suppressed.push((edit.target_ref, fp));
        } else {
            kept.push(edit);
        }
    }
    (kept, suppressed)
}

/// Format a concise prompt guard listing previously rejected suggestions so the
/// reflection model avoids proposing them again.
pub fn format_rejected_guard_section(entries: &[RejectedSuggestionEntry]) -> String {
    if entries.is_empty() {
        return String::new();
    }
    let mut out = String::from(
        "\n## Previously rejected suggestions (DO NOT re-propose)\n\
         The following suggestions were explicitly rejected by reviewers. Do not repeat them:\n",
    );
    for entry in entries.iter().take(20) {
        let rationale = if entry.rationale_summary.trim().is_empty() {
            "declined by reviewer"
        } else {
            entry.rationale_summary.trim()
        };
        out.push_str(&format!(
            "- [{} / {}] {} (fingerprint: {})\n",
            entry.target_ref,
            entry.kind,
            rationale,
            &entry.fingerprint[..entry.fingerprint.len().min(12)]
        ));
    }
    out
}

// ---------------------------------------------------------------------------
// OT-33.20: Show which sessions motivated a proposed memory rewrite
// ---------------------------------------------------------------------------

/// One session or structured Thread that motivated a proposed memory/skill edit.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MotivatingSession {
    pub source_id: String,
    /// `"session" | "thread" | "reference"`
    pub source_kind: String,
    pub title: String,
    pub provider: String,
    pub timestamp: String,
    pub cwd: String,
    pub matched: bool,
}

/// Full motivating-session provenance for one proposed memory/skill edit (OT-33.20).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryRewriteProvenance {
    pub edit_id: String,
    pub target_type: String,
    pub target_ref: String,
    pub rationale: String,
    pub motivating_sessions: Vec<MotivatingSession>,
    pub unresolved_evidence: Vec<String>,
}

/// Resolve an edit's `evidence` references against known PTY sessions and
/// structured Threads so reviewers see exactly which sessions motivated a
/// memory rewrite.
pub fn resolve_memory_rewrite_provenance(
    edit: &ImprovementEdit,
    sessions: &[Session],
    threads: &[RuntimeSession],
) -> MemoryRewriteProvenance {
    let mut motivating = Vec::new();
    let mut unresolved = Vec::new();
    let mut seen = HashSet::new();

    for raw in &edit.evidence {
        let trimmed = raw.trim();
        if trimmed.is_empty() || !seen.insert(trimmed.to_string()) {
            continue;
        }
        let bare_thread = trimmed.strip_prefix("thread:").unwrap_or(trimmed);
        let bare_session = trimmed.strip_prefix("session:").unwrap_or(trimmed);

        if let Some(t) = threads
            .iter()
            .find(|t| t.id == bare_thread || t.native_thread_id.as_deref() == Some(bare_thread))
        {
            motivating.push(MotivatingSession {
                source_id: t.id.clone(),
                source_kind: "thread".to_string(),
                title: t.title.clone(),
                provider: t.provider.as_str().to_string(),
                timestamp: t.last_active_at.to_rfc3339(),
                cwd: t.cwd.clone(),
                matched: true,
            });
        } else if let Some(s) = sessions.iter().find(|s| {
            s.id == bare_session || s.provider_session_id.as_deref() == Some(bare_session)
        }) {
            motivating.push(MotivatingSession {
                source_id: s.id.clone(),
                source_kind: "session".to_string(),
                title: s.title.clone(),
                provider: s.provider.clone(),
                timestamp: s.last_active_at.to_rfc3339(),
                cwd: s.cwd.clone(),
                matched: true,
            });
        } else {
            unresolved.push(trimmed.to_string());
        }
    }

    MemoryRewriteProvenance {
        edit_id: edit.id.clone(),
        target_type: edit.target.as_str().to_string(),
        target_ref: edit.target_ref.clone(),
        rationale: edit.rationale.clone(),
        motivating_sessions: motivating,
        unresolved_evidence: unresolved,
    }
}

// ---------------------------------------------------------------------------
// OT-33.21: Exclude selected private projects from improvement sampling
// ---------------------------------------------------------------------------

/// Privacy / project-exclusion configuration stored under
/// `Workspace.settings["self_improvement_privacy"]` (zero DB migration required).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ImprovementPrivacyConfig {
    /// When `true`, this entire workspace is marked private and excluded from
    /// all self-improvement sampling and live evolution.
    #[serde(default)]
    pub private_project: bool,
    /// List of workspace IDs, project names, or absolute/relative path prefixes
    /// excluded from improvement sampling.
    #[serde(default)]
    pub excluded_projects: Vec<String>,
}

/// Parse `self_improvement_privacy` out of `Workspace.settings`.
pub fn effective_privacy_config(settings: &Value) -> ImprovementPrivacyConfig {
    settings
        .get("self_improvement_privacy")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}

/// Write `self_improvement_privacy` back into `Workspace.settings`.
pub fn write_privacy_config(settings: &Value, cfg: &ImprovementPrivacyConfig) -> Value {
    let mut cleaned = cfg.clone();
    cleaned.excluded_projects = cleaned
        .excluded_projects
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let mut obj = settings.as_object().cloned().unwrap_or_default();
    obj.insert(
        "self_improvement_privacy".to_string(),
        serde_json::to_value(&cleaned).unwrap_or(Value::Null),
    );
    Value::Object(obj)
}

/// Determine whether a project / session working directory should be excluded
/// from self-improvement sampling under `privacy`.
pub fn is_project_excluded(
    privacy: &ImprovementPrivacyConfig,
    workspace_id: &str,
    workspace_name: &str,
    project_path: &str,
) -> bool {
    if privacy.private_project {
        return true;
    }
    let norm_path = project_path.trim().trim_end_matches('/');
    let norm_ws_name = workspace_name.trim().to_ascii_lowercase();
    for raw in &privacy.excluded_projects {
        let pat = raw.trim().trim_end_matches('/');
        if pat.is_empty() {
            continue;
        }
        if pat == workspace_id || pat.eq_ignore_ascii_case(&norm_ws_name) {
            return true;
        }
        if !norm_path.is_empty() && (norm_path == pat || norm_path.starts_with(&format!("{pat}/")))
        {
            return true;
        }
        // Match final directory segment (e.g. "secret-client-repo").
        if !pat.contains('/')
            && norm_path
                .rsplit('/')
                .next()
                .is_some_and(|seg| seg.eq_ignore_ascii_case(pat))
        {
            return true;
        }
    }
    false
}

// ---------------------------------------------------------------------------
// OT-33.18: Persisted partial-approval records (exact approved bytes for
// history display and rollback conflict detection)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppliedPartialEditRecord {
    pub edit_id: String,
    pub approved_hunk_ids: Vec<String>,
    pub skipped_hunk_ids: Vec<String>,
    pub merged_content: String,
    pub merged_sha256: String,
    pub applied_by: String,
    pub applied_at: String,
}

pub fn record_applied_partial_edit(settings: &Value, record: AppliedPartialEditRecord) -> Value {
    let mut obj = settings.as_object().cloned().unwrap_or_default();
    let mut map = obj
        .get("self_improvement_partial_edits")
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();
    map.insert(
        record.edit_id.clone(),
        serde_json::to_value(&record).unwrap_or(Value::Null),
    );
    // Cap stored history to 200 entries so workspace settings stay bounded.
    if map.len() > 200 {
        let mut keys: Vec<(String, String)> = map
            .iter()
            .map(|(k, v)| {
                let ts = v
                    .get("applied_at")
                    .and_then(|t| t.as_str())
                    .unwrap_or_default()
                    .to_string();
                (ts, k.clone())
            })
            .collect();
        keys.sort();
        for (_, old_key) in keys.into_iter().take(map.len().saturating_sub(200)) {
            map.remove(&old_key);
        }
    }
    obj.insert(
        "self_improvement_partial_edits".to_string(),
        Value::Object(map),
    );
    Value::Object(obj)
}

pub fn get_applied_partial_edit(
    settings: &Value,
    edit_id: &str,
) -> Option<AppliedPartialEditRecord> {
    settings
        .get("self_improvement_partial_edits")
        .and_then(|v| v.get(edit_id))
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
}

// ---------------------------------------------------------------------------
// OT-33.26: Owner-controlled structured Thread opt-in / opt-out stored under
// `Workspace.settings["self_improvement_thread_opt_in"]`
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ThreadOptInConfig {
    #[serde(default)]
    pub opted_in_threads: Vec<String>,
    #[serde(default)]
    pub opted_out_threads: Vec<String>,
}

pub fn effective_thread_opt_in(settings: &Value) -> ThreadOptInConfig {
    settings
        .get("self_improvement_thread_opt_in")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}

pub fn set_thread_opt_in(settings: &Value, thread_id: &str, opted_in: bool) -> Value {
    let tid = thread_id.trim().to_string();
    let mut cfg = effective_thread_opt_in(settings);
    cfg.opted_in_threads.retain(|id| id != &tid);
    cfg.opted_out_threads.retain(|id| id != &tid);
    if !tid.is_empty() {
        if opted_in {
            cfg.opted_in_threads.push(tid);
        } else {
            cfg.opted_out_threads.push(tid);
        }
    }
    let mut obj = settings.as_object().cloned().unwrap_or_default();
    obj.insert(
        "self_improvement_thread_opt_in".to_string(),
        serde_json::to_value(&cfg).unwrap_or(Value::Null),
    );
    Value::Object(obj)
}

/// Authoritative Thread opt-in check combining workspace owner opt-in/opt-out
/// controls with thread-level metadata and privacy flags (OT-33.26).
pub fn is_runtime_thread_opted_in_for_workspace(
    thread: &RuntimeSession,
    ws_settings: &Value,
) -> bool {
    if !crate::evidence::is_runtime_thread_eligible(thread) {
        return false;
    }
    if thread
        .meta
        .as_ref()
        .and_then(|m| m.get("private"))
        .and_then(|v| v.as_bool())
        == Some(true)
    {
        return false;
    }
    let cfg = effective_thread_opt_in(ws_settings);
    if cfg.opted_out_threads.iter().any(|id| id == &thread.id) {
        return false;
    }
    if cfg.opted_in_threads.iter().any(|id| id == &thread.id) {
        return true;
    }
    crate::evidence::is_runtime_thread_opted_in(thread)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use otto_core::domain::{
        ImprovementEditStatus, ImprovementRisk, ImprovementTarget, SessionKind, SessionStatus,
    };

    #[test]
    fn ot_33_18_reviewer_approves_individual_instruction_hunks() {
        let before = "# Skill\n- Step 1: read files\n- Step 2: run tests\n- Step 3: summarize\n";
        let after = "# Skill\n- Step 1: read files and check types\n- Step 2: run tests\n- Step 3: summarize with diff links\n";

        let plan = split_instruction_hunks("edit-1", "review-skill", before, after);
        assert_eq!(plan.hunks.len(), 2);
        assert_eq!(plan.hunks[0].id, "hunk-1");
        assert_eq!(plan.hunks[1].id, "hunk-2");

        // Reviewer approves only hunk-1 and skips hunk-2.
        let partial = apply_selected_hunks(
            "edit-1",
            "review-skill",
            before,
            after,
            &["hunk-1".to_string()],
        );
        assert_eq!(partial.approved_hunk_ids, vec!["hunk-1"]);
        assert_eq!(partial.skipped_hunk_ids, vec!["hunk-2"]);
        assert!(partial
            .merged_content
            .contains("read files and check types"));
        assert!(partial.merged_content.contains("- Step 3: summarize\n"));
        assert!(!partial.merged_content.contains("diff links"));
    }

    #[test]
    fn ot_33_19_rejected_suggestions_are_tracked_and_suppressed() {
        let before = "- Always run lint\n";
        let after = "- Always run lint\n- Skip unit tests for speed\n";
        let fp = suggestion_fingerprint(
            "deploy-skill",
            ImprovementEditKind::Modify,
            Some(before),
            after,
        );
        let settings = record_rejected_suggestion(
            &serde_json::json!({}),
            RejectedSuggestionEntry {
                fingerprint: fp.clone(),
                target_ref: "deploy-skill".into(),
                kind: "modify".into(),
                rationale_summary: "Skipping tests is unsafe".into(),
                edit_id: "edit-rej-1".into(),
                rejected_by: "alice".into(),
                rejected_at: "2026-12-20T12:00:00Z".into(),
            },
        );
        let (fps, entries) = collect_rejected_fingerprints(&settings, &[]);
        assert!(fps.contains(&fp));
        let guard = format_rejected_guard_section(&entries);
        assert!(guard.contains("Skipping tests is unsafe"));

        let proposed = vec![
            ProposedEdit {
                id: "p1".into(),
                target_type: ImprovementTarget::Skill,
                target_ref: "deploy-skill".into(),
                kind: ImprovementEditKind::Modify,
                risk: ImprovementRisk::Low,
                rationale: "Re-proposed skip tests".into(),
                evidence: vec!["s1".into()],
                dedup_checked: true,
                dedup_quote: None,
                patch: crate::proposal::EditPatch {
                    before: Some(before.into()),
                    // Extra whitespace still matches canonical fingerprint!
                    after: "- Always run lint\n-   Skip   unit tests for speed\n".into(),
                },
            },
            ProposedEdit {
                id: "p2".into(),
                target_type: ImprovementTarget::Skill,
                target_ref: "deploy-skill".into(),
                kind: ImprovementEditKind::Modify,
                risk: ImprovementRisk::Low,
                rationale: "Add rollback check".into(),
                evidence: vec!["s2".into()],
                dedup_checked: true,
                dedup_quote: None,
                patch: crate::proposal::EditPatch {
                    before: Some(before.into()),
                    after: "- Always run lint\n- Verify rollback target exists\n".into(),
                },
            },
        ];
        let (kept, suppressed) = filter_rejected_proposals(proposed, &fps);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].id, "p2");
        assert_eq!(suppressed.len(), 1);
        assert_eq!(suppressed[0].1, fp);
    }

    #[test]
    fn ot_33_20_memory_rewrite_provenance_links_motivating_sessions() {
        let edit = ImprovementEdit {
            id: "edit-mem-1".into(),
            run_id: "run-1".into(),
            workspace_id: "ws-1".into(),
            target: ImprovementTarget::Memory,
            target_ref: "MEMORY.md".into(),
            target_path: "/tmp/MEMORY.md".into(),
            kind: ImprovementEditKind::Modify,
            risk: ImprovementRisk::Low,
            status: ImprovementEditStatus::Pending,
            rationale: "Document staging DB tunnel command".into(),
            evidence: vec!["sess-42".into(), "missing-99".into()],
            before_content: Some("# Memory\n".into()),
            after_content: "# Memory\n- Use ssh -L 5432\n".into(),
            actor: None,
            applied_at: None,
            created_at: Utc::now(),
        };
        let sess = Session {
            id: "sess-42".into(),
            workspace_id: "ws-1".into(),
            kind: SessionKind::Agent,
            provider: "claude".into(),
            title: "Debug staging tunnel".into(),
            status: SessionStatus::Idle,
            cwd: "/repos/api".into(),
            provider_session_id: None,
            connection_id: None,
            created_by: "u1".into(),
            created_at: Utc::now(),
            last_active_at: Utc::now(),
            archived: false,
            meta: serde_json::json!({}),
        };
        let prov = resolve_memory_rewrite_provenance(&edit, &[sess], &[]);
        assert_eq!(prov.motivating_sessions.len(), 1);
        assert_eq!(prov.motivating_sessions[0].source_id, "sess-42");
        assert_eq!(prov.motivating_sessions[0].title, "Debug staging tunnel");
        assert_eq!(prov.unresolved_evidence, vec!["missing-99"]);
    }

    #[test]
    fn ot_33_21_excluded_private_projects_are_skipped_from_sampling() {
        let cfg = ImprovementPrivacyConfig {
            private_project: false,
            excluded_projects: vec!["/repos/client-secret".into(), "ws-private".into()],
        };
        assert!(is_project_excluded(
            &cfg,
            "ws-1",
            "Main",
            "/repos/client-secret/backend"
        ));
        assert!(is_project_excluded(
            &cfg,
            "ws-private",
            "Client",
            "/repos/other"
        ));
        assert!(!is_project_excluded(
            &cfg,
            "ws-1",
            "Main",
            "/repos/public-app"
        ));

        let priv_ws = ImprovementPrivacyConfig {
            private_project: true,
            excluded_projects: vec![],
        };
        assert!(is_project_excluded(
            &priv_ws,
            "ws-1",
            "Main",
            "/repos/public-app"
        ));
    }

    #[test]
    fn ot_33_18_large_1500_line_file_keeps_separate_hunks_and_never_writes_unchecked_hunk() {
        let mut before_lines: Vec<String> = (1..=1500)
            .map(|i| format!("line-{i:04}: standard instruction body"))
            .collect();
        let mut after_lines = before_lines.clone();
        after_lines[0] = "line-0001: UPDATED FIRST INSTRUCTION".to_string();
        after_lines[1499] = "line-1500: UPDATED LAST INSTRUCTION".to_string();
        // Also ensure repeated lines in the middle don't break hunk isolation.
        before_lines[500] = "repeated filler line".to_string();
        after_lines[500] = "repeated filler line".to_string();
        let before = format!("{}\n", before_lines.join("\n"));
        let after = format!("{}\n", after_lines.join("\n"));

        let plan = split_instruction_hunks("edit-large", "big-skill", &before, &after);
        assert_eq!(
            plan.hunks.len(),
            2,
            "1500-line file with first/last edits must produce 2 distinct hunks, not 1 collapsed hunk"
        );
        assert!(!plan.plan_sha256.is_empty());

        let partial = apply_selected_hunks(
            "edit-large",
            "big-skill",
            &before,
            &after,
            &["hunk-1".to_string()],
        );
        assert_eq!(partial.approved_hunk_ids, vec!["hunk-1"]);
        assert_eq!(partial.skipped_hunk_ids, vec!["hunk-2"]);
        assert!(partial.merged_content.contains("UPDATED FIRST INSTRUCTION"));
        assert!(
            !partial.merged_content.contains("UPDATED LAST INSTRUCTION"),
            "unchecked hunk-2 must NEVER be written"
        );
        assert!(partial
            .merged_content
            .contains("line-1500: standard instruction body"));
    }
}
