//! Connections REST router (contract endpoints #25–#30).

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Extension, Json, Router};
use otto_core::api::{
    MoveSectionReq, Problem, ReorderSectionsReq, SectionScopeQuery, SftpDownloadReq,
    SftpDownloadResp, SftpListResp, SftpMkdirReq, SftpReadResp, SftpRemoveReq, SftpRenameReq,
    SftpUploadReq, TestConnectionResp, TestUnsavedConnectionReq, UpsertConnectionReq,
    UpsertSectionReq,
};
use otto_core::auth::{AuthUser, RoleChecker};
use otto_core::domain::{
    Capability, Connection, ConnectionKind, ConnectionSection, Feature, Session, User,
    WorkspaceRole,
};
use otto_core::{Error, Id};
use otto_ssh::{SftpParams, SftpSession};
use otto_state::{capability_for_role, DbPool, GrantsRepo};
use serde::{Deserialize, Serialize};

use crate::conn_import::{
    self, ImportConnectionKind, ImportCreateReq, ImportCreateResult, ImportFailure,
    ImportScanResult, ImportSource, SourceStatus,
};
use crate::service::{key_perms_warning_for, ConnectionsService, DbTester, KafkaImporter, Spawner};

/// Server-side context required by the connections routes.
pub trait ConnectionsCtx: Send + Sync + 'static {
    fn connections(&self) -> &Arc<ConnectionsService>;
    fn roles(&self) -> &Arc<dyn RoleChecker>;
    fn spawner(&self) -> &Arc<dyn Spawner>;
    /// SQLite pool used to read daemon settings (e.g. `connections.owner_private`).
    fn pool(&self) -> DbPool;
    /// Optional hook to route DB-kind test probes through the DB Explorer's
    /// warm-tunnel pool (reuses a cached `ssh -L` forward). Returns `None` in
    /// unit-test contexts or any setup that doesn't have a `DbViewerService`
    /// wired in; the fallback is the CLI subprocess path.
    fn db_tester(&self) -> Option<Arc<dyn DbTester>> {
        None
    }
    /// Optional shared feature-grant cache (`AuthCache::grant_cache`) so
    /// global-connection checks avoid redundant SQLite `user_grants` reads.
    fn grant_cache(&self) -> Option<otto_state::GrantCache> {
        None
    }
    /// Optional hook to create/update Kafka cluster profiles (`kind: "kafka"`)
    /// during connection import. Returns `None` when `otto-brokers` isn't wired.
    fn kafka_importer(&self) -> Option<Arc<dyn KafkaImporter>> {
        None
    }
}

impl ConnectionsCtx for Arc<dyn ConnectionsCtx> {
    fn connections(&self) -> &Arc<ConnectionsService> {
        (**self).connections()
    }
    fn roles(&self) -> &Arc<dyn RoleChecker> {
        (**self).roles()
    }
    fn spawner(&self) -> &Arc<dyn Spawner> {
        (**self).spawner()
    }
    fn pool(&self) -> DbPool {
        (**self).pool()
    }
    fn db_tester(&self) -> Option<Arc<dyn DbTester>> {
        (**self).db_tester()
    }
    fn grant_cache(&self) -> Option<otto_state::GrantCache> {
        (**self).grant_cache()
    }
    fn kafka_importer(&self) -> Option<Arc<dyn KafkaImporter>> {
        (**self).kafka_importer()
    }
}

/// Returns `true` when the `connections.owner_private` setting is explicitly
/// set to `true`. Absent or non-boolean ⇒ `false` (default-off).
pub async fn owner_private_enabled(ctx: &dyn ConnectionsCtx) -> bool {
    otto_state::SettingsRepo::new(ctx.pool())
        .get_cached(
            "connections.owner_private",
            std::time::Duration::from_secs(10),
        )
        .await
        .ok()
        .flatten()
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

/// When `connections.owner_private` is ON, require the caller to be root or
/// the connection's creator, else 403.
pub fn require_conn_owner_or_root(user: &User, conn: &Connection) -> Result<(), Error> {
    if user.is_root || conn.created_by == user.id {
        Ok(())
    } else {
        Err(Error::Forbidden(
            "connection belongs to another user".into(),
        ))
    }
}

/// Local problem-details mapper (orphan rule: cannot impl IntoResponse for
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

/// Body of `POST /connections/{id}/open`. `workspace_id` is only needed for
/// global connections (which have no workspace of their own). `cwd` (SSH only)
/// is the remote directory the shell starts in — the IDE terminal's project.
#[derive(Debug, Default, Deserialize)]
pub struct OpenConnectionReq {
    pub title: Option<String>,
    pub workspace_id: Option<Id>,
    pub cwd: Option<String>,
}

/// The command typed into a freshly opened SSH shell: `cd` into `cwd` first,
/// then the profile's own first command, if any.
fn first_command_in(cwd: Option<&str>, first: Option<String>) -> Option<String> {
    let Some(cwd) = cwd.map(str::trim).filter(|c| !c.is_empty()) else {
        return first;
    };
    let cd = format!("cd {}", shell_words::quote(cwd));
    Some(match first {
        Some(f) => format!("{cd} && {f}"),
        None => cd,
    })
}

/// Body of `PATCH /connections/{id}/pin`.
#[derive(Debug, Deserialize)]
pub struct PinConnectionReq {
    pub pinned: bool,
}

/// REST routes; the server nests this under `/api/v1` and supplies the state.
pub fn api_router(ctx: Arc<dyn ConnectionsCtx>) -> Router {
    Router::new()
        .route(
            "/workspaces/{id}/connections",
            get(list_connections).post(create_connection),
        )
        // --- Import connections from other DB tools ---
        .route(
            "/workspaces/{id}/connections/import/sources",
            get(import_sources),
        )
        .route(
            "/workspaces/{id}/connections/import/scan",
            // A picked file travels in the body (JSON-escaped, so above the cap).
            post(import_scan).layer(axum::extract::DefaultBodyLimit::max(
                2 * conn_import::MAX_IMPORT_FILE_BYTES,
            )),
        )
        .route(
            "/workspaces/{id}/connections/import/create",
            post(import_create),
        )
        .route(
            "/connections/{id}",
            axum::routing::patch(update_connection).delete(delete_connection),
        )
        .route("/connections/{id}/duplicate", post(duplicate_connection))
        .route("/connections/{id}/open", post(open_connection))
        .route("/connections/{id}/opened", post(stamp_opened))
        .route("/connections/checks", get(list_checks))
        .route("/connections/{id}/test", post(test_connection))
        .route("/connections/unsaved/test", post(test_unsaved_connection))
        .route("/connections/{id}/pin", patch(pin_connection))
        // --- SFTP file browser (SSH connections only) ---
        .route(
            "/connections/{id}/sftp/transfers",
            get(crate::transfers::list).post(crate::transfers::start_route),
        )
        .route(
            "/connections/{id}/sftp/transfers/{transfer_id}/cancel",
            post(crate::transfers::cancel),
        )
        .route("/connections/{id}/sftp/list", get(sftp_list))
        .route("/connections/{id}/sftp/read", get(sftp_read))
        .route("/connections/{id}/sftp/download", post(sftp_download))
        .route("/connections/{id}/sftp/upload", post(sftp_upload))
        .route("/connections/{id}/sftp/mkdir", post(sftp_mkdir))
        .route("/connections/{id}/sftp/remove", post(sftp_remove))
        .route("/connections/{id}/sftp/rename", post(sftp_rename))
        .route(
            "/workspaces/{id}/connection-sections",
            get(list_sections).post(create_section),
        )
        .route(
            "/workspaces/{id}/connection-sections/reorder",
            post(reorder_sections),
        )
        .route(
            "/connection-sections/{id}",
            axum::routing::patch(rename_section).delete(delete_section),
        )
        .route("/connection-sections/{id}/move", post(move_section))
        .with_state(ctx)
}

/// `min` in the connection's workspace; for **global** (workspace-less)
/// connections the caller's `Connections` feature grant answers instead.
///
/// Every connection the UI creates is global (`create_connection` passes
/// `workspace_id: None` on purpose — "a global library"), so gating that branch
/// on root alone made the whole library unusable for every other account. The
/// feature axis is the right one for a row with no workspace; see
/// [`otto_state::capability_for_role`] for the mapping.
pub(crate) async fn check_conn_role(
    ctx: &dyn ConnectionsCtx,
    user: &User,
    conn: &Connection,
    min: WorkspaceRole,
) -> Result<(), Error> {
    check_conn_access(ctx, user, conn, min, capability_for_role(min)).await
}

/// Managing the connection **record** (edit / delete) — the "manage all /
/// global" tier of the feature model. A workspace connection stays at workspace
/// `Editor`, but a global one is visible to everyone holding the feature, so
/// rewriting or deleting it takes `Connections:Admin`: an `Edit`-level teammate
/// can *use* the shared library without being able to break it for everyone.
async fn check_conn_manage(
    ctx: &dyn ConnectionsCtx,
    user: &User,
    conn: &Connection,
) -> Result<(), Error> {
    check_conn_access(ctx, user, conn, WorkspaceRole::Editor, Capability::Admin).await
}

/// Shared body of the two gates above: workspace role when the connection has a
/// workspace, feature grant when it doesn't.
async fn check_conn_access(
    ctx: &dyn ConnectionsCtx,
    user: &User,
    conn: &Connection,
    min: WorkspaceRole,
    global_cap: Capability,
) -> Result<(), Error> {
    let enforced = ctx.connections().is_enforced(&conn.id).await?;
    let min = if enforced { WorkspaceRole::Viewer } else { min };
    let global_cap = if enforced {
        Capability::View
    } else {
        global_cap
    };
    ctx.connections()
        .authorize(&conn.id, &user.id, "discover")
        .await?;
    match &conn.workspace_id {
        Some(ws) => ctx.roles().check(user, ws, min).await,
        None => {
            let repo = match ctx.grant_cache() {
                Some(cache) => GrantsRepo::new(ctx.pool()).with_cache(cache),
                None => GrantsRepo::new(ctx.pool()),
            };
            repo.check_global(
                user,
                Feature::Connections,
                global_cap,
                &format!(
                    "global connections need the Connections '{}' grant",
                    global_cap.as_str()
                ),
            )
            .await
        }
    }
}

/// #25 GET /workspaces/{id}/connections — viewer
async fn list_connections(
    State(ctx): State<Arc<dyn ConnectionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
) -> ApiResult<Json<Vec<Connection>>> {
    ctx.roles()
        .check(&user, &ws_id, WorkspaceRole::Viewer)
        .await?;
    Ok(Json(ctx.connections().list_for_user(&ws_id, &user).await?))
}

/// #26 POST /workspaces/{id}/connections — editor
async fn create_connection(
    State(ctx): State<Arc<dyn ConnectionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
    Json(req): Json<UpsertConnectionReq>,
) -> ApiResult<Json<Connection>> {
    ctx.roles()
        .check(&user, &ws_id, WorkspaceRole::Editor)
        .await?;
    // Connections are a global library — created workspace-independent. The
    // path workspace is used only to authorize the caller.
    let conn = ctx.connections().create(None, &user.id, req).await?;
    Ok(Json(conn))
}

// --- Import connections from other DB tools ---------------------------------
//
// The daemon runs locally, so it reads each tool's config from its default
// macOS location, or parses a file the user picked. Editor-gated like the
// create endpoint (the path workspace authorizes; created connections are
// global). A row's secret is only set from a recoverable `saved_password`.

/// Body of `POST …/connections/import/scan`: a tool to read from its default
/// location, or the content of a picked file (format detected).
#[derive(Debug, Deserialize)]
struct ImportScanBody {
    #[serde(default)]
    source: Option<ImportSource>,
    #[serde(default)]
    content: Option<String>,
}

/// GET /workspaces/{id}/connections/import/sources — editor.
/// Probes each tool at its default macOS path cheaply (existence only, no file parsing).
async fn import_sources(
    State(ctx): State<Arc<dyn ConnectionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
) -> ApiResult<Json<Vec<SourceStatus>>> {
    if !user.is_root || user.disabled {
        return Err(ApiErr(Error::Forbidden(
            "root must discover and provision native connection identities".into(),
        )));
    }
    ctx.roles()
        .check(&user, &ws_id, WorkspaceRole::Editor)
        .await?;
    // Each `source_status` touches disk; offload off the async runtime worker.
    let statuses = tokio::task::spawn_blocking(|| {
        ImportSource::ALL
            .iter()
            .map(|s| conn_import::source_status(*s))
            .collect::<Vec<_>>()
    })
    .await
    .map_err(|e| ApiErr(Error::Internal(format!("import scan task failed: {e}"))))?;
    Ok(Json(statuses))
}

/// POST /workspaces/{id}/connections/import/scan — editor.
/// Locates the chosen tool's default config, reads it, and parses it.
async fn import_scan(
    State(ctx): State<Arc<dyn ConnectionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
    Json(body): Json<ImportScanBody>,
) -> ApiResult<Json<ImportScanResult>> {
    if !user.is_root || user.disabled {
        return Err(ApiErr(Error::Forbidden(
            "root must discover and provision native connection identities".into(),
        )));
    }
    ctx.roles()
        .check(&user, &ws_id, WorkspaceRole::Editor)
        .await?;
    if body
        .content
        .as_ref()
        .is_some_and(|c| c.len() > conn_import::MAX_IMPORT_FILE_BYTES)
    {
        return Err(ApiErr(Error::Invalid(
            "the file is larger than 8 MiB".into(),
        )));
    }
    let result = match (body.content, body.source) {
        (Some(content), _) => {
            tokio::task::spawn_blocking(move || conn_import::parse_import_file(&content)).await
        }
        (None, Some(source)) => {
            tokio::task::spawn_blocking(move || conn_import::scan_source(source)).await
        }
        (None, None) => {
            return Err(ApiErr(Error::Invalid(
                "send a source or a file's content".into(),
            )))
        }
    }
    .map_err(|e| ApiErr(Error::Internal(format!("import scan task failed: {e}"))))?;
    Ok(Json(result))
}

/// POST /workspaces/{id}/connections/import/create — editor.
/// Best-effort batch create: each item goes through the normal create path (a
/// recoverable saved password becomes its secret); one failure never aborts the batch.
async fn import_create(
    State(ctx): State<Arc<dyn ConnectionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
    Json(req): Json<ImportCreateReq>,
) -> ApiResult<Json<ImportCreateResult>> {
    if !user.is_root || user.disabled {
        return Err(ApiErr(Error::Forbidden(
            "root must discover and provision native connection identities".into(),
        )));
    }
    ctx.roles()
        .check(&user, &ws_id, WorkspaceRole::Editor)
        .await?;
    let mut created = Vec::new();
    let mut failed = Vec::new();
    let mut updated = Vec::new();
    let mut skipped = Vec::new();
    let mut created_clusters = Vec::new();
    let mut updated_clusters = Vec::new();
    for item in req.connections {
        let name = item.name.clone();
        if item.action == "skip" {
            skipped.push(name);
            continue;
        }
        if !matches!(item.action.as_str(), "create" | "update") {
            failed.push(ImportFailure {
                name,
                error: "action must be create, update or skip".into(),
            });
            continue;
        }
        // Connections are a global library — created workspace-independent
        // (mirrors `create_connection`; the path workspace only authorizes).
        let is_update = item.action == "update";
        if item.kind == ImportConnectionKind::Kafka {
            let result = async {
                let importer = ctx
                    .kafka_importer()
                    .ok_or_else(|| Error::Invalid("Kafka import is not enabled".into()))?;
                if is_update {
                    let id = item
                        .target_id
                        .clone()
                        .ok_or_else(|| Error::Invalid("update requires target_id".into()))?;
                    let kafka_item =
                        conn_import::build_kafka_import_item(item, req.section_id.clone(), true)?;
                    importer.update_kafka_cluster(&id, kafka_item).await
                } else {
                    if item.target_id.is_some() {
                        return Err(Error::Invalid("create must not include target_id".into()));
                    }
                    let kafka_item =
                        conn_import::build_kafka_import_item(item, req.section_id.clone(), false)?;
                    importer.create_kafka_cluster(&user.id, kafka_item).await
                }
            }
            .await;
            match result {
                Ok(cluster) if is_update => updated_clusters.push(cluster),
                Ok(cluster) => created_clusters.push(cluster),
                Err(e) => {
                    if matches!(e, Error::Internal(_)) {
                        tracing::error!(name = %name, error = %e, "kafka connection import internal error");
                    }
                    failed.push(ImportFailure {
                        name,
                        error: e.public_message(),
                    });
                }
            }
            continue;
        }
        let result = async {
            if is_update {
                let id = item
                    .target_id
                    .clone()
                    .ok_or_else(|| Error::Invalid("update requires target_id".into()))?;
                let existing = ctx.connections().get(&id).await?;
                ctx.connections()
                    .authorize(&id, &user.id, "configure")
                    .await?;
                let upsert =
                    conn_import::import_upsert(item, req.section_id.clone(), Some(&existing))?;
                ctx.connections().update(&id, &user.id, upsert).await
            } else {
                if item.target_id.is_some() {
                    return Err(Error::Invalid("create must not include target_id".into()));
                }
                let upsert = conn_import::import_upsert(item, req.section_id.clone(), None)?;
                ctx.connections().create(None, &user.id, upsert).await
            }
        }
        .await;
        match result {
            Ok(conn) if is_update => updated.push(conn),
            Ok(conn) => created.push(conn),
            Err(e) => {
                if matches!(e, Error::Internal(_)) {
                    tracing::error!(name = %name, error = %e, "connection import internal error");
                }
                failed.push(ImportFailure {
                    name,
                    error: e.public_message(),
                });
            }
        }
    }
    Ok(Json(ImportCreateResult {
        created,
        updated,
        skipped,
        failed,
        created_clusters,
        updated_clusters,
    }))
}

/// #27 PATCH /connections/{id} — ws editor (global: `Connections:Admin`)
async fn update_connection(
    State(ctx): State<Arc<dyn ConnectionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<UpsertConnectionReq>,
) -> ApiResult<Json<Connection>> {
    let conn = ctx.connections().get(&id).await?;
    check_conn_manage(&ctx, &user, &conn).await?;
    if owner_private_enabled(&ctx).await && !ctx.connections().is_enforced(&conn.id).await? {
        require_conn_owner_or_root(&user, &conn)?;
    }
    let replacing_secret = req.secret.is_some();
    let updated = ctx.connections().update(&id, &user.id, req).await?;
    if replacing_secret {
        if let Some(tester) = ctx.db_tester() {
            for key in [conn.secret_ref.as_deref(), updated.secret_ref.as_deref()]
                .into_iter()
                .flatten()
            {
                tester.forget_secret(key);
            }
        }
    }
    Ok(Json(updated))
}

async fn duplicate_connection(
    State(ctx): State<Arc<dyn ConnectionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<Connection>> {
    let source = ctx.connections().get(&id).await?;
    check_conn_manage(&ctx, &user, &source).await?;
    Ok(Json(ctx.connections().duplicate(&id, &user.id).await?))
}

/// #28 DELETE /connections/{id} — ws editor (global: `Connections:Admin`)
async fn delete_connection(
    State(ctx): State<Arc<dyn ConnectionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<StatusCode> {
    let conn = ctx.connections().get(&id).await?;
    check_conn_manage(&ctx, &user, &conn).await?;
    if owner_private_enabled(&ctx).await && !ctx.connections().is_enforced(&conn.id).await? {
        require_conn_owner_or_root(&user, &conn)?;
    }
    ctx.connections().delete(&id, &user.id).await?;
    if let (Some(tester), Some(secret_ref)) = (ctx.db_tester(), conn.secret_ref.as_deref()) {
        tester.forget_secret(secret_ref);
    }
    Ok(StatusCode::NO_CONTENT)
}

/// #29 POST /connections/{id}/open — editor → Session
async fn open_connection(
    State(ctx): State<Arc<dyn ConnectionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    body: Option<Json<OpenConnectionReq>>,
) -> ApiResult<Json<Session>> {
    let req = body.map(|Json(b)| b).unwrap_or_default();
    let mut conn = ctx.connections().get(&id).await?;
    if conn.kind == ConnectionKind::Ssh {
        conn.first_command = first_command_in(req.cwd.as_deref(), conn.first_command.take());
    }
    let enforced = ctx.connections().is_enforced(&conn.id).await?;
    if !enforced && owner_private_enabled(&ctx).await {
        require_conn_owner_or_root(&user, &conn)?;
    }
    ctx.connections()
        .authorize_conn(&conn, &user.id, "shell")
        .await?;
    let ws_id = conn
        .workspace_id
        .clone()
        .or(req.workspace_id)
        .ok_or_else(|| {
            Error::Invalid("opening a global connection requires 'workspace_id'".into())
        })?;
    ctx.roles()
        .check(
            &user,
            &ws_id,
            if enforced {
                WorkspaceRole::Viewer
            } else {
                WorkspaceRole::Editor
            },
        )
        .await?;
    let session = ctx
        .connections()
        .open(&conn, &ws_id, &user.id, req.title, ctx.spawner().as_ref())
        .await?;
    Ok(Json(session))
}

/// `POST /connections/{id}/opened` — viewer. Stamps `last_opened_at` for a
/// connection opened without a terminal (the DB Explorer), so Recent is the
/// same in every window and on every device.
async fn stamp_opened(
    State(ctx): State<Arc<dyn ConnectionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<StatusCode> {
    let conn = ctx.connections().get(&id).await?;
    check_conn_role(&ctx, &user, &conn, WorkspaceRole::Viewer).await?;
    ctx.connections().stamp_opened(&id, &user.id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /connections/checks` — the caller's own last test result per
/// connection, from any of their windows or devices.
async fn list_checks(
    State(ctx): State<Arc<dyn ConnectionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> Json<Vec<crate::checks::ConnectionCheck>> {
    Json(ctx.connections().checks.for_user(&user.id))
}

/// The test endpoints' body: [`TestConnectionResp`] plus `detail`, the failed
/// client's full stderr (capped to 8 KB; PEM blocks, the profile's own secret
/// and URI/argv passwords redacted). Absent on success and on the driver-backed
/// DB path, whose `message` already is the driver's whole error.
#[derive(Debug, Serialize)]
pub struct TestConnectionOut {
    #[serde(flatten)]
    pub resp: TestConnectionResp,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// #30 POST /connections/{id}/test — editor
///
/// For DB-kind connections (MySQL, Redis, MongoDB, ClickHouse) the probe is
/// routed through the DB Explorer's driver path when a [`DbTester`] is wired
/// in. The driver path reuses the warm SSH tunnel cache (cached `ssh -L` local
/// forward) rather than spawning a fresh `ssh -J` child per probe, so a second
/// `test` on an already-open connection skips the SSH handshake entirely.
/// SSH and Custom connections always fall back to the CLI subprocess path.
async fn test_connection(
    State(ctx): State<Arc<dyn ConnectionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<TestConnectionOut>> {
    let conn = ctx.connections().get(&id).await?;
    check_conn_role(&ctx, &user, &conn, WorkspaceRole::Editor).await?;
    if owner_private_enabled(&ctx).await && !ctx.connections().is_enforced(&conn.id).await? {
        require_conn_owner_or_root(&user, &conn)?;
    }
    // DB-kind connections test via the sqlx/native driver (which also reuses the
    // warm SSH tunnel cache) — NOT the interactive CLI, which may be absent on the
    // host (e.g. `psql` isn't installed here). SSH and Custom kinds have no driver
    // backing and use the CLI path.
    let is_db_kind = matches!(
        conn.kind,
        ConnectionKind::Mysql
            | ConnectionKind::Redis
            | ConnectionKind::Mongodb
            | ConnectionKind::Clickhouse
            | ConnectionKind::Postgres
    );
    ctx.connections()
        .authorize(&id, &user.id, "configure")
        .await?;
    let revision = ctx.connections().checks.revision(&id);
    let (mut resp, detail) = match ctx.db_tester().filter(|_| is_db_kind) {
        Some(tester) => {
            let mut resp = tester.test_db_connection(&id, &user.id).await?;
            // The driver path reports the driver's error verbatim; add the
            // "what to check" hint for the recognisable classes. A tunnel
            // failure ("ssh tunnel …") already carries otto-ssh's own hint.
            if !resp.ok && resp.hint.is_none() && !resp.message.starts_with("ssh tunnel") {
                resp.hint = crate::failure::classify_failure(&resp.message).map(str::to_string);
            }
            (resp, None)
        }
        None => ctx.connections().test_detailed(&conn, &user.id).await?,
    };
    // Overlay the SSH key-permission warning here — this single spot covers both
    // the driver path (which can't see the key file) and the CLI path uniformly,
    // including DB-over-SSH-tunnel connections (params["ssh"]["identity_file"]).
    // Independent of the probe outcome.
    resp.warn_key_perms = key_perms_warning_for(&conn.params);
    ctx.connections().checks.record(
        &user.id,
        revision,
        crate::checks::ConnectionCheck {
            connection_id: id,
            ok: resp.ok,
            message: resp.message.clone(),
            latency_ms: resp.latency_ms,
            server_version: None,
            checked_at: chrono::Utc::now(),
        },
    );
    Ok(Json(TestConnectionOut { resp, detail }))
}

/// POST /connections/unsaved/test — ws editor + root. Test-before-save for an
/// SSH profile: probes the form's current values (nothing is persisted), with
/// the same diagnosis + fix hint and key-permission warning as a saved test.
async fn test_unsaved_connection(
    State(ctx): State<Arc<dyn ConnectionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<TestUnsavedConnectionReq>,
) -> ApiResult<Json<TestConnectionOut>> {
    ctx.roles()
        .check(&user, &req.workspace_id, WorkspaceRole::Editor)
        .await?;
    let (mut resp, detail) = ctx
        .connections()
        .test_unsaved_detailed(&user.id, req.kind, req.params.clone())
        .await?;
    resp.warn_key_perms = key_perms_warning_for(&req.params);
    Ok(Json(TestConnectionOut { resp, detail }))
}

/// PATCH /connections/{id}/pin — editor (global: root); toggle the pinned flag.
async fn pin_connection(
    State(ctx): State<Arc<dyn ConnectionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<PinConnectionReq>,
) -> ApiResult<Json<Connection>> {
    let conn = ctx.connections().get(&id).await?;
    check_conn_role(&ctx, &user, &conn, WorkspaceRole::Editor).await?;
    Ok(Json(
        ctx.connections()
            .set_pinned(&id, &user.id, req.pinned)
            .await?,
    ))
}

// --- SFTP file browser ------------------------------------------------------
//
// Browse/read/transfer files over a connection's existing SSH auth by driving
// the system `sftp` binary (see `otto_ssh::SftpSession`). Mutations and
// transfers require Connections:Edit (enforced by the central policy guard) and
// the connection's workspace Editor role (enforced here, mirroring sibling
// handlers); browse/read require View / Viewer. Only `kind == ssh` is allowed.

/// Read a string param off a connection's JSON params (empty → None).
fn conn_param<'a>(conn: &'a Connection, key: &str) -> Option<&'a str> {
    conn.params
        .get(key)
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
}

/// Build `SftpParams` from an SSH connection's profile. Errors if the kind is
/// not `ssh` or the host is missing.
fn sftp_params_for(conn: &Connection) -> Result<SftpParams, Error> {
    if conn.kind != ConnectionKind::Ssh {
        return Err(Error::Invalid(
            "SFTP is only available for SSH connections".into(),
        ));
    }
    let host = conn_param(conn, "host").ok_or_else(|| {
        Error::Invalid("connection has no host — SFTP requires an SSH host".into())
    })?;
    // Saved profiles are validated on save, but rows predating that check (or
    // imported ones) are re-checked here: a host / user / jump that starts with
    // `-` must never reach sftp's argv, where it would be read as an option.
    crate::builders::reject_option_like("sftp", "host", host)?;
    if !otto_ssh::valid_ssh_host(host) {
        return Err(Error::Invalid(format!(
            "SSH host '{host}' is not a valid hostname or IP"
        )));
    }
    let user = conn_param(conn, "user");
    if let Some(u) = user {
        crate::builders::reject_option_like("sftp", "user", u)?;
        if !otto_ssh::valid_ssh_user(u) {
            return Err(Error::Invalid(format!(
                "SSH user '{u}' is not a valid username"
            )));
        }
    }
    let jump = conn_param(conn, "jump").or_else(|| conn_param(conn, "proxy_jump"));
    if let Some(j) = jump {
        crate::builders::reject_option_like("sftp", "jump", j)?;
        if !otto_ssh::valid_proxy_jump(j) {
            return Err(Error::Invalid(format!("SSH proxy_jump '{j}' is invalid")));
        }
    }
    let identity_file = conn_param(conn, "identity_file");
    if let Some(id_file) = identity_file {
        crate::builders::reject_option_like("sftp", "identity_file", id_file)?;
    }
    // Omission lets the system SSH configuration choose the port.
    let port = match conn.params.get("port") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(s)) if s.is_empty() => None,
        Some(v) => {
            let number = v
                .as_u64()
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()));
            Some(
                number
                    .and_then(|v| u16::try_from(v).ok())
                    .filter(|v| *v > 0)
                    .ok_or_else(|| {
                        Error::Invalid("connection port is not a valid port number".into())
                    })?,
            )
        }
    };
    Ok(SftpParams {
        host: host.to_string(),
        port,
        user: user.map(str::to_string),
        identity_file: identity_file.map(str::to_string),
        jump: jump.map(str::to_string),
    })
}

/// Resolve an SSH connection profile, enforce workspace/global RBAC, owner-private
/// mode, and operation policy, and return validated [`SftpParams`].
pub async fn resolve_ssh_params_for(
    ctx: &dyn ConnectionsCtx,
    user: &User,
    id: &Id,
    min: WorkspaceRole,
    operation: &str,
) -> Result<(Connection, SftpParams), Error> {
    let conn = ctx.connections().get(id).await?;
    check_conn_role(ctx, user, &conn, min).await?;
    if owner_private_enabled(ctx).await && !ctx.connections().is_enforced(&conn.id).await? {
        require_conn_owner_or_root(user, &conn)?;
    }
    ctx.connections().authorize(id, &user.id, operation).await?;
    let params = sftp_params_for(&conn)?;
    Ok((conn, params))
}

/// Resolve the connection, enforce the workspace role, ensure it's SSH, and
/// build a live `SftpSession`. Shared by every SFTP handler.
pub(crate) async fn open_sftp(
    ctx: &dyn ConnectionsCtx,
    user: &User,
    id: &Id,
    min: WorkspaceRole,
    operation: &str,
) -> Result<Arc<SftpSession>, ApiErr> {
    Ok(open_sftp_with_connection(ctx, user, id, min, operation)
        .await?
        .1)
}

pub(crate) async fn open_sftp_with_connection(
    ctx: &dyn ConnectionsCtx,
    user: &User,
    id: &Id,
    min: WorkspaceRole,
    operation: &str,
) -> Result<(Connection, Arc<SftpSession>), ApiErr> {
    let (conn, params) = resolve_ssh_params_for(ctx, user, id, min, operation).await?;
    let session = ctx
        .connections()
        .sftp_pool
        .acquire(&user.id, id, params)
        .await?;
    Ok((conn, session))
}

/// A user-supplied local path with `~` / `~/…` expanded and `~user/…`
/// refused (the shared [`otto_core::paths::expand_home_strict`]); the old
/// any-`~` strip turned `~bob/x` into `$HOMEbob/x`.
pub(crate) fn expand_home(path: &str) -> Result<std::path::PathBuf, ApiErr> {
    otto_core::paths::expand_home_strict(path).map_err(|e| ApiErr(Error::Invalid(e)))
}

/// Query params for `GET …/sftp/list` and `…/sftp/read`.
#[derive(Debug, Default, Deserialize)]
pub struct SftpPathQuery {
    #[serde(default)]
    pub path: Option<String>,
}

/// GET /connections/{id}/sftp/list?path= — Connections:View. Empty path → pwd + ls in 1 spawn.
async fn sftp_list(
    State(ctx): State<Arc<dyn ConnectionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<SftpPathQuery>,
) -> ApiResult<Json<SftpListResp>> {
    // `open_sftp` already enforces workspace/global RBAC and `sftp_read`.
    let sftp = open_sftp(&ctx, &user, &id, WorkspaceRole::Viewer, "sftp_read").await?;
    // Capped daemon-side (SC-04): a 100k-entry directory ships 20k + a flag.
    let (path, entries, truncated) = match q.path.as_deref().filter(|p| !p.is_empty()) {
        Some(p) => {
            let (entries, truncated) = sftp
                .list_capped(p, otto_ssh::sftp::MAX_LIST_ENTRIES)
                .await
                .map_err(ApiErr)?;
            (p.to_string(), entries, truncated)
        }
        None => sftp
            .pwd_and_list_capped(otto_ssh::sftp::MAX_LIST_ENTRIES)
            .await
            .map_err(ApiErr)?,
    };
    Ok(Json(SftpListResp {
        path,
        entries: entries
            .into_iter()
            .map(|e| otto_core::api::SftpEntry {
                name: e.name,
                kind: e.kind,
                size: e.size,
                mtime: e.mtime,
                modified: e.modified,
                perms: e.perms,
                symlink_target: e.symlink_target,
            })
            .collect(),
        truncated,
    }))
}

/// SFTP download/upload name a path ON THE DAEMON HOST: writing one plants a
/// file anywhere the Mac owner can (`~/Library/LaunchAgents`, `~/.zshenv`),
/// reading one ships any host file (`~/.ssh/id_ed25519`) to the remote. That
/// is the host owner's power, so it is root-only for EVERY connection, Legacy
/// included (S6-302) — workspace Editors transfer through the browser.
pub(crate) async fn require_root_for_host_path(
    ctx: &dyn ConnectionsCtx,
    user: &otto_core::domain::User,
) -> ApiResult<()> {
    let current = otto_state::UsersRepo::new(ctx.pool()).get(&user.id).await?;
    if !current.is_root || current.disabled {
        return Err(ApiErr(Error::Forbidden(HOST_PATH_ROOT_ONLY.into())));
    }
    Ok(())
}

/// The refusal text for a non-root daemon-host path (shown as-is in the UI).
pub const HOST_PATH_ROOT_ONLY: &str =
    "Only the root user can read or write files on the Otto host computer; \
     transfer through your browser instead";

/// POST /connections/{id}/sftp/download — Connections:Edit.
async fn sftp_download(
    State(ctx): State<Arc<dyn ConnectionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<SftpDownloadReq>,
) -> ApiResult<Json<SftpDownloadResp>> {
    require_root_for_host_path(&ctx, &user).await?;
    let sftp = open_sftp(&ctx, &user, &id, WorkspaceRole::Editor, "sftp_read").await?;
    let local = expand_home(&req.local_path)?;
    // If the destination is an existing directory, sftp `get` lands the file
    // under it using the remote basename; otherwise treat it as a full file
    // path and ensure its parent dir exists. Run filesystem syscalls off the
    // Tokio worker thread.
    let remote_path = req.remote_path.clone();
    let dest = tokio::task::spawn_blocking(move || -> Result<std::path::PathBuf, Error> {
        let local_path = std::path::Path::new(&local);
        if local_path.is_dir() {
            let base = std::path::Path::new(&remote_path)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "download".to_string());
            Ok(local_path.join(base))
        } else {
            if let Some(parent) = local_path.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| Error::Invalid(format!("create local dir: {e}")))?;
                }
            }
            Ok(local_path.to_path_buf())
        }
    })
    .await
    .map_err(|e| ApiErr(Error::Internal(format!("prepare download path: {e}"))))?
    .map_err(ApiErr)?;
    let dest_str = dest.to_string_lossy().into_owned();
    sftp.download(&req.remote_path, &dest_str)
        .await
        .map_err(ApiErr)?;
    let bytes = tokio::fs::metadata(&dest)
        .await
        .map(|m| m.len())
        .unwrap_or(0);
    Ok(Json(SftpDownloadResp {
        local_path: dest_str,
        bytes,
    }))
}

/// POST /connections/{id}/sftp/upload — Connections:Edit.
async fn sftp_upload(
    State(ctx): State<Arc<dyn ConnectionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<crate::transfers::SftpTransferQuery>,
    Json(req): Json<SftpUploadReq>,
) -> ApiResult<StatusCode> {
    require_root_for_host_path(&ctx, &user).await?;
    let sftp = open_sftp(&ctx, &user, &id, WorkspaceRole::Editor, "sftp_write").await?;
    let local = expand_home(&req.local_path)?;
    if !q.overwrite && sftp.exists(&req.remote_path).await.map_err(ApiErr)? {
        return Err(ApiErr(Error::Conflict(
            "upload destination already exists; confirm overwrite to replace it".into(),
        )));
    }
    if q.overwrite {
        sftp.upload(&local.to_string_lossy(), &req.remote_path)
            .await
            .map_err(ApiErr)?;
    } else {
        let stage = crate::transfers::staging_path(&req.remote_path, &otto_core::new_id());
        let result = async {
            sftp.upload(&local.to_string_lossy(), &stage).await?;
            sftp.publish_no_replace(&stage, &req.remote_path).await
        }
        .await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), sftp.remove(&stage)).await;
        result.map_err(ApiErr)?;
    }
    Ok(StatusCode::OK)
}

/// POST /connections/{id}/sftp/mkdir — Connections:Edit.
async fn sftp_mkdir(
    State(ctx): State<Arc<dyn ConnectionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<SftpMkdirReq>,
) -> ApiResult<StatusCode> {
    let sftp = open_sftp(&ctx, &user, &id, WorkspaceRole::Editor, "sftp_write").await?;
    sftp.mkdir(&req.path).await.map_err(ApiErr)?;
    Ok(StatusCode::OK)
}

/// POST /connections/{id}/sftp/remove — Connections:Edit. `dir` → rmdir else rm.
async fn sftp_remove(
    State(ctx): State<Arc<dyn ConnectionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<SftpRemoveReq>,
) -> ApiResult<StatusCode> {
    let sftp = open_sftp(&ctx, &user, &id, WorkspaceRole::Editor, "sftp_write").await?;
    if req.dir {
        sftp.rmdir(&req.path).await.map_err(ApiErr)?;
    } else {
        sftp.remove(&req.path).await.map_err(ApiErr)?;
    }
    Ok(StatusCode::OK)
}

/// POST /connections/{id}/sftp/rename — Connections:Edit.
async fn sftp_rename(
    State(ctx): State<Arc<dyn ConnectionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<SftpRenameReq>,
) -> ApiResult<StatusCode> {
    let sftp = open_sftp(&ctx, &user, &id, WorkspaceRole::Editor, "sftp_write").await?;
    sftp.rename(&req.from, &req.to).await.map_err(ApiErr)?;
    Ok(StatusCode::OK)
}

/// Max bytes returned by the SFTP text viewer (1 MiB).
const SFTP_READ_CAP: u64 = 1024 * 1024;

/// Create an owner-only (`0o700` on Unix) RAII temp directory for SFTP reads.
///
/// `tempfile >= 3.27` uses `0o777 & !umask` (`0o755` on typical Linux runners)
/// unless permissions are explicitly set on the builder.
fn create_sftp_read_tempdir() -> std::io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix("otto-sftp-read-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    builder.tempdir()
}

/// GET /connections/{id}/sftp/read?path= — Connections:View. Downloads (at
/// most a cap-sized prefix) to a temp file, reads up to the cap, returns text +
/// a truncated flag.
async fn sftp_read(
    State(ctx): State<Arc<dyn ConnectionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<SftpPathQuery>,
) -> ApiResult<Json<SftpReadResp>> {
    let sftp = open_sftp(&ctx, &user, &id, WorkspaceRole::Viewer, "sftp_read").await?;
    let remote = q
        .path
        .as_deref()
        .filter(|p| !p.is_empty())
        .ok_or_else(|| ApiErr(Error::Invalid("'path' is required".into())))?;

    // Download to a private (0700) RAII temp directory so request cancellation
    // or timeout always cleans up the downloaded file on Drop.
    let tmp_dir = tokio::task::spawn_blocking(create_sftp_read_tempdir)
        .await
        .map_err(|e| ApiErr(Error::Internal(format!("create temp dir: {e}"))))?
        .map_err(|e| ApiErr(Error::Internal(format!("create temp dir: {e}"))))?;
    let tmp_file = tmp_dir.path().join("file");
    let tmp_str = tmp_file.to_string_lossy().into_owned();

    let result = fetch_preview(&sftp, remote, &tmp_str, SFTP_READ_CAP).await;
    let resp = match result {
        Err(e) => Err(ApiErr(e)),
        Ok(stopped) => {
            let path = tmp_file.clone();
            tokio::task::spawn_blocking(move || read_capped(&path))
                .await
                .map_err(|e| ApiErr(Error::Internal(format!("read file: {e}"))))
                .and_then(|r| r.map_err(|e| ApiErr(Error::Invalid(format!("read file: {e}")))))
                .map(|(text, over)| (text, over || stopped))
        }
    };
    let _ = tokio::task::spawn_blocking(move || drop(tmp_dir)).await;
    let (text, truncated) = resp?;
    ctx.connections()
        .authorize(&id, &user.id, "sftp_read")
        .await?;
    Ok(Json(SftpReadResp {
        binary: text.is_none(),
        text: text.unwrap_or_default(),
        truncated,
    }))
}

/// Pull what the viewer needs into `local`: a quick size probe (≤500 ms) picks
/// a plain `get` for a file known to fit under `cap`; anything larger — or of
/// unknown size (probe timed out / unsupported listing) — takes the prefix
/// download, which cancels the `get` once `cap` bytes are on disk instead of
/// pulling a multi-GB log for a 1 MiB preview. `true` = stopped at the cap.
async fn fetch_preview(
    sftp: &SftpSession,
    remote: &str,
    local: &str,
    cap: u64,
) -> otto_core::Result<bool> {
    match sftp.file_size(remote).await {
        Ok(size) if size <= cap => sftp.download(remote, local).await.map(|_| false),
        _ => sftp.download_prefix(remote, local, cap).await,
    }
}

/// Read up to `SFTP_READ_CAP` bytes from a local file, returning the UTF-8
/// (lossy) text and whether it was truncated by the cap.
/// The capped prefix as text, or `None` when it isn't UTF-8 (a binary file;
/// lossy text would show mojibake). A character the cap cut in half is
/// dropped, not counted as binary.
fn read_capped(path: &std::path::Path) -> std::io::Result<(Option<String>, bool)> {
    use std::io::Read;
    let size = std::fs::metadata(path)?.len();
    let truncated = size > SFTP_READ_CAP;
    let mut buf = Vec::with_capacity((size.min(SFTP_READ_CAP)) as usize);
    std::fs::File::open(path)?
        .take(SFTP_READ_CAP)
        .read_to_end(&mut buf)?;
    let text = match String::from_utf8(buf) {
        Ok(text) => Some(text),
        Err(e) if truncated && e.utf8_error().error_len().is_none() => {
            let valid = e.utf8_error().valid_up_to();
            let mut bytes = e.into_bytes();
            bytes.truncate(valid);
            String::from_utf8(bytes).ok()
        }
        Err(_) => None,
    };
    Ok((text, truncated))
}

// --- Connection sections ----------------------------------------------------

/// Sections live in one of two independent trees. Absent/unknown → the default
/// Connections-page tree; the Database Explorer passes "db".
fn norm_scope(scope: Option<&str>) -> ApiResult<&'static str> {
    match scope.map(str::trim) {
        None | Some("") | Some("connections") => Ok("connections"),
        Some("db") => Ok("db"),
        Some(_) => Err(ApiErr(Error::Invalid("unknown section scope".into()))),
    }
}

/// GET /workspaces/{id}/connection-sections — viewer.
/// Returns the single global section tree (the `scope` query param is accepted
/// for backward compatibility but ignored — both pages share one tree). The
/// path workspace is used only to authorize the caller.
async fn list_sections(
    State(ctx): State<Arc<dyn ConnectionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
    Query(_q): Query<SectionScopeQuery>,
) -> ApiResult<Json<Vec<ConnectionSection>>> {
    ctx.roles()
        .check(&user, &ws_id, WorkspaceRole::Viewer)
        .await?;
    let sections = ctx.connections().list_sections().await?;
    if user.is_root {
        return Ok(Json(sections));
    }
    let connections = ctx.connections().list_for_user(&ws_id, &user).await?;
    let mut visible: std::collections::HashSet<Id> = connections
        .into_iter()
        .filter_map(|c| c.section_id)
        .collect();
    for section in &sections {
        if section.created_by == user.id {
            visible.insert(section.id.clone());
        }
    }
    let parent_of: std::collections::HashMap<&Id, &Id> = sections
        .iter()
        .filter_map(|s| s.parent_id.as_ref().map(|p| (&s.id, p)))
        .collect();
    let seeds: Vec<Id> = visible.iter().cloned().collect();
    for start in seeds {
        let mut cur = &start;
        while let Some(&parent) = parent_of.get(cur) {
            if !visible.insert(parent.clone()) {
                break;
            }
            cur = parent;
        }
    }
    Ok(Json(
        sections
            .into_iter()
            .filter(|s| visible.contains(&s.id))
            .collect(),
    ))
}

/// POST /workspaces/{id}/connection-sections — editor
async fn create_section(
    State(ctx): State<Arc<dyn ConnectionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
    Json(req): Json<UpsertSectionReq>,
) -> ApiResult<Json<ConnectionSection>> {
    ctx.roles()
        .check(&user, &ws_id, WorkspaceRole::Editor)
        .await?;
    let name = req.name.trim();
    if name.is_empty() {
        return Err(ApiErr(Error::Invalid("section name required".into())));
    }
    let scope = norm_scope(req.scope.as_deref())?;
    Ok(Json(
        ctx.connections()
            .create_section(&ws_id, &user.id, req.parent_id.as_deref(), name, scope)
            .await?,
    ))
}

/// PATCH /connection-sections/{id} — editor in the section's workspace
async fn rename_section(
    State(ctx): State<Arc<dyn ConnectionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<UpsertSectionReq>,
) -> ApiResult<Json<ConnectionSection>> {
    let sec = ctx.connections().get_section(&id).await?;
    ctx.roles()
        .check(&user, &sec.workspace_id, WorkspaceRole::Editor)
        .await?;
    let name = req.name.trim();
    if name.is_empty() {
        return Err(ApiErr(Error::Invalid("section name required".into())));
    }
    Ok(Json(ctx.connections().rename_section(&id, name).await?))
}

/// DELETE /connection-sections/{id} — editor; connections fall back to ungrouped
async fn delete_section(
    State(ctx): State<Arc<dyn ConnectionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<StatusCode> {
    let sec = ctx.connections().get_section(&id).await?;
    ctx.roles()
        .check(&user, &sec.workspace_id, WorkspaceRole::Editor)
        .await?;
    ctx.connections().delete_section(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// POST /workspaces/{id}/connection-sections/reorder — editor
async fn reorder_sections(
    State(ctx): State<Arc<dyn ConnectionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
    Json(req): Json<ReorderSectionsReq>,
) -> ApiResult<StatusCode> {
    ctx.roles()
        .check(&user, &ws_id, WorkspaceRole::Editor)
        .await?;
    ctx.connections().reorder_sections(&ws_id, &req.ids).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// POST /connection-sections/{id}/move — editor; reparent (None = top-level)
async fn move_section(
    State(ctx): State<Arc<dyn ConnectionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<MoveSectionReq>,
) -> ApiResult<Json<ConnectionSection>> {
    let sec = ctx.connections().get_section(&id).await?;
    ctx.roles()
        .check(&user, &sec.workspace_id, WorkspaceRole::Editor)
        .await?;
    Ok(Json(
        ctx.connections()
            .reparent_section(&id, req.parent_id.as_deref())
            .await?,
    ))
}

#[cfg(test)]
#[allow(clippy::disallowed_methods)] // tests: plain sync fs / secret store is fine
mod tests {
    use super::*;

    #[test]
    fn ide_terminal_cwd_is_cd_before_the_profile_first_command() {
        assert_eq!(
            first_command_in(None, Some("ls".into())).as_deref(),
            Some("ls")
        );
        assert_eq!(first_command_in(Some("  "), None), None);
        assert_eq!(
            first_command_in(Some("/home/dev/my proj"), None).as_deref(),
            Some("cd '/home/dev/my proj'")
        );
        assert_eq!(
            first_command_in(Some("/srv/app"), Some("tmux a".into())).as_deref(),
            Some("cd /srv/app && tmux a")
        );
    }

    fn ssh_conn(params: serde_json::Value) -> Connection {
        Connection {
            id: "c1".into(),
            workspace_id: None,
            name: "box".into(),
            kind: ConnectionKind::Ssh,
            params,
            secret_ref: None,
            first_command: None,
            section_id: None,
            environment: Default::default(),
            read_only: false,
            created_by: "u1".into(),
            created_at: chrono::Utc::now(),
            last_opened_at: None,
            pinned: false,
        }
    }

    #[test]
    fn read_capped_reports_binary_and_keeps_a_cut_character_out() {
        let dir = std::env::temp_dir().join(format!("otto-read-capped-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("f");
        std::fs::write(&path, b"ok \xE2\x9C\x93").unwrap();
        assert_eq!(
            read_capped(&path).unwrap(),
            (Some("ok \u{2713}".into()), false)
        );
        std::fs::write(&path, [0x89, b'P', b'N', b'G', 0, 0xFF]).unwrap();
        assert_eq!(read_capped(&path).unwrap(), (None, false));
        // The cap lands inside a 3-byte character: the prefix is still text.
        let mut big = vec![b'a'; SFTP_READ_CAP as usize - 1];
        big.extend_from_slice("\u{2713}".as_bytes());
        std::fs::write(&path, &big).unwrap();
        let (text, truncated) = read_capped(&path).unwrap();
        assert!(truncated);
        assert_eq!(text.unwrap().len() as u64, SFTP_READ_CAP - 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A legacy/imported row whose host, user or jump starts with `-` never
    /// reaches sftp's argv (it would be parsed as an option there).
    #[test]
    fn sftp_params_refuse_option_like_values() {
        for params in [
            serde_json::json!({"host":"-oProxyCommand=touch /tmp/x"}),
            serde_json::json!({"host":"h","user":"-oProxyCommand=x"}),
            serde_json::json!({"host":"h","jump":"-oProxyCommand=x"}),
            serde_json::json!({"host":"h\nx"}),
        ] {
            assert!(
                matches!(
                    sftp_params_for(&ssh_conn(params.clone())),
                    Err(Error::Invalid(_))
                ),
                "{params}"
            );
        }
        let ok = sftp_params_for(&ssh_conn(
            serde_json::json!({"host":"h.example.com","user":"deploy","jump":"bastion","port":"2222"}),
        ))
        .unwrap();
        assert_eq!(ok.port, Some(2222));
        assert_eq!(ok.jump.as_deref(), Some("bastion"));
    }

    /// A fixture `sftp`: `@ls -ln` answers with `size`, `get` writes `body_kb`
    /// KiB (`None` = streams forever). Batch commands are logged per call.
    #[cfg(unix)]
    fn preview_fixture(
        dir: &std::path::Path,
        size: Option<u64>,
        body_kb: Option<u32>,
    ) -> SftpSession {
        use std::os::unix::fs::PermissionsExt;
        let program = dir.join("fixture-sftp");
        let ls = match size {
            Some(n) => {
                format!("print('-rw-r--r-- 1 1 1 {n} Sep 13 10:00 '+shlex.split(line[1:])[2])")
            }
            None => "sys.exit(1)".into(),
        };
        let body = match body_kb {
            Some(kb) => format!("f.write(b'a'*1024*{kb})"),
            None => {
                "\n    ".to_string()
                    + "while True:\n        f.write(b'a'*8192); f.flush(); time.sleep(0.002)"
            }
        };
        let log = dir.join("log");
        std::fs::write(
            &program,
            format!(
                "#!/usr/bin/env python3\nimport sys,shlex,time\nline=sys.stdin.read().strip()\n\
                 open({log:?},'a').write(line.split()[0]+'\\n')\n\
                 if line.startswith('@ls'):\n    {ls}\nelse:\n    f=open(shlex.split(line)[2],'wb')\n    {body}\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        SftpSession::with_program(
            SftpParams {
                host: "fixture.invalid".into(),
                port: None,
                user: None,
                identity_file: None,
                jump: None,
            },
            program,
        )
        .unwrap()
    }

    /// The preview never pulls a whole oversized file: a probe-confirmed small
    /// file takes the plain `get`; a large or unknown-size one stops at the cap
    /// and is flagged truncated.
    #[cfg(unix)]
    #[tokio::test]
    async fn sftp_preview_probes_then_stops_large_downloads_at_the_cap() {
        let cap = 64 * 1024;
        for (size, body_kb, want_truncated) in [
            (Some(4u64 * 1024), Some(4u32), false), // small: plain get
            (Some(10 * 1024 * 1024 * 1024), None, true), // 10 GiB: prefix only
            (None, None, true),                     // probe failed: prefix only
            (None, Some(4), false),                 // unknown but small
        ] {
            let dir = std::env::temp_dir().join(format!(
                "otto-sftp-preview-test-{}-{}",
                std::process::id(),
                chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            let sftp = preview_fixture(&dir, size, body_kb);
            let local = dir.join("file");
            let started = std::time::Instant::now();
            let stopped = tokio::time::timeout(
                std::time::Duration::from_secs(20),
                fetch_preview(&sftp, "/var/log/app.log", local.to_str().unwrap(), cap),
            )
            .await
            .expect("preview finishes without the whole file")
            .unwrap();
            // Bytes the `get` actually wrote: bounded by the cap plus at most
            // one poll interval of slack, never the file's real size.
            let written = std::fs::metadata(&local).unwrap().len();
            assert!(
                written < cap + 8 * 1024 * 1024,
                "{size:?} {body_kb:?}: get wrote {written} bytes for a {cap}-byte cap"
            );
            if want_truncated {
                // And the transfer is really over (the child was killed), not
                // still streaming behind the returned preview. A `write` the
                // fixture was already inside when SIGKILL landed still
                // completes — under load after `written` was read (8 KiB
                // flaked in) — so compare two reads taken once it settled.
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                let settled = std::fs::metadata(&local).unwrap().len();
                assert!(
                    settled <= written + 8192,
                    "the oversized get kept writing after the cap"
                );
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                let later = std::fs::metadata(&local).unwrap().len();
                assert_eq!(
                    later, settled,
                    "the oversized get kept writing after the cap"
                );
            }
            let (text, over) = read_capped(&local).unwrap();
            assert_eq!(stopped || over, want_truncated, "{size:?} {body_kb:?}");
            assert!(text.unwrap().len() as u64 <= SFTP_READ_CAP);
            assert!(started.elapsed() < std::time::Duration::from_secs(20));
            let log = std::fs::read_to_string(dir.join("log")).unwrap();
            // Probe first (its log line may be lost if the 500 ms bound fires
            // under a loaded test run — the fallback is the prefix path), then
            // exactly one get.
            assert!(
                log.ends_with("get\n") && log.matches("get").count() == 1,
                "{log}"
            );
            assert!(!log.contains("get\n@ls"), "{log}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn sftp_read_tempdir_is_0700_and_cleaned_up_on_drop() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = create_sftp_read_tempdir().unwrap();
        let path = tmp.path().to_path_buf();
        let file = path.join("file");
        tokio::fs::write(&file, b"secret remote file")
            .await
            .unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700, "temp dir must be owner-only 0700");
        drop(tmp);
        assert!(
            !path.exists() && !file.exists(),
            "Drop must remove temp dir and file"
        );
    }
}
