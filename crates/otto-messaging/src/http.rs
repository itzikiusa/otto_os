//! The routes, under `/workspaces/{wid}/api-client/` like the rest of the API
//! client (feature `api_client`: View to read, Edit to change). Connections are
//! a person's to set up; an agent can list them and send to those that are not
//! production.

use std::sync::Arc;

use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use otto_apiclient::engine::{
    caller_source, check_override_vars, is_agent_caller, resolve_environment,
};
use otto_core::api::Problem;
use otto_core::auth::{request_is_agent, AuthContext};
use otto_core::domain::{User, WorkspaceRole};
use otto_core::{Error, Id};
use serde::Deserialize;

use crate::service::{self, Job};
use crate::types::*;
use crate::{connections, MessagingCtx};

type Ctx = Arc<dyn MessagingCtx>;
type Auth = Extension<AuthContext>;
type ApiResult<T> = std::result::Result<T, ApiError>;

pub fn api_router(ctx: Ctx) -> Router {
    Router::new()
        .route(
            "/workspaces/{wid}/api-client/message-connections",
            get(list).post(create),
        )
        .route(
            "/workspaces/{wid}/api-client/message-connections/test",
            post(test),
        )
        .route(
            "/workspaces/{wid}/api-client/message-connections/{id}",
            patch(update).delete(remove),
        )
        .route(
            "/workspaces/{wid}/api-client/message-connections/{id}/duplicate",
            post(duplicate),
        )
        .route(
            "/workspaces/{wid}/api-client/message-destinations/{kind}/{id}",
            get(destinations),
        )
        .route("/workspaces/{wid}/api-client/messages/send", post(send))
        .with_state(ctx)
}

struct ApiError(Error);

impl<E: Into<Error>> From<E> for ApiError {
    fn from(e: E) -> Self {
        ApiError(e.into())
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
            tracing::error!("messages: {}", self.0);
        }
        let body = Problem {
            code: self.0.code().to_string(),
            message: self.0.public_message(),
        };
        (status, Json(body)).into_response()
    }
}

fn is_agent(headers: &HeaderMap, auth: &AuthContext) -> bool {
    is_agent_caller(headers, auth) || request_is_agent()
}

fn person(headers: &HeaderMap, auth: &AuthContext) -> ApiResult<()> {
    if is_agent(headers, auth) {
        return Err(ApiError(Error::Forbidden(
            "message connections are for the person to set up in Otto".into(),
        )));
    }
    Ok(())
}

async fn viewer(ctx: &Ctx, user: &User, wid: &Id) -> ApiResult<()> {
    Ok(ctx.roles().check(user, wid, WorkspaceRole::Viewer).await?)
}

async fn list(
    State(ctx): State<Ctx>,
    Extension(auth): Auth,
    Path(wid): Path<Id>,
) -> ApiResult<Json<MessageConnections>> {
    viewer(&ctx, &auth.effective_user, &wid).await?;
    let found = connections::list(ctx.as_ref(), &auth.effective_user, &wid).await?;
    Ok(Json(found))
}

async fn create(
    State(ctx): State<Ctx>,
    Extension(auth): Auth,
    headers: HeaderMap,
    Path(wid): Path<Id>,
    Json(req): Json<UpsertMessageConnectionReq>,
) -> ApiResult<(StatusCode, Json<MessageConnection>)> {
    person(&headers, &auth)?;
    let made = connections::create(ctx.as_ref(), &auth.effective_user, &wid, req).await?;
    Ok((StatusCode::CREATED, Json(made)))
}

async fn update(
    State(ctx): State<Ctx>,
    Extension(auth): Auth,
    headers: HeaderMap,
    Path((wid, id)): Path<(Id, Id)>,
    Json(req): Json<UpsertMessageConnectionReq>,
) -> ApiResult<Json<MessageConnection>> {
    person(&headers, &auth)?;
    let saved = connections::update(ctx.as_ref(), &auth.effective_user, &wid, &id, req).await?;
    Ok(Json(saved))
}

async fn duplicate(
    State(ctx): State<Ctx>,
    Extension(auth): Auth,
    headers: HeaderMap,
    Path((wid, id)): Path<(Id, Id)>,
) -> ApiResult<(StatusCode, Json<MessageConnection>)> {
    person(&headers, &auth)?;
    let made = connections::duplicate(ctx.as_ref(), &auth.effective_user, &wid, &id).await?;
    Ok((StatusCode::CREATED, Json(made)))
}

async fn remove(
    State(ctx): State<Ctx>,
    Extension(auth): Auth,
    headers: HeaderMap,
    Path((wid, id)): Path<(Id, Id)>,
) -> ApiResult<StatusCode> {
    person(&headers, &auth)?;
    connections::delete(ctx.as_ref(), &auth.effective_user, &wid, &id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn test(
    State(ctx): State<Ctx>,
    Extension(auth): Auth,
    headers: HeaderMap,
    Path(wid): Path<Id>,
    Json(req): Json<TestConnectionReq>,
) -> ApiResult<Json<TestConnectionResp>> {
    let user = &auth.effective_user;
    viewer(&ctx, user, &wid).await?;
    let agent = is_agent(&headers, &auth);
    if req.draft.is_some() {
        // A draft names any address: that is setting one up.
        person(&headers, &auth)?;
    }
    Ok(Json(
        connections::test(ctx.as_ref(), user, &wid, req, !agent).await?,
    ))
}

#[derive(Deserialize)]
struct DestinationsQuery {
    #[serde(default)]
    region: Option<String>,
}

async fn destinations(
    State(ctx): State<Ctx>,
    Extension(auth): Auth,
    Path((wid, kind, id)): Path<(Id, String, Id)>,
    Query(q): Query<DestinationsQuery>,
) -> ApiResult<Json<Destinations>> {
    let user = &auth.effective_user;
    viewer(&ctx, user, &wid).await?;
    let kind = BrokerKind::parse(&kind)
        .ok_or_else(|| Error::Invalid(format!("'{kind}' is not a message broker")))?;
    let region = q.region.as_deref().map(str::trim).filter(|r| !r.is_empty());
    Ok(Json(
        connections::destinations(ctx.as_ref(), user, kind, &id, region).await?,
    ))
}

async fn send(
    State(ctx): State<Ctx>,
    Extension(auth): Auth,
    headers: HeaderMap,
    Path(wid): Path<Id>,
    Json(req): Json<SendMessageReq>,
) -> ApiResult<Json<SendMessageResp>> {
    let user = auth.effective_user.clone();
    let engine = ctx.engine();
    engine.require_editor(&user, &wid).await?;
    let agent = is_agent(&headers, &auth);
    let repo = engine.repo_for(&user.id).await?;
    let (env_vars, environment, env_blob) =
        resolve_environment(engine.as_ref(), &repo, &wid, req.environment_id.as_ref()).await?;
    let mut vars = env_vars.clone();
    if let Some(overrides) = &req.vars {
        let overrides = overrides
            .as_object()
            .ok_or_else(|| Error::Invalid("vars must be a JSON object".into()))?;
        check_override_vars(overrides).map_err(Error::Invalid)?;
        vars.extend(overrides.clone());
    }
    if let Some(id) = &req.request_id {
        let saved = repo.get_request(id).await?;
        if !repo.reaches(&saved.workspace_id, &wid) {
            return Err(ApiError(Error::NotFound("api request".into())));
        }
    }
    let resp = service::send(
        ctx,
        Job {
            wid,
            user,
            settings: req.message,
            body: req.body,
            vars,
            env_vars,
            env_blob,
            secret_keys: environment
                .as_ref()
                .map(|env| env.secret_keys.clone())
                .unwrap_or_default(),
            environment_id: environment.map(|env| env.id),
            agent,
            confirmed: req.confirm && !agent,
            confirm_new_host: req.confirm_new_host && !agent,
            confirm_target: req.confirm_target.filter(|_| !agent),
            request_id: req.request_id,
            name: req.name,
            source: Some(caller_source(&headers)),
        },
    )
    .await?;
    Ok(Json(resp))
}
