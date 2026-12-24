//! The `/factory` routes (docs/contracts/api.md § Factory). Same guards as
//! `/thread-flows`: the Agents feature (policy.rs), workspace membership
//! (Viewer to read, Editor to change), no share credentials, an MCP
//! credential only in its own workspace, a project workspace for non-root
//! callers. Every item route checks the item's workspace against the caller.

use std::sync::Arc;

use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use otto_core::{
    Error, Id, Result,
    api::Problem,
    auth::{AuthContext, AuthUser},
    domain::{SCRATCH_WORKSPACE_ID, User, WorkspaceRole},
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::place::Asker;
use crate::service::Factory;
use crate::store::{ItemRow, ListFilter};
use crate::types::*;

type S = State<Arc<Factory>>;
type Auth = Option<Extension<AuthContext>>;

pub fn router(factory: Arc<Factory>) -> Router {
    // Attachments travel in the body, as in the thread-flows start route.
    let attached = DefaultBodyLimit::max(28 * 1024 * 1024);
    Router::new()
        .route(
            "/workspaces/{wid}/factory/items",
            get(list).post(create).layer(attached),
        )
        .route(
            "/workspaces/{wid}/factory/preview",
            post(preview).layer(attached),
        )
        .route("/workspaces/{wid}/factory/repos", get(repos))
        .route("/workspaces/{wid}/factory/branches", get(branches))
        .route(
            "/workspaces/{wid}/factory/settings",
            get(settings).put(save_settings),
        )
        .route("/workspaces/{wid}/factory/runs", get(earlier_runs))
        .route(
            "/factory/items/{id}",
            get(detail).patch(patch).delete(delete).layer(attached),
        )
        .route("/factory/items/{id}/control", post(control))
        .route("/factory/items/{id}/gates/{gate_id}", post(resolve))
        .route("/factory/items/{id}/directions", post(directions))
        .route("/factory/items/{id}/repositories", post(add_repository))
        .route("/factory/items/{id}/diff", get(diff))
        .route("/factory/items/{id}/file", get(asset))
        .route("/factory/items/{id}/pull-request/preview", get(pr_preview))
        .route("/factory/items/{id}/pull-request", post(pr_create))
        .with_state(factory)
}

pub struct ApiError(Error);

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
                tracing::error!(error = %self.0, "Factory HTTP");
                StatusCode::INTERNAL_SERVER_ERROR
            }
        };
        let body = Problem {
            code: self.0.code().into(),
            message: self.0.public_message(),
        };
        (status, Json(body)).into_response()
    }
}

type ApiResult<T> = std::result::Result<T, ApiError>;

/// The `/thread-flows` workspace rule.
async fn workspace(
    f: &Factory,
    user: &User,
    auth: Option<&AuthContext>,
    wid: &Id,
    role: WorkspaceRole,
) -> Result<()> {
    if wid == SCRATCH_WORKSPACE_ID && !user.is_root {
        return Err(Error::Forbidden("Factory needs a project workspace".into()));
    }
    if auth.is_some_and(AuthContext::is_scoped) {
        return Err(Error::Forbidden(
            "session share credentials cannot access Factory".into(),
        ));
    }
    if auth
        .and_then(|a| a.mcp_scope.as_ref())
        .and_then(|s| s.workspace_id.as_ref())
        .is_some_and(|pin| pin != wid)
    {
        return Err(Error::Forbidden(
            "credential is scoped to another workspace".into(),
        ));
    }
    f.ctx.flows_ctx().roles().check(user, wid, role).await
}

fn asker<'a>(user: &'a User, auth: Option<&AuthContext>) -> Asker<'a> {
    Asker {
        user,
        person: auth.is_some_and(AuthContext::is_person),
        human: auth.is_some_and(AuthContext::is_human),
    }
}

async fn item(
    f: &Factory,
    user: &User,
    auth: Option<&AuthContext>,
    id: &str,
    role: WorkspaceRole,
) -> Result<ItemRow> {
    let item = f.store.item(id).await?;
    workspace(f, user, auth, &item.workspace_id, role).await?;
    f.settled(item).await
}

/// A signed-in person's own credential (steering and outward-facing acts).
fn person_only(auth: Option<&AuthContext>, what: &str) -> Result<()> {
    if auth.is_some_and(AuthContext::is_human) {
        Ok(())
    } else {
        Err(Error::Forbidden(format!(
            "only a signed-in person can {what}"
        )))
    }
}

async fn fresh(f: &Factory, user: &User, id: &str) -> ApiResult<Json<FactoryItemDetail>> {
    let item = f.store.item(id).await?;
    Ok(Json(f.detail(&item, user).await?))
}

#[derive(Default, Deserialize)]
struct ListQuery {
    state: Option<ListFilter>,
    limit: Option<u32>,
}

async fn list(
    State(f): S,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Auth,
    Path(wid): Path<Id>,
    Query(q): Query<ListQuery>,
) -> ApiResult<Json<Value>> {
    workspace(&f, &user, auth.as_deref(), &wid, WorkspaceRole::Viewer).await?;
    f.settle_orphans().await;
    let limit = q.limit.unwrap_or(200).clamp(1, 500);
    let rows = f
        .store
        .items(&wid, q.state.unwrap_or_default(), limit)
        .await?;
    let view = f.queue_view(&wid).await?;
    let items: Vec<_> = rows.iter().map(|r| f.summary(r, &view)).collect();
    let (working, waiting) = crate::again::split_slots(&f.store.holders(&wid).await?);
    Ok(Json(json!({
        "items": items,
        "running": view.running,
        "max_running": view.max,
        "working": working,
        "waiting_for_you": waiting,
    })))
}

async fn create(
    State(f): S,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Auth,
    Path(wid): Path<Id>,
    Json(req): Json<CreateFactoryItemReq>,
) -> ApiResult<(StatusCode, Json<FactoryItemDetail>)> {
    workspace(&f, &user, auth.as_deref(), &wid, WorkspaceRole::Editor).await?;
    let row = f.create(asker(&user, auth.as_deref()), &wid, req).await?;
    Ok((StatusCode::CREATED, Json(f.detail(&row, &user).await?)))
}

async fn preview(
    State(f): S,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Auth,
    Path(wid): Path<Id>,
    Json(req): Json<CreateFactoryItemReq>,
) -> ApiResult<Json<FactoryPreview>> {
    workspace(&f, &user, auth.as_deref(), &wid, WorkspaceRole::Editor).await?;
    let who = asker(&user, auth.as_deref());
    Ok(Json(f.preview(who, &wid, req).await?))
}

#[derive(Default, Deserialize)]
struct ReposQuery {
    q: Option<String>,
    limit: Option<usize>,
}

async fn repos(
    State(f): S,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Auth,
    Path(wid): Path<Id>,
    Query(q): Query<ReposQuery>,
) -> ApiResult<Json<FactoryRepos>> {
    workspace(&f, &user, auth.as_deref(), &wid, WorkspaceRole::Viewer).await?;
    let who = asker(&user, auth.as_deref());
    let limit = q.limit.unwrap_or(200).clamp(1, 1_000);
    let q = q.q.unwrap_or_default();
    Ok(Json(f.repos(who, &wid, &q, limit).await?))
}

#[derive(Deserialize)]
struct BranchesQuery {
    path: String,
}

/// Like a preview: it names a folder, so it needs an Editor.
async fn branches(
    State(f): S,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Auth,
    Path(wid): Path<Id>,
    Query(q): Query<BranchesQuery>,
) -> ApiResult<Json<Vec<otto_core::api::BranchInfo>>> {
    workspace(&f, &user, auth.as_deref(), &wid, WorkspaceRole::Editor).await?;
    let who = asker(&user, auth.as_deref());
    Ok(Json(f.branches(who, &wid, &q.path).await?))
}

async fn settings(
    State(f): S,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Auth,
    Path(wid): Path<Id>,
) -> ApiResult<Json<FactorySettingsView>> {
    workspace(&f, &user, auth.as_deref(), &wid, WorkspaceRole::Viewer).await?;
    Ok(Json(f.settings_view(&wid).await?))
}

async fn save_settings(
    State(f): S,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Auth,
    Path(wid): Path<Id>,
    Json(req): Json<FactorySettings>,
) -> ApiResult<Json<FactorySettingsView>> {
    workspace(&f, &user, auth.as_deref(), &wid, WorkspaceRole::Editor).await?;
    // They decide which models run, how many and where Otto looks: an agent
    // may not loosen its own limits.
    person_only(auth.as_deref(), "change the Factory settings")?;
    f.save_settings(asker(&user, auth.as_deref()), &wid, req)
        .await?;
    Ok(Json(f.settings_view(&wid).await?))
}

async fn earlier_runs(
    State(f): S,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Auth,
    Path(wid): Path<Id>,
) -> ApiResult<Json<Value>> {
    workspace(&f, &user, auth.as_deref(), &wid, WorkspaceRole::Viewer).await?;
    Ok(Json(json!({"runs": f.earlier_runs(&wid).await?})))
}

async fn detail(
    State(f): S,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Auth,
    Path(id): Path<Id>,
) -> ApiResult<Json<FactoryItemDetail>> {
    let row = item(&f, &user, auth.as_deref(), &id, WorkspaceRole::Viewer).await?;
    Ok(Json(f.detail(&row, &user).await?))
}

async fn patch(
    State(f): S,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Auth,
    Path(id): Path<Id>,
    Json(req): Json<PatchFactoryItemReq>,
) -> ApiResult<Json<FactoryItemDetail>> {
    let row = item(&f, &user, auth.as_deref(), &id, WorkspaceRole::Editor).await?;
    f.patch(&row, asker(&user, auth.as_deref()), req).await?;
    fresh(&f, &user, &id).await
}

async fn delete(
    State(f): S,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Auth,
    Path(id): Path<Id>,
) -> ApiResult<Json<Value>> {
    let row = item(&f, &user, auth.as_deref(), &id, WorkspaceRole::Editor).await?;
    person_only(auth.as_deref(), "delete an item")?;
    f.delete(&row).await?;
    Ok(Json(json!({"deleted": true})))
}

async fn control(
    State(f): S,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Auth,
    Path(id): Path<Id>,
    Json(req): Json<ControlReq>,
) -> ApiResult<Json<FactoryItemDetail>> {
    let row = item(&f, &user, auth.as_deref(), &id, WorkspaceRole::Editor).await?;
    // Stop, resume and retry redirect the run and are logged as the person:
    // an agent's credential (the run's own, too) may not do them.
    person_only(auth.as_deref(), "control the item")?;
    f.control(&row, asker(&user, auth.as_deref()), req).await?;
    fresh(&f, &user, &id).await
}

async fn resolve(
    State(f): S,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Auth,
    Path((id, gate)): Path<(Id, Id)>,
    Json(req): Json<ResolveGateReq>,
) -> ApiResult<Json<FactoryItemDetail>> {
    let row = item(&f, &user, auth.as_deref(), &id, WorkspaceRole::Editor).await?;
    // A gate is the person's call (approve the plan, waive a check, send a
    // fix direction): never an agent's, which would approve its own work.
    person_only(auth.as_deref(), "resolve a gate")?;
    f.resolve_gate(&row, &user, &gate, req).await?;
    fresh(&f, &user, &id).await
}

async fn directions(
    State(f): S,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Auth,
    Path(id): Path<Id>,
    Json(req): Json<DirectionsReq>,
) -> ApiResult<Json<FactoryItemDetail>> {
    let row = item(&f, &user, auth.as_deref(), &id, WorkspaceRole::Editor).await?;
    person_only(auth.as_deref(), "direct the lead")?;
    f.directions(&row, &user, req).await?;
    fresh(&f, &user, &id).await
}

#[derive(Default, Deserialize)]
struct DiffQuery {
    path: Option<String>,
    /// A task being built: its unfinished changes instead of the branch's.
    task: Option<Id>,
}

async fn diff(
    State(f): S,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Auth,
    Path(id): Path<Id>,
    Query(q): Query<DiffQuery>,
) -> ApiResult<Json<Value>> {
    let row = item(&f, &user, auth.as_deref(), &id, WorkspaceRole::Viewer).await?;
    let (path, task) = (q.path.as_deref(), q.task.as_deref());
    Ok(Json(f.diff(&row, path, task).await?))
}

#[derive(Deserialize)]
struct AssetQuery {
    path: String,
    task: Option<Id>,
}

/// An agent wrote it: opened directly it runs nothing, loads nothing and has
/// no origin.
const ASSET_CSP: &str = "default-src 'none'; sandbox";

async fn asset(
    State(f): S,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Auth,
    Path(id): Path<Id>,
    Query(q): Query<AssetQuery>,
) -> ApiResult<Response> {
    let row = item(&f, &user, auth.as_deref(), &id, WorkspaceRole::Viewer).await?;
    let (bytes, kind) = f.asset(&row, &q.path, q.task.as_deref()).await?;
    let headers = [
        (header::CONTENT_TYPE, kind),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::CACHE_CONTROL, "no-store"),
        (header::CONTENT_SECURITY_POLICY, ASSET_CSP),
    ];
    Ok((headers, bytes).into_response())
}

async fn add_repository(
    State(f): S,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Auth,
    Path(id): Path<Id>,
    Json(req): Json<AddRepositoryReq>,
) -> ApiResult<Json<FactoryItemDetail>> {
    let row = item(&f, &user, auth.as_deref(), &id, WorkspaceRole::Editor).await?;
    // It widens where the run's agents work: a person's pick, as at the start.
    person_only(auth.as_deref(), "add a repository")?;
    f.add_repository(&row, asker(&user, auth.as_deref()), req)
        .await?;
    fresh(&f, &user, &id).await
}

#[derive(Default, Deserialize)]
struct PrQuery {
    #[serde(default)]
    repo: String,
}

async fn pr_preview(
    State(f): S,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Auth,
    Path(id): Path<Id>,
    Query(q): Query<PrQuery>,
) -> ApiResult<Json<FactoryPrPreview>> {
    // The preview reads the repository the PR would go to: Editor.
    let row = item(&f, &user, auth.as_deref(), &id, WorkspaceRole::Editor).await?;
    Ok(Json(f.pr_preview(&row, &user, &q.repo).await?))
}

async fn pr_create(
    State(f): S,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Auth,
    Path(id): Path<Id>,
    Json(req): Json<CreatePrReq>,
) -> ApiResult<Json<FactoryItemDetail>> {
    let row = item(&f, &user, auth.as_deref(), &id, WorkspaceRole::Editor).await?;
    person_only(auth.as_deref(), "open a pull request")?;
    f.create_pr(&row, &user, req).await?;
    fresh(&f, &user, &id).await
}
