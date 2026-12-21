//! Story quality, consistency, and domain intelligence engines:
//! - OT-32.05: Highlight mutually exclusive acceptance examples
//! - OT-32.06: Identify undefined domain terms across linked stories
//! - OT-32.15: Suggest splitting independent outcomes into smaller delivery units
//! - OT-32.16: Expose negative cases absent from an existing test plan
//! - OT-32.17: Detect examples inconsistent with stated numeric limits
//! - OT-32.20: Preserve user-authored terminology across agent rewrites
//! - OT-32.21: Distinguish withdrawn requirements from completed ones
//!
//! Every analysis is strictly local/read-only: local draft edits are always
//! preserved intact and zero external Jira/Confluence updates are sent.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::plan_impact::{extract_requirements, significant_tokens};

// ---------------------------------------------------------------------------
// OT-32.05 — Highlight mutually exclusive acceptance examples
// ---------------------------------------------------------------------------

/// One pair of acceptance examples or rules that contradict each other.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MutuallyExclusivePair {
    pub id: String,
    pub example_a_id: String,
    pub example_a_text: String,
    pub example_a_source: String,
    pub example_b_id: String,
    pub example_b_text: String,
    pub example_b_source: String,
    pub conflict_axis: String,
    pub shared_subject_tokens: Vec<String>,
    pub explanation: String,
}

#[derive(Debug, Clone)]
struct CandidateExample {
    id: String,
    text: String,
    source: String,
    tokens: BTreeSet<String>,
}

const OPPOSING_POLARITIES: &[(&[&str], &[&str], &str)] = &[
    (
        &[
            "allow",
            "allowed",
            "permit",
            "permitted",
            "accept",
            "accepted",
            "grant",
            "succeed",
            "succeeds",
            "200",
            "201",
            "204",
        ],
        &[
            "deny",
            "denied",
            "reject",
            "rejected",
            "block",
            "blocked",
            "forbid",
            "forbidden",
            "refuse",
            "fail",
            "fails",
            "400",
            "401",
            "403",
            "422",
        ],
        "allow_vs_deny",
    ),
    (
        &[
            "must",
            "required",
            "require",
            "mandatory",
            "always",
            "enforce",
        ],
        &[
            "must not",
            "never",
            "optional",
            "skip",
            "skipped",
            "omit",
            "prohibited",
            "forbidden",
        ],
        "mandatory_vs_prohibited",
    ),
    (
        &[
            "enable", "enabled", "show", "visible", "display", "open", "active",
        ],
        &[
            "disable", "disabled", "hide", "hidden", "suppress", "close", "closed", "inactive",
        ],
        "enabled_vs_disabled",
    ),
    (
        &[
            "synchronous",
            "sync",
            "immediate",
            "immediately",
            "inline",
            "blocking",
        ],
        &[
            "asynchronous",
            "async",
            "background",
            "queued",
            "deferred",
            "eventually",
        ],
        "sync_vs_async",
    ),
    (
        &["auto", "automatically", "automatic"],
        &[
            "manual",
            "manually",
            "explicit approval",
            "require approval",
            "confirm",
        ],
        "automatic_vs_manual",
    ),
];

fn contains_phrase(lower: &str, phrase: &str) -> bool {
    if phrase.contains(' ') {
        return lower.contains(phrase);
    }
    lower
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .any(|w| w == phrase)
}

/// Evaluate positive vs negative polarity after masking negated phrases first,
/// so `"must not"` resolves as negative without also matching `"must"`, and
/// `"not allowed"` / `"cannot"` do not spuriously trigger positive tokens (OT-32.05).
fn polarity_flags(lower: &str, pos: &[&str], neg: &[&str]) -> (bool, bool) {
    let mut masked = lower.to_string();
    let mut has_neg = false;
    // Match multi-word negative phrases first and strip them from `masked`
    // before checking positive phrases.
    let mut sorted_neg: Vec<&str> = neg.to_vec();
    sorted_neg.sort_by_key(|p| std::cmp::Reverse(p.len()));
    for n in sorted_neg {
        if contains_phrase(&masked, n) {
            has_neg = true;
            if n.contains(' ') {
                masked = masked.replace(n, " ");
            }
        }
    }
    // Also strip generic "not <pos>" / "never <pos>" so e.g. "not permitted"
    // or "not required" counts as negative rather than positive.
    for p in pos {
        for neg_prefix in ["not ", "never ", "no longer ", "cannot ", "can not "] {
            let negated = format!("{neg_prefix}{p}");
            if masked.contains(&negated) {
                has_neg = true;
                masked = masked.replace(&negated, " ");
            }
        }
    }
    let has_pos = pos.iter().any(|p| contains_phrase(&masked, p));
    (has_pos, has_neg)
}

fn stem_subject_token(tok: &str) -> String {
    if tok.len() >= 5 && tok.ends_with('s') && !tok.ends_with("ss") {
        tok[..tok.len() - 1].to_string()
    } else {
        tok.to_string()
    }
}

fn subject_tokens(text: &str) -> BTreeSet<String> {
    significant_tokens(text)
        .into_iter()
        .map(|t| stem_subject_token(&t))
        .collect()
}

fn collect_examples(md: &str, source: &str) -> Vec<CandidateExample> {
    let mut out = Vec::new();
    let reqs = extract_requirements(md);
    if !reqs.is_empty() {
        for r in reqs {
            out.push(CandidateExample {
                id: r.id,
                text: r.text.clone(),
                source: source.to_string(),
                tokens: subject_tokens(&r.text),
            });
        }
        return out;
    }
    for (idx, line) in md.lines().enumerate() {
        let trimmed = line.trim().trim_start_matches(['-', '*', '•']).trim();
        if trimmed.len() < 12 || trimmed.starts_with('#') {
            continue;
        }
        out.push(CandidateExample {
            id: format!("EX-{}", idx + 1),
            text: trimmed.to_string(),
            source: source.to_string(),
            tokens: subject_tokens(trimmed),
        });
    }
    out
}

/// Detect mutually exclusive acceptance examples within `local_draft_md` and
/// optionally across a newer `remote_fixture_md` revision (OT-32.05).
pub fn find_mutually_exclusive_examples(
    local_draft_md: &str,
    remote_fixture_md: Option<&str>,
) -> Vec<MutuallyExclusivePair> {
    let mut items = collect_examples(local_draft_md, "local_draft");
    if let Some(remote) = remote_fixture_md {
        let existing: BTreeSet<String> = items
            .iter()
            .map(|x| x.text.trim().to_ascii_lowercase())
            .collect();
        for ex in collect_examples(remote, "remote_revision") {
            if !existing.contains(&ex.text.trim().to_ascii_lowercase()) {
                items.push(ex);
            }
        }
    }

    let polarity_words: BTreeSet<&str> = OPPOSING_POLARITIES
        .iter()
        .flat_map(|(pos, neg, _)| pos.iter().chain(neg.iter()).copied())
        .collect();

    let mut pairs = Vec::new();
    let mut seen = BTreeSet::new();

    for i in 0..items.len() {
        for j in (i + 1)..items.len() {
            let a = &items[i];
            let b = &items[j];
            let shared: Vec<String> = a
                .tokens
                .intersection(&b.tokens)
                .filter(|t| !polarity_words.contains(t.as_str()))
                .cloned()
                .collect();
            if shared.len() < 2 {
                continue;
            }
            let lower_a = a.text.to_ascii_lowercase();
            let lower_b = b.text.to_ascii_lowercase();

            for (pos, neg, axis) in OPPOSING_POLARITIES {
                let (a_pos, a_neg) = polarity_flags(&lower_a, pos, neg);
                let (b_pos, b_neg) = polarity_flags(&lower_b, pos, neg);

                let mutually_exclusive =
                    (a_pos && !a_neg && b_neg && !b_pos) || (a_neg && !a_pos && b_pos && !b_neg);
                if mutually_exclusive {
                    let key = format!("{}|{}|{}", a.id, b.id, axis);
                    if seen.insert(key) {
                        pairs.push(MutuallyExclusivePair {
                            id: format!("excl-{}", pairs.len() + 1),
                            example_a_id: a.id.clone(),
                            example_a_text: a.text.clone(),
                            example_a_source: a.source.clone(),
                            example_b_id: b.id.clone(),
                            example_b_text: b.text.clone(),
                            example_b_source: b.source.clone(),
                            conflict_axis: (*axis).to_string(),
                            shared_subject_tokens: shared.clone(),
                            explanation: format!(
                                "{} ({}) and {} ({}) share subject [{}] but prescribe mutually exclusive outcomes ({axis}).",
                                a.id,
                                a.source,
                                b.id,
                                b.source,
                                shared.iter().take(4).cloned().collect::<Vec<_>>().join(", ")
                            ),
                        });
                    }
                    break;
                }
            }
        }
    }

    pairs
}

// ---------------------------------------------------------------------------
// OT-32.06 — Identify undefined domain terms across linked stories
// ---------------------------------------------------------------------------

/// One linked story input for cross-story terminology analysis.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkedStoryDoc {
    pub key: String,
    pub title: String,
    pub body_md: String,
}

/// One occurrence of a domain term in a story.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TermOccurrence {
    pub story_key: String,
    pub excerpt: String,
}

/// Domain term used across stories without an explicit definition (OT-32.06).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndefinedDomainTerm {
    pub term: String,
    pub story_count: usize,
    pub occurrence_count: usize,
    pub occurrences: Vec<TermOccurrence>,
    pub suggested_action: String,
}

const COMMON_ACRONYMS: &[&str] = &[
    "API", "URL", "URI", "HTTP", "HTTPS", "JSON", "HTML", "CSS", "SQL", "CSV", "PDF", "UI", "UX",
    "ID", "IDS", "UUID", "REST", "GRPC", "JWT", "TLS", "SSL", "SSH", "CLI", "SDK", "PR", "QA",
    "OK", "AM", "PM", "UTC", "GMT", "RFC", "AC", "FR", "NFR", "REQ", "TC", "US", "TODO", "NOTE",
    "WIP", "MVP", "FAQ", "MB", "KB", "GB", "MS", "CPU", "RAM", "IOS", "OS",
];

fn extract_defined_terms(docs: &[LinkedStoryDoc], extra_glossary: &[String]) -> BTreeSet<String> {
    let mut defined = BTreeSet::new();
    for term in extra_glossary {
        let norm = term.trim().to_ascii_lowercase();
        if !norm.is_empty() {
            defined.insert(norm);
        }
    }
    for doc in docs {
        let mut in_glossary = false;
        for line in doc.body_md.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('#') {
                let h = trimmed.trim_start_matches('#').trim().to_ascii_lowercase();
                in_glossary = h.contains("glossary")
                    || h.contains("definition")
                    || h.contains("terminology")
                    || h.contains("vocabulary");
                continue;
            }
            // Explicit definition in glossary section or `**Term**: explanation` / `Term — explanation` / `Term (means ...)`
            let clean = trimmed.trim_start_matches(['-', '*', '•']).trim();
            if in_glossary {
                if let Some((lhs, rhs)) = split_definition_line(clean) {
                    if rhs.len() >= 6 {
                        defined.insert(lhs.to_ascii_lowercase());
                    }
                }
            } else if let Some((lhs, rhs)) = split_inline_definition(clean) {
                if rhs.len() >= 6 {
                    defined.insert(lhs.to_ascii_lowercase());
                }
            }
        }
    }
    defined
}

fn split_definition_line(line: &str) -> Option<(String, String)> {
    for sep in [" — ", " - ", ": "] {
        if let Some((a, b)) = line.split_once(sep) {
            let term = a.trim().trim_matches(['*', '`', '"', '\'']).trim();
            if !term.is_empty() && term.len() <= 48 && term.split_whitespace().count() <= 4 {
                return Some((term.to_string(), b.trim().to_string()));
            }
        }
    }
    None
}

fn split_inline_definition(line: &str) -> Option<(String, String)> {
    let lower = line.to_ascii_lowercase();
    for marker in [" means ", " refers to ", " is defined as ", " stands for "] {
        if let Some(pos) = lower.find(marker) {
            let lhs = line[..pos]
                .trim()
                .trim_matches(['*', '`', '"', '\'', '(', ')'])
                .trim();
            let tail = lhs
                .rsplit(['.', ';', ','])
                .next()
                .unwrap_or(lhs)
                .trim()
                .trim_matches(['*', '`', '"', '\'']);
            if !tail.is_empty() && tail.split_whitespace().count() <= 4 {
                return Some((
                    tail.to_string(),
                    line[pos + marker.len()..].trim().to_string(),
                ));
            }
        }
    }
    // Pattern: `TERM (Full Name / Explanation)`
    if let Some(open) = line.find(" (") {
        if let Some(close) = line[open + 2..].find(')') {
            let inner = line[open + 2..open + 2 + close].trim();
            let before = line[..open].trim();
            let candidate = before
                .split_whitespace()
                .last()
                .unwrap_or("")
                .trim_matches(['*', '`', '"', '\'', ',']);
            if candidate.len() >= 2
                && candidate
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
                && inner.split_whitespace().count() >= 2
            {
                return Some((candidate.to_string(), inner.to_string()));
            }
        }
    }
    None
}

fn extract_candidate_domain_terms(line: &str) -> Vec<String> {
    let mut terms = Vec::new();
    // 1. Backticked or quoted multi-word/domain identifiers
    let mut rest = line;
    while let Some(s) = rest.find('`') {
        let after = &rest[s + 1..];
        if let Some(e) = after.find('`') {
            let inner = after[..e].trim();
            if inner.len() >= 3
                && inner.len() <= 40
                && !inner.contains('/')
                && !inner.contains('(')
                && !inner.contains('=')
                && inner.chars().any(|c| c.is_ascii_alphabetic())
            {
                terms.push(inner.to_string());
            }
            rest = &after[e + 1..];
        } else {
            break;
        }
    }

    // 2. Domain acronyms (3-6 uppercase letters, not common tech acronyms or ticket keys)
    for raw in line.split(|c: char| !c.is_alphanumeric() && c != '-') {
        if raw.contains('-') {
            continue;
        }
        if raw.len() >= 3
            && raw.len() <= 6
            && raw.chars().all(|c| c.is_ascii_uppercase())
            && !COMMON_ACRONYMS.contains(&raw)
        {
            terms.push(raw.to_string());
        }
    }

    // 3. Capitalized 2-3 word domain phrases (e.g. "Settlement Window", "Risk Tier", "Escrow Ledger")
    let words: Vec<&str> = line
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric() && c != '-'))
        .filter(|w| !w.is_empty())
        .collect();
    let skip_starters = [
        "When",
        "Given",
        "Then",
        "After",
        "Before",
        "If",
        "The",
        "This",
        "That",
        "Must",
        "Should",
        "Acceptance",
        "Criteria",
        "Summary",
        "Overview",
        "Section",
        "Story",
        "Notes",
        "Example",
        "User",
        "Admin",
        "System",
        "Ensure",
        "Verify",
        "Check",
    ];
    let mut i = 0;
    while i + 1 < words.len() {
        let w1 = words[i];
        let w2 = words[i + 1];
        let is_title = |w: &str| {
            let mut ch = w.chars();
            matches!(ch.next(), Some(c) if c.is_ascii_uppercase())
                && ch.any(|c| c.is_ascii_lowercase())
                && w.len() >= 3
                && !skip_starters.contains(&w)
        };
        if is_title(w1) && is_title(w2) {
            terms.push(format!("{w1} {w2}"));
            i += 2;
        } else {
            i += 1;
        }
    }

    terms
}

/// Identify undefined domain terms recurring across a story and its linked
/// stories (and optional newer fixture revision), without modifying drafts (OT-32.06).
pub fn find_undefined_domain_terms(
    primary: &LinkedStoryDoc,
    linked_stories: &[LinkedStoryDoc],
    known_glossary: &[String],
) -> Vec<UndefinedDomainTerm> {
    let mut all_docs = Vec::with_capacity(1 + linked_stories.len());
    all_docs.push(primary.clone());
    all_docs.extend_from_slice(linked_stories);

    let defined = extract_defined_terms(&all_docs, known_glossary);
    let mut by_term: BTreeMap<String, (String, BTreeSet<String>, Vec<TermOccurrence>)> =
        BTreeMap::new();

    for doc in &all_docs {
        for line in doc.body_md.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            for term in extract_candidate_domain_terms(trimmed) {
                let norm = term.to_ascii_lowercase();
                if defined.contains(&norm) {
                    continue;
                }
                let entry = by_term
                    .entry(norm)
                    .or_insert_with(|| (term.clone(), BTreeSet::new(), Vec::new()));
                entry.1.insert(doc.key.clone());
                if entry.2.len() < 6 {
                    entry.2.push(TermOccurrence {
                        story_key: doc.key.clone(),
                        excerpt: trimmed.chars().take(120).collect(),
                    });
                }
            }
        }
    }

    let mut result: Vec<UndefinedDomainTerm> = by_term
        .into_values()
        .filter(|(_, stories, occs)| {
            stories.len() >= 2 || (linked_stories.is_empty() && occs.len() >= 2)
        })
        .map(|(display, stories, occurrences)| UndefinedDomainTerm {
            suggested_action: format!(
                "Add a shared definition for “{display}” in the Glossary or workspace Learnings."
            ),
            term: display,
            story_count: stories.len(),
            occurrence_count: occurrences.len(),
            occurrences,
        })
        .collect();

    result.sort_by(|a, b| {
        b.story_count
            .cmp(&a.story_count)
            .then(b.occurrence_count.cmp(&a.occurrence_count))
            .then(a.term.cmp(&b.term))
    });
    result
}

// ---------------------------------------------------------------------------
// OT-32.15 — Suggest splitting independent outcomes into smaller delivery units
// ---------------------------------------------------------------------------

/// One proposed smaller delivery slice derived from independent outcomes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SplitUnitSuggestion {
    pub id: String,
    pub title: String,
    pub outcome_summary: String,
    pub criteria_ids: Vec<String>,
    pub rationale: String,
    pub estimated_share_pct: u8,
}

/// Report suggesting how to split an oversized story with independent outcomes (OT-32.15).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliverySplitReport {
    pub should_split: bool,
    pub total_outcomes: usize,
    pub independent_cluster_count: usize,
    pub suggestions: Vec<SplitUnitSuggestion>,
    pub preserved_local_md: String,
    pub external_update_sent: bool,
}

/// Cluster independent acceptance outcomes into smaller deliverable units when
/// >= 2 disjoint outcome clusters exist (OT-32.15).
pub fn suggest_delivery_splits(
    local_draft_md: &str,
    remote_fixture_md: Option<&str>,
) -> DeliverySplitReport {
    let mut reqs = extract_requirements(local_draft_md);
    if let Some(remote) = remote_fixture_md {
        let existing: BTreeSet<String> = reqs
            .iter()
            .map(|r| r.text.trim().to_ascii_lowercase())
            .collect();
        for r in extract_requirements(remote) {
            if !existing.contains(&r.text.trim().to_ascii_lowercase()) {
                reqs.push(r);
            }
        }
    }

    if reqs.len() < 2 {
        return DeliverySplitReport {
            should_split: false,
            total_outcomes: reqs.len(),
            independent_cluster_count: reqs.len(),
            suggestions: Vec::new(),
            preserved_local_md: local_draft_md.to_string(),
            external_update_sent: false,
        };
    }

    // Build connected components where two outcomes are linked if they share
    // the same specific sub-section OR >= 2 significant domain tokens OR explicit cross-ref.
    let token_sets: Vec<BTreeSet<String>> =
        reqs.iter().map(|r| significant_tokens(&r.text)).collect();
    let n = reqs.len();
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(p: &mut [usize], mut x: usize) -> usize {
        while p[x] != x {
            p[x] = p[p[x]];
            x = p[x];
        }
        x
    }
    fn has_exact_criterion_ref(text: &str, id: &str) -> bool {
        let upper_id = id.to_ascii_uppercase();
        text.split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
            .any(|tok| tok.trim_matches('-').eq_ignore_ascii_case(&upper_id))
    }
    for i in 0..n {
        for j in (i + 1)..n {
            let shared = token_sets[i].intersection(&token_sets[j]).count();
            let cross_ref = reqs[i]
                .explicit_id
                .as_ref()
                .is_some_and(|id| has_exact_criterion_ref(&reqs[j].text, id))
                || reqs[j]
                    .explicit_id
                    .as_ref()
                    .is_some_and(|id| has_exact_criterion_ref(&reqs[i].text, id));
            if shared >= 2 || cross_ref {
                let ri = find(&mut parent, i);
                let rj = find(&mut parent, j);
                if ri != rj {
                    parent[rj] = ri;
                }
            }
        }
    }

    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for i in 0..n {
        let root = find(&mut parent, i);
        groups.entry(root).or_default().push(i);
    }

    let total = n;
    let should_split = groups.len() >= 2 && total >= 3;
    let mut suggestions = Vec::new();
    for (idx, members) in groups.values().enumerate() {
        let criteria_ids: Vec<String> = members.iter().map(|&i| reqs[i].id.clone()).collect();
        let first = &reqs[members[0]];
        let lead_words: String = first
            .text
            .split_whitespace()
            .take(8)
            .collect::<Vec<_>>()
            .join(" ");
        let share = ((members.len() * 100) / total.max(1)) as u8;
        suggestions.push(SplitUnitSuggestion {
            id: format!("split-{}", idx + 1),
            title: format!("Slice {}: {}", idx + 1, lead_words),
            outcome_summary: first.text.clone(),
            criteria_ids,
            rationale: format!(
                "{} independent outcome(s) with no cross-dependencies on other slices; can ship and verify separately.",
                members.len()
            ),
            estimated_share_pct: share.max(1),
        });
    }

    DeliverySplitReport {
        should_split,
        total_outcomes: total,
        independent_cluster_count: groups.len(),
        suggestions: if should_split {
            suggestions
        } else {
            Vec::new()
        },
        preserved_local_md: local_draft_md.to_string(),
        external_update_sent: false,
    }
}

// ---------------------------------------------------------------------------
// OT-32.16 — Expose negative cases absent from an existing test plan
// ---------------------------------------------------------------------------

/// One negative/failure scenario missing from the story's current test plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingNegativeCase {
    pub id: String,
    pub category: String,
    pub requirement_ref: String,
    pub suggested_title: String,
    pub expected_rejection: String,
    pub priority: String,
}

/// Audit of negative test coverage against story requirements (OT-32.16).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NegativeTestGapReport {
    pub existing_case_count: usize,
    pub existing_negative_count: usize,
    pub missing_count: usize,
    pub missing_cases: Vec<MissingNegativeCase>,
    pub external_update_sent: bool,
}

struct NegRule {
    category: &'static str,
    req_triggers: &'static [&'static str],
    test_coverage_keywords: &'static [&'static str],
    title_template: &'static str,
    expected: &'static str,
    priority: &'static str,
}

const NEGATIVE_RULES: &[NegRule] = &[
    NegRule {
        category: "unauthorized_access",
        req_triggers: &[
            "role",
            "admin",
            "permission",
            "auth",
            "token",
            "owner",
            "rbac",
            "viewer",
            "editor",
        ],
        test_coverage_keywords: &[
            "unauthorized",
            "forbidden",
            "403",
            "401",
            "permission denied",
            "unauthenticated",
            "denied",
        ],
        title_template: "Reject unauthorized caller without required permission",
        expected: "Returns 401/403 and leaves state unchanged",
        priority: "high",
    },
    NegRule {
        category: "limit_exceeded",
        req_triggers: &[
            "max",
            "maximum",
            "at most",
            "up to",
            "limit",
            "cap",
            "quota",
            "threshold",
            "mb",
            "rate",
        ],
        test_coverage_keywords: &[
            "exceed",
            "over limit",
            "too large",
            "413",
            "429",
            "quota",
            "boundary",
            "max + 1",
            "overflow",
        ],
        title_template: "Reject payload or request exceeding stated numeric limit",
        expected: "Returns validation/rate-limit error (400/413/429) with actionable guidance",
        priority: "high",
    },
    NegRule {
        category: "invalid_or_empty_input",
        req_triggers: &[
            "input", "field", "email", "form", "csv", "json", "upload", "import", "create",
            "submit",
        ],
        test_coverage_keywords: &[
            "invalid",
            "malformed",
            "empty",
            "missing field",
            "bad request",
            "400",
            "null",
            "corrupt",
        ],
        title_template: "Reject malformed, missing, or empty required input",
        expected: "Fails fast with clear field-level validation error",
        priority: "high",
    },
    NegRule {
        category: "upstream_timeout_or_failure",
        req_triggers: &[
            "webhook",
            "api",
            "sync",
            "jira",
            "confluence",
            "stripe",
            "external",
            "remote",
            "provider",
            "retry",
        ],
        test_coverage_keywords: &[
            "timeout",
            "502",
            "503",
            "network",
            "unreachable",
            "offline",
            "upstream error",
            "outage",
        ],
        title_template: "Handle upstream timeout or 5xx failure without corrupting local edits",
        expected:
            "Preserves local state, surfaces retryable error, sends no partial external mutation",
        priority: "high",
    },
    NegRule {
        category: "duplicate_or_concurrent_conflict",
        req_triggers: &[
            "publish",
            "checkout",
            "payment",
            "submit",
            "order",
            "merge",
            "concurrent",
            "idempoten",
            "revision",
        ],
        test_coverage_keywords: &[
            "duplicate",
            "conflict",
            "409",
            "concurrent",
            "race",
            "stale",
            "idempotent",
            "double",
        ],
        title_template: "Reject or safely reconcile duplicate / stale-revision concurrent updates",
        expected: "Detects stale base (409) or enforces idempotency without double-processing",
        priority: "medium",
    },
    NegRule {
        category: "expired_or_revoked_state",
        req_triggers: &[
            "session", "token", "link", "invite", "lock", "expire", "ttl", "window", "cancel",
            "revoke",
        ],
        test_coverage_keywords: &[
            "expired",
            "revoked",
            "cancelled",
            "invalidated",
            "stale token",
        ],
        title_template: "Reject expired or revoked credentials/links cleanly",
        expected: "Refuses execution and prompts safe re-authentication or refresh",
        priority: "medium",
    },
];

/// Expose negative test scenarios implied by the story draft (and optional
/// newer fixture revision) that are absent from `existing_test_titles` (OT-32.16).
pub fn find_missing_negative_test_cases(
    local_draft_md: &str,
    existing_test_titles: &[String],
    remote_fixture_md: Option<&str>,
) -> NegativeTestGapReport {
    let mut combined = local_draft_md.to_string();
    if let Some(remote) = remote_fixture_md {
        combined.push('\n');
        combined.push_str(remote);
    }
    let reqs = extract_requirements(&combined);
    let combined_lower = combined.to_ascii_lowercase();
    let tests_lower: Vec<String> = existing_test_titles
        .iter()
        .map(|t| t.to_ascii_lowercase())
        .collect();

    let existing_negative_count = tests_lower
        .iter()
        .filter(|t| {
            [
                "reject", "fail", "invalid", "error", "denied", "401", "403", "400", "409", "429",
                "timeout", "empty", "missing", "expired", "exceed", "conflict", "negative",
            ]
            .iter()
            .any(|kw| t.contains(kw))
        })
        .count();

    let mut missing_cases = Vec::new();
    for rule in NEGATIVE_RULES {
        let triggered_req = reqs
            .iter()
            .find(|r| {
                let rl = r.text.to_ascii_lowercase();
                rule.req_triggers.iter().any(|kw| rl.contains(kw))
            })
            .map(|r| r.id.clone())
            .or_else(|| {
                rule.req_triggers
                    .iter()
                    .any(|kw| combined_lower.contains(kw))
                    .then(|| "story".to_string())
            });

        let Some(req_ref) = triggered_req else {
            continue;
        };

        let covered = tests_lower
            .iter()
            .any(|t| rule.test_coverage_keywords.iter().any(|kw| t.contains(kw)));
        if !covered {
            missing_cases.push(MissingNegativeCase {
                id: format!("neg-{}", missing_cases.len() + 1),
                category: rule.category.to_string(),
                requirement_ref: req_ref,
                suggested_title: rule.title_template.to_string(),
                expected_rejection: rule.expected.to_string(),
                priority: rule.priority.to_string(),
            });
        }
    }

    NegativeTestGapReport {
        existing_case_count: existing_test_titles.len(),
        existing_negative_count,
        missing_count: missing_cases.len(),
        missing_cases,
        external_update_sent: false,
    }
}

// ---------------------------------------------------------------------------
// OT-32.17 — Detect examples inconsistent with stated numeric limits
// ---------------------------------------------------------------------------

/// Type of numeric limit stated in a requirement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LimitBoundKind {
    Max,
    Min,
    Range,
}

/// One concrete example whose numeric value violates a stated requirement limit (OT-32.17).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NumericLimitConflict {
    pub id: String,
    pub bound_kind: LimitBoundKind,
    pub limit_value: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upper_value: Option<f64>,
    pub unit: String,
    pub limit_line: String,
    pub observed_value: f64,
    pub observed_unit: String,
    pub example_line: String,
    pub explanation: String,
}

#[derive(Debug, Clone)]
struct StatedLimit {
    kind: LimitBoundKind,
    val_a: f64,
    val_b: Option<f64>,
    unit_family: &'static str,
    canonical_unit: String,
    raw_unit: String,
    line: String,
    tokens: BTreeSet<String>,
}

fn normalize_unit(raw: &str) -> Option<(&'static str, f64, &'static str)> {
    match raw
        .trim_matches(|c: char| !c.is_alphanumeric() && c != '%')
        .to_ascii_lowercase()
        .as_str()
    {
        "b" | "byte" | "bytes" => Some(("size", 1.0, "bytes")),
        "kb" => Some(("size", 1024.0, "bytes")),
        "mb" => Some(("size", 1024.0 * 1024.0, "bytes")),
        "gb" => Some(("size", 1024.0 * 1024.0 * 1024.0, "bytes")),
        "ms" | "millisecond" | "milliseconds" => Some(("duration", 1.0, "ms")),
        "s" | "sec" | "secs" | "second" | "seconds" => Some(("duration", 1000.0, "ms")),
        "min" | "mins" | "minute" | "minutes" => Some(("duration", 60_000.0, "ms")),
        "h" | "hr" | "hrs" | "hour" | "hours" => Some(("duration", 3_600_000.0, "ms")),
        "d" | "day" | "days" => Some(("duration", 86_400_000.0, "ms")),
        "char" | "chars" | "character" | "characters" => Some(("chars", 1.0, "chars")),
        "file" | "files" => Some(("files", 1.0, "files")),
        "row" | "rows" => Some(("rows", 1.0, "rows")),
        "record" | "records" => Some(("records", 1.0, "records")),
        "item" | "items" => Some(("items", 1.0, "items")),
        "attempt" | "attempts" | "retry" | "retries" => Some(("attempts", 1.0, "attempts")),
        "%" | "percent" | "pct" => Some(("percent", 1.0, "%")),
        _ => None,
    }
}

fn parse_number_unit_pairs(line: &str) -> Vec<(f64, String, &'static str, f64, &'static str)> {
    let words: Vec<&str> = line.split_whitespace().collect();
    let mut out = Vec::new();
    for (idx, w) in words.iter().enumerate() {
        let cleaned = w.trim_matches(|c: char| {
            matches!(c, '(' | ')' | ',' | '.' | ';' | ':' | '"' | '\'' | '`')
        });
        // Split inline number+unit like "15MB", "250ms", "5s", "120%"
        let split_at = cleaned
            .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == ','))
            .unwrap_or(cleaned.len());
        let num_str = cleaned[..split_at].replace(',', "");
        let inline_unit = &cleaned[split_at..];
        let Ok(num) = num_str.parse::<f64>() else {
            continue;
        };
        if !inline_unit.is_empty() {
            if let Some((fam, mult, canon)) = normalize_unit(inline_unit) {
                out.push((num, inline_unit.to_string(), fam, num * mult, canon));
                continue;
            }
        }
        if let Some(next) = words.get(idx + 1) {
            if let Some((fam, mult, canon)) = normalize_unit(next) {
                let raw_u = next
                    .trim_matches(|c: char| !c.is_alphanumeric() && c != '%')
                    .to_string();
                out.push((num, raw_u, fam, num * mult, canon));
            }
        }
    }
    out
}

fn is_example_line(lower: &str) -> bool {
    lower.contains("example")
        || lower.contains("e.g.")
        || lower.contains("given ")
        || lower.contains("when ")
        || lower.contains("scenario")
        || lower.contains("uploads ")
        || lower.contains("sends ")
        || lower.contains("succeeds")
        || lower.contains("accepted")
        || lower.contains("valid ")
}

fn is_negative_example(lower: &str) -> bool {
    lower.contains("reject")
        || lower.contains("fail")
        || lower.contains("error")
        || lower.contains("413")
        || lower.contains("400")
        || lower.contains("429")
        || lower.contains("denied")
        || lower.contains("blocked")
        || lower.contains("too large")
        || lower.contains("invalid")
}

/// Detect acceptance examples inconsistent with stated numeric limits in the
/// local draft and optional newer remote revision (OT-32.17).
pub fn detect_numeric_limit_conflicts(
    local_draft_md: &str,
    remote_fixture_md: Option<&str>,
) -> Vec<NumericLimitConflict> {
    let mut lines: Vec<String> = local_draft_md.lines().map(ToString::to_string).collect();
    if let Some(remote) = remote_fixture_md {
        for l in remote.lines() {
            if !lines.iter().any(|x| x.trim() == l.trim()) {
                lines.push(l.to_string());
            }
        }
    }

    let mut limits: Vec<StatedLimit> = Vec::new();
    for line in &lines {
        let lower = line.to_ascii_lowercase();
        let pairs = parse_number_unit_pairs(line);
        if pairs.is_empty() {
            continue;
        }
        let is_max = lower.contains("at most")
            || lower.contains("maximum")
            || lower.contains("max ")
            || lower.contains("up to ")
            || lower.contains("<=")
            || lower.contains("≤")
            || lower.contains("no more than")
            || lower.contains("limit of")
            || lower.contains("capped at")
            || lower.contains("must not exceed");
        let is_min = lower.contains("at least")
            || lower.contains("minimum")
            || lower.contains("min ")
            || lower.contains(">=")
            || lower.contains("≥")
            || lower.contains("no fewer than")
            || lower.contains("no less than");
        let is_between = lower.contains("between ") && pairs.len() >= 2;

        if is_between && pairs[0].2 == pairs[1].2 {
            let low = pairs[0].3.min(pairs[1].3);
            let high = pairs[0].3.max(pairs[1].3);
            limits.push(StatedLimit {
                kind: LimitBoundKind::Range,
                val_a: low,
                val_b: Some(high),
                unit_family: pairs[0].2,
                canonical_unit: pairs[0].4.to_string(),
                raw_unit: pairs[0].1.clone(),
                line: line.trim().to_string(),
                tokens: significant_tokens(line),
            });
        } else if is_max {
            let p = &pairs[0];
            limits.push(StatedLimit {
                kind: LimitBoundKind::Max,
                val_a: p.3,
                val_b: None,
                unit_family: p.2,
                canonical_unit: p.4.to_string(),
                raw_unit: p.1.clone(),
                line: line.trim().to_string(),
                tokens: significant_tokens(line),
            });
        } else if is_min {
            let p = &pairs[0];
            limits.push(StatedLimit {
                kind: LimitBoundKind::Min,
                val_a: p.3,
                val_b: None,
                unit_family: p.2,
                canonical_unit: p.4.to_string(),
                raw_unit: p.1.clone(),
                line: line.trim().to_string(),
                tokens: significant_tokens(line),
            });
        }
    }

    let mut conflicts = Vec::new();
    let mut seen = BTreeSet::new();

    for line in &lines {
        let lower = line.to_ascii_lowercase();
        if !is_example_line(&lower) || is_negative_example(&lower) {
            continue;
        }
        let ex_pairs = parse_number_unit_pairs(line);
        if ex_pairs.is_empty() {
            continue;
        }
        let ex_tokens = significant_tokens(line);
        for lim in &limits {
            if lim.line == line.trim() {
                continue;
            }
            for (raw_num, raw_unit, fam, norm_val, _) in &ex_pairs {
                if *fam != lim.unit_family {
                    continue;
                }
                let shared = lim.tokens.intersection(&ex_tokens).count();
                if shared == 0 && limits.len() > 1 {
                    continue;
                }
                let violates = match lim.kind {
                    LimitBoundKind::Max => *norm_val > lim.val_a,
                    LimitBoundKind::Min => *norm_val < lim.val_a,
                    LimitBoundKind::Range => {
                        *norm_val < lim.val_a || lim.val_b.is_some_and(|hi| *norm_val > hi)
                    }
                };
                if violates {
                    let key = format!("{}|{}|{}", lim.line, line.trim(), raw_num);
                    if seen.insert(key) {
                        conflicts.push(NumericLimitConflict {
                            id: format!("num-{}", conflicts.len() + 1),
                            bound_kind: lim.kind,
                            limit_value: lim.val_a,
                            upper_value: lim.val_b,
                            unit: lim.raw_unit.clone(),
                            limit_line: lim.line.clone(),
                            observed_value: *raw_num,
                            observed_unit: raw_unit.clone(),
                            example_line: line.trim().to_string(),
                            explanation: format!(
                                "Positive example uses {raw_num} {raw_unit} ({norm_val} {}), violating stated {:?} limit in “{}”.",
                                lim.canonical_unit, lim.kind, lim.line
                            ),
                        });
                    }
                }
            }
        }
    }

    conflicts
}

// ---------------------------------------------------------------------------
// OT-32.20 — Preserve user-authored terminology across agent rewrites
// ---------------------------------------------------------------------------

/// One term where an agent rewrite drifted away from user-authored terminology.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminologyDrift {
    pub user_term: String,
    pub drifted_term: String,
    pub occurrences: usize,
    pub restored: bool,
}

/// Result of checking and restoring user-authored terminology on a rewrite (OT-32.20).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminologyPreservationResult {
    pub protected_terms: Vec<String>,
    pub drift_count: usize,
    pub drifts: Vec<TerminologyDrift>,
    pub preserved_rewrite_md: String,
    pub original_draft_md: String,
    pub external_update_sent: bool,
}

const COMMON_SYNONYM_DRIFTS: &[(&str, &[&str])] = &[
    (
        "Workspace Member",
        &["Team User", "Organization User", "Account User"],
    ),
    (
        "Settlement Window",
        &["Payout Period", "Transfer Window", "Clearing Period"],
    ),
    (
        "Merchant Account",
        &["Vendor Profile", "Seller Account", "Store Profile"],
    ),
    ("Escrow Ledger", &["Holding Account", "Reserve Ledger"]),
    ("Approval Gate", &["Review Step", "Sign-off Check"]),
    ("Story Draft", &["Ticket Proposal", "Issue Draft"]),
    ("Risk Tier", &["Risk Level", "Trust Level"]),
];

fn extract_user_protected_terms(draft_md: &str, explicit_terms: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for t in explicit_terms {
        let trimmed = t.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_ascii_lowercase()) {
            out.push(trimmed.to_string());
        }
    }
    for (canonical, _) in COMMON_SYNONYM_DRIFTS {
        if draft_md
            .to_ascii_lowercase()
            .contains(&canonical.to_ascii_lowercase())
            && seen.insert(canonical.to_ascii_lowercase())
        {
            out.push((*canonical).to_string());
        }
    }
    for line in draft_md.lines() {
        for cand in extract_candidate_domain_terms(line) {
            if seen.insert(cand.to_ascii_lowercase()) {
                out.push(cand);
            }
        }
    }
    out
}

fn replace_case_insensitive(haystack: &str, needle: &str, replacement: &str) -> (String, usize) {
    if needle.is_empty() {
        return (haystack.to_string(), 0);
    }
    let lower_h = haystack.to_ascii_lowercase();
    let lower_n = needle.to_ascii_lowercase();
    let mut out = String::with_capacity(haystack.len());
    let mut count = 0usize;
    let mut cursor = 0usize;
    while let Some(rel) = lower_h[cursor..].find(&lower_n) {
        let start = cursor + rel;
        let end = start + needle.len();
        out.push_str(&haystack[cursor..start]);
        out.push_str(replacement);
        count += 1;
        cursor = end;
    }
    out.push_str(&haystack[cursor..]);
    (out, count)
}

/// Detect terminology drift in `candidate_rewrite_md` relative to
/// `original_draft_md` + `explicit_terms` and restore user terminology cleanly
/// without sending any external update (OT-32.20).
pub fn check_and_restore_terminology(
    original_draft_md: &str,
    candidate_rewrite_md: &str,
    explicit_terms: &[String],
    custom_substitutions: &[(String, String)],
) -> TerminologyPreservationResult {
    let protected = extract_user_protected_terms(original_draft_md, explicit_terms);
    let mut restored_md = candidate_rewrite_md.to_string();
    let mut drifts = Vec::new();

    // 1. Check built-in domain synonym drifts for terms authored in the original draft.
    for (user_term, aliases) in COMMON_SYNONYM_DRIFTS {
        if !protected.iter().any(|p| p.eq_ignore_ascii_case(user_term)) {
            continue;
        }
        for alias in *aliases {
            let (next, count) = replace_case_insensitive(&restored_md, alias, user_term);
            if count > 0 {
                restored_md = next;
                drifts.push(TerminologyDrift {
                    user_term: (*user_term).to_string(),
                    drifted_term: (*alias).to_string(),
                    occurrences: count,
                    restored: true,
                });
            }
        }
    }

    // 2. Apply explicit user-supplied `(user_term, drifted_synonym)` pairs.
    for (user_term, alias) in custom_substitutions {
        let (next, count) = replace_case_insensitive(&restored_md, alias, user_term);
        if count > 0 {
            restored_md = next;
            drifts.push(TerminologyDrift {
                user_term: user_term.clone(),
                drifted_term: alias.clone(),
                occurrences: count,
                restored: true,
            });
        }
    }

    // 3. Flag protected user terms that vanished completely from the rewrite.
    let lower_restored = restored_md.to_ascii_lowercase();
    for term in &protected {
        if !lower_restored.contains(&term.to_ascii_lowercase()) {
            // Only flag explicit terms or multi-word domain phrases to avoid noise.
            if explicit_terms.iter().any(|t| t.eq_ignore_ascii_case(term)) || term.contains(' ') {
                drifts.push(TerminologyDrift {
                    user_term: term.clone(),
                    drifted_term: "(omitted from rewrite)".into(),
                    occurrences: 1,
                    restored: false,
                });
            }
        }
    }

    TerminologyPreservationResult {
        protected_terms: protected,
        drift_count: drifts.len(),
        drifts,
        preserved_rewrite_md: restored_md,
        original_draft_md: original_draft_md.to_string(),
        external_update_sent: false,
    }
}

// ---------------------------------------------------------------------------
// OT-32.21 — Distinguish withdrawn requirements from completed ones
// ---------------------------------------------------------------------------

/// Lifecycle state of a single requirement item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequirementLifecycleState {
    Active,
    Completed,
    Withdrawn,
    Deferred,
}

/// One classified requirement entry distinguishing withdrawn vs completed (OT-32.21).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClassifiedRequirement {
    pub id: String,
    pub text: String,
    pub state: RequirementLifecycleState,
    pub source: String,
    pub reason: String,
}

/// Full requirement lifecycle breakdown (OT-32.21).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequirementLifecycleReport {
    pub active: Vec<ClassifiedRequirement>,
    pub completed: Vec<ClassifiedRequirement>,
    pub withdrawn: Vec<ClassifiedRequirement>,
    pub deferred: Vec<ClassifiedRequirement>,
    /// Completion percentage computed strictly over non-withdrawn active+completed scope.
    pub completion_pct_of_active_scope: u8,
    pub misclassified_warnings: Vec<String>,
    pub external_update_sent: bool,
}

fn classify_line_state(line: &str) -> Option<(RequirementLifecycleState, &'static str)> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let is_bullet = trimmed.starts_with("- ")
        || trimmed.starts_with("* ")
        || trimmed.starts_with("• ")
        || trimmed.chars().next().is_some_and(|c| c.is_ascii_digit());
    if !is_bullet && !trimmed.contains("AC-") && !trimmed.contains("REQ-") {
        return None;
    }

    let lower = trimmed.to_ascii_lowercase();
    // Withdrawn MUST win over `[x]` or `done` so struck-through / cancelled items are never counted as completed!
    if trimmed.contains("~~")
        || lower.contains("[withdrawn]")
        || lower.contains("[removed]")
        || lower.contains("[dropped]")
        || lower.contains("[descoped]")
        || lower.contains("[cancelled]")
        || lower.contains("[canceled]")
        || lower.contains("withdrawn:")
        || lower.contains("descoped:")
        || lower.contains("(withdrawn)")
        || lower.contains("(removed)")
        || lower.contains("(dropped)")
    {
        return Some((
            RequirementLifecycleState::Withdrawn,
            "Explicitly withdrawn/struck-through/descoped (excluded from completed scope)",
        ));
    }
    if lower.contains("[deferred]")
        || lower.contains("(deferred)")
        || lower.contains("deferred to ")
        || lower.contains("postponed")
    {
        return Some((
            RequirementLifecycleState::Deferred,
            "Deferred to a later milestone",
        ));
    }
    if lower.starts_with("- [x]")
        || lower.starts_with("* [x]")
        || lower.contains("[completed]")
        || lower.contains("[done]")
        || lower.contains("[delivered]")
        || lower.contains("[shipped]")
        || lower.contains("(completed)")
        || lower.contains("(delivered)")
    {
        return Some((
            RequirementLifecycleState::Completed,
            "Marked completed/delivered",
        ));
    }
    Some((
        RequirementLifecycleState::Active,
        "Active in-scope requirement",
    ))
}

fn extract_lifecycle_identity(trimmed: &str) -> (Option<String>, String) {
    let stripped = trimmed
        .trim_start_matches(['-', '*', '•'])
        .trim()
        .trim_start_matches("[x]")
        .trim_start_matches("[X]")
        .trim_start_matches("[ ]")
        .trim()
        .replace("~~", "");
    let explicit_id = stripped
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
        .find(|tok| {
            let up = tok.trim_matches('-').to_ascii_uppercase();
            ["AC-", "REQ-", "RULE-", "FR-", "NFR-", "BR-"]
                .iter()
                .any(|p| {
                    up.strip_prefix(p)
                        .is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()))
                })
        })
        .map(|t| t.trim_matches('-').to_ascii_uppercase());
    let mut canonical = stripped.to_ascii_lowercase();
    for tag in [
        "[withdrawn]",
        "[removed]",
        "[dropped]",
        "[descoped]",
        "[cancelled]",
        "[canceled]",
        "(withdrawn)",
        "(removed)",
        "(dropped)",
        "[deferred]",
        "(deferred)",
        "[completed]",
        "[done]",
        "[delivered]",
        "[shipped]",
        "(completed)",
        "(delivered)",
    ] {
        canonical = canonical.replace(tag, " ");
    }
    let norm = canonical.split_whitespace().collect::<Vec<_>>().join(" ");
    (explicit_id, norm)
}

/// Separate active, completed, withdrawn, and deferred requirements across the
/// local draft and an optional newer remote issue revision (OT-32.21).
/// Reconciles identical criterion IDs across revisions without mutating the draft:
/// a withdrawn/deferred remote revision supersedes an earlier local completed/active
/// state and emits a conflict warning.
pub fn classify_requirement_lifecycle(
    local_draft_md: &str,
    remote_fixture_md: Option<&str>,
) -> RequirementLifecycleReport {
    let mut entries: Vec<(String, ClassifiedRequirement)> = Vec::new();
    let mut warnings = Vec::new();
    let mut seq = 1usize;

    let mut push_from = |md: &str, source: &str| {
        for line in md.lines() {
            let Some((state, reason)) = classify_line_state(line) else {
                continue;
            };
            let trimmed = line.trim();
            let lower = trimmed.to_ascii_lowercase();
            // Warn if someone checked `[x]` on a withdrawn/struck-through line.
            if state == RequirementLifecycleState::Withdrawn
                && (lower.starts_with("- [x]") || lower.starts_with("* [x]"))
            {
                warnings.push(format!(
                    "Requirement “{}” has a checked box [x] AND withdrawn markers; classified as withdrawn (not completed).",
                    trimmed.chars().take(72).collect::<String>()
                ));
            }
            let (explicit_id, canonical_text) = extract_lifecycle_identity(trimmed);
            let identity_key = explicit_id
                .clone()
                .unwrap_or_else(|| canonical_text.clone());

            if let Some((_, existing)) = entries.iter_mut().find(|(k, _)| *k == identity_key) {
                if existing.state != state {
                    // Reconcile state conflict across revisions: withdrawn/deferred
                    // supersedes completed/active, and emit a clear conflict warning.
                    let supersedes = state == RequirementLifecycleState::Withdrawn
                        || (state == RequirementLifecycleState::Deferred
                            && existing.state != RequirementLifecycleState::Withdrawn)
                        || (source == "remote_revision"
                            && existing.state != RequirementLifecycleState::Withdrawn);
                    if supersedes {
                        warnings.push(format!(
                            "State conflict for {}: {} marked {:?} while {} marked {:?}; reconciled as {:?} without editing the draft.",
                            explicit_id.as_deref().unwrap_or(&existing.id),
                            existing.source,
                            existing.state,
                            source,
                            state,
                            state
                        ));
                        existing.state = state;
                        existing.text = trimmed.to_string();
                        existing.source = source.to_string();
                        existing.reason =
                            format!("{reason} (reconciled from conflicting revision state)");
                    }
                }
                continue;
            }

            let item_id = explicit_id.unwrap_or_else(|| {
                let id = format!("REQ-{seq}");
                seq += 1;
                id
            });
            entries.push((
                identity_key,
                ClassifiedRequirement {
                    id: item_id,
                    text: trimmed.to_string(),
                    state,
                    source: source.to_string(),
                    reason: reason.to_string(),
                },
            ));
        }
    };

    push_from(local_draft_md, "local_draft");
    if let Some(remote) = remote_fixture_md {
        push_from(remote, "remote_revision");
    }

    let mut active = Vec::new();
    let mut completed = Vec::new();
    let mut withdrawn = Vec::new();
    let mut deferred = Vec::new();
    for (_, item) in entries {
        match item.state {
            RequirementLifecycleState::Active => active.push(item),
            RequirementLifecycleState::Completed => completed.push(item),
            RequirementLifecycleState::Withdrawn => withdrawn.push(item),
            RequirementLifecycleState::Deferred => deferred.push(item),
        }
    }

    let denom = active.len() + completed.len();
    let completion_pct = (completed.len() * 100).checked_div(denom).unwrap_or(0) as u8;

    RequirementLifecycleReport {
        active,
        completed,
        withdrawn,
        deferred,
        completion_pct_of_active_scope: completion_pct,
        misclassified_warnings: warnings,
        external_update_sent: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ot_32_05_highlights_mutually_exclusive_acceptance_examples() {
        let draft = "\
## Acceptance Criteria
- AC-1: Guest users must be allowed to download invoices without signing in (200 OK).
- AC-2: Guest users must be denied invoice downloads and receive 403 Forbidden.
";
        let remote = "## Acceptance Criteria\n- AC-3: Audit logs record invoice downloads.";
        let pairs = find_mutually_exclusive_examples(draft, Some(remote));
        assert_eq!(pairs.len(), 1);
        assert_eq!(pairs[0].conflict_axis, "allow_vs_deny");
        assert!(pairs[0]
            .shared_subject_tokens
            .iter()
            .any(|t| t == "guest" || t == "invoice" || t == "invoices"));
    }

    #[test]
    fn ot_32_06_identifies_undefined_domain_terms_across_linked_stories() {
        let primary = LinkedStoryDoc {
            key: "PAY-10".into(),
            title: "Settlement hold".into(),
            body_md: "Hold funds during the Settlement Window until KYB clears.".into(),
        };
        let linked = vec![LinkedStoryDoc {
            key: "PAY-11".into(),
            title: "Payout release".into(),
            body_md: "Release payout after Settlement Window closes and KYB passes.".into(),
        }];
        let terms = find_undefined_domain_terms(&primary, &linked, &[]);
        let names: Vec<&str> = terms.iter().map(|t| t.term.as_str()).collect();
        assert!(names.contains(&"Settlement Window"), "{names:?}");
        assert!(names.contains(&"KYB"), "{names:?}");
    }

    #[test]
    fn ot_32_15_suggests_splitting_independent_outcomes() {
        let draft = "\
## Acceptance Criteria
- AC-1: Render dark mode chart palette for analytics dashboard widgets.
- AC-2: Export payroll CSV ledger to SFTP bucket nightly with PGP encryption.
- AC-3: Send Slack escalation alert when webhook latency spikes above SLA.
";
        let report = suggest_delivery_splits(draft, None);
        assert!(report.should_split);
        assert!(report.independent_cluster_count >= 3);
        assert_eq!(report.preserved_local_md, draft);
        assert!(!report.external_update_sent);
    }

    #[test]
    fn ot_32_16_exposes_missing_negative_test_cases() {
        let draft = "\
## Acceptance Criteria
- AC-1: Admin role uploads CSV file up to 5 MB to sync with Jira webhook.
";
        let existing = vec!["Happy path: Admin uploads valid 1 MB CSV and syncs".into()];
        let report = find_missing_negative_test_cases(draft, &existing, None);
        assert_eq!(report.existing_negative_count, 0);
        assert!(report.missing_count >= 3);
        let cats: Vec<&str> = report
            .missing_cases
            .iter()
            .map(|c| c.category.as_str())
            .collect();
        assert!(cats.contains(&"unauthorized_access"), "{cats:?}");
        assert!(cats.contains(&"limit_exceeded"), "{cats:?}");
        assert!(cats.contains(&"upstream_timeout_or_failure"), "{cats:?}");
        assert!(!report.external_update_sent);
    }

    #[test]
    fn ot_32_17_detects_examples_inconsistent_with_numeric_limits() {
        let draft = "\
## Rules
- Attachment uploads must be at most 10 MB per file.
## Examples
- Example: User uploads a 15 MB PDF specification and upload succeeds.
- Example: User uploads a 25 MB archive and receives 413 Payload Too Large (rejected).
";
        let conflicts = detect_numeric_limit_conflicts(draft, None);
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].observed_value, 15.0);
        assert_eq!(conflicts[0].bound_kind, LimitBoundKind::Max);
    }

    #[test]
    fn ot_32_20_preserves_user_authored_terminology_across_rewrites() {
        let original = "A Workspace Member reviews payouts during the Settlement Window.";
        let rewrite = "A Team User reviews payouts during the Payout Period.";
        let res = check_and_restore_terminology(original, rewrite, &[], &[]);
        assert_eq!(res.drift_count, 2);
        assert!(res.preserved_rewrite_md.contains("Workspace Member"));
        assert!(res.preserved_rewrite_md.contains("Settlement Window"));
        assert!(!res.external_update_sent);
    }

    #[test]
    fn ot_32_21_distinguishes_withdrawn_from_completed_requirements() {
        let draft = "\
- [x] AC-1: Support CSV export of invoices.
- [x] ~~AC-2: Support fax delivery of invoices~~ [withdrawn]
- [ ] AC-3: Add audit log entry for exports.
";
        let report = classify_requirement_lifecycle(draft, None);
        assert_eq!(report.completed.len(), 1);
        assert_eq!(report.withdrawn.len(), 1);
        assert_eq!(report.active.len(), 1);
        assert_eq!(report.completion_pct_of_active_scope, 50);
        assert_eq!(report.misclassified_warnings.len(), 1);
        assert!(!report.external_update_sent);
    }

    #[test]
    fn ot_32_05_detects_must_versus_must_not_negated_phrases_including_across_revisions() {
        let draft = "## Acceptance Criteria\n- AC-1: Customers must download invoices.\n";
        let remote = "## Acceptance Criteria\n- AC-2: Customers must not download invoices.\n";
        let pairs = find_mutually_exclusive_examples(draft, Some(remote));
        assert_eq!(pairs.len(), 1);
        assert_eq!(pairs[0].conflict_axis, "mandatory_vs_prohibited");
    }

    #[test]
    fn ot_32_15_exact_criterion_id_does_not_merge_ac1_with_ac10_or_ac11() {
        let draft = "\
## Acceptance Criteria
- AC-1: Render dark mode chart palette for analytics dashboard widgets.
- AC-10: Export payroll CSV ledger to SFTP bucket nightly with PGP encryption.
- AC-11: Send Slack escalation alert when webhook latency spikes above SLA.
";
        let report = suggest_delivery_splits(draft, None);
        assert!(report.should_split);
        assert_eq!(report.independent_cluster_count, 3);
    }

    #[test]
    fn ot_32_17_keeps_distinct_count_units_separate_and_normalizes_sizes() {
        let unrelated_counts = "\
- Upload accepts at most 2 files per batch.
- Example: importing 100 rows succeeds cleanly.
";
        assert!(
            detect_numeric_limit_conflicts(unrelated_counts, None).is_empty(),
            "files limit must not flag row counts"
        );

        let normalized_sizes = "\
- Attachment uploads must be at most 10 MB per file.
- Example: user uploads 15360 KB specification and upload succeeds.
";
        assert_eq!(
            detect_numeric_limit_conflicts(normalized_sizes, None).len(),
            1
        );
    }

    #[test]
    fn ot_32_21_reconciles_same_id_withdrawn_in_newer_revision_without_mutating_draft() {
        let draft = "- [x] AC-1: Fax invoices";
        let remote = "- ~~AC-1: Fax invoices~~ [withdrawn]";
        let report = classify_requirement_lifecycle(draft, Some(remote));
        assert!(
            report.completed.is_empty(),
            "withdrawn remote revision must supersede local completed state"
        );
        assert_eq!(report.withdrawn.len(), 1);
        assert_eq!(report.completion_pct_of_active_scope, 0);
        assert_eq!(report.misclassified_warnings.len(), 1);
        assert_eq!(draft, "- [x] AC-1: Fax invoices");
    }
}
