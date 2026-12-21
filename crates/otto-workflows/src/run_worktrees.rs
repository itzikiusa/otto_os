//! A run's isolated worktrees under `<data_dir>/workflow-runs/<run_id>/`, with
//! no daemon dependency: create one per repo entry, list them, reap them
//! (sweeping leftovers into a commit first) and list the run directories the
//! startup sweep visits. Which repos, the reopen check and the run-status
//! lookup stay in otto-server (`workflow_engine.rs`).

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

use crate::run_refs::{release_pr_heads, resolve_wf_base};

/// Serializes provisioning and cleanup for one run.
pub static WORKTREE_LOCKS: otto_core::keyed_lock::KeyedLocks<String> =
    otto_core::keyed_lock::KeyedLocks::new();

const REAP_RETRY_DELAY: Duration = Duration::from_secs(60 * 60);
static REAP_RETRIES: LazyLock<Mutex<HashMap<PathBuf, Instant>>> = LazyLock::new(Default::default);

fn defer_cleanup(path: PathBuf) {
    let now = Instant::now();
    let mut retries = REAP_RETRIES.lock().unwrap_or_else(|err| err.into_inner());
    retries.retain(|_, retry_at| *retry_at > now);
    if retries.len() < 1024 {
        retries.insert(path, now + REAP_RETRY_DELAY);
    }
}

/// An explicitly selected linked worktree belongs to the user. Only
/// verify it. Otto may switch revisions only in a worktree it provisions.
pub async fn provision_entry(
    data_dir: &Path,
    run_id: &str,
    repo: &otto_core::domain::Repo,
    synced: Option<&otto_git::branch_sync::SyncReport>,
    snapshot: Option<&crate::checkout::Row>,
    bases: &mut HashMap<PathBuf, String>,
    entry: &mut crate::context::RepoEntry,
) -> Result<Option<String>, String> {
    let Some(worktree) = entry.worktree.as_deref() else {
        return if snapshot.is_some() {
            Err(format!("Missing checkout for {}", repo.name))
        } else {
            Ok(None)
        };
    };
    let root = tokio::fs::canonicalize(&repo.path)
        .await
        .unwrap_or_else(|_| PathBuf::from(&repo.path));
    let wt_canon = tokio::fs::canonicalize(worktree)
        .await
        .unwrap_or_else(|_| PathBuf::from(worktree));
    let provisioned = if wt_canon != root {
        if let Some(row) = snapshot {
            let head = otto_git::LocalGit::new(worktree).rev_parse("HEAD").await;
            if !head.is_ok_and(|head| head == row.head) {
                return Err(format!("{} no longer matches the PR checkout", repo.name));
            }
        }
        None
    } else {
        let base = entry.base.as_deref().unwrap_or_default().trim();
        if base.is_empty() {
            return Err(format!("no base branch for {}: name one", repo.name));
        }
        if bases
            .insert(root, base.to_owned())
            .is_some_and(|prior| prior != base)
        {
            return Err(format!("{} has more than one base in this run", repo.name));
        }
        let wt = provision(
            data_dir,
            run_id,
            &repo.path,
            (&repo.id, &repo.name),
            base,
            synced.and_then(|r| r.resolved(base)),
            snapshot.map(|r| r.head.as_str()),
        )
        .await?;
        entry.worktree = Some(wt.clone());
        Some(wt)
    };
    if let Some(row) = snapshot {
        crate::review_retry::apply(entry, row);
    }
    Ok(provisioned)
}

/// Create the run's linked worktree of `repo_path` on a fresh
/// `otto-wf/<run_id>` branch at `base` (the run-start sync's `synced` ref
/// first, else [`resolve_wf_base`]). Returns the worktree path, or the message
/// that fails the run: an entry whose base cannot be resolved or whose
/// worktree cannot be created would otherwise run in the user's own checkout.
///
/// SAFETY (load-bearing): this only ever CREATES a new linked worktree + a
/// fresh branch under the data dir. It never checks out, resets, or switches
/// branches in the user's own repo, and never deletes.
pub async fn provision(
    data_dir: &Path,
    run_id: &str,
    repo_path: &str,
    (repo_id, repo_name): (&str, &str),
    base: &str,
    synced: Option<&str>,
    review_head: Option<&str>,
) -> Result<String, String> {
    let git = otto_git::LocalGit::new(repo_path);
    let synced = match synced {
        Some(r) => git.rev_parse(r).await.ok(),
        None => None,
    };
    let resolved = match synced {
        Some(c) => Some(c),
        None => resolve_wf_base(&git, base).await,
    };
    let Some(base_commit) = resolved else {
        tracing::warn!(
            "wf worktree: base '{base}' not found in {repo_path} (locally or as origin/{base}) — refusing to run in the user's checkout"
        );
        return Err(format!(
            "base branch '{base}' was not found in {repo_name} (neither locally nor as origin/{base}) — fetch it or fix the run's base"
        ));
    };
    let parent = data_dir.join("workflow-runs").join(run_id);
    let legacy = parent.join(crate::context::slug(repo_name));
    let key = otto_core::text::content_sha256(repo_id);
    let unique = parent.join(format!(
        "{}-{}",
        crate::context::slug(repo_name),
        &key[..16]
    ));
    let wt_path = if git.worktree_exists(&legacy.to_string_lossy()).await {
        legacy
    } else if tokio::fs::symlink_metadata(&legacy).await.is_ok()
        || git.worktree_exists(&unique.to_string_lossy()).await
    {
        unique
    } else {
        legacy
    };
    let wt_str = wt_path.to_string_lossy().to_string();
    let branch = format!("otto-wf/{run_id}");
    // A reaped branch that was pushed lives on at origin: a retried step
    // resumes from it, not from the bare base (G-436).
    let pushed = format!("refs/remotes/origin/{branch}");
    let base_commit = match git.rev_parse(&pushed).await {
        Ok(c) if !git.branch_exists(&branch).await => c,
        _ => base_commit,
    };
    match git
        .worktree_add_if_absent(&wt_str, &branch, &base_commit)
        .await
    {
        Ok(_) => {
            let linked = otto_git::LocalGit::new(&wt_path);
            let actual = linked.run(&["symbolic-ref", "--short", "HEAD"]).await;
            let on_branch = actual.is_ok_and(|name| name.trim() == branch);
            if let Some(head) = review_head {
                // Only this provisioned worktree can be switched. A retained
                // detached checkout must already match. Never force a switch.
                let fail = || {
                    format!("Cannot restore the PR checkout for {repo_name}. Re-run from Checkout.")
                };
                if !matches!(head.len(), 40 | 64)
                    || !head.bytes().all(|b| b.is_ascii_hexdigit())
                    || !linked
                        .run(&["status", "--porcelain", "--ignore-submodules=dirty"])
                        .await
                        .is_ok_and(|s| s.trim().is_empty())
                {
                    return Err(fail());
                }
                if on_branch {
                    linked
                        .run(&["checkout", "--detach", "--no-overwrite-ignore", head, "--"])
                        .await
                        .map_err(|_| fail())?;
                } else if linked.run(&["symbolic-ref", "-q", "HEAD"]).await.is_ok() {
                    return Err(fail());
                }
                if !linked.rev_parse("HEAD").await.is_ok_and(|s| s == head) {
                    return Err(fail());
                }
            } else if !on_branch {
                return Err(format!(
                    "Isolated worktree of {repo_name} is on an unexpected branch"
                ));
            }
            REAP_RETRIES
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .remove(&wt_path);
            tracing::info!("wf worktree: {repo_name} @ {base} → {wt_str}");
            Ok(wt_str)
        }
        Err(err) => {
            tracing::warn!(
                "wf worktree provision failed for {repo_name} @ {base}: {err} — refusing to run in the user's checkout"
            );
            Err(format!(
                "could not create an isolated worktree of {repo_name} @ {base}: {err}"
            ))
        }
    }
}

/// The sub-directories of `dir` (a run's worktrees, or the run directories
/// under `workflow-runs/`); `None` when `dir` cannot be read.
pub async fn list_dirs(dir: &Path) -> Option<Vec<PathBuf>> {
    let dir = dir.to_path_buf();
    // Listing (and the per-entry `is_dir` stats) is sync fs work: blocking pool.
    #[allow(clippy::disallowed_methods)] // runs inside spawn_blocking
    tokio::task::spawn_blocking(move || {
        std::fs::read_dir(&dir).ok().map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect::<Vec<_>>()
        })
    })
    .await
    .ok()
    .flatten()
}

/// Reap the run's `worktrees` (listed from `dir`) and, when safe, the matching
/// `otto-wf/<run_id>` branch in each owning repo; then `dir` itself.
///
/// Branch policy — never discard commits: the branch is deleted only when its
/// commits are reachable elsewhere (merged into HEAD) or pushed to origin;
/// otherwise the branch stays (cheap) and only the worktree directory goes
/// (`worktree_add_if_absent` re-attaches a surviving branch on a later run).
///
/// Work policy — never discard UNCOMMITTED work either: leftovers in a dirty
/// worktree are swept into a commit on the run branch BEFORE removal (2026-07-14:
/// a failed run's reap destroyed an implement step's uncommitted test suite).
/// If that sweep fails, the worktree directory is kept rather than destroyed.
pub async fn reap(data_dir: &Path, run_id: &str, dir: &Path, worktrees: Vec<PathBuf>) {
    release_pr_heads(data_dir, run_id).await;
    let branch = format!("otto-wf/{run_id}");
    for wt in worktrees {
        if REAP_RETRIES
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .get(&wt)
            .is_some_and(|retry_at| *retry_at > Instant::now())
        {
            continue;
        }
        let wt_str = wt.to_string_lossy().to_string();
        // Owning repo root: the worktree's git-common-dir is `<root>/.git`.
        let wt_git = otto_git::LocalGit::new(&wt_str);
        // Not (or no longer) a readable git worktree: its content can't be
        // swept into a commit, so the directory cleanup below must not
        // bulldoze it either.
        let Ok(common) = wt_git
            .run(&["rev-parse", "--path-format=absolute", "--git-common-dir"])
            .await
        else {
            tracing::warn!("wf reap: {wt_str} is not a readable git worktree — keeping it");
            defer_cleanup(wt);
            continue;
        };
        let Some(root) = Path::new(common.trim()).parent() else {
            continue;
        };
        match wt_git
            .commit_all_if_dirty(&format!(
                "chore: preserve workflow leftovers (run {run_id})"
            ))
            .await
        {
            Ok(Some(sha)) => tracing::info!(
                "wf reap: committed leftover changes in {wt_str} onto {branch} ({})",
                &sha[..sha.floor_char_boundary(9)]
            ),
            Ok(None) => {}
            Err(e) => {
                tracing::warn!(
                    "wf reap: could not commit leftovers in {wt_str}: {e} — keeping the worktree"
                );
                defer_cleanup(wt);
                continue;
            }
        }
        let repo_git = otto_git::LocalGit::new(root);
        if let Err(e) = repo_git.worktree_remove_checked(&wt_str, false).await {
            tracing::warn!("wf reap: could not safely remove {wt_str}: {e}");
            defer_cleanup(wt);
            continue;
        }
        // Safe-delete the run branch: merged into HEAD OR pushed to origin.
        let local = format!("refs/heads/{branch}");
        let remote = format!("refs/remotes/origin/{branch}");
        let merged = repo_git
            .run(&["merge-base", "--is-ancestor", &local, "HEAD"])
            .await
            .is_ok();
        let pushed = repo_git
            .run(&["merge-base", "--is-ancestor", &local, &remote])
            .await
            .is_ok();
        if merged || pushed {
            let _ = repo_git.run(&["branch", "-D", "--", &branch]).await;
        } else {
            tracing::debug!(
                "wf reap: keeping branch {branch} in {} (unmerged, unpushed commits)",
                root.display()
            );
        }
    }
    // Retained worktrees and unexpected files keep the parent nonempty.
    let _ = tokio::fs::remove_dir(dir).await;
}

#[cfg(test)]
mod tests {
    #[allow(clippy::disallowed_methods)] // test fixture: short sync git calls
    fn git(dir: &Path, args: &[&str]) -> String {
        let out = otto_git::hardened_std_command()
            .current_dir(dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }
    use super::*;

    #[tokio::test]
    async fn review_retry_restores_only_the_isolated_worktree() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let data = tmp.path().join("data");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "develop"]);
        git(&repo, &["config", "user.email", "t@example.invalid"]);
        git(&repo, &["config", "user.name", "T"]);
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "base"]);
        git(&repo, &["checkout", "-q", "-b", "feature"]);
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "feature"]);
        let head = git(&repo, &["rev-parse", "HEAD"]);
        git(&repo, &["checkout", "-q", "develop"]);
        let retry = || {
            provision(
                &data,
                "r",
                repo.to_str().unwrap(),
                ("id", "app"),
                "develop",
                None,
                Some(&head),
            )
        };
        let path = retry().await.unwrap();
        let wt = Path::new(&path);
        assert_eq!(git(wt, &["rev-parse", "HEAD"]), head);
        assert_eq!(git(&repo, &["branch", "--show-current"]), "develop");
        assert_eq!(retry().await.unwrap(), path);
        std::fs::write(wt.join("pending"), "keep").unwrap();
        assert!(retry().await.is_err());
        assert_eq!(std::fs::read_to_string(wt.join("pending")).unwrap(), "keep");
    }

    /// G-436: provision, commit, push, reap (the pushed branch is deleted
    /// locally), provision again → the worktree resumes at the pushed commit.
    #[tokio::test]
    async fn a_retry_after_a_pushed_reap_resumes_from_origin() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, origin, data) = (
            tmp.path().join("repo"),
            tmp.path().join("origin.git"),
            tmp.path().join("data"),
        );
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.email", "t@example.invalid"]);
        git(&repo, &["config", "user.name", "T"]);
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "base"]);
        git(
            tmp.path(),
            &["init", "-q", "--bare", origin.to_str().unwrap()],
        );
        git(
            &repo,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        let path = repo.to_string_lossy().to_string();
        let wt = provision(&data, "r1", &path, ("id1", "app"), "main", None, None)
            .await
            .unwrap();
        let wt_dir = Path::new(&wt);
        std::fs::write(wt_dir.join("work.txt"), "work").unwrap();
        git(wt_dir, &["add", "work.txt"]);
        git(wt_dir, &["commit", "-q", "-m", "work"]);
        let pushed = git(wt_dir, &["rev-parse", "HEAD"]);
        git(wt_dir, &["push", "-q", "origin", "otto-wf/r1"]);
        let run_dir = data.join("workflow-runs").join("r1");
        reap(&data, "r1", &run_dir, vec![wt_dir.to_path_buf()]).await;
        assert!(
            !otto_git::LocalGit::new(&path)
                .branch_exists("otto-wf/r1")
                .await
        );
        let again = provision(&data, "r1", &path, ("id1", "app"), "main", None, None)
            .await
            .unwrap();
        assert_eq!(git(Path::new(&again), &["rev-parse", "HEAD"]), pushed);
    }
}
