//! Fix comparison, unsafe-fix annotations, minimal regression test attachment,
//! verification-failure linking, before/after verification behavior, and
//! rejected-alternative evidence bundles (OT-15.04, OT-15.07, OT-15.08,
//! OT-15.09, OT-15.10, OT-15.23).

use otto_state::review_findings::{normalize_finding_path, sha256_hex};
use serde::{Deserialize, Serialize};

use crate::clustering::AnchoredFinding;
use crate::lineage::HumanDecision;

// ---------------------------------------------------------------------------
// OT-15.04 — Compare competing fixes against the same regression example
// ---------------------------------------------------------------------------

/// Shared regression example against which competing candidate fixes are run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegressionExample {
    pub example_id: String,
    pub finding_id: String,
    pub command: String,
    pub input_fixture: String,
    pub expected_behavior: String,
    pub digest: String,
}

impl RegressionExample {
    pub fn new(
        example_id: impl Into<String>,
        finding_id: impl Into<String>,
        command: impl Into<String>,
        input_fixture: impl Into<String>,
        expected_behavior: impl Into<String>,
    ) -> Self {
        let example_id = example_id.into();
        let finding_id = finding_id.into();
        let command = command.into();
        let input_fixture = input_fixture.into();
        let expected_behavior = expected_behavior.into();
        let payload = format!("reg-ex:v1|{command}|{input_fixture}|{expected_behavior}");
        let digest = sha256_hex(payload.as_bytes());
        Self {
            example_id,
            finding_id,
            command,
            input_fixture,
            expected_behavior,
            digest,
        }
    }
}

/// Execution outcome of one candidate fix against a [`RegressionExample`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateFixResult {
    pub fix_id: String,
    pub label: String,
    pub author: String,
    pub target_revision: String,
    pub example_id: String,
    pub passed: bool,
    pub exit_code: i32,
    pub observed_behavior: String,
    pub output_digest: String,
    pub duration_ms: u64,
    pub lines_changed: u32,
    #[serde(default)]
    pub regressions_introduced: u32,
}

impl CandidateFixResult {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        fix_id: impl Into<String>,
        label: impl Into<String>,
        author: impl Into<String>,
        target_revision: impl Into<String>,
        example_id: impl Into<String>,
        passed: bool,
        exit_code: i32,
        observed_behavior: impl Into<String>,
        duration_ms: u64,
        lines_changed: u32,
        regressions_introduced: u32,
    ) -> Self {
        let observed_behavior = observed_behavior.into();
        let output_digest = sha256_hex(observed_behavior.as_bytes());
        Self {
            fix_id: fix_id.into(),
            label: label.into(),
            author: author.into(),
            target_revision: target_revision.into(),
            example_id: example_id.into(),
            passed,
            exit_code,
            observed_behavior,
            output_digest,
            duration_ms,
            lines_changed,
            regressions_introduced,
        }
    }
}

/// Ranked comparison of competing fixes against the same [`RegressionExample`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixComparisonReport {
    pub example: RegressionExample,
    /// Candidates ordered best-first (passing with 0 regressions, then fewest
    /// regressions, fewest lines changed, shortest duration, fix_id).
    pub ranked_candidates: Vec<CandidateFixResult>,
    /// Winning candidate fix id, if at least one passed cleanly with 0 regressions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended_fix_id: Option<String>,
    /// Candidate ids that failed the regression example or introduced regressions.
    pub rejected_fix_ids: Vec<String>,
    /// Summary describing why the winning fix beat alternatives.
    pub summary: String,
}

/// Compare two or more competing candidate fixes against the exact same
/// [`RegressionExample`] (OT-15.04).
pub fn compare_competing_fixes(
    example: &RegressionExample,
    candidates: &[CandidateFixResult],
) -> Result<FixComparisonReport, String> {
    if candidates.len() < 2 {
        return Err("comparing competing fixes requires at least two candidate fixes".to_string());
    }
    if candidates
        .iter()
        .any(|c| c.example_id != example.example_id)
    {
        return Err(
            "all competing fixes must be evaluated against the exact same regression example"
                .to_string(),
        );
    }

    let mut ranked = candidates.to_vec();
    ranked.sort_by(|a, b| {
        let a_clean = a.passed && a.exit_code == 0 && a.regressions_introduced == 0;
        let b_clean = b.passed && b.exit_code == 0 && b.regressions_introduced == 0;
        b_clean
            .cmp(&a_clean)
            .then(b.passed.cmp(&a.passed))
            .then(a.regressions_introduced.cmp(&b.regressions_introduced))
            .then(a.lines_changed.cmp(&b.lines_changed))
            .then(a.duration_ms.cmp(&b.duration_ms))
            .then(a.fix_id.cmp(&b.fix_id))
    });

    let recommended_fix_id = ranked
        .first()
        .filter(|c| c.passed && c.exit_code == 0 && c.regressions_introduced == 0)
        .map(|c| c.fix_id.clone());

    let rejected_fix_ids: Vec<String> = ranked
        .iter()
        .filter(|c| !c.passed || c.exit_code != 0 || c.regressions_introduced > 0)
        .map(|c| c.fix_id.clone())
        .collect();

    let summary = match &recommended_fix_id {
        Some(winner) => format!(
            "Fix {winner} passed regression example {} cleanly ({} of {} candidates passed).",
            example.example_id,
            ranked.len().saturating_sub(rejected_fix_ids.len()),
            ranked.len()
        ),
        None => format!(
            "No candidate fix passed regression example {} without regressions (0 of {}).",
            example.example_id,
            ranked.len()
        ),
    };

    Ok(FixComparisonReport {
        example: example.clone(),
        ranked_candidates: ranked,
        recommended_fix_id,
        rejected_fix_ids,
        summary,
    })
}

// ---------------------------------------------------------------------------
// OT-15.07 — Maintainer annotations for why a suggested fix is unsafe
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnsafeFixHazard {
    DataLoss,
    SecurityRegression,
    RaceCondition,
    BreakingApi,
    PartialFix,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnsafeFixAnnotation {
    pub annotation_id: String,
    pub finding_id: String,
    pub suggested_fix_id: String,
    pub hazard: UnsafeFixHazard,
    pub rationale: String,
    pub annotated_by: String,
    pub annotated_at: String,
    /// When true, automated apply/auto-fix flows must refuse this suggested fix.
    pub blocks_auto_apply: bool,
}

/// Record a maintainer annotation explaining why a suggested fix is unsafe (OT-15.07).
pub fn annotate_unsafe_fix(
    finding: &AnchoredFinding,
    suggested_fix_id: impl Into<String>,
    hazard: UnsafeFixHazard,
    rationale: impl Into<String>,
    annotated_by: impl Into<String>,
    annotated_at: impl Into<String>,
) -> Result<UnsafeFixAnnotation, String> {
    let suggested_fix_id = suggested_fix_id.into();
    let rationale = rationale.into();
    let annotated_by = annotated_by.into();
    let annotated_at = annotated_at.into();

    if suggested_fix_id.trim().is_empty() {
        return Err("suggested_fix_id must not be empty".to_string());
    }
    if rationale.trim().is_empty() {
        return Err("unsafe-fix rationale must explain why the fix is unsafe".to_string());
    }
    if annotated_by.trim().is_empty() {
        return Err("annotated_by maintainer identity is required".to_string());
    }

    let payload = format!(
        "unsafe-fix:v1|{}|{}|{}|{}",
        finding.id,
        suggested_fix_id.trim(),
        annotated_by.trim(),
        rationale.trim()
    );
    let annotation_id = format!("ufa-{}", &sha256_hex(payload.as_bytes())[..12]);

    Ok(UnsafeFixAnnotation {
        annotation_id,
        finding_id: finding.id.clone(),
        suggested_fix_id: suggested_fix_id.trim().to_string(),
        hazard,
        rationale: rationale.trim().to_string(),
        annotated_by: annotated_by.trim().to_string(),
        annotated_at,
        blocks_auto_apply: true,
    })
}

// ---------------------------------------------------------------------------
// OT-15.08 — Attach a minimal regression test to a finding
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MinimalRegressionTest {
    pub test_id: String,
    pub finding_id: String,
    pub name: String,
    pub file_path: String,
    pub command: String,
    pub snippet: String,
    pub fails_on_revision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passes_on_revision: Option<String>,
    pub digest: String,
    pub attached_by: String,
    pub attached_at: String,
}

/// Validate and attach a minimal regression test to a finding (OT-15.08).
#[allow(clippy::too_many_arguments)]
pub fn attach_minimal_regression_test(
    finding: &AnchoredFinding,
    name: impl Into<String>,
    file_path: impl AsRef<str>,
    command: impl Into<String>,
    snippet: impl Into<String>,
    passes_on_revision: Option<String>,
    attached_by: impl Into<String>,
    attached_at: impl Into<String>,
) -> Result<MinimalRegressionTest, String> {
    let name = name.into();
    let norm_path = normalize_finding_path(file_path.as_ref()).to_string();
    let command = command.into();
    let snippet = snippet.into();
    let attached_by = attached_by.into();
    let attached_at = attached_at.into();

    if name.trim().is_empty() {
        return Err("regression test name is required".to_string());
    }
    if norm_path.is_empty() || command.trim().is_empty() {
        return Err("regression test requires both file_path and runnable command".to_string());
    }
    if snippet.trim().is_empty() {
        return Err("regression test snippet must not be empty".to_string());
    }

    let payload = format!(
        "reg-test:v1|{}|{}|{}|{}",
        finding.id,
        norm_path,
        command.trim(),
        snippet.trim()
    );
    let digest = sha256_hex(payload.as_bytes());
    let test_id = format!("rt-{}", &digest[..12]);

    Ok(MinimalRegressionTest {
        test_id,
        finding_id: finding.id.clone(),
        name: name.trim().to_string(),
        file_path: norm_path,
        command: command.trim().to_string(),
        snippet,
        fails_on_revision: finding.revision.clone(),
        passes_on_revision: passes_on_revision
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        digest,
        attached_by: attached_by.trim().to_string(),
        attached_at,
    })
}

// ---------------------------------------------------------------------------
// OT-15.09 — Link a verification failure to the exact attempted fix
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationAttemptVerdict {
    Passed,
    Failed,
    Unverified,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationAttempt {
    pub attempt_id: String,
    pub finding_id: String,
    /// Exact candidate/agent fix attempt identifier this verification ran on.
    pub attempted_fix_id: String,
    /// Exact commit SHA produced by the attempted fix.
    pub attempted_commit_sha: String,
    pub test_command: String,
    pub exit_code: i32,
    pub verdict: VerificationAttemptVerdict,
    pub failure_excerpt: String,
    pub output_digest: String,
    pub recorded_at: String,
}

/// Link a verification failure directly to the exact attempted fix and commit
/// SHA (OT-15.09).
#[allow(clippy::too_many_arguments)]
pub fn link_verification_failure(
    finding: &AnchoredFinding,
    attempted_fix_id: impl Into<String>,
    attempted_commit_sha: impl Into<String>,
    test_command: impl Into<String>,
    exit_code: i32,
    failure_output: &str,
    recorded_at: impl Into<String>,
) -> Result<VerificationAttempt, String> {
    let attempted_fix_id = attempted_fix_id.into();
    let attempted_commit_sha = attempted_commit_sha.into();
    let test_command = test_command.into();
    let recorded_at = recorded_at.into();

    if attempted_fix_id.trim().is_empty() || attempted_commit_sha.trim().is_empty() {
        return Err(
            "verification failure must link to both attempted_fix_id and attempted_commit_sha"
                .to_string(),
        );
    }
    if exit_code == 0 {
        return Err("link_verification_failure requires a non-zero exit code".to_string());
    }

    let output_digest = sha256_hex(failure_output.as_bytes());
    let attempt_payload = format!(
        "vfail:v1|{}|{}|{}|{}",
        finding.id,
        attempted_fix_id.trim(),
        attempted_commit_sha.trim(),
        output_digest
    );
    let attempt_id = format!("va-{}", &sha256_hex(attempt_payload.as_bytes())[..12]);
    let failure_excerpt: String = failure_output.trim().chars().take(400).collect();

    Ok(VerificationAttempt {
        attempt_id,
        finding_id: finding.id.clone(),
        attempted_fix_id: attempted_fix_id.trim().to_string(),
        attempted_commit_sha: attempted_commit_sha.trim().to_string(),
        test_command: test_command.trim().to_string(),
        exit_code,
        verdict: VerificationAttemptVerdict::Failed,
        failure_excerpt,
        output_digest,
        recorded_at,
    })
}

/// Return all failed verification attempts linked to a specific fix id.
pub fn failures_for_fix<'a>(
    attempts: &'a [VerificationAttempt],
    attempted_fix_id: &str,
) -> Vec<&'a VerificationAttempt> {
    attempts
        .iter()
        .filter(|a| {
            a.attempted_fix_id == attempted_fix_id
                && a.verdict == VerificationAttemptVerdict::Failed
        })
        .collect()
}

// ---------------------------------------------------------------------------
// OT-15.10 — Show before-and-after behavior when marking a finding verified
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BeforeAfterBehavior {
    pub before_revision: String,
    pub before_behavior: String,
    pub before_exit_code: i32,
    pub after_revision: String,
    pub after_behavior: String,
    pub after_exit_code: i32,
    pub verified_by: String,
    pub verified_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifiedFindingOutcome {
    pub finding: AnchoredFinding,
    pub before_after: BeforeAfterBehavior,
}

/// Mark a finding verified only when concrete, divergent before-and-after
/// behavior is provided (OT-15.10), preserving its `revision` and `side` while
/// advancing `decision` to [`HumanDecision::Resolved`].
pub fn mark_finding_verified_with_behavior(
    finding: &AnchoredFinding,
    before_after: BeforeAfterBehavior,
) -> Result<VerifiedFindingOutcome, String> {
    if before_after.before_behavior.trim().is_empty()
        || before_after.after_behavior.trim().is_empty()
    {
        return Err(
            "marking a finding verified requires both before and after behavior descriptions"
                .to_string(),
        );
    }
    if before_after.before_behavior.trim() == before_after.after_behavior.trim() {
        return Err("before and after behaviors must show an observable change".to_string());
    }
    if before_after.before_exit_code == 0 {
        return Err(
            "before behavior must demonstrate the failing state (non-zero exit code)".to_string(),
        );
    }
    if before_after.after_exit_code != 0 {
        return Err("after behavior must exit 0 to mark the finding verified".to_string());
    }

    let mut updated = finding.clone();
    updated.decision = HumanDecision::Resolved;

    Ok(VerifiedFindingOutcome {
        finding: updated,
        before_after,
    })
}

// ---------------------------------------------------------------------------
// OT-15.23 — Include rejected alternative explanations in the evidence bundle
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RejectedAlternative {
    pub alternative_id: String,
    pub hypothesis: String,
    pub rejection_reason: String,
    pub disproving_evidence: String,
    pub evaluated_by: String,
    pub evaluated_at: String,
}

impl RejectedAlternative {
    pub fn new(
        hypothesis: impl Into<String>,
        rejection_reason: impl Into<String>,
        disproving_evidence: impl Into<String>,
        evaluated_by: impl Into<String>,
        evaluated_at: impl Into<String>,
    ) -> Result<Self, String> {
        let hypothesis = hypothesis.into();
        let rejection_reason = rejection_reason.into();
        let disproving_evidence = disproving_evidence.into();
        let evaluated_by = evaluated_by.into();
        let evaluated_at = evaluated_at.into();

        if hypothesis.trim().is_empty() || rejection_reason.trim().is_empty() {
            return Err(
                "rejected alternative explanation requires hypothesis and rejection_reason"
                    .to_string(),
            );
        }
        let payload = format!(
            "rej-alt:v1|{}|{}|{}",
            hypothesis.trim(),
            rejection_reason.trim(),
            disproving_evidence.trim()
        );
        let alternative_id = format!("alt-{}", &sha256_hex(payload.as_bytes())[..12]);
        Ok(Self {
            alternative_id,
            hypothesis: hypothesis.trim().to_string(),
            rejection_reason: rejection_reason.trim().to_string(),
            disproving_evidence: disproving_evidence.trim().to_string(),
            evaluated_by: evaluated_by.trim().to_string(),
            evaluated_at,
        })
    }
}

/// Complete, serializable evidence bundle for a finding including rejected
/// alternative explanations, regression tests, unsafe-fix annotations,
/// verification attempts, and before/after behavior (OT-15.23).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindingEvidenceBundle {
    pub finding: AnchoredFinding,
    pub primary_evidence: Vec<String>,
    pub rejected_alternatives: Vec<RejectedAlternative>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub regression_tests: Vec<MinimalRegressionTest>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unsafe_fix_annotations: Vec<UnsafeFixAnnotation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub verification_attempts: Vec<VerificationAttempt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_after: Option<BeforeAfterBehavior>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix_comparison: Option<FixComparisonReport>,
}

/// Assemble a [`FindingEvidenceBundle`] retaining the finding's exact
/// `revision`, `side`, and `decision` alongside rejected alternatives (OT-15.23).
#[allow(clippy::too_many_arguments)]
pub fn build_evidence_bundle(
    finding: &AnchoredFinding,
    primary_evidence: Vec<String>,
    rejected_alternatives: Vec<RejectedAlternative>,
    regression_tests: Vec<MinimalRegressionTest>,
    unsafe_fix_annotations: Vec<UnsafeFixAnnotation>,
    verification_attempts: Vec<VerificationAttempt>,
    before_after: Option<BeforeAfterBehavior>,
    fix_comparison: Option<FixComparisonReport>,
) -> FindingEvidenceBundle {
    FindingEvidenceBundle {
        finding: finding.clone(),
        primary_evidence,
        rejected_alternatives,
        regression_tests,
        unsafe_fix_annotations,
        verification_attempts,
        before_after,
        fix_comparison,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clustering::DiffSide;

    fn opposite_side_pair() -> (AnchoredFinding, AnchoredFinding) {
        let old_f = AnchoredFinding {
            id: "f-old".to_string(),
            path: "src/payments/retry.rs".to_string(),
            line: 88,
            line_end: Some(88),
            revision: "rev-old-100".to_string(),
            side: DiffSide::Old,
            decision: HumanDecision::WontFix,
            severity: "high".to_string(),
            lens: "correctness".to_string(),
            reviewer: "claude".to_string(),
            reported_at: "2026-12-20T11:00:00Z".to_string(),
            report_seq: 1,
            trigger_condition: "double charge on retry timeout".to_string(),
            title: "Old side retry loop".to_string(),
            body: "Old retry loop lacks idempotency key".to_string(),
            source_claim_id: None,
            recovery_reason: None,
            split_from_group_id: None,
        };
        let new_f = AnchoredFinding {
            id: "f-new".to_string(),
            path: "src/payments/retry.rs".to_string(),
            line: 88,
            line_end: Some(88),
            revision: "rev-new-200".to_string(),
            side: DiffSide::New,
            decision: HumanDecision::Accepted,
            severity: "critical".to_string(),
            lens: "security".to_string(),
            reviewer: "codex".to_string(),
            reported_at: "2026-12-20T11:01:00Z".to_string(),
            report_seq: 2,
            trigger_condition: "idempotency key reused across tenants".to_string(),
            title: "New side key collision".to_string(),
            body: "New retry loop omits tenant id from key".to_string(),
            source_claim_id: None,
            recovery_reason: None,
            split_from_group_id: None,
        };
        (old_f, new_f)
    }

    fn roundtrip<T: Serialize + for<'de> Deserialize<'de>>(value: &T) -> T {
        let json = serde_json::to_string(value).expect("serialize");
        serde_json::from_str(&json).expect("deserialize")
    }

    #[test]
    fn ot_15_04_compare_competing_fixes_and_preserve_opposite_side_findings() {
        let (old_f, new_f) = opposite_side_pair();
        let ex = RegressionExample::new(
            "ex-1",
            &new_f.id,
            "cargo test tenant_idempotency_isolation",
            "tenant_a + tenant_b same request_id",
            "separate charge entries per tenant",
        );
        let fix_a = CandidateFixResult::new(
            "fix-a",
            "Include tenant_id in idempotency key",
            "claude",
            "rev-fix-a",
            "ex-1",
            true,
            0,
            "separate charge entries per tenant",
            120,
            6,
            0,
        );
        let fix_b = CandidateFixResult::new(
            "fix-b",
            "Disable retry deduplication",
            "codex",
            "rev-fix-b",
            "ex-1",
            false,
            101,
            "duplicate charge emitted on retry",
            95,
            3,
            1,
        );

        let report = compare_competing_fixes(&ex, &[fix_b, fix_a]).expect("comparison");
        let refreshed = roundtrip(&(old_f, new_f, report));
        assert_eq!(refreshed.2.recommended_fix_id.as_deref(), Some("fix-a"));
        assert_eq!(refreshed.2.rejected_fix_ids, vec!["fix-b"]);
        assert_eq!(refreshed.0.revision, "rev-old-100");
        assert_eq!(refreshed.0.side, DiffSide::Old);
        assert_eq!(refreshed.0.decision, HumanDecision::WontFix);
        assert_eq!(refreshed.1.revision, "rev-new-200");
        assert_eq!(refreshed.1.side, DiffSide::New);
        assert_eq!(refreshed.1.decision, HumanDecision::Accepted);
    }

    #[test]
    fn ot_15_07_08_09_10_23_full_evidence_lifecycle_across_refresh() {
        let (old_f, new_f) = opposite_side_pair();

        // OT-15.07: Annotate why suggested fix is unsafe.
        let unsafe_ann = annotate_unsafe_fix(
            &new_f,
            "fix-b",
            UnsafeFixHazard::DataLoss,
            "Disabling deduplication allows duplicate billing charges on network retry.",
            "lead-maintainer",
            "2026-12-20T11:10:00Z",
        )
        .expect("unsafe annotation");
        assert!(unsafe_ann.blocks_auto_apply);

        // OT-15.08: Attach minimal regression test.
        let reg_test = attach_minimal_regression_test(
            &new_f,
            "tenant_idempotency_isolation",
            "tests/payments_retry.rs",
            "cargo test tenant_idempotency_isolation",
            "#[test] fn tenant_idempotency_isolation() { assert_ne!(key(\"a\", 1), key(\"b\", 1)); }",
            Some("rev-fix-a".to_string()),
            "lead-maintainer",
            "2026-12-20T11:12:00Z",
        )
        .expect("regression test");
        assert_eq!(reg_test.fails_on_revision, "rev-new-200");

        // OT-15.09: Link verification failure to exact attempted fix.
        let vfail = link_verification_failure(
            &new_f,
            "fix-b",
            "sha-fix-b-999",
            "cargo test tenant_idempotency_isolation",
            101,
            "assertion failed: duplicate charge emitted",
            "2026-12-20T11:15:00Z",
        )
        .expect("verification failure");
        assert_eq!(vfail.attempted_fix_id, "fix-b");
        assert_eq!(vfail.attempted_commit_sha, "sha-fix-b-999");

        // OT-15.10: Before-and-after verification behavior.
        let before_after = BeforeAfterBehavior {
            before_revision: "rev-new-200".to_string(),
            before_behavior: "Tenant B request reused Tenant A cached charge (exit 101)"
                .to_string(),
            before_exit_code: 101,
            after_revision: "rev-fix-a".to_string(),
            after_behavior: "Tenant A and Tenant B receive isolated charge receipts (exit 0)"
                .to_string(),
            after_exit_code: 0,
            verified_by: "lead-maintainer".to_string(),
            verified_at: "2026-12-20T11:20:00Z".to_string(),
        };
        let verified =
            mark_finding_verified_with_behavior(&new_f, before_after.clone()).expect("verified");
        assert_eq!(verified.finding.decision, HumanDecision::Resolved);

        // OT-15.23: Include rejected alternative explanation in evidence bundle.
        let rejected_alt = RejectedAlternative::new(
            "Clock skew caused colliding timestamps",
            "Timestamps are unused in the key hash; only request_id was hashed.",
            "key_hash(\"req-1\") produced identical digest with mocked clock +1h",
            "claude",
            "2026-12-20T11:08:00Z",
        )
        .expect("rejected alternative");

        let bundle = build_evidence_bundle(
            &verified.finding,
            vec!["cargo test tenant_idempotency_isolation failed on rev-new-200".to_string()],
            vec![rejected_alt],
            vec![reg_test],
            vec![unsafe_ann],
            vec![vfail],
            Some(before_after),
            None,
        );

        let refreshed = roundtrip(&(old_f, bundle));
        assert_eq!(refreshed.0.revision, "rev-old-100");
        assert_eq!(refreshed.0.side, DiffSide::Old);
        assert_eq!(refreshed.0.decision, HumanDecision::WontFix);

        let b = &refreshed.1;
        assert_eq!(b.finding.revision, "rev-new-200");
        assert_eq!(b.finding.side, DiffSide::New);
        assert_eq!(b.finding.decision, HumanDecision::Resolved);
        assert_eq!(b.rejected_alternatives.len(), 1);
        assert_eq!(b.regression_tests.len(), 1);
        assert_eq!(b.unsafe_fix_annotations.len(), 1);
        assert_eq!(failures_for_fix(&b.verification_attempts, "fix-b").len(), 1);
        assert!(b.before_after.is_some());
    }
}
