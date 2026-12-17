//! Working-tree status (`git status --porcelain=v2`) with in-flight coalescing
//! and opt-in large-index acceleration. Split out of `local.rs` (LOC ratchet).

use std::sync::{Arc, OnceLock};
use tokio::process::Command;

use otto_core::api::RepoStatusResp;
use otto_core::Result;

use super::{off_runtime, GitCmd, LocalGit, STATUS_IGNORE_SUBMODULES};
use crate::diff_cache::SingleFlight;

fn status_flights() -> &'static SingleFlight<Arc<RepoStatusResp>> {
    static F: OnceLock<SingleFlight<Arc<RepoStatusResp>>> = OnceLock::new();
    F.get_or_init(SingleFlight::new)
}

impl LocalGit {
    /// Status for a RESPONSE: untracked rows capped at
    /// [`crate::parse::UNTRACKED_ROW_CAP`] (with `untracked_total` /
    /// `untracked_truncated` set past it). Internal callers that act on
    /// untracked paths use [`Self::status_full`].
    pub async fn status(&self) -> Result<RepoStatusResp> {
        self.status_with_cap(crate::parse::UNTRACKED_ROW_CAP).await
    }

    /// Every untracked row, uncapped — for callers that classify specific
    /// paths (discard must still find the 6,000th untracked file).
    pub async fn status_full(&self) -> Result<RepoStatusResp> {
        self.status_with_cap(usize::MAX).await
    }

    async fn status_with_cap(&self, cap: usize) -> Result<RepoStatusResp> {
        let key = format!(
            "{}\0{}\0{cap}\0{}\0{}",
            self.git_bin.display(),
            self.path().display(),
            self.at_root,
            super::WRITE_EPOCH.load(std::sync::atomic::Ordering::SeqCst)
        );
        let git = self.clone();
        let shared = status_flights()
            .run(&key, move || async move {
                git.status_with_cap_inner(cap).await.map(Arc::new)
            })
            .await?;
        Ok(Arc::unwrap_or_clone(shared))
    }

    async fn status_with_cap_inner(&self, cap: usize) -> Result<RepoStatusResp> {
        // `--untracked-files=all` lists every untracked FILE individually instead
        // of collapsing an entirely-new directory (e.g. `.claude/skills/` with
        // 80+ files) into a single entry — so the Changes view can show/stage
        // them per-file. Gitignored paths are still excluded.
        //
        // `-z`: without it git C-quotes any name with a non-ASCII byte, `"` or
        // `\` (`"caf\303\251.txt"`), and that quoted form is what came back
        // to stage/discard — `add` then failed "did not match", and `clean`
        // exited 0 having deleted NOTHING while the UI said "Discarded".
        let mut base_args: Vec<&str> = Vec::new();
        let (use_untracked_cache, use_fsmonitor) = self.large_index_accel().await;
        if use_untracked_cache {
            base_args.extend(["-c", "core.untrackedCache=true"]);
        }
        if use_fsmonitor {
            base_args.extend(["-c", "core.fsmonitor=true"]);
        }
        let broad_root = otto_core::paths::is_broad_non_project_root(self.path());
        // Default UI/API status (`cap < usize::MAX`) uses `--untracked-files=normal`
        // (3.5× faster on large repos like `platform_docs_okf` because git skips
        // recursing deep untracked folders); `status_full()` (`cap == usize::MAX`,
        // used by discard/path classifiers) and `OTTO_GIT_UNTRACKED_ALL=1` keep
        // `--untracked-files=all`.
        let untracked_flag = if broad_root {
            "--untracked-files=no"
        } else if cap == usize::MAX
            || std::env::var("OTTO_GIT_UNTRACKED_ALL").ok().as_deref() == Some("1")
        {
            "--untracked-files=all"
        } else {
            "--untracked-files=normal"
        };
        base_args.extend([
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            untracked_flag,
            STATUS_IGNORE_SUBMODULES,
        ]);
        let cmd = GitCmd::read(&base_args);
        let (out_res, op) = tokio::join!(self.exec_text(&cmd), self.op_in_progress());
        let out = out_res?;
        // 100k rows is tens of ms of parsing — off the async workers.
        let mut st = off_runtime(out.len(), move || {
            crate::parse::parse_status_capped(&out, cap)
        })
        .await?;
        st.op_in_progress = op.map(str::to_string);
        let (root, paths): (_, Vec<String>) = (
            self.path().to_path_buf(),
            st.changes
                .iter()
                .filter(|c| c.kind != "deleted")
                .take(2_000)
                .map(|c| c.path.clone())
                .collect(),
        );
        st.large_files =
            tokio::task::spawn_blocking(move || crate::preflight::large_files(&root, &paths))
                .await
                .unwrap_or_default();
        Ok(st)
    }

    /// Status acceleration for medium/large indexes:
    /// - `core.untrackedCache=true` is enabled automatically when `.git/index`
    ///   exceeds 256 KiB (safe, executes no external hooks).
    /// - `core.fsmonitor=true` is enabled when `OTTO_GIT_FSMONITOR=1` and
    ///   `.git/index` exceeds 512 KiB (lowered from 6 MiB), provided repo config
    ///   does not already declare an `fsmonitor` and git >= 2.37.
    async fn large_index_accel(&self) -> (bool, bool) {
        let Some(gd) = self.git_dir().await else {
            return (false, false);
        };
        let index_len = tokio::fs::metadata(gd.join("index"))
            .await
            .map(|m| m.len())
            .unwrap_or(0);
        let untracked_cache = index_len > (256 << 10);
        if index_len <= (512 << 10)
            || std::env::var("OTTO_GIT_FSMONITOR").ok().as_deref() != Some("1")
        {
            return (untracked_cache, false);
        }
        let cfg = tokio::fs::read_to_string(gd.join("config"))
            .await
            .unwrap_or_default();
        if crate::http::collaborators_routes::contains_ascii_ci_lower(&cfg, b"fsmonitor") {
            return (untracked_cache, false);
        }
        static BUILTIN: tokio::sync::OnceCell<bool> = tokio::sync::OnceCell::const_new();
        let bin = self.git_bin.clone();
        let has_builtin = *BUILTIN
            .get_or_init(|| async move {
                let out = tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    Command::new(bin)
                        .arg("--version")
                        .stdin(std::process::Stdio::null())
                        .kill_on_drop(true)
                        .output(),
                )
                .await;
                out.ok()
                    .and_then(std::result::Result::ok)
                    .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
                    .and_then(|v| {
                        let ver = v.split_whitespace().nth(2)?.to_string();
                        let mut it = ver.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
                        Some((it.next()?, it.next()?))
                    })
                    .is_some_and(|(maj, min)| (maj, min) >= (2, 37))
            })
            .await;
        (untracked_cache, has_builtin)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_git(dir: &std::path::Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    #[tokio::test]
    async fn fast_status_matches_git_porcelain_exact_untracked_and_cap() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        run_git(root, &["init", "-q", "-b", "main"]);
        run_git(root, &["config", "user.email", "t@example.com"]);
        run_git(root, &["config", "user.name", "Test"]);

        std::fs::write(root.join(".gitignore"), "*.log\nignored_dir/\n").unwrap();
        std::fs::write(root.join("tracked.txt"), "v1\n").unwrap();
        std::fs::write(root.join("removed_cached.txt"), "keep\n").unwrap();
        std::fs::create_dir_all(root.join("nested")).unwrap();
        std::fs::write(root.join("nested/.gitignore"), "skip.tmp\n").unwrap();
        run_git(root, &["add", "."]);
        run_git(root, &["commit", "-q", "-m", "init"]);

        // Create diverse working tree states: modified, staged, rm --cached,
        // untracked dotfiles, ignored files/dirs, nested git repo, empty dir.
        std::fs::write(root.join("tracked.txt"), "v2\n").unwrap();
        std::fs::write(root.join("staged_new.txt"), "staged\n").unwrap();
        run_git(root, &["add", "staged_new.txt"]);
        run_git(root, &["rm", "--cached", "-q", "removed_cached.txt"]);
        std::fs::write(root.join(".env.local"), "secret=1\n").unwrap();
        std::fs::write(root.join("debug.log"), "ignored\n").unwrap();
        std::fs::create_dir_all(root.join("ignored_dir")).unwrap();
        std::fs::write(root.join("ignored_dir/nope.txt"), "x").unwrap();
        std::fs::write(root.join("nested/skip.tmp"), "ignored").unwrap();
        std::fs::write(root.join("nested/keep.rs"), "fn main() {}\n").unwrap();
        std::fs::create_dir_all(root.join("empty_dir")).unwrap();
        std::fs::create_dir_all(root.join("subrepo")).unwrap();
        run_git(&root.join("subrepo"), &["init", "-q"]);
        std::fs::write(root.join("subrepo/inside.txt"), "x").unwrap();

        let git = LocalGit::new(root);
        let fast = git.status().await.unwrap();
        let raw = run_git(
            root,
            &[
                "status",
                "--porcelain=v2",
                "--branch",
                "-z",
                "--untracked-files=all",
                STATUS_IGNORE_SUBMODULES,
            ],
        );
        let expected = crate::parse::parse_status_capped(&raw, crate::parse::UNTRACKED_ROW_CAP);

        let mut fast_rows: Vec<_> = fast
            .changes
            .iter()
            .map(|c| (c.path.clone(), c.kind.clone(), c.staged, c.unstaged))
            .collect();
        let mut exp_rows: Vec<_> = expected
            .changes
            .iter()
            .map(|c| (c.path.clone(), c.kind.clone(), c.staged, c.unstaged))
            .collect();
        fast_rows.sort();
        exp_rows.sort();
        assert_eq!(fast_rows, exp_rows);
        assert_eq!(fast.untracked_truncated, expected.untracked_truncated);
        assert_eq!(fast.untracked_total, expected.untracked_total);

        // Cap truncation parity
        let capped = git.status_with_cap_inner(2).await.unwrap();
        assert!(capped.untracked_truncated);
        assert_eq!(
            capped.untracked_total,
            Some(
                expected
                    .changes
                    .iter()
                    .filter(|c| c.kind == "untracked")
                    .count() as u32
            )
        );
        assert_eq!(
            capped
                .changes
                .iter()
                .filter(|c| c.kind == "untracked")
                .count(),
            2
        );
    }

    #[tokio::test]
    async fn conflict_write_checked_refuses_stale_fingerprint_and_preserves_disk_edits() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        run_git(root, &["init", "-q", "-b", "main"]);
        run_git(root, &["config", "user.email", "t@example.com"]);
        run_git(root, &["config", "user.name", "Test"]);
        std::fs::write(root.join("f.txt"), "base\n").unwrap();
        run_git(root, &["add", "f.txt"]);
        run_git(root, &["commit", "-q", "-m", "base"]);
        run_git(root, &["checkout", "-q", "-b", "side"]);
        std::fs::write(root.join("f.txt"), "theirs\n").unwrap();
        run_git(root, &["commit", "-q", "-am", "theirs"]);
        run_git(root, &["checkout", "-q", "main"]);
        std::fs::write(root.join("f.txt"), "ours\n").unwrap();
        run_git(root, &["commit", "-q", "-am", "ours"]);
        let _ = std::process::Command::new("git")
            .args(["merge", "side"])
            .current_dir(root)
            .output()
            .unwrap();

        let git = LocalGit::new(root);
        let (_, fp) = git.conflict_file_with_fingerprint("f.txt").await.unwrap();
        let fp = fp.expect("fingerprint present");

        // Simulate manual edit saved in the IDE while conflict pane stayed open.
        std::fs::write(root.join("f.txt"), "manual ide edit\n").unwrap();
        let err = git
            .write_resolution_checked("f.txt", "stale pane choice\n", Some(&fp))
            .await
            .unwrap_err();
        assert!(matches!(err, otto_core::Error::Conflict(_)), "{err:?}");
        assert_eq!(
            std::fs::read_to_string(root.join("f.txt")).unwrap(),
            "manual ide edit\n",
            "newer disk edit must not be overwritten"
        );

        // Reloading yields the new fingerprint, which succeeds.
        let (_, fp2) = git.conflict_file_with_fingerprint("f.txt").await.unwrap();
        git.write_resolution_checked("f.txt", "manual ide edit\n", fp2.as_deref())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn staged_paths_match_head_detects_idempotent_retry() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        run_git(root, &["init", "-q", "-b", "main"]);
        run_git(root, &["config", "user.email", "t@example.com"]);
        run_git(root, &["config", "user.name", "Test"]);
        let git = LocalGit::new(root);
        std::fs::create_dir_all(root.join("collections")).unwrap();
        std::fs::write(root.join("collections/a.json"), "{\"v\":1}\n").unwrap();
        let paths = vec!["collections/a.json".to_string()];
        git.stage(&paths).await.unwrap();
        // Unborn HEAD: not matching yet.
        assert!(!git.staged_paths_match_head(&paths).await.unwrap());
        git.commit_only("add collection", &paths).await.unwrap();
        // Re-writing identical content and staging matches HEAD.
        std::fs::write(root.join("collections/a.json"), "{\"v\":1}\n").unwrap();
        git.stage(&paths).await.unwrap();
        assert!(git.staged_paths_match_head(&paths).await.unwrap());
        // Modifying content produces a diff again.
        std::fs::write(root.join("collections/a.json"), "{\"v\":2}\n").unwrap();
        git.stage(&paths).await.unwrap();
        assert!(!git.staged_paths_match_head(&paths).await.unwrap());
    }
}
