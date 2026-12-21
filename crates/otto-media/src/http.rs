//! Axum REST router for `otto-media`:
//!
//! 3D Generation Providers, Presets, Jobs & Workspace Export (`/api/v1/design/3d/*`):
//! - `GET    /design/3d/providers`                         (Design:View)
//! - `POST   /design/3d/providers`                         (Design:Admin + RouteClass::Admin + non-agent)
//! - `PATCH  /design/3d/providers/{id}`                    (Design:Admin + RouteClass::Admin + non-agent)
//! - `DELETE /design/3d/providers/{id}`                    (Design:Admin + RouteClass::Admin + non-agent)
//! - `POST   /design/3d/providers/{id}/test`               (Design:Admin + RouteClass::Admin + non-agent)
//! - `GET    /design/3d/presets`                           (Design:View)
//! - `POST   /design/3d/jobs`                              (Design:Edit + ws Editor)
//! - `GET    /design/3d/jobs`                              (Design:View + ws Viewer)
//! - `GET    /design/3d/jobs/{id}`                         (Design:View + ws Viewer)
//! - `POST   /design/3d/jobs/{id}/cancel`                  (Design:Edit + ws Editor)
//! - `POST   /design/3d/artifacts/{id}/export-workspace`   (Design:Edit + ws Editor)
//!
//! Built-in & Extensible TTS (`/api/v1/product/tts/*`):
//! - `GET    /product/tts/providers`                       (Product:View)
//! - `POST   /product/tts/providers`                       (Product:Admin + RouteClass::Admin + non-agent)
//! - `PATCH  /product/tts/providers/{id}`                  (Product:Admin + RouteClass::Admin + non-agent)
//! - `DELETE /product/tts/providers/{id}`                  (Product:Admin + RouteClass::Admin + non-agent)
//! - `POST   /product/tts/providers/{id}/test`             (Product:Admin + RouteClass::Admin + non-agent)
//! - `GET    /product/tts/providers/{id}/voices`           (Product:View)
//! - `POST   /product/tts/preview`                         (Product:Edit + ws Editor)
//! - `POST   /product/tts/synthesize`                      (Product:Edit + ws Editor)
//! - `GET    /product/tts/clips`                           (Product:View + ws Viewer)
//! - `GET    /product/tts/clips/{id}`                      (Product:View + ws Viewer)
//! - `GET    /product/tts/clips/{id}/audio`                (Product:View + ws Viewer)
//! - `DELETE /product/tts/clips/{id}`                      (Product:Edit + ws Editor)
//! - `POST   /product/tts/clips/{id}/export-workspace`     (Product:Edit + ws Editor)
//!
//! Sounds and music: `/product/audio/*` in [`crate::audio::http`].

use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Extension, Json, Router};
use otto_core::auth::{AuthUser, RoleChecker};
use otto_core::domain::{User, Workspace, WorkspaceRole};
use otto_core::{Error, Id};
use otto_design::DesignService;
use otto_state::WorkspacesRepo;
use serde::Deserialize;
use serde_json::json;

use crate::checkpoints::{ReconcileProviderJobReq, ResumeMedia3dJobReq};
use crate::diagnostics::{
    compare_3d_silhouettes, compare_voice_takes_matched_loudness, detect_animation_foot_sliding,
    highlight_words_without_mouth_cues, preview_model_export_transforms,
    report_mesh_and_texture_budget, track_generated_media_usage, FootKeyframe, GeneratedMediaAsset,
    Mesh3dSample, MeshAssetSpec, MeshBudgetLimits, ModelTransformSpec, SceneMediaPlacement,
    SpokenWordTiming, VoiceTakeInput,
};
use crate::productions::{AgentPick, ProductionPlanner};
use crate::service::MediaService;
use crate::types::{
    builtin_game_asset_presets, CreateMedia3dProviderReq, CreateTtsProviderReq, ExportWorkspaceReq,
    StartMedia3dJobReq, SynthesizeTtsReq, TtsVisemeCue, UpdateMedia3dProviderReq,
    UpdateTtsProviderReq,
};

/// Allow base64-encoded reference images (up to 12 MB raw ≈ 16 MB base64) + multi-modal controls.
const JOB_BODY_LIMIT: usize = 24 * 1024 * 1024;

pub trait MediaCtx: Send + Sync + 'static {
    fn media(&self) -> &Arc<MediaService>;
    fn design(&self) -> DesignService;
    fn roles(&self) -> &Arc<dyn RoleChecker>;
    fn workspaces(&self) -> &WorkspacesRepo;
    /// The planner agent turn of a production in `ws`, run as `user` with
    /// the production's `provider`, `model` and `effort` (`None`: the
    /// workspace default agent, the provider's default model, the model's
    /// default effort); a pick a session could not run is `Invalid` (the
    /// host: `productions::agent::agent_planner` on its sessions).
    fn production_planner<'a>(
        &'a self,
        ws: &'a Workspace,
        user: &'a User,
        pick: &'a AgentPick,
    ) -> otto_core::auth::BoxFuture<'a, otto_core::Result<Arc<dyn ProductionPlanner>>>;
}

impl MediaCtx for Arc<dyn MediaCtx> {
    fn media(&self) -> &Arc<MediaService> {
        (**self).media()
    }
    fn design(&self) -> DesignService {
        (**self).design()
    }
    fn roles(&self) -> &Arc<dyn RoleChecker> {
        (**self).roles()
    }
    fn workspaces(&self) -> &WorkspacesRepo {
        (**self).workspaces()
    }
    fn production_planner<'a>(
        &'a self,
        ws: &'a Workspace,
        user: &'a User,
        pick: &'a AgentPick,
    ) -> otto_core::auth::BoxFuture<'a, otto_core::Result<Arc<dyn ProductionPlanner>>> {
        (**self).production_planner(ws, user, pick)
    }
}

pub(crate) struct MediaErr(Error);

impl From<Error> for MediaErr {
    fn from(e: Error) -> Self {
        Self(e)
    }
}

impl IntoResponse for MediaErr {
    fn into_response(self) -> Response {
        let (status, code) = match &self.0 {
            Error::NotFound(_) => (StatusCode::NOT_FOUND, "not_found"),
            Error::Unauthorized => (StatusCode::UNAUTHORIZED, "unauthorized"),
            Error::Forbidden(_) => (StatusCode::FORBIDDEN, "forbidden"),
            Error::Conflict(_) => (StatusCode::CONFLICT, "conflict"),
            Error::Invalid(_) => (StatusCode::BAD_REQUEST, "invalid"),
            Error::PayloadTooLarge(_) => (StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large"),
            Error::UnsupportedMedia(_) => (StatusCode::UNSUPPORTED_MEDIA_TYPE, "unsupported_media"),
            Error::Upstream(_) => (StatusCode::BAD_GATEWAY, "upstream"),
            Error::Internal(_) => (StatusCode::INTERNAL_SERVER_ERROR, "internal"),
        };
        // A 500's detail (host paths, SQLite, Keychain) goes to the log, not the caller.
        if status == StatusCode::INTERNAL_SERVER_ERROR {
            tracing::error!("media internal error: {}", self.0);
        }
        (
            status,
            Json(json!({ "code": code, "message": self.0.public_message() })),
        )
            .into_response()
    }
}

pub(crate) type ApiResult<T> = std::result::Result<T, MediaErr>;

fn deny_if_agent(action: &str) -> Result<(), MediaErr> {
    if otto_core::auth::request_is_agent() {
        return Err(MediaErr(Error::Forbidden(format!(
            "an agent session credential cannot {action} — a person signed in to Otto must do this"
        ))));
    }
    Ok(())
}

async fn workspace_root_of(ctx: &dyn MediaCtx, workspace_id: &Id) -> ApiResult<PathBuf> {
    let ws = ctx.workspaces().get(workspace_id).await?;
    if ws.root_path.trim().is_empty() {
        return Err(Error::Invalid(format!(
            "workspace '{}' has no root_path configured for export",
            ws.name
        ))
        .into());
    }
    Ok(PathBuf::from(ws.root_path))
}

#[derive(Deserialize)]
struct IdPath {
    id: Id,
}

#[derive(Deserialize, Default)]
struct JobsQuery {
    #[serde(default)]
    workspace_id: Option<Id>,
    #[serde(default)]
    artifact_id: Option<Id>,
    #[serde(default)]
    limit: Option<i64>,
}

#[derive(Deserialize)]
struct ClipsQuery {
    workspace_id: Id,
    #[serde(default)]
    story_id: Option<Id>,
    #[serde(default)]
    artifact_id: Option<Id>,
    /// `voice` | `sound` | `music`; every kind when omitted.
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    limit: Option<i64>,
}

pub fn api_router(ctx: Arc<dyn MediaCtx>) -> Router {
    Router::new()
        // ── 3D Providers & Presets ──────────────────────────────────────────
        .route(
            "/design/3d/providers",
            get(list_3d_providers).post(create_3d_provider),
        )
        .route(
            "/design/3d/providers/{id}",
            patch(update_3d_provider).delete(delete_3d_provider),
        )
        .route("/design/3d/providers/{id}/test", post(test_3d_provider))
        .route("/design/3d/presets", get(list_3d_presets))
        // ── 3D Jobs & Artifact Workspace Export ─────────────────────────────
        .route(
            "/design/3d/jobs",
            get(list_3d_jobs)
                .post(start_3d_job)
                .layer(DefaultBodyLimit::max(JOB_BODY_LIMIT)),
        )
        .route("/design/3d/jobs/{id}", get(get_3d_job))
        .route("/design/3d/jobs/{id}/cancel", post(cancel_3d_job))
        .route(
            "/design/3d/jobs/{id}/checkpoints",
            get(get_3d_job_checkpoints),
        )
        .route(
            "/design/3d/jobs/{id}/reconcile",
            post(reconcile_3d_job_provider).layer(DefaultBodyLimit::max(JOB_BODY_LIMIT)),
        )
        .route("/design/3d/jobs/{id}/resume", post(resume_3d_job))
        .route(
            "/design/3d/artifacts/{id}/export-workspace",
            post(export_3d_artifact),
        )
        // ── 3D & Voice QA Diagnostics ───────────────────────────────────────
        .route("/design/3d/diagnostics/usage", post(diag_media_usage))
        .route("/design/3d/diagnostics/silhouette", post(diag_silhouette))
        .route("/design/3d/diagnostics/budget", post(diag_mesh_budget))
        .route(
            "/design/3d/diagnostics/export-preview",
            post(diag_export_preview),
        )
        .route("/design/3d/diagnostics/foot-slide", post(diag_foot_slide))
        .route(
            "/product/tts/diagnostics/loudness",
            post(diag_voice_loudness),
        )
        .route(
            "/product/tts/diagnostics/viseme-coverage",
            post(diag_viseme_coverage),
        )
        // ── TTS Providers, Voices, Synthesis & Clips ────────────────────────
        .route(
            "/product/tts/providers",
            get(list_tts_providers).post(create_tts_provider),
        )
        .route(
            "/product/tts/providers/{id}",
            patch(update_tts_provider).delete(delete_tts_provider),
        )
        .route("/product/tts/providers/{id}/test", post(test_tts_provider))
        .route("/product/tts/providers/{id}/voices", get(list_tts_voices))
        .route("/product/tts/preview", post(preview_tts))
        .route("/product/tts/synthesize", post(synthesize_tts))
        .route("/product/tts/clips", get(list_tts_clips))
        .route(
            "/product/tts/clips/{id}",
            get(get_tts_clip).delete(delete_tts_clip),
        )
        .route("/product/tts/clips/{id}/audio", get(serve_tts_clip_audio))
        .route(
            "/product/tts/clips/{id}/export-workspace",
            post(export_tts_clip),
        )
        .merge(crate::productions::http::router())
        .merge(crate::audio::http::router())
        .with_state(ctx)
}

// ---------------------------------------------------------------------------
// 3D Provider Handlers
// ---------------------------------------------------------------------------

async fn list_3d_providers(
    State(ctx): State<Arc<dyn MediaCtx>>,
    Extension(AuthUser(_user)): Extension<AuthUser>,
) -> ApiResult<Response> {
    let list = ctx.media().list_3d_providers().await?;
    Ok(Json(list).into_response())
}

async fn create_3d_provider(
    State(ctx): State<Arc<dyn MediaCtx>>,
    Extension(AuthUser(_user)): Extension<AuthUser>,
    Json(req): Json<CreateMedia3dProviderReq>,
) -> ApiResult<Response> {
    deny_if_agent("register 3D generation providers")?;
    let p = ctx.media().create_3d_provider(req).await?;
    Ok((StatusCode::CREATED, Json(p)).into_response())
}

async fn update_3d_provider(
    State(ctx): State<Arc<dyn MediaCtx>>,
    Extension(AuthUser(_user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
    Json(req): Json<UpdateMedia3dProviderReq>,
) -> ApiResult<Response> {
    deny_if_agent("modify 3D generation providers")?;
    let p = ctx.media().update_3d_provider(&id, req).await?;
    Ok(Json(p).into_response())
}

async fn delete_3d_provider(
    State(ctx): State<Arc<dyn MediaCtx>>,
    Extension(AuthUser(_user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
) -> ApiResult<Response> {
    deny_if_agent("delete 3D generation providers")?;
    ctx.media().delete_3d_provider(&id).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn test_3d_provider(
    State(ctx): State<Arc<dyn MediaCtx>>,
    Extension(AuthUser(_user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
) -> ApiResult<Response> {
    deny_if_agent("test 3D generation providers")?;
    let res = ctx.media().test_3d_provider(&id).await?;
    Ok(Json(res).into_response())
}

async fn list_3d_presets(Extension(AuthUser(_user)): Extension<AuthUser>) -> Response {
    Json(builtin_game_asset_presets()).into_response()
}

// ---------------------------------------------------------------------------
// 3D Jobs & Workspace Export Handlers
// ---------------------------------------------------------------------------

async fn start_3d_job(
    State(ctx): State<Arc<dyn MediaCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<StartMedia3dJobReq>,
) -> ApiResult<Response> {
    ctx.roles()
        .check(&user, &req.workspace_id, WorkspaceRole::Editor)
        .await?;
    let ws_root = if req.export_relative_path.is_some() {
        Some(workspace_root_of(&ctx, &req.workspace_id).await?)
    } else {
        None
    };
    let job = ctx.media().start_3d_job(req, &user.id, ws_root).await?;
    Ok((StatusCode::ACCEPTED, Json(job)).into_response())
}

async fn list_3d_jobs(
    State(ctx): State<Arc<dyn MediaCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(q): Query<JobsQuery>,
) -> ApiResult<Response> {
    if let Some(ws) = q.workspace_id.as_ref().filter(|s| !s.trim().is_empty()) {
        ctx.roles().check(&user, ws, WorkspaceRole::Viewer).await?;
        let jobs = ctx
            .media()
            .store()
            .list_3d_jobs(Some(ws), q.artifact_id.as_deref(), q.limit.unwrap_or(50))
            .await?;
        return Ok(Json(jobs).into_response());
    }
    if let Some(aid) = q.artifact_id.as_deref().filter(|s| !s.trim().is_empty()) {
        let a = ctx.design().store().require_artifact(aid).await?;
        ctx.roles()
            .check(&user, &a.workspace_id, WorkspaceRole::Viewer)
            .await?;
        let jobs = ctx
            .media()
            .store()
            .list_3d_jobs(Some(&a.workspace_id), Some(aid), q.limit.unwrap_or(50))
            .await?;
        return Ok(Json(jobs).into_response());
    }
    // Without filter: return only jobs from workspaces this user can view.
    // Memoize per-workspace RBAC checks so N jobs in one workspace do 1 check.
    let all = ctx
        .media()
        .store()
        .list_3d_jobs(None, None, q.limit.unwrap_or(50))
        .await?;
    let mut allowed_ws: std::collections::HashMap<Id, bool> = std::collections::HashMap::new();
    let mut visible = Vec::with_capacity(all.len());
    for job in all {
        let ok = if let Some(&cached) = allowed_ws.get(&job.workspace_id) {
            cached
        } else {
            let res = ctx
                .roles()
                .check(&user, &job.workspace_id, WorkspaceRole::Viewer)
                .await
                .is_ok();
            allowed_ws.insert(job.workspace_id.clone(), res);
            res
        };
        if ok {
            visible.push(job);
        }
    }
    Ok(Json(visible).into_response())
}

async fn get_3d_job(
    State(ctx): State<Arc<dyn MediaCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
) -> ApiResult<Response> {
    let job = ctx.media().store().require_3d_job(&id).await?;
    ctx.roles()
        .check(&user, &job.workspace_id, WorkspaceRole::Viewer)
        .await?;
    Ok(Json(job).into_response())
}

async fn cancel_3d_job(
    State(ctx): State<Arc<dyn MediaCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
) -> ApiResult<Response> {
    let job = ctx.media().store().require_3d_job(&id).await?;
    ctx.roles()
        .check(&user, &job.workspace_id, WorkspaceRole::Editor)
        .await?;
    let updated = ctx.media().cancel_3d_job(&id).await?;
    Ok(Json(updated).into_response())
}

async fn get_3d_job_checkpoints(
    State(ctx): State<Arc<dyn MediaCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
) -> ApiResult<Response> {
    let job = ctx.media().store().require_3d_job(&id).await?;
    ctx.roles()
        .check(&user, &job.workspace_id, WorkspaceRole::Viewer)
        .await?;
    let ledger = ctx.media().get_3d_job_checkpoints(&id).await?;
    Ok(Json(ledger).into_response())
}

async fn reconcile_3d_job_provider(
    State(ctx): State<Arc<dyn MediaCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
    Json(req): Json<ReconcileProviderJobReq>,
) -> ApiResult<Response> {
    let job = ctx.media().store().require_3d_job(&id).await?;
    ctx.roles()
        .check(&user, &job.workspace_id, WorkspaceRole::Editor)
        .await?;
    let cp = ctx.media().reconcile_3d_job_provider(&id, req).await?;
    Ok(Json(cp).into_response())
}

async fn resume_3d_job(
    State(ctx): State<Arc<dyn MediaCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
    body: Option<Json<ResumeMedia3dJobReq>>,
) -> ApiResult<Response> {
    let job = ctx.media().store().require_3d_job(&id).await?;
    ctx.roles()
        .check(&user, &job.workspace_id, WorkspaceRole::Editor)
        .await?;
    let req = body.map(|b| b.0).unwrap_or_default();
    let prior_ledger = ctx.media().get_3d_job_checkpoints(&id).await.ok();
    let needs_export = req.export_relative_path.is_some()
        || job.exported_path.is_some()
        || prior_ledger
            .as_ref()
            .and_then(|l| l.requested_export_path.as_ref())
            .is_some();
    let ws_root = if needs_export {
        workspace_root_of(&ctx, &job.workspace_id).await.ok()
    } else {
        None
    };
    let resumed = ctx
        .media()
        .resume_3d_job(&id, req, &user.id, ws_root)
        .await?;
    Ok((StatusCode::ACCEPTED, Json(resumed)).into_response())
}

async fn export_3d_artifact(
    State(ctx): State<Arc<dyn MediaCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
    Json(req): Json<ExportWorkspaceReq>,
) -> ApiResult<Response> {
    let artifact = ctx.design().store().require_artifact(&id).await?;
    ctx.roles()
        .check(&user, &artifact.workspace_id, WorkspaceRole::Editor)
        .await?;
    let ws_root = workspace_root_of(&ctx, &artifact.workspace_id).await?;
    let res = ctx
        .media()
        .export_3d_artifact_to_workspace(
            &id,
            &ws_root,
            &req.relative_path,
            req.version_id.as_deref(),
            req.overwrite,
        )
        .await?;
    Ok(Json(res).into_response())
}

// ---------------------------------------------------------------------------
// TTS Provider, Voice, Synthesis & Clip Handlers
// ---------------------------------------------------------------------------

async fn list_tts_providers(
    State(ctx): State<Arc<dyn MediaCtx>>,
    Extension(AuthUser(_user)): Extension<AuthUser>,
) -> ApiResult<Response> {
    let list = ctx.media().list_tts_providers().await?;
    Ok(Json(list).into_response())
}

async fn create_tts_provider(
    State(ctx): State<Arc<dyn MediaCtx>>,
    Extension(AuthUser(_user)): Extension<AuthUser>,
    Json(req): Json<CreateTtsProviderReq>,
) -> ApiResult<Response> {
    deny_if_agent("register TTS providers")?;
    let p = ctx.media().create_tts_provider(req).await?;
    Ok((StatusCode::CREATED, Json(p)).into_response())
}

async fn update_tts_provider(
    State(ctx): State<Arc<dyn MediaCtx>>,
    Extension(AuthUser(_user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
    Json(req): Json<UpdateTtsProviderReq>,
) -> ApiResult<Response> {
    deny_if_agent("modify TTS providers")?;
    let p = ctx.media().update_tts_provider(&id, req).await?;
    Ok(Json(p).into_response())
}

async fn delete_tts_provider(
    State(ctx): State<Arc<dyn MediaCtx>>,
    Extension(AuthUser(_user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
) -> ApiResult<Response> {
    deny_if_agent("delete TTS providers")?;
    ctx.media().delete_tts_provider(&id).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn test_tts_provider(
    State(ctx): State<Arc<dyn MediaCtx>>,
    Extension(AuthUser(_user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
) -> ApiResult<Response> {
    deny_if_agent("test TTS providers")?;
    let res = ctx.media().test_tts_provider(&id).await?;
    Ok(Json(res).into_response())
}

async fn list_tts_voices(
    State(ctx): State<Arc<dyn MediaCtx>>,
    Extension(AuthUser(_user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
) -> ApiResult<Response> {
    let voices = ctx.media().list_tts_voices(&id).await?;
    Ok(Json(voices).into_response())
}

async fn preview_tts(
    State(ctx): State<Arc<dyn MediaCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<SynthesizeTtsReq>,
) -> ApiResult<Response> {
    ctx.roles()
        .check(&user, &req.workspace_id, WorkspaceRole::Editor)
        .await?;
    let (mime, bytes) = ctx.media().preview_tts(req).await?;
    Ok(Response::builder()
        .header(header::CONTENT_TYPE, mime)
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .body(Body::from(bytes))
        .map_err(|e| Error::Internal(format!("build audio preview: {e}")))?)
}

async fn synthesize_tts(
    State(ctx): State<Arc<dyn MediaCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<SynthesizeTtsReq>,
) -> ApiResult<Response> {
    ctx.roles()
        .check(&user, &req.workspace_id, WorkspaceRole::Editor)
        .await?;
    let clip = ctx.media().synthesize_tts(req, &user.id).await?;
    Ok((StatusCode::CREATED, Json(clip)).into_response())
}

async fn list_tts_clips(
    State(ctx): State<Arc<dyn MediaCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(q): Query<ClipsQuery>,
) -> ApiResult<Response> {
    ctx.roles()
        .check(&user, &q.workspace_id, WorkspaceRole::Viewer)
        .await?;
    let clips = ctx
        .media()
        .store()
        .list_tts_clips(
            &q.workspace_id,
            q.story_id.as_deref(),
            q.artifact_id.as_deref(),
            q.kind.as_deref(),
            q.limit.unwrap_or(100),
        )
        .await?;
    Ok(Json(clips).into_response())
}

async fn get_tts_clip(
    State(ctx): State<Arc<dyn MediaCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
) -> ApiResult<Response> {
    let rec = ctx.media().store().require_tts_clip(&id).await?;
    ctx.roles()
        .check(&user, &rec.clip.workspace_id, WorkspaceRole::Viewer)
        .await?;
    Ok(Json(rec.clip).into_response())
}

/// Parse a single HTTP `Range: bytes=start-end` header against `total` bytes.
/// Returns `Some(Ok((start, end_inclusive)))`, `Some(Err(()))` when the range is
/// unsatisfiable (`416`), or `None` when no valid single byte range is requested.
fn parse_byte_range(
    header_val: &str,
    total: usize,
) -> Option<std::result::Result<(usize, usize), ()>> {
    let spec = header_val.trim().strip_prefix("bytes=")?;
    // Multi-range requests fall back to full 200 response.
    if spec.contains(',') {
        return None;
    }
    let (start_s, end_s) = spec.split_once('-')?;
    let start_s = start_s.trim();
    let end_s = end_s.trim();
    if total == 0 {
        return Some(Err(()));
    }
    if start_s.is_empty() {
        let suffix: usize = end_s.parse().ok()?;
        if suffix == 0 {
            return Some(Err(()));
        }
        let start = total.saturating_sub(suffix);
        return Some(Ok((start, total - 1)));
    }
    let start: usize = start_s.parse().ok()?;
    if start >= total {
        return Some(Err(()));
    }
    let end = if end_s.is_empty() {
        total - 1
    } else {
        end_s.parse::<usize>().ok()?.min(total - 1)
    };
    if start > end {
        return Some(Err(()));
    }
    Some(Ok((start, end)))
}

async fn serve_tts_clip_audio(
    State(ctx): State<Arc<dyn MediaCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
    headers: axum::http::HeaderMap,
) -> ApiResult<Response> {
    let rec = ctx.media().store().require_tts_clip(&id).await?;
    ctx.roles()
        .check(&user, &rec.clip.workspace_id, WorkspaceRole::Viewer)
        .await?;
    let etag = format!("\"clip-{}-{}\"", rec.clip.id, rec.clip.size_bytes);
    if headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(',').any(|t| {
                let s = t.trim().strip_prefix("W/").unwrap_or(t.trim());
                s == "*" || s == etag
            })
        })
    {
        let resp = Response::builder()
            .status(StatusCode::NOT_MODIFIED)
            .header(header::ETAG, &etag)
            .header(header::CACHE_CONTROL, "private, max-age=3600, immutable")
            .body(Body::empty())
            .map_err(|e| Error::Internal(format!("build audio 304 response: {e}")))?;
        return Ok(resp);
    }
    let bytes = ctx.media().read_tts_clip_bytes(&rec).await?;
    let total = bytes.len();
    if let Some(range_hdr) = headers.get(header::RANGE).and_then(|v| v.to_str().ok()) {
        if let Some(parsed) = parse_byte_range(range_hdr, total) {
            return match parsed {
                Ok((start, end)) => {
                    let slice = bytes[start..=end].to_vec();
                    let resp = Response::builder()
                        .status(StatusCode::PARTIAL_CONTENT)
                        .header(header::CONTENT_TYPE, &rec.clip.mime)
                        .header(header::ACCEPT_RANGES, "bytes")
                        .header(
                            header::CONTENT_RANGE,
                            format!("bytes {start}-{end}/{total}"),
                        )
                        .header(header::CONTENT_LENGTH, slice.len())
                        .header(header::ETAG, &etag)
                        .header(header::CACHE_CONTROL, "private, max-age=3600, immutable")
                        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
                        .body(Body::from(slice))
                        .map_err(|e| Error::Internal(format!("build audio 206 response: {e}")))?;
                    Ok(resp)
                }
                Err(()) => {
                    let resp = Response::builder()
                        .status(StatusCode::RANGE_NOT_SATISFIABLE)
                        .header(header::CONTENT_RANGE, format!("bytes */{total}"))
                        .body(Body::empty())
                        .map_err(|e| Error::Internal(format!("build audio 416 response: {e}")))?;
                    Ok(resp)
                }
            };
        }
    }
    let resp = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, &rec.clip.mime)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_LENGTH, total)
        .header(header::ETAG, &etag)
        .header(header::CACHE_CONTROL, "private, max-age=3600, immutable")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .body(Body::from(bytes))
        .map_err(|e| Error::Internal(format!("build audio response: {e}")))?;
    Ok(resp)
}

async fn delete_tts_clip(
    State(ctx): State<Arc<dyn MediaCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
) -> ApiResult<Response> {
    let rec = ctx.media().store().require_tts_clip(&id).await?;
    ctx.roles()
        .check(&user, &rec.clip.workspace_id, WorkspaceRole::Editor)
        .await?;
    ctx.media().delete_tts_clip(&id).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn export_tts_clip(
    State(ctx): State<Arc<dyn MediaCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
    Json(req): Json<ExportWorkspaceReq>,
) -> ApiResult<Response> {
    let rec = ctx.media().store().require_tts_clip(&id).await?;
    ctx.roles()
        .check(&user, &rec.clip.workspace_id, WorkspaceRole::Editor)
        .await?;
    let ws_root = workspace_root_of(&ctx, &rec.clip.workspace_id).await?;
    let res = ctx
        .media()
        .export_tts_clip_to_workspace(&rec, &ws_root, &req.relative_path, req.overwrite)
        .await?;
    Ok(Json(res).into_response())
}

// ---------------------------------------------------------------------------
// 3D & Voice QA Diagnostics routes (OT-34.16 .. OT-34.22)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct DiagUsageReq {
    workspace_id: Id,
    assets: Vec<GeneratedMediaAsset>,
    placements: Vec<SceneMediaPlacement>,
}

async fn diag_media_usage(
    State(ctx): State<Arc<dyn MediaCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<DiagUsageReq>,
) -> ApiResult<Response> {
    ctx.roles()
        .check(&user, &req.workspace_id, WorkspaceRole::Viewer)
        .await?;
    Ok(Json(track_generated_media_usage(&req.assets, &req.placements)).into_response())
}

#[derive(Deserialize)]
struct DiagSilhouetteReq {
    workspace_id: Id,
    left: Mesh3dSample,
    right: Mesh3dSample,
    #[serde(default = "default_grid_res")]
    grid_res: usize,
}

fn default_grid_res() -> usize {
    32
}

async fn diag_silhouette(
    State(ctx): State<Arc<dyn MediaCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<DiagSilhouetteReq>,
) -> ApiResult<Response> {
    ctx.roles()
        .check(&user, &req.workspace_id, WorkspaceRole::Viewer)
        .await?;
    Ok(Json(compare_3d_silhouettes(&req.left, &req.right, req.grid_res)).into_response())
}

#[derive(Deserialize)]
struct DiagBudgetReq {
    workspace_id: Id,
    assets: Vec<MeshAssetSpec>,
    limits: MeshBudgetLimits,
}

async fn diag_mesh_budget(
    State(ctx): State<Arc<dyn MediaCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<DiagBudgetReq>,
) -> ApiResult<Response> {
    ctx.roles()
        .check(&user, &req.workspace_id, WorkspaceRole::Viewer)
        .await?;
    Ok(Json(report_mesh_and_texture_budget(&req.assets, &req.limits)).into_response())
}

#[derive(Deserialize)]
struct DiagExportPreviewReq {
    workspace_id: Id,
    version_seq: i64,
    source: ModelTransformSpec,
    target_preset: String,
    target: ModelTransformSpec,
}

async fn diag_export_preview(
    State(ctx): State<Arc<dyn MediaCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<DiagExportPreviewReq>,
) -> ApiResult<Response> {
    ctx.roles()
        .check(&user, &req.workspace_id, WorkspaceRole::Viewer)
        .await?;
    Ok(Json(preview_model_export_transforms(
        req.version_seq,
        &req.source,
        &req.target_preset,
        &req.target,
    ))
    .into_response())
}

#[derive(Deserialize)]
struct DiagFootSlideReq {
    workspace_id: Id,
    version_seq: i64,
    keyframes: Vec<FootKeyframe>,
    #[serde(default)]
    ground_y: f64,
    #[serde(default = "default_contact_tol")]
    contact_height_tol: f64,
    #[serde(default = "default_max_slide")]
    max_slide_speed_mps: f64,
}

fn default_contact_tol() -> f64 {
    0.05
}
fn default_max_slide() -> f64 {
    0.08
}

async fn diag_foot_slide(
    State(ctx): State<Arc<dyn MediaCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<DiagFootSlideReq>,
) -> ApiResult<Response> {
    ctx.roles()
        .check(&user, &req.workspace_id, WorkspaceRole::Viewer)
        .await?;
    Ok(Json(detect_animation_foot_sliding(
        req.version_seq,
        &req.keyframes,
        req.ground_y,
        req.contact_height_tol,
        req.max_slide_speed_mps,
    ))
    .into_response())
}

#[derive(Deserialize)]
struct DiagLoudnessReq {
    workspace_id: Id,
    take_a: VoiceTakeInput,
    take_b: VoiceTakeInput,
    #[serde(default = "default_target_lufs")]
    target_lufs: f64,
}

fn default_target_lufs() -> f64 {
    -16.0
}

async fn diag_voice_loudness(
    State(ctx): State<Arc<dyn MediaCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<DiagLoudnessReq>,
) -> ApiResult<Response> {
    ctx.roles()
        .check(&user, &req.workspace_id, WorkspaceRole::Viewer)
        .await?;
    Ok(Json(compare_voice_takes_matched_loudness(
        &req.take_a,
        &req.take_b,
        req.target_lufs,
    ))
    .into_response())
}

#[derive(Deserialize)]
struct DiagVisemeCoverageReq {
    workspace_id: Id,
    version_seq: i64,
    words: Vec<SpokenWordTiming>,
    cues: Vec<TtsVisemeCue>,
    #[serde(default = "default_min_overlap")]
    min_overlap_sec: f64,
}

fn default_min_overlap() -> f64 {
    0.02
}

async fn diag_viseme_coverage(
    State(ctx): State<Arc<dyn MediaCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<DiagVisemeCoverageReq>,
) -> ApiResult<Response> {
    ctx.roles()
        .check(&user, &req.workspace_id, WorkspaceRole::Viewer)
        .await?;
    Ok(Json(highlight_words_without_mouth_cues(
        req.version_seq,
        &req.words,
        &req.cues,
        req.min_overlap_sec,
    ))
    .into_response())
}
