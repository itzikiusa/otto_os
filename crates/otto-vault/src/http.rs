//! Vault v3 REST router. Paths are relative to the `/api/v1` mount point.
//! Reads require workspace `Viewer` (including the read-shaped POSTs `search`
//! and `okf/validate`, which policy.rs also gates View); mutations require
//! `Editor`.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use serde::{Deserialize, Serialize};

use otto_core::api::Problem;
use otto_core::auth::{AuthUser, RoleChecker};
use otto_core::domain::{User, WorkspaceRole};
use otto_core::{Error, Id};

use crate::engine::VaultEngine;
use crate::scan::MAX_FTS_BYTES;
use crate::types::*;

/// A JSON string byte may expand to six encoded bytes (`\u00XX`). Allow that
/// worst case for decoded content through the 4 MiB engine cap, plus bounded
/// path/hash framing. Keep the larger transport limit local to this route; the
/// engine remains the authoritative decoded-content limit.
const TEXT_FILE_JSON_BODY_LIMIT: usize = MAX_FTS_BYTES as usize * 6 + 64 * 1024;

/// Host-application context required by the vault router.
pub trait VaultCtx: Send + Sync + 'static {
    fn vault(&self) -> &Arc<VaultEngine>;
    fn roles(&self) -> &Arc<dyn RoleChecker>;
}

struct ApiErr(Error);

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

async fn require(
    c: &dyn VaultCtx,
    user: &User,
    ws: &Id,
    min: WorkspaceRole,
) -> std::result::Result<(), ApiErr> {
    c.roles().check(user, ws, min).await.map_err(ApiErr)
}

#[derive(Deserialize)]
struct WsPath {
    ws: Id,
}

#[derive(Deserialize)]
struct WsVaultPath {
    ws: Id,
    id: i64,
}

#[derive(Deserialize)]
struct CreateVaultReq {
    name: String,
    #[serde(default)]
    root_path: Option<String>,
    #[serde(default)]
    okf: bool,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct PatchVaultReq {
    name: Option<String>,
    okf: Option<bool>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct PathQ {
    path: String,
}

#[derive(Deserialize)]
struct WriteNoteReq {
    path: String,
    content: String,
    #[serde(default)]
    if_hash: Option<String>,
    /// Editor autosave: its history revision may coalesce (F1).
    #[serde(default)]
    autosave: bool,
}

#[derive(Deserialize)]
struct RenameReq {
    from: String,
    to: String,
}

#[derive(Deserialize)]
struct FolderReq {
    path: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct SwitcherQ {
    q: String,
}

#[derive(Serialize)]
struct IndexesResp {
    written: usize,
}

async fn list_vaults(
    State(c): State<Arc<dyn VaultCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsPath { ws }): Path<WsPath>,
) -> ApiResult<Json<Vec<VaultRec>>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Viewer).await?;
    Ok(Json(c.vault().list(&ws).await?))
}

async fn create_vault(
    State(c): State<Arc<dyn VaultCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsPath { ws }): Path<WsPath>,
    Json(req): Json<CreateVaultReq>,
) -> ApiResult<Json<VaultRec>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Editor).await?;
    Ok(Json(
        c.vault()
            .register_as(
                &ws,
                &req.name,
                req.root_path,
                req.okf,
                otto_core::auth::root_authority(&user),
            )
            .await?,
    ))
}

async fn patch_vault(
    State(c): State<Arc<dyn VaultCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsVaultPath { ws, id }): Path<WsVaultPath>,
    Json(req): Json<PatchVaultReq>,
) -> ApiResult<Json<VaultRec>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Editor).await?;
    Ok(Json(
        c.vault()
            .patch(&ws, id, req.name.as_deref(), req.okf)
            .await?,
    ))
}

async fn delete_vault(
    State(c): State<Arc<dyn VaultCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsVaultPath { ws, id }): Path<WsVaultPath>,
) -> ApiResult<StatusCode> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Editor).await?;
    c.vault().unregister(&ws, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn rescan(
    State(c): State<Arc<dyn VaultCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsVaultPath { ws, id }): Path<WsVaultPath>,
) -> ApiResult<Json<VaultStatus>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Editor).await?;
    c.vault().get_scoped(&ws, id).await?;
    c.vault().scan(id).await?;
    Ok(Json(c.vault().status(&ws, id).await?))
}

async fn status(
    State(c): State<Arc<dyn VaultCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsVaultPath { ws, id }): Path<WsVaultPath>,
) -> ApiResult<Json<VaultStatus>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Viewer).await?;
    Ok(Json(c.vault().status(&ws, id).await?))
}

async fn dir(
    State(c): State<Arc<dyn VaultCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsVaultPath { ws, id }): Path<WsVaultPath>,
    Query(q): Query<PathQ>,
) -> ApiResult<Json<DirListing>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Viewer).await?;
    Ok(Json(c.vault().dir(&ws, id, &q.path).await?))
}

async fn note(
    State(c): State<Arc<dyn VaultCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsVaultPath { ws, id }): Path<WsVaultPath>,
    Query(q): Query<PathQ>,
) -> ApiResult<Json<NoteFull>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Viewer).await?;
    Ok(Json(c.vault().note(&ws, id, &q.path).await?))
}

async fn write_note(
    State(c): State<Arc<dyn VaultCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsVaultPath { ws, id }): Path<WsVaultPath>,
    Json(req): Json<WriteNoteReq>,
) -> ApiResult<Json<NoteMeta>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Editor).await?;
    Ok(Json(
        c.vault()
            .write_note_opts(
                &ws,
                id,
                &req.path,
                &req.content,
                req.if_hash.as_deref(),
                req.autosave,
            )
            .await?,
    ))
}

async fn write_text_file(
    State(c): State<Arc<dyn VaultCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsVaultPath { ws, id }): Path<WsVaultPath>,
    Json(req): Json<WriteTextFileReq>,
) -> ApiResult<Json<VaultTextFile>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Editor).await?;
    Ok(Json(
        c.vault()
            .write_text_file(&ws, id, &req.path, &req.content, req.if_hash.as_deref())
            .await?,
    ))
}

async fn delete_note(
    State(c): State<Arc<dyn VaultCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsVaultPath { ws, id }): Path<WsVaultPath>,
    Query(q): Query<PathQ>,
) -> ApiResult<StatusCode> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Editor).await?;
    c.vault().delete_note(&ws, id, &q.path).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn rename(
    State(c): State<Arc<dyn VaultCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsVaultPath { ws, id }): Path<WsVaultPath>,
    Json(req): Json<RenameReq>,
) -> ApiResult<Json<RenameResult>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Editor).await?;
    Ok(Json(c.vault().rename(&ws, id, &req.from, &req.to).await?))
}

async fn folder(
    State(c): State<Arc<dyn VaultCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsVaultPath { ws, id }): Path<WsVaultPath>,
    Json(req): Json<FolderReq>,
) -> ApiResult<StatusCode> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Editor).await?;
    c.vault().create_folder(&ws, id, &req.path).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(serde::Deserialize)]
struct BacklinksQ {
    path: String,
    #[serde(default)]
    offset: usize,
    /// 0/absent = the engine default (100); clamped to its maximum (200).
    #[serde(default)]
    limit: usize,
    /// `true` answers a [`BacklinkPage`] (rows + total); otherwise the bare
    /// row array, with the total in [`BACKLINKS_TOTAL_HEADER`].
    #[serde(default)]
    with_total: bool,
}

/// Header on a bare-array backlinks answer: the backlink count across pages.
const BACKLINKS_TOTAL_HEADER: &str = "x-otto-total";

async fn backlinks(
    State(c): State<Arc<dyn VaultCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsVaultPath { ws, id }): Path<WsVaultPath>,
    Query(q): Query<BacklinksQ>,
) -> ApiResult<Response> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Viewer).await?;
    let page = c
        .vault()
        .backlinks_page(&ws, id, &q.path, q.offset, q.limit)
        .await?;
    if q.with_total {
        return Ok(Json(page).into_response());
    }
    let total = page.total;
    let mut resp = Json(page.backlinks).into_response();
    resp.headers_mut()
        .insert(BACKLINKS_TOTAL_HEADER, header::HeaderValue::from(total));
    Ok(resp)
}

/// Header on a bare-array search answer drawn from an incomplete index:
/// `rebuilding; indexed=N; total=M` (absent when the index is complete).
const SEARCH_INDEX_HEADER: &str = "x-otto-search-index";

async fn search(
    State(c): State<Arc<dyn VaultCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsVaultPath { ws, id }): Path<WsVaultPath>,
    Json(req): Json<SearchReq>,
) -> ApiResult<Response> {
    // Read-shaped POST — Viewer (policy.rs gates it View as well).
    require(c.as_ref(), &user, &ws, WorkspaceRole::Viewer).await?;
    let page = c.vault().search_page(&ws, id, &req).await?;
    if req.with_index {
        return Ok(Json(page).into_response());
    }
    let mut resp = Json(page.hits).into_response();
    if let Some(ix) = page.index {
        if let Ok(v) = header::HeaderValue::from_str(&format!(
            "{}; indexed={}; total={}",
            ix.state, ix.indexed, ix.total
        )) {
            resp.headers_mut().insert(SEARCH_INDEX_HEADER, v);
        }
    }
    Ok(resp)
}

#[derive(Deserialize)]
struct SearchIndexReq {
    /// `rebuild` | `optimize`.
    action: String,
}

async fn search_index(
    State(c): State<Arc<dyn VaultCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsVaultPath { ws, id }): Path<WsVaultPath>,
    Json(req): Json<SearchIndexReq>,
) -> ApiResult<Json<SearchIndexStatus>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Editor).await?;
    Ok(Json(
        c.vault().search_index_action(&ws, id, &req.action).await?,
    ))
}

#[derive(Deserialize)]
struct AttachmentQ {
    /// The note being edited (anchors `./` attachment settings).
    note: Option<String>,
    /// The original file name; empty for a nameless clipboard image.
    #[serde(default)]
    name: String,
}

async fn attachment(
    State(c): State<Arc<dyn VaultCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsVaultPath { ws, id }): Path<WsVaultPath>,
    Query(q): Query<AttachmentQ>,
    body: axum::body::Bytes,
) -> ApiResult<Json<VaultAttachment>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Editor).await?;
    Ok(Json(
        c.vault()
            .save_attachment(&ws, id, q.note.as_deref(), &q.name, &body)
            .await?,
    ))
}

async fn switcher(
    State(c): State<Arc<dyn VaultCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsVaultPath { ws, id }): Path<WsVaultPath>,
    Query(q): Query<SwitcherQ>,
) -> ApiResult<Json<Vec<SwitchHit>>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Viewer).await?;
    Ok(Json(c.vault().switcher(&ws, id, &q.q).await?))
}

async fn tags(
    State(c): State<Arc<dyn VaultCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsVaultPath { ws, id }): Path<WsVaultPath>,
) -> ApiResult<Json<Vec<TagCount>>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Viewer).await?;
    Ok(Json(c.vault().tags(&ws, id).await?))
}

async fn graph(
    State(c): State<Arc<dyn VaultCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsVaultPath { ws, id }): Path<WsVaultPath>,
    Query(o): Query<GraphOpts>,
) -> ApiResult<Response> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Viewer).await?;
    let bytes = c.vault().graph_json(&ws, id, &o).await?;
    Ok((
        StatusCode::OK,
        [(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("application/json"),
        )],
        bytes,
    )
        .into_response())
}

async fn okf_validate(
    State(c): State<Arc<dyn VaultCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsVaultPath { ws, id }): Path<WsVaultPath>,
) -> ApiResult<Json<OkfReport>> {
    // Read-shaped POST — Viewer.
    require(c.as_ref(), &user, &ws, WorkspaceRole::Viewer).await?;
    Ok(Json(c.vault().okf_validate(&ws, id).await?))
}

async fn okf_indexes(
    State(c): State<Arc<dyn VaultCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsVaultPath { ws, id }): Path<WsVaultPath>,
) -> ApiResult<Json<IndexesResp>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Editor).await?;
    Ok(Json(IndexesResp {
        written: c.vault().okf_indexes(&ws, id).await?,
    }))
}

#[derive(Deserialize)]
struct RecoveryPath {
    ws: Id,
    id: i64,
    entry: String,
}
#[derive(Deserialize)]
struct RestoreTrashReq {
    destination: Option<String>,
}
#[derive(Deserialize, Default)]
struct HistoryQ {
    path: Option<String>,
    before: Option<String>,
}
#[derive(Deserialize)]
struct RestoreRevisionReq {
    version: String,
    if_hash: String,
}

async fn trash(
    State(c): State<Arc<dyn VaultCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsVaultPath { ws, id }): Path<WsVaultPath>,
) -> ApiResult<Json<Vec<VaultTrashEntry>>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Viewer).await?;
    Ok(Json(c.vault().trash_entries(&ws, id).await?))
}
async fn restore_trash(
    State(c): State<Arc<dyn VaultCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(RecoveryPath { ws, id, entry }): Path<RecoveryPath>,
    Json(req): Json<RestoreTrashReq>,
) -> ApiResult<Json<serde_json::Value>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Editor).await?;
    Ok(Json(
        serde_json::json!({"path": c.vault().restore_trash(&ws, id, &entry, req.destination.as_deref()).await?}),
    ))
}
async fn history(
    State(c): State<Arc<dyn VaultCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsVaultPath { ws, id }): Path<WsVaultPath>,
    Query(q): Query<HistoryQ>,
) -> ApiResult<Json<Vec<VaultRevision>>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Viewer).await?;
    Ok(Json(
        c.vault()
            .revisions_page(
                &ws,
                id,
                q.path.as_deref().filter(|p| !p.is_empty()),
                q.before.as_deref(),
            )
            .await?,
    ))
}
async fn revision(
    State(c): State<Arc<dyn VaultCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(RecoveryPath { ws, id, entry }): Path<RecoveryPath>,
) -> ApiResult<Json<VaultRevisionDetail>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Viewer).await?;
    Ok(Json(c.vault().revision(&ws, id, &entry).await?))
}
async fn restore_revision(
    State(c): State<Arc<dyn VaultCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(RecoveryPath { ws, id, entry }): Path<RecoveryPath>,
    Json(req): Json<RestoreRevisionReq>,
) -> ApiResult<StatusCode> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Editor).await?;
    c.vault()
        .restore_revision(&ws, id, &entry, &req.version, &req.if_hash)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// True only for passive media types that browsers can render inline without
/// active script execution (safe raster images, audio/video streams, PDF).
/// Active or sniffable document/script formats (`text/html`, `image/svg+xml`,
/// `application/xml`, `text/javascript`, etc.) return `false` so callers add a
/// strict sandbox CSP and `Content-Disposition: attachment`.
pub(crate) fn is_passive_mime(mime: &str) -> bool {
    let essence = mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match essence.as_str() {
        "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/avif" | "image/bmp"
        | "image/x-icon" | "application/pdf" => true,
        _ => {
            (essence.starts_with("audio/") && essence.len() > "audio/".len())
                || (essence.starts_with("video/") && essence.len() > "video/".len())
        }
    }
}

/// A browser may keep an attachment but asks before it shows it again: an open
/// file is read again whenever the vault moves, so an old copy is never right.
const ASSET_CACHE: &str = "private, no-cache";

/// Which bytes these are, from the opened file. The inode keeps two files of one
/// size and time apart: otto-server keeps gzipped bodies by ETag.
fn asset_tag(meta: &std::fs::Metadata) -> String {
    use std::os::unix::fs::MetadataExt as _;
    format!(
        "W/\"{:x}-{:x}-{:x}-{:x}.{:x}\"",
        meta.dev(),
        meta.ino(),
        meta.len(),
        meta.mtime(),
        meta.mtime_nsec()
    )
}

fn build_asset_response_body(mime_essence: &str, body: Body, len: Option<u64>) -> Response {
    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime_essence)
        .header(header::CACHE_CONTROL, ASSET_CACHE)
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    if let Some(len) = len {
        builder = builder.header(header::CONTENT_LENGTH, len.to_string());
    }
    if !is_passive_mime(mime_essence) {
        builder = builder
            .header(
                header::CONTENT_SECURITY_POLICY,
                "sandbox; default-src 'none'",
            )
            .header(header::CONTENT_DISPOSITION, "attachment");
    }
    builder
        .body(body)
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

#[cfg(test)]
fn build_asset_response(mime_essence: &str, bytes: Vec<u8>) -> Response {
    let len = bytes.len() as u64;
    build_asset_response_body(mime_essence, Body::from(bytes), Some(len))
}

/// Stream an attachment (image/pdf/…) with a best-effort content type without
/// buffering the entire file in RAM.
async fn asset(
    State(c): State<Arc<dyn VaultCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsVaultPath { ws, id }): Path<WsVaultPath>,
    Query(q): Query<PathQ>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    use tokio::io::AsyncReadExt as _;
    require(c.as_ref(), &user, &ws, WorkspaceRole::Viewer).await?;
    let (abs, file, len) = c.vault().open_asset(&ws, id, &q.path).await?;
    let tag = file.metadata().await.ok().map(|m| asset_tag(&m));
    let held = headers.get(header::IF_NONE_MATCH);
    if let (Some(tag), Some(held)) = (&tag, held) {
        if held.as_bytes() == tag.as_bytes() {
            let same = [
                (header::ETAG, tag.as_str()),
                (header::CACHE_CONTROL, ASSET_CACHE),
            ];
            return Ok((StatusCode::NOT_MODIFIED, same).into_response());
        }
    }
    let mime = mime_guess::from_path(&abs).first_or_octet_stream();
    let stream = tokio_util::io::ReaderStream::with_capacity(file.take(len), 64 * 1024);
    let mut resp =
        build_asset_response_body(mime.essence_str(), Body::from_stream(stream), Some(len));
    if let Some(tag) = tag.and_then(|t| t.parse().ok()) {
        resp.headers_mut().insert(header::ETAG, tag);
    }
    Ok(resp)
}

/// Build the vault router. Paths are relative to the `/api/v1` mount point.
pub fn router(ctx: Arc<dyn VaultCtx>) -> Router {
    Router::new()
        .route("/workspaces/{ws}/vault/vaults/{id}/trash", get(trash))
        .route(
            "/workspaces/{ws}/vault/vaults/{id}/trash/{entry}/restore",
            post(restore_trash),
        )
        .route("/workspaces/{ws}/vault/vaults/{id}/history", get(history))
        .route(
            "/workspaces/{ws}/vault/vaults/{id}/history/{entry}",
            get(revision),
        )
        .route(
            "/workspaces/{ws}/vault/vaults/{id}/history/{entry}/restore",
            post(restore_revision),
        )
        .route(
            "/workspaces/{ws}/vault/vaults",
            get(list_vaults).post(create_vault),
        )
        .route(
            "/workspaces/{ws}/vault/vaults/{id}",
            axum::routing::patch(patch_vault).delete(delete_vault),
        )
        .route("/workspaces/{ws}/vault/vaults/{id}/rescan", post(rescan))
        .route("/workspaces/{ws}/vault/vaults/{id}/status", get(status))
        .route("/workspaces/{ws}/vault/vaults/{id}/dir", get(dir))
        .route(
            "/workspaces/{ws}/vault/vaults/{id}/note",
            get(note).put(write_note).delete(delete_note),
        )
        .route(
            "/workspaces/{ws}/vault/vaults/{id}/file",
            axum::routing::put(write_text_file)
                .layer(DefaultBodyLimit::max(TEXT_FILE_JSON_BODY_LIMIT)),
        )
        .route("/workspaces/{ws}/vault/vaults/{id}/rename", post(rename))
        .route("/workspaces/{ws}/vault/vaults/{id}/folder", post(folder))
        .route(
            "/workspaces/{ws}/vault/vaults/{id}/backlinks",
            get(backlinks),
        )
        .route("/workspaces/{ws}/vault/vaults/{id}/search", post(search))
        .route(
            "/workspaces/{ws}/vault/vaults/{id}/search-index",
            post(search_index),
        )
        .route(
            "/workspaces/{ws}/vault/vaults/{id}/attachment",
            post(attachment).layer(DefaultBodyLimit::max(
                crate::attachments::MAX_ATTACHMENT_BYTES + 64 * 1024,
            )),
        )
        .route("/workspaces/{ws}/vault/vaults/{id}/switcher", get(switcher))
        .route("/workspaces/{ws}/vault/vaults/{id}/tags", get(tags))
        .route("/workspaces/{ws}/vault/vaults/{id}/graph", get(graph))
        .route(
            "/workspaces/{ws}/vault/vaults/{id}/okf/validate",
            post(okf_validate),
        )
        .route(
            "/workspaces/{ws}/vault/vaults/{id}/okf/indexes",
            post(okf_indexes),
        )
        .route("/workspaces/{ws}/vault/vaults/{id}/asset", get(asset))
        .with_state(ctx)
}

#[cfg(test)]
mod asset_header_tests {
    use super::*;

    #[test]
    fn passive_mime_allowlist_blocks_active_formats() {
        for ok in [
            "image/png",
            "image/jpeg",
            "image/gif",
            "image/webp",
            "image/avif",
            "image/bmp",
            "image/x-icon",
            "application/pdf",
            "audio/mpeg",
            "video/mp4",
            "IMAGE/PNG; charset=binary",
        ] {
            assert!(is_passive_mime(ok), "expected passive: {ok}");
        }
        for active in [
            "text/html",
            "text/html; charset=utf-8",
            "image/svg+xml",
            "application/xml",
            "text/xml",
            "text/javascript",
            "application/javascript",
            "application/xhtml+xml",
            "application/octet-stream",
            "audio/",
            "video/",
            "",
        ] {
            assert!(!is_passive_mime(active), "expected non-passive: {active}");
        }
    }

    #[test]
    fn build_asset_response_sets_nosniff_and_sandboxes_non_passive() {
        let png = build_asset_response("image/png", vec![1, 2, 3]);
        assert_eq!(
            png.headers().get(header::X_CONTENT_TYPE_OPTIONS).unwrap(),
            "nosniff"
        );
        assert!(png.headers().get(header::CONTENT_SECURITY_POLICY).is_none());
        assert!(png.headers().get(header::CONTENT_DISPOSITION).is_none());

        for mime in [
            "text/html",
            "image/svg+xml",
            "application/xml",
            "text/javascript",
        ] {
            let resp = build_asset_response(mime, b"<script>alert(1)</script>".to_vec());
            assert_eq!(
                resp.headers().get(header::X_CONTENT_TYPE_OPTIONS).unwrap(),
                "nosniff",
                "{mime}"
            );
            assert_eq!(
                resp.headers().get(header::CONTENT_SECURITY_POLICY).unwrap(),
                "sandbox; default-src 'none'",
                "{mime}"
            );
            assert_eq!(
                resp.headers().get(header::CONTENT_DISPOSITION).unwrap(),
                "attachment",
                "{mime}"
            );
        }
    }
}
