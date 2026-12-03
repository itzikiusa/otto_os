//! Git-ignored marks for one Project-tree listing (GoLand dims ignored files): ONE
//! `git check-ignore --stdin -z` per listed directory, never one git per entry. Git itself
//! applies nested `.gitignore`s, `!` negations, `.git/info/exclude`, the global excludes
//! file and ignored parent folders, and skips tracked files. Not a repo (exit 128), a
//! timeout or a spawn failure leaves every entry unmarked: the tree never fails over it.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncWriteExt;

use crate::types::IdeFsEntry;

const CHECK_IGNORE_TIMEOUT: Duration = Duration::from_secs(2);
const BATCH_CHECK_IGNORE_TIMEOUT: Duration = Duration::from_secs(3);

/// Walk ancestors of `dir` to find the nearest git worktree root (a `.git` dir or file).
/// Returns `None` when `dir` is outside any git repository so we never spawn `git`.
fn find_git_repo_root(dir: &Path) -> Option<PathBuf> {
    for ancestor in dir.ancestors() {
        if ancestor.join(".git").exists() {
            return Some(ancestor.to_path_buf());
        }
    }
    None
}

async fn run_check_ignore(cwd: &Path, input: Vec<u8>, timeout: Duration) -> Option<Vec<u8>> {
    let mut cmd = otto_git_cmd::hardened_command();
    #[cfg(test)]
    otto_git_cmd::test_hermetic(cmd.as_std_mut());
    cmd.env("GIT_OPTIONAL_LOCKS", "0")
        .current_dir(cwd)
        .args(["check-ignore", "--stdin", "-z"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let run = async {
        let mut child = cmd.spawn().ok()?;
        let mut stdin = child.stdin.take()?;
        // Write while git reads (a pipe buffer is smaller than a big folder's names).
        let feed = async move {
            let _ = stdin.write_all(&input).await;
        };
        let (_, out) = tokio::join!(feed, child.wait_with_output());
        // 0: some ignored, 1: none, 128: not a repo / error.
        let out = out.ok()?;
        (out.status.code() == Some(0)).then_some(out.stdout)
    };
    tokio::time::timeout(timeout, run).await.ok().flatten()
}

/// Set `ignored` on the entries of `dir` (all direct children of it) that git ignores.
pub(super) async fn mark_git_ignored(dir: &Path, entries: &mut [IdeFsEntry]) {
    if entries.is_empty() || find_git_repo_root(dir).is_none() {
        return;
    }
    let mut input = Vec::new();
    for e in entries.iter() {
        input.extend_from_slice(e.name.as_bytes());
        input.push(0);
    }
    let Some(stdout) = run_check_ignore(dir, input, CHECK_IGNORE_TIMEOUT).await else {
        return;
    };
    let ignored: HashSet<&[u8]> = stdout
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .collect();
    for e in entries.iter_mut() {
        e.ignored = ignored.contains(e.name.as_bytes());
    }
}

/// Mark `ignored` across many directories in ONE batched `git -C <repo_root> check-ignore --stdin -z`
/// per distinct git repository root (skipping non-git directories completely).
pub(super) async fn mark_git_ignored_batch(dirs: &mut [(PathBuf, Vec<IdeFsEntry>)]) {
    if dirs.is_empty() {
        return;
    }
    // Group directory indices by nearest git repo root, memoizing ancestor lookups.
    let mut repo_cache: HashMap<PathBuf, Option<PathBuf>> = HashMap::new();
    let mut by_repo: HashMap<PathBuf, Vec<usize>> = HashMap::new();
    for (idx, (dir, entries)) in dirs.iter().enumerate() {
        if entries.is_empty() {
            continue;
        }
        let repo_root = if let Some(cached) = repo_cache.get(dir) {
            cached.clone()
        } else {
            let found = find_git_repo_root(dir);
            repo_cache.insert(dir.clone(), found.clone());
            found
        };
        if let Some(root) = repo_root {
            by_repo.entry(root).or_default().push(idx);
        }
    }
    if by_repo.is_empty() {
        return;
    }

    // Build one NUL-delimited stdin buffer per repo root and run them concurrently.
    struct RepoBatch {
        repo_root: PathBuf,
        input: Vec<u8>,
        /// `(dir_idx, entry_idx, rel_path_bytes)` matching the exact path sent to git.
        refs: Vec<(usize, usize, Vec<u8>)>,
    }
    let mut batches: Vec<RepoBatch> = Vec::with_capacity(by_repo.len());
    for (repo_root, dir_indices) in by_repo {
        let mut input = Vec::new();
        let mut refs = Vec::new();
        for dir_idx in dir_indices {
            let (dir, entries) = &dirs[dir_idx];
            let Ok(rel_dir) = dir.strip_prefix(&repo_root) else {
                continue;
            };
            let rel_prefix = rel_dir.to_string_lossy();
            let prefix_clean = rel_prefix.replace('\\', "/");
            for (entry_idx, entry) in entries.iter().enumerate() {
                let mut rel_bytes = Vec::with_capacity(prefix_clean.len() + 1 + entry.name.len());
                if !prefix_clean.is_empty() {
                    rel_bytes.extend_from_slice(prefix_clean.as_bytes());
                    rel_bytes.push(b'/');
                }
                rel_bytes.extend_from_slice(entry.name.as_bytes());
                input.extend_from_slice(&rel_bytes);
                input.push(0);
                refs.push((dir_idx, entry_idx, rel_bytes));
            }
        }
        if !refs.is_empty() {
            batches.push(RepoBatch {
                repo_root,
                input,
                refs,
            });
        }
    }

    let futs = batches.into_iter().map(|batch| async move {
        let stdout =
            run_check_ignore(&batch.repo_root, batch.input, BATCH_CHECK_IGNORE_TIMEOUT).await;
        (batch.refs, stdout)
    });
    for (refs, stdout_opt) in futures_util::future::join_all(futs).await {
        let Some(stdout) = stdout_opt else {
            continue;
        };
        let ignored: HashSet<&[u8]> = stdout
            .split(|b| *b == 0)
            .filter(|s| !s.is_empty())
            .collect();
        for (dir_idx, entry_idx, rel_bytes) in refs {
            if ignored.contains(rel_bytes.as_slice()) {
                dirs[dir_idx].1[entry_idx].ignored = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::IdeFsEntryKind;

    async fn git(dir: &Path, args: &[&str]) {
        let mut cmd = otto_git_cmd::hardened_command();
        otto_git_cmd::test_hermetic(cmd.as_std_mut());
        let st = cmd.current_dir(dir).args(args).status().await.unwrap();
        assert!(st.success(), "git {args:?}");
    }

    fn entry(dir: &Path, name: &str) -> IdeFsEntry {
        let path = dir.join(name);
        IdeFsEntry {
            name: name.into(),
            kind: if path.is_dir() {
                IdeFsEntryKind::Dir
            } else {
                IdeFsEntryKind::File
            },
            path: path.to_string_lossy().into_owned(),
            size: 0,
            mtime: None,
            git_status: None,
            language: None,
            ignored: false,
        }
    }

    async fn ignored_names(dir: &Path, names: &[&str]) -> Vec<String> {
        let mut entries: Vec<_> = names.iter().map(|n| entry(dir, n)).collect();
        mark_git_ignored(dir, &mut entries).await;
        entries
            .into_iter()
            .filter(|e| e.ignored)
            .map(|e| e.name)
            .collect()
    }

    #[tokio::test]
    async fn one_batch_marks_nested_negated_dir_and_spaced_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        git(root, &["init", "-q"]).await;
        std::fs::write(root.join(".gitignore"), "*.iml\nout/\n*.log\n!keep.log\n").unwrap();
        for d in ["out", "sub/build", "sub/src"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        std::fs::write(root.join("sub/.gitignore"), "build\nlocal notes.txt\n").unwrap();
        for f in [
            "app.iml",
            "my run.log",
            "keep.log",
            "main.go",
            "tracked.log",
            "out/a.class",
            "sub/build/z",
            "sub/local notes.txt",
            "sub/src/x.go",
        ] {
            std::fs::write(root.join(f), "x").unwrap();
        }
        git(root, &["add", "-f", "tracked.log"]).await;

        let top = ignored_names(
            root,
            &[
                ".git",
                ".gitignore",
                "app.iml",
                "keep.log",
                "main.go",
                "my run.log",
                "out",
                "sub",
                "tracked.log",
            ],
        )
        .await;
        // `!keep.log` re-includes it, a tracked file is never "ignored", `.git` isn't listed.
        assert_eq!(top, ["app.iml", "my run.log", "out"]);

        // The nested `.gitignore` applies in its folder (an ignored dir, a spaced name).
        let sub = root.join("sub");
        let nested = ignored_names(&sub, &[".gitignore", "build", "local notes.txt", "src"]).await;
        assert_eq!(nested, ["build", "local notes.txt"]);

        // Inside an ignored folder every entry is ignored.
        assert_eq!(
            ignored_names(&root.join("out"), &["a.class"]).await,
            ["a.class"]
        );
        // Nothing ignored here: exit 1, nothing marked.
        assert!(ignored_names(&sub.join("src"), &["x.go"]).await.is_empty());
    }

    #[tokio::test]
    async fn outside_a_repo_nothing_is_marked() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("a.iml"), "x").unwrap();
        std::fs::write(tmp.path().join(".gitignore"), "*.iml\n").unwrap();
        assert!(ignored_names(tmp.path(), &["a.iml"]).await.is_empty());
    }
}
