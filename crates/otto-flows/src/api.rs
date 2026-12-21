use std::sync::Arc;

use axum::{
    Extension, Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, patch, post, put},
};
use otto_core::{
    Error, Id, Result,
    api::Problem,
    auth::{AuthContext, AuthUser, RoleChecker},
    cancel_signal::CancelSignal,
    domain::{User, WorkspaceRole},
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::heavy_lock::{
    AcquireHeavyLockReq, HeavyLockLease, HeavyLockStatus, ReleaseHeavyLockReq,
};
use crate::presets;
use crate::service::FlowsService;
use crate::types::*;

#[async_trait::async_trait]
pub trait FlowsCtx: Send + Sync + 'static {
    fn flows(&self) -> &Arc<FlowsService>;
    fn roles(&self) -> &Arc<dyn RoleChecker>;
    /// The host's registered repositories; `None` turns pull requests off.
    fn git(&self) -> Option<&dyn otto_git::GitCtx> {
        None
    }
    /// The Otto repository registered at Git root `root` that `user` may
    /// open pull requests in; `None` when there is none.
    async fn flow_repo(&self, user: &User, root: &std::path::Path) -> Result<Option<FlowRepo>> {
        let Some(git) = self.git() else {
            return Ok(None);
        };
        let Some(repo) = git
            .store()
            .get_repo_by_path(&root.to_string_lossy())
            .await?
        else {
            return Ok(None);
        };
        if self
            .roles()
            .check(user, &repo.workspace_id, WorkspaceRole::Editor)
            .await
            .is_err()
        {
            return Ok(None);
        }
        let default_branch = otto_git::LocalGit::new(&repo.path)
            .default_branch()
            .await
            .unwrap_or_else(|| "main".into());
        Ok(Some(FlowRepo {
            id: repo.id,
            name: repo.name,
            default_branch,
        }))
    }
    /// Push `req.source_branch` from `checkout` and open the pull request:
    /// its number and URL. `replace`: an earlier attempt pushed this
    /// flow-owned branch, so push it with a lease.
    async fn open_flow_pr(
        &self,
        user: &User,
        repo_id: &Id,
        checkout: &std::path::Path,
        req: &otto_core::api::CreatePrReq,
        replace: bool,
    ) -> Result<(u64, String)> {
        let Some(git) = self.git() else {
            return Err(Error::Conflict(
                "pull requests are not available here".into(),
            ));
        };
        // flow_repo checked the Editor role in this request.
        let repo = git.store().get_repo(repo_id).await?;
        let user = AuthUser(user.clone());
        let pr =
            otto_git::http::push_and_create_pr(git, &user, &repo, checkout, req, replace).await?;
        Ok((pr.number, pr.url))
    }
    /// Run a flow `api` check's `requests` through the API client against
    /// `base_url` as `user`: saved as the automation `automation` (the check's
    /// earlier `automation_id` when it has one) in the collection `collection`
    /// and recorded as an automation run attributed
    /// to flow run `flow_run`. Returns the run as stored.
    #[allow(clippy::too_many_arguments)]
    async fn run_api_check(
        &self,
        _user: &User,
        _wid: &Id,
        _flow_run: &Id,
        _collection: &str,
        _automation: &str,
        _automation_id: Option<&Id>,
        _requests: &[CheckRequest],
        _base_url: &str,
    ) -> Result<otto_core::api::ApiAutomationRun> {
        Err(Error::Conflict("API checks are not available here".into()))
    }
}

/// A registered repository a flow's pull request can target.
pub struct FlowRepo {
    pub id: Id,
    pub name: String,
    pub default_branch: String,
}

pub fn api_router(ctx: Arc<dyn FlowsCtx>) -> Router {
    Router::new()
        .route(
            "/thread-flows/presets",
            get(list_presets).post(create_preset),
        )
        .route(
            "/thread-flows/presets/{id}",
            put(update_preset).delete(delete_preset),
        )
        .route("/workspaces/{wid}/thread-flows", get(list_runs))
        .route(
            "/workspaces/{wid}/thread-flows/start",
            // Up to 20 MiB of attachments, base64.
            post(start).layer(axum::extract::DefaultBodyLimit::max(28 * 1024 * 1024)),
        )
        .route("/thread-flows/{run_id}/attachments/{n}", get(attachment))
        .route("/thread-flows/{run_id}", get(snapshot))
        .route("/thread-flows/{run_id}/control", post(control))
        .route("/thread-flows/{run_id}/directions", post(direct))
        .route(
            "/thread-flows/{run_id}/questions/{qid}/answer",
            post(answer),
        )
        .route("/thread-flows/{run_id}/tasks/{tid}", patch(update_task))
        .route("/thread-flows/{run_id}/checks", post(add_check))
        .route("/thread-flows/{run_id}/checks/{cid}", patch(update_check))
        .route(
            "/thread-flows/{run_id}/checks/{cid}/evidence/{round}/{name}",
            get(evidence_file),
        )
        .route("/thread-flows/checks/{cid}/api-run", post(run_api_check))
        .route("/thread-flows/{run_id}/pull-request", post(pull_request))
        .route("/thread-flows/{run_id}/findings", post(report_finding))
        .route(
            "/thread-flows/{run_id}/findings/{fid}",
            patch(update_finding),
        )
        .route("/thread-flows/{run_id}/insights", get(run_insights))
        .route("/thread-flows/{run_id}/replan", post(scoped_replan))
        .route(
            "/thread-flows/{run_id}/direction-change/preview",
            post(direction_change_preview),
        )
        .route(
            "/thread-flows/{run_id}/contest-verdict",
            post(contest_verdict),
        )
        .route(
            "/thread-flows/{run_id}/checks/{cid}/defer",
            post(defer_check),
        )
        .route(
            "/thread-flows/{run_id}/checks/{cid}/repro",
            post(save_minimal_repro),
        )
        .route(
            "/thread-flows/{run_id}/line-attribution",
            get(line_attribution),
        )
        .route("/thread-flows/{run_id}/compact-report", get(compact_report))
        .route("/thread-flows/heavy-lock/acquire", post(acquire))
        .route("/thread-flows/heavy-lock/release", post(release))
        .route("/thread-flows/heavy-lock/status", get(heavy_status))
        .merge(crate::security::router())
        .with_state(ctx)
}

pub(crate) struct ApiError(Error);

impl From<Error> for ApiError {
    fn from(error: Error) -> Self {
        Self(error)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        use Error::*;
        let status = match &self.0 {
            NotFound(_) => StatusCode::NOT_FOUND,
            Unauthorized => StatusCode::UNAUTHORIZED,
            Forbidden(_) => StatusCode::FORBIDDEN,
            Conflict(_) => StatusCode::CONFLICT,
            Invalid(_) => StatusCode::BAD_REQUEST,
            PayloadTooLarge(_) => StatusCode::PAYLOAD_TOO_LARGE,
            UnsupportedMedia(_) => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Upstream(_) => StatusCode::BAD_GATEWAY,
            Internal(_) => {
                tracing::error!(error = %self.0, "Thread Flows HTTP");
                StatusCode::INTERNAL_SERVER_ERROR
            }
        };
        (
            status,
            Json(Problem {
                code: self.0.code().into(),
                message: self.0.public_message(),
            }),
        )
            .into_response()
    }
}

pub(crate) type ApiResult<T> = std::result::Result<T, ApiError>;

#[derive(Default, Deserialize)]
struct WorkspaceQuery {
    workspace_id: Option<Id>,
}

async fn workspace(
    ctx: &dyn FlowsCtx,
    user: &User,
    auth: Option<&AuthContext>,
    id: &Id,
    role: WorkspaceRole,
) -> Result<()> {
    // Scratch has implicit membership for every account. Its interactive
    // Threads enforce creator ownership, whereas flows have workspace visibility.
    if id == otto_core::domain::SCRATCH_WORKSPACE_ID && !user.is_root {
        return Err(Error::Forbidden(
            "Thread Flows require a project workspace".into(),
        ));
    }
    if auth.is_some_and(AuthContext::is_scoped) {
        return Err(Error::Forbidden(
            "session share credentials cannot access Thread Flows".into(),
        ));
    }
    if auth
        .and_then(|a| a.mcp_scope.as_ref())
        .and_then(|s| s.workspace_id.as_ref())
        .is_some_and(|pin| pin != id)
    {
        return Err(Error::Forbidden(
            "credential is scoped to another workspace".into(),
        ));
    }
    ctx.roles().check(user, id, role).await
}

pub(crate) async fn run_access(
    ctx: &dyn FlowsCtx,
    user: &User,
    auth: Option<&AuthContext>,
    id: &str,
    role: WorkspaceRole,
) -> Result<Id> {
    let service = ctx.flows();
    service.initialize().await?;
    let wid = service.store.workspace_for_run(id).await?;
    workspace(ctx, user, auth, &wid, role).await?;
    Ok(wid)
}

async fn scoped_run_access(
    ctx: &dyn FlowsCtx,
    user: &User,
    auth: Option<&AuthContext>,
    id: &str,
    role: WorkspaceRole,
    expected: Option<&Id>,
) -> Result<()> {
    let actual = run_access(ctx, user, auth, id, role).await?;
    if expected.is_some_and(|id| id != &actual) {
        return Err(Error::Forbidden(
            "run belongs to a different workspace".into(),
        ));
    }
    Ok(())
}

async fn write_preset(
    ctx: &dyn FlowsCtx,
    user: &User,
    auth: Option<&AuthContext>,
    ws: Option<&Id>,
) -> Result<()> {
    match ws {
        Some(wid) => workspace(ctx, user, auth, wid, WorkspaceRole::Editor).await,
        None if user.is_root
            && auth.is_none_or(|a| {
                !a.is_scoped()
                    && a.managed_session_id.is_none()
                    && !a.mcp_internal
                    && a.mcp_scope
                        .as_ref()
                        .is_none_or(|s| s.workspace_id.is_none())
            }) =>
        {
            Ok(())
        }
        None => Err(Error::Forbidden(
            "only the root user can change global presets".into(),
        )),
    }
}

async fn list_presets(
    State(ctx): State<Arc<dyn FlowsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Query(q): Query<WorkspaceQuery>,
) -> ApiResult<Json<Value>> {
    if auth.as_deref().is_some_and(AuthContext::is_scoped) {
        return Err(Error::Forbidden(
            "session share credentials cannot access Thread Flows".into(),
        )
        .into());
    }
    let wid = q
        .workspace_id
        .as_ref()
        .or_else(|| auth.as_ref()?.mcp_scope.as_ref()?.workspace_id.as_ref());
    if let Some(wid) = wid {
        workspace(&*ctx, &user, auth.as_deref(), wid, WorkspaceRole::Viewer).await?;
    }
    let service = ctx.flows();
    service.initialize().await?;
    Ok(Json(
        json!({"presets": presets::list(&service.store, wid.map(String::as_str)).await?}),
    ))
}

async fn create_preset(
    State(ctx): State<Arc<dyn FlowsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Json(req): Json<CreateFlowPresetReq>,
) -> ApiResult<(StatusCode, Json<FlowPreset>)> {
    write_preset(&*ctx, &user, auth.as_deref(), req.workspace_id.as_ref()).await?;
    let service = ctx.flows();
    service.initialize().await?;
    let _write = service.preset_writes.lock().await;
    Ok((
        StatusCode::CREATED,
        Json(presets::create(&service.store, &user.id, req).await?),
    ))
}

async fn update_preset(
    State(ctx): State<Arc<dyn FlowsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<Id>,
    Json(req): Json<UpdateFlowPresetReq>,
) -> ApiResult<Json<FlowPreset>> {
    let service = ctx.flows();
    service.initialize().await?;
    let _write = service.preset_writes.lock().await;
    let preset = if presets::is_builtin(&id) {
        write_preset(&*ctx, &user, auth.as_deref(), req.workspace_id.as_ref()).await?;
        presets::resolve(&service.store, req.workspace_id.as_deref(), &id).await?
    } else {
        let row = service.store.preset(&id).await?;
        if row.builtin {
            return Err(Error::NotFound("preset".into()).into());
        }
        write_preset(&*ctx, &user, auth.as_deref(), row.workspace_id.as_ref()).await?;
        if req
            .workspace_id
            .as_ref()
            .is_some_and(|id| row.workspace_id.as_ref() != Some(id))
        {
            return Err(Error::Invalid(
                "workspace_id does not match the custom preset's workspace".into(),
            )
            .into());
        }
        row
    };
    Ok(Json(
        presets::update(&service.store, preset, &user.id, req).await?,
    ))
}

async fn delete_preset(
    State(ctx): State<Arc<dyn FlowsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<Id>,
    Query(q): Query<WorkspaceQuery>,
) -> ApiResult<Json<Value>> {
    let service = ctx.flows();
    service.initialize().await?;
    let _write = service.preset_writes.lock().await;
    let preset = if presets::is_builtin(&id) {
        write_preset(&*ctx, &user, auth.as_deref(), q.workspace_id.as_ref()).await?;
        presets::resolve(&service.store, q.workspace_id.as_deref(), &id).await?
    } else {
        let row = service.store.preset(&id).await?;
        if row.builtin {
            return Err(Error::NotFound("preset".into()).into());
        }
        write_preset(&*ctx, &user, auth.as_deref(), row.workspace_id.as_ref()).await?;
        row
    };
    let reset = presets::delete(&service.store, preset, q.workspace_id.as_deref()).await?;
    Ok(Json(json!({"deleted": true, "reset_builtin": reset})))
}

async fn list_runs(
    State(ctx): State<Arc<dyn FlowsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path(wid): Path<Id>,
    Query(q): Query<ListRuns>,
) -> ApiResult<Json<Value>> {
    workspace(&*ctx, &user, auth.as_deref(), &wid, WorkspaceRole::Viewer).await?;
    ctx.flows().initialize().await?;
    Ok(Json(json!({"runs":ctx.flows().store.runs(&wid, q).await?})))
}

async fn start(
    State(ctx): State<Arc<dyn FlowsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path(wid): Path<Id>,
    Json(mut req): Json<StartThreadFlowReq>,
) -> ApiResult<(StatusCode, Json<FlowRunSnapshot>)> {
    workspace(&*ctx, &user, auth.as_deref(), &wid, WorkspaceRole::Editor).await?;
    req.cwd = checkout_scope(&ctx.flows().store.pool, &wid, &req.cwd).await?;
    let person = auth.as_deref().is_some_and(AuthContext::is_person);
    Ok((
        StatusCode::CREATED,
        Json(ctx.flows().start_by(wid, user.id, req, person).await?),
    ))
}

pub(crate) async fn checkout_scope(
    pool: &otto_state::DbPool,
    wid: &Id,
    cwd: &str,
) -> Result<String> {
    let ws = otto_state::WorkspacesRepo::new(pool.clone())
        .get(wid)
        .await?;
    let root = tokio::fs::canonicalize(&ws.root_path)
        .await
        .map_err(|_| Error::Invalid("workspace directory is unavailable".into()))?;
    confined_checkout(&root, cwd).await
}

pub(crate) async fn confined_checkout(root: &std::path::Path, cwd: &str) -> Result<String> {
    if !std::path::Path::new(cwd).is_absolute() {
        return Err(Error::Invalid(
            "flow directory must be an absolute path".into(),
        ));
    }
    let cwd = tokio::fs::canonicalize(cwd)
        .await
        .map_err(|_| Error::Invalid("flow directory is unavailable".into()))?;
    if !cwd.is_dir() {
        return Err(Error::Invalid("flow directory must be a directory".into()));
    }
    // The Git root may sit above the workspace (a monorepo opened at a
    // package): the flow's ownership is confined to its own folder anyway.
    if !cwd.starts_with(root)
        || cwd.strip_prefix(root).is_ok_and(|relative| {
            relative.components().any(|part| {
                part.as_os_str()
                    .to_str()
                    .is_some_and(|name| name.eq_ignore_ascii_case(".git"))
            })
        })
    {
        return Err(Error::Forbidden(
            "flow checkout must be within the workspace".into(),
        ));
    }
    cwd.into_os_string()
        .into_string()
        .map_err(|_| Error::Invalid("flow directory must be UTF-8".into()))
}

async fn snapshot(
    State(ctx): State<Arc<dyn FlowsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path(run): Path<Id>,
    Query(scope): Query<WorkspaceQuery>,
) -> ApiResult<Json<FlowRunSnapshot>> {
    scoped_run_access(
        &*ctx,
        &user,
        auth.as_deref(),
        &run,
        WorkspaceRole::Viewer,
        scope.workspace_id.as_ref(),
    )
    .await?;
    Ok(Json(ctx.flows().snapshot(&run).await?))
}

async fn direct(
    State(ctx): State<Arc<dyn FlowsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path(run): Path<Id>,
    Query(scope): Query<WorkspaceQuery>,
    Json(req): Json<DirectFlowReq>,
) -> ApiResult<Json<FlowRunSnapshot>> {
    scoped_run_access(
        &*ctx,
        &user,
        auth.as_deref(),
        &run,
        WorkspaceRole::Editor,
        scope.workspace_id.as_ref(),
    )
    .await?;
    if !auth.as_deref().is_some_and(AuthContext::is_human) {
        return Err(Error::Forbidden("only a signed-in person can redirect a flow".into()).into());
    }
    Ok(Json(ctx.flows().direct(&run, &user.id, req).await?))
}

async fn control(
    State(ctx): State<Arc<dyn FlowsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path(run): Path<Id>,
    Query(scope): Query<WorkspaceQuery>,
    Json(req): Json<ControlFlowReq>,
) -> ApiResult<Json<FlowRunSnapshot>> {
    scoped_run_access(
        &*ctx,
        &user,
        auth.as_deref(),
        &run,
        WorkspaceRole::Editor,
        scope.workspace_id.as_ref(),
    )
    .await?;
    if req.action == ControlAction::Resume {
        let stored = ctx.flows().store.run(&run).await?;
        let cwd =
            checkout_scope(&ctx.flows().store.pool, &stored.workspace_id, &stored.cwd).await?;
        if cwd != stored.cwd {
            return Err(
                Error::Conflict("the flow directory changed since it was selected".into()).into(),
            );
        }
    }
    Ok(Json(ctx.flows().control(&run, req).await?))
}

async fn answer(
    State(ctx): State<Arc<dyn FlowsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path((run, q)): Path<(Id, Id)>,
    Query(scope): Query<WorkspaceQuery>,
    Json(req): Json<AnswerFlowQuestionReq>,
) -> ApiResult<Json<ThreadFlowQuestion>> {
    scoped_run_access(
        &*ctx,
        &user,
        auth.as_deref(),
        &run,
        WorkspaceRole::Editor,
        scope.workspace_id.as_ref(),
    )
    .await?;
    Ok(Json(ctx.flows().answer(&run, &q, &user.id, req).await?))
}

async fn update_task(
    State(ctx): State<Arc<dyn FlowsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path((run, task)): Path<(Id, Id)>,
    Query(scope): Query<WorkspaceQuery>,
    Json(req): Json<UpdateFlowTaskReq>,
) -> ApiResult<Json<ThreadFlowTask>> {
    scoped_run_access(
        &*ctx,
        &user,
        auth.as_deref(),
        &run,
        WorkspaceRole::Editor,
        scope.workspace_id.as_ref(),
    )
    .await?;
    Ok(Json(ctx.flows().update_task(&run, &task, req).await?))
}

async fn add_check(
    State(ctx): State<Arc<dyn FlowsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path(run): Path<Id>,
    Query(scope): Query<WorkspaceQuery>,
    Json(req): Json<AddFlowCheckReq>,
) -> ApiResult<(StatusCode, Json<ThreadFlowCheck>)> {
    scoped_run_access(
        &*ctx,
        &user,
        auth.as_deref(),
        &run,
        WorkspaceRole::Editor,
        scope.workspace_id.as_ref(),
    )
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(ctx.flows().add_check(&run, req).await?),
    ))
}

#[derive(Deserialize)]
struct RunApiCheckReq {
    base_url: String,
}

/// The run's own worker thread asks the daemon to run a check's requests.
async fn run_api_check(
    State(ctx): State<Arc<dyn FlowsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path(check): Path<Id>,
    Json(req): Json<RunApiCheckReq>,
) -> ApiResult<Json<ApiCheckRun>> {
    let service = ctx.flows();
    service.initialize().await?;
    let run = service.store.run_for_check(&check).await?;
    run_access(&*ctx, &user, auth.as_deref(), &run, WorkspaceRole::Editor).await?;
    let session = auth.as_deref().and_then(|a| a.managed_session_id.as_ref());
    Ok(Json(
        service
            .run_api_check(&*ctx, &user, session, &check, &req.base_url)
            .await?,
    ))
}

async fn update_check(
    State(ctx): State<Arc<dyn FlowsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path((run, check)): Path<(Id, Id)>,
    Query(scope): Query<WorkspaceQuery>,
    Json(req): Json<UpdateFlowCheckReq>,
) -> ApiResult<Json<ThreadFlowCheck>> {
    scoped_run_access(
        &*ctx,
        &user,
        auth.as_deref(),
        &run,
        WorkspaceRole::Editor,
        scope.workspace_id.as_ref(),
    )
    .await?;
    Ok(Json(
        ctx.flows()
            .update_check(&run, &check, &user.id, req)
            .await?,
    ))
}

/// The policy every evidence file is served with.
const EVIDENCE_CSP: &str = "sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data:";

async fn evidence_file(
    State(ctx): State<Arc<dyn FlowsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path((run, check, round, name)): Path<(Id, Id, u32, String)>,
    Query(scope): Query<WorkspaceQuery>,
) -> ApiResult<Response> {
    scoped_run_access(
        &*ctx,
        &user,
        auth.as_deref(),
        &run,
        WorkspaceRole::Viewer,
        scope.workspace_id.as_ref(),
    )
    .await?;
    let (bytes, kind) = ctx
        .flows()
        .evidence_file(&run, &check, round, &name)
        .await?;
    Ok((
        [
            (axum::http::header::CONTENT_TYPE, kind),
            (axum::http::header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (axum::http::header::CACHE_CONTROL, "private, max-age=3600"),
            // A file opened directly (an agent's HTML snapshot) never runs
            // script or reaches the daemon's origin.
            (axum::http::header::CONTENT_SECURITY_POLICY, EVIDENCE_CSP),
        ],
        bytes,
    )
        .into_response())
}

async fn attachment(
    State(ctx): State<Arc<dyn FlowsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path((run, n)): Path<(Id, usize)>,
    Query(scope): Query<WorkspaceQuery>,
) -> ApiResult<Response> {
    scoped_run_access(
        &*ctx,
        &user,
        auth.as_deref(),
        &run,
        WorkspaceRole::Viewer,
        scope.workspace_id.as_ref(),
    )
    .await?;
    let (bytes, mime) = ctx.flows().attachment(&run, n).await?;
    Ok((
        [
            (axum::http::header::CONTENT_TYPE, mime),
            (axum::http::header::X_CONTENT_TYPE_OPTIONS, "nosniff".into()),
            (
                axum::http::header::CACHE_CONTROL,
                "private, max-age=3600".into(),
            ),
            (
                axum::http::header::CONTENT_SECURITY_POLICY,
                EVIDENCE_CSP.into(),
            ),
        ],
        bytes,
    )
        .into_response())
}

async fn pull_request(
    State(ctx): State<Arc<dyn FlowsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path(run): Path<Id>,
    Query(scope): Query<WorkspaceQuery>,
    Json(req): Json<FlowPullRequestReq>,
) -> ApiResult<Response> {
    scoped_run_access(
        &*ctx,
        &user,
        auth.as_deref(),
        &run,
        WorkspaceRole::Editor,
        scope.workspace_id.as_ref(),
    )
    .await?;
    Ok(if req.dry_run {
        Json(crate::pull_request::preview(&*ctx, &user, &run, &req).await?).into_response()
    } else {
        let pr = crate::pull_request::create(&*ctx, &user, &run, &req).await?;
        (StatusCode::CREATED, Json(pr)).into_response()
    })
}

async fn report_finding(
    State(ctx): State<Arc<dyn FlowsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path(run): Path<Id>,
    Query(scope): Query<WorkspaceQuery>,
    Json(req): Json<ReportFlowFindingReq>,
) -> ApiResult<Json<ThreadFlowFinding>> {
    scoped_run_access(
        &*ctx,
        &user,
        auth.as_deref(),
        &run,
        WorkspaceRole::Editor,
        scope.workspace_id.as_ref(),
    )
    .await?;
    Ok(Json(ctx.flows().report_finding(&run, req).await?))
}

async fn update_finding(
    State(ctx): State<Arc<dyn FlowsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path((run, finding)): Path<(Id, Id)>,
    Query(scope): Query<WorkspaceQuery>,
    Json(req): Json<UpdateFlowFindingReq>,
) -> ApiResult<Json<ThreadFlowFinding>> {
    scoped_run_access(
        &*ctx,
        &user,
        auth.as_deref(),
        &run,
        WorkspaceRole::Editor,
        scope.workspace_id.as_ref(),
    )
    .await?;
    Ok(Json(ctx.flows().update_finding(&run, &finding, req).await?))
}

#[derive(Default, Deserialize)]
struct LineAttributionQuery {
    workspace_id: Option<Id>,
    file: Option<String>,
    line: Option<u32>,
}

#[derive(Default, Deserialize)]
struct SaveReproReq {
    round: Option<u32>,
}

async fn run_insights(
    State(ctx): State<Arc<dyn FlowsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path(run): Path<Id>,
    Query(scope): Query<WorkspaceQuery>,
) -> ApiResult<Json<crate::insights::FlowInsightsReport>> {
    scoped_run_access(
        &*ctx,
        &user,
        auth.as_deref(),
        &run,
        WorkspaceRole::Viewer,
        scope.workspace_id.as_ref(),
    )
    .await?;
    Ok(Json(ctx.flows().insights(&run).await?))
}

async fn scoped_replan(
    State(ctx): State<Arc<dyn FlowsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path(run): Path<Id>,
    Query(scope): Query<WorkspaceQuery>,
    Json(req): Json<crate::insights::ScopedReplanReq>,
) -> ApiResult<Json<crate::insights::ScopedReplanResult>> {
    scoped_run_access(
        &*ctx,
        &user,
        auth.as_deref(),
        &run,
        WorkspaceRole::Editor,
        scope.workspace_id.as_ref(),
    )
    .await?;
    Ok(Json(ctx.flows().scoped_replan(&run, req).await?))
}

async fn direction_change_preview(
    State(ctx): State<Arc<dyn FlowsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path(run): Path<Id>,
    Query(scope): Query<WorkspaceQuery>,
    Json(req): Json<crate::insights::DirectionChangePreviewReq>,
) -> ApiResult<Json<crate::insights::DirectionChangePreview>> {
    scoped_run_access(
        &*ctx,
        &user,
        auth.as_deref(),
        &run,
        WorkspaceRole::Viewer,
        scope.workspace_id.as_ref(),
    )
    .await?;
    Ok(Json(ctx.flows().preview_direction_change(&run, req).await?))
}

async fn contest_verdict(
    State(ctx): State<Arc<dyn FlowsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path(run): Path<Id>,
    Query(scope): Query<WorkspaceQuery>,
    Json(req): Json<crate::insights::ContestVerdictReq>,
) -> ApiResult<Json<crate::insights::VerdictContestation>> {
    scoped_run_access(
        &*ctx,
        &user,
        auth.as_deref(),
        &run,
        WorkspaceRole::Editor,
        scope.workspace_id.as_ref(),
    )
    .await?;
    Ok(Json(
        ctx.flows().contest_verdict(&run, &user.id, req).await?,
    ))
}

async fn defer_check(
    State(ctx): State<Arc<dyn FlowsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path((run, check)): Path<(Id, Id)>,
    Query(scope): Query<WorkspaceQuery>,
    Json(req): Json<crate::insights::DeferCheckReq>,
) -> ApiResult<Json<crate::insights::CriterionDeferral>> {
    scoped_run_access(
        &*ctx,
        &user,
        auth.as_deref(),
        &run,
        WorkspaceRole::Editor,
        scope.workspace_id.as_ref(),
    )
    .await?;
    Ok(Json(
        ctx.flows().defer_check(&run, &check, &user.id, req).await?,
    ))
}

async fn save_minimal_repro(
    State(ctx): State<Arc<dyn FlowsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path((run, check)): Path<(Id, Id)>,
    Query(scope): Query<WorkspaceQuery>,
    body: Option<Json<SaveReproReq>>,
) -> ApiResult<Json<crate::insights::MinimalReproBundle>> {
    scoped_run_access(
        &*ctx,
        &user,
        auth.as_deref(),
        &run,
        WorkspaceRole::Editor,
        scope.workspace_id.as_ref(),
    )
    .await?;
    let round = body.and_then(|Json(r)| r.round);
    Ok(Json(
        ctx.flows()
            .save_minimal_reproduction(&run, &check, round)
            .await?,
    ))
}

async fn line_attribution(
    State(ctx): State<Arc<dyn FlowsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path(run): Path<Id>,
    Query(q): Query<LineAttributionQuery>,
) -> ApiResult<Json<Vec<crate::insights::LineAttribution>>> {
    scoped_run_access(
        &*ctx,
        &user,
        auth.as_deref(),
        &run,
        WorkspaceRole::Viewer,
        q.workspace_id.as_ref(),
    )
    .await?;
    Ok(Json(
        ctx.flows()
            .line_attribution(&run, q.file.as_deref(), q.line)
            .await?,
    ))
}

async fn compact_report(
    State(ctx): State<Arc<dyn FlowsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path(run): Path<Id>,
    Query(scope): Query<WorkspaceQuery>,
) -> ApiResult<Json<crate::insights::SanitizedCompactReport>> {
    scoped_run_access(
        &*ctx,
        &user,
        auth.as_deref(),
        &run,
        WorkspaceRole::Viewer,
        scope.workspace_id.as_ref(),
    )
    .await?;
    Ok(Json(ctx.flows().sanitized_compact_report(&run).await?))
}

async fn acquire(
    State(ctx): State<Arc<dyn FlowsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Json(req): Json<AcquireHeavyLockReq>,
) -> ApiResult<Json<HeavyLockLease>> {
    run_access(
        &*ctx,
        &user,
        auth.as_deref(),
        &req.run_id,
        WorkspaceRole::Editor,
    )
    .await?;
    Ok(Json(ctx.flows().acquire(req, &CancelSignal::new()).await?))
}

async fn release(
    State(ctx): State<Arc<dyn FlowsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Json(req): Json<ReleaseHeavyLockReq>,
) -> ApiResult<Json<Value>> {
    let service = ctx.flows();
    let holder = service
        .heavy_status()
        .holders
        .into_iter()
        .find(|h| h.lease_id == req.lease_id)
        .ok_or_else(|| Error::NotFound("heavy lock lease".into()))?;
    run_access(
        &*ctx,
        &user,
        auth.as_deref(),
        &holder.run_id,
        WorkspaceRole::Editor,
    )
    .await?;
    service.release(&req.lease_id).await?;
    Ok(Json(json!({"released":true})))
}

async fn heavy_status(
    State(ctx): State<Arc<dyn FlowsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
) -> ApiResult<Json<HeavyLockStatus>> {
    let mut status = ctx.flows().heavy_status();
    let ids: std::collections::HashSet<_> = status
        .holders
        .iter()
        .map(|holder| &holder.run_id)
        .chain(status.waiting.iter().map(|waiter| &waiter.run_id))
        .collect();
    let by_run = ctx.flows().store.workspaces_for_runs(ids).await?;
    let shared = auth.as_deref().is_some_and(AuthContext::is_scoped);
    let pin = auth
        .as_ref()
        .and_then(|auth| auth.mcp_scope.as_ref())
        .and_then(|scope| scope.workspace_id.as_ref());
    let visible: std::collections::HashSet<_> = if user.is_root || shared {
        Default::default()
    } else {
        otto_state::WorkspacesRepo::new(ctx.flows().store.pool.clone())
            .list_user_for_user(&user.id)
            .await?
            .into_iter()
            .map(|(workspace, _)| workspace.id)
            .collect()
    };
    let allowed = |run: &Id| {
        !shared
            && by_run.get(run).is_some_and(|wid| {
                pin.is_none_or(|pin| pin == wid) && (user.is_root || visible.contains(wid))
            })
    };
    status.holders.retain(|holder| allowed(&holder.run_id));
    status.holder = status.holders.first().cloned();
    status.used_slots = status.holders.iter().map(|h| h.slots.max(1)).sum();
    status.waiting.retain(|waiter| allowed(&waiter.run_id));
    status.queue_depth = status.waiting.len();
    Ok(Json(status))
}

#[cfg(test)]
mod tests {
    use super::confined_checkout;

    #[test]
    fn an_attachment_of_a_type_agents_cannot_take_is_415() {
        use axum::response::IntoResponse;
        let res = super::ApiError(otto_core::Error::UnsupportedMedia("svg".into())).into_response();
        assert_eq!(res.status(), axum::http::StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }

    #[tokio::test]
    async fn a_workspace_inside_a_monorepo_is_a_valid_flow_checkout() {
        let repo = tempfile::tempdir().unwrap();
        let repo_path = std::fs::canonicalize(repo.path()).unwrap();
        std::fs::create_dir_all(repo_path.join(".git")).unwrap();
        let package = repo_path.join("packages/app");
        std::fs::create_dir_all(package.join("src")).unwrap();
        let cwd = package.join("src");
        let confined = confined_checkout(&package, cwd.to_str().unwrap())
            .await
            .unwrap();
        assert_eq!(confined, cwd.to_str().unwrap());
        // Outside the workspace and inside `.git` stay forbidden.
        assert!(
            confined_checkout(&package, repo_path.to_str().unwrap())
                .await
                .is_err()
        );
        assert!(
            confined_checkout(&repo_path, repo_path.join(".git").to_str().unwrap())
                .await
                .is_err()
        );
    }
}
