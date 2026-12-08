//! Engine-safety guards split out of `local.rs` (LOC ratchet): the
//! per-work-tree write lock, stall/hook budgets, the ignored-file merge
//! check, the killed-write lock cleanup and the conflict-resolve checks.

use std::path::PathBuf;

use otto_core::api::RepoStatusResp;
use otto_core::{Error, Result};

use super::{env_secs, nul_records, GitCmd, LocalGit};

/// One index-writing git per work tree at a time, held by the (detached)
/// spawn itself: a dropped request used to release the route's repo lock
/// while its git was still writing, and the next click died on
/// `index.lock` (G-026).
pub(super) static WRITE_LOCKS: otto_core::keyed_lock::KeyedLocks<PathBuf> =
    otto_core::keyed_lock::KeyedLocks::new();

/// An HTTP(S) transfer under 1 KB/s for this long is stalled and git ends it
/// (`OTTO_GIT_STALL_SECS`, default 30) — the bound for a remote that accepts
/// and never answers.
pub(crate) fn stall_secs() -> u64 {
    static V: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *V.get_or_init(|| env_secs("OTTO_GIT_STALL_SECS", 30))
}

/// A local write that runs the repo's hooks (commit / merge / rebase /
/// cherry-pick / revert / am / checkout — [`HOOK_VERBS`]): a pre-commit that
/// lints and tests legitimately passes 30 s, and the kill left a half-done
/// operation (G-030). `OTTO_GIT_HOOK_TIMEOUT_SECS` overrides the 10 min.
pub(super) fn hook_budget_secs() -> u64 {
    static V: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *V.get_or_init(|| env_secs("OTTO_GIT_HOOK_TIMEOUT_SECS", 600))
}

impl LocalGit {
    /// The status a write that SUCCEEDED answers with. A failed read (a cold
    /// walk past its budget right after a checkout) must not turn the write
    /// into "Couldn't …" — the retry would then fail for another reason (G-035).
    pub(crate) async fn status_after_write(&self) -> RepoStatusResp {
        self.status().await.unwrap_or_else(|e| RepoStatusResp {
            status_error: Some(e.to_string()),
            ..RepoStatusResp::default()
        })
    }

    /// Pin this handle to `repo_path` as the work-tree root (the git routes'
    /// registered repos): a folder that stopped being a repository then fails
    /// instead of status / discard / commit acting on the parent repository.
    pub fn at_root(mut self) -> Self {
        self.at_root = true;
        self
    }

    /// G-013: a real merge silently replaces an IGNORED file that `source`
    /// adds (`--no-overwrite-ignore` only guards fast-forwards). Refuse when
    /// one is on disk, naming it.
    pub(super) async fn refuse_ignored_in_the_way(&self, source: &str) -> Result<()> {
        let added = self
            .exec_text(&GitCmd::read(&[
                "diff",
                "--name-only",
                "-z",
                "--no-renames",
                "--diff-filter=A",
                &format!("HEAD...{source}"),
            ]))
            .await?;
        let stdin: Vec<u8> = nul_records(&added)
            .filter(|p| self.repo_path.join(p).exists())
            .flat_map(|p| p.bytes().chain([0]))
            .collect();
        if stdin.is_empty() {
            return Ok(());
        }
        let (_, out, ..) = self
            .exec(
                &GitCmd::read(&["check-ignore", "-z", "--stdin"]),
                Some(&stdin),
            )
            .await?;
        let out = String::from_utf8_lossy(&out);
        let ignored: Vec<&str> = nul_records(&out).collect();
        if ignored.is_empty() {
            return Ok(());
        }
        Err(Error::Conflict(format!(
            "the merge would overwrite ignored files: {} — move them aside first",
            ignored.join(", ")
        )))
    }

    /// G-028: git removes `index.lock` on SIGTERM, but not after the SIGKILL a
    /// stubborn hook earns. A lock created since our killed spawn started was
    /// ours (no other git takes it while ours holds it): remove it, instead of
    /// asking the person to find a terminal.
    pub(super) async fn remove_own_index_lock(&self, started: std::time::SystemTime) {
        let Some(lock) = self.git_dir().await.map(|d| d.join("index.lock")) else {
            return;
        };
        let ours = tokio::fs::metadata(&lock)
            .await
            .and_then(|m| m.modified())
            .is_ok_and(|t| t >= started);
        if ours && tokio::fs::remove_file(&lock).await.is_ok() {
            tracing::warn!(repo = %self.repo_path.display(), "removed the index.lock a killed git left");
        }
    }

    /// G-262: refuse a file rewritten since the conflict view loaded, and a
    /// "keep" of a file that still holds conflict markers (unless allowed).
    pub(super) async fn refuse_stale_or_marked(
        &self,
        path: &str,
        side: &str,
        expected_fingerprint: Option<&str>,
        allow_markers: bool,
    ) -> Result<()> {
        let check_markers = side == "keep" && !allow_markers;
        let expected = expected_fingerprint.filter(|s| !s.is_empty());
        if check_markers || expected.is_some() {
            let abs = self.confined_worktree_file(path, false).await?;
            let (present, bytes) = match tokio::fs::read(&abs).await {
                Ok(b) => (true, b),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (false, Vec::new()),
                Err(e) => return Err(Error::Internal(format!("read {path}: {e}"))),
            };
            if expected.is_some_and(|e| e != Self::hash_worktree_bytes(present, &bytes)) {
                return Err(Error::Conflict(format!(
                    "{path} changed on disk since this conflict view opened — reload before resolving"
                )));
            }
            let marker = String::from_utf8_lossy(&bytes)
                .lines()
                .position(|l| l.starts_with("<<<<<<<") || l.starts_with(">>>>>>>"));
            if let Some(n) = marker.filter(|_| check_markers) {
                return Err(Error::Conflict(format!(
                    "{path} still holds conflict markers (line {}) — fix them, or mark it resolved anyway",
                    n + 1
                )));
            }
        }
        Ok(())
    }
}
