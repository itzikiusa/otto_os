//! Bridge the runtime's delegation policy to the daemon's local Git engine.
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use otto_agent_protocol::{
    DelegatedWorktreeProvisionResult as Provision, DelegatedWorktreeProvisioner,
    DelegatedWorktreeRecord as Record, DelegatedWorktreeRequest as Request,
    WorktreeProvisionFallbackCode as Code,
};
use otto_git::{
    cleanup_delegated_worktree, try_provision_delegated_worktree, DelegatedWorktreeMeta,
    DelegatedWorktreeOutcome, DelegatedWorktreeSpec, LocalGit, WorktreeFallbackCode,
};
use tokio::fs;

pub(super) struct GitWorktrees {
    data_dir: PathBuf,
}

impl GitWorktrees {
    pub(super) fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }

    async fn root(&self) -> io::Result<PathBuf> {
        let root = fs::canonicalize(&self.data_dir)
            .await?
            .join("subagent-worktrees");
        match fs::create_dir(&root).await {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        if !fs::symlink_metadata(&root).await?.is_dir() {
            return Err(io::Error::other(
                "the delegated worktree root must be a real directory",
            ));
        }
        Ok(root)
    }
}

#[async_trait::async_trait]
impl DelegatedWorktreeProvisioner for GitWorktrees {
    async fn provision(&self, req: &Request) -> Provision {
        let fallback = |reason| Provision::Fallback {
            fallback_cwd: req.repo_path.clone(),
            code: Code::PathConflict,
            reason,
        };
        let root = match self.root().await {
            Ok(root) => root,
            Err(e) => return fallback(format!("Cannot use the delegated worktree directory: {e}")),
        };
        let spec = DelegatedWorktreeSpec {
            repo_path: PathBuf::from(&req.repo_path),
            session_id: req.session_id.clone(),
            base_ref: req.base_ref.clone(),
            // Only the daemon chooses this directory, even for a request
            // carrying an explicit root.
            worktrees_root: Some(root.clone()),
            branch_override: req.branch_override.clone(),
            allow_detached_head: req.allow_detached_head,
        };
        match try_provision_delegated_worktree(&spec).await {
            DelegatedWorktreeOutcome::Provisioned(wt) => {
                // A subdirectory of the parent may be a symlink in the
                // checked-out revision. Never start the child outside its tree.
                let path = Path::new(&wt.meta.worktree_path);
                if path.parent() != Some(root.as_path())
                    || !fs::canonicalize(&wt.child_cwd)
                        .await
                        .is_ok_and(|cwd| cwd.starts_with(path))
                {
                    return fallback("Cannot verify the delegated worktree directory.".into());
                }
                Provision::Provisioned(Box::new(Record {
                    worktree_path: wt.meta.worktree_path,
                    branch: wt.meta.branch,
                    base_sha: wt.meta.base_sha,
                    base_branch: wt.meta.base_branch,
                    parent_repo: wt.meta.parent_repo,
                    relative_cwd: wt.meta.relative_cwd,
                    child_cwd: wt.child_cwd,
                    created_at: wt.meta.created_at,
                    prepared_copied: wt.prepared.copied,
                    prepared_cloned: wt.prepared.cloned,
                    prepared_linked: wt.prepared.linked,
                    prepared_skipped: wt.prepared.skipped,
                }))
            }
            DelegatedWorktreeOutcome::Fallback {
                fallback_cwd,
                code,
                reason,
            } => Provision::Fallback {
                fallback_cwd,
                code: match code {
                    WorktreeFallbackCode::NotAGitRepo => Code::NotAGitRepo,
                    WorktreeFallbackCode::UnbornHead => Code::UnbornHead,
                    WorktreeFallbackCode::DetachedHead => Code::DetachedHead,
                    WorktreeFallbackCode::BranchConflict => Code::BranchConflict,
                    WorktreeFallbackCode::PathConflict => Code::PathConflict,
                    WorktreeFallbackCode::InvalidBranch => Code::InvalidBranch,
                    WorktreeFallbackCode::GitError => Code::GitError,
                },
                reason,
            },
        }
    }

    async fn rollback(&self, record: &Record) {
        // The opening prompt may already have written or committed work.
        // Only reap a verifiably unchanged linked checkout. Keep its branch.
        let Ok(root) = self.root().await else { return };
        let path = Path::new(&record.worktree_path);
        if path.parent() != Some(root.as_path())
            || !fs::canonicalize(path)
                .await
                .is_ok_and(|actual| actual == path)
        {
            return;
        }
        let parent = LocalGit::new(&record.parent_repo);
        let Ok(rows) = parent.worktree_list_light().await else {
            return;
        };
        if !rows.iter().any(|row| {
            !row.is_main
                && !row.locked
                && !row.prunable
                && row.path == record.worktree_path
                && row.head == record.base_sha
                && row.branch.as_ref() == Some(&record.branch)
        }) {
            return;
        }
        // Git's normal status omits ignored files, including local secrets
        // and output that could have been written since the checkout.
        if !LocalGit::new(path)
            .run(&[
                "status",
                "--porcelain=v1",
                "--ignored",
                "--untracked-files=normal",
                "--ignore-submodules=none",
            ])
            .await
            .is_ok_and(|status| status.is_empty())
        {
            return;
        }
        let meta = DelegatedWorktreeMeta {
            worktree_path: record.worktree_path.clone(),
            branch: record.branch.clone(),
            base_sha: record.base_sha.clone(),
            base_branch: record.base_branch.clone(),
            parent_repo: record.parent_repo.clone(),
            relative_cwd: record.relative_cwd.clone(),
            created_at: record.created_at.clone(),
        };
        if let Err(error) = cleanup_delegated_worktree(&meta, false, false).await {
            tracing::warn!(%error, branch = %record.branch, "kept delegated worktree after failed launch");
        }
    }
}

#[cfg(test)]
mod tests;
