use super::*;
use crate::verification::INCOMPLETE_PREFIX;

/// A review whose reviewer rows have `statuses` (each with one finding when
/// `findings`), plus a summarizer row, and a scope plan with `resumes`
/// restart notes (`None` ⇒ no plan).
fn review(status: &str, statuses: &[&str], findings: bool, resumes: Option<usize>) -> Review {
    let mut agents: Vec<serde_json::Value> = statuses
        .iter()
        .map(|s| {
            let note = if *s == "error" {
                "timed out with no result"
            } else {
                ""
            };
            let stored = if findings {
                serde_json::json!([{"severity": "bug", "body": "auth.rs:2 bypass"}])
            } else {
                serde_json::json!([])
            };
            serde_json::json!({"name": format!("lens-{s}"), "provider": "claude", "model": "",
                "status": s, "note": note, "comment_count": 0, "findings": stored})
        })
        .collect();
    agents.push(
        serde_json::json!({"name": "Summarizer", "provider": "claude", "model": "",
        "status": "running", "note": "", "comment_count": 0}),
    );
    let mut r: Review = serde_json::from_value(serde_json::json!({
        "id": "rv", "repo_id": "repo", "pr_number": 0, "status": status,
        "agents": agents, "comments": [], "created_at": "2026-11-12T00:00:00Z"
    }))
    .expect("review");
    r.scope_plan = resumes.map(|n| {
        let mut p = crate::scope::documentation_plan("--- a/docs/a.md\n+++ b/docs/a.md\n+x", "h")
            .expect("plan");
        p.verification_notes = (0..n).map(|i| format!("{RESUME_NOTE} ({i})")).collect();
        p
    });
    r
}

#[test]
fn a_restart_resumes_only_a_review_whose_reviewers_all_finished() {
    let r = review("running", &["done", "skipped"], true, Some(0));
    assert_eq!(on_restart(&r), RestartAction::ResumeSummarizer);
    // A reviewer still running, failed, or partial: re-run from scratch.
    for s in ["running", "pending", "error"] {
        let r = review("running", &["done", s], true, Some(0));
        assert_eq!(on_restart(&r), RestartAction::Fail(INTERRUPTED), "{s}");
    }
    let mut partial = review("running", &["done"], true, Some(0));
    partial.agents[0].note = "partial — 1 lens missing".into();
    assert_eq!(on_restart(&partial), RestartAction::Fail(INTERRUPTED));
    // Still on the scope step (one row): nothing to resume.
    let mut scoping = review("running", &[], true, Some(0));
    scoping.agents.truncate(1);
    assert_eq!(on_restart(&scoping), RestartAction::Fail(INTERRUPTED));
    // Reviewers finished with nothing stored: nothing to summarize.
    let empty = review("running", &["done"], false, Some(0));
    assert_eq!(on_restart(&empty), RestartAction::Fail(INTERRUPTED));
}

#[test]
fn a_crash_loop_stops_after_two_resumes() {
    let r = review("running", &["done"], true, Some(MAX_RESTART_RESUMES - 1));
    assert_eq!(on_restart(&r), RestartAction::ResumeSummarizer);
    let r = review("running", &["done"], true, Some(MAX_RESTART_RESUMES));
    assert_eq!(on_restart(&r), RestartAction::Fail(RESUMES_EXHAUSTED));
    // No plan to count in: never resumed (it could loop for ever).
    let r = review("running", &["done"], true, None);
    assert_eq!(on_restart(&r), RestartAction::Fail(RESUMES_EXHAUSTED));
    assert!(RESUMES_EXHAUSTED.contains(&MAX_RESTART_RESUMES.to_string()));
}

#[test]
fn a_step_retry_reruns_only_the_summarizer_when_only_it_failed() {
    let verifier = format!("invalid: {INCOMPLETE_PREFIX}the final verifier agent failed (timed out); 4 reviewer findings are stored unverified. Retry the summarizer to verify them.");
    let mut r = review("error", &["done", "done"], true, Some(0));
    for error in [
        verifier.as_str(),
        crate::engine::REVIEW_STALLED_MSG,
        INTERRUPTED_SUMMARIZING,
    ] {
        r.error = Some(error.into());
        assert_eq!(adoption(&r), Adoption::RerunSummarizer, "{error}");
    }
    // Not the summarizer's failure, or a crash loop: a new review.
    for error in [
        format!("invalid: {INCOMPLETE_PREFIX}the reviewed change is not fully covered (partial diff (files omitted)); …"),
        RESUMES_EXHAUSTED.to_string(),
        INTERRUPTED.to_string(),
        "internal: database is locked".to_string(),
    ] {
        r.error = Some(error.clone());
        assert_eq!(adoption(&r), Adoption::Launch, "{error}");
    }
    // A failed reviewer: the summarizer alone cannot finish it.
    let mut failed = review("error", &["done", "error"], true, Some(0));
    failed.error = Some(verifier.clone());
    assert_eq!(adoption(&failed), Adoption::Launch);
    let mut cancelled = review("cancelled", &["done"], true, Some(0));
    cancelled.error = Some(verifier);
    assert_eq!(adoption(&cancelled), Adoption::Launch);
}

/// The adoption rule the step used before (now [`adoption`]).
#[test]
fn running_and_complete_reviews_are_adopted_as_they_are() {
    assert_eq!(
        adoption(&review("running", &["running"], false, None)),
        Adoption::Adopt
    );
    let mut done = review("done", &["done"], true, None);
    done.agents[1].status = "done".into();
    assert_eq!(adoption(&done), Adoption::Adopt);
    done.summary_fallback = Some(true);
    assert_eq!(adoption(&done), Adoption::Launch, "summary fell back");
    assert_eq!(
        adoption(&review("done", &["error"], true, None)),
        Adoption::Launch
    );
}

#[test]
fn rerun_block_names_why_the_summarizer_cannot_rerun() {
    assert!(rerun_block(&review("running", &["done"], true, None))
        .is_some_and(|w| w.contains("still running")));
    let mut lone = review("error", &[], true, None);
    lone.agents.truncate(1);
    assert!(rerun_block(&lone).is_some_and(|w| w.contains("no summarizer")));
    assert!(rerun_block(&review("error", &["done"], false, None))
        .is_some_and(|w| w.contains("re-run the review")));
    assert_eq!(rerun_block(&review("error", &["done"], true, None)), None);
}

#[test]
fn an_unfinished_reviewer_is_named_with_why_it_failed() {
    let r = review("error", &["done", "error"], true, None);
    let rows = with_failure_reasons(&r.agents[..2]);
    assert_eq!(rows[0].name, "lens-done");
    assert_eq!(rows[1].name, "lens-error (timed out with no result)");
    let missing = crate::verification::missing_lenses(&rows);
    assert_eq!(missing, vec!["lens-error (timed out with no result)"]);
}

#[tokio::test]
async fn restart_cleanup_preserves_worktrees_when_the_active_list_is_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let pool = otto_state::db::open(&dir.path().join("state.sqlite"))
        .await
        .unwrap();
    let reviews = otto_state::ReviewsRepo::new(pool.clone());
    let row = reviews.create_review(&"repo".to_owned(), 1).await.unwrap();
    let worktree = dir.path().join(format!("otto-review-wt-{}-r1", row.id));
    std::fs::create_dir(&worktree).unwrap();
    let marker = worktree.join("progress");
    std::fs::write(&marker, "keep").unwrap();
    pool.close().await;
    assert!(reviews.list_running().await.is_err());
    sweep_after_restart_in(&reviews, dir.path(), Vec::new()).await;
    assert_eq!(std::fs::read_to_string(marker).unwrap(), "keep");
}

#[tokio::test]
async fn boot_settles_running_reviews_and_returns_the_ones_to_resume() {
    let dir = tempfile::tempdir().unwrap();
    let pool = otto_state::db::open(&dir.path().join("state.sqlite"))
        .await
        .unwrap();
    let reviews = otto_state::ReviewsRepo::new(pool);
    let repo: Id = "repo".into();
    let make = |template: Review| {
        let reviews = reviews.clone();
        let repo = repo.clone();
        async move {
            let row = reviews.create_review(&repo, 0).await.unwrap();
            reviews.set_agents(&row.id, &template.agents).await.unwrap();
            if let Some(plan) = &template.scope_plan {
                reviews.set_scope_plan(&row.id, plan).await.unwrap();
            }
            row.id
        }
    };
    let resumable = make(review("running", &["done"], true, Some(0))).await;
    let unfinished = make(review("running", &["running"], true, Some(0))).await;
    let looping = make(review("running", &["done"], true, Some(2))).await;
    let resume = settle_after_restart(&reviews, &Default::default())
        .await
        .unwrap();
    assert_eq!(resume.summarizer_resume, vec![resumable.clone()]);
    assert!(resume.resume_held.is_empty());
    let after = |id: Id| {
        let reviews = reviews.clone();
        async move { reviews.get_review(&id).await.unwrap() }
    };
    let r = after(resumable).await;
    assert_eq!(
        r.status,
        ReviewStatus::Error,
        "settled so the rerun can claim it"
    );
    assert_eq!(r.error.as_deref(), Some(INTERRUPTED_SUMMARIZING));
    assert_eq!(restart_resumes(r.scope_plan.as_ref().unwrap()), 1);
    assert_eq!(adoption(&r), Adoption::RerunSummarizer);
    let u = after(unfinished).await;
    assert_eq!(u.error.as_deref(), Some(INTERRUPTED));
    assert_eq!(u.agents[0].status, "error", "orphaned live row settled");
    assert_eq!(
        after(looping).await.error.as_deref(),
        Some(RESUMES_EXHAUSTED)
    );
    assert_eq!(
        settle_after_restart(&reviews, &Default::default())
            .await
            .unwrap(),
        Settled::default()
    );
}

#[tokio::test]
async fn a_review_whose_agents_survived_in_their_holders_keeps_running() {
    let dir = tempfile::tempdir().unwrap();
    let pool = otto_state::db::open(&dir.path().join("state.sqlite"))
        .await
        .unwrap();
    let reviews = otto_state::ReviewsRepo::new(pool);
    let make = |template: Review| {
        let reviews = reviews.clone();
        async move {
            let row = reviews.create_review(&"repo".into(), 0).await.unwrap();
            reviews.set_agents(&row.id, &template.agents).await.unwrap();
            if let Some(plan) = &template.scope_plan {
                reviews.set_scope_plan(&row.id, plan).await.unwrap();
            }
            row.id
        }
    };
    let held = make(review("running", &["done", "running"], true, Some(0))).await;
    let exhausted = make(review("running", &["running"], true, Some(2))).await;
    let held_summarizing = make(review("running", &["done"], true, Some(0))).await;
    let unheld = make(review("running", &["running"], true, Some(0))).await;
    let holders: std::collections::HashSet<Id> =
        [held.clone(), exhausted.clone(), held_summarizing.clone()].into();
    let s = settle_after_restart(&reviews, &holders).await.unwrap();
    assert_eq!(s.resume_held, vec![held.clone()]);
    assert_eq!(
        s.summarizer_resume,
        vec![held_summarizing.clone()],
        "the summarizer alone is left: today's path"
    );
    let get = |id: Id| {
        let reviews = reviews.clone();
        async move { reviews.get_review(&id).await.unwrap() }
    };
    let h = get(held).await;
    assert_eq!(
        h.status,
        ReviewStatus::Running,
        "not failed: its driver awaits the holders"
    );
    assert_eq!(h.agents[1].status, "running", "its live row is not settled");
    assert_eq!(
        restart_resumes(h.scope_plan.as_ref().unwrap()),
        1,
        "counts against the resume cap"
    );
    assert_eq!(
        get(exhausted).await.status,
        ReviewStatus::Error,
        "past the cap it fails as before"
    );
    assert_eq!(get(unheld).await.error.as_deref(), Some(INTERRUPTED));
}

#[tokio::test]
async fn a_review_whose_held_summarizer_survived_stays_in_resume_held() {
    let dir = tempfile::tempdir().unwrap();
    let pool = otto_state::db::open(&dir.path().join("state.sqlite"))
        .await
        .unwrap();
    let reviews = otto_state::ReviewsRepo::new(pool);
    let mut tmpl = review("running", &["done"], true, Some(0));
    tmpl.agents[0].thread = true;
    tmpl.agents[0].session_id = Some("t-rev-0".into());
    tmpl.agents[1].thread = true;
    tmpl.agents[1].session_id = Some("t-sum".into());
    let row = reviews.create_review(&"repo".into(), 0).await.unwrap();
    reviews.set_agents(&row.id, &tmpl.agents).await.unwrap();
    reviews
        .set_scope_plan(&row.id, tmpl.scope_plan.as_ref().unwrap())
        .await
        .unwrap();

    let holders: std::collections::HashSet<Id> = [row.id.clone()].into();
    let s = settle_after_restart(&reviews, &holders).await.unwrap();
    assert_eq!(
        s.resume_held,
        vec![row.id.clone()],
        "held summarizer stays in resume_held so boot does not kill it and re-run from scratch"
    );
    assert!(s.summarizer_resume.is_empty());
    let after = reviews.get_review(&row.id).await.unwrap();
    assert_eq!(after.status, ReviewStatus::Running);
    assert_eq!(after.agents[1].status, "running");
}

#[tokio::test]
async fn a_review_with_completed_reviewers_and_persisted_prompts_resumes_even_with_no_live_holders()
{
    let dir = tempfile::tempdir().unwrap();
    let pool = otto_state::db::open(&dir.path().join("state.sqlite"))
        .await
        .unwrap();
    let reviews = otto_state::ReviewsRepo::new(pool);
    // Reviewer 0 finished (its thread closed, so no holder socket); reviewer 1 was queued behind admission.
    let mut tmpl = review("running", &["done", "pending"], true, Some(0));
    tmpl.agents[0].thread = true;
    tmpl.agents[0].session_id = Some("t-rev-0".into());
    let row = reviews.create_review(&"repo".into(), 0).await.unwrap();
    reviews.set_agents(&row.id, &tmpl.agents).await.unwrap();
    reviews
        .set_scope_plan(&row.id, tmpl.scope_plan.as_ref().unwrap())
        .await
        .unwrap();
    reviews
        .set_agent_prompt(&row.id, 1, "Review lens 1")
        .await
        .unwrap();

    let s = settle_after_restart(&reviews, &Default::default())
        .await
        .unwrap();
    assert_eq!(
        s.resume_held,
        vec![row.id.clone()],
        "review with completed reviewers and persisted prompts for pending ones must not discard finished work"
    );
    let after = reviews.get_review(&row.id).await.unwrap();
    assert_eq!(after.status, ReviewStatus::Running);
    assert_eq!(after.agents[0].status, "done");
    assert_eq!(after.agents[1].status, "pending");
}

#[tokio::test]
async fn ensure_review_diff_restores_missing_temp_file_and_errors_when_absent() {
    let dir = tempfile::tempdir().unwrap();
    let pool = otto_state::db::open(&dir.path().join("state.sqlite"))
        .await
        .unwrap();
    let reviews = otto_state::ReviewsRepo::new(pool);

    // DATA-2: missing temp diff is restored from durable DB diff.
    let row = reviews.create_review(&"repo".into(), 0).await.unwrap();
    let diff_path = std::env::temp_dir().join(format!("otto-review-{}.diff", row.id));
    let _ = tokio::fs::remove_file(&diff_path).await;
    let body = "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n(diff omitted: review size cap reached)\n";
    reviews.set_diff(&row.id, body).await.unwrap();
    let restored = ensure_review_diff(&reviews, &row.id).await.unwrap();
    assert_eq!(restored, body);
    assert_eq!(tokio::fs::read_to_string(&diff_path).await.unwrap(), body);
    let _ = tokio::fs::remove_file(&diff_path).await;

    // BUG-11: partial diff produces the real partial-diff blocker (not SUMMARIZER_RETRY_BLOCKER)
    // so verification::incomplete_reason marks the resumed review incomplete.
    let blocker = resumed_resolve_blocker(Some(&restored));
    assert_eq!(blocker, Some("partial diff (files omitted)"));
    let settled = crate::verification::Settled {
        comments: vec![],
        notes: vec![],
        total: 0,
        accounted: 0,
        unverified: 0,
        incomplete: false,
    };
    let why = crate::verification::incomplete_reason(&settled, None, blocker, &[]);
    assert!(
        why.as_deref()
            .is_some_and(|m| m.contains("partial diff (files omitted)")),
        "resumed partial diff must be marked incomplete: {why:?}"
    );
    assert_eq!(
        resumed_resolve_blocker(Some("diff --git a/a.rs b/a.rs\n+ok\n")),
        Some(crate::verification::SUMMARIZER_RETRY_BLOCKER)
    );

    // DATA-2: when no durable diff exists either, surface Conflict error instead of zero-byte diff.
    let empty = reviews.create_review(&"repo".into(), 0).await.unwrap();
    let err = ensure_review_diff(&reviews, &empty.id).await.unwrap_err();
    assert!(
        err.to_string().contains("no stored diff"),
        "expected missing stored diff error, got: {err}"
    );
}
