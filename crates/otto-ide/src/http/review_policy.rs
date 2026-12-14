//! Shared administrative limits for previously saved review totals.

#[path = "review_policy/store.rs"]
mod store;

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::{Extension, Json};
use otto_core::auth::{request_is_person, root_authority, AuthUser};
use otto_core::domain::User;
use otto_core::Error;
use serde_json::Value;

use super::{security::project_roots, ApiResult};
use crate::IdeCtx;

pub(super) async fn get(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    policy(ctx, user, id, None).await
}

pub(super) async fn change(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
    Json(change): Json<store::Change>,
) -> ApiResult<Json<Value>> {
    if !request_is_person() {
        return Err(Error::Forbidden("Only a person may change shared limits.".into()).into());
    }
    policy(ctx, user, id, Some(change)).await
}

async fn policy(
    ctx: Arc<dyn IdeCtx>,
    user: User,
    id: String,
    change: Option<store::Change>,
) -> ApiResult<Json<Value>> {
    project_roots(&ctx, &user, &id).await?;
    let person = request_is_person();
    let root = person && root_authority(&user);
    let state = store::state(&ctx.pool(), &id, &user.id, person, root, change).await?;
    Ok(Json(state))
}
