//! The driver of a review whose agents survived a daemon restart in their
//! holders (runtime.md §7.8): it holds the review's cancel flag (so a
//! workflow's `review_run` stall check sees a live runner), lets
//! `otto_review::thread_resume` settle the reviewer rows, then summarizes.

use super::*;

pub(super) async fn workflow_retry_config(
    ctx: &ServerCtx,
    review_id: &Id,
) -> Result<Option<(ReviewConfig, String)>> {
    let workflows = otto_state::WorkflowsRepo::new(ctx.pool.clone());
    let Some((id, checkpoint)) = workflows.review_checkpoint_launch(review_id).await? else {
        return Ok(None);
    };
    let (mut cfg, context) =
        otto_review::engine::checkpoint_review_config(&checkpoint.input).map_err(Error::Invalid)?;
    let run = workflows.get_run(&id).await?;
    cfg.thread_meta = otto_review::thread_run::run_meta(&run, &checkpoint.node_id);
    crate::budget::runner::review_support(ctx, &id, &checkpoint.node_id, &cfg).await?;
    Ok(Some((cfg, context)))
}

pub(super) async fn load_resumed_review_config(
    ctx: &ServerCtx,
    review_id: &Id,
    repo_id: &Id,
    agents: &[otto_core::domain::ReviewAgentState],
) -> Result<(ReviewConfig, String)> {
    if let Some(frozen) = workflow_retry_config(ctx, review_id).await? {
        return Ok(frozen);
    }
    let mut cfg = load_review_config_for_repo(ctx, repo_id).await;
    otto_review::engine::apply_summarizer_row(&mut cfg, agents);
    Ok((cfg, String::new()))
}

/// `live`: the review's cancel flag, registered by boot before this task
/// runs, so a resumed workflow step sees a live review at once (CR1-028).
pub(crate) async fn resume_held_review(
    ctx: ServerCtx,
    review_id: Id,
    live: otto_core::cancel::CancelGuard,
) {
    let cancel = Arc::clone(live.flag());
    let review = match ctx.reviews_store.get_review(&review_id).await {
        Ok(r) => r,
        Err(e) => return tracing::warn!(review = %review_id, "held review resume: {e}"),
    };
    let repo = match ctx.git_store.get_repo(&review.repo_id).await {
        Ok(repo) => repo,
        // The repo is gone: the held agents stop and the review ends, so a
        // workflow step waiting for it fails now, not after its 5 hours.
        Err(e) => {
            for agent in &review.agents {
                end_review_agent(&ctx, agent).await;
            }
            remove_review_temp_files(&review_id).await;
            let error = Some(e.to_string());
            let _ = ctx
                .reviews_store
                .set_status(&review_id, ReviewStatus::Error, error.as_deref())
                .await;
            return;
        }
    };
    let run = ctx
        .reviews_store
        .get_run_context(&review_id)
        .await
        .ok()
        .flatten();
    let cwd = run.and_then(|r| r.cwd).unwrap_or_else(|| repo.path.clone());
    let result = async {
        let ws = ctx.workspaces.get(&repo.workspace_id).await?;
        let user = otto_review::restart::review_user(&otto_state::UsersRepo::new(ctx.pool.clone()))
            .await?;
        let (mut cfg, context) =
            load_resumed_review_config(&ctx, &review_id, &repo.id, &review.agents).await?;
        if cfg.thread_meta.is_null() {
            for sid in review
                .agents
                .iter()
                .filter(|a| a.thread)
                .filter_map(|a| a.session_id.as_deref())
            {
                if let Some(kept) = ctx
                    .agent_runtime
                    .get(&sid.into())
                    .await
                    .ok()
                    .and_then(|s| s.meta)
                    .and_then(|m| otto_review::thread_run::extract_workflow_meta(&m))
                {
                    cfg.thread_meta = kept;
                    break;
                }
            }
        }
        let Some(threads) = review_threads(&ctx, Some(&cfg)).await else {
            // Switched to the terminal runner meanwhile: the held agents stop.
            for agent in &review.agents {
                end_review_agent(&ctx, agent).await;
            }
            return Err(Error::Invalid(otto_review::restart::INTERRUPTED.into()));
        };
        let n_reviewers = review.agents.len().saturating_sub(1);
        let needs_diff = review
            .agents
            .iter()
            .take(n_reviewers)
            .any(|r| matches!(r.status.as_str(), "pending" | "running" | "waiting"));
        let diff_text = if needs_diff {
            Some(otto_review::restart::ensure_review_diff(&ctx.reviews_store, &review_id).await?)
        } else {
            otto_review::restart::ensure_review_diff(&ctx.reviews_store, &review_id)
                .await
                .ok()
        };
        let diff_len = diff_text.as_ref().map_or(0, String::len);
        let resume = otto_review::thread_resume::ResumeCtx {
            manager: Arc::clone(&ctx.manager),
            threads,
            reviews: ctx.reviews_store.clone(),
            ws: ws.clone(),
            user: user.clone(),
            cwd: cwd.clone(),
            review_id: review_id.to_string(),
            grace: review_agent_timeout(diff_len, cfg.timeout_secs),
            max_attempts: cfg.max_attempts,
            skills_dir: stage_all_review_skills(&ctx.context_library).await,
            cancel: Some(Arc::clone(&cancel)),
            agent_cancels: ctx.review_agent_cancels.clone(),
        };
        let keep = resume.threads.clone();
        let findings = otto_review::thread_resume::resume_reviewers(resume).await?;
        let blocker = otto_review::restart::resumed_resolve_blocker(diff_text.as_deref());
        let pr = review.pr_number;
        summarize_and_persist(
            &ctx, &review_id, &cwd, &ws, &user, &repo.id, pr, &cfg, None, &findings, &context,
            blocker,
        )
        .await?;
        // A finished review's threads are kept for the success period.
        if let Ok((_, rows)) = ctx.reviews_store.review_agents(&review_id).await {
            keep.finished(&rows).await;
        }
        Ok::<(), Error>(())
    }
    .await;
    remove_review_temp_files(&review_id).await;
    // The PR checkout the review ran in goes with it, as after a live review.
    let own = format!("otto-review-wt-{review_id}");
    if std::path::Path::new(&cwd)
        .file_name()
        .is_some_and(|n| *n == *own)
    {
        let branch = format!("otto-review-{review_id}");
        let wt = PrWorktree {
            path: cwd.clone(),
            branch,
            review_ref: None,
        };
        teardown_pr_worktree(&repo.path, wt).await;
    }
    if review_is_cancelled(&ctx, &review_id).await {
        return;
    }
    let (status, error) = match &result {
        Ok(()) => (ReviewStatus::Done, None),
        Err(e) => (ReviewStatus::Error, Some(e.to_string())),
    };
    let _ = transition(
        &ctx,
        &repo.workspace_id,
        &review_id,
        status,
        error.as_deref(),
    )
    .await;
    drop(live);
}
