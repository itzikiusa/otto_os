//! What a push will send, and what a force push would drop (G-194, G-195):
//! `GET /repos/{id}/push-outlook` lists up to 20 commits each way between the
//! branch and its push destination's tracking ref. Local reads only — it shows
//! the remote as last fetched, like every other ahead/behind count.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::routing::get;
use axum::{Extension, Json, Router};
use otto_core::auth::AuthUser;
use otto_core::domain::WorkspaceRole;
use otto_core::{Id, Result};
use serde::Serialize;

use crate::http::{repo_ctx, ApiResult, GitCtx};
use crate::local::LocalGit;
use crate::push::PushTarget;

/// Commits listed per side; the totals say how many more there are.
const SHOWN: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CommitBrief {
    pub sha: String,
    pub author: String,
    pub subject: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PushOutlook {
    pub target: PushTarget,
    /// Commits the push sends (newest first); with no tracking ref yet, the
    /// commits absent from this remote’s fetched branches.
    pub outgoing: Vec<CommitBrief>,
    pub outgoing_total: usize,
    /// Commits only on the remote branch: a force push removes them from it.
    pub removed: Vec<CommitBrief>,
    pub removed_total: usize,
}

impl LocalGit {
    async fn briefs(&self, range: &[&str]) -> Result<(Vec<CommitBrief>, usize)> {
        let count = [&["rev-list", "--count"][..], range].concat();
        let n = SHOWN.to_string();
        let log = [&["log", "-n", &n, "--format=%H%x1f%an%x1f%s"][..], range].concat();
        let (total, out) = tokio::try_join!(self.run_read(&count), self.run_read(&log))?;
        let briefs = out
            .lines()
            .filter_map(|l| {
                let mut f = l.splitn(3, '\x1f');
                Some(CommitBrief {
                    sha: f.next()?.into(),
                    author: f.next()?.into(),
                    subject: f.next()?.into(),
                })
            })
            .collect();
        Ok((briefs, total.trim().parse().unwrap_or(0)))
    }

    pub async fn push_outlook(&self) -> Result<PushOutlook> {
        let target = self.push_target().await?;
        let src = target.source_sha.clone();
        let ((outgoing, outgoing_total), (removed, removed_total)) = match &target.remote_sha {
            Some(r) => {
                let (out, gone) = (format!("{r}..{src}"), format!("{src}..{r}"));
                let (out, gone) = ([out.as_str()], [gone.as_str()]);
                tokio::try_join!(self.briefs(&out), self.briefs(&gone))?
            }
            None => {
                let outgoing = match target.first_push_exclusion() {
                    Some(pattern) => self.briefs(&[&src, "--not", &pattern]).await?,
                    None => self.briefs(&[&src]).await?,
                };
                (outgoing, (Vec::new(), 0))
            }
        };
        Ok(PushOutlook {
            target,
            outgoing,
            outgoing_total,
            removed,
            removed_total,
        })
    }
}

pub(crate) fn routes() -> Router<Arc<dyn GitCtx>> {
    Router::new().route("/repos/{id}/push-outlook", get(repo_push_outlook))
}

async fn repo_push_outlook(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<PushOutlook>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    Ok(Json(git.push_outlook().await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &std::path::Path, args: &[&str]) -> String {
        let out = crate::hardened_std_command()
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    /// A branch tracking `origin/main` (a local tracking ref, no network).
    fn fixture() -> (tempfile::TempDir, LocalGit) {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        for a in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.name", "Dana"],
            &["config", "user.email", "dana@example.test"],
            &["config", "commit.gpgsign", "false"],
            &["commit", "--allow-empty", "-qm", "base"],
            &["remote", "add", "origin", "https://example.invalid/r.git"],
            &["config", "branch.main.remote", "origin"],
            &["config", "branch.main.merge", "refs/heads/main"],
            &["update-ref", "refs/remotes/origin/main", "HEAD"],
        ] {
            git(d, a);
        }
        let local = LocalGit::new(d);
        (dir, local)
    }

    #[tokio::test]
    async fn lists_what_a_push_sends() {
        let (dir, local) = fixture();
        for s in ["one", "two", "three"] {
            git(dir.path(), &["commit", "--allow-empty", "-qm", s]);
        }
        let o = local.push_outlook().await.unwrap();
        let subjects: Vec<_> = o.outgoing.iter().map(|c| c.subject.as_str()).collect();
        assert_eq!(subjects, ["three", "two", "one"]);
        assert_eq!((o.outgoing_total, o.removed_total), (3, 0));
    }

    #[tokio::test]
    async fn names_the_commits_a_force_push_removes() {
        let (dir, local) = fixture();
        let d = dir.path();
        git(d, &["commit", "--allow-empty", "-qm", "theirs"]);
        git(d, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        git(d, &["reset", "-q", "--hard", "HEAD~1"]);
        git(d, &["commit", "--allow-empty", "-qm", "mine"]);
        let o = local.push_outlook().await.unwrap();
        assert_eq!(
            o.removed,
            vec![CommitBrief {
                sha: o.removed[0].sha.clone(),
                author: "Dana".into(),
                subject: "theirs".into()
            }]
        );
        assert_eq!(o.outgoing[0].subject, "mine");
    }

    #[tokio::test]
    async fn a_new_branch_sends_what_no_remote_has() {
        let (dir, local) = fixture();
        let d = dir.path();
        git(d, &["checkout", "-qb", "feat"]);
        git(d, &["commit", "--allow-empty", "-qm", "feature"]);
        let o = local.push_outlook().await.unwrap();
        assert_eq!(o.target.remote_sha, None);
        assert_eq!(
            (o.outgoing_total, o.outgoing[0].subject.as_str()),
            (1, "feature")
        );
    }
}
