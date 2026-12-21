//! HTTP handlers for LSP Intelligence (`/ide/lsp/*`), Local History (`/ide/history/*`),
//! and `<15ms` `@` File Completion (`POST /ide/fs/complete`).

use std::sync::Arc;

use std::path::{Path as FsPath, PathBuf};

use axum::extract::{Query, State};
use axum::{Extension, Json};
use otto_core::auth::AuthUser;
use otto_core::domain::User;
use otto_core::{Error, Result};

use super::ApiResult;
use crate::target::enforce_non_root_path;
use crate::types::{
    IdeCodeActionsReq, IdeCodeActionsResp, IdeDiagnosticsReq, IdeDiagnosticsResp, IdeFormatReq,
    IdeFormatResp, IdeFsCompleteReq, IdeFsCompleteResp, IdeHistoryEntryQuery, IdeHistoryEntryResp,
    IdeHistoryListQuery, IdeHistoryListResp, IdeHistoryRestoreReq, IdeHistoryRestoreResp,
    IdeHistorySnapshotReq, IdeHistorySnapshotResp, IdeHoverReq, IdeHoverResp, IdeLspStatusResp,
    IdeReferencesReq, IdeReferencesResp, IdeRenameReq, IdeRenameResp, IdeSymbolsReq,
    IdeSymbolsResp, IdeTargetSpec,
};
use crate::IdeCtx;

// ---------------------------------------------------------------------------
// Extended LSP & Fast Code Intelligence (`/ide/lsp/*`)
// ---------------------------------------------------------------------------

pub(super) async fn lsp_status(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<Json<IdeLspStatusResp>> {
    let engine = ctx.ide().clone();
    let resp = tokio::task::spawn_blocking(move || {
        engine
            .lsp_pool
            .status_snapshot(Some(&user), Some(&engine.data_dir), Some(&engine.plugins))
    })
    .await
    .map_err(|e| Error::Internal(format!("lsp status worker failed: {e}")))?;
    Ok(Json(resp))
}

pub(super) async fn lsp_symbols(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<IdeSymbolsReq>,
) -> ApiResult<Json<IdeSymbolsResp>> {
    if !otto_core::auth::root_authority(&user)
        && req.target.kind == crate::types::IdeTargetKind::Local
    {
        ctx.authorize_local_target(&user, &req.target, false)
            .await?;
    }
    Ok(Json(
        otto_telemetry::context::measure_result(
            "ide.lsp.request",
            crate::lsp_service::document_symbols(&ctx, &user, req),
        )
        .await?,
    ))
}

pub(super) async fn lsp_definition(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(mut req): Json<IdeReferencesReq>,
) -> ApiResult<Json<IdeReferencesResp>> {
    req.target.absorb_project_folders(&req.project_folders);
    Ok(Json(
        otto_telemetry::context::measure_result(
            "ide.lsp.request",
            crate::lsp_service::goto_definition(&ctx, &user, req),
        )
        .await?,
    ))
}

pub(super) async fn lsp_implementation(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(mut req): Json<IdeReferencesReq>,
) -> ApiResult<Json<IdeReferencesResp>> {
    req.target.absorb_project_folders(&req.project_folders);
    Ok(Json(
        otto_telemetry::context::measure_result(
            "ide.lsp.request",
            crate::lsp_service::goto_implementation(&ctx, &user, req),
        )
        .await?,
    ))
}

pub(super) async fn lsp_references(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(mut req): Json<IdeReferencesReq>,
) -> ApiResult<Json<IdeReferencesResp>> {
    req.target.absorb_project_folders(&req.project_folders);
    Ok(Json(
        otto_telemetry::context::measure_result(
            "ide.lsp.request",
            crate::lsp_service::find_references(&ctx, &user, req),
        )
        .await?,
    ))
}

pub(super) async fn lsp_rename(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(mut req): Json<IdeRenameReq>,
) -> ApiResult<Json<IdeRenameResp>> {
    req.target.absorb_project_folders(&req.project_folders);
    if req.apply {
        let _ = ctx
            .ide()
            .targets
            .resolve_write(&ctx, &user, &req.target)
            .await?;
    }
    Ok(Json(
        crate::lsp_service::rename_symbol(&ctx, &user, req).await?,
    ))
}

pub(super) async fn lsp_format(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<IdeFormatReq>,
) -> ApiResult<Json<IdeFormatResp>> {
    Ok(Json(
        crate::lsp_service::format_document(&ctx, &user, req).await?,
    ))
}

pub(super) async fn lsp_code_actions(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<IdeCodeActionsReq>,
) -> ApiResult<Json<IdeCodeActionsResp>> {
    if !otto_core::auth::root_authority(&user)
        && req.target.kind == crate::types::IdeTargetKind::Local
    {
        ctx.authorize_local_target(&user, &req.target, false)
            .await?;
    }
    Ok(Json(
        crate::lsp_service::code_actions(&ctx, &user, req).await?,
    ))
}

pub(super) async fn lsp_diagnostics(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(mut req): Json<IdeDiagnosticsReq>,
) -> ApiResult<Json<IdeDiagnosticsResp>> {
    if let Some(target) = &mut req.target {
        target.absorb_project_folders(&req.project_folders);
    }
    Ok(Json(
        crate::lsp_service::diagnostics(&ctx, &user, req).await?,
    ))
}

pub(super) async fn lsp_hover(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(mut req): Json<IdeHoverReq>,
) -> ApiResult<Json<IdeHoverResp>> {
    if let Some(target) = &mut req.target {
        target.absorb_project_folders(&req.project_folders);
    }
    Ok(Json(crate::lsp_service::hover(&ctx, &user, req).await?))
}

// ---------------------------------------------------------------------------
// `<15ms` `@` File & Path Completion (`POST /ide/fs/complete`)
// ---------------------------------------------------------------------------

fn push_canon_dir(out: &mut Vec<PathBuf>, raw: &str) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return;
    }
    let expanded =
        otto_core::paths::expand_home_strict(trimmed).unwrap_or_else(|_| PathBuf::from(trimmed));
    if let Ok(canon) = std::fs::canonicalize(&expanded) {
        if !out.contains(&canon) {
            out.push(canon);
        }
    }
}

pub(super) async fn fs_complete(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<IdeFsCompleteReq>,
) -> ApiResult<Json<IdeFsCompleteResp>> {
    let has_root_auth = otto_core::auth::root_authority(&user);
    let auth_roots = if !has_root_auth {
        let mut authorized_any = false;
        let mut allowed_dirs: Vec<PathBuf> = Vec::new();
        if let Some(ref t) = req.target {
            if !t.root.trim().is_empty() {
                let resolved = ctx.ide().targets.resolve(&ctx, &user, t).await?;
                authorized_any = true;
                if let crate::target::ResolvedTarget::Local {
                    root,
                    additional_roots,
                    ..
                } = resolved
                {
                    if !allowed_dirs.contains(&root) {
                        allowed_dirs.push(root);
                    }
                    for ar in additional_roots {
                        if !allowed_dirs.contains(&ar) {
                            allowed_dirs.push(ar);
                        }
                    }
                }
            }
        }
        for r in &req.roots {
            if !r.trim().is_empty() {
                ctx.authorize_local_target(&user, &IdeTargetSpec::local(r.clone()), false)
                    .await?;
                push_canon_dir(&mut allowed_dirs, r);
                authorized_any = true;
            }
        }
        if let Some(cwd) = req.cwd.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            ctx.authorize_local_target(&user, &IdeTargetSpec::local(cwd.to_string()), false)
                .await?;
            push_canon_dir(&mut allowed_dirs, cwd);
            authorized_any = true;
        }
        if !authorized_any {
            return Err(
                Error::Forbidden("workspace root is required for path completion".into()).into(),
            );
        }
        for alias_val in req.aliases.values() {
            let trimmed = alias_val.trim();
            if !trimmed.is_empty()
                && ctx
                    .authorize_local_target(
                        &user,
                        &IdeTargetSpec::local(trimmed.to_string()),
                        false,
                    )
                    .await
                    .is_ok()
            {
                push_canon_dir(&mut allowed_dirs, trimmed);
            }
        }
        Some(allowed_dirs)
    } else {
        None
    };

    let resp = tokio::task::spawn_blocking(move || {
        crate::target::complete::complete_fs_paths_for_roots(
            &req,
            has_root_auth,
            auth_roots.as_deref(),
        )
    })
    .await
    .map_err(|e| Error::Internal(format!("fs complete worker failed: {e}")))?;
    Ok(Json(resp))
}

// ---------------------------------------------------------------------------
// Backend Local History & Deleted-File Recovery (`/ide/history/*`)
// ---------------------------------------------------------------------------

async fn authorize_history_root(
    ctx: &dyn IdeCtx,
    user: &User,
    raw_root: &str,
    write: bool,
) -> Result<(PathBuf, Vec<PathBuf>)> {
    if raw_root.trim().is_empty() {
        return Err(Error::Invalid("missing 'root' parameter".into()));
    }
    let spec = IdeTargetSpec::local(raw_root.to_string());
    let resolved = if write {
        ctx.ide().targets.resolve_write(ctx, user, &spec).await?
    } else {
        ctx.ide().targets.resolve(ctx, user, &spec).await?
    };
    match resolved {
        crate::target::ResolvedTarget::Local {
            root,
            additional_roots,
            ..
        } => Ok((root, additional_roots)),
        crate::target::ResolvedTarget::Ssh { .. } => Err(Error::Invalid(
            "local history requires a local target".into(),
        )),
    }
}

pub(super) async fn history_list(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(q): Query<IdeHistoryListQuery>,
) -> ApiResult<Json<IdeHistoryListResp>> {
    use std::sync::atomic::{AtomicBool, Ordering};
    struct CancelOnDrop(Arc<AtomicBool>);
    impl Drop for CancelOnDrop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }
    let has_root_auth = otto_core::auth::root_authority(&user);
    let (canon_root, extra_roots) = authorize_history_root(&ctx, &user, &q.root, false).await?;
    let store = ctx.ide().history.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    let _cancel_guard = CancelOnDrop(Arc::clone(&cancel));
    let resp = tokio::task::spawn_blocking(move || {
        store.list_entries_cancellable(
            &canon_root,
            &extra_roots,
            has_root_auth,
            q.path.as_deref(),
            q.include_deleted,
            q.limit,
            q.q.as_deref(),
            Some(&cancel),
        )
    })
    .await
    .map_err(|e| Error::Internal(format!("history list worker failed: {e}")))??;
    Ok(Json(resp))
}

pub(super) async fn history_entry(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(q): Query<IdeHistoryEntryQuery>,
) -> ApiResult<Json<IdeHistoryEntryResp>> {
    let has_root_auth = otto_core::auth::root_authority(&user);
    let (canon_root, extra_roots) = authorize_history_root(&ctx, &user, &q.root, false).await?;
    let store = ctx.ide().history.clone();
    let resp = tokio::task::spawn_blocking(move || {
        store.get_entry(&canon_root, &extra_roots, has_root_auth, &q.id)
    })
    .await
    .map_err(|e| Error::Internal(format!("history entry worker failed: {e}")))??;
    Ok(Json(resp))
}

pub(super) async fn history_restore(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<IdeHistoryRestoreReq>,
) -> ApiResult<Json<IdeHistoryRestoreResp>> {
    if req
        .target
        .as_ref()
        .is_some_and(|t| t.kind == crate::types::IdeTargetKind::Ssh)
    {
        return Err(Error::Invalid("local history requires a local target".into()).into());
    }
    let has_root_auth = otto_core::auth::root_authority(&user);
    let (canon_root, extra_roots) =
        authorize_history_root(&ctx, &user, req.effective_root(), true).await?;
    let store = ctx.ide().history.clone();
    let resp = tokio::task::spawn_blocking(move || {
        store.restore_entry(&canon_root, &extra_roots, has_root_auth, &req.id)
    })
    .await
    .map_err(|e| Error::Internal(format!("history restore worker failed: {e}")))??;
    Ok(Json(resp))
}

pub(super) async fn history_snapshot(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<IdeHistorySnapshotReq>,
) -> ApiResult<Json<IdeHistorySnapshotResp>> {
    if req
        .target
        .as_ref()
        .is_some_and(|t| t.kind == crate::types::IdeTargetKind::Ssh)
    {
        return Err(Error::Invalid("local history requires a local target".into()).into());
    }
    if !req.local_history_enabled {
        return Err(Error::Invalid("local history is disabled in preferences".into()).into());
    }
    let retention_days = req.local_history_retention_days;
    let has_root_auth = otto_core::auth::root_authority(&user);
    let (canon_root, extra_roots) =
        authorize_history_root(&ctx, &user, req.effective_root(), true).await?;
    let store = ctx.ide().history.clone();
    let is_root = has_root_auth;
    let (entry, retention) = tokio::task::spawn_blocking(move || -> Result<_> {
        let raw_path = req.path.trim();
        let target_candidate = if raw_path.is_empty() || raw_path == "." {
            canon_root.clone()
        } else if raw_path.starts_with('~') {
            otto_core::paths::expand_home_strict(raw_path).map_err(Error::Invalid)?
        } else if FsPath::new(raw_path).is_absolute() {
            PathBuf::from(raw_path)
        } else {
            canon_root.join(raw_path)
        };
        let resolved_path = std::fs::canonicalize(&target_candidate)
            .ok()
            .or_else(|| otto_core::secret_paths::canonicalize_prospective(&target_candidate))
            .ok_or_else(|| Error::Invalid("invalid snapshot path".into()))?;

        let matched_root = std::iter::once(&canon_root)
            .chain(extra_roots.iter())
            .find(|r| resolved_path.starts_with(r))
            .ok_or_else(|| {
                Error::Forbidden(format!(
                    "snapshot path '{}' escapes workspace root",
                    resolved_path.display()
                ))
            })?;
        if !is_root {
            enforce_non_root_path(&resolved_path)?;
        }

        let label = req
            .label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Manual Snapshot");

        if resolved_path.is_dir() {
            let mut first = None;
            let walker = ignore::WalkBuilder::new(&resolved_path)
                .hidden(false)
                .git_ignore(false)
                .follow_links(false)
                .max_depth(Some(8))
                .build();
            for item in walker.flatten().take(200) {
                if !item.file_type().is_some_and(|ft| ft.is_file()) {
                    continue;
                }
                let p = item.path();
                let Ok(canon_p) = std::fs::canonicalize(p) else {
                    continue;
                };
                let Some(entry_root) = std::iter::once(&canon_root)
                    .chain(extra_roots.iter())
                    .find(|r| canon_p.starts_with(r))
                else {
                    continue;
                };
                if !is_root && enforce_non_root_path(&canon_p).is_err() {
                    continue;
                }
                if let Some(rec) = store.record_existing_file_with_retention_sync(
                    entry_root,
                    &canon_p,
                    "manual",
                    label,
                    false,
                    retention_days,
                ) {
                    if first.is_none() {
                        first = Some(rec);
                    }
                }
            }
            if let Some(e) = first {
                let retention = store
                    .retention_info(&canon_root, &extra_roots, is_root)
                    .ok();
                return Ok((e, retention));
            }
            let marker = resolved_path.join(".otto-folder-snapshot");
            let e = store
                .record_bytes_with_retention_sync(
                    matched_root,
                    &marker,
                    b"",
                    "manual",
                    label,
                    false,
                    retention_days,
                )?
                .ok_or_else(|| Error::Invalid("unable to record folder snapshot".into()))?;
            let retention = store
                .retention_info(&canon_root, &extra_roots, is_root)
                .ok();
            return Ok((e, retention));
        }

        let bytes = match req.content {
            Some(buf) => buf.into_bytes(),
            None if resolved_path.is_file() => {
                std::fs::read(&resolved_path).map_err(|e| match e.kind() {
                    std::io::ErrorKind::NotFound => Error::NotFound(format!(
                        "snapshot target '{}' not found",
                        resolved_path.display()
                    )),
                    std::io::ErrorKind::PermissionDenied => Error::Forbidden(format!(
                        "permission denied reading '{}'",
                        resolved_path.display()
                    )),
                    _ => Error::Internal(format!(
                        "failed to read '{}': {e}",
                        resolved_path.display()
                    )),
                })?
            }
            None => Vec::new(),
        };
        // The editor's idle "Change" snapshot often lands right after the save already logged
        // the same bytes: skip it then. A labelled snapshot of the same bytes is still kept.
        let e = store
            .record_bytes_with_retention_sync(
                matched_root,
                &resolved_path,
                &bytes,
                "manual",
                label,
                label == "Change",
                retention_days,
            )?
            .ok_or_else(|| {
                Error::Invalid("snapshot skipped (binary content or exceeds 2 MiB limit)".into())
            })?;
        let retention = store
            .retention_info(&canon_root, &extra_roots, is_root)
            .ok();
        Ok((e, retention))
    })
    .await
    .map_err(|e| Error::Internal(format!("history snapshot worker failed: {e}")))??;

    Ok(Json(IdeHistorySnapshotResp { entry, retention }))
}

#[derive(Debug, Clone, serde::Deserialize)]
pub(super) struct IdeHistoryRecoverFolderReq {
    #[serde(default)]
    pub root: String,
    #[serde(default)]
    pub target: Option<IdeTargetSpec>,
    pub folder_rel_prefix: String,
    #[serde(default)]
    pub selected_rel_paths: Option<Vec<String>>,
    #[serde(default)]
    pub force_overwrite_rel_paths: Vec<String>,
    #[serde(default)]
    pub dry_run: bool,
}

impl IdeHistoryRecoverFolderReq {
    fn effective_root(&self) -> &str {
        if !self.root.trim().is_empty() {
            self.root.trim()
        } else {
            self.target
                .as_ref()
                .map(|t| t.root.trim())
                .unwrap_or_default()
        }
    }
}

/// Preview or selectively recover deleted files under a folder prefix from Local History (OT-16.12).
pub(super) async fn history_recover_folder(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<IdeHistoryRecoverFolderReq>,
) -> ApiResult<Json<crate::local_history::DeletedFolderRecoveryReport>> {
    if req
        .target
        .as_ref()
        .is_some_and(|t| t.kind == crate::types::IdeTargetKind::Ssh)
    {
        return Err(Error::Invalid("local history requires a local target".into()).into());
    }
    let has_root_auth = otto_core::auth::root_authority(&user);
    let (canon_root, extra_roots) =
        authorize_history_root(&ctx, &user, req.effective_root(), !req.dry_run).await?;
    let store = ctx.ide().history.clone();
    let selected: Option<std::collections::HashSet<String>> = req.selected_rel_paths.map(|v| {
        v.into_iter()
            .map(|p| p.replace('\\', "/").trim_start_matches('/').to_string())
            .collect()
    });
    let force_overwrite: std::collections::HashSet<String> = req
        .force_overwrite_rel_paths
        .into_iter()
        .map(|p| p.replace('\\', "/").trim_start_matches('/').to_string())
        .collect();
    let prefix = req.folder_rel_prefix;
    let dry_run = req.dry_run;
    let resp = tokio::task::spawn_blocking(move || {
        store.recover_deleted_folder_selective(
            &canon_root,
            &extra_roots,
            has_root_auth,
            &prefix,
            selected.as_ref(),
            &force_overwrite,
            dry_run,
        )
    })
    .await
    .map_err(|e| Error::Internal(format!("history folder recovery worker failed: {e}")))??;
    Ok(Json(resp))
}

#[derive(Debug, Clone, serde::Deserialize)]
pub(super) struct IdeLspCheckRootReq {
    pub target: IdeTargetSpec,
    pub lang: String,
    pub file_path: String,
    #[serde(default)]
    pub active_lsp_root: Option<String>,
}

/// Compare an open file against its active LSP root and report nested/sibling root mismatches (OT-16.07).
pub(super) async fn lsp_check_root(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<IdeLspCheckRootReq>,
) -> ApiResult<Json<crate::lsp_host::ProjectRootMismatchReport>> {
    if req.target.kind != crate::types::IdeTargetKind::Local {
        return Err(
            Error::Invalid("root mismatch inspection requires a local target".into()).into(),
        );
    }
    let resolved = ctx.ide().targets.resolve(&ctx, &user, &req.target).await?;
    let (root, extra_roots) = match resolved {
        crate::target::ResolvedTarget::Local {
            root,
            additional_roots,
            ..
        } => (root, additional_roots),
        crate::target::ResolvedTarget::Ssh { .. } => {
            return Err(
                Error::Invalid("root mismatch inspection requires a local target".into()).into(),
            );
        }
    };
    let requested_active_root = req
        .active_lsp_root
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let fallback_root = root.to_string_lossy().into_owned();
    let mut allowed = vec![root];
    allowed.extend(extra_roots);
    let pool = Arc::clone(&ctx.ide().lsp_pool);
    let owner_id = user.id.clone();
    let lang = req.lang;
    let file_path = req.file_path;
    let report = tokio::task::spawn_blocking(move || {
        // Prefer the actual live attached LSP root for this file (OT-16.07). If no live
        // server is attached yet and the caller omitted `active_lsp_root`, resolve the
        // module root the pool would attach rather than falsely assuming the workspace root.
        let active_root = pool
            .attached_root_for_file(&owner_id, &lang, &file_path)
            .or(requested_active_root)
            .unwrap_or_else(|| {
                let norm_lang = crate::lsp_host::servers::normalize_lsp_lang(&lang);
                crate::lsp_host::servers::resolve_lsp_module_root(
                    norm_lang,
                    &fallback_root,
                    Some(&file_path),
                    &allowed,
                )
                .unwrap_or_else(|_| fallback_root.clone())
            });
        pool.check_file_root_mismatch(&lang, &file_path, &active_root, &allowed)
    })
    .await
    .map_err(|e| Error::Internal(format!("lsp check root worker failed: {e}")))?
    .map_err(|e| Error::Invalid(e.to_string()))?;
    Ok(Json(report))
}

#[derive(Debug, Clone, serde::Deserialize)]
pub(super) struct IdeFormatConfigReq {
    pub target: IdeTargetSpec,
    pub path: String,
    #[serde(default)]
    pub user_tab_size: Option<u32>,
    #[serde(default)]
    pub user_indent_style: Option<String>,
    #[serde(default)]
    pub user_eol: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub(super) struct IdeFormatConfigResp {
    pub layers: Vec<crate::lsp_service::FormatterScopeLayer>,
    pub conflicts: Vec<crate::lsp_service::FormatterScopeConflict>,
}

/// Inspect real on-disk formatter configuration layers (`.editorconfig`, `.prettierrc*`,
/// `biome.json`, `rustfmt.toml`, user IDE settings) and report scope conflicts (OT-16.14).
pub(super) async fn lsp_format_config(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<IdeFormatConfigReq>,
) -> ApiResult<Json<IdeFormatConfigResp>> {
    if req.target.kind != crate::types::IdeTargetKind::Local {
        return Ok(Json(IdeFormatConfigResp {
            layers: Vec::new(),
            conflicts: Vec::new(),
        }));
    }
    let resolved = ctx.ide().targets.resolve(&ctx, &user, &req.target).await?;
    let (root, file_path) = formatter_target_path(&ctx.ide().targets, &resolved, &req.path).await?;
    let (layers, conflicts) = tokio::task::spawn_blocking(move || {
        crate::lsp_service::inspect_file_formatter_layers(
            &root,
            &file_path,
            req.user_tab_size,
            req.user_indent_style.as_deref(),
            req.user_eol.as_deref(),
        )
    })
    .await
    .map_err(|e| Error::Internal(format!("format config worker failed: {e}")))?;
    Ok(Json(IdeFormatConfigResp { layers, conflicts }))
}

/// Keep formatter discovery in the containing project, even for a new buffer
/// under an attached folder. SDK roots are outside this search.
async fn formatter_target_path(
    targets: &crate::target::TargetManager,
    target: &crate::target::ResolvedTarget,
    raw: &str,
) -> Result<(PathBuf, PathBuf)> {
    let file = PathBuf::from(targets.resolve_path(target, raw, false).await?);
    let root = target
        .local_project_roots()
        .into_iter()
        .filter(|root| file.starts_with(root))
        .max_by_key(|root| root.components().count())
        .ok_or_else(|| Error::Forbidden("formatter path escapes workspace roots".into()))?;
    if file == root {
        return Err(Error::Invalid(
            "formatter inspection requires a file path".into(),
        ));
    }
    Ok((root, file))
}

#[cfg(test)]
mod formatter_target_tests {
    use super::*;

    #[tokio::test]
    async fn formatter_target_confines_absolute_and_prospective_paths() {
        let parent = tempfile::tempdir().unwrap();
        let project = parent.path().join("project");
        let attached = parent.path().join("attached");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&attached).unwrap();
        let outside = parent.path().join("outside.ts");
        std::fs::write(&outside, "").unwrap();
        let mut spec = IdeTargetSpec::local(project.to_string_lossy().into_owned());
        spec.additional_roots = vec![attached.to_string_lossy().into_owned()];
        let targets = crate::target::TargetManager::new();
        let target = targets.resolve_local(&spec, false).unwrap();

        for path in [
            outside.to_str().unwrap(),
            "../outside.ts",
            "../missing.ts",
            ".",
        ] {
            assert!(formatter_target_path(&targets, &target, path)
                .await
                .is_err());
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(parent.path(), project.join("link")).unwrap();
            assert!(formatter_target_path(&targets, &target, "link/new.ts")
                .await
                .is_err());
        }
        let new_file = attached.join("src/new.ts");
        let (root, file) = formatter_target_path(&targets, &target, new_file.to_str().unwrap())
            .await
            .unwrap();
        assert_eq!(root, attached.canonicalize().unwrap());
        assert_eq!(file, root.join("src/new.ts"));
        assert!(!attached.join("src").exists());
    }
}
