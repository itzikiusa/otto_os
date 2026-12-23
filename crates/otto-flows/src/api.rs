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
use crate::service::{FlowsService, PICKED_FOLDER, StartBy};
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
        .route(
            "/thread-flows/{run_id}/waits/{wait_id}/answer",
            post(answer_wait),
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
        .route("/thread-flows/{run_id}/apply", post(apply_branch))
        .route("/thread-flows/{run_id}/findings", post(report_finding))
        .route(
            "/thread-flows/{run_id}/findings/{fid}",
            patch(update_finding),
        )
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

/// Whether `user` may open the threads of `run`: the person it works for, a
/// workspace admin or root, as for the threads themselves.
pub async fn opens_threads(roles: &dyn RoleChecker, user: &User, run: &ThreadFlowRun) -> bool {
    user.is_root
        || run.created_by == user.id
        || (roles.check(user, &run.workspace_id, WorkspaceRole::Admin))
            .await
            .is_ok()
}

/// `run` as `user` may read it: what an agent asked permission for or waits
/// for is in its thread, so it is for whoever may open that.
async fn shown(ctx: &dyn FlowsCtx, user: &User, run: &mut ThreadFlowRun) {
    let asks = !run.permissions.is_empty() || !run.waits.is_empty();
    if asks && !opens_threads(&**ctx.roles(), user, run).await {
        run.hide_permissions();
    }
}

async fn shown_snapshot(
    ctx: &dyn FlowsCtx,
    user: &User,
    mut snap: FlowRunSnapshot,
) -> Json<FlowRunSnapshot> {
    shown(ctx, user, &mut snap.run).await;
    Json(snap)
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
    // Other people's queued work runs what a flow says when it starts.
    if auth.is_some_and(|a| !a.is_human()) {
        return Err(Error::Forbidden(
            "only a signed-in person can create, change or delete a flow".into(),
        ));
    }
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
    crate::plan::check_accounts(service, &user.id, &mut req.config.clone()).await?;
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
    let mut config = presets::apply_override(&preset.config, req.config.clone())?;
    crate::plan::check_accounts(service, &user.id, &mut config).await?;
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
    let mut runs = ctx.flows().store.runs(&wid, q).await?;
    for run in &mut runs {
        shown(&*ctx, &user, run).await;
    }
    Ok(Json(json!({"runs": runs})))
}

async fn start(
    State(ctx): State<Arc<dyn FlowsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path(wid): Path<Id>,
    Json(mut req): Json<StartThreadFlowReq>,
) -> ApiResult<(StatusCode, Json<FlowRunSnapshot>)> {
    workspace(&*ctx, &user, auth.as_deref(), &wid, WorkspaceRole::Editor).await?;
    // A person chose the repositories registered here; an agent's own
    // credential could register any, so it keeps to the workspace folder.
    let human = auth.as_deref().is_some_and(AuthContext::is_human);
    let reach = Reach {
        registered: human,
        picked: None,
    };
    req.cwd = checkout_scope(&ctx.flows().store.pool, &wid, &req.cwd, &reach).await?;
    let by = StartBy {
        person: auth.as_deref().is_some_and(AuthContext::is_person),
        human,
        ..StartBy::default()
    };
    Ok((
        StatusCode::CREATED,
        Json(ctx.flows().start_with(wid, user.id, req, by).await?),
    ))
}

/// The folders a run may work in besides the workspace's own.
#[derive(Debug, Clone, Copy, Default)]
pub struct Reach<'a> {
    /// The repositories registered in the workspace, wherever they are (what
    /// `SessionManager::check_agent_cwd` allows).
    pub registered: bool,
    /// The one folder a signed-in person picked for this run.
    pub picked: Option<&'a str>,
}

/// Why agents may not be sent to work in `canonical`, for anyone: a system
/// folder, the home folder, or one that is, holds or lies in a place with
/// secrets. Blocking (it looks at the folders).
pub fn refused_folder(canonical: &std::path::Path) -> Option<String> {
    use otto_core::{paths, secret_paths};
    let shown = canonical.display();
    if paths::is_broad_non_project_root(canonical) {
        return Some(format!(
            "{shown} is not one project; pick a folder inside it"
        ));
    }
    if secret_paths::in_protected_dir(canonical)
        || secret_paths::is_denied_file(canonical)
        || secret_paths::contains_protected_dir(canonical).is_some()
    {
        return Some(format!("{shown} holds credentials or Otto's own state"));
    }
    None
}

/// `cwd`, canonical, when it lies in the workspace folder or in what `reach`
/// adds; anything else, any `.git`, and outside the workspace folder any
/// place [`refused_folder`] names, is refused.
pub(crate) async fn checkout_scope(
    pool: &otto_state::DbPool,
    wid: &Id,
    cwd: &str,
    reach: &Reach<'_>,
) -> Result<String> {
    let ws = otto_state::WorkspacesRepo::new(pool.clone())
        .get(wid)
        .await?;
    let mut bases = Vec::new();
    if reach.registered {
        let repos = otto_state::GitStore::new(pool.clone())
            .list_repos(wid)
            .await?;
        bases.extend(repos.into_iter().map(|r| r.path));
    }
    bases.extend(reach.picked.map(str::to_string));
    let mut outside = Vec::with_capacity(bases.len());
    for base in &bases {
        if let Ok(root) = tokio::fs::canonicalize(base).await {
            outside.push(root);
        }
    }
    let own = tokio::fs::canonicalize(&ws.root_path).await.ok();
    let mut roots = outside.clone();
    roots.extend(own.clone());
    let cwd = confined_checkout(&roots, cwd).await?;
    if own.is_some_and(|own| std::path::Path::new(&cwd).starts_with(own)) {
        return Ok(cwd);
    }
    // Registering or picking a folder does not make its secrets a place to
    // work; nor does a repository at `$HOME` open every folder below it.
    let checked = tokio::task::spawn_blocking(move || {
        let path = std::path::Path::new(&cwd);
        let mut refused = refused_folder(path);
        if refused.is_none() {
            let holders: Vec<_> = (outside.iter().filter(|b| path.starts_with(b)))
                .map(|base| refused_folder(base))
                .collect();
            if holders.iter().all(Option::is_some) {
                refused = holders.into_iter().flatten().next();
            }
        }
        refused.map_or(Ok(cwd), |reason| Err(Error::Forbidden(reason)))
    });
    checked
        .await
        .map_err(|e| Error::Internal(format!("checking a folder: {e}")))?
}

/// Resuming works where the run was admitted: the start's rule again, with
/// the folder a person picked for it, and the folder must still be the same.
pub(crate) async fn resume_scope(service: &FlowsService, run: &ThreadFlowRun) -> Result<()> {
    let picked: Option<String> = (service.store.checkpoint(&run.id, PICKED_FOLDER).await?)
        .and_then(|v| v.as_str().map(str::to_string));
    let reach = Reach {
        registered: true,
        picked: picked.as_deref(),
    };
    let cwd = checkout_scope(&service.store.pool, &run.workspace_id, &run.cwd, &reach).await?;
    if cwd != run.cwd {
        return Err(Error::Conflict(
            "the flow directory changed since it was selected".into(),
        ));
    }
    Ok(())
}

pub(crate) async fn confined_checkout(roots: &[std::path::PathBuf], cwd: &str) -> Result<String> {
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
    let inside = roots.iter().any(|root| cwd.starts_with(root));
    // No base makes a `.git` a place to work, wherever it is.
    let in_git = cwd.components().any(|part| {
        (part.as_os_str().to_str()).is_some_and(|name| name.eq_ignore_ascii_case(".git"))
    });
    if in_git {
        return Err(Error::Forbidden(
            "a run cannot work inside a .git folder".into(),
        ));
    }
    if !inside {
        return Err(Error::Forbidden(
            "this folder is outside the workspace folder and is not a repository added to this workspace; add the repository first".into(),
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
    let snap = ctx.flows().snapshot(&run).await?;
    Ok(shown_snapshot(&*ctx, &user, snap).await)
}

/// A signed-in person's own credential. Steering a run and settling what it
/// asks are theirs: an agent, the run's own lead and workers included, would
/// approve its own work. The engine acts on the service, never through here,
/// and a governed tool call a person approved arrives as that person.
fn person_only(auth: Option<&AuthContext>, what: &str) -> Result<()> {
    if auth.is_some_and(AuthContext::is_human) {
        Ok(())
    } else {
        Err(Error::Forbidden(format!(
            "only a signed-in person can {what}"
        )))
    }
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
    person_only(auth.as_deref(), "redirect a flow")?;
    let snap = ctx.flows().direct(&run, &user.id, req).await?;
    Ok(shown_snapshot(&*ctx, &user, snap).await)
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
    person_only(auth.as_deref(), "control a flow")?;
    if req.action == ControlAction::Resume {
        let stored = ctx.flows().store.run(&run).await?;
        resume_scope(ctx.flows(), &stored).await?;
    }
    let snap = ctx.flows().control(&run, req).await?;
    Ok(shown_snapshot(&*ctx, &user, snap).await)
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
    person_only(auth.as_deref(), "answer a flow's question")?;
    Ok(Json(ctx.flows().answer(&run, &q, &user.id, req).await?))
}

/// What to do about something that runs long. As with a permission request
/// it is its thread's business: the run's owner or a workspace admin.
async fn answer_wait(
    State(ctx): State<Arc<dyn FlowsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path((run, wait)): Path<(Id, Id)>,
    Query(scope): Query<WorkspaceQuery>,
    Json(req): Json<AnswerFlowWaitReq>,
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
    person_only(auth.as_deref(), "decide what a flow waits for")?;
    let stored = ctx.flows().store.run(&run).await?;
    if !opens_threads(&**ctx.roles(), &user, &stored).await {
        return Err(Error::Forbidden(
            "only the person the run works for or a workspace admin can decide this".into(),
        )
        .into());
    }
    ctx.flows().decide_wait(&run, &wait, &user.id, req).await?;
    let snap = ctx.flows().snapshot(&run).await?;
    Ok(shown_snapshot(&*ctx, &user, snap).await)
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
    Json(mut req): Json<AddFlowCheckReq>,
) -> ApiResult<(StatusCode, Json<ThreadFlowCheck>)> {
    req.by_agent = !auth.as_deref().is_some_and(AuthContext::is_human);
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
    Json(mut req): Json<UpdateFlowCheckReq>,
) -> ApiResult<Json<ThreadFlowCheck>> {
    req.by_agent = !auth.as_deref().is_some_and(AuthContext::is_human);
    scoped_run_access(
        &*ctx,
        &user,
        auth.as_deref(),
        &run,
        WorkspaceRole::Editor,
        scope.workspace_id.as_ref(),
    )
    .await?;
    if req.decision.is_some() || req.status.is_some() {
        person_only(auth.as_deref(), "decide on a check")?;
    }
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
    if !req.dry_run {
        person_only(auth.as_deref(), "open a flow's pull request")?;
    }
    Ok(if req.dry_run {
        Json(crate::pull_request::preview(&*ctx, &user, &run, &req).await?).into_response()
    } else {
        let pr = crate::pull_request::create(&*ctx, &user, &run, &req).await?;
        (StatusCode::CREATED, Json(pr)).into_response()
    })
}

/// Bring an own-branch run's branch into the person's checkout: only a
/// signed-in person asks, and only when nothing needs forcing.
async fn apply_branch(
    State(ctx): State<Arc<dyn FlowsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path(run): Path<Id>,
    Query(scope): Query<WorkspaceQuery>,
    Json(req): Json<FlowApplyReq>,
) -> ApiResult<Json<FlowApplyResult>> {
    scoped_run_access(
        &*ctx,
        &user,
        auth.as_deref(),
        &run,
        WorkspaceRole::Editor,
        scope.workspace_id.as_ref(),
    )
    .await?;
    if !req.dry_run {
        person_only(auth.as_deref(), "apply a flow's branch to their checkout")?;
    }
    Ok(Json(ctx.flows().apply_branch(&run, &req).await?))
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
        .holder
        .filter(|h| h.lease_id == req.lease_id)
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
        .holder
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
    status.holder = status.holder.filter(|holder| allowed(&holder.run_id));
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
        let confined = confined_checkout(std::slice::from_ref(&package), cwd.to_str().unwrap())
            .await
            .unwrap();
        assert_eq!(confined, cwd.to_str().unwrap());
        // Outside the workspace and inside `.git` stay forbidden.
        assert!(
            confined_checkout(std::slice::from_ref(&package), repo_path.to_str().unwrap())
                .await
                .is_err()
        );
        assert!(
            confined_checkout(
                std::slice::from_ref(&repo_path),
                repo_path.join(".git").to_str().unwrap()
            )
            .await
            .is_err()
        );
    }

    #[tokio::test]
    async fn a_run_reaches_the_workspaces_repositories_and_the_picked_folder_only() {
        use super::{Reach, checkout_scope};
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        for d in ["ws/app", "repo/src", "repo/.git/hooks", "theirs", "picked"] {
            std::fs::create_dir_all(base.join(d)).unwrap();
        }
        std::os::unix::fs::symlink(base.join("theirs"), base.join("repo/out")).unwrap();
        std::os::unix::fs::symlink(base.join("repo"), base.join("alias")).unwrap();
        let pool = otto_state::open(&base.join("t.db")).await.unwrap();
        let user = (otto_state::UsersRepo::new(pool.clone()))
            .create("u", "x", "U", true)
            .await
            .unwrap();
        let workspaces = otto_state::WorkspacesRepo::new(pool.clone());
        let root = base.join("ws");
        let mine = (workspaces
            .create("A", root.to_str().unwrap(), &user.id)
            .await)
            .unwrap();
        let other = (workspaces
            .create("B", root.to_str().unwrap(), &user.id)
            .await)
            .unwrap();
        let home = otto_core::secret_paths::home_dir().unwrap();
        for (ws, path) in [
            (&mine, base.join("repo")),
            (&mine, home.clone()),
            (&other, base.join("theirs")),
        ] {
            otto_state::GitStore::new(pool.clone())
                .create_repo(otto_state::NewRepo {
                    workspace_id: ws.id.clone(),
                    name: "r".into(),
                    path: path.to_string_lossy().into_owned(),
                    remote_url: None,
                    provider: None,
                    git_account_id: None,
                })
                .await
                .unwrap();
        }
        let picked = base.join("picked").to_string_lossy().into_owned();
        // [the workspace folder only, registered repositories, one pick]
        for (cwd, allowed) in [
            (base.join("ws/app"), [true, true, true]),
            (base.join("repo/src"), [false, true, false]),
            (base.join("alias"), [false, true, false]),
            (base.join("picked"), [false, false, true]),
            (base.join("repo/.git/hooks"), [false; 3]),
            (base.join("repo/out"), [false; 3]),
            (base.join("theirs"), [false; 3]),
            (base.clone(), [false; 3]),
            (home, [false; 3]),
        ] {
            let reaches = [
                Reach::default(),
                Reach {
                    registered: true,
                    picked: None,
                },
                Reach {
                    registered: false,
                    picked: Some(&picked),
                },
            ];
            for (reach, allowed) in reaches.iter().zip(allowed) {
                let got = checkout_scope(&pool, &mine.id, cwd.to_str().unwrap(), reach).await;
                assert_eq!(got.is_ok(), allowed, "{cwd:?} with {reach:?}: {got:?}");
            }
        }
    }
}
