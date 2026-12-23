//! Restart recovery for docs runs (LJ-01): an interrupted run is PARKED with
//! its writers' drafts in place, and the person either resumes it — only the
//! writers that had not finished re-run, then the summarizer consolidates the
//! drafts already in the vault — or discards the drafts (a soft move into
//! `.trash/`, never a delete). Routed from [`super::routes`].

use super::*;

/// Vault-relative folder holding one docs run's writer drafts.
pub(super) fn drafts_rel_dir(run_id: &str) -> String {
    let run8: String = run_id.chars().take(8).collect();
    format!("_drafts/docs-run-{run8}")
}

/// The `error` text a restart leaves on a run. A multi-writer docs run names
/// where its drafts are so they stay findable even if resume is impossible.
pub(super) fn interrupted_message(run: &VaultDocsRun) -> String {
    if run.kind == "docs" && run.agents.len() > 1 {
        format!(
            "interrupted by a daemon restart — the writers' drafts are kept in {}/; \
             Resume continues from them",
            drafts_rel_dir(&run.id)
        )
    } else {
        "interrupted by a daemon restart".into()
    }
}

/// The writers whose work is already in the vault (`done`): a resumed run
/// skips them. A fresh run has none.
pub(super) fn finished_writers(run: &VaultDocsRun) -> HashSet<usize> {
    run.agents
        .iter()
        .filter(|a| a.state == "done")
        .map(|a| a.index)
        .collect()
}

/// Reset an interrupted docs run for a resume: finished writers keep their
/// `done` state and drafts (they are skipped), every other writer goes back to
/// `pending`, and the summarizer / review start over. Returns the writer
/// indexes that will re-run.
pub(super) fn prepare_resume(run: &mut VaultDocsRun) -> Result<Vec<usize>, String> {
    if run.kind != "docs" {
        return Err("only a docs run can be resumed".into());
    }
    if run.state != "interrupted" {
        return Err(format!(
            "only an interrupted run can be resumed (state: {})",
            run.state
        ));
    }
    if run.agents.is_empty() {
        return Err("the run has no writers to resume — start a new run".into());
    }
    let mut rerun = Vec::new();
    for a in &mut run.agents {
        if a.state != "done" {
            a.state = "pending".into();
            a.error = None;
            a.session_id = None;
            rerun.push(a.index);
        }
    }
    if run.agents.len() > 1 {
        run.summarizer.state = "pending".into();
        run.summarizer.error = None;
        run.summarizer.session_id = None;
    }
    if !run.review.reviewers.is_empty() {
        run.review.state = "pending".into();
        run.review.current_iteration = 0;
        run.review.outcome = None;
        run.review.rounds.clear();
        for reviewer in &mut run.review.reviewers {
            reviewer.state = "pending".into();
            reviewer.session_id = None;
            reviewer.findings.clear();
            reviewer.error = None;
        }
    }
    run.state = "running".into();
    run.error = None;
    run.finished_at = None;
    Ok(rerun)
}

/// Spend-budget admission for a docs run (LJ-03): every distinct author /
/// reviewer provider is checked against the workspace + provider caps, like
/// every other agent engine's start gate. Blocked → `Invalid` (400).
pub(super) async fn docs_budget_gate(
    ctx: &ServerCtx,
    ws_id: &str,
    providers: impl IntoIterator<Item = String>,
) -> ApiResult<()> {
    let mut seen = HashSet::new();
    for provider in providers {
        if !seen.insert(provider.clone()) {
            continue;
        }
        let verdict = crate::budget::check_budget(ctx, ws_id, &provider).await;
        if verdict.blocked {
            return Err(ApiError(Error::Invalid(format!(
                "Budget exceeded — docs run blocked: {}",
                verdict.reason.unwrap_or_else(|| "cap reached".to_string())
            ))));
        }
    }
    Ok(())
}

/// The providers a run will spend on: writers, summarizer, reviewers.
pub(super) fn run_providers(run: &VaultDocsRun) -> Vec<String> {
    run.agents
        .iter()
        .map(|a| a.provider.clone())
        .chain(std::iter::once(run.summarizer.provider.clone()))
        .chain(run.review.reviewers.iter().map(|r| r.provider.clone()))
        .collect()
}

/// Load a durable run and check the caller may edit its workspace.
async fn load_for_edit(
    ctx: &ServerCtx,
    user: &User,
    run_id: &str,
) -> ApiResult<(otto_state::VaultDocsRunsRepo, VaultDocsRun)> {
    let repo = otto_state::VaultDocsRunsRepo::new(ctx.pool.clone());
    let row = repo
        .get(run_id)
        .await
        .map_err(ApiError)?
        .ok_or_else(|| ApiError(Error::NotFound(format!("docs run {run_id}"))))?;
    let run = row_to_run_dto(&row)
        .ok_or_else(|| ApiError(Error::Internal(format!("unparseable run {run_id}"))))?;
    crate::auth::require_ws_role(
        ctx,
        user,
        &Id::from(run.ws_id.clone()),
        WorkspaceRole::Editor,
    )
    .await?;
    Ok((repo, run))
}

/// `POST /vault/docs-agents/runs/{run_id}/resume` — continue an interrupted
/// docs run: finished writers' drafts are reused, only the unfinished writers
/// re-run, then the summarizer (and the review loop, if configured). 409 when
/// the run is not an interrupted docs run, is already live again, or its vault
/// is gone (the drafts then stay where the run's error says).
pub(super) async fn resume_run(
    Path(run_id): Path<String>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<VaultDocsRun>> {
    let (repo, mut run) = load_for_edit(&ctx, &user, &run_id).await?;
    let vault = ctx
        .vault
        .get_scoped(&run.ws_id, run.vault_id)
        .await
        .map_err(|_| {
            ApiError(Error::Conflict(format!(
                "the run's vault is no longer available — its drafts stay in {}/",
                drafts_rel_dir(&run.id)
            )))
        })?;
    let ws = ctx
        .workspaces
        .get(&Id::from(run.ws_id.clone()))
        .await
        .map_err(ApiError)?;
    prepare_resume(&mut run).map_err(|e| ApiError(Error::Conflict(e)))?;
    docs_budget_gate(&ctx, &run.ws_id, run_providers(&run)).await?;
    let writers: Vec<WriterSpec> = run
        .agents
        .iter()
        .map(|a| WriterSpec {
            provider: a.provider.clone(),
            model: a.model.clone(),
        })
        .collect();
    let summarizer = WriterSpec {
        provider: run.summarizer.provider.clone(),
        model: run.summarizer.model.clone(),
    };
    {
        // Check-and-insert under one lock: two racing resumes start one run.
        let mut reg = lock_ok(&ctx.vault_docs_runs);
        if reg.contains_key(&run_id) {
            return Err(ApiError(Error::Conflict("run is already active".into())));
        }
        let persist_tx = {
            let reg = ctx.vault_docs_runs.clone();
            let snap_id = run_id.clone();
            spawn_persister(repo.clone(), move || {
                lock_ok(&reg).get(&snap_id).map(|e| e.run.clone())
            })
        };
        reg.insert(
            run_id.clone(),
            RunEntry {
                run: run.clone(),
                cancel: Arc::new(AtomicBool::new(false)),
                retries: Default::default(),
                persist_tx: Some(persist_tx),
            },
        );
    }
    if let Err(e) = repo.upsert(&run_row(&run)).await {
        warn!("vault_docs: persist resumed run {run_id}: {e}");
    }
    otto_core::supervise::spawn_boxed(run_docs(
        ctx.clone(),
        ws,
        user,
        vault,
        run_id,
        run.prompt.clone(),
        run.target_dir.clone(),
        writers,
        summarizer,
        run.skills.clone(),
    ));
    Ok(Json(run))
}

/// `POST /vault/docs-agents/runs/{run_id}/discard-drafts` — the person's
/// explicit "Discard" for a finished/interrupted run's drafts: soft-move
/// `_drafts/docs-run-<run8>/` into `.trash/` (recoverable, never deleted).
/// Finished writers lose their `done` mark, so a later resume re-runs them.
pub(super) async fn discard_drafts(
    Path(run_id): Path<String>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<VaultDocsRun>> {
    let (repo, mut run) = load_for_edit(&ctx, &user, &run_id).await?;
    if !is_terminal(&run.state) || lock_ok(&ctx.vault_docs_runs).contains_key(&run_id) {
        return Err(ApiError(Error::Conflict(
            "run is still active — cancel it first".into(),
        )));
    }
    let vault = ctx
        .vault
        .get_scoped(&run.ws_id, run.vault_id)
        .await
        .map_err(ApiError)?;
    if trash_orphan_drafts(&vault.root_path, &run.id) {
        let vault_id = vault.id;
        let scan_ctx = ctx.clone();
        otto_core::supervise::spawn_boxed(async move {
            let _ = scan_ctx.vault.scan(vault_id).await;
        });
    }
    forget_drafts(&mut run);
    repo.upsert(&run_row(&run)).await.map_err(ApiError)?;
    Ok(Json(run))
}

/// After a discard the drafts are gone from the vault: no writer counts as
/// finished any more and the error says where the drafts went.
pub(super) fn forget_drafts(run: &mut VaultDocsRun) {
    for a in &mut run.agents {
        a.drafts.clear();
        if a.state == "done" {
            a.state = "interrupted".into();
        }
    }
    if run.state == "interrupted" {
        run.error =
            Some("interrupted by a daemon restart — drafts discarded (moved to .trash/)".into());
    }
}
