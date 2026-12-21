//! GitHub REST v3 client (api.github.com).
//!
//! Auth: `Authorization: Bearer <token>`; JSON via `application/vnd.github+json`,
//! PR diff via `application/vnd.github.diff`. Inline review comments need the
//! PR head commit sha (fetched on demand) and use side=RIGHT + line.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use otto_core::api::{
    CreatePrReq, DiffResp, MergeStrategy, NewPrCommentReq, PrComment, PrCommentSide, PrCommit,
    PrDetail, PrReviewSummary, PrReviewer, PrState, PrSummary, UpdatePrReq,
};
use otto_core::{Error, Result};
use serde_json::{json, Value};

use crate::types::CiStatus;

use super::client::Http;
use super::identity::{self, Me};
use super::{map_state, ts, varr, vbool, vstr, vstr_opt, RemoteRef, RemoteRepoSummary};

pub(crate) mod reactions;
pub(crate) mod reviewers;

const BASE: &str = "https://api.github.com";

/// Percent-encode characters that must be escaped in GitHub search query values.
fn percent_encode_query(s: &str) -> String {
    urlencoding::encode(s).into_owned()
}

#[cfg(test)]
#[test]
fn query_encoding_preserves_literal_plus_percent_and_unicode() {
    let value = "C++ 100%25 café & #?";
    let url = reqwest::Url::parse(&format!(
        "https://example.invalid/search?q={}",
        percent_encode_query(value)
    ))
    .unwrap();
    assert_eq!(url.query_pairs().next().unwrap().1, value);
}

pub struct Github {
    http: Http,
    token: String,
    /// API root. Always [`BASE`] in production; overridden only by tests
    /// (`with_base`) so every hop can be pointed at a local stub.
    base: String,
}

impl Github {
    /// The one GitHub merge: `expected_head_sha` is forwarded as the merge
    /// body's `sha`, so GitHub itself refuses (409) when the head moved.
    async fn merge_with(
        &self,
        r: &RemoteRef,
        number: u64,
        strategy: MergeStrategy,
        delete_source_branch: bool,
        expected_head_sha: Option<&str>,
    ) -> Result<()> {
        let method = match strategy {
            MergeStrategy::Merge => "merge",
            MergeStrategy::Squash => "squash",
            MergeStrategy::Rebase => "rebase",
        };
        // Read the head ref BEFORE the merge: GitHub has no merge-body flag for
        // deleting the source branch, and the PR payload is the only place the
        // ref name is available.
        let head_ref = if delete_source_branch {
            {
                let pr = self.pr_raw(r, number).await?;
                // Fork cleanup needs credentials/authority for the fork. Never
                // substitute a same-named branch in the base repository.
                if vstr(&pr, &["head", "repo", "full_name"])
                    .eq_ignore_ascii_case(&format!("{}/{}", r.owner, r.repo))
                {
                    vstr(&pr, &["head", "ref"])
                } else {
                    String::new()
                }
            }
        } else {
            String::new()
        };
        self.http
            .ok(self
                .req(
                    reqwest::Method::PUT,
                    &format!("{}/{number}/merge", Self::prs_path(r)),
                )
                .json(&merge_json(method, expected_head_sha)))
            .await
            .map_err(super::pinned_merge_err)?;
        if let Some(why) = self.keep_branch_reason(r, &head_ref).await {
            tracing::warn!(pr = number, branch = %head_ref, "merged; source branch kept: {why}");
        } else if !head_ref.is_empty() {
            let path = format!(
                "/repos/{}/{}/git/refs/heads/{}",
                r.owner,
                r.repo,
                encode_ref_path(&head_ref)
            );
            if let Err(e) = self.http.ok(self.req(reqwest::Method::DELETE, &path)).await {
                // The merge is the operation the caller asked for; the delete
                // is best-effort. The repo's "automatically delete head
                // branches" setting may have got there first (422 "Reference
                // does not exist" = the wanted end state), and a protected
                // branch or a token without delete rights must not turn a merge
                // that ALREADY LANDED into a failure the user retries.
                if !e.to_string().contains("Reference does not exist") {
                    tracing::warn!(pr = number, branch = %head_ref, "merged, but the source branch could not be deleted: {e}");
                }
            }
        }
        Ok(())
    }

    /// Why the merged source `branch` must stay: an open PR is based on it
    /// (a ref deleted through the API closes that PR; GitHub retargets only
    /// for its own auto-delete), or that could not be checked.
    async fn keep_branch_reason(&self, r: &RemoteRef, branch: &str) -> Option<String> {
        if branch.is_empty() {
            return None;
        }
        let path = format!(
            "{}?base={}&state=open&per_page=1",
            Self::prs_path(r),
            urlencoding::encode(branch)
        );
        match self.http.json(self.req(reqwest::Method::GET, &path)).await {
            Ok(v) => varr(&v, &[])
                .first()
                .map(|p| format!("open PR #{} is based on it", super::vu64(p, &["number"]))),
            Err(e) => Some(format!("could not check for PRs based on it: {e}")),
        }
    }

    pub fn new(token: String) -> Self {
        Self::with_base(token, BASE.to_string())
    }

    /// Same client against a different API root — the wiremock tests' entry
    /// point. Not a user-facing setting: GitHub Enterprise is out of scope.
    pub(crate) fn with_base(token: String, base: String) -> Self {
        Self {
            http: Http::new("github"),
            token,
            base: base.trim_end_matches('/').to_string(),
        }
    }

    fn req(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.http
            .client()
            .request(method, format!("{}{path}", self.base))
            .bearer_auth(&self.token)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
    }

    /// `Authorization` pair for the raw-`reqwest` pagination helper.
    fn auth_header(&self) -> (&'static str, String) {
        ("Authorization", format!("Bearer {}", self.token))
    }

    pub(super) fn repo_path(r: &RemoteRef) -> String {
        format!(
            "/repos/{}/{}",
            urlencoding::encode(&r.owner),
            urlencoding::encode(&r.repo)
        )
    }

    fn prs_path(r: &RemoteRef) -> String {
        format!("{}/pulls", Self::repo_path(r))
    }

    fn issues_path(r: &RemoteRef) -> String {
        format!("{}/issues", Self::repo_path(r))
    }

    async fn pr_raw(&self, r: &RemoteRef, number: u64) -> Result<Value> {
        self.http
            .get_cached_json(self.req(
                reqwest::Method::GET,
                &format!("{}/{number}", Self::prs_path(r)),
            ))
            .await
    }

    /// A PR's diff rebuilt from `GET /pulls/{n}/files` (paginated; GitHub
    /// lists at most 3,000 files and omits `patch` for the biggest ones —
    /// those come back `too_large` with their counts). The paginator stops at
    /// 20 pages × 100 rows: a full 2,000-row list may be cut, so it is marked
    /// `truncated` instead of passing as the whole PR.
    async fn pr_files_diff(&self, r: &RemoteRef, number: u64) -> Result<DiffResp> {
        let (rows_res, pr_res) = tokio::join!(
            self.http.paginate_json_cached(
                self.req(
                    reqwest::Method::GET,
                    &format!("{}/{number}/files", Self::prs_path(r)),
                )
                .query(&[("per_page", "100")]),
                self.http.client(),
                self.auth_header(),
            ),
            self.pr_raw(r, number),
        );
        let rows = rows_res?;
        let reported_total = pr_res
            .ok()
            .and_then(|pr| pr.get("changed_files").and_then(Value::as_u64));
        let truncated =
            rows.len() >= 2_000 || reported_total.is_some_and(|total| total > rows.len() as u64);
        let mut d =
            crate::local::off_runtime(usize::MAX, move || diff_from_pr_files(&rows)).await?;
        if truncated {
            d.truncated = Some(true);
        }
        Ok(d)
    }

    /// POST /graphql with the bound token. GraphQL failures come back as 200 +
    /// an `errors` array — surface those as `Upstream` like REST errors.
    async fn graphql(&self, query: &str, variables: Value) -> Result<Value> {
        let v = self
            .http
            .json(
                self.http
                    .client()
                    .post(format!("{}/graphql", self.base))
                    .bearer_auth(&self.token)
                    .json(&json!({ "query": query, "variables": variables })),
            )
            .await?;
        if let Some(msg) = varr(&v, &["errors"]).first().map(|e| vstr(e, &["message"])) {
            return Err(Error::Upstream(format!("github graphql: {msg}")));
        }
        Ok(v)
    }

    /// Where the review-thread memo lives in the GET cache: a synthetic URL
    /// under the repo's REST scope, so any write to the repo (an inline
    /// comment, a review) clears it with the rest of the repo's reads.
    fn threads_memo_url(&self, r: &RemoteRef, number: u64) -> String {
        format!(
            "{}/repos/{}/{}/pulls/{number}/review-threads#graphql",
            self.base, r.owner, r.repo
        )
    }

    /// Review threads with resolution state — REST doesn't expose `isResolved`,
    /// so this is the one GraphQL read. Returns the `reviewThreads.nodes` array.
    /// Memoised for the GET cache's short TTL (a PR re-open, or the detail in
    /// two windows, costs one POST); a resolve/unresolve or any REST write to
    /// the repo drops it.
    async fn fetch_review_threads(&self, r: &RemoteRef, number: u64) -> Result<Vec<Value>> {
        let memo_url = self.threads_memo_url(r, number);
        let auth = format!("Bearer {}", self.token);
        if let Some(body) = crate::providers::client::memo_read(&memo_url, &auth) {
            if let Ok(nodes) = serde_json::from_str::<Vec<Value>>(&body) {
                return Ok(nodes);
            }
        }
        // Captured before the POST: a resolve or comment landing while it is
        // in flight must not see the pre-write threads re-memoised.
        let generation = crate::providers::client::write_generation(&memo_url);
        let nodes = self.fetch_review_threads_uncached(r, number).await?;
        if let Ok(body) = serde_json::to_string(&nodes) {
            crate::providers::client::memo_store(&memo_url, &auth, body, generation);
        }
        Ok(nodes)
    }

    /// Every review thread, 100 per page through `pageInfo.endCursor`: a PR
    /// past 100 threads lost the resolved state of the rest. Capped at
    /// [`THREAD_PAGES`] pages (logged) so a runaway cursor cannot hang the read.
    async fn fetch_review_threads_uncached(
        &self,
        r: &RemoteRef,
        number: u64,
    ) -> Result<Vec<Value>> {
        const Q: &str = "query($owner:String!,$name:String!,$number:Int!,$after:String){\
            repository(owner:$owner,name:$name){pullRequest(number:$number){\
            reviewThreads(first:100,after:$after){pageInfo{hasNextPage endCursor} \
            nodes{id isResolved comments(first:50){nodes{databaseId}}}}}}}";
        const AT: [&str; 4] = ["data", "repository", "pullRequest", "reviewThreads"];
        let mut all = Vec::new();
        let mut after: Option<String> = None;
        for page in 1..=THREAD_PAGES {
            let v = self
                .graphql(
                    Q,
                    json!({ "owner": r.owner, "name": r.repo, "number": number, "after": after }),
                )
                .await?;
            let threads = AT.iter().try_fold(&v, |cur, k| cur.get(k));
            let Some(threads) = threads else { break };
            all.extend(varr(threads, &["nodes"]).iter().cloned());
            let more = vbool(threads, &["pageInfo", "hasNextPage"]) == Some(true);
            match vstr_opt(threads, &["pageInfo", "endCursor"]).filter(|_| more) {
                Some(cursor) if page < THREAD_PAGES => after = Some(cursor),
                Some(_) => {
                    tracing::warn!(
                        pr = number,
                        "github: more than {} review threads — the rest show without their resolved state",
                        THREAD_PAGES * 100
                    );
                    break;
                }
                None => break,
            }
        }
        Ok(all)
    }

    /// The account this client authenticates as (`GET /user` → `login`,
    /// `id`), cached per credential. `None` when the lookup fails.
    pub(crate) async fn me(&self) -> Option<Me> {
        let key = identity::cache_key("github", &self.base, &self.token);
        identity::cached(&key, || async {
            let v = self
                .http
                .json(self.req(reqwest::Method::GET, "/user"))
                .await?;
            Ok::<_, Error>(Me::from_keys(user_keys(&v)))
        })
        .await
    }

    /// Which list a numeric comment id on PR `number` belongs to: an inline
    /// REVIEW comment (`/pulls/comments/{id}`) or a general ISSUE comment
    /// (`/issues/comments/{id}`) — the two have different edit, delete and
    /// reply endpoints. A comment on another PR is NotFound.
    async fn comment_kind(&self, r: &RemoteRef, number: u64, id: &str) -> Result<GhComment> {
        let id: u64 = id
            .parse()
            .map_err(|_| Error::Invalid(format!("bad comment id: {id}")))?;
        let repo = Self::repo_path(r);
        let on_pr = |v: &Value, field: &str, tail: &str| {
            vstr(v, &[field]).ends_with(&format!("/{tail}/{number}"))
        };
        match self
            .http
            .json(self.req(reqwest::Method::GET, &format!("{repo}/pulls/comments/{id}")))
            .await
        {
            Ok(v) if on_pr(&v, "pull_request_url", "pulls") => return Ok(GhComment::Review(id)),
            Ok(_) | Err(Error::NotFound(_)) => {}
            Err(e) => return Err(e),
        }
        match self
            .http
            .json(self.req(
                reqwest::Method::GET,
                &format!("{repo}/issues/comments/{id}"),
            ))
            .await
        {
            Ok(v) if on_pr(&v, "issue_url", "issues") => Ok(GhComment::Issue(id, v)),
            Ok(_) | Err(Error::NotFound(_)) => Err(Error::NotFound(format!(
                "comment {id} is not on PR #{number}"
            ))),
            Err(e) => Err(e),
        }
    }

    /// Dismiss the bound account's CURRENT `state` review (`APPROVED` /
    /// `CHANGES_REQUESTED`) — GitHub has no "unapprove"; dismissal is the
    /// withdrawal, and it needs the review id. GitHub only lets accounts with
    /// enough repository rights dismiss; a refusal says so plainly.
    async fn dismiss_own_review(&self, r: &RemoteRef, number: u64, state: &str) -> Result<()> {
        let what = if state == "APPROVED" {
            "approval"
        } else {
            "change request"
        };
        let me = self.me().await.ok_or_else(|| {
            Error::Conflict(format!(
                "could not tell which GitHub account this is (GET /user failed), so its {what} cannot be found"
            ))
        })?;
        let reviews = self
            .http
            .paginate_json(
                self.req(
                    reqwest::Method::GET,
                    &format!("{}/{number}/reviews", Self::prs_path(r)),
                )
                .query(&[("per_page", "100")]),
                self.http.client(),
                self.auth_header(),
            )
            .await?;
        let Some(id) = own_review_to_dismiss(&reviews, &me, state) else {
            return Err(Error::Conflict(format!(
                "you have no {what} on this PR to withdraw"
            )));
        };
        self.http
            .ok(self
                .req(
                    reqwest::Method::PUT,
                    &format!("{}/{number}/reviews/{id}/dismissals", Self::prs_path(r)),
                )
                .json(&json!({
                    "message": format!("Withdrew my {what}."),
                    "event": "DISMISS",
                })))
            .await
            .map_err(|e| match e {
                Error::Forbidden(m) | Error::Conflict(m) | Error::NotFound(m) => {
                    Error::Conflict(format!(
                        "GitHub refused to dismiss your {what} — withdrawing it is not supported \
                         on GitHub for this account ({m})"
                    ))
                }
                other => other,
            })
    }

    /// Fetch GitHub check-run status for the HEAD commit of `number` and
    /// aggregate it into a [`CiStatus`]. Returns `CiStatus::unknown()` on a
    /// provider error so a CI probe never fails the whole PR fetch.
    pub async fn fetch_ci_status(&self, r: &RemoteRef, number: u64) -> CiStatus {
        // First get the head sha from the PR.
        let pr = match self.pr_raw(r, number).await {
            Ok(v) => v,
            Err(_) => return CiStatus::unknown(),
        };
        self.fetch_ci_status_for_sha(r, &vstr(&pr, &["head", "sha"]))
            .await
    }

    /// [`Self::fetch_ci_status`] for a head sha already in hand — `get_pr`
    /// holds the PR, so it skips the second `pr_raw` round-trip.
    ///
    /// Check-runs AND legacy commit statuses: a repo with Actions passing and
    /// a Jenkins / Codecov status failing used to read `success` because the
    /// statuses were only consulted when there were no check-runs at all.
    pub async fn fetch_ci_status_for_sha(&self, r: &RemoteRef, sha: &str) -> CiStatus {
        if sha.is_empty() {
            return CiStatus::none();
        }
        let (runs, statuses) = tokio::join!(
            self.check_run_rows(r, sha, true),
            self.status_rows(r, sha, true),
        );
        if runs.is_err() && statuses.is_err() {
            return CiStatus::unknown();
        }
        // One source refused (a token without "Checks: read" 403s check-runs):
        // the other alone must never read green.
        let unread = match (&runs, &statuses) {
            (Err(_), _) => Some(unread_row("check runs")),
            (_, Err(_)) => Some(unread_row("commit statuses")),
            _ => None,
        };
        let mut rows = runs.unwrap_or_default();
        rows.extend(statuses.unwrap_or_default());
        rows.extend(unread);
        ci_from_checks(&rows)
    }
}

impl Github {
    /// Every check-run on `sha`, following `Link: rel="next"` (a matrix build
    /// easily passes 100 runs, and a failing run on page 2 used to read as
    /// green). `cached`: see [`Http::json_pages`](super::client::Http::json_pages).
    async fn check_run_rows(&self, r: &RemoteRef, sha: &str, cached: bool) -> Result<Vec<PrCheck>> {
        let pages = self
            .http
            .json_pages(
                self.req(reqwest::Method::GET, &check_runs_path(r, sha)),
                self.http.client(),
                self.auth_header(),
                cached,
            )
            .await?;
        Ok(checks_from_check_run_pages(&pages))
    }

    /// The COMBINED commit status (`GET /commits/{sha}/status`): one row per
    /// context, already reduced to its latest state. The raw statuses list
    /// repeats every update newest-first, so a context whose latest row sat
    /// past the first 100 vanished from the rollup.
    async fn status_rows(&self, r: &RemoteRef, sha: &str, cached: bool) -> Result<Vec<PrCheck>> {
        let pages = self
            .http
            .json_pages(
                self.req(reqwest::Method::GET, &status_path(r, sha)),
                self.http.client(),
                self.auth_header(),
                cached,
            )
            .await?;
        let statuses: Vec<Value> = pages
            .iter()
            .flat_map(|p| varr(p, &["statuses"]).iter().cloned())
            .collect();
        Ok(checks_from_statuses(&Value::Array(statuses)))
    }
}

fn check_runs_path(r: &RemoteRef, sha: &str) -> String {
    format!(
        "/repos/{}/{}/commits/{sha}/check-runs?per_page=100",
        r.owner, r.repo
    )
}

fn status_path(r: &RemoteRef, sha: &str) -> String {
    format!(
        "/repos/{}/{}/commits/{sha}/status?per_page=100",
        r.owner, r.repo
    )
}

/// Check-run pages → rows ([`checks_from_check_runs`] per page). When the
/// first page's `total_count` promises more runs than the pages held (the
/// 20-page cap, or a `Link` the API left off), one `pending` row stands in for
/// the unread ones: a rollup must never call a partly-read list green.
pub(crate) fn checks_from_check_run_pages(pages: &[Value]) -> Vec<PrCheck> {
    let mut rows: Vec<PrCheck> = pages.iter().flat_map(checks_from_check_runs).collect();
    let total = pages
        .first()
        .and_then(|p| p.get("total_count"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let read = pages
        .iter()
        .map(|p| varr(p, &["check_runs"]).len() as u64)
        .sum::<u64>();
    if total > read {
        rows.push(PrCheck {
            name: format!("{} more checks (not read)", total - read),
            state: "pending".into(),
            url: None,
            started_at: None,
            completed_at: None,
            target_sha: None,
        });
    }
    rows
}

/// A pending row standing in for a CI source the token could not read.
fn unread_row(what: &str) -> PrCheck {
    PrCheck {
        name: format!("{what} (not read)"),
        state: "pending".into(),
        url: None,
        started_at: None,
        completed_at: None,
        target_sha: None,
    }
}

/// Fold per-check rows ([`checks_from_check_runs`] + [`checks_from_statuses`])
/// into one [`CiStatus`]: any failure fails, else anything unfinished is
/// pending; `success`/`neutral`/`skipped` pass. No rows → `none`.
pub(crate) fn ci_from_checks(rows: &[PrCheck]) -> CiStatus {
    if rows.is_empty() {
        return CiStatus::none();
    }
    let total = rows.len() as u32;
    let passed = rows
        .iter()
        .filter(|c| matches!(c.state.as_str(), "success" | "neutral" | "skipped"))
        .count() as u32;
    let failed = rows.iter().filter(|c| c.state == "failure").count() as u32;
    let state = if failed > 0 {
        "failure"
    } else if passed < total {
        "pending"
    } else {
        "success"
    };
    CiStatus {
        state: state.to_string(),
        total,
        passed,
        failed,
        url: rows.iter().find_map(|c| c.url.clone()),
    }
}

use super::PrCheck;

/// `check_runs[]` → one [`PrCheck`] per run. The state mapping mirrors
/// [`Github::fetch_ci_status`]'s aggregate walk, but keeps each row's own
/// verdict instead of folding it: `success`/`neutral`/`skipped` survive
/// verbatim, the failing conclusions (and a terminal `stale`) collapse to
/// `failure`, and anything not yet concluded is `pending`.
pub(crate) fn checks_from_check_runs(v: &Value) -> Vec<PrCheck> {
    varr(v, &["check_runs"])
        .iter()
        .map(|run| {
            let status = vstr(run, &["status"]);
            let conclusion = vstr(run, &["conclusion"]);
            let state = match (status.as_str(), conclusion.as_str()) {
                (_, "success") => "success",
                (_, "neutral") => "neutral",
                (_, "skipped") => "skipped",
                (_, "failure")
                | (_, "cancelled")
                | (_, "timed_out")
                | (_, "action_required")
                | (_, "startup_failure") => "failure",
                // GitHub marks a run left incomplete for 14 days `stale`. It
                // is terminal: as `pending` it held the rollup open forever.
                // It never passed, so it counts as not-passed.
                ("completed", "stale") => "failure",
                _ => "pending",
            };
            PrCheck {
                name: vstr(run, &["name"]),
                state: state.to_string(),
                url: vstr_opt(run, &["html_url"]),
                started_at: vstr_opt(run, &["started_at"]),
                completed_at: vstr_opt(run, &["completed_at"]),
                target_sha: None,
            }
        })
        .collect()
}

/// Legacy Statuses API → one [`PrCheck`] per `context`. Statuses are
/// newest-first and repeat per context, so only the first row of each wins
/// (the combined status [`Github::status_rows`] reads is reduced the same way).
pub(crate) fn checks_from_statuses(v: &Value) -> Vec<PrCheck> {
    let mut seen: std::collections::HashSet<String> = Default::default();
    let mut out = Vec::new();
    for item in varr(v, &[]) {
        let ctx = vstr(item, &["context"]);
        if !seen.insert(ctx.clone()) {
            continue;
        }
        let state = match vstr(item, &["state"]).as_str() {
            "success" => "success",
            "failure" | "error" => "failure",
            _ => "pending",
        };
        out.push(PrCheck {
            name: ctx,
            state: state.to_string(),
            url: vstr_opt(item, &["target_url"]),
            started_at: None,
            completed_at: None,
            target_sha: None,
        });
    }
    out
}

/// GitHub's "this diff is too big for the `.diff` media type" refusal.
fn diff_too_large(e: &otto_core::Error) -> bool {
    match e {
        otto_core::Error::Upstream(m) | otto_core::Error::Conflict(m) => {
            m.starts_with("github 406") || m.contains("diff exceeded the maximum")
        }
        _ => false,
    }
}

/// `GET /pulls/{n}/files` rows → a [`DiffResp`]. `patch` is a bare hunk body
/// (no `diff --git` headers); a row without one on a non-empty change is a
/// file GitHub would not render.
pub(crate) fn diff_from_pr_files(rows: &[Value]) -> DiffResp {
    use otto_core::api::{FileChangeStatus, FileDiff};
    let mut resp = DiffResp::default();
    for row in rows {
        let path = vstr(row, &["filename"]);
        let prev = vstr(row, &["previous_filename"]);
        let status = match vstr(row, &["status"]).as_str() {
            "added" => FileChangeStatus::Added,
            "removed" => FileChangeStatus::Deleted,
            "renamed" => FileChangeStatus::Renamed,
            "copied" => FileChangeStatus::Copied,
            _ => FileChangeStatus::Modified,
        };
        let count = |k: &str| row.get(k).and_then(Value::as_u64).map(|n| n as u32);
        let (added, deleted) = (count("additions"), count("deletions"));
        let patch = row.get("patch").and_then(Value::as_str);
        let changed = added.unwrap_or(0) + deleted.unwrap_or(0) > 0;
        let (hunks, too_large, is_binary) = match patch {
            Some(p) => (crate::parse::parse_hunks(p), None, false),
            None if changed => (Vec::new(), Some(true), false),
            None => (Vec::new(), None, status == FileChangeStatus::Modified),
        };
        resp.files.push(FileDiff {
            fingerprint: String::new(),
            language: crate::parse::lang_from_ext(&path),
            path,
            old_path: (!prev.is_empty()).then_some(prev),
            is_binary,
            hunks,
            hunks_omitted: too_large,
            too_large,
            added: if is_binary { None } else { added },
            deleted: if is_binary { None } else { deleted },
            status: Some(status),
        });
    }
    crate::parse::fill_totals(&mut resp);
    resp
}

/// Collapse chronological `/reviews` + `requested_reviewers` into unique
/// `PrReviewer` rows and the `approved_by` login list.
fn build_reviewers_and_approvals(
    pr: &Value,
    reviews: &Value,
    me: Option<&Me>,
) -> (Vec<String>, Vec<PrReviewer>) {
    let mut reviewers: Vec<PrReviewer> = Vec::new();
    for rv in varr(reviews, &[]) {
        let name = vstr(rv, &["user", "login"]);
        if name.is_empty() {
            continue;
        }
        let state = vstr(rv, &["state"]);
        let mut entry = PrReviewer {
            approved: state == "APPROVED",
            changes_requested: state == "CHANGES_REQUESTED",
            avatar_url: vstr_opt(rv, &["user", "avatar_url"]),
            reviewed_at: vstr_opt(rv, &["submitted_at"]).map(|s| ts(&s)),
            name: name.clone(),
            is_me: rv
                .get("user")
                .is_some_and(|u| identity::is_me(me, &user_keys(u))),
        };
        match reviewers.iter_mut().find(|r| r.name == name) {
            Some(existing) => {
                if !matches!(
                    state.as_str(),
                    "APPROVED" | "CHANGES_REQUESTED" | "DISMISSED"
                ) {
                    entry.approved = existing.approved;
                    entry.changes_requested = existing.changes_requested;
                }
                *existing = entry;
            }
            None => reviewers.push(entry),
        }
    }
    let mut seen_reviewers: std::collections::HashSet<String> =
        reviewers.iter().map(|r| r.name.clone()).collect();
    for u in varr(pr, &["requested_reviewers"]) {
        let name = vstr(u, &["login"]);
        if name.is_empty() || !seen_reviewers.insert(name.clone()) {
            continue;
        }
        reviewers.push(PrReviewer {
            name,
            approved: false,
            changes_requested: false,
            avatar_url: vstr_opt(u, &["avatar_url"]),
            reviewed_at: None,
            is_me: identity::is_me(me, &user_keys(u)),
        });
    }
    let approved_by = reviewers
        .iter()
        .filter(|r| r.approved)
        .map(|r| r.name.clone())
        .collect();
    (approved_by, reviewers)
}

/// How many 100-thread GraphQL pages the review-thread probe reads.
const THREAD_PAGES: usize = 10;

/// A numeric PR comment id resolved to its list (see [`Github::comment_kind`]).
enum GhComment {
    Review(u64),
    Issue(u64, Value),
}

/// A GitHub user object's stable ids: `login` (case-insensitive) and the
/// numeric `id`.
pub(crate) fn user_keys(u: &Value) -> Vec<String> {
    vec![
        identity::key("login", &vstr(u, &["login"])),
        identity::num_key(super::vu64(u, &["id"])),
    ]
}

/// The id of `me`'s review to dismiss for "withdraw my `state`": only when
/// that account's CURRENT opinion is `state` — its latest APPROVED /
/// CHANGES_REQUESTED / DISMISSED review (a later comment-only review does not
/// replace an opinion).
pub(crate) fn own_review_to_dismiss(reviews: &[Value], me: &Me, state: &str) -> Option<u64> {
    reviews
        .iter()
        .rfind(|rv| {
            rv.get("user").is_some_and(|u| me.owns(&user_keys(u)))
                && matches!(
                    vstr(rv, &["state"]).as_str(),
                    "APPROVED" | "CHANGES_REQUESTED" | "DISMISSED"
                )
        })
        .filter(|rv| vstr(rv, &["state"]) == state)
        .map(|rv| super::vu64(rv, &["id"]))
        .filter(|id| *id > 0)
}

/// A reply to a GENERAL comment (or a review summary): GitHub threads only
/// inline review comments, so the reply is a new issue comment that quotes
/// the first lines of the one it answers.
pub(crate) fn quote_reply(author: &str, parent: &str, reply: &str) -> String {
    const LINES: usize = 3;
    const WIDTH: usize = 200;
    let lines: Vec<&str> = parent
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let mut out = format!("> @{author} wrote:\n");
    for l in lines.iter().take(LINES) {
        let cut: String = l.chars().take(WIDTH).collect();
        let more = if l.chars().count() > WIDTH { "…" } else { "" };
        out.push_str(&format!("> {cut}{more}\n"));
    }
    if lines.len() > LINES {
        out.push_str("> …\n");
    }
    out.push('\n');
    out.push_str(reply);
    out
}

/// A submitted review's summary body as a general comment (`review-<id>`),
/// with its verdict in `review_state`. `None` for a review that is still
/// pending, or for non-dismissed reviews with an empty body. A `DISMISSED`
/// review is ALWAYS preserved (even with an empty body) so downstream verdict
/// classification distinguishes dismissed approvals from pending reviews
/// (OT-14.17).
pub(crate) fn review_body_comment(rv: &Value) -> Option<PrComment> {
    let body = vstr(rv, &["body"]);
    let state = match vstr(rv, &["state"]).as_str() {
        "APPROVED" => "approved",
        "CHANGES_REQUESTED" => "changes_requested",
        "COMMENTED" => "commented",
        "DISMISSED" => "dismissed",
        _ => return None,
    };
    if body.trim().is_empty() && state != "dismissed" {
        return None;
    }
    let id = super::vu64(rv, &["id"]);
    Some(PrComment {
        id: format!("review-{id}"),
        author: vstr(rv, &["user", "login"]),
        body,
        path: None,
        line: None,
        created_at: ts(&vstr(rv, &["submitted_at"])),
        replies: Vec::new(),
        resolved: false,
        thread_id: None,
        side: None,
        outdated: false,
        // A summary is edited on GitHub (the API only edits pending ones' text).
        can_edit: false,
        review_state: Some(state.to_string()),
        in_reply_to: None,
        // Review reactions have no REST endpoint.
        reactions: Vec::new(),
        can_react: false,
    })
}

fn summary_from(v: &Value) -> PrSummary {
    let state = if vstr_opt(v, &["merged_at"]).is_some() {
        PrState::Merged
    } else {
        map_state(&vstr(v, &["state"]))
    };
    PrSummary {
        number: super::vu64(v, &["number"]),
        title: vstr(v, &["title"]),
        author: vstr(v, &["user", "login"]),
        state,
        source_branch: vstr(v, &["head", "ref"]),
        target_branch: vstr(v, &["base", "ref"]),
        updated_at: ts(&vstr(v, &["updated_at"])),
        created_at: super::ts_opt(&vstr(v, &["created_at"])),
        url: vstr(v, &["html_url"]),
        reviewer_warnings: Vec::new(),
        head_sha: vstr_opt(v, &["head", "sha"]),
        draft: Some(v.get("draft").and_then(|d| d.as_bool()).unwrap_or(false)),
        ci_status: None,
        labels: v
            .get("labels")
            .and_then(|l| l.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|l| l.get("name").and_then(|n| n.as_str()).map(str::to_string))
                    .collect()
            })
            .unwrap_or_default(),
        is_mine: false,
        asks_me: false,
        // The REST row names who is still asked; the verdict itself comes
        // from `overlay_reviews` (one GraphQL read per page).
        review: PrReviewSummary::from_counts(
            false,
            0,
            !varr(v, &["requested_reviewers"]).is_empty()
                || !varr(v, &["requested_teams"]).is_empty(),
        ),
    }
}

/// [`summary_from`] with `is_mine` and `asks_me` set from the stable ids.
fn summary_for(v: &Value, me: Option<&Me>) -> PrSummary {
    let mut s = summary_from(v);
    s.is_mine = v
        .get("user")
        .is_some_and(|u| identity::is_me(me, &user_keys(u)));
    s.asks_me = me.is_some_and(|m| reviewers::requested_from(v, m));
    s
}

/// Create-PR request body. `draft` is included only when explicitly requested
/// (absent = GitHub's default ready-for-review). Reviewers are NOT part of the
/// create payload — GitHub only accepts them via the two-step
/// `requested_reviewers` call after creation (see `create_pr`).
fn create_pr_body(req: &CreatePrReq) -> Value {
    let mut body = json!({
        "title": req.title,
        "body": req.description,
        "head": req.source_branch,
        "base": req.target_branch,
    });
    if let Some(draft) = req.draft {
        body["draft"] = json!(draft);
    }
    body
}

/// Body of `POST /pulls/{n}/comments` for an inline comment. A comment on a
/// deleted line goes on the LEFT side with its OLD line number — sending it
/// as RIGHT either lands it on an unrelated line or 422s.
pub(crate) fn inline_comment_body(
    c: &NewPrCommentReq,
    path: &str,
    line: u32,
    commit_id: &str,
) -> Value {
    let side = match c.side.unwrap_or_default() {
        PrCommentSide::Old => "LEFT",
        PrCommentSide::New => "RIGHT",
    };
    json!({
        "body": c.body,
        "commit_id": commit_id,
        "path": path,
        "line": line,
        "side": side,
    })
}

/// Read a review comment's anchor: (line, side, outdated). GitHub nulls
/// `line` once the diff moves past the comment; `original_line` then keeps
/// the historical anchor and the comment is outdated.
fn review_anchor(c: &Value) -> (Option<u32>, Option<PrCommentSide>, bool) {
    let side = match c.get("side").and_then(Value::as_str) {
        Some("LEFT") => Some(PrCommentSide::Old),
        Some("RIGHT") => Some(PrCommentSide::New),
        _ => None,
    };
    match c.get("line").and_then(Value::as_u64) {
        Some(l) => (Some(l as u32), side, false),
        None => {
            let orig = c
                .get("original_line")
                .and_then(Value::as_u64)
                .map(|l| l as u32);
            let side = match c.get("original_side").and_then(Value::as_str) {
                Some("LEFT") => Some(PrCommentSide::Old),
                Some("RIGHT") => Some(PrCommentSide::New),
                _ => side,
            };
            // A file-level comment (`subject_type: file`) has neither number and
            // is not outdated.
            (orig, side, orig.is_some())
        }
    }
}

fn comment_from(v: &Value, path: Option<String>, line: Option<u32>) -> PrComment {
    PrComment {
        id: super::vu64(v, &["id"]).to_string(),
        author: vstr(v, &["user", "login"]),
        body: vstr(v, &["body"]),
        path,
        line,
        created_at: ts(&vstr(v, &["created_at"])),
        replies: Vec::new(),
        resolved: false,
        thread_id: None, // stamped from GraphQL reviewThreads in get_pr
        side: None,
        outdated: false,
        can_edit: false,
        review_state: None,
        in_reply_to: None,
        reactions: reactions::from_rollup(v),
        can_react: true,
    }
}

/// [`comment_from`] with `can_edit` set from the author's stable ids.
fn comment_for(v: &Value, path: Option<String>, line: Option<u32>, me: Option<&Me>) -> PrComment {
    let mut c = comment_from(v, path, line);
    c.can_edit = v
        .get("user")
        .is_some_and(|u| identity::is_me(me, &user_keys(u)));
    c
}

/// Stamp GraphQL review-thread resolution onto the REST-built threads.
/// `thread_nodes` is `reviewThreads.nodes`: each node maps its comments'
/// `databaseId`s (== REST comment ids) to the thread node `id` + `isResolved`.
fn apply_thread_resolution(top: &mut [PrComment], thread_nodes: &[Value]) {
    let mut by_comment: std::collections::HashMap<String, (String, bool)> =
        std::collections::HashMap::new();
    for t in thread_nodes {
        let tid = vstr(t, &["id"]);
        if tid.is_empty() {
            continue;
        }
        let resolved = vbool(t, &["isResolved"]).unwrap_or(false);
        for c in varr(t, &["comments", "nodes"]) {
            let db_id = super::vu64(c, &["databaseId"]);
            if db_id > 0 {
                by_comment.insert(db_id.to_string(), (tid.clone(), resolved));
            }
        }
    }
    for c in top.iter_mut() {
        if let Some((tid, resolved)) = by_comment.get(&c.id) {
            c.thread_id = Some(tid.clone());
            c.resolved = *resolved;
        }
    }
}

#[async_trait]
impl super::GitProvider for Github {
    async fn list_prs(
        &self,
        r: &RemoteRef,
        state: PrState,
        page: u32,
        per_page: u32,
    ) -> Result<super::PrPage> {
        let gh_state = match state {
            PrState::Open => "open",
            PrState::Merged | PrState::Declined => "closed",
            PrState::All => "all",
        };
        // ONE request per page — the client pages, not the daemon.
        // Through the ETag cache: a remount / second window within the TTL
        // makes no request, and a revalidation 304 is free of rate-limit cost.
        let (listed, me) = tokio::join!(
            self.http
                .get_cached_page(self.req(reqwest::Method::GET, &Self::prs_path(r)).query(&[
                    ("state", gh_state.to_string()),
                    ("per_page", per_page.to_string()),
                    ("page", page.to_string()),
                ])),
            self.me(),
        );
        let (body, next) = listed?;
        let has_more = next.is_some();
        let v: Value = serde_json::from_str(&body)
            .map_err(|e| Error::Upstream(format!("github: bad json: {e}")))?;
        let mut items: Vec<PrSummary> = varr(&v, &[])
            .iter()
            .map(|p| summary_for(p, me.as_ref()))
            .collect();
        // GitHub has no "merged"/"declined" filter — both are `closed`; the
        // split is ours, so this page may be shorter than `per_page`.
        if matches!(state, PrState::Merged | PrState::Declined) {
            items.retain(|p| p.state == state);
        }
        self.overlay_reviews(r, &mut items).await;
        Ok(super::PrPage { items, has_more })
    }

    async fn list_review_requested(
        &self,
        r: &RemoteRef,
        page: u32,
        per_page: u32,
    ) -> Result<super::PrPage> {
        self.review_requested_page(r, page, per_page).await
    }

    async fn set_reviewers(
        &self,
        r: &RemoteRef,
        number: u64,
        add: &[String],
        remove: &[String],
    ) -> Result<()> {
        self.edit_reviewers(r, number, add, remove).await
    }

    fn invalidate_repo_reads(&self, r: &RemoteRef) {
        super::client::invalidate_scope(&format!(
            "{}/repos/{}/{}/pulls",
            self.base, r.owner, r.repo
        ));
    }

    async fn get_pr(&self, r: &RemoteRef, number: u64) -> Result<PrDetail> {
        // A PR detail must be WHOLE, so every comment list follows `Link
        // rel="next"` (capped at 20 pages inside `paginate_json`) instead of
        // silently stopping at 100. Launch PR metadata (+ chained CI once
        // `head.sha` lands), issue comments, review comments, reviews, GraphQL
        // thread resolution, and `me()` concurrently in ONE `tokio::join!`.
        let list = |p: String| {
            self.http.paginate_json_cached(
                self.req(reqwest::Method::GET, &p)
                    .query(&[("per_page", "100")]),
                self.http.client(),
                self.auth_header(),
            )
        };
        let pr_and_ci = async {
            let pr = self.pr_raw(r, number).await?;
            let head_sha = vstr(&pr, &["head", "sha"]);
            let ci = self.fetch_ci_status_for_sha(r, &head_sha).await;
            Ok::<_, otto_core::Error>((pr, ci))
        };
        let threads_memo_url = self.threads_memo_url(r, number);
        let threads_gen = crate::providers::client::write_generation(&threads_memo_url);
        let (pr_and_ci, issue_comments, review_comments, reviews, me, threads) = tokio::join!(
            pr_and_ci,
            // General (issue) comments — flat thread.
            list(format!("{}/{number}/comments", Self::issues_path(r))),
            // Inline review comments — threaded via in_reply_to_id.
            list(format!("{}/{number}/comments", Self::prs_path(r))),
            // Reviews → approvals, and their summary bodies.
            list(format!("{}/{number}/reviews", Self::prs_path(r))),
            self.me(),
            // Best-effort GraphQL thread resolution state, launched concurrently
            // with the REST reads so PR opens never pay an extra serial RTT.
            self.fetch_review_threads(r, number),
        );
        let (pr, ci) = pr_and_ci?;
        let me = me.as_ref();
        let issue_comments = Value::Array(issue_comments?);
        let review_comments = Value::Array(review_comments?);
        let reviews = Value::Array(reviews?);
        if varr(&review_comments, &[]).is_empty() && threads.is_err() {
            // No inline review comments exist on this PR, so a failed GraphQL
            // probe (e.g. unconfigured endpoint) does not need to re-fire on a
            // cached re-open within TTL; any write to the repo clears the memo.
            let auth = format!("Bearer {}", self.token);
            crate::providers::client::memo_store(
                &threads_memo_url,
                &auth,
                "[]".to_string(),
                threads_gen,
            );
        }

        // General comments: issue comments plus each submitted review's
        // summary body ("Request changes: …" is often the comment that
        // matters most) — inline review comments stay in their threads below.
        let mut comments: Vec<PrComment> = varr(&issue_comments, &[])
            .iter()
            .map(|c| comment_for(c, None, None, me))
            .chain(varr(&reviews, &[]).iter().filter_map(review_body_comment))
            .collect();
        comments.sort_by_key(|c| c.created_at);

        // Build review-comment threads in O(R + T) via HashMap<u64, usize>.
        let mut top: Vec<PrComment> = Vec::new();
        let mut top_index: std::collections::HashMap<u64, usize> = std::collections::HashMap::new();
        let mut replies: Vec<(u64, PrComment)> = Vec::new();
        for c in varr(&review_comments, &[]) {
            let path = vstr_opt(c, &["path"]);
            let (line, side, outdated) = review_anchor(c);
            let mut pc = comment_for(c, path, line, me);
            pc.side = side;
            pc.outdated = outdated;
            match c.get("in_reply_to_id").and_then(Value::as_u64) {
                Some(parent) => replies.push((parent, pc)),
                None => {
                    if let Ok(id_num) = pc.id.parse::<u64>() {
                        top_index.insert(id_num, top.len());
                    }
                    top.push(pc);
                }
            }
        }
        for (parent, reply) in replies {
            if let Some(&idx) = top_index.get(&parent) {
                top[idx].replies.push(reply);
            } else {
                top.push(reply); // orphan — surface as top-level
            }
        }
        // Resolution state — a missing scope or a network hiccup must never
        // fail the PR fetch.
        if !top.is_empty() {
            match threads {
                Ok(nodes) => apply_thread_resolution(&mut top, &nodes),
                Err(e) => {
                    tracing::debug!("github review-thread resolution unavailable: {e}")
                }
            }
        }
        // Which reactions are the caller's: a bounded, best-effort read.
        self.stamp_my_reactions(r, &mut comments, &mut top, me)
            .await;
        comments.append(&mut top);

        let (approved_by, reviewers) = build_reviewers_and_approvals(&pr, &reviews, me);

        let mut summary = summary_for(&pr, me);
        summary.ci_status = Some(ci.state.clone());

        Ok(PrDetail {
            summary,
            description_md: vstr(&pr, &["body"]),
            comments,
            approved_by,
            reviewers,
            mergeable: vbool(&pr, &["mergeable"]),
            reactions_supported: true,
            merge_checks: merge_checks_from(&pr),
            task_count: None,
        })
    }

    async fn get_pr_readiness(&self, r: &RemoteRef, number: u64) -> Result<PrDetail> {
        let pr_and_ci = async {
            let pr = self.pr_raw(r, number).await?;
            let head_sha = vstr(&pr, &["head", "sha"]);
            let ci = self.fetch_ci_status_for_sha(r, &head_sha).await;
            Ok::<_, otto_core::Error>((pr, ci))
        };
        let reviews_fut = self.http.paginate_json_cached(
            self.req(
                reqwest::Method::GET,
                &format!("{}/{number}/reviews", Self::prs_path(r)),
            )
            .query(&[("per_page", "100")]),
            self.http.client(),
            self.auth_header(),
        );
        let (pr_and_ci, reviews, me) = tokio::join!(pr_and_ci, reviews_fut, self.me());
        let (pr, ci) = pr_and_ci?;
        let reviews = Value::Array(reviews?);
        let me = me.as_ref();
        let (approved_by, reviewers) = build_reviewers_and_approvals(&pr, &reviews, me);
        let mut summary = summary_for(&pr, me);
        summary.ci_status = Some(ci.state.clone());
        Ok(PrDetail {
            summary,
            description_md: vstr(&pr, &["body"]),
            comments: Vec::new(),
            approved_by,
            reviewers,
            mergeable: vbool(&pr, &["mergeable"]),
            reactions_supported: true,
            merge_checks: merge_checks_from(&pr),
            task_count: None,
        })
    }

    async fn get_issue(&self, r: &RemoteRef, number: u64) -> Result<otto_core::api::IssueLite> {
        let v: Value = self
            .http
            .json(self.req(
                reqwest::Method::GET,
                &format!("{}/{number}", Self::issues_path(r)),
            ))
            .await?;
        Ok(otto_core::api::IssueLite {
            number,
            title: vstr(&v, &["title"]),
            body: vstr(&v, &["body"]),
            url: vstr(&v, &["html_url"]),
            state: vstr(&v, &["state"]),
        })
    }

    async fn get_pr_diff(&self, r: &RemoteRef, number: u64) -> Result<DiffResp> {
        let text = self
            .http
            .text(
                self.req(
                    reqwest::Method::GET,
                    &format!("{}/{number}", Self::prs_path(r)),
                )
                .header("Accept", "application/vnd.github.diff"),
            )
            .await;
        match text {
            Ok(text) => {
                crate::local::off_runtime(text.len(), move || crate::parse::parse_diff(&text)).await
            }
            // GitHub refuses the `.diff` media type past 300 files / 20k
            // lines (406 "the diff exceeded the maximum…"). The per-file
            // listing still answers: counts for every file and a patch for
            // all but the biggest — a degraded diff instead of an error.
            Err(e) if diff_too_large(&e) => self.pr_files_diff(r, number).await,
            Err(e) => Err(e),
        }
    }

    async fn create_pr(&self, r: &RemoteRef, req: &CreatePrReq) -> Result<PrSummary> {
        let v = self
            .http
            .json(
                self.req(reqwest::Method::POST, &Self::prs_path(r))
                    .json(&create_pr_body(req)),
            )
            .await?;
        let mut summary = summary_from(&v);
        // Opened with this credential: the author is the caller.
        summary.is_mine = true;
        // Reviewers: the create endpoint doesn't take them — request them in a
        // best-effort second call. A failure must not fail the (already open)
        // PR; it surfaces as a warning on the response instead.
        if let Some(reviewers) = req.reviewers.as_ref().filter(|l| !l.is_empty()) {
            if let Some(payload) = reviewers::reviewer_request_body(reviewers) {
                let path = format!(
                    "{}/{}/requested_reviewers",
                    Self::prs_path(r),
                    summary.number
                );
                if let Err(e) = self
                    .http
                    .ok(self.req(reqwest::Method::POST, &path).json(&payload))
                    .await
                {
                    summary
                        .reviewer_warnings
                        .push(reviewer_warning(reviewers, &e.to_string()));
                }
            }
        }
        Ok(summary)
    }

    async fn update_pr(&self, r: &RemoteRef, number: u64, req: &UpdatePrReq) -> Result<()> {
        let mut body = serde_json::Map::new();
        if let Some(t) = &req.title {
            body.insert("title".into(), json!(t));
        }
        if let Some(d) = &req.description {
            body.insert("body".into(), json!(d));
        }
        if body.is_empty() {
            return Ok(());
        }
        self.http
            .ok(self
                .req(
                    reqwest::Method::PATCH,
                    &format!("{}/{number}", Self::prs_path(r)),
                )
                .json(&Value::Object(body)))
            .await
    }

    async fn comment(&self, r: &RemoteRef, number: u64, c: &NewPrCommentReq) -> Result<PrComment> {
        Ok(own(self.post_comment(r, number, c).await?))
    }

    /// `PATCH` the review comment (`/pulls/comments/{id}`) or the issue
    /// comment (`/issues/comments/{id}`) — whichever list the id is in. A
    /// review summary (`review-<id>`) is not editable from Otto.
    async fn edit_comment(
        &self,
        r: &RemoteRef,
        number: u64,
        comment_id: &str,
        body: &str,
    ) -> Result<PrComment> {
        refuse_review_summary(comment_id, "edited")?;
        let repo = Self::repo_path(r);
        let url = match self.comment_kind(r, number, comment_id).await? {
            GhComment::Review(id) => format!("{repo}/pulls/comments/{id}"),
            GhComment::Issue(id, _) => format!("{repo}/issues/comments/{id}"),
        };
        let v = self
            .http
            .json(
                self.req(reqwest::Method::PATCH, &url)
                    .json(&json!({ "body": body })),
            )
            .await?;
        let path = vstr_opt(&v, &["path"]);
        let (line, side, outdated) = if path.is_some() {
            review_anchor(&v)
        } else {
            (None, None, false)
        };
        let mut pc = comment_from(&v, path, line);
        pc.side = side;
        pc.outdated = outdated;
        Ok(own(pc))
    }

    /// `DELETE` the review or issue comment the id names.
    async fn delete_comment(&self, r: &RemoteRef, number: u64, comment_id: &str) -> Result<()> {
        refuse_review_summary(comment_id, "deleted")?;
        let repo = Self::repo_path(r);
        let path = match self.comment_kind(r, number, comment_id).await? {
            GhComment::Review(id) => format!("{repo}/pulls/comments/{id}"),
            GhComment::Issue(id, _) => format!("{repo}/issues/comments/{id}"),
        };
        self.http.ok(self.req(reqwest::Method::DELETE, &path)).await
    }

    /// GitHub diffs a PR as `base...head` (from their merge base).
    async fn pr_diff_target(
        &self,
        r: &RemoteRef,
        number: u64,
    ) -> Result<Option<crate::local::DiffTarget>> {
        let pr = self.pr_raw(r, number).await?;
        let (base, head) = (vstr(&pr, &["base", "sha"]), vstr(&pr, &["head", "sha"]));
        Ok((!base.is_empty() && !head.is_empty())
            .then_some(crate::local::DiffTarget::MergeBase(base, head)))
    }

    /// See [`reactions`]: review and issue comments each have their own
    /// reaction endpoints; a review summary has none.
    async fn set_reaction(
        &self,
        r: &RemoteRef,
        number: u64,
        comment_id: &str,
        key: otto_core::api::ReactionKey,
        on: bool,
    ) -> Result<Vec<otto_core::api::PrReaction>> {
        self.set_reaction_impl(r, number, comment_id, key, on).await
    }

    async fn unapprove(&self, r: &RemoteRef, number: u64) -> Result<()> {
        self.dismiss_own_review(r, number, "APPROVED").await
    }

    async fn withdraw_request_changes(&self, r: &RemoteRef, number: u64) -> Result<()> {
        self.dismiss_own_review(r, number, "CHANGES_REQUESTED")
            .await
    }

    /// GraphQL `resolveReviewThread` / `unresolveReviewThread` — `thread_id`
    /// is the reviewThread node id from `get_pr` (not a REST comment id).
    async fn resolve_pr_thread(
        &self,
        r: &RemoteRef,
        number: u64,
        thread_id: &str,
        resolved: bool,
    ) -> Result<()> {
        let m = if resolved {
            "mutation($id:ID!){resolveReviewThread(input:{threadId:$id}){thread{id}}}"
        } else {
            "mutation($id:ID!){unresolveReviewThread(input:{threadId:$id}){thread{id}}}"
        };
        let out = self
            .graphql(m, json!({ "id": thread_id }))
            .await
            .map(|_| ());
        // GraphQL writes skip the automatic scope clear (the endpoint also
        // serves reads): drop this repo's cached reads, the thread memo with
        // them, so the next PR read shows the new state. Even on an error —
        // the mutation may have landed.
        crate::providers::client::invalidate_scope(&self.threads_memo_url(r, number));
        out
    }

    async fn approve(&self, r: &RemoteRef, number: u64) -> Result<()> {
        self.approve_pinned(r, number, None).await
    }

    /// `commit_id` records the approval on the commit the reviewer read, not
    /// on a head the author pushed since.
    async fn approve_pinned(&self, r: &RemoteRef, number: u64, pin: Option<&str>) -> Result<()> {
        let mut body = json!({ "event": "APPROVE" });
        if let Some(sha) = pin.map(str::trim).filter(|s| !s.is_empty()) {
            body["commit_id"] = json!(sha);
        }
        self.http
            .ok(self
                .req(
                    reqwest::Method::POST,
                    &format!("{}/{number}/reviews", Self::prs_path(r)),
                )
                .json(&body))
            .await
    }

    async fn merge(
        &self,
        r: &RemoteRef,
        number: u64,
        strategy: MergeStrategy,
        delete_source_branch: bool,
    ) -> Result<()> {
        self.merge_with(r, number, strategy, delete_source_branch, None)
            .await
    }

    async fn merge_pinned(
        &self,
        r: &RemoteRef,
        number: u64,
        strategy: MergeStrategy,
        delete_source_branch: bool,
        expected_head_sha: Option<&str>,
    ) -> Result<()> {
        self.merge_with(r, number, strategy, delete_source_branch, expected_head_sha)
            .await
    }

    async fn decline(&self, r: &RemoteRef, number: u64) -> Result<()> {
        self.http
            .ok(self
                .req(
                    reqwest::Method::PATCH,
                    &format!("{}/{number}", Self::prs_path(r)),
                )
                .json(&json!({ "state": "closed" })))
            .await
    }

    async fn request_changes(&self, r: &RemoteRef, number: u64, body: Option<&str>) -> Result<()> {
        let b = body.unwrap_or("Changes requested.");
        self.http
            .ok(self
                .req(
                    reqwest::Method::POST,
                    &format!("{}/{number}/reviews", Self::prs_path(r)),
                )
                .json(&json!({ "event": "REQUEST_CHANGES", "body": b })))
            .await
    }

    async fn list_pr_commits(&self, r: &RemoteRef, number: u64) -> Result<Vec<PrCommit>> {
        // Paginated: a PR with more than 100 commits lost the rest silently
        // (GitHub itself caps this list at 250).
        let rows = self
            .http
            .paginate_json_cached(
                self.req(
                    reqwest::Method::GET,
                    &format!("{}/{number}/commits", Self::prs_path(r)),
                )
                .query(&[("per_page", "100")]),
                self.http.client(),
                self.auth_header(),
            )
            .await?;
        let commits = rows
            .iter()
            .map(|c| {
                let sha = super::vstr(c, &["sha"]);
                let short_sha = sha.chars().take(7).collect();
                let message = super::vstr(c, &["commit", "message"]);
                let subject = message.lines().next().unwrap_or("").to_string();
                let author = super::vstr(c, &["commit", "author", "name"]);
                let date = super::ts(&super::vstr(c, &["commit", "author", "date"]));
                PrCommit {
                    sha,
                    short_sha,
                    author,
                    date,
                    subject,
                }
            })
            .collect();
        Ok(commits)
    }

    /// Repo collaborators (anyone with access — the set GitHub accepts as
    /// requested reviewers), filtered by `q` on login/display name.
    async fn list_collaborators(
        &self,
        r: &RemoteRef,
        q: &str,
    ) -> Result<Vec<otto_core::api::Collaborator>> {
        // Every page (Link-following, ≤ 20 × 100): one page silently dropped
        // reviewers past the first 100 in large orgs — and that cut list is
        // what the typeahead caches.
        let path = format!("{}/collaborators", Self::repo_path(r));
        let rows = self
            .http
            .paginate_json(
                self.req(reqwest::Method::GET, &path)
                    .query(&[("per_page", "100")]),
                self.http.client(),
                self.auth_header(),
            )
            .await?;
        let needle = q.to_ascii_lowercase();
        let nb = needle.as_bytes();
        Ok(rows
            .iter()
            .map(collaborator_from)
            .filter(|c| {
                nb.is_empty()
                    || crate::http::collaborators_routes::contains_ascii_ci_lower(&c.name, nb)
                    || crate::http::collaborators_routes::contains_ascii_ci_lower(
                        &c.display_name,
                        nb,
                    )
            })
            .collect())
    }

    /// `GET /user` with the bound token: proves authentication and echoes the
    /// classic-PAT scopes from the `x-oauth-scopes` header (absent for
    /// fine-grained PATs — scopes stay empty).
    async fn verify_token(&self) -> Result<super::TokenCheck> {
        let resp = self
            .http
            .send(self.req(reqwest::Method::GET, "/user"))
            .await?;
        let scopes = scopes_header(resp.headers());
        let v: Value = resp
            .json()
            .await
            .map_err(|e| otto_core::Error::Upstream(format!("github: bad json: {e}")))?;
        Ok(super::TokenCheck {
            login: vstr(&v, &["login"]),
            warning: super::write_scope_warning(
                otto_core::domain::GitProviderKind::Github,
                &scopes,
            ),
            scopes,
        })
    }

    async fn list_repos(
        &self,
        namespace: &str,
        query: Option<&str>,
    ) -> Result<Vec<RemoteRepoSummary>> {
        fn repo_from(v: &serde_json::Value) -> RemoteRepoSummary {
            RemoteRepoSummary {
                full_name: vstr(v, &["full_name"]),
                name: vstr(v, &["name"]),
                clone_url: vstr(v, &["clone_url"]),
                ssh_url: vstr(v, &["ssh_url"]),
                description: vstr(v, &["description"]),
                private: vbool(v, &["private"]).unwrap_or(false),
                updated_at: vstr(v, &["updated_at"]),
            }
        }

        if let Some(q) = query {
            if !q.is_empty() {
                // Search endpoint: q = "<query> org:<namespace>"
                let encoded = percent_encode_query(&format!("{q} org:{namespace}"));
                let url = format!("/search/repositories?per_page=50&q={encoded}");
                let v = self.http.json(self.req(reqwest::Method::GET, &url)).await?;
                return Ok(varr(&v, &["items"]).iter().map(repo_from).collect());
            }
        }

        // No query: try org first, fall back to user.
        let encoded_ns = urlencoding::encode(namespace);
        let org_url = format!("/orgs/{encoded_ns}/repos?per_page=50&sort=updated");
        match self
            .http
            .json(self.req(reqwest::Method::GET, &org_url))
            .await
        {
            Ok(v) => Ok(varr(&v, &[]).iter().map(repo_from).collect()),
            // Only a 404 means "not an org": a rate limit is not a missing user.
            Err(Error::NotFound(_)) => {
                // `/users/{u}/repos` is public repos only, even for the token's
                // own account; its private ones come from `/user/repos`.
                let me = self
                    .http
                    .get_cached_json(self.req(reqwest::Method::GET, "/user"))
                    .await
                    .map(|u| vstr(&u, &["login"]))
                    .unwrap_or_default();
                let user_url = if me.eq_ignore_ascii_case(namespace) {
                    "/user/repos?affiliation=owner&per_page=50&sort=updated".to_string()
                } else {
                    format!("/users/{encoded_ns}/repos?per_page=50&sort=updated")
                };
                let v = self
                    .http
                    .json(self.req(reqwest::Method::GET, &user_url))
                    .await?;
                Ok(varr(&v, &[]).iter().map(repo_from).collect())
            }
            Err(e) => Err(e),
        }
    }

    async fn pr_diff_meta(&self, r: &RemoteRef, number: u64) -> Result<super::PrDiffMeta> {
        let pr = self.pr_raw(r, number).await?;
        Ok(super::PrDiffMeta {
            head_sha: vstr_opt(&pr, &["head", "sha"]),
            base_sha: vstr_opt(&pr, &["base", "sha"]),
            total_files: pr.get("changed_files").and_then(Value::as_u64),
        })
    }

    async fn ci_status(&self, r: &RemoteRef, number: u64) -> CiStatus {
        self.fetch_ci_status(r, number).await
    }

    /// Check-runs for the PR head sha plus the combined commit-status rows — the
    /// same pair [`Github::fetch_ci_status_for_sha`] aggregates, kept per row.
    /// A statuses read that fails (a fine-grained token without "Commit
    /// statuses: read") doesn't hide the check-runs it can see.
    async fn list_checks(&self, r: &RemoteRef, number: u64) -> Result<Vec<PrCheck>> {
        let sha = vstr(&self.pr_raw(r, number).await?, &["head", "sha"]);
        if sha.is_empty() {
            return Ok(Vec::new());
        }
        let (runs, statuses) = tokio::join!(
            self.check_run_rows(r, &sha, false),
            self.status_rows(r, &sha, false),
        );
        let mut rows = runs?;
        match statuses {
            Ok(v) => rows.extend(v),
            Err(e) if rows.is_empty() => return Err(e),
            Err(_) => rows.push(unread_row("commit statuses")),
        }
        Ok(rows)
    }

    /// Coherent single-head snapshot of GitHub PR checks, aggregate CI status,
    /// synthetic merge-commit evidence (`refs/pull/{n}/merge`), and merge
    /// requirements (OT-14.18 / OT-14.19).
    async fn pr_checks_snapshot(
        &self,
        r: &RemoteRef,
        number: u64,
    ) -> Result<super::PrChecksSnapshot> {
        let pr = self
            .http
            .json(self.req(
                reqwest::Method::GET,
                &format!("{}/{number}", Self::prs_path(r)),
            ))
            .await?;
        let head_sha = vstr_opt(&pr, &["head", "sha"]);
        let base_sha = vstr_opt(&pr, &["base", "sha"]);
        let merge_commit_sha = vstr_opt(&pr, &["merge_commit_sha"]);
        let merge_checks = merge_checks_from(&pr);
        let Some(sha) = head_sha.as_deref() else {
            return Ok(super::PrChecksSnapshot {
                ci: CiStatus::none(),
                checks: Vec::new(),
                head_sha,
                base_sha,
                tested_sha: None,
                ci_ref: None,
                merge_commit_sha,
                merge_checks,
            });
        };

        let (runs, statuses) = tokio::join!(
            self.check_run_rows(r, sha, false),
            self.status_rows(r, sha, false),
        );
        let mut head_rows = runs?;
        match statuses {
            Ok(v) => head_rows.extend(v),
            Err(e) if head_rows.is_empty() => return Err(e),
            Err(_) => head_rows.push(unread_row("commit statuses")),
        }
        for row in &mut head_rows {
            row.target_sha = Some(sha.to_string());
        }

        // Check whether GitHub Actions / CI ran against the synthetic merge
        // commit (`refs/pull/{number}/merge`) when `merge_commit_sha` differs
        // from `head.sha`. Preserve check identity by `(name, target_sha)` and
        // ensure the aggregate `ci` verdict strictly matches the displayed
        // `tested_sha` (OT-14.19).
        let mut tested_sha = Some(sha.to_string());
        let mut ci_ref = Some(format!("refs/pull/{number}/head"));
        let mut rows = head_rows;
        let mut verdict_rows: Option<Vec<PrCheck>> = None;
        if let Some(msha) = merge_commit_sha
            .as_deref()
            .filter(|m| !m.eq_ignore_ascii_case(sha))
        {
            if let Ok(mut merge_runs) = self.check_run_rows(r, msha, false).await {
                if !merge_runs.is_empty() {
                    for mr in &mut merge_runs {
                        mr.target_sha = Some(msha.to_string());
                    }
                    tested_sha = Some(msha.to_string());
                    ci_ref = Some(format!("refs/pull/{number}/merge"));
                    // Put the tested synthetic-merge checks first and preserve
                    // head-commit checks with distinct `target_sha` identity
                    // instead of collapsing same-name checks across commits.
                    let mut combined = merge_runs.clone();
                    for hr in rows {
                        let dup_same_target = combined.iter().any(|existing| {
                            existing.name == hr.name && existing.target_sha == hr.target_sha
                        });
                        if !dup_same_target {
                            combined.push(hr);
                        }
                    }
                    rows = combined;
                    verdict_rows = Some(merge_runs);
                }
            }
        }

        let ci = ci_from_checks(verdict_rows.as_deref().unwrap_or(&rows));
        Ok(super::PrChecksSnapshot {
            ci,
            checks: rows,
            head_sha,
            base_sha,
            tested_sha,
            ci_ref,
            merge_commit_sha,
            merge_checks,
        })
    }

    /// GitHub returns `github-authentication-token-expiration` on any
    /// authenticated call for fine-grained PATs / GitHub-App tokens. We make a
    /// cheap `GET /user` and read the header; absent header ⇒ token does not
    /// expire (classic PAT without expiry) ⇒ `Ok(None)`.
    async fn token_expiry(&self) -> Result<Option<DateTime<Utc>>> {
        let resp = self
            .http
            .send(self.req(reqwest::Method::GET, "/user"))
            .await?;
        let raw = resp
            .headers()
            .get("github-authentication-token-expiration")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        Ok(raw.as_deref().and_then(parse_github_expiry))
    }
}

impl Github {
    /// [`super::GitProvider::comment`] without the `can_edit` stamp. A reply to a
    /// GENERAL comment (or a review summary) cannot thread on GitHub —
    /// `in_reply_to` takes review-comment ids only, and an issue-comment id
    /// there is an error — so it is posted as an issue comment quoting the
    /// comment it answers.
    async fn post_comment(
        &self,
        r: &RemoteRef,
        number: u64,
        c: &NewPrCommentReq,
    ) -> Result<PrComment> {
        if let Some(reply_to) = &c.in_reply_to {
            let parent = match reply_to.strip_prefix("review-") {
                Some(review) => {
                    let review: u64 = review
                        .parse()
                        .map_err(|_| Error::Invalid(format!("bad comment id: {reply_to}")))?;
                    let rv = self
                        .http
                        .json(self.req(
                            reqwest::Method::GET,
                            &format!("{}/{number}/reviews/{review}", Self::prs_path(r)),
                        ))
                        .await?;
                    Some(rv)
                }
                None => match self.comment_kind(r, number, reply_to).await? {
                    GhComment::Issue(_, v) => Some(v),
                    GhComment::Review(_) => None,
                },
            };
            if let Some(parent) = parent {
                let body = quote_reply(
                    &vstr(&parent, &["user", "login"]),
                    &vstr(&parent, &["body"]),
                    &c.body,
                );
                let v = self
                    .http
                    .json(
                        self.req(
                            reqwest::Method::POST,
                            &format!("{}/{number}/comments", Self::issues_path(r)),
                        )
                        .json(&json!({ "body": body })),
                    )
                    .await?;
                return Ok(comment_from(&v, None, None));
            }
            // Reply to an inline review comment thread.
            let id: u64 = reply_to
                .parse()
                .map_err(|_| Error::Invalid(format!("bad comment id: {reply_to}")))?;
            let v = self
                .http
                .json(
                    self.req(
                        reqwest::Method::POST,
                        &format!("{}/{number}/comments", Self::prs_path(r)),
                    )
                    .json(&json!({ "body": c.body, "in_reply_to": id })),
                )
                .await?;
            let path = vstr_opt(&v, &["path"]);
            let (line, side, outdated) = review_anchor(&v);
            let mut pc = comment_from(&v, path, line);
            pc.side = side;
            pc.outdated = outdated;
            return Ok(pc);
        }
        // Inline comment: needs the head commit sha — the one the reviewer
        // saw when the client sends it, else the PR's current head.
        if let (Some(path), Some(line)) = (&c.path, c.line) {
            let commit_id = match c.commit_id.as_deref().filter(|s| !s.trim().is_empty()) {
                Some(sha) => sha.to_string(),
                None => vstr(&self.pr_raw(r, number).await?, &["head", "sha"]),
            };
            let v = self
                .http
                .json(
                    self.req(
                        reqwest::Method::POST,
                        &format!("{}/{number}/comments", Self::prs_path(r)),
                    )
                    .json(&inline_comment_body(c, path, line, &commit_id)),
                )
                .await?;
            let mut pc = comment_from(&v, Some(path.clone()), Some(line));
            pc.side = Some(c.side.unwrap_or_default());
            return Ok(pc);
        }
        // A file comment (path, no line) stays on the file: `subject_type: file`.
        if let Some(path) = c.path.as_deref().filter(|p| !p.is_empty()) {
            let commit_id = match c.commit_id.as_deref().filter(|s| !s.trim().is_empty()) {
                Some(sha) => sha.to_string(),
                None => vstr(&self.pr_raw(r, number).await?, &["head", "sha"]),
            };
            let v = self
                .http
                .json(
                    self.req(
                        reqwest::Method::POST,
                        &format!("{}/{number}/comments", Self::prs_path(r)),
                    )
                    .json(&json!({
                        "body": c.body,
                        "commit_id": commit_id,
                        "path": path,
                        "subject_type": "file",
                    })),
                )
                .await?;
            return Ok(comment_from(&v, Some(path.to_string()), None));
        }
        // General comment → issue comment.
        let v = self
            .http
            .json(
                self.req(
                    reqwest::Method::POST,
                    &format!("{}/{number}/comments", Self::issues_path(r)),
                )
                .json(&json!({ "body": c.body })),
            )
            .await?;
        Ok(comment_from(&v, None, None))
    }
}

/// The PR's `mergeable_state` as merge checks — only what that one field
/// honestly says (GitHub computes it asynchronously: `unknown` or absent ⇒
/// nothing). `blocked` folds every unmet branch-protection rule (required
/// reviews, required checks) into one row, as GitHub's own field does.
pub(crate) fn merge_checks_from(pr: &Value) -> Vec<otto_core::api::MergeCheck> {
    use otto_core::api::MergeCheck;
    if vstr(pr, &["state"]) != "open" || vstr_opt(pr, &["merged_at"]).is_some() {
        return Vec::new();
    }
    let check = |key: &str, label: &str, passed: bool, detail: Option<&str>| MergeCheck {
        key: key.into(),
        label: label.into(),
        passed,
        detail: detail.map(str::to_string),
    };
    let conflicts = |passed: bool| {
        check(
            "conflicts",
            "No conflicts with the base branch",
            passed,
            (!passed).then_some("Resolve the conflicts before merging"),
        )
    };
    let rules = |passed: bool| {
        check(
            "branch_protection",
            "Branch protection rules satisfied",
            passed,
            (!passed).then_some("Required reviews or required checks are missing"),
        )
    };
    // The conflict row only when GitHub's own `mergeable` says so.
    let mut out: Vec<MergeCheck> = vbool(pr, &["mergeable"])
        .map(conflicts)
        .into_iter()
        .collect();
    let conflict_known = !out.is_empty();
    out.extend(match vstr(pr, &["mergeable_state"]).as_str() {
        "clean" | "has_hooks" => vec![rules(true)],
        "unstable" => vec![
            rules(true),
            check(
                "checks",
                "All checks have passed",
                false,
                Some("Some non-required checks are failing or pending"),
            ),
        ],
        "blocked" => vec![rules(false)],
        "behind" => vec![check(
            "up_to_date",
            "Up to date with the base branch",
            false,
            Some("The base branch has newer commits that must be merged in"),
        )],
        "dirty" if !conflict_known => vec![conflicts(false)],
        "draft" => vec![check(
            "draft",
            "Ready for review",
            false,
            Some("A draft pull request cannot be merged"),
        )],
        // `unknown` (still computing) or absent: nothing more is known.
        _ => Vec::new(),
    });
    out
}

/// A comment this credential just wrote: the caller's own.
fn own(mut c: PrComment) -> PrComment {
    c.can_edit = true;
    c
}

/// Review summaries (`review-<id>`) are edited/deleted on GitHub itself.
fn refuse_review_summary(comment_id: &str, verb: &str) -> Result<()> {
    if comment_id.starts_with("review-") {
        return Err(Error::Invalid(format!(
            "a GitHub review summary can't be {verb} from Otto — open the PR on GitHub"
        )));
    }
    Ok(())
}

/// Warning attached to a create-PR response when the post-create reviewer
/// request fails: the PR is open, only the review request was lost.
fn reviewer_warning(names: &[String], err: &str) -> String {
    format!("could not request reviewer(s) {}: {err}", names.join(", "))
}

/// One collaborator row → common DTO (`login` is the requestable handle).
fn collaborator_from(v: &Value) -> otto_core::api::Collaborator {
    let login = vstr(v, &["login"]);
    let name = vstr(v, &["name"]);
    otto_core::api::Collaborator {
        display_name: if name.is_empty() { login.clone() } else { name },
        name: login,
    }
}

/// Comma-separated `x-oauth-scopes` response header → scope list (also sent by
/// Bitbucket Cloud; absent for GitHub fine-grained PATs).
pub(crate) fn scopes_header(headers: &reqwest::header::HeaderMap) -> Vec<String> {
    headers
        .get("x-oauth-scopes")
        .and_then(|v| v.to_str().ok())
        .map(|s| {
            s.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Parse GitHub's token-expiration header. Observed forms:
/// `2024-12-31 23:59:59 UTC`, `2024-12-31 23:59:59 +0000`, and plain RFC3339.
fn parse_github_expiry(s: &str) -> Option<DateTime<Utc>> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    // RFC3339 (e.g. when GitHub returns ISO form).
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Some(dt.with_timezone(&Utc));
    }
    // "UTC" suffix → treat the naive datetime as UTC.
    if let Some(naive) = s.strip_suffix(" UTC") {
        if let Ok(ndt) = chrono::NaiveDateTime::parse_from_str(naive.trim(), "%Y-%m-%d %H:%M:%S") {
            return Some(DateTime::<Utc>::from_naive_utc_and_offset(ndt, Utc));
        }
    }
    // Numeric offset (e.g. "+0000").
    if let Ok(dt) = DateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S %z") {
        return Some(dt.with_timezone(&Utc));
    }
    None
}

/// `PUT /pulls/{n}/merge` body: the method plus, when pinned, the head `sha`
/// GitHub must still see (409 "Head branch was modified" otherwise).
fn merge_json(method: &str, expected_head_sha: Option<&str>) -> serde_json::Value {
    let mut body = json!({ "merge_method": method });
    if let Some(sha) = expected_head_sha.map(str::trim).filter(|s| !s.is_empty()) {
        body["sha"] = json!(sha);
    }
    body
}

/// Parse a small inline check-runs JSON fixture into a CiStatus aggregate.
/// Used by tests; not exposed to the public API.
/// Percent-encode each `/`-separated segment of a branch name for a REST path.
/// Unencoded, a `#` truncates the path (everything after it is a fragment):
/// deleting `fix#123` would delete an unrelated branch named `fix` (S2-307).
/// `/` stays a separator — GitHub's ref routes take `heads/feat/x` as is.
pub(crate) fn encode_ref_path(name: &str) -> String {
    name.split('/')
        .map(|seg| urlencoding::encode(seg).into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
fn parse_check_runs_fixture(json_str: &str) -> crate::types::CiStatus {
    let v: serde_json::Value = serde_json::from_str(json_str).unwrap_or_default();
    let runs = varr(&v, &["check_runs"]);
    let total = runs.len() as u32;
    let mut passed = 0u32;
    let mut failed = 0u32;
    let mut pending = 0u32;
    let mut run_url: Option<String> = None;
    for run in runs {
        let conclusion = vstr(run, &["conclusion"]);
        let status = vstr(run, &["status"]);
        if run_url.is_none() {
            run_url = vstr_opt(run, &["html_url"]);
        }
        match (status.as_str(), conclusion.as_str()) {
            (_, "success") | (_, "neutral") | (_, "skipped") => passed += 1,
            (_, "failure") | (_, "cancelled") | (_, "timed_out") | (_, "action_required") => {
                failed += 1
            }
            _ => pending += 1,
        }
    }
    let state = if failed > 0 {
        "failure"
    } else if pending > 0 {
        "pending"
    } else if passed == total && total > 0 {
        "success"
    } else {
        "none"
    };
    crate::types::CiStatus {
        state: state.to_string(),
        total,
        passed,
        failed,
        url: run_url,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        apply_thread_resolution, collaborator_from, comment_from, create_pr_body, encode_ref_path,
        parse_check_runs_fixture, parse_github_expiry, reviewer_warning, scopes_header,
        summary_from,
    };
    use chrono::{Datelike, Timelike};
    use otto_core::api::CreatePrReq;

    #[test]
    fn thread_resolution_joins_by_database_id() {
        let mut top = vec![
            comment_from(
                &serde_json::json!({"id": 101, "user": {"login": "a"}, "body": "x",
                                    "created_at": "2026-01-01T00:00:00Z"}),
                Some("f.rs".into()),
                Some(3),
            ),
            comment_from(
                &serde_json::json!({"id": 202, "user": {"login": "b"}, "body": "y",
                                    "created_at": "2026-01-01T00:00:00Z"}),
                Some("g.rs".into()),
                Some(9),
            ),
        ];
        let nodes = vec![serde_json::json!({
            "id": "PRRT_abc", "isResolved": true,
            "comments": {"nodes": [{"databaseId": 101}]}
        })];
        apply_thread_resolution(&mut top, &nodes);
        assert!(top[0].resolved);
        assert_eq!(top[0].thread_id.as_deref(), Some("PRRT_abc"));
        // Comment 202 has no thread node → untouched defaults.
        assert!(!top[1].resolved);
        assert!(top[1].thread_id.is_none());
    }

    fn req(draft: Option<bool>, reviewers: Option<Vec<String>>) -> CreatePrReq {
        CreatePrReq {
            title: "t".into(),
            description: "d".into(),
            source_branch: "feat/x".into(),
            target_branch: "main".into(),
            draft,
            reviewers,
        }
    }

    #[test]
    fn create_body_includes_draft_only_when_set() {
        let b = create_pr_body(&req(Some(true), None));
        assert_eq!(b["draft"], serde_json::json!(true));
        assert_eq!(b["title"], serde_json::json!("t"));
        assert_eq!(b["head"], serde_json::json!("feat/x"));
        assert_eq!(b["base"], serde_json::json!("main"));
        // Absent draft → today's payload, no `draft` key at all.
        assert!(create_pr_body(&req(None, None)).get("draft").is_none());
        assert_eq!(
            create_pr_body(&req(Some(false), None))["draft"],
            serde_json::json!(false)
        );
    }

    #[test]
    fn create_body_never_carries_reviewers() {
        // GitHub reviewers go through the two-step requested_reviewers call.
        let b = create_pr_body(&req(None, Some(vec!["alice".into()])));
        assert!(b.get("reviewers").is_none());
    }

    #[test]
    fn reviewer_failure_is_a_warning_not_an_error() {
        let w = reviewer_warning(
            &["alice".into(), "bob".into()],
            "github 422: not a collaborator",
        );
        assert!(w.contains("alice, bob"));
        assert!(w.contains("422"));
        // The create flow attaches this to reviewer_warnings on an Ok summary —
        // verify the summary type defaults to no warnings.
        let s = summary_from(&serde_json::json!({"number": 7, "title": "x", "state": "open"}));
        assert!(s.reviewer_warnings.is_empty());
    }

    #[test]
    fn collaborator_mapping_prefers_display_name() {
        let c = collaborator_from(&serde_json::json!({"login": "octo", "name": "Octo Cat"}));
        assert_eq!(c.name, "octo");
        assert_eq!(c.display_name, "Octo Cat");
        let c2 = collaborator_from(&serde_json::json!({"login": "octo"}));
        assert_eq!(c2.display_name, "octo");
    }

    #[test]
    fn scopes_header_parses_comma_list() {
        let mut h = reqwest::header::HeaderMap::new();
        h.insert("x-oauth-scopes", "repo, read:org".parse().unwrap());
        assert_eq!(
            scopes_header(&h),
            vec!["repo".to_string(), "read:org".to_string()]
        );
        assert!(scopes_header(&reqwest::header::HeaderMap::new()).is_empty());
    }

    #[test]
    fn parses_utc_suffix_form() {
        let dt = parse_github_expiry("2024-12-31 23:59:59 UTC").expect("parsed");
        assert_eq!(dt.year(), 2024);
        assert_eq!(dt.month(), 12);
        assert_eq!(dt.day(), 31);
        assert_eq!(dt.hour(), 23);
    }

    #[test]
    fn parses_numeric_offset_form() {
        let dt = parse_github_expiry("2024-06-01 12:00:00 +0000").expect("parsed");
        assert_eq!(dt.year(), 2024);
        assert_eq!(dt.hour(), 12);
    }

    #[test]
    fn parses_rfc3339() {
        let dt = parse_github_expiry("2025-01-15T08:30:00Z").expect("parsed");
        assert_eq!(dt.day(), 15);
    }

    #[test]
    fn empty_or_garbage_is_none() {
        assert!(parse_github_expiry("").is_none());
        assert!(parse_github_expiry("   ").is_none());
        assert!(parse_github_expiry("never").is_none());
    }

    // --- CI status aggregation unit tests (parse inline JSON fixtures) --------

    #[test]
    fn ci_status_all_success() {
        let fixture = r#"{"check_runs":[
            {"status":"completed","conclusion":"success","html_url":"https://ci.example.com/1"},
            {"status":"completed","conclusion":"success","html_url":"https://ci.example.com/2"}
        ]}"#;
        let ci = parse_check_runs_fixture(fixture);
        assert_eq!(ci.state, "success");
        assert_eq!(ci.total, 2);
        assert_eq!(ci.passed, 2);
        assert_eq!(ci.failed, 0);
        assert!(ci.url.is_some());
    }

    #[test]
    fn ci_status_one_failure() {
        let fixture = r#"{"check_runs":[
            {"status":"completed","conclusion":"success","html_url":null},
            {"status":"completed","conclusion":"failure","html_url":"https://ci.example.com/fail"}
        ]}"#;
        let ci = parse_check_runs_fixture(fixture);
        assert_eq!(ci.state, "failure");
        assert_eq!(ci.failed, 1);
    }

    #[test]
    fn ci_status_pending_run() {
        let fixture = r#"{"check_runs":[
            {"status":"in_progress","conclusion":"","html_url":null}
        ]}"#;
        let ci = parse_check_runs_fixture(fixture);
        assert_eq!(ci.state, "pending");
        assert_eq!(ci.total, 1);
    }

    #[test]
    fn ci_status_empty_is_none() {
        let fixture = r#"{"check_runs":[]}"#;
        let ci = parse_check_runs_fixture(fixture);
        assert_eq!(ci.state, "none");
        assert_eq!(ci.total, 0);
    }

    // --- per-check rows (merge modal) ---------------------------------------

    #[test]
    fn checks_rows_from_check_runs() {
        let v: serde_json::Value = serde_json::from_str(
            r#"{"check_runs":[
                {"name":"build","status":"completed","conclusion":"success",
                 "html_url":"https://ci.example.com/1",
                 "started_at":"2026-01-01T00:00:00Z","completed_at":"2026-01-01T00:04:00Z"},
                {"name":"lint","status":"completed","conclusion":"timed_out","html_url":null},
                {"name":"docs","status":"completed","conclusion":"skipped","html_url":null},
                {"name":"e2e","status":"in_progress","conclusion":"","html_url":null}
            ]}"#,
        )
        .unwrap();
        let rows = super::checks_from_check_runs(&v);
        let got: Vec<(&str, &str)> = rows
            .iter()
            .map(|c| (c.name.as_str(), c.state.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("build", "success"),
                ("lint", "failure"),
                ("docs", "skipped"),
                ("e2e", "pending"),
            ]
        );
        assert_eq!(rows[0].url.as_deref(), Some("https://ci.example.com/1"));
        assert_eq!(rows[0].started_at.as_deref(), Some("2026-01-01T00:00:00Z"));
        assert_eq!(
            rows[0].completed_at.as_deref(),
            Some("2026-01-01T00:04:00Z")
        );
        assert!(rows[1].url.is_none());
    }

    #[test]
    fn checks_rows_from_statuses() {
        // Newest-first with a repeated context: only the newest row survives.
        let v: serde_json::Value = serde_json::from_str(
            r#"[
                {"context":"ci/build","state":"success","target_url":"https://ci.example.com/b"},
                {"context":"ci/build","state":"failure","target_url":"https://ci.example.com/old"},
                {"context":"ci/lint","state":"error","target_url":null},
                {"context":"ci/e2e","state":"pending","target_url":null}
            ]"#,
        )
        .unwrap();
        let rows = super::checks_from_statuses(&v);
        let got: Vec<(&str, &str)> = rows
            .iter()
            .map(|c| (c.name.as_str(), c.state.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("ci/build", "success"),
                ("ci/lint", "failure"),
                ("ci/e2e", "pending"),
            ]
        );
        assert_eq!(rows[0].url.as_deref(), Some("https://ci.example.com/b"));
    }

    /// S2-307: a `#` (or `?`, `%`) in a branch name is encoded so the DELETE
    /// can never land on a truncated, unrelated ref; `/` stays a separator.
    #[test]
    fn ref_path_segments_are_percent_encoded() {
        assert_eq!(encode_ref_path("fix#123"), "fix%23123");
        assert_eq!(encode_ref_path("feat/a?b"), "feat/a%3Fb");
        assert_eq!(encode_ref_path("feat/x"), "feat/x");
        assert_eq!(encode_ref_path("100%"), "100%25");
    }

    #[test]
    fn repo_path_encodes_owner_and_repo_segments() {
        let r = super::RemoteRef {
            owner: "acme/evil?x=1".into(),
            repo: "app#frag".into(),
        };
        assert_eq!(
            super::Github::repo_path(&r),
            "/repos/acme%2Fevil%3Fx%3D1/app%23frag"
        );
    }

    #[test]
    fn inline_comment_body_preserves_deletion_and_addition_sides_and_commit_id() {
        use super::inline_comment_body;
        use otto_core::api::{NewPrCommentReq, PrCommentSide};
        let del = NewPrCommentReq {
            body: "removed guard".into(),
            path: Some("src/auth.rs".into()),
            line: Some(11),
            in_reply_to: None,
            side: Some(PrCommentSide::Old),
            old_line: Some(11),
            commit_id: Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into()),
            old_path: None,
        };
        let add = NewPrCommentReq {
            body: "new branch".into(),
            path: Some("src/auth.rs".into()),
            line: Some(11),
            in_reply_to: None,
            side: Some(PrCommentSide::New),
            old_line: None,
            commit_id: Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into()),
            old_path: None,
        };
        let del_body = inline_comment_body(
            &del,
            "src/auth.rs",
            11,
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        );
        let add_body = inline_comment_body(
            &add,
            "src/auth.rs",
            11,
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        );
        assert_eq!(del_body["side"], "LEFT");
        assert_eq!(del_body["line"], 11);
        assert_eq!(
            del_body["commit_id"],
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
        );
        assert_eq!(add_body["side"], "RIGHT");
        assert_eq!(add_body["line"], 11);
        assert_eq!(
            add_body["commit_id"],
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
        );
    }
}
