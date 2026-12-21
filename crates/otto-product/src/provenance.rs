//! Structured provenance classification separating supported requirements from
//! agent assumptions before implementation starts (OT-32.03).
//!
//! Every mandatory criterion in a product analysis or implementation plan must
//! trace to either:
//! - a verified [`SourceRef`] from the story corpus (`supported_requirement`,
//!   grounded in a story section/AC, answered question, note, or attachment), OR
//! - an explicit owner decision confirming an [`ProvenanceKind::AgentAssumption`].
//!
//! Unconfirmed mandatory assumptions block `ready_to_start` and are listed in
//! [`ProvenanceReport::blocking_assumption_ids`] until confirmed or resolved.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::plan_impact::{extract_requirements, significant_tokens};

/// Provenance classification for a requirement or planning criterion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProvenanceKind {
    /// Grounded in at least one verified source reference from the story corpus.
    SupportedRequirement,
    /// Inferred or assumed by an agent where the issue was ambiguous or silent.
    AgentAssumption,
}

/// Kind of evidence backing a [`SourceRef`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceRefKind {
    StorySection,
    AnsweredQuestion,
    StoryNote,
    Attachment,
    OwnerDecision,
    AnalysisFinding,
}

/// Concrete traceable reference to an approved story source or owner decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceRef {
    pub kind: SourceRefKind,
    pub ref_id: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub excerpt: Option<String>,
}

/// Confirmation lifecycle state for a classified criterion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfirmationState {
    /// Automatically backed by verified source evidence.
    Grounded,
    /// Agent assumption awaiting explicit owner decision before work starts.
    PendingConfirmation,
    /// Agent assumption explicitly confirmed by a product/engineering owner.
    ConfirmedByOwner,
    /// Agent assumption explicitly rejected by the owner.
    Rejected,
}

/// Explicit owner decision recorded for an agent assumption.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerDecision {
    pub criterion_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub criterion_text: Option<String>,
    pub decided_by: String,
    pub decision_note: String,
    pub confirmed: bool,
}

/// Optional provenance entry emitted directly in an analysis or planning
/// agent's JSON output. Claims of `supported_requirement` are ALWAYS verified
/// against the actual [`StoryEvidenceCorpus`] so hallucinated citations are
/// downgraded to `agent_assumption`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawProvenanceEntry {
    pub text: String,
    #[serde(default = "default_assumption")]
    pub classification: ProvenanceKind,
    #[serde(default = "default_true")]
    pub mandatory: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rationale: Option<String>,
}

fn default_assumption() -> ProvenanceKind {
    ProvenanceKind::AgentAssumption
}

fn default_true() -> bool {
    true
}

/// One classified criterion or assumption in a [`ProvenanceReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClassifiedCriterion {
    pub id: String,
    pub text: String,
    pub mandatory: bool,
    pub classification: ProvenanceKind,
    pub confirmation: ConfirmationState,
    #[serde(default)]
    pub source_refs: Vec<SourceRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rationale: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_decision: Option<OwnerDecision>,
}

/// One piece of story evidence (answered question, note, or attachment).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceItem {
    pub id: String,
    pub label: String,
    pub text: String,
}

/// The verified source corpus for a story against which analysis and plan
/// criteria are traced.
#[derive(Debug, Clone, Default)]
pub struct StoryEvidenceCorpus {
    pub story_version_id: Option<String>,
    pub story_body_md: String,
    pub answered_questions: Vec<EvidenceItem>,
    pub notes: Vec<EvidenceItem>,
    pub attachments: Vec<EvidenceItem>,
    pub owner_decisions: Vec<OwnerDecision>,
}

/// Rollup metrics for [`ProvenanceReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvenanceSummary {
    pub total: usize,
    pub supported_count: usize,
    pub assumption_count: usize,
    pub confirmed_assumption_count: usize,
    pub unconfirmed_mandatory_count: usize,
}

/// Full provenance classification report gating whether work can start cleanly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvenanceReport {
    pub items: Vec<ClassifiedCriterion>,
    /// `true` only when every mandatory criterion traces to a verified source
    /// reference OR an explicit owner decision.
    pub ready_to_start: bool,
    #[serde(default)]
    pub blocking_assumption_ids: Vec<String>,
    pub summary: ProvenanceSummary,
}

impl ProvenanceReport {
    pub fn supported_requirements(&self) -> Vec<&ClassifiedCriterion> {
        self.items
            .iter()
            .filter(|i| i.classification == ProvenanceKind::SupportedRequirement)
            .collect()
    }

    pub fn agent_assumptions(&self) -> Vec<&ClassifiedCriterion> {
        self.items
            .iter()
            .filter(|i| i.classification == ProvenanceKind::AgentAssumption)
            .collect()
    }

    /// Record an explicit owner decision confirming (or rejecting) an
    /// assumption by `criterion_id` (and verified `criterion_text` when
    /// supplied) and recompute `ready_to_start`.
    pub fn apply_owner_decision(&mut self, decision: OwnerDecision) -> bool {
        let Some(item) = self.items.iter_mut().find(|i| {
            i.id == decision.criterion_id
                && decision.criterion_text.as_deref().is_none_or(|t| {
                    normalize_criterion_text(t) == normalize_criterion_text(&i.text)
                })
        }) else {
            return false;
        };
        if decision.confirmed {
            item.confirmation = ConfirmationState::ConfirmedByOwner;
            let ref_entry = SourceRef {
                kind: SourceRefKind::OwnerDecision,
                ref_id: format!("decision:{}:{}", decision.decided_by, decision.criterion_id),
                label: format!("Owner decision by {}", decision.decided_by),
                excerpt: Some(decision.decision_note.clone()),
            };
            if !item
                .source_refs
                .iter()
                .any(|r| r.ref_id == ref_entry.ref_id)
            {
                item.source_refs.push(ref_entry);
            }
        } else {
            item.confirmation = ConfirmationState::Rejected;
        }
        item.owner_decision = Some(decision);
        self.recompute_summary();
        true
    }

    fn recompute_summary(&mut self) {
        let supported_count = self
            .items
            .iter()
            .filter(|i| i.classification == ProvenanceKind::SupportedRequirement)
            .count();
        let assumption_count = self
            .items
            .iter()
            .filter(|i| i.classification == ProvenanceKind::AgentAssumption)
            .count();
        let confirmed_assumption_count = self
            .items
            .iter()
            .filter(|i| {
                i.classification == ProvenanceKind::AgentAssumption
                    && i.confirmation == ConfirmationState::ConfirmedByOwner
            })
            .count();
        let blocking: Vec<String> = self
            .items
            .iter()
            .filter(|i| {
                i.mandatory
                    && i.classification == ProvenanceKind::AgentAssumption
                    && i.confirmation == ConfirmationState::PendingConfirmation
            })
            .map(|i| i.id.clone())
            .collect();
        self.ready_to_start = blocking.is_empty();
        self.summary = ProvenanceSummary {
            total: self.items.len(),
            supported_count,
            assumption_count,
            confirmed_assumption_count,
            unconfirmed_mandatory_count: blocking.len(),
        };
        self.blocking_assumption_ids = blocking;
    }
}

/// Section name used when storing structured owner decisions in `product_notes`.
pub const OWNER_DECISION_NOTE_SECTION: &str = "owner_decision";

/// Parse an [`OwnerDecision`] stored in a `product_notes` row whose section is
/// [`OWNER_DECISION_NOTE_SECTION`].
pub fn parse_owner_decision_note(body: &str) -> Option<OwnerDecision> {
    serde_json::from_str::<OwnerDecision>(body).ok()
}

// ---------------------------------------------------------------------------
// Corpus indexing & verification engine
// ---------------------------------------------------------------------------

struct IndexedSource {
    source_ref: SourceRef,
    explicit_id: Option<String>,
    tokens: BTreeSet<String>,
    numbers: BTreeSet<String>,
}

fn extract_numbers(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn short_excerpt(text: &str) -> String {
    let clean = text.split_whitespace().collect::<Vec<_>>().join(" ");
    otto_core::text::clip_chars_with(&clean, 140, "…")
}

fn build_source_index(corpus: &StoryEvidenceCorpus) -> Vec<IndexedSource> {
    let mut index = Vec::new();
    let ver_prefix = corpus
        .story_version_id
        .as_deref()
        .map(|v| format!("story:{v}"))
        .unwrap_or_else(|| "story:current".to_string());

    for req in extract_requirements(&corpus.story_body_md) {
        index.push(IndexedSource {
            source_ref: SourceRef {
                kind: SourceRefKind::StorySection,
                ref_id: format!("{ver_prefix}#{}", req.id),
                label: format!("{} · {}", req.section, req.id),
                excerpt: Some(short_excerpt(&req.text)),
            },
            explicit_id: req.explicit_id,
            tokens: significant_tokens(&req.text),
            numbers: extract_numbers(&req.text),
        });
    }

    for q in &corpus.answered_questions {
        index.push(IndexedSource {
            source_ref: SourceRef {
                kind: SourceRefKind::AnsweredQuestion,
                ref_id: format!("question:{}", q.id),
                label: format!("Answered Q: {}", q.label),
                excerpt: Some(short_excerpt(&q.text)),
            },
            explicit_id: None,
            tokens: significant_tokens(&format!("{} {}", q.label, q.text)),
            numbers: extract_numbers(&format!("{} {}", q.label, q.text)),
        });
    }

    for n in &corpus.notes {
        index.push(IndexedSource {
            source_ref: SourceRef {
                kind: SourceRefKind::StoryNote,
                ref_id: format!("note:{}", n.id),
                label: format!("Note: {}", n.label),
                excerpt: Some(short_excerpt(&n.text)),
            },
            explicit_id: None,
            tokens: significant_tokens(&format!("{} {}", n.label, n.text)),
            numbers: extract_numbers(&format!("{} {}", n.label, n.text)),
        });
    }

    for a in &corpus.attachments {
        index.push(IndexedSource {
            source_ref: SourceRef {
                kind: SourceRefKind::Attachment,
                ref_id: format!("attachment:{}", a.id),
                label: format!("Attachment: {}", a.label),
                excerpt: Some(short_excerpt(&a.text)),
            },
            explicit_id: None,
            tokens: significant_tokens(&format!("{} {}", a.label, a.text)),
            numbers: extract_numbers(&format!("{} {}", a.label, a.text)),
        });
    }

    index
}

fn looks_like_assumption_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    const CUES: &[&str] = &[
        "assumption:",
        "assumed:",
        "assuming ",
        "assume ",
        "assumed ",
        "[assumption]",
        "[assumed]",
        "defaulting to ",
        "defaults to ",
        "if unspecified",
        "not specified",
        "unspecified",
        "inferred ",
        "tbd",
        "tentatively",
    ];
    CUES.iter().any(|cue| lower.contains(cue))
}

fn looks_optional(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("optional")
        || lower.contains("nice to have")
        || lower.contains("nice-to-have")
        || lower.contains("future enhancement")
        || lower.contains("stretch goal")
}

fn strip_criterion_prefix(line: &str) -> String {
    let mut t = line.trim();
    for prefix in [
        "- [ ] ",
        "- [x] ",
        "- [X] ",
        "- [~] ",
        "- ",
        "* ",
        "**Goal:**",
        "**Verify:**",
        "**Assumption:**",
        "Goal:",
        "Verify:",
        "Assumption:",
        "Assumed:",
    ] {
        if let Some(rest) = t.strip_prefix(prefix) {
            t = rest.trim();
        }
    }
    t.to_string()
}

struct ExtractedCandidate {
    text: String,
    mandatory: bool,
    hinted_assumption: bool,
    claimed_source_ref: Option<String>,
    rationale: Option<String>,
}

/// Extract mandatory criteria and explicit assumptions from implementation plan
/// markdown so even plans without explicit `provenance` JSON get deterministic
/// requirement vs assumption separation.
fn extract_plan_candidates(plan_md: &str) -> Vec<ExtractedCandidate> {
    let mut out = Vec::new();
    let mut in_assumptions_section = false;
    let mut in_fence = false;

    for raw_line in plan_md.replace("\r\n", "\n").lines() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence || trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('#') {
            let heading = trimmed.trim_start_matches('#').trim().to_ascii_lowercase();
            in_assumptions_section =
                heading.contains("assumption") || heading.contains("open decision");
            continue;
        }

        let is_bullet = trimmed.starts_with("- ") || trimmed.starts_with("* ");
        let is_goal_or_verify = trimmed.starts_with("**Goal:**")
            || trimmed.starts_with("**Verify:**")
            || trimmed.starts_with("**Assumption:**")
            || trimmed.to_ascii_lowercase().starts_with("assumption:");

        if !(in_assumptions_section || is_bullet || is_goal_or_verify) {
            continue;
        }

        let cleaned = strip_criterion_prefix(trimmed);
        if cleaned.len() < 8 {
            continue;
        }
        let hinted_assumption = in_assumptions_section || looks_like_assumption_text(trimmed);
        let mandatory = !looks_optional(&cleaned);
        out.push(ExtractedCandidate {
            text: cleaned,
            mandatory,
            hinted_assumption,
            claimed_source_ref: None,
            rationale: hinted_assumption
                .then(|| "explicitly stated as an assumption in the plan".to_string()),
        });
    }
    out
}

fn find_matching_sources(
    text: &str,
    claimed_source_ref: Option<&str>,
    index: &[IndexedSource],
) -> (Vec<SourceRef>, Option<String>) {
    let crit_tokens = significant_tokens(text);
    let crit_numbers = extract_numbers(text);
    let upper_text = text.to_ascii_uppercase();

    let mut matched: Vec<(&IndexedSource, usize)> = Vec::new();
    for src in index {
        // Explicit claimed ref_id or label match (still requires non-zero token
        // or explicit-id overlap so an unrelated ref cannot spoof grounding).
        let explicit_tag_hit = src
            .explicit_id
            .as_deref()
            .is_some_and(|id| upper_text.contains(id));
        let claimed_hit = claimed_source_ref.is_some_and(|claim| {
            let c = claim.trim().to_ascii_lowercase();
            !c.is_empty()
                && (src.source_ref.ref_id.to_ascii_lowercase().contains(&c)
                    || src.source_ref.label.to_ascii_lowercase().contains(&c))
        });

        let shared = crit_tokens.intersection(&src.tokens).count();
        let ratio = if crit_tokens.is_empty() {
            0.0
        } else {
            shared as f64 / crit_tokens.len() as f64
        };

        if explicit_tag_hit
            || (claimed_hit && shared >= 1)
            || (shared >= 2 && (ratio >= 0.30 || shared >= 3))
        {
            matched.push((src, shared + usize::from(explicit_tag_hit) * 3));
        }
    }

    if matched.is_empty() {
        return (
            Vec::new(),
            Some("no matching source reference found in the story corpus".to_string()),
        );
    }

    // Check whether the criterion introduces concrete numeric limits/values
    // that do NOT appear in ANY matched source snippet (classic silent agent
    // assumption on an ambiguous issue, e.g. inventing "5 attempts" or "30m").
    let mut grounded_numbers: BTreeSet<String> = BTreeSet::new();
    for (src, _) in &matched {
        grounded_numbers.extend(src.numbers.iter().cloned());
    }
    let ungrounded_nums: Vec<String> = crit_numbers
        .difference(&grounded_numbers)
        .cloned()
        .collect();
    if !ungrounded_nums.is_empty() {
        return (
            Vec::new(),
            Some(format!(
                "introduces numeric/limit value(s) ({}) not grounded in the matched story source(s); confirm with owner",
                ungrounded_nums.join(", ")
            )),
        );
    }

    matched.sort_by_key(|(_, score)| std::cmp::Reverse(*score));
    let refs = matched
        .into_iter()
        .take(3)
        .map(|(src, _)| src.source_ref.clone())
        .collect();
    (refs, None)
}

fn normalize_criterion_text(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

/// Deterministic content-derived fingerprint (8 hex chars via FNV-1a 64-bit)
/// so criterion IDs stay stable across plan re-runs for unchanged wording and
/// NEVER collide across replaced assumptions in ordinal slot 1 (OT-32.03).
fn criterion_fingerprint(text: &str) -> String {
    let norm = normalize_criterion_text(text);
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in norm.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{:08x}", (hash ^ (hash >> 32)) as u32)
}

fn find_owner_decision<'a>(
    criterion_id: &str,
    criterion_text: &str,
    decisions: &'a [OwnerDecision],
) -> Option<&'a OwnerDecision> {
    let norm = normalize_criterion_text(criterion_text);
    decisions
        .iter()
        .rev()
        .find(|d| match d.criterion_text.as_deref() {
            // When verified criterion text is recorded, require exact normalized
            // content match — never allow an old decision to carry over to a
            // modified or replaced assumption even if an ID were reused.
            Some(t) => normalize_criterion_text(t) == norm,
            // Otherwise bind strictly to the content-derived criterion_id.
            None => d.criterion_id == criterion_id,
        })
}

/// Classify criteria from a story's implementation plan and/or structured
/// analysis provenance entries against the verified [`StoryEvidenceCorpus`].
///
/// Guarantees:
/// - Every `supported_requirement` carries at least one verified [`SourceRef`].
/// - Any ungrounded criterion or explicit assumption is classified as
///   `agent_assumption` (`pending_confirmation`) unless backed by an explicit
///   [`OwnerDecision`].
/// - `ready_to_start` is `true` iff every mandatory criterion traces to a
///   verified source reference or explicit owner decision.
pub fn classify_provenance(
    corpus: &StoryEvidenceCorpus,
    plan_md: Option<&str>,
    raw_entries: &[RawProvenanceEntry],
) -> ProvenanceReport {
    let index = build_source_index(corpus);
    let mut candidates: Vec<ExtractedCandidate> = Vec::new();
    let mut seen_norm: BTreeSet<String> = BTreeSet::new();

    for entry in raw_entries {
        let text = entry.text.trim();
        if text.is_empty() {
            continue;
        }
        let key = text.to_ascii_lowercase();
        if seen_norm.insert(key) {
            candidates.push(ExtractedCandidate {
                text: text.to_string(),
                mandatory: entry.mandatory,
                hinted_assumption: entry.classification == ProvenanceKind::AgentAssumption
                    || looks_like_assumption_text(text),
                claimed_source_ref: entry.source_ref.clone(),
                rationale: entry.rationale.clone(),
            });
        }
    }

    if let Some(md) = plan_md {
        for cand in extract_plan_candidates(md) {
            let key = cand.text.to_ascii_lowercase();
            if seen_norm.insert(key) {
                candidates.push(cand);
            }
        }
    }

    let mut items = Vec::with_capacity(candidates.len());
    let mut used_ids: BTreeSet<String> = BTreeSet::new();

    for cand in candidates {
        let (verified_refs, gap_reason) = if cand.hinted_assumption {
            (
                Vec::new(),
                cand.rationale.clone().or_else(|| {
                    Some("marked as an agent assumption; requires owner confirmation".into())
                }),
            )
        } else {
            find_matching_sources(&cand.text, cand.claimed_source_ref.as_deref(), &index)
        };

        let is_supported = !cand.hinted_assumption && !verified_refs.is_empty();
        let fp = criterion_fingerprint(&cand.text);
        let (base_id, classification) = if is_supported {
            (format!("REQ-{fp}"), ProvenanceKind::SupportedRequirement)
        } else {
            (format!("ASSUMP-{fp}"), ProvenanceKind::AgentAssumption)
        };
        let mut id = base_id.clone();
        let mut suffix = 2usize;
        while !used_ids.insert(id.clone()) {
            id = format!("{base_id}-{suffix}");
            suffix += 1;
        }

        let mut source_refs = verified_refs;
        let mut confirmation = if is_supported {
            ConfirmationState::Grounded
        } else {
            ConfirmationState::PendingConfirmation
        };
        let mut owner_decision = None;

        if classification == ProvenanceKind::AgentAssumption {
            if let Some(dec) = find_owner_decision(&id, &cand.text, &corpus.owner_decisions) {
                if dec.confirmed {
                    confirmation = ConfirmationState::ConfirmedByOwner;
                    source_refs.push(SourceRef {
                        kind: SourceRefKind::OwnerDecision,
                        ref_id: format!("decision:{}:{}", dec.decided_by, dec.criterion_id),
                        label: format!("Owner decision by {}", dec.decided_by),
                        excerpt: Some(dec.decision_note.clone()),
                    });
                } else {
                    confirmation = ConfirmationState::Rejected;
                }
                owner_decision = Some(dec.clone());
            }
        }

        items.push(ClassifiedCriterion {
            id,
            text: cand.text,
            mandatory: cand.mandatory,
            classification,
            confirmation,
            source_refs,
            rationale: if is_supported {
                cand.rationale
            } else {
                gap_reason
            },
            owner_decision,
        });
    }

    let mut report = ProvenanceReport {
        items,
        ready_to_start: true,
        blocking_assumption_ids: Vec::new(),
        summary: ProvenanceSummary {
            total: 0,
            supported_count: 0,
            assumption_count: 0,
            confirmed_assumption_count: 0,
            unconfirmed_mandatory_count: 0,
        },
    };
    report.recompute_summary();
    report
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn ambiguous_issue_corpus() -> StoryEvidenceCorpus {
        StoryEvidenceCorpus {
            story_version_id: Some("v1".into()),
            story_body_md: "\
## Overview

Allow users to export their workspace audit trail as CSV.

## Acceptance Criteria

- AC-1: Workspace admins can trigger an audit trail CSV export from Settings.
- AC-2: Export file must include timestamp, actor, and action columns.
"
            .into(),
            answered_questions: vec![EvidenceItem {
                id: "q-retention".into(),
                label: "Which date range should exports cover?".into(),
                text: "Exports cover the last 90 days of audit events.".into(),
            }],
            notes: vec![],
            attachments: vec![],
            owner_decisions: vec![],
        }
    }

    #[test]
    fn separates_supported_requirements_from_agent_assumptions_on_ambiguous_issue() {
        let corpus = ambiguous_issue_corpus();
        let plan = "\
## Assumptions
- Assumption: Deliver exports asynchronously via signed S3 email link when row count exceeds 10000.

### Task 1: Admin audit CSV export endpoint
**Goal:** Allow workspace admins to trigger audit trail CSV export from Settings (AC-1).
- [ ] Enforce workspace admin authorization on the CSV export endpoint (AC-1)
- [ ] Emit CSV columns timestamp, actor, and action (AC-2)
- [ ] Query the last 90 days of audit events for the export
- [ ] Rate-limit export downloads to 2 requests per hour per user
";

        let mut report = classify_provenance(&corpus, Some(plan), &[]);

        // Supported requirements must all carry verified source refs!
        let supported = report.supported_requirements();
        assert!(
            supported.len() >= 3,
            "expected AC-1, AC-2, and 90-day Q&A criteria to be supported: {supported:#?}"
        );
        for item in &supported {
            assert_eq!(item.confirmation, ConfirmationState::Grounded);
            assert!(
                !item.source_refs.is_empty(),
                "every supported requirement must cite a verified source: {item:?}"
            );
        }
        assert!(
            supported.iter().any(|i| i
                .source_refs
                .iter()
                .any(|r| r.kind == SourceRefKind::AnsweredQuestion
                    && r.ref_id == "question:q-retention")),
            "90-day criterion must trace to answered question q-retention"
        );

        // Both the explicit assumption AND the ungrounded invented rate limit ("2 requests per hour")
        // must be classified as agent_assumption and block work from starting!
        let assumptions = report.agent_assumptions();
        assert_eq!(assumptions.len(), 2, "got {assumptions:#?}");
        assert!(!report.ready_to_start);
        assert_eq!(report.blocking_assumption_ids.len(), 2);
        assert!(
            assumptions
                .iter()
                .any(|a| a.text.contains("Rate-limit export downloads")),
            "ungrounded numeric limit invented by planner must be flagged as an assumption"
        );

        // Confirming both assumptions with explicit owner decisions unblocks ready_to_start
        // and attaches OwnerDecision source refs to every mandatory criterion!
        let ids: Vec<String> = report.blocking_assumption_ids.clone();
        for id in ids {
            assert!(report.apply_owner_decision(OwnerDecision {
                criterion_id: id,
                criterion_text: None,
                decided_by: "pm-owner".into(),
                decision_note: "Approved for v1 rollout".into(),
                confirmed: true,
            }));
        }
        assert!(report.ready_to_start);
        assert!(report.blocking_assumption_ids.is_empty());
        assert_eq!(report.summary.confirmed_assumption_count, 2);
        for item in report.items.iter().filter(|i| i.mandatory) {
            assert!(
                !item.source_refs.is_empty(),
                "every mandatory criterion now traces to a source or owner decision: {item:?}"
            );
        }
    }

    #[test]
    fn hallucinated_supported_requirement_from_agent_json_is_downgraded_to_assumption() {
        let corpus = ambiguous_issue_corpus();
        let raw = vec![
            RawProvenanceEntry {
                text: "Export CSV must include timestamp, actor, and action columns".into(),
                classification: ProvenanceKind::SupportedRequirement,
                mandatory: true,
                source_ref: Some("AC-2".into()),
                rationale: None,
            },
            RawProvenanceEntry {
                text: "Encrypt exported CSV files with customer-managed KMS keys".into(),
                classification: ProvenanceKind::SupportedRequirement,
                mandatory: true,
                source_ref: Some("AC-99".into()), // hallucinated!
                rationale: None,
            },
        ];

        let report = classify_provenance(&corpus, None, &raw);
        assert_eq!(report.supported_requirements().len(), 1);
        assert_eq!(report.agent_assumptions().len(), 1);
        assert!(!report.ready_to_start);
        let downgraded = report.agent_assumptions()[0];
        assert!(downgraded.text.contains("KMS"));
        assert_eq!(
            downgraded.confirmation,
            ConfirmationState::PendingConfirmation
        );
        assert!(downgraded.source_refs.is_empty());
    }

    #[test]
    fn pre_existing_owner_decision_in_corpus_unblocks_matching_assumption() {
        let mut corpus = ambiguous_issue_corpus();
        corpus.owner_decisions.push(OwnerDecision {
            criterion_id: "ASSUMP-1".into(),
            criterion_text: Some(
                "Deliver exports asynchronously via signed S3 email link when row count exceeds 10000."
                    .into(),
            ),
            decided_by: "alice".into(),
            decision_note: "Confirmed async S3 link threshold".into(),
            confirmed: true,
        });
        let plan = "\
## Assumptions
- Assumption: Deliver exports asynchronously via signed S3 email link when row count exceeds 10000.
";
        let report = classify_provenance(&corpus, Some(plan), &[]);
        assert!(report.ready_to_start);
        assert_eq!(report.summary.confirmed_assumption_count, 1);
        assert_eq!(
            report.items[0].source_refs[0].kind,
            SourceRefKind::OwnerDecision
        );
    }

    #[test]
    fn replaced_or_modified_assumption_requires_reconfirmation_even_in_first_slot() {
        let mut corpus = ambiguous_issue_corpus();
        let plan_v1 = "\
## Assumptions
- Assumption: Cap CSV exports at 50000 rows per request.
";
        let report_v1 = classify_provenance(&corpus, Some(plan_v1), &[]);
        assert!(!report_v1.ready_to_start);
        assert_eq!(report_v1.blocking_assumption_ids.len(), 1);
        let old_id = report_v1.blocking_assumption_ids[0].clone();
        let old_text = report_v1.agent_assumptions()[0].text.clone();

        // Owner confirms the 50k cap assumption (both content-bound decision AND
        // a legacy decision without criterion_text).
        corpus.owner_decisions.push(OwnerDecision {
            criterion_id: old_id.clone(),
            criterion_text: Some(old_text),
            decided_by: "pm-owner".into(),
            decision_note: "Approved 50k row cap".into(),
            confirmed: true,
        });
        corpus.owner_decisions.push(OwnerDecision {
            criterion_id: old_id.clone(),
            criterion_text: None,
            decided_by: "pm-owner".into(),
            decision_note: "Approved by id".into(),
            confirmed: true,
        });

        let confirmed_v1 = classify_provenance(&corpus, Some(plan_v1), &[]);
        assert!(confirmed_v1.ready_to_start);

        // Replace slot 1 with an unrelated assumption -> must NOT inherit old confirmation!
        let plan_v2 = "\
## Assumptions
- Assumption: Store temporary CSV files in unencrypted local /tmp for 7 days.
";
        let report_v2 = classify_provenance(&corpus, Some(plan_v2), &[]);
        assert!(
            !report_v2.ready_to_start,
            "replaced assumption must block readiness until reconfirmed"
        );
        assert_eq!(report_v2.blocking_assumption_ids.len(), 1);
        assert_ne!(
            report_v2.blocking_assumption_ids[0], old_id,
            "replaced assumption must receive a distinct content-bound ID"
        );
        assert_eq!(report_v2.summary.confirmed_assumption_count, 0);
    }
}
