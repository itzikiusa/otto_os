//! Requirement-revision diffing & implementation-plan impact analyzer (OT-32.01).
//!
//! When an approved requirement or acceptance criterion changes AFTER an
//! implementation plan (and test cases / designs) already exists, this module:
//! 1. Extracts structured requirements / acceptance criteria from both the
//!    baseline story revision and the updated story revision.
//! 2. Diffs them into [`RequirementChange`] items (`added` | `modified` |
//!    `removed`) with distinctive changed terms.
//! 3. Maps every changed rule onto existing plan tasks, test cases, and
//!    designs/mockups with an explicit [`TaskReviewStatus`]:
//!    - `unchanged` — unaffected by the requirement change; existing approvals
//!      and completed checkboxes are explicitly preserved (`preserve_approval = true`).
//!    - `impacted` — references or overlaps a modified rule; requires review.
//!    - `needs_replan` — directly invalidated by a removed rule, numeric/constraint
//!      reversal, multiple changed requirements, or already-completed work that
//!      must be re-planned.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

/// Review status assigned to an existing plan task, test case, or design after
/// a requirement revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskReviewStatus {
    Unchanged,
    Impacted,
    NeedsReplan,
}

/// Kind of change detected for a single requirement / acceptance criterion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequirementChangeKind {
    Added,
    Modified,
    Removed,
}

/// One extracted requirement / acceptance criterion / business rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequirementItem {
    /// Explicit ID tag if authored (e.g. `AC-1`, `REQ-2`), else a stable
    /// section-scoped identifier (`SEC-1`).
    pub id: String,
    pub explicit_id: Option<String>,
    pub section: String,
    pub text: String,
}

/// One difference between the baseline story revision and the updated revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequirementChange {
    pub id: String,
    pub section: String,
    pub kind: RequirementChangeKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    #[serde(default)]
    pub changed_terms: Vec<String>,
}

/// One parsed task from an implementation plan markdown document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedPlanTask {
    pub index: usize,
    pub title: String,
    pub line_index: usize,
    /// `"todo"` | `"in_progress"` | `"done"`
    pub progress_status: String,
    pub done_items: usize,
    pub total_items: usize,
    pub body_text: String,
}

/// Lightweight test-case reference fed into [`analyze_plan_impact`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestCaseRef {
    pub id: String,
    pub title: String,
    pub category: String,
    /// e.g. `"approved"` | `"draft"` | `"rejected"`
    pub status: String,
    pub body_text: String,
}

/// Lightweight design / mockup reference fed into [`analyze_plan_impact`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesignRef {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub summary: String,
}

/// Impact assessment for one existing implementation-plan task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskImpact {
    pub task_index: usize,
    pub title: String,
    pub line_index: usize,
    pub progress_status: String,
    pub review_status: TaskReviewStatus,
    /// `true` when unrelated to all requirement changes so prior progress and
    /// approvals remain intact.
    pub preserve_approval: bool,
    #[serde(default)]
    pub matched_change_ids: Vec<String>,
    #[serde(default)]
    pub reasons: Vec<String>,
}

/// Impact assessment for one existing test case.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestImpact {
    pub id: String,
    pub title: String,
    pub category: String,
    pub current_status: String,
    pub review_status: TaskReviewStatus,
    pub preserve_approval: bool,
    #[serde(default)]
    pub matched_change_ids: Vec<String>,
    #[serde(default)]
    pub reasons: Vec<String>,
}

/// Impact assessment for one existing design / mockup artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesignImpact {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub review_status: TaskReviewStatus,
    pub preserve_approval: bool,
    #[serde(default)]
    pub matched_change_ids: Vec<String>,
    #[serde(default)]
    pub reasons: Vec<String>,
}

/// Rollup counts for a [`PlanImpactReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanImpactSummary {
    pub requirement_changes: usize,
    pub unchanged_tasks: usize,
    pub impacted_tasks: usize,
    pub needs_replan_tasks: usize,
    pub preserved_task_approvals: usize,
    pub affected_tests: usize,
    pub preserved_test_approvals: usize,
    pub affected_designs: usize,
    pub preserved_design_approvals: usize,
    pub unmapped_added_requirements: usize,
}

/// Complete requirement-revision impact report against an existing plan,
/// test suite, and designs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanImpactReport {
    pub has_changes: bool,
    pub changes: Vec<RequirementChange>,
    pub tasks: Vec<TaskImpact>,
    pub tests: Vec<TestImpact>,
    pub designs: Vec<DesignImpact>,
    #[serde(default)]
    pub unmapped_added_requirements: Vec<String>,
    pub summary: PlanImpactSummary,
}

// ---------------------------------------------------------------------------
// Tokenization & explicit-ID helpers
// ---------------------------------------------------------------------------

const STOP_WORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "been", "being", "by", "can", "could", "do", "does",
    "done", "for", "from", "given", "has", "have", "if", "in", "into", "is", "it", "its", "may",
    "must", "need", "needs", "not", "of", "on", "only", "or", "per", "shall", "should", "so",
    "such", "task", "that", "the", "their", "them", "then", "there", "these", "they", "this", "to",
    "upon", "use", "user", "users", "using", "verify", "via", "want", "was", "we", "were", "what",
    "when", "where", "which", "while", "who", "will", "with", "within", "without", "would",
];

pub(crate) fn significant_tokens(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for raw in text.split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_') {
        let cleaned = raw
            .trim_matches(|c: char| c == '-' || c == '_')
            .to_ascii_lowercase();
        if cleaned.is_empty() {
            continue;
        }
        // Keep numeric tokens (e.g. "3", "5", "15", "2000") because rule edits
        // often alter numeric limits; drop 1-char alphabetic noise.
        let is_num = cleaned.chars().all(|c| c.is_ascii_digit());
        if !is_num && (cleaned.len() < 3 || STOP_WORDS.contains(&cleaned.as_str())) {
            continue;
        }
        out.insert(cleaned);
    }
    out
}

fn numeric_tokens(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn has_negation_flip(before: &str, after: &str) -> bool {
    const NEG: &[&str] = &[
        "not", "never", "disable", "disabled", "forbid", "prevent", "no",
    ];
    let count = |s: &str| {
        s.split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|w| NEG.contains(&w.to_ascii_lowercase().as_str()))
            .count()
    };
    count(before) != count(after)
}

/// Extract an explicit requirement tag from the start of a line or anywhere in
/// text (e.g. `AC-1`, `REQ-12`, `RULE-3`, `R1`).
fn leading_explicit_id(text: &str) -> Option<String> {
    let t = text
        .trim_start()
        .trim_start_matches('[')
        .trim_start_matches("**");
    let mut end = t.find([':', ']', ' ', ')', '—', '-'])?;
    // Allow `AC-1:` or `REQ-12:` where `-` is inside the ID.
    if let Some(rest) = t[end..].strip_prefix('-') {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 {
            end += 1 + digits;
        }
    }
    let candidate = t[..end].trim_end_matches("**").trim();
    if is_requirement_tag(candidate) {
        Some(candidate.to_ascii_uppercase())
    } else {
        None
    }
}

fn is_requirement_tag(token: &str) -> bool {
    let upper = token.to_ascii_uppercase();
    for prefix in [
        "AC-", "REQ-", "RULE-", "FR-", "NFR-", "BR-", "AC", "REQ", "R",
    ] {
        if let Some(rest) = upper.strip_prefix(prefix) {
            if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
                return true;
            }
        }
    }
    false
}

fn find_explicit_ids_in_text(text: &str) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    for raw in text.split(|c: char| !c.is_ascii_alphanumeric() && c != '-') {
        let trimmed = raw.trim_matches('-');
        if is_requirement_tag(trimmed) {
            ids.insert(trimmed.to_ascii_uppercase());
        }
    }
    ids
}

fn strip_list_marker(line: &str) -> Option<&str> {
    let t = line.trim_start();
    if let Some(rest) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")) {
        let rest = rest.trim_start();
        if rest.len() >= 4
            && rest.starts_with('[')
            && rest.as_bytes().get(2) == Some(&b']')
            && rest.as_bytes().get(3) == Some(&b' ')
        {
            return Some(rest[4..].trim());
        }
        return Some(rest.trim());
    }
    let digits = t.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits > 0 {
        let rest = &t[digits..];
        if let Some(after) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
            return Some(after.trim());
        }
    }
    None
}

fn parse_heading(line: &str) -> Option<(usize, String)> {
    let t = line.trim_start();
    let level = t.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&level) && t.as_bytes().get(level) == Some(&b' ') {
        let title = t[level + 1..].trim();
        if !title.is_empty() {
            return Some((level, title.to_string()));
        }
    }
    None
}

fn normalize_text(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

// ---------------------------------------------------------------------------
// 1. Requirement extraction & diffing
// ---------------------------------------------------------------------------

/// Extract structured requirements, rules, and acceptance criteria from story
/// markdown.
pub fn extract_requirements(body_md: &str) -> Vec<RequirementItem> {
    let mut items = Vec::new();
    let mut section = "Overview".to_string();
    let mut section_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut paragraph_buf: Vec<String> = Vec::new();

    let flush_para = |paragraph_buf: &mut Vec<String>,
                      section: &str,
                      section_counts: &mut BTreeMap<String, usize>,
                      items: &mut Vec<RequirementItem>| {
        if paragraph_buf.is_empty() {
            return;
        }
        let text = paragraph_buf.join(" ").trim().to_string();
        paragraph_buf.clear();
        if text.is_empty() {
            return;
        }
        let explicit = leading_explicit_id(&text);
        let idx = section_counts.entry(section.to_string()).or_insert(0);
        *idx += 1;
        let id = explicit
            .clone()
            .unwrap_or_else(|| format!("{}#{}", slug_section(section), *idx));
        items.push(RequirementItem {
            id,
            explicit_id: explicit,
            section: section.to_string(),
            text,
        });
    };

    let mut in_fence = false;
    for raw_line in body_md.replace("\r\n", "\n").lines() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if trimmed.is_empty() {
            flush_para(
                &mut paragraph_buf,
                &section,
                &mut section_counts,
                &mut items,
            );
            continue;
        }
        if let Some((_lvl, title)) = parse_heading(raw_line) {
            flush_para(
                &mut paragraph_buf,
                &section,
                &mut section_counts,
                &mut items,
            );
            section = title;
            continue;
        }
        if let Some(item_text) = strip_list_marker(raw_line) {
            flush_para(
                &mut paragraph_buf,
                &section,
                &mut section_counts,
                &mut items,
            );
            if !item_text.is_empty() {
                let explicit = leading_explicit_id(item_text);
                let idx = section_counts.entry(section.clone()).or_insert(0);
                *idx += 1;
                let id = explicit
                    .clone()
                    .unwrap_or_else(|| format!("{}#{}", slug_section(&section), *idx));
                items.push(RequirementItem {
                    id,
                    explicit_id: explicit,
                    section: section.clone(),
                    text: item_text.to_string(),
                });
            }
            continue;
        }
        paragraph_buf.push(trimmed.to_string());
    }
    flush_para(
        &mut paragraph_buf,
        &section,
        &mut section_counts,
        &mut items,
    );
    items
}

fn slug_section(section: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for c in section.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_end_matches('-');
    if trimmed.is_empty() {
        "req".into()
    } else {
        trimmed.into()
    }
}

fn jaccard(a: &BTreeSet<String>, b: &BTreeSet<String>) -> f64 {
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    let inter = a.intersection(b).count();
    let union = a.union(b).count();
    if union == 0 {
        0.0
    } else {
        inter as f64 / union as f64
    }
}

/// Diff requirements extracted from `base_md` vs `updated_md`, detecting
/// added, modified, and removed rules.
pub fn diff_requirements(base_md: &str, updated_md: &str) -> Vec<RequirementChange> {
    let base_items = extract_requirements(base_md);
    let updated_items = extract_requirements(updated_md);

    let mut matched_base = vec![false; base_items.len()];
    let mut matched_updated = vec![false; updated_items.len()];
    let mut changes: Vec<RequirementChange> = Vec::new();

    // Pass 1: exact explicit ID matches (e.g. AC-2 -> AC-2).
    for (bi, b) in base_items.iter().enumerate() {
        let Some(ref bid) = b.explicit_id else {
            continue;
        };
        if let Some((ui, u)) = updated_items
            .iter()
            .enumerate()
            .find(|(ui, u)| !matched_updated[*ui] && u.explicit_id.as_deref() == Some(bid.as_str()))
        {
            matched_base[bi] = true;
            matched_updated[ui] = true;
            if normalize_text(&b.text) != normalize_text(&u.text) {
                changes.push(RequirementChange {
                    id: bid.clone(),
                    section: u.section.clone(),
                    kind: RequirementChangeKind::Modified,
                    before: Some(b.text.clone()),
                    after: Some(u.text.clone()),
                    changed_terms: diff_terms(&b.text, &u.text),
                });
            }
        }
    }

    // Pass 2: exact normalized text matches (unchanged).
    for (bi, b) in base_items.iter().enumerate() {
        if matched_base[bi] {
            continue;
        }
        let bn = normalize_text(&b.text);
        if let Some((ui, _)) = updated_items
            .iter()
            .enumerate()
            .find(|(ui, u)| !matched_updated[*ui] && normalize_text(&u.text) == bn)
        {
            matched_base[bi] = true;
            matched_updated[ui] = true;
        }
    }

    // Pass 3: high-similarity match to detect modified rules without explicit IDs.
    let base_tokens: Vec<BTreeSet<String>> = base_items
        .iter()
        .map(|i| significant_tokens(&i.text))
        .collect();
    let updated_tokens: Vec<BTreeSet<String>> = updated_items
        .iter()
        .map(|i| significant_tokens(&i.text))
        .collect();

    for (bi, b) in base_items.iter().enumerate() {
        if matched_base[bi] {
            continue;
        }
        let mut best: Option<(usize, f64)> = None;
        for (ui, u) in updated_items.iter().enumerate() {
            if matched_updated[ui] {
                continue;
            }
            let same_section = b.section.eq_ignore_ascii_case(&u.section);
            let sim = jaccard(&base_tokens[bi], &updated_tokens[ui]);
            let threshold = if same_section { 0.30 } else { 0.45 };
            if sim >= threshold && best.is_none_or(|(_, s)| sim > s) {
                best = Some((ui, sim));
            }
        }
        if let Some((ui, _)) = best {
            matched_base[bi] = true;
            matched_updated[ui] = true;
            let u = &updated_items[ui];
            changes.push(RequirementChange {
                id: u.id.clone(),
                section: u.section.clone(),
                kind: RequirementChangeKind::Modified,
                before: Some(b.text.clone()),
                after: Some(u.text.clone()),
                changed_terms: diff_terms(&b.text, &u.text),
            });
        }
    }

    // Pass 4: remaining unmatched base items are Removed; updated items are Added.
    for (bi, b) in base_items.iter().enumerate() {
        if !matched_base[bi] {
            changes.push(RequirementChange {
                id: b.id.clone(),
                section: b.section.clone(),
                kind: RequirementChangeKind::Removed,
                before: Some(b.text.clone()),
                after: None,
                changed_terms: significant_tokens(&b.text).into_iter().collect(),
            });
        }
    }
    for (ui, u) in updated_items.iter().enumerate() {
        if !matched_updated[ui] {
            changes.push(RequirementChange {
                id: u.id.clone(),
                section: u.section.clone(),
                kind: RequirementChangeKind::Added,
                before: None,
                after: Some(u.text.clone()),
                changed_terms: significant_tokens(&u.text).into_iter().collect(),
            });
        }
    }

    changes
}

fn diff_terms(before: &str, after: &str) -> Vec<String> {
    let bt = significant_tokens(before);
    let at = significant_tokens(after);
    bt.symmetric_difference(&at).cloned().collect()
}

// ---------------------------------------------------------------------------
// 2. Plan parser (mirrors ui/src/modules/product/plan_parse.ts)
// ---------------------------------------------------------------------------

/// Parse implementation-plan markdown into structured [`ParsedPlanTask`] items.
pub fn parse_plan_tasks(plan_md: &str) -> Vec<ParsedPlanTask> {
    let mut tasks: Vec<ParsedPlanTask> = Vec::new();
    let mut current: Option<(String, usize, usize, usize, usize, Vec<String>)> = None;

    let finalize = |cur: Option<(String, usize, usize, usize, usize, Vec<String>)>,
                    tasks: &mut Vec<ParsedPlanTask>| {
        if let Some((title, line_index, done, in_prog, total, body_lines)) = cur {
            let progress_status = if total == 0 {
                "todo"
            } else if done == total {
                "done"
            } else if done > 0 || in_prog > 0 {
                "in_progress"
            } else {
                "todo"
            };
            let index = tasks.len();
            tasks.push(ParsedPlanTask {
                index,
                title,
                line_index,
                progress_status: progress_status.into(),
                done_items: done,
                total_items: total,
                body_text: body_lines.join("\n"),
            });
        }
    };

    for (line_idx, raw_line) in plan_md.replace("\r\n", "\n").lines().enumerate() {
        if let Some((lvl, title)) = parse_heading(raw_line) {
            if (2..=4).contains(&lvl) {
                finalize(current.take(), &mut tasks);
                current = Some((title, line_idx, 0, 0, 0, Vec::new()));
                continue;
            }
        }
        if let Some((_, _, done, in_prog, total, body_lines)) = current.as_mut() {
            let trimmed = raw_line.trim_start();
            if let Some(rest) = trimmed
                .strip_prefix("- [")
                .or_else(|| trimmed.strip_prefix("* ["))
            {
                if rest.len() >= 3 && rest.as_bytes().get(1) == Some(&b']') {
                    let marker = rest.as_bytes()[0] as char;
                    if matches!(marker, ' ' | 'x' | 'X' | '~' | '>' | '-') {
                        *total += 1;
                        if matches!(marker, 'x' | 'X') {
                            *done += 1;
                        } else if matches!(marker, '~' | '>' | '-') {
                            *in_prog += 1;
                        }
                    }
                }
            }
            if !raw_line.trim().is_empty() {
                body_lines.push(raw_line.trim().to_string());
            }
        }
    }
    finalize(current.take(), &mut tasks);
    tasks
}

// ---------------------------------------------------------------------------
// 3. Impact analyzer (tasks, tests, designs)
// ---------------------------------------------------------------------------

struct MatchAssessment {
    matched: bool,
    severe: bool,
    reason: String,
}

const GENERIC_OVERLAP_TOKENS: &[&str] = &[
    "minute", "minutes", "second", "seconds", "hour", "hours", "day", "days", "week", "weeks",
    "month", "months", "time", "valid", "after", "before", "every", "each", "link", "event",
    "events", "send", "show", "display", "record", "records", "check", "confirm", "screen",
    "template", "flow",
];

fn is_topic_token(tok: &str) -> bool {
    !tok.chars().all(|c| c.is_ascii_digit())
        && !is_requirement_tag(tok)
        && !GENERIC_OVERLAP_TOKENS.contains(&tok)
}

fn assess_change_match(
    change: &RequirementChange,
    artifact_tokens: &BTreeSet<String>,
    artifact_ids: &BTreeSet<String>,
    artifact_done_or_approved: bool,
) -> MatchAssessment {
    // 1. Explicit requirement ID reference (e.g. `AC-2` cited in task/test).
    let change_id_upper = change.id.to_ascii_uppercase();
    let change_has_explicit_id = is_requirement_tag(&change_id_upper);
    let explicit_id_hit = change_has_explicit_id && artifact_ids.contains(&change_id_upper);

    // If the requirement has an explicit tag (e.g. `AC-1`) AND the artifact
    // explicitly scopes itself to OTHER requirement tag(s) (e.g. `AC-2`) without
    // citing `AC-1`, do not spuriously flag it on incidental token overlap.
    if change_has_explicit_id && !artifact_ids.is_empty() && !explicit_id_hit {
        return MatchAssessment {
            matched: false,
            severe: false,
            reason: String::new(),
        };
    }

    // 2. Domain-token overlap with the changed requirement's text (excluding
    //    bare numbers, requirement IDs, and generic unit/time words like "minutes").
    let mut change_tokens = BTreeSet::new();
    if let Some(ref b) = change.before {
        change_tokens.extend(
            significant_tokens(b)
                .into_iter()
                .filter(|t| is_topic_token(t)),
        );
    }
    if let Some(ref a) = change.after {
        change_tokens.extend(
            significant_tokens(a)
                .into_iter()
                .filter(|t| is_topic_token(t)),
        );
    }
    let shared: Vec<String> = change_tokens
        .intersection(artifact_tokens)
        .filter(|t| is_topic_token(t))
        .cloned()
        .collect();
    let overlap_ratio = if change_tokens.is_empty() {
        0.0
    } else {
        shared.len() as f64 / change_tokens.len() as f64
    };

    // High-precision threshold so unrelated tasks/tests/designs stay `unchanged`.
    let semantic_hit = shared.len() >= 2 && (overlap_ratio >= 0.25 || shared.len() >= 3);

    if !explicit_id_hit && !semantic_hit {
        return MatchAssessment {
            matched: false,
            severe: false,
            reason: String::new(),
        };
    }

    // Determine severity (`needs_replan` vs `impacted`).
    let numeric_or_polarity_changed = match (&change.before, &change.after) {
        (Some(b), Some(a)) => numeric_tokens(b) != numeric_tokens(a) || has_negation_flip(b, a),
        _ => false,
    };
    let severe = matches!(change.kind, RequirementChangeKind::Removed)
        || (explicit_id_hit && (numeric_or_polarity_changed || artifact_done_or_approved))
        || (numeric_or_polarity_changed && shared.len() >= 3)
        || (artifact_done_or_approved && overlap_ratio >= 0.40);

    let reason = if explicit_id_hit {
        format!(
            "references {:?} requirement {} ({})",
            change.kind, change.id, change.section
        )
    } else {
        let preview = shared
            .iter()
            .take(4)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "overlaps {:?} rule {} ({}) on terms: {}",
            change.kind, change.id, change.section, preview
        )
    };

    MatchAssessment {
        matched: true,
        severe,
        reason,
    }
}

/// Analyze how approved requirement changes between `base_story_md` and
/// `updated_story_md` impact an existing implementation plan, test cases, and
/// designs/mockups — preserving approvals on every unrelated item.
pub fn analyze_plan_impact(
    base_story_md: &str,
    updated_story_md: &str,
    plan_md: &str,
    tests: &[TestCaseRef],
    designs: &[DesignRef],
) -> PlanImpactReport {
    let changes = diff_requirements(base_story_md, updated_story_md);
    let parsed_tasks = parse_plan_tasks(plan_md);

    let mut matched_added_ids: BTreeSet<String> = BTreeSet::new();

    let mut task_impacts = Vec::with_capacity(parsed_tasks.len());
    for task in &parsed_tasks {
        let combined = format!("{}\n{}", task.title, task.body_text);
        let tokens = significant_tokens(&combined);
        let ids = find_explicit_ids_in_text(&combined);
        let is_done = task.progress_status == "done";

        let mut matched_ids = Vec::new();
        let mut reasons = Vec::new();
        let mut any_severe = false;

        for ch in &changes {
            let assessment = assess_change_match(ch, &tokens, &ids, is_done);
            if assessment.matched {
                if ch.kind == RequirementChangeKind::Added {
                    matched_added_ids.insert(ch.id.clone());
                }
                matched_ids.push(ch.id.clone());
                reasons.push(assessment.reason);
                if assessment.severe {
                    any_severe = true;
                }
            }
        }

        let review_status = if matched_ids.is_empty() {
            TaskReviewStatus::Unchanged
        } else if any_severe || matched_ids.len() >= 2 {
            TaskReviewStatus::NeedsReplan
        } else {
            TaskReviewStatus::Impacted
        };

        task_impacts.push(TaskImpact {
            task_index: task.index,
            title: task.title.clone(),
            line_index: task.line_index,
            progress_status: task.progress_status.clone(),
            review_status,
            preserve_approval: review_status == TaskReviewStatus::Unchanged,
            matched_change_ids: matched_ids,
            reasons,
        });
    }

    let mut test_impacts = Vec::with_capacity(tests.len());
    for tc in tests {
        let combined = format!("{} {}\n{}", tc.title, tc.category, tc.body_text);
        let tokens = significant_tokens(&combined);
        let ids = find_explicit_ids_in_text(&combined);
        let is_approved = tc.status.eq_ignore_ascii_case("approved");

        let mut matched_ids = Vec::new();
        let mut reasons = Vec::new();
        let mut any_severe = false;

        for ch in &changes {
            let assessment = assess_change_match(ch, &tokens, &ids, is_approved);
            if assessment.matched {
                matched_ids.push(ch.id.clone());
                reasons.push(assessment.reason);
                if assessment.severe {
                    any_severe = true;
                }
            }
        }

        let review_status = if matched_ids.is_empty() {
            TaskReviewStatus::Unchanged
        } else if any_severe || matched_ids.len() >= 2 {
            TaskReviewStatus::NeedsReplan
        } else {
            TaskReviewStatus::Impacted
        };

        test_impacts.push(TestImpact {
            id: tc.id.clone(),
            title: tc.title.clone(),
            category: tc.category.clone(),
            current_status: tc.status.clone(),
            review_status,
            preserve_approval: review_status == TaskReviewStatus::Unchanged,
            matched_change_ids: matched_ids,
            reasons,
        });
    }

    let mut design_impacts = Vec::with_capacity(designs.len());
    for d in designs {
        let combined = format!("{} {}\n{}", d.name, d.kind, d.summary);
        let tokens = significant_tokens(&combined);
        let ids = find_explicit_ids_in_text(&combined);

        let mut matched_ids = Vec::new();
        let mut reasons = Vec::new();
        let mut any_severe = false;

        for ch in &changes {
            let assessment = assess_change_match(ch, &tokens, &ids, false);
            if assessment.matched {
                matched_ids.push(ch.id.clone());
                reasons.push(assessment.reason);
                if assessment.severe {
                    any_severe = true;
                }
            }
        }

        let review_status = if matched_ids.is_empty() {
            TaskReviewStatus::Unchanged
        } else if any_severe || matched_ids.len() >= 2 {
            TaskReviewStatus::NeedsReplan
        } else {
            TaskReviewStatus::Impacted
        };

        design_impacts.push(DesignImpact {
            id: d.id.clone(),
            name: d.name.clone(),
            kind: d.kind.clone(),
            review_status,
            preserve_approval: review_status == TaskReviewStatus::Unchanged,
            matched_change_ids: matched_ids,
            reasons,
        });
    }

    let unmapped_added_requirements: Vec<String> = changes
        .iter()
        .filter(|c| c.kind == RequirementChangeKind::Added && !matched_added_ids.contains(&c.id))
        .map(|c| c.id.clone())
        .collect();

    let unchanged_tasks = task_impacts
        .iter()
        .filter(|t| t.review_status == TaskReviewStatus::Unchanged)
        .count();
    let impacted_tasks = task_impacts
        .iter()
        .filter(|t| t.review_status == TaskReviewStatus::Impacted)
        .count();
    let needs_replan_tasks = task_impacts
        .iter()
        .filter(|t| t.review_status == TaskReviewStatus::NeedsReplan)
        .count();
    let preserved_task_approvals = task_impacts.iter().filter(|t| t.preserve_approval).count();
    let affected_tests = test_impacts
        .iter()
        .filter(|t| t.review_status != TaskReviewStatus::Unchanged)
        .count();
    let preserved_test_approvals = test_impacts
        .iter()
        .filter(|t| t.preserve_approval && t.current_status.eq_ignore_ascii_case("approved"))
        .count();
    let affected_designs = design_impacts
        .iter()
        .filter(|d| d.review_status != TaskReviewStatus::Unchanged)
        .count();
    let preserved_design_approvals = design_impacts
        .iter()
        .filter(|d| d.preserve_approval)
        .count();

    let summary = PlanImpactSummary {
        requirement_changes: changes.len(),
        unchanged_tasks,
        impacted_tasks,
        needs_replan_tasks,
        preserved_task_approvals,
        affected_tests,
        preserved_test_approvals,
        affected_designs,
        preserved_design_approvals,
        unmapped_added_requirements: unmapped_added_requirements.len(),
    };

    PlanImpactReport {
        has_changes: !changes.is_empty(),
        changes,
        tasks: task_impacts,
        tests: test_impacts,
        designs: design_impacts,
        unmapped_added_requirements,
        summary,
    }
}

/// Annotate affected tasks in an existing implementation plan with explicit
/// impact review notices while keeping every checkbox and line of `unchanged`
/// tasks byte-for-byte untouched.
pub fn apply_impact_review_to_plan(plan_md: &str, report: &PlanImpactReport) -> String {
    let by_line: BTreeMap<usize, &TaskImpact> = report
        .tasks
        .iter()
        .filter(|t| t.review_status != TaskReviewStatus::Unchanged)
        .map(|t| (t.line_index, t))
        .collect();
    if by_line.is_empty() {
        return plan_md.to_string();
    }

    let mut out_lines: Vec<String> = Vec::new();
    for (idx, line) in plan_md.replace("\r\n", "\n").lines().enumerate() {
        out_lines.push(line.to_string());
        if let Some(impact) = by_line.get(&idx) {
            let tag = match impact.review_status {
                TaskReviewStatus::Impacted => "IMPACTED",
                TaskReviewStatus::NeedsReplan => "NEEDS_REPLAN",
                TaskReviewStatus::Unchanged => continue,
            };
            let ids = impact.matched_change_ids.join(", ");
            out_lines.push(format!(
                "> **Impact Review [{tag}]**: requirement change(s) `{ids}` — {}",
                impact.reasons.join("; ")
            ));
        }
    }
    out_lines.join("\n")
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    const BASE_STORY: &str = "\
## Acceptance Criteria

- AC-1: Lock user account for 15 minutes after 5 failed password attempts.
- AC-2: Send password reset link via email valid for 30 minutes.
- AC-3: Audit log records every login success and failure event.
";

    const UPDATED_STORY_ONE_RULE_CHANGED: &str = "\
## Acceptance Criteria

- AC-1: Lock user account for 30 minutes after 3 failed password attempts and trigger security alert.
- AC-2: Send password reset link via email valid for 30 minutes.
- AC-3: Audit log records every login success and failure event.
";

    const EXISTING_PLAN: &str = "\
### Task 1: Implement account lockout counter (AC-1)
**Goal:** Enforce failed password attempt lockout threshold and lockout window.
- [x] Track failed password attempt counter per user account
- [x] Lock account after threshold is reached
**Verify:** Unit test confirms lockout duration and threshold.

### Task 2: Password reset email token flow (AC-2)
**Goal:** Issue and validate time-limited password reset email tokens.
- [x] Generate signed reset token valid for 30 minutes
- [x] Send reset link via email provider
**Verify:** Token expires after 30 minutes.

### Task 3: Login audit log writer (AC-3)
**Goal:** Persist structured audit log records for login events.
- [x] Write audit log row on login success and failure
**Verify:** Audit query returns both events.
";

    #[test]
    fn changing_one_rule_flags_only_affected_tasks_tests_and_designs_preserving_unrelated_approvals(
    ) {
        let tests = vec![
            TestCaseRef {
                id: "tc-lockout".into(),
                title: "Account lockout triggers after failed password attempts (AC-1)".into(),
                category: "security".into(),
                status: "approved".into(),
                body_text: "Submit 5 failed password attempts and verify 15 minute lockout.".into(),
            },
            TestCaseRef {
                id: "tc-reset".into(),
                title: "Password reset email link expires after 30 minutes (AC-2)".into(),
                category: "happy".into(),
                status: "approved".into(),
                body_text: "Request password reset link via email and verify 30 minute expiry."
                    .into(),
            },
            TestCaseRef {
                id: "tc-audit".into(),
                title: "Audit log records login events (AC-3)".into(),
                category: "happy".into(),
                status: "approved".into(),
                body_text: "Confirm audit log entry exists for login success and failure.".into(),
            },
        ];
        let designs = vec![
            DesignRef {
                id: "des-lockout".into(),
                name: "lockout-banner.mmd".into(),
                kind: "mockup".into(),
                summary:
                    "Account lockout screen showing 15 minute cooldown after 5 failed attempts"
                        .into(),
            },
            DesignRef {
                id: "des-reset".into(),
                name: "reset-email-template.html".into(),
                kind: "mockup".into(),
                summary: "Password reset email template with 30 minute expiration link".into(),
            },
        ];

        let report = analyze_plan_impact(
            BASE_STORY,
            UPDATED_STORY_ONE_RULE_CHANGED,
            EXISTING_PLAN,
            &tests,
            &designs,
        );

        assert!(report.has_changes);
        assert_eq!(report.changes.len(), 1);
        assert_eq!(report.changes[0].id, "AC-1");
        assert_eq!(report.changes[0].kind, RequirementChangeKind::Modified);

        // Task 1 (already done + numeric limit changed on AC-1) needs replan.
        assert_eq!(report.tasks[0].review_status, TaskReviewStatus::NeedsReplan);
        assert!(!report.tasks[0].preserve_approval);
        assert_eq!(report.tasks[0].matched_change_ids, vec!["AC-1"]);

        // Tasks 2 and 3 are completely unchanged and keep their approvals!
        assert_eq!(report.tasks[1].review_status, TaskReviewStatus::Unchanged);
        assert!(report.tasks[1].preserve_approval);
        assert_eq!(report.tasks[2].review_status, TaskReviewStatus::Unchanged);
        assert!(report.tasks[2].preserve_approval);

        // Only tc-lockout is invalidated; tc-reset and tc-audit keep their approved status!
        assert_eq!(report.tests[0].review_status, TaskReviewStatus::NeedsReplan);
        assert!(!report.tests[0].preserve_approval);
        assert_eq!(report.tests[1].review_status, TaskReviewStatus::Unchanged);
        assert!(report.tests[1].preserve_approval);
        assert_eq!(report.tests[2].review_status, TaskReviewStatus::Unchanged);
        assert!(report.tests[2].preserve_approval);
        assert_eq!(report.summary.preserved_test_approvals, 2);
        assert_eq!(report.summary.affected_tests, 1);

        // Only lockout-banner design is affected; reset-email-template stays unchanged!
        assert_ne!(report.designs[0].review_status, TaskReviewStatus::Unchanged);
        assert!(!report.designs[0].preserve_approval);
        assert_eq!(report.designs[1].review_status, TaskReviewStatus::Unchanged);
        assert!(report.designs[1].preserve_approval);
        assert_eq!(report.summary.affected_designs, 1);
        assert_eq!(report.summary.preserved_design_approvals, 1);
    }

    #[test]
    fn subtle_non_numeric_rule_tweak_on_todo_task_marks_impacted_not_needs_replan() {
        let base = "## Acceptance Criteria\n\n- AC-1: Display lockout message banner to user on login form.\n";
        let updated = "## Acceptance Criteria\n\n- AC-1: Display localized lockout message banner with support link on login form.\n";
        let plan = "\
### Task 1: Render lockout banner on login form (AC-1)
**Goal:** Display lockout message banner on the login form.
- [ ] Render banner component when account is locked
**Verify:** Banner renders on login screen.
";
        let report = analyze_plan_impact(base, updated, plan, &[], &[]);
        assert_eq!(report.tasks[0].review_status, TaskReviewStatus::Impacted);
        assert!(!report.tasks[0].preserve_approval);
    }

    #[test]
    fn added_unmapped_requirement_is_reported_and_apply_preserves_unrelated_checkboxes() {
        let updated = format!(
            "{UPDATED_STORY_ONE_RULE_CHANGED}- AC-4: Support hardware WebAuthn passkeys for enterprise admins.\n"
        );
        let report = analyze_plan_impact(BASE_STORY, &updated, EXISTING_PLAN, &[], &[]);
        assert_eq!(report.unmapped_added_requirements, vec!["AC-4"]);

        let annotated = apply_impact_review_to_plan(EXISTING_PLAN, &report);
        assert!(annotated.contains("Impact Review [NEEDS_REPLAN]"));
        // Unrelated tasks retain their checked-off items verbatim and get no banner.
        assert!(annotated.contains("- [x] Generate signed reset token valid for 30 minutes"));
        assert!(annotated.contains("- [x] Write audit log row on login success and failure"));
        assert_eq!(annotated.matches("Impact Review").count(), 1);
    }

    #[test]
    fn removed_requirement_triggers_needs_replan() {
        let updated = "\
## Acceptance Criteria

- AC-2: Send password reset link via email valid for 30 minutes.
- AC-3: Audit log records every login success and failure event.
";
        let report = analyze_plan_impact(BASE_STORY, updated, EXISTING_PLAN, &[], &[]);
        assert_eq!(report.changes.len(), 1);
        assert_eq!(report.changes[0].kind, RequirementChangeKind::Removed);
        assert_eq!(report.tasks[0].review_status, TaskReviewStatus::NeedsReplan);
        assert_eq!(report.tasks[1].review_status, TaskReviewStatus::Unchanged);
        assert_eq!(report.tasks[2].review_status, TaskReviewStatus::Unchanged);
    }
}
