//! Story analysis / rewrite / test-plan / plan-gen REST handlers: validate,
//! role-check, gate on the usage budget, persist the run row, then spawn the
//! matching [`crate::run`] runner in the background. Plus the per-agent
//! retry / stop controls and the test-case approval → skill-improvement hook.
//!
//! Mounted by the host (it needs the runners' [`ProductStudioHost`] hooks),
//! not by [`crate::router`].

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use otto_core::domain::WorkspaceRole;
use otto_core::{Error, Id};

use crate::host::{ProductRunHost, ProductStudioHost};
use crate::http::{ApiError, ApiResult, CurrentUser};

/// `GET /workspaces/{id}/product/lenses` — the curated analysis-lens catalog
/// the Analysis tab renders as configurable checks. Read-only: Viewer role.
pub async fn product_lenses(
    Path(ws_id): Path<Id>,
    State(ctx): State<Arc<dyn ProductStudioHost>>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<Vec<otto_core::api::ProductLens>>> {
    ctx.roles()
        .check(&user, &ws_id, WorkspaceRole::Viewer)
        .await?;
    Ok(Json(crate::analysis_lenses()))
}

/// `POST /workspaces/{id}/product/stories/{sid}/analyze` — create a
/// `ProductAnalysis` row and spawn the multi-agent fan-out in the background.
pub async fn analyze(
    Path((ws_id, sid)): Path<(Id, Id)>,
    State(ctx): State<Arc<dyn ProductStudioHost>>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<crate::types::AnalyzeReq>,
) -> ApiResult<Json<otto_state::ProductAnalysis>> {
    ctx.roles()
        .check(&user, &ws_id, WorkspaceRole::Editor)
        .await?;

    // Load story and verify it belongs to the requested workspace.
    let story = ctx.product_repo().get_story(&sid).await.map_err(ApiError)?;
    if story.workspace_id != ws_id {
        return Err(ApiError(Error::NotFound(
            "story not found in workspace".into(),
        )));
    }

    // Point-of-action budget gate (A2): check the workspace budget before
    // spawning any agent sessions. Mirrors the review start_review gate exactly.
    {
        let verdict = ctx
            .usage_budget(
                &ws_id, "", // provider resolved below; gate workspace-level cap here
            )
            .await;
        if verdict.blocked {
            return Err(ApiError(Error::Invalid(format!(
                "Budget exceeded — analysis blocked: {}",
                verdict.reason.unwrap_or_else(|| "cap reached".to_string())
            ))));
        }
    }

    // Bound the fan-out (S4-15): a malformed client or double-click must not
    // spawn dozens of concurrent PTY agents.
    validate_fanout(&req.agents).map_err(ApiError)?;
    // One analysis per story at a time (409) — the boot reaper finalizes rows
    // orphaned by a restart and [`spawn_supervised`] those of a crashed
    // runner, so `running` here means a live fan-out. The per-story lock is
    // held from this check through the row insert below (S4-306): two
    // requests a few ms apart (double-click, two tabs, an MCP retry) both saw
    // no running row and both fanned out.
    let start_lock = story_start_lock(&sid);
    let _starting = start_lock.lock().await;
    if ctx
        .product_repo()
        .list_analyses(&sid)
        .await
        .map_err(ApiError)?
        .iter()
        .any(|a| a.status == "running")
    {
        return Err(ApiError(Error::Conflict(
            "an analysis is already running for this story".into(),
        )));
    }

    // Resolve default provider (workspace → global → "claude"), mirroring the
    // `orchestrate` handler exactly.
    let ws = ctx.workspaces().get(&ws_id).await.map_err(ApiError)?;
    let global_default = otto_state::SettingsRepo::new(ctx.pool().clone())
        .get("default_provider")
        .await
        .ok()
        .flatten();
    let default_provider = otto_core::provider::resolve_provider(&[
        otto_core::provider::workspace_default(&ws.settings),
        otto_core::provider::global_default(global_default.as_ref()),
    ]);

    // Build the flat AgentSpec list: one entry per (lens × provider). Each lens
    // can be analyzed by multiple providers (claude/codex/agy), each as its own
    // real, openable session — exactly like a PR-review fan-out.
    let specs: Vec<crate::run::AgentSpec> = if !req.agents.is_empty() {
        req.agents
            .into_iter()
            .flat_map(|a| {
                let name = a.name.clone().unwrap_or_else(|| a.skill.clone());
                // An agent with no providers defaults to the default provider.
                let providers = if a.providers.is_empty() {
                    vec![default_provider.clone()]
                } else {
                    a.providers.clone()
                };
                let skill = a.skill.clone();
                let model = a.model.clone();
                providers
                    .into_iter()
                    .filter(|p| !p.trim().is_empty())
                    .map(move |provider| crate::run::AgentSpec {
                        provider,
                        model: model.clone(),
                        skill: skill.clone(),
                        name: name.clone(),
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    } else {
        // Default three-lens set, each on the resolved default provider.
        [
            ("po-story-overview", "PO Overview"),
            ("story-architecture-overview", "Architecture"),
            ("story-clarifying-questions", "Clarifying Questions"),
        ]
        .iter()
        .map(|(skill, name)| crate::run::AgentSpec {
            provider: default_provider.clone(),
            model: None,
            skill: skill.to_string(),
            name: name.to_string(),
        })
        .collect()
    };

    // Summarizer provider: request override → default provider.
    let summarizer_provider = req
        .summarizer_provider
        .clone()
        .filter(|p| !p.trim().is_empty())
        .unwrap_or_else(|| default_provider.clone());

    // Resolve cwd: req → story.cwd → temp dir, validated (S4-13).
    let cwd = resolve_agent_cwd(&ctx, &ws_id, req.cwd.clone(), story.cwd.clone()).await?;

    // Latest source version id for the analysis row.
    let source_version_id = ctx
        .product_repo()
        .latest_source_version(&sid)
        .await
        .map_err(ApiError)?
        .map(|v| v.id);

    // Persist the analysis row (status = "running").
    let analysis = ctx
        .product_repo()
        .create_analysis(otto_state::NewAnalysis {
            story_id: sid.clone(),
            source_version_id,
            status: "running".to_string(),
            created_by: user.id.clone(),
        })
        .await
        .map_err(ApiError)?;

    // Snapshot the exact attachment IDs, filenames, and hashes used by this
    // analysis run so OT-32.12 accurately distinguishes replaced vs added files
    // even after a file is replaced in-place or re-uploaded later.
    let att_repo = otto_state::ProductAttachmentRepo::new(ctx.pool().clone());
    if let Ok(atts) = att_repo.list_for_story(&sid).await {
        let snapshots: Vec<crate::delivery_intel::AttachmentSnapshot> = atts
            .into_iter()
            .map(|a| crate::delivery_intel::AttachmentSnapshot {
                id: a.id,
                filename: a.filename,
                sha256: a.sha256,
                size_bytes: a.size_bytes,
                updated_at: a.updated_at.to_rfc3339(),
                revision_label: None,
            })
            .collect();
        let meta = serde_json::json!({
            "analysis_id": analysis.id,
            "attachments": snapshots,
        });
        let _ = ctx
            .product_repo()
            .add_event(otto_state::NewEvent {
                story_id: sid.clone(),
                section: "analysis".into(),
                kind: "analysis_attachments_snapshot".into(),
                summary: format!("Snapshotted {} attachment(s) for analysis", snapshots.len()),
                actor_id: Some(user.id.clone()),
                meta_json: Some(meta.to_string()),
            })
            .await;
    }

    // Spawn the fan-out; errors are isolated inside run_analysis. Each lens
    // (and the summarizer) runs as a real session on behalf of the current
    // user, mirroring the PR-review mechanism.
    crate::run::spawn_scratch_sweep(ctx.pool().clone());
    let crash_ctx = ctx.clone();
    let crash_id = analysis.id.clone();
    spawn_supervised(
        crate::run::run_analysis(
            Arc::clone(&ctx) as Arc<dyn ProductRunHost>,
            ws.clone(),
            user.id.clone(),
            sid.clone(),
            analysis.id.clone(),
            specs,
            summarizer_provider,
            cwd,
            req.focus,
        ),
        async move {
            // Only a row the runner never finalized: it may have panicked
            // after writing its final status.
            let repo = crash_ctx.product_repo();
            if matches!(repo.get_analysis(&crash_id).await, Ok(a) if a.status == "running") {
                let _ = repo
                    .set_analysis_status(
                        &crash_id,
                        "error",
                        Some("the analysis runner crashed — check the daemon log"),
                        true,
                    )
                    .await;
            }
        },
    );

    Ok(Json(analysis))
}

/// Per-story lock serializing analyze's "none running" check with its row
/// insert (S4-306). Pruned once the check-and-insert finishes.
fn story_start_lock(story_id: &str) -> Arc<tokio::sync::Mutex<()>> {
    static LOCKS: otto_core::keyed_lock::KeyedLocks<String> =
        otto_core::keyed_lock::KeyedLocks::new();
    LOCKS.handle(story_id)
}

/// Spawn `run` and, if it panics (or is cancelled), run `on_crash` (S4-302).
/// The analysis row is only moved out of `running` by the runner itself, so a
/// panic inside it (a lens parser `unwrap`, a poisoned lock) used to leave the
/// story answering 409 "already running" until the daemon restarted.
pub(crate) fn spawn_supervised<F, G>(run: F, on_crash: G)
where
    F: std::future::Future<Output = ()> + Send + 'static,
    G: std::future::Future<Output = ()> + Send + 'static,
{
    let handle = tokio::spawn(run);
    tokio::spawn(async move {
        if let Err(e) = handle.await {
            tracing::error!("product: analysis runner died: {e}");
            on_crash.await;
        }
    });
}

/// Resolve an agent cwd: the request's (400 when invalid) → the story's (a
/// stale/invalid stored value falls back with a warning) → the temp dir. Every
/// accepted path passed [`crate::service::validate_agent_cwd`] (S4-13).
async fn resolve_agent_cwd(
    ctx: &dyn ProductStudioHost,
    ws_id: &Id,
    req_cwd: Option<String>,
    story_cwd: Option<String>,
) -> ApiResult<String> {
    let root = ctx.workspaces().get(ws_id).await.ok().map(|w| w.root_path);
    if let Some(c) = req_cwd.filter(|c| !c.trim().is_empty()) {
        return crate::service::validate_agent_cwd(&c, root.as_deref()).map_err(ApiError);
    }
    if let Some(c) = story_cwd.filter(|c| !c.trim().is_empty()) {
        match crate::service::validate_agent_cwd(&c, root.as_deref()) {
            Ok(c) => return Ok(c),
            Err(e) => tracing::warn!("product: stored story cwd rejected ({e}); using a temp dir"),
        }
    }
    Ok(std::env::temp_dir().to_string_lossy().to_string())
}

/// Most lens agents one analysis may request (sum of agents × providers).
pub const MAX_ANALYSIS_AGENTS: usize = 12;
/// Most providers one lens may fan out to.
pub const MAX_PROVIDERS_PER_AGENT: usize = 4;

/// Reject an over-wide analysis fan-out with 400 (S4-15).
pub fn validate_fanout(agents: &[crate::types::AnalyzeAgentReq]) -> Result<(), Error> {
    let mut total = 0usize;
    for a in agents {
        let n = a.providers.iter().filter(|p| !p.trim().is_empty()).count();
        if n > MAX_PROVIDERS_PER_AGENT {
            return Err(Error::Invalid(format!(
                "at most {MAX_PROVIDERS_PER_AGENT} providers per analysis agent"
            )));
        }
        total += n.max(1);
    }
    if total > MAX_ANALYSIS_AGENTS {
        return Err(Error::Invalid(format!(
            "at most {MAX_ANALYSIS_AGENTS} analysis agents (lenses × providers) per run"
        )));
    }
    Ok(())
}

/// `POST /workspaces/{id}/product/stories/{sid}/rewrite` — spawn the writer
/// agent as a background task and return 202 Accepted immediately.
pub async fn rewrite(
    Path((ws_id, sid)): Path<(Id, Id)>,
    State(ctx): State<Arc<dyn ProductStudioHost>>,
    CurrentUser(user): CurrentUser,
    body: Option<Json<crate::types::RewriteReq>>,
) -> ApiResult<StatusCode> {
    ctx.roles()
        .check(&user, &ws_id, WorkspaceRole::Editor)
        .await?;

    let req = body.map(|b| b.0).unwrap_or_default();

    // Load story and verify it belongs to this workspace.
    let story = ctx.product_repo().get_story(&sid).await.map_err(ApiError)?;
    if story.workspace_id != ws_id {
        return Err(ApiError(Error::NotFound(
            "story not found in workspace".into(),
        )));
    }

    // Point-of-action budget gate (A2): check workspace-level cap before spawning.
    {
        let verdict = ctx.usage_budget(&ws_id, "").await;
        if verdict.blocked {
            return Err(ApiError(Error::Invalid(format!(
                "Budget exceeded — rewrite blocked: {}",
                verdict.reason.unwrap_or_else(|| "cap reached".to_string())
            ))));
        }
    }

    // Resolve default provider (workspace → global → "claude"), mirroring analyze.
    let ws = ctx.workspaces().get(&ws_id).await.map_err(ApiError)?;
    let global_default = otto_state::SettingsRepo::new(ctx.pool().clone())
        .get("default_provider")
        .await
        .ok()
        .flatten();
    let default_provider = otto_core::provider::resolve_provider(&[
        otto_core::provider::workspace_default(&ws.settings),
        otto_core::provider::global_default(global_default.as_ref()),
    ]);
    let provider = req.provider.clone().unwrap_or(default_provider);

    // Resolve cwd: req → story.cwd → temp dir, validated (S4-13).
    let cwd = resolve_agent_cwd(&ctx, &ws_id, req.cwd.clone(), story.cwd.clone()).await?;

    // Spawn background task; errors are isolated inside run_rewrite.
    crate::run::spawn_scratch_sweep(ctx.pool().clone());
    tokio::spawn(crate::run::run_rewrite(
        Arc::clone(&ctx) as Arc<dyn ProductRunHost>,
        ws.clone(),
        user.id.clone(),
        sid,
        provider,
        req.model,
        cwd,
        req.focus,
    ));

    Ok(StatusCode::ACCEPTED)
}

/// `POST /workspaces/{id}/product/stories/{sid}/testcases/generate` — spawn
/// the test-case generation agent as a background task and return 202 Accepted.
pub async fn generate_tests(
    Path((ws_id, sid)): Path<(Id, Id)>,
    State(ctx): State<Arc<dyn ProductStudioHost>>,
    CurrentUser(user): CurrentUser,
    body: Option<Json<crate::types::GenerateTestsReq>>,
) -> ApiResult<StatusCode> {
    ctx.roles()
        .check(&user, &ws_id, WorkspaceRole::Editor)
        .await?;

    let req = body.map(|b| b.0).unwrap_or_default();

    // Load story and verify it belongs to this workspace.
    let story = ctx.product_repo().get_story(&sid).await.map_err(ApiError)?;
    if story.workspace_id != ws_id {
        return Err(ApiError(Error::NotFound(
            "story not found in workspace".into(),
        )));
    }

    // Point-of-action budget gate (A2): check workspace-level cap before spawning.
    {
        let verdict = ctx.usage_budget(&ws_id, "").await;
        if verdict.blocked {
            return Err(ApiError(Error::Invalid(format!(
                "Budget exceeded — test generation blocked: {}",
                verdict.reason.unwrap_or_else(|| "cap reached".to_string())
            ))));
        }
    }

    // Resolve default provider (workspace → global → "claude"), mirroring rewrite.
    let ws = ctx.workspaces().get(&ws_id).await.map_err(ApiError)?;
    let global_default = otto_state::SettingsRepo::new(ctx.pool().clone())
        .get("default_provider")
        .await
        .ok()
        .flatten();
    let default_provider = otto_core::provider::resolve_provider(&[
        otto_core::provider::workspace_default(&ws.settings),
        otto_core::provider::global_default(global_default.as_ref()),
    ]);
    let provider = req.provider.clone().unwrap_or(default_provider);

    // Resolve cwd: req → story.cwd → temp dir, validated (S4-13).
    let cwd = resolve_agent_cwd(&ctx, &ws_id, req.cwd.clone(), story.cwd.clone()).await?;

    // Spawn background task; errors are isolated inside run_generate_tests.
    crate::run::spawn_scratch_sweep(ctx.pool().clone());
    tokio::spawn(crate::run::run_generate_tests(
        Arc::clone(&ctx) as Arc<dyn ProductRunHost>,
        ws.clone(),
        user.id.clone(),
        sid,
        provider,
        req.model,
        cwd,
        req.focus,
    ));

    Ok(StatusCode::ACCEPTED)
}

/// `POST /workspaces/{id}/product/stories/{sid}/plan/generate` — spawn the
/// task-breakdown agent as a background task and return 202 Accepted. Mirrors
/// `rewrite`/`generate_tests`.
pub async fn generate_plan(
    Path((ws_id, sid)): Path<(Id, Id)>,
    State(ctx): State<Arc<dyn ProductStudioHost>>,
    CurrentUser(user): CurrentUser,
    body: Option<Json<crate::types::GeneratePlanReq>>,
) -> ApiResult<StatusCode> {
    ctx.roles()
        .check(&user, &ws_id, WorkspaceRole::Editor)
        .await?;

    let req = body.map(|b| b.0).unwrap_or_default();

    // Load story and verify it belongs to this workspace.
    let story = ctx.product_repo().get_story(&sid).await.map_err(ApiError)?;
    if story.workspace_id != ws_id {
        return Err(ApiError(Error::NotFound(
            "story not found in workspace".into(),
        )));
    }

    // Point-of-action budget gate (A2): check workspace-level cap before spawning.
    {
        let verdict = ctx.usage_budget(&ws_id, "").await;
        if verdict.blocked {
            return Err(ApiError(Error::Invalid(format!(
                "Budget exceeded — plan generation blocked: {}",
                verdict.reason.unwrap_or_else(|| "cap reached".to_string())
            ))));
        }
    }

    // Resolve default provider (workspace → global → "claude"), mirroring rewrite.
    let ws = ctx.workspaces().get(&ws_id).await.map_err(ApiError)?;
    let global_default = otto_state::SettingsRepo::new(ctx.pool().clone())
        .get("default_provider")
        .await
        .ok()
        .flatten();
    let default_provider = otto_core::provider::resolve_provider(&[
        otto_core::provider::workspace_default(&ws.settings),
        otto_core::provider::global_default(global_default.as_ref()),
    ]);

    // Resolve the planning provider list (multi-agent). Prefer `providers`
    // (non-empty); else the single back-compat `provider`; else the default.
    // Blanks are dropped, and an empty result falls back to the default provider.
    let providers: Vec<String> = {
        let mut list: Vec<String> = req
            .providers
            .iter()
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
            .collect();
        if list.is_empty() {
            list = vec![req
                .provider
                .clone()
                .map(|p| p.trim().to_string())
                .filter(|p| !p.is_empty())
                .unwrap_or_else(|| default_provider.clone())];
        }
        list
    };

    // Summarizer provider: request override → default provider.
    let summarizer_provider = req
        .summarizer_provider
        .clone()
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| default_provider.clone());

    // Interactivity: `None` ⇒ non-interactive (the default). `Some(true)` only
    // when the UI explicitly turned the autonomy toggle OFF.
    let interactive = req.interactive.unwrap_or(false);

    // Resolve cwd: req → story.cwd → temp dir, validated (S4-13).
    let cwd = resolve_agent_cwd(&ctx, &ws_id, req.cwd.clone(), story.cwd.clone()).await?;

    // Spawn background task; errors are isolated inside run_generate_plan.
    crate::run::spawn_scratch_sweep(ctx.pool().clone());
    tokio::spawn(crate::run::run_generate_plan(
        Arc::clone(&ctx) as Arc<dyn ProductRunHost>,
        ws.clone(),
        user.id.clone(),
        sid,
        providers,
        summarizer_provider,
        interactive,
        req.model,
        cwd,
        req.focus,
    ));

    Ok(StatusCode::ACCEPTED)
}

/// `POST /workspaces/{id}/product/stories/{sid}/plan` — persist PO checkbox
/// toggles by overwriting the latest `kind="plan"` version's body in place (no
/// new version, so we never spam the version history). Returns 204 No Content.
pub async fn save_plan(
    Path((ws_id, sid)): Path<(Id, Id)>,
    State(ctx): State<Arc<dyn ProductStudioHost>>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<crate::types::SavePlanReq>,
) -> ApiResult<StatusCode> {
    ctx.roles()
        .check(&user, &ws_id, WorkspaceRole::Editor)
        .await?;

    // Load story and verify it belongs to this workspace.
    let story = ctx.product_repo().get_story(&sid).await.map_err(ApiError)?;
    if story.workspace_id != ws_id {
        return Err(ApiError(Error::NotFound(
            "story not found in workspace".into(),
        )));
    }

    // Find the latest plan version and overwrite its body in place (preserving
    // its existing title — reuses the 3-arg update_version_body repo method).
    let plan = ctx
        .product_repo()
        .latest_plan_version(&sid)
        .await
        .map_err(ApiError)?
        .ok_or_else(|| ApiError(Error::NotFound("no plan version for story".into())))?;

    ctx.product_repo()
        .update_version_body(&plan.id, &plan.title, &req.body_md)
        .await
        .map_err(ApiError)?;

    Ok(StatusCode::NO_CONTENT)
}

/// `POST /product/testcase-runs/{rid}/approve` — approve all testcases in the
/// run and, when the workspace's self-improvement is on, trigger a background
/// pass on the `story-test-cases` skill using the PO's review outcomes as the
/// learning signal.
///
/// Mounted by the host (it needs the `ImprovementEngine` via
/// [`ProductStudioHost::improve_engine`]); [`crate::router`] does not register
/// this route, avoiding an axum duplicate-route panic.
pub async fn approve_testcase_run(
    Path(rid): Path<Id>,
    State(ctx): State<Arc<dyn ProductStudioHost>>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<otto_state::ProductTestcaseRun>> {
    // Resolve workspace via run → story, then role-check.
    let run = ctx
        .product_repo()
        .get_testcase_run(&rid)
        .await
        .map_err(ApiError)?;
    let story = ctx
        .product_repo()
        .get_story(&run.story_id)
        .await
        .map_err(ApiError)?;
    ctx.roles()
        .check(&user, &story.workspace_id, WorkspaceRole::Editor)
        .await?;

    // Flip all testcases in this run to "approved", and mark the run row approved
    // so clients can read the run's aggregate status (spec: approve "marks the run approved").
    ctx.product_repo()
        .approve_run_testcases(&rid)
        .await
        .map_err(ApiError)?;
    ctx.product_repo()
        .set_testcase_run(&rid, Some("approved"), None, None)
        .await
        .map_err(ApiError)?;

    // Fetch the cases (now approved) for the improvement narrative.
    let cases = ctx
        .product_repo()
        .list_testcases(&rid)
        .await
        .map_err(ApiError)?;

    // Build the narrative describing what the PO did with the test cases.
    let narrative = crate::run::build_improve_narrative_from_tests(&story, &cases);

    // Spawn background self-improvement — don't block the response.
    let engine = Arc::clone(ctx.improve_engine());
    let ws_id = story.workspace_id.clone();
    tokio::spawn(async move { improve_from_approved_tests(&engine, &ws_id, &narrative).await });

    // Return the (now-approved) run row.
    let updated = ctx
        .product_repo()
        .get_testcase_run(&rid)
        .await
        .map_err(ApiError)?;
    Ok(Json(updated))
}

/// `POST /product/analyses/{aid}/agents/{agent_id}/retry` — re-run a single
/// failed or stuck analysis lens agent without re-running the full analysis.
///
/// Resolves the workspace via agent → analysis → story → workspace, performs
/// an Editor role check, then spawns `retry_analysis_agent` as a background
/// task and returns 202 Accepted immediately (exactly like a PR-review retry).
pub async fn retry_analysis_agent(
    Path((aid, agent_id)): Path<(Id, Id)>,
    State(ctx): State<Arc<dyn ProductStudioHost>>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<StatusCode> {
    // Resolve workspace: agent → analysis → story → workspace, then role-check.
    let analysis = ctx
        .product_repo()
        .get_analysis(&aid)
        .await
        .map_err(ApiError)?;
    let story = ctx
        .product_repo()
        .get_story(&analysis.story_id)
        .await
        .map_err(ApiError)?;
    ctx.roles()
        .check(&user, &story.workspace_id, WorkspaceRole::Editor)
        .await?;

    // Resolve workspace domain object (needed by run_lens_session → session create).
    let ws = ctx
        .workspaces()
        .get(&story.workspace_id)
        .await
        .map_err(ApiError)?;

    // Reserve ownership before spawning, including the caller's final DB writes.
    let owner = crate::agent_attempt::claim(&agent_id).map_err(ApiError)?;
    let agent = ctx
        .product_repo()
        .get_analysis_agent(&agent_id)
        .await
        .map_err(ApiError)?;
    if agent.analysis_id != aid {
        return Err(ApiError(Error::NotFound(format!(
            "analysis agent {agent_id}"
        ))));
    }
    // The summarizer is not a lens: a retry re-ran it with the LENS prompt and
    // stored lens-shaped findings on the summary row (the UI hides Retry for
    // it and the boot reaper refuses it; the route must too).
    if crate::run::is_summarizer_agent(&agent.name) {
        return Err(ApiError(Error::Invalid(
            "the summarizer can't be retried on its own — re-run the analysis".into(),
        )));
    }
    // A freshly inserted original lens can be visible before it claims ownership.
    // Stop it first; retries never queue behind a currently running attempt.
    if matches!(agent.status.as_str(), "running" | "waiting" | "pending") {
        return Err(ApiError(Error::Conflict(
            "stop the active analysis agent before retrying".into(),
        )));
    }
    tokio::spawn(crate::run::retry_analysis_agent_owned(
        Arc::clone(&ctx) as Arc<dyn ProductRunHost>,
        ws,
        user.id.clone(),
        aid,
        agent_id,
        owner,
    ));

    Ok(StatusCode::ACCEPTED)
}

/// `POST /product/analyses/{aid}/agents/{agent_id}/stop` — stop a running/waiting
/// analysis agent on demand. Trips its cancel flag (so the recovery loop does NOT
/// treat the kill as a failure and retry), kills the live session, and marks the
/// agent errored ("stopped by user"). Idempotent.
pub async fn stop_analysis_agent(
    Path((aid, agent_id)): Path<(Id, Id)>,
    State(ctx): State<Arc<dyn ProductStudioHost>>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<StatusCode> {
    let analysis = ctx
        .product_repo()
        .get_analysis(&aid)
        .await
        .map_err(ApiError)?;
    let story = ctx
        .product_repo()
        .get_story(&analysis.story_id)
        .await
        .map_err(ApiError)?;
    ctx.roles()
        .check(&user, &story.workspace_id, WorkspaceRole::Editor)
        .await?;

    // The agent must belong to THIS analysis (S4-04): the role check above is
    // on `aid`'s story, so an unchecked `agent_id` would let an Editor of A
    // stop (cancel + kill + mark errored) an agent of workspace B. A foreign
    // agent answers 404, exactly like a missing one.
    let agent = ctx
        .product_repo()
        .get_analysis_agent(&agent_id)
        .await
        .map_err(ApiError)?;
    if agent.analysis_id != aid {
        return Err(ApiError(Error::NotFound(format!(
            "analysis agent {agent_id}"
        ))));
    }

    // Signal the in-flight recovery loop FIRST so the kill below is seen as
    // intentional (no auto-retry).
    crate::run::signal_cancel(ctx.agent_cancels(), &agent_id);

    // A finishing attempt may still be publishing its last result. Drain it
    // before the terminal Stop write and hold ownership against a new Retry.
    let _owner = crate::agent_attempt::stop(ctx.agent_cancels(), &agent_id, || async {
        if let Ok(current) = ctx.product_repo().get_analysis_agent(&agent_id).await {
            if let Some(sid) = current.session_id.as_ref() {
                let _ = ctx.kill_session(sid).await;
            }
        }
    })
    .await;
    let agent = ctx
        .product_repo()
        .get_analysis_agent(&agent_id)
        .await
        .map_err(ApiError)?;

    // Kill the current live session, if any.
    if let Some(sid) = agent.session_id.as_ref() {
        let _ = ctx.kill_session(sid).await;
    }

    // Mark terminal so the UI reflects it immediately.
    let _ = ctx
        .product_repo()
        .set_agent_status(&agent_id, "error", None, Some("stopped by user"), true)
        .await;

    Ok(StatusCode::ACCEPTED)
}

/// The test-case approval's self-improvement pass on `story-test-cases`.
async fn improve_from_approved_tests(
    engine: &otto_improve::ImprovementEngine,
    ws_id: &Id,
    narrative: &str,
) {
    if !crate::run::self_improvement_on(engine, ws_id).await {
        return;
    }
    if let Err(e) = engine
        .run_for_narrative(
            ws_id,
            "test-cases",
            narrative,
            &["story-test-cases".to_string()],
            otto_core::domain::ImprovementTrigger::Manual,
        )
        .await
    {
        tracing::warn!("test-case skill improvement failed: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// rc.4: approving test cases learns only when the workspace's
    /// self-improvement switch is on, like every other automatic entry point.
    #[tokio::test]
    async fn approved_tests_improve_only_with_self_improvement_on() {
        for (enabled, runs) in [(false, 0), (true, 1)] {
            let (engine, ws, calls, _dir) = crate::run::test_engine(enabled).await;
            improve_from_approved_tests(&engine, &ws, "PO approved 3 cases").await;
            let n = calls.load(std::sync::atomic::Ordering::SeqCst);
            assert_eq!(n.min(1), runs, "enabled={enabled}: agent turns {n}");
        }
    }

    fn agents(v: serde_json::Value) -> Vec<crate::types::AnalyzeAgentReq> {
        serde_json::from_value(v).unwrap()
    }

    /// S4-302: a panicking runner still finalizes its row (via `on_crash`);
    /// a runner that returns normally never triggers it.
    #[tokio::test]
    async fn supervised_runner_panic_runs_the_crash_hook() {
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        spawn_supervised(async { panic!("lens parser unwrap") }, async move {
            let _ = tx.send(());
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), rx)
            .await
            .expect("crash hook ran")
            .unwrap();

        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        spawn_supervised(async {}, async move {
            let _ = tx.send(());
        });
        // The hook future is dropped unrun → its sender closes.
        assert!(rx.await.is_err(), "no crash hook after a clean run");
    }

    /// S4-306: concurrent analyze calls for one story share one start lock;
    /// other stories do not.
    #[tokio::test]
    async fn story_start_lock_is_per_story() {
        let a = story_start_lock("story-a");
        let _held = a.lock().await;
        assert!(story_start_lock("story-a").try_lock().is_err());
        assert!(story_start_lock("story-b").try_lock().is_ok());
    }

    /// S4-15: the fan-out is bounded (400 above the caps).
    #[test]
    fn fanout_caps_providers_and_total_agents() {
        assert!(validate_fanout(&[]).is_ok());
        let ok = agents(serde_json::json!([
            {"skill": "a", "providers": ["claude", "codex", "agy", "x"]},
            {"skill": "b"},
        ]));
        assert!(validate_fanout(&ok).is_ok());
        let wide = agents(serde_json::json!([
            {"skill": "a", "providers": ["p1", "p2", "p3", "p4", "p5"]},
        ]));
        assert!(matches!(validate_fanout(&wide), Err(Error::Invalid(_))));
        let many: Vec<_> = (0..13)
            .map(|i| serde_json::json!({"skill": format!("s{i}")}))
            .collect();
        let many = agents(serde_json::Value::Array(many));
        assert!(matches!(validate_fanout(&many), Err(Error::Invalid(_))));
        let twelve: Vec<_> = (0..12)
            .map(|i| serde_json::json!({"skill": format!("s{i}")}))
            .collect();
        assert!(validate_fanout(&agents(serde_json::Value::Array(twelve))).is_ok());
    }
}
