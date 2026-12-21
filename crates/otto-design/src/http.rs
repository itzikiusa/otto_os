//! Design Hall REST router + handlers (`/api/v1/design/…`, see
//! `docs/contracts/api.md` § Design Hall).
//!
//! Every route is flat `/design/…`: collection creates carry `workspace_id`
//! in the body, item routes resolve the workspace from the row. Reads need
//! workspace `Viewer`, writes `Editor`, hard deletes `Admin`; list/search
//! results are filtered to the workspaces the caller can view (root: all).
//! The `Feature::Design` axis (View / Edit, Admin for `/design/admin/*`) is
//! enforced upstream by the server's deny-by-default policy middleware.

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Extension, Json, Router};
use otto_core::auth::{AuthUser, RoleChecker};
use otto_core::domain::{User, WorkspaceRole};
use otto_core::{Error, Id};
use serde::Deserialize;
use serde_json::Value;

use crate::service::{
    bound_json, clean_title, decode_content, merge_meta, Author, CreateInput, DesignService,
    SaveOpts, MAX_META_BYTES,
};
use crate::store::{stamp, ArtifactFilter, NewProject};
use crate::types::*;

/// JSON bodies that may carry content (base64 inflates the 25 MB raw cap).
const CONTENT_BODY_LIMIT: usize = 40 * 1024 * 1024;
/// PATCH bodies may carry a ≤ 2 MB PNG thumbnail as base64.
const PATCH_BODY_LIMIT: usize = 4 * 1024 * 1024;
/// `PUT …/thumbnail` takes the raw image (≤ 2 MB; the service says why).
const THUMB_BODY_LIMIT: usize = crate::service::MAX_THUMB_BYTES + 64 * 1024;

// ---------------------------------------------------------------------------
// Context trait
// ---------------------------------------------------------------------------

/// Host-application context required by the design router.
pub trait DesignCtx: Send + Sync + 'static {
    /// A (cheap) service handle bound to the host's pool, data dir and event bus.
    fn design(&self) -> DesignService;
    fn roles(&self) -> &Arc<dyn RoleChecker>;
    /// Deep, host-owned format validation run on every content write (e.g.
    /// otto-server validates `scene3d` against its schema). The cheap checks
    /// in `format::validate` always run too.
    fn validate_content(&self, _format: &str, _bytes: &[u8]) -> otto_core::Result<()> {
        Ok(())
    }
    /// Batch-resolve every workspace ID the non-root caller may view in 1 SQL
    /// query (`WorkspacesRepo::ids_for_role`), replacing per-workspace serial
    /// `roles().check(...)` loops on lobby/search requests. Hosts with custom
    /// non-DB `RoleChecker` stubs may return `Ok(None)` to fall back to
    /// per-workspace checks.
    fn visible_workspaces<'a>(
        &'a self,
        user: &'a User,
        svc: &'a DesignService,
    ) -> otto_core::auth::BoxFuture<'a, otto_core::Result<Option<Vec<Id>>>> {
        Box::pin(async move {
            let ids = otto_state::WorkspacesRepo::new(svc.store().pool().clone())
                .ids_for_role(user, WorkspaceRole::Viewer)
                .await?;
            Ok(Some(ids))
        })
    }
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
        // `crate::mirror::problem`: the usual `{code, message}`, plus the
        // stable `mirrored` code of a write refused on a mirrored artifact.
        (status, Json(crate::mirror::problem(&self.0))).into_response()
    }
}

type ApiResult<T> = std::result::Result<T, ApiErr>;

// ---------------------------------------------------------------------------
// Extractors
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct IdPath {
    id: Id,
}

#[derive(Deserialize)]
struct VersionPath {
    id: Id,
    v: String,
}

#[derive(Deserialize)]
struct LinkPath {
    id: Id,
    link_id: Id,
}

#[derive(Deserialize, Default)]
struct ProjectListQuery {
    #[serde(default)]
    workspace_id: Option<Id>,
    #[serde(default)]
    include_archived: Option<bool>,
}

#[derive(Deserialize, Default)]
struct DetailQuery {
    #[serde(default)]
    content: Option<bool>,
    #[serde(default)]
    version: Option<String>,
}

#[derive(Deserialize, Default)]
struct HardQuery {
    #[serde(default)]
    hard: Option<bool>,
}

/// Filters shared by `GET /design/artifacts` and `GET /design/search`.
#[derive(Deserialize, Default)]
struct ArtifactQuery {
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    workspace_id: Option<Id>,
    #[serde(default)]
    project_id: Option<Id>,
    #[serde(default)]
    studio: Option<String>,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    story_id: Option<Id>,
    #[serde(default)]
    include_children: Option<bool>,
    #[serde(default)]
    author_kind: Option<String>,
    /// `product_attachment` | `canvas_scene`: only mirrors of that source kind.
    #[serde(default)]
    source_kind: Option<String>,
    /// With `source_kind`: the mirror of that one scene / attachment.
    #[serde(default)]
    source_id: Option<Id>,
    #[serde(default)]
    since: Option<String>,
    #[serde(default)]
    until: Option<String>,
    #[serde(default)]
    include_archived: Option<bool>,
    #[serde(default)]
    limit: Option<i64>,
    #[serde(default)]
    offset: Option<i64>,
    /// Keyset page of `GET /design/artifacts`: `<updated_at>|<id>` of the
    /// previous page's last row (also sent back as `X-Next-Cursor`).
    #[serde(default)]
    cursor: Option<String>,
}

#[derive(Deserialize, Default)]
struct VersionListQuery {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    limit: Option<i64>,
    #[serde(default)]
    offset: Option<i64>,
}

#[derive(Deserialize, Default)]
struct LinksQuery {
    /// `out` (Uses) | `in` (Used in) | `both` (default).
    #[serde(default)]
    dir: Option<String>,
}

/// `GET /design/links` — links of many artifacts at once.
#[derive(Deserialize, Default)]
struct BulkLinksQuery {
    /// Comma-separated artifact ids (1..=[`MAX_BULK_LINK_IDS`]).
    #[serde(default)]
    artifact_ids: Option<String>,
    /// `out` | `in` | `both` (default).
    #[serde(default)]
    dir: Option<String>,
}

/// Id cap of one `GET /design/links` call.
const MAX_BULK_LINK_IDS: usize = 100;

#[derive(Deserialize, Default)]
struct SignalListQuery {
    #[serde(default)]
    workspace_id: Option<Id>,
    #[serde(default)]
    artifact_id: Option<Id>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    since: Option<String>,
    #[serde(default)]
    ids: Option<String>,
    #[serde(default)]
    limit: Option<i64>,
    #[serde(default)]
    offset: Option<i64>,
}

// ---------------------------------------------------------------------------
// Router
// ---------------------------------------------------------------------------

/// Build the design router. Paths are relative to the `/api/v1` mount point.
pub fn router(ctx: Arc<dyn DesignCtx>) -> Router {
    Router::new()
        .route("/design/projects", get(list_projects).post(create_project))
        .route(
            "/design/projects/{id}",
            get(get_project)
                .patch(update_project)
                .delete(delete_project),
        )
        .route(
            "/design/artifacts",
            get(list_artifacts)
                .post(create_artifact)
                .layer(DefaultBodyLimit::max(CONTENT_BODY_LIMIT)),
        )
        .route(
            "/design/artifacts/{id}",
            get(get_artifact)
                .patch(update_artifact)
                .delete(delete_artifact)
                .layer(DefaultBodyLimit::max(PATCH_BODY_LIMIT)),
        )
        .route(
            "/design/artifacts/{id}/content",
            get(get_content)
                .put(put_content)
                .layer(DefaultBodyLimit::max(CONTENT_BODY_LIMIT)),
        )
        .route(
            "/design/artifacts/{id}/thumbnail",
            get(get_thumbnail)
                .put(put_thumbnail)
                .layer(DefaultBodyLimit::max(THUMB_BODY_LIMIT)),
        )
        .route(
            "/design/artifacts/{id}/versions",
            get(list_versions)
                .post(commit_version)
                .layer(DefaultBodyLimit::max(CONTENT_BODY_LIMIT)),
        )
        .route(
            "/design/artifacts/{id}/versions/{v}/content",
            get(version_content),
        )
        .route(
            "/design/artifacts/{id}/versions/{v}/restore",
            post(restore_version),
        )
        .route("/design/artifacts/{id}/approve", post(approve))
        .route("/design/artifacts/{id}/adopt", post(adopt))
        .route(
            "/design/artifacts/{id}/links",
            get(list_links).post(create_link),
        )
        .route(
            "/design/artifacts/{id}/links/{link_id}",
            delete(delete_link),
        )
        .route("/design/links", get(bulk_links))
        .route("/design/search", get(search))
        .route("/design/signals", get(list_signals).post(create_signal))
        .route("/design/admin/import", post(run_import))
        .route("/design/admin/prune", post(prune))
        .route("/design/admin/storage", get(storage))
        .route("/design/admin/auto-tidy", put(set_auto_tidy))
        .merge(crate::brand::http::routes())
        .merge(crate::comments::http::routes())
        .merge(crate::site::http::routes())
        .merge(crate::trace::routes())
        .merge(crate::evidence::routes())
        .merge(crate::review_tools::routes())
        .merge(crate::design_checks::routes())
        .with_state(ctx)
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// The workspaces the caller may see: `Some([ws])` when one is requested
/// (checked), `None` for root (no filter), else every known workspace the
/// caller is a viewer of.
async fn visible(
    ctx: &Arc<dyn DesignCtx>,
    svc: &DesignService,
    user: &User,
    requested: Option<&Id>,
) -> ApiResult<Option<Vec<Id>>> {
    if let Some(ws) = requested {
        ctx.roles().check(user, ws, WorkspaceRole::Viewer).await?;
        return Ok(Some(vec![ws.clone()]));
    }
    if user.is_root {
        return Ok(None);
    }
    if let Some(ids) = ctx.visible_workspaces(user, svc).await? {
        return Ok(Some(ids));
    }
    let mut out = Vec::new();
    for ws in svc.store().known_workspaces().await? {
        if ctx
            .roles()
            .check(user, &ws, WorkspaceRole::Viewer)
            .await
            .is_ok()
        {
            out.push(ws);
        }
    }
    Ok(Some(out))
}

async fn load_artifact(
    ctx: &Arc<dyn DesignCtx>,
    svc: &DesignService,
    user: &User,
    id: &str,
    role: WorkspaceRole,
) -> ApiResult<DesignArtifact> {
    let a = svc.store().require_artifact(id).await?;
    ctx.roles().check(user, &a.workspace_id, role).await?;
    Ok(a)
}

async fn load_project(
    ctx: &Arc<dyn DesignCtx>,
    svc: &DesignService,
    user: &User,
    id: &str,
    role: WorkspaceRole,
) -> ApiResult<DesignProject> {
    let p = svc
        .store()
        .get_project(id)
        .await?
        .ok_or_else(|| Error::NotFound(format!("design project {id}")))?;
    ctx.roles().check(user, &p.workspace_id, role).await?;
    Ok(p)
}

/// Normalize an RFC 3339 query bound to the storage format.
fn norm_time(t: Option<String>) -> ApiResult<Option<String>> {
    match t.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(s) => chrono::DateTime::parse_from_rfc3339(&s)
            .map(|d| Some(stamp(d.with_timezone(&chrono::Utc))))
            .map_err(|e| ApiErr(Error::Invalid(format!("bad timestamp {s:?}: {e}")))),
    }
}

fn filter_from(
    q: ArtifactQuery,
    workspaces: Option<Vec<Id>>,
    default_limit: i64,
) -> ApiResult<ArtifactFilter> {
    if let Some(s) = &q.status {
        if !one_of(STATUSES, s) {
            return Err(ApiErr(Error::Invalid(format!("unknown status {s:?}"))));
        }
    }
    if let Some(k) = &q.source_kind {
        if !one_of(
            &[
                crate::import::SOURCE_ATTACHMENT,
                crate::import::SOURCE_SCENE,
            ],
            k,
        ) {
            return Err(ApiErr(Error::Invalid(format!(
                "source_kind must be product_attachment | canvas_scene, not {k:?}"
            ))));
        }
    }
    Ok(ArtifactFilter {
        workspaces,
        project_id: q.project_id,
        studio: q.studio,
        format: q.format,
        status: q.status,
        story_id: q.story_id,
        include_children: q.include_children.unwrap_or(false),
        author_kind: q.author_kind,
        source_kind: q.source_kind,
        source_id: q.source_id,
        since: norm_time(q.since)?,
        until: norm_time(q.until)?,
        include_archived: q.include_archived.unwrap_or(false),
        limit: q.limit.unwrap_or(default_limit),
        offset: q.offset.unwrap_or(0),
        cursor: match q.cursor.as_deref().map(str::trim) {
            Some(c) if !c.is_empty() => Some(crate::store::parse_cursor(c)?),
            _ => None,
        },
    })
}

/// Does `If-None-Match` already name `sha` (or `*`)? Weak validators match
/// too — the tag is the content hash either way.
fn etag_matches(headers: &axum::http::HeaderMap, sha: &str) -> bool {
    headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(|t| t.trim().trim_start_matches("W/").trim_matches('"'))
        .any(|t| t == "*" || t == sha)
}

/// `304 Not Modified` for a conditional GET whose tag still matches.
fn not_modified(sha: &str, cache: &'static str) -> ApiResult<Response> {
    Response::builder()
        .status(StatusCode::NOT_MODIFIED)
        .header(header::CACHE_CONTROL, cache)
        .header(header::ETAG, format!("\"{sha}\""))
        .body(Body::empty())
        .map_err(|e| ApiErr(Error::Internal(format!("build response: {e}"))))
}

/// The head's bytes change under the same URL: cache, but revalidate (a
/// matching `If-None-Match` is a 304 with no blob read).
const CACHE_REVALIDATE: &str = "private, no-cache";
/// A version (by id or seq) or a sha-keyed thumbnail never changes.
const CACHE_IMMUTABLE: &str = "private, max-age=31536000, immutable";

/// Raw bytes of one version, served with the artifact's mime. `sandbox` CSP +
/// `nosniff` keep an HTML/SVG design from ever running at the daemon origin.
fn content_response(
    a: &DesignArtifact,
    v: &DesignVersion,
    bytes: Vec<u8>,
    cache: &'static str,
) -> ApiResult<Response> {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, a.mime.as_str())
        .header("x-content-type-options", "nosniff")
        .header(header::CONTENT_SECURITY_POLICY, "sandbox")
        .header(header::CACHE_CONTROL, cache)
        .header(header::ETAG, format!("\"{}\"", v.blob_sha256))
        .header("x-design-version", v.id.as_str())
        .header("x-design-seq", v.seq.to_string())
        .body(Body::from(bytes))
        .map_err(|e| ApiErr(Error::Internal(format!("build response: {e}"))))
}

// ---------------------------------------------------------------------------
// Projects
// ---------------------------------------------------------------------------

async fn list_projects(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(q): Query<ProjectListQuery>,
) -> ApiResult<Response> {
    let svc = ctx.design();
    let ws = visible(&ctx, &svc, &user, q.workspace_id.as_ref()).await?;
    let projects = svc
        .store()
        .list_projects(ws.as_deref(), q.include_archived.unwrap_or(false))
        .await?;
    Ok(Json(projects).into_response())
}

async fn create_project(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<CreateProjectReq>,
) -> ApiResult<Response> {
    ctx.roles()
        .check(&user, &req.workspace_id, WorkspaceRole::Editor)
        .await?;
    let svc = ctx.design();
    let name = clean_title(&req.name)?;
    if let Some(epic) = &req.epic_story_id {
        if svc.store().story_workspace(epic).await?.as_deref() != Some(req.workspace_id.as_str()) {
            return Err(ApiErr(Error::NotFound(format!("product story {epic}"))));
        }
    }
    if let Some(b) = &req.brand_kit_id {
        let kit = svc.store().require_artifact(b).await?;
        if kit.workspace_id != req.workspace_id {
            return Err(ApiErr(Error::Invalid(
                "the brand kit belongs to another workspace".into(),
            )));
        }
    }
    let meta = bound_json(req.meta.unwrap_or(Value::Null), MAX_META_BYTES, "meta")?;
    let project = svc
        .store()
        .create_project(NewProject {
            workspace_id: req.workspace_id,
            name,
            description: req
                .description
                .unwrap_or_default()
                .chars()
                .take(4_000)
                .collect(),
            epic_story_id: req.epic_story_id,
            swarm_project_id: req.swarm_project_id,
            brand_kit_id: req.brand_kit_id,
            meta,
            created_by: user.id.clone(),
        })
        .await?;
    Ok((StatusCode::CREATED, Json(project)).into_response())
}

async fn get_project(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
) -> ApiResult<Response> {
    let svc = ctx.design();
    let p = load_project(&ctx, &svc, &user, &id, WorkspaceRole::Viewer).await?;
    Ok(Json(p).into_response())
}

/// `""` clears an optional id; `None` keeps it.
fn patch_opt(current: Option<Id>, patch: Option<String>) -> Option<Id> {
    match patch {
        None => current,
        Some(s) if s.trim().is_empty() => None,
        Some(s) => Some(s.trim().to_string()),
    }
}

/// The per-project publication lock (shared across request-scoped services
/// and root aliases via [`crate::service::commit_lock`]; the `project:` prefix
/// keeps it apart from artifact ids).
async fn project_lock(
    svc: &DesignService,
    id: &str,
) -> otto_core::Result<Arc<tokio::sync::Mutex<()>>> {
    crate::service::commit_lock(svc.root(), &format!("project:{id}")).await
}

async fn update_project(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
    Json(req): Json<UpdateProjectReq>,
) -> ApiResult<Response> {
    let svc = ctx.design();
    // Read-modify-write of the whole row: serialize per project (the same
    // process-wide lock registry as artifact commits), or two concurrent
    // PATCHes of different fields silently drop one another's change.
    let lock = project_lock(&svc, &id).await?;
    let _held = lock.lock().await;
    let mut p = load_project(&ctx, &svc, &user, &id, WorkspaceRole::Editor).await?;
    if let Some(n) = req.name {
        p.name = clean_title(&n)?;
    }
    if let Some(d) = req.description {
        p.description = d.chars().take(4_000).collect();
    }
    p.epic_story_id = patch_opt(p.epic_story_id, req.epic_story_id);
    if let Some(epic) = &p.epic_story_id {
        if svc.store().story_workspace(epic).await?.as_deref() != Some(p.workspace_id.as_str()) {
            return Err(ApiErr(Error::NotFound(format!("product story {epic}"))));
        }
    }
    p.swarm_project_id = patch_opt(p.swarm_project_id, req.swarm_project_id);
    p.brand_kit_id = patch_opt(p.brand_kit_id, req.brand_kit_id);
    p.cover_artifact_id = patch_opt(p.cover_artifact_id, req.cover_artifact_id);
    for aid in [&p.brand_kit_id, &p.cover_artifact_id]
        .into_iter()
        .flatten()
    {
        let a = svc.store().require_artifact(aid).await?;
        if a.workspace_id != p.workspace_id {
            return Err(ApiErr(Error::Invalid(format!(
                "artifact {aid} belongs to another workspace"
            ))));
        }
    }
    if let Some(a) = req.archived {
        p.archived = a;
    }
    if let Some(m) = req.meta {
        merge_meta(&mut p.meta, m)?;
        p.meta = bound_json(p.meta.clone(), MAX_META_BYTES, "meta")?;
    }
    let updated = svc.store().write_project(&p).await?;
    Ok(Json(updated).into_response())
}

/// Archive (default) or, with `?hard=true` (workspace Admin), delete an EMPTY
/// project. Artifacts are never deleted with their project.
async fn delete_project(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
    Query(q): Query<HardQuery>,
) -> ApiResult<Response> {
    let svc = ctx.design();
    if q.hard.unwrap_or(false) {
        load_project(&ctx, &svc, &user, &id, WorkspaceRole::Admin).await?;
        svc.store().delete_project(&id).await?;
    } else {
        let lock = project_lock(&svc, &id).await?;
        let _held = lock.lock().await;
        let mut p = load_project(&ctx, &svc, &user, &id, WorkspaceRole::Editor).await?;
        p.archived = true;
        svc.store().write_project(&p).await?;
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

// ---------------------------------------------------------------------------
// Artifacts
// ---------------------------------------------------------------------------

async fn list_artifacts(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(q): Query<ArtifactQuery>,
) -> ApiResult<Response> {
    let svc = ctx.design();
    let ws = visible(&ctx, &svc, &user, q.workspace_id.as_ref()).await?;
    let f = filter_from(q, ws, 100)?;
    let rows = svc.store().list_artifacts(&f).await?;
    // A full page may have more behind it: hand back the keyset cursor.
    let next = (rows.len() as i64 >= f.effective_limit())
        .then(|| rows.last().map(crate::store::artifact_cursor))
        .flatten();
    let mut resp = Json(rows).into_response();
    if let Some(v) = next.and_then(|c| axum::http::HeaderValue::from_str(&c).ok()) {
        resp.headers_mut().insert("x-next-cursor", v);
    }
    Ok(resp)
}

async fn create_artifact(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<CreateArtifactReq>,
) -> ApiResult<Response> {
    ctx.roles()
        .check(&user, &req.workspace_id, WorkspaceRole::Editor)
        .await?;
    let svc = ctx.design();
    let content = decode_and_validate_opt(&ctx, &req.format, req.content, req.content_b64).await?;
    if let Some(f) = &req.derived_from {
        // Forking needs read access to the source.
        load_artifact(&ctx, &svc, &user, &f.artifact_id, WorkspaceRole::Viewer).await?;
    }
    if let Some(story) = &req.story_id {
        if svc.store().story_workspace(story).await?.is_none() {
            return Err(ApiErr(Error::NotFound(format!("product story {story}"))));
        }
    }
    let author =
        Author::from_request(&user.id, req.author_kind.as_deref(), req.session_id.clone())?;
    let saved = svc
        .create_artifact(CreateInput {
            workspace_id: req.workspace_id,
            project_id: req.project_id,
            studio: req.studio,
            format: req.format,
            title: req.title,
            tags: req.tags,
            meta: req.meta.unwrap_or(Value::Null),
            content,
            story_id: req.story_id,
            derived_from: req.derived_from,
            created_by: user.id.clone(),
            author,
            message: req.message,
            source: None,
            created_at: None,
            version_kind: None,
            validate: true,
            provenance: None,
        })
        .await?;
    Ok((StatusCode::CREATED, Json(saved)).into_response())
}

/// Detail; `?content=true[&version=v3]` inlines the (text) source — what
/// the `design_get` MCP tool reads.
async fn get_artifact(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
    Query(q): Query<DetailQuery>,
) -> ApiResult<Response> {
    let svc = ctx.design();
    let a = load_artifact(&ctx, &svc, &user, &id, WorkspaceRole::Viewer).await?;
    let mut detail = svc.detail(a).await?;
    if q.content.unwrap_or(false) || q.version.is_some() {
        detail = svc.with_content(detail, q.version.as_deref()).await?;
    }
    Ok(Json(detail).into_response())
}

async fn update_artifact(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
    Json(req): Json<UpdateArtifactReq>,
) -> ApiResult<Response> {
    let svc = ctx.design();
    let a = load_artifact(&ctx, &svc, &user, &id, WorkspaceRole::Editor).await?;
    let updated = svc.update_meta(&a.id, req, &Author::user(&user.id)).await?;
    Ok(Json(updated).into_response())
}

/// Archive (default: status → `archived`, every version kept) or, with
/// `?hard=true` (workspace Admin), delete the graph rows. Blobs are never
/// deleted here (only the opt-in prune GC removes blobs).
async fn delete_artifact(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
    Query(q): Query<HardQuery>,
) -> ApiResult<Response> {
    let svc = ctx.design();
    if q.hard.unwrap_or(false) {
        let a = load_artifact(&ctx, &svc, &user, &id, WorkspaceRole::Admin).await?;
        svc.hard_delete(&a.id).await?;
    } else {
        let a = load_artifact(&ctx, &svc, &user, &id, WorkspaceRole::Editor).await?;
        svc.update_meta(
            &a.id,
            UpdateArtifactReq {
                status: Some("archived".into()),
                ..Default::default()
            },
            &Author::user(&user.id),
        )
        .await?;
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

// ---------------------------------------------------------------------------
// Content + versions
// ---------------------------------------------------------------------------

async fn get_content(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
    headers: axum::http::HeaderMap,
) -> ApiResult<Response> {
    let svc = ctx.design();
    let a = load_artifact(&ctx, &svc, &user, &id, WorkspaceRole::Viewer).await?;
    let v = svc.head_version(&a).await?;
    if etag_matches(&headers, &v.blob_sha256) {
        return not_modified(&v.blob_sha256, CACHE_REVALIDATE);
    }
    let bytes = svc.version_bytes(&v).await?;
    content_response(&a, &v, bytes, CACHE_REVALIDATE)
}

/// Content bodies above this are JSON-parsed, base64-decoded and validated on
/// the blocking pool: a 4 MB autosave used to do all three on a runtime
/// worker (budgeted by `put_content_4mb_never_blocks_a_worker`).
const CONTENT_OFF_RUNTIME_ABOVE: usize = 256 * 1024;

/// Decode optional `content`/`content_b64` and run the host validator,
/// offloading payloads above [`CONTENT_OFF_RUNTIME_ABOVE`] to the blocking pool.
async fn decode_and_validate_opt(
    ctx: &Arc<dyn DesignCtx>,
    format: &str,
    content: Option<String>,
    content_b64: Option<String>,
) -> otto_core::Result<Option<Vec<u8>>> {
    let raw_len =
        content.as_ref().map_or(0, String::len) + content_b64.as_ref().map_or(0, String::len);
    let (ctx, format) = (Arc::clone(ctx), format.to_string());
    let work = move || -> otto_core::Result<Option<Vec<u8>>> {
        let Some(bytes) = decode_content(content, content_b64)? else {
            return Ok(None);
        };
        ctx.validate_content(&format, &bytes)?;
        Ok(Some(bytes))
    };
    if raw_len > CONTENT_OFF_RUNTIME_ABOVE {
        tokio::task::spawn_blocking(work)
            .await
            .map_err(|e| Error::Internal(format!("design body worker: {e}")))?
    } else {
        work()
    }
}

async fn validate_content_off_runtime(
    ctx: &Arc<dyn DesignCtx>,
    format: &str,
    bytes: Vec<u8>,
) -> otto_core::Result<Vec<u8>> {
    if bytes.len() > CONTENT_OFF_RUNTIME_ABOVE {
        let (ctx, format) = (Arc::clone(ctx), format.to_string());
        tokio::task::spawn_blocking(move || {
            ctx.validate_content(&format, &bytes)?;
            Ok(bytes)
        })
        .await
        .map_err(|e| Error::Internal(format!("design validator worker: {e}")))?
    } else {
        ctx.validate_content(format, &bytes)?;
        Ok(bytes)
    }
}

/// `Json<ContentPutReq>` + `decode_content` + the host validator, off the
/// runtime for big bodies. Same contract as axum's extractor: 415 without a
/// JSON content type, 400 on a malformed body.
async fn content_put_body(
    ctx: &Arc<dyn DesignCtx>,
    format: &str,
    headers: &axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<(ContentPutReq, Vec<u8>)> {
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
        return Err(ApiErr(Error::UnsupportedMedia(
            "expected application/json".into(),
        )));
    }
    let big = body.len() > CONTENT_OFF_RUNTIME_ABOVE;
    let (ctx, format) = (Arc::clone(ctx), format.to_string());
    let work = move || -> otto_core::Result<(ContentPutReq, Vec<u8>)> {
        let mut req: ContentPutReq = serde_json::from_slice(&body)
            .map_err(|e| Error::Invalid(format!("invalid JSON body: {e}")))?;
        let bytes = decode_content(req.content.take(), req.content_b64.take())?
            .ok_or_else(|| Error::Invalid("send `content` or `content_b64`".into()))?;
        ctx.validate_content(&format, &bytes)?;
        Ok((req, bytes))
    };
    let out = if big {
        tokio::task::spawn_blocking(work)
            .await
            .map_err(|e| Error::Internal(format!("design body worker: {e}")))?
    } else {
        work()
    };
    Ok(out?)
}

async fn put_content(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<Response> {
    let svc = ctx.design();
    let a = load_artifact(&ctx, &svc, &user, &id, WorkspaceRole::Editor).await?;
    crate::mirror::ensure_editable(&a)?;
    let (req, bytes) = content_put_body(&ctx, &a.format, &headers, body).await?;
    let author = Author::from_request(&user.id, req.author_kind.as_deref(), req.session_id)?;
    let kind = if author.kind == "agent" {
        "agent"
    } else {
        "autosave"
    };
    let saved = svc
        .commit_bytes(
            &a,
            bytes,
            SaveOpts {
                base: req.base_version,
                kind: kind.into(),
                author,
                message: req.message.unwrap_or_default(),
                provenance: req.provenance.unwrap_or(Value::Null),
                force: false,
                validate: true,
                change: "content",
            },
        )
        .await?;
    Ok(Json(saved).into_response())
}

#[derive(Deserialize, Default)]
struct ThumbQuery {
    /// The thumbnail sha the caller expects (`?v=<thumb_blob>`): when it is
    /// the current one the response is cacheable forever (the URL is
    /// content-keyed); otherwise it is served revalidate-only.
    #[serde(default)]
    v: Option<String>,
}

async fn get_thumbnail(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
    Query(q): Query<ThumbQuery>,
    headers: axum::http::HeaderMap,
) -> ApiResult<Response> {
    let svc = ctx.design();
    let a = load_artifact(&ctx, &svc, &user, &id, WorkspaceRole::Viewer).await?;
    let sha = a
        .thumb_blob
        .as_deref()
        .ok_or_else(|| Error::NotFound(format!("design artifact {} has no thumbnail", a.id)))?;
    let cache = if q.v.as_deref() == Some(sha) {
        CACHE_IMMUTABLE
    } else {
        CACHE_REVALIDATE
    };
    if etag_matches(&headers, sha) {
        return not_modified(sha, cache);
    }
    let bytes = svc.blobs().get(sha).await?;
    let mime = crate::service::thumb_mime(&bytes).unwrap_or("image/png");
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime)
        .header("x-content-type-options", "nosniff")
        .header(header::CACHE_CONTROL, cache)
        .header(header::ETAG, format!("\"{sha}\""))
        .body(Body::from(bytes))
        .map_err(|e| ApiErr(Error::Internal(format!("build response: {e}"))))
}

/// Store the thumbnail the UI rendered: the raw PNG / WebP bytes as the body
/// (any `Content-Type`; the bytes are sniffed). Editor-gated; never bumps
/// `updated_at` (see `DesignService::set_thumbnail`).
async fn put_thumbnail(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
    body: axum::body::Bytes,
) -> ApiResult<Response> {
    let svc = ctx.design();
    let a = load_artifact(&ctx, &svc, &user, &id, WorkspaceRole::Editor).await?;
    let updated = svc.set_thumbnail(&a, &body).await?;
    Ok(Json(updated).into_response())
}

async fn list_versions(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
    Query(q): Query<VersionListQuery>,
) -> ApiResult<Response> {
    let svc = ctx.design();
    let a = load_artifact(&ctx, &svc, &user, &id, WorkspaceRole::Viewer).await?;
    // Paging: `?offset=&limit=` (default 200, cap 1000); the full count rides
    // in `X-Total-Count` so the body stays the plain newest-first array.
    let (versions, total) = tokio::try_join!(
        svc.store().list_versions(
            &a.id,
            q.kind.as_deref(),
            q.limit.unwrap_or(200),
            q.offset.unwrap_or(0),
        ),
        svc.store().count_versions(&a.id, q.kind.as_deref()),
    )?;
    let mut resp = Json(versions).into_response();
    resp.headers_mut()
        .insert("x-total-count", axum::http::HeaderValue::from(total));
    Ok(resp)
}

/// Named commit: `content`/`content_b64` if sent, else the working copy.
async fn commit_version(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
    Json(req): Json<CommitReq>,
) -> ApiResult<Response> {
    let svc = ctx.design();
    let a = load_artifact(&ctx, &svc, &user, &id, WorkspaceRole::Editor).await?;
    crate::mirror::ensure_editable(&a)?;
    let bytes = match decode_and_validate_opt(&ctx, &a.format, req.content, req.content_b64).await?
    {
        Some(b) => b,
        None => {
            let b = svc.working_bytes(&a).await?;
            validate_content_off_runtime(&ctx, &a.format, b).await?
        }
    };
    let author = Author::from_request(&user.id, req.author_kind.as_deref(), req.session_id)?;
    let saved = svc
        .commit_named(
            &a,
            Some(bytes),
            req.base_version,
            author,
            req.message,
            req.provenance.unwrap_or(Value::Null),
        )
        .await?;
    Ok((StatusCode::CREATED, Json(saved)).into_response())
}

async fn version_content(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(VersionPath { id, v }): Path<VersionPath>,
    headers: axum::http::HeaderMap,
) -> ApiResult<Response> {
    let svc = ctx.design();
    let a = load_artifact(&ctx, &svc, &user, &id, WorkspaceRole::Viewer).await?;
    let version = svc.resolve_version(&a, &v).await?;
    // A version id / seq names immutable bytes.
    if etag_matches(&headers, &version.blob_sha256) {
        return not_modified(&version.blob_sha256, CACHE_IMMUTABLE);
    }
    let bytes = svc.version_bytes(&version).await?;
    content_response(&a, &version, bytes, CACHE_IMMUTABLE)
}

/// Restore an older version as a new `restore` head, server-side (the bytes
/// never round-trip through the client). `base_version` guards like a PUT.
async fn restore_version(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(VersionPath { id, v }): Path<VersionPath>,
    Json(req): Json<RestoreReq>,
) -> ApiResult<Response> {
    let svc = ctx.design();
    let a = load_artifact(&ctx, &svc, &user, &id, WorkspaceRole::Editor).await?;
    crate::mirror::ensure_editable(&a)?;
    let version = svc.resolve_version(&a, &v).await?;
    let saved = svc
        .restore_version(
            &a,
            &version,
            req.base_version,
            Author::user(&user.id),
            req.message,
        )
        .await?;
    Ok(Json(saved).into_response())
}

async fn approve(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
    Json(req): Json<ApproveReq>,
) -> ApiResult<Response> {
    let svc = ctx.design();
    let a = load_artifact(&ctx, &svc, &user, &id, WorkspaceRole::Editor).await?;
    let updated = svc
        .approve(&a.id, req.version_id.as_deref(), &Author::user(&user.id))
        .await?;
    Ok(Json(updated).into_response())
}

/// "Edit here": the Hall takes over a mirrored artifact (`meta.adopted`);
/// the write routes stop answering 409 `mirrored` for it and a changed
/// source lands as a side version from then on. Idempotent.
async fn adopt(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
) -> ApiResult<Response> {
    let svc = ctx.design();
    let a = load_artifact(&ctx, &svc, &user, &id, WorkspaceRole::Editor).await?;
    let adopted = svc.adopt(&a.id, &Author::user(&user.id)).await?;
    Ok(Json(adopted).into_response())
}

// ---------------------------------------------------------------------------
// Links
// ---------------------------------------------------------------------------

async fn list_links(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
    Query(q): Query<LinksQuery>,
) -> ApiResult<Response> {
    let svc = ctx.design();
    let a = load_artifact(&ctx, &svc, &user, &id, WorkspaceRole::Viewer).await?;
    let dir = q.dir.unwrap_or_else(|| "both".into());
    let links = match dir.as_str() {
        "out" => svc.store().links_out(&a.id).await?,
        "in" => svc.store().links_in(&a.id).await?,
        "both" => {
            let (mut out, incoming) =
                tokio::try_join!(svc.store().links_out(&a.id), svc.store().links_in(&a.id))?;
            out.extend(incoming);
            out
        }
        _ => {
            return Err(ApiErr(Error::Invalid(format!(
                "dir must be out|in|both, not {dir:?}"
            ))));
        }
    };
    // Summaries of the artifacts on the other end — only those the caller
    // may view (a cross-workspace link never leaks a title).
    let mut other: Vec<String> = Vec::new();
    let mut seen_other: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for l in &links {
        let o = if l.src_artifact_id == a.id {
            (l.dst_kind == "artifact").then_some(l.dst_id.as_str())
        } else {
            Some(l.src_artifact_id.as_str())
        };
        if let Some(o) = o {
            if o != a.id && seen_other.insert(o) {
                other.push(o.to_string());
            }
        }
    }
    let mut cache: HashMap<Id, bool> = HashMap::new();
    let mut artifacts = Vec::new();
    for x in svc.store().artifacts_by_ids(&other).await? {
        if can_view(&ctx, &user, &x.workspace_id, &mut cache).await {
            artifacts.push(x);
        }
    }
    Ok(Json(LinksResp { links, artifacts }).into_response())
}

/// Links of up to [`MAX_BULK_LINK_IDS`] artifacts in one call (Product's
/// design strip). Ids the caller can't view — or that don't exist — are
/// skipped, never an error; `artifacts` holds the other ends the caller may
/// view (not the requested ones).
async fn bulk_links(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(q): Query<BulkLinksQuery>,
) -> ApiResult<Response> {
    let dir = q.dir.unwrap_or_else(|| "both".into());
    if !matches!(dir.as_str(), "out" | "in" | "both") {
        return Err(ApiErr(Error::Invalid(format!(
            "dir must be out|in|both, not {dir:?}"
        ))));
    }
    let mut ids: Vec<String> = q
        .artifact_ids
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    ids.sort();
    ids.dedup();
    if ids.is_empty() {
        return Err(ApiErr(Error::Invalid(
            "artifact_ids (comma-separated) is required".into(),
        )));
    }
    if ids.len() > MAX_BULK_LINK_IDS {
        return Err(ApiErr(Error::Invalid(format!(
            "at most {MAX_BULK_LINK_IDS} artifact_ids per call"
        ))));
    }
    let svc = ctx.design();
    let mut cache: HashMap<Id, bool> = HashMap::new();
    let mut mine: Vec<String> = Vec::new();
    for a in svc.store().artifacts_by_ids(&ids).await? {
        if can_view(&ctx, &user, &a.workspace_id, &mut cache).await {
            mine.push(a.id);
        }
    }
    let links = svc
        .store()
        .links_touching(&mine, dir != "in", dir != "out")
        .await?;
    let mine_set: std::collections::HashSet<&str> = mine.iter().map(String::as_str).collect();
    let mut seen_other: std::collections::HashSet<&str> = std::collections::HashSet::new();
    let mut other: Vec<String> = Vec::new();
    for l in &links {
        for o in [
            Some(l.src_artifact_id.as_str()),
            (l.dst_kind == "artifact").then_some(l.dst_id.as_str()),
        ]
        .into_iter()
        .flatten()
        {
            if !mine_set.contains(o) && seen_other.insert(o) {
                other.push(o.to_string());
            }
        }
    }
    let mut artifacts = Vec::new();
    for x in svc.store().artifacts_by_ids(&other).await? {
        if can_view(&ctx, &user, &x.workspace_id, &mut cache).await {
            artifacts.push(x);
        }
    }
    Ok(Json(LinksResp { links, artifacts }).into_response())
}

/// Workspace-viewer check memoized per call.
async fn can_view(
    ctx: &Arc<dyn DesignCtx>,
    user: &User,
    workspace_id: &Id,
    cache: &mut HashMap<Id, bool>,
) -> bool {
    if let Some(ok) = cache.get(workspace_id) {
        return *ok;
    }
    let ok = ctx
        .roles()
        .check(user, workspace_id, WorkspaceRole::Viewer)
        .await
        .is_ok();
    cache.insert(workspace_id.clone(), ok);
    ok
}

async fn create_link(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
    Json(req): Json<CreateLinkReq>,
) -> ApiResult<Response> {
    let svc = ctx.design();
    let a = load_artifact(&ctx, &svc, &user, &id, WorkspaceRole::Editor).await?;
    crate::mirror::ensure_editable(&a)?;
    if req.dst_kind == "artifact" {
        // Linking to an artifact needs read access to it.
        load_artifact(&ctx, &svc, &user, &req.dst_id, WorkspaceRole::Viewer).await?;
    }
    let link = svc.create_link(&a, req, &Author::user(&user.id)).await?;
    Ok((StatusCode::CREATED, Json(link)).into_response())
}

async fn delete_link(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(LinkPath { id, link_id }): Path<LinkPath>,
) -> ApiResult<Response> {
    let svc = ctx.design();
    let a = load_artifact(&ctx, &svc, &user, &id, WorkspaceRole::Editor).await?;
    svc.delete_link(&a, &link_id).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

// ---------------------------------------------------------------------------
// Search (the References drawer)
// ---------------------------------------------------------------------------

async fn search(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(q): Query<ArtifactQuery>,
) -> ApiResult<Response> {
    let svc = ctx.design();
    let ws = visible(&ctx, &svc, &user, q.workspace_id.as_ref()).await?;
    let text = q.q.clone().unwrap_or_default();
    let f = filter_from(q, ws, 50)?;
    let found = svc.store().search(&text, &f).await?;
    // One grouped refcount query for the page; story ids already ride on the
    // artifact row (`story_ids_joined`) — no per-hit round-trips.
    let ids: Vec<&str> = found.iter().map(|(a, _, _)| a.id.as_str()).collect();
    let counts = svc.store().reference_counts(&ids).await?;
    let hits: Vec<SearchHit> = found
        .into_iter()
        .map(|(artifact, snippet, score)| SearchHit {
            reference_count: counts.get(&artifact.id).copied().unwrap_or(0),
            story_ids: artifact.story_ids.clone(),
            artifact,
            snippet,
            score,
        })
        .collect();
    Ok(Json(hits).into_response())
}

// ---------------------------------------------------------------------------
// Signals
// ---------------------------------------------------------------------------

async fn list_signals(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(q): Query<SignalListQuery>,
) -> ApiResult<Response> {
    let svc = ctx.design();
    let ws = match &q.artifact_id {
        Some(aid) => {
            let a = load_artifact(&ctx, &svc, &user, aid, WorkspaceRole::Viewer).await?;
            Some(vec![a.workspace_id])
        }
        None => visible(&ctx, &svc, &user, q.workspace_id.as_ref()).await?,
    };
    let since = norm_time(q.since)?;
    let ids: Option<Vec<Id>> = q.ids.as_deref().map(|raw| {
        raw.split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .take(200)
            .map(Id::from)
            .collect()
    });
    let signals = svc
        .store()
        .list_signals_paged(
            ws.as_deref(),
            q.artifact_id.as_deref(),
            q.kind.as_deref(),
            since.as_deref(),
            ids.as_deref(),
            q.limit.unwrap_or(200),
            q.offset.unwrap_or(0),
        )
        .await?;
    Ok(Json(signals).into_response())
}

async fn create_signal(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<SignalReq>,
) -> ApiResult<Response> {
    let svc = ctx.design();
    let a = load_artifact(&ctx, &svc, &user, &req.artifact_id, WorkspaceRole::Editor).await?;
    let sig = svc.record_signal(&a, req, &Author::user(&user.id)).await?;
    Ok((StatusCode::CREATED, Json(sig)).into_response())
}

// ---------------------------------------------------------------------------
// Admin (Design:Admin via the policy table)
// ---------------------------------------------------------------------------

/// Re-run the idempotent legacy import now (it also runs at startup).
async fn run_import(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(_user)): Extension<AuthUser>,
) -> ApiResult<Response> {
    let svc = ctx.design();
    let report = crate::import::run(&svc).await?;
    Ok(Json(report).into_response())
}

/// Opt-in retention: dry run unless `apply: true`. One artifact needs
/// workspace Admin on it; the whole library needs root.
async fn prune(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<PruneReq>,
) -> ApiResult<Response> {
    let svc = ctx.design();
    match &req.artifact_id {
        Some(aid) => {
            load_artifact(&ctx, &svc, &user, aid, WorkspaceRole::Admin).await?;
        }
        None if !user.is_root => {
            return Err(ApiErr(Error::Forbidden(
                "pruning the whole design library is root-only; pass artifact_id".into(),
            )));
        }
        None => {}
    }
    let report = svc
        .prune(
            req.artifact_id.as_deref(),
            req.apply,
            req.window_secs
                .unwrap_or(crate::retention::DEFAULT_WINDOW_SECS),
        )
        .await?;
    Ok(Json(report).into_response())
}

/// Storage gauge: blob files/bytes on disk, version rows/bytes, and the
/// scheduled retention pass (Design:Admin via the policy table; root only).
async fn storage(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<Response> {
    if !user.is_root {
        return Err(ApiErr(Error::Forbidden(
            "the design storage gauge is root-only".into(),
        )));
    }
    Ok(Json(ctx.design().storage().await?).into_response())
}

/// Flip the Settings → Design Hall auto-tidy toggle (root only, like the
/// gauge). Opt-in: nothing is deleted until a person turns it on. Returns the
/// refreshed gauge.
async fn set_auto_tidy(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<AutoTidyReq>,
) -> ApiResult<Response> {
    if !user.is_root {
        return Err(ApiErr(Error::Forbidden(
            "design auto-tidy is a root-only setting".into(),
        )));
    }
    let svc = ctx.design();
    svc.set_auto_tidy(req.enabled).await?;
    Ok(Json(svc.storage().await?).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{Method, Request};
    use http_body_util::BodyExt;
    use otto_core::auth::BoxFuture;
    use tower::ServiceExt;

    /// Allows every workspace except `w-denied`.
    struct Roles;

    impl RoleChecker for Roles {
        fn check<'a>(
            &'a self,
            _user: &'a User,
            workspace_id: &'a Id,
            _min: WorkspaceRole,
        ) -> BoxFuture<'a, otto_core::Result<()>> {
            let denied = workspace_id == "w-denied";
            Box::pin(async move {
                if denied {
                    Err(Error::Forbidden("not a member".into()))
                } else {
                    Ok(())
                }
            })
        }
    }

    #[derive(Clone)]
    struct TestCtx {
        pool: otto_state::DbPool,
        dir: Arc<tempfile::TempDir>,
        roles: Arc<dyn RoleChecker>,
    }

    impl DesignCtx for TestCtx {
        fn design(&self) -> DesignService {
            DesignService::new(self.pool.clone(), self.dir.path(), None)
        }
        fn roles(&self) -> &Arc<dyn RoleChecker> {
            &self.roles
        }
        fn validate_content(&self, format: &str, bytes: &[u8]) -> otto_core::Result<()> {
            if format == "html" && bytes.starts_with(b"<script") {
                return Err(Error::Invalid("host validator refused".into()));
            }
            Ok(())
        }
        fn visible_workspaces<'a>(
            &'a self,
            _user: &'a User,
            _svc: &'a DesignService,
        ) -> BoxFuture<'a, otto_core::Result<Option<Vec<Id>>>> {
            // Stub `Roles` does not seed `workspace_members`; exercise its fallback.
            Box::pin(async { Ok(None) })
        }
    }

    async fn app() -> (Router, TestCtx) {
        let ctx = TestCtx {
            pool: otto_state::db::test_pool().await,
            dir: Arc::new(tempfile::tempdir().unwrap()),
            roles: Arc::new(Roles),
        };
        assert!(ctx.design().store().ensure_fts().await);
        let user = User {
            id: "u1".into(),
            username: "u1".into(),
            display_name: "U1".into(),
            is_root: false,
            disabled: false,
            created_at: chrono::Utc::now(),
        };
        let r = router(Arc::new(ctx.clone())).layer(Extension(AuthUser(user)));
        (r, ctx)
    }

    async fn call(
        app: &Router,
        method: Method,
        uri: &str,
        body: Option<Value>,
    ) -> (StatusCode, Vec<u8>, axum::http::HeaderMap) {
        let mut b = Request::builder().method(method).uri(uri);
        let body = match body {
            Some(v) => {
                b = b.header("content-type", "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        let resp = app.clone().oneshot(b.body(body).unwrap()).await.unwrap();
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec();
        (status, bytes, headers)
    }

    fn json_of(b: &[u8]) -> Value {
        serde_json::from_slice(b).unwrap_or(Value::Null)
    }

    #[tokio::test]
    async fn project_artifact_content_version_roundtrip() {
        let (app, _ctx) = app().await;
        let (st, b, _) = call(
            &app,
            Method::POST,
            "/design/projects",
            Some(serde_json::json!({ "workspace_id": "w1", "name": "Rewards+" })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{}", String::from_utf8_lossy(&b));
        let project = json_of(&b);

        let (st, b, _) = call(
            &app,
            Method::POST,
            "/design/artifacts",
            Some(serde_json::json!({
                "workspace_id": "w1", "project_id": project["id"], "format": "html",
                "title": "Landing", "content": "<h1>Win</h1>"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{}", String::from_utf8_lossy(&b));
        let created = json_of(&b);
        let aid = created["artifact"]["id"].as_str().unwrap().to_string();
        let v1 = created["version"]["id"].as_str().unwrap().to_string();

        // Raw content with version headers + sandbox CSP.
        let (st, b, h) = call(
            &app,
            Method::GET,
            &format!("/design/artifacts/{aid}/content"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(b, b"<h1>Win</h1>");
        assert_eq!(h.get("x-design-version").unwrap(), v1.as_str());
        assert_eq!(h.get("content-security-policy").unwrap(), "sandbox");

        // Save on the right base → v2; on a stale base → 409.
        let (st, b, _) = call(
            &app,
            Method::PUT,
            &format!("/design/artifacts/{aid}/content"),
            Some(serde_json::json!({ "content": "<h1>Win more</h1>", "base_version": v1 })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
        assert_eq!(json_of(&b)["version"]["seq"], 2);
        let (st, _, _) = call(
            &app,
            Method::PUT,
            &format!("/design/artifacts/{aid}/content"),
            Some(serde_json::json!({ "content": "<h1>Lost</h1>", "base_version": v1 })),
        )
        .await;
        assert_eq!(st, StatusCode::CONFLICT);
        // The host validator hook runs on every content write.
        let (st, _, _) = call(
            &app,
            Method::PUT,
            &format!("/design/artifacts/{aid}/content"),
            Some(serde_json::json!({ "content": "<script>x</script>" })),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        // Named commit snapshots the working copy; v1 content stays readable.
        let (st, b, _) = call(
            &app,
            Method::POST,
            &format!("/design/artifacts/{aid}/versions"),
            Some(serde_json::json!({ "message": "Hero v2" })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{}", String::from_utf8_lossy(&b));
        assert_eq!(json_of(&b)["version"]["kind"], "named");
        let (_, b, _) = call(
            &app,
            Method::GET,
            &format!("/design/artifacts/{aid}/versions"),
            None,
        )
        .await;
        assert_eq!(json_of(&b).as_array().unwrap().len(), 3);
        let (st, b, _) = call(
            &app,
            Method::GET,
            &format!("/design/artifacts/{aid}/versions/v1/content"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(b, b"<h1>Win</h1>");

        // Approve, then search finds it (shipped-first ordering is exercised
        // in the store tests).
        let (st, b, _) = call(
            &app,
            Method::POST,
            &format!("/design/artifacts/{aid}/approve"),
            Some(serde_json::json!({})),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(json_of(&b)["status"], "approved");
        let (st, b, _) = call(&app, Method::GET, "/design/search?q=win", None).await;
        assert_eq!(st, StatusCode::OK);
        let hits = json_of(&b);
        assert_eq!(hits.as_array().unwrap().len(), 1, "{hits}");
        assert_eq!(hits[0]["artifact"]["id"], aid.as_str());

        // Detail + archive (soft delete keeps everything).
        let (_, b, _) = call(&app, Method::GET, &format!("/design/artifacts/{aid}"), None).await;
        assert_eq!(json_of(&b)["head"]["seq"], 3);
        let (st, _, _) = call(
            &app,
            Method::DELETE,
            &format!("/design/artifacts/{aid}"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::NO_CONTENT);
        let (_, b, _) = call(&app, Method::GET, &format!("/design/artifacts/{aid}"), None).await;
        assert_eq!(json_of(&b)["artifact"]["status"], "archived");
        let (_, b, _) = call(&app, Method::GET, "/design/artifacts", None).await;
        assert!(
            json_of(&b).as_array().unwrap().is_empty(),
            "archived hidden by default"
        );
    }

    #[tokio::test]
    async fn workspace_rbac_links_and_signals() {
        let (app, _ctx) = app().await;
        let (st, _, _) = call(
            &app,
            Method::POST,
            "/design/artifacts",
            Some(serde_json::json!({ "workspace_id": "w-denied", "format": "mermaid", "title": "X" })),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN);

        let mk = |title: &str| serde_json::json!({ "workspace_id": "w1", "format": "scene3d", "title": title });
        let (_, a, _) = call(&app, Method::POST, "/design/artifacts", Some(mk("Card"))).await;
        let (_, b, _) = call(&app, Method::POST, "/design/artifacts", Some(mk("Scene"))).await;
        let a = json_of(&a)["artifact"]["id"].as_str().unwrap().to_string();
        let b = json_of(&b)["artifact"]["id"].as_str().unwrap().to_string();
        let (st, l, _) = call(
            &app,
            Method::POST,
            &format!("/design/artifacts/{b}/links"),
            Some(serde_json::json!({ "rel": "embeds", "dst_kind": "artifact", "dst_id": a })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{}", String::from_utf8_lossy(&l));
        let link_id = json_of(&l)["id"].as_str().unwrap().to_string();
        // The reverse would be a render cycle.
        let (st, _, _) = call(
            &app,
            Method::POST,
            &format!("/design/artifacts/{a}/links"),
            Some(serde_json::json!({ "rel": "embeds", "dst_kind": "artifact", "dst_id": b })),
        )
        .await;
        assert_eq!(st, StatusCode::CONFLICT);
        let (_, body, _) = call(
            &app,
            Method::GET,
            &format!("/design/artifacts/{a}/links?dir=in"),
            None,
        )
        .await;
        let v = json_of(&body);
        assert_eq!(v["links"].as_array().unwrap().len(), 1);
        assert_eq!(v["artifacts"][0]["id"], b.as_str());
        let (st, _, _) = call(
            &app,
            Method::DELETE,
            &format!("/design/artifacts/{b}/links/{link_id}"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::NO_CONTENT);

        let (st, s, _) = call(
            &app,
            Method::POST,
            "/design/signals",
            Some(
                serde_json::json!({ "artifact_id": a, "kind": "variant_rejected",
                "payload": { "reason": "too busy" } }),
            ),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{}", String::from_utf8_lossy(&s));
        let (_, s, _) = call(
            &app,
            Method::GET,
            &format!("/design/signals?artifact_id={a}"),
            None,
        )
        .await;
        assert_eq!(json_of(&s)[0]["payload"]["reason"], "too busy");

        // Whole-library prune is root-only; per-artifact dry run is fine.
        let (st, _, _) = call(
            &app,
            Method::POST,
            "/design/admin/prune",
            Some(serde_json::json!({})),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        let (st, p, _) = call(
            &app,
            Method::POST,
            "/design/admin/prune",
            Some(serde_json::json!({ "artifact_id": a })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(json_of(&p)["applied"], false);
    }

    #[tokio::test]
    async fn restored_reference_added_and_forked_signals_need_their_key() {
        let (app, _ctx) = app().await;
        let (_, b, _) = call(
            &app,
            Method::POST,
            "/design/artifacts",
            Some(serde_json::json!({ "workspace_id": "w1", "format": "html", "title": "A" })),
        )
        .await;
        let created = json_of(&b);
        let aid = created["artifact"]["id"].as_str().unwrap().to_string();
        let v1 = created["version"]["id"].as_str().unwrap().to_string();
        for (kind, key) in [
            ("restored", "from_version_id"),
            ("reference_added", "target_artifact_id"),
            ("forked", "source_artifact_id"),
        ] {
            let (st, _, _) = call(
                &app,
                Method::POST,
                "/design/signals",
                Some(serde_json::json!({ "artifact_id": aid, "kind": kind })),
            )
            .await;
            assert_eq!(st, StatusCode::BAD_REQUEST, "{kind} without {key}");
            let (st, s, _) = call(
                &app,
                Method::POST,
                "/design/signals",
                Some(serde_json::json!({
                    "artifact_id": aid, "kind": kind, "version_id": v1,
                    "payload": { key: "x1" }
                })),
            )
            .await;
            assert_eq!(st, StatusCode::CREATED, "{}", String::from_utf8_lossy(&s));
            assert_eq!(json_of(&s)["kind"], kind);
        }
    }

    #[tokio::test]
    async fn artifact_list_pages_by_cursor_and_carries_story_ids() {
        let (app, ctx) = app().await;
        let mut ids = Vec::new();
        for t in ["One", "Two", "Three"] {
            let (_, b, _) = call(
                &app,
                Method::POST,
                "/design/artifacts",
                Some(serde_json::json!({ "workspace_id": "w1", "format": "html", "title": t })),
            )
            .await;
            ids.push(json_of(&b)["artifact"]["id"].as_str().unwrap().to_string());
        }
        // An `implements` link shows up as `story_ids` on the row.
        sqlx::query(
            "INSERT INTO design_links (id, src_artifact_id, dst_kind, dst_id, rel, policy,
                                       origin, created_by, created_at)
             VALUES ('l1', ?, 'story', 'S1', 'implements', 'follow_latest', 'explicit', 'u1',
                     '2026-01-01T00:00:00Z')",
        )
        .bind(&ids[0])
        .execute(&ctx.pool)
        .await
        .unwrap();

        let (st, b, h) = call(&app, Method::GET, "/design/artifacts?limit=2", None).await;
        assert_eq!(st, StatusCode::OK);
        let page1 = json_of(&b);
        assert_eq!(page1.as_array().unwrap().len(), 2);
        let cursor = h
            .get("x-next-cursor")
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        let (st, b, h) = call(
            &app,
            Method::GET,
            &format!(
                "/design/artifacts?limit=2&cursor={}",
                cursor.replace('+', "%2B").replace('|', "%7C")
            ),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
        let page2 = json_of(&b);
        assert_eq!(page2.as_array().unwrap().len(), 1);
        assert!(h.get("x-next-cursor").is_none(), "a short page is the last");
        let mut all: Vec<String> = page1
            .as_array()
            .unwrap()
            .iter()
            .chain(page2.as_array().unwrap())
            .map(|a| a["id"].as_str().unwrap().to_string())
            .collect();
        all.sort();
        let mut want = ids.clone();
        want.sort();
        assert_eq!(all, want);
        let (_, b, _) = call(&app, Method::GET, "/design/artifacts?story_id=S1", None).await;
        let rows = json_of(&b);
        assert_eq!(rows.as_array().unwrap().len(), 1);
        assert_eq!(rows[0]["story_ids"], serde_json::json!(["S1"]));
        assert_eq!(rows[0]["id"], ids[0].as_str());
        let (st, _, _) = call(&app, Method::GET, "/design/artifacts?cursor=bogus", None).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn bulk_links_read_many_artifacts_in_one_call() {
        let (app, ctx) = app().await;
        let mk =
            |t: &str| serde_json::json!({ "workspace_id": "w1", "format": "html", "title": t });
        let mut ids = Vec::new();
        for t in ["A", "B", "C"] {
            let (_, b, _) = call(&app, Method::POST, "/design/artifacts", Some(mk(t))).await;
            ids.push(json_of(&b)["artifact"]["id"].as_str().unwrap().to_string());
        }
        let (a, b, c) = (&ids[0], &ids[1], &ids[2]);
        for (src, rel) in [(b, "embeds"), (c, "references")] {
            let (st, body, _) = call(
                &app,
                Method::POST,
                &format!("/design/artifacts/{src}/links"),
                Some(serde_json::json!({ "rel": rel, "dst_kind": "artifact", "dst_id": a })),
            )
            .await;
            assert_eq!(
                st,
                StatusCode::CREATED,
                "{}",
                String::from_utf8_lossy(&body)
            );
        }
        // An artifact in a workspace the caller can't view is skipped.
        sqlx::query(
            "INSERT INTO design_artifacts (id, workspace_id, studio, format, mime, title, status,
                                           created_by, created_by_kind, created_at, updated_at)
             VALUES ('HID', 'w-denied', 'frames', 'html', 'text/html', 'Hidden', 'draft',
                     'u9', 'user', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
        )
        .execute(&ctx.pool)
        .await
        .unwrap();

        let (st, body, _) = call(
            &app,
            Method::GET,
            &format!("/design/links?artifact_ids={a},{b},HID,nope&dir=both"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let v = json_of(&body);
        // B→A is counted once although both ends were requested; C→A too.
        assert_eq!(v["links"].as_array().unwrap().len(), 2, "{v}");
        let others: Vec<&str> = v["artifacts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x["id"].as_str().unwrap())
            .collect();
        assert_eq!(others, vec![c.as_str()], "only the other ends");

        let (_, body, _) = call(
            &app,
            Method::GET,
            &format!("/design/links?artifact_ids={a},{b}&dir=out"),
            None,
        )
        .await;
        let v = json_of(&body);
        assert_eq!(v["links"].as_array().unwrap().len(), 1);
        assert_eq!(v["links"][0]["src_artifact_id"], b.as_str());

        let (st, _, _) = call(&app, Method::GET, "/design/links?artifact_ids=", None).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let many = (0..101)
            .map(|i| format!("x{i}"))
            .collect::<Vec<_>>()
            .join(",");
        let (st, _, _) = call(
            &app,
            Method::GET,
            &format!("/design/links?artifact_ids={many}"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, _, _) = call(
            &app,
            Method::GET,
            &format!("/design/links?artifact_ids={a}&dir=sideways"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    async fn put_raw(app: &Router, uri: &str, bytes: Vec<u8>) -> (StatusCode, Vec<u8>) {
        let req = Request::builder()
            .method(Method::PUT)
            .uri(uri)
            .header("content-type", "application/octet-stream")
            .body(Body::from(bytes))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let body = resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec();
        (status, body)
    }

    #[tokio::test]
    async fn rendered_thumbnails_are_sniffed_capped_and_never_bump_updated_at() {
        let (app, _ctx) = app().await;
        let (_, b, _) = call(
            &app,
            Method::POST,
            "/design/artifacts",
            Some(serde_json::json!({ "workspace_id": "w1", "format": "html", "title": "T" })),
        )
        .await;
        let created = json_of(&b);
        let aid = created["artifact"]["id"].as_str().unwrap().to_string();
        let updated_at = created["artifact"]["updated_at"].clone();
        let uri = format!("/design/artifacts/{aid}/thumbnail");

        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        png.extend_from_slice(b"rest-of-a-png");
        let (st, body) = put_raw(&app, &uri, png.clone()).await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let a = json_of(&body);
        assert_eq!(
            a["thumb_blob"].as_str().unwrap(),
            crate::blobs::sha256_hex(&png)
        );
        assert_eq!(a["updated_at"], updated_at, "a thumbnail is not an edit");
        let (st, got, h) = call(&app, Method::GET, &uri, None).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(got, png);
        assert_eq!(h.get("content-type").unwrap(), "image/png");

        let mut webp = b"RIFF\x10\0\0\0WEBPVP8 ".to_vec();
        webp.extend_from_slice(b"payload");
        let (st, _) = put_raw(&app, &uri, webp.clone()).await;
        assert_eq!(st, StatusCode::OK);
        let (_, got, h) = call(&app, Method::GET, &uri, None).await;
        assert_eq!(got, webp);
        assert_eq!(h.get("content-type").unwrap(), "image/webp");

        let (st, _) = put_raw(&app, &uri, b"<svg/>".to_vec()).await;
        assert_eq!(st, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        let (st, _) = put_raw(&app, &uri, Vec::new()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let mut big = png.clone();
        big.resize(crate::service::MAX_THUMB_BYTES + 1, 0);
        let (st, _) = put_raw(&app, &uri, big).await;
        assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE);
        // The failed puts left the WebP in place.
        let (_, got, _) = call(&app, Method::GET, &uri, None).await;
        assert_eq!(got, webp);
    }

    async fn get_with_etag(
        app: &Router,
        uri: &str,
        etag: &str,
    ) -> (StatusCode, Vec<u8>, axum::http::HeaderMap) {
        let req = Request::builder()
            .method(Method::GET)
            .uri(uri)
            .header("if-none-match", etag)
            .body(Body::empty())
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec();
        (status, bytes, headers)
    }

    #[tokio::test]
    async fn conditional_gets_answer_304_and_versions_are_immutable() {
        let (app, _ctx) = app().await;
        let (_, b, _) = call(
            &app,
            Method::POST,
            "/design/artifacts",
            Some(serde_json::json!({
                "workspace_id": "w1", "format": "html", "title": "T", "content": "<p>1</p>"
            })),
        )
        .await;
        let aid = json_of(&b)["artifact"]["id"].as_str().unwrap().to_string();
        let uri = format!("/design/artifacts/{aid}/content");
        let (st, _, h) = call(&app, Method::GET, &uri, None).await;
        assert_eq!(st, StatusCode::OK);
        let etag = h.get("etag").unwrap().to_str().unwrap().to_string();
        assert_eq!(h.get("cache-control").unwrap(), CACHE_REVALIDATE);
        let (st, body, _) = get_with_etag(&app, &uri, &etag).await;
        assert_eq!(st, StatusCode::NOT_MODIFIED);
        assert!(body.is_empty(), "a 304 carries no blob");
        let (st, _, _) = get_with_etag(&app, &uri, "\"deadbeef\"").await;
        assert_eq!(st, StatusCode::OK, "a stale tag gets the bytes");
        // Version content by seq is immutable and revalidates the same way.
        let vuri = format!("/design/artifacts/{aid}/versions/1/content");
        let (st, _, h) = call(&app, Method::GET, &vuri, None).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(h.get("cache-control").unwrap(), CACHE_IMMUTABLE);
        let (st, _, _) = get_with_etag(&app, &vuri, &format!("W/{etag}")).await;
        assert_eq!(st, StatusCode::NOT_MODIFIED);
    }

    #[tokio::test]
    async fn restore_recommits_an_old_version_server_side() {
        let (app, ctx) = app().await;
        let (_, b, _) = call(
            &app,
            Method::POST,
            "/design/artifacts",
            Some(serde_json::json!({
                "workspace_id": "w1", "format": "html", "title": "T", "content": "<p>one</p>"
            })),
        )
        .await;
        let created = json_of(&b);
        let aid = created["artifact"]["id"].as_str().unwrap().to_string();
        let v1 = created["version"]["id"].as_str().unwrap().to_string();
        let (_, b, _) = call(
            &app,
            Method::PUT,
            &format!("/design/artifacts/{aid}/content"),
            Some(serde_json::json!({ "content": "<p>two</p>" })),
        )
        .await;
        let v2 = json_of(&b)["version"]["id"].as_str().unwrap().to_string();
        let blobs_before = ctx.design().blobs().usage().await.0;

        // A stale base is a 409, like a PUT.
        let (st, _, _) = call(
            &app,
            Method::POST,
            &format!("/design/artifacts/{aid}/versions/{v1}/restore"),
            Some(serde_json::json!({ "base_version": v1 })),
        )
        .await;
        assert_eq!(st, StatusCode::CONFLICT);
        let (st, b, _) = call(
            &app,
            Method::POST,
            &format!("/design/artifacts/{aid}/versions/v1/restore"),
            Some(serde_json::json!({ "base_version": v2 })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
        let saved = json_of(&b);
        assert_eq!(saved["version"]["seq"], 3);
        assert_eq!(saved["version"]["kind"], "restore");
        assert_eq!(saved["version"]["provenance"]["restored_from"], v1.as_str());
        let (_, got, _) = call(
            &app,
            Method::GET,
            &format!("/design/artifacts/{aid}/content"),
            None,
        )
        .await;
        assert_eq!(got, b"<p>one</p>");
        assert_eq!(
            ctx.design().blobs().usage().await.0,
            blobs_before,
            "the restored blob is reused, not copied"
        );
    }

    #[tokio::test]
    async fn sha_keyed_thumbnails_cache_forever_and_replaced_ones_are_gcd() {
        let (app, ctx) = app().await;
        let (_, b, _) = call(
            &app,
            Method::POST,
            "/design/artifacts",
            Some(serde_json::json!({ "workspace_id": "w1", "format": "html", "title": "T" })),
        )
        .await;
        let aid = json_of(&b)["artifact"]["id"].as_str().unwrap().to_string();
        let uri = format!("/design/artifacts/{aid}/thumbnail");
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        png.extend_from_slice(b"first");
        put_raw(&app, &uri, png.clone()).await;
        let sha1 = crate::blobs::sha256_hex(&png);
        let (_, _, h) = call(&app, Method::GET, &format!("{uri}?v={sha1}"), None).await;
        assert_eq!(h.get("cache-control").unwrap(), CACHE_IMMUTABLE);
        let (_, _, h) = call(&app, Method::GET, &uri, None).await;
        assert_eq!(h.get("cache-control").unwrap(), CACHE_REVALIDATE);
        let (st, _, _) = get_with_etag(&app, &uri, &format!("\"{sha1}\"")).await;
        assert_eq!(st, StatusCode::NOT_MODIFIED);

        let mut png2 = png.clone();
        png2.extend_from_slice(b"-second");
        put_raw(&app, &uri, png2).await;
        assert!(
            !ctx.design().blobs().exists(&sha1).await,
            "the replaced thumbnail is GC'd at once"
        );
    }

    /// R4 budget: a 4 MB `PUT …/content` (the biggest realistic autosave)
    /// never blocks a tokio worker — body parse, base64 decode, validation,
    /// hashing and the blob write all run off the runtime. One worker + a
    /// 1 ms ticker; the worst tick gap is the lag (best of three attempts so
    /// one OS preemption on a loaded box isn't a failure; a real regression
    /// blocks every attempt). `OTTO_RUNTIME_LAG_BUDGET_MS` (default 20).
    #[test]
    fn put_content_4mb_never_blocks_a_worker() {
        use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
        use std::time::{Duration, Instant};
        let budget = Duration::from_millis(
            std::env::var("OTTO_RUNTIME_LAG_BUDGET_MS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(20),
        );
        let attempt = || -> (Duration, Duration) {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .max_blocking_threads(4)
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async {
                let (app, _ctx) = app().await;
                let (st, b, _) = call(
                    &app,
                    Method::POST,
                    "/design/artifacts",
                    Some(serde_json::json!({
                        "workspace_id": "w1", "format": "html", "title": "Big",
                        "content": "<p>0</p>"
                    })),
                )
                .await;
                assert_eq!(st, StatusCode::CREATED, "{}", String::from_utf8_lossy(&b));
                let aid = json_of(&b)["artifact"]["id"].as_str().unwrap().to_string();
                let html = format!("<div>{}</div>", "x".repeat(4 * 1024 * 1024));
                let body = serde_json::json!({ "content": html }).to_string();

                let stop = Arc::new(AtomicBool::new(false));
                let worst = Arc::new(AtomicU64::new(0));
                let ticker = {
                    let (stop, worst) = (stop.clone(), worst.clone());
                    tokio::spawn(async move {
                        let mut iv = tokio::time::interval(Duration::from_millis(1));
                        iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                        iv.tick().await;
                        let mut last = Instant::now();
                        while !stop.load(Ordering::Relaxed) {
                            iv.tick().await;
                            let now = Instant::now();
                            let lag = now
                                .duration_since(last)
                                .saturating_sub(Duration::from_millis(1));
                            worst.fetch_max(lag.as_micros() as u64, Ordering::Relaxed);
                            last = now;
                        }
                    })
                };
                tokio::time::sleep(Duration::from_millis(20)).await;
                worst.store(0, Ordering::Relaxed);
                let t0 = Instant::now();
                let req = Request::builder()
                    .method(Method::PUT)
                    .uri(format!("/design/artifacts/{aid}/content"))
                    .header("content-type", "application/json")
                    .body(Body::from(body))
                    .unwrap();
                let st = tokio::spawn(app.clone().oneshot(req))
                    .await
                    .unwrap()
                    .unwrap()
                    .status();
                let took = t0.elapsed();
                tokio::time::sleep(Duration::from_millis(5)).await;
                stop.store(true, Ordering::Relaxed);
                let _ = ticker.await;
                assert_eq!(st, StatusCode::OK);
                (Duration::from_micros(worst.load(Ordering::Relaxed)), took)
            })
        };
        let mut best = (Duration::MAX, Duration::ZERO);
        for _ in 0..3 {
            let r = attempt();
            if r.0 < best.0 {
                best = r;
            }
            if best.0 < budget {
                break;
            }
        }
        println!(
            "design 4 MB PUT content: worst worker lag {:?}, request {:?}",
            best.0, best.1
        );
        assert!(
            best.0 < budget,
            "a 4 MB content PUT blocked a worker for {:?} (budget {budget:?})",
            best.0
        );
    }

    /// Auto-tidy is root-only and opt-in: a non-root caller can neither read
    /// the gauge nor flip the toggle, and nothing changes.
    #[tokio::test]
    async fn auto_tidy_toggle_is_root_only() {
        let (app, ctx) = app().await;
        let (st, _, _) = call(
            &app,
            Method::PUT,
            "/design/admin/auto-tidy",
            Some(serde_json::json!({ "enabled": true })),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        let (st, _, _) = call(&app, Method::GET, "/design/admin/storage", None).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        assert!(!ctx.design().auto_tidy_setting().await.unwrap());
    }

    /// A graph row mirrored from a legacy source, the way `import` makes one.
    async fn mirror_of(ctx: &TestCtx, kind: &str, id: &str) -> String {
        ctx.design()
            .create_artifact(CreateInput {
                workspace_id: "w1".into(),
                project_id: None,
                studio: None,
                format: "html".into(),
                title: "Mirror".into(),
                tags: vec![],
                meta: Value::Null,
                content: Some(b"<p>legacy</p>".to_vec()),
                story_id: None,
                derived_from: None,
                created_by: "u1".into(),
                author: Author::system("import"),
                message: None,
                source: Some((kind.to_string(), id.to_string())),
                created_at: None,
                version_kind: Some("import".into()),
                validate: false,
                provenance: None,
            })
            .await
            .unwrap()
            .artifact
            .id
    }

    #[tokio::test]
    async fn mirrored_artifacts_refuse_writes_until_adopted() {
        let (app, ctx) = app().await;
        let aid = mirror_of(&ctx, crate::import::SOURCE_SCENE, "sc1").await;
        let writes = |aid: &str| {
            vec![
                (
                    Method::PUT,
                    format!("/design/artifacts/{aid}/content"),
                    serde_json::json!({ "content": "<p>here</p>" }),
                ),
                (
                    Method::POST,
                    format!("/design/artifacts/{aid}/versions"),
                    serde_json::json!({ "message": "named", "content": "<p>named</p>" }),
                ),
                (
                    Method::POST,
                    format!("/design/artifacts/{aid}/versions/v1/restore"),
                    serde_json::json!({}),
                ),
                (
                    Method::POST,
                    format!("/design/artifacts/{aid}/links"),
                    serde_json::json!({ "rel": "references", "dst_kind": "url", "dst_id": "https://example.com" }),
                ),
            ]
        };
        for (method, uri, body) in writes(&aid) {
            let (st, b, _) = call(&app, method.clone(), &uri, Some(body)).await;
            assert_eq!(st, StatusCode::CONFLICT, "{method} {uri}");
            let p = json_of(&b);
            assert_eq!(
                p["code"],
                crate::mirror::MIRRORED_CODE,
                "{method} {uri}: {p}"
            );
            assert!(p["message"].as_str().unwrap().contains("/adopt"), "{p}");
        }
        // Reads and metadata stay open; nothing was written.
        let (_, b, _) = call(
            &app,
            Method::GET,
            &format!("/design/artifacts/{aid}/versions"),
            None,
        )
        .await;
        assert_eq!(json_of(&b).as_array().unwrap().len(), 1);

        // "Edit here" (idempotent), then every write works.
        for _ in 0..2 {
            let (st, b, _) = call(
                &app,
                Method::POST,
                &format!("/design/artifacts/{aid}/adopt"),
                None,
            )
            .await;
            assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
            assert_eq!(json_of(&b)["meta"]["adopted"], true);
        }
        let expected = [
            StatusCode::OK,
            StatusCode::CREATED,
            StatusCode::OK,
            StatusCode::CREATED,
        ];
        for ((method, uri, body), want) in writes(&aid).into_iter().zip(expected) {
            let (st, b, _) = call(&app, method.clone(), &uri, Some(body)).await;
            assert_eq!(st, want, "{method} {uri}: {}", String::from_utf8_lossy(&b));
        }
        let signals = ctx
            .design()
            .store()
            .list_signals(None, Some(aid.as_str()), Some("adopted"), None, 10)
            .await
            .unwrap();
        assert_eq!(
            signals.len(),
            1,
            "one adopt signal, however often it is called"
        );
        // A PATCH can't un-adopt (only the adopt route writes the flag).
        let (st, b, _) = call(
            &app,
            Method::PATCH,
            &format!("/design/artifacts/{aid}"),
            Some(serde_json::json!({ "meta": { "adopted": null, "note": "x" } })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(json_of(&b)["meta"]["adopted"], true);
        assert_eq!(json_of(&b)["meta"]["note"], "x");

        // Adopting a design that mirrors nothing is a 400.
        let (_, b, _) = call(
            &app,
            Method::POST,
            "/design/artifacts",
            Some(serde_json::json!({ "workspace_id": "w1", "format": "html", "title": "Own" })),
        )
        .await;
        let own = json_of(&b)["artifact"]["id"].as_str().unwrap().to_string();
        let (st, _, _) = call(
            &app,
            Method::POST,
            &format!("/design/artifacts/{own}/adopt"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn list_filters_by_source() {
        let (app, ctx) = app().await;
        let scene = mirror_of(&ctx, crate::import::SOURCE_SCENE, "sc1").await;
        let att = mirror_of(&ctx, crate::import::SOURCE_ATTACHMENT, "att1").await;
        call(
            &app,
            Method::POST,
            "/design/artifacts",
            Some(serde_json::json!({ "workspace_id": "w1", "format": "html", "title": "Own" })),
        )
        .await;
        let ids = |b: &[u8]| -> Vec<String> {
            json_of(b)
                .as_array()
                .unwrap()
                .iter()
                .map(|a| a["id"].as_str().unwrap().to_string())
                .collect()
        };
        let (_, b, _) = call(&app, Method::GET, "/design/artifacts", None).await;
        assert_eq!(ids(&b).len(), 3);
        let (st, b, _) = call(
            &app,
            Method::GET,
            "/design/artifacts?source_kind=canvas_scene&source_id=sc1",
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(ids(&b), vec![scene.clone()]);
        let (_, b, _) = call(
            &app,
            Method::GET,
            "/design/artifacts?source_kind=product_attachment",
            None,
        )
        .await;
        assert_eq!(ids(&b), vec![att]);
        let (_, b, _) = call(
            &app,
            Method::GET,
            "/design/artifacts?source_kind=canvas_scene&source_id=nope",
            None,
        )
        .await;
        assert!(ids(&b).is_empty());
        let (st, _, _) = call(
            &app,
            Method::GET,
            "/design/artifacts?source_kind=nope",
            None,
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        // An archived mirror (its source vanished) is found with include_archived.
        call(
            &app,
            Method::DELETE,
            &format!("/design/artifacts/{scene}"),
            None,
        )
        .await;
        let q = "/design/artifacts?source_kind=canvas_scene&source_id=sc1";
        let (_, b, _) = call(&app, Method::GET, q, None).await;
        assert!(ids(&b).is_empty());
        let (_, b, _) = call(
            &app,
            Method::GET,
            &format!("{q}&include_archived=true"),
            None,
        )
        .await;
        assert_eq!(ids(&b), vec![scene]);
    }

    #[tokio::test]
    async fn versions_page_with_a_total() {
        let (app, _ctx) = app().await;
        let (_, b, _) = call(
            &app,
            Method::POST,
            "/design/artifacts",
            Some(serde_json::json!({ "workspace_id": "w1", "format": "html", "title": "P", "content": "<p>1</p>" })),
        )
        .await;
        let aid = json_of(&b)["artifact"]["id"].as_str().unwrap().to_string();
        for n in 2..=5 {
            let (st, _, _) = call(
                &app,
                Method::PUT,
                &format!("/design/artifacts/{aid}/content"),
                Some(serde_json::json!({ "content": format!("<p>{n}</p>") })),
            )
            .await;
            assert_eq!(st, StatusCode::OK);
        }
        let (st, b, h) = call(
            &app,
            Method::GET,
            &format!("/design/artifacts/{aid}/versions?limit=2&offset=1"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let seqs: Vec<i64> = json_of(&b)
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["seq"].as_i64().unwrap())
            .collect();
        assert_eq!(seqs, vec![4, 3], "newest first, one skipped");
        assert_eq!(h.get("x-total-count").unwrap(), "5");
        // The total follows the kind filter.
        let (_, b, h) = call(
            &app,
            Method::GET,
            &format!("/design/artifacts/{aid}/versions?kind=autosave"),
            None,
        )
        .await;
        assert_eq!(json_of(&b).as_array().unwrap().len(), 4);
        assert_eq!(h.get("x-total-count").unwrap(), "4");
    }

    #[tokio::test]
    async fn shipped_needs_an_approved_version() {
        let (app, _ctx) = app().await;
        let (_, b, _) = call(
            &app,
            Method::POST,
            "/design/artifacts",
            Some(serde_json::json!({ "workspace_id": "w1", "format": "html", "title": "S", "content": "<p>s</p>" })),
        )
        .await;
        let aid = json_of(&b)["artifact"]["id"].as_str().unwrap().to_string();
        let ship = serde_json::json!({ "status": "shipped" });
        let uri = format!("/design/artifacts/{aid}");
        let (st, _, _) = call(&app, Method::PATCH, &uri, Some(ship.clone())).await;
        assert_eq!(st, StatusCode::CONFLICT);
        let (_, b, _) = call(&app, Method::GET, &uri, None).await;
        assert_eq!(json_of(&b)["artifact"]["status"], "draft");
        call(
            &app,
            Method::POST,
            &format!("{uri}/approve"),
            Some(serde_json::json!({})),
        )
        .await;
        let (st, b, _) = call(&app, Method::PATCH, &uri, Some(ship)).await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
        assert_eq!(json_of(&b)["status"], "shipped");
    }

    #[tokio::test]
    async fn default_visible_workspaces_filters_via_batch_membership_query() {
        struct DbCtx {
            pool: otto_state::DbPool,
            dir: Arc<tempfile::TempDir>,
            roles: Arc<dyn RoleChecker>,
        }
        impl DesignCtx for DbCtx {
            fn design(&self) -> DesignService {
                DesignService::new(self.pool.clone(), self.dir.path(), None)
            }
            fn roles(&self) -> &Arc<dyn RoleChecker> {
                &self.roles
            }
        }
        let pool = otto_state::db::test_pool().await;
        let users = otto_state::UsersRepo::new(pool.clone());
        let workspaces = otto_state::WorkspacesRepo::new(pool.clone());
        let root = users.create("root", "h", "Root", true).await.unwrap();
        let member = users.create("member", "h", "Member", false).await.unwrap();
        let ws_ok = workspaces
            .create("Allowed", "/tmp/a", &root.id)
            .await
            .unwrap();
        let ws_no = workspaces
            .create("Denied", "/tmp/b", &root.id)
            .await
            .unwrap();
        workspaces
            .set_member(&ws_ok.id, &member.id, WorkspaceRole::Viewer)
            .await
            .unwrap();

        let dir = Arc::new(tempfile::tempdir().unwrap());
        let ctx = Arc::new(DbCtx {
            pool: pool.clone(),
            dir,
            roles: Arc::new(Roles),
        });
        let root_app = router(ctx.clone()).layer(Extension(AuthUser(root)));
        for (ws, title) in [(&ws_ok.id, "Visible"), (&ws_no.id, "Hidden")] {
            let (st, b, _) = call(
                &root_app,
                Method::POST,
                "/design/artifacts",
                Some(serde_json::json!({
                    "workspace_id": ws,
                    "format": "html",
                    "title": title,
                    "content": "<p>ok</p>"
                })),
            )
            .await;
            assert_eq!(st, StatusCode::CREATED, "{}", String::from_utf8_lossy(&b));
        }

        let app = router(ctx).layer(Extension(AuthUser(member)));
        let (st, body, _) = call(&app, Method::GET, "/design/artifacts", None).await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let parsed = json_of(&body);
        let titles: Vec<&str> = parsed
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["title"].as_str().unwrap())
            .collect();
        assert_eq!(titles, vec!["Visible"]);
    }

    #[tokio::test]
    async fn project_epic_story_id_rejects_cross_workspace_story() {
        struct DbCtx {
            pool: otto_state::DbPool,
            dir: Arc<tempfile::TempDir>,
            roles: Arc<dyn RoleChecker>,
        }
        impl DesignCtx for DbCtx {
            fn design(&self) -> DesignService {
                DesignService::new(self.pool.clone(), self.dir.path(), None)
            }
            fn roles(&self) -> &Arc<dyn RoleChecker> {
                &self.roles
            }
        }
        let pool = otto_state::db::test_pool().await;
        let users = otto_state::UsersRepo::new(pool.clone());
        let workspaces = otto_state::WorkspacesRepo::new(pool.clone());
        let root = users.create("root", "h", "Root", true).await.unwrap();
        let ws_a = workspaces.create("A", "/tmp/a", &root.id).await.unwrap();
        let ws_b = workspaces.create("B", "/tmp/b", &root.id).await.unwrap();
        let now = chrono::Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO product_stories (id, workspace_id, source_kind, account_id, source_key, title, url, created_by, created_at, updated_at) \
             VALUES ('story-b', ?, 'jira', 'acc-1', 'B-1', 'Secret B', 'https://example.com/B-1', ?, ?, ?)",
        )
        .bind(&ws_b.id)
        .bind(&root.id)
        .bind(&now)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();

        let dir = Arc::new(tempfile::tempdir().unwrap());
        let ctx = Arc::new(DbCtx {
            pool,
            dir,
            roles: Arc::new(Roles),
        });
        let app = router(ctx).layer(Extension(AuthUser(root)));

        // Creating a project in Workspace A linked to Workspace B's story returns 404.
        let (st, _, _) = call(
            &app,
            Method::POST,
            "/design/projects",
            Some(serde_json::json!({
                "workspace_id": ws_a.id,
                "name": "Proj A",
                "epic_story_id": "story-b"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::NOT_FOUND);

        // Creating a project in Workspace A without a story succeeds, then PATCHing
        // epic_story_id to Workspace B's story returns 404.
        let (st, body, _) = call(
            &app,
            Method::POST,
            "/design/projects",
            Some(serde_json::json!({
                "workspace_id": ws_a.id,
                "name": "Proj A"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        let pid = json_of(&body)["id"].as_str().unwrap().to_string();
        let (st, _, _) = call(
            &app,
            Method::PATCH,
            &format!("/design/projects/{pid}"),
            Some(serde_json::json!({ "epic_story_id": "story-b" })),
        )
        .await;
        assert_eq!(st, StatusCode::NOT_FOUND);
    }
}
