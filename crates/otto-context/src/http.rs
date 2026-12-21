//! Axum router for the Otto library + per-workspace context endpoints.
//! All paths are relative to the `/api/v1` mount point.
//!
//! The library is instance-global: reads are allowed to any authenticated
//! member, writes are root-only. Per-workspace context follows the standard
//! workspace-role gate (Viewer read / Admin write / Editor materialize).

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use otto_core::api::{
    ContextPreviewProvider, ContextPreviewReq, ContextPreviewResp, CreateLibrarySkillReq,
    GlobalSoulReq, GlobalSoulResp, LibraryContext, LibrarySkill, LibrarySoul,
    MaterializeProviderResult, MaterializeResp, Problem, ProviderSkillContent, ProviderSkillInfo,
    SkillFileContentResp, SkillFileEntry, UpdateWorkspaceContextReq, UpsertLibraryEntryReq,
    WorkspaceContextConfig,
};
use otto_core::auth::{AuthUser, RoleChecker};
use otto_core::domain::WorkspaceRole;
use otto_core::{Error, Id};
use otto_state::WorkspacesRepo;
use serde::{Deserialize, Serialize};

use crate::library::Library;
use crate::user_skills::KeptCopy;
use crate::{config, materialize};

/// Dependencies the context router needs from the host application state.
pub trait ContextCtx: Send + Sync + 'static {
    fn library(&self) -> &Library;
    fn workspaces(&self) -> &WorkspacesRepo;
    fn roles(&self) -> &Arc<dyn RoleChecker>;
    /// Optional workspace memory repository for intent-aware context assembly.
    /// Defaults to `None` so existing implementors remain source-compatible.
    fn memories(&self) -> Option<otto_state::MemoriesRepo> {
        None
    }
}

// ---------------------------------------------------------------------------
// Error → response
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct ApiErr(Error);

impl From<Error> for ApiErr {
    fn from(e: Error) -> Self {
        Self(e)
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
        let body = Problem {
            code: self.0.code().to_string(),
            message: self.0.public_message(),
        };
        (status, Json(body)).into_response()
    }
}

type ApiResult<T> = std::result::Result<T, ApiErr>;

/// Library writes are root-only.
fn require_root(user: &AuthUser) -> Result<(), ApiErr> {
    if otto_core::auth::root_authority(&user.0) {
        Ok(())
    } else if user.0.is_root {
        Err(otto_core::auth::root_refusal().into())
    } else {
        Err(Error::Forbidden("library writes require root".into()).into())
    }
}

// ---------------------------------------------------------------------------
// Router
// ---------------------------------------------------------------------------

/// Build the context router. Paths are relative to the `/api/v1` mount point.
pub fn router(ctx: Arc<dyn ContextCtx>) -> Router {
    Router::new()
        // Library: skills
        .route("/library/skills", get(list_skills).post(create_skill))
        // Multi-file skill editing (Skills Lab). Static `import` segment is
        // registered before the `{name}` param so it is never shadowed.
        .route("/library/skills/import", post(import_skill))
        .route("/library/skills/{name}/files", get(list_skill_files))
        .route(
            "/library/skills/{name}/file",
            get(get_skill_file)
                .put(put_skill_file)
                .delete(delete_skill_file),
        )
        .route(
            "/library/skills/{name}",
            get(get_skill).put(put_skill).delete(delete_skill),
        )
        // Provider-global skills (~/.claude, $CODEX_HOME, ~/.gemini for agy) — read-only.
        .route("/library/provider-skills", get(list_provider_skills))
        .route(
            "/library/provider-skills/{provider}/{name}/file",
            get(get_provider_skill_file),
        )
        .route(
            "/library/provider-skills/{provider}/{name}",
            get(get_provider_skill),
        )
        // Library: souls
        .route("/library/souls", get(list_souls))
        .route(
            "/library/souls/{name}",
            get(get_soul).put(put_soul).delete(delete_soul),
        )
        // Library: context
        .route("/library/context", get(list_context))
        .route(
            "/library/context/{name}",
            get(get_context).put(put_context).delete(delete_context),
        )
        // Library: global default soul
        .route(
            "/library/default-soul",
            get(get_default_soul).put(set_default_soul),
        )
        // Per-workspace context config
        .route(
            "/workspaces/{id}/context",
            get(get_ws_context).put(update_ws_context),
        )
        .route("/workspaces/{id}/context/materialize", post(materialize_ws))
        .route("/workspaces/{id}/context/preview", post(preview_ws))
        .with_state(ctx)
}

// ---------------------------------------------------------------------------
// Library: skills
// ---------------------------------------------------------------------------

async fn list_skills(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(_user): Extension<AuthUser>,
) -> ApiResult<Json<Vec<LibrarySkill>>> {
    let lib = s.library().clone();
    Ok(Json(off_runtime(move || lib.list_skills()).await?))
}

async fn get_skill(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(_user): Extension<AuthUser>,
    Path(name): Path<String>,
) -> ApiResult<Json<LibrarySkill>> {
    let lib = s.library().clone();
    let key = name.clone();
    off_runtime(move || lib.get_skill(&key))
        .await?
        .map(Json)
        .ok_or_else(|| Error::NotFound(format!("skill '{name}'")).into())
}

async fn put_skill(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(name): Path<String>,
    Json(req): Json<UpsertLibraryEntryReq>,
) -> ApiResult<Json<WithKept<LibrarySkill>>> {
    require_root(&user)?;
    // `write_atomic` fsyncs (F_FULLFSYNC on macOS) twice: off the runtime.
    let library = s.library().clone();
    let entry = off_runtime(move || {
        library
            .put_skill(&name, &req.body)
            .map_err(|e| Error::Invalid(format!("put skill: {e}")))?;
        let kept_copies = refresh_provider_copies(&library, &name);
        let inner = library
            .get_skill(&name)
            .ok_or_else(|| Error::Internal("skill not found after put".into()))?;
        Ok::<_, Error>(WithKept { inner, kept_copies })
    })
    .await??;
    Ok(Json(entry))
}

async fn delete_skill(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(name): Path<String>,
) -> ApiResult<Response> {
    require_root(&user)?;
    // The tree is moved into `<library>/skills-backup/`, not destroyed.
    let library = s.library().clone();
    let kept = off_runtime(move || {
        library
            .delete_skill(&name)
            .map_err(|e| Error::Invalid(format!("delete skill: {e}")))?;
        // Also remove the user-level provider copies Otto owns (per-dir
        // manifest); a user-authored skill of the same name is left untouched
        // and an edited owned copy is moved to `provider-skills-backup/`.
        // Best-effort: the library delete already succeeded, so a
        // provider-dir hiccup only warns.
        Ok::<_, Error>(
            crate::user_skills::uninstall(&library.root, &name).unwrap_or_else(|e| {
                tracing::warn!(skill = %name, error = %e, "remove user-level skill copies failed");
                Vec::new()
            }),
        )
    })
    .await??;
    Ok(kept_reply(kept))
}

/// A reply plus `kept_copies`: the hand-edited provider copies the write moved
/// to `<library>/provider-skills-backup/` (omitted when there are none).
#[derive(Serialize)]
struct WithKept<T: Serialize> {
    #[serde(flatten)]
    inner: T,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    kept_copies: Vec<KeptCopy>,
}

/// 204 as before, or 200 `{ "kept_copies": [...] }` when a hand-edited
/// provider copy was moved aside.
fn kept_reply(kept_copies: Vec<KeptCopy>) -> Response {
    if kept_copies.is_empty() {
        return StatusCode::NO_CONTENT.into_response();
    }
    Json(serde_json::json!({ "kept_copies": kept_copies })).into_response()
}

// ---------------------------------------------------------------------------
// Library: multi-file skill editing (Skills Lab)
// ---------------------------------------------------------------------------

/// Map a library `io::Error` to the API error taxonomy.
/// Run library/bundle filesystem work on the blocking pool. Materialize and
/// preview copy skill trees, read and write bundle files and may build the
/// repo map (a walk + parse of the whole working tree); a skill import unpacks
/// a zip. Done inline, each parked the tokio worker serving the request — and
/// with it every terminal socket scheduled on that worker.
async fn off_runtime<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Error> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| Error::Internal(format!("context task: {e}")))
}

fn map_io(ctx: &str, e: std::io::Error) -> Error {
    match e.kind() {
        std::io::ErrorKind::NotFound => Error::NotFound(ctx.to_string()),
        std::io::ErrorKind::AlreadyExists => Error::Conflict(format!("{ctx}: already exists")),
        std::io::ErrorKind::InvalidInput => Error::Invalid(format!("{ctx}: {e}")),
        _ => Error::Internal(format!("{ctx}: {e}")),
    }
}

#[derive(Deserialize)]
struct FileQuery {
    path: String,
}

#[derive(Deserialize)]
struct ImportQuery {
    name: Option<String>,
}

async fn list_skill_files(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(_user): Extension<AuthUser>,
    Path(name): Path<String>,
) -> ApiResult<Json<Vec<SkillFileEntry>>> {
    let lib = s.library().clone();
    let key = name.clone();
    let files = off_runtime(move || {
        lib.get_skill(&key)
            .map(|_| lib.list_skill_files(&key))
            .ok_or_else(|| Error::NotFound(format!("skill '{key}'")))
    })
    .await??;
    Ok(Json(files))
}

/// `GET /library/skills/{name}/file` — the file plus `hash`, the SHA-256 of
/// its bytes on disk, which the editor sends back as `if_hash` on save.
#[derive(Serialize)]
struct SkillFileWithHash {
    #[serde(flatten)]
    file: SkillFileContentResp,
    hash: String,
}

async fn get_skill_file(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(_user): Extension<AuthUser>,
    Path(name): Path<String>,
    Query(q): Query<FileQuery>,
) -> ApiResult<Json<SkillFileWithHash>> {
    let lib = s.library().clone();
    let path = q.path;
    let out = off_runtime(move || {
        let (content, binary, hash) = lib
            .read_skill_file_with_hash(&name, &path)
            .ok_or_else(|| Error::NotFound(format!("file '{path}' in skill '{name}'")))?;
        Ok::<_, Error>(SkillFileWithHash {
            file: SkillFileContentResp {
                path,
                content,
                binary,
            },
            hash,
        })
    })
    .await??;
    Ok(Json(out))
}

/// `PUT /library/skills/{name}/file` body (`otto_core::api::WriteSkillFileReq`
/// plus the conflict check).
#[derive(Deserialize)]
struct WriteSkillFileBody {
    path: String,
    content: String,
    #[serde(default)]
    create_only: bool,
    /// SHA-256 of the file as the writer read it. When set and the file on
    /// disk no longer matches, nothing is written and the reply is 409 with
    /// `current_hash` (`null` when the file is gone).
    #[serde(default)]
    if_hash: Option<String>,
    /// Reply `{ files, kept_copies? }` instead of the bare file list, so the
    /// editor can say where a hand-edited provider copy was kept.
    #[serde(default)]
    report: bool,
}

/// After a Library edit, re-copy the skill into the provider skill folders
/// whose manifest says Otto owns that copy (`~/.claude/skills`, …), so the
/// CLIs run what the person just saved. Returns the hand-edited copies that
/// were moved aside first. Best effort: the Library write already succeeded,
/// so a provider-dir hiccup only warns.
fn refresh_provider_copies(lib: &Library, name: &str) -> Vec<KeptCopy> {
    let Some(src) = lib.skill_dir(name).filter(|d| d.is_dir()) else {
        return Vec::new();
    };
    match crate::user_skills::refresh_owned(&lib.root, name, &src) {
        Ok(report) => report.kept,
        Err(e) => {
            tracing::warn!(skill = %name, error = %e, "refresh user-level skill copies failed");
            Vec::new()
        }
    }
}

async fn put_skill_file(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(name): Path<String>,
    Json(req): Json<WriteSkillFileBody>,
) -> ApiResult<Response> {
    require_root(&user)?;
    if s.library().get_skill(&name).is_none() {
        return Err(Error::NotFound(format!("skill '{name}'")).into());
    }
    let lib = s.library().clone();
    let report = req.report;
    let written = off_runtime(move || {
        let written = match (req.create_only, req.if_hash.as_deref()) {
            (true, _) => lib.create_skill_file(&name, &req.path, &req.content),
            (false, None) => lib.write_skill_file(&name, &req.path, &req.content),
            (false, Some(base)) => {
                match lib
                    .write_skill_file_if(&name, &req.path, &req.content, base)
                    .map_err(|e| map_io("write skill file", e))?
                {
                    Ok(()) => Ok(()),
                    Err(stale) => return Ok::<_, Error>(Err(stale)),
                }
            }
        };
        written.map_err(|e| map_io("write skill file", e))?;
        let kept = refresh_provider_copies(&lib, &name);
        Ok(Ok((lib.list_skill_files(&name), kept)))
    })
    .await??;
    match written {
        Ok((files, kept_copies)) if report => Ok(Json(serde_json::json!({
            "files": files,
            "kept_copies": kept_copies,
        }))
        .into_response()),
        Ok((files, _)) => Ok(Json(files).into_response()),
        Err(stale) => Ok(stale_file_response(stale.current)),
    }
}

/// 409 for a save based on an older read: the Problem shape plus the hash the
/// file has now, so the editor can offer "Reload theirs / Keep mine".
fn stale_file_response(current: Option<String>) -> Response {
    let err = Error::Conflict("the file changed since it was opened".into());
    let body = serde_json::json!({
        "code": err.code(),
        "message": err.to_string(),
        "current_hash": current,
    });
    (StatusCode::CONFLICT, Json(body)).into_response()
}

async fn delete_skill_file(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(name): Path<String>,
    Query(q): Query<FileQuery>,
) -> ApiResult<Response> {
    require_root(&user)?;
    let lib = s.library().clone();
    let kept = off_runtime(move || {
        lib.delete_skill_file(&name, &q.path)
            .map_err(|e| map_io("delete skill file", e))?;
        Ok::<_, Error>(refresh_provider_copies(&lib, &name))
    })
    .await??;
    Ok(kept_reply(kept))
}

async fn create_skill(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(user): Extension<AuthUser>,
    Json(req): Json<CreateLibrarySkillReq>,
) -> ApiResult<Json<LibrarySkill>> {
    require_root(&user)?;
    let lib = s.library().clone();
    let skill = off_runtime(move || {
        lib.create_skill(
            &req.name,
            &req.category,
            &req.description,
            req.body.as_deref(),
        )
        .map_err(|e| map_io("create skill", e))?;
        lib.get_skill(&req.name)
            .ok_or_else(|| Error::Internal("skill not found after create".into()))
    })
    .await??;
    Ok(Json(skill))
}

/// Import a skill package from a raw zip request body. Optional `?name=` overrides
/// the derived skill name.
async fn import_skill(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(user): Extension<AuthUser>,
    Query(q): Query<ImportQuery>,
    body: Bytes,
) -> ApiResult<Json<WithKept<LibrarySkill>>> {
    require_root(&user)?;
    if body.is_empty() {
        return Err(Error::Invalid("empty upload".into()).into());
    }
    let library = s.library().clone();
    let skill = off_runtime(move || {
        let name = library
            .import_zip(&body, q.name.as_deref())
            .map_err(|e| map_io("import skill", e))?;
        let kept_copies = refresh_provider_copies(&library, &name);
        let inner = library
            .get_skill(&name)
            .ok_or_else(|| Error::Internal("skill not found after import".into()))?;
        Ok::<_, Error>(WithKept { inner, kept_copies })
    })
    .await??;
    Ok(Json(skill))
}

// ---------------------------------------------------------------------------
// Provider-global skills (read-only view + review source)
// ---------------------------------------------------------------------------

async fn list_provider_skills(
    State(_s): State<Arc<dyn ContextCtx>>,
    Extension(_user): Extension<AuthUser>,
) -> ApiResult<Json<Vec<ProviderSkillInfo>>> {
    let skills = off_runtime(crate::provider_skills::list).await?;
    Ok(Json(skills))
}

async fn get_provider_skill(
    State(_s): State<Arc<dyn ContextCtx>>,
    Extension(_user): Extension<AuthUser>,
    Path((provider, name)): Path<(String, String)>,
) -> ApiResult<Json<ProviderSkillContent>> {
    let (p, n) = (provider.clone(), name.clone());
    off_runtime(move || crate::provider_skills::content(&p, &n))
        .await?
        .map(Json)
        .ok_or_else(|| Error::NotFound(format!("provider skill '{provider}/{name}'")).into())
}

async fn get_provider_skill_file(
    State(_s): State<Arc<dyn ContextCtx>>,
    Extension(_user): Extension<AuthUser>,
    Path((provider, name)): Path<(String, String)>,
    Query(q): Query<FileQuery>,
) -> ApiResult<Json<SkillFileContentResp>> {
    let (p, n, rel) = (provider.clone(), name.clone(), q.path.clone());
    off_runtime(move || crate::provider_skills::read_file(&p, &n, &rel))
        .await?
        .map(Json)
        .ok_or_else(|| {
            Error::NotFound(format!(
                "file '{}' in provider skill '{provider}/{name}'",
                q.path
            ))
            .into()
        })
}

// ---------------------------------------------------------------------------
// Library: souls
// ---------------------------------------------------------------------------

async fn list_souls(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(_user): Extension<AuthUser>,
) -> ApiResult<Json<Vec<LibrarySoul>>> {
    Ok(Json(s.library().list_souls()))
}

async fn get_soul(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(_user): Extension<AuthUser>,
    Path(name): Path<String>,
) -> ApiResult<Json<LibrarySoul>> {
    s.library()
        .get_soul(&name)
        .map(Json)
        .ok_or_else(|| Error::NotFound(format!("soul '{name}'")).into())
}

async fn put_soul(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(name): Path<String>,
    Json(req): Json<UpsertLibraryEntryReq>,
) -> ApiResult<Json<LibrarySoul>> {
    require_root(&user)?;
    // `write_atomic` fsyncs (F_FULLFSYNC on macOS) twice: off the runtime.
    let library = s.library().clone();
    let entry = off_runtime(move || {
        library
            .put_soul(&name, &req.body)
            .map_err(|e| Error::Invalid(format!("put soul: {e}")))?;
        library
            .get_soul(&name)
            .ok_or_else(|| Error::Internal("soul not found after put".into()))
    })
    .await??;
    Ok(Json(entry))
}

async fn delete_soul(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(name): Path<String>,
) -> ApiResult<StatusCode> {
    require_root(&user)?;
    s.library()
        .delete_soul(&name)
        .map_err(|e| Error::Invalid(format!("delete soul: {e}")))?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------------------
// Library: context
// ---------------------------------------------------------------------------

async fn list_context(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(_user): Extension<AuthUser>,
) -> ApiResult<Json<Vec<LibraryContext>>> {
    Ok(Json(s.library().list_context()))
}

async fn get_context(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(_user): Extension<AuthUser>,
    Path(name): Path<String>,
) -> ApiResult<Json<LibraryContext>> {
    s.library()
        .get_context(&name)
        .map(Json)
        .ok_or_else(|| Error::NotFound(format!("context '{name}'")).into())
}

async fn put_context(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(name): Path<String>,
    Json(req): Json<UpsertLibraryEntryReq>,
) -> ApiResult<Json<LibraryContext>> {
    require_root(&user)?;
    // `write_atomic` fsyncs (F_FULLFSYNC on macOS) twice: off the runtime.
    let library = s.library().clone();
    let entry = off_runtime(move || {
        library
            .put_context(&name, &req.body)
            .map_err(|e| Error::Invalid(format!("put context: {e}")))?;
        library
            .get_context(&name)
            .ok_or_else(|| Error::Internal("context not found after put".into()))
    })
    .await??;
    Ok(Json(entry))
}

async fn delete_context(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(name): Path<String>,
) -> ApiResult<StatusCode> {
    require_root(&user)?;
    s.library()
        .delete_context(&name)
        .map_err(|e| Error::Invalid(format!("delete context: {e}")))?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------------------
// Library: global default soul
// ---------------------------------------------------------------------------

async fn get_default_soul(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(_user): Extension<AuthUser>,
) -> ApiResult<Json<GlobalSoulResp>> {
    Ok(Json(GlobalSoulResp {
        name: s.library().default_soul(),
    }))
}

async fn set_default_soul(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(user): Extension<AuthUser>,
    Json(req): Json<GlobalSoulReq>,
) -> ApiResult<Json<GlobalSoulResp>> {
    require_root(&user)?;
    let library = s.library().clone();
    let name = off_runtime(move || {
        library
            .set_default_soul(&req.name)
            .map_err(|e| Error::Invalid(format!("set default soul: {e}")))?;
        Ok::<_, Error>(library.default_soul())
    })
    .await??;
    Ok(Json(GlobalSoulResp { name }))
}

// ---------------------------------------------------------------------------
// Per-workspace context config
// ---------------------------------------------------------------------------

async fn get_ws_context(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
) -> ApiResult<Json<WorkspaceContextConfig>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Viewer)
        .await?;
    let ws = s.workspaces().get(&ws_id).await?;
    Ok(Json(config::from_settings(&ws.settings)))
}

async fn update_ws_context(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
    Json(req): Json<UpdateWorkspaceContextReq>,
) -> ApiResult<Json<WorkspaceContextConfig>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Admin)
        .await?;
    let updated = s.workspaces().update_context(&ws_id, &req).await?;
    Ok(Json(config::from_settings(&updated.settings)))
}

#[derive(Deserialize)]
struct MaterializeQuery {
    provider: Option<String>,
}

async fn materialize_ws(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
    Query(q): Query<MaterializeQuery>,
) -> ApiResult<Json<MaterializeResp>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Editor)
        .await?;
    let ws = s.workspaces().get(&ws_id).await?;
    let cfg = config::from_settings(&ws.settings);

    let providers: Vec<String> = match q.provider {
        Some(p) => vec![p],
        None => vec!["claude".to_string(), "codex".to_string(), "agy".to_string()],
    };

    let memory_brief = if cfg.include_memory {
        if let Some(repo) = s.memories() {
            let filter = crate::memory_brief::MemoryBriefFilter {
                query: crate::memory_brief::intent_query_for_cwd(&ws.root_path, &ws.name),
                viewer: (!user.0.is_root).then(|| user.0.id.clone()),
                ..Default::default()
            };
            crate::memory_brief::load_workspace_memory_brief(&repo, &ws.id, &filter).await
        } else {
            String::new()
        }
    } else {
        String::new()
    };

    let library = s.library().clone();
    let provider_results: Vec<MaterializeProviderResult> = off_runtime(move || {
        let ctx_root = materialize::default_context_root();
        let opts = materialize::MaterializeOptions {
            memory_brief_md: (!memory_brief.is_empty()).then_some(memory_brief.as_str()),
            ..Default::default()
        };
        providers
            .iter()
            .map(|p| {
                materialize::provision_with_options(
                    &library,
                    &cfg,
                    &ws.root_path,
                    p,
                    &ctx_root,
                    &opts,
                )
                .0
            })
            .collect()
    })
    .await?;

    Ok(Json(MaterializeResp { provider_results }))
}

/// Dry-run: return exactly what a session spawn would materialize, without
/// spawning or touching disk. The request body may override the stored context
/// selection (skills/soul/extra context/memory) so the UI can preview a choice
/// before it is saved — the same inputs the spawn path uses. Viewer-gated: a
/// preview reads but never writes.
async fn preview_ws(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
    Json(req): Json<ContextPreviewReq>,
) -> ApiResult<Json<ContextPreviewResp>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Viewer)
        .await?;
    let ws = s.workspaces().get(&ws_id).await?;

    // Start from the stored selection, then apply any per-field overrides from
    // the request so an unsaved choice can be previewed. `skills`/`soul` are
    // double-Option: an absent key inherits the stored value, while an explicit
    // `null` overrides to None-in-cfg (= all skills / global default).
    let stored = config::from_settings(&ws.settings);
    let cfg = WorkspaceContextConfig {
        skills: req.skills.unwrap_or(stored.skills),
        soul: req.soul.unwrap_or(stored.soul),
        extra_context_md: req.extra_context_md.unwrap_or(stored.extra_context_md),
        goal_md: req.goal_md.unwrap_or(stored.goal_md),
        memory_md: req.memory_md.unwrap_or(stored.memory_md),
        decisions_md: req.decisions_md.unwrap_or(stored.decisions_md),
        references: req.references.unwrap_or(stored.references),
        artifacts: req.artifacts.unwrap_or(stored.artifacts),
        context_version: stored.context_version,
        include_memory: req.include_memory.unwrap_or(stored.include_memory),
        repo_rules_md: stored.repo_rules_md,
        include_repo_map: req.include_repo_map.unwrap_or(stored.include_repo_map),
        thread_context_providers: stored.thread_context_providers,
        repo_map_max_lines: stored.repo_map_max_lines,
    };

    let providers: Vec<String> = match req.provider {
        Some(p) => vec![p],
        None => vec!["claude".to_string(), "codex".to_string(), "agy".to_string()],
    };

    // The spawn provisions into the session's cwd, which defaults to — but may
    // differ from — the workspace root. Honor the override so the preview lands
    // its planned paths where the real spawn would. But a preview reads
    // `<cwd>/CLAUDE.md`, `/AGENTS.md`, `/.claude/settings.local.json` and returns
    // their contents, so an arbitrary `cwd` would be an arbitrary host-file read
    // for a Viewer. Confine the override to the workspace root.
    let cwd = resolve_preview_cwd(&ws.root_path, req.cwd.as_deref())?;

    let memory_brief = if cfg.include_memory {
        if let Some(repo) = s.memories() {
            let filter = crate::memory_brief::MemoryBriefFilter {
                query: crate::memory_brief::intent_query_for_cwd(&cwd, &ws.name),
                viewer: (!user.0.is_root).then(|| user.0.id.clone()),
                ..Default::default()
            };
            crate::memory_brief::load_workspace_memory_brief(&repo, &ws.id, &filter).await
        } else {
            String::new()
        }
    } else {
        String::new()
    };

    let library = s.library().clone();
    let providers: Vec<ContextPreviewProvider> = off_runtime(move || {
        let ctx_root = materialize::default_context_root();
        let opts = materialize::MaterializeOptions {
            memory_brief_md: (!memory_brief.is_empty()).then_some(memory_brief.as_str()),
            ..Default::default()
        };
        providers
            .iter()
            .map(|p| materialize::preview_with_options(&library, &cfg, &cwd, p, &ctx_root, &opts))
            .collect()
    })
    .await?;

    Ok(Json(ContextPreviewResp { providers }))
}

/// Resolve the preview cwd, confining any override to the workspace root.
///
/// `None` ⇒ the workspace root as-is. A `Some(cwd)` override is canonicalized
/// (resolving symlinks and `..`) together with the root, then required to be
/// *inside* the canonical root — a Viewer must not be able to steer the preview
/// at an arbitrary path and read its `CLAUDE.md`/`AGENTS.md`/settings back out.
fn resolve_preview_cwd(root_path: &str, req_cwd: Option<&str>) -> Result<String, ApiErr> {
    let Some(req_cwd) = req_cwd else {
        return Ok(root_path.to_string());
    };
    let canon_root = std::fs::canonicalize(root_path)
        .map_err(|e| Error::Invalid(format!("workspace root does not resolve: {e}")))?;
    let canon_cwd = std::fs::canonicalize(req_cwd)
        .map_err(|e| Error::Invalid(format!("cwd does not resolve: {e}")))?;
    if !canon_cwd.starts_with(&canon_root) {
        return Err(Error::Forbidden("cwd must be inside the workspace root".into()).into());
    }
    Ok(canon_cwd.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `ApiErr` is not `Debug`, so unwrap the inner `Error` by hand rather than
    /// via `expect_err`.
    fn err_of(r: Result<String, ApiErr>) -> Error {
        match r {
            Ok(p) => panic!("expected an error, got Ok({p})"),
            Err(e) => e.0,
        }
    }

    #[test]
    fn preview_cwd_defaults_to_root_when_absent() {
        let dir = std::env::temp_dir();
        let root = dir.to_string_lossy().into_owned();
        let resolved = resolve_preview_cwd(&root, None).expect("no override resolves");
        assert_eq!(resolved, root);
    }

    #[test]
    fn preview_cwd_allows_subdir_of_root() {
        let root = tempfile::tempdir().expect("tempdir");
        let sub = root.path().join("nested");
        std::fs::create_dir(&sub).expect("create subdir");
        let resolved =
            resolve_preview_cwd(&root.path().to_string_lossy(), Some(&sub.to_string_lossy()))
                .expect("subdir is allowed");
        // Compare canonicalized forms (temp dirs are often symlinked on macOS).
        let canon_sub = std::fs::canonicalize(&sub).unwrap();
        assert_eq!(resolved, canon_sub.to_string_lossy());
    }

    #[test]
    fn preview_cwd_rejects_path_outside_root() {
        let root = tempfile::tempdir().expect("root tempdir");
        let other = tempfile::tempdir().expect("other tempdir");
        let err = err_of(resolve_preview_cwd(
            &root.path().to_string_lossy(),
            Some(&other.path().to_string_lossy()),
        ));
        assert!(matches!(err, Error::Forbidden(_)));
    }

    #[test]
    fn preview_cwd_rejects_parent_traversal() {
        let root = tempfile::tempdir().expect("root tempdir");
        // `<root>/..` canonicalizes to the parent, which is outside the root.
        let traversal = root.path().join("..");
        let err = err_of(resolve_preview_cwd(
            &root.path().to_string_lossy(),
            Some(&traversal.to_string_lossy()),
        ));
        assert!(matches!(err, Error::Forbidden(_)));
    }
}
