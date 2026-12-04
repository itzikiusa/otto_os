//! A finished test run's coverage report and its configuration's test history.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::{Extension, Json};
use otto_core::auth::AuthUser;
use serde::Deserialize;

use super::ApiResult;
use crate::types::{IdeCoverageResp, IdeTestHistoryResp, IdeTestSession};
use crate::IdeCtx;

#[derive(Debug, Default, Deserialize)]
pub(super) struct HistoryQuery {
    #[serde(default)]
    pub summary: bool,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub max_bytes: Option<usize>,
}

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
    Query(q): Query<HistoryQuery>,
) -> ApiResult<Json<IdeTestHistoryResp>> {
    Ok(Json(
        ctx.ide().environments.test_history_filtered_for_user(
            &user,
            &run_id,
            q.summary,
            q.session_id.as_deref(),
            q.max_bytes,
        )?,
    ))
}

pub(super) async fn get_run_history_detail(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((run_id, session_id)): Path<(String, String)>,
    Query(q): Query<HistoryQuery>,
) -> ApiResult<Json<IdeTestSession>> {
    Ok(Json(ctx.ide().environments.test_history_detail_for_user(
        &user,
        &run_id,
        &session_id,
        q.max_bytes,
    )?))
}
