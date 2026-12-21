//! `/jenkins/*` REST router (contract: `docs/contracts/api.md` "Jenkins").
//!
//! Page-level authorization is [`route_capability`], which the server's
//! policy table (`otto-server/src/policy.rs`) applies as `Feature::Ci`;
//! controller writes are also person-only there (`route_class` Admin).
//! Controller writes are audited as `jenkins.controller_*`.

use std::sync::Arc;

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
            message: self.0.public_message(),
        };
        (status, Json(problem)).into_response()
    }
}

pub type ApiResult<T> = std::result::Result<T, ApiErr>;

/// The `Feature::Ci` capability a `/jenkins/*` route template needs
/// (`p` without `/api/v1`), `None` for any other path. View = read, test
/// and lint; Edit = every other write under a controller (build, abort,
/// replay, input); Admin = add / edit / remove controllers. Pins, build
/// search and the facts fill are View: they write nothing to Jenkins.
pub fn route_capability(p: &str, get: bool) -> Option<Capability> {
    if let Some(rest) = p.strip_prefix("/jenkins/controllers/{id}/") {
        return Some(if get || matches!(rest, "test" | "lint" | "facts/fill") {
            Capability::View
        } else {
            Capability::Edit
        });
    }
    if p == "/jenkins/log-cache" {
        return Some(if get {
            Capability::View
        } else {
            Capability::Admin
        });
    }
    if matches!(
        p,
        "/jenkins/image-digest" | "/jenkins/pins" | "/jenkins/search"
    ) {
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
pub fn api_router(ctx: Arc<dyn JenkinsCtx>) -> Router {
    Router::new()
        .route(
            "/jenkins/controllers",
            get(list_controllers).post(create_controller),
        )
        .route(
            "/jenkins/controllers/{id}",
            get(get_controller)
                .patch(update_controller)
                .delete(delete_controller),
        )
        .route("/jenkins/controllers/{id}/test", post(test_controller))
        .merge(crate::console::router())
        .merge(crate::reads::router())
        .merge(crate::catalog::router())
        .merge(crate::registry::router())
        .merge(crate::replay::router())
        .merge(crate::diagnose::router())
        .merge(crate::analysis::router())
        .merge(crate::provenance::router())
        .merge(crate::history::router())
        .merge(crate::pins::router())
        .merge(crate::envs::router())
        .merge(crate::joblog::routes::router())
        .merge(crate::inputs::router())
        .merge(crate::agent::router())
        .with_state(ctx)
}

/// Audit a controller write; a failed audit insert is logged, never fatal.
pub async fn audit(
    ctx: &dyn JenkinsCtx,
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
async fn list_controllers(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
) -> ApiResult<Json<Vec<JenkinsController>>> {
    Ok(Json(controllers::list(&ctx.pool()).await?))
}

/// POST /jenkins/controllers — Jenkins:Admin → 201
async fn create_controller(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<CreateControllerReq>,
) -> ApiResult<(StatusCode, Json<JenkinsController>)> {
    let c = controllers::create(ctx.as_ref(), &user.id, req).await?;
    audit(
        ctx.as_ref(),
        &user,
        "controller_create",
        &c.id,
        audit_detail(&c),
    )
    .await;
    Ok((StatusCode::CREATED, Json(c)))
}

/// GET /jenkins/controllers/{id} — Jenkins:View
async fn get_controller(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path(id): Path<Id>,
) -> ApiResult<Json<JenkinsController>> {
    Ok(Json(controllers::get(&ctx.pool(), &id).await?))
}

/// PATCH /jenkins/controllers/{id} — Jenkins:Admin
async fn update_controller(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<PatchControllerReq>,
) -> ApiResult<Json<JenkinsController>> {
    let token_changed = req.token.as_deref().is_some_and(|t| !t.trim().is_empty());
    let c = controllers::update(ctx.as_ref(), &id, req).await?;
    let mut detail = audit_detail(&c);
    detail["token_changed"] = token_changed.into();
    audit(ctx.as_ref(), &user, "controller_update", &c.id, detail).await;
    Ok(Json(c))
}

/// DELETE /jenkins/controllers/{id} — Jenkins:Admin → 204 (removes the Keychain item)
async fn delete_controller(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<StatusCode> {
    let c = controllers::get(&ctx.pool(), &id).await?;
    controllers::delete(ctx.as_ref(), &c.id).await?;
    audit(
        ctx.as_ref(),
        &user,
        "controller_delete",
        &c.id,
        audit_detail(&c),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// POST /jenkins/controllers/{id}/test — Jenkins:View. Always 200; a failed
/// connection is `ok: false` with the next step in `message`.
async fn test_controller(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path(id): Path<Id>,
) -> ApiResult<Json<JenkinsTestResp>> {
    let c = controllers::get(&ctx.pool(), &id).await?;
    Ok(Json(controllers::test(ctx.as_ref(), &c).await))
}
