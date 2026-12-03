//! Diff-side helpers split out of `local.rs` (LOC ratchet): the rename-limit
//! warning probe and the "are these commits here?" check the PR diff's
//! local whitespace-ignoring fallback needs.

use super::{GitCmd, LocalGit};

/// git's `-l<N>` overflow warning ("exhaustive/inexact rename detection was
/// skipped due to too many files"): past [`super::RENAMES`]' limit some
/// renames come back as a delete + an add. Recorded so the diff can say so
/// (`DiffResp.renames_incomplete`).
pub(super) fn note_renames(stderr: &str, ri: &std::sync::atomic::AtomicBool) {
    if stderr.contains("rename detection was skipped") {
        ri.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// A full or abbreviated hex object name — nothing git could read as an
/// option or a rev expression.
pub(crate) fn is_sha(s: &str) -> bool {
    (7..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

impl LocalGit {
    /// True when every one of `shas` names a commit in this clone (no fetch
    /// is attempted). Anything that is not a hex object name is "absent".
    pub async fn has_commits(&self, shas: &[&str]) -> bool {
        if shas.is_empty() {
            return true;
        }
        if !shas.iter().all(|s| is_sha(s)) {
            return false;
        }
        // Single-open `libgit2` verification (0 git spawns) for standard SHA-1 repos.
        if self.uses_default_git_bin() && shas.iter().all(|s| s.len() <= 40) {
            let owned: Vec<String> = shas.iter().map(|s| (*s).to_string()).collect();
            if let Ok(resolved) =
                crate::plumbing::resolve_commits(self.repo_path.clone(), owned).await
            {
                return resolved.len() == shas.len() && resolved.iter().all(Option::is_some);
            }
        }
        // Batched single `git rev-parse` fallback (SHA-256 repos or custom git bin).
        let specs: Vec<String> = shas.iter().map(|sha| format!("{sha}^{{commit}}")).collect();
        let mut args: Vec<&str> = Vec::with_capacity(specs.len() + 3);
        args.extend(["rev-parse", "-q", "--verify"]);
        // `--verify` only accepts one argument; use `--end-of-options` + check
        // that every output line resolved when checking multiple specs in one spawn.
        if specs.len() == 1 {
            args.push(&specs[0]);
            return matches!(self.exec(&GitCmd::read(&args), None).await, Ok((true, ..)));
        }
        let mut batch_args: Vec<&str> = Vec::with_capacity(specs.len() + 3);
        batch_args.extend(["rev-parse", "-q", "--end-of-options"]);
        batch_args.extend(specs.iter().map(String::as_str));
        match self.exec(&GitCmd::read(&batch_args), None).await {
            Ok((true, stdout_bytes, _, _)) => {
                let stdout = String::from_utf8_lossy(&stdout_bytes);
                let lines: Vec<&str> = stdout.lines().filter(|l| !l.trim().is_empty()).collect();
                lines.len() == shas.len() && lines.iter().all(|l| is_sha(l.trim()))
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{is_sha, LocalGit};

    #[test]
    fn only_hex_object_names_pass() {
        assert!(is_sha("deadbeef"));
        assert!(is_sha(&"a".repeat(40)));
        assert!(!is_sha("abc"));
        assert!(!is_sha("--output=x"));
        assert!(!is_sha("HEAD"));
        assert!(!is_sha("main"));
    }

    #[tokio::test]
    async fn has_commits_verifies_present_and_missing_shas() {
        let dir = tempfile::tempdir().unwrap();
        let run = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(dir.path())
                .output()
                .unwrap();
            assert!(out.status.success());
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        run(&["init", "-q", "-b", "main"]);
        run(&["config", "user.email", "t@example.com"]);
        run(&["config", "user.name", "Test"]);
        std::fs::write(dir.path().join("a.txt"), "1").unwrap();
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "c1"]);
        let c1 = run(&["rev-parse", "HEAD"]);
        std::fs::write(dir.path().join("a.txt"), "2").unwrap();
        run(&["commit", "-q", "-am", "c2"]);
        let c2 = run(&["rev-parse", "HEAD"]);
        let missing = "f".repeat(40);

        let git = LocalGit::new(dir.path());
        assert!(git.has_commits(&[&c1, &c2]).await);
        assert!(!git.has_commits(&[&c1, &missing]).await);
        assert!(!git.has_commits(&["HEAD"]).await);
    }
}
