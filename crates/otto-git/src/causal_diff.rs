//! Exact committed PR scope: merge-base to reviewed HEAD, never target-tip or worktree dirt.
use crate::{local::GitCmd, LocalGit};
use otto_core::{Error, Result};

/// Match a forge head against a resolved commit. Bitbucket commonly returns
/// 12 hex characters. Never truncate a longer expected hash to get a match.
pub fn sha_matches(full: &str, head: &str) -> bool {
    let (full, head) = (full.trim(), head.trim());
    head.len() >= 7
        && head.bytes().all(|b| b.is_ascii_hexdigit())
        && full
            .get(..head.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(head))
}

pub struct CausalReviewDiff {
    pub base_sha: String,
    pub head_sha: String,
    pub text: String,
}

impl LocalGit {
    /// Local objects only; missing/shallow ancestry fails instead of silently
    /// comparing against the target tip. The 32 MiB safety limit is a hard error,
    /// never an apparently complete truncated review.
    pub async fn causal_review_diff(&self, target: &str) -> Result<CausalReviewDiff> {
        Self::guard_ref(target)?;
        // Resolve HEAD, target, and merge-base in one blocking libgit2 open
        // when using system git; fall back to the CLI sequence otherwise.
        let resolved = if self.uses_default_git_bin() {
            let root = self.repo_path.clone();
            let tgt = target.to_string();
            tokio::task::spawn_blocking(move || -> Option<(String, String)> {
                let repo = git2::Repository::open(&root).ok()?;
                let head_oid = repo
                    .revparse_single("HEAD")
                    .ok()?
                    .peel_to_commit()
                    .ok()?
                    .id();
                let target_oid = repo.revparse_single(&tgt).ok()?.peel_to_commit().ok()?.id();
                let base_oid = repo.merge_base(target_oid, head_oid).ok()?;
                Some((base_oid.to_string(), head_oid.to_string()))
            })
            .await
            .ok()
            .flatten()
        } else {
            None
        };
        let (base, head) = match resolved {
            Some((b, h)) => (b, h),
            None => {
                let head = self.rev_parse("HEAD").await?;
                let target = self.rev_parse(target).await?;
                let base = self
                    .run_read(&["merge-base", "--end-of-options", &target, &head])
                    .await?;
                let base = base.trim().to_string();
                if base.len() != 40 || !base.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(Error::Invalid(
                        "A complete causal PR merge-base is unavailable".into(),
                    ));
                }
                (base, head)
            }
        };
        let text = self
            .exec_text(
                &GitCmd::diff("diff")
                    .args(["-M", "--end-of-options", &base, &head, "--"])
                    .max_stdout(32 * 1024 * 1024),
            )
            .await?;
        Ok(CausalReviewDiff {
            base_sha: base,
            head_sha: head,
            text,
        })
    }
}
