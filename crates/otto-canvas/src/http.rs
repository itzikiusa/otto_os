//! Canvas Studio router + handlers.

use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Extension, Json, Router};
use otto_core::api::Problem;
use otto_core::auth::{AuthUser, RoleChecker};
use otto_core::domain::WorkspaceRole;
use otto_core::{Error, Id};
use otto_state::{CanvasRepo, NewScene, SceneUpdate};
use serde::Deserialize;
use std::sync::Arc;

use crate::assist_ctx::CanvasAssistCtx;
use crate::canvas_ops::{
    create_region_discussion_link_with_revision, preserve_manual_node_positions, CanvasNodeGeom,
    CanvasRegionBounds, CanvasRegionDiscussionLink, D2EditPreviewSession,
};
use crate::types::{empty_doc, raw_doc, CreateSceneReq, UpdateSceneReq};
use axum::body::Bytes;
use axum::http::{header, HeaderMap};
use serde::de::DeserializeOwned;

// ---------------------------------------------------------------------------
// Context trait
// ---------------------------------------------------------------------------

/// Host-application context required by the canvas router.
pub trait CanvasCtx: Send + Sync + 'static {
    fn canvas_repo(&self) -> &CanvasRepo;
    fn roles(&self) -> &Arc<dyn RoleChecker>;
}

// ---------------------------------------------------------------------------
// Error → response
// ---------------------------------------------------------------------------

#[derive(Debug)]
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

// ---------------------------------------------------------------------------
// Path extractors
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct WsPath {
    ws: Id,
}

#[derive(Deserialize)]
struct SceneIdPath {
    id: Id,
}

#[derive(Deserialize)]
struct VersionPath {
    id: Id,
    vid: Id,
}

#[derive(Deserialize)]
struct FilePath {
    sha: String,
}

#[derive(Deserialize)]
struct RegionLinkPath {
    id: Id,
    link_id: Id,
}

/// `?files=ref` on any scene-returning route: answer with the stored doc,
/// whose Excalidraw images are `otto-canvas-file:<sha>` refs (the Canvas
/// editor resolves them via `GET /canvas/files/{sha}`). Without it the doc is
/// rehydrated to inline `dataURL`s, so export / duplicate / agent callers keep
/// getting a self-contained document.
#[derive(Deserialize, Default)]
struct FilesQ {
    #[serde(default)]
    files: Option<String>,
}

impl FilesQ {
    fn refs(&self) -> bool {
        self.files.as_deref() == Some("ref")
    }
}

async fn scene_out(
    ctx: &dyn CanvasAssistCtx,
    scene: otto_state::CanvasScene,
    q: &FilesQ,
) -> ApiResult<otto_state::CanvasScene> {
    if q.refs() {
        return Ok(scene);
    }
    Ok(ctx.canvas_repo().rehydrate_live(scene).await?)
}

// ---------------------------------------------------------------------------
// Router
// ---------------------------------------------------------------------------

/// Build the canvas router. Paths are relative to the `/api/v1` mount point.
/// The collection routes MUST use the literal `{ws}` placeholder so the server
/// policy rule (`/workspaces/{ws}/canvas/`) matches in `policy_coverage`.
pub fn router(ctx: Arc<dyn CanvasAssistCtx>) -> Router {
    Router::new()
        // Global list — Canvas is a workspace-independent tool, so you see your
        // scenes regardless of the active workspace. (Covered by the `/canvas/`
        // policy prefix; the per-ws route below is kept for creating scenes.)
        .route("/canvas/scenes", get(list_scenes_global))
        .route(
            "/workspaces/{ws}/canvas/scenes",
            get(list_scenes)
                .merge(post(create_scene).layer(DefaultBodyLimit::max(SCENE_BODY_LIMIT))),
        )
        .route(
            "/canvas/scenes/{id}",
            get(get_scene)
                .merge(put(update_scene).layer(DefaultBodyLimit::max(SCENE_BODY_LIMIT)))
                .delete(delete_scene),
        )
        // Version history (C5): snapshots taken before agent commits, restores
        // and (throttled) user saves.
        .route("/canvas/scenes/{id}/versions", get(list_versions))
        .route(
            "/canvas/scenes/{id}/versions/{vid}/restore",
            post(restore_version),
        )
        // Content-addressed Excalidraw images (R2): the live doc keeps
        // `otto-canvas-file:<sha>` refs; the editor fetches each file once.
        .route("/canvas/files/{sha}", get(get_file))
        // Canvas QA & review operations (OT-34.23 .. OT-34.25).
        .route("/canvas/scenes/{id}/d2-preview", post(preview_d2_route))
        .route("/canvas/scenes/{id}/merge-layout", post(merge_layout_route))
        .route(
            "/canvas/scenes/{id}/region-links",
            get(list_region_links_route).post(create_region_link_route),
        )
        .route(
            "/canvas/scenes/{id}/region-links/{link_id}",
            delete(delete_region_link_route),
        )
        .with_state(ctx)
}

/// Body cap for scene create/update (C1). An Excalidraw board inlines its
/// pasted images as base64 in `doc.source` (`files`), so one screenshot blew
/// axum's 2 MB default and every autosave failed with 413 from then on. Only
/// the two document-carrying routes get the larger cap.
pub const SCENE_BODY_LIMIT: usize = 25 * 1024 * 1024;

// ---------------------------------------------------------------------------
// Helper: resolve workspace from a scene id, then role-check
// ---------------------------------------------------------------------------

async fn ws_from_scene(
    ctx: &dyn CanvasAssistCtx,
    user: &otto_core::domain::User,
    id: &Id,
    role: WorkspaceRole,
) -> ApiResult<otto_state::CanvasScene> {
    let scene = ctx
        .canvas_repo()
        .get(id)
        .await?
        .ok_or_else(|| Error::NotFound(format!("canvas scene {id}")))?;
    ctx.roles().check(user, &scene.workspace_id, role).await?;
    Ok(scene)
}

/// Role-check against a scene's workspace WITHOUT loading its document (PUT /
/// DELETE only need the owner; SD-22). Returns the resolved workspace id so
/// callers don't repeat `workspace_of` when emitting `scene_changed`.
async fn check_scene_role(
    ctx: &dyn CanvasAssistCtx,
    user: &otto_core::domain::User,
    id: &Id,
    role: WorkspaceRole,
) -> ApiResult<Id> {
    let ws = ctx
        .canvas_repo()
        .workspace_of(id)
        .await?
        .ok_or_else(|| Error::NotFound(format!("canvas scene {id}")))?;
    ctx.roles().check(user, &ws, role).await?;
    Ok(ws)
}

#[derive(Deserialize, Default)]
struct UpdateSceneQ {
    /// `?summary=true`: answer with the `CanvasSceneSummary` list row instead
    /// of echoing the full scene (the Canvas editor ignores the echo).
    #[serde(default)]
    summary: bool,
}

/// Bodies above this are JSON-scanned on the blocking pool, not a runtime
/// worker (a full 25 MB board takes tens of ms even as a `RawValue` scan).
const PARSE_OFF_RUNTIME_ABOVE: usize = 1024 * 1024;

/// Decode a document-carrying JSON body. Same contract as axum's `Json`
/// extractor (415 without `application/json`, 400 on bad JSON) but large
/// bodies are scanned in `spawn_blocking`.
async fn json_body<T: DeserializeOwned + Send + 'static>(
    headers: &HeaderMap,
    body: Bytes,
) -> ApiResult<T> {
    let is_json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .is_some_and(|m| {
            let m = m.trim();
            m.eq_ignore_ascii_case("application/json")
                || (m.starts_with("application/") && m.ends_with("+json"))
        });
    if !is_json {
        return Err(Error::UnsupportedMedia("expected application/json".into()).into());
    }
    let large = body.len() > PARSE_OFF_RUNTIME_ABOVE;
    let parse = move || {
        serde_json::from_slice::<T>(&body)
            .map_err(|e| ApiErr(Error::Invalid(format!("invalid JSON body: {e}"))))
    };
    if large {
        tokio::task::spawn_blocking(parse)
            .await
            .map_err(|e| Error::Internal(format!("canvas body parse: {e}")))?
    } else {
        parse()
    }
}

// ---------------------------------------------------------------------------
// Handlers — collection (workspace-scoped)
// ---------------------------------------------------------------------------

async fn list_scenes(
    State(ctx): State<Arc<dyn CanvasAssistCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsPath { ws }): Path<WsPath>,
) -> ApiResult<Response> {
    ctx.roles().check(&user, &ws, WorkspaceRole::Viewer).await?;
    let scenes = ctx.canvas_repo().list_for_workspace(&ws).await?;
    Ok(Json(scenes).into_response())
}

/// Global list: the scenes of every workspace the caller can view (Canvas is a
/// workspace-independent tool; a teammate's board in a shared workspace is
/// listed too, not only the caller's own). The `Feature::Canvas` capability is
/// enforced upstream by the policy middleware.
async fn list_scenes_global(
    State(ctx): State<Arc<dyn CanvasAssistCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<Response> {
    let workspaces = ctx.canvas_repo().scene_workspaces().await?;
    if workspaces.is_empty() {
        return Ok(Json(Vec::<otto_state::CanvasScene>::new()).into_response());
    }
    let visible = if user.is_root {
        workspaces
    } else {
        let allowed: std::collections::HashSet<Id> =
            otto_state::WorkspacesRepo::new(ctx.canvas_repo().pool().clone())
                .ids_for_role(&user, WorkspaceRole::Viewer)
                .await?
                .into_iter()
                .collect();
        workspaces
            .into_iter()
            .filter(|ws| allowed.contains(ws))
            .collect()
    };
    let scenes = ctx.canvas_repo().list_for_workspaces(&visible).await?;
    Ok(Json(scenes).into_response())
}

async fn create_scene(
    State(ctx): State<Arc<dyn CanvasAssistCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsPath { ws }): Path<WsPath>,
    Query(fq): Query<FilesQ>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Response> {
    ctx.roles().check(&user, &ws, WorkspaceRole::Editor).await?;
    let req: CreateSceneReq = json_body(&headers, body).await?;
    let doc_json = match req.doc {
        Some(raw) => raw_doc(raw),
        None => empty_doc(&req.title).to_string(),
    };
    let scene = ctx
        .canvas_repo()
        .create(NewScene {
            workspace_id: ws,
            story_id: req.story_id,
            title: req.title,
            doc_json,
            provider: req.provider.unwrap_or_else(|| "claude".into()),
            section: req.section,
            created_by: user.id,
        })
        .await?;
    scene_changed(ctx.as_ref(), &scene.id, Some(scene.workspace_id.clone())).await;
    let scene = scene_out(ctx.as_ref(), scene, &fq).await?;
    Ok((StatusCode::CREATED, Json(scene)).into_response())
}

// ---------------------------------------------------------------------------
// Handlers — item (flat; workspace resolved from row)
// ---------------------------------------------------------------------------

async fn get_scene(
    State(ctx): State<Arc<dyn CanvasAssistCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(SceneIdPath { id }): Path<SceneIdPath>,
    Query(fq): Query<FilesQ>,
) -> ApiResult<Response> {
    let scene = ws_from_scene(ctx.as_ref(), &user, &id, WorkspaceRole::Viewer).await?;
    let scene = scene_out(ctx.as_ref(), scene, &fq).await?;
    Ok(Json(scene).into_response())
}

async fn update_scene(
    State(ctx): State<Arc<dyn CanvasAssistCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(SceneIdPath { id }): Path<SceneIdPath>,
    Query(q): Query<UpdateSceneQ>,
    Query(fq): Query<FilesQ>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Response> {
    let workspace = check_scene_role(ctx.as_ref(), &user, &id, WorkspaceRole::Editor).await?;
    let req: UpdateSceneReq = json_body(&headers, body).await?;
    let expect_updated_at = req
        .expect_updated_at
        .as_deref()
        .map(otto_state::canvas::scene_stamp)
        .transpose()?;
    if req.doc.is_some() {
        // Keep the pre-save document in the scene's history — at most one
        // user snapshot per window, so a 700 ms autosave stream doesn't churn
        // the 30-entry ring; an agent's write is always kept (it replaces the
        // whole board at once). Best-effort: a failed snapshot never blocks a save.
        let (origin, throttle) = snapshot_policy(req.origin.as_deref());
        if let Err(e) = ctx
            .canvas_repo()
            .snapshot(&id, origin, Some(&user.id), throttle)
            .await
        {
            tracing::warn!(scene = %id, error = %e, "canvas pre-save snapshot failed");
        }
    }
    let doc_json = match req.doc {
        Some(raw) => {
            let incoming = raw_doc(raw);
            let existing = ctx
                .canvas_repo()
                .get(&id)
                .await
                .ok()
                .flatten()
                .map(|s| s.doc_json);
            match existing.as_deref() {
                Some(prev) => preserve_existing_region_links(incoming, prev),
                None => Some(incoming),
            }
        }
        None => None,
    };
    let patch = SceneUpdate {
        title: req.title,
        doc_json,
        thumbnail: req.thumbnail,
        provider: req.provider,
        section: req.section,
        story_id: req.story_id,
        expect_updated_at,
    };
    if q.summary {
        let row = ctx.canvas_repo().update_summary(&id, patch).await?;
        scene_changed(ctx.as_ref(), &id, Some(workspace)).await;
        return Ok(Json(row).into_response());
    }
    let updated = ctx.canvas_repo().update(&id, patch).await?;
    scene_changed(ctx.as_ref(), &id, Some(workspace)).await;
    let updated = scene_out(ctx.as_ref(), updated, &fq).await?;
    Ok(Json(updated).into_response())
}

/// Tell Design Hall a scene changed, so its mirror follows now instead of at
/// the next daemon start. Best-effort: nobody listening is fine. `workspace`
/// is passed when the row is already gone (a delete).
async fn scene_changed(ctx: &dyn CanvasAssistCtx, id: &Id, workspace: Option<Id>) {
    let workspace = match workspace {
        Some(w) => Some(w),
        None => ctx.canvas_repo().workspace_of(id).await.ok().flatten(),
    };
    if let Some(workspace_id) = workspace {
        let _ = ctx
            .events()
            .send(otto_core::event::Event::DesignSourceChanged {
                workspace_id,
                kind: "canvas_scene".into(),
                id: id.clone(),
            });
    }
}

/// Snapshot origin + throttle for a PUT that carries a document.
fn snapshot_policy(origin: Option<&str>) -> (&'static str, Option<i64>) {
    match origin {
        Some("agent") => ("agent", None),
        _ => ("user", Some(otto_state::USER_SNAPSHOT_EVERY_SECS)),
    }
}

async fn delete_scene(
    State(ctx): State<Arc<dyn CanvasAssistCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(SceneIdPath { id }): Path<SceneIdPath>,
) -> ApiResult<Response> {
    let workspace = check_scene_role(ctx.as_ref(), &user, &id, WorkspaceRole::Editor).await?;
    ctx.canvas_repo().delete(&id).await?;
    scene_changed(ctx.as_ref(), &id, Some(workspace)).await;
    Ok(StatusCode::NO_CONTENT.into_response())
}

// ---------------------------------------------------------------------------
// Handlers — version history (C5)
// ---------------------------------------------------------------------------

async fn list_versions(
    State(ctx): State<Arc<dyn CanvasAssistCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(SceneIdPath { id }): Path<SceneIdPath>,
) -> ApiResult<Response> {
    check_scene_role(ctx.as_ref(), &user, &id, WorkspaceRole::Viewer).await?;
    let versions = ctx.canvas_repo().list_versions(&id).await?;
    Ok(Json(versions).into_response())
}

/// Restore a version: the current document is snapshotted first (origin
/// `restore`), so a restore is itself undoable. Answers with the full scene.
async fn restore_version(
    State(ctx): State<Arc<dyn CanvasAssistCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(VersionPath { id, vid }): Path<VersionPath>,
    Query(fq): Query<FilesQ>,
) -> ApiResult<Response> {
    let workspace = check_scene_role(ctx.as_ref(), &user, &id, WorkspaceRole::Editor).await?;
    let doc = ctx
        .canvas_repo()
        .version_doc(&id, &vid)
        .await?
        .ok_or_else(|| Error::NotFound(format!("canvas scene version {vid}")))?;
    let current_doc = ctx
        .canvas_repo()
        .get(&id)
        .await
        .ok()
        .flatten()
        .map(|s| s.doc_json);
    let restored_doc = match current_doc.as_deref() {
        Some(prev) => preserve_existing_region_links(doc, prev).unwrap_or_default(),
        None => doc,
    };
    ctx.canvas_repo()
        .snapshot(&id, "restore", Some(&user.id), None)
        .await?;
    let updated = ctx
        .canvas_repo()
        .update(
            &id,
            SceneUpdate {
                doc_json: Some(restored_doc),
                ..Default::default()
            },
        )
        .await?;
    scene_changed(ctx.as_ref(), &id, Some(workspace)).await;
    let updated = scene_out(ctx.as_ref(), updated, &fq).await?;
    Ok(Json(updated).into_response())
}

/// One content-addressed Excalidraw file as its `data:` URL (`text/plain`),
/// which is exactly what Excalidraw's `addFiles` takes. Immutable by
/// construction (the path IS the content hash), so the webview caches it
/// forever and a reopened board fetches nothing. Visible to anyone who can
/// view a workspace holding a scene (live or in history) that references it.
async fn get_file(
    State(ctx): State<Arc<dyn CanvasAssistCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(FilePath { sha }): Path<FilePath>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error::Invalid("file id must be a sha256 hex digest".into()).into());
    }
    let sha = sha.to_ascii_lowercase();
    let etag = format!("\"{sha}\"");
    let cache = (
        header::CACHE_CONTROL,
        "private, max-age=31536000, immutable",
    );
    // Content-addressed & immutable: a client presenting matching `If-None-Match`
    // already holds the exact bytes for `sha`, and answering 304 without hitting
    // SQLite reveals nothing about whether any workspace stores `sha` while
    // skipping the multi-MB blob read.
    if headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(',')
                .any(|t| t.trim().strip_prefix("W/").unwrap_or(t.trim()) == etag)
        })
    {
        return Ok((
            StatusCode::NOT_MODIFIED,
            [(header::ETAG, etag), (cache.0, cache.1.to_string())],
        )
            .into_response());
    }
    let not_found = || ApiErr(Error::NotFound(format!("canvas file {sha}")));
    let (_mime, data_url, workspaces) = ctx
        .canvas_repo()
        .file_with_workspaces(&sha)
        .await?
        .ok_or_else(not_found)?;
    let mut allowed = false;
    for ws in &workspaces {
        if ctx
            .roles()
            .check(&user, ws, WorkspaceRole::Viewer)
            .await
            .is_ok()
        {
            allowed = true;
            break;
        }
    }
    if !allowed {
        // Same answer as a missing file: a hash alone must not reveal that
        // some other workspace holds this image.
        return Err(not_found());
    }
    Ok((
        [
            (
                header::CONTENT_TYPE,
                "text/plain; charset=utf-8".to_string(),
            ),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
            (header::ETAG, etag),
            (cache.0, cache.1.to_string()),
        ],
        data_url,
    )
        .into_response())
}

// ---------------------------------------------------------------------------
// Canvas QA & review operations (OT-34.23 .. OT-34.25)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct D2PreviewReq {
    proposed_source: String,
    #[serde(default)]
    version_seq: Option<i64>,
}

async fn preview_d2_route(
    State(ctx): State<Arc<dyn CanvasAssistCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(SceneIdPath { id }): Path<SceneIdPath>,
    Json(req): Json<D2PreviewReq>,
) -> ApiResult<Response> {
    let scene = ws_from_scene(ctx.as_ref(), &user, &id, WorkspaceRole::Viewer).await?;
    let doc: serde_json::Value =
        serde_json::from_str(&scene.doc_json).unwrap_or(serde_json::Value::Null);
    let current = doc.get("source").and_then(|v| v.as_str()).unwrap_or("");
    let seq = req.version_seq.unwrap_or(1);
    let mut session = D2EditPreviewSession::new(seq, current);
    let preview = session.stage_preview(&req.proposed_source);
    Ok(Json(preview).into_response())
}

#[derive(Deserialize)]
struct MergeLayoutReq {
    current: Vec<CanvasNodeGeom>,
    regenerated: Vec<CanvasNodeGeom>,
    #[serde(default)]
    pinned_ids: Vec<String>,
}

async fn merge_layout_route(
    State(ctx): State<Arc<dyn CanvasAssistCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(SceneIdPath { id }): Path<SceneIdPath>,
    Json(req): Json<MergeLayoutReq>,
) -> ApiResult<Response> {
    let _scene = ws_from_scene(ctx.as_ref(), &user, &id, WorkspaceRole::Editor).await?;
    let pinned: Vec<&str> = req.pinned_ids.iter().map(String::as_str).collect();
    let res = preserve_manual_node_positions(&req.current, &req.regenerated, &pinned);
    Ok(Json(res).into_response())
}

#[derive(Deserialize)]
struct CreateRegionLinkReq {
    #[serde(default)]
    version_seq: Option<i64>,
    discussion_id: String,
    #[serde(default)]
    discussion_title: String,
    region: CanvasRegionBounds,
    #[serde(default)]
    node_ids: Vec<String>,
    #[serde(default)]
    note: String,
}

fn read_scene_region_links(doc: &serde_json::Value) -> Vec<CanvasRegionDiscussionLink> {
    doc.get("region_links")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default()
}

/// Preserve persisted `region_links` and monotonic `region_link_seq_counter`
/// when an editor autosaves or restores a scene doc that omits those keys.
fn preserve_existing_region_links(incoming: String, existing: &str) -> Option<String> {
    if !existing.contains("\"region_links\"") && !existing.contains("\"region_link_seq_counter\"") {
        return Some(incoming);
    }
    let existing_val: serde_json::Value = match serde_json::from_str(existing) {
        Ok(v) => v,
        Err(_) => return Some(incoming),
    };
    let links = existing_val
        .get("region_links")
        .filter(|l| l.as_array().is_some_and(|a| !a.is_empty()));
    let seq_counter = existing_val.get("region_link_seq_counter");
    if links.is_none() && seq_counter.is_none() {
        return Some(incoming);
    }
    let Ok(mut next_val) = serde_json::from_str::<serde_json::Value>(&incoming) else {
        return Some(incoming);
    };
    if let Some(obj) = next_val.as_object_mut() {
        let mut changed = false;
        if let Some(l) = links {
            if !obj.contains_key("region_links") {
                obj.insert("region_links".into(), l.clone());
                changed = true;
            }
        }
        if let Some(c) = seq_counter {
            if !obj.contains_key("region_link_seq_counter") {
                obj.insert("region_link_seq_counter".into(), c.clone());
                changed = true;
            }
        }
        if changed {
            if let Ok(merged) = serde_json::to_string(&next_val) {
                return Some(merged);
            }
        }
    }
    Some(incoming)
}

async fn list_region_links_route(
    State(ctx): State<Arc<dyn CanvasAssistCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(SceneIdPath { id }): Path<SceneIdPath>,
) -> ApiResult<Response> {
    let scene = ws_from_scene(ctx.as_ref(), &user, &id, WorkspaceRole::Viewer).await?;
    let doc: serde_json::Value =
        serde_json::from_str(&scene.doc_json).unwrap_or(serde_json::Value::Null);
    Ok(Json(read_scene_region_links(&doc)).into_response())
}

async fn create_region_link_route(
    State(ctx): State<Arc<dyn CanvasAssistCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(SceneIdPath { id }): Path<SceneIdPath>,
    Json(req): Json<CreateRegionLinkReq>,
) -> ApiResult<Response> {
    let scene = ws_from_scene(ctx.as_ref(), &user, &id, WorkspaceRole::Editor).await?;
    let mut doc: serde_json::Value =
        serde_json::from_str(&scene.doc_json).unwrap_or_else(|_| serde_json::json!({}));

    // Force-snapshot the current scene unthrottled so this region link binds to
    // a real, immutable saved revision ID that can be reopened later even after
    // nodes move on newer revisions.
    ctx.canvas_repo()
        .snapshot(&scene.id, "region_link", Some(&user.id), None)
        .await?;
    let versions = ctx.canvas_repo().list_versions(&scene.id).await?;
    let saved_version_id = versions.first().map(|v| v.id.clone());

    let mut links = read_scene_region_links(&doc);
    let stored_counter = doc
        .get("region_link_seq_counter")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let max_existing_seq = links.iter().map(|l| l.version_seq).max().unwrap_or(0);
    let min_next_seq = stored_counter.max(max_existing_seq) + 1;
    let version_seq = match req.version_seq {
        Some(v) if v >= min_next_seq => v,
        _ => min_next_seq.max(1),
    };

    let link_id = otto_core::new_id();
    let link = create_region_discussion_link_with_revision(
        &link_id,
        &scene.id,
        version_seq,
        saved_version_id,
        &req.discussion_id,
        &req.discussion_title,
        req.region,
        req.node_ids,
        &req.note,
    )
    .map_err(Error::Invalid)?;

    links.push(link.clone());
    if let Some(obj) = doc.as_object_mut() {
        obj.insert(
            "region_links".into(),
            serde_json::to_value(&links).unwrap_or_else(|_| serde_json::json!([])),
        );
        obj.insert(
            "region_link_seq_counter".into(),
            serde_json::json!(version_seq),
        );
    }
    ctx.canvas_repo()
        .update(
            &scene.id,
            SceneUpdate {
                title: None,
                doc_json: Some(doc.to_string()),
                expect_updated_at: Some(scene.updated_at),
                ..Default::default()
            },
        )
        .await?;
    Ok((StatusCode::CREATED, Json(link)).into_response())
}

async fn delete_region_link_route(
    State(ctx): State<Arc<dyn CanvasAssistCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(RegionLinkPath { id, link_id }): Path<RegionLinkPath>,
) -> ApiResult<Response> {
    let scene = ws_from_scene(ctx.as_ref(), &user, &id, WorkspaceRole::Editor).await?;
    let mut doc: serde_json::Value =
        serde_json::from_str(&scene.doc_json).unwrap_or_else(|_| serde_json::json!({}));
    let mut links = read_scene_region_links(&doc);
    let before = links.len();
    links.retain(|l| l.link_id != link_id);
    if links.len() == before {
        return Err(ApiErr(Error::NotFound(format!(
            "region link {link_id} on scene {id}"
        ))));
    }
    if let Some(obj) = doc.as_object_mut() {
        obj.insert(
            "region_links".into(),
            serde_json::to_value(&links).unwrap_or_else(|_| serde_json::json!([])),
        );
    }
    ctx.canvas_repo()
        .update(
            &scene.id,
            SceneUpdate {
                title: None,
                doc_json: Some(doc.to_string()),
                expect_updated_at: Some(scene.updated_at),
                ..Default::default()
            },
        )
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json_headers() -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
        h
    }

    #[tokio::test]
    async fn doc_is_kept_as_raw_text_without_reserialising() {
        let body = Bytes::from_static(br#"{"doc": {"b": 1,  "a": [1, 2]}, "title": "t"}"#);
        let req: UpdateSceneReq = json_body(&json_headers(), body).await.unwrap();
        assert_eq!(raw_doc(req.doc.unwrap()), r#"{"b": 1,  "a": [1, 2]}"#);
        assert_eq!(req.title.as_deref(), Some("t"));
    }

    #[tokio::test]
    async fn the_guard_stamp_and_origin_are_read_and_a_bad_stamp_is_a_400() {
        let body = Bytes::from_static(
            br#"{"doc": {}, "expect_updated_at": "2026-11-12T10:00:00.123456Z", "origin": "agent"}"#,
        );
        let req: UpdateSceneReq = json_body(&json_headers(), body).await.unwrap();
        let stamp = otto_state::canvas::scene_stamp(req.expect_updated_at.as_deref().unwrap());
        assert_eq!(stamp.unwrap().timestamp_subsec_micros(), 123_456);
        assert_eq!(req.origin.as_deref(), Some("agent"));
        assert!(matches!(
            otto_state::canvas::scene_stamp("yesterday"),
            Err(Error::Invalid(_))
        ));
    }

    /// An agent's write is always snapshotted (its own origin, no throttle);
    /// anything else is a throttled user save — a client cannot pick another
    /// origin such as `restore`.
    #[test]
    fn agent_writes_snapshot_unthrottled_and_user_saves_stay_throttled() {
        assert_eq!(snapshot_policy(Some("agent")), ("agent", None));
        let user = ("user", Some(otto_state::USER_SNAPSHOT_EVERY_SECS));
        for origin in [None, Some("user"), Some("restore"), Some("")] {
            assert_eq!(snapshot_policy(origin), user, "{origin:?}");
        }
    }

    #[tokio::test]
    async fn null_or_missing_doc_leaves_the_document_unchanged() {
        let req: UpdateSceneReq =
            json_body(&json_headers(), Bytes::from_static(br#"{"doc": null}"#))
                .await
                .unwrap();
        assert!(req.doc.is_none());
        let req: UpdateSceneReq =
            json_body(&json_headers(), Bytes::from_static(br#"{"title": "x"}"#))
                .await
                .unwrap();
        assert!(req.doc.is_none());
    }

    #[tokio::test]
    async fn large_bodies_parse_off_runtime_and_bad_json_or_type_is_rejected() {
        let big = format!(
            r#"{{"doc": {{"source": "{}"}}}}"#,
            "x".repeat(2 * 1024 * 1024)
        );
        let req: UpdateSceneReq = json_body(&json_headers(), Bytes::from(big)).await.unwrap();
        assert!(raw_doc(req.doc.unwrap()).len() > 2 * 1024 * 1024);

        let bad =
            json_body::<UpdateSceneReq>(&json_headers(), Bytes::from_static(b"{\"doc\": {")).await;
        assert!(matches!(bad, Err(ApiErr(Error::Invalid(_)))));

        let mut text = HeaderMap::new();
        text.insert(header::CONTENT_TYPE, "text/plain".parse().unwrap());
        let wrong = json_body::<UpdateSceneReq>(&text, Bytes::from_static(b"{}")).await;
        assert!(matches!(wrong, Err(ApiErr(Error::UnsupportedMedia(_)))));
        let none = json_body::<UpdateSceneReq>(&HeaderMap::new(), Bytes::from_static(b"{}")).await;
        assert!(none.is_err());
    }

    #[test]
    fn preserve_existing_region_links_survives_board_saves_without_region_links_key() {
        let existing = serde_json::json!({
            "type": "otto-canvas",
            "format": "excalidraw",
            "source": "{\"elements\":[]}",
            "region_links": [{
                "link_id": "rl-1",
                "scene_id": "sc-1",
                "version_seq": 2,
                "discussion_id": "disc-104",
                "discussion_title": "Auth flow review",
                "region": { "x": 40.0, "y": 60.0, "width": 240.0, "height": 140.0 },
                "node_ids": ["n-auth"],
                "note": "Check retry loop",
                "deep_link_uri": "otto://canvas/sc-1@v2#region=40.0,60.0,240.0,140.0&discussion=disc-104"
            }]
        })
        .to_string();
        let incoming = serde_json::json!({
            "type": "otto-canvas",
            "format": "excalidraw",
            "source": "{\"elements\":[{\"id\":\"n-auth\"}]}"
        })
        .to_string();
        let merged = preserve_existing_region_links(incoming, &existing).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&merged).unwrap();
        let links = read_scene_region_links(&parsed);
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].version_seq, 2);
        assert_eq!(links[0].discussion_id, "disc-104");
        assert_eq!(links[0].region.x, 40.0);

        // Fast path: when existing has no region_links, incoming text is preserved verbatim.
        let raw_in = r#"{"b": 1,  "a": 2}"#.to_string();
        let fast =
            preserve_existing_region_links(raw_in.clone(), r#"{"type":"otto-canvas"}"#).unwrap();
        assert_eq!(fast, raw_in);
    }

    #[tokio::test]
    async fn region_link_binds_stable_saved_revision_and_survives_node_move_and_restore() {
        let pool = otto_state::db::test_pool().await;
        let repo = CanvasRepo::new(pool);
        let v1_doc = serde_json::json!({
            "type": "otto-canvas",
            "format": "excalidraw",
            "source": r#"{"elements":[{"id":"n1","x":40,"y":60,"width":200,"height":100}]}"#
        });
        let scene = repo
            .create(NewScene {
                workspace_id: "w1".into(),
                story_id: None,
                title: "Auth Board".into(),
                doc_json: v1_doc.to_string(),
                provider: "claude".into(),
                section: None,
                created_by: "u1".into(),
            })
            .await
            .unwrap();

        // Force-snapshot on v1 link creation (unthrottled) and bind version_id.
        let uid = "u1".to_string();
        repo.snapshot(&scene.id, "region_link", Some(&uid), None)
            .await
            .unwrap();
        let versions = repo.list_versions(&scene.id).await.unwrap();
        let v1_rev_id = versions[0].id.clone();

        let link_v1 = create_region_discussion_link_with_revision(
            "rl-1",
            &scene.id,
            1,
            Some(v1_rev_id.clone()),
            "disc-104",
            "Auth review",
            CanvasRegionBounds {
                x: 40.0,
                y: 60.0,
                width: 200.0,
                height: 100.0,
            },
            vec!["n1".into()],
            "Original v1 placement",
        )
        .unwrap();
        assert_eq!(link_v1.version_id.as_deref(), Some(v1_rev_id.as_str()));
        assert!(link_v1.deep_link_uri.contains(&format!("&rev={v1_rev_id}")));

        let mut doc_with_link = v1_doc.clone();
        doc_with_link["region_links"] = serde_json::json!([link_v1]);
        doc_with_link["region_link_seq_counter"] = serde_json::json!(1);
        repo.update(
            &scene.id,
            SceneUpdate {
                doc_json: Some(doc_with_link.to_string()),
                ..Default::default()
            },
        )
        .await
        .unwrap();

        // Move node n1 on v2 (saving without region_links preserves them and counter!).
        let v2_incoming = serde_json::json!({
            "type": "otto-canvas",
            "format": "excalidraw",
            "source": r#"{"elements":[{"id":"n1","x":500,"y":420,"width":200,"height":100}]}"#
        })
        .to_string();
        let existing_after_v1 = repo.get(&scene.id).await.unwrap().unwrap().doc_json;
        let v2_saved = preserve_existing_region_links(v2_incoming, &existing_after_v1).unwrap();
        repo.update(
            &scene.id,
            SceneUpdate {
                doc_json: Some(v2_saved),
                ..Default::default()
            },
        )
        .await
        .unwrap();

        // Restore v1 snapshot while preserving existing region_links & monotonic counter.
        let v1_snap_doc = repo
            .version_doc(&scene.id, &v1_rev_id)
            .await
            .unwrap()
            .expect("v1 snapshot must exist");
        let current_v2_doc = repo.get(&scene.id).await.unwrap().unwrap().doc_json;
        let restored = preserve_existing_region_links(v1_snap_doc, &current_v2_doc).unwrap();
        let restored_val: serde_json::Value = serde_json::from_str(&restored).unwrap();
        assert!(
            restored_val["source"]
                .as_str()
                .unwrap()
                .contains("\"x\":40"),
            "restoring v1 must bring back v1 node position x=40"
        );
        assert_eq!(read_scene_region_links(&restored_val).len(), 1);
        assert_eq!(restored_val["region_link_seq_counter"], 1);
    }
}
