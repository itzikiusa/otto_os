//! Evidence-gated blocker promotion & contradiction resolution (OT-15.03).
//!
//! Automated reviewers must supply reproducible evidence before a claim is
//! promoted to a hard-blocking (`critical` / `high` / `blocker`) merge gate:
//! - [`ReproducibleEvidence::FailingFixture`] — failing test/fixture command
//!   with non-zero exit code and SHA-256 output digest.
//! - [`ReproducibleEvidence::MinimalReproducer`] — concrete input + expected vs
//!   divergent actual output + reproducer digest.
//! - [`ReproducibleEvidence::StaticAnalysisTrace`] — deterministic static
//!   analysis trace with exact file/line, trace steps, and verifiable invariant
//!   violation.
//!
//! When two reviewers contradict each other on the same code condition:
//! - If one side supplies a valid failing fixture (or reproducible evidence)
//!   and the opposing side merely asserts the code is fine without refuting the
//!   evidence, the failing fixture is surfaced as the decisive artifact and
//!   promoted to [`BlockerPromotionDecision::ConfirmedBlocker`].
//! - If a blocker claim lacks reproducible evidence — or if valid
//!   [`CounterEvidence`] refutes the supplied fixture — the gate refuses
//!   hard-blocker promotion, downgrades the severity out of blocking status,
//!   surfaces the contradiction summary (and any disputed fixture), and
//!   explicitly labels the claim **`unconfirmed`**.

use std::collections::{BTreeMap, BTreeSet};

use otto_core::finding::FindingSeverity;
use otto_state::review_findings::{normalize_finding_path, sha256_hex};
use serde::{Deserialize, Serialize};

use crate::engine::{is_blocking_severity, DraftComment};

/// Explicit label attached to gated-out blocker claims.
pub const UNCONFIRMED_LABEL: &str = "unconfirmed";

/// Body prefix applied to draft comments whose blocker promotion was refused.
pub const UNCONFIRMED_PREFIX: &str = "[unconfirmed] ";

/// Maximum characters kept in stored output excerpts.
const MAX_EXCERPT_CHARS: usize = 512;

// ---------------------------------------------------------------------------
// Evidence & claim types
// ---------------------------------------------------------------------------

/// One deterministic step in a static-analysis trace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceStep {
    pub file: String,
    pub line: u32,
    pub detail: String,
}

/// Reproducible evidence capable of backing a hard-blocking review claim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReproducibleEvidence {
    /// A failing test or fixture invocation with non-zero exit status and a
    /// verifiable output digest.
    FailingFixture {
        command: String,
        exit_code: i32,
        output_excerpt: String,
        output_digest: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fixture_path: Option<String>,
    },
    /// A concrete minimal reproducer demonstrating expected vs actual behavior.
    MinimalReproducer {
        input: String,
        expected_output: String,
        actual_output: String,
        repro_digest: String,
    },
    /// A deterministic static-analysis trace pinpointing an invariant violation.
    StaticAnalysisTrace {
        tool: String,
        rule_id: String,
        file: String,
        line: u32,
        invariant_violation: String,
        trace_steps: Vec<TraceStep>,
    },
}

impl ReproducibleEvidence {
    /// Construct a [`ReproducibleEvidence::FailingFixture`] computing the
    /// SHA-256 output digest and clipping the output excerpt automatically.
    pub fn failing_fixture(
        command: impl Into<String>,
        exit_code: i32,
        output: &str,
        fixture_path: Option<String>,
    ) -> Self {
        let digest = sha256_hex(output.as_bytes());
        Self::FailingFixture {
            command: command.into(),
            exit_code,
            output_excerpt: clip_excerpt(output, MAX_EXCERPT_CHARS),
            output_digest: digest,
            fixture_path: fixture_path
                .map(|p| normalize_finding_path(&p).to_string())
                .filter(|p| !p.is_empty()),
        }
    }

    /// Construct a [`ReproducibleEvidence::MinimalReproducer`] computing its
    /// deterministic reproducer digest.
    pub fn minimal_reproducer(
        input: impl Into<String>,
        expected_output: impl Into<String>,
        actual_output: impl Into<String>,
    ) -> Self {
        let input = input.into();
        let expected_output = expected_output.into();
        let actual_output = actual_output.into();
        let payload = format!("repro:v1|{input}|{expected_output}|{actual_output}");
        let repro_digest = sha256_hex(payload.as_bytes());
        Self::MinimalReproducer {
            input,
            expected_output,
            actual_output,
            repro_digest,
        }
    }

    /// Construct a [`ReproducibleEvidence::StaticAnalysisTrace`].
    pub fn static_analysis_trace(
        tool: impl Into<String>,
        rule_id: impl Into<String>,
        file: impl AsRef<str>,
        line: u32,
        invariant_violation: impl Into<String>,
        trace_steps: Vec<TraceStep>,
    ) -> Self {
        Self::StaticAnalysisTrace {
            tool: tool.into(),
            rule_id: rule_id.into(),
            file: normalize_finding_path(file.as_ref()).to_string(),
            line,
            invariant_violation: invariant_violation.into(),
            trace_steps,
        }
    }

    /// Whether this evidence artifact satisfies all reproducibility invariants.
    pub fn is_valid(&self) -> bool {
        self.validation_error().is_none()
    }

    /// Explain why an evidence artifact fails reproducibility validation, or
    /// `None` if valid.
    pub fn validation_error(&self) -> Option<String> {
        match self {
            Self::FailingFixture {
                command,
                exit_code,
                output_digest,
                ..
            } => {
                if command.trim().is_empty() {
                    return Some("failing fixture is missing its command".to_string());
                }
                if *exit_code == 0 {
                    return Some(
                        "failing fixture exited with code 0 (must be non-zero to prove failure)"
                            .to_string(),
                    );
                }
                if output_digest.trim().is_empty() {
                    return Some("failing fixture is missing its output digest".to_string());
                }
                None
            }
            Self::MinimalReproducer {
                input,
                expected_output,
                actual_output,
                repro_digest,
            } => {
                if input.trim().is_empty() {
                    return Some("minimal reproducer is missing concrete input".to_string());
                }
                if actual_output.trim().is_empty() {
                    return Some("minimal reproducer is missing actual output".to_string());
                }
                if expected_output.trim() == actual_output.trim() {
                    return Some(
                        "minimal reproducer expected and actual outputs are identical".to_string(),
                    );
                }
                if repro_digest.trim().is_empty() {
                    return Some("minimal reproducer is missing its digest".to_string());
                }
                None
            }
            Self::StaticAnalysisTrace {
                tool,
                rule_id,
                file,
                line,
                invariant_violation,
                trace_steps,
            } => {
                if tool.trim().is_empty() || rule_id.trim().is_empty() {
                    return Some("static-analysis trace requires tool and rule_id".to_string());
                }
                if file.trim().is_empty() || *line == 0 {
                    return Some(
                        "static-analysis trace requires exact file and 1-based line".to_string(),
                    );
                }
                if invariant_violation.trim().is_empty() {
                    return Some(
                        "static-analysis trace requires a verifiable invariant violation"
                            .to_string(),
                    );
                }
                if trace_steps.is_empty()
                    || trace_steps.iter().any(|s| {
                        s.file.trim().is_empty() || s.line == 0 || s.detail.trim().is_empty()
                    })
                {
                    return Some(
                        "static-analysis trace requires at least one complete file/line trace step"
                            .to_string(),
                    );
                }
                None
            }
        }
    }

    pub const fn is_failing_fixture(&self) -> bool {
        matches!(self, Self::FailingFixture { .. })
    }

    /// Preference rank when choosing the decisive artifact among multiple valid
    /// evidence items (failing fixtures rank first).
    const fn priority_rank(&self) -> u8 {
        match self {
            Self::FailingFixture { .. } => 0,
            Self::MinimalReproducer { .. } => 1,
            Self::StaticAnalysisTrace { .. } => 2,
        }
    }

    /// Concise human-readable summary of the decisive artifact.
    pub fn artifact_summary(&self) -> String {
        match self {
            Self::FailingFixture {
                command,
                exit_code,
                output_digest,
                fixture_path,
                ..
            } => {
                let short = short_digest(output_digest);
                match fixture_path.as_deref() {
                    Some(fp) => format!(
                        "failing fixture `{fp}` via `{command}` (exit {exit_code}, digest {short})"
                    ),
                    None => {
                        format!("failing fixture `{command}` (exit {exit_code}, digest {short})")
                    }
                }
            }
            Self::MinimalReproducer {
                input,
                expected_output,
                actual_output,
                repro_digest,
            } => format!(
                "minimal reproducer (input `{}`: expected `{}`, got `{}`, digest {})",
                clip_excerpt(input, 80),
                clip_excerpt(expected_output, 80),
                clip_excerpt(actual_output, 80),
                short_digest(repro_digest),
            ),
            Self::StaticAnalysisTrace {
                tool,
                rule_id,
                file,
                line,
                invariant_violation,
                trace_steps,
            } => format!(
                "static trace `{tool}/{rule_id}` at `{file}:{line}` ({} steps): {}",
                trace_steps.len(),
                clip_excerpt(invariant_violation, 120),
            ),
        }
    }
}

/// Counter-evidence supplied by a reviewer refuting a claimed fixture or trace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CounterEvidence {
    pub command_or_check: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    pub output_excerpt: String,
    pub output_digest: String,
    pub refutation_reason: String,
}

impl CounterEvidence {
    /// Construct a passing-command counter-evidence artifact.
    pub fn passing_command(
        command: impl Into<String>,
        output: &str,
        refutation_reason: impl Into<String>,
    ) -> Self {
        Self {
            command_or_check: command.into(),
            exit_code: Some(0),
            output_excerpt: clip_excerpt(output, MAX_EXCERPT_CHARS),
            output_digest: sha256_hex(output.as_bytes()),
            refutation_reason: refutation_reason.into(),
        }
    }

    /// Whether this counter-evidence validly refutes an opposing claim.
    pub fn is_valid_refutation(&self) -> bool {
        !self.command_or_check.trim().is_empty()
            && !self.refutation_reason.trim().is_empty()
            && !self.output_digest.trim().is_empty()
            && self.exit_code.is_none_or(|c| c == 0)
    }
}

/// Position taken by an automated reviewer on a specific code condition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewStance {
    /// Reviewer asserts a defect exists at this condition.
    ClaimsDefect,
    /// Reviewer explicitly asserts the condition is safe/valid (contradicts a defect claim).
    ClearsCondition,
    /// Reviewer supplies counter-evidence refuting an opposing claim's fixture or trace.
    RefutesEvidence,
}

/// One automated reviewer's claim or clearance regarding a code condition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomatedReviewClaim {
    pub reviewer_id: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_end: Option<u32>,
    /// Optional canonical key identifying the specific condition/invariant under review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    pub severity: String,
    pub stance: ReviewStance,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<ReproducibleEvidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counter_evidence: Option<CounterEvidence>,
}

impl AutomatedReviewClaim {
    pub fn normalized_severity(&self) -> FindingSeverity {
        FindingSeverity::normalize(&self.severity)
    }

    /// Whether this claim requests hard-blocking (`critical` / `blocker` / `high` / `bug`).
    pub fn requests_hard_block(&self) -> bool {
        self.stance == ReviewStance::ClaimsDefect && is_blocking_severity(&self.severity)
    }

    /// Deterministic grouping key for correlating claims about the same code condition.
    pub fn group_key(&self) -> String {
        let norm_path = normalize_finding_path(&self.path).to_ascii_lowercase();
        if let Some(cond) = self
            .condition_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return format!("{norm_path}|cond:{}", cond.to_ascii_lowercase());
        }
        let line_bucket = self.line.map(|l| l / 5).unwrap_or(0);
        let cat = self
            .category
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .to_ascii_lowercase();
        format!("{norm_path}|b{line_bucket}|{cat}")
    }
}

/// Compact representation of a reviewer's side in a contradiction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConflictingReviewSummary {
    pub reviewer_id: String,
    pub stance: ReviewStance,
    pub severity: String,
    pub summary: String,
    pub supplied_valid_evidence: bool,
    pub supplied_counter_evidence: bool,
}

// ---------------------------------------------------------------------------
// Blocker promotion decision
// ---------------------------------------------------------------------------

/// Outcome of the evidence gate for a single code condition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum BlockerPromotionDecision {
    /// Promoted to a hard-blocking finding: backed by valid reproducible
    /// evidence and not refuted by valid counter-evidence.
    ConfirmedBlocker {
        evidence: ReproducibleEvidence,
        consensus_count: usize,
        decisive_artifact: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        overruled_contradictions: Vec<ConflictingReviewSummary>,
    },
    /// Gated out of hard-blocking status and explicitly labeled `unconfirmed`.
    UnconfirmedClaim {
        label: String,
        reason: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        conflicting_reviews: Vec<ConflictingReviewSummary>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        missing_evidence: Vec<String>,
        /// If one reviewer supplied a failing fixture/evidence that was
        /// subsequently refuted by counter-evidence, surface it for human review.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        surfaced_fixture: Option<ReproducibleEvidence>,
        /// Downgraded non-blocking severity used when persisting/rendering.
        downgraded_severity: FindingSeverity,
    },
    /// No claim requested hard-blocking status (or all reviewers cleared the condition).
    NonBlocking {
        severity: FindingSeverity,
        claim_count: usize,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        conflicting_reviews: Vec<ConflictingReviewSummary>,
    },
}

impl BlockerPromotionDecision {
    /// Whether this decision is permitted to hard-block merge.
    pub const fn blocks_merge(&self) -> bool {
        matches!(self, Self::ConfirmedBlocker { .. })
    }

    /// Whether this claim was explicitly gated out as `unconfirmed`.
    pub const fn is_unconfirmed(&self) -> bool {
        matches!(self, Self::UnconfirmedClaim { .. })
    }

    /// Effective severity after applying the evidence gate.
    pub const fn effective_severity(&self, original: FindingSeverity) -> FindingSeverity {
        match self {
            Self::ConfirmedBlocker { .. } => original,
            Self::UnconfirmedClaim {
                downgraded_severity,
                ..
            } => *downgraded_severity,
            Self::NonBlocking { severity, .. } => *severity,
        }
    }

    /// Return the surfaced reproducible artifact (decisive for confirmed
    /// blockers, or disputed for refuted unconfirmed claims), if any.
    pub fn surfaced_artifact(&self) -> Option<&ReproducibleEvidence> {
        match self {
            Self::ConfirmedBlocker { evidence, .. } => Some(evidence),
            Self::UnconfirmedClaim {
                surfaced_fixture, ..
            } => surfaced_fixture.as_ref(),
            Self::NonBlocking { .. } => None,
        }
    }

    /// Format a finding/comment body so unconfirmed claims carry an explicit
    /// `[unconfirmed]` prefix before any merge decision.
    pub fn format_body(&self, body: &str) -> String {
        match self {
            Self::UnconfirmedClaim { .. } => {
                if body.starts_with(UNCONFIRMED_PREFIX) {
                    body.to_string()
                } else {
                    format!("{UNCONFIRMED_PREFIX}{body}")
                }
            }
            Self::ConfirmedBlocker { .. } | Self::NonBlocking { .. } => body.to_string(),
        }
    }
}

/// Evaluation result for one grouped code condition in a batch review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvaluatedClaimGroup {
    pub group_key: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    pub decision: BlockerPromotionDecision,
}

// ---------------------------------------------------------------------------
// Core evidence-gate evaluator
// ---------------------------------------------------------------------------

/// Evaluate all automated reviewer claims targeting the same code condition.
pub fn evaluate_condition_claims(claims: &[AutomatedReviewClaim]) -> BlockerPromotionDecision {
    if claims.is_empty() {
        return BlockerPromotionDecision::NonBlocking {
            severity: FindingSeverity::Info,
            claim_count: 0,
            conflicting_reviews: Vec::new(),
        };
    }

    let defect_claims: Vec<&AutomatedReviewClaim> = claims
        .iter()
        .filter(|c| c.stance == ReviewStance::ClaimsDefect)
        .collect();
    let opposing_claims: Vec<&AutomatedReviewClaim> = claims
        .iter()
        .filter(|c| {
            matches!(
                c.stance,
                ReviewStance::ClearsCondition | ReviewStance::RefutesEvidence
            )
        })
        .collect();

    let blocking_claims: Vec<&AutomatedReviewClaim> = defect_claims
        .iter()
        .copied()
        .filter(|c| c.requests_hard_block())
        .collect();

    // Non-blocking path: no claim requested hard-blocking status.
    if blocking_claims.is_empty() {
        let highest = defect_claims
            .iter()
            .map(|c| c.normalized_severity())
            .min_by_key(|s| severity_order(*s))
            .unwrap_or(FindingSeverity::Info);
        let conflicting = if !defect_claims.is_empty() && !opposing_claims.is_empty() {
            summarize_reviews(claims.iter())
        } else {
            Vec::new()
        };
        return BlockerPromotionDecision::NonBlocking {
            severity: highest,
            claim_count: defect_claims.len(),
            conflicting_reviews: conflicting,
        };
    }

    // Collect valid reproducible evidence and validation errors from defect claims.
    let mut valid_evidences: Vec<&ReproducibleEvidence> = Vec::new();
    let mut missing_evidence: Vec<String> = Vec::new();
    let mut defect_reviewers: BTreeSet<&str> = BTreeSet::new();

    for claim in &defect_claims {
        defect_reviewers.insert(claim.reviewer_id.as_str());
        match claim.evidence.as_ref() {
            Some(ev) => match ev.validation_error() {
                None => valid_evidences.push(ev),
                Some(err) => missing_evidence.push(format!("{}: {err}", claim.reviewer_id)),
            },
            None if claim.requests_hard_block() => {
                missing_evidence.push(format!(
                    "{}: no reproducible evidence attached (require failing fixture, minimal reproducer, or static-analysis trace)",
                    claim.reviewer_id
                ));
            }
            None => {}
        }
    }

    // Prefer failing fixtures first, then minimal reproducers, then static traces.
    valid_evidences.sort_by_key(|ev| ev.priority_rank());
    let decisive_evidence = valid_evidences.first().copied().cloned();

    // Check whether any opposing reviewer supplied valid counter-evidence refuting the claim.
    let valid_refutations: Vec<&AutomatedReviewClaim> = opposing_claims
        .iter()
        .copied()
        .filter(|c| {
            c.stance == ReviewStance::RefutesEvidence
                && c.counter_evidence
                    .as_ref()
                    .is_some_and(CounterEvidence::is_valid_refutation)
        })
        .collect();

    let has_contradiction = !opposing_claims.is_empty();

    match (decisive_evidence, valid_refutations.is_empty()) {
        // Valid reproducible evidence AND no valid counter-evidence refutation:
        // promote to ConfirmedBlocker! Even if an opposing reviewer claimed the
        // code looks fine (`ClearsCondition`) without refuting the fixture, the
        // failing fixture is the decisive artifact and is surfaced directly.
        (Some(evidence), true) => {
            let decisive_artifact = evidence.artifact_summary();
            let overruled = if has_contradiction {
                summarize_reviews(opposing_claims.iter().copied())
            } else {
                Vec::new()
            };
            BlockerPromotionDecision::ConfirmedBlocker {
                evidence,
                consensus_count: defect_reviewers.len(),
                decisive_artifact,
                overruled_contradictions: overruled,
            }
        }

        // Valid reproducible evidence WAS supplied, BUT another reviewer supplied
        // valid counter-evidence refuting it: unresolved evidence conflict ->
        // gate out as `unconfirmed` and surface BOTH the contradiction AND the
        // disputed fixture for human arbitration before blocking merge.
        (Some(disputed_evidence), false) => {
            let refuters: Vec<&str> = valid_refutations
                .iter()
                .map(|c| c.reviewer_id.as_str())
                .collect();
            let reason = format!(
                "Unconfirmed blocker: contradictory evidence between reviewers — {} was refuted by {} (human arbitration required before blocking)",
                disputed_evidence.artifact_summary(),
                refuters.join(", "),
            );
            missing_evidence.push(format!(
                "unresolved contradiction against {}",
                disputed_evidence.artifact_summary()
            ));
            BlockerPromotionDecision::UnconfirmedClaim {
                label: UNCONFIRMED_LABEL.to_string(),
                reason,
                conflicting_reviews: summarize_reviews(claims.iter()),
                missing_evidence,
                surfaced_fixture: Some(disputed_evidence),
                downgraded_severity: FindingSeverity::Medium,
            }
        }

        // No valid reproducible evidence backing the blocker claim at all.
        (None, _) => {
            let conflicting = if has_contradiction {
                summarize_reviews(claims.iter())
            } else {
                Vec::new()
            };
            let reason = if has_contradiction {
                let claimers: Vec<&str> = blocking_claims
                    .iter()
                    .map(|c| c.reviewer_id.as_str())
                    .collect();
                let opposers: Vec<&str> = opposing_claims
                    .iter()
                    .map(|c| c.reviewer_id.as_str())
                    .collect();
                format!(
                    "Unconfirmed blocker: contradictory reviews ({} claimed blocking defect without reproducible evidence; {} contradicted it) — gated out of blocking severity",
                    claimers.join(", "),
                    opposers.join(", "),
                )
            } else {
                let claimers: Vec<&str> = blocking_claims
                    .iter()
                    .map(|c| c.reviewer_id.as_str())
                    .collect();
                format!(
                    "Unconfirmed blocker: {} marked blocking severity without reproducible evidence — gated out of blocking severity",
                    claimers.join(", "),
                )
            };
            BlockerPromotionDecision::UnconfirmedClaim {
                label: UNCONFIRMED_LABEL.to_string(),
                reason,
                conflicting_reviews: conflicting,
                missing_evidence,
                surfaced_fixture: None,
                downgraded_severity: FindingSeverity::Medium,
            }
        }
    }
}

/// Group a batch of automated review claims by code condition and evaluate each
/// group deterministically.
pub fn evaluate_review_batch(claims: &[AutomatedReviewClaim]) -> Vec<EvaluatedClaimGroup> {
    let mut grouped: BTreeMap<String, Vec<&AutomatedReviewClaim>> = BTreeMap::new();
    for claim in claims {
        grouped.entry(claim.group_key()).or_default().push(claim);
    }
    grouped
        .into_iter()
        .map(|(group_key, group_claims)| {
            let owned: Vec<AutomatedReviewClaim> =
                group_claims.iter().map(|c| (*c).clone()).collect();
            let path = group_claims
                .first()
                .map(|c| normalize_finding_path(&c.path).to_string())
                .unwrap_or_default();
            let line = group_claims.iter().filter_map(|c| c.line).min();
            let decision = evaluate_condition_claims(&owned);
            EvaluatedClaimGroup {
                group_key,
                path,
                line,
                decision,
            }
        })
        .collect()
}

/// Apply a [`BlockerPromotionDecision`] directly onto a [`DraftComment`] before
/// promotion/persistence:
/// - [`BlockerPromotionDecision::UnconfirmedClaim`]: downgrades `draft.severity`
///   out of hard-blocking status (`medium`), prefixes `[unconfirmed] ` onto
///   `draft.body`, and appends the contradiction / missing-evidence summary onto
///   `draft.reasoning` (and `draft.evidence` when a disputed fixture exists).
/// - [`BlockerPromotionDecision::ConfirmedBlocker`]: keeps blocking severity and
///   surfaces the decisive artifact in `draft.evidence`.
pub fn apply_evidence_gate_to_draft(draft: &mut DraftComment, decision: &BlockerPromotionDecision) {
    match decision {
        BlockerPromotionDecision::ConfirmedBlocker {
            decisive_artifact,
            overruled_contradictions,
            ..
        } => {
            let note = if overruled_contradictions.is_empty() {
                format!("Confirmed blocker ({decisive_artifact})")
            } else {
                let names: Vec<&str> = overruled_contradictions
                    .iter()
                    .map(|c| c.reviewer_id.as_str())
                    .collect();
                format!(
                    "Confirmed blocker ({decisive_artifact}; overruled unsubstantiated clearance from {})",
                    names.join(", ")
                )
            };
            draft.evidence = Some(
                match draft.evidence.take().filter(|e| !e.trim().is_empty()) {
                    Some(existing) if existing.contains(decisive_artifact) => existing,
                    Some(existing) => format!("{existing}\n{note}"),
                    None => note,
                },
            );
        }
        BlockerPromotionDecision::UnconfirmedClaim {
            reason,
            missing_evidence,
            surfaced_fixture,
            downgraded_severity,
            ..
        } => {
            draft.severity = downgraded_severity.as_str().to_string();
            draft.body = decision.format_body(&draft.body);
            let mut detail = reason.clone();
            if !missing_evidence.is_empty() {
                detail.push_str(" | missing: ");
                detail.push_str(&missing_evidence.join("; "));
            }
            if let Some(fixture) = surfaced_fixture {
                detail.push_str(" | disputed artifact: ");
                detail.push_str(&fixture.artifact_summary());
            }
            draft.reasoning = Some(
                match draft.reasoning.take().filter(|r| !r.trim().is_empty()) {
                    Some(existing) => format!("{detail} ({existing})"),
                    None => detail,
                },
            );
        }
        BlockerPromotionDecision::NonBlocking { .. } => {}
    }
}

/// Extract structured reproducible evidence from a draft's evidence text when
/// no pre-structured [`ReproducibleEvidence`] payload was supplied.
///
/// Prose-only claims ("this might panic", "looks unsafe", "missing null check")
/// strictly return `None` — hard blockers require a concrete failing fixture
/// command + non-zero exit status, a minimal reproducer with divergent
/// expected/actual outputs, or a deterministic static-analysis trace.
pub fn extract_reproducible_evidence_from_text(
    text: &str,
    path: Option<&str>,
    line: Option<u32>,
) -> Option<ReproducibleEvidence> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    // 1. Embedded JSON ReproducibleEvidence object.
    if trimmed.starts_with('{') {
        if let Ok(ev) = serde_json::from_str::<ReproducibleEvidence>(trimmed) {
            if ev.is_valid() {
                return Some(ev);
            }
        }
    }

    let lower = trimmed.to_ascii_lowercase();

    // 2. Failing fixture command + explicit non-zero exit code.
    let exit_code = extract_exit_code(&lower);
    let command = extract_labeled_value(trimmed, &["command:", "cmd:", "fixture:", "repro_cmd:"]);
    if let (Some(cmd), Some(code)) = (command, exit_code) {
        if code != 0 && !cmd.is_empty() {
            let ev = ReproducibleEvidence::failing_fixture(cmd, code, trimmed, None);
            if ev.is_valid() {
                return Some(ev);
            }
        }
    }

    // 3. Minimal reproducer with concrete input + divergent expected vs actual.
    if let (Some(inp), Some(exp), Some(act)) = (
        extract_labeled_value(trimmed, &["input:", "repro_input:"]),
        extract_labeled_value(trimmed, &["expected:", "expected_output:"]),
        extract_labeled_value(trimmed, &["actual:", "actual_output:", "observed:"]),
    ) {
        let ev = ReproducibleEvidence::minimal_reproducer(inp, exp, act);
        if ev.is_valid() {
            return Some(ev);
        }
    }

    // 4. Deterministic static-analysis trace (tool + rule + file:line + invariant).
    if let (Some(tool), Some(rule)) = (
        extract_labeled_value(trimmed, &["tool:", "analyzer:"]),
        extract_labeled_value(trimmed, &["rule:", "rule_id:"]),
    ) {
        let file = path
            .map(|p| normalize_finding_path(p).to_string())
            .filter(|p| !p.is_empty())
            .unwrap_or_default();
        let line_no = line.unwrap_or(0);
        if !file.is_empty() && line_no > 0 {
            let invariant = extract_labeled_value(trimmed, &["invariant:", "violation:"])
                .unwrap_or_else(|| trimmed.lines().next().unwrap_or(trimmed).trim().to_string());
            let step = TraceStep {
                file: file.clone(),
                line: line_no,
                detail: clip_excerpt(trimmed, 180),
            };
            let ev = ReproducibleEvidence::static_analysis_trace(
                tool,
                rule,
                file,
                line_no,
                invariant,
                vec![step],
            );
            if ev.is_valid() {
                return Some(ev);
            }
        }
    }

    None
}

fn extract_labeled_value(text: &str, labels: &[&str]) -> Option<String> {
    for line in text.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        for label in labels {
            if let Some(idx) = lower.find(label) {
                let val = trimmed[idx + label.len()..].trim().trim_matches('`').trim();
                // Stop before a sibling ` | ` or `; ` key:value separator if present.
                let val = val.split(" | ").next().unwrap_or(val).trim();
                if !val.is_empty() {
                    return Some(val.to_string());
                }
            }
        }
    }
    None
}

fn extract_exit_code(lower: &str) -> Option<i32> {
    for needle in [
        "exit_code=",
        "exit_code:",
        "exit code ",
        "exit status ",
        "exit ",
    ] {
        if let Some(pos) = lower.find(needle) {
            let rest = lower[pos + needle.len()..].trim_start();
            let digits: String = rest
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == '-')
                .collect();
            if let Ok(code) = digits.parse::<i32>() {
                return Some(code);
            }
        }
    }
    None
}

fn looks_like_clearance_claim(body: &str) -> bool {
    let l = body.to_ascii_lowercase();
    [
        "safe:",
        "not a bug",
        "no bug",
        "false positive",
        "cannot happen",
        "already guarded",
        "unreachable",
        "clears condition",
        "no defect",
    ]
    .iter()
    .any(|m| l.contains(m))
}

/// Evaluate contradictory claims and apply the evidence-backed blocker gate to
/// every settled [`DraftComment`] BEFORE persistence and blocker counting
/// (OT-15.03).
///
/// - Blocking (`critical`/`high`/`bug`) claims lacking valid reproducible
///   evidence — or refuted by counter-evidence — are downgraded to `medium`,
///   prefixed `[unconfirmed] `, and excluded from hard-blocker counts.
/// - Blocking claims backed by valid reproducible evidence (e.g., failing
///   fixture) retain blocking severity and surface the decisive artifact even
///   when an opposing reviewer issued an unsubstantiated clearance.
pub fn apply_evidence_gate_to_settled(
    comments: &mut [DraftComment],
    batches: &[Vec<otto_core::domain::ReviewFinding>],
    reviewer_names: &[String],
) -> Vec<String> {
    let mut gate_notes: Vec<String> = Vec::new();
    let total_batches = batches.len();

    for draft in comments.iter_mut() {
        // Leave already-suppressed or unverified-fallback comments alone; only
        // verified blocking claims are gated for hard-blocker promotion.
        if draft.suppressed() || crate::verification::is_unverified(&draft.body) {
            continue;
        }
        if !is_blocking_severity(&draft.severity) {
            continue;
        }

        let norm_path = draft
            .path
            .as_deref()
            .map(normalize_finding_path)
            .unwrap_or("")
            .to_string();
        let evidence = draft.reproducible_evidence.clone().or_else(|| {
            draft.evidence.as_deref().and_then(|e| {
                extract_reproducible_evidence_from_text(e, draft.path.as_deref(), draft.line)
            })
        });

        let primary_reviewer = draft
            .produced_by_agent
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "verifier".to_string());

        let mut claims: Vec<AutomatedReviewClaim> = vec![AutomatedReviewClaim {
            reviewer_id: primary_reviewer.clone(),
            path: norm_path.clone(),
            line: draft.line,
            line_end: draft.line_end,
            condition_key: draft.trigger_condition.clone(),
            category: draft.category.clone(),
            severity: draft.severity.clone(),
            stance: ReviewStance::ClaimsDefect,
            summary: draft
                .title
                .clone()
                .unwrap_or_else(|| clip_excerpt(&draft.body, 120)),
            evidence,
            counter_evidence: draft.counter_evidence.clone(),
        }];

        // Correlate contradictory claims from raw reviewer batches on the same
        // path & nearby line window (e.g., reviewer B asserting the condition
        // is safe/guarded while reviewer A claims a blocker).
        if !norm_path.is_empty() {
            for (b, batch) in batches.iter().enumerate() {
                let rev_name = reviewer_names
                    .get(b)
                    .cloned()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| format!("reviewer-{b}"));
                if rev_name == primary_reviewer && total_batches > 1 {
                    continue;
                }
                for f in batch {
                    let fp = f.path.as_deref().map(normalize_finding_path).unwrap_or("");
                    if fp != norm_path {
                        continue;
                    }
                    let line_close = match (draft.line, f.line) {
                        (Some(a), Some(b_line)) => a.abs_diff(b_line) <= 5,
                        _ => true,
                    };
                    if !line_close {
                        continue;
                    }
                    if looks_like_clearance_claim(&f.body) {
                        claims.push(AutomatedReviewClaim {
                            reviewer_id: rev_name.clone(),
                            path: norm_path.clone(),
                            line: f.line,
                            line_end: f.line_end,
                            condition_key: draft.trigger_condition.clone(),
                            category: f.lens.clone().or_else(|| draft.category.clone()),
                            severity: f.severity.clone(),
                            stance: ReviewStance::ClearsCondition,
                            summary: clip_excerpt(&f.body, 120),
                            evidence: None,
                            counter_evidence: None,
                        });
                    }
                }
            }
        }

        let decision = evaluate_condition_claims(&claims);
        match &decision {
            BlockerPromotionDecision::UnconfirmedClaim { reason, .. } => {
                gate_notes.push(format!(
                    "Evidence gate: downgraded `{}` ({}) — {reason}",
                    if norm_path.is_empty() {
                        "review"
                    } else {
                        &norm_path
                    },
                    draft.severity
                ));
            }
            BlockerPromotionDecision::ConfirmedBlocker {
                decisive_artifact,
                overruled_contradictions,
                ..
            } if !overruled_contradictions.is_empty() => {
                gate_notes.push(format!(
                    "Evidence gate: confirmed blocker `{}` via {decisive_artifact}",
                    norm_path
                ));
            }
            _ => {}
        }
        apply_evidence_gate_to_draft(draft, &decision);
    }

    gate_notes
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

fn summarize_reviews<'a>(
    claims: impl IntoIterator<Item = &'a AutomatedReviewClaim>,
) -> Vec<ConflictingReviewSummary> {
    claims
        .into_iter()
        .map(|c| ConflictingReviewSummary {
            reviewer_id: c.reviewer_id.clone(),
            stance: c.stance,
            severity: c.severity.clone(),
            summary: c.summary.clone(),
            supplied_valid_evidence: c
                .evidence
                .as_ref()
                .is_some_and(ReproducibleEvidence::is_valid),
            supplied_counter_evidence: c
                .counter_evidence
                .as_ref()
                .is_some_and(CounterEvidence::is_valid_refutation),
        })
        .collect()
}

const fn severity_order(sev: FindingSeverity) -> u8 {
    match sev {
        FindingSeverity::Critical => 0,
        FindingSeverity::High => 1,
        FindingSeverity::Medium => 2,
        FindingSeverity::Low => 3,
        FindingSeverity::Info => 4,
    }
}

fn short_digest(digest: &str) -> &str {
    let end = digest
        .char_indices()
        .nth(12)
        .map(|(i, _)| i)
        .unwrap_or(digest.len());
    &digest[..end]
}

fn clip_excerpt(s: &str, max_chars: usize) -> String {
    let trimmed = s.trim();
    match trimmed.char_indices().nth(max_chars) {
        Some((idx, _)) => format!("{}…", &trimmed[..idx]),
        None => trimmed.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Unit tests — OT-15.03 verification scenarios
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn claim(
        reviewer: &str,
        severity: &str,
        stance: ReviewStance,
        summary: &str,
        evidence: Option<ReproducibleEvidence>,
        counter_evidence: Option<CounterEvidence>,
    ) -> AutomatedReviewClaim {
        AutomatedReviewClaim {
            reviewer_id: reviewer.to_string(),
            path: "src/auth.rs".to_string(),
            line: Some(42),
            line_end: Some(48),
            condition_key: Some("expired-token-bypass".to_string()),
            category: Some("security".to_string()),
            severity: severity.to_string(),
            stance,
            summary: summary.to_string(),
            evidence,
            counter_evidence,
        }
    }

    #[test]
    fn contradictory_reviews_with_failing_fixture_surface_fixture_as_decisive_artifact() {
        let fixture = ReproducibleEvidence::failing_fixture(
            "cargo test -p auth tests::rejects_expired_token",
            101,
            "thread 'tests::rejects_expired_token' panicked at src/auth.rs:45: expired token accepted",
            Some("crates/auth/tests/expiry_fixture.rs".to_string()),
        );
        let reviewer_a = claim(
            "claude:security",
            "blocker",
            ReviewStance::ClaimsDefect,
            "Expired tokens bypass expiry check when clock skew is negative",
            Some(fixture.clone()),
            None,
        );
        let reviewer_b = claim(
            "codex:correctness",
            "info",
            ReviewStance::ClearsCondition,
            "Looks fine, expiry check handles timestamps properly",
            None,
            None,
        );

        let decision = evaluate_condition_claims(&[reviewer_a, reviewer_b]);
        assert!(decision.blocks_merge());
        assert!(!decision.is_unconfirmed());
        assert_eq!(decision.surfaced_artifact(), Some(&fixture));

        match decision {
            BlockerPromotionDecision::ConfirmedBlocker {
                evidence,
                consensus_count,
                decisive_artifact,
                overruled_contradictions,
            } => {
                assert_eq!(evidence, fixture);
                assert_eq!(consensus_count, 1);
                assert!(decisive_artifact.contains("failing fixture"));
                assert!(decisive_artifact.contains("exit 101"));
                assert_eq!(overruled_contradictions.len(), 1);
                assert_eq!(overruled_contradictions[0].reviewer_id, "codex:correctness");
                assert_eq!(
                    overruled_contradictions[0].stance,
                    ReviewStance::ClearsCondition
                );
            }
            other => panic!("expected ConfirmedBlocker, got {other:?}"),
        }
    }

    #[test]
    fn contradictory_reviews_without_evidence_explicitly_label_unconfirmed_and_refuse_blocking() {
        let reviewer_a = claim(
            "claude:security",
            "critical",
            ReviewStance::ClaimsDefect,
            "Possible auth bypass when token clock skew overflows",
            None,
            None,
        );
        let reviewer_b = claim(
            "codex:correctness",
            "info",
            ReviewStance::ClearsCondition,
            "Condition is unreachable because timestamps are u64 saturating",
            None,
            None,
        );

        let decision = evaluate_condition_claims(&[reviewer_a, reviewer_b]);
        assert!(!decision.blocks_merge());
        assert!(decision.is_unconfirmed());
        assert_eq!(
            decision.effective_severity(FindingSeverity::Critical),
            FindingSeverity::Medium
        );
        assert!(!is_blocking_severity(
            decision
                .effective_severity(FindingSeverity::Critical)
                .as_str()
        ));

        match &decision {
            BlockerPromotionDecision::UnconfirmedClaim {
                label,
                reason,
                conflicting_reviews,
                missing_evidence,
                surfaced_fixture,
                downgraded_severity,
            } => {
                assert_eq!(label, UNCONFIRMED_LABEL);
                assert!(reason.to_ascii_lowercase().contains("contradictory"));
                assert_eq!(conflicting_reviews.len(), 2);
                assert!(!missing_evidence.is_empty());
                assert!(surfaced_fixture.is_none());
                assert_eq!(*downgraded_severity, FindingSeverity::Medium);
            }
            other => panic!("expected UnconfirmedClaim, got {other:?}"),
        }

        // Verify DraftComment integration gates the claim out of hard-blocking status.
        let mut draft: DraftComment = serde_json::from_value(serde_json::json!({
            "path": "src/auth.rs",
            "line": 42,
            "severity": "blocker",
            "body": "Auth bypass on clock skew",
        }))
        .unwrap();
        assert!(is_blocking_severity(&draft.severity));
        apply_evidence_gate_to_draft(&mut draft, &decision);
        assert!(!is_blocking_severity(&draft.severity));
        assert_eq!(draft.severity, "medium");
        assert!(draft.body.starts_with(UNCONFIRMED_PREFIX));
        assert!(draft
            .reasoning
            .as_deref()
            .unwrap()
            .contains("Unconfirmed blocker"));
    }

    #[test]
    fn refuted_failing_fixture_gates_as_unconfirmed_and_surfaces_disputed_fixture() {
        let fixture = ReproducibleEvidence::failing_fixture(
            "cargo test -p auth tests::rejects_expired_token",
            101,
            "assertion failed: expired token accepted",
            Some("crates/auth/tests/expiry.rs".to_string()),
        );
        let counter = CounterEvidence::passing_command(
            "cargo test -p auth tests::rejects_expired_token",
            "test tests::rejects_expired_token ... ok\ntest result: ok. 1 passed",
            "Re-ran exact fixture on PR HEAD; test passed with exit code 0",
        );

        let reviewer_a = claim(
            "claude:security",
            "blocker",
            ReviewStance::ClaimsDefect,
            "Expired token accepted",
            Some(fixture.clone()),
            None,
        );
        let reviewer_b = claim(
            "codex:verifier",
            "info",
            ReviewStance::RefutesEvidence,
            "Fixture passes on current PR HEAD",
            None,
            Some(counter),
        );

        let decision = evaluate_condition_claims(&[reviewer_a, reviewer_b]);
        assert!(!decision.blocks_merge());
        assert!(decision.is_unconfirmed());
        assert_eq!(decision.surfaced_artifact(), Some(&fixture));

        match decision {
            BlockerPromotionDecision::UnconfirmedClaim {
                label,
                conflicting_reviews,
                surfaced_fixture,
                ..
            } => {
                assert_eq!(label, UNCONFIRMED_LABEL);
                assert_eq!(conflicting_reviews.len(), 2);
                assert_eq!(surfaced_fixture, Some(fixture));
            }
            other => panic!("expected UnconfirmedClaim, got {other:?}"),
        }
    }

    #[test]
    fn single_or_agreeing_blockers_without_evidence_or_with_invalid_evidence_cannot_block() {
        // Exit code 0 is NOT a failing fixture.
        let bogus_fixture =
            ReproducibleEvidence::failing_fixture("cargo test", 0, "test result: ok.", None);
        assert!(!bogus_fixture.is_valid());

        // Minimal reproducer with matching expected/actual is invalid.
        let bogus_repro = ReproducibleEvidence::minimal_reproducer("x=1", "ok", "ok");
        assert!(!bogus_repro.is_valid());

        let a = claim(
            "claude:security",
            "blocker",
            ReviewStance::ClaimsDefect,
            "Speculative panic",
            Some(bogus_fixture),
            None,
        );
        let b = claim(
            "codex:correctness",
            "critical",
            ReviewStance::ClaimsDefect,
            "Agree, looks panicky",
            Some(bogus_repro),
            None,
        );

        let decision = evaluate_condition_claims(&[a, b]);
        assert!(!decision.blocks_merge());
        assert!(decision.is_unconfirmed());
        match decision {
            BlockerPromotionDecision::UnconfirmedClaim {
                label,
                missing_evidence,
                ..
            } => {
                assert_eq!(label, UNCONFIRMED_LABEL);
                assert_eq!(missing_evidence.len(), 2);
                assert!(
                    missing_evidence[0].contains("exit") || missing_evidence[0].contains("code 0")
                );
                assert!(missing_evidence[1].contains("identical"));
            }
            other => panic!("expected UnconfirmedClaim, got {other:?}"),
        }
    }

    #[test]
    fn consensus_prefers_failing_fixture_over_static_trace_and_batch_groups_independently() {
        let trace = ReproducibleEvidence::static_analysis_trace(
            "semgrep",
            "rust.sql-format-injection",
            "src/db.rs",
            18,
            "unsanitized `req.name` flows into `format!` SQL query",
            vec![
                TraceStep {
                    file: "src/api.rs".to_string(),
                    line: 12,
                    detail: "taint source `req.name`".to_string(),
                },
                TraceStep {
                    file: "src/db.rs".to_string(),
                    line: 18,
                    detail: "sink `format!(\"SELECT ... {}\", name)`".to_string(),
                },
            ],
        );
        assert!(trace.is_valid());

        let fixture = ReproducibleEvidence::failing_fixture(
            "cargo test db::sql_injection_repro",
            101,
            "injected payload returned all rows",
            Some("tests/sql_injection.rs".to_string()),
        );

        let c1 = AutomatedReviewClaim {
            reviewer_id: "claude:security".to_string(),
            path: "src/db.rs".to_string(),
            line: Some(18),
            line_end: None,
            condition_key: Some("sql-injection".to_string()),
            category: Some("security".to_string()),
            severity: "critical".to_string(),
            stance: ReviewStance::ClaimsDefect,
            summary: "SQL injection via format!".to_string(),
            evidence: Some(trace),
            counter_evidence: None,
        };
        let c2 = AutomatedReviewClaim {
            reviewer_id: "codex:security".to_string(),
            path: "src/db.rs".to_string(),
            line: Some(18),
            line_end: None,
            condition_key: Some("sql-injection".to_string()),
            category: Some("security".to_string()),
            severity: "blocker".to_string(),
            stance: ReviewStance::ClaimsDefect,
            summary: "Confirmed SQL injection with failing fixture".to_string(),
            evidence: Some(fixture.clone()),
            counter_evidence: None,
        };
        let c3_unconfirmed = AutomatedReviewClaim {
            reviewer_id: "claude:perf".to_string(),
            path: "src/cache.rs".to_string(),
            line: Some(90),
            line_end: None,
            condition_key: Some("lock-contention".to_string()),
            category: Some("perf".to_string()),
            severity: "blocker".to_string(),
            stance: ReviewStance::ClaimsDefect,
            summary: "Mutex may contend under load".to_string(),
            evidence: None,
            counter_evidence: None,
        };

        let groups = evaluate_review_batch(&[c1, c2, c3_unconfirmed]);
        assert_eq!(groups.len(), 2);

        let cache_group = groups.iter().find(|g| g.path == "src/cache.rs").unwrap();
        assert!(cache_group.decision.is_unconfirmed());
        assert!(!cache_group.decision.blocks_merge());

        let db_group = groups.iter().find(|g| g.path == "src/db.rs").unwrap();
        assert!(db_group.decision.blocks_merge());
        match &db_group.decision {
            BlockerPromotionDecision::ConfirmedBlocker {
                evidence,
                consensus_count,
                ..
            } => {
                assert_eq!(*consensus_count, 2);
                assert_eq!(*evidence, fixture);
            }
            other => panic!("expected ConfirmedBlocker, got {other:?}"),
        }
    }

    #[test]
    fn minimal_reproducer_promotes_valid_blocker_and_non_blocking_claims_stay_non_blocking() {
        let repro = ReproducibleEvidence::minimal_reproducer(
            "parse_amount(\"-0.01\")",
            "Err(NegativeAmount)",
            "Ok(Amount(0))",
        );
        assert!(repro.is_valid());
        let blocker = claim(
            "claude:correctness",
            "high",
            ReviewStance::ClaimsDefect,
            "Negative cent truncated to zero",
            Some(repro.clone()),
            None,
        );
        let promoted = evaluate_condition_claims(&[blocker]);
        assert!(promoted.blocks_merge());
        assert_eq!(promoted.surfaced_artifact(), Some(&repro));

        let nit = claim(
            "claude:style",
            "medium",
            ReviewStance::ClaimsDefect,
            "Consider extracting helper",
            None,
            None,
        );
        let non_blocking = evaluate_condition_claims(&[nit]);
        assert!(!non_blocking.blocks_merge());
        assert!(!non_blocking.is_unconfirmed());
        assert!(matches!(
            non_blocking,
            BlockerPromotionDecision::NonBlocking {
                severity: FindingSeverity::Medium,
                claim_count: 1,
                ..
            }
        ));
    }
}
