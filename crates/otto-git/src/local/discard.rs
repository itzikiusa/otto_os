//! Resolve Changes panel selections to literal paths before mutating them.
use super::{
    argv_batches, nul_records, Error, GitCmd, LocalGit, Result, CLEAN_ARGV_BYTES,
    STATUS_IGNORE_SUBMODULES,
};
use std::collections::HashSet;

/// Message of the stash-shaped backup kept in Recovery.
const DISCARD_FILES_MSG: &str = "otto: backup before discard";

impl LocalGit {
    /// Discard all working-tree + staged changes for `paths`, reverting them to
    /// their HEAD state. New files (untracked/added) are removed entirely;
    /// everything else (modified/deleted/renamed/conflicted) is restored from
    /// HEAD. Destructive and irreversible — the UI confirms first.
    pub async fn discard(&self, paths: &[String]) -> Result<()> {
        self.discard_with(paths, false).await
    }

    /// [`Self::discard`], or with `keep_staged` only the UNSTAGED side: a
    /// tracked path's worktree goes back to its INDEX version (`restore
    /// --worktree`, staged hunks kept), an untracked file is removed, and a
    /// path with nothing unstaged is left alone. This is what "Discard" means
    /// in the Unstaged list — reverting a partially staged file to HEAD there
    /// threw away the hunks the user had deliberately staged.
    pub async fn discard_with(&self, paths: &[String], keep_staged: bool) -> Result<()> {
        self.discard_selected(paths, keep_staged, false)
            .await
            .map(|_| ())
    }

    /// Resolve the selection once under the repository lock. Recovery and
    /// clean must use the same concrete files, even for collapsed folders.
    pub(crate) async fn discard_selected(
        &self,
        paths: &[String],
        keep_staged: bool,
        backup: bool,
    ) -> Result<Option<String>> {
        if paths.is_empty() {
            return Err(Error::Invalid("no paths to discard".into()));
        }
        Self::guard_paths(paths)?;
        let want: HashSet<&str> = paths.iter().map(String::as_str).collect();
        // Scope status to `-- <paths>` for normal per-file/small-batch discards
        // (avoids an uncapped whole-tree `status_full()` walk for 1 file). Pair
        // staged renames separately since `-- <dest>` alone cannot see `<orig>`.
        let (status, renames) = if paths.len() <= 200
            && argv_batches(paths, CLEAN_ARGV_BYTES).len() == 1
        {
            let status_cmd = GitCmd::read(&[
                "status",
                "--porcelain=v2",
                "-z",
                "--untracked-files=all",
                STATUS_IGNORE_SUBMODULES,
            ])
            .paths(paths);
            let (out, renames) = tokio::join!(self.exec_text(&status_cmd), async {
                if keep_staged {
                    Ok(Vec::new())
                } else {
                    self.staged_renames().await
                }
            });
            let st = crate::parse::parse_status_capped(&out?, usize::MAX);
            let rmap: std::collections::HashMap<String, String> = renames?.into_iter().collect();
            (st, rmap)
        } else {
            (self.status_full().await?, std::collections::HashMap::new())
        };
        let folders = paths.iter().any(|p| p.ends_with('/'));
        let mut unstage = Vec::new();
        let mut restore: Vec<String> = Vec::new(); // tracked → revert to HEAD
        let mut remove: Vec<String> = Vec::new(); // new → delete
        let mut worktree: Vec<String> = Vec::new(); // keep_staged → revert to index
        for c in &status.changes {
            // Normal status can say "? dir/" where full status says
            // "? dir/file". Match only untracked files at slash boundaries.
            // A tracked edit or newly staged child is never implied by dir/.
            let selected = want.contains(c.path.as_str())
                || (folders
                    && c.kind == "untracked"
                    && c.path
                        .match_indices('/')
                        .any(|(i, _)| want.contains(&c.path[..=i])));
            if !selected {
                continue;
            }
            if c.path.ends_with('/') {
                // Even -uall collapses embedded repositories. Neither their
                // contents nor an ignored subtree belong in a recursive clean.
                return Err(Error::Conflict(format!(
                    "{} contains a nested repository",
                    c.path
                )));
            }
            Self::guard_path(&c.path)?;
            if keep_staged {
                // Conflicted paths are the resolver's business, never a
                // worktree-only discard.
                match c.kind.as_str() {
                    "untracked" => remove.push(c.path.clone()),
                    "conflicted" => {}
                    _ if c.unstaged => worktree.push(c.path.clone()),
                    _ => {}
                }
                continue;
            }
            if let Some(orig) = renames.get(&c.path) {
                restore.push(c.path.clone());
                restore.push(orig.clone());
                continue;
            }
            match c.kind.as_str() {
                "untracked" => remove.push(c.path.clone()),
                "added" => {
                    unstage.push(c.path.clone());
                    remove.push(c.path.clone());
                }
                "renamed" => {
                    // Restore BOTH sides: the new name is absent at HEAD, so
                    // restoring it alone REMOVES the file (index + worktree)
                    // while the old name stays staged-deleted — i.e. "discard"
                    // would delete the user's file. Restoring old + new undoes
                    // the rename and brings the content back at the old path.
                    restore.push(c.path.clone());
                    if let Some(orig) = &c.orig_path {
                        restore.push(orig.clone());
                    }
                }
                _ => restore.push(c.path.clone()),
            }
        }
        if restore.is_empty() && remove.is_empty() && worktree.is_empty() {
            // Nothing the caller named has a change any more (a stale list, or
            // a name status never reported). Saying "Discarded" for a no-op is
            // how a silently-failed discard used to look like success.
            return Err(Error::Conflict(
                "nothing to discard — none of these files has changes any more; refresh".into(),
            ));
        }
        let backup = if backup {
            let mut selected: Vec<_> = restore
                .iter()
                .chain(&worktree)
                .chain(&remove)
                .cloned()
                .collect();
            selected.sort_unstable();
            selected.dedup();
            self.discard_backup(&selected).await?
        } else {
            None
        };
        // Every path below is a LITERAL name ([`GitCmd::paths`]): as a
        // pathspec, `app/[id]/page.tsx` also matched `app/d/page.tsx` (whose
        // edits `restore` reverted) and `app/i/page.tsx` (which `clean` deleted).
        if !restore.is_empty() {
            self.exec_locked(
                &GitCmd::write(&["restore", "--staged", "--worktree", "--source=HEAD"])
                    .paths_stdin(&restore),
            )
            .await?;
        }
        if !worktree.is_empty() {
            self.exec_locked(&GitCmd::write(&["restore", "--worktree"]).paths_stdin(&worktree))
                .await?;
        }
        // Reset only staged additions. An untracked path may also be
        // the replacement for a staged deletion, which must stay staged.
        if !unstage.is_empty() {
            self.exec_locked(&GitCmd::write(&["reset", "-q"]).paths_stdin(&unstage))
                .await?;
        }
        if !remove.is_empty() {
            // `clean` has no `--pathspec-from-file`: bounded argv batches.
            for batch in argv_batches(&remove, CLEAN_ARGV_BYTES) {
                self.exec_locked(&GitCmd::write(&["clean", "-fdq"]).paths(batch))
                    .await?;
            }
        }
        Ok(backup)
    }

    /// G-001: snapshot `paths` — index, tracked work tree and untracked files
    /// — in Recovery without touching the work tree, so a whole-file
    /// discard is undone by `stash apply`. `None` when there is nothing it
    /// can record (unborn HEAD, an unmerged index).
    pub async fn discard_backup(&self, paths: &[String]) -> Result<Option<String>> {
        let (Ok(head), Ok(i_tree), Some(gd)) = (
            self.run(&["rev-parse", "--verify", "HEAD"]).await,
            self.run(&["write-tree"]).await,
            self.git_dir().await,
        ) else {
            return Ok(None);
        };
        let (head, i_tree) = (head.trim().to_owned(), i_tree.trim().to_owned());
        let tmp = gd.join("otto-discard-backup.index");
        let env = [(
            "GIT_INDEX_FILE".to_owned(),
            tmp.to_string_lossy().into_owned(),
        )];
        // Both enumeration and add must treat names literally. A folder
        // selection can expand past ARG_MAX even for a single request row.
        let mut lists = Vec::new();
        for pre in [
            &["ls-files", "-c", "-z"][..],
            &["ls-files", "-o", "--exclude-standard", "-z"],
        ] {
            let mut files = Vec::new();
            for batch in argv_batches(paths, CLEAN_ARGV_BYTES) {
                let out = self.exec_text(&GitCmd::read(pre).paths(batch)).await?;
                files.extend(nul_records(&out).map(str::to_owned));
            }
            lists.push(files);
        }
        // Start from HEAD and take just the selected entries from the real
        // index tree (including staged deletions). Seeding with the entire
        // index would make a later Undo replay unrelated staged changes.
        let _ = tokio::fs::remove_file(&tmp).await;
        self.exec_locked(&GitCmd::write(&["read-tree", &head]).with_index(&tmp))
            .await?;
        self.exec_locked(
            &GitCmd::write(&["reset", "-q", &i_tree])
                .paths_stdin(paths)
                .with_index(&tmp),
        )
        .await?;
        let i_tree = self
            .run_env(&["write-tree"], &env)
            .await?
            .0
            .trim()
            .to_owned();
        // Tracked: the scoped index plus work-tree bytes. Untracked: alone.
        let mut trees = Vec::new();
        for (seed, files) in [(true, &lists[0]), (false, &lists[1])] {
            if files.is_empty() {
                let _ = tokio::fs::remove_file(&tmp).await;
                trees.push(None);
                continue;
            }
            let add = if seed {
                GitCmd::write(&["add", "-u"])
            } else {
                GitCmd::write(&["add"])
            };
            let r = self
                .exec_locked(&add.paths_stdin(files).with_index(&tmp))
                .await;
            let tree = match r {
                Ok(_) => self
                    .run_env(&["write-tree"], &env)
                    .await
                    .map(|(t, _)| t.trim().to_owned()),
                Err(e) => Err(e),
            };
            let _ = tokio::fs::remove_file(&tmp).await;
            trees.push(Some(tree?));
        }
        let i = self
            .run(&["commit-tree", &i_tree, "-p", &head, "-m", "index"])
            .await?;
        let w_tree = trees[0].clone().unwrap_or_else(|| i_tree.clone());
        let mut a = vec![
            "commit-tree".to_owned(),
            w_tree,
            "-p".into(),
            head,
            "-p".into(),
            i.trim().into(),
        ];
        if let Some(u) = &trees[1] {
            let u = self.run(&["commit-tree", u, "-m", "untracked"]).await?;
            a.extend(["-p".to_owned(), u.trim().to_owned()]);
        }
        a.extend(["-m".to_owned(), DISCARD_FILES_MSG.to_owned()]);
        let w = self
            .run(&a.iter().map(String::as_str).collect::<Vec<_>>())
            .await?;
        self.keep_tips("discard", &[("changes", w.trim())]).await?;
        Ok(Some(w.trim().to_owned()))
    }
}
