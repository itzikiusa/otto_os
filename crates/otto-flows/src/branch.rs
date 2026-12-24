//! A run's own branch: a normal local branch cut from the person's HEAD (or
//! a named base) and checked out in a worktree under the daemon's data
//! folder, beside the per-task worktrees. Tasks integrate into it and each
//! integration is a commit on it, so the person's checkout is never written,
//! switched or read while the run works. Bringing the work back is the
//! person's own step: [`apply`] (refuses rather than forces) or checking
//! the branch out in the Git page. Branches are never deleted.

use std::path::{Path, PathBuf};

use otto_core::{Error, Result};

use crate::token_opt::{clip, git, git_output, git_slow, stage_all};
use crate::types::FlowApplyMode;

/// Who commits when the repository names no one: Otto's own identity, as
/// the worktree base commits already use.
const OTTO_IDENTITY: [&str; 4] = ["-c", "user.name=Otto", "-c", "user.email=otto@localhost"];

/// A checkout budget for commands that touch every file.
const SLOW: u64 = 180;

fn text(out: &[u8]) -> String {
    String::from_utf8_lossy(out).trim().to_string()
}

/// `-c` identity arguments when the repository at `cwd` has no committer.
async fn identity(cwd: &Path) -> &'static [&'static str] {
    let mut named = true;
    for key in ["user.name", "user.email"] {
        named &= git(cwd, &["config", "--get", key])
            .await
            .is_ok_and(|v| !text(&v).is_empty());
    }
    if named { &[] } else { &OTTO_IDENTITY }
}

/// `git` in `cwd` with `pre` (`-c` options) before `args`.
async fn git_with(cwd: &Path, pre: &[&str], args: &[&str]) -> Result<Vec<u8>> {
    let all: Vec<&str> = pre.iter().chain(args).copied().collect();
    git_slow(cwd, &all).await
}

/// `refs/heads/<name>` exists.
async fn exists(cwd: &Path, name: &str) -> bool {
    git(
        cwd,
        &["show-ref", "--verify", "-q", &format!("refs/heads/{name}")],
    )
    .await
    .is_ok()
}

/// The default name of run `id`'s branch: `otto/flow-<last 8 of the id>`
/// (the random end of a ULID).
pub(crate) fn default_name(id: &str) -> String {
    let tail = &id[id.ceil_char_boundary(id.len().saturating_sub(8))..];
    format!("otto/flow-{}", tail.to_lowercase())
}

/// Check a caller's branch name the way Git does.
pub(crate) async fn valid_name(cwd: &Path, name: &str) -> Result<()> {
    let bad = || Error::Invalid(format!("'{}' is not a valid branch name", clip(name, 200)));
    if name.is_empty() || name.starts_with('-') || name.len() > 200 {
        return Err(bad());
    }
    git(cwd, &["check-ref-format", &format!("refs/heads/{name}")])
        .await
        .map(|_| ())
        .map_err(|_| bad())
}

/// The commit a run's branch starts from in `checkout` and the branch it
/// was on: commit-ish `base`, else HEAD (no branch when detached). A
/// repository without commits gets an empty root commit.
pub(crate) async fn resolve_base(
    checkout: &Path,
    base: Option<&str>,
) -> Result<(String, Option<String>)> {
    if let Some(base) = base {
        if base.starts_with('-') || base.contains(['\0', '\n']) {
            return Err(Error::Invalid(format!(
                "'{}' is not a commit",
                clip(base, 200)
            )));
        }
        let spec = format!("{base}^{{commit}}");
        let sha = git(
            checkout,
            &["rev-parse", "--verify", "-q", "--end-of-options", &spec],
        )
        .await
        .map_err(|_| {
            Error::Invalid(format!(
                "the base '{}' is not a commit in {}",
                clip(base, 200),
                checkout.display()
            ))
        })?;
        let branch = exists(checkout, base).await.then(|| base.to_string());
        return Ok((text(&sha), branch));
    }
    let head = git(checkout, &["rev-parse", "--verify", "-q", "HEAD^{commit}"]).await;
    let Ok(head) = head else {
        // An unborn branch: start from an empty root commit (no ref moves).
        let empty = text(&git(checkout, &["mktree"]).await?);
        let sha = git_with(
            checkout,
            &OTTO_IDENTITY,
            &["commit-tree", &empty, "-m", "Thread Flow base"],
        )
        .await?;
        return Ok((text(&sha), None));
    };
    let branch = git(checkout, &["symbolic-ref", "-q", "--short", "HEAD"])
        .await
        .ok()
        .map(|b| text(&b))
        .filter(|b| !b.is_empty());
    Ok((text(&head), branch))
}

/// Check commit `sha` of `checkout`'s repository out at `path` (under Otto's
/// own folder `own`) for a turn that only reads, on no branch.
pub(crate) async fn read_at(checkout: &Path, path: &Path, sha: &str, own: &Path) -> Result<()> {
    drop_read(checkout, path, own).await;
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| Error::Internal(format!("the flow's folder: {e}")))?;
    }
    let target = path
        .to_str()
        .ok_or_else(|| Error::Internal("worktree path is not UTF-8".into()))?;
    let add = ["worktree", "add", "-q", "--detach", "--", target, sha];
    git_slow(checkout, &add).await.map(|_| ())
}

/// Remove what [`read_at`] checked out: a copy nobody worked in.
pub(crate) async fn drop_read(checkout: &Path, path: &Path, own: &Path) {
    if inside_own(path, own).await {
        let _ = crate::token_opt::remove_worktree(checkout, path).await;
        let _ = tokio::fs::remove_dir_all(path).await;
    }
    prune_own(checkout, own).await;
}

/// Uncommitted entries (staged, unstaged, untracked) in `checkout`; read
/// without taking the index lock.
pub(crate) async fn dirty_count(checkout: &Path) -> Result<usize> {
    let out = git(
        checkout,
        &["--no-optional-locks", "status", "--porcelain", "-z"],
    )
    .await?;
    Ok(out.split(|b| *b == 0).filter(|e| !e.is_empty()).count())
}

/// Create branch `name` (or `name-2`, `name-3`… when taken) at `base` in
/// `checkout`'s repository and check it out at `path`. Returns the name.
pub(crate) async fn create(checkout: &Path, path: &Path, name: &str, base: &str) -> Result<String> {
    let fail = |e: String| {
        Error::Conflict(format!(
            "could not create the flow's own worktree at {}: {e}",
            path.display()
        ))
    };
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| fail(e.to_string()))?;
    }
    let target = path
        .to_str()
        .ok_or_else(|| fail("the path is not UTF-8".into()))?;
    let commit = format!("{base}^{{commit}}");
    let base = git(checkout, &["rev-parse", "--verify", "-q", &commit])
        .await
        .map_err(|e| fail(e.public_message()))?;
    let base = text(&base);
    for n in 1..=50 {
        let branch = match n {
            1 => name.to_string(),
            n => format!("{name}-{n}"),
        };
        if exists(checkout, &branch).await {
            continue;
        }
        // The name is claimed on its own: `worktree add -b` keeps the branch
        // when the checkout fails, which looks like a name that is taken.
        match git(checkout, &["branch", "--no-track", &branch, &base]).await {
            Ok(_) => {}
            // Another run took the name since.
            Err(_) if exists(checkout, &branch).await => continue,
            Err(error) => return Err(fail(error.public_message())),
        }
        let add = ["worktree", "add", "-q", "--", target, &branch];
        let Err(error) = git_slow(checkout, &add).await else {
            return Ok(branch);
        };
        let reference = format!("refs/heads/{branch}");
        // Cut off in the middle: the half-made folder still holds the branch.
        if checked_out(path).await.as_deref() == Some(&reference) {
            let _ = crate::token_opt::remove_worktree(checkout, path).await;
        }
        // Git deletes it only while it is where this call put it.
        let _ = git(checkout, &["update-ref", "-d", &reference, &base]).await;
        return Err(fail(error.public_message()));
    }
    Err(Error::Conflict(format!(
        "branches {name} to {name}-50 all exist already"
    )))
}

/// The branch checked out in worktree `path`, if any.
async fn checked_out(path: &Path) -> Option<String> {
    git(path, &["symbolic-ref", "-q", "HEAD"])
        .await
        .ok()
        .map(|r| text(&r))
}

/// Worktree `path` is still on `branch`. It is Otto's own, but a person can
/// open it; never commit onto whatever they switched it to.
pub(crate) async fn on_branch(path: &Path, branch: &str) -> Result<()> {
    let found = checked_out(path).await;
    if found.as_deref() == Some(&format!("refs/heads/{branch}")) {
        return Ok(());
    }
    Err(Error::Conflict(format!(
        "The flow's own worktree {} is no longer on its branch {branch} (found {}). Check {branch} out there again, then continue.",
        path.display(),
        found
            .as_deref()
            .map_or("a detached HEAD", |r| r.trim_start_matches("refs/heads/"))
    )))
}

/// Make sure worktree `path` of `branch` exists: re-attach to the one there,
/// or check the branch out again when the folder went away (removed after
/// the run settled, or by hand).
pub(crate) async fn attach(checkout: &Path, path: &Path, branch: &str, own: &Path) -> Result<()> {
    if path.join(".git").exists() {
        return on_branch(path, branch).await;
    }
    if !exists(checkout, branch).await {
        return Err(Error::Conflict(format!(
            "the flow's branch {branch} no longer exists in {}",
            checkout.display()
        )));
    }
    prune_own(checkout, own).await;
    // A folder without its `.git` is a half-made or half-removed checkout of ours.
    if path.exists() && path.starts_with(own) {
        let _ = tokio::fs::remove_dir_all(path).await;
    }
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| Error::Internal(e.to_string()))?;
    }
    let target = path
        .to_str()
        .ok_or_else(|| Error::Internal("worktree path is not UTF-8".into()))?;
    git_slow(checkout, &["worktree", "add", "-q", "--", target, branch])
        .await
        .map_err(|e| {
            Error::Conflict(format!(
                "could not check the flow's branch {branch} out again at {}: {}",
                path.display(),
                e.public_message()
            ))
        })?;
    Ok(())
}

/// Commit everything in worktree `path` but private artifacts as `message`,
/// without hooks. The new commit, or `None` when nothing changed.
pub(crate) async fn commit_all(path: &Path, message: &str) -> Result<Option<String>> {
    stage_all(path).await?;
    let staged = git_output(path, &["diff", "--cached", "--quiet", "--"], SLOW).await?;
    if staged.status.success() {
        return Ok(None);
    }
    let who = identity(path).await;
    git_with(
        path,
        who,
        &[
            "commit",
            "--no-verify",
            "-q",
            "--no-gpg-sign",
            "-m",
            message,
        ],
    )
    .await?;
    let head = git(path, &["rev-parse", "HEAD"]).await?;
    Ok(Some(text(&head)))
}

/// Settle worktree `path` of a finished run: commit what is left as a
/// "wip" commit on `branch`, then remove the folder once nothing tracked is
/// uncommitted. Never when it is not on its branch. `true` once gone.
pub(crate) async fn retire(checkout: &Path, path: &Path, branch: &str, own: &Path) -> Result<bool> {
    if !path.join(".git").exists() {
        prune_own(checkout, own).await;
        return Ok(true);
    }
    if !inside_own(path, own).await {
        tracing::warn!(
            path = %path.display(),
            "not removing a flow worktree outside Otto's own folder"
        );
        return Ok(false);
    }
    on_branch(path, branch).await?;
    commit_all(path, "Keep unfinished work").await?;
    // What is left is ignored output or private artifacts of Otto's own
    // checkout; a tracked change still here would be lost, so keep it.
    let left = git(
        path,
        &[
            "status",
            "--porcelain",
            "-z",
            "--untracked-files=no",
            "--ignore-submodules=dirty",
        ],
    )
    .await?;
    if !left.is_empty() {
        return Ok(false);
    }
    let target = path
        .to_str()
        .ok_or_else(|| Error::Internal("worktree path is not UTF-8".into()))?;
    let cwd = if checkout.is_dir() { checkout } else { path };
    git_slow(cwd, &["worktree", "remove", "--force", "--", target]).await?;
    Ok(true)
}

/// Whether `path` is a real folder inside Otto's own worktrees folder `own`:
/// not a symlink itself, and still inside `own` once every link on the way
/// is resolved. Only such a folder is ever committed in and removed.
pub(crate) async fn inside_own(path: &Path, own: &Path) -> bool {
    let Ok(meta) = tokio::fs::symlink_metadata(path).await else {
        return false;
    };
    if !meta.is_dir() {
        return false;
    }
    let (Ok(path), Ok(own)) = (
        tokio::fs::canonicalize(path).await,
        tokio::fs::canonicalize(own).await,
    ) else {
        return false;
    };
    path != own && path.starts_with(&own)
}

/// Forget registrations of Otto's own worktrees (folders under `own`) that
/// no longer exist — `git worktree prune` for those alone, never another
/// worktree of the person's.
pub(crate) async fn prune_own(checkout: &Path, own: &Path) {
    let Ok(common) = git(checkout, &["rev-parse", "--git-common-dir"]).await else {
        return;
    };
    let common = checkout.join(text(&common));
    let owns: Vec<PathBuf> = [Some(own.to_path_buf()), std::fs::canonicalize(own).ok()]
        .into_iter()
        .flatten()
        .collect();
    let Ok(mut entries) = tokio::fs::read_dir(common.join("worktrees")).await else {
        return;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let admin = entry.path();
        let Ok(gitdir) = tokio::fs::read_to_string(admin.join("gitdir")).await else {
            continue;
        };
        let dotgit = PathBuf::from(gitdir.trim());
        let ours = owns.iter().any(|own| dotgit.starts_with(own));
        if ours && !dotgit.exists() && !admin.join("locked").exists() {
            let _ = tokio::fs::remove_dir_all(&admin).await;
        }
    }
}

/// What applying `branch` to the person's `checkout` does.
pub(crate) struct Applied {
    pub(crate) checkout_branch: Option<String>,
    pub(crate) mode: FlowApplyMode,
    pub(crate) files: Vec<String>,
    pub(crate) blocked: Option<String>,
    pub(crate) applied: bool,
    pub(crate) head: String,
}

/// Bring `branch` into `checkout` — fast-forward, or a merge commit when
/// both moved and nothing conflicts — only when the checkout has no
/// uncommitted tracked changes. Refusals come back in `blocked`; nothing is
/// forced, stashed or reset. `dry_run` changes nothing.
pub(crate) async fn apply(checkout: &Path, branch: &str, dry_run: bool) -> Result<Applied> {
    let tip = git(
        checkout,
        &[
            "rev-parse",
            "--verify",
            "-q",
            &format!("refs/heads/{branch}^{{commit}}"),
        ],
    )
    .await
    .map_err(|_| Error::Conflict(format!("the flow's branch {branch} no longer exists")))?;
    let tip = text(&tip);
    let checkout_branch = git(checkout, &["symbolic-ref", "-q", "--short", "HEAD"])
        .await
        .ok()
        .map(|b| text(&b));
    let Ok(head) = git(checkout, &["rev-parse", "--verify", "-q", "HEAD^{commit}"]).await else {
        return Ok(Applied {
            checkout_branch,
            mode: FlowApplyMode::FastForward,
            files: Vec::new(),
            blocked: Some(format!(
                "your checkout has no commits yet; check out {branch} in the Git page instead"
            )),
            applied: false,
            head: String::new(),
        });
    };
    let head = text(&head);
    let files = git(
        checkout,
        &[
            "diff",
            "--name-only",
            "-z",
            "--no-renames",
            &head,
            &tip,
            "--",
        ],
    )
    .await?;
    let files: Vec<String> = String::from_utf8_lossy(&files)
        .split_terminator('\0')
        .map(str::to_string)
        .collect();
    let ancestor = |a: &str, b: &str| {
        let (a, b) = (a.to_string(), b.to_string());
        async move {
            git(checkout, &["merge-base", "--is-ancestor", &a, &b])
                .await
                .is_ok()
        }
    };
    let mut blocked = None;
    let mode = if ancestor(&tip, &head).await {
        FlowApplyMode::UpToDate
    } else if ancestor(&head, &tip).await {
        FlowApplyMode::FastForward
    } else {
        let out = git_output(
            checkout,
            &[
                "merge-tree",
                "--write-tree",
                "--name-only",
                "--no-messages",
                &head,
                &tip,
            ],
            SLOW,
        )
        .await?;
        match out.status.code() {
            Some(0) => {}
            Some(1) => {
                let listed = String::from_utf8_lossy(&out.stdout);
                let conflicts: Vec<&str> =
                    listed.lines().skip(1).filter(|l| !l.is_empty()).collect();
                blocked = Some(format!(
                    "{branch} conflicts with your checkout in {}; merge it by hand in the Git page",
                    clip(&conflicts.join(", "), 1000)
                ));
            }
            _ => {
                return Err(Error::Conflict(format!(
                    "could not check {branch} against your checkout for conflicts: {}",
                    clip(String::from_utf8_lossy(&out.stderr).trim(), 1000)
                )));
            }
        }
        FlowApplyMode::Merge
    };
    if mode != FlowApplyMode::UpToDate {
        // Checked even before a fast-forward: a merge would carry uncommitted
        // edits along or stop half-way on them.
        let dirty = git(
            checkout,
            &[
                "--no-optional-locks",
                "status",
                "--porcelain",
                "-z",
                "--untracked-files=no",
                "--ignore-submodules=dirty",
            ],
        )
        .await?;
        let merging = git(checkout, &["rev-parse", "-q", "--verify", "MERGE_HEAD"])
            .await
            .is_ok();
        if merging {
            blocked =
                Some("your checkout is in the middle of a merge; finish or abort it first".into());
        } else if !dirty.is_empty() {
            blocked = Some(
                "your checkout has uncommitted changes; commit or stash them first, then apply again"
                    .into(),
            );
        }
    }
    if dry_run || blocked.is_some() || mode == FlowApplyMode::UpToDate {
        return Ok(Applied {
            checkout_branch,
            mode,
            files,
            blocked,
            applied: false,
            head,
        });
    }
    let merged = match mode {
        FlowApplyMode::FastForward => git_slow(checkout, &["merge", "--ff-only", "-q", &tip]).await,
        _ => {
            let message = format!("Merge Otto flow branch {branch}");
            let who = identity(checkout).await;
            git_with(
                checkout,
                who,
                &[
                    "merge",
                    "--no-ff",
                    "--no-edit",
                    "--no-verify",
                    "-q",
                    "-m",
                    &message,
                    &tip,
                ],
            )
            .await
        }
    };
    if let Err(error) = merged {
        // Only ever undo the merge this call began in a checkout that was clean.
        if git(checkout, &["rev-parse", "-q", "--verify", "MERGE_HEAD"])
            .await
            .is_ok()
        {
            let _ = git(checkout, &["merge", "--abort"]).await;
        }
        return Err(Error::Conflict(format!(
            "applying {branch} to your checkout failed and nothing was changed: {}",
            error.public_message()
        )));
    }
    let head = text(&git(checkout, &["rev-parse", "HEAD"]).await?);
    Ok(Applied {
        checkout_branch,
        mode,
        files,
        blocked: None,
        applied: true,
        head,
    })
}

/// Merge a task's change (tree `base` to tree `end`) into worktree `path`
/// whose branch moved on since the task started: a three-way merge of the
/// commits, with nothing written unless it is clean. `Err(files)` lists the
/// conflicting files and leaves the worktree as it was.
pub(crate) async fn merge_task(
    path: &Path,
    base: &str,
    end: &str,
) -> Result<std::result::Result<(), Vec<String>>> {
    // Uncommitted edits in the worktree are folded into the branch first.
    commit_all(path, "Keep uncommitted changes").await?;
    let commit = |tree: String, parent: Option<String>, message: &'static str| async move {
        let mut args = vec!["commit-tree", tree.as_str(), "-m", message];
        if let Some(parent) = parent.as_deref() {
            args.extend(["-p", parent]);
        }
        git_with(path, &OTTO_IDENTITY, &args)
            .await
            .map(|c| text(&c))
    };
    let from = commit(base.to_string(), None, "Flow task base").await?;
    let task = commit(end.to_string(), Some(from.clone()), "Flow task").await?;
    let merge_base = format!("--merge-base={from}");
    let out = git_output(
        path,
        &[
            "merge-tree",
            "--write-tree",
            "--name-only",
            "--no-messages",
            &merge_base,
            "HEAD",
            &task,
        ],
        SLOW,
    )
    .await?;
    let listed = String::from_utf8_lossy(&out.stdout).into_owned();
    let mut lines = listed.lines();
    match out.status.code() {
        Some(0) => {
            let merged = lines.next().unwrap_or_default().trim().to_string();
            git_slow(path, &["read-tree", "-m", "-u", "HEAD", &merged]).await?;
            Ok(Ok(()))
        }
        Some(1) => Ok(Err(lines
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect())),
        _ => Err(Error::Conflict(format!(
            "could not merge the task into the flow's branch: {}",
            clip(String::from_utf8_lossy(&out.stderr).trim(), 1000)
        ))),
    }
}

#[cfg(test)]
mod own_folder_tests {
    use super::*;

    /// Only a real folder under Otto's own worktrees folder counts: never
    /// the folder itself, a folder elsewhere, or a link pointing out of it.
    #[tokio::test]
    async fn only_folders_inside_otto_own_worktrees_are_retired() {
        let tmp = tempfile::tempdir().unwrap();
        let own = tmp.path().join("own");
        let inside = own.join("run-1").join("repo");
        let outside = tmp.path().join("person").join("repo");
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        assert!(inside_own(&inside, &own).await);
        assert!(!inside_own(&own, &own).await, "the root itself");
        assert!(!inside_own(&outside, &own).await, "a folder elsewhere");
        assert!(
            !inside_own(
                &own.join("run-1")
                    .join("..")
                    .join("..")
                    .join("person")
                    .join("repo"),
                &own
            )
            .await,
            "a path that climbs out"
        );
        let link = own.join("run-2");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        assert!(!inside_own(&link, &own).await, "a link out of the folder");
        let through = own.join("run-3");
        std::os::unix::fs::symlink(outside.parent().unwrap(), &through).unwrap();
        assert!(
            !inside_own(&through.join("repo"), &own).await,
            "a folder reached through a link out"
        );
        assert!(!inside_own(&own.join("missing"), &own).await);
        // retire() refuses such a path without touching it.
        std::fs::write(outside.join(".git"), "gitdir: nowhere").unwrap();
        let kept = retire(&outside, &outside, "otto/flow-x", &own)
            .await
            .unwrap();
        assert!(!kept);
        assert!(outside.join(".git").exists());
    }
}
