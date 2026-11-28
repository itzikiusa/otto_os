//! `/jenkins/*` REST router (contract: `docs/contracts/api.md` "Jenkins").
//!
//! Page-level authorization is [`route_capability`], which the server's
//! policy table (`otto-server/src/policy.rs`) applies as `Feature::Jenkins`;
//! controller writes are also person-only there (`route_class` Admin).
//! Controller writes are audited as `jenkins.controller_*`.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use otto_core::api::Problem;
use otto_core::auth::AuthUser;
use otto_core::domain::{Capability, User};
use otto_core::{Error, Id};
use otto_state::{AuditRepo, NewAuditEntry};
use serde_json::json;

use crate::controllers::{
    self, CreateControllerReq, JenkinsController, JenkinsTestResp, PatchControllerReq,
};
use crate::JenkinsCtx;

/// Problem-details mapper (orphan rule: no IntoResponse for `otto_core::Error` here).
pub struct ApiErr(pub Error);

impl From<Error> for ApiErr {
    fn from(e: Error) -> Self {
        ApiErr(e)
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
        let problem = Problem {
            code: self.0.code().to_string(),
            message: self.0.to_string(),
        };
        (status, Json(problem)).into_response()
    }
}

pub type ApiResult<T> = std::result::Result<T, ApiErr>;

/// The `Feature::Jenkins` capability a `/jenkins/*` route template needs
/// (`p` without `/api/v1`), `None` for any other path. View = read, test
/// and lint; Edit = every other write under a controller (build, abort,
/// replay, input); Admin = add / edit / remove controllers.
pub fn route_capability(p: &str, get: bool) -> Option<Capability> {
    if let Some(rest) = p.strip_prefix("/jenkins/controllers/{id}/") {
        return Some(if get || matches!(rest, "test" | "lint") {
            Capability::View
        } else {
            Capability::Edit
        });
    }
    if p == "/jenkins/image-digest" {
        return Some(Capability::View);
    }
    if p == "/jenkins/controllers" || p == "/jenkins/controllers/{id}" {
        return Some(if get {
            Capability::View
        } else {
            Capability::Admin
        });
    }
    None
}

/// REST routes; the server nests this under `/api/v1` and supplies the state.
pub fn api_router<S: JenkinsCtx>() -> Router<S> {
    Router::new()
        .route(
            "/jenkins/controllers",
            get(list_controllers::<S>).post(create_controller::<S>),
        )
        .route(
            "/jenkins/controllers/{id}",
            get(get_controller::<S>)
                .patch(update_controller::<S>)
                .delete(delete_controller::<S>),
        )
        .route("/jenkins/controllers/{id}/test", post(test_controller::<S>))
        .merge(crate::console::router::<S>())
        .merge(crate::reads::router::<S>())
        .merge(crate::catalog::router::<S>())
        .merge(crate::registry::router::<S>())
        .merge(crate::replay::router::<S>())
        .merge(crate::diagnose::router::<S>())
}

/// Audit a controller write; a failed audit insert is logged, never fatal.
pub async fn audit<S: JenkinsCtx>(
    ctx: &S,
    user: &User,
    action: &str,
    target: &Id,
    detail: serde_json::Value,
) {
    if let Err(e) = AuditRepo::new(ctx.pool())
        .insert(NewAuditEntry {
            user_id: Some(user.id.clone()),
            action: format!("jenkins.{action}"),
            target: Some(target.clone()),
            detail: Some(detail),
            ip: None,
        })
        .await
    {
        tracing::warn!("jenkins audit ({action}): {e}");
    }
}

fn audit_detail(c: &JenkinsController) -> serde_json::Value {
    json!({ "name": c.name, "url": c.url, "username": c.username, "environment": c.environment })
}

/// GET /jenkins/controllers — Jenkins:View
async fn list_controllers<S: JenkinsCtx>(
    State(ctx): State<S>,
) -> ApiResult<Json<Vec<JenkinsController>>> {
    Ok(Json(controllers::list(&ctx.pool()).await?))
}

/// POST /jenkins/controllers — Jenkins:Admin → 201
async fn create_controller<S: JenkinsCtx>(
    State(ctx): State<S>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<CreateControllerReq>,
) -> ApiResult<(StatusCode, Json<JenkinsController>)> {
    let c = controllers::create(&ctx, &user.id, req).await?;
    audit(&ctx, &user, "controller_create", &c.id, audit_detail(&c)).await;
    Ok((StatusCode::CREATED, Json(c)))
}

/// GET /jenkins/controllers/{id} — Jenkins:View
async fn get_controller<S: JenkinsCtx>(
    State(ctx): State<S>,
    Path(id): Path<Id>,
) -> ApiResult<Json<JenkinsController>> {
    Ok(Json(controllers::get(&ctx.pool(), &id).await?))
}

/// PATCH /jenkins/controllers/{id} — Jenkins:Admin
async fn update_controller<S: JenkinsCtx>(
    State(ctx): State<S>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<PatchControllerReq>,
) -> ApiResult<Json<JenkinsController>> {
    let token_changed = req.token.as_deref().is_some_and(|t| !t.trim().is_empty());
    let c = controllers::update(&ctx, &id, req).await?;
    let mut detail = audit_detail(&c);
    detail["token_changed"] = token_changed.into();
    audit(&ctx, &user, "controller_update", &id, detail).await;
    Ok(Json(c))
}

/// DELETE /jenkins/controllers/{id} — Jenkins:Admin → 204 (removes the Keychain item)
async fn delete_controller<S: JenkinsCtx>(
    State(ctx): State<S>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<StatusCode> {
    let c = controllers::get(&ctx.pool(), &id).await?;
    controllers::delete(&ctx, &id).await?;
    audit(&ctx, &user, "controller_delete", &id, audit_detail(&c)).await;
    Ok(StatusCode::NO_CONTENT)
}

/// POST /jenkins/controllers/{id}/test — Jenkins:View. Always 200; a failed
/// connection is `ok: false` with the next step in `message`.
async fn test_controller<S: JenkinsCtx>(
    State(ctx): State<S>,
    Path(id): Path<Id>,
) -> ApiResult<Json<JenkinsTestResp>> {
    let c = controllers::get(&ctx.pool(), &id).await?;
    Ok(Json(controllers::test(&ctx, &c).await))
}
