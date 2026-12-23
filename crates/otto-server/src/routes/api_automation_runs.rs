//! Durable, cancellable automation execution. Inputs are pinned before spawning;
//! each completed step is saved before starting the next outbound request.
use crate::auth::{require_ws_role, CurrentAuthContext, CurrentUser};
use crate::error::{ApiError, ApiResult};
use crate::state::ServerCtx;
use axum::extract::{Path, Query, State};
use axum::{http::HeaderMap, Json};
use otto_apiclient::engine::{self, ApiClientCtx};
use otto_core::api::{ApiAutomationRun, StartApiAutomationRunReq};
use otto_core::domain::WorkspaceRole;
use otto_core::{Error, Id};
use otto_state::{api_runs::ApiRunsRepo, ApiClientRepo};
use serde::Deserialize;

fn db_error(e: sqlx::Error) -> ApiError {
    ApiError(if matches!(e, sqlx::Error::RowNotFound) {
        Error::NotFound("automation run".into())
    } else {
        Error::Internal(e.to_string())
    })
}

pub async fn start(
    Path((wid, id)): Path<(Id, Id)>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    CurrentAuthContext(auth): CurrentAuthContext,
    headers: HeaderMap,
    Json(options): Json<StartApiAutomationRunReq>,
) -> ApiResult<Json<ApiAutomationRun>> {
    require_ws_role(&ctx, &user, &wid, WorkspaceRole::Editor).await?;
    let automation = ApiClientRepo::new(ctx.pool.clone())
        .get_automation(&id)
        .await?;
    require_ws_role(&ctx, &user, &automation.workspace_id, WorkspaceRole::Editor).await?;
    let agent = engine::is_agent_caller(&headers, &auth);
    if !agent {
        otto_messaging::ask_before_run(&ctx, &user, &automation, &options).await?;
    }
    let (run, task) =
        engine::start_run(ctx.clone_arc(), automation, options, &user.id, agent, None).await?;
    otto_core::supervise::spawn_boxed(task);
    Ok(Json(run))
}

#[derive(Deserialize)]
pub struct ListQuery {
    pub automation_id: Option<String>,
    pub before: Option<String>,
}
pub async fn list(
    Path(wid): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Query(q): Query<ListQuery>,
) -> ApiResult<Json<Vec<ApiAutomationRun>>> {
    require_ws_role(&ctx, &user, &wid, WorkspaceRole::Editor).await?;
    let reach = crate::routes::api_client::reach(&ctx, &user, WorkspaceRole::Editor).await?;
    let rows = ApiRunsRepo(ctx.pool.clone())
        .list(&reach, q.automation_id.as_deref(), q.before.as_deref())
        .await
        .map_err(db_error)?;
    Ok(Json(rows))
}
#[derive(Deserialize)]
pub struct GetQuery {
    pub after: Option<usize>,
}
pub async fn get(
    Path((wid, id)): Path<(Id, Id)>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Query(q): Query<GetQuery>,
) -> ApiResult<Json<ApiAutomationRun>> {
    require_ws_role(&ctx, &user, &wid, WorkspaceRole::Editor).await?;
    let repo = ApiRunsRepo(ctx.pool.clone());
    let ws = repo.workspace_of(&id).await.map_err(db_error)?;
    require_ws_role(&ctx, &user, &ws, WorkspaceRole::Editor).await?;
    let run = match q.after {
        Some(after) => repo.get_after(&ws, &id, after).await,
        None => repo.get(&ws, &id).await,
    }
    .map_err(db_error)?;
    Ok(Json(run))
}
pub async fn cancel(
    Path((wid, id)): Path<(Id, Id)>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<ApiAutomationRun>> {
    require_ws_role(&ctx, &user, &wid, WorkspaceRole::Editor).await?;
    let runs = ApiRunsRepo(ctx.pool.clone());
    let ws = runs.workspace_of(&id).await.map_err(db_error)?;
    require_ws_role(&ctx, &user, &ws, WorkspaceRole::Editor).await?;
    let run = runs.get(&ws, &id).await.map_err(db_error)?;
    engine::cancel_run(&id);
    Ok(Json(run))
}
