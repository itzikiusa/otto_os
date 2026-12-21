//! Rebase, pull mode, remotes and commit signing (git batch WP5) — routes are merged into `crate::http::router`.
//!
//! Everything here is a repo-level *policy* the user was previously stuck with:
//! how a pull reconciles (merge / rebase / ff-only, defaulting to the repo's own
//! git config instead of a silent `--no-rebase`), which remotes exist, and
//! whether a commit is signed.

use std::sync::Arc;

use crate::transport::TransportCredential;
use std::collections::HashMap;

use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use otto_core::api::RepoStatusResp;
use otto_core::auth::AuthUser;
use otto_core::domain::WorkspaceRole;
use otto_core::{Error, Id, Result};
use serde::{Deserialize, Serialize};

use crate::http::{remote_lock, repo_ctx, repo_lock, ApiResult, GitCtx};
use crate::local::{validate_remote_url, LocalGit, PullOutcome, SpawnClass};

/// How `git pull` reconciles diverged history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PullMode {
    Merge,
    Rebase,
    FfOnly,
    /// `pull.rebase=merges`: a rebase that keeps local merge commits. Read
    /// from config only, and reported to the UI as `rebase` (G-211).
    #[serde(rename = "rebase", skip_deserializing)]
    RebaseMerges,
}

impl PullMode {
    /// The one flag this mode adds to `git pull` — an enum, so no caller string
    /// ever reaches the argv.
    fn flag(self) -> &'static str {
        match self {
            Self::Merge => "--no-rebase",
            Self::Rebase => "--rebase",
            Self::FfOnly => "--ff-only",
            Self::RebaseMerges => "--rebase=merges",
        }
    }
}

/// A `pull.rebase` / `branch.<name>.rebase` value that means "rebase": git's
/// boolean-true spellings plus `merges`/`interactive` (and their `m`/`i`).
fn is_rebase_value(v: &str) -> bool {
    let t = v.trim();
    t.eq_ignore_ascii_case("true")
        || t.eq_ignore_ascii_case("yes")
        || t.eq_ignore_ascii_case("on")
        || t == "1"
        || t.eq_ignore_ascii_case("merges")
        || t.eq_ignore_ascii_case("m")
        || t.eq_ignore_ascii_case("interactive")
        || t.eq_ignore_ascii_case("i")
}

/// What a rebase onto `onto` would replay, for the confirm dialog.
#[derive(Debug, Clone, Serialize)]
pub struct RebasePreview {
    pub commits: u64,
    pub onto_sha: String,
    /// Files the replay is predicted to conflict in (a merge-tree dry run of
    /// HEAD and `onto`), empty when clean or unknown (G-256).
    pub conflicted_files: Vec<String>,
    /// Set when the prediction could not run: "couldn't check", not "clean".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unknown: Option<String>,
}

/// One `git remote`, with any `user:password@` userinfo stripped from the URLs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RemoteInfo {
    pub name: String,
    pub fetch_url: String,
    pub push_url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteOp {
    Add,
    SetUrl,
    /// A separate push URL (`remote set-url --push`, G-206).
    SetPushUrl,
    /// `remote rename` to `new_name`; `branch.*.remote` follows (G-206).
    Rename,
    Remove,
}

/// `<git dir>/otto-autostash`: `<stash sha>\n<branch it came from>` (G-257).
const PARKED_AUTOSTASH: &str = "otto-autostash";
pub(crate) const PARKED_NOTE: &str = "The operation stopped with conflicts. Your uncommitted \
     changes are stashed and come back when you resolve and commit, or abort.";

/// `POST /repos/{id}/remote-check` (G-207): what `git ls-remote` said about
/// a URL — `result` is reachable | auth | not_found | unreachable | error.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct RemoteCheck {
    pub result: &'static str,
    pub message: String,
}

/// The kind of answer a failed `ls-remote` gave, from git's stderr.
pub(crate) fn classify_remote_check(ok: bool, stderr: &str) -> &'static str {
    let e = stderr.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| e.contains(w));
    // Git prints HTTP status codes as separate words. A URL can contain the
    // same digits in a port or repository name, even on connection failure.
    let status = |code: &str| e.split_ascii_whitespace().any(|word| word == code);
    if ok {
        "reachable"
    } else if has(&[
        "authentication failed",
        "could not read username",
        "terminal prompts disabled",
        "permission denied",
    ]) || status("403")
        || status("401")
    {
        "auth"
    } else if has(&["not found", "does not appear to be a git repository"]) || status("404") {
        "not_found"
    } else if has(&[
        "could not resolve host",
        "connection refused",
        "timed out",
        "network is unreachable",
    ]) {
        "unreachable"
    } else {
        "error"
    }
}

/// The repo's commit-signing configuration, so the WIP composer can pre-set its
/// toggle instead of guessing.
#[derive(Debug, Clone, Default, Serialize)]
pub struct CommitConfig {
    pub gpgsign: bool,
    /// `openpgp` | `ssh` | `x509`, or None when unset/unrecognised.
    pub format: Option<String>,
    pub signing_key: Option<String>,
    /// Who commits here (`user.name` / `user.email`, any scope); None = unset (G-140).
    pub user_name: Option<String>,
    pub user_email: Option<String>,
    /// `commit.template`'s text without `#` hints (≤ 64 KiB); the composer
    /// starts from it when empty (G-143).
    pub template: Option<String>,
}

/// `PUT /repos/{id}/commit-config`: this repository's commit identity.
#[derive(Debug, Deserialize)]
pub struct IdentityReq {
    pub user_name: String,
    pub user_email: String,
}

impl LocalGit {
    /// Rebase the current branch onto `onto`. A CONFLICTING rebase is a normal
    /// outcome (like [`LocalGit::cherry_pick`]): git leaves `rebase-merge` in
    /// place, `status()` reports `op_in_progress:"rebase"` with the conflicted
    /// paths, and the UI routes into the resolver. Starting one ON TOP of an
    /// unfinished operation is refused — git would too, with a worse message.
    pub async fn rebase(&self, onto: &str, auto_stash: bool) -> Result<()> {
        if let Some(op) = self.op_in_progress().await {
            return Err(Error::Conflict(format!(
                "a {} is already in progress — resolve its conflicts or abort it first",
                op.replace('_', "-")
            )));
        }
        Self::guard_ref(onto)?;
        let tip = self.rev_parse("HEAD").await?;
        self.keep_tips("rebase", &[("HEAD", &tip)]).await?;
        let mut args = vec!["rebase"];
        if auto_stash {
            args.push("--autostash");
        }
        args.push("--end-of-options");
        args.push(onto);
        self.op_conflict_as_result(&args).await
    }

    /// How many commits a rebase onto `onto` would replay, and what it would
    /// land on. Read-only (`rev-list --count`), so the confirm can be honest
    /// before anything is moved.
    pub async fn rebase_preview(&self, onto: &str) -> Result<RebasePreview> {
        Self::guard_ref(onto)?;
        let range = format!("{onto}..HEAD");
        let count = self
            .run_read(&["rev-list", "--count", "--end-of-options", &range, "--"])
            .await?;
        let onto_sha = self
            .run_read(&["rev-parse", "--verify", "--end-of-options", onto])
            .await?
            .trim()
            .to_string();
        let (conflicted_files, unknown) = match self.merge_preview("HEAD", &onto_sha, None).await {
            Ok(p) => (p.conflicted_files, p.unknown),
            Err(e) => (Vec::new(), Some(e.to_string())),
        };
        Ok(RebasePreview {
            commits: count.trim().parse().unwrap_or(0),
            onto_sha,
            conflicted_files,
            unknown,
        })
    }

    /// The pull mode the repo's OWN config asks for (`pull.rebase`, then
    /// `pull.ff`), so Otto's pull button stops silently overriding it. Read on
    /// every call — the config can change under us and one local `git config`
    /// spawn is cheaper than a stale policy.
    ///
    /// Git's own precedence: `branch.<current>.rebase` over `pull.rebase`, then
    /// `pull.ff`. A rebase value is any git boolean-true spelling (`yes`, `on`,
    /// `1` — they used to read as Merge) or `merges`/`interactive`. NOTE:
    /// `merges` is [`PullMode::RebaseMerges`], which keeps local merge commits.
    pub async fn pull_mode_default(&self) -> PullMode {
        self.pull_mode_config().await.unwrap_or(PullMode::Merge)
    }

    /// [`Self::pull_mode_default`], or None when neither `pull.rebase` (nor the
    /// branch's) nor `pull.ff` is set — git's own "divergent branches, specify
    /// how to reconcile" case, where the UI asks once (G-197).
    pub async fn pull_mode_config(&self) -> Option<PullMode> {
        let stamp = match crate::fast_cache::get_pull_mode_cached(self.path(), &self.git_bin) {
            Ok(hit) => return hit,
            Err(s) => s,
        };
        // The three keys in ONE config read, beside the branch lookup (it was
        // four spawns in a row). `--get-regexp` prints `key value`; the
        // last value wins, as with `--get`.
        let args = [
            "config",
            "--get-regexp",
            r"^(branch\..*\.rebase|pull\.rebase|pull\.ff)$",
        ];
        let (branch, cfg) = tokio::join!(
            self.current_branch(),
            self.run_raw_class(&args, &[], SpawnClass::LocalRead),
        );
        let cfg = match cfg {
            Ok((true, out, ..)) => out,
            _ => String::new(),
        };
        let get = |key: &str| {
            cfg.lines()
                .rev()
                .find_map(|l| match l.split_once(' ') {
                    Some((k, v)) => (k == key).then_some(v.trim()),
                    None => (l == key).then_some(""),
                })
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        };
        let branch_rebase = match branch {
            Ok(b) if b != "HEAD" && !b.is_empty() => get(&format!("branch.{b}.rebase")),
            _ => None,
        };
        let rebase = branch_rebase.or_else(|| get("pull.rebase"));
        let mode = if rebase.as_deref().is_some_and(is_rebase_value) {
            let merges = matches!(rebase.as_deref().map(str::trim), Some("merges" | "m"));
            Some(if merges {
                PullMode::RebaseMerges
            } else {
                PullMode::Rebase
            })
        } else {
            let ff = get("pull.ff");
            if ff.as_deref() == Some("only") {
                Some(PullMode::FfOnly)
            } else {
                (rebase.is_some() || ff.is_some()).then_some(PullMode::Merge)
            }
        };
        if let Some(s) = stamp {
            crate::fast_cache::put_pull_mode_cached(self.path(), &self.git_bin, s, mode);
        }
        mode
    }

    /// [`LocalGit::pull_outcome`] with an explicit mode. A conflicting
    /// reconcile is an OUTCOME, not a failure — for `--rebase` too, which is why
    /// the conflict test asks `op_in_progress()` (a stopped rebase leaves no
    /// `MERGE_HEAD`) instead of `is_merging()`.
    pub async fn pull_outcome_mode(
        &self,
        token: Option<TransportCredential>,
        mode: PullMode,
    ) -> Result<PullOutcome> {
        if matches!(mode, PullMode::Rebase | PullMode::RebaseMerges) {
            // A rebasing pull rewrites local commits: Recovery can undo it (G-213).
            if let Ok(tip) = self.rev_parse("HEAD").await {
                self.keep_tips("pull-rebase", &[("HEAD", &tip)]).await?;
            }
        }
        let (ok, stdout, stderr, code) = self.run_remote_raw(&["pull", mode.flag()], token).await?;
        let mut output = crate::local::strip_noise(&stdout);
        let err = crate::local::strip_noise(&stderr);
        if !err.is_empty() {
            if !output.is_empty() {
                output.push('\n');
            }
            output.push_str(&err);
        }
        if ok {
            return Ok(PullOutcome {
                output,
                conflicted_files: Vec::new(),
            });
        }
        let conflicted = self.conflicted_paths().await.unwrap_or_default();
        let combined = format!("{stdout}\n{stderr}");
        let is_conflict = !conflicted.is_empty()
            && (combined.contains("CONFLICT")
                || combined.contains("Automatic merge failed")
                || self.op_in_progress().await.is_some());
        if is_conflict {
            return Ok(PullOutcome {
                output,
                conflicted_files: conflicted,
            });
        }
        // `--ff-only` on a diverged branch ("Not possible to fast-forward") is a
        // 409 via `local_refusal`, not a 502: nothing is wrong with the remote.
        Err(crate::local::upstream_err(&stderr, &stdout, code))
    }

    /// Pull with an explicit [`PullMode`]: stash → pull → pop
    /// around a dirty tree. A pull that stops with CONFLICTS leaves the changes
    /// stashed (popping onto a half-merged tree would bury them); a refused pull
    /// pops them straight back so the tree is exactly as it was.
    pub async fn pull_autostash_mode(
        &self,
        token: Option<TransportCredential>,
        mode: PullMode,
    ) -> Result<(PullOutcome, Option<String>)> {
        let dirty = !self
            .run(&[
                "status",
                "--porcelain",
                crate::local::STATUS_IGNORE_SUBMODULES,
            ])
            .await?
            .trim()
            .is_empty();
        if !dirty {
            return Ok((self.pull_outcome_mode(token, mode).await?, None));
        }
        let sha = self.stash_save_sha().await?;
        match self.pull_outcome_mode(token, mode).await {
            Ok(out) if out.conflicted_files.is_empty() => {
                let note = self.pop_after_merge(&sha).await;
                Ok((out, note))
            }
            Ok(out) => {
                let origin = self.head_label().await.unwrap_or_default();
                self.park_autostash(&sha, &origin).await;
                Ok((out, Some(PARKED_NOTE.into())))
            }
            Err(e) => {
                // The refused pull never touched the tree — restore it (by
                // SHA), or say where the changes are if that fails.
                let origin = self.head_label().await.unwrap_or_default();
                Err(self.restore_autostash(e, &sha, &origin).await)
            }
        }
    }

    /// Remember an auto-stash parked because its pull or merge stopped on
    /// conflicts, so merge/commit or merge/abort brings it back (G-257).
    pub(crate) async fn park_autostash(&self, sha: &str, origin: &str) {
        if let Some(gd) = self.git_dir().await {
            let path = gd.join(PARKED_AUTOSTASH);
            let body = format!("{sha}\n{origin}");
            if let Err(e) = otto_core::fs_atomic::write_atomic_async(&path, body.as_bytes()).await {
                tracing::warn!(path = %path.display(), error = %e, "git: failed to persist parked autostash");
            }
        }
    }

    /// Restore a parked auto-stash once the stopped operation ended: after an
    /// abort, back on the branch it was taken from. A conflicting or failed
    /// restore keeps the stash and says so.
    pub(crate) async fn restore_parked(&self, abort: bool) -> Option<String> {
        let path = self.git_dir().await?.join(PARKED_AUTOSTASH);
        let text = tokio::fs::read_to_string(&path).await.ok()?;
        let _ = tokio::fs::remove_file(&path).await;
        let (sha, origin) = text.split_once('\n')?;
        if abort && self.head_label().await.as_deref() != Some(origin) {
            if let Err(e) = self.checkout(origin, false).await {
                return Some(format!(
                    "couldn't switch back to {origin} ({e}) — your uncommitted changes stay in \
                     `git stash list` (stash {})",
                    &sha[..sha.floor_char_boundary(12)]
                ));
            }
        }
        self.pop_after_merge(sha).await
    }

    /// `git remote -v` → one entry per remote, userinfo stripped.
    pub async fn remotes(&self) -> Result<Vec<RemoteInfo>> {
        Ok(parse_remotes(&self.run_read(&["remote", "-v"]).await?))
    }

    /// Add / re-point / remove a remote. Both positional values are validated
    /// before the spawn (neither can begin with `-`), so `git remote` can never
    /// read one as an option.
    pub async fn remote_op(
        &self,
        op: RemoteOp,
        name: &str,
        url: Option<&str>,
    ) -> Result<Vec<RemoteInfo>> {
        validate_remote_name(name)?;
        Self::guard_ref(name)?;
        match op {
            RemoteOp::Add | RemoteOp::SetUrl | RemoteOp::SetPushUrl => {
                let url = url
                    .map(str::trim)
                    .filter(|u| !u.is_empty())
                    .ok_or_else(|| {
                        Error::Invalid("a url is required to add or re-point a remote".into())
                    })?;
                validate_remote_url(url)?;
                let args: &[&str] = match op {
                    RemoteOp::Add => &["remote", "add"],
                    RemoteOp::SetUrl => &["remote", "set-url"],
                    _ => &["remote", "set-url", "--push"],
                };
                self.run(&[args, &["--end-of-options", name, url]].concat())
                    .await?;
            }
            RemoteOp::Rename => {
                return Err(Error::Invalid("a rename needs new_name".into()));
            }
            RemoteOp::Remove => {
                self.run(&["remote", "remove", "--end-of-options", name])
                    .await?;
            }
        }
        self.remotes().await
    }

    /// Rename a remote (G-206); git moves its tracking refs and every
    /// `branch.*.remote` that named it.
    pub async fn remote_rename(&self, name: &str, new_name: &str) -> Result<Vec<RemoteInfo>> {
        for n in [name, new_name] {
            validate_remote_name(n)?;
            Self::guard_ref(n)?;
        }
        self.run(&["remote", "rename", "--end-of-options", name, new_name])
            .await?;
        self.remotes().await
    }

    /// Test a URL before adding it (G-207): a non-prompting `ls-remote`,
    /// at most 20 s; the message is git's last stderr line, userinfo stripped.
    pub async fn remote_check(&self, url: &str) -> Result<RemoteCheck> {
        let url = url.trim();
        validate_remote_url(url)?;
        let args = ["ls-remote", "--end-of-options", url, "HEAD"];
        // The repo's own `url.*.insteadOf` could rewrite the checked URL onto
        // a local transport; only the network ones clone accepts may run.
        let allow = [("GIT_ALLOW_PROTOCOL".into(), "http:https:ssh:git".into())];
        let run = self.run_raw_class(&args, &allow, SpawnClass::Remote);
        let Ok(out) = tokio::time::timeout(std::time::Duration::from_secs(20), run).await else {
            return Ok(RemoteCheck {
                result: "unreachable",
                message: "No answer within 20 s".into(),
            });
        };
        let (ok, _, stderr, _) = out?;
        let last = stderr
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("");
        Ok(RemoteCheck {
            result: classify_remote_check(ok, &stderr),
            message: last
                .split(' ')
                .map(|w| {
                    if w.contains("://") {
                        crate::local::strip_url_userinfo(w)
                    } else {
                        w.to_string()
                    }
                })
                .collect::<Vec<_>>()
                .join(" ")
                .trim()
                .to_string(),
        })
    }

    /// [`LocalGit::commit`] plus an explicit signing choice: `Some(true)` → `-S`,
    /// `Some(false)` → `--no-gpg-sign`, `None` → whatever `commit.gpgsign` says.
    /// Amending with an EMPTY message keeps the previous message.
    pub async fn commit_signed(
        &self,
        message: &str,
        amend: bool,
        sign: Option<bool>,
    ) -> Result<String> {
        let mut args: Vec<&str> = Vec::new();
        if message.trim().is_empty() {
            if !amend {
                return Err(Error::Invalid("empty commit message".into()));
            }
            args.extend(["commit", "--amend", "--no-edit"]);
        } else {
            args.extend(["commit", "-m", message]);
            if amend {
                args.push("--amend");
            }
        }
        match sign {
            Some(true) => args.push("-S"),
            Some(false) => args.push("--no-gpg-sign"),
            None => {}
        }
        if amend {
            let tip = self.rev_parse("HEAD").await?;
            self.keep_tips("amend", &[("HEAD", &tip)]).await?;
        }
        let (ok, out, err, code) = self.run_raw_retry_lock(&args).await?;
        if !ok {
            return Err(crate::local::local_write_err(&err, &out, code, "commit"));
        }
        let sha = self.run(&["rev-parse", "HEAD"]).await?;
        Ok(sha.trim().to_string())
    }

    /// The repo's signing config (`commit.gpgsign`, `gpg.format`,
    /// `user.signingkey`), read in ONE `git2` open.
    pub async fn commit_config(&self) -> CommitConfig {
        crate::plumbing::commit_config(self.path().to_path_buf()).await
    }

    /// Write `user.name` / `user.email` to this repository's own config.
    pub async fn set_identity(&self, name: &str, email: &str) -> Result<()> {
        for (key, value) in [("user.name", name), ("user.email", email)] {
            let value = value.trim();
            if value.is_empty() || value.starts_with('-') || value.contains(['\n', '\r', '<', '>'])
            {
                return Err(Error::Invalid(format!(
                    "{key} must be one line without < or >"
                )));
            }
            self.run(&["config", "--local", key, value]).await?;
        }
        Ok(())
    }
}

/// `git remote -v` lines: `<name>\t<url> (fetch|push)`, two per remote.
fn parse_remotes(out: &str) -> Vec<RemoteInfo> {
    let mut order: Vec<String> = Vec::new();
    let mut map: HashMap<String, RemoteInfo> = HashMap::new();
    for line in out.lines() {
        let Some((name, rest)) = line.trim_end().split_once('\t') else {
            continue;
        };
        let (url, kind) = match rest.rsplit_once(' ') {
            Some((u, k)) => (u, k.trim_matches(['(', ')'])),
            None => (rest, "fetch"),
        };
        let url = crate::local::strip_url_userinfo(url.trim());
        let entry = map.entry(name.to_string()).or_insert_with(|| {
            order.push(name.to_string());
            RemoteInfo {
                name: name.to_string(),
                fetch_url: String::new(),
                push_url: String::new(),
            }
        });
        if kind == "push" {
            entry.push_url = url;
        } else {
            entry.fetch_url = url;
        }
    }
    order.into_iter().filter_map(|n| map.remove(&n)).collect()
}

/// A remote name is a ref component (`refs/remotes/<name>/…`): it must not begin
/// with `-` (argv smuggling) and must stay inside git's own legal set.
fn validate_remote_name(name: &str) -> Result<()> {
    let ok = name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '-'));
    if !ok {
        return Err(Error::Invalid(format!(
            "invalid remote name '{name}' — use letters, digits, then any of . _ / -"
        )));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Routes
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct RebaseReq {
    onto: String,
    #[serde(default)]
    auto_stash: bool,
}

async fn repo_rebase(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<RebaseReq>,
) -> ApiResult<Json<RepoStatusResp>> {
    let lock = repo_lock(&id);
    let _g = lock.lock().await;
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    git.rebase(&req.onto, req.auto_stash).await?;
    // A conflicting rebase is a normal 200 — the status carries
    // `op_in_progress:"rebase"` + the unmerged paths for the resolver.
    crate::http::status_after_release(&id, &git, _g).await
}

#[derive(Deserialize)]
struct RebasePreviewQuery {
    onto: String,
}

async fn repo_rebase_preview(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<RebasePreviewQuery>,
) -> ApiResult<Json<RebasePreview>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    Ok(Json(git.rebase_preview(&q.onto).await?))
}

async fn repo_pull_mode(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<serde_json::Value>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    let configured = git.pull_mode_config().await;
    Ok(Json(serde_json::json!({
        "mode": configured.unwrap_or(PullMode::Merge),
        "configured": configured.is_some(),
    })))
}

async fn repo_remotes(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<Vec<RemoteInfo>>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    Ok(Json(git.remotes().await?))
}

#[derive(Deserialize)]
struct RemoteOpReq {
    op: RemoteOp,
    name: String,
    #[serde(default)]
    url: Option<String>,
    /// The new name for `op: "rename"`.
    #[serde(default)]
    new_name: Option<String>,
}

#[derive(Deserialize)]
struct RemoteCheckReq {
    url: String,
}

/// G-207: test a URL before adding it as a remote.
async fn repo_remote_check(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<RemoteCheckReq>,
) -> ApiResult<Json<RemoteCheck>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    Ok(Json(git.remote_check(&req.url).await?))
}

async fn repo_remote_op(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<RemoteOpReq>,
) -> ApiResult<Json<Vec<RemoteInfo>>> {
    let lock = repo_lock(&id);
    let _g = lock.lock().await;
    // Renaming/removing a remote rewrites `refs/remotes/<name>/*`: never
    // under a push or fetch that is writing them (order: repo → remote).
    let rlock = remote_lock(&id);
    let _rg = rlock.lock().await;
    let (repo, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    let remotes = match (req.op, req.new_name.as_deref()) {
        (RemoteOp::Rename, Some(new)) => git.remote_rename(&req.name, new.trim()).await?,
        _ => git.remote_op(req.op, &req.name, req.url.as_deref()).await?,
    };
    if req.name == "origin" || req.new_name.as_deref() == Some("origin") {
        crate::http::refresh_remote(&s, repo).await?;
    }
    Ok(Json(remotes))
}

async fn repo_commit_config(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<CommitConfig>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    Ok(Json(git.commit_config().await))
}

/// Set `user.name` / `user.email` in this repository's own config (G-140).
async fn repo_set_identity(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<IdentityReq>,
) -> ApiResult<Json<CommitConfig>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    git.set_identity(&req.user_name, &req.user_email).await?;
    Ok(Json(git.commit_config().await))
}

/// Routes owned by this module (merged into `crate::http::router`).
pub fn router() -> Router<Arc<dyn GitCtx>> {
    Router::new()
        .route("/repos/{id}/rebase", post(repo_rebase))
        .route("/repos/{id}/rebase-preview", get(repo_rebase_preview))
        .route("/repos/{id}/pull-mode", get(repo_pull_mode))
        .route(
            "/repos/{id}/remotes",
            get(repo_remotes).post(repo_remote_op),
        )
        .route("/repos/{id}/remote-check", post(repo_remote_check))
        .route(
            "/repos/{id}/commit-config",
            get(repo_commit_config).put(repo_set_identity),
        )
}

impl LocalGit {
    /// `git diff -M <base>...<head>` — what branch `head` changes relative to
    /// its merge-base with `base` — held to its first `max` bytes (git is
    /// killed there; `bool` = cut). Unlike [`LocalGit::diff_text_capped`] it
    /// never looks at the checked-out HEAD or the working tree: drafting a PR
    /// for a branch that isn't checked out must describe THAT branch.
    pub async fn range_diff_text_capped(
        &self,
        base: &str,
        head: &str,
        max: usize,
    ) -> Result<(String, bool)> {
        self.range_diff_text_capped_paths(base, head, max, None)
            .await
    }

    /// Like [`Self::range_diff_text_capped`], optionally restricting git's diff
    /// to `paths` BEFORE applying the `max`-byte cap so oversized omitted files
    /// cannot starve included files (OT-14.27).
    pub async fn range_diff_text_capped_paths(
        &self,
        base: &str,
        head: &str,
        max: usize,
        paths: Option<&[String]>,
    ) -> Result<(String, bool)> {
        Self::guard_ref(base)?;
        Self::guard_ref(head)?;
        if !self.verify_commit_ref(head).await {
            return Err(Error::Invalid(format!("unknown source branch '{head}'")));
        }
        let range = format!("{base}...{head}");
        let mut cmd = crate::local::GitCmd::diff("diff")
            .args(["-M", "--end-of-options", range.as_str()])
            .truncate_stdout(max);
        if let Some(ps) = paths.filter(|p| !p.is_empty()) {
            for p in ps {
                Self::guard_path(p)?;
            }
            cmd = cmd.paths(ps.iter().map(String::as_str));
        } else {
            cmd = cmd.args(["--"]);
        }
        let (out, cut) = self.exec_truncated(&cmd, None).await?;
        Ok((String::from_utf8_lossy(&out).into_owned(), cut))
    }

    /// List all changed paths in `base...head` (`git diff --name-only`).
    pub async fn range_diff_paths(&self, base: &str, head: &str) -> Result<Vec<String>> {
        Self::guard_ref(base)?;
        Self::guard_ref(head)?;
        if !self.verify_commit_ref(head).await {
            return Err(Error::Invalid(format!("unknown source branch '{head}'")));
        }
        let range = format!("{base}...{head}");
        let raw = self
            .run_read(&["diff", "--no-ext-diff", "--name-only", &range, "--"])
            .await?;
        Ok(raw
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(ToOwned::to_owned)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use otto_core::api::LocalMergeStrategy;
    use std::path::{Path as FsPath, PathBuf};

    /// Run `git` synchronously for fixture setup.
    fn sh_git(dir: &FsPath, args: &[&str]) {
        let out = std::process::Command::new("git")
            .current_dir(dir)
            .env("GIT_TERMINAL_PROMPT", "0")
            .args(args)
            .output()
            .expect("spawn git");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn write(dir: &FsPath, rel: &str, content: &str) {
        let p = dir.join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(p, content).unwrap();
    }

    fn init_repo(dir: &FsPath) {
        std::fs::create_dir_all(dir).unwrap();
        sh_git(dir, &["init", "-b", "main"]);
        sh_git(dir, &["config", "user.email", "otto@test.local"]);
        sh_git(dir, &["config", "user.name", "Otto Test"]);
        sh_git(dir, &["config", "commit.gpgsign", "false"]);
    }

    /// One repo with a single commit.
    fn repo() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("repo");
        init_repo(&dir);
        write(&dir, "a.txt", "one\n");
        sh_git(&dir, &["add", "."]);
        sh_git(&dir, &["commit", "-m", "init"]);
        (tmp, dir)
    }

    /// S15-04: a PR draft for a branch that is NOT checked out diffs
    /// merge-base(base, head)..head — never the checked-out branch's changes
    /// or the dirty worktree.
    #[tokio::test]
    async fn range_diff_describes_the_named_head_not_the_checkout() {
        let (_tmp, dir) = repo();
        sh_git(&dir, &["checkout", "-b", "feature-x"]);
        write(&dir, "feature.txt", "feature work\n");
        sh_git(&dir, &["add", "."]);
        sh_git(&dir, &["commit", "-m", "feature"]);
        sh_git(&dir, &["checkout", "main"]);
        sh_git(&dir, &["checkout", "-b", "develop"]);
        write(&dir, "develop.txt", "develop work\n");
        sh_git(&dir, &["add", "."]);
        sh_git(&dir, &["commit", "-m", "develop"]);
        write(&dir, "a.txt", "dirty\n");

        let git = LocalGit::new(&dir);
        let (diff, cut) = git
            .range_diff_text_capped("main", "feature-x", 1 << 20)
            .await
            .unwrap();
        assert!(!cut);
        assert!(diff.contains("feature.txt"), "{diff}");
        assert!(
            !diff.contains("develop.txt"),
            "checked-out branch leaked: {diff}"
        );
        assert!(!diff.contains("dirty"), "worktree leaked: {diff}");
        let err = git
            .range_diff_text_capped("main", "nope", 1 << 20)
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Invalid(_)), "{err:?}");
        assert!(git
            .range_diff_text_capped("main", "--output=/tmp/x", 1 << 20)
            .await
            .is_err());
    }

    /// A bare "origin" + a clone of it, both with the test identity.
    fn clone_with_origin() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let origin = tmp.path().join("origin.git");
        std::fs::create_dir(&origin).unwrap();
        sh_git(&origin, &["init", "--bare", "-b", "main"]);

        let seed = tmp.path().join("seed");
        init_repo(&seed);
        write(&seed, "shared.txt", "line1\nline2\nline3\n");
        sh_git(&seed, &["add", "."]);
        sh_git(&seed, &["commit", "-m", "init"]);
        sh_git(
            &seed,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        sh_git(&seed, &["push", "-u", "origin", "main"]);

        let dir = tmp.path().join("work");
        sh_git(
            tmp.path(),
            &["clone", origin.to_str().unwrap(), dir.to_str().unwrap()],
        );
        sh_git(&dir, &["config", "user.email", "otto@test.local"]);
        sh_git(&dir, &["config", "user.name", "Otto Test"]);
        sh_git(&dir, &["config", "commit.gpgsign", "false"]);
        (tmp, dir, seed)
    }

    /// A rebase that conflicts is an OUTCOME: the status carries
    /// `op_in_progress:"rebase"` with the unmerged paths, and the existing
    /// merge-abort lifecycle clears it.
    #[tokio::test]
    async fn rebase_conflict_lands_as_op_in_progress() {
        let (_tmp, dir) = repo();
        write(&dir, "conf.txt", "base\n");
        sh_git(&dir, &["add", "."]);
        sh_git(&dir, &["commit", "-m", "base"]);
        sh_git(&dir, &["checkout", "-b", "topic"]);
        write(&dir, "conf.txt", "topic\n");
        sh_git(&dir, &["commit", "-am", "topic edit"]);
        sh_git(&dir, &["checkout", "main"]);
        write(&dir, "conf.txt", "main\n");
        sh_git(&dir, &["commit", "-am", "main edit"]);
        sh_git(&dir, &["checkout", "topic"]);

        let git = LocalGit::new(&dir);
        git.rebase("main", false)
            .await
            .expect("a conflicting rebase is an outcome, not an error");
        let st = git.status().await.unwrap();
        assert_eq!(st.op_in_progress.as_deref(), Some("rebase"));
        assert!(st
            .changes
            .iter()
            .any(|c| c.path == "conf.txt" && c.kind == "conflicted"));

        git.merge_abort().await.unwrap();
        assert!(git.op_in_progress().await.is_none(), "abort clears it");
    }

    /// Starting a rebase on top of an unfinished merge is a 409, not a worse
    /// git message halfway through.
    #[tokio::test]
    async fn rebase_refused_during_merge() {
        let (_tmp, dir) = repo();
        sh_git(&dir, &["checkout", "-b", "topic"]);
        write(&dir, "a.txt", "topic\n");
        sh_git(&dir, &["commit", "-am", "topic edit"]);
        sh_git(&dir, &["checkout", "main"]);
        write(&dir, "a.txt", "main\n");
        sh_git(&dir, &["commit", "-am", "main edit"]);
        // Leave a conflicted merge in progress.
        let git = LocalGit::new(&dir);
        let _ = git
            .merge_branch("topic", "main", LocalMergeStrategy::MergeCommit, false)
            .await;
        assert_eq!(git.op_in_progress().await, Some("merge"));

        let err = git.rebase("topic", false).await.expect_err("refused");
        assert!(matches!(err, Error::Conflict(_)), "got {err:?}");
        assert!(
            matches!(&err, Error::Conflict(m) if m.contains("merge is already in progress")),
            "message names the op: {err:?}"
        );
    }

    /// The pull mode comes from the repo's own config, not from Otto.
    #[tokio::test]
    async fn pull_mode_default_reads_config() {
        let (_tmp, dir) = repo();
        let git = LocalGit::new(&dir);
        assert_eq!(git.pull_mode_default().await, PullMode::Merge);

        sh_git(&dir, &["config", "pull.ff", "only"]);
        assert_eq!(git.pull_mode_default().await, PullMode::FfOnly);

        // pull.rebase wins over pull.ff (git applies it first too).
        sh_git(&dir, &["config", "pull.rebase", "true"]);
        assert_eq!(git.pull_mode_default().await, PullMode::Rebase);
        sh_git(&dir, &["config", "pull.rebase", "false"]);
        assert_eq!(git.pull_mode_default().await, PullMode::FfOnly);

        // Every git boolean-true spelling means rebase, not merge.
        for v in ["yes", "on", "1"] {
            sh_git(&dir, &["config", "pull.rebase", v]);
            assert_eq!(git.pull_mode_default().await, PullMode::Rebase, "{v}");
        }
        sh_git(&dir, &["config", "pull.rebase", "merges"]);
        assert_eq!(git.pull_mode_default().await, PullMode::RebaseMerges);
        sh_git(&dir, &["config", "pull.rebase", "true"]);
        // The current branch's own setting outranks pull.rebase.
        sh_git(&dir, &["config", "branch.main.rebase", "false"]);
        assert_eq!(git.pull_mode_default().await, PullMode::FfOnly);
        sh_git(&dir, &["config", "pull.rebase", "false"]);
        sh_git(&dir, &["config", "branch.main.rebase", "true"]);
        assert_eq!(git.pull_mode_default().await, PullMode::Rebase);
    }

    /// G-197: nothing configured is None (the UI asks); `pull.rebase=false` or
    /// any `pull.ff` is an explicit merge.
    #[tokio::test]
    async fn pull_mode_config_tells_unset_from_merge() {
        let (_tmp, dir) = repo();
        let git = LocalGit::new(&dir);
        assert_eq!(git.pull_mode_config().await, None);
        sh_git(&dir, &["config", "pull.rebase", "false"]);
        assert_eq!(git.pull_mode_config().await, Some(PullMode::Merge));
        sh_git(&dir, &["config", "--unset", "pull.rebase"]);
        sh_git(&dir, &["config", "pull.ff", "true"]);
        assert_eq!(git.pull_mode_config().await, Some(PullMode::Merge));
    }

    /// G-211: with `pull.rebase=merges` a pull keeps the local merge commit
    /// (a plain `--rebase` flattened it), and the UI still reads "rebase".
    #[tokio::test]
    async fn pull_rebase_merges_keeps_local_merge_commits() {
        let (_tmp, dir, seed) = clone_with_origin();
        write(&seed, "up.txt", "upstream\n");
        sh_git(&seed, &["add", "."]);
        sh_git(&seed, &["commit", "-m", "upstream work"]);
        sh_git(&seed, &["push", "origin", "main"]);
        sh_git(&dir, &["checkout", "-q", "-b", "side"]);
        write(&dir, "side.txt", "side\n");
        sh_git(&dir, &["add", "."]);
        sh_git(&dir, &["commit", "-m", "side"]);
        sh_git(&dir, &["checkout", "-q", "main"]);
        write(&dir, "main.txt", "main\n");
        sh_git(&dir, &["add", "."]);
        sh_git(&dir, &["commit", "-m", "main"]);
        sh_git(
            &dir,
            &["merge", "--no-ff", "-q", "-m", "merge side", "side"],
        );
        sh_git(&dir, &["config", "pull.rebase", "merges"]);
        let git = LocalGit::new(&dir);
        let mode = git.pull_mode_default().await;
        assert_eq!(serde_json::to_value(mode).unwrap(), "rebase");
        git.pull_outcome_mode(None, mode).await.unwrap();
        let merges = git
            .run(&["rev-list", "--merges", "--count", "origin/main..HEAD"])
            .await
            .unwrap();
        assert_eq!(merges.trim(), "1", "the local merge commit survives");
        assert!(dir.join("up.txt").exists());
    }

    /// G-213: a rebasing pull keeps the old tip, and resetting to it undoes
    /// the pull exactly (HEAD and tree).
    #[tokio::test]
    async fn rebasing_pull_can_be_undone_from_the_kept_tip() {
        let (_tmp, dir, seed) = clone_with_origin();
        write(&seed, "up.txt", "upstream\n");
        sh_git(&seed, &["add", "."]);
        sh_git(&seed, &["commit", "-m", "upstream work"]);
        sh_git(&seed, &["push", "origin", "main"]);
        write(&dir, "mine.txt", "mine\n");
        sh_git(&dir, &["add", "."]);
        sh_git(&dir, &["commit", "-m", "local work"]);
        let git = LocalGit::new(&dir);
        let before = git.rev_parse("HEAD").await.unwrap();
        git.pull_outcome_mode(None, PullMode::Rebase).await.unwrap();
        assert_ne!(git.rev_parse("HEAD").await.unwrap(), before);
        let kept = git
            .run(&[
                "for-each-ref",
                "--format=%(objectname)",
                "refs/otto/recovery/pull-rebase/",
            ])
            .await
            .unwrap();
        assert_eq!(kept.trim(), before);
        git.reset_to(kept.trim(), "hard", None, None).await.unwrap();
        assert_eq!(git.rev_parse("HEAD").await.unwrap(), before);
        assert!(!dir.join("up.txt").exists() && dir.join("mine.txt").exists());
    }

    /// `--ff-only` on a DIVERGED branch is the caller's choice of mode failing,
    /// not a provider outage: 409 with git's own line, and nothing started.
    #[tokio::test]
    async fn pull_ff_only_diverged_is_409() {
        let (_tmp, dir, seed) = clone_with_origin();
        write(&seed, "shared.txt", "line1\nUPSTREAM\nline3\n");
        sh_git(&seed, &["commit", "-am", "upstream work"]);
        sh_git(&seed, &["push", "origin", "main"]);
        write(&dir, "shared.txt", "line1\nLOCAL\nline3\n");
        sh_git(&dir, &["commit", "-am", "local work"]);

        let git = LocalGit::new(&dir);
        let err = git
            .pull_outcome_mode(None, PullMode::FfOnly)
            .await
            .expect_err("ff-only cannot reconcile a diverged branch");
        assert!(matches!(err, Error::Conflict(_)), "got {err:?}");
        assert!(git.op_in_progress().await.is_none(), "nothing was started");
    }

    /// `--rebase` replays the local commit on top of the fetched tip: no merge
    /// commit, and the local work is last.
    #[tokio::test]
    async fn pull_rebase_mode_replays_local_commit() {
        let (_tmp, dir, seed) = clone_with_origin();
        write(&seed, "upstream.txt", "from upstream\n");
        sh_git(&seed, &["add", "."]);
        sh_git(&seed, &["commit", "-m", "upstream work"]);
        sh_git(&seed, &["push", "origin", "main"]);
        write(&dir, "local.txt", "from local\n");
        sh_git(&dir, &["add", "."]);
        sh_git(&dir, &["commit", "-m", "local work"]);

        let git = LocalGit::new(&dir);
        let out = git
            .pull_outcome_mode(None, PullMode::Rebase)
            .await
            .expect("rebase pull");
        assert!(out.conflicted_files.is_empty());

        let log = git
            .run(&["log", "--pretty=%s%x1f%P", "-n", "3"])
            .await
            .unwrap();
        let rows: Vec<&str> = log.lines().collect();
        assert!(
            rows[0].starts_with("local work"),
            "local work ends on top: {log}"
        );
        assert!(
            rows.iter().all(|r| r
                .split('\u{1f}')
                .nth(1)
                .unwrap_or("")
                .split_whitespace()
                .count()
                <= 1),
            "no merge commit was created: {log}"
        );
    }

    /// Neither an option-like URL, an unsupported scheme, nor a `-`-leading name
    /// reaches `git remote`.
    #[tokio::test]
    async fn remote_add_rejects_bad_url_and_name() {
        let (_tmp, dir) = repo();
        let git = LocalGit::new(&dir);

        for bad in [
            "--upload-pack=touch /tmp/pwn",
            "file:///etc/passwd",
            "/etc/passwd",
            "https://exa mple.com/x.git",
            "",
        ] {
            let err = git
                .remote_op(RemoteOp::Add, "up", Some(bad))
                .await
                .expect_err("an unusable url must never reach git remote");
            assert!(matches!(err, Error::Invalid(_)), "{bad}: got {err:?}");
        }
        for bad in ["--config", "-up", "up stream", "up;rm"] {
            let err = git
                .remote_op(RemoteOp::Add, bad, Some("https://example.com/x.git"))
                .await
                .expect_err("bad name");
            assert!(matches!(err, Error::Invalid(_)), "{bad}: got {err:?}");
        }
        // Add without a url is a 400, not a half-run `git remote add`.
        assert!(matches!(
            git.remote_op(RemoteOp::Add, "up", None).await,
            Err(Error::Invalid(_))
        ));
        assert!(git.remotes().await.unwrap().is_empty(), "nothing was added");

        // The happy path still works, and scp-like URLs are accepted.
        let remotes = git
            .remote_op(RemoteOp::Add, "up", Some("git@example.com:otto/x.git"))
            .await
            .unwrap();
        assert_eq!(remotes.len(), 1);
        assert_eq!(remotes[0].fetch_url, "git@example.com:otto/x.git");
    }

    /// G-206: a rename carries the tracking branches' `branch.*.remote`, and a
    /// push URL is set apart from the fetch URL.
    #[tokio::test]
    async fn remote_rename_moves_tracking_config_and_push_url_is_separate() {
        let (_tmp, dir) = repo();
        sh_git(
            &dir,
            &["remote", "add", "origin", "https://example.com/otto/x.git"],
        );
        sh_git(&dir, &["config", "branch.main.remote", "origin"]);
        sh_git(&dir, &["config", "branch.main.merge", "refs/heads/main"]);
        let git = LocalGit::new(&dir);
        let remotes = git.remote_rename("origin", "upstream").await.unwrap();
        assert_eq!(remotes[0].name, "upstream");
        let cfg = git.run(&["config", "branch.main.remote"]).await.unwrap();
        assert_eq!(cfg.trim(), "upstream");
        let remotes = git
            .remote_op(
                RemoteOp::SetPushUrl,
                "upstream",
                Some("git@example.com:me/x.git"),
            )
            .await
            .unwrap();
        assert_eq!(remotes[0].fetch_url, "https://example.com/otto/x.git");
        assert_eq!(remotes[0].push_url, "git@example.com:me/x.git");
        assert!(matches!(
            git.remote_rename("upstream", "-x").await,
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            git.remote_op(RemoteOp::Rename, "upstream", None).await,
            Err(Error::Invalid(_))
        ));
    }

    #[test]
    fn remote_check_distinguishes_status_codes_from_url_digits() {
        for port in [40159, 40310, 40400] {
            let url = format!("http://127.0.0.1:{port}/otto/x.git/");
            let classify = |message: &str| {
                classify_remote_check(
                    false,
                    &format!("fatal: unable to access '{url}': {message}"),
                )
            };
            assert_eq!(classify("Connection refused"), "unreachable");
            assert_eq!(classify("The requested URL returned error: 401"), "auth");
            assert_eq!(classify("The requested URL returned error: 403"), "auth");
            assert_eq!(
                classify("The requested URL returned error: 404"),
                "not_found"
            );
            assert_eq!(
                classify_remote_check(false, &format!("fatal: repository '{url}' not found")),
                "not_found"
            );
        }
    }

    /// G-207: Test connection names what went wrong, from a fixture HTTP
    /// server answering 404 or 401 (no credential helper, no prompt).
    #[tokio::test]
    async fn remote_check_reports_not_found_and_auth_required() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (_tmp, dir) = repo();
        sh_git(&dir, &["config", "credential.helper", ""]);
        let git = LocalGit::new(&dir);
        for (status, want) in [("404 Not Found", "not_found"), ("401 Unauthorized", "auth")] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let reply = format!(
                "HTTP/1.1 {status}\r\nWWW-Authenticate: Basic realm=\"x\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let server = tokio::spawn(async move {
                while let Ok((mut s, _)) = listener.accept().await {
                    let mut buf = [0u8; 4096];
                    let _ = s.read(&mut buf).await;
                    let _ = s.write_all(reply.as_bytes()).await;
                }
            });
            let url = format!("http://127.0.0.1:{port}/otto/x.git");
            let r = git.remote_check(&url).await.unwrap();
            server.abort();
            assert_eq!(r.result, want, "{status}: {r:?}");
        }
        assert!(matches!(
            git.remote_check("file:///etc").await,
            Err(Error::Invalid(_))
        ));
        assert_eq!(classify_remote_check(true, ""), "reachable");
        assert_eq!(
            classify_remote_check(
                false,
                "fatal: unable to access 'https://x/': Could not resolve host: x"
            ),
            "unreachable"
        );
    }

    /// G-207: Test connection takes clone's URL rules (no local path, file,
    /// ext or fd transport, nothing option-like), and the repo's own
    /// `insteadOf` cannot rewrite the typed URL onto a local transport.
    #[tokio::test]
    async fn remote_check_refuses_local_transports_and_options() {
        let (tmp, dir) = repo();
        let git = LocalGit::new(&dir);
        for bad in [
            "ext::sh -c touch% /tmp/pwn",
            "ext::true",
            "fd::17",
            "/etc",
            "../repo",
            "--upload-pack=touch /tmp/pwn",
            "-oProxyCommand=x",
        ] {
            assert!(
                matches!(git.remote_check(bad).await, Err(Error::Invalid(_))),
                "{bad}"
            );
        }
        sh_git(tmp.path(), &["init", "-q", "--bare", "x.git"]);
        let base = format!("{}/", tmp.path().display());
        sh_git(
            &dir,
            &[
                "config",
                &format!("url.{base}.insteadOf"),
                "https://example.invalid/",
            ],
        );
        let r = git
            .remote_check("https://example.invalid/x.git")
            .await
            .unwrap();
        assert_ne!(r.result, "reachable", "{r:?}");
    }

    /// `remote -v` is parsed into one row per remote, and a credentialed URL is
    /// never echoed back to the client.
    #[tokio::test]
    async fn remotes_lists_and_strips_userinfo() {
        let (_tmp, dir) = repo();
        sh_git(
            &dir,
            &[
                "remote",
                "add",
                "origin",
                "https://bob:s3cr3t@example.com/otto/x.git",
            ],
        );
        let git = LocalGit::new(&dir);
        let remotes = git.remotes().await.unwrap();
        assert_eq!(
            remotes.len(),
            1,
            "one row per remote, not one per direction"
        );
        assert_eq!(remotes[0].name, "origin");
        assert_eq!(remotes[0].fetch_url, "https://example.com/otto/x.git");
        assert_eq!(remotes[0].push_url, "https://example.com/otto/x.git");

        // set-url re-points it; remove drops it.
        let remotes = git
            .remote_op(
                RemoteOp::SetUrl,
                "origin",
                Some("https://example.com/y.git"),
            )
            .await
            .unwrap();
        assert_eq!(remotes[0].fetch_url, "https://example.com/y.git");
        assert!(git
            .remote_op(RemoteOp::Remove, "origin", None)
            .await
            .unwrap()
            .is_empty());
    }

    /// `sign:false` must pass `--no-gpg-sign` even when the repo config says to
    /// sign — otherwise the toggle is decorative.
    #[tokio::test]
    async fn commit_sign_false_passes_no_gpg_sign() {
        let (_tmp, dir) = repo();
        // A repo that WANTS to sign, with a key that cannot work here: the
        // commit must still land because the flag turned signing off.
        sh_git(&dir, &["config", "commit.gpgsign", "true"]);
        sh_git(&dir, &["config", "gpg.format", "ssh"]);
        sh_git(&dir, &["config", "user.signingkey", "/nonexistent/key.pub"]);

        let git = LocalGit::new(&dir);
        write(&dir, "b.txt", "two\n");
        sh_git(&dir, &["add", "."]);
        let sha = git
            .commit_signed("feat: unsigned on purpose", false, Some(false))
            .await
            .expect("--no-gpg-sign overrides commit.gpgsign");
        assert_eq!(sha.len(), 40);
        let verify = git.run(&["log", "-1", "--format=%G?"]).await.unwrap();
        assert_eq!(verify.trim(), "N", "the commit carries no signature");

        // Leaving it to the config, with that same broken key, fails loudly.
        write(&dir, "c.txt", "three\n");
        sh_git(&dir, &["add", "."]);
        assert!(
            git.commit_signed("feat: config decides", false, None)
                .await
                .is_err(),
            "sign:None must not silently disable signing"
        );
    }

    /// G-257: work auto-stashed for a merge that stopped on conflicts comes
    /// back after merge/commit, and after merge/abort.
    #[tokio::test]
    async fn parked_autostash_returns_after_commit_and_after_abort() {
        for abort in [false, true] {
            let (_tmp, dir) = repo();
            write(&dir, "notes.txt", "base\n");
            sh_git(&dir, &["add", "notes.txt"]);
            sh_git(&dir, &["commit", "-qm", "notes"]);
            sh_git(&dir, &["checkout", "-q", "-b", "feat"]);
            write(&dir, "a.txt", "feat\n");
            sh_git(&dir, &["commit", "-qam", "feat"]);
            sh_git(&dir, &["checkout", "-q", "-"]);
            write(&dir, "a.txt", "main\n");
            sh_git(&dir, &["commit", "-qam", "main"]);
            write(&dir, "notes.txt", "my work\n");
            let git = LocalGit::new(&dir);
            let target = git.current_branch().await.unwrap();
            let r = git
                .merge_branch("feat", &target, LocalMergeStrategy::MergeCommit, true)
                .await
                .unwrap();
            assert_eq!(r.status, "conflicts");
            let parked = std::fs::read_to_string(dir.join("notes.txt")).unwrap();
            assert_eq!(parked, "base\n", "parked while conflicted");
            if abort {
                git.merge_abort().await.unwrap();
            } else {
                write(&dir, "a.txt", "both\n");
                sh_git(&dir, &["add", "a.txt"]);
                let done = git.merge_commit(None).await.unwrap();
                assert!(done.note.is_some_and(|n| n.contains("restored")));
            }
            assert_eq!(
                std::fs::read_to_string(dir.join("notes.txt")).unwrap(),
                "my work\n",
                "abort={abort}"
            );
        }
    }

    /// G-256: the rebase preview predicts the conflict the rebase then hits,
    /// and a clean replay predicts none.
    #[tokio::test]
    async fn rebase_preview_predicts_conflicts() {
        let (_tmp, dir) = repo();
        sh_git(&dir, &["checkout", "-q", "-b", "feat"]);
        write(&dir, "a.txt", "feat\n");
        sh_git(&dir, &["commit", "-qam", "feat"]);
        sh_git(&dir, &["checkout", "-q", "-b", "clean", "HEAD~1"]);
        write(&dir, "c.txt", "c\n");
        sh_git(&dir, &["add", "."]);
        sh_git(&dir, &["commit", "-qm", "clean"]);
        sh_git(&dir, &["checkout", "-q", "-b", "other", "HEAD~1"]);
        write(&dir, "a.txt", "other\n");
        sh_git(&dir, &["commit", "-qam", "other"]);
        let git = LocalGit::new(&dir);
        let clean = git.rebase_preview("clean").await.unwrap();
        assert!(clean.conflicted_files.is_empty() && clean.unknown.is_none());
        let p = git.rebase_preview("feat").await.unwrap();
        assert_eq!(p.conflicted_files, vec!["a.txt".to_string()]);
        git.rebase("feat", false).await.unwrap();
        assert_eq!(
            git.op_in_progress().await,
            Some("rebase"),
            "it did conflict"
        );
    }

    /// G-143: commit-config carries commit.template's text without its hints.
    #[tokio::test]
    async fn commit_config_reads_the_commit_template() {
        let (_tmp, dir) = repo();
        let git = LocalGit::new(&dir);
        assert_eq!(git.commit_config().await.template, None);
        write(
            &dir,
            ".gitmessage",
            "feat: \n\n# Why this change?\nRefs: \n",
        );
        sh_git(&dir, &["config", "commit.template", ".gitmessage"]);
        assert_eq!(
            git.commit_config().await.template.as_deref(),
            Some("feat: \n\nRefs:")
        );
    }

    /// G-140: commit-config says who commits, and set_identity writes it to
    /// this repository only.
    #[tokio::test]
    async fn commit_identity_reads_and_sets_per_repository() {
        let (_tmp, dir) = repo();
        let git = LocalGit::new(&dir);
        sh_git(&dir, &["config", "--local", "--unset", "user.name"]);
        sh_git(&dir, &["config", "--local", "--unset", "user.email"]);
        git.set_identity("Grace Hopper", "grace@example.invalid")
            .await
            .unwrap();
        let cfg = git.commit_config().await;
        assert_eq!(cfg.user_name.as_deref(), Some("Grace Hopper"));
        assert_eq!(cfg.user_email.as_deref(), Some("grace@example.invalid"));
        let local = git.run(&["config", "--local", "user.email"]).await.unwrap();
        assert_eq!(local.trim(), "grace@example.invalid");
        for bad in ["", "-x", "a\nb", "Eve <e@x>"] {
            assert!(git.set_identity(bad, "e@x").await.is_err(), "{bad:?}");
        }
    }

    /// `commit-config` reports what the repo asks for, and unset keys are None
    /// (not empty strings the UI would render as a key).
    #[tokio::test]
    async fn commit_config_reads_keys() {
        let (_tmp, dir) = repo();
        let git = LocalGit::new(&dir);
        let cfg = git.commit_config().await;
        assert!(!cfg.gpgsign);
        assert_eq!(cfg.format, None);
        assert_eq!(cfg.signing_key, None);

        sh_git(&dir, &["config", "commit.gpgsign", "true"]);
        sh_git(&dir, &["config", "gpg.format", "ssh"]);
        sh_git(
            &dir,
            &["config", "user.signingkey", "~/.ssh/id_ed25519.pub"],
        );
        let cfg = git.commit_config().await;
        assert!(cfg.gpgsign);
        assert_eq!(cfg.format.as_deref(), Some("ssh"));
        assert_eq!(cfg.signing_key.as_deref(), Some("~/.ssh/id_ed25519.pub"));

        // An unrecognised format is dropped rather than passed through.
        sh_git(&dir, &["config", "gpg.format", "smime"]);
        assert_eq!(git.commit_config().await.format, None);
    }

    /// `rebase-preview` counts what WOULD be replayed without touching the tree.
    #[tokio::test]
    async fn rebase_preview_counts_without_mutating() {
        let (_tmp, dir) = repo();
        sh_git(&dir, &["checkout", "-b", "topic"]);
        for i in 0..3 {
            write(&dir, &format!("t{i}.txt"), "x\n");
            sh_git(&dir, &["add", "."]);
            sh_git(&dir, &["commit", "-m", &format!("topic {i}")]);
        }
        let git = LocalGit::new(&dir);
        let preview = git.rebase_preview("main").await.unwrap();
        assert_eq!(preview.commits, 3);
        assert_eq!(preview.onto_sha.len(), 40);
        assert_eq!(
            git.current_branch().await.unwrap(),
            "topic",
            "a preview moves nothing"
        );
        assert!(matches!(
            git.rebase_preview("--output=/tmp/pwn").await,
            Err(Error::Invalid(_))
        ));
    }

    #[test]
    fn parse_remotes_pairs_fetch_and_push() {
        let out = "origin\thttps://example.com/a.git (fetch)\n\
                   origin\thttps://example.com/a-push.git (push)\n\
                   up\tgit@example.com:o/b.git (fetch)\n\
                   up\tgit@example.com:o/b.git (push)\n";
        let remotes = parse_remotes(out);
        assert_eq!(remotes.len(), 2);
        assert_eq!(remotes[0].name, "origin");
        assert_eq!(remotes[0].fetch_url, "https://example.com/a.git");
        assert_eq!(remotes[0].push_url, "https://example.com/a-push.git");
        assert_eq!(remotes[1].fetch_url, "git@example.com:o/b.git");
    }
}
