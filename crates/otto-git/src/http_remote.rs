//! The network-leg routes and helpers split out of `http.rs` (LOC ratchet):
//! cancelling a running fetch/pull/push and yielding an auto-fetch to a
//! person's push or pull (G-032, G-041), and tag create/push/delete with a
//! chosen remote (G-196). A child of `http` so it shares the repo context,
//! locks and token helpers.

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex, OnceLock};

use axum::extract::{Path, State};
use axum::{Extension, Json};
use otto_core::api::RepoStatusResp;
use otto_core::auth::AuthUser;
use otto_core::domain::{Repo, WorkspaceRole};
use otto_core::{Error, Id, Result};
use serde::Deserialize;

use super::{
    optional_token, remote_lock, remote_shares_origin_host, repo_ctx, repo_lock,
    status_after_release, ApiResult, GitCtx,
};
use crate::local::LocalGit;

/// `POST /repos/{id}/cancel` — stop the repo's running fetch, pull or push
/// (G-032); that request then fails as "cancelled".
pub(super) async fn repo_cancel(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<serde_json::Value>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    let n = crate::local::cancel::cancel(git.path());
    Ok(Json(serde_json::json!({ "cancelled": n })))
}

/// Auto-fetches running now, repo id → work tree (G-041).
fn background_fetches() -> &'static StdMutex<HashMap<String, std::path::PathBuf>> {
    static M: OnceLock<StdMutex<HashMap<String, std::path::PathBuf>>> = OnceLock::new();
    M.get_or_init(Default::default)
}

/// Marks a running auto-fetch until dropped.
pub(super) struct BackgroundFetch(String);

impl BackgroundFetch {
    pub(super) fn new(id: &Id, path: &std::path::Path) -> Self {
        background_fetches()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id.to_string(), path.to_path_buf());
        Self(id.to_string())
    }
}

impl Drop for BackgroundFetch {
    fn drop(&mut self) {
        background_fetches()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&self.0);
    }
}

/// A person's push or pull never waits out an auto-fetch (up to its whole
/// remote budget, G-041): the auto-fetch is stopped and runs again later.
pub(super) fn stop_background_fetch(id: &Id) {
    let path = background_fetches()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(id.as_str())
        .cloned();
    if let Some(path) = path {
        crate::local::cancel::cancel(&path);
    }
}

#[derive(Deserialize)]
pub(super) struct CreateTagReq {
    name: String,
    sha: String,
    /// Annotated tag message; lightweight tag when absent/empty.
    #[serde(default)]
    message: Option<String>,
    /// Push the new tag after creating it.
    #[serde(default)]
    push: Option<bool>,
    /// Where `push` sends it (absent: the repository's push default).
    #[serde(default)]
    remote: Option<String>,
}

pub(super) async fn repo_tag_create(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<CreateTagReq>,
) -> ApiResult<Json<RepoStatusResp>> {
    let name = req.name.trim();
    if name.is_empty() {
        return Err(Error::Invalid("tag name must not be empty".into()).into());
    }
    if req.sha.trim().is_empty() {
        return Err(Error::Invalid("tag sha must not be empty".into()).into());
    }
    let lock = repo_lock(&id);
    let _g = lock.lock().await;
    let (repo, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    git.create_tag(
        name,
        req.sha.trim(),
        req.message
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty()),
    )
    .await?;
    if req.push.unwrap_or(false) {
        // The network leg holds only the network lock (G-042).
        drop(_g);
        let lock = remote_lock(&id);
        let _g = lock.lock().await;
        tag_push_to(&s, &user, &repo, &git, name, req.remote.as_deref(), false).await?;
        return status_after_release(&id, &git, _g).await;
    }
    status_after_release(&id, &git, _g).await
}

/// Push (or, with `delete`, delete) tag `name` on `remote` — the remote
/// the person picked, else the repository's push default (G-196). The bound
/// account's token goes only to a remote on origin's host. `remote` must be
/// a configured remote, as for a remote branch delete: a path or URL would
/// push to (or delete tags in) any repository on this Mac.
async fn tag_push_to(
    s: &Arc<dyn GitCtx>,
    user: &AuthUser,
    repo: &Repo,
    git: &LocalGit,
    name: &str,
    remote: Option<&str>,
    delete: bool,
) -> Result<()> {
    let remote = match remote.map(str::trim).filter(|r| !r.is_empty()) {
        Some(r) => r.to_string(),
        None => git.push_remote_for("").await,
    };
    if !git.remotes().await?.iter().any(|r| r.name == remote) {
        return Err(Error::Invalid(format!("no remote named '{remote}'")));
    }
    let token = if remote == "origin" || remote_shares_origin_host(git, &remote).await {
        optional_token(s, user, repo).await?
    } else {
        None
    };
    match delete {
        true => git.delete_remote_tag(name, &remote, token).await,
        false => git.push_tag(name, &remote, token).await,
    }
    .map(drop)
}

#[derive(Deserialize)]
pub(super) struct PushTagReq {
    name: String,
    /// The remote to push to (absent: the repository's push default).
    #[serde(default)]
    remote: Option<String>,
}

pub(super) async fn repo_tag_push(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<PushTagReq>,
) -> ApiResult<Json<RepoStatusResp>> {
    let name = req.name.trim();
    if name.is_empty() {
        return Err(Error::Invalid("tag name must not be empty".into()).into());
    }
    let (repo, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    let lock = remote_lock(&id);
    let _g = lock.lock().await;
    tag_push_to(&s, &user, &repo, &git, name, req.remote.as_deref(), false).await?;
    status_after_release(&id, &git, _g).await
}

#[derive(Deserialize)]
pub(super) struct DeleteTagReq {
    pub(super) name: String,
    /// Also delete the tag on the remote (acquires the account token).
    #[serde(default)]
    pub(super) remote: Option<bool>,
    /// Which remote `remote:true` deletes it on (absent: the push default).
    #[serde(default)]
    pub(super) remote_name: Option<String>,
}

pub(super) async fn repo_tag_delete(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<DeleteTagReq>,
) -> ApiResult<Json<RepoStatusResp>> {
    let name = req.name.trim();
    if name.is_empty() {
        return Err(Error::Invalid("tag name must not be empty".into()).into());
    }
    let lock = repo_lock(&id);
    let _g = lock.lock().await;
    let (repo, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    // A retry after the remote half failed finds the local tag gone: go on
    // to the remote step instead of failing on it again (G-043).
    let local = git.rev_parse(&format!("refs/tags/{name}")).await.is_ok();
    if local || !req.remote.unwrap_or(false) {
        git.delete_tag(name).await?;
    }
    if req.remote.unwrap_or(false) {
        drop(_g); // the network leg holds only the network lock (G-042)
        let lock = remote_lock(&id);
        let _g = lock.lock().await;
        tag_push_to(
            &s,
            &user,
            &repo,
            &git,
            name,
            req.remote_name.as_deref(),
            true,
        )
        .await?;
        return status_after_release(&id, &git, _g).await;
    }
    status_after_release(&id, &git, _g).await
}
