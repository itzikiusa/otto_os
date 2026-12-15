//! Routes that move a branch tip: reset (G-163) and fast-forward (G-193);
//! and re-opening a resolved conflict (G-260).
//! A child of `http` so it shares the repo context and locks.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::routing::post;
use axum::{Extension, Json, Router};
use otto_core::api::{RepoStatusResp, ResetResp};
use otto_core::auth::AuthUser;
use otto_core::domain::WorkspaceRole;
use otto_core::{Error, Id};
use serde::Deserialize;

use crate::local::{nul_records, GitCmd};

use super::{repo_ctx, repo_lock, status_after_release, ApiResult, GitCtx};

pub(super) fn routes() -> Router<Arc<dyn GitCtx>> {
    Router::new()
        .route("/repos/{id}/reset", post(repo_reset))
        .route(
            "/repos/{id}/branch/fast-forward",
            post(repo_branch_fast_forward),
        )
        .route("/repos/{id}/conflict/restore", post(repo_conflict_restore))
}

#[derive(Deserialize)]
pub(super) struct ResetReq {
    sha: String,
    /// "soft" | "mixed" | "hard".
    mode: String,
    expected_head: Option<String>,
    /// A recovery stash to re-apply after the reset (Undo of a hard reset).
    restore: Option<String>,
    /// Refuse (409) when HEAD is already on a remote (G-139 "Undo last
    /// commit": moving a published commit away rewrites shared history).
    #[serde(default)]
    unpublished_only: bool,
}

/// Reset the current branch to a commit (G-163); a hard reset first saves
/// the uncommitted changes as a recovery stash.
pub(super) async fn repo_reset(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<ResetReq>,
) -> ApiResult<Json<ResetResp>> {
    let lock = repo_lock(&id);
    let g = lock.lock().await;
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    if req.unpublished_only {
        if let Some(remote) = git.head_remote_refs().await?.first() {
            return Err(otto_core::Error::Conflict(format!(
                "This commit is already on {remote}: undoing it would rewrite published history"
            ))
            .into());
        }
    }
    let (old_head, backup) = git
        .reset_to(
            req.sha.trim(),
            &req.mode,
            req.expected_head.as_deref(),
            req.restore.as_deref(),
        )
        .await?;
    drop(g);
    Ok(Json(ResetResp {
        status: git.status().await?,
        old_head,
        backup,
    }))
}

#[derive(Deserialize)]
pub(super) struct FastForwardReq {
    name: String,
}

/// Fast-forward a branch that is not checked out to its upstream (G-193).
pub(super) async fn repo_branch_fast_forward(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<FastForwardReq>,
) -> ApiResult<Json<RepoStatusResp>> {
    let lock = repo_lock(&id);
    let _g = lock.lock().await;
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    git.fast_forward_branch(req.name.trim()).await?;
    status_after_release(&id, &git, _g).await
}

#[derive(Deserialize)]
pub(super) struct RestoreConflictReq {
    path: String,
}

/// Re-open a file resolved during the current operation (G-260): `git
/// checkout -m -- <path>` rebuilds its conflict from the index's
/// resolve-undo record. It overwrites the working file; the UI confirms.
/// Only while a merge/rebase/cherry-pick/revert is underway, and only for
/// a path that operation left unmerged or resolved, matched LITERALLY: a
/// glob or folder pathspec reverted every unstaged edit it matched.
pub(super) async fn repo_conflict_restore(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<RestoreConflictReq>,
) -> ApiResult<Json<RepoStatusResp>> {
    let path = req.path.trim();
    if path.is_empty() {
        return Err(otto_core::Error::Invalid("path must not be empty".into()).into());
    }
    let lock = repo_lock(&id);
    let g = lock.lock().await;
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    if git.op_in_progress().await.is_none() {
        return Err(
            Error::Conflict("no merge, rebase or cherry-pick is in progress".into()).into(),
        );
    }
    let listed = git
        .exec_text(&GitCmd::read(&[
            "ls-files",
            "-z",
            "--unmerged",
            "--resolve-undo",
        ]))
        .await?;
    if !nul_records(&listed).any(|r| r.split_once('\t').map(|(_, p)| p) == Some(path)) {
        return Err(Error::Invalid(format!(
            "'{path}' is not a conflicted or resolved file of the operation in progress"
        ))
        .into());
    }
    git.confined_worktree_file(path, false).await?;
    git.exec_locked(&GitCmd::write(&["checkout", "-m"]).paths([path]))
        .await?;
    status_after_release(&id, &git, g).await
}
