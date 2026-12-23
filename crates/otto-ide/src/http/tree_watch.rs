//! `POST /ide/fs/watch` — the live project-tree lease (`crate::fs_watch`).

use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::State;
use axum::{Extension, Json};
use otto_core::auth::AuthUser;
use serde::{Deserialize, Serialize};

use super::ApiResult;
use crate::types::IdeTargetSpec;
use crate::IdeCtx;

/// One IDE window's lease: the local project roots it shows and the folders it
/// has expanded (absolute). Re-posted every minute; empty `roots` releases it.
#[derive(Debug, Deserialize)]
pub struct IdeFsWatchReq {
    pub client_id: String,
    #[serde(default)]
    pub roots: Vec<String>,
    #[serde(default)]
    pub dirs: Vec<String>,
    /// Files an editor shows (absolute); at most [`MAX_FILES`] are followed.
    #[serde(default)]
    pub files: Vec<String>,
}

/// An editor shows one or two files at a time.
const MAX_FILES: usize = 64;

#[derive(Debug, Serialize)]
pub struct IdeFsWatchResp {
    /// The requested roots that now have a live watcher.
    pub watched: Vec<String>,
    /// The requested files whose changes are announced (`ide_fs_changed` `files`).
    pub files: Vec<String>,
}

pub(super) async fn fs_watch(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<IdeFsWatchReq>,
) -> ApiResult<Json<IdeFsWatchResp>> {
    let Some(events) = ctx.events().cloned() else {
        return Ok(Json(IdeFsWatchResp {
            watched: vec![],
            files: vec![],
        }));
    };
    // Each root goes through lightweight local authorization + canonicalization
    // (skipping unused SDK/go.work discovery); roots the caller may not read are not watched.
    let mut authorized_roots = Vec::with_capacity(req.roots.len());
    for root in &req.roots {
        let spec = IdeTargetSpec::local(root);
        if spec.validate().is_ok()
            && ctx
                .authorize_local_target(&user, &spec, false)
                .await
                .is_ok()
        {
            authorized_roots.push(root.clone());
        }
    }
    let is_root = otto_core::auth::root_authority(&user);
    let ide = ctx.ide().clone();
    let leased = tokio::task::spawn_blocking(move || {
        let roots: Vec<(String, PathBuf)> = authorized_roots
            .into_iter()
            .filter_map(|raw| {
                let canon = crate::target::canonicalize_local_root_dir(&raw, is_root).ok()?;
                Some((raw, canon))
            })
            .collect();
        let files = &req.files[..req.files.len().min(MAX_FILES)];
        ide.fs_watch
            .set_lease(&user.id, &req.client_id, roots, &req.dirs, files, events)
    })
    .await
    .map_err(|e| otto_core::Error::Internal(format!("fs watch: {e}")))?;
    Ok(Json(IdeFsWatchResp {
        watched: leased.watched,
        files: leased.files,
    }))
}
