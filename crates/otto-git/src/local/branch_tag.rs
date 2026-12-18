//! Branch and tag create / rename / delete, locally and on a remote
//! (split out of `local.rs`).

use super::*;

impl LocalGit {
    /// Create a branch `name`, optionally based at `start_point` (a commit/branch
    /// /tag; HEAD when None). `checkout=true` switches to it (`checkout -b`),
    /// otherwise it's created in place (`git branch`).
    pub async fn create_branch(
        &self,
        name: &str,
        start_point: Option<&str>,
        checkout: bool,
    ) -> Result<()> {
        Self::guard_ref(name)?;
        let sp = start_point.filter(|s| !s.is_empty());
        if let Some(sp) = sp {
            Self::guard_ref(sp)?;
        }
        // No explicit start point + the name exists on origin ⇒ the caller
        // means THAT branch: base it at the remote tip with tracking, not at a
        // possibly-stale HEAD with no upstream (see `checkout`).
        let remote = format!("origin/{name}");
        if sp.is_none()
            && self
                .verify_commit_ref(&format!("refs/remotes/{remote}"))
                .await
        {
            let args: &[&str] = if checkout {
                &[
                    "checkout",
                    "--no-overwrite-ignore",
                    "-b",
                    name,
                    "--track",
                    &remote,
                ]
            } else {
                &["branch", "--track", "--end-of-options", name, &remote]
            };
            self.run(args).await?;
            return Ok(());
        }
        let mut args: Vec<&str> = if checkout {
            vec![
                "checkout",
                "--no-overwrite-ignore",
                "-b",
                name,
                "--end-of-options",
            ]
        } else {
            vec!["branch", "--end-of-options", name]
        };
        if let Some(sp) = sp {
            args.push(sp);
        }
        self.run(&args).await?;
        Ok(())
    }

    /// Delete a local branch. `force=true` → `-D` (drops unmerged work), else
    /// `-d` (refuses to delete an unmerged branch).
    pub async fn delete_branch(&self, name: &str, force: bool) -> Result<()> {
        if let Ok(tip) = self.rev_parse(&format!("refs/heads/{name}")).await {
            self.keep_tips("branch-delete", &[(name, &tip)]).await?;
        }
        self.run(&[
            "branch",
            if force { "-D" } else { "-d" },
            "--end-of-options",
            name,
        ])
        .await?;
        Ok(())
    }

    /// Delete several local branches in ONE `git branch -d|-D a b c` — a bulk
    /// delete paid a process per branch. git deletes what it can and names
    /// each one on stdout (read under `LC_ALL=C`); only a branch it didn't
    /// delete is retried alone, so its own error (unmerged, not found…) comes
    /// back. Results are in `names` order.
    pub async fn delete_branches(&self, names: &[String], force: bool) -> Vec<Result<()>> {
        let mut args = vec![
            "branch",
            if force { "-D" } else { "-d" },
            "--end-of-options",
        ];
        args.extend(names.iter().map(String::as_str));
        let heads = self
            .run_read(&[
                "for-each-ref",
                "--format=%(refname:short) %(objectname)",
                "refs/heads/",
            ])
            .await
            .unwrap_or_default();
        let name_set: std::collections::HashSet<&str> = names.iter().map(String::as_str).collect();
        let tips: Vec<(&str, &str)> = heads
            .lines()
            .filter_map(|l| l.rsplit_once(' '))
            .filter(|(n, _)| name_set.contains(n))
            .collect();
        if let Err(e) = self.keep_tips("branch-delete", &tips).await {
            return names.iter().map(|_| Err(e.clone())).collect();
        }
        let c = [("LC_ALL".to_string(), "C".to_string())];
        let deleted = match self.run_raw(&args, &c).await {
            Ok((_, out, ..)) => out,
            Err(_) => String::new(),
        };
        let deleted_set: std::collections::HashSet<&str> = deleted
            .lines()
            .filter_map(|line| {
                line.trim_start()
                    .strip_prefix("Deleted branch ")
                    .and_then(|rest| rest.rsplit_once(" (").map(|(name, _)| name))
            })
            .collect();
        let mut results = Vec::with_capacity(names.len());
        for name in names {
            if deleted_set.contains(name.as_str()) {
                results.push(Ok(()));
            } else {
                results.push(self.delete_branch(name, force).await);
            }
        }
        results
    }

    /// Delete branch `name` on `origin` (`git push origin --delete <name>`).
    /// Returns the combined push output.
    ///
    /// Idempotent: a stale local remote-tracking ref (`refs/remotes/origin/
    /// <name>`) can outlive the real branch when it was deleted elsewhere
    /// without a local `fetch --prune`. The UI trusts that tracking ref and
    /// offers a remote delete, which git then rejects with "remote ref does not
    /// exist". That isn't a real failure — the desired end state (no such branch
    /// on origin) already holds — so we swallow it and fall through to prune the
    /// stale ref, which is what actually clears the phantom from the UI. Without
    /// this the request errored *before* the prune ran, so the bad menu entry
    /// persisted and every retry failed.
    pub async fn delete_remote_branch(
        &self,
        name: &str,
        token: Option<TransportCredential>,
    ) -> Result<String> {
        self.delete_remote_branch_on("origin", name, token).await
    }

    /// Delete several branches on `remote` in ONE push (`git push <remote>
    /// --delete a b c`): one connection to the remote instead of one per
    /// branch — a bulk delete of 8 branches spent ~3.7 s per push (31 s).
    /// An error means at least one ref failed: the caller retries those one
    /// by one with [`Self::delete_remote_branch_on`], which also treats an
    /// already-gone ref as done.
    pub async fn delete_remote_branches_on(
        &self,
        remote: &str,
        names: &[String],
        token: Option<TransportCredential>,
    ) -> Result<()> {
        Self::guard_ref(remote)?;
        for name in names {
            Self::guard_ref(name)?;
        }
        if !self.remotes().await?.iter().any(|r| r.name == remote) {
            return Err(Error::Invalid(format!("no remote named '{remote}'")));
        }
        // Qualify `refs/heads/<name>` so same-named remote tags never collide.
        let mut left: Vec<&str> = names.iter().map(String::as_str).collect();
        for retry in [false, true] {
            let refspecs: Vec<String> = left.iter().map(|n| format!("refs/heads/{n}")).collect();
            let mut args = vec!["push", remote, "--delete"];
            args.extend(refspecs.iter().map(String::as_str));
            let (ok, stdout, stderr, code) = self.run_remote_raw(&args, token.clone()).await?;
            if ok {
                break;
            }
            let gone: std::collections::HashSet<&str> =
                stderr.lines().filter_map(absent_delete_ref).collect();
            if retry || gone.is_empty() {
                return Err(upstream_err(&stderr, &stdout, code));
            }
            left.retain(|n| !gone.contains(n));
            if left.is_empty() {
                break;
            }
        }
        // Prune the tracking refs in one go too (best-effort: push may have).
        let tracking: Vec<String> = names.iter().map(|n| format!("{remote}/{n}")).collect();
        let mut args = vec!["branch", "-r", "-D", "--end-of-options"];
        args.extend(tracking.iter().map(String::as_str));
        let _ = self.run_raw(&args, &[]).await;
        Ok(())
    }

    /// [`Self::delete_remote_branch`] against the NAMED remote
    /// (`git push <remote> --delete <name>`). The remote-ref row for
    /// `upstream/feature-x` must delete `feature-x` on `upstream` — routing it
    /// to origin destroyed the wrong branch. `remote` must be a configured
    /// remote (an unknown name is a 400, never a guess); the caller decides
    /// whether the account token may be offered to that remote's host.
    pub async fn delete_remote_branch_on(
        &self,
        remote: &str,
        name: &str,
        token: Option<TransportCredential>,
    ) -> Result<String> {
        Self::guard_ref(remote)?;
        Self::guard_ref(name)?;
        if !self.remotes().await?.iter().any(|r| r.name == remote) {
            return Err(Error::Invalid(format!("no remote named '{remote}'")));
        }
        // Qualify `refs/heads/<name>` so same-named remote tags never collide.
        let refspec = format!("refs/heads/{name}");
        let (ok, stdout, stderr, code) = self
            .run_remote_raw(&["push", remote, "--delete", &refspec], token)
            .await?;
        let already_gone = !ok && remote_ref_absent(&stderr);
        if !ok && !already_gone {
            let err = upstream_err(&stderr, &stdout, code);
            tracing::warn!(repo = %self.repo_path.display(), remote, branch = name, "delete_remote_branch_on: {err}");
            return Err(err);
        }
        // Explicitly prune the local remote-tracking ref so deletion appears immediately.
        let _ = self
            .run(&["update-ref", "-d", &format!("refs/remotes/{remote}/{name}")])
            .await;
        if already_gone {
            return Ok(format!(
                "{remote}/{name} was already absent on {remote}; pruned the stale local tracking ref"
            ));
        }
        // Happy path: surface git's own summary (stdout + stderr, minus noise),
        // mirroring `run_remote`.
        let mut combined = strip_noise(&stdout);
        let err = strip_noise(&stderr);
        if !err.is_empty() {
            if !combined.is_empty() {
                combined.push('\n');
            }
            combined.push_str(&err);
        }
        Ok(combined)
    }

    /// Rename local branch `from` → `to` (`git branch -m`).
    pub async fn rename_branch(&self, from: &str, to: &str) -> Result<()> {
        self.run(&["branch", "-m", "--end-of-options", from, to])
            .await?;
        Ok(())
    }

    /// Create a tag at `sha`: annotated (`-a … -m <msg>`) when `message` is
    /// present, lightweight otherwise.
    pub async fn create_tag(&self, name: &str, sha: &str, message: Option<&str>) -> Result<()> {
        match message.filter(|m| !m.is_empty()) {
            Some(msg) => {
                self.run(&["tag", "-a", "-m", msg, "--end-of-options", name, sha])
                    .await?;
            }
            None => {
                self.run(&["tag", "--end-of-options", name, sha]).await?;
            }
        }
        Ok(())
    }

    /// Push a single tag to `remote` (`git push <remote> refs/tags/<name>`).
    /// Returns the combined push output.
    pub async fn push_tag(
        &self,
        name: &str,
        remote: &str,
        token: Option<TransportCredential>,
    ) -> Result<String> {
        Self::guard_ref(name)?;
        Self::guard_ref(remote)?;
        let refspec = format!("refs/tags/{name}");
        self.run_remote(&["push", remote, &refspec], token).await
    }

    /// Delete a local tag (`git tag -d <name>`).
    pub async fn delete_tag(&self, name: &str) -> Result<()> {
        if let Ok(tip) = self.rev_parse(&format!("refs/tags/{name}")).await {
            self.keep_tips("tag-delete", &[(name, &tip)]).await?;
        }
        self.run(&["tag", "-d", "--end-of-options", name]).await?;
        Ok(())
    }

    /// Delete a tag on `remote` (`git push <remote> --delete refs/tags/<name>`).
    /// Returns the combined push output.
    pub async fn delete_remote_tag(
        &self,
        name: &str,
        remote: &str,
        token: Option<TransportCredential>,
    ) -> Result<String> {
        Self::guard_ref(name)?;
        Self::guard_ref(remote)?;
        let refspec = format!("refs/tags/{name}");
        self.run_remote(&["push", remote, "--delete", &refspec], token)
            .await
    }
}

/// True when `git push origin --delete <ref>` failed only because the ref is
/// already gone on origin. Git's wording is stable: "remote ref does not
/// exist". Lets [`LocalGit::delete_remote_branch`] treat that as a no-op
/// success (the branch is absent either way) rather than a hard error.
fn remote_ref_absent(stderr: &str) -> bool {
    stderr.contains("remote ref does not exist")
}

/// The branch an `error: unable to delete '<name>': remote ref does not exist` line names.
fn absent_delete_ref(line: &str) -> Option<&str> {
    let raw = line
        .strip_prefix("error: unable to delete '")?
        .strip_suffix("': remote ref does not exist")?;
    Some(raw.strip_prefix("refs/heads/").unwrap_or(raw))
}
