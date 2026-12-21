//! Memory REST router. Paths are relative to the `/api/v1` mount point.
//! Reads require workspace `Viewer`; mutations require `Editor`.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use serde::{Deserialize, Serialize};

use otto_core::api::Problem;
use otto_core::auth::{AuthUser, RoleChecker};
use otto_core::domain::{User, WorkspaceRole};
use otto_core::{Error, Id};
use otto_state::memory::ListFilter;

use crate::service::MemoryService;
use crate::types::*;

// ---------------------------------------------------------------------------
// Context trait
// ---------------------------------------------------------------------------

/// Host-application context required by the memory router.
pub trait MemoryCtx: Send + Sync + 'static {
    fn memory(&self) -> &Arc<MemoryService>;
    fn roles(&self) -> &Arc<dyn RoleChecker>;
}

// ---------------------------------------------------------------------------
// Error → response
// ---------------------------------------------------------------------------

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
    c: &dyn MemoryCtx,
    user: &User,
    ws: &Id,
    min: WorkspaceRole,
) -> std::result::Result<(), ApiErr> {
    c.roles().check(user, ws, min).await.map_err(ApiErr)
}

// ---------------------------------------------------------------------------
// Path / query extractors
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct WsPath {
    ws: Id,
}

#[derive(Deserialize)]
struct WsIdPath {
    ws: Id,
    id: Id,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ListQ {
    collection: Option<String>,
    kind: Option<String>,
    story_id: Option<String>,
    tag: Option<String>,
    include_inactive: bool,
    limit: i64,
}

#[derive(Deserialize)]
struct RecallReq {
    story_id: String,
    #[serde(default)]
    focus: Option<String>,
    #[serde(default)]
    token_budget: usize,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct GraphQ {
    collection: Option<String>,
}

// ---------------------------------------------------------------------------
// Graph DTOs
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize)]
pub struct GraphNode {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub collection: String,
}

#[derive(Serialize, Deserialize)]
pub struct GraphData {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<MemoryLink>,
}

fn default_code_collection() -> String {
    "code".into()
}

#[derive(Deserialize)]
struct IngestTextReq {
    #[serde(default = "default_code_collection")]
    collection: String,
    path: String,
    content: String,
}

#[derive(Serialize)]
struct IngestTextResp {
    chunks: usize,
}

#[derive(Deserialize)]
struct ImportGraphReq {
    #[serde(default = "default_code_collection")]
    collection: String,
    graph: crate::ingest::GraphifyGraph,
}

#[derive(Serialize)]
struct EntityGraphResp {
    links: Vec<MemoryLink>,
    neighbors: Vec<Memory>,
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

async fn list(
    State(c): State<Arc<dyn MemoryCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsPath { ws }): Path<WsPath>,
    Query(q): Query<ListQ>,
) -> ApiResult<Json<Vec<Memory>>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Viewer).await?;
    let f = ListFilter {
        collection: q.collection,
        kind: q.kind,
        story_id: q.story_id,
        tag: q.tag,
        include_inactive: q.include_inactive,
        limit: q.limit,
        viewer: if user.is_root {
            None
        } else {
            Some(user.id.clone())
        },
    };
    Ok(Json(c.memory().list(&ws, f).await?))
}

async fn create(
    State(c): State<Arc<dyn MemoryCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsPath { ws }): Path<WsPath>,
    Json(body): Json<NewMemory>,
) -> ApiResult<Json<Memory>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Editor).await?;
    let mut v = c.memory().save(&ws, &user.id, vec![body]).await?;
    Ok(Json(v.remove(0)))
}

async fn get_one(
    State(c): State<Arc<dyn MemoryCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsIdPath { ws, id }): Path<WsIdPath>,
) -> ApiResult<Json<Memory>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Viewer).await?;
    let m = c
        .memory()
        .get_visible(&ws, &id, (!user.is_root).then_some(user.id.as_str()))
        .await?;
    Ok(Json(m))
}

async fn patch_one(
    State(c): State<Arc<dyn MemoryCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsIdPath { ws, id }): Path<WsIdPath>,
    Json(p): Json<MemoryPatch>,
) -> ApiResult<Json<Memory>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Editor).await?;
    c.memory()
        .get_visible(&ws, &id, (!user.is_root).then_some(user.id.as_str()))
        .await?;
    Ok(Json(c.memory().update(&ws, &id, p).await?))
}

async fn delete_one(
    State(c): State<Arc<dyn MemoryCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsIdPath { ws, id }): Path<WsIdPath>,
) -> ApiResult<StatusCode> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Editor).await?;
    c.memory()
        .get_visible(&ws, &id, (!user.is_root).then_some(user.id.as_str()))
        .await?;
    c.memory().forget(&ws, &id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn search(
    State(c): State<Arc<dyn MemoryCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsPath { ws }): Path<WsPath>,
    Json(mut q): Json<MemoryQuery>,
) -> ApiResult<Json<Vec<MemoryHit>>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Viewer).await?;
    q.viewer = if user.is_root {
        None
    } else {
        Some(user.id.clone())
    };
    Ok(Json(c.memory().search(&ws, q).await?))
}

async fn recall(
    State(c): State<Arc<dyn MemoryCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsPath { ws }): Path<WsPath>,
    Json(r): Json<RecallReq>,
) -> ApiResult<Json<RecallBrief>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Viewer).await?;
    let opts = RecallOpts {
        focus: r.focus,
        token_budget: r.token_budget,
        kinds: vec![],
        viewer: if user.is_root {
            None
        } else {
            Some(user.id.clone())
        },
    };
    Ok(Json(c.memory().recall_brief(&ws, &r.story_id, opts).await?))
}

async fn links(
    State(c): State<Arc<dyn MemoryCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsIdPath { ws, id }): Path<WsIdPath>,
) -> ApiResult<Json<Vec<MemoryLink>>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Viewer).await?;
    Ok(Json(
        c.memory()
            .links_visible(&ws, &id, (!user.is_root).then_some(user.id.as_str()))
            .await?,
    ))
}

async fn graph(
    State(c): State<Arc<dyn MemoryCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsPath { ws }): Path<WsPath>,
    Query(q): Query<GraphQ>,
) -> ApiResult<Json<GraphData>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Viewer).await?;
    let viewer = (!user.is_root).then_some(user.id.as_str());
    Ok(Json(
        c.memory()
            .graph_visible(&ws, q.collection.as_deref(), viewer)
            .await?,
    ))
}

async fn ingest_text(
    State(c): State<Arc<dyn MemoryCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsPath { ws }): Path<WsPath>,
    Json(req): Json<IngestTextReq>,
) -> ApiResult<Json<IngestTextResp>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Editor).await?;
    let chunks = c
        .memory()
        .ingest_text(&ws, &user.id, &req.collection, &req.path, &req.content)
        .await?;
    Ok(Json(IngestTextResp { chunks }))
}

async fn import_graph(
    State(c): State<Arc<dyn MemoryCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsPath { ws }): Path<WsPath>,
    Json(req): Json<ImportGraphReq>,
) -> ApiResult<Json<crate::ingest::ImportStats>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Editor).await?;
    Ok(Json(
        c.memory()
            .import_graph(&ws, &user.id, &req.collection, req.graph)
            .await?,
    ))
}

async fn entity_graph(
    State(c): State<Arc<dyn MemoryCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsIdPath { ws, id }): Path<WsIdPath>,
) -> ApiResult<Json<EntityGraphResp>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Viewer).await?;
    let (links, neighbors) = c
        .memory()
        .entity_graph_visible(&ws, &id, (!user.is_root).then_some(user.id.as_str()))
        .await?;
    Ok(Json(EntityGraphResp { links, neighbors }))
}

#[derive(Deserialize)]
struct ReleaseExpireReq {
    landed_release: String,
}

async fn rehearse_recall(
    State(c): State<Arc<dyn MemoryCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsPath { ws }): Path<WsPath>,
    Json(mut req): Json<crate::curate::RecallRehearsalReq>,
) -> ApiResult<Json<crate::curate::RecallRehearsalResult>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Viewer).await?;
    req.viewer = Some(user.id.clone());
    Ok(Json(c.memory().rehearse_recall(&ws, req).await?))
}

async fn nominate_canonical(
    State(c): State<Arc<dyn MemoryCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsIdPath { ws, id }): Path<WsIdPath>,
    Json(req): Json<crate::curate::NominateCanonicalReq>,
) -> ApiResult<Json<Memory>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Editor).await?;
    Ok(Json(
        c.memory()
            .nominate_canonical(&ws, &id, &user.id, req)
            .await?,
    ))
}

async fn endorse_canonical(
    State(c): State<Arc<dyn MemoryCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsIdPath { ws, id }): Path<WsIdPath>,
) -> ApiResult<Json<Memory>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Editor).await?;
    Ok(Json(
        c.memory().endorse_canonical(&ws, &id, &user.id).await?,
    ))
}

async fn mark_temporary(
    State(c): State<Arc<dyn MemoryCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsIdPath { ws, id }): Path<WsIdPath>,
    Json(req): Json<crate::curate::MarkTemporaryReq>,
) -> ApiResult<Json<Memory>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Editor).await?;
    Ok(Json(
        c.memory()
            .mark_decision_temporary(&ws, &id, &user.id, req)
            .await?,
    ))
}

async fn expire_release(
    State(c): State<Arc<dyn MemoryCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsPath { ws }): Path<WsPath>,
    Json(req): Json<ReleaseExpireReq>,
) -> ApiResult<Json<crate::curate::ReleaseExpiryReport>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Editor).await?;
    // OT-07.14: Always scope release expiry sweeps to shared records plus the
    // authenticated user's own private records (never another user's private notes).
    Ok(Json(
        c.memory()
            .expire_decisions_for_release_for_viewer(&ws, &req.landed_release, Some(&user.id))
            .await?,
    ))
}

async fn list_quarantined(
    State(c): State<Arc<dyn MemoryCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsPath { ws }): Path<WsPath>,
) -> ApiResult<Json<Vec<Memory>>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Viewer).await?;
    Ok(Json(
        c.memory().list_quarantined(&ws, Some(&user.id)).await?,
    ))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ReleaseQuarantineReq {
    code_refs: Option<Vec<crate::freshness::CodeRefSnapshot>>,
}

async fn release_quarantine(
    State(c): State<Arc<dyn MemoryCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsIdPath { ws, id }): Path<WsIdPath>,
    Json(req): Json<ReleaseQuarantineReq>,
) -> ApiResult<Json<Memory>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Editor).await?;
    c.memory()
        .get_visible(&ws, &id, Some(user.id.as_str()))
        .await?;
    Ok(Json(
        c.memory()
            .release_quarantine(&ws, &id, req.code_refs)
            .await?,
    ))
}

async fn sweep_freshness(
    State(c): State<Arc<dyn MemoryCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsPath { ws }): Path<WsPath>,
) -> ApiResult<Json<crate::freshness::QuarantineReport>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Editor).await?;
    let root = c
        .memory()
        .workspace_root_path(&ws)
        .await
        .ok_or_else(|| Error::Invalid("workspace root_path not configured".into()))?;
    Ok(Json(
        c.memory()
            .verify_and_quarantine_workspace(&ws, &root, Some(&user.id))
            .await?,
    ))
}

async fn create_scratch(
    State(c): State<Arc<dyn MemoryCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsPath { ws }): Path<WsPath>,
    Json(req): Json<crate::curate::PrivateScratchReq>,
) -> ApiResult<Json<Memory>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Viewer).await?;
    Ok(Json(
        c.memory().save_private_scratch(&ws, &user.id, req).await?,
    ))
}

async fn list_scratch(
    State(c): State<Arc<dyn MemoryCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsPath { ws }): Path<WsPath>,
) -> ApiResult<Json<Vec<Memory>>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Viewer).await?;
    Ok(Json(c.memory().list_private_scratch(&ws, &user.id).await?))
}

async fn propose_from_task(
    State(c): State<Arc<dyn MemoryCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsPath { ws }): Path<WsPath>,
    Json(req): Json<crate::curate::ProposeTaskMemoryReq>,
) -> ApiResult<Json<Memory>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Editor).await?;
    Ok(Json(
        c.memory()
            .propose_memory_from_task(&ws, &user.id, req)
            .await?,
    ))
}

async fn propose_transcript_correction(
    State(c): State<Arc<dyn MemoryCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsPath { ws }): Path<WsPath>,
    Json(req): Json<crate::curate::TranscriptCorrectionReq>,
) -> ApiResult<Json<Memory>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Editor).await?;
    Ok(Json(
        c.memory()
            .propose_correction_from_transcript(&ws, &user.id, req)
            .await?,
    ))
}

async fn accept_transcript_correction(
    State(c): State<Arc<dyn MemoryCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsIdPath { ws, id }): Path<WsIdPath>,
) -> ApiResult<Json<Memory>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Editor).await?;
    Ok(Json(
        c.memory()
            .accept_transcript_correction(&ws, &id, &user.id)
            .await?,
    ))
}

async fn reject_transcript_correction(
    State(c): State<Arc<dyn MemoryCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsIdPath { ws, id }): Path<WsIdPath>,
) -> ApiResult<Json<Memory>> {
    require(c.as_ref(), &user, &ws, WorkspaceRole::Editor).await?;
    Ok(Json(
        c.memory()
            .reject_transcript_correction(&ws, &id, &user.id)
            .await?,
    ))
}

// ---------------------------------------------------------------------------
// Router
// ---------------------------------------------------------------------------

/// Build the memory router. Paths are relative to the `/api/v1` mount point.
pub fn router(ctx: Arc<dyn MemoryCtx>) -> Router {
    Router::new()
        .route("/workspaces/{ws}/memories", get(list).post(create))
        .route(
            "/workspaces/{ws}/memories/{id}",
            get(get_one).patch(patch_one).delete(delete_one),
        )
        .route("/workspaces/{ws}/memories/{id}/links", get(links))
        .route(
            "/workspaces/{ws}/memories/{id}/canonical/nominate",
            post(nominate_canonical),
        )
        .route(
            "/workspaces/{ws}/memories/{id}/canonical/endorse",
            post(endorse_canonical),
        )
        .route(
            "/workspaces/{ws}/memories/{id}/temporary",
            post(mark_temporary),
        )
        .route(
            "/workspaces/{ws}/memories/{id}/transcript-correction/accept",
            post(accept_transcript_correction),
        )
        .route(
            "/workspaces/{ws}/memories/{id}/transcript-correction/reject",
            post(reject_transcript_correction),
        )
        .route(
            "/workspaces/{ws}/memories/{id}/quarantine/release",
            post(release_quarantine),
        )
        .route("/workspaces/{ws}/memory/search", post(search))
        .route("/workspaces/{ws}/memory/recall", post(recall))
        .route("/workspaces/{ws}/memory/rehearse", post(rehearse_recall))
        .route("/workspaces/{ws}/memory/quarantined", get(list_quarantined))
        .route(
            "/workspaces/{ws}/memory/freshness/sweep",
            post(sweep_freshness),
        )
        .route(
            "/workspaces/{ws}/memory/releases/expire",
            post(expire_release),
        )
        .route(
            "/workspaces/{ws}/memory/scratch",
            get(list_scratch).post(create_scratch),
        )
        .route(
            "/workspaces/{ws}/memory/propose-task",
            post(propose_from_task),
        )
        .route(
            "/workspaces/{ws}/memory/transcript-corrections",
            post(propose_transcript_correction),
        )
        .route("/workspaces/{ws}/memory/graph", get(graph))
        .route("/workspaces/{ws}/memory/ingest-text", post(ingest_text))
        .route("/workspaces/{ws}/memory/import-graph", post(import_graph))
        .route(
            "/workspaces/{ws}/memory/entities/{id}/graph",
            get(entity_graph),
        )
        .with_state(ctx)
}
