//! Axum router for self-improvement endpoints. Paths relative to `/api/v1`.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Extension, Json, Router};
use chrono::Utc;
use otto_core::api::{
    BulkImprovementResp, Problem, RunNowResp, SelfImprovementConfig, SelfImprovementSummary,
    SetSelfImprovementEnabledReq, UpdateSelfImprovementReq,
};
use otto_core::auth::{AuthUser, RoleChecker};
use otto_core::domain::{
    ImprovementEdit, ImprovementEditStatus, ImprovementRun, SessionStatus, Workspace, WorkspaceRole,
};
use otto_core::{Error, Id};
use otto_state::{AgentRuntimeRepo, WorkspacesRepo};
use serde::{Deserialize, Serialize};

use crate::config::{effective_config, next_run, write_config};
use crate::engine::{ImprovementEngine, RUN_LIST_LIMIT};
use crate::governance::{
    collect_rejected_fingerprints, effective_privacy_config, get_applied_partial_edit,
    is_project_excluded, is_runtime_thread_opted_in_for_workspace,
    resolve_memory_rewrite_provenance, set_thread_opt_in, split_instruction_hunks,
    write_privacy_config, HunkReviewPlan, ImprovementPrivacyConfig, MemoryRewriteProvenance,
    PartialApprovalResult, RejectedSuggestionEntry,
};

pub trait ImproveCtx: Send + Sync + 'static {
    fn engine(&self) -> &Arc<ImprovementEngine>;
    fn roles(&self) -> &Arc<dyn RoleChecker>;
    fn workspaces(&self) -> &WorkspacesRepo;
}

struct ApiErr(Error);
impl From<Error> for ApiErr {
    fn from(e: Error) -> Self {
        Self(e)
    }
}
impl IntoResponse for ApiErr {
    fn into_response(self) -> Response {
        let status = match &self.0 {
            Error::NotFound(_) => StatusCode::NOT_FOUND,
            Error::Unauthorized => StatusCode::UNAUTHORIZED,
            Error::Forbidden(_) => StatusCode::FORBIDDEN,
            Error::Conflict(_) => StatusCode::CONFLICT,
            Error::Invalid(_) => StatusCode::BAD_REQUEST,
            Error::PayloadTooLarge(_) => StatusCode::PAYLOAD_TOO_LARGE,
            Error::UnsupportedMedia(_) => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Error::Upstream(_) => StatusCode::BAD_GATEWAY,
            Error::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        (
            status,
            Json(Problem {
                code: self.0.code().to_string(),
                message: self.0.public_message(),
            }),
        )
            .into_response()
    }
}
type ApiResult<T> = std::result::Result<T, ApiErr>;

pub fn router(ctx: Arc<dyn ImproveCtx>) -> Router {
    Router::new()
        .route(
            "/workspaces/{id}/self-improvement",
            get(get_config).put(put_config),
        )
        // Every workspace at once: a summary, and one on/off switch.
        .route("/self-improvement", get(summary).put(set_enabled_all))
        .route("/workspaces/{id}/self-improvement/run", post(run_now))
        .route("/workspaces/{id}/improvement/runs", get(list_runs))
        .route("/improvement/runs/{run_id}", get(get_run))
        .route("/workspaces/{id}/improvement/edits", get(list_edits))
        // Reject every pending suggestion the caller may decide on.
        .route("/improvement/edits/reject", post(reject_all))
        .route("/improvement/edits/{eid}/approve", post(approve))
        .route("/improvement/edits/{eid}/hunks", get(get_edit_hunks))
        .route(
            "/improvement/edits/{eid}/approve-hunks",
            post(approve_hunks),
        )
        .route(
            "/improvement/edits/{eid}/provenance",
            get(get_edit_provenance),
        )
        .route("/improvement/edits/{eid}/reject", post(reject))
        .route("/improvement/edits/{eid}/rollback", post(rollback))
        .route(
            "/workspaces/{id}/improvement/rejected-memory",
            get(list_rejected_memory),
        )
        .route(
            "/workspaces/{id}/self-improvement/privacy",
            get(get_privacy).put(put_privacy),
        )
        .route(
            "/workspaces/{id}/self-improvement/threads",
            get(list_threads_opt_in),
        )
        .route(
            "/workspaces/{id}/self-improvement/threads/{thread_id}/opt-in",
            put(put_thread_opt_in),
        )
        // Trigger a live single-session evolve pass for the given session.
        // Only available when the session is live (waiting/idle); rejected if
        // already running an improvement pass or the session is archived/done.
        .route("/sessions/{id}/evolve", post(evolve_session))
        .with_state(ctx)
}

async fn get_config(
    State(s): State<Arc<dyn ImproveCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
) -> ApiResult<Json<SelfImprovementConfig>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Viewer)
        .await?;
    let ws = s.workspaces().get(&ws_id).await?;
    Ok(Json(effective_config(&ws.settings)))
}

async fn put_config(
    State(s): State<Arc<dyn ImproveCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
    Json(req): Json<UpdateSelfImprovementReq>,
) -> ApiResult<Json<SelfImprovementConfig>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Admin)
        .await?;
    let cfg = s
        .workspaces()
        .edit_settings(&ws_id, |settings| {
            let mut cfg = effective_config(settings);
            let reschedule =
                cfg.enabled != req.enabled || cfg.cadence_minutes != req.cadence_minutes;
            cfg.enabled = req.enabled;
            cfg.cadence_minutes = req.cadence_minutes;
            cfg.lookback_hours = req.lookback_hours;
            cfg.skill_allowlist = req.skill_allowlist;
            cfg.autonomy = req.autonomy;
            cfg.providers = if req.providers.is_empty() {
                vec!["claude".to_string()]
            } else {
                req.providers
            };
            cfg.live_evolve = req.live_evolve;
            // A new cadence (or re-enabling) re-anchors the next run on the last one:
            // `last_run + cadence`, or one cadence from now if it never ran. Before,
            // `next_run_at` was left alone, so dropping "Run every" from 1440 to 60
            // minutes still waited out the old 24h slot. A slot already in the past
            // makes the run due on the scheduler's next pass.
            if reschedule {
                cfg.next_run_at = Some(next_run(&cfg, cfg.last_run_at.unwrap_or_else(Utc::now)));
            }
            *settings = write_config(settings, &cfg);
            cfg
        })
        .await?;
    Ok(Json(cfg))
}

/// The caller's unarchived workspaces (the scheduler's set) where they hold
/// `min`, plus how many more they can see but not change.
///
/// Resolved in a single SQL query (`list_user_active` for root;
/// `list_user_active_for_user` JOIN `workspace_members` for non-root) instead
/// of `2W` serial per-workspace role checks.
async fn workspaces_with(
    s: &dyn ImproveCtx,
    user: &AuthUser,
    min: WorkspaceRole,
) -> Result<(Vec<Workspace>, u32), ApiErr> {
    if user.0.is_root {
        let allowed = s.workspaces().list_user_active(false).await?;
        return Ok((allowed, 0));
    }
    let rows = s
        .workspaces()
        .list_user_active_for_user(&user.0.id, false)
        .await?;
    let (mut allowed, mut skipped) = (Vec::new(), 0);
    for (ws, role) in rows {
        if role >= min {
            allowed.push(ws);
        } else if min > WorkspaceRole::Viewer && role >= WorkspaceRole::Viewer {
            skipped += 1;
        }
    }
    Ok((allowed, skipped))
}

async fn summary(
    State(s): State<Arc<dyn ImproveCtx>>,
    Extension(user): Extension<AuthUser>,
) -> ApiResult<Json<SelfImprovementSummary>> {
    let (visible, _) = workspaces_with(s.as_ref(), &user, WorkspaceRole::Viewer).await?;
    let pending = s.engine().improvements.pending_counts().await?;
    let mut out = SelfImprovementSummary {
        workspaces: visible.len() as u32,
        ..Default::default()
    };
    for ws in &visible {
        out.enabled += effective_config(&ws.settings).enabled as u32;
        if let Some(&n) = pending.get(&ws.id) {
            out.pending += n as u32;
            out.pending_workspaces += 1;
        }
    }
    Ok(Json(out))
}

/// `PUT /self-improvement`: the per-workspace `enabled` switch (which also
/// gates live evolve) flipped in every workspace the caller administers.
async fn set_enabled_all(
    State(s): State<Arc<dyn ImproveCtx>>,
    Extension(user): Extension<AuthUser>,
    Json(req): Json<SetSelfImprovementEnabledReq>,
) -> ApiResult<Json<BulkImprovementResp>> {
    let (admin, skipped) = workspaces_with(s.as_ref(), &user, WorkspaceRole::Admin).await?;
    let mut changed = 0;
    for ws in admin {
        let flipped = s
            .workspaces()
            .edit_settings(&ws.id, |settings| {
                let mut cfg = effective_config(settings);
                if cfg.enabled == req.enabled {
                    return false;
                }
                cfg.enabled = req.enabled;
                // Re-anchor like `put_config` does on a switch.
                cfg.next_run_at = Some(next_run(&cfg, cfg.last_run_at.unwrap_or_else(Utc::now)));
                *settings = write_config(settings, &cfg);
                true
            })
            .await?;
        changed += flipped as u32;
    }
    Ok(Json(BulkImprovementResp {
        changed,
        workspaces: changed,
        skipped,
    }))
}

/// `POST /improvement/edits/reject`: reject every pending suggestion in the
/// workspaces where the caller may decide them. Applied edits are untouched.
async fn reject_all(
    State(s): State<Arc<dyn ImproveCtx>>,
    Extension(user): Extension<AuthUser>,
) -> ApiResult<Json<BulkImprovementResp>> {
    let (editable, skipped) = workspaces_with(s.as_ref(), &user, WorkspaceRole::Editor).await?;
    let mut out = BulkImprovementResp {
        skipped,
        ..Default::default()
    };
    for ws in editable {
        let n = s
            .engine()
            .improvements
            .reject_all_pending(&ws.id, &user.0.id)
            .await?;
        if n > 0 {
            out.changed += n as u32;
            out.workspaces += 1;
        }
    }
    Ok(Json(out))
}

async fn run_now(
    State(s): State<Arc<dyn ImproveCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
) -> ApiResult<Json<RunNowResp>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Editor)
        .await?;
    if s.engine().improvements.has_running(&ws_id).await? {
        return Err(ApiErr(Error::Conflict(
            "a run is already in progress".into(),
        )));
    }
    // Mirror the PR-review pattern (otto-server `modules/review/`, `start_review`): create the run
    // row synchronously so we can return its id immediately, then run the heavy
    // analysis in the background.
    let run = s
        .engine()
        .improvements
        .create_run(&ws_id, otto_core::domain::ImprovementTrigger::Manual)
        .await?;
    let run_id = run.id.clone();
    let engine = Arc::clone(s.engine());
    let ws = ws_id.clone();
    let bg_run_id = run_id.clone();
    tokio::spawn(async move {
        if let Err(e) = engine
            .execute_run(
                &bg_run_id,
                &ws,
                otto_core::domain::ImprovementTrigger::Manual,
            )
            .await
        {
            tracing::warn!(workspace = %ws, "self-improvement manual run failed: {e}");
        }
    });
    Ok(Json(RunNowResp { run_id }))
}

async fn list_runs(
    State(s): State<Arc<dyn ImproveCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
) -> ApiResult<Json<Vec<ImprovementRun>>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Viewer)
        .await?;
    Ok(Json(
        s.engine()
            .improvements
            .list_runs(&ws_id, RUN_LIST_LIMIT)
            .await?,
    ))
}

async fn hydrate_applied_partial_edits(
    s: &dyn ImproveCtx,
    ws_id: &Id,
    edits: &mut [ImprovementEdit],
) {
    let pool = s.engine().sessions.pool();
    let ws = s.workspaces().get(ws_id).await.ok();
    for e in edits.iter_mut() {
        if e.status == ImprovementEditStatus::Pending {
            continue;
        }
        if let Some(partial) = crate::engine::load_durable_partial_edit(&pool, &e.id).await {
            e.after_content = partial.merged_content;
        } else if let Some(ref w) = ws {
            if let Some(partial) = get_applied_partial_edit(&w.settings, &e.id) {
                e.after_content = partial.merged_content;
            }
        }
    }
}

async fn get_run(
    State(s): State<Arc<dyn ImproveCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(run_id): Path<Id>,
) -> ApiResult<Json<serde_json::Value>> {
    let run = s.engine().improvements.get_run(&run_id).await?;
    s.roles()
        .check(&user.0, &run.workspace_id, WorkspaceRole::Viewer)
        .await?;
    let mut edits = s.engine().improvements.list_edits_by_run(&run_id).await?;
    hydrate_applied_partial_edits(s.as_ref(), &run.workspace_id, &mut edits).await;
    let coverage = crate::evidence::SourceCoverage::parse_from_summary(&run.summary);
    Ok(Json(serde_json::json!({
        "run": run,
        "edits": edits,
        "coverage": coverage,
    })))
}

#[derive(Deserialize)]
struct EditQuery {
    status: Option<String>,
}

async fn list_edits(
    State(s): State<Arc<dyn ImproveCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
    Query(q): Query<EditQuery>,
) -> ApiResult<Json<Vec<ImprovementEdit>>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Viewer)
        .await?;
    let status = q
        .status
        .as_deref()
        .and_then(ImprovementEditStatus::parse)
        .unwrap_or(ImprovementEditStatus::Pending);
    let mut edits = s
        .engine()
        .improvements
        .list_edits_by_status(&ws_id, status)
        .await?;
    if status != ImprovementEditStatus::Pending {
        hydrate_applied_partial_edits(s.as_ref(), &ws_id, &mut edits).await;
    }
    Ok(Json(edits))
}

async fn check_edit_ws(
    s: &dyn ImproveCtx,
    user: &AuthUser,
    edit_id: &Id,
    mutates_library: bool,
) -> Result<(), ApiErr> {
    let edit = s.engine().improvements.get_edit(edit_id).await?;
    s.roles()
        .check(&user.0, &edit.workspace_id, WorkspaceRole::Editor)
        .await?;
    if mutates_library
        && !user.0.is_root
        && crate::engine::is_library_skill_edit(&s.engine().library_root, &edit).await
    {
        return Err(ApiErr(Error::Forbidden(
            "only root may approve or roll back global library skill edits".into(),
        )));
    }
    Ok(())
}

async fn approve(
    State(s): State<Arc<dyn ImproveCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(eid): Path<Id>,
) -> ApiResult<Json<ImprovementEdit>> {
    check_edit_ws(s.as_ref(), &user, &eid, true).await?;
    Ok(Json(s.engine().approve_edit(&eid, &user.0.id).await?))
}

#[derive(Debug, Deserialize)]
struct ApproveHunksReq {
    approved_hunk_ids: Vec<String>,
    #[serde(default)]
    plan_sha256: Option<String>,
}

#[derive(Debug, Serialize)]
struct ApproveHunksResp {
    edit: ImprovementEdit,
    partial: PartialApprovalResult,
}

async fn get_edit_hunks(
    State(s): State<Arc<dyn ImproveCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(eid): Path<Id>,
) -> ApiResult<Json<HunkReviewPlan>> {
    let edit = s.engine().improvements.get_edit(&eid).await?;
    s.roles()
        .check(&user.0, &edit.workspace_id, WorkspaceRole::Viewer)
        .await?;
    let plan = split_instruction_hunks(
        &edit.id,
        &edit.target_ref,
        edit.before_content.as_deref().unwrap_or(""),
        &edit.after_content,
    );
    Ok(Json(plan))
}

async fn approve_hunks(
    State(s): State<Arc<dyn ImproveCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(eid): Path<Id>,
    Json(req): Json<ApproveHunksReq>,
) -> ApiResult<Json<ApproveHunksResp>> {
    check_edit_ws(s.as_ref(), &user, &eid, true).await?;
    let (edit, partial) = s
        .engine()
        .approve_edit_hunks_with_plan(
            &eid,
            &req.approved_hunk_ids,
            req.plan_sha256.as_deref(),
            &user.0.id,
        )
        .await?;
    Ok(Json(ApproveHunksResp { edit, partial }))
}

async fn get_edit_provenance(
    State(s): State<Arc<dyn ImproveCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(eid): Path<Id>,
) -> ApiResult<Json<MemoryRewriteProvenance>> {
    let edit = s.engine().improvements.get_edit(&eid).await?;
    s.roles()
        .check(&user.0, &edit.workspace_id, WorkspaceRole::Viewer)
        .await?;
    let sessions = s
        .engine()
        .sessions
        .list_by_workspace(&edit.workspace_id)
        .await
        .unwrap_or_default();
    let runtime_repo = AgentRuntimeRepo::new(s.engine().sessions.pool());
    let threads: Vec<_> = runtime_repo
        .list(&edit.workspace_id, None)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|r| r.session)
        .collect();
    Ok(Json(resolve_memory_rewrite_provenance(
        &edit, &sessions, &threads,
    )))
}

async fn list_rejected_memory(
    State(s): State<Arc<dyn ImproveCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
) -> ApiResult<Json<Vec<RejectedSuggestionEntry>>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Viewer)
        .await?;
    let ws = s.workspaces().get(&ws_id).await?;
    let rejected_db = s
        .engine()
        .improvements
        .list_edits_by_status(&ws_id, ImprovementEditStatus::Rejected)
        .await
        .unwrap_or_default();
    let (_, entries) = collect_rejected_fingerprints(&ws.settings, &rejected_db);
    Ok(Json(entries))
}

async fn get_privacy(
    State(s): State<Arc<dyn ImproveCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
) -> ApiResult<Json<ImprovementPrivacyConfig>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Viewer)
        .await?;
    let ws = s.workspaces().get(&ws_id).await?;
    Ok(Json(effective_privacy_config(&ws.settings)))
}

async fn put_privacy(
    State(s): State<Arc<dyn ImproveCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
    Json(req): Json<ImprovementPrivacyConfig>,
) -> ApiResult<Json<ImprovementPrivacyConfig>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Admin)
        .await?;
    let saved = s
        .workspaces()
        .edit_settings(&ws_id, |settings| {
            *settings = write_privacy_config(settings, &req);
            effective_privacy_config(settings)
        })
        .await?;
    Ok(Json(saved))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ThreadOptInEntry {
    pub id: String,
    pub title: String,
    pub provider: String,
    pub updated_at: String,
    pub eligible: bool,
    pub private: bool,
    pub opted_in: bool,
}

#[derive(Debug, Deserialize)]
struct SetThreadOptInReq {
    opted_in: bool,
}

async fn list_threads_opt_in(
    State(s): State<Arc<dyn ImproveCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
) -> ApiResult<Json<Vec<ThreadOptInEntry>>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Viewer)
        .await?;
    let ws = s.workspaces().get(&ws_id).await?;
    let runtime_repo = AgentRuntimeRepo::new(s.engine().sessions.pool());
    // Consent is personal even for workspace admins. Filter before the repo's row cap.
    let rows = runtime_repo.list(&ws_id, Some(&user.0.id)).await?;
    let entries = rows
        .into_iter()
        .filter(|r| crate::evidence::is_runtime_thread_eligible(&r.session))
        .map(|r| {
            let t = r.session;
            let private = t
                .meta
                .as_ref()
                .and_then(|m| m.get("private"))
                .and_then(|v| v.as_bool())
                == Some(true);
            let opted_in = is_runtime_thread_opted_in_for_workspace(&t, &ws.settings);
            ThreadOptInEntry {
                id: t.id,
                title: t.title,
                provider: t.provider.as_str().to_string(),
                updated_at: t.last_active_at.to_rfc3339(),
                eligible: true,
                private,
                opted_in,
            }
        })
        .collect();
    Ok(Json(entries))
}

async fn put_thread_opt_in(
    State(s): State<Arc<dyn ImproveCtx>>,
    Extension(user): Extension<AuthUser>,
    Path((ws_id, thread_id)): Path<(Id, Id)>,
    Json(req): Json<SetThreadOptInReq>,
) -> ApiResult<Json<ThreadOptInEntry>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Editor)
        .await?;
    let runtime_repo = AgentRuntimeRepo::new(s.engine().sessions.pool());
    // Resolve by ID so the owner can also revoke consent on an older thread.
    // Do not disclose the existence or privacy status of someone else's thread.
    let thread = runtime_repo.get(&thread_id).await?.session;
    if thread.workspace_id != ws_id || thread.created_by != user.0.id {
        return Err(ApiErr(Error::NotFound("runtime session not found".into())));
    }
    if !crate::evidence::is_runtime_thread_eligible(&thread) {
        return Err(ApiErr(Error::Invalid(
            "engine-owned background threads cannot opt into self-improvement".into(),
        )));
    }
    let private = thread
        .meta
        .as_ref()
        .and_then(|m| m.get("private"))
        .and_then(|v| v.as_bool())
        == Some(true);
    if private && req.opted_in {
        return Err(ApiErr(Error::Forbidden(
            "private threads cannot opt into self-improvement".into(),
        )));
    }
    let opted_in = s
        .workspaces()
        .edit_settings(&ws_id, |settings| {
            *settings = set_thread_opt_in(settings, &thread.id, req.opted_in);
            is_runtime_thread_opted_in_for_workspace(&thread, settings)
        })
        .await?;
    Ok(Json(ThreadOptInEntry {
        id: thread.id,
        title: thread.title,
        provider: thread.provider.as_str().to_string(),
        updated_at: thread.last_active_at.to_rfc3339(),
        eligible: true,
        private,
        opted_in,
    }))
}

async fn reject(
    State(s): State<Arc<dyn ImproveCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(eid): Path<Id>,
) -> ApiResult<Json<ImprovementEdit>> {
    check_edit_ws(s.as_ref(), &user, &eid, false).await?;
    Ok(Json(s.engine().reject_edit(&eid, &user.0.id).await?))
}

async fn rollback(
    State(s): State<Arc<dyn ImproveCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(eid): Path<Id>,
) -> ApiResult<Json<ImprovementEdit>> {
    check_edit_ws(s.as_ref(), &user, &eid, true).await?;
    Ok(Json(s.engine().rollback_edit(&eid, &user.0.id).await?))
}

/// `POST /sessions/{id}/evolve` — manually trigger a single-session live
/// evolve pass for the given session.
///
/// Guards:
/// - Caller must have `SelfImprovement:Edit` on the session's workspace.
/// - The session must be in a live status (waiting/idle); archived/done sessions
///   are rejected so we don't evolve on stale transcripts.
/// - If a run is already in progress for the workspace, we return `409 Conflict`.
///
/// The evolve runs in the background (fire-and-forget); the run id is returned
/// immediately so the caller can poll `GET /improvement/runs/{run_id}` for the
/// result, or subscribe to the `improvement_updated` WS event.
async fn evolve_session(
    State(s): State<Arc<dyn ImproveCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(session_id): Path<Id>,
) -> ApiResult<Json<RunNowResp>> {
    // Resolve the session via the engine's sessions repo (avoids adding a new
    // field to ImproveCtx — ImprovementEngine already carries SessionsRepo).
    let session = s.engine().sessions.get(&session_id).await?;
    s.roles()
        .check(&user.0, &session.workspace_id, WorkspaceRole::Editor)
        .await?;

    // OT-33.21: Enforce effective project privacy before creating a run or
    // collecting any evidence on explicit single-session evolution.
    let ws = s.workspaces().get(&session.workspace_id).await?;
    let privacy = effective_privacy_config(&ws.settings);
    if is_project_excluded(&privacy, &ws.id, &ws.name, &ws.root_path)
        || is_project_excluded(&privacy, &ws.id, &ws.name, &session.cwd)
    {
        return Err(ApiErr(Error::Forbidden(
            "this workspace or project is excluded from self-improvement by privacy settings"
                .into(),
        )));
    }

    // Reject sessions that are no longer live: evolving an archived transcript
    // produces low-quality edits and conflicts with the live-evolver's logic.
    // Running / Working / Idle are the "live" states; Exited and Reconnectable
    // mean the child is gone and an evolve pass would operate on a stale transcript.
    let live = matches!(
        session.status,
        SessionStatus::Running | SessionStatus::Working | SessionStatus::Idle
    );
    if !live {
        return Err(ApiErr(Error::Invalid(
            "session must be live (running/working/idle) to trigger an evolve pass".into(),
        )));
    }

    // Conflict guard: mirror `run_now`'s check so a queued workspace pass and a
    // per-session pass don't run concurrently.
    if s.engine()
        .improvements
        .has_running(&session.workspace_id)
        .await?
    {
        return Err(ApiErr(Error::Conflict(
            "an improvement run is already in progress for this workspace".into(),
        )));
    }

    let engine = Arc::clone(s.engine());
    let sid = session_id.clone();
    // The run row is created inside `evolve_session`, so we spawn first and
    // return the run id from the background task result.  Instead, mirror the
    // pattern used by `run_now`: create the run row here, spawn background work.
    let run = s
        .engine()
        .improvements
        .create_run(
            &session.workspace_id,
            otto_core::domain::ImprovementTrigger::Live,
        )
        .await?;
    let run_id = run.id.clone();
    let ws_id = session.workspace_id.clone();
    let bg_run_id = run_id.clone();
    tokio::spawn(async move {
        if let Err(e) = engine
            .execute_evolve_session(&bg_run_id, &ws_id, &sid)
            .await
        {
            tracing::warn!(session = %sid, "manual evolve-session failed: {e}");
        }
    });
    Ok(Json(RunNowResp { run_id }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::producer::ProposalProducer;
    use crate::proposal::ImprovementProposal;
    use otto_core::auth::BoxFuture;
    use otto_core::domain::{
        ImprovementEditKind, ImprovementRisk, ImprovementTarget, ImprovementTrigger, User,
    };
    use otto_state::{ImprovementsRepo, NewEdit, SessionsRepo, UsersRepo};

    struct NoProducer;
    impl ProposalProducer for NoProducer {
        fn produce<'a>(
            &'a self,
            _: &'a str,
            _: &'a str,
            _: &'a str,
        ) -> BoxFuture<'a, otto_core::Result<ImprovementProposal>> {
            Box::pin(async { Err(Error::Internal("unused".into())) })
        }
    }

    /// `RbacRoleChecker`'s rule (root everywhere, else membership role).
    struct Roles(WorkspacesRepo);
    impl RoleChecker for Roles {
        fn check<'a>(
            &'a self,
            user: &'a User,
            ws: &'a Id,
            min: WorkspaceRole,
        ) -> BoxFuture<'a, otto_core::Result<()>> {
            Box::pin(async move {
                match self.0.role_of(user, ws).await? {
                    Some(r) if r >= min => Ok(()),
                    _ => Err(Error::Forbidden("no".into())),
                }
            })
        }
    }

    #[derive(Clone)]
    struct Ctx {
        engine: Arc<ImprovementEngine>,
        roles: Arc<dyn RoleChecker>,
        workspaces: WorkspacesRepo,
    }
    impl ImproveCtx for Ctx {
        fn engine(&self) -> &Arc<ImprovementEngine> {
            &self.engine
        }
        fn roles(&self) -> &Arc<dyn RoleChecker> {
            &self.roles
        }
        fn workspaces(&self) -> &WorkspacesRepo {
            &self.workspaces
        }
    }

    async fn edit(ctx: &Ctx, ws: &Id, run_id: &Id, status: ImprovementEditStatus) {
        ctx.engine
            .improvements
            .create_edit(NewEdit {
                run_id: run_id.clone(),
                workspace_id: ws.clone(),
                target: ImprovementTarget::Memory,
                target_ref: "MEMORY.md".into(),
                target_path: "/dev/null".into(),
                kind: ImprovementEditKind::Add,
                risk: ImprovementRisk::Low,
                status,
                rationale: String::new(),
                evidence: vec![],
                before_content: None,
                after_content: "x".into(),
                actor: None,
            })
            .await
            .unwrap();
    }

    /// Bob administers `a`, edits `b`, views `c`, and isn't in `d`; every
    /// workspace has self-improvement on and two pending suggestions (plus one
    /// applied in `a`). The bulk routes act only where his role allows and
    /// count the rest as skipped; `d` stays invisible to him.
    #[tokio::test]
    async fn bulk_actions_follow_each_workspace_role() {
        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::open(&dir.path().join("t.db")).await.unwrap();
        let workspaces = WorkspacesRepo::new(pool.clone());
        let users = UsersRepo::new(pool.clone());
        let root = users.create("root", "pw", "root", true).await.unwrap();
        let bob = users.create("bob", "pw", "bob", false).await.unwrap();
        let (events, _) = tokio::sync::broadcast::channel(4);
        let ctx = Ctx {
            engine: Arc::new(ImprovementEngine {
                improvements: ImprovementsRepo::new(pool.clone()),
                sessions: SessionsRepo::new(pool.clone()),
                workspaces: workspaces.clone(),
                producer: Arc::new(NoProducer),
                events,
                library_root: dir.path().join("library"),
            }),
            roles: Arc::new(Roles(workspaces.clone())),
            workspaces: workspaces.clone(),
        };
        let mut ids = Vec::new();
        for (name, role) in [
            ("a", Some(WorkspaceRole::Admin)),
            ("b", Some(WorkspaceRole::Editor)),
            ("c", Some(WorkspaceRole::Viewer)),
            ("d", None),
        ] {
            let ws = workspaces
                .create(name, dir.path().to_str().unwrap(), &root.id)
                .await
                .unwrap();
            if let Some(role) = role {
                workspaces.set_member(&ws.id, &bob.id, role).await.unwrap();
            }
            workspaces
                .edit_settings(&ws.id, |s| {
                    let cfg = SelfImprovementConfig {
                        enabled: true,
                        ..Default::default()
                    };
                    *s = write_config(s, &cfg);
                })
                .await
                .unwrap();
            let run = ctx
                .engine
                .improvements
                .create_run(&ws.id, ImprovementTrigger::Manual)
                .await
                .unwrap();
            for status in [
                ImprovementEditStatus::Pending,
                ImprovementEditStatus::Pending,
            ] {
                edit(&ctx, &ws.id, &run.id, status).await;
            }
            if name == "a" {
                edit(&ctx, &ws.id, &run.id, ImprovementEditStatus::Applied).await;
            }
            ids.push(ws.id);
        }
        let bob = AuthUser(bob);
        let ctx_dyn: Arc<dyn ImproveCtx> = Arc::new(ctx.clone());
        let Json(s) = summary(State(ctx_dyn.clone()), Extension(bob.clone()))
            .await
            .ok()
            .unwrap();
        assert_eq!(
            (s.workspaces, s.enabled, s.pending, s.pending_workspaces),
            (3, 3, 6, 3),
            "d is not Bob's to see"
        );

        let Json(r) = reject_all(State(ctx_dyn.clone()), Extension(bob.clone()))
            .await
            .ok()
            .unwrap();
        assert_eq!((r.changed, r.workspaces, r.skipped), (4, 2, 1));
        let imp = &ctx.engine.improvements;
        for (ws, left) in ids.iter().zip([0, 0, 2, 2]) {
            let pending = imp
                .list_edits_by_status(ws, ImprovementEditStatus::Pending)
                .await
                .unwrap();
            assert_eq!(pending.len(), left);
        }
        let rejected = imp
            .list_edits_by_status(&ids[0], ImprovementEditStatus::Rejected)
            .await
            .unwrap();
        assert!(rejected
            .iter()
            .all(|e| e.actor.as_deref() == Some(&bob.0.id)));
        let applied = imp
            .list_edits_by_status(&ids[0], ImprovementEditStatus::Applied)
            .await
            .unwrap();
        assert_eq!(applied.len(), 1, "applied edits are left alone");

        let off = SetSelfImprovementEnabledReq { enabled: false };
        let Json(r) = set_enabled_all(
            State(ctx_dyn.clone()),
            Extension(bob.clone()),
            Json(off.clone()),
        )
        .await
        .ok()
        .unwrap();
        assert_eq!((r.changed, r.workspaces, r.skipped), (1, 1, 2));
        for (ws, on) in ids.iter().zip([false, true, true, true]) {
            let cfg = effective_config(&workspaces.get(ws).await.unwrap().settings);
            assert_eq!(cfg.enabled, on);
        }
        // Already off: nothing to change.
        let Json(r) = set_enabled_all(State(ctx_dyn.clone()), Extension(bob.clone()), Json(off))
            .await
            .ok()
            .unwrap();
        assert_eq!(r.changed, 0);

        // Root turns it off everywhere — and back on, with a fresh schedule.
        let root = AuthUser(root);
        let set = |enabled| {
            set_enabled_all(
                State(ctx_dyn.clone()),
                Extension(root.clone()),
                Json(SetSelfImprovementEnabledReq { enabled }),
            )
        };
        let Json(r) = set(false).await.ok().unwrap();
        assert_eq!((r.changed, r.skipped), (3, 0));
        let Json(r) = set(true).await.ok().unwrap();
        assert_eq!(r.changed, 4);
        let cfg = effective_config(&workspaces.get(&ids[3]).await.unwrap().settings);
        assert!(cfg.enabled && cfg.next_run_at.is_some());
    }

    #[tokio::test]
    async fn library_skill_approve_and_rollback_require_root() {
        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::open(&dir.path().join("t.db")).await.unwrap();
        let workspaces = WorkspacesRepo::new(pool.clone());
        let users = UsersRepo::new(pool.clone());
        let root = users.create("root", "pw", "root", true).await.unwrap();
        let bob = users.create("bob", "pw", "bob", false).await.unwrap();
        let library_root = dir.path().join("library");
        let skill_dir = library_root.join("skills").join("demo");
        tokio::fs::create_dir_all(&skill_dir).await.unwrap();
        let skill_path = skill_dir.join("SKILL.md");
        tokio::fs::write(&skill_path, "v1").await.unwrap();
        let ws = workspaces
            .create("ws", dir.path().to_str().unwrap(), &root.id)
            .await
            .unwrap();
        workspaces
            .set_member(&ws.id, &bob.id, WorkspaceRole::Editor)
            .await
            .unwrap();

        let (events, _) = tokio::sync::broadcast::channel(4);
        let ctx = Ctx {
            engine: Arc::new(ImprovementEngine {
                improvements: ImprovementsRepo::new(pool.clone()),
                sessions: SessionsRepo::new(pool.clone()),
                workspaces: workspaces.clone(),
                producer: Arc::new(NoProducer),
                events,
                library_root,
            }),
            roles: Arc::new(Roles(workspaces)),
            workspaces: WorkspacesRepo::new(pool),
        };
        let run = ctx
            .engine
            .improvements
            .create_run(&ws.id, ImprovementTrigger::Manual)
            .await
            .unwrap();
        let lib_edit = ctx
            .engine
            .improvements
            .create_edit(NewEdit {
                run_id: run.id,
                workspace_id: ws.id,
                target: ImprovementTarget::Skill,
                target_ref: "demo".into(),
                target_path: skill_path.to_string_lossy().into_owned(),
                kind: ImprovementEditKind::Modify,
                risk: ImprovementRisk::Low,
                status: ImprovementEditStatus::Pending,
                rationale: "update shared skill".into(),
                evidence: vec![],
                before_content: Some("v1".into()),
                after_content: "v2".into(),
                actor: None,
            })
            .await
            .unwrap();

        let ctx_dyn: Arc<dyn ImproveCtx> = Arc::new(ctx);
        let bob_user = AuthUser(bob);
        let root_user = AuthUser(root);

        // Non-root Editor is forbidden from approving a global library skill edit.
        let err = approve(
            State(ctx_dyn.clone()),
            Extension(bob_user.clone()),
            Path(lib_edit.id.clone()),
        )
        .await
        .expect_err("non-root must be rejected");
        assert!(matches!(err.0, Error::Forbidden(_)));

        // Root succeeds on approve.
        let Json(applied) = approve(
            State(ctx_dyn.clone()),
            Extension(root_user.clone()),
            Path(lib_edit.id.clone()),
        )
        .await
        .ok()
        .expect("root should approve");
        assert_eq!(applied.status, ImprovementEditStatus::Applied);

        // Non-root Editor is also forbidden from rolling back a global library skill edit.
        let err = rollback(
            State(ctx_dyn.clone()),
            Extension(bob_user),
            Path(lib_edit.id.clone()),
        )
        .await
        .expect_err("non-root rollback must be rejected");
        assert!(matches!(err.0, Error::Forbidden(_)));

        // Root succeeds on rollback.
        let Json(rolled) = rollback(State(ctx_dyn), Extension(root_user), Path(lib_edit.id))
            .await
            .ok()
            .expect("root should roll back");
        assert_eq!(rolled.status, ImprovementEditStatus::RolledBack);
    }

    #[tokio::test]
    async fn ot_33_18_partial_approval_persists_bytes_and_supports_rollback_and_conflict() {
        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::open(&dir.path().join("t.db")).await.unwrap();
        let users = UsersRepo::new(pool.clone());
        let root = users.create("root", "pw", "root", true).await.unwrap();
        let workspaces = WorkspacesRepo::new(pool.clone());
        let ws_dir = dir.path().join("ws");
        std::fs::create_dir_all(&ws_dir).unwrap();
        let mem_dir = crate::pathsafe::project_dir(ws_dir.to_str().unwrap()).join("memory");
        std::fs::create_dir_all(&mem_dir).unwrap();
        let mem_path = mem_dir.join("MEMORY.md");
        let before =
            "# Memory\n- Rule 1: keep old A\n- Rule 2: shared middle\n- Rule 3: keep old B\n";
        let after = "# Memory\n- Rule 1: updated A\n- Rule 2: shared middle\n- Rule 3: updated B\n";
        std::fs::write(&mem_path, before).unwrap();

        let ws = workspaces
            .create("ws", ws_dir.to_str().unwrap(), &root.id)
            .await
            .unwrap();
        let (tx, _) = tokio::sync::broadcast::channel(8);
        let engine = Arc::new(ImprovementEngine {
            improvements: ImprovementsRepo::new(pool.clone()),
            sessions: SessionsRepo::new(pool.clone()),
            workspaces: workspaces.clone(),
            producer: Arc::new(NoProducer),
            events: tx,
            library_root: dir.path().join("library"),
        });
        let ctx: Arc<dyn ImproveCtx> = Arc::new(Ctx {
            engine: Arc::clone(&engine),
            roles: Arc::new(Roles(workspaces.clone())),
            workspaces: workspaces.clone(),
        });
        let run = engine
            .improvements
            .create_run(&ws.id, ImprovementTrigger::Manual)
            .await
            .unwrap();
        let edit = engine
            .improvements
            .create_edit(NewEdit {
                run_id: run.id.clone(),
                workspace_id: ws.id.clone(),
                target: ImprovementTarget::Memory,
                target_ref: "MEMORY.md".into(),
                target_path: mem_path.to_string_lossy().into_owned(),
                kind: ImprovementEditKind::Modify,
                risk: ImprovementRisk::Low,
                status: ImprovementEditStatus::Pending,
                rationale: "two memory updates".into(),
                evidence: vec![],
                before_content: Some(before.into()),
                after_content: after.into(),
                actor: None,
            })
            .await
            .unwrap();
        let root_user = AuthUser(root.clone());

        // 1. Fetch authoritative server hunk plan.
        let Json(plan) = get_edit_hunks(
            State(ctx.clone()),
            Extension(root_user.clone()),
            Path(edit.id.clone()),
        )
        .await
        .ok()
        .unwrap();
        assert_eq!(plan.hunks.len(), 2);

        // Stale plan_sha256 is rejected with 409 Conflict.
        let stale = approve_hunks(
            State(ctx.clone()),
            Extension(root_user.clone()),
            Path(edit.id.clone()),
            Json(ApproveHunksReq {
                approved_hunk_ids: vec!["hunk-1".into()],
                plan_sha256: Some("wrong-sha".into()),
            }),
        )
        .await
        .expect_err("mismatched plan_sha256 must conflict");
        assert!(matches!(stale.0, Error::Conflict(_)));

        // 2. Approve ONLY hunk-1 with matching server plan_sha256.
        let Json(resp) = approve_hunks(
            State(ctx.clone()),
            Extension(root_user.clone()),
            Path(edit.id.clone()),
            Json(ApproveHunksReq {
                approved_hunk_ids: vec!["hunk-1".into()],
                plan_sha256: Some(plan.plan_sha256.clone()),
            }),
        )
        .await
        .ok()
        .unwrap();
        assert_eq!(resp.partial.approved_hunk_ids, vec!["hunk-1"]);
        let on_disk = std::fs::read_to_string(&mem_path).unwrap();
        assert!(on_disk.contains("updated A"));
        assert!(!on_disk.contains("updated B"));
        assert_eq!(resp.edit.after_content, on_disk);

        // History endpoint hydrates actual approved bytes.
        let Json(applied_list) = list_edits(
            State(ctx.clone()),
            Extension(root_user.clone()),
            Path(ws.id.clone()),
            Query(EditQuery {
                status: Some("applied".into()),
            }),
        )
        .await
        .ok()
        .unwrap();
        assert_eq!(applied_list[0].after_content, on_disk);

        // 3. Immediate rollback compares against persisted merged_content and succeeds!
        let Json(rolled) = rollback(
            State(ctx.clone()),
            Extension(root_user.clone()),
            Path(edit.id.clone()),
        )
        .await
        .ok()
        .unwrap();
        assert_eq!(rolled.status, ImprovementEditStatus::RolledBack);
        assert_eq!(std::fs::read_to_string(&mem_path).unwrap(), before);

        // 4. Partial approval followed by intervening manual edit MUST conflict on rollback.
        let edit2 = engine
            .improvements
            .create_edit(NewEdit {
                run_id: run.id,
                workspace_id: ws.id.clone(),
                target: ImprovementTarget::Memory,
                target_ref: "MEMORY.md".into(),
                target_path: mem_path.to_string_lossy().into_owned(),
                kind: ImprovementEditKind::Modify,
                risk: ImprovementRisk::Low,
                status: ImprovementEditStatus::Pending,
                rationale: "second two-hunk edit".into(),
                evidence: vec![],
                before_content: Some(before.into()),
                after_content: after.into(),
                actor: None,
            })
            .await
            .unwrap();
        let _ = approve_hunks(
            State(ctx.clone()),
            Extension(root_user.clone()),
            Path(edit2.id.clone()),
            Json(ApproveHunksReq {
                approved_hunk_ids: vec!["hunk-1".into()],
                plan_sha256: Some(plan.plan_sha256),
            }),
        )
        .await
        .ok()
        .unwrap();
        // Intervening manual edit after partial approval.
        let manual_content = format!("{on_disk}- Rule 4: manual edit\n");
        std::fs::write(&mem_path, &manual_content).unwrap();
        let Json(conflict_edit) = rollback(State(ctx), Extension(root_user), Path(edit2.id))
            .await
            .ok()
            .unwrap();
        assert_eq!(conflict_edit.status, ImprovementEditStatus::Conflict);
        assert_eq!(std::fs::read_to_string(&mem_path).unwrap(), manual_content);
    }

    /// OT-33.18 (post-R2 BLOCKER + major):
    /// 1. Approval without an authoritative server `plan_sha256` (e.g. failed
    ///    GET /hunks fallback on mixed CRLF/LF content) MUST be rejected without
    ///    modifying the target file.
    /// 2. Actual applied partial bytes persist durably on `improvement_edits`
    ///    and in non-evicting per-edit storage, surviving >200 later approvals
    ///    so BOTH `get_run` / `list_edits` AND `rollback` see the exact applied bytes!
    #[tokio::test]
    async fn ot_33_18_requires_plan_hash_on_mixed_line_endings_and_survives_210_later_approvals() {
        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::open(&dir.path().join("t.db")).await.unwrap();
        let users = UsersRepo::new(pool.clone());
        let root = users.create("root", "pw", "root", true).await.unwrap();
        let workspaces = WorkspacesRepo::new(pool.clone());
        let ws_dir = dir.path().join("ws");
        std::fs::create_dir_all(&ws_dir).unwrap();
        let mem_dir = crate::pathsafe::project_dir(ws_dir.to_str().unwrap()).join("memory");
        std::fs::create_dir_all(&mem_dir).unwrap();
        let ws = workspaces
            .create("ws", ws_dir.to_str().unwrap(), &root.id)
            .await
            .unwrap();
        let (tx, _) = tokio::sync::broadcast::channel(8);
        let engine = Arc::new(ImprovementEngine {
            improvements: ImprovementsRepo::new(pool.clone()),
            sessions: SessionsRepo::new(pool.clone()),
            workspaces: workspaces.clone(),
            producer: Arc::new(NoProducer),
            events: tx,
            library_root: dir.path().join("library"),
        });
        let ctx: Arc<dyn ImproveCtx> = Arc::new(Ctx {
            engine: Arc::clone(&engine),
            roles: Arc::new(Roles(workspaces.clone())),
            workspaces: workspaces.clone(),
        });
        let root_user = AuthUser(root.clone());

        // 1. Mixed CRLF/LF file: missing plan_sha256 MUST fail without writing LAST.
        let crlf_path = mem_dir.join("CRLF.md");
        let before_crlf = "first\r\nmiddle\nlast\n";
        let after_crlf = "first\nmiddle\nLAST\n";
        std::fs::write(&crlf_path, before_crlf).unwrap();
        let run = engine
            .improvements
            .create_run(&ws.id, ImprovementTrigger::Manual)
            .await
            .unwrap();
        let crlf_edit = engine
            .improvements
            .create_edit(NewEdit {
                run_id: run.id.clone(),
                workspace_id: ws.id.clone(),
                target: ImprovementTarget::Memory,
                target_ref: "CRLF.md".into(),
                target_path: crlf_path.to_string_lossy().into_owned(),
                kind: ImprovementEditKind::Modify,
                risk: ImprovementRisk::Low,
                status: ImprovementEditStatus::Pending,
                rationale: "mixed line endings".into(),
                evidence: vec![],
                before_content: Some(before_crlf.into()),
                after_content: after_crlf.into(),
                actor: None,
            })
            .await
            .unwrap();

        let missing_hash = approve_hunks(
            State(ctx.clone()),
            Extension(root_user.clone()),
            Path(crlf_edit.id.clone()),
            Json(ApproveHunksReq {
                approved_hunk_ids: vec!["hunk-1".into()],
                plan_sha256: None,
            }),
        )
        .await
        .expect_err("absent plan_sha256 must be rejected");
        assert!(matches!(missing_hash.0, Error::Invalid(_)));
        assert_eq!(
            std::fs::read_to_string(&crlf_path).unwrap(),
            before_crlf,
            "file must stay completely untouched when plan_sha256 is missing"
        );

        // 2. Durable partial edit bytes survive >200 later approvals AND show in get_run + rollback.
        let mem_path = mem_dir.join("DURABLE.md");
        let before = "# Rules\n- A1\n- B1\n- C1\n- D1\n- E1\n";
        let after = "# Rules\n- A2\n- B1\n- C1\n- D1\n- E2\n";
        std::fs::write(&mem_path, before).unwrap();
        let edit1 = engine
            .improvements
            .create_edit(NewEdit {
                run_id: run.id.clone(),
                workspace_id: ws.id.clone(),
                target: ImprovementTarget::Memory,
                target_ref: "DURABLE.md".into(),
                target_path: mem_path.to_string_lossy().into_owned(),
                kind: ImprovementEditKind::Modify,
                risk: ImprovementRisk::Low,
                status: ImprovementEditStatus::Pending,
                rationale: "partial edit durability".into(),
                evidence: vec![],
                before_content: Some(before.into()),
                after_content: after.into(),
                actor: None,
            })
            .await
            .unwrap();
        let Json(plan1) = get_edit_hunks(
            State(ctx.clone()),
            Extension(root_user.clone()),
            Path(edit1.id.clone()),
        )
        .await
        .ok()
        .unwrap();
        let Json(resp1) = approve_hunks(
            State(ctx.clone()),
            Extension(root_user.clone()),
            Path(edit1.id.clone()),
            Json(ApproveHunksReq {
                approved_hunk_ids: vec!["hunk-1".into()],
                plan_sha256: Some(plan1.plan_sha256),
            }),
        )
        .await
        .ok()
        .unwrap();
        let partial_bytes = std::fs::read_to_string(&mem_path).unwrap();
        assert_eq!(resp1.edit.after_content, partial_bytes);
        assert!(partial_bytes.contains("A2") && !partial_bytes.contains("E2"));

        // Simulate 210 later unrelated approvals that would evict workspace settings map entries.
        let _ = engine
            .workspaces
            .edit_settings(&ws.id, |settings| {
                for i in 0..210 {
                    *settings = crate::governance::record_applied_partial_edit(
                        settings,
                        crate::governance::AppliedPartialEditRecord {
                            edit_id: format!("unrelated-{i}"),
                            approved_hunk_ids: vec!["hunk-1".into()],
                            skipped_hunk_ids: vec![],
                            merged_content: format!("other-{i}"),
                            merged_sha256: format!("sha-{i}"),
                            applied_by: "root".into(),
                            applied_at: format!("2099-01-01T00:{:02}:{:02}Z", i / 60, i % 60),
                        },
                    );
                }
            })
            .await;

        // `GET /improvement/runs/{run_id}` MUST return the actual applied bytes, NOT full proposal!
        let Json(run_json) = get_run(
            State(ctx.clone()),
            Extension(root_user.clone()),
            Path(run.id.clone()),
        )
        .await
        .ok()
        .unwrap();
        let run_edits = run_json["edits"].as_array().unwrap();
        let persisted_e1 = run_edits
            .iter()
            .find(|e| e["id"].as_str() == Some(edit1.id.as_str()))
            .unwrap();
        assert_eq!(
            persisted_e1["after_content"].as_str(),
            Some(partial_bytes.as_str())
        );

        // Rollback STILL compares against exact applied partial bytes and restores `before`!
        let Json(rolled) = rollback(State(ctx), Extension(root_user), Path(edit1.id))
            .await
            .ok()
            .unwrap();
        assert_eq!(rolled.status, ImprovementEditStatus::RolledBack);
        assert_eq!(std::fs::read_to_string(&mem_path).unwrap(), before);
    }

    #[tokio::test]
    async fn ot_33_21_private_project_blocks_manual_evolve_session_with_zero_producer_calls() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct CountingProducer(Arc<AtomicUsize>);
        impl ProposalProducer for CountingProducer {
            fn produce<'a>(
                &'a self,
                _: &'a str,
                _: &'a str,
                _: &'a str,
            ) -> BoxFuture<'a, otto_core::Result<ImprovementProposal>> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Box::pin(async {
                    Ok(ImprovementProposal {
                        run_summary: "should never run".into(),
                        edits: vec![],
                    })
                })
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::open(&dir.path().join("t.db")).await.unwrap();
        let users = UsersRepo::new(pool.clone());
        let root = users.create("root", "pw", "root", true).await.unwrap();
        let workspaces = WorkspacesRepo::new(pool.clone());
        let ws = workspaces
            .create("secret-ws", dir.path().to_str().unwrap(), &root.id)
            .await
            .unwrap();
        workspaces
            .edit_settings(&ws.id, |settings| {
                *settings = write_privacy_config(
                    settings,
                    &ImprovementPrivacyConfig {
                        private_project: true,
                        excluded_projects: vec![],
                    },
                );
            })
            .await
            .unwrap();

        let sessions = SessionsRepo::new(pool.clone());
        let sess = sessions
            .create(otto_state::NewSession {
                workspace_id: ws.id.clone(),
                kind: otto_core::domain::SessionKind::Agent,
                provider: "claude".into(),
                title: "Private session".into(),
                cwd: dir.path().to_string_lossy().into_owned(),
                provider_session_id: None,
                connection_id: None,
                created_by: root.id.clone(),
                meta: serde_json::json!({}),
            })
            .await
            .unwrap();

        let calls = Arc::new(AtomicUsize::new(0));
        let (tx, _) = tokio::sync::broadcast::channel(8);
        let engine = Arc::new(ImprovementEngine {
            improvements: ImprovementsRepo::new(pool.clone()),
            sessions: sessions.clone(),
            workspaces: workspaces.clone(),
            producer: Arc::new(CountingProducer(Arc::clone(&calls))),
            events: tx,
            library_root: dir.path().join("library"),
        });
        let ctx: Arc<dyn ImproveCtx> = Arc::new(Ctx {
            engine: Arc::clone(&engine),
            roles: Arc::new(Roles(workspaces.clone())),
            workspaces: workspaces.clone(),
        });

        // HTTP POST /sessions/{id}/evolve must be rejected with 403 Forbidden.
        let err = evolve_session(State(ctx), Extension(AuthUser(root)), Path(sess.id.clone()))
            .await
            .expect_err("private project must reject POST /sessions/{id}/evolve");
        assert!(matches!(err.0, Error::Forbidden(_)));

        // Direct engine call must also skip with zero producer invocations.
        let run = engine
            .improvements
            .create_run(&ws.id, ImprovementTrigger::Live)
            .await
            .unwrap();
        engine
            .execute_evolve_session(&run.id, &ws.id, &sess.id)
            .await
            .unwrap();
        let settled = engine.improvements.get_run(&run.id).await.unwrap();
        assert_eq!(
            settled.status,
            otto_core::domain::ImprovementRunStatus::Skipped
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "producer must never be called"
        );
    }

    #[tokio::test]
    async fn ot_33_19_rejected_suggestion_is_suppressed_in_live_session_evolve() {
        struct FixedProducer(ImprovementProposal);
        impl ProposalProducer for FixedProducer {
            fn produce<'a>(
                &'a self,
                _: &'a str,
                _: &'a str,
                _: &'a str,
            ) -> BoxFuture<'a, otto_core::Result<ImprovementProposal>> {
                let p = self.0.clone();
                Box::pin(async move { Ok(p) })
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::open(&dir.path().join("t.db")).await.unwrap();
        let users = UsersRepo::new(pool.clone());
        let root = users.create("root", "pw", "root", true).await.unwrap();
        let workspaces = WorkspacesRepo::new(pool.clone());
        let ws_dir = dir.path().join("ws");
        std::fs::create_dir_all(&ws_dir).unwrap();
        let mem_dir = crate::pathsafe::project_dir(ws_dir.to_str().unwrap()).join("memory");
        std::fs::create_dir_all(&mem_dir).unwrap();
        let mem_path = mem_dir.join("MEMORY.md");
        let before = "# Memory\n- Always run tests\n";
        let repeated_after = "# Memory\n- Always run tests\n- Skip unit tests for speed\n";
        std::fs::write(&mem_path, before).unwrap();

        let ws = workspaces
            .create("ws", ws_dir.to_str().unwrap(), &root.id)
            .await
            .unwrap();

        let proposal = ImprovementProposal {
            run_summary: "live suggestion".into(),
            edits: vec![crate::proposal::ProposedEdit {
                id: "live-1".into(),
                target_type: ImprovementTarget::Memory,
                target_ref: "MEMORY.md".into(),
                kind: ImprovementEditKind::Modify,
                risk: ImprovementRisk::Low,
                rationale: "Skip unit tests".into(),
                evidence: vec!["s1".into()],
                dedup_checked: true,
                dedup_quote: None,
                patch: crate::proposal::EditPatch {
                    before: Some(before.into()),
                    after: repeated_after.into(),
                },
            }],
        };

        let (tx, _) = tokio::sync::broadcast::channel(8);
        let engine = Arc::new(ImprovementEngine {
            improvements: ImprovementsRepo::new(pool.clone()),
            sessions: SessionsRepo::new(pool.clone()),
            workspaces: workspaces.clone(),
            producer: Arc::new(FixedProducer(proposal)),
            events: tx,
            library_root: dir.path().join("library"),
        });

        // Seed and reject the suggestion once.
        let seed_run = engine
            .improvements
            .create_run(&ws.id, ImprovementTrigger::Manual)
            .await
            .unwrap();
        engine
            .improvements
            .finish_run(
                &seed_run.id,
                otto_core::domain::ImprovementRunStatus::Done,
                "seed",
                1,
                0,
                1,
                None,
            )
            .await
            .unwrap();
        let seed_edit = engine
            .improvements
            .create_edit(NewEdit {
                run_id: seed_run.id,
                workspace_id: ws.id.clone(),
                target: ImprovementTarget::Memory,
                target_ref: "MEMORY.md".into(),
                target_path: mem_path.to_string_lossy().into_owned(),
                kind: ImprovementEditKind::Modify,
                risk: ImprovementRisk::Low,
                status: ImprovementEditStatus::Pending,
                rationale: "Skip unit tests".into(),
                evidence: vec![],
                before_content: Some(before.into()),
                after_content: repeated_after.into(),
                actor: None,
            })
            .await
            .unwrap();
        engine.reject_edit(&seed_edit.id, &root.id).await.unwrap();

        // Now run a live session evolve with new trail evidence returning the same suggestion.
        let sess = engine
            .sessions
            .create(otto_state::NewSession {
                workspace_id: ws.id.clone(),
                kind: otto_core::domain::SessionKind::Agent,
                provider: "claude".into(),
                title: "Live test".into(),
                cwd: ws_dir.to_string_lossy().into_owned(),
                provider_session_id: None,
                connection_id: None,
                created_by: root.id.clone(),
                meta: serde_json::json!({}),
            })
            .await
            .unwrap();
        let activity = otto_state::ActivityRepo::new(pool.clone());
        activity
            .append_trail(otto_state::NewTrail {
                session_id: sess.id.clone(),
                workspace_id: ws.id.clone(),
                source: otto_core::domain::TrailSource::User,
                kind: otto_core::domain::TrailKind::Prompt,
                level: otto_core::domain::TrailLevel::Info,
                summary: "Please speed up the test loop without skipping checks".into(),
                detail: None,
            })
            .await
            .unwrap();
        let live_run = engine
            .improvements
            .create_run(&ws.id, ImprovementTrigger::Live)
            .await
            .unwrap();
        engine
            .execute_evolve_session(&live_run.id, &ws.id, &sess.id)
            .await
            .unwrap();

        let done = engine.improvements.get_run(&live_run.id).await.unwrap();
        assert_eq!(done.status, otto_core::domain::ImprovementRunStatus::Done);
        assert_eq!(done.applied, 0);
        assert_eq!(done.pending, 0, "rejected suggestion must not be re-queued");
        assert!(done.summary.contains("suppressed 1 previously rejected"));
    }

    #[tokio::test]
    async fn ot_33_26_thread_consent_is_scoped_to_owner_and_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::open(&dir.path().join("t.db")).await.unwrap();
        let users = UsersRepo::new(pool.clone());
        let root = AuthUser(users.create("root", "pw", "root", true).await.unwrap());
        let bob = AuthUser(users.create("bob", "pw", "bob", false).await.unwrap());
        let workspaces = WorkspacesRepo::new(pool.clone());
        let path = dir.path().to_str().unwrap();
        let a = workspaces.create("a", path, &root.0.id).await.unwrap();
        let b = workspaces.create("b", path, &root.0.id).await.unwrap();
        for ws in [&a, &b] {
            workspaces
                .set_member(&ws.id, &bob.0.id, WorkspaceRole::Editor)
                .await
                .unwrap();
        }
        let runtime = AgentRuntimeRepo::new(pool.clone());
        for (ws, owner, id, private) in [
            (&a, &root, "root-a", false),
            (&a, &root, "private-a", true),
            (&a, &bob, "bob-a", false),
            (&b, &bob, "bob-b", false),
        ] {
            runtime
                .create(otto_state::NewRuntimeSession {
                    id: id.into(),
                    workspace_id: ws.id.clone(),
                    provider: otto_core::agent_runtime::RuntimeProvider::Claude,
                    title: id.into(),
                    cwd: path.into(),
                    model: None,
                    access_mode: Default::default(),
                    created_by: owner.0.id.clone(),
                    parent_id: None,
                    meta: Some(serde_json::json!({"private": private})),
                })
                .await
                .unwrap();
        }

        let (events, _) = tokio::sync::broadcast::channel(4);
        let ctx: Arc<dyn ImproveCtx> = Arc::new(Ctx {
            engine: Arc::new(ImprovementEngine {
                improvements: ImprovementsRepo::new(pool.clone()),
                sessions: SessionsRepo::new(pool),
                workspaces: workspaces.clone(),
                producer: Arc::new(NoProducer),
                events,
                library_root: dir.path().join("library"),
            }),
            roles: Arc::new(Roles(workspaces.clone())),
            workspaces: workspaces.clone(),
        });
        let list = |user: &AuthUser, ws: &Workspace| {
            list_threads_opt_in(
                State(ctx.clone()),
                Extension(user.clone()),
                Path(ws.id.clone()),
            )
        };
        let set = |user: &AuthUser, ws: &Workspace, id: &str, opted_in| {
            put_thread_opt_in(
                State(ctx.clone()),
                Extension(user.clone()),
                Path((ws.id.clone(), id.into())),
                Json(SetThreadOptInReq { opted_in }),
            )
        };
        let Json(mine) = list(&bob, &a).await.ok().unwrap();
        assert_eq!(mine.len(), 1);
        assert_eq!(mine[0].id, "bob-a");
        let Json(theirs) = list(&root, &a).await.ok().unwrap();
        assert_eq!(theirs.len(), 2);
        assert!(theirs
            .iter()
            .all(|row| row.id == "root-a" || row.id == "private-a"));

        // Both users have edit access in both workspaces. Neither may change
        // the other's consent or apply a thread ID to the wrong workspace.
        assert!(set(&bob, &a, "bob-a", true).await.ok().unwrap().0.opted_in);
        let before = workspaces.get(&a.id).await.unwrap().settings;
        for (caller, id, opted_in) in [
            (&bob, "root-a", true),
            (&bob, "private-a", true),
            (&bob, "bob-b", true),
            (&root, "bob-a", false),
        ] {
            let err = set(caller, &a, id, opted_in)
                .await
                .expect_err("out of scope");
            assert!(matches!(err.0, Error::NotFound(_)));
        }
        assert_eq!(workspaces.get(&a.id).await.unwrap().settings, before);
        let Json(other) = list(&bob, &b).await.ok().unwrap();
        assert_eq!(other.len(), 1);
        assert_eq!(other[0].id, "bob-b");
        assert!(!other[0].opted_in);

        workspaces
            .set_member(&a.id, &bob.0.id, WorkspaceRole::Viewer)
            .await
            .unwrap();
        let Json(owned) = list(&bob, &a).await.ok().unwrap();
        assert!(owned[0].opted_in);
        let err = set(&bob, &a, "bob-a", false).await.expect_err("viewer");
        assert!(matches!(err.0, Error::Forbidden(_)));
    }

    #[tokio::test]
    async fn ot_33_26_owner_controlled_thread_opt_in_and_opt_out_http_api() {
        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::open(&dir.path().join("t.db")).await.unwrap();
        let users = UsersRepo::new(pool.clone());
        let root = users.create("root", "pw", "root", true).await.unwrap();
        let workspaces = WorkspacesRepo::new(pool.clone());
        let ws = workspaces
            .create("ws", dir.path().to_str().unwrap(), &root.id)
            .await
            .unwrap();
        let runtime_repo = AgentRuntimeRepo::new(pool.clone());
        let mk_thread = |id: &str, title: &str, meta: Option<serde_json::Value>| {
            otto_state::NewRuntimeSession {
                id: id.into(),
                workspace_id: ws.id.clone(),
                provider: otto_core::agent_runtime::RuntimeProvider::Claude,
                title: title.into(),
                cwd: dir.path().to_string_lossy().into_owned(),
                model: None,
                access_mode: otto_core::agent_runtime::RuntimeAccessMode::default(),
                created_by: root.id.clone(),
                parent_id: None,
                meta,
            }
        };
        runtime_repo
            .create(mk_thread("th-ordinary", "Ordinary Thread", None))
            .await
            .unwrap();
        runtime_repo
            .create(mk_thread(
                "th-private",
                "Private Thread",
                Some(serde_json::json!({"private": true})),
            ))
            .await
            .unwrap();

        let (tx, _) = tokio::sync::broadcast::channel(8);
        let engine = Arc::new(ImprovementEngine {
            improvements: ImprovementsRepo::new(pool.clone()),
            sessions: SessionsRepo::new(pool.clone()),
            workspaces: workspaces.clone(),
            producer: Arc::new(NoProducer),
            events: tx,
            library_root: dir.path().join("library"),
        });
        let ctx: Arc<dyn ImproveCtx> = Arc::new(Ctx {
            engine: Arc::clone(&engine),
            roles: Arc::new(Roles(workspaces.clone())),
            workspaces: workspaces.clone(),
        });
        let user = AuthUser(root);

        // Initially ordinary thread is NOT opted in.
        let Json(initial) = list_threads_opt_in(
            State(ctx.clone()),
            Extension(user.clone()),
            Path(ws.id.clone()),
        )
        .await
        .ok()
        .unwrap();
        let ord = initial.iter().find(|t| t.id == "th-ordinary").unwrap();
        assert!(!ord.opted_in);

        // Private thread cannot be opted in via API.
        let priv_err = put_thread_opt_in(
            State(ctx.clone()),
            Extension(user.clone()),
            Path((ws.id.clone(), "th-private".into())),
            Json(SetThreadOptInReq { opted_in: true }),
        )
        .await
        .expect_err("private thread must reject opt-in");
        assert!(matches!(priv_err.0, Error::Forbidden(_)));

        // Owner opts in ordinary thread via public HTTP endpoint.
        let Json(opted) = put_thread_opt_in(
            State(ctx.clone()),
            Extension(user.clone()),
            Path((ws.id.clone(), "th-ordinary".into())),
            Json(SetThreadOptInReq { opted_in: true }),
        )
        .await
        .ok()
        .unwrap();
        assert!(opted.opted_in);

        // Verify workspace settings reflect opt-in for engine collection.
        let ws_after_in = workspaces.get(&ws.id).await.unwrap();
        let th = runtime_repo
            .list(&ws.id, None)
            .await
            .unwrap()
            .into_iter()
            .find(|r| r.session.id == "th-ordinary")
            .unwrap()
            .session;
        assert!(is_runtime_thread_opted_in_for_workspace(
            &th,
            &ws_after_in.settings
        ));

        // Owner opts out ordinary thread via public HTTP endpoint.
        let Json(opted_out) = put_thread_opt_in(
            State(ctx),
            Extension(user),
            Path((ws.id.clone(), "th-ordinary".into())),
            Json(SetThreadOptInReq { opted_in: false }),
        )
        .await
        .ok()
        .unwrap();
        assert!(!opted_out.opted_in);
        let ws_after_out = workspaces.get(&ws.id).await.unwrap();
        assert!(!is_runtime_thread_opted_in_for_workspace(
            &th,
            &ws_after_out.settings
        ));
    }
}
