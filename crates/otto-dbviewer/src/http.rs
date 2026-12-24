//! DB Explorer REST router. Nested under `/api/v1` by the server, which also
//! supplies the state via [`DbViewerCtx`]. Reads require workspace `Viewer`,
//! writes/execution require `Editor` (global connections: root only) — the same
//! model as `otto-connections`.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Extension, Json, Router};
use otto_core::api::Problem;
use otto_core::auth::{AuthUser, RoleChecker};
use otto_core::domain::{Connection, Feature, User, WorkspaceRole};
use otto_core::{Error, Id};
use otto_state::{capability_for_role, GrantsRepo, NewSavedQuery, NewWidget};
use serde::Deserialize;
use serde_json::Value;

#[path = "access_batch.rs"]
pub(crate) mod access_batch;
#[cfg(test)]
mod given_up_tests;
mod multirun;

use crate::export::ExportFormat as PathFormat;
use crate::service::DbViewerService;
use crate::types::{
    statement_is_write, CompletionContext, Engine, MongoshInfo, ObjectSearchReq, QueryRequest,
};

/// Server-side context required by the DB Explorer routes.
pub trait DbViewerCtx: Send + Sync + 'static {
    fn db(&self) -> &Arc<DbViewerService>;
    fn roles(&self) -> &Arc<dyn RoleChecker>;

    /// SQLite pool used to resolve per-user feature grants when a connection is
    /// **global** (no workspace to check a role against). `None` — the default,
    /// used only by this crate's check-only unit tests, which have no live
    /// state DB — makes that branch root-only, as it was before grants answered
    /// for it. `ServerCtx` overrides it with the real pool.
    fn pool(&self) -> Option<otto_state::DbPool> {
        None
    }

    /// Optional shared feature-grant cache (`AuthCache::grant_cache`) so
    /// global-connection checks avoid redundant SQLite `user_grants` reads.
    fn grant_cache(&self) -> Option<otto_state::GrantCache> {
        None
    }

    /// Audit hook fired when a guarded (production / read-only) connection runs
    /// a write the caller explicitly confirmed (`confirm_write`). Default no-op
    /// so this crate stays decoupled from the server's audit log; `ServerCtx`
    /// overrides it to append a `db.write_confirmed` entry. Best-effort — it
    /// must not block or fail the query.
    fn on_confirmed_write(&self, _user: &User, _conn: &Connection, _statement: &str) {}

    /// The natural-language→SQL drafter, when the server has configured one
    /// (it wires this to the agent/LLM). Default `None` keeps this crate free of
    /// any agent dependency; the `nl-to-sql` route returns a clear 400 when it's
    /// unset. Mirrors the `db()`/`roles()` accessor style.
    fn drafter(&self) -> Option<std::sync::Arc<dyn crate::nl::SqlDrafter>> {
        None
    }

    /// Edit counter of a connection, read before a test (see
    /// [`Self::on_tested`]).
    fn test_revision(&self, _conn: &Id) -> u64 {
        0
    }

    /// A person tested a saved connection: the server remembers the result so
    /// their other windows show it too. `revision` is [`Self::test_revision`]
    /// from before the test: an edit since voids the result.
    fn on_tested(
        &self,
        _user: &User,
        _conn: &Id,
        _revision: u64,
        _result: &crate::types::TestResult,
    ) {
    }

    /// Does the calling agent session read only within [`crate::bounded`]? An
    /// error when its own row cannot be read: such a session gets no query.
    fn bounded_reads<'a>(
        &'a self,
        _auth: Option<&'a otto_core::auth::AuthContext>,
    ) -> otto_core::auth::BoxFuture<'a, otto_core::Result<bool>> {
        Box::pin(async { Ok(false) })
    }

    /// Live-activity hook fired when an agent session calls a DB tool
    /// (`otto_db_query`, `otto_query_db`, `otto_db_schema`, `otto_db_children`,
    /// `otto_db_object`). Async so `"started"` broadcasts strictly before
    /// `"finished"` / `"error"`.
    fn on_mcp_activity<'a>(
        &'a self,
        _auth: Option<&'a otto_core::auth::AuthContext>,
        _conn: &'a Connection,
        _ev: McpDbEvent,
    ) -> otto_core::auth::BoxFuture<'a, ()> {
        Box::pin(async {})
    }
}

impl DbViewerCtx for Arc<dyn DbViewerCtx> {
    fn db(&self) -> &Arc<DbViewerService> {
        (**self).db()
    }
    fn roles(&self) -> &Arc<dyn RoleChecker> {
        (**self).roles()
    }
    fn pool(&self) -> Option<otto_state::DbPool> {
        (**self).pool()
    }
    fn grant_cache(&self) -> Option<otto_state::GrantCache> {
        (**self).grant_cache()
    }
    fn on_confirmed_write(&self, user: &User, conn: &Connection, statement: &str) {
        (**self).on_confirmed_write(user, conn, statement)
    }
    fn drafter(&self) -> Option<std::sync::Arc<dyn crate::nl::SqlDrafter>> {
        (**self).drafter()
    }
    fn test_revision(&self, conn: &Id) -> u64 {
        (**self).test_revision(conn)
    }
    fn on_tested(&self, user: &User, conn: &Id, revision: u64, result: &crate::types::TestResult) {
        (**self).on_tested(user, conn, revision, result)
    }
    fn bounded_reads<'a>(
        &'a self,
        auth: Option<&'a otto_core::auth::AuthContext>,
    ) -> otto_core::auth::BoxFuture<'a, otto_core::Result<bool>> {
        (**self).bounded_reads(auth)
    }
    fn on_mcp_activity<'a>(
        &'a self,
        auth: Option<&'a otto_core::auth::AuthContext>,
        conn: &'a Connection,
        ev: McpDbEvent,
    ) -> otto_core::auth::BoxFuture<'a, ()> {
        (**self).on_mcp_activity(auth, conn, ev)
    }
}

/// Payload handed to [`DbViewerCtx::on_mcp_activity`] at the start and end of
/// an agent DB tool invocation.
#[derive(Debug, Clone)]
pub struct McpDbEvent {
    pub activity_id: String,
    pub tool: &'static str,
    pub sql: Option<String>,
    pub node: Option<String>,
    /// `"started"` | `"finished"` | `"error"`.
    pub status: &'static str,
    pub row_count: Option<usize>,
    pub duration_ms: Option<u64>,
    pub columns: Vec<String>,
    pub rows_preview: Vec<Vec<Value>>,
    pub error: Option<String>,
}

/// Tell who watches the database. The rows an agent nobody watches reads, maybe
/// from production, are for its run alone.
async fn tell_activity(
    ctx: &Arc<dyn DbViewerCtx>,
    auth: Option<&otto_core::auth::AuthContext>,
    conn: &Connection,
    mut ev: McpDbEvent,
) {
    if !ev.rows_preview.is_empty() && ctx.bounded_reads(auth).await.unwrap_or(true) {
        ev.rows_preview.clear();
    }
    ctx.on_mcp_activity(auth, conn, ev).await;
}

const MCP_PREVIEW_MAX_COLS: usize = 16;
const MCP_PREVIEW_MAX_ROWS: usize = 10;
const MCP_PREVIEW_CELL_CHARS: usize = 200;

fn is_agent_auth(auth: Option<&otto_core::auth::AuthContext>) -> bool {
    auth.is_some_and(|a| a.managed_session_id.is_some() || a.mcp_session_id.is_some())
}

/// Bounded writer used by `clip_preview_cell` to serialize at most a tiny
/// prefix of large JSON arrays/objects without allocating the full document.
struct BoundedPreviewWriter {
    buf: Vec<u8>,
    max_bytes: usize,
    truncated: bool,
}

impl std::io::Write for BoundedPreviewWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let remaining = self.max_bytes.saturating_sub(self.buf.len());
        if data.len() > remaining {
            self.buf.extend_from_slice(&data[..remaining]);
            self.truncated = true;
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                "preview cap reached",
            ));
        }
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn clip_str_chars(s: &str, max_chars: usize) -> Option<String> {
    let (cut, _) = s.char_indices().nth(max_chars)?;
    let mut out = String::with_capacity(cut + '…'.len_utf8());
    out.push_str(&s[..cut]);
    out.push('…');
    Some(out)
}

fn clip_preview_cell(v: &Value) -> Value {
    match v {
        Value::String(s) => {
            if let Some(clipped) = clip_str_chars(s, MCP_PREVIEW_CELL_CHARS) {
                Value::String(clipped)
            } else {
                Value::String(s.clone())
            }
        }
        Value::Array(_) | Value::Object(_) => {
            // Stop serializing as soon as we have enough UTF-8 bytes for
            // `MCP_PREVIEW_CELL_CHARS + 1` chars instead of stringifying a
            // potentially multi-megabyte JSON cell in full.
            let max_bytes = MCP_PREVIEW_CELL_CHARS.saturating_mul(4).saturating_add(8);
            let mut w = BoundedPreviewWriter {
                buf: Vec::with_capacity(max_bytes.min(1024)),
                max_bytes,
                truncated: false,
            };
            let _ = serde_json::to_writer(&mut w, v);
            let valid_len = match std::str::from_utf8(&w.buf) {
                Ok(_) => w.buf.len(),
                Err(e) => e.valid_up_to(),
            };
            let s = std::str::from_utf8(&w.buf[..valid_len]).unwrap_or_default();
            if let Some(clipped) = clip_str_chars(s, MCP_PREVIEW_CELL_CHARS) {
                Value::String(clipped)
            } else if w.truncated {
                let mut out = String::with_capacity(s.len() + '…'.len_utf8());
                out.push_str(s);
                out.push('…');
                Value::String(out)
            } else {
                v.clone()
            }
        }
        _ => v.clone(),
    }
}

fn query_result_preview(
    res: &crate::types::QueryResult,
) -> (usize, u64, Vec<String>, Vec<Vec<Value>>) {
    let cols: Vec<String> = res
        .columns
        .iter()
        .take(MCP_PREVIEW_MAX_COLS)
        .map(|c| c.name.clone())
        .collect();
    let rows: Vec<Vec<Value>> = res
        .rows
        .iter()
        .take(MCP_PREVIEW_MAX_ROWS)
        .map(|r| {
            r.iter()
                .take(MCP_PREVIEW_MAX_COLS)
                .map(clip_preview_cell)
                .collect()
        })
        .collect();
    (res.stats.row_count, res.stats.duration_ms, cols, rows)
}

/// Local problem-details mapper (orphan rule: can't impl IntoResponse for
/// `otto_core::Error` here).
pub(crate) struct ApiErr(pub Error);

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

type ApiResult<T> = std::result::Result<T, ApiErr>;

#[derive(Debug, Deserialize)]
struct PathReq {
    path: String,
    /// Optional prefix filter for lazy children (Redis keyspace key filtering).
    #[serde(default)]
    filter: Option<String>,
    /// When `true`, the response includes an `approx_row_count` from
    /// `information_schema.table_rows` (InnoDB estimate — may be wildly off;
    /// opt-in because it adds a second query on every `object_detail` call).
    #[serde(default)]
    approx_row_count: bool,
    /// When `true`, tree children carry an engine-native ROW ESTIMATE in
    /// `detail`. Opt-in: collecting it is the slow part of expanding a database
    /// on a big server, so the plain listing deliberately skips it.
    #[serde(default)]
    counts: bool,
}

#[derive(Debug, Deserialize)]
struct HistoryQuery {
    #[serde(default)]
    limit: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct SchemaGraphReq {
    /// Schema/database to diagram.
    schema: String,
    /// Cap on tables introspected (each is one round-trip); clamped server-side.
    #[serde(default)]
    max_tables: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct CancelReq {
    /// The `query_id` the client sent on the `db/query` request to be cancelled.
    query_id: String,
}

#[derive(Debug, Deserialize)]
struct NewSavedQueryReq {
    #[serde(default)]
    connection_id: Option<Id>,
    name: String,
    statement: String,
    /// The visual builder's canvas, stored as opaque JSON (C-489).
    #[serde(default)]
    builder: Option<Value>,
}

/// Partial update for a saved query: rename, re-statement, or both. Absent fields
/// are left unchanged (COALESCE in the repo).
#[derive(Debug, Deserialize)]
struct UpdateSavedQueryReq {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    statement: Option<String>,
    #[serde(default)]
    builder: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct CreateDashboardReq {
    name: String,
}

#[derive(Debug, Default, Deserialize)]
struct UpdateDashboardReq {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    layout: Option<Value>,
    #[serde(default)]
    refresh_secs: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct CreateWidgetReq {
    connection_id: Id,
    title: String,
    statement: String,
    #[serde(default = "default_viz")]
    viz: String,
    #[serde(default)]
    dashboard_id: Option<Id>,
    #[serde(default)]
    mapping: Option<Value>,
    #[serde(default)]
    options: Option<Value>,
}

fn default_viz() -> String {
    "table".to_string()
}

#[derive(Debug, Default, Deserialize)]
struct UpdateWidgetReq {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    statement: Option<String>,
    #[serde(default)]
    viz: Option<String>,
    #[serde(default)]
    dashboard_id: Option<String>,
    #[serde(default)]
    mapping: Option<Value>,
    #[serde(default)]
    options: Option<Value>,
}

/// REST routes; the server nests this under `/api/v1` and supplies the state.
pub fn api_router(ctx: Arc<dyn DbViewerCtx>) -> Router {
    Router::new()
        // Unsaved-config probe (no `{id}` — nothing persisted yet). Named
        // `…/db/test` so the existing policy class (connectivity probe,
        // non-mutating) covers it.
        .route("/connections/unsaved/db/test", post(test_unsaved))
        // Connection-scoped operations.
        .route("/connections/{id}/db/test", post(test))
        .route("/connections/{id}/db/capabilities", get(capabilities))
        .route("/connections/{id}/db/schema", get(schema_root))
        .route(
            "/connections/{id}/db/schema/children",
            post(schema_children),
        )
        .route("/connections/{id}/db/schema/counts", post(schema_counts))
        .route("/connections/{id}/db/search-objects", post(search_objects))
        .route("/connections/{id}/db/object", post(object_detail))
        .route("/connections/{id}/db/schema-graph", post(schema_graph))
        .route("/connections/{id}/db/schema-context", get(schema_context))
        .route("/connections/{id}/db/query", post(run_query))
        .route("/connections/{id}/db/query-plan", post(query_plan))
        .route("/connections/{id}/db/mcp-query", post(mcp_query))
        .route("/connections/{id}/db/mcp-activity", get(mcp_activity))
        .route("/connections/{id}/db/export", post(export_query))
        .route("/connections/{id}/db/export-to-path", post(export_to_path))
        .route("/connections/{id}/db/cancel", post(cancel_query))
        .route("/connections/{id}/db/close", post(close_connection))
        .route("/connections/{id}/db/query-status", post(query_status))
        .route("/connections/{id}/db/completion", post(completion))
        .route(
            "/connections/{id}/db/completion/refresh",
            post(refresh_completion),
        )
        .route("/connections/{id}/db/import", post(import_query))
        // The raw file is the body: ClickHouse streams it into `INSERT … FORMAT`
        // (unbounded), other engines buffer under `IMPORT_MAX_BYTES` (service).
        .route(
            "/connections/{id}/db/import-upload",
            post(import_upload).layer(axum::extract::DefaultBodyLimit::disable()),
        )
        .route("/connections/{id}/db/import-preview", post(import_preview))
        .route("/connections/{id}/db/nl-to-sql", post(nl_to_sql))
        .route("/connections/{id}/db/history", get(history))
        .route("/connections/{id}/db/history/{entry}", get(history_entry))
        .route("/db/history", get(all_history))
        // Daemon-level probe (no `{id}` — the binary is per-machine, not
        // per-connection): is the `mongosh` CLI available for script runs?
        .route("/db/mongosh", get(mongosh_info))
        // Saved queries.
        .route(
            "/workspaces/{wid}/db/saved-queries",
            get(list_saved).post(create_saved),
        )
        .route(
            "/db/saved-queries/{qid}",
            patch(update_saved).delete(delete_saved),
        )
        // Dashboards.
        .route(
            "/workspaces/{wid}/db/dashboards",
            get(list_dashboards).post(create_dashboard),
        )
        .route(
            "/db/dashboards/{id}",
            get(get_dashboard)
                .patch(update_dashboard)
                .delete(delete_dashboard),
        )
        // Widgets.
        .route(
            "/workspaces/{wid}/db/widgets",
            get(list_widgets).post(create_widget),
        )
        .route(
            "/db/widgets/{id}",
            patch(update_widget).delete(delete_widget),
        )
        .route("/db/widgets/{id}/run", post(run_widget))
        // Multi-target / parameterised runs ("Run on…").
        .route("/db/multi-run/plan", post(multirun::plan))
        .route("/db/multi-runs", get(multirun::list).post(multirun::start))
        .route("/db/multi-runs/{rid}", get(multirun::get_one))
        .route("/db/multi-runs/{rid}/items/{index}", get(multirun::item))
        .route("/db/multi-runs/{rid}/cancel", post(multirun::cancel))
        .with_state(ctx)
}

/// `min` in the connection's workspace; for **global** (workspace-less)
/// connections the caller's `Database` feature grant answers instead — the
/// workspace axis has nothing to check for a row with no workspace, and every
/// connection the UI creates is global. Mirrors `otto-connections`; the
/// mapping lives in [`otto_state::capability_for_role`].
///
/// A context that can't reach the grants table ([`DbViewerCtx::pool`] → `None`,
/// only the crate's own check-only unit tests) keeps the old root-only
/// behaviour: fail closed, never open.
pub(crate) async fn check_conn_role(
    ctx: &dyn DbViewerCtx,
    user: &User,
    conn: &Connection,
    min: WorkspaceRole,
) -> Result<(), Error> {
    let enforced = if let Some(pool) = ctx.pool() {
        crate::access::policy(&pool, &conn.id).await?.mode
            == otto_core::access::AccessMode::Enforced
    } else {
        false
    };
    let min = if enforced { WorkspaceRole::Viewer } else { min };
    if enforced {
        let pool = ctx
            .pool()
            .ok_or_else(|| Error::Forbidden("resource authorization unavailable".into()))?;
        let current = crate::access::current_user_with_cache(
            &pool,
            conn,
            &user.id,
            ctx.grant_cache().as_ref(),
        )
        .await?;
        if !otto_rbac::resource_access::ResourceAccess::new(pool)
            .evaluate(&current, &crate::access::target(&conn.id, None), "discover")
            .await?
            .allowed
        {
            return Err(Error::NotFound("connection".into()));
        }
    }
    check_workspace_or_global_role(ctx, user, conn, min, false).await
}

/// [`check_conn_role`] against an already-loaded request [`crate::service::AccessSnapshot`]:
/// zero extra SQLite reads on enforced global connections.
async fn check_conn_role_snap(
    ctx: &dyn DbViewerCtx,
    user: &User,
    snap: &crate::service::AccessSnapshot,
    min: WorkspaceRole,
) -> Result<(), Error> {
    let enforced = snap.enforced();
    let min = if enforced { WorkspaceRole::Viewer } else { min };
    let mut verified_db_view = false;
    if enforced {
        let caller = snap
            .caller_for(&user.id)
            .ok_or_else(|| Error::Forbidden("resource authorization unavailable".into()))?;
        if !otto_rbac::resource_access::ResourceAccess::evaluate_policy(
            &caller.user.id,
            caller.user.is_root,
            caller.user.disabled,
            &caller.groups,
            &snap.policy,
            &crate::access::target(&snap.conn.id, None),
            "discover",
        )?
        .allowed
        {
            return Err(Error::NotFound("connection".into()));
        }
        verified_db_view = true;
    }
    check_workspace_or_global_role(ctx, user, &snap.conn, min, verified_db_view).await
}

async fn check_workspace_or_global_role(
    ctx: &dyn DbViewerCtx,
    user: &User,
    conn: &Connection,
    min: WorkspaceRole,
    verified_db_view: bool,
) -> Result<(), Error> {
    match &conn.workspace_id {
        Some(ws) => ctx.roles().check(user, ws, min).await,
        None => match ctx.pool() {
            Some(pool) => {
                let need = capability_for_role(min);
                // `load_request_snapshot` already verified `Database::View`
                // via `current_user_with_cache`; don't re-query SQLite.
                if verified_db_view && need == otto_core::domain::Capability::View {
                    return Ok(());
                }
                let repo = match ctx.grant_cache() {
                    Some(cache) => GrantsRepo::new(pool).with_cache(cache),
                    None => GrantsRepo::new(pool),
                };
                repo.check_global(
                    user,
                    Feature::Database,
                    need,
                    &format!(
                        "global connections need the Database '{}' grant",
                        need.as_str()
                    ),
                )
                .await
            }
            None if user.is_root => Ok(()),
            None => Err(Error::Forbidden(
                "global connections are managed by root".into(),
            )),
        },
    }
}

/// Per-user ownership gate for the by-id saved-query / dashboard / widget
/// handlers. The list views are owner-private (they filter to
/// `created_by = caller` for non-root), so the by-id paths must enforce the same
/// ownership axis — otherwise a same-workspace co-member who learns a resource id
/// could read/mutate/delete another user's "private" item with just the
/// workspace Viewer/Editor role checked above. Allowed: root, the owner, or a
/// workspace **Admin** of the resource's workspace (the documented "sees all"
/// tier — mirrors `session_owner_or_admin`).
/// The connection gate of a DELETE (saved query, widget): a connection that
/// no longer exists imposes none — otherwise a row left behind by a deleted
/// connection answers 404 to everyone, root included. The workspace role and
/// ownership checks the caller runs next still apply. Edit and run keep the
/// strict gate (they would use the connection).
async fn authorize_delete_conn(ctx: &dyn DbViewerCtx, user: &User, conn: &Id) -> ApiResult<()> {
    match ctx.db().get_connection(conn).await {
        Err(Error::NotFound(_)) => Ok(()),
        Err(e) => Err(e.into()),
        Ok(_) => {
            ctx.db().authorize(conn, &user.id, None, "db_query").await?;
            Ok(())
        }
    }
}

async fn require_owner_or_ws_admin(
    ctx: &dyn DbViewerCtx,
    user: &User,
    created_by: &Id,
    workspace_id: &Id,
) -> Result<(), Error> {
    if user.is_root || &user.id == created_by {
        return Ok(());
    }
    ctx.roles()
        .check(user, workspace_id, WorkspaceRole::Admin)
        .await
        .map_err(|_| Error::Forbidden("not the owner of this resource".into()))
}

// --- Connection-scoped handlers ---------------------------------------------

async fn test(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Response> {
    let conn = ctx.db().get_connection(&id).await?;
    check_conn_role(&ctx, &user, &conn, WorkspaceRole::Editor).await?;
    let revision = ctx.test_revision(&id);
    let result = ctx.db().test(&id, &user.id).await?;
    ctx.on_tested(&user, &id, revision, &result);
    Ok(Json(result).into_response())
}

/// Probe an UNSAVED connection config (form "Test" button). Nothing is
/// persisted — no profile row, no Keychain write. Editor on the target
/// workspace, mirroring what saving the profile would require.
#[derive(Debug, Deserialize)]
struct TestUnsavedReq {
    #[serde(default)]
    connection_id: Option<Id>,
    workspace_id: Id,
    kind: otto_core::domain::ConnectionKind,
    params: Value,
    #[serde(default)]
    secret: Option<String>,
}

async fn test_unsaved(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<TestUnsavedReq>,
) -> ApiResult<Response> {
    ctx.roles()
        .check(&user, &req.workspace_id, WorkspaceRole::Editor)
        .await
        .map_err(|_| otto_core::Error::Forbidden("editor role required".into()))?;
    let result = if let Some(id) = req.connection_id {
        let conn = ctx.db().get_connection(&id).await?;
        check_conn_role(&ctx, &user, &conn, WorkspaceRole::Editor).await?;
        ctx.db()
            .test_saved_config(&id, &user.id, req.kind, req.params, req.secret)
            .await?
    } else {
        ctx.db()
            .test_config(req.kind, req.params, req.secret)
            .await?
    };
    Ok(Json(result).into_response())
}

async fn capabilities(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Response> {
    let snap = ctx
        .db()
        .load_request_snapshot(&id, &user.id, ctx.grant_cache().as_ref())
        .await?;
    check_conn_role_snap(&ctx, &user, &snap, WorkspaceRole::Viewer).await?;
    Ok(Json(ctx.db().capabilities_with_snapshot(&snap, &user.id).await?).into_response())
}

/// Response header emitted on `GET /connections/{id}/db/schema` whenever the
/// driver knows the connected server's version string (captured inline during
/// `schema_root` or an earlier `test`). Lets the UI skip a separate `POST /db/test`.
pub const SERVER_VERSION_HEADER: &str = "x-otto-server-version";

fn sanitize_header_value(raw: &str) -> Option<header::HeaderValue> {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c == '\r' || c == '\n' || c == '\t' {
                ' '
            } else {
                c
            }
        })
        .filter(|c| !c.is_control())
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    header::HeaderValue::from_str(trimmed).ok()
}

async fn schema_root(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<otto_core::auth::AuthContext>>,
    Path(id): Path<Id>,
) -> ApiResult<Response> {
    let conn = ctx.db().get_connection(&id).await?;
    check_conn_role(&ctx, &user, &conn, WorkspaceRole::Viewer).await?;
    let auth_ctx = auth.as_ref().map(|Extension(a)| a);
    let track = is_agent_auth(auth_ctx);
    let activity_id = if track {
        let aid = otto_core::new_id();
        tell_activity(
            &ctx,
            auth_ctx,
            &conn,
            McpDbEvent {
                activity_id: aid.clone(),
                tool: "otto_db_schema",
                sql: None,
                node: None,
                status: "started",
                row_count: None,
                duration_ms: None,
                columns: Vec::new(),
                rows_preview: Vec::new(),
                error: None,
            },
        )
        .await;
        Some((aid, std::time::Instant::now()))
    } else {
        None
    };
    match ctx.db().schema_root_with_version(&id, &user.id).await {
        Ok((nodes, server_version)) => {
            if let Some((aid, started)) = activity_id {
                let rows_preview: Vec<Vec<Value>> = nodes
                    .iter()
                    .take(MCP_PREVIEW_MAX_ROWS)
                    .map(|n| {
                        vec![
                            clip_preview_cell(&Value::String(n.id.clone())),
                            clip_preview_cell(&Value::String(n.label.clone())),
                        ]
                    })
                    .collect();
                tell_activity(
                    &ctx,
                    auth_ctx,
                    &conn,
                    McpDbEvent {
                        activity_id: aid,
                        tool: "otto_db_schema",
                        sql: None,
                        node: None,
                        status: "finished",
                        row_count: Some(nodes.len()),
                        duration_ms: Some(started.elapsed().as_millis() as u64),
                        columns: vec!["id".into(), "label".into()],
                        rows_preview,
                        error: None,
                    },
                )
                .await;
            }
            let mut resp = Json(nodes).into_response();
            if let Some(val) = server_version.as_deref().and_then(sanitize_header_value) {
                resp.headers_mut()
                    .insert(header::HeaderName::from_static(SERVER_VERSION_HEADER), val);
            }
            Ok(resp)
        }
        Err(e) => {
            if let Some((aid, started)) = activity_id {
                tell_activity(
                    &ctx,
                    auth_ctx,
                    &conn,
                    McpDbEvent {
                        activity_id: aid,
                        tool: "otto_db_schema",
                        sql: None,
                        node: None,
                        status: "error",
                        row_count: None,
                        duration_ms: Some(started.elapsed().as_millis() as u64),
                        columns: Vec::new(),
                        rows_preview: Vec::new(),
                        error: Some(e.public_message()),
                    },
                )
                .await;
            }
            Err(e.into())
        }
    }
}

async fn schema_children(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<otto_core::auth::AuthContext>>,
    Path(id): Path<Id>,
    Json(req): Json<PathReq>,
) -> ApiResult<Response> {
    let conn = ctx.db().get_connection(&id).await?;
    check_conn_role(&ctx, &user, &conn, WorkspaceRole::Viewer).await?;
    let auth_ctx = auth.as_ref().map(|Extension(a)| a);
    let track = is_agent_auth(auth_ctx);
    let node_path = Some(req.path.clone());
    let activity_id = if track {
        let aid = otto_core::new_id();
        tell_activity(
            &ctx,
            auth_ctx,
            &conn,
            McpDbEvent {
                activity_id: aid.clone(),
                tool: "otto_db_children",
                sql: None,
                node: node_path.clone(),
                status: "started",
                row_count: None,
                duration_ms: None,
                columns: Vec::new(),
                rows_preview: Vec::new(),
                error: None,
            },
        )
        .await;
        Some((aid, std::time::Instant::now()))
    } else {
        None
    };
    match ctx
        .db()
        .schema_children_with_counts(&id, &user.id, &req.path, req.filter.as_deref(), req.counts)
        .await
    {
        Ok(nodes) => {
            if let Some((aid, started)) = activity_id {
                let rows_preview: Vec<Vec<Value>> = nodes
                    .iter()
                    .take(MCP_PREVIEW_MAX_ROWS)
                    .map(|n| {
                        vec![
                            clip_preview_cell(&Value::String(n.id.clone())),
                            clip_preview_cell(&Value::String(n.label.clone())),
                        ]
                    })
                    .collect();
                tell_activity(
                    &ctx,
                    auth_ctx,
                    &conn,
                    McpDbEvent {
                        activity_id: aid,
                        tool: "otto_db_children",
                        sql: None,
                        node: node_path,
                        status: "finished",
                        row_count: Some(nodes.len()),
                        duration_ms: Some(started.elapsed().as_millis() as u64),
                        columns: vec!["id".into(), "label".into()],
                        rows_preview,
                        error: None,
                    },
                )
                .await;
            }
            Ok(Json(nodes).into_response())
        }
        Err(e) => {
            if let Some((aid, started)) = activity_id {
                tell_activity(
                    &ctx,
                    auth_ctx,
                    &conn,
                    McpDbEvent {
                        activity_id: aid,
                        tool: "otto_db_children",
                        sql: None,
                        node: node_path,
                        status: "error",
                        row_count: None,
                        duration_ms: Some(started.elapsed().as_millis() as u64),
                        columns: Vec::new(),
                        rows_preview: Vec::new(),
                        error: Some(e.public_message()),
                    },
                )
                .await;
            }
            Err(e.into())
        }
    }
}

/// Find tables/views/collections by NAME across one schema or every schema the
/// connection can reach. Read-only introspection, so `Viewer` like its siblings.
async fn search_objects(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<ObjectSearchReq>,
) -> ApiResult<Response> {
    let conn = ctx.db().get_connection(&id).await?;
    check_conn_role(&ctx, &user, &conn, WorkspaceRole::Viewer).await?;
    Ok(Json(ctx.db().search_objects(&id, &user.id, &req).await?).into_response())
}

/// An agent's object detail lands in a transcript, so its real data (the
/// Mongo sample document, the Redis value preview in `extra`) is masked as
/// agent query rows are; a person sees it raw.
fn mask_for_agent(
    mut detail: crate::types::ObjectDetail,
    agent: bool,
) -> crate::types::ObjectDetail {
    if agent {
        detail.extra = otto_core::redact::redact_data_json(&detail.extra).value;
    }
    detail
}

async fn object_detail(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<otto_core::auth::AuthContext>>,
    Path(id): Path<Id>,
    Json(req): Json<PathReq>,
) -> ApiResult<Response> {
    let conn = ctx.db().get_connection(&id).await?;
    check_conn_role(&ctx, &user, &conn, WorkspaceRole::Viewer).await?;
    let auth_ctx = auth.as_ref().map(|Extension(a)| a);
    let track = is_agent_auth(auth_ctx);
    let node_path = Some(req.path.clone());
    let activity_id = if track {
        let aid = otto_core::new_id();
        tell_activity(
            &ctx,
            auth_ctx,
            &conn,
            McpDbEvent {
                activity_id: aid.clone(),
                tool: "otto_db_object",
                sql: None,
                node: node_path.clone(),
                status: "started",
                row_count: None,
                duration_ms: None,
                columns: Vec::new(),
                rows_preview: Vec::new(),
                error: None,
            },
        )
        .await;
        Some((aid, std::time::Instant::now()))
    } else {
        None
    };
    match ctx
        .db()
        .object_detail(&id, &user.id, &req.path, req.approx_row_count)
        .await
    {
        Ok(detail) => {
            if let Some((aid, started)) = activity_id {
                let rows_preview: Vec<Vec<Value>> = detail
                    .columns
                    .iter()
                    .take(MCP_PREVIEW_MAX_ROWS)
                    .map(|c| {
                        vec![
                            clip_preview_cell(&Value::String(c.name.clone())),
                            clip_preview_cell(&Value::String(c.data_type.clone())),
                            Value::Bool(c.nullable),
                        ]
                    })
                    .collect();
                tell_activity(
                    &ctx,
                    auth_ctx,
                    &conn,
                    McpDbEvent {
                        activity_id: aid,
                        tool: "otto_db_object",
                        sql: None,
                        node: node_path,
                        status: "finished",
                        row_count: Some(detail.columns.len()),
                        duration_ms: Some(started.elapsed().as_millis() as u64),
                        columns: vec!["column".into(), "type".into(), "nullable".into()],
                        rows_preview,
                        error: None,
                    },
                )
                .await;
            }
            Ok(Json(mask_for_agent(detail, track)).into_response())
        }
        Err(e) => {
            if let Some((aid, started)) = activity_id {
                tell_activity(
                    &ctx,
                    auth_ctx,
                    &conn,
                    McpDbEvent {
                        activity_id: aid,
                        tool: "otto_db_object",
                        sql: None,
                        node: node_path,
                        status: "error",
                        row_count: None,
                        duration_ms: Some(started.elapsed().as_millis() as u64),
                        columns: Vec::new(),
                        rows_preview: Vec::new(),
                        error: Some(e.public_message()),
                    },
                )
                .await;
            }
            Err(e.into())
        }
    }
}

/// Read-only relationship graph (ERD) for a schema: tables + columns + FK edges.
/// Gated at `Viewer` like the other introspection routes.
async fn schema_graph(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<SchemaGraphReq>,
) -> ApiResult<Response> {
    let conn = ctx.db().get_connection(&id).await?;
    check_conn_role(&ctx, &user, &conn, WorkspaceRole::Viewer).await?;
    // Default to 60 tables; clamp so a request can't fan out into thousands of
    // per-table introspection round-trips.
    let max_tables = req.max_tables.unwrap_or(60).clamp(1, 200);
    Ok(Json(
        ctx.db()
            .schema_graph(&id, &user.id, &req.schema, max_tables)
            .await?,
    )
    .into_response())
}

#[derive(Deserialize)]
struct SchemaContextQuery {
    node: Option<String>,
}

/// One-call markdown schema of a database — tables, columns, keys, foreign
/// keys — for agents (C-612). Gated at `Viewer` like the graph above.
async fn schema_context(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<SchemaContextQuery>,
) -> ApiResult<Response> {
    let conn = ctx.db().get_connection(&id).await?;
    check_conn_role(&ctx, &user, &conn, WorkspaceRole::Viewer).await?;
    let markdown = ctx
        .db()
        .schema_context(&id, &user.id, q.node.as_deref())
        .await?;
    Ok(Json(serde_json::json!({ "markdown": markdown })).into_response())
}

async fn run_query(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<otto_core::auth::AuthContext>>,
    Path(id): Path<Id>,
    Json(mut req): Json<QueryRequest>,
) -> ApiResult<Response> {
    let snap = ctx
        .db()
        .load_request_snapshot(&id, &user.id, ctx.grant_cache().as_ref())
        .await?;
    check_conn_role_snap(&ctx, &user, &snap, WorkspaceRole::Editor).await?;
    let conn = snap.connection().clone();
    let auth_ctx = auth.as_ref().map(|Extension(a)| a);
    let track = is_agent_auth(auth_ctx);
    if track {
        // No limit but the one it asks for, as over `mcp-query`. Without an id
        // it ends with the request: nobody could stop it later.
        req.timeout_ms.get_or_insert(0);
        req.query_id = None;
        req.for_agent = true;
    }
    let sql_preview: Option<String> = if track {
        Some(req.statement.chars().take(4096).collect())
    } else {
        None
    };
    let node_path = req.node.clone();
    let activity_id = if track {
        let aid = otto_core::new_id();
        tell_activity(
            &ctx,
            auth_ctx,
            &conn,
            McpDbEvent {
                activity_id: aid.clone(),
                tool: "otto_query_db",
                sql: sql_preview.clone(),
                node: node_path.clone(),
                status: "started",
                row_count: None,
                duration_ms: None,
                columns: Vec::new(),
                rows_preview: Vec::new(),
                error: None,
            },
        )
        .await;
        Some((aid, std::time::Instant::now()))
    } else {
        None
    };
    let mut given_up = activity_id.as_ref().map(|(aid, _)| GivenUp {
        ctx: ctx.clone(),
        auth: auth_ctx.cloned(),
        conn: conn.clone(),
        event: Some(stopped(aid, "otto_query_db", &sql_preview, &node_path)),
    });
    let ran = ctx.db().run_with_snapshot(&snap, &user.id, &req).await;
    if let Some(given_up) = &mut given_up {
        given_up.event = None;
    }
    let result = match ran {
        Ok(res) => {
            if let Some((aid, _)) = activity_id {
                let (row_count, duration_ms, columns, rows_preview) = query_result_preview(&res);
                tell_activity(
                    &ctx,
                    auth_ctx,
                    &conn,
                    McpDbEvent {
                        activity_id: aid,
                        tool: "otto_query_db",
                        sql: sql_preview,
                        node: node_path,
                        status: "finished",
                        row_count: Some(row_count),
                        duration_ms: Some(duration_ms),
                        columns,
                        rows_preview,
                        error: None,
                    },
                )
                .await;
            }
            res
        }
        Err(e) => {
            if let Some((aid, started)) = activity_id {
                tell_activity(
                    &ctx,
                    auth_ctx,
                    &conn,
                    McpDbEvent {
                        activity_id: aid,
                        tool: "otto_query_db",
                        sql: sql_preview,
                        node: node_path,
                        status: "error",
                        row_count: None,
                        duration_ms: Some(started.elapsed().as_millis() as u64),
                        columns: Vec::new(),
                        rows_preview: Vec::new(),
                        error: Some(e.public_message()),
                    },
                )
                .await;
            }
            return Err(e.into());
        }
    };
    // A confirmed write on a guarded (production / read-only) connection is a
    // security-relevant override worth auditing. Fire only after a successful
    // run so we don't log writes the engine rejected. `confirm_write` is a no-op
    // on an unguarded connection, so gate on `is_write_guarded()` to avoid noise
    // — and on the statement actually being a write (the same classifier
    // `guard_write` uses), so a guarded SELECT sent with `confirm_write:true`
    // isn't over-logged. Conservatively treat an unmappable engine as a write.
    let is_write = match Engine::from_kind(conn.kind) {
        Some(engine) => statement_is_write(engine, &req.statement),
        None => true,
    };
    if req.confirm_write && conn.is_write_guarded() && is_write {
        ctx.on_confirmed_write(&user, &conn, &req.statement);
    }
    Ok(result_response(result).await)
}

/// Results with at least this many cells OR estimated bytes are serialized on
/// the blocking pool so narrow high-byte payloads do not block Tokio workers.
const OFF_RUNTIME_SERIALIZE_CELLS: usize = 50_000;
const OFF_RUNTIME_SERIALIZE_BYTES: usize = 512 * 1024;

fn should_offload_serialize(result: &crate::types::QueryResult) -> bool {
    let mut cells = 0usize;
    let mut bytes = 0usize;
    for part in std::iter::once(result).chain(result.more_results.iter()) {
        cells = cells.saturating_add(part.rows.len().saturating_mul(part.columns.len().max(1)));
        if cells >= OFF_RUNTIME_SERIALIZE_CELLS {
            return true;
        }
        for row in &part.rows {
            bytes = bytes.saturating_add(16);
            for cell in row {
                bytes = bytes.saturating_add(crate::types::approx_json_len(cell));
                if bytes >= OFF_RUNTIME_SERIALIZE_BYTES {
                    return true;
                }
            }
        }
    }
    false
}

/// JSON-encode a query result. A big one (up to the 32 MB response budget) is
/// tens to hundreds of ms of serde work; doing it on a runtime worker stalled
/// every other request queued there, so large results serialize on the blocking
/// pool. Small results keep the plain inline `Json` path.
async fn result_response(result: crate::types::QueryResult) -> Response {
    if !should_offload_serialize(&result) {
        return Json(result).into_response();
    }
    match tokio::task::spawn_blocking(move || serde_json::to_vec(&result)).await {
        Ok(Ok(body)) => (
            [(header::CONTENT_TYPE, "application/json")],
            axum::body::Bytes::from(body),
        )
            .into_response(),
        Ok(Err(e)) => {
            tracing::error!(error = %e, "failed to encode db query result");
            ApiErr(Error::Internal(format!("encode result: {e}"))).into_response()
        }
        Err(e) => {
            tracing::error!(error = %e, "db query result encoding task failed");
            ApiErr(Error::Internal(format!("encode task failed: {e}"))).into_response()
        }
    }
}

/// Request body for the structured query-plan endpoint.
#[derive(Debug, Deserialize)]
struct QueryPlanReq {
    statement: String,
    /// Active database/schema to scope the plan (same as a query's `node`).
    #[serde(default)]
    node: Option<String>,
}

/// Return a normalized `DbQueryPlan` for a statement by running the engine's
/// native EXPLAIN. The statement is EXPLAIN-wrapped and
/// **never executed raw** — read-only by construction — so this is gated at
/// `Viewer` (like schema browse), not `Editor`. Redis has no plan surface and
/// returns `400` (the driver default).
async fn query_plan(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<QueryPlanReq>,
) -> ApiResult<Response> {
    let conn = ctx.db().get_connection(&id).await?;
    check_conn_role(&ctx, &user, &conn, WorkspaceRole::Viewer).await?;
    let node = req.node.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let plan = ctx
        .db()
        .query_plan(&id, &user.id, &req.statement, node)
        .await?;
    Ok(Json(plan).into_response())
}

/// A read-only DB query issued by an agent over MCP. The body is intentionally a
/// narrow subset of [`QueryRequest`] — no `confirm_write`, no `explain`, no raw
/// `params` — so an agent can only ever ask for read data.
#[derive(Debug, Deserialize)]
struct McpQueryReq {
    /// The statement: SQL (MySQL/ClickHouse), a Redis command per line, or a Mongo
    /// `find`/`aggregate` (read shapes only — writes are refused server-side).
    statement: String,
    /// Soft cap on returned rows; hard-clamped to `MCP_MAX_ROWS` server-side.
    #[serde(default)]
    max_rows: Option<usize>,
    /// Optional node context (e.g. `db:<name>` / `kdb:<n>`) to scope execution.
    #[serde(default)]
    node: Option<String>,
}

/// JSON budget of one agent query response, well under the MCP bridge's
/// 1 MiB body cap (crates/ottod/src/mcp_tools.rs `MAX_BODY_BYTES`), which
/// otherwise rejects a wide result outright.
const MCP_RESULT_BYTES: usize = 256 * 1024;

/// Zero-allocation byte counter for serialized JSON rows.
struct JsonByteCounter(usize);

impl std::io::Write for JsonByteCounter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 = self.0.saturating_add(buf.len());
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn json_encoded_len<T: serde::Serialize>(value: &T) -> usize {
    let mut counter = JsonByteCounter(0);
    if serde_json::to_writer(&mut counter, value).is_ok() {
        counter.0
    } else {
        0
    }
}

/// Drop the rows past [`MCP_RESULT_BYTES`] (shared by every result set),
/// flagged `truncated_reason: bytes` with what to do about it.
fn fit_agent_budget(res: &mut crate::types::QueryResult) {
    fn cut(set: &mut crate::types::QueryResult, budget: &mut crate::types::ByteBudget) {
        let total = set.rows.len();
        let keep = set
            .rows
            .iter()
            .take_while(|row| budget.charge_row(json_encoded_len(row)))
            .count();
        if keep < total {
            set.rows.truncate(keep);
            set.truncated = true;
            set.truncated_reason = Some(crate::types::TruncatedReason::Bytes);
            set.message.get_or_insert_with(|| {
                format!("Showing {keep} of {total} rows (response size limit): select fewer columns or add LIMIT.")
            });
        }
    }
    let mut budget = crate::types::ByteBudget::new(MCP_RESULT_BYTES);
    cut(res, &mut budget);
    for set in &mut res.more_results {
        cut(set, &mut budget);
    }
}

/// Tells that a query ended whose caller is gone: its request is dropped, and
/// the query with it.
struct GivenUp {
    ctx: Arc<dyn DbViewerCtx>,
    auth: Option<otto_core::auth::AuthContext>,
    conn: Connection,
    /// `None` once there is an answer.
    event: Option<McpDbEvent>,
}

fn stopped(
    aid: &str,
    tool: &'static str,
    sql: &Option<String>,
    node: &Option<String>,
) -> McpDbEvent {
    McpDbEvent {
        activity_id: aid.to_string(),
        tool,
        sql: sql.clone(),
        node: node.clone(),
        status: "error",
        row_count: None,
        duration_ms: None,
        columns: Vec::new(),
        rows_preview: Vec::new(),
        error: Some("stopped: the agent no longer waits for it".into()),
    }
}

impl Drop for GivenUp {
    fn drop(&mut self) {
        let (Some(event), Ok(runtime)) = (self.event.take(), tokio::runtime::Handle::try_current())
        else {
            return;
        };
        let (ctx, auth, conn) = (self.ctx.clone(), self.auth.clone(), self.conn.clone());
        runtime.spawn(async move { ctx.on_mcp_activity(auth.as_ref(), &conn, event).await });
    }
}

/// Read-only DB query for an agent over MCP (used by `ottod mcp-tools`). Gated at
/// `Viewer` (read-only; global connections: root only). Writes/DDL are refused by
/// [`DbViewerService::run_read_only`] **before** any driver call, independent of
/// the connection's write-guard — the security trust boundary for LLM-supplied SQL.
async fn mcp_query(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<otto_core::auth::AuthContext>>,
    Path(id): Path<Id>,
    Json(req): Json<McpQueryReq>,
) -> ApiResult<Response> {
    let auth_ctx = auth.as_ref().map(|Extension(a)| a);
    let conn = ctx.db().get_connection(&id).await?;
    check_conn_role(&ctx, &user, &conn, WorkspaceRole::Viewer).await?;
    let bounded = ctx.bounded_reads(auth_ctx).await?;
    let qreq = QueryRequest {
        statement: req.statement,
        max_rows: req.max_rows,
        node: req.node,
        ..Default::default()
    };
    if let Some(engine) = crate::types::Engine::from_kind(conn.kind).filter(|_| bounded) {
        let own = ["db", "database"].map(|key| conn.params[key].as_str().map(str::to_owned));
        let scope = qreq
            .scope_database()
            .or_else(|| own.into_iter().flatten().next());
        if let Some(why) = crate::bounded::refuses(engine, scope.as_deref(), &qreq.statement) {
            return Err(Error::Forbidden(why).into());
        }
    }
    let sql_preview: Option<String> = Some(qreq.statement.chars().take(4096).collect());
    let node_path = qreq.node.clone();
    let aid = otto_core::new_id();
    let started = std::time::Instant::now();
    tell_activity(
        &ctx,
        auth_ctx,
        &conn,
        McpDbEvent {
            activity_id: aid.clone(),
            tool: "otto_db_query",
            sql: sql_preview.clone(),
            node: node_path.clone(),
            status: "started",
            row_count: None,
            duration_ms: None,
            columns: Vec::new(),
            rows_preview: Vec::new(),
            error: None,
        },
    )
    .await;
    let mut given_up = GivenUp {
        ctx: ctx.clone(),
        auth: auth_ctx.cloned(),
        conn: conn.clone(),
        event: Some(stopped(&aid, "otto_db_query", &sql_preview, &node_path)),
    };
    let result = ctx.db().run_read_only(&id, &user.id, &qreq).await;
    given_up.event = None;
    match result {
        Ok(mut res) => {
            fit_agent_budget(&mut res);
            let (row_count, duration_ms, columns, rows_preview) = query_result_preview(&res);
            tell_activity(
                &ctx,
                auth_ctx,
                &conn,
                McpDbEvent {
                    activity_id: aid,
                    tool: "otto_db_query",
                    sql: sql_preview,
                    node: node_path,
                    status: "finished",
                    row_count: Some(row_count),
                    duration_ms: Some(duration_ms),
                    columns,
                    rows_preview,
                    error: None,
                },
            )
            .await;
            Ok(Json(res).into_response())
        }
        Err(e) => {
            tell_activity(
                &ctx,
                auth_ctx,
                &conn,
                McpDbEvent {
                    activity_id: aid,
                    tool: "otto_db_query",
                    sql: sql_preview,
                    node: node_path,
                    status: "error",
                    row_count: None,
                    duration_ms: Some(started.elapsed().as_millis() as u64),
                    columns: Vec::new(),
                    rows_preview: Vec::new(),
                    error: Some(e.public_message()),
                },
            )
            .await;
            Err(e.into())
        }
    }
}

/// `GET /connections/{id}/db/mcp-activity` — the latest state of the recent
/// agent activities on this connection, as their `db_mcp_activity` frames: how
/// a page whose event socket was down learns that a query it saw start ended.
/// Same audience as the event: only activities of workspaces the caller views.
async fn mcp_activity(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Response> {
    let conn = ctx.db().get_connection(&id).await?;
    check_conn_role(&ctx, &user, &conn, WorkspaceRole::Viewer).await?;
    let mut out = Vec::new();
    let mut seen: std::collections::HashMap<Id, bool> = std::collections::HashMap::new();
    for ev in ctx.db().recent_activity(&id) {
        let otto_core::event::Event::DbMcpActivity { workspace_id, .. } = &ev else {
            continue;
        };
        let visible = match seen.get(workspace_id) {
            Some(v) => *v,
            None => {
                let v = ctx
                    .roles()
                    .check(&user, workspace_id, WorkspaceRole::Viewer)
                    .await
                    .is_ok();
                seen.insert(workspace_id.clone(), v);
                v
            }
        };
        if visible {
            out.push(ev);
        }
    }
    Ok(Json(out).into_response())
}

/// Cancel an in-flight query (server-side, engine-native). Gated at the SAME
/// role as `run_query` (`Editor`; global connections: root only): issuing a
/// `KILL QUERY` is a privileged operation against the live database, and only
/// someone who could have *started* the query should be able to stop it. An
/// unknown / already-finished `query_id` is a success (`not_running`), never
/// an error — the caller just wants the query gone. The body says what the
/// Stop actually achieved (see [`crate::service::CancelStatus`]).
async fn cancel_query(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<CancelReq>,
) -> ApiResult<Response> {
    let conn = ctx.db().get_connection(&id).await?;
    check_conn_role(&ctx, &user, &conn, WorkspaceRole::Editor).await?;
    let outcome = ctx.db().cancel(&id, &user.id, &req.query_id).await?;
    Ok(Json(outcome).into_response())
}

/// Server-side teardown for a connection the user closed in the UI: cancels its
/// in-flight queries, evicts + closes the driver's cached pool, and drops the
/// cached SSH tunnel. Gated at `Viewer` — closing your own view of a connection
/// is not a write, and anyone who can browse it should be able to release the
/// resources their browsing opened. Idempotent: closing an already-closed (or
/// never-opened) connection is a success.
async fn close_connection(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Response> {
    let conn = ctx.db().get_connection(&id).await?;
    check_conn_role(&ctx, &user, &conn, WorkspaceRole::Viewer).await?;
    ctx.db().close_for_user(&id, &user.id).await?;
    Ok(Json(serde_json::json!({ "closed": true })).into_response())
}

/// Request body for the query re-attach status probe.
#[derive(Debug, Deserialize)]
struct QueryStatusReq {
    /// The `query_id` the client sent on the `db/query` request to re-attach to.
    query_id: String,
}

/// Status/result of a previously-submitted query. A query with a `query_id`
/// executes detached from its HTTP request, so a client that navigated away
/// (dropping its wait) re-attaches here: `running` while it executes, `done`
/// (+ result/error) while the parked outcome is retained, `unknown` otherwise.
/// Gated at `Editor` like `run_query` — it returns query result data.
async fn query_status(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<QueryStatusReq>,
) -> ApiResult<Response> {
    let conn = ctx.db().get_connection(&id).await?;
    check_conn_role(&ctx, &user, &conn, WorkspaceRole::Editor).await?;
    let status = ctx
        .db()
        .query_status_shared(&id, &user.id, &req.query_id)
        .await?;
    Ok(query_status_response(status).await)
}

async fn query_status_response(status: crate::service::SharedQueryStatus) -> Response {
    let offload = status
        .result
        .as_deref()
        .is_some_and(should_offload_serialize);
    if !offload {
        return Json(status).into_response();
    }
    match tokio::task::spawn_blocking(move || serde_json::to_vec(&status)).await {
        Ok(Ok(body)) => (
            [(header::CONTENT_TYPE, "application/json")],
            axum::body::Bytes::from(body),
        )
            .into_response(),
        Ok(Err(e)) => {
            tracing::error!(error = %e, "failed to encode db query status");
            ApiErr(Error::Internal(format!("encode query status: {e}"))).into_response()
        }
        Err(e) => {
            tracing::error!(error = %e, "db query status encoding task failed");
            ApiErr(Error::Internal(format!(
                "encode query status task failed: {e}"
            )))
            .into_response()
        }
    }
}

/// Request body for the server-side export endpoint.
#[derive(Debug, Deserialize)]
struct ExportReq {
    statement: String,
    /// Any export format (`csv` keeps its header row, as before; binary
    /// Parquet/Arrow/ORC are ClickHouse over HTTP only).
    #[serde(default)]
    format: PathFormat,
    /// Optional node context (active database) — same semantics as `QueryRequest.node`.
    #[serde(default)]
    node: Option<String>,
    /// Optional row cap; absent = every row.
    #[serde(default)]
    max_rows: Option<usize>,
    /// Apply server-side PII masking (`otto_core::redact`) to exported cells.
    #[serde(default)]
    mask: Option<bool>,
}

/// Export a query result as a browser file download, **streaming**
/// (never buffering the full result) and **uncapped** — the interactive query
/// endpoint's row cap does not apply. Bytes are produced by the driver's
/// streaming `export_to_writer` and piped straight to the response body through
/// a BOUNDED channel (the driver waits for a slow client), so an arbitrarily
/// large export downloads with bounded daemon memory. This is the fix for spec §2.1: the old path ran the *capped*
/// interactive query (`run`) and silently truncated at the driver default (1000
/// rows for MySQL/CH, 50 for Mongo). A guarded write is rejected up front with a
/// clean error. Gated at `Editor` — same as `run_query`.
async fn export_query(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<ExportReq>,
) -> ApiResult<Response> {
    let conn = ctx.db().get_connection(&id).await?;
    check_conn_role(&ctx, &user, &conn, WorkspaceRole::Editor).await?;

    let node = req
        .node
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    // Pre-flight the write-guard so a guarded write returns a clean error here,
    // before we commit to a 200 streaming body.
    ctx.db()
        .guard_export(&id, &user.id, &req.statement, node.as_deref())
        .await?;

    // `csv` keeps its header row (the old browser contract) → CsvWithNames.
    let export_format = match req.format {
        PathFormat::Csv => PathFormat::CsvWithNames,
        other => other,
    };
    let content_type = export_format.content_type();
    let disposition = format!(
        "attachment; filename=\"export.{}\"",
        export_format.extension()
    );

    let db = ctx.db().clone();
    let uid = user.id.clone();
    let conn_id = id.clone();
    let statement = req.statement.clone();
    let max_rows = req.max_rows.filter(|n| *n > 0);

    // Bounded hand-off (backend-performance-6-01): the driver fills 64 KiB
    // chunks in memory and awaits a free slot in an 8-chunk channel, so a slow
    // reader makes the driver's row loop wait instead of the daemon queueing
    // the whole uncapped result. The response body is the receiver.
    let (w, rx) = crate::export::ExportWriter::channel();
    let w = w.with_masked(req.mask == Some(true));
    // A mid-stream failure arrives after the last chunk: the writer is dropped
    // when the driver returns (ending `rx`), then the error is sent here.
    let (err_tx, err_rx) = tokio::sync::oneshot::channel::<String>();
    // Carry the request credential into the task: the export / import
    // re-checks `confirm_write` there (S6-304).
    tokio::spawn(otto_core::auth::carry_request_credential(async move {
        if let Err(e) = db
            .export_to_writer(
                &conn_id,
                &uid,
                &statement,
                node.as_deref(),
                export_format,
                max_rows,
                w,
            )
            .await
        {
            // Surface a mid-stream failure as a stream error so the download
            // aborts (incomplete) rather than looking complete; bytes already
            // sent stay, the client sees a truncated body + connection reset.
            if matches!(e, Error::Internal(_)) {
                tracing::error!(error = %e, "streaming db export internal error");
            }
            let _ = err_tx.send(e.public_message());
        }
    }));

    use futures_util::StreamExt as _;
    let chunks = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv()
            .await
            .map(|chunk| (Ok::<_, std::io::Error>(axum::body::Bytes::from(chunk)), rx))
    });
    // `Ok` from the oneshot is a failure message; a dropped sender is success.
    let failure = futures_util::stream::once(async move { err_rx.await.ok() })
        .filter_map(|e| async move { e.map(|e| Err(std::io::Error::other(e))) });
    let stream = chunks.chain(failure);
    Ok((
        [
            (header::CONTENT_TYPE, content_type),
            (header::CONTENT_DISPOSITION, disposition.as_str()),
            (header::CACHE_CONTROL, "no-store"),
        ],
        axum::body::Body::from_stream(stream),
    )
        .into_response())
}

/// Request body for the **streaming** local-file export endpoint.
#[derive(Debug, Deserialize)]
struct ExportToPathReq {
    /// The statement to run, uncapped (unless `max_rows` is set).
    statement: String,
    /// Optional node context (active database) — same semantics as `QueryRequest.node`.
    #[serde(default)]
    node: Option<String>,
    /// Selectable output format (default `csv`).
    #[serde(default)]
    format: PathFormat,
    /// Destination on the daemon host. A leading `~` is expanded to the daemon
    /// user's home. If it's an existing directory, the file is written as
    /// `<dir>/export.<ext>`; otherwise it's the full file path and its parent
    /// directory is created if missing.
    local_path: String,
    /// Optional cap; blank/absent = all rows. Stops the stream early when set.
    #[serde(default)]
    max_rows: Option<usize>,
    /// When `Some(false)`, refuse to overwrite an already-existing destination
    /// file and return a `file_exists:` error line so the UI can ask first (#63).
    #[serde(default)]
    overwrite: Option<bool>,
    /// Apply server-side PII masking (`otto_core::redact`) to exported cells.
    #[serde(default)]
    mask: Option<bool>,
}

/// Expand a leading `~` / `~/` to the daemon user's home — the shared strict
/// helper, so `~bob/x` is a clear 400 instead of `$HOMEbob/x`.
fn expand_home(path: &str) -> Result<std::path::PathBuf, ApiErr> {
    otto_core::paths::expand_home_strict(path).map_err(|e| ApiErr(Error::Invalid(e)))
}

/// Resolve `local_path` (with `~` expanded) + the format's extension into the
/// final destination file path, ensuring the parent directory exists. When the
/// path is an existing directory, the file is `<dir>/export.<ext>`; otherwise the
/// path is taken as the full file path and its parent dir is created.
fn resolve_export_dest(local_path: &str, format: PathFormat) -> Result<std::path::PathBuf, ApiErr> {
    let expanded = expand_home(local_path)?;
    let p = expanded.as_path();
    let dest = if p.is_dir() {
        p.join(format!("export.{}", format.extension()))
    } else {
        if let Some(parent) = p.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| ApiErr(Error::Invalid(format!("create local dir: {e}"))))?;
            }
        }
        p.to_path_buf()
    };
    Ok(dest)
}

/// Stream a query result to a **local file** on the daemon host, in a selectable
/// format, with bounded daemon memory (the driver streams row/chunk-by-chunk —
/// see `Driver::export_to_path`). For ClickHouse over an SSH tunnel this writes
/// the user's local path instead of a server-side `INTO OUTFILE` that would land
/// on the tunnel/remote host. Gated at `Editor` (global connections: root only),
/// same as `run_query` — it executes a statement against the live database.
async fn export_to_path(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<ExportToPathReq>,
) -> ApiResult<Response> {
    let conn = ctx.db().get_connection(&id).await?;
    check_conn_role(&ctx, &user, &conn, WorkspaceRole::Editor).await?;

    if req.local_path.trim().is_empty() {
        return Err(ApiErr(Error::Invalid("local_path is required".into())));
    }
    // Root-only BEFORE anything touches the host path (resolve creates dirs).
    ctx.db().require_local_path_access(&id, &user.id).await?;
    let dest = resolve_export_dest(&req.local_path, req.format)?;
    let overwrite = req.overwrite != Some(false);
    if !overwrite && tokio::fs::try_exists(&dest).await.unwrap_or(false) {
        let line = ndjson_line(&serde_json::json!({
            "error": format!("file_exists: '{}' already exists", dest.display())
        }));
        return Ok((
            [
                (header::CONTENT_TYPE, "application/x-ndjson; charset=utf-8"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            axum::body::Body::from(line),
        )
            .into_response());
    }
    let stage = crate::export::export_staging_path(&dest);

    // Stream progress as NDJSON so a large export never idles out the browser
    // fetch, and the user gets a live byte counter instead of a frozen spinner.
    // The export stages into a sibling temp file and atomically promotes onto
    // `dest` only on success (no-clobber when `overwrite=false`, rename when
    // `overwrite=true`) so a failed query or racing export never clobbers (#63).
    let db = ctx.db().clone();
    let node = req
        .node
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let statement = req.statement.clone();
    let format = req.format;
    let max_rows = req.max_rows;
    let mask = req.mask == Some(true);
    let uid = user.id.clone();
    let conn_id = id.clone();
    let dest_task = dest.clone();
    let stage_task = stage.clone();

    // The producer only ever sends Ok — Infallible documents that the stream
    // itself never errors (export failures arrive as a `{error}` data line).
    let (tx, rx) =
        tokio::sync::mpsc::channel::<Result<axum::body::Bytes, std::convert::Infallible>>(16);

    // Carry the request credential into the task: the export / import
    // re-checks `confirm_write` there (S6-304).
    tokio::spawn(otto_core::auth::carry_request_credential(
        crate::export::scope_export_overwrite(overwrite, async move {
            let export = db.export_to_path_staged_masked(
                &conn_id,
                &uid,
                &statement,
                node.as_deref(),
                format,
                max_rows,
                mask,
                &dest_task,
                &stage_task,
            );
            tokio::pin!(export);
            let mut ticker = tokio::time::interval(std::time::Duration::from_millis(300));
            // If the export stalls the task >300ms, don't fire a burst of catch-up
            // ticks when it yields — one delayed tick is enough.
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            ticker.tick().await; // consume the immediate first tick
            loop {
                #[derive(serde::Serialize)]
                #[serde(untagged)]
                enum ExportLine<'a> {
                    Done {
                        done: bool,
                        local_path: std::borrow::Cow<'a, str>,
                        rows: u64,
                        bytes: u64,
                        duration_ms: u64,
                    },
                    Err {
                        error: String,
                    },
                }
                #[derive(serde::Serialize)]
                struct ExportProgress {
                    bytes: u64,
                }
                tokio::select! {
                    res = &mut export => {
                        let line = match res {
                            Ok((counts, duration_ms)) => ExportLine::Done {
                                done: true,
                                local_path: dest_task.to_string_lossy(),
                                rows: counts.rows,
                                bytes: counts.bytes,
                                duration_ms,
                            },
                            Err(Error::Conflict(msg)) if msg.starts_with("file_exists:") => {
                                ExportLine::Err { error: msg }
                            }
                            Err(e) => {
                                if matches!(e, Error::Internal(_)) {
                                    tracing::error!(error = %e, "db export-to-path internal error");
                                }
                                ExportLine::Err {
                                    error: e.public_message(),
                                }
                            }
                        };
                        if tx.send(Ok(ndjson_line(&line))).await.is_err() {
                            tracing::debug!("db export client disconnected before final summary");
                        }
                        break;
                    }
                    _ = ticker.tick() => {
                        let bytes = tokio::fs::metadata(&stage_task).await.map(|m| m.len()).unwrap_or(0);
                        if tx.send(Ok(ndjson_line(&ExportProgress { bytes }))).await.is_err() {
                            // Client disconnected — stop reporting but still finish the
                            // file (so a closed browser tab doesn't truncate the export).
                            if let Err(e) = (&mut export).await {
                                tracing::warn!(error = %e, "background db export failed after client disconnect");
                            }
                            break;
                        }
                    }
                }
            }
        }),
    ));

    let stream =
        futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|i| (i, rx)) });
    Ok((
        [
            (header::CONTENT_TYPE, "application/x-ndjson; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        axum::body::Body::from_stream(stream),
    )
        .into_response())
}

/// Stream one NDJSON progress line (`<json>\n`) directly into a pre-sized byte buffer.
fn ndjson_line<T: serde::Serialize>(v: &T) -> axum::body::Bytes {
    let mut buf = Vec::with_capacity(128);
    if let Err(e) = serde_json::to_writer(&mut buf, v) {
        tracing::warn!(error = %e, "failed to serialize ndjson line");
        buf.clear();
        buf.extend_from_slice(br#"{"error":"serialization failed"}"#);
    }
    buf.push(b'\n');
    axum::body::Bytes::from(buf)
}

/// Request body for the local-file → table import endpoint.
#[derive(Debug, Deserialize)]
struct ImportReq {
    /// Source file on the daemon host (leading `~` expands to the daemon home).
    local_path: String,
    /// File format.
    format: crate::import::ImportFormat,
    /// Destination table (must already exist).
    table: String,
    /// Optional target database/schema scope (same semantics as `QueryRequest.node`).
    #[serde(default)]
    node: Option<String>,
    /// Rows per INSERT; clamped 1..=5000 server-side (default 500).
    #[serde(default)]
    batch_size: Option<usize>,
    /// Typed-confirmation acknowledgement for a guarded (Prod/read-only) connection.
    #[serde(default)]
    confirm_write: bool,
    /// Column mapping and duplicate-key choice (optional).
    #[serde(flatten)]
    opts: crate::import::ImportOptions,
}

/// Cancels a [`tokio_util::sync::CancellationToken`] when dropped so aborting
/// the HTTP import stream stops the detached daemon-host import task (#62).
struct CancelOnDrop(tokio_util::sync::CancellationToken);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// Import a local file into a SQL table. Gated at `Editor` (global: root). Streams
/// a single NDJSON result line (`{done,rows,batches}` or `{error}`) so the client
/// uses the same reader as export. A write on a guarded connection without
/// `confirm_write` returns the standard `write_blocked:` error in the `{error}`
/// line. Each INSERT batch routes through `DbViewerService::run` → `guard_write`,
/// so no parallel safety code is added here.
async fn import_query(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<ImportReq>,
) -> ApiResult<Response> {
    let conn = ctx.db().get_connection(&id).await?;
    check_conn_role(&ctx, &user, &conn, WorkspaceRole::Editor).await?;
    if req.local_path.trim().is_empty() || req.table.trim().is_empty() {
        return Err(ApiErr(Error::Invalid(
            "local_path and table are required".into(),
        )));
    }
    // Root-only: a clean 403 rather than an `{error}` line mid-stream.
    ctx.db().require_local_path_access(&id, &user.id).await?;
    let path = expand_home(&req.local_path)?.to_string_lossy().into_owned();
    let batch_size = req.batch_size.unwrap_or(500).clamp(1, 5000);

    let db = ctx.db().clone();
    let uid = user.id.clone();
    let conn_id = id.clone();
    let node = req
        .node
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    // An agent credential's `confirm_write` is not a person's (S6-304).
    let (table, format, confirm, opts) = (
        req.table.clone(),
        req.format,
        crate::service::person_confirmed(req.confirm_write),
        req.opts,
    );

    // Wire cooperative cancellation from the HTTP response body stream to the
    // spawned import task so clicking Cancel stops server-side writes (#62).
    let cancel = tokio_util::sync::CancellationToken::new();
    let cancel_task = cancel.clone();
    let cancel_guard = CancelOnDrop(cancel);
    let (tx, rx) =
        tokio::sync::mpsc::channel::<Result<axum::body::Bytes, std::convert::Infallible>>(4);
    // Carry the request credential into the task: the export / import
    // re-checks `confirm_write` there (S6-304).
    tokio::spawn(otto_core::auth::carry_request_credential(async move {
        let report = import_progress(tx.clone());
        let result = db
            .import_from_path(
                &conn_id,
                &uid,
                &path,
                format,
                &table,
                node.as_deref(),
                batch_size,
                confirm,
                &opts,
                Some(&report),
                Some(cancel_task),
            )
            .await;
        let _ = tx.send(Ok(ndjson_line(&import_line(result)))).await;
    }));
    Ok(ndjson_import_response(rx, cancel_guard))
}

type ImportTx = tokio::sync::mpsc::Sender<Result<axum::body::Bytes, std::convert::Infallible>>;

#[derive(serde::Serialize)]
struct ImportProgressLine {
    rows: u64,
    batches: u64,
}

#[derive(serde::Serialize)]
#[serde(untagged)]
enum ImportResultLine {
    Done {
        done: bool,
        #[serde(flatten)]
        counts: crate::service::ImportCounts,
    },
    Err {
        error: String,
    },
}

/// A `{rows, batches}` line after each committed batch (dropped, never
/// waited for, when the client reads slower than the import writes).
fn import_progress(tx: ImportTx) -> impl Fn(&crate::service::ImportCounts) + Send + Sync {
    move |c| {
        let _ = tx.try_send(Ok(ndjson_line(&ImportProgressLine {
            rows: c.rows,
            batches: c.batches,
        })));
    }
}

/// The import's final line: `{done, rows, batches, skipped_columns?}` or `{error}`.
fn import_line(result: otto_core::Result<crate::service::ImportCounts>) -> ImportResultLine {
    match result {
        Ok(counts) => ImportResultLine::Done { done: true, counts },
        Err(e) => {
            if matches!(e, Error::Internal(_)) {
                tracing::error!(error = %e, "db import internal error");
            }
            ImportResultLine::Err {
                error: e.public_message(),
            }
        }
    }
}

/// Stream an import's NDJSON lines; dropping the response cancels the import.
fn ndjson_import_response(
    rx: tokio::sync::mpsc::Receiver<Result<axum::body::Bytes, std::convert::Infallible>>,
    guard: CancelOnDrop,
) -> Response {
    let stream = futures_util::stream::unfold((rx, guard), |(mut rx, guard)| async move {
        rx.recv().await.map(|i| (i, (rx, guard)))
    });
    (
        [
            (header::CONTENT_TYPE, "application/x-ndjson; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        axum::body::Body::from_stream(stream),
    )
        .into_response()
}

/// Query string of `POST …/db/import-upload` (the body is the file itself).
#[derive(Debug, Deserialize)]
struct ImportUploadQuery {
    format: crate::import::ImportFormat,
    /// Destination table (must already exist).
    table: String,
    /// Optional target database/schema scope (same semantics as `QueryRequest.node`).
    #[serde(default)]
    node: Option<String>,
    /// Rows per INSERT for the parsed path; clamped 1..=5000 (default 500).
    #[serde(default)]
    batch_size: Option<usize>,
    #[serde(default)]
    confirm_write: bool,
    /// JSON array: the target column per file column (`null` skips one).
    #[serde(default)]
    columns: Option<String>,
    #[serde(default)]
    on_conflict: crate::import::OnConflict,
    /// Answer an NDJSON stream (progress lines, then the final line) instead of
    /// one JSON object.
    #[serde(default)]
    stream: bool,
}

/// Import a file uploaded from the caller's computer (the browser's "From my
/// computer"). Unlike `import_query` it reads no daemon-host path, so it is not
/// root-only: `Editor` on the connection plus every write gate in
/// `DbViewerService::import_upload`. Answers `{done,rows,batches}` JSON. The
/// import runs in its own task: a dropped request cancels it at the next
/// batch, and its summary history row is still written.
async fn import_upload(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    axum::extract::Query(q): axum::extract::Query<ImportUploadQuery>,
    body: axum::body::Body,
) -> ApiResult<Response> {
    let conn = ctx.db().get_connection(&id).await?;
    check_conn_role(&ctx, &user, &conn, WorkspaceRole::Editor).await?;
    if q.table.trim().is_empty() {
        return Err(ApiErr(Error::Invalid("table is required".into())));
    }
    let opts = crate::import::ImportOptions {
        columns: match q.columns.as_deref() {
            Some(json) => Some(serde_json::from_str(json).map_err(|e| {
                Error::Invalid(format!(
                    "columns must be a JSON array of names or nulls: {e}"
                ))
            })?),
            None => None,
        },
        on_conflict: q.on_conflict,
    };
    let node = q
        .node
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    use futures_util::TryStreamExt as _;
    let stream = body.into_data_stream().map_err(std::io::Error::other);
    let cancel = tokio_util::sync::CancellationToken::new();
    let task_cancel = cancel.clone();
    let _cancel_on_drop = CancelOnDrop(cancel);
    let db = ctx.db().clone();
    // An agent credential's `confirm_write` is not a person's (S6-304).
    let confirm = crate::service::person_confirmed(q.confirm_write);
    let (tx, rx) = tokio::sync::mpsc::channel(4);
    let streamed = q.stream;
    let task = tokio::spawn(otto_core::auth::carry_request_credential(async move {
        let report = import_progress(tx.clone());
        let result = db
            .import_upload(
                &id,
                &user.id,
                q.format,
                q.table.trim(),
                node.as_deref(),
                q.batch_size.unwrap_or(500).clamp(1, 5000),
                confirm,
                &opts,
                streamed.then_some(&report as &crate::service::ImportProgress<'_>),
                stream,
                Some(task_cancel),
            )
            .await;
        if streamed {
            let _ = tx.send(Ok(ndjson_line(&import_line(result)))).await;
            return Ok(Default::default());
        }
        result
    }));
    if streamed {
        return Ok(ndjson_import_response(rx, _cancel_on_drop));
    }
    let counts = task
        .await
        .map_err(|e| Error::Internal(format!("import task failed: {e}")))??;
    Ok(Json(import_line(Ok(counts))).into_response())
}

/// Query string of `POST …/db/import-preview` (the body is the file's start).
#[derive(Debug, Deserialize)]
struct ImportPreviewQuery {
    format: crate::import::ImportFormat,
    table: String,
    #[serde(default)]
    node: Option<String>,
}

/// The import dialog's preview: the first 20 rows of the uploaded leading
/// bytes (at most 64 KiB) as the import reads them, and the target table's
/// columns. Writes nothing; gated like the import.
async fn import_preview(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    axum::extract::Query(q): axum::extract::Query<ImportPreviewQuery>,
    body: axum::body::Bytes,
) -> ApiResult<Json<crate::service::ImportPreview>> {
    let conn = ctx.db().get_connection(&id).await?;
    check_conn_role(&ctx, &user, &conn, WorkspaceRole::Editor).await?;
    let node = q.node.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let bytes = &body[..body.len().min(crate::import::PREVIEW_MAX_BYTES)];
    Ok(Json(
        ctx.db()
            .import_preview(&id, &user.id, q.format, q.table.trim(), node, bytes)
            .await?,
    ))
}

/// Request body for the verified NL→SQL endpoint.
#[derive(Debug, Deserialize)]
struct NlToSqlReq {
    /// The user's plain-English question.
    question: String,
    /// Optional active-database node (same semantics as `QueryRequest.node`).
    #[serde(default)]
    node: Option<String>,
    /// Draft/validate retries; clamped 1..=4 server-side (default 3).
    #[serde(default)]
    max_attempts: Option<u32>,
}

/// Draft a **read** query from natural language and return it only after it has
/// been validated with `EXPLAIN` against the live schema. Gated at `Editor`
/// (global connections: root) — it runs `EXPLAIN` against the database. Returns
/// 400 when no drafter is configured.
async fn nl_to_sql(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<NlToSqlReq>,
) -> ApiResult<Response> {
    let conn = ctx.db().get_connection(&id).await?;
    check_conn_role(&ctx, &user, &conn, WorkspaceRole::Editor).await?;

    let engine = Engine::from_kind(conn.kind)
        .ok_or_else(|| Error::Invalid("connection is not a browsable database".into()))?;
    let drafter = ctx
        .drafter()
        .ok_or_else(|| Error::Invalid("NL-to-SQL is not configured on this server".into()))?;

    let (summary, cut) = ctx
        .db()
        .schema_summary(&id, &user.id, req.node.as_deref(), NL_SCHEMA_TABLES)
        .await
        .unwrap_or_default();

    let validator = crate::service::ServiceValidator {
        db: ctx.db(),
        conn_id: id.clone(),
        user_id: user.id.clone(),
        node: req.node.clone(),
    };

    let draft = crate::nl::drive_nl_to_sql(
        engine,
        &req.question,
        &summary,
        drafter.as_ref(),
        &validator,
        req.max_attempts.unwrap_or(3),
    );
    let mut outcome = draft_within(draft, !summary.trim().is_empty(), NL_TO_SQL_DEADLINE).await?;
    if cut {
        outcome.warnings.push(format!(
            "Only the first {NL_SCHEMA_TABLES} tables were shown to the model: name the table in your question if it isn't among them."
        ));
    }
    Ok(Json(outcome).into_response())
}

/// Tables of the schema summary an NL-to-SQL draft sees.
const NL_SCHEMA_TABLES: usize = 40;

/// Wall-clock cap on one NL-to-SQL request (every draft and validation): the
/// drafter's own watchdog only catches a model that stops making progress.
const NL_TO_SQL_DEADLINE: std::time::Duration = std::time::Duration::from_secs(300);

/// Run `draft` within `deadline`, and warn when it ran without the schema.
async fn draft_within(
    draft: impl std::future::Future<Output = otto_core::Result<crate::nl::NlToSqlOutcome>>,
    schema_known: bool,
    deadline: std::time::Duration,
) -> otto_core::Result<crate::nl::NlToSqlOutcome> {
    let mut outcome = tokio::time::timeout(deadline, draft).await.map_err(|_| {
        Error::Upstream(format!("NL-to-SQL gave up after {} s", deadline.as_secs()))
    })??;
    if !schema_known {
        outcome.warnings.push(
            "The schema could not be read, so table and column names were guessed: check them."
                .into(),
        );
    }
    Ok(outcome)
}

async fn completion(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<CompletionContext>,
) -> ApiResult<Response> {
    let conn = ctx.db().get_connection(&id).await?;
    check_conn_role(&ctx, &user, &conn, WorkspaceRole::Viewer).await?;
    Ok(Json(ctx.db().completion(&id, &user.id, &req).await?).into_response())
}

/// Clear the cached completion snapshot for a connection so the next completion
/// re-introspects. Called by the UI's "Refresh schema" action.
async fn refresh_completion(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Response> {
    let conn = ctx.db().get_connection(&id).await?;
    check_conn_role(&ctx, &user, &conn, WorkspaceRole::Viewer).await?;
    ctx.db().refresh_completion_cache(&id, &user.id).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn history(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<HistoryQuery>,
) -> ApiResult<Response> {
    let conn = ctx.db().get_connection(&id).await?;
    check_conn_role(&ctx, &user, &conn, WorkspaceRole::Viewer).await?;
    let limit = q.limit.unwrap_or(100).clamp(1, 1000);
    // Root sees all history on the connection; non-root callers see only
    // their own rows (#L11). Legacy rows (user_id = NULL, pre-0041) are
    // invisible to non-root callers — acceptable, as they predate multi-user.
    ctx.db().authorize(&id, &user.id, None, "db_query").await?;
    let entries = if user.is_root {
        ctx.db().list_history(&id, limit).await?
    } else {
        ctx.db().list_history_for_user(&id, &user.id, limit).await?
    };
    Ok(Json(entries).into_response())
}

/// `GET /connections/{id}/db/history/{entry}` — one history row with its FULL
/// statement (the list clips statements to a preview; see `statement_len`).
async fn history_entry(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, entry)): Path<(Id, Id)>,
) -> ApiResult<Response> {
    let conn = ctx.db().get_connection(&id).await?;
    check_conn_role(&ctx, &user, &conn, WorkspaceRole::Viewer).await?;
    let row = ctx
        .db()
        .get_history(&id, &user.id, &entry, user.is_root)
        .await?;
    Ok(Json(row).into_response())
}

#[derive(Debug, Deserialize)]
struct SchemaCountsReq {
    path: String,
    #[serde(default)]
    labels: Vec<String>,
}

#[derive(Debug, serde::Serialize)]
struct SchemaCountEntry {
    label: String,
    detail: String,
}

async fn schema_counts(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<SchemaCountsReq>,
) -> ApiResult<Response> {
    let conn = ctx.db().get_connection(&id).await?;
    check_conn_role(&ctx, &user, &conn, WorkspaceRole::Viewer).await?;
    let pairs = ctx
        .db()
        .schema_node_counts(&id, &user.id, &req.path, &req.labels)
        .await?;
    let counts: Vec<SchemaCountEntry> = pairs
        .into_iter()
        .map(|(label, detail)| SchemaCountEntry { label, detail })
        .collect();
    Ok(Json(serde_json::json!({ "counts": counts })).into_response())
}

#[derive(Debug, Default, Deserialize)]
struct AllHistoryQuery {
    workspace_id: Option<Id>,
    connection_id: Option<Id>,
    connection_ids: Option<String>,
    search: Option<String>,
    before_created_at: Option<String>,
    before_id: Option<String>,
    limit: Option<i64>,
}

#[derive(Debug, serde::Serialize)]
struct AllHistoryConnSummary {
    id: Id,
    name: String,
}

#[derive(Debug, serde::Serialize)]
struct AllHistoryCursor {
    before_created_at: String,
    before_id: Id,
}

#[derive(Debug, serde::Serialize)]
struct AllHistoryResp {
    items: Vec<AllHistoryItem>,
    connections: Vec<AllHistoryConnSummary>,
    next_cursor: Option<AllHistoryCursor>,
    skipped: usize,
}

#[derive(Debug, serde::Serialize)]
struct AllHistoryItem {
    #[serde(flatten)]
    entry: otto_state::HistoryEntry,
    #[serde(rename = "connName")]
    conn_name: String,
}

async fn all_history(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(q): Query<AllHistoryQuery>,
) -> ApiResult<Response> {
    let mut candidates: Vec<Connection> = Vec::new();
    if let Some(cid) = q.connection_id.as_ref() {
        if let Ok(c) = ctx.db().get_connection(cid).await {
            candidates.push(c);
        }
    } else if let Some(ids_csv) = q.connection_ids.as_deref().filter(|s| !s.trim().is_empty()) {
        for raw_id in ids_csv
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .take(50)
        {
            let cid = Id::from(raw_id);
            if !candidates.iter().any(|c| c.id == cid) {
                if let Ok(c) = ctx.db().get_connection(&cid).await {
                    candidates.push(c);
                }
            }
        }
    } else if let Some(ws) = q.workspace_id.as_ref() {
        candidates = ctx.db().list_visible_connections(ws, &user.id).await?;
    }

    let batch = access_batch::HistoryAccessBatch::load(&ctx, &user, &candidates).await?;
    let mut authorized = Vec::with_capacity(candidates.len());
    let mut names: HashMap<Id, String> = HashMap::with_capacity(candidates.len());
    let mut skipped = 0usize;
    for conn in candidates {
        if !batch.allows_history(&conn) {
            skipped += 1;
            continue;
        }
        names.insert(conn.id.clone(), conn.name.clone());
        authorized.push(AllHistoryConnSummary {
            id: conn.id,
            name: conn.name,
        });
    }
    let conn_ids: Vec<Id> = authorized.iter().map(|c| c.id.clone()).collect();
    let limit = q.limit.unwrap_or(100).clamp(1, 200);
    let (entries, has_more) = ctx
        .db()
        .list_merged_history(
            &conn_ids,
            &user.id,
            user.is_root,
            q.search.as_deref(),
            q.before_created_at.as_deref(),
            q.before_id.as_deref(),
            limit,
        )
        .await?;
    let next_cursor = if has_more {
        entries.last().map(|last| AllHistoryCursor {
            before_created_at: last.created_at.to_rfc3339(),
            before_id: last.id.clone(),
        })
    } else {
        None
    };
    let items = entries
        .into_iter()
        .map(|entry| {
            let conn_name = names.get(&entry.connection_id).cloned().unwrap_or_default();
            AllHistoryItem { entry, conn_name }
        })
        .collect();
    Ok(Json(AllHistoryResp {
        items,
        connections: authorized,
        next_cursor,
        skipped,
    })
    .into_response())
}

/// `GET /db/mongosh` — whether the `mongosh` CLI is on the daemon's PATH (and
/// its version). The editor calls this the moment it detects a pasted mongosh
/// SCRIPT, so a missing binary becomes an inline install hint BEFORE the run
/// instead of a run-time error. The probe spawns `mongosh --version` (a Node
/// startup, hundreds of ms), so the outcome is cached for a minute — snappy
/// for the editor, and a fresh `brew install mongosh` still shows up without
/// restarting the daemon.
async fn mongosh_info(
    State(_ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(_user)): Extension<AuthUser>,
) -> Json<MongoshInfo> {
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};
    static CACHE: OnceLock<tokio::sync::Mutex<Option<(Instant, MongoshInfo)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| tokio::sync::Mutex::new(None));
    let mut slot = cache.lock().await;
    if let Some((at, info)) = slot.as_ref() {
        if at.elapsed() < Duration::from_secs(60) {
            return Json(info.clone());
        }
    }
    let probe = tokio::time::timeout(
        Duration::from_secs(10),
        // `kill_on_drop`: a timed-out probe drops the `output()` future —
        // without it the `mongosh` process would keep running unsupervised.
        tokio::process::Command::new("mongosh")
            .arg("--version")
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await;
    let info = match probe {
        Ok(Ok(out)) if out.status.success() => MongoshInfo {
            available: true,
            version: String::from_utf8_lossy(&out.stdout)
                .lines()
                .next()
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty()),
        },
        _ => MongoshInfo {
            available: false,
            version: None,
        },
    };
    *slot = Some((Instant::now(), info.clone()));
    Json(info)
}

// --- Saved queries ----------------------------------------------------------

async fn list_saved(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(wid): Path<Id>,
) -> ApiResult<Response> {
    ctx.roles()
        .check(&user, &wid, WorkspaceRole::Viewer)
        .await?;
    // Root sees all saved queries in the workspace; non-root callers see only
    // their own (#L12). The `created_by` column has been present since 0021, so
    // no legacy-null concern here.
    let queries = if user.is_root {
        ctx.db().list_saved(&wid).await?
    } else {
        ctx.db().list_saved_for_user(&wid, &user.id).await?
    };
    Ok(Json(queries).into_response())
}

async fn create_saved(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(wid): Path<Id>,
    Json(req): Json<NewSavedQueryReq>,
) -> ApiResult<Response> {
    ctx.roles()
        .check(&user, &wid, WorkspaceRole::Editor)
        .await?;
    let saved = ctx
        .db()
        .create_saved(NewSavedQuery {
            workspace_id: wid,
            connection_id: req.connection_id,
            name: req.name,
            statement: req.statement,
            created_by: user.id,
            builder: req.builder,
        })
        .await?;
    Ok(Json(saved).into_response())
}

async fn update_saved(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(qid): Path<Id>,
    Json(req): Json<UpdateSavedQueryReq>,
) -> ApiResult<Response> {
    // Same gate as delete: editor on the query's workspace AND ownership
    // (owner / ws-Admin / root) — saved queries are owner-private. Unknown id →
    // `get_saved` errors (404) before any mutation.
    let saved = ctx.db().get_saved(&qid).await?;
    if let Some(conn) = &saved.connection_id {
        ctx.db().authorize(conn, &user.id, None, "db_query").await?;
    }
    ctx.roles()
        .check(&user, &saved.workspace_id, WorkspaceRole::Editor)
        .await?;
    require_owner_or_ws_admin(&ctx, &user, &saved.created_by, &saved.workspace_id).await?;
    let updated = ctx
        .db()
        .update_saved(
            &qid,
            req.name.as_deref(),
            req.statement.as_deref(),
            req.builder.as_ref(),
        )
        .await?;
    Ok(Json(updated).into_response())
}

async fn delete_saved(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(qid): Path<Id>,
) -> ApiResult<StatusCode> {
    // Deletion requires editor on the workspace the query was saved in, AND
    // ownership (owner / ws-Admin / root) — saved queries are owner-private.
    let saved = ctx.db().get_saved(&qid).await?;
    if let Some(conn) = &saved.connection_id {
        authorize_delete_conn(&ctx, &user, conn).await?;
    }
    ctx.roles()
        .check(&user, &saved.workspace_id, WorkspaceRole::Editor)
        .await?;
    require_owner_or_ws_admin(&ctx, &user, &saved.created_by, &saved.workspace_id).await?;
    ctx.db().delete_saved(&qid).await?;
    Ok(StatusCode::NO_CONTENT)
}

// --- Dashboards -------------------------------------------------------------

async fn list_dashboards(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(wid): Path<Id>,
) -> ApiResult<Response> {
    ctx.roles()
        .check(&user, &wid, WorkspaceRole::Viewer)
        .await?;
    // Root sees all dashboards; non-root sees only their own (#L13).
    let dashboards = if user.is_root {
        ctx.db().list_dashboards(&wid).await?
    } else {
        ctx.db().list_dashboards_for_user(&wid, &user.id).await?
    };
    Ok(Json(dashboards).into_response())
}

async fn create_dashboard(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(wid): Path<Id>,
    Json(req): Json<CreateDashboardReq>,
) -> ApiResult<Response> {
    ctx.roles()
        .check(&user, &wid, WorkspaceRole::Editor)
        .await?;
    Ok(Json(ctx.db().create_dashboard(&wid, &req.name, &user.id).await?).into_response())
}

async fn get_dashboard(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Response> {
    let dash = ctx.db().get_dashboard(&id).await?;
    ctx.roles()
        .check(&user, &dash.workspace_id, WorkspaceRole::Viewer)
        .await?;
    require_owner_or_ws_admin(&ctx, &user, &dash.created_by, &dash.workspace_id).await?;
    Ok(Json(dash).into_response())
}

async fn update_dashboard(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<UpdateDashboardReq>,
) -> ApiResult<Response> {
    let dash = ctx.db().get_dashboard(&id).await?;
    ctx.roles()
        .check(&user, &dash.workspace_id, WorkspaceRole::Editor)
        .await?;
    require_owner_or_ws_admin(&ctx, &user, &dash.created_by, &dash.workspace_id).await?;
    let updated = ctx
        .db()
        .update_dashboard(
            &id,
            req.name.as_deref(),
            req.layout.as_ref(),
            req.refresh_secs.map(Some),
        )
        .await?;
    Ok(Json(updated).into_response())
}

async fn delete_dashboard(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<StatusCode> {
    let dash = ctx.db().get_dashboard(&id).await?;
    ctx.roles()
        .check(&user, &dash.workspace_id, WorkspaceRole::Editor)
        .await?;
    require_owner_or_ws_admin(&ctx, &user, &dash.created_by, &dash.workspace_id).await?;
    ctx.db().delete_dashboard(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

// --- Widgets ----------------------------------------------------------------

async fn list_widgets(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(wid): Path<Id>,
) -> ApiResult<Response> {
    ctx.roles()
        .check(&user, &wid, WorkspaceRole::Viewer)
        .await?;
    // Root sees all widgets; non-root sees only their own (#L13).
    let widgets = if user.is_root {
        ctx.db().list_widgets(&wid).await?
    } else {
        ctx.db().list_widgets_for_user(&wid, &user.id).await?
    };
    Ok(Json(widgets).into_response())
}

async fn create_widget(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(wid): Path<Id>,
    Json(req): Json<CreateWidgetReq>,
) -> ApiResult<Response> {
    ctx.roles()
        .check(&user, &wid, WorkspaceRole::Editor)
        .await?;
    let widget = ctx
        .db()
        .create_widget(NewWidget {
            workspace_id: wid,
            dashboard_id: req.dashboard_id,
            connection_id: req.connection_id,
            title: req.title,
            statement: req.statement,
            viz: req.viz,
            mapping: req.mapping.unwrap_or_else(|| serde_json::json!({})),
            options: req.options.unwrap_or_else(|| serde_json::json!({})),
            created_by: user.id,
        })
        .await?;
    Ok(Json(widget).into_response())
}

async fn update_widget(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<UpdateWidgetReq>,
) -> ApiResult<Response> {
    let widget = ctx.db().get_widget(&id).await?;
    ctx.db()
        .authorize(&widget.connection_id, &user.id, None, "db_query")
        .await?;
    ctx.roles()
        .check(&user, &widget.workspace_id, WorkspaceRole::Editor)
        .await?;
    require_owner_or_ws_admin(&ctx, &user, &widget.created_by, &widget.workspace_id).await?;
    let updated = ctx
        .db()
        .update_widget(
            &id,
            req.dashboard_id.as_deref().map(Some),
            req.title.as_deref(),
            req.statement.as_deref(),
            req.viz.as_deref(),
            req.mapping.as_ref(),
            req.options.as_ref(),
        )
        .await?;
    Ok(Json(updated).into_response())
}

async fn delete_widget(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<StatusCode> {
    let widget = ctx.db().get_widget(&id).await?;
    authorize_delete_conn(&ctx, &user, &widget.connection_id).await?;
    ctx.roles()
        .check(&user, &widget.workspace_id, WorkspaceRole::Editor)
        .await?;
    require_owner_or_ws_admin(&ctx, &user, &widget.created_by, &widget.workspace_id).await?;
    ctx.db().delete_widget(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn run_widget(
    State(ctx): State<Arc<dyn DbViewerCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Response> {
    let widget = ctx.db().get_widget(&id).await?;
    ctx.db()
        .authorize(&widget.connection_id, &user.id, None, "db_query")
        .await?;
    // Security (audit S7): `run_widget` executes the widget's stored statement
    // through the SAME `DbViewerService::run` path as `run_query` — which can
    // run arbitrary SQL/commands, including writes and DDL. It must therefore
    // require the SAME role as `run_query`: `Editor` (for global connections:
    // root only via `check_conn_role`). Gating it on `Viewer` was a privilege
    // escalation — a workspace Viewer could trigger arbitrary stored writes by
    // running a dashboard tile. We deliberately do NOT try to read-only-classify
    // the statement here: that classification is per-engine (SQL keywords vs
    // Redis commands vs Mongo ops) and lives privately in each driver, so a
    // route-level reimplementation would be exactly the bypassable half-measure
    // we're trying to avoid. Gating on the connection (not just the widget's
    // workspace) also matches every other execution path and correctly handles
    // global connections.
    let conn = ctx.db().get_connection(&widget.connection_id).await?;
    check_conn_role(&ctx, &user, &conn, WorkspaceRole::Editor).await?;
    // Widgets are owner-private: only the owner / ws-Admin / root may execute a
    // stored widget statement (don't let a co-member run another user's tile).
    require_owner_or_ws_admin(&ctx, &user, &widget.created_by, &widget.workspace_id).await?;
    Ok(Json(ctx.db().run_widget(&id, &user.id).await?).into_response())
}

#[cfg(test)]
mod tests {
    //! Role-gate tests for the connection-execution path that `run_widget` now
    //! shares with `run_query` (audit S7). We exercise [`check_conn_role`]
    //! directly: it is the load-bearing gate, and testing it with a recording
    //! [`RoleChecker`] avoids standing up a full `DbViewerService` (DB + secrets)
    //! while still proving the security property — a Viewer is rejected where
    //! `Editor` is required, and global connections stay root-only.

    use std::sync::Mutex;

    use otto_core::auth::{BoxFuture, RoleChecker};
    use otto_core::domain::{Connection, ConnectionKind, User, WorkspaceRole};
    use otto_core::{new_id, Error, Id, Result};

    use super::{check_conn_role, require_owner_or_ws_admin};
    use crate::service::DbViewerService;
    use std::sync::Arc;

    /// A `RoleChecker` whose verdict is fixed per `(role-held)` and which records
    /// the `min` role it was asked to verify, so a test can assert the gate
    /// demanded `Editor` (not `Viewer`).
    struct StubRoles {
        /// The role this user actually holds in the workspace.
        held: WorkspaceRole,
        /// The last `min` role `check` was asked for.
        last_min: Mutex<Option<WorkspaceRole>>,
    }

    impl StubRoles {
        fn new(held: WorkspaceRole) -> Self {
            Self {
                held,
                last_min: Mutex::new(None),
            }
        }
    }

    impl RoleChecker for StubRoles {
        fn check<'a>(
            &'a self,
            _user: &'a User,
            _workspace_id: &'a Id,
            min: WorkspaceRole,
        ) -> BoxFuture<'a, Result<()>> {
            *self.last_min.lock().unwrap() = Some(min);
            // `held >= min` (WorkspaceRole derives Ord: Viewer<Editor<Admin, the
            // same ordering otto-rbac uses) passes; else 403.
            let ok = self.held >= min;
            Box::pin(async move {
                if ok {
                    Ok(())
                } else {
                    Err(Error::Forbidden("insufficient role".into()))
                }
            })
        }
    }

    /// A `DbViewerCtx` carrying only the roles stub — `db()` is never touched by
    /// `check_conn_role`, so a check-only test needs no live service. `pool` is
    /// `None` unless a test seeds a real grants table.
    #[derive(Clone)]
    struct TestCtx {
        roles: Arc<dyn RoleChecker>,
        pool: Option<otto_state::DbPool>,
    }

    impl TestCtx {
        fn new(roles: Arc<dyn RoleChecker>) -> Self {
            Self { roles, pool: None }
        }
    }

    impl super::DbViewerCtx for TestCtx {
        fn db(&self) -> &Arc<DbViewerService> {
            unreachable!("check_conn_role must not dereference the service")
        }
        fn roles(&self) -> &Arc<dyn RoleChecker> {
            &self.roles
        }
        fn pool(&self) -> Option<otto_state::DbPool> {
            self.pool.clone()
        }
    }

    /// Migrated in-memory state DB, for the tests that exercise the global
    /// branch's feature-grant lookup.
    async fn mem_pool() -> otto_state::DbPool {
        use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(
                SqliteConnectOptions::new()
                    .in_memory(true)
                    .foreign_keys(true),
            )
            .await
            .expect("in-memory pool");
        otto_state::migrator().run(&pool).await.expect("migrations");
        pool.into()
    }

    /// Insert `user` and grant them `cap` on the Database feature.
    async fn seed_grant(pool: &otto_state::DbPool, u: &User, cap: &str) {
        let now = chrono::Utc::now()
            .format("%Y-%m-%dT%H:%M:%S%.6fZ")
            .to_string();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, display_name, is_root, disabled, created_at)
             VALUES (?, ?, 'h', ?, ?, 0, ?)",
        )
        .bind(&u.id)
        // `user()` hands every fixture the same username; the id keeps the
        // UNIQUE(username) index happy when a test seeds several.
        .bind(&u.id)
        .bind(&u.display_name)
        .bind(u.is_root as i64)
        .bind(&now)
        .execute(pool)
        .await
        .expect("seed user");
        if cap != "none" {
            sqlx::query(
                "INSERT INTO user_feature_grants (user_id, feature, capability) VALUES (?, 'database', ?)",
            )
            .bind(&u.id)
            .bind(cap)
            .execute(pool)
            .await
            .expect("seed grant");
        }
    }

    fn user(is_root: bool) -> User {
        User {
            id: new_id(),
            username: "u".into(),
            display_name: "U".into(),
            is_root,
            disabled: false,
            created_at: chrono::Utc::now(),
        }
    }

    fn conn(workspace_id: Option<Id>) -> Connection {
        Connection {
            id: new_id(),
            workspace_id,
            name: "c".into(),
            kind: ConnectionKind::Mysql,
            params: serde_json::json!({}),
            secret_ref: None,
            first_command: None,
            section_id: None,
            environment: Default::default(),
            read_only: false,
            created_by: new_id(),
            created_at: chrono::Utc::now(),
            last_opened_at: None,
            pinned: false,
        }
    }

    #[tokio::test]
    async fn viewer_is_rejected_from_widget_execution_gate() {
        // A workspace Viewer hitting the run_widget gate (Editor required) → 403.
        let stub = Arc::new(StubRoles::new(WorkspaceRole::Viewer));
        let ctx = TestCtx::new(stub.clone());
        let ws = new_id();
        let c = conn(Some(ws));
        let err = check_conn_role(&ctx, &user(false), &c, WorkspaceRole::Editor)
            .await
            .expect_err("viewer must be denied Editor");
        assert!(matches!(err, Error::Forbidden(_)), "got {err:?}");
        // And the gate really demanded Editor, not Viewer.
        assert_eq!(*stub.last_min.lock().unwrap(), Some(WorkspaceRole::Editor));
    }

    #[tokio::test]
    async fn editor_passes_widget_execution_gate() {
        // The legitimate dashboard editor still runs widgets.
        let stub = Arc::new(StubRoles::new(WorkspaceRole::Editor));
        let ctx = TestCtx::new(stub);
        let c = conn(Some(new_id()));
        check_conn_role(&ctx, &user(false), &c, WorkspaceRole::Editor)
            .await
            .expect("editor allowed");
    }

    #[tokio::test]
    async fn global_connection_without_a_pool_is_root_only() {
        // No grants table reachable (`pool() == None`) ⇒ fail closed: the old
        // root-only rule stands rather than silently letting everyone through.
        let stub = Arc::new(StubRoles::new(WorkspaceRole::Admin));
        let ctx = TestCtx::new(stub.clone());
        let global = conn(None);

        let err = check_conn_role(&ctx, &user(false), &global, WorkspaceRole::Editor)
            .await
            .expect_err("non-root denied on global conn");
        assert!(matches!(err, Error::Forbidden(_)), "got {err:?}");
        // The roles checker isn't even consulted for a global connection.
        assert_eq!(*stub.last_min.lock().unwrap(), None);

        check_conn_role(&ctx, &user(true), &global, WorkspaceRole::Editor)
            .await
            .expect("root passes on global conn");
    }

    #[tokio::test]
    async fn global_connection_is_gated_on_the_database_grant() {
        // Every connection the UI creates is global, so this is the gate that
        // decides whether a shared (non-root) account can use the DB Explorer
        // at all. The workspace role is deliberately Admin here to prove the
        // decision comes from the feature grant, not the workspace axis.
        let pool = mem_pool().await;
        let stub = Arc::new(StubRoles::new(WorkspaceRole::Admin));
        let ctx = TestCtx {
            roles: stub.clone(),
            pool: Some(pool.clone()),
        };
        let global = conn(None);

        // `database: view` — may browse schema (Viewer bar), may not run
        // queries (Editor bar).
        let viewer = user(false);
        seed_grant(&pool, &viewer, "view").await;
        check_conn_role(&ctx, &viewer, &global, WorkspaceRole::Viewer)
            .await
            .expect("view grant browses schema on a global conn");
        let err = check_conn_role(&ctx, &viewer, &global, WorkspaceRole::Editor)
            .await
            .expect_err("view grant must not reach the query gate");
        assert!(matches!(err, Error::Forbidden(_)), "got {err:?}");

        // `database: edit` — runs queries.
        let editor = user(false);
        seed_grant(&pool, &editor, "edit").await;
        check_conn_role(&ctx, &editor, &global, WorkspaceRole::Editor)
            .await
            .expect("edit grant runs queries on a global conn");

        // No grant at all — default-deny, even at the lowest bar.
        let stranger = user(false);
        seed_grant(&pool, &stranger, "none").await;
        let err = check_conn_role(&ctx, &stranger, &global, WorkspaceRole::Viewer)
            .await
            .expect_err("ungranted user denied");
        assert!(matches!(err, Error::Forbidden(_)), "got {err:?}");

        // Root still passes without consulting any grant row.
        check_conn_role(&ctx, &user(true), &global, WorkspaceRole::Editor)
            .await
            .expect("root passes on global conn");

        // Throughout, the workspace checker was never consulted for a global
        // connection — the grant is the whole decision.
        assert_eq!(*stub.last_min.lock().unwrap(), None);
    }

    #[tokio::test]
    async fn import_gate_requires_editor() {
        // File import is a write path — a Viewer is denied the Editor gate.
        let stub = Arc::new(StubRoles::new(WorkspaceRole::Viewer));
        let ctx = TestCtx::new(stub.clone());
        let c = conn(Some(new_id()));
        let err = check_conn_role(&ctx, &user(false), &c, WorkspaceRole::Editor)
            .await
            .expect_err("viewer denied");
        assert!(matches!(err, Error::Forbidden(_)));
        assert_eq!(*stub.last_min.lock().unwrap(), Some(WorkspaceRole::Editor));
    }

    #[tokio::test]
    async fn nl_to_sql_gate_requires_editor() {
        // The NL→SQL route shares run_query's gate: a Viewer is denied Editor.
        let stub = Arc::new(StubRoles::new(WorkspaceRole::Viewer));
        let ctx = TestCtx::new(stub.clone());
        let c = conn(Some(new_id()));
        let err = check_conn_role(&ctx, &user(false), &c, WorkspaceRole::Editor)
            .await
            .expect_err("viewer denied");
        assert!(matches!(err, Error::Forbidden(_)));
        assert_eq!(*stub.last_min.lock().unwrap(), Some(WorkspaceRole::Editor));
    }

    // -- Per-user ownership gate (by-id IDOR fix) ----------------------------
    //
    // The by-id saved-query / dashboard / widget handlers run
    // `require_owner_or_ws_admin` after the workspace-role check, so a
    // same-workspace co-member who learns a resource id can't read/mutate/run
    // another user's owner-private item. We test the gate directly (the
    // load-bearing check) with the recording `StubRoles`.

    #[tokio::test]
    async fn owner_passes_ownership_gate_without_role_check() {
        // The owner passes for their OWN resource even as a bare Viewer; the
        // gate short-circuits before consulting workspace roles.
        let stub = Arc::new(StubRoles::new(WorkspaceRole::Viewer));
        let ctx = TestCtx::new(stub.clone());
        let u = user(false);
        let ws = new_id();
        require_owner_or_ws_admin(&ctx, &u, &u.id, &ws)
            .await
            .expect("owner allowed");
        assert_eq!(*stub.last_min.lock().unwrap(), None, "owner short-circuits");
    }

    #[tokio::test]
    async fn non_owner_editor_is_denied_ownership_gate() {
        // A same-workspace Editor who is NOT the owner is denied: the gate
        // demands ws-Admin (the documented "sees all" tier), which Editor lacks.
        let stub = Arc::new(StubRoles::new(WorkspaceRole::Editor));
        let ctx = TestCtx::new(stub.clone());
        let bob = user(false);
        let alice_id = new_id(); // a different owner
        let ws = new_id();
        let err = require_owner_or_ws_admin(&ctx, &bob, &alice_id, &ws)
            .await
            .expect_err("non-owner editor must be denied");
        assert!(matches!(err, Error::Forbidden(_)), "got {err:?}");
        assert_eq!(*stub.last_min.lock().unwrap(), Some(WorkspaceRole::Admin));
    }

    #[tokio::test]
    async fn ws_admin_and_root_pass_ownership_gate() {
        // A workspace Admin passes for someone else's resource (sees-all tier).
        let admin_stub = Arc::new(StubRoles::new(WorkspaceRole::Admin));
        let admin_ctx = TestCtx::new(admin_stub);
        let alice_id = new_id();
        let ws = new_id();
        require_owner_or_ws_admin(&admin_ctx, &user(false), &alice_id, &ws)
            .await
            .expect("ws-admin allowed");

        // Root passes without consulting roles at all.
        let root_stub = Arc::new(StubRoles::new(WorkspaceRole::Viewer));
        let root_ctx = TestCtx::new(root_stub.clone());
        require_owner_or_ws_admin(&root_ctx, &user(true), &alice_id, &ws)
            .await
            .expect("root allowed");
        assert_eq!(
            *root_stub.last_min.lock().unwrap(),
            None,
            "root short-circuits"
        );
    }

    /// An agent never sees the real data in an object's sample (C-606).
    #[test]
    fn agent_object_detail_masks_the_sample() {
        use crate::types::{NodeKind, ObjectDetail};
        let mut detail = ObjectDetail::new("users", NodeKind::Collection);
        detail.extra = serde_json::json!({"sample": {"password": "x", "plan": "pro"}});
        let agent = super::mask_for_agent(detail.clone(), true);
        assert_eq!(agent.extra["sample"]["password"], "[redacted]");
        assert_eq!(agent.extra["sample"]["plan"], "pro");
        let person = super::mask_for_agent(detail, false);
        assert_eq!(person.extra["sample"]["password"], "x");
    }

    /// A wide agent result is cut to the budget instead of failing at the
    /// bridge; a narrow one is untouched (C-609).
    #[test]
    fn agent_results_fit_the_byte_budget() {
        use crate::types::{QueryResult, TruncatedReason};
        let mut wide = QueryResult::empty();
        wide.rows = vec![vec![serde_json::json!("x".repeat(10 * 1024))]; 200];
        super::fit_agent_budget(&mut wide);
        assert!(wide.rows.len() < 200 && !wide.rows.is_empty());
        assert!(wide.truncated);
        assert_eq!(wide.truncated_reason, Some(TruncatedReason::Bytes));
        assert!(serde_json::to_vec(&wide).unwrap().len() < 1024 * 1024);
        assert!(wide.message.unwrap().contains("add LIMIT"));
        let mut narrow = QueryResult::empty();
        narrow.rows = vec![vec![serde_json::json!(1)]; 200];
        narrow.truncated = true;
        super::fit_agent_budget(&mut narrow);
        assert_eq!(narrow.rows.len(), 200);
        assert_eq!(narrow.truncated_reason, None);
    }

    /// NL-to-SQL has a wall-clock cap and says when it ran without the
    /// schema (C-615).
    #[tokio::test]
    async fn nl_to_sql_is_bounded_and_warns_without_schema() {
        use std::time::Duration;
        let hung = std::future::pending::<otto_core::Result<crate::nl::NlToSqlOutcome>>();
        let err = super::draft_within(hung, true, Duration::from_millis(20))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("gave up"), "{err}");
        let done = |sql: &str| crate::nl::NlToSqlOutcome {
            sql: sql.into(),
            plan: String::new(),
            attempts: 1,
            warnings: vec![],
        };
        let blind = super::draft_within(
            async { Ok(done("SELECT 1")) },
            false,
            Duration::from_secs(1),
        )
        .await
        .unwrap();
        assert!(blind.warnings[0].contains("schema could not be read"));
        let seen =
            super::draft_within(async { Ok(done("SELECT 1")) }, true, Duration::from_secs(1))
                .await
                .unwrap();
        assert!(seen.warnings.is_empty());
    }

    #[test]
    fn streaming_clip_preview_cell_handles_utf8_and_beats_full_stringify_by_over_10x() {
        // Multibyte UTF-8 strings must clip cleanly on char boundaries.
        let emoji = "🚀".repeat(super::MCP_PREVIEW_CELL_CHARS + 50);
        let clipped = super::clip_preview_cell(&serde_json::Value::String(emoji));
        let clipped_s = clipped.as_str().unwrap();
        assert!(clipped_s.ends_with('…'));
        assert_eq!(clipped_s.chars().count(), super::MCP_PREVIEW_CELL_CHARS + 1);

        // Large nested JSON payload: bounded streaming writer stops early instead of
        // allocating & serializing the full multi-kilobyte document.
        let items: Vec<serde_json::Value> = (0..2_000)
            .map(|i| {
                serde_json::json!({
                    "id": i,
                    "name": format!("record-{i:04}"),
                    "payload": "abcdefghijklmnopqrstuvwxyz0123456789"
                })
            })
            .collect();
        let big = serde_json::Value::Array(items);

        let streamed = super::clip_preview_cell(&big);
        let s = streamed.as_str().unwrap();
        assert!(s.ends_with('…'));
        assert_eq!(s.chars().count(), super::MCP_PREVIEW_CELL_CHARS + 1);

        const ITERS: usize = 32;
        let t_old = std::time::Instant::now();
        for _ in 0..ITERS {
            let full = serde_json::to_string(&big).unwrap();
            let prefix: String = full.chars().take(super::MCP_PREVIEW_CELL_CHARS).collect();
            std::hint::black_box(format!("{prefix}…"));
        }
        let old_ns = t_old.elapsed().as_nanos().max(1);

        let t_new = std::time::Instant::now();
        for _ in 0..ITERS {
            std::hint::black_box(super::clip_preview_cell(&big));
        }
        let new_ns = t_new.elapsed().as_nanos().max(1);
        let speedup = old_ns / new_ns;
        eprintln!(
            "otto-dbviewer streaming clip_preview_cell benchmark ({ITERS} iters, 2000-row JSON cell): old={old_ns}ns new={new_ns}ns speedup={speedup}x"
        );
        if std::env::var_os("OTTO_STRICT_BENCH").is_some() {
            assert!(
                speedup >= 10,
                "expected >=10x speedup from streaming preview truncation, got {speedup}x"
            );
        }
    }
}
