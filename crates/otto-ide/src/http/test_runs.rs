//! A finished test run's coverage report and its configuration's test history.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::{Extension, Json};
use otto_core::auth::AuthUser;

use super::ApiResult;
use crate::types::{IdeCoverageResp, IdeTestHistoryResp};
use crate::IdeCtx;

pub(super) async fn get_run_coverage(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(run_id): Path<String>,
) -> ApiResult<Json<IdeCoverageResp>> {
    Ok(Json(
        ctx.ide().environments.coverage_for_user(&user, &run_id)?,
    ))
}

pub(super) async fn get_run_history(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(run_id): Path<String>,
) -> ApiResult<Json<IdeTestHistoryResp>> {
    Ok(Json(
        ctx.ide()
            .environments
            .test_history_for_user(&user, &run_id)?,
    ))
}
