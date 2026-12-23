//! The routes, under `/workspaces/{wid}/api-client/` like the rest of the API
//! client (feature `api_client`: View to read, Edit to change). A collection
//! is read with Viewer and changed with Editor in the workspace it lives in.
//! Steps that make requests, start an agent or send something need a person.

use std::future::Future;
use std::sync::Arc;

use axum::extract::rejection::JsonRejection;
use axum::extract::{DefaultBodyLimit, Extension, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use otto_apiclient::engine::is_agent_caller;
use otto_core::api::Problem;
use otto_core::auth::AuthContext;
use otto_core::domain::{User, WorkspaceRole};
use otto_core::{Error, Id};

use crate::plan::import_draft;
use crate::store::{Source, Store};
use crate::types::*;
use crate::{gaps, jobs, make, read, reader, trial, update, view, ApiRepoCtx};

type Ctx = Arc<dyn ApiRepoCtx>;
type Auth = Extension<AuthContext>;
type ApiResult<T> = std::result::Result<T, ApiError>;

/// The largest OpenAPI document the Import sheet may send.
const IMPORT_MAX: usize = 24 * 1024 * 1024;

pub fn api_router(ctx: Ctx) -> Router {
    Router::new()
        .route(
            "/workspaces/{wid}/api-client/import-openapi",
            post(import_openapi).layer(DefaultBodyLimit::max(IMPORT_MAX)),
        )
        .route(
            "/workspaces/{wid}/api-client/repo/jobs",
            get(list_jobs).post(start_job),
        )
        .route(
            "/workspaces/{wid}/api-client/repo/jobs/{id}",
            get(get_job).delete(dismiss_job),
        )
        .route(
            "/workspaces/{wid}/api-client/repo/jobs/{id}/apply",
            post(apply_job),
        )
        .route(
            "/workspaces/{wid}/api-client/repo/collections",
            get(list_links),
        )
        .route(
            "/workspaces/{wid}/api-client/collections/{id}/repo",
            get(get_collection),
        )
        .route(
            "/workspaces/{wid}/api-client/collections/{id}/repo/gaps",
            post(start_gaps).delete(discard_gaps),
        )
        .route(
            "/workspaces/{wid}/api-client/collections/{id}/repo/gaps/accept",
            post(accept_gaps),
        )
        .route(
            "/workspaces/{wid}/api-client/collections/{id}/repo/try",
            get(try_plan).post(try_send),
        )
        .with_state(ctx)
}

pub struct ApiError(Error);

impl From<Error> for ApiError {
    fn from(e: Error) -> Self {
        ApiError(e)
    }
}

impl From<JsonRejection> for ApiError {
    fn from(e: JsonRejection) -> Self {
        ApiError(Error::Invalid(e.body_text()))
    }
}

impl IntoResponse for ApiError {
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
        if status == StatusCode::INTERNAL_SERVER_ERROR {
            tracing::error!("api from a repository: {}", self.0);
        }
        let body = Problem {
            code: self.0.code().to_string(),
            message: self.0.public_message(),
        };
        (status, Json(body)).into_response()
    }
}

async fn role(ctx: &Ctx, user: &User, ws: &Id, min: WorkspaceRole) -> ApiResult<()> {
    Ok(ctx.roles().check(user, ws, min).await?)
}

/// A decision only the person may take: an agent can read and prepare.
fn person(headers: &HeaderMap, auth: &AuthContext, what: &str) -> ApiResult<()> {
    if is_agent_caller(headers, auth) {
        return Err(ApiError(Error::Forbidden(format!(
            "{what} is for the person to do in Otto"
        ))));
    }
    Ok(())
}

/// The link of collection `id`, after the role checks on the path's workspace
/// and the collection's own.
async fn linked(
    ctx: &Ctx,
    user: &User,
    wid: &Id,
    id: &Id,
    min: WorkspaceRole,
) -> ApiResult<Source> {
    role(ctx, user, wid, WorkspaceRole::Viewer).await?;
    let collection = ctx.engine().repo().get_collection(id).await?;
    role(ctx, user, &collection.workspace_id, min).await?;
    Ok(Store::new(ctx.pool()).get(id).await?)
}

/// Run a change to its end even when the client goes away half-way.
async fn whole<T: Send + 'static>(
    work: impl Future<Output = otto_core::Result<T>> + Send + 'static,
) -> ApiResult<T> {
    tokio::spawn(work)
        .await
        .map_err(|e| ApiError(Error::Internal(format!("api from a repository: {e}"))))?
        .map_err(ApiError)
}

async fn import_openapi(
    State(ctx): State<Ctx>,
    Path(wid): Path<Id>,
    Extension(auth): Auth,
    body: std::result::Result<Json<ImportOpenApiReq>, JsonRejection>,
) -> ApiResult<Json<ImportedCollection>> {
    role(&ctx, &auth.effective_user, &wid, WorkspaceRole::Editor).await?;
    let Json(req) = body?;
    let spec = reader::spec(req.text).await?;
    let draft = read::blocking(move || import_draft(&spec)).await?;
    Ok(Json(draft))
}

async fn start_job(
    State(ctx): State<Ctx>,
    Path(wid): Path<Id>,
    Extension(auth): Auth,
    headers: HeaderMap,
    body: std::result::Result<Json<StartJobReq>, JsonRejection>,
) -> ApiResult<Json<Job>> {
    let user = auth.effective_user.clone();
    role(&ctx, &user, &wid, WorkspaceRole::Editor).await?;
    let Json(req) = body?;
    let agent = is_agent_caller(&headers, &auth);
    let (repo_id, path) = match &req.collection_id {
        None => (req.repo_id, req.path),
        Some(_) if req.repo_id.is_some() || req.path.is_some() => {
            return Err(ApiError(Error::Invalid(
                "Name a repository, a folder or a collection, not two of them".into(),
            )))
        }
        Some(id) => {
            let source = linked(&ctx, &user, &wid, id, WorkspaceRole::Editor).await?;
            // A repository removed from Otto is still a folder on disk.
            match source.repo_id {
                Some(r) if ctx.git().get_repo(&r).await.is_ok() => (Some(r), None),
                _ => (None, Some(source.root_path)),
            }
        }
    };
    let place = read::place(
        ctx.as_ref(),
        &user,
        agent,
        repo_id.as_ref(),
        path.as_deref(),
    )
    .await?;
    Ok(Json(jobs::start(ctx, user, wid, place, req.collection_id)?))
}

async fn list_jobs(
    State(ctx): State<Ctx>,
    Path(wid): Path<Id>,
    Extension(auth): Auth,
) -> ApiResult<Json<Vec<Job>>> {
    role(&ctx, &auth.effective_user, &wid, WorkspaceRole::Viewer).await?;
    Ok(Json(jobs::list(&auth.effective_user)))
}

async fn get_job(
    State(ctx): State<Ctx>,
    Path((wid, id)): Path<(Id, Id)>,
    Extension(auth): Auth,
) -> ApiResult<Json<Job>> {
    role(&ctx, &auth.effective_user, &wid, WorkspaceRole::Viewer).await?;
    Ok(Json(jobs::get(&auth.effective_user, &id)?))
}

async fn dismiss_job(
    State(ctx): State<Ctx>,
    Path((wid, id)): Path<(Id, Id)>,
    Extension(auth): Auth,
) -> ApiResult<StatusCode> {
    role(&ctx, &auth.effective_user, &wid, WorkspaceRole::Viewer).await?;
    jobs::dismiss(&auth.effective_user, &id)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn apply_job(
    State(ctx): State<Ctx>,
    Path((wid, id)): Path<(Id, Id)>,
    Extension(auth): Auth,
    headers: HeaderMap,
    body: std::result::Result<Json<ApplyReq>, JsonRejection>,
) -> ApiResult<Json<ApplyResp>> {
    person(&headers, &auth, "Saving a collection from a repository")?;
    let user = auth.effective_user.clone();
    role(&ctx, &user, &wid, WorkspaceRole::Editor).await?;
    let Json(req) = body?;
    let held = jobs::hold(&user, &id)?;
    if let Some(c) = &held.job.collection_id {
        linked(&ctx, &user, &wid, c, WorkspaceRole::Editor).await?;
    }
    let resp = whole(async move {
        let resp = match &held.job.collection_id {
            Some(c) => {
                update::apply(ctx.as_ref(), &user, c, &held.reading, req.keys.as_deref()).await?
            }
            None => {
                make::create(ctx.as_ref(), &user, &wid, &held.place, &held.reading, &req).await?
            }
        };
        held.done();
        Ok(resp)
    })
    .await?;
    Ok(Json(resp))
}

async fn list_links(
    State(ctx): State<Ctx>,
    Path(wid): Path<Id>,
    Extension(auth): Auth,
) -> ApiResult<Json<Vec<RepoLink>>> {
    let user = &auth.effective_user;
    role(&ctx, user, &wid, WorkspaceRole::Viewer).await?;
    let mut out = Vec::new();
    let mut seen: std::collections::HashMap<Id, bool> = Default::default();
    for (ws, link) in Store::new(ctx.pool()).links().await? {
        let reads = match seen.get(&ws) {
            Some(r) => *r,
            None => {
                let r = ctx
                    .roles()
                    .check(user, &ws, WorkspaceRole::Viewer)
                    .await
                    .is_ok();
                seen.insert(ws, r);
                r
            }
        };
        if reads {
            out.push(link);
        }
    }
    Ok(Json(out))
}

async fn get_collection(
    State(ctx): State<Ctx>,
    Path((wid, id)): Path<(Id, Id)>,
    Extension(auth): Auth,
) -> ApiResult<Json<RepoCollection>> {
    let source = linked(&ctx, &auth.effective_user, &wid, &id, WorkspaceRole::Viewer).await?;
    let records = Store::new(ctx.pool()).operations(&id).await?;
    Ok(Json(view::collection(ctx.as_ref(), source, records).await?))
}

async fn start_gaps(
    State(ctx): State<Ctx>,
    Path((wid, id)): Path<(Id, Id)>,
    Extension(auth): Auth,
    headers: HeaderMap,
    body: std::result::Result<Json<StartGapsReq>, JsonRejection>,
) -> ApiResult<StatusCode> {
    person(&headers, &auth, "Starting an agent on the gaps")?;
    let user = auth.effective_user.clone();
    let source = linked(&ctx, &user, &wid, &id, WorkspaceRole::Editor).await?;
    let Json(req) = body?;
    let records = Store::new(ctx.pool()).operations(&id).await?;
    // The session belongs to the collection's workspace, like its requests.
    let home = ctx.engine().repo().get_collection(&id).await?.workspace_id;
    let ws = ctx.workspaces().get(&home).await?;
    gaps::start(ctx, user, ws, source, records, req).await?;
    Ok(StatusCode::ACCEPTED)
}

async fn discard_gaps(
    State(ctx): State<Ctx>,
    Path((wid, id)): Path<(Id, Id)>,
    Extension(auth): Auth,
    headers: HeaderMap,
) -> ApiResult<StatusCode> {
    person(&headers, &auth, "Throwing a draft away")?;
    let source = linked(&ctx, &auth.effective_user, &wid, &id, WorkspaceRole::Editor).await?;
    gaps::discard(ctx.as_ref(), &source).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn accept_gaps(
    State(ctx): State<Ctx>,
    Path((wid, id)): Path<(Id, Id)>,
    Extension(auth): Auth,
    headers: HeaderMap,
    body: std::result::Result<Json<AcceptGapsReq>, JsonRejection>,
) -> ApiResult<Json<serde_json::Value>> {
    person(&headers, &auth, "Accepting what an agent proposed")?;
    let user = auth.effective_user.clone();
    linked(&ctx, &user, &wid, &id, WorkspaceRole::Editor).await?;
    let Json(req) = body?;
    let accepted = whole(async move { gaps::accept(ctx.as_ref(), &user, &id, &req).await }).await?;
    Ok(Json(serde_json::json!({ "accepted": accepted })))
}

async fn try_plan(
    State(ctx): State<Ctx>,
    Path((wid, id)): Path<(Id, Id)>,
    Extension(auth): Auth,
    Query(q): Query<TryQuery>,
) -> ApiResult<Json<TryPlan>> {
    let user = &auth.effective_user;
    role(&ctx, user, &wid, WorkspaceRole::Editor).await?;
    linked(&ctx, user, &wid, &id, WorkspaceRole::Editor).await?;
    Ok(Json(
        trial::plan(ctx.as_ref(), user, &wid, &id, &q.environment_id).await?,
    ))
}

async fn try_send(
    State(ctx): State<Ctx>,
    Path((wid, id)): Path<(Id, Id)>,
    Extension(auth): Auth,
    headers: HeaderMap,
    body: std::result::Result<Json<TryReq>, JsonRejection>,
) -> ApiResult<Json<Vec<TryResult>>> {
    person(&headers, &auth, "Trying requests on an environment")?;
    let user = &auth.effective_user;
    role(&ctx, user, &wid, WorkspaceRole::Editor).await?;
    linked(&ctx, user, &wid, &id, WorkspaceRole::Editor).await?;
    let Json(req) = body?;
    Ok(Json(
        trial::send(ctx.as_ref(), &auth, &headers, &wid, &id, &req).await?,
    ))
}
