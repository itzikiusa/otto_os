//! The eval-lab scoring pipeline — turns one iteration's produced code into a
//! multi-signal [`EvalScore`].
//!
//! Computes the iteration's diff / tests / lint / review / human signals,
//! derives the authoritative verification status + readiness score, and blends
//! the signals into a composite via the pure math in [`otto_core::eval_score`].
//! No agent is involved, so it runs in both `generate` mode (after validation)
//! and `score_only` mode (no agent at all).

use otto_automation::skill_scoring::collect_iteration_signals;
pub(crate) use otto_automation::skill_scoring::{cancellable, rescore_validation};
use otto_core::domain::{EvalIteration, EvalScore, GoldenTask, ScoreWeights, SkillEval};
use otto_core::Result;

use crate::state::ServerCtx;

// Keep the public scoring API available through the existing server module.
pub use otto_automation::skill_scoring::{
    apply_fixture_outcomes, breakdown_by_language_and_task, build_blinded_presentations,
    capture_minimal_failing_input, check_criteria_invalidation, classify_eval_failure,
    collect_required_fixture_checks, compare_eval_environments, compare_improvement_vs_token_cost,
    compute_repeated_score_ranges, detect_train_eval_duplicates, deterministic_check_failures,
    export_reproducible_recipe, rescore_with_human, run_required_fixture_checks,
    score_blinded_pairs, scoring_criteria_fingerprint, strip_candidate_identifiers,
    track_single_edit_behavior_changes, verify_benchmark_pin, verify_reused_fixture_setup,
    BenchmarkPin, BenchmarkPinVerification, BlindedJudgmentInput, BlindedPairReport,
    BlindedPresentation, CandidateSlot, CriteriaInvalidationStatus, DeterministicCheckOutcome,
    DuplicateTaskMatch, DuplicateTaskReport, EnvironmentComparisonReport, EnvironmentDifference,
    EvalEnvironmentSnapshot, EvalTaskSample, FailureClassification, FixtureSetupSpec,
    InstructionEditAttribution, LanguageTaskBreakdown, LanguageTaskBucket, LanguageTaskSample,
    MinimalFailingInput, PairedExampleInput, PairedExampleReport, PinMismatch, RecipeExampleInput,
    RecipeExportRequest, RepeatedRunSample, ReproducibleEvalRecipe, RequiredFixtureCheck,
    RevisionCostSample, RevisionFixtureBinding, ScoreRangeSummary, ScoringCriteriaSnapshot,
    SharedFixtureVerification, SingleEditOutcome, TokenEfficiencyReport,
};

/// Serialize rating writes, retry admission and final score publication for one
/// evaluation. The lock is never held while agents run. Weak entries are pruned
/// so the registry retains only active publishers/waiters.
pub(crate) async fn update_guard(id: &str) -> tokio::sync::OwnedMutexGuard<()> {
    static LOCKS: otto_core::keyed_lock::KeyedLocks<String> =
        otto_core::keyed_lock::KeyedLocks::new();
    LOCKS.lock(id).await
}

#[cfg(test)]
type RetryCheckpoint = (
    tokio::sync::oneshot::Sender<()>,
    tokio::sync::oneshot::Receiver<()>,
);

#[cfg(test)]
pub(crate) fn retry_checkpoints(
) -> &'static std::sync::Mutex<std::collections::HashMap<String, RetryCheckpoint>> {
    static POINTS: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, RetryCheckpoint>>,
    > = std::sync::OnceLock::new();
    POINTS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// Publish a retried validator score under the same lock as human ratings. The
/// fresh iteration read and both iteration/headline writes form one update.
pub(crate) async fn publish_validation_retry(
    ctx: &ServerCtx,
    eval_id: &otto_core::Id,
    iter_id: &otto_core::Id,
    previous: Option<EvalScore>,
) -> Result<()> {
    let _guard = update_guard(eval_id).await;
    let updated = ctx.skill_evals_store.get_iteration(iter_id).await?;
    #[cfg(test)]
    {
        let cp = retry_checkpoints().lock().unwrap().remove(iter_id.as_str());
        if let Some((entered, release)) = cp {
            let _ = entered.send(());
            let _ = release.await;
        }
    }
    // The legacy iteration badge uses the same validator denominator as an
    // initial run. Incomplete validators contribute zero, never disappear.
    let mean = (!updated.agents.is_empty()).then(|| {
        updated
            .agents
            .iter()
            .map(|agent| {
                if agent.status == "done" {
                    agent.score
                } else {
                    0.0
                }
            })
            .sum::<f64>()
            / updated.agents.len() as f64
    });
    let scoring = rescore_validation(&updated, previous);
    ctx.skill_evals_store
        .publish_iter_scoring(
            eval_id,
            iter_id,
            &scoring,
            mean,
            "Validation retry complete",
        )
        .await?;
    ctx.skill_evals_store
        .set_iter_status(iter_id, "done", "validation retry complete")
        .await
}

/// Run the full scoring pipeline for one iteration and return its [`EvalScore`].
/// Publishes the score under the evaluation update lock using the latest rating.
/// Commands run outside the lock.
///
/// - `diff_base` is the git ref the diff is measured against: `None` ⇒ working tree
///   vs HEAD (uncommitted impl-agent changes / dirty target), `Some(ref)` ⇒
///   `ref..HEAD` (a committed branch target).
/// - `test_cmd` / `lint_cmd` are the resolved commands (golden → request → config).
#[allow(clippy::too_many_arguments)]
pub async fn score_iteration(
    ctx: &ServerCtx,
    eval: &SkillEval,
    iter: &EvalIteration,
    _golden: Option<&GoldenTask>,
    weights: &ScoreWeights,
    diff_base: Option<&str>,
    test_cmd: Option<&str>,
    lint_cmd: Option<&str>,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<EvalScore> {
    cancellable(
        cancel,
        score_iteration_inner(
            ctx, eval, iter, _golden, weights, diff_base, test_cmd, lint_cmd, cancel,
        ),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn score_iteration_inner(
    ctx: &ServerCtx,
    eval: &SkillEval,
    iter: &EvalIteration,
    _golden: Option<&GoldenTask>,
    weights: &ScoreWeights,
    diff_base: Option<&str>,
    test_cmd: Option<&str>,
    lint_cmd: Option<&str>,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<EvalScore> {
    let Some(worktree) = iter.worktree_path.clone() else {
        // Nothing on disk to score — return an empty score.
        return Ok(EvalScore {
            weights: weights.clone(),
            ..Default::default()
        });
    };

    let signals = collect_iteration_signals(
        eval, &worktree, _golden, diff_base, test_cmd, lint_cmd, cancel,
    )
    .await?;

    // Commands can take minutes. Re-read user edits only after they finish, and
    // serialize score publication with ratings and validation retries.
    let _guard = update_guard(&eval.id).await;
    let iter = ctx.skill_evals_store.get_iteration(&iter.id).await?;

    let score = signals.into_score(&iter, weights);

    ctx.skill_evals_store
        .publish_iter_scoring(
            &eval.id,
            &iter.id,
            &score,
            (eval.mode == "score_only").then_some(score.composite),
            "Scoring complete",
        )
        .await?;
    Ok(score)
}

#[cfg(test)]
mod tests {
    use super::*;
    use otto_automation::skill_scoring::review_signal;
    use otto_core::eval_score::human_score;
    use serde_json::json;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };

    async fn fixture() -> (tempfile::TempDir, ServerCtx, SkillEval, EvalIteration) {
        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::db::test_pool().await;
        sqlx::query("INSERT INTO users(id,username,password_hash,is_root,created_at) VALUES('editor','editor','unused',0,'2026-10-08T00:00:00Z')").execute(&pool).await.unwrap();
        let ctx = ServerCtx::for_tests(&pool, dir.path()).await;
        let ws = ctx
            .workspaces
            .create("fixture", dir.path().to_str().unwrap(), &"editor".into())
            .await
            .unwrap();
        let eval = ctx
            .skill_evals_store
            .create_eval(&ws.id, "skill", "task", "fixture", 1, &json!({}))
            .await
            .unwrap();
        let mut iter = ctx
            .skill_evals_store
            .add_iteration(&eval.id, 1, None, "skill", "body", "fixture", &[])
            .await
            .unwrap();
        iter.worktree_path = Some(dir.path().to_string_lossy().into_owned());
        (dir, ctx, eval, iter)
    }

    #[tokio::test]
    async fn cancelled_scoring_kills_command_and_never_starts_lint() {
        let (dir, ctx, eval, iter) = fixture().await;
        let cancel = Arc::new(AtomicBool::new(false));
        let child_cancel = cancel.clone();
        let task = tokio::spawn(async move {
            score_iteration(
                &ctx,
                &eval,
                &iter,
                None,
                &ScoreWeights::default(),
                None,
                Some("printf started > started; sleep 1; printf late > late"),
                Some("printf lint > lint"),
                &child_cancel,
            )
            .await
        });
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while !dir.path().join("started").exists() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        cancel.store(true, Ordering::SeqCst);
        assert!(task.await.unwrap().is_err());
        tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
        assert!(!dir.path().join("late").exists());
        assert!(!dir.path().join("lint").exists());
    }

    #[tokio::test]
    async fn validation_retry_keeps_the_latest_persisted_human_rating() {
        let (_dir, ctx, _eval, iter) = fixture().await;
        let previous = EvalScore {
            human: human_score(Some(5), "before retry", "editor"),
            ..Default::default()
        };
        ctx.skill_evals_store
            .set_iter_scoring(&iter.id, &previous)
            .await
            .unwrap();
        // The human rating is changed while the validators are still running.
        ctx.skill_evals_store
            .set_iter_human(&iter.id, 1, "latest rating", "editor")
            .await
            .unwrap();
        let fresh = ctx.skill_evals_store.get_iteration(&iter.id).await.unwrap();
        let score = rescore_validation(&fresh, Some(previous));
        ctx.skill_evals_store
            .set_iter_scoring(&iter.id, &score)
            .await
            .unwrap();
        let stored = ctx.skill_evals_store.get_iteration(&iter.id).await.unwrap();
        assert_eq!(stored.human_rating, Some(1));
        let score = stored.scoring.unwrap();
        assert_eq!(score.human.rating, Some(1));
        assert_eq!(score.human.note, "latest rating");
        assert_eq!(score.composite, 20.0);
    }

    #[tokio::test]
    async fn errored_or_failed_retry_replaces_previously_passed_review_evidence() {
        let (_dir, _ctx, _eval, mut iter) = fixture().await;
        let agent = |status: &str, findings: Vec<otto_core::domain::EvalFinding>| {
            otto_core::domain::EvalValidationState {
                validation: "fixture".into(),
                name: "fixture".into(),
                provider: "fixture".into(),
                model: String::new(),
                status: status.into(),
                note: String::new(),
                passed: findings.is_empty(),
                score: 100.0,
                session_id: None,
                findings,
            }
        };
        iter.agents = vec![agent("done", vec![])];
        let (sig, passed) = review_signal(&iter);
        assert_eq!(sig.score, 100.0);
        assert!(passed);
        for failed in [
            agent("error", vec![]),
            agent(
                "done",
                vec![otto_core::domain::EvalFinding {
                    severity: "fail".into(),
                    issue: "regression".into(),
                    suggestion: String::new(),
                    location: None,
                }],
            ),
        ] {
            iter.agents = vec![failed];
            let previous = EvalScore {
                composite: 100.0,
                proof_status: "passed".into(),
                ..Default::default()
            };
            let score = rescore_validation(&iter, Some(previous));
            assert!(score.review.score < 100.0);
            assert_eq!(score.proof_status, "failed");
        }
    }
}
