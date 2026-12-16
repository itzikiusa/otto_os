//! Capped HTTP display diffs can fall back to the file list on git output
//! overflow. Internal consumers retain the original all-or-error contract.
use super::{
    note_renames, off_runtime, unborn_or_err, upstream_err, DiffOpts, DiffResp, DiffTarget, GitCmd,
    LocalGit, Result, StdoutLimit, RENAMES,
};

impl LocalGit {
    /// Before the first commit the net change is relative to the empty
    /// tree. Ask Git for its id (SHA-1 or SHA-256) without writing objects.
    pub(super) async fn empty_tree(&self) -> Result<String> {
        let oid = self
            .run_read(&["hash-object", "-t", "tree", "--stdin"])
            .await?;
        if !super::is_full_oid(oid.trim()) {
            return Err(otto_core::Error::Internal("invalid empty tree id".into()));
        }
        Ok(oid.trim().to_owned())
    }

    pub(crate) async fn diff_with_output_limit(
        &self,
        target: &DiffTarget,
        opts: &DiffOpts,
        max: usize,
    ) -> Result<DiffResp> {
        let (paths, w) = (opts.pathspecs()?, opts.ignore_whitespace);
        if opts.summary {
            return self.diff_summary(target, &paths, w).await;
        }
        let ri = std::sync::atomic::AtomicBool::new(false);
        let limit = opts.caps.map(|_| max);
        let Some(out) = self.diff_patch_bytes(target, &paths, &ri, w, limit).await? else {
            // Throw away the entire prefix. A partial hunk or a fingerprint
            // of partial bytes must never enable edits against a different file.
            let mut summary = self.diff_summary(target, &paths, w).await?;
            summary.truncated = Some(true);
            for file in &mut summary.files {
                file.hunks.clear();
                file.fingerprint.clear();
                file.hunks_omitted = Some(true);
                if !paths.is_empty() && !file.is_binary {
                    file.too_large = Some(true);
                }
            }
            return Ok(summary);
        };
        let captured_bytes = out.len();
        let caps = opts.caps;
        let need_fingerprints = matches!(
            target,
            DiffTarget::Worktree | DiffTarget::Staged | DiffTarget::Working
        );
        let mut resp = off_runtime(out.len(), move || {
            crate::parse::parse_diff_bytes_capped(&out, caps.as_ref(), need_fingerprints)
        })
        .await?;
        if matches!(target, DiffTarget::Working) {
            self.append_untracked(&paths, &mut resp, caps, captured_bytes)
                .await?;
        }
        if ri.load(std::sync::atomic::Ordering::Relaxed) {
            resp.renames_incomplete = Some(true);
        }
        Ok(resp)
    }

    /// git's raw unified diff for `target`, scoped to `paths` (empty = all).
    async fn diff_patch_bytes(
        &self,
        target: &DiffTarget,
        paths: &[&str],
        ri: &std::sync::atomic::AtomicBool,
        w: bool,
        limit: Option<usize>,
    ) -> Result<Option<Vec<u8>>> {
        let capture = |c: GitCmd, max: Option<usize>| async move {
            let cmd = match max {
                Some(n) => c.truncate_stdout(n),
                None => c,
            };
            let (out, cut) = otto_telemetry::context::measure_result(
                "git.execute",
                self.capture_git(&cmd, None, StdoutLimit::of(&cmd)),
            )
            .await?;
            if cut {
                return Ok::<_, otto_core::Error>(None);
            }
            note_renames(&String::from_utf8_lossy(&out.stderr), ri);
            Ok(Some(out))
        };
        let read = |cmd: GitCmd, max: Option<usize>| async move {
            let Some(out) = capture(cmd, max).await? else {
                return Ok(None);
            };
            if !out.status.success() {
                return Err(upstream_err(
                    &String::from_utf8_lossy(&out.stderr),
                    &String::from_utf8_lossy(&out.stdout),
                    out.status.code(),
                ));
            }
            Ok(Some(out.stdout))
        };
        let run = |cmd| read(cmd, limit);
        // Every call is a [`GitCmd::diff`] — fixed output format, raw UTF-8
        // names (`core.quotePath=false`: the default octal-escaping broke
        // feeding `ls-files` names back into `--no-index`) — scoped with a
        // LITERAL `-- <path>` when one is given (`app/[id]/x.tsx` must not
        // glob-match `app/d/x.tsx` into the same response). Bytes throughout:
        // `parse_diff_bytes` fingerprints exactly what git printed.
        let diff = |sub: &str, extra: &[&str]| -> GitCmd {
            GitCmd::diff(sub)
                .args(w.then_some("-w"))
                .args(extra.iter().copied())
                .maybe_paths(paths)
        };
        let [m, l] = RENAMES;
        let out = match target {
            DiffTarget::Worktree => run(diff("diff", &["-U3", m, l])).await?,
            DiffTarget::Working => {
                // Staged + unstaged tracked changes vs HEAD (a staged-new file
                // shows as fully added). Use the empty tree only when
                // HEAD is unborn; any other failure is an error, not "no changes".
                let Some(head) = capture(diff("diff", &["-U3", m, l, "HEAD"]), limit).await? else {
                    return Ok(None);
                };
                if head.status.success() {
                    Some(head.stdout)
                } else {
                    unborn_or_err(
                        &String::from_utf8_lossy(&head.stderr),
                        &head.stdout,
                        head.status.code(),
                    )?;
                    let empty = self.empty_tree().await?;
                    run(diff("diff", &["-U3", m, l, &empty])).await?
                }
            }
            DiffTarget::Staged => run(diff("diff", &["-U3", m, l, "--cached"])).await?,
            DiffTarget::Commit(sha) => {
                // `-m --first-parent`: a merge commit's default `git show`
                // output is a combined (--cc) diff — files identical to any
                // parent are omitted (a normal integration merge shows "no
                // changes") and its `@@@` hunks don't parse. Diffing against
                // the first parent yields the reviewable "what this merge
                // brought in" diff; non-merge commits are unaffected.
                run(diff(
                    "show",
                    &[
                        "-m",
                        "--first-parent",
                        "-U3",
                        m,
                        l,
                        "--format=",
                        "--end-of-options",
                        sha,
                    ],
                ))
                .await?
            }
            DiffTarget::Range(..) | DiffTarget::MergeBase(..) => {
                let range = target.range_arg().unwrap_or_default();
                run(diff("diff", &["-U3", m, l, "--end-of-options", &range])).await?
            }
        };
        Ok(out)
    }
}
