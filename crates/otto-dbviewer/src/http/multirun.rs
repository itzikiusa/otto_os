//! Multi-target / parameterised run routes ("Run on…"). Every target
//! connection is gated exactly like `POST …/db/query` (`Editor`; global
//! connections: the Database grant), checked for ALL targets before anything
//! is probed or run. Jobs are owner-scoped: another user's multi-run is a 404
//! (root sees all).

use super::*;
use crate::multirun::{MultiRunSpec, StartMultiRunReq};

/// Load every distinct target connection and require `Editor` on each.
async fn check_targets(
    ctx: &dyn DbViewerCtx,
    user: &User,
    spec: &MultiRunSpec,
) -> Result<Vec<Connection>, Error> {
    let mut unique_ids: Vec<&Id> = Vec::with_capacity(spec.targets.len());
    for t in &spec.targets {
        if !unique_ids.contains(&&t.connection_id) {
            unique_ids.push(&t.connection_id);
        }
    }
    let db = ctx.db();
    let conns =
        futures_util::future::try_join_all(unique_ids.into_iter().map(|id| db.get_connection(id)))
            .await?;
    for conn in &conns {
        check_conn_role(ctx, user, conn, WorkspaceRole::Editor).await?;
    }
    Ok(conns)
}

/// `POST /db/multi-run/plan` — the preview: final statement per run, write /
/// guard flags, ClickHouse cluster detection per target. Runs only the
/// read-only topology probes.
pub(super) async fn plan(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(spec): Json<MultiRunSpec>,
) -> ApiResult<Response> {
    check_targets(&ctx, &user, &spec).await?;
    Ok(Json(ctx.db().multi_run_plan(&user.id, &spec).await?).into_response())
}

/// `POST /db/multi-runs` — start a multi-run in the background (202 + the job).
/// A guarded write without `confirm_write` is refused before anything runs.
pub(super) async fn start(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<StartMultiRunReq>,
) -> ApiResult<Response> {
    let conns = check_targets(&ctx, &user, &req.spec).await?;
    let (job, meta) = ctx.db().multi_run_start(&user.id, &req).await?;
    // Audit every confirmed guarded write — the same hook a confirmed single
    // run fires — once per run, with the exact statement it sends.
    if req.confirm_write {
        for (conn_id, statement) in &meta.confirmed_writes {
            if let Some(conn) = conns.iter().find(|c| &c.id == conn_id) {
                ctx.on_confirmed_write(&user, conn, statement);
            }
        }
    }
    Ok((StatusCode::ACCEPTED, Json(job)).into_response())
}

/// `GET /db/multi-runs` — the caller's retained multi-runs, newest first.
pub(super) async fn list(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<Response> {
    Ok(Json(ctx.db().multi_run_list(&user.id, user.is_root)).into_response())
}

/// `?since=<seq>` on `GET /db/multi-runs/{rid}`.
#[derive(Debug, Default, serde::Deserialize)]
pub(super) struct SinceQuery {
    since: Option<u64>,
}

/// `GET /db/multi-runs/{rid}` — status, summary and per-run detail (no rows);
/// with `?since=<seq>` only the runs changed after it (`partial: true`).
pub(super) async fn get_one(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(rid): Path<String>,
    Query(q): Query<SinceQuery>,
) -> ApiResult<Response> {
    Ok(Json(
        ctx.db()
            .multi_run_get_since(&user.id, user.is_root, &rid, q.since)?,
    )
    .into_response())
}

/// `GET /db/multi-runs/{rid}/items/{index}` — one run's full statement and
/// retained result. Result data: the caller must still hold `Editor` on the
/// run's connection (as for `…/db/query-status`).
pub(super) async fn item(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((rid, index)): Path<(String, usize)>,
) -> ApiResult<Response> {
    let detail = ctx
        .db()
        .multi_run_item(&user.id, user.is_root, &rid, index)?;
    let conn = ctx.db().get_connection(&detail.connection_id).await?;
    check_conn_role(&ctx, &user, &conn, WorkspaceRole::Editor).await?;
    Ok(Json(detail).into_response())
}

/// `POST /db/multi-runs/{rid}/cancel` — stop the multi-run (idempotent).
pub(super) async fn cancel(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(rid): Path<String>,
) -> ApiResult<Response> {
    Ok(Json(ctx.db().multi_run_cancel(&user.id, user.is_root, &rid)?).into_response())
}
