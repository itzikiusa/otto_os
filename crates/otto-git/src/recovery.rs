//! Recovery history, reviewable interactive rebases and resumable bisects.

use std::sync::Arc;

use crate::{
    http::{repo_ctx, repo_lock, ApiResult, GitCtx},
    local::LocalGit,
};
use axum::{
    extract::{Path, Query, State},
    routing::{get, post},
    Extension, Json, Router,
};
use otto_core::{api::RepoStatusResp, auth::AuthUser, domain::WorkspaceRole, Error, Id, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io::Write;

#[derive(Debug, Serialize)]
pub struct RecoveryEntry {
    pub sha: String,
    pub selector: String,
    pub subject: String,
    /// A tip Otto kept under [`KEPT_PREFIX`], listed ahead of the reflog page.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub kept: bool,
}

/// Where Otto keeps the tip a branch/tag delete, reset, amend or rebase moved
/// away from: `<prefix><kind>/<unix seconds>.<oid prefix>-<name>`, dropped after
/// 30 days (G-005). The oid keeps two keeps of one second apart (two quick
/// discards overwrote the first backup); older refs lack `.<oid prefix>`.
pub(crate) const KEPT_PREFIX: &str = "refs/otto/recovery/";
const KEPT_SECS: i64 = 30 * 24 * 3600;

/// `(kind, time, name)` of a kept-tip ref.
fn kept_parts(refname: &str) -> Option<(&str, i64, &str)> {
    let (kind, rest) = refname.strip_prefix(KEPT_PREFIX)?.split_once('/')?;
    let (ts, name) = rest.split_once('-')?;
    let ts = ts.split_once('.').map_or(ts, |(secs, _)| secs);
    Some((kind, ts.parse().ok()?, name))
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RebaseAction {
    Pick,
    Squash,
    Edit,
    /// Squash, keeping only the previous commit's message (G-258).
    Fixup,
    /// Leave the commit out (G-258).
    Drop,
}
impl RebaseAction {
    fn word(self) -> &'static str {
        match self {
            Self::Pick => "pick",
            Self::Squash => "squash",
            Self::Edit => "edit",
            Self::Fixup => "fixup",
            Self::Drop => "drop",
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanCommit {
    pub sha: String,
    pub subject: String,
    pub action: RebaseAction,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InteractivePlan {
    pub head_sha: String,
    pub onto_sha: String,
    pub base_sha: String,
    pub commits: Vec<PlanCommit>,
}
#[derive(Debug, Serialize)]
pub struct BisectState {
    pub active: bool,
    pub current_sha: String,
    pub current_subject: String,
    pub finished: bool,
    pub first_bad: Option<String>,
    pub remaining: Option<u64>,
    pub log: String,
    pub output: String,
}
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BisectAction {
    Start,
    Good,
    Bad,
    Skip,
    Reset,
}
#[derive(Debug, Deserialize)]
pub struct BisectRequest {
    pub op: BisectAction,
    pub good: Option<String>,
    pub bad: Option<String>,
    pub expected_head: Option<String>,
}

impl LocalGit {
    /// Keep each `(name, oid)` under [`KEPT_PREFIX`] before a write moves or
    /// deletes the ref holding it, and drop kept tips older than 30 days, in
    /// one transaction. A failure refuses the write: nothing goes unkept.
    pub(crate) async fn keep_tips(&self, kind: &str, tips: &[(&str, &str)]) -> Result<()> {
        if tips.is_empty() {
            return Ok(());
        }
        let now = chrono::Utc::now().timestamp();
        let mut stdin = String::with_capacity(tips.len() * 96);
        for (name, oid) in tips {
            use std::fmt::Write as _;
            let short = &oid[..oid.floor_char_boundary(12)];
            let _ = writeln!(
                stdin,
                "update {KEPT_PREFIX}{kind}/{now}.{short}-{name} {oid}"
            );
        }
        let old = self
            .run_read(&["for-each-ref", "--format=%(refname)", KEPT_PREFIX])
            .await?;
        for r in old.lines() {
            if kept_parts(r).is_some_and(|(_, t, _)| now - t > KEPT_SECS) {
                use std::fmt::Write as _;
                let _ = writeln!(stdin, "delete {r}");
            }
        }
        let (ok, out, err, code) = self
            .run_raw_stdin(&["update-ref", "--stdin"], stdin.as_bytes())
            .await?;
        if ok {
            Ok(())
        } else {
            Err(crate::local::upstream_err(&err, &out, code))
        }
    }

    /// Is `sha` one of the tips kept under [`KEPT_PREFIX`]?
    pub(crate) async fn is_kept_tip(&self, sha: &str) -> bool {
        crate::local::is_full_oid(sha)
            && self
                .run_read(&[
                    "for-each-ref",
                    "--format=x",
                    "--points-at",
                    sha,
                    KEPT_PREFIX,
                ])
                .await
                .is_ok_and(|out| !out.trim().is_empty())
    }

    /// The kept tips, newest first (rows of the first recovery page).
    async fn kept_tips(&self) -> Result<Vec<RecoveryEntry>> {
        let text = self
            .run_read(&[
                "for-each-ref",
                "--format=%(objectname)%09%(refname)",
                KEPT_PREFIX,
            ])
            .await?;
        let mut rows: Vec<(i64, RecoveryEntry)> = text
            .lines()
            .filter_map(|line| {
                let (sha, refname) = line.split_once('\t')?;
                let (kind, t, name) = kept_parts(refname)?;
                let when = chrono::DateTime::from_timestamp(t, 0)?.format("%Y-%m-%d %H:%M UTC");
                Some((
                    t,
                    RecoveryEntry {
                        sha: sha.into(),
                        selector: refname.trim_start_matches("refs/").into(),
                        subject: format!("{name} before {} ({when})", kind.replace('-', " ")),
                        kept: true,
                    },
                ))
            })
            .collect();
        rows.sort_by_key(|r| std::cmp::Reverse(r.0));
        Ok(rows.into_iter().map(|(_, e)| e).collect())
    }

    pub async fn recovery_log(&self, limit: usize, skip: usize) -> Result<Vec<RecoveryEntry>> {
        let text = self
            .run_read(&[
                "reflog",
                "show",
                "--format=%H%x09%gD%x09%gs",
                &format!("--max-count={}", limit.clamp(1, 200)),
                &format!("--skip={skip}"),
                "HEAD",
            ])
            .await?;
        let mut rows = if skip == 0 {
            self.kept_tips().await?
        } else {
            Vec::new()
        };
        rows.extend(text.lines().filter_map(|line| {
            let mut cols = line.splitn(3, '\t');
            Some(RecoveryEntry {
                sha: cols.next()?.into(),
                selector: cols.next()?.into(),
                subject: cols.next()?.into(),
                kept: false,
            })
        }));
        Ok(rows)
    }
    async fn commit_sha(&self, revision: &str) -> Result<String> {
        Self::guard_ref(revision)?;
        Ok(self
            .run_read(&[
                "rev-parse",
                "--verify",
                "--end-of-options",
                &format!("{revision}^{{commit}}"),
            ])
            .await?
            .trim()
            .into())
    }
    async fn require_idle_clean(&self) -> Result<()> {
        let bisect_active = match self.git_dir().await {
            Some(gd) => tokio::fs::metadata(gd.join("BISECT_START")).await.is_ok(),
            None => false,
        };
        if self.op_in_progress().await.is_some() || bisect_active {
            return Err(Error::Conflict(
                "finish or abort the current Git operation first".into(),
            ));
        }
        if self.working_dirty().await? {
            return Err(Error::Conflict("commit or stash your changes first".into()));
        }
        Ok(())
    }
    pub async fn interactive_plan(&self, onto: &str) -> Result<InteractivePlan> {
        Self::guard_ref(onto)?;
        let resolved = crate::plumbing::resolve_commits(
            self.path().to_path_buf(),
            vec!["HEAD".to_string(), onto.to_string()],
        )
        .await;
        let (head_sha, onto_sha) = match resolved {
            Ok(v) if v.len() == 2 => {
                let mut it = v.into_iter();
                match (it.next().flatten(), it.next().flatten()) {
                    (Some(h), Some(o)) => (h, o),
                    _ => (self.commit_sha("HEAD").await?, self.commit_sha(onto).await?),
                }
            }
            _ => (self.commit_sha("HEAD").await?, self.commit_sha(onto).await?),
        };
        let base_sha = self
            .run_read(&["merge-base", &head_sha, &onto_sha])
            .await?
            .trim()
            .to_string();
        let range = format!("{base_sha}..{head_sha}");
        // Single `git log` carrying `%P` (parents) detects merge commits in
        // the range without a separate `rev-list --merges` spawn.
        let text = self
            .run_read(&[
                "log",
                "--no-show-signature",
                "--reverse",
                "--format=%H%x09%P%x09%s",
                &range,
                "--",
            ])
            .await?;
        let mut commits = Vec::new();
        for line in text.lines() {
            let mut cols = line.splitn(3, '\t');
            let (Some(sha), Some(parents), Some(subject)) = (cols.next(), cols.next(), cols.next())
            else {
                continue;
            };
            if parents.trim().contains(' ') {
                return Err(Error::Invalid(
                    "interactive planning currently requires linear history; this range contains merge commits"
                        .into(),
                ));
            }
            commits.push(PlanCommit {
                sha: sha.into(),
                subject: subject.into(),
                action: RebaseAction::Pick,
            });
        }
        Ok(InteractivePlan {
            head_sha,
            onto_sha,
            base_sha,
            commits,
        })
    }
    pub async fn start_interactive_rebase(&self, plan: InteractivePlan) -> Result<RepoStatusResp> {
        self.require_idle_clean().await?;
        let fresh = self.interactive_plan(&plan.onto_sha).await?;
        if plan.head_sha != fresh.head_sha || plan.base_sha != fresh.base_sha {
            return Err(Error::Conflict(
                "the branch changed since preview — preview again".into(),
            ));
        }
        let expected: HashSet<&str> = fresh.commits.iter().map(|c| c.sha.as_str()).collect();
        let submitted: HashSet<&str> = plan.commits.iter().map(|c| c.sha.as_str()).collect();
        if plan.commits.is_empty() || submitted != expected || submitted.len() != plan.commits.len()
        {
            return Err(Error::Invalid(
                "the plan must contain every previewed commit exactly once".into(),
            ));
        }
        let Some(first) = plan.commits.iter().find(|c| c.action != RebaseAction::Drop) else {
            return Err(Error::Invalid(
                "the plan must keep at least one commit".into(),
            ));
        };
        if matches!(first.action, RebaseAction::Squash | RebaseAction::Fixup) {
            return Err(Error::Invalid(
                "the first kept commit must be pick or edit".into(),
            ));
        }
        // Only validated SHA/action pairs enter the todo, never editable subjects
        // or shell commands. Keep the helper alive until Git has consumed it.
        let mut todo =
            tempfile::NamedTempFile::new().map_err(|e| Error::Internal(e.to_string()))?;
        for commit in plan.commits {
            writeln!(todo, "{} {}", commit.action.word(), commit.sha)
                .map_err(|e| Error::Internal(e.to_string()))?;
        }
        let env = [
            (
                "GIT_SEQUENCE_EDITOR".into(),
                "cp \"$OTTO_REBASE_TODO\"".into(),
            ),
            (
                "OTTO_REBASE_TODO".into(),
                todo.path().to_string_lossy().into_owned(),
            ),
            ("GIT_EDITOR".into(), "true".into()),
        ];
        self.keep_tips("rebase", &[("HEAD", &fresh.head_sha)])
            .await?;
        let result = self
            .run_env(
                &[
                    "rebase",
                    "--interactive",
                    "--onto",
                    &fresh.onto_sha,
                    &fresh.base_sha,
                ],
                &env,
            )
            .await;
        if let Err(e) = result {
            if self.conflicted_paths().await?.is_empty() {
                return Err(e);
            }
        }
        self.status().await
    }
    pub async fn skip_rebase(&self) -> Result<RepoStatusResp> {
        if self.op_in_progress().await != Some("rebase") {
            return Err(Error::Conflict("no rebase in progress".into()));
        }
        // `rebase --skip` hard-resets the tree. At a CONFLICT stop that is the
        // point; at an `edit`/`break` stop it silently discarded the user's
        // in-progress edits. Those get a LISTED backup stash first (tracked
        // changes — the only kind the reset touches). `stash create` can't
        // snapshot an unmerged index, hence the conflict-free case only.
        if self.conflicted_paths().await?.is_empty() {
            self.stash_backup("rebase-skip").await?;
        }
        if let Err(e) = self
            .run_env(
                &["rebase", "--skip"],
                &[("GIT_EDITOR".into(), "true".into())],
            )
            .await
        {
            if self.conflicted_paths().await?.is_empty() {
                return Err(e);
            }
        }
        self.status().await
    }
    pub async fn bisect_state(&self) -> Result<BisectState> {
        let gd = self
            .git_dir()
            .await
            .ok_or_else(|| Error::NotFound("Git directory unavailable".into()))?;
        let active = tokio::fs::metadata(gd.join("BISECT_START")).await.is_ok();
        let (current_sha, current_subject) =
            match crate::plumbing::head_sha_and_subject(self.path().to_path_buf()).await {
                Some(pair) => pair,
                None => match self.commit_sha("HEAD").await {
                    Ok(sha) => {
                        let subj = self
                            .run_read(&["show", "-s", "--format=%s", "HEAD"])
                            .await?
                            .trim()
                            .into();
                        (sha, subj)
                    }
                    // An unborn HEAD (a repo with no commits yet) cannot be bisecting:
                    // report "inactive" instead of failing GET /bisect.
                    Err(_) if !active => {
                        return Ok(BisectState {
                            active: false,
                            current_sha: String::new(),
                            current_subject: String::new(),
                            finished: false,
                            first_bad: None,
                            remaining: None,
                            log: String::new(),
                            output: String::new(),
                        });
                    }
                    Err(e) => return Err(e),
                },
            };
        let log = if active {
            self.run_read(&["bisect", "log"]).await?
        } else {
            String::new()
        };
        let first_bad = log.lines().find_map(|line| {
            // Git 2.55 quotes the term in its persisted completion marker.
            // Match only the two exact formats, never "possible first" entries
            // written when skipped candidates leave the result inconclusive.
            line.strip_prefix("# first bad commit: [")
                .or_else(|| line.strip_prefix("# first 'bad' commit: ["))
                .and_then(|rest| rest.split_once(']').map(|(sha, _)| sha.to_string()))
        });
        let mut remaining = None;
        if active {
            let goods = self
                .run_read(&[
                    "for-each-ref",
                    "--format=%(objectname)",
                    "refs/bisect/good-*",
                ])
                .await?;
            let mut args = vec!["rev-list", "--count", "refs/bisect/bad", "--not"];
            args.extend(goods.lines());
            remaining = self
                .run_read(&args)
                .await
                .ok()
                .and_then(|s| s.trim().parse().ok());
        }
        let output = if active {
            tokio::fs::read_to_string(gd.join("otto-bisect-output"))
                .await
                .unwrap_or_default()
        } else {
            String::new()
        };
        Ok(BisectState {
            active,
            current_sha,
            current_subject,
            finished: first_bad.is_some(),
            first_bad,
            remaining,
            log,
            output,
        })
    }
    pub async fn bisect_action(&self, req: BisectRequest) -> Result<BisectState> {
        let state = self.bisect_state().await?;
        let output =
            match req.op {
                BisectAction::Start => {
                    self.require_idle_clean().await?;
                    let good =
                        self.commit_sha(req.good.as_deref().ok_or_else(|| {
                            Error::Invalid("choose a known good revision".into())
                        })?)
                        .await?;
                    let bad = self
                        .commit_sha(
                            req.bad.as_deref().ok_or_else(|| {
                                Error::Invalid("choose a known bad revision".into())
                            })?,
                        )
                        .await?;
                    if good == bad
                        || !self
                            .run_raw(&["merge-base", "--is-ancestor", &good, &bad], &[])
                            .await?
                            .0
                    {
                        return Err(Error::Invalid(
                            "the good revision must be an ancestor of the bad revision".into(),
                        ));
                    }
                    self.run(&["bisect", "start", &bad, &good]).await?
                }
                BisectAction::Reset => {
                    if !state.active {
                        return Err(Error::Conflict("no bisect in progress".into()));
                    }
                    if self.working_dirty().await? {
                        return Err(Error::Conflict(
                            "commit or stash your test changes before ending bisect".into(),
                        ));
                    }
                    self.run(&["bisect", "reset"]).await?
                }
                mark => {
                    if !state.active || state.finished {
                        return Err(Error::Conflict("no unfinished bisect in progress".into()));
                    }
                    if req.expected_head.as_deref() != Some(state.current_sha.as_str()) {
                        return Err(Error::Conflict(
                            "the bisect candidate changed — refresh before marking".into(),
                        ));
                    }
                    if self.working_dirty().await? {
                        return Err(Error::Conflict(
                            "commit or stash your test changes before marking a candidate".into(),
                        ));
                    }
                    let verb = match mark {
                        BisectAction::Good => "good",
                        BisectAction::Bad => "bad",
                        _ => "skip",
                    };
                    let (ok, out, err, code) = self.run_raw(&["bisect", verb], &[]).await?;
                    // All remaining revisions skipped is an ordinary inconclusive
                    // result; the Git log persists the candidates for inspection.
                    if !ok && code != Some(2) {
                        return Err(crate::local::upstream_err(&err, &out, code));
                    }
                    format!("{out}\n{err}")
                }
            };
        if let Some(gd) = self.git_dir().await {
            otto_core::fs_atomic::write_atomic_async(
                &gd.join("otto-bisect-output"),
                output.as_bytes(),
            )
            .await
            .map_err(|e| Error::Internal(e.to_string()))?;
        }
        self.bisect_state().await
    }
}

#[derive(Deserialize)]
struct ReflogQuery {
    #[serde(default = "default_limit")]
    limit: usize,
    #[serde(default)]
    skip: usize,
}
fn default_limit() -> usize {
    50
}
#[derive(Deserialize)]
struct PlanQuery {
    onto: String,
}
pub fn router() -> Router<Arc<dyn GitCtx>> {
    Router::new()
        .route("/repos/{id}/reflog", get(reflog))
        .route("/repos/{id}/rebase/plan", get(plan).post(start_plan))
        .route("/repos/{id}/rebase/skip", post(skip))
        .route("/repos/{id}/bisect", get(bisect).post(mark_bisect))
}
async fn reflog(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<ReflogQuery>,
) -> ApiResult<Json<Vec<RecoveryEntry>>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    Ok(Json(git.recovery_log(q.limit, q.skip).await?))
}
async fn plan(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<PlanQuery>,
) -> ApiResult<Json<InteractivePlan>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    Ok(Json(git.interactive_plan(&q.onto).await?))
}
async fn start_plan(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(plan): Json<InteractivePlan>,
) -> ApiResult<Json<RepoStatusResp>> {
    let lock = repo_lock(&id);
    let guard = lock.lock_owned().await;
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    // Request cancellation must not delete the sequence-editor input or release
    // serialization while Git is still rewriting history.
    let result = tokio::spawn(async move {
        let _guard = guard;
        git.start_interactive_rebase(plan).await
    })
    .await
    .map_err(|e| Error::Internal(e.to_string()))??;
    Ok(Json(result))
}
async fn skip(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<RepoStatusResp>> {
    let lock = repo_lock(&id);
    let guard = lock.lock_owned().await;
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    let result = tokio::spawn(async move {
        let _guard = guard;
        git.skip_rebase().await
    })
    .await
    .map_err(|e| Error::Internal(e.to_string()))??;
    Ok(Json(result))
}
async fn bisect(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<BisectState>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    Ok(Json(git.bisect_state().await?))
}
async fn mark_bisect(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<BisectRequest>,
) -> ApiResult<Json<BisectState>> {
    let lock = repo_lock(&id);
    let guard = lock.lock_owned().await;
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    let result = tokio::spawn(async move {
        let _guard = guard;
        git.bisect_action(req).await
    })
    .await
    .map_err(|e| Error::Internal(e.to_string()))??;
    Ok(Json(result))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::LocalGit;
    use std::path::Path;
    fn git(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }
    fn fixture() -> (tempfile::TempDir, LocalGit) {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-b", "main"]);
        git(dir.path(), &["config", "user.name", "Test"]);
        git(
            dir.path(),
            &["config", "user.email", "test@example.invalid"],
        );
        git(dir.path(), &["config", "commit.gpgsign", "false"]);
        for n in 0..5 {
            std::fs::write(dir.path().join(format!("file{n}")), format!("{n}\n")).unwrap();
            git(dir.path(), &["add", "."]);
            git(dir.path(), &["commit", "-m", &format!("test: commit {n}")]);
        }
        let local = LocalGit::new(dir.path());
        (dir, local)
    }
    /// G-005: every verb that moves or deletes a ref keeps the old tip under
    /// refs/otto/recovery/, Recovery lists it first, and 30-day-old ones go.
    #[tokio::test]
    async fn ref_moving_verbs_keep_the_old_tip() {
        let (dir, local) = fixture();
        let d = dir.path();
        let kept = |kind: &str| -> Vec<String> {
            git(
                d,
                &[
                    "for-each-ref",
                    "--format=%(objectname)",
                    &format!("refs/otto/recovery/{kind}/"),
                ],
            )
            .lines()
            .map(str::to_string)
            .collect()
        };
        git(
            d,
            &["update-ref", "refs/otto/recovery/reset/1000-HEAD", "HEAD"],
        );
        let head = git(d, &["rev-parse", "HEAD"]);
        git(d, &["branch", "one"]);
        git(d, &["branch", "two", "HEAD~1"]);
        git(d, &["branch", "three", "HEAD~2"]);
        git(d, &["tag", "v1", "HEAD~3"]);
        local.delete_branch("one", true).await.unwrap();
        assert_eq!(kept("branch-delete"), vec![head.clone()]);
        let res = local
            .delete_branches(&["two".into(), "three".into()], true)
            .await;
        assert!(res.iter().all(Result::is_ok));
        assert_eq!(kept("branch-delete").len(), 3);
        local.delete_tag("v1").await.unwrap();
        assert_eq!(kept("tag-delete"), vec![git(d, &["rev-parse", "HEAD~3"])]);

        local.reset_to("HEAD~1", "hard", None, None).await.unwrap();
        assert_eq!(
            kept("reset"),
            vec![head.clone()],
            "the 30-day-old one is gone"
        );
        let before_amend = git(d, &["rev-parse", "HEAD"]);
        local
            .commit_signed("amended", true, Some(false))
            .await
            .unwrap();
        assert_eq!(kept("amend"), vec![before_amend]);
        let before_rebase = git(d, &["rev-parse", "HEAD"]);
        local.rebase("HEAD~2", false).await.unwrap();
        assert_eq!(kept("rebase"), vec![before_rebase]);

        let rows = local.recovery_log(50, 0).await.unwrap();
        assert!(rows[0].kept && rows[0].selector.starts_with("otto/recovery/"));
        assert!(rows
            .iter()
            .any(|r| r.kept && r.subject.starts_with("v1 before tag delete")));
        assert!(local
            .recovery_log(50, 1)
            .await
            .unwrap()
            .iter()
            .all(|r| !r.kept));
    }

    /// Review4 compat #2: two discards in the same second keep two backups
    /// (the ref name carries the kept oid), and both names still parse for
    /// Recovery and the 30-day pruning.
    #[tokio::test]
    async fn two_backups_in_one_second_are_both_kept() {
        assert_eq!(
            kept_parts("refs/otto/recovery/discard/1700.0123abcd-changes"),
            Some(("discard", 1700, "changes"))
        );
        assert_eq!(
            kept_parts("refs/otto/recovery/branch-delete/1700-feat-x"),
            Some(("branch-delete", 1700, "feat-x"))
        );
        for _ in 0..20 {
            let (dir, local) = fixture();
            let d = dir.path();
            let t0 = chrono::Utc::now().timestamp();
            std::fs::write(d.join("file1"), "a\n").unwrap();
            let a = local.stash_backup("hunk-discard").await.unwrap().unwrap();
            std::fs::write(d.join("file1"), "b\n").unwrap();
            let b = local.stash_backup("hunk-discard").await.unwrap().unwrap();
            if chrono::Utc::now().timestamp() != t0 {
                continue; // crossed a second: try again
            }
            let kept = git(
                d,
                &[
                    "for-each-ref",
                    "--format=%(objectname)",
                    "refs/otto/recovery/hunk-discard/",
                ],
            );
            let mut kept: Vec<&str> = kept.lines().collect();
            kept.sort();
            let mut want = vec![a.as_str(), b.as_str()];
            want.sort();
            assert_eq!(kept, want);
            let rows = local.recovery_log(50, 0).await.unwrap();
            let listed = rows
                .iter()
                .filter(|r| r.kept && r.subject.starts_with("changes before hunk discard"))
                .count();
            assert_eq!(listed, 2, "{rows:?}");
            return;
        }
        panic!("never ran two backups within one second");
    }

    /// S2-22: GET /bisect on a repo with no commits reports inactive.
    #[tokio::test]
    async fn bisect_state_on_unborn_head_is_inactive() {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-b", "main"]);
        let state = LocalGit::new(dir.path()).bisect_state().await.unwrap();
        assert!(!state.active);
        assert!(!state.finished);
        assert!(state.current_sha.is_empty());
    }
    #[tokio::test]
    async fn reflog_recovery_branch_keeps_current_head_and_worktree() {
        let (dir, local) = fixture();
        let head = git(dir.path(), &["rev-parse", "HEAD"]);
        let entries = local.recovery_log(2, 0).await.unwrap();
        assert_eq!(entries.len(), 2);
        local
            .create_branch("recovered", Some(&entries[1].sha), false)
            .await
            .unwrap();
        assert_eq!(git(dir.path(), &["rev-parse", "HEAD"]), head);
        assert_eq!(git(dir.path(), &["rev-parse", "recovered"]), entries[1].sha);
        let page2 = local.recovery_log(2, 2).await.unwrap();
        assert_ne!(entries[1].selector, page2[0].selector);
    }
    #[tokio::test]
    async fn rebase_plan_reorders_squashes_and_rejects_stale_head() {
        let (dir, local) = fixture();
        let mut plan = local.interactive_plan("HEAD~3").await.unwrap();
        plan.commits.swap(0, 1);
        plan.commits[2].action = RebaseAction::Squash;
        local.start_interactive_rebase(plan.clone()).await.unwrap();
        assert_eq!(git(dir.path(), &["rev-list", "--count", "HEAD"]), "4");
        assert!(local.start_interactive_rebase(plan).await.is_err());
        assert!(local.op_in_progress().await.is_none());
    }
    /// G-258: fixup folds a commit into the previous one keeping its message,
    /// drop leaves one out; an all-drop or fixup-first plan is refused.
    #[tokio::test]
    async fn rebase_plan_fixes_up_and_drops() {
        let (dir, local) = fixture();
        let d = dir.path();
        let mut plan = local.interactive_plan("HEAD~4").await.unwrap();
        plan.commits[0].action = RebaseAction::Fixup;
        assert!(local.start_interactive_rebase(plan.clone()).await.is_err());
        for c in plan.commits.iter_mut() {
            c.action = RebaseAction::Drop;
        }
        assert!(local.start_interactive_rebase(plan.clone()).await.is_err());
        for c in plan.commits.iter_mut() {
            c.action = RebaseAction::Pick;
        }
        plan.commits[1].action = RebaseAction::Drop; // commit 2
        plan.commits[3].action = RebaseAction::Fixup; // commit 4 into 3
        local.start_interactive_rebase(plan).await.unwrap();
        assert_eq!(
            git(d, &["log", "--format=%s", "HEAD~2..HEAD"]),
            "test: commit 3\ntest: commit 1"
        );
        assert!(!d.join("file2").exists());
        assert!(d.join("file4").exists());
        assert!(local.op_in_progress().await.is_none());
    }
    #[tokio::test]
    async fn rebase_plan_rejects_fold_after_dropped_prefix_before_starting_git() {
        let (dir, local) = fixture();
        let mut plan = local.interactive_plan("HEAD~4").await.unwrap();
        plan.commits[0].action = RebaseAction::Drop;
        plan.commits[1].action = RebaseAction::Drop;
        for action in [RebaseAction::Squash, RebaseAction::Fixup] {
            plan.commits[2].action = action;
            assert!(matches!(
                local.start_interactive_rebase(plan.clone()).await,
                Err(Error::Invalid(_))
            ));
            assert!(local.op_in_progress().await.is_none());
            assert_eq!(git(dir.path(), &["rev-parse", "HEAD"]), plan.head_sha);
        }
    }
    #[tokio::test]
    async fn rebase_plan_fixup_folds_a_commit_and_keeps_the_previous_message() {
        let (dir, local) = fixture();
        let mut plan = local.interactive_plan("HEAD~2").await.unwrap();
        let kept = plan.commits[0].subject.clone();
        plan.commits[1].action = RebaseAction::Fixup;
        local.start_interactive_rebase(plan.clone()).await.unwrap();
        assert_eq!(git(dir.path(), &["rev-list", "--count", "HEAD"]), "4");
        assert_eq!(git(dir.path(), &["log", "-1", "--format=%B"]).trim(), kept);
        let mut first = local.interactive_plan("HEAD~2").await.unwrap();
        first.commits[0].action = RebaseAction::Fixup;
        assert!(local.start_interactive_rebase(first).await.is_err());
    }
    #[tokio::test]
    async fn interactive_edit_can_continue_and_abort() {
        let (dir, local) = fixture();
        let old = git(dir.path(), &["rev-parse", "HEAD"]);
        let mut plan = local.interactive_plan("HEAD~2").await.unwrap();
        plan.commits[0].action = RebaseAction::Edit;
        local.start_interactive_rebase(plan).await.unwrap();
        assert_eq!(local.op_in_progress().await, Some("rebase"));
        local.merge_abort().await.unwrap();
        assert_eq!(git(dir.path(), &["rev-parse", "HEAD"]), old);
        let mut plan = local.interactive_plan("HEAD~2").await.unwrap();
        plan.commits[0].action = RebaseAction::Edit;
        local.start_interactive_rebase(plan).await.unwrap();
        local.merge_commit(None).await.unwrap();
        assert!(local.op_in_progress().await.is_none());
    }
    #[tokio::test]
    async fn bisect_resumes_finds_bad_and_restores_branch() {
        let (dir, local) = fixture();
        let original = git(dir.path(), &["rev-parse", "HEAD"]);
        let bad = git(dir.path(), &["rev-parse", "HEAD~1"]);
        local
            .bisect_action(BisectRequest {
                op: BisectAction::Start,
                good: Some("HEAD~4".into()),
                bad: Some(bad.clone()),
                expected_head: None,
            })
            .await
            .unwrap();
        let state = LocalGit::new(dir.path()).bisect_state().await.unwrap();
        assert!(state.active);
        for _ in 0..5 {
            let state = local.bisect_state().await.unwrap();
            if state.finished {
                break;
            }
            let mark = if state.current_sha == bad {
                BisectAction::Bad
            } else {
                BisectAction::Good
            };
            local
                .bisect_action(BisectRequest {
                    op: mark,
                    good: None,
                    bad: None,
                    expected_head: Some(state.current_sha),
                })
                .await
                .unwrap();
        }
        let state = local.bisect_state().await.unwrap();
        assert!(state.finished);
        assert_eq!(state.first_bad, Some(bad));
        local
            .bisect_action(BisectRequest {
                op: BisectAction::Reset,
                good: None,
                bad: None,
                expected_head: None,
            })
            .await
            .unwrap();
        assert!(!local.bisect_state().await.unwrap().active);
        assert_eq!(git(dir.path(), &["rev-parse", "HEAD"]), original);
        assert_eq!(git(dir.path(), &["branch", "--show-current"]), "main");
    }
    #[tokio::test]
    async fn bisect_resumes_completed_logs_before_and_since_git_2_55() {
        let (dir, _) = fixture();
        let bad = git(dir.path(), &["rev-parse", "HEAD"]);
        // Adjacent endpoints complete immediately using real Git state. Replay
        // both upstream log spellings regardless of the test host's Git version.
        git(dir.path(), &["bisect", "start", "HEAD", "HEAD~1"]);
        let path = dir.path().join(".git/BISECT_LOG");
        let original = std::fs::read_to_string(&path).unwrap();
        let legacy = original.replace("# first 'bad' commit: [", "# first bad commit: [");
        assert!(legacy.contains(&format!("# first bad commit: [{bad}]")));
        for log in [
            legacy.clone(),
            legacy.replace("# first bad commit: [", "# first 'bad' commit: ["),
        ] {
            std::fs::write(&path, &log).unwrap();
            let resumed = LocalGit::new(dir.path());
            let state = resumed.bisect_state().await.unwrap();
            assert!(state.active);
            assert!(state.finished, "completion not recognized in {log}");
            assert_eq!(state.first_bad.as_deref(), Some(bad.as_str()));
            assert!(matches!(
                resumed
                    .bisect_action(BisectRequest {
                        op: BisectAction::Good,
                        good: None,
                        bad: None,
                        expected_head: Some(state.current_sha),
                    })
                    .await,
                Err(Error::Conflict(_))
            ));
        }
        git(dir.path(), &["bisect", "reset"]);
        assert!(
            !LocalGit::new(dir.path())
                .bisect_state()
                .await
                .unwrap()
                .finished
        );
    }

    #[tokio::test]
    async fn bisect_skipped_ambiguity_is_not_a_completed_result() {
        let (dir, local) = fixture();
        let start = local
            .bisect_action(BisectRequest {
                op: BisectAction::Start,
                good: Some("HEAD~2".into()),
                bad: Some("HEAD".into()),
                expected_head: None,
            })
            .await
            .unwrap();
        assert!(!start.finished);
        let skipped = local
            .bisect_action(BisectRequest {
                op: BisectAction::Skip,
                good: None,
                bad: None,
                expected_head: Some(start.current_sha),
            })
            .await
            .unwrap();
        assert!(!skipped.finished);
        let legacy = skipped.log.replace(
            "# possible first 'bad' commit: [",
            "# possible first bad commit: [",
        );
        assert!(legacy.contains("# possible first bad commit: ["));
        for log in [
            legacy.clone(),
            legacy.replace(
                "# possible first bad commit: [",
                "# possible first 'bad' commit: [",
            ),
        ] {
            std::fs::write(dir.path().join(".git/BISECT_LOG"), &log).unwrap();
            let resumed = LocalGit::new(dir.path()).bisect_state().await.unwrap();
            assert!(resumed.active);
            assert!(
                !resumed.finished,
                "ambiguous candidates marked complete: {log}"
            );
            assert_eq!(resumed.first_bad, None);
        }
    }

    #[tokio::test]
    async fn plan_rejects_duplicates_and_skip_advances_edit_stop() {
        let (_dir, local) = fixture();
        let mut plan = local.interactive_plan("HEAD~2").await.unwrap();
        plan.commits[1] = plan.commits[0].clone();
        assert!(local.start_interactive_rebase(plan).await.is_err());
        assert!(local.op_in_progress().await.is_none());
        let mut plan = local.interactive_plan("HEAD~2").await.unwrap();
        plan.commits[0].action = RebaseAction::Edit;
        local.start_interactive_rebase(plan).await.unwrap();
        local.skip_rebase().await.unwrap();
        assert!(local.op_in_progress().await.is_none());
    }

    /// Skipping at an `edit` stop hard-resets the tree; the user's
    /// in-progress edits survive as a listed backup stash.
    #[tokio::test]
    async fn skip_at_edit_stop_backs_up_in_progress_edits() {
        let (dir, local) = fixture();
        let mut plan = local.interactive_plan("HEAD~2").await.unwrap();
        plan.commits[0].action = RebaseAction::Edit;
        local.start_interactive_rebase(plan).await.unwrap();
        std::fs::write(dir.path().join("file0"), "half-done edit").unwrap();
        local.skip_rebase().await.unwrap();
        let kept = local.recovery_log(10, 0).await.unwrap();
        assert!(
            kept.iter()
                .any(|e| e.kept && e.subject.contains("before rebase skip")),
            "{kept:?}"
        );
        assert!(local.stash_list().await.unwrap().is_empty());
    }
    #[tokio::test]
    async fn bisect_counts_candidates_and_rejects_stale_marks() {
        let (_dir, local) = fixture();
        let state = local
            .bisect_action(BisectRequest {
                op: BisectAction::Start,
                good: Some("HEAD~4".into()),
                bad: Some("HEAD~1".into()),
                expected_head: None,
            })
            .await
            .unwrap();
        assert_eq!(state.remaining, Some(3));
        let before = state.current_sha;
        assert!(local
            .bisect_action(BisectRequest {
                op: BisectAction::Good,
                good: None,
                bad: None,
                expected_head: Some("stale".into())
            })
            .await
            .is_err());
        assert_eq!(local.bisect_state().await.unwrap().current_sha, before);
    }

    #[tokio::test]
    async fn recovery_operations_reject_dirty_tree_and_stale_marks() {
        let (dir, local) = fixture();
        let plan = local.interactive_plan("HEAD~2").await.unwrap();
        std::fs::write(dir.path().join("file0"), "uncommitted").unwrap();
        assert!(local.start_interactive_rebase(plan).await.is_err());
        assert!(local
            .bisect_action(BisectRequest {
                op: BisectAction::Start,
                good: Some("HEAD~4".into()),
                bad: Some("HEAD".into()),
                expected_head: None
            })
            .await
            .is_err());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("file0")).unwrap(),
            "uncommitted"
        );
    }
}
