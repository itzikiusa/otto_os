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
use otto_core::auth::{AuthContext, AuthUser, BoxFuture, RoleChecker};
use otto_core::domain::{Session, User, WorkspaceRole};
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
    /// Resolve the actual PTY or structured session, including host resource checks.
    /// Never infer ownership from the caller or from a decision tracker entry.
    fn context_session<'a>(
        &'a self,
        user: &'a User,
        sid: &'a Id,
    ) -> BoxFuture<'a, otto_core::Result<Session>>;
    /// Optional workspace memory repository for intent-aware context assembly.
    /// Defaults to `None` so existing implementors remain source-compatible.
    fn memories(&self) -> Option<otto_state::MemoriesRepo> {
        None
    }
    /// Bundle/state root directory (defaults to `~/.otto/context`).
    fn context_root(&self) -> std::path::PathBuf {
        materialize::default_context_root()
    }
    /// Authorized Vault root paths registered for `ws_id` (OT-07.09).
    /// Host implementations return Vault registrations for `ws_id`;
    /// workspace-settings `vault_root` / `vault_roots` are also honored.
    fn workspace_vault_roots<'a>(
        &'a self,
        _ws_id: &'a Id,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Vec<std::path::PathBuf>> + Send + 'a>>
    {
        Box::pin(async { Vec::new() })
    }
    /// Shared decision-delta tracker (defaults to process-wide tracker shared
    /// with `Provisioner::new`, OT-07.02).
    fn decision_tracker(&self) -> Arc<crate::decision_delta::SessionDecisionTracker> {
        Arc::clone(crate::decision_delta::global_decision_tracker())
    }
    /// Shared one-turn omission registry (defaults to process-wide registry
    /// shared with `Provisioner::new`, OT-07.15).
    fn omission_registry(&self) -> Arc<crate::inspect::OneTurnOmissionRegistry> {
        Arc::clone(crate::inspect::global_omission_registry())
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
        .route(
            "/workspaces/{id}/context/request-budget",
            get(get_request_budget_ws).put(put_request_budget_ws),
        )
        .route("/workspaces/{id}/context/materialize", post(materialize_ws))
        .route("/workspaces/{id}/context/preview", post(preview_ws))
        .route(
            "/workspaces/{id}/context/compare-providers",
            post(compare_providers_ws),
        )
        .route("/workspaces/{id}/context/audit", post(audit_ws_context))
        .route(
            "/workspaces/{id}/context/cost-estimate",
            post(estimate_injection_cost_ws),
        )
        .route("/workspaces/{id}/context/drift", post(check_drift_ws))
        .route("/workspaces/{id}/context/launches", get(list_launches_ws))
        .route(
            "/workspaces/{id}/context/conflicts/check",
            post(check_conflicts_ws),
        )
        .route(
            "/workspaces/{id}/context/conflicts/resolve",
            post(resolve_conflicts_ws),
        )
        .route(
            "/workspaces/{id}/context/references/read",
            post(read_reference_ws),
        )
        .route(
            "/workspaces/{id}/context/references/reads",
            get(list_reference_reads_ws),
        )
        .route(
            "/workspaces/{id}/context/sessions/{sid}/decision-delta/check",
            post(check_decision_delta_ws),
        )
        .route(
            "/workspaces/{id}/context/sessions/{sid}/decision-delta/approve",
            post(approve_decision_delta_ws),
        )
        .route(
            "/workspaces/{id}/context/sessions/{sid}/decision-delta/defer",
            post(defer_decision_delta_ws),
        )
        .route(
            "/workspaces/{id}/context/sessions/{sid}/decision-delta/deliver-turn",
            post(deliver_decision_turn_ws),
        )
        .route(
            "/workspaces/{id}/context/sessions/{sid}/decision-delta/history",
            get(decision_delta_history_ws),
        )
        .route(
            "/workspaces/{id}/context/sessions/{sid}/omit-next-turn",
            get(get_omit_next_turn_ws).post(schedule_omit_next_turn_ws),
        )
        .route(
            "/workspaces/{id}/context/sessions/{sid}/render-turn",
            post(render_turn_context_ws),
        )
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
    // OT-07.02: Immediately evaluate pending decision deltas for every running
    // session in this workspace (invalidating any stale approvals superseded by
    // this edit).
    let _ = s.decision_tracker().notify_workspace_updated(&updated);
    Ok(Json(config::from_settings(&updated.settings)))
}

#[derive(Deserialize, Serialize, Default)]
#[serde(default)]
struct RequestBudgetReq {
    request_budget: Option<crate::inspect::RequestBudgetReservation>,
}

async fn get_request_budget_ws(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
) -> ApiResult<Json<RequestBudgetReq>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Viewer)
        .await?;
    let ws = s.workspaces().get(&ws_id).await?;
    Ok(Json(RequestBudgetReq {
        request_budget: config::request_budget_from_settings(&ws.settings),
    }))
}

async fn put_request_budget_ws(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
    Json(req): Json<RequestBudgetReq>,
) -> ApiResult<Json<RequestBudgetReq>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Admin)
        .await?;
    let budget = req.request_budget;
    s.workspaces()
        .edit_settings(&ws_id, |settings| {
            *settings = config::write_request_budget_into_settings(settings, budget);
        })
        .await?;
    Ok(Json(RequestBudgetReq {
        request_budget: budget,
    }))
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
            // OT-07.26 + OT-07.03: always scope to the requesting person's
            // identity (including root) and verify code freshness against the
            // workspace root so private notes never leak and invalidated notes
            // are excluded.
            let mut filter = crate::memory_brief::MemoryBriefFilter::for_viewer(Some(&user.0.id));
            filter.query = crate::memory_brief::intent_query_for_cwd(&ws.root_path, &ws.name);
            filter.cwd = Some(ws.root_path.clone());
            crate::memory_brief::load_workspace_memory_brief(&repo, &ws.id, &filter).await
        } else {
            String::new()
        }
    } else {
        String::new()
    };

    let request_budget = config::request_budget_from_settings(&ws.settings);
    let library = s.library().clone();
    let user_id = user.0.id.clone();
    let ws_id_owned = ws.id.clone();
    let base_root = s.context_root();
    let provider_results: Vec<MaterializeProviderResult> = off_runtime(move || {
        let ctx_root = materialize::scoped_context_root(&base_root, &ws_id_owned, Some(&user_id))
            .unwrap_or(base_root);
        let opts = materialize::MaterializeOptions {
            memory_brief_md: (!memory_brief.is_empty()).then_some(memory_brief.as_str()),
            request_budget,
            ..Default::default()
        };
        // OT-07.16: Materialize writes CONTEXT.md ONLY; it NEVER writes
        // `.otto-last-launched.json`, so standalone materialization never
        // advances or erases the last launch baseline.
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
            // OT-07.26 + OT-07.03: always scope preview recall to the
            // authenticated viewer (even for root) and verify workspace-relative
            // code references against `ws.root_path` (NOT a nested `cwd`).
            let mut filter = crate::memory_brief::MemoryBriefFilter::for_viewer(Some(&user.0.id));
            filter.query = crate::memory_brief::intent_query_for_cwd(&cwd, &ws.name);
            filter.cwd = Some(if ws.root_path.trim().is_empty() {
                cwd.clone()
            } else {
                ws.root_path.clone()
            });
            crate::memory_brief::load_workspace_memory_brief(&repo, &ws.id, &filter).await
        } else {
            String::new()
        }
    } else {
        String::new()
    };

    let request_budget = config::request_budget_from_settings(&ws.settings);
    let library = s.library().clone();
    let user_id = user.0.id.clone();
    let ws_id_owned = ws.id.clone();
    let base_root = s.context_root();
    let providers: Vec<ContextPreviewProvider> = off_runtime(move || {
        let ctx_root = materialize::scoped_context_root(&base_root, &ws_id_owned, Some(&user_id))
            .unwrap_or(base_root);
        let opts = materialize::MaterializeOptions {
            memory_brief_md: (!memory_brief.is_empty()).then_some(memory_brief.as_str()),
            request_budget,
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

#[derive(Deserialize)]
struct CompareProvidersReq {
    left_provider: String,
    right_provider: String,
    #[serde(default)]
    cwd: Option<String>,
    /// Optional explicit saved version to compare against (OT-07.04). When
    /// omitted, each provider is checked against its persisted last-launched
    /// version vs the current saved `cfg.context_version`.
    #[serde(default)]
    expected_latest_version: Option<i64>,
}

async fn compare_providers_ws(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
    Json(req): Json<CompareProvidersReq>,
) -> ApiResult<Json<crate::inspect::SideBySideOrderPreview>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Viewer)
        .await?;
    let ws = s.workspaces().get(&ws_id).await?;
    let cfg = config::from_settings(&ws.settings);
    let request_budget = config::request_budget_from_settings(&ws.settings);
    let cwd = resolve_preview_cwd(&ws.root_path, req.cwd.as_deref())?;
    let memory_brief = if cfg.include_memory {
        if let Some(repo) = s.memories() {
            let mut filter = crate::memory_brief::MemoryBriefFilter::for_viewer(Some(&user.0.id));
            filter.query = crate::memory_brief::intent_query_for_cwd(&cwd, &ws.name);
            filter.cwd = Some(if ws.root_path.trim().is_empty() {
                cwd.clone()
            } else {
                ws.root_path.clone()
            });
            crate::memory_brief::load_workspace_memory_brief(&repo, &ws.id, &filter).await
        } else {
            String::new()
        }
    } else {
        String::new()
    };

    let library = s.library().clone();
    let user_id = user.0.id.clone();
    let ws_id_owned = ws.id.clone();
    let base_root = s.context_root();
    let comparison = off_runtime(move || {
        let ctx_root = materialize::scoped_context_root(&base_root, &ws_id_owned, Some(&user_id))
            .unwrap_or(base_root);
        let brief_opt = (!memory_brief.is_empty()).then_some(memory_brief.as_str());
        // OT-07.04: Compare against an independent saved/launched version!
        // If a provider was previously launched at an older version than the
        // current saved `cfg.context_version`, mark its order stale vs latest;
        // also honor explicit `expected_latest_version` when supplied.
        let left_launched = crate::inspect::load_persisted_launched_bundle(
            &ctx_root,
            &ws_id_owned,
            &req.left_provider,
            &cwd,
        );
        let right_launched = crate::inspect::load_persisted_launched_bundle(
            &ctx_root,
            &ws_id_owned,
            &req.right_provider,
            &cwd,
        );
        let mut left = crate::inspect::preview_provider_instruction_order_with_budget(
            &ws_id_owned,
            &library,
            &cfg,
            &cwd,
            &req.left_provider,
            &ctx_root,
            brief_opt,
            None,
            req.expected_latest_version,
            request_budget,
        );
        let mut right = crate::inspect::preview_provider_instruction_order_with_budget(
            &ws_id_owned,
            &library,
            &cfg,
            &cwd,
            &req.right_provider,
            &ctx_root,
            brief_opt,
            None,
            req.expected_latest_version,
            request_budget,
        );
        if let Some(launched) = left_launched {
            if launched.context_version < cfg.context_version {
                for item in &mut left.items {
                    if item.included {
                        item.stale = true;
                        item.stale_reason = Some(format!(
                            "last launched bundle v{} lags saved workspace context v{}",
                            launched.context_version, cfg.context_version
                        ));
                    }
                }
            }
        }
        if let Some(launched) = right_launched {
            if launched.context_version < cfg.context_version {
                for item in &mut right.items {
                    if item.included {
                        item.stale = true;
                        item.stale_reason = Some(format!(
                            "last launched bundle v{} lags saved workspace context v{}",
                            launched.context_version, cfg.context_version
                        ));
                    }
                }
            }
        }

        // Compute side-by-side differences from the finalized delivered plans.
        let mut base = crate::inspect::preview_providers_side_by_side(
            &ws_id_owned,
            &library,
            &cfg,
            &cwd,
            &req.left_provider,
            &req.right_provider,
            &ctx_root,
            brief_opt,
            req.expected_latest_version,
        );
        base.left = left;
        base.right = right;
        base
    })
    .await?;
    Ok(Json(comparison))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct AuditContextReq {
    provider: Option<String>,
    providers: Vec<String>,
    cwd: Option<String>,
    vault_root: Option<String>,
    budget_tokens: Option<usize>,
    context_window_tokens: Option<usize>,
    min_user_request_tokens: Option<usize>,
    response_headroom_tokens: Option<usize>,
    named_codex_account: bool,
    agy_pty_mode: bool,
}

#[derive(Serialize)]
struct AuditContextResp {
    token_breakdown: crate::inspect::ContextTokenBreakdown,
    vault_references: Vec<crate::inspect::VaultReferenceAudit>,
    reference_contributions: Vec<crate::inspect::ReferenceContribution>,
    reference_reads: Vec<crate::inspect::ReferenceReadRecord>,
    duplicate_skill_rules: crate::inspect::DuplicateSkillRuleReport,
    provider_skips: Vec<crate::inspect::ProviderSkipDiagnostic>,
    ignored_files: crate::inspect::IgnoredFilesReport,
    bundle_comparison: crate::inspect::BundleComparison,
}

async fn audit_ws_context(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
    Json(req): Json<AuditContextReq>,
) -> ApiResult<Json<AuditContextResp>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Viewer)
        .await?;
    let ws = s.workspaces().get(&ws_id).await?;
    let cfg = config::from_settings(&ws.settings);
    let cwd = resolve_preview_cwd(&ws.root_path, req.cwd.as_deref())?;

    // OT-07.09: Resolve the workspace's authorized Vault root via its
    // registration (and workspace settings), keeping strict confinement to
    // this project's registered vaults / workspace root.
    let mut registered_vaults = s.workspace_vault_roots(&ws.id).await;
    for vr in config::vault_roots_from_settings(&ws.settings) {
        if !registered_vaults.contains(&vr) {
            registered_vaults.push(vr);
        }
    }
    let vault_root = resolve_authorized_vault_root(
        &ws.root_path,
        &registered_vaults,
        req.vault_root.as_deref(),
    )?;

    let provider = req.provider.unwrap_or_else(|| "claude".to_string());
    let providers = if req.providers.is_empty() {
        vec![
            "claude".to_string(),
            "codex".to_string(),
            "agy".to_string(),
            "gemini".to_string(),
        ]
    } else {
        req.providers
    };

    // OT-07.06: Honor persisted workspace request_budget or request overrides.
    let stored_budget = config::request_budget_from_settings(&ws.settings);
    let effective_reservation = if req.context_window_tokens.is_some()
        || req.min_user_request_tokens.is_some()
        || req.response_headroom_tokens.is_some()
    {
        let base = stored_budget.unwrap_or_default();
        Some(crate::inspect::RequestBudgetReservation {
            context_window_tokens: req
                .context_window_tokens
                .unwrap_or(base.context_window_tokens),
            min_user_request_tokens: req
                .min_user_request_tokens
                .unwrap_or(base.min_user_request_tokens),
            response_headroom_tokens: req
                .response_headroom_tokens
                .unwrap_or(base.response_headroom_tokens),
        })
    } else {
        stored_budget
    };
    let budget_tokens = req.budget_tokens.unwrap_or_else(|| {
        effective_reservation
            .unwrap_or_default()
            .max_context_tokens()
    });

    // OT-07.05, OT-07.10, OT-07.16, OT-07.17: Load the exact same viewer-scoped
    // memory brief that preview and launch use (verifying code_refs against
    // `ws.root_path`, OT-07.03).
    let memory_brief = if cfg.include_memory {
        if let Some(repo) = s.memories() {
            let mut filter = crate::memory_brief::MemoryBriefFilter::for_viewer(Some(&user.0.id));
            filter.query = crate::memory_brief::intent_query_for_cwd(&cwd, &ws.name);
            filter.cwd = Some(if ws.root_path.trim().is_empty() {
                cwd.clone()
            } else {
                ws.root_path.clone()
            });
            crate::memory_brief::load_workspace_memory_brief(&repo, &ws.id, &filter).await
        } else {
            String::new()
        }
    } else {
        String::new()
    };

    let library = s.library().clone();
    let user_id = user.0.id.clone();
    let ws_id_owned = ws.id.clone();
    let base_root = s.context_root();
    let resp = off_runtime(move || {
        let ctx_root = materialize::scoped_context_root(&base_root, &ws_id_owned, Some(&user_id))
            .unwrap_or(base_root);
        let brief_opt = (!memory_brief.is_empty()).then_some(memory_brief.as_str());
        let opts = materialize::MaterializeOptions {
            memory_brief_md: brief_opt,
            request_budget: effective_reservation,
            ..Default::default()
        };
        let token_breakdown = crate::inspect::workspace_section_token_breakdown_with_budget(
            &ws_id_owned,
            &library,
            &cfg,
            &cwd,
            &provider,
            &ctx_root,
            brief_opt,
            budget_tokens,
            effective_reservation,
        );
        let preview =
            materialize::preview_with_options(&library, &cfg, &cwd, &provider, &ctx_root, &opts);
        let vault_references = crate::inspect::audit_vault_references(
            &ws_id_owned,
            &cfg,
            std::path::Path::new(&cwd),
            vault_root.as_deref(),
        );
        let reference_contributions = crate::inspect::classify_reference_contributions(
            &ws_id_owned,
            &cfg,
            &provider,
            &std::collections::HashMap::new(),
            preview.generated_instructions.trim().len(),
        );

        // OT-07.18: Load persisted workspace reference read ledger and inspect
        // every configured reference for last read timestamp & current staleness.
        let ledger = crate::inspect::ReferenceReadLedger::new();
        let ledger_path = crate::inspect::reference_reads_path(&ctx_root);
        let _ = ledger.load_workspace_from_disk(&ws_id_owned, &ledger_path);
        let reference_reads = cfg
            .references
            .iter()
            .map(|r| {
                ledger.inspect_in(
                    &ws_id_owned,
                    std::path::Path::new(&cwd),
                    vault_root.as_deref(),
                    r,
                )
            })
            .collect();

        let active_skills = materialize::active_skills_for(&library, &cfg);
        let duplicate_skill_rules =
            crate::inspect::detect_duplicate_skill_rules(&active_skills, &library);

        // OT-07.17: Measure EACH provider's final rendered instructions
        // independently (including the active viewer's brief & request budget).
        let mut per_provider_bytes = std::collections::HashMap::with_capacity(providers.len());
        for p in &providers {
            let p_preview =
                materialize::preview_with_options(&library, &cfg, &cwd, p, &ctx_root, &opts);
            per_provider_bytes.insert(p.clone(), p_preview.generated_instructions.trim().len());
        }
        let provider_skips = crate::inspect::diagnose_skipped_provider_context_with_bytes(
            &ws_id_owned,
            &library,
            &cfg,
            &providers,
            req.named_codex_account,
            req.agy_pty_mode,
            &per_provider_bytes,
            preview.generated_instructions.trim().len(),
        );

        let ignored_files = crate::inspect::scan_ignored_context_files(
            &ws_id_owned,
            std::path::Path::new(&cwd),
            crate::inspect::DEFAULT_IGNORED_SCAN_MAX_BYTES,
        );
        // OT-07.16: Compares against persisted launch snapshot (`.otto-last-launched.json`),
        // never against unlaunched materialized `CONTEXT.md`.
        let bundle_comparison = crate::inspect::compare_with_disk_bundle(
            &ws_id_owned,
            &provider,
            &cwd,
            &ctx_root,
            cfg.context_version,
            &preview.generated_instructions,
        );
        AuditContextResp {
            token_breakdown,
            vault_references,
            reference_contributions,
            reference_reads,
            duplicate_skill_rules,
            provider_skips,
            ignored_files,
            bundle_comparison,
        }
    })
    .await?;

    Ok(Json(resp))
}

async fn estimate_injection_cost_ws(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
    Json(mut req): Json<crate::inspect::RepeatedInjectionCostInput>,
) -> ApiResult<Json<crate::inspect::RepeatedInjectionCostEstimate>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Viewer)
        .await?;
    req.workspace_id = ws_id.to_string();
    Ok(Json(crate::inspect::estimate_repeated_injection_cost(&req)))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct DriftCheckReq {
    /// Preferred mode (OT-07.25): resolve persisted launch snapshots by ID.
    parent_agent_id: Option<String>,
    child_agent_id: Option<String>,
    /// Legacy/explicit mode: caller supplies snapshots, strictly bound to `ws_id`.
    parent: Option<crate::inspect::AgentContextFingerprint>,
    child: Option<crate::inspect::AgentContextFingerprint>,
}

async fn check_drift_ws(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
    Json(req): Json<DriftCheckReq>,
) -> ApiResult<Json<crate::inspect::ContextDriftReport>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Viewer)
        .await?;
    let base_root = s.context_root();
    let viewer = Some(user.0.id.as_str());

    let parent = if let Some(p) = req.parent {
        p
    } else if let Some(pid) = req.parent_agent_id.as_deref() {
        crate::inspect::load_agent_fingerprint(&base_root, viewer, pid)
            .ok_or_else(|| Error::NotFound(format!("parent launch snapshot '{pid}'")))?
    } else {
        return Err(Error::Invalid("parent or parent_agent_id is required".into()).into());
    };

    // OT-07.25: Bind parent strictly to the requested workspace `{id}` so two
    // matching workspace-A snapshots posted under workspace-B are REJECTED.
    if parent.workspace_id != ws_id {
        return Err(Error::Forbidden(format!(
            "parent snapshot '{}' belongs to workspace '{}', not '{}'",
            parent.agent_id, parent.workspace_id, ws_id
        ))
        .into());
    }

    let child = if let Some(c) = req.child {
        c
    } else if let Some(cid) = req.child_agent_id.as_deref() {
        crate::inspect::load_agent_fingerprint(&base_root, viewer, cid)
            .ok_or_else(|| Error::NotFound(format!("child launch snapshot '{cid}'")))?
    } else {
        return Err(Error::Invalid("child or child_agent_id is required".into()).into());
    };

    // If the child belongs to a different workspace, ensure the caller is at
    // least a Viewer of that workspace before returning cross-project metadata.
    if child.workspace_id != ws_id {
        s.roles()
            .check(&user.0, &child.workspace_id, WorkspaceRole::Viewer)
            .await?;
    }

    Ok(Json(crate::inspect::detect_parent_child_drift(
        &parent, &child,
    )))
}

async fn list_launches_ws(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
) -> ApiResult<Json<Vec<crate::inspect::AgentContextFingerprint>>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Viewer)
        .await?;
    let base_root = s.context_root();
    let user_id = user.0.id.clone();
    let ws_id_owned = ws_id.clone();
    let list = off_runtime(move || {
        crate::inspect::list_workspace_agent_fingerprints(&base_root, Some(&user_id), &ws_id_owned)
    })
    .await?;
    Ok(Json(list))
}

// ---------------------------------------------------------------------------
// OT-07.01: Pre-start instruction conflict check & owner resolution routes
// ---------------------------------------------------------------------------

#[derive(Deserialize, Default)]
#[serde(default)]
struct CheckConflictsReq {
    cwd: Option<String>,
    extra_context_md: Option<String>,
}

#[derive(Serialize)]
struct CheckConflictsResp {
    report: crate::conflicts::ConflictReport,
    owner_prompt: String,
    has_blocking: bool,
    resolutions_applied: usize,
}

async fn check_conflicts_ws(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
    Json(req): Json<CheckConflictsReq>,
) -> ApiResult<Json<CheckConflictsResp>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Viewer)
        .await?;
    let ws = s.workspaces().get(&ws_id).await?;
    let cfg = config::from_settings(&ws.settings);
    let cwd = resolve_preview_cwd(&ws.root_path, req.cwd.as_deref())?;
    let library = s.library().clone();
    let base_root = s.context_root();
    let user_id = user.0.id.clone();
    let ws_id_owned = ws.id.clone();
    let resp = off_runtime(move || {
        let ctx_root = materialize::scoped_context_root(&base_root, &ws_id_owned, Some(&user_id))
            .unwrap_or(base_root);
        let mut report = materialize::detect_instruction_conflicts(
            &library,
            &cfg,
            &cwd,
            req.extra_context_md.as_deref(),
        );
        let resolutions = crate::provisioner::load_conflict_resolutions(&ctx_root);
        let before = report.conflicts.len();
        report.apply_resolutions(&resolutions);
        let resolutions_applied = before.saturating_sub(report.conflicts.len());
        let has_blocking = report.has_blocking();
        let owner_prompt = report.render_owner_prompt();
        CheckConflictsResp {
            report,
            owner_prompt,
            has_blocking,
            resolutions_applied,
        }
    })
    .await?;
    Ok(Json(resp))
}

#[derive(Deserialize)]
struct ResolveConflictsReq {
    resolutions: Vec<crate::conflicts::ConflictResolution>,
}

#[derive(Serialize)]
struct ResolveConflictsResp {
    saved: usize,
    resolutions: Vec<crate::conflicts::ConflictResolution>,
}

async fn resolve_conflicts_ws(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
    Json(mut req): Json<ResolveConflictsReq>,
) -> ApiResult<Json<ResolveConflictsResp>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Editor)
        .await?;
    let _ws = s.workspaces().get(&ws_id).await?;
    for r in &mut req.resolutions {
        if r.resolved_by.trim().is_empty() {
            r.resolved_by = user.0.id.clone();
        }
    }
    let base_root = s.context_root();
    let user_id = user.0.id.clone();
    let ws_id_owned = ws_id.clone();
    let saved_list = off_runtime(move || -> otto_core::Result<_> {
        let ctx_root = materialize::scoped_context_root(&base_root, &ws_id_owned, Some(&user_id))
            .unwrap_or(base_root);
        let mut merged = crate::provisioner::load_conflict_resolutions(&ctx_root);
        for res in req.resolutions {
            if let Some(existing) = merged.iter_mut().find(|r| r.conflict_id == res.conflict_id) {
                *existing = res;
            } else {
                merged.push(res);
            }
        }
        crate::provisioner::save_conflict_resolutions(&ctx_root, &merged)
            .map_err(|e| Error::Internal(format!("save conflict resolutions: {e}")))?;
        crate::bump_context_revision();
        Ok(merged)
    })
    .await??;
    Ok(Json(ResolveConflictsResp {
        saved: saved_list.len(),
        resolutions: saved_list,
    }))
}

// ---------------------------------------------------------------------------
// OT-07.18: Linked reference read capture & history inspection routes
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct ReadReferenceReq {
    reference: String,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    vault_root: Option<String>,
}

#[derive(Serialize)]
struct ReadReferenceResp {
    record: crate::inspect::ReferenceReadRecord,
    content: String,
}

async fn read_reference_ws(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
    Json(req): Json<ReadReferenceReq>,
) -> ApiResult<Json<ReadReferenceResp>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Viewer)
        .await?;
    let ws = s.workspaces().get(&ws_id).await?;
    let cwd = resolve_preview_cwd(&ws.root_path, req.cwd.as_deref())?;
    let mut registered_vaults = s.workspace_vault_roots(&ws.id).await;
    for vr in config::vault_roots_from_settings(&ws.settings) {
        if !registered_vaults.contains(&vr) {
            registered_vaults.push(vr);
        }
    }
    let vault_root = resolve_authorized_vault_root(
        &ws.root_path,
        &registered_vaults,
        req.vault_root.as_deref(),
    )?;
    let base_root = s.context_root();
    let user_id = user.0.id.clone();
    let ws_id_owned = ws.id.clone();
    let resp = off_runtime(move || -> otto_core::Result<ReadReferenceResp> {
        let ctx_root = materialize::scoped_context_root(&base_root, &ws_id_owned, Some(&user_id))
            .unwrap_or(base_root);
        let ledger = crate::inspect::ReferenceReadLedger::new();
        let ledger_path = crate::inspect::reference_reads_path(&ctx_root);
        let _ = ledger.load_workspace_from_disk(&ws_id_owned, &ledger_path);
        let (record, content) = ledger
            .record_read_from_disk_in(
                &ws_id_owned,
                std::path::Path::new(&cwd),
                vault_root.as_deref(),
                &req.reference,
            )
            .ok_or_else(|| Error::NotFound(format!("reference '{}'", req.reference)))?;
        ledger
            .save_workspace_to_disk(&ws_id_owned, &ledger_path)
            .map_err(|e| Error::Internal(format!("save reference read ledger: {e}")))?;
        Ok(ReadReferenceResp { record, content })
    })
    .await??;
    Ok(Json(resp))
}

async fn list_reference_reads_ws(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
) -> ApiResult<Json<Vec<crate::inspect::ReferenceReadRecord>>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Viewer)
        .await?;
    let ws = s.workspaces().get(&ws_id).await?;
    let cfg = config::from_settings(&ws.settings);
    let mut registered_vaults = s.workspace_vault_roots(&ws.id).await;
    for vr in config::vault_roots_from_settings(&ws.settings) {
        if !registered_vaults.contains(&vr) {
            registered_vaults.push(vr);
        }
    }
    let vault_root = resolve_authorized_vault_root(&ws.root_path, &registered_vaults, None)?;
    let base_root = s.context_root();
    let user_id = user.0.id.clone();
    let ws_id_owned = ws.id.clone();
    let root_path = ws.root_path.clone();
    let rows = off_runtime(move || {
        let ctx_root = materialize::scoped_context_root(&base_root, &ws_id_owned, Some(&user_id))
            .unwrap_or(base_root);
        let ledger = crate::inspect::ReferenceReadLedger::new();
        let ledger_path = crate::inspect::reference_reads_path(&ctx_root);
        let _ = ledger.load_workspace_from_disk(&ws_id_owned, &ledger_path);
        cfg.references
            .iter()
            .map(|r| {
                ledger.inspect_in(
                    &ws_id_owned,
                    std::path::Path::new(&root_path),
                    vault_root.as_deref(),
                    r,
                )
            })
            .collect()
    })
    .await?;
    Ok(Json(rows))
}

// ---------------------------------------------------------------------------
// OT-07.02: Mid-session decision delta check / approve / defer / deliver routes
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct WsSessionPath {
    id: Id,
    sid: Id,
}

enum SessionAccess {
    Read,
    Edit,
    Consent,
}

/// Session context is private even within a shared workspace. The tracker is
/// keyed by session id alone, so authorize before reading or consuming state.
async fn authorize_session(
    ctx: &dyn ContextCtx,
    auth: &AuthContext,
    ws_id: &Id,
    sid: &Id,
    access: SessionAccess,
) -> ApiResult<()> {
    let user = &auth.effective_user;
    let role = match access {
        SessionAccess::Read => WorkspaceRole::Viewer,
        SessionAccess::Edit | SessionAccess::Consent => WorkspaceRole::Editor,
    };
    ctx.roles().check(user, ws_id, role).await?;
    if auth.is_scoped() || auth.mcp_only || auth.mcp_internal {
        return Err(Error::Forbidden("credential cannot access session context".into()).into());
    }
    if matches!(access, SessionAccess::Consent)
        && (!auth.is_human() || auth.real_user.id != user.id)
    {
        return Err(Error::Forbidden("the session owner must review this decision".into()).into());
    }
    if auth.managed_session_id.as_ref().is_some_and(|id| id != sid)
        || auth.mcp_session_id.as_ref().is_some_and(|id| id != sid)
        || (!auth.is_human() && auth.managed_session_id.is_none() && auth.mcp_session_id.is_none())
    {
        return Err(
            Error::Forbidden("agent credential is not bound to this session".into()).into(),
        );
    }
    let session = ctx.context_session(user, sid).await?;
    if session.id != *sid || session.workspace_id != *ws_id || session.created_by != user.id {
        return Err(
            Error::Forbidden("session does not belong to this user and workspace".into()).into(),
        );
    }
    if ctx
        .decision_tracker()
        .active_snapshot(sid)
        .is_some_and(|s| s.workspace_id != *ws_id)
    {
        return Err(
            Error::Forbidden("decision context belongs to a different workspace".into()).into(),
        );
    }
    Ok(())
}

#[derive(Serialize)]
struct DecisionDeltaCheckResp {
    pending: Option<crate::decision_delta::DecisionDeltaPacket>,
    active_snapshot: Option<crate::decision_delta::DecisionSnapshot>,
    history: Vec<crate::decision_delta::AppliedDecisionVersion>,
}

async fn check_decision_delta_ws(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(auth): Extension<AuthContext>,
    Path(WsSessionPath { id: ws_id, sid }): Path<WsSessionPath>,
) -> ApiResult<Json<DecisionDeltaCheckResp>> {
    authorize_session(s.as_ref(), &auth, &ws_id, &sid, SessionAccess::Read).await?;
    let ws = s.workspaces().get(&ws_id).await?;
    let tracker = s.decision_tracker();
    let pending = tracker.check_for_update(&sid, &ws);
    let active_snapshot = tracker.active_snapshot(&sid);
    let history = tracker.version_history(&sid);
    Ok(Json(DecisionDeltaCheckResp {
        pending,
        active_snapshot,
        history,
    }))
}

#[derive(Deserialize)]
struct DecisionPacketActionReq {
    packet_id: String,
    #[serde(default)]
    reason: Option<String>,
}

async fn approve_decision_delta_ws(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(auth): Extension<AuthContext>,
    Path(WsSessionPath { id: ws_id, sid }): Path<WsSessionPath>,
    Json(req): Json<DecisionPacketActionReq>,
) -> ApiResult<Json<crate::decision_delta::DecisionDeltaPacket>> {
    authorize_session(s.as_ref(), &auth, &ws_id, &sid, SessionAccess::Consent).await?;
    let pkt = s
        .decision_tracker()
        .approve_update(&sid, &req.packet_id, &auth.effective_user.id)
        .map_err(Error::Invalid)?;
    Ok(Json(pkt))
}

async fn defer_decision_delta_ws(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(auth): Extension<AuthContext>,
    Path(WsSessionPath { id: ws_id, sid }): Path<WsSessionPath>,
    Json(req): Json<DecisionPacketActionReq>,
) -> ApiResult<Json<crate::decision_delta::DecisionDeltaPacket>> {
    authorize_session(s.as_ref(), &auth, &ws_id, &sid, SessionAccess::Consent).await?;
    let pkt = s
        .decision_tracker()
        .defer_update(&sid, &req.packet_id, &auth.effective_user.id, req.reason)
        .map_err(Error::Invalid)?;
    Ok(Json(pkt))
}

#[derive(Deserialize)]
struct DeliverDecisionTurnReq {
    turn_number: u64,
    /// When `false` (default), stages the approved packet without advancing
    /// `version_history` so calling this endpoint without an actual sent turn
    /// cannot mutate history (OT-07.02). Set `delivered: true` (with
    /// `packet_id`) ONLY after the outbound agent turn send succeeds.
    #[serde(default)]
    delivered: bool,
    #[serde(default)]
    packet_id: Option<String>,
}

async fn deliver_decision_turn_ws(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(auth): Extension<AuthContext>,
    Path(WsSessionPath { id: ws_id, sid }): Path<WsSessionPath>,
    Json(req): Json<DeliverDecisionTurnReq>,
) -> ApiResult<Json<crate::decision_delta::TurnDecisionOutcome>> {
    authorize_session(s.as_ref(), &auth, &ws_id, &sid, SessionAccess::Edit).await?;
    let ws = s.workspaces().get(&ws_id).await?;
    if !req.delivered {
        let staged = s
            .decision_tracker()
            .stage_turn(&sid, &ws, req.turn_number)
            .ok_or_else(|| Error::NotFound(format!("tracked session '{sid}'")))?;
        return Ok(Json(staged));
    }
    // Re-check latest workspace rules first so a superseding edit invalidates
    // stale approvals before commit.
    let staged = s
        .decision_tracker()
        .stage_turn(&sid, &ws, req.turn_number)
        .ok_or_else(|| Error::NotFound(format!("tracked session '{sid}'")))?;
    let expected_packet_id = match &staged {
        crate::decision_delta::TurnDecisionOutcome::Staged { packet, .. } => {
            req.packet_id.as_deref().unwrap_or(&packet.packet_id)
        }
        _ => return Ok(Json(staged)),
    };
    let update = s
        .decision_tracker()
        .commit_turn_delivery(&sid, expected_packet_id, req.turn_number)
        .map_err(Error::Invalid)?;
    Ok(Json(
        crate::decision_delta::TurnDecisionOutcome::Delivered { update },
    ))
}

async fn decision_delta_history_ws(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(auth): Extension<AuthContext>,
    Path(WsSessionPath { id: ws_id, sid }): Path<WsSessionPath>,
) -> ApiResult<Json<Vec<crate::decision_delta::AppliedDecisionVersion>>> {
    authorize_session(s.as_ref(), &auth, &ws_id, &sid, SessionAccess::Read).await?;
    Ok(Json(s.decision_tracker().version_history(&sid)))
}

// ---------------------------------------------------------------------------
// OT-07.15: One-turn optional background document omission session routes
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct OmitNextTurnReq {
    sections: Vec<String>,
}

#[derive(Serialize)]
struct OmitNextTurnResp {
    omission: crate::inspect::OneTurnOmission,
    rejected: Vec<String>,
}

async fn schedule_omit_next_turn_ws(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(auth): Extension<AuthContext>,
    Path(WsSessionPath { id: ws_id, sid }): Path<WsSessionPath>,
    Json(req): Json<OmitNextTurnReq>,
) -> ApiResult<Json<OmitNextTurnResp>> {
    authorize_session(s.as_ref(), &auth, &ws_id, &sid, SessionAccess::Edit).await?;
    let _ws = s.workspaces().get(&ws_id).await?;
    let (omission, rejected) =
        s.omission_registry()
            .schedule(&ws_id, &sid, &req.sections, &auth.effective_user.id);
    Ok(Json(OmitNextTurnResp { omission, rejected }))
}

async fn get_omit_next_turn_ws(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(auth): Extension<AuthContext>,
    Path(WsSessionPath { id: ws_id, sid }): Path<WsSessionPath>,
) -> ApiResult<Json<Option<crate::inspect::OneTurnOmission>>> {
    authorize_session(s.as_ref(), &auth, &ws_id, &sid, SessionAccess::Read).await?;
    Ok(Json(s.omission_registry().peek(&ws_id, &sid)))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RenderTurnContextReq {
    provider: Option<String>,
    cwd: Option<String>,
    /// When `false` (default), peeks the scheduled one-turn omission without
    /// exhausting it so previewing/rendering never consumes the flag without an
    /// actual delivered turn (OT-07.15). Pass `commit_delivery: true` only when
    /// committing consumption for a delivered turn.
    commit_delivery: bool,
}

async fn render_turn_context_ws(
    State(s): State<Arc<dyn ContextCtx>>,
    Extension(auth): Extension<AuthContext>,
    Path(WsSessionPath { id: ws_id, sid }): Path<WsSessionPath>,
    Json(req): Json<RenderTurnContextReq>,
) -> ApiResult<Json<crate::provisioner::PreparedTurnContext>> {
    authorize_session(s.as_ref(), &auth, &ws_id, &sid, SessionAccess::Edit).await?;
    let ws = s.workspaces().get(&ws_id).await?;
    let cfg = config::from_settings(&ws.settings);
    let request_budget = config::request_budget_from_settings(&ws.settings);
    let cwd = resolve_preview_cwd(&ws.root_path, req.cwd.as_deref())?;
    let provider = req.provider.unwrap_or_else(|| "claude".to_string());
    let memory_brief = if cfg.include_memory {
        if let Some(repo) = s.memories() {
            let mut filter =
                crate::memory_brief::MemoryBriefFilter::for_viewer(Some(&auth.effective_user.id));
            filter.query = crate::memory_brief::intent_query_for_cwd(&cwd, &ws.name);
            filter.cwd = Some(if ws.root_path.trim().is_empty() {
                cwd.clone()
            } else {
                ws.root_path.clone()
            });
            crate::memory_brief::load_workspace_memory_brief(&repo, &ws.id, &filter).await
        } else {
            String::new()
        }
    } else {
        String::new()
    };

    // Only consume the one-turn omission when `commit_delivery` confirms the
    // turn is actually delivered; plain renders peek without exhausting it.
    let omitted = if req.commit_delivery {
        s.omission_registry().consume(&ws.id, &sid)
    } else {
        s.omission_registry().peek_sections(&ws.id, &sid)
    };
    let library = s.library().clone();
    let user_id = auth.effective_user.id.clone();
    let ws_id_owned = ws.id.clone();
    let base_root = s.context_root();
    let rendered = off_runtime(move || {
        let ctx_root = materialize::scoped_context_root(&base_root, &ws_id_owned, Some(&user_id))
            .unwrap_or(base_root);
        let opts = materialize::MaterializeOptions {
            memory_brief_md: (!memory_brief.is_empty()).then_some(memory_brief.as_str()),
            request_budget,
            omit_optional_sections: omitted.as_deref(),
            ..Default::default()
        };
        let preview =
            materialize::preview_with_options(&library, &cfg, &cwd, &provider, &ctx_root, &opts);
        let omitted_sections = omitted.unwrap_or_default();
        let applied_omission = !omitted_sections.is_empty();
        crate::provisioner::PreparedTurnContext {
            workspace_id: ws_id_owned,
            session_id: sid,
            provider,
            instructions_md: preview.generated_instructions,
            omitted_sections,
            applied_omission,
        }
    })
    .await?;
    Ok(Json(rendered))
}

/// Resolve the authorized Vault root for a workspace (OT-07.09).
///
/// - When `req_vault_root` is `None`: returns the workspace's first registered
///   Vault root (if any), allowing separate-root Vaults outside `ws.root_path`
///   to resolve automatically without failing confinement.
/// - When `req_vault_root` is `Some(path)`: canonicalizes `path` and requires
///   it to be confined inside EITHER one of this workspace's registered Vault
///   roots OR `ws.root_path`. Rejects arbitrary host paths and other projects'
///   Vault roots with `403 Forbidden`.
fn resolve_authorized_vault_root(
    ws_root_path: &str,
    registered_vault_roots: &[std::path::PathBuf],
    req_vault_root: Option<&str>,
) -> Result<Option<std::path::PathBuf>, ApiErr> {
    let canon_registered: Vec<std::path::PathBuf> = registered_vault_roots
        .iter()
        .filter_map(|p| std::fs::canonicalize(p).ok())
        .collect();
    let Some(requested) = req_vault_root.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(canon_registered.into_iter().next());
    };
    let canon_req = std::fs::canonicalize(requested)
        .map_err(|e| Error::Invalid(format!("vault_root does not resolve: {e}")))?;
    if canon_registered.iter().any(|r| canon_req.starts_with(r)) {
        return Ok(Some(canon_req));
    }
    if let Ok(canon_ws) = std::fs::canonicalize(ws_root_path) {
        if canon_req.starts_with(&canon_ws) {
            return Ok(Some(canon_req));
        }
    }
    Err(Error::Forbidden(
        "vault_root must be inside this workspace's registered Vault or workspace root".into(),
    )
    .into())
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

    struct AllowAllRoles;

    impl RoleChecker for AllowAllRoles {
        fn check<'a>(
            &'a self,
            _user: &'a otto_core::domain::User,
            _workspace_id: &'a Id,
            _min: WorkspaceRole,
        ) -> otto_core::auth::BoxFuture<'a, otto_core::Result<()>> {
            Box::pin(async { Ok(()) })
        }
    }

    struct TestHttpCtx {
        sessions: otto_state::SessionsRepo,
        lib: Library,
        workspaces: WorkspacesRepo,
        memories: otto_state::MemoriesRepo,
        roles: Arc<dyn RoleChecker>,
        ctx_root: std::path::PathBuf,
        vaults: std::collections::HashMap<String, Vec<std::path::PathBuf>>,
        tracker: Arc<crate::decision_delta::SessionDecisionTracker>,
        omissions: Arc<crate::inspect::OneTurnOmissionRegistry>,
    }

    impl ContextCtx for TestHttpCtx {
        fn context_session<'a>(
            &'a self,
            _user: &'a User,
            sid: &'a Id,
        ) -> BoxFuture<'a, otto_core::Result<Session>> {
            Box::pin(self.sessions.get(sid))
        }
        fn library(&self) -> &Library {
            &self.lib
        }
        fn workspaces(&self) -> &WorkspacesRepo {
            &self.workspaces
        }
        fn roles(&self) -> &Arc<dyn RoleChecker> {
            &self.roles
        }
        fn memories(&self) -> Option<otto_state::MemoriesRepo> {
            Some(self.memories.clone())
        }
        fn context_root(&self) -> std::path::PathBuf {
            self.ctx_root.clone()
        }
        fn workspace_vault_roots<'a>(
            &'a self,
            ws_id: &'a Id,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Vec<std::path::PathBuf>> + Send + 'a>>
        {
            let roots = self.vaults.get(ws_id).cloned().unwrap_or_default();
            Box::pin(async move { roots })
        }
        fn decision_tracker(&self) -> Arc<crate::decision_delta::SessionDecisionTracker> {
            Arc::clone(&self.tracker)
        }
        fn omission_registry(&self) -> Arc<crate::inspect::OneTurnOmissionRegistry> {
            Arc::clone(&self.omissions)
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ot_07_05_09_10_15_16_17_18_25_http_end_to_end_flows() {
        use otto_state::memory::{NewMemory, Scope};
        use otto_state::{MemoriesRepo, UsersRepo};

        let tmp = tempfile::tempdir().unwrap();
        let proj_a = tmp.path().join("proj-a");
        let proj_b = tmp.path().join("proj-b");
        let vault_a = tmp.path().join("vault-a-outside");
        let vault_b = tmp.path().join("vault-b-outside");
        let ctx_root = tmp.path().join("ctx-root");
        std::fs::create_dir_all(proj_a.join("src")).unwrap();
        std::fs::create_dir_all(proj_b.join("src")).unwrap();
        std::fs::create_dir_all(&vault_a).unwrap();
        std::fs::create_dir_all(&vault_b).unwrap();
        std::fs::write(proj_a.join("src/config.ts"), "export const V = 1;\n").unwrap();
        std::fs::write(vault_a.join("Existing.md"), "# Vault A Doc\n").unwrap();
        std::fs::write(vault_b.join("SecretB.md"), "# Vault B Doc\n").unwrap();

        let pool = otto_state::db::test_pool().await;
        let users = UsersRepo::new(pool.clone());
        let alice = users.create("alice", "x", "Alice", false).await.unwrap();
        let ws_repo = WorkspacesRepo::new(pool.clone());
        let ws_a = ws_repo
            .create("proj-a", &proj_a.to_string_lossy(), &alice.id)
            .await
            .unwrap();
        let ws_b = ws_repo
            .create("proj-b", &proj_b.to_string_lossy(), &alice.id)
            .await
            .unwrap();

        let lib = Library::new(tmp.path().join("lib"));
        // Create skills whose descriptions push Codex's indexed prompt > 4 KiB
        // while Claude's CONTEXT.md stays tiny (OT-07.17).
        for i in 0..10 {
            lib.create_skill(
                &format!("skill-{i:02}"),
                "ops",
                &format!(
                    "Skill {i} detailed operational guidance: {}",
                    "rule ".repeat(90)
                ),
                None,
            )
            .unwrap();
        }

        let mem_repo = MemoriesRepo::new(pool.clone());
        // Add a matching memory note that will be included in viewer memory brief (OT-07.05 + 10).
        mem_repo
            .create(
                &ws_a.id,
                &alice.id,
                NewMemory {
                    collection: "product".into(),
                    record_type: "item".into(),
                    scope: Scope::Workspace,
                    story_id: None,
                    kind: "decision".into(),
                    title: "proj-a settlement rule".into(),
                    body: format!(
                        "Always verify proj-a ledger totals. {}",
                        "detail ".repeat(40)
                    ),
                    entities: vec![],
                    tags: vec![],
                    source_kind: "manual".into(),
                    source_ref: Some("ADR-7".into()),
                    refs: vec![],
                    confidence: Some(0.95),
                    salience: Some(0.95),
                    visibility: "shared".into(),
                },
            )
            .await
            .unwrap();

        // Configure ws_a with version 1, references (including vault://Existing), include_memory=true.
        ws_repo
            .edit_settings(&ws_a.id, |s| {
                *s = serde_json::json!({
                    "context": {
                        "context_version": 1,
                        "decisions_md": "v1 decision for proj-a.",
                        "references": ["src/config.ts", "vault://Existing"],
                        "include_memory": true
                    }
                });
            })
            .await
            .unwrap();

        let mut vaults = std::collections::HashMap::new();
        vaults.insert(ws_a.id.clone(), vec![vault_a.clone()]);
        vaults.insert(ws_b.id.clone(), vec![vault_b.clone()]);

        let state: Arc<dyn ContextCtx> = Arc::new(TestHttpCtx {
            sessions: otto_state::SessionsRepo::new(pool.clone()),
            lib: lib.clone(),
            workspaces: ws_repo.clone(),
            memories: mem_repo.clone(),
            roles: Arc::new(AllowAllRoles),
            ctx_root: ctx_root.clone(),
            vaults,
            tracker: Arc::new(crate::decision_delta::SessionDecisionTracker::new()),
            omissions: Arc::new(crate::inspect::OneTurnOmissionRegistry::new()),
        });

        // ── OT-07.18: Read linked reference -> persisted -> audit reports Fresh,
        //    then edit file -> audit reports StaleContentChanged!
        let read_resp = read_reference_ws(
            State(state.clone()),
            Extension(AuthUser(alice.clone())),
            Path(ws_a.id.clone()),
            Json(ReadReferenceReq {
                reference: "src/config.ts".into(),
                cwd: None,
                vault_root: None,
            }),
        )
        .await
        .expect("read linked reference")
        .0;
        assert_eq!(
            read_resp.record.status,
            crate::inspect::ReferenceReadStatus::Fresh
        );
        assert!(read_resp.content.contains("V = 1"));

        // ── OT-07.09, OT-07.05, OT-07.17: Audit with separate-root Vault, viewer
        //    memory brief, and independent multi-provider byte measurement.
        let audit1 = audit_ws_context(
            State(state.clone()),
            Extension(AuthUser(alice.clone())),
            Path(ws_a.id.clone()),
            Json(AuditContextReq {
                provider: Some("claude".into()),
                ..Default::default()
            }),
        )
        .await
        .expect("audit ws_a")
        .0;

        // OT-07.05: memory_brief MUST be included in token_breakdown!
        assert!(
            audit1
                .token_breakdown
                .sections
                .iter()
                .any(|s| s.section_id == "memory_brief"),
            "expected memory_brief in breakdown: {:?}",
            audit1.token_breakdown.sections
        );
        // OT-07.09: vault://Existing resolves against ws_a's separate registered vault!
        assert!(audit1.vault_references.iter().any(|v| {
            v.reference == "vault://Existing"
                && v.status == crate::inspect::ReferenceAuditStatus::Present
        }));
        // OT-07.17: Codex exceeded 4 KiB due to skill index while Claude stayed small!
        let codex_diag = audit1
            .provider_skips
            .iter()
            .find(|p| p.provider == "codex")
            .unwrap();
        assert!(
            codex_diag
                .skipped_items
                .iter()
                .any(|i| i.item_kind == "inline_instructions"),
            "codex should flag inline_instructions skip independently of claude: {codex_diag:?}"
        );
        // OT-07.18: reference_reads reports Fresh after read!
        let cfg_read = audit1
            .reference_reads
            .iter()
            .find(|r| r.reference == "src/config.ts")
            .unwrap();
        assert_eq!(cfg_read.status, crate::inspect::ReferenceReadStatus::Fresh);

        // OT-07.09: Trying to audit ws_a with ws_b's vault_root MUST be Forbidden!
        let cross_vault = audit_ws_context(
            State(state.clone()),
            Extension(AuthUser(alice.clone())),
            Path(ws_a.id.clone()),
            Json(AuditContextReq {
                vault_root: Some(vault_b.to_string_lossy().into_owned()),
                ..Default::default()
            }),
        )
        .await;
        assert!(matches!(cross_vault, Err(ApiErr(Error::Forbidden(_)))));

        // OT-07.18: Mutate src/config.ts -> audit now reports StaleContentChanged!
        std::fs::write(proj_a.join("src/config.ts"), "export const V = 2;\n").unwrap();
        let audit_stale_ref = audit_ws_context(
            State(state.clone()),
            Extension(AuthUser(alice.clone())),
            Path(ws_a.id.clone()),
            Json(AuditContextReq::default()),
        )
        .await
        .unwrap()
        .0;
        let cfg_read_stale = audit_stale_ref
            .reference_reads
            .iter()
            .find(|r| r.reference == "src/config.ts")
            .unwrap();
        assert_eq!(
            cfg_read_stale.status,
            crate::inspect::ReferenceReadStatus::StaleContentChanged
        );
        assert_eq!(cfg_read_stale.last_read_at, cfg_read.last_read_at);

        // ── OT-07.10: Codex just below 4 KiB without brief, pushed > 4 KiB by brief!
        ws_repo
            .edit_settings(&ws_a.id, |s| {
                *s = serde_json::json!({
                    "context": {
                        "context_version": 1,
                        "skills": [],
                        "extra_context_md": "x".repeat(3850),
                        "references": ["src/config.ts"],
                        "include_memory": true
                    }
                });
            })
            .await
            .unwrap();
        let audit_codex_over = audit_ws_context(
            State(state.clone()),
            Extension(AuthUser(alice.clone())),
            Path(ws_a.id.clone()),
            Json(AuditContextReq {
                provider: Some("codex".into()),
                ..Default::default()
            }),
        )
        .await
        .unwrap()
        .0;
        assert!(
            audit_codex_over
                .reference_contributions
                .iter()
                .any(|c| c.reference == "CONTEXT.md" && c.path_only),
            "codex with memory brief pushing >4KiB must classify CONTEXT.md path-only"
        );

        // ── OT-07.16 & OT-07.25: Launch v1 -> edit to v2 -> materialize v2 WITHOUT
        //    launching -> audit still compares against persisted v1 launch baseline!
        ws_repo
            .edit_settings(&ws_a.id, |s| {
                *s = serde_json::json!({
                    "context": {
                        "context_version": 1,
                        "skills": [],
                        "decisions_md": "Decision v1.",
                        "references": ["src/config.ts"],
                        "include_memory": false
                    }
                });
            })
            .await
            .unwrap();
        let ws_a_v1 = ws_repo.get(&ws_a.id).await.unwrap();
        let prov = crate::Provisioner::with_root(lib.clone(), ctx_root.clone())
            .with_memories(mem_repo.clone());
        let parent_ctx = otto_core::hooks::SessionSpawnContext {
            workspace_id: ws_a_v1.id.clone(),
            viewer: Some(alice.id.clone()),
            namespace: "parent-sess-1".into(),
            provider_home: None,
            extra_context_md: String::new(),
        };
        let _ = prov
            .before_spawn_for_viewer(
                &ws_a_v1,
                &proj_a.to_string_lossy(),
                "claude",
                Some(&alice.id),
                Some(&parent_ctx),
            )
            .unwrap();

        // Edit to v2 and call HTTP materialize WITHOUT launching!
        ws_repo
            .edit_settings(&ws_a.id, |s| {
                *s = serde_json::json!({
                    "context": {
                        "context_version": 2,
                        "skills": [],
                        "decisions_md": "Decision v2 changed.",
                        "references": ["src/config.ts"],
                        "include_memory": false
                    }
                });
            })
            .await
            .unwrap();
        let _ = materialize_ws(
            State(state.clone()),
            Extension(AuthUser(alice.clone())),
            Path(ws_a.id.clone()),
            Query(MaterializeQuery {
                provider: Some("claude".into()),
            }),
        )
        .await
        .unwrap();

        let audit_after_mat = audit_ws_context(
            State(state.clone()),
            Extension(AuthUser(alice.clone())),
            Path(ws_a.id.clone()),
            Json(AuditContextReq {
                provider: Some("claude".into()),
                ..Default::default()
            }),
        )
        .await
        .unwrap()
        .0;
        assert!(audit_after_mat.bundle_comparison.has_previous_launch);
        assert_eq!(audit_after_mat.bundle_comparison.from_version, Some(1));
        assert_eq!(audit_after_mat.bundle_comparison.to_version, 2);
        assert!(audit_after_mat.bundle_comparison.changed);
        assert!(audit_after_mat.bundle_comparison.stale_since_launch);

        // OT-07.04: compare_providers_ws marks items stale because launched v1 < saved v2!
        let cmp_stale = compare_providers_ws(
            State(state.clone()),
            Extension(AuthUser(alice.clone())),
            Path(ws_a.id.clone()),
            Json(CompareProvidersReq {
                left_provider: "claude".into(),
                right_provider: "codex".into(),
                cwd: None,
                expected_latest_version: None,
            }),
        )
        .await
        .unwrap()
        .0;
        assert!(cmp_stale.left.items.iter().any(|i| i.stale));

        // ── OT-07.25: Launch child in ws_a at v2 + child in ws_b -> check drift via IDs!
        let ws_a_v2 = ws_repo.get(&ws_a.id).await.unwrap();
        let child_ctx = otto_core::hooks::SessionSpawnContext {
            workspace_id: ws_a_v2.id.clone(),
            viewer: Some(alice.id.clone()),
            namespace: "child-sess-1".into(),
            provider_home: None,
            extra_context_md: String::new(),
        };
        let _ = prov
            .before_spawn_for_viewer(
                &ws_a_v2,
                &proj_a.to_string_lossy(),
                "claude",
                Some(&alice.id),
                Some(&child_ctx),
            )
            .unwrap();
        let ws_b_row = ws_repo.get(&ws_b.id).await.unwrap();
        let child_b_ctx = otto_core::hooks::SessionSpawnContext {
            workspace_id: ws_b_row.id.clone(),
            viewer: Some(alice.id.clone()),
            namespace: "child-sess-b".into(),
            provider_home: None,
            extra_context_md: String::new(),
        };
        let _ = prov
            .before_spawn_for_viewer(
                &ws_b_row,
                &proj_b.to_string_lossy(),
                "claude",
                Some(&alice.id),
                Some(&child_b_ctx),
            )
            .unwrap();

        let launches_a = list_launches_ws(
            State(state.clone()),
            Extension(AuthUser(alice.clone())),
            Path(ws_a.id.clone()),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(launches_a.len(), 2);

        let drift_ab = check_drift_ws(
            State(state.clone()),
            Extension(AuthUser(alice.clone())),
            Path(ws_a.id.clone()),
            Json(DriftCheckReq {
                parent_agent_id: Some("parent-sess-1".into()),
                child_agent_id: Some("child-sess-1".into()),
                ..Default::default()
            }),
        )
        .await
        .unwrap()
        .0;
        assert!(drift_ab.drifted);
        assert_eq!(drift_ab.version_lag, -1);

        // Posting ws_a snapshots under ws_b MUST be Forbidden!
        let wrong_ws = check_drift_ws(
            State(state.clone()),
            Extension(AuthUser(alice.clone())),
            Path(ws_b.id.clone()),
            Json(DriftCheckReq {
                parent_agent_id: Some("parent-sess-1".into()),
                child_agent_id: Some("child-sess-1".into()),
                ..Default::default()
            }),
        )
        .await;
        assert!(matches!(wrong_ws, Err(ApiErr(Error::Forbidden(_)))));

        // Comparing ws_a parent vs ws_b child MUST report CrossProjectViolation!
        let cross_drift = check_drift_ws(
            State(state.clone()),
            Extension(AuthUser(alice.clone())),
            Path(ws_a.id.clone()),
            Json(DriftCheckReq {
                parent_agent_id: Some("parent-sess-1".into()),
                child_agent_id: Some("child-sess-b".into()),
                ..Default::default()
            }),
        )
        .await
        .unwrap()
        .0;
        assert!(cross_drift.cross_workspace_mismatch);
        assert_eq!(
            cross_drift.severity,
            crate::inspect::DriftSeverity::CrossProjectViolation
        );

        // A preview must leave the scheduled omission for the next delivered turn.
        let session = otto_state::SessionsRepo::new(pool)
            .create(otto_state::NewSession {
                workspace_id: ws_a.id.clone(),
                kind: otto_core::domain::SessionKind::Agent,
                provider: "claude".into(),
                title: "turn context".into(),
                cwd: ws_a.root_path.clone(),
                provider_session_id: None,
                connection_id: None,
                created_by: alice.id.clone(),
                meta: serde_json::json!({}),
            })
            .await
            .unwrap();
        let auth = AuthContext::automation(&alice, "test");
        let sched = schedule_omit_next_turn_ws(
            State(state.clone()),
            Extension(auth.clone()),
            Path(WsSessionPath {
                id: ws_a.id.clone(),
                sid: session.id.clone(),
            }),
            Json(OmitNextTurnReq {
                sections: vec!["references".into(), "soul".into()],
            }),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(sched.omission.omitted_sections, vec!["references"]);
        assert_eq!(sched.rejected, vec!["soul"]);

        // Rendering without `commit_delivery: true` must NOT exhaust the flag!
        let peek_render = render_turn_context_ws(
            State(state.clone()),
            Extension(auth.clone()),
            Path(WsSessionPath {
                id: ws_a.id.clone(),
                sid: session.id.clone(),
            }),
            Json(RenderTurnContextReq::default()),
        )
        .await
        .unwrap()
        .0;
        assert!(peek_render.applied_omission);
        assert!(!peek_render.instructions_md.contains("src/config.ts"));
        assert!(state
            .omission_registry()
            .peek(&ws_a.id, &session.id)
            .is_some());

        // Committed turn 1 applies omission and consumes it.
        let turn1 = render_turn_context_ws(
            State(state.clone()),
            Extension(auth.clone()),
            Path(WsSessionPath {
                id: ws_a.id.clone(),
                sid: session.id.clone(),
            }),
            Json(RenderTurnContextReq {
                commit_delivery: true,
                ..Default::default()
            }),
        )
        .await
        .unwrap()
        .0;
        assert!(turn1.applied_omission);
        assert!(!turn1.instructions_md.contains("src/config.ts"));

        // Turn 2 restores references automatically.
        let turn2 = render_turn_context_ws(
            State(state.clone()),
            Extension(auth.clone()),
            Path(WsSessionPath {
                id: ws_a.id.clone(),
                sid: session.id.clone(),
            }),
            Json(RenderTurnContextReq {
                commit_delivery: true,
                ..Default::default()
            }),
        )
        .await
        .unwrap()
        .0;
        assert!(!turn2.applied_omission);
        assert!(turn2.instructions_md.contains("src/config.ts"));

        // ── OT-07.02: deliver-turn with `delivered: false` MUST NOT advance history!
        let tracker = state.decision_tracker();
        let ws_v1_snap = ws_repo.get(&ws_a.id).await.unwrap();
        tracker.record_launch(&session.id, &ws_v1_snap);
        ws_repo
            .edit_settings(&ws_a.id, |s| {
                *s = serde_json::json!({
                    "context": {
                        "context_version": 3,
                        "skills": [],
                        "decisions_md": "Decision v3 requires manual review.",
                        "references": ["src/config.ts"],
                        "include_memory": false
                    }
                });
            })
            .await
            .unwrap();
        let pkt = check_decision_delta_ws(
            State(state.clone()),
            Extension(auth.clone()),
            Path(WsSessionPath {
                id: ws_a.id.clone(),
                sid: session.id.clone(),
            }),
        )
        .await
        .unwrap()
        .0
        .pending
        .expect("v3 delta packet");
        let _ = approve_decision_delta_ws(
            State(state.clone()),
            Extension(auth.clone()),
            Path(WsSessionPath {
                id: ws_a.id.clone(),
                sid: session.id.clone(),
            }),
            Json(DecisionPacketActionReq {
                packet_id: pkt.packet_id.clone(),
                reason: None,
            }),
        )
        .await
        .unwrap();

        // Calling deliver-turn without `delivered: true` stages WITHOUT advancing history!
        let staged_resp = deliver_decision_turn_ws(
            State(state.clone()),
            Extension(auth.clone()),
            Path(WsSessionPath {
                id: ws_a.id.clone(),
                sid: session.id.clone(),
            }),
            Json(DeliverDecisionTurnReq {
                turn_number: 1,
                delivered: false,
                packet_id: None,
            }),
        )
        .await
        .unwrap()
        .0;
        assert!(matches!(
            staged_resp,
            crate::decision_delta::TurnDecisionOutcome::Staged { .. }
        ));
        assert_eq!(tracker.version_history(&session.id).len(), 1);

        // Only when `delivered: true` confirms successful send does history advance!
        let delivered_resp = deliver_decision_turn_ws(
            State(state.clone()),
            Extension(auth.clone()),
            Path(WsSessionPath {
                id: ws_a.id.clone(),
                sid: session.id.clone(),
            }),
            Json(DeliverDecisionTurnReq {
                turn_number: 1,
                delivered: true,
                packet_id: Some(pkt.packet_id.clone()),
            }),
        )
        .await
        .unwrap()
        .0;
        assert!(matches!(
            delivered_resp,
            crate::decision_delta::TurnDecisionOutcome::Delivered { .. }
        ));
        assert_eq!(tracker.version_history(&session.id).len(), 2);
    }

    #[tokio::test]
    async fn ot_07_03_subdirectory_preview_verifies_against_workspace_root_and_quarantines_only_after_real_rename(
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let repo_root = tmp.path().join("workspace");
        let nested_cwd = repo_root.join("packages").join("sub");
        std::fs::create_dir_all(repo_root.join("src")).unwrap();
        std::fs::create_dir_all(&nested_cwd).unwrap();
        std::fs::write(repo_root.join("src/api.rs"), "pub fn chargeV1() {}\n").unwrap();

        let pool = otto_state::db::test_pool().await;
        let users = otto_state::UsersRepo::new(pool.clone());
        let alice = users.create("alice", "x", "Alice", true).await.unwrap();
        let ws_repo = otto_state::WorkspacesRepo::new(pool.clone());
        let ws = ws_repo
            .create("workspace", &repo_root.to_string_lossy(), &alice.id)
            .await
            .unwrap();
        ws_repo
            .edit_settings(&ws.id, |s| {
                *s = serde_json::json!({
                    "context": {
                        "context_version": 1,
                        "skills": [],
                        "include_memory": true
                    }
                });
            })
            .await
            .unwrap();

        let mem_repo = otto_state::MemoriesRepo::new(pool.clone());
        let created = mem_repo
            .create(
                &ws.id,
                &alice.id,
                otto_state::memory::NewMemory {
                    collection: "product".into(),
                    record_type: "item".into(),
                    scope: otto_state::memory::Scope::Workspace,
                    story_id: None,
                    kind: "decision".into(),
                    title: "API Charge Rule".into(),
                    body: "Call `chargeV1()` in `src/api.rs` for billing.".into(),
                    entities: vec![],
                    tags: vec![],
                    source_kind: "manual".into(),
                    source_ref: None,
                    refs: vec![],
                    confidence: Some(0.95),
                    salience: Some(0.95),
                    visibility: "shared".into(),
                },
            )
            .await
            .unwrap();

        let state: Arc<dyn ContextCtx> = Arc::new(TestHttpCtx {
            sessions: otto_state::SessionsRepo::new(pool.clone()),
            lib: Library::new(tmp.path().join("lib")),
            workspaces: ws_repo.clone(),
            memories: mem_repo.clone(),
            roles: Arc::new(AllowAllRoles),
            ctx_root: tmp.path().join("ctx"),
            vaults: std::collections::HashMap::new(),
            tracker: Arc::new(crate::decision_delta::SessionDecisionTracker::new()),
            omissions: Arc::new(crate::inspect::OneTurnOmissionRegistry::new()),
        });

        // 1. Subdirectory preview (`cwd = packages/sub`) while `workspace/src/api.rs` is intact:
        //    MUST recall the memory and MUST NOT falsely quarantine it!
        let sub_preview = preview_ws(
            State(state.clone()),
            Extension(AuthUser(alice.clone())),
            Path(ws.id.clone()),
            Json(ContextPreviewReq {
                provider: Some("claude".into()),
                cwd: Some(nested_cwd.to_string_lossy().into_owned()),
                ..Default::default()
            }),
        )
        .await
        .unwrap()
        .0;
        assert!(
            sub_preview.providers[0]
                .generated_instructions
                .contains("API Charge Rule"),
            "valid root src/api.rs note must be recalled during subdirectory preview"
        );
        let after_sub = mem_repo.get(&ws.id, &created.id).await.unwrap();
        assert_eq!(after_sub.state, "accepted");

        // 2. Subsequent root recall (`cwd = None`) MUST still include the memory!
        let root_before = preview_ws(
            State(state.clone()),
            Extension(AuthUser(alice.clone())),
            Path(ws.id.clone()),
            Json(ContextPreviewReq {
                provider: Some("claude".into()),
                cwd: None,
                ..Default::default()
            }),
        )
        .await
        .unwrap()
        .0;
        assert!(root_before.providers[0]
            .generated_instructions
            .contains("API Charge Rule"));

        // 3. Real rename at the workspace root (`src/api.rs` -> `src/billing_api.rs`):
        //    Subdirectory preview detects invalidation and persists quarantine,
        //    so subsequent root recall also omits the stale note!
        std::fs::rename(
            repo_root.join("src/api.rs"),
            repo_root.join("src/billing_api.rs"),
        )
        .unwrap();
        let sub_after_rename = preview_ws(
            State(state.clone()),
            Extension(AuthUser(alice.clone())),
            Path(ws.id.clone()),
            Json(ContextPreviewReq {
                provider: Some("claude".into()),
                cwd: Some(nested_cwd.to_string_lossy().into_owned()),
                ..Default::default()
            }),
        )
        .await
        .unwrap()
        .0;
        assert!(!sub_after_rename.providers[0]
            .generated_instructions
            .contains("API Charge Rule"));
        let after_rename = mem_repo.get(&ws.id, &created.id).await.unwrap();
        assert_eq!(after_rename.state, "quarantined");

        let root_after = preview_ws(
            State(state.clone()),
            Extension(AuthUser(alice.clone())),
            Path(ws.id.clone()),
            Json(ContextPreviewReq {
                provider: Some("claude".into()),
                cwd: None,
                ..Default::default()
            }),
        )
        .await
        .unwrap()
        .0;
        assert!(!root_after.providers[0]
            .generated_instructions
            .contains("API Charge Rule"));
    }
}
