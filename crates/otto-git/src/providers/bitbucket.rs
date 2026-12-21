//! Bitbucket Cloud 2.0 client (api.bitbucket.org/2.0).
//!
//! Auth: HTTP Basic with `username:token` — Atlassian e-mail + API token
//! (or a legacy app password with its Bitbucket username). PR id is the provider-native
//! numeric id. Inline comments use `inline: {path, to: line}`; replies use
//! `parent: {id}`. Merge strategies: merge_commit | squash | fast_forward
//! (`rebase` is mapped to fast_forward — Bitbucket has no true rebase merge).

use async_trait::async_trait;
use otto_core::api::{
    CreatePrReq, DiffResp, FileChangeStatus, FileDiff, MergeStrategy, NewPrCommentReq, PrComment,
    PrCommentSide, PrCommit, PrDetail, PrReviewSummary, PrReviewer, PrState, PrSummary,
    UpdatePrReq,
};
use otto_core::{Error, Result};
use serde_json::{json, Value};

use crate::types::CiStatus;

use super::client::Http;
use super::identity::{self, Me};

pub(crate) mod checks;
pub(crate) mod reviewers;
use super::{map_state, ts, varr, vbool, vstr, vstr_opt, vu64, RemoteRef, RemoteRepoSummary};
use checks::merge_checks;

const BASE: &str = "https://api.bitbucket.org/2.0";

/// Process-wide cache of whether a Bitbucket credential `(base, username, token)`
/// authenticates with Bearer rather than Basic, keyed by SHA-256 hash so
/// Bearer tokens stop paying a 401/403 RTT penalty on every API call.
fn bitbucket_auth_prefs() -> &'static std::sync::RwLock<std::collections::HashMap<String, bool>> {
    static PREFS: std::sync::OnceLock<std::sync::RwLock<std::collections::HashMap<String, bool>>> =
        std::sync::OnceLock::new();
    PREFS.get_or_init(Default::default)
}

fn bitbucket_prefers_bearer(key: &str) -> bool {
    bitbucket_auth_prefs()
        .read()
        .unwrap_or_else(|p| p.into_inner())
        .get(key)
        .copied()
        .unwrap_or(false)
}

fn set_bitbucket_prefers_bearer(key: String, prefers_bearer: bool) {
    let mut map = bitbucket_auth_prefs()
        .write()
        .unwrap_or_else(|p| p.into_inner());
    if map.len() >= 512 && !map.contains_key(&key) {
        map.clear();
    }
    map.insert(key, prefers_bearer);
}

/// Percent-encode characters that must be escaped inside Bitbucket query
/// values (space, `"`, `:`, `/`, `?`, `&`, `#`).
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

pub struct Bitbucket {
    http: Http,
    username: String,
    token: String,
    /// API root. Always [`BASE`] in production; overridden only by tests
    /// (`with_base`) so every hop can be pointed at a local stub.
    base: String,
    /// Diff reads add `ignore_whitespace=true` ([`super::GitProvider::ignoring_whitespace`]).
    ignore_whitespace: bool,
}

impl Bitbucket {
    pub fn new(username: String, token: String) -> Self {
        Self::with_base(username, token, BASE.to_string())
    }

    /// Same client against a different API root — the wiremock tests' entry
    /// point. Bitbucket Cloud is the only supported deployment.
    pub(crate) fn with_base(username: String, token: String, base: String) -> Self {
        Self {
            http: Http::new("bitbucket"),
            username,
            token,
            base: base.trim_end_matches('/').to_string(),
            ignore_whitespace: false,
        }
    }

    /// The account this client authenticates as (`GET /2.0/user`), cached per
    /// credential. `None` when the lookup fails — nothing is then "you". That
    /// call needs the Account: read scope a PR-only token may lack; a refusal
    /// is remembered for a while and the identity is then learnt from the
    /// caller's own writes ([`Self::learn_me`]).
    pub(crate) async fn me(&self) -> Option<Me> {
        identity::cached(&self.identity_key(), || async {
            let v = self.send_json(reqwest::Method::GET, "/user", None).await?;
            Ok::<_, Error>(Me::from_keys(user_keys(&v)))
        })
        .await
    }

    /// The identity cache key of this credential.
    pub(crate) fn identity_key(&self) -> String {
        identity::cache_key(
            "bitbucket",
            &self.base,
            &format!("{}:{}", self.username, self.token),
        )
    }

    /// Remember the caller from a user object Bitbucket returned for the
    /// caller's OWN write: the participant of an approve / request-changes,
    /// the author of a comment just posted or edited. Needs no scope beyond
    /// the pull-request one the write itself used.
    fn learn_me(&self, user: Option<&Value>) {
        if let Some(u) = user {
            identity::learn(&self.identity_key(), Me::from_keys(user_keys(u)));
        }
    }

    /// [`Self::learn_me`] from a write's response body (a participant
    /// object); an empty or non-JSON body changes nothing.
    async fn learn_from_participant(&self, resp: reqwest::Response) {
        if let Ok(v) = super::client::read_response_json_capped("bitbucket", resp).await {
            self.learn_me(v.get("user"));
        }
    }

    /// `diff`/`diffstat` query suffix for [`Self::ignore_whitespace`]: `sep`
    /// is `?` or `&`, whichever the path needs.
    fn ws_param(&self, sep: char) -> String {
        if self.ignore_whitespace {
            format!("{sep}ignore_whitespace=true")
        } else {
            String::new()
        }
    }

    pub(super) fn repo_path(r: &RemoteRef) -> String {
        format!(
            "/repositories/{}/{}",
            urlencoding::encode(&r.owner),
            urlencoding::encode(&r.repo)
        )
    }

    fn pr_path(r: &RemoteRef, tail: &str) -> String {
        format!("{}/pullrequests{tail}", Self::repo_path(r))
    }

    /// Resolve a path against the API root. Bitbucket's `next` cursor is an
    /// ABSOLUTE url, so anything already absolute is passed through — that is
    /// what lets `paginate_values` reuse the normal auth/retry path.
    fn url(&self, path: &str) -> String {
        if path.starts_with("http://") || path.starts_with("https://") {
            path.to_string()
        } else {
            format!("{}{path}", self.base)
        }
    }

    /// Follow Bitbucket's `next` cursor, concatenating each page's `values`.
    /// Capped at the same 20 pages as `Http::paginate_json`: a PR's comments
    /// must be whole, but a runaway cursor must not hang the request.
    async fn paginate_values(&self, path: &str) -> Result<Vec<Value>> {
        self.paginate_values_with(path, true).await
    }

    /// [`Self::paginate_values`]; `cached: false` reads every page fresh (the
    /// merge-gate check list must not lag a just-finished build by a TTL).
    async fn paginate_values_with(&self, path: &str, cached: bool) -> Result<Vec<Value>> {
        const MAX_PAGES: usize = 20;
        let get = move |p: String| async move {
            if cached {
                self.get_json_cached(&p).await
            } else {
                self.send_json(reqwest::Method::GET, &p, None).await
            }
        };
        let mut all: Vec<Value> = Vec::new();
        let mut page = get(path.to_string()).await?;
        let mut fetched = 1usize;
        // An absolute `next` is fetched WITH the account's credentials, so it
        // must stay on the API origin (the shared paginator's rule) — a forged
        // or proxied cursor must not carry the app password elsewhere.
        let origin = reqwest::Url::parse(&self.url(path)).ok();
        loop {
            all.extend_from_slice(varr(&page, &["values"]));
            let next = page.get("next").and_then(Value::as_str).map(str::to_string);
            let Some(next) = next.filter(|_| fetched < MAX_PAGES) else {
                break;
            };
            if !super::client::same_origin(origin.as_ref(), &self.url(&next)) {
                tracing::warn!("bitbucket: ignoring cross-origin `next` page link");
                break;
            }
            page = get(next).await?;
            fetched += 1;
        }
        Ok(all)
    }

    /// Build a request with either Basic or Bearer auth.
    fn build(
        &self,
        method: reqwest::Method,
        path: &str,
        bearer: bool,
        body: Option<&serde_json::Value>,
    ) -> reqwest::RequestBuilder {
        let mut rb = self
            .http
            .client()
            .request(method, self.url(path))
            .header("Accept", "application/json");
        rb = if bearer {
            rb.bearer_auth(&self.token)
        } else {
            rb.basic_auth(&self.username, Some(&self.token))
        };
        if let Some(b) = body {
            rb = rb.json(b);
        }
        rb
    }

    fn auth_pref_key(&self) -> String {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        h.update(self.base.as_bytes());
        h.update(b"\0");
        h.update(self.username.as_bytes());
        h.update(b"\0");
        h.update(self.token.as_bytes());
        hex::encode(h.finalize())
    }

    /// Send with the remembered auth mode (Basic by default, Bearer once
    /// learned), retrying once with the opposite mode on a 401 and
    /// remembering the winning mode process-wide so Bearer tokens don't pay
    /// an extra 401 RTT on every API call. When the retry fails too, the
    /// FIRST answer is the error.
    /// Refuse (409 "PR changed — re-check") when the PR head, read UNCACHED
    /// (a 15 s cached detail could hide the very push), is no longer `want`.
    async fn check_head_now(&self, r: &RemoteRef, number: u64, want: Option<&str>) -> Result<()> {
        let Some(want) = want.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(());
        };
        let pr_path = Self::pr_path(r, &format!("/{number}"));
        let pr = self.send_json(reqwest::Method::GET, &pr_path, None).await?;
        super::check_head(
            vstr_opt(&pr, &["source", "commit", "hash"]).as_deref(),
            want,
        )
    }

    async fn send(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&serde_json::Value>,
    ) -> Result<reqwest::Response> {
        let key = self.auth_pref_key();
        let prefer_bearer = bitbucket_prefers_bearer(&key);
        let resp = self
            .http
            .send_raw(self.build(method.clone(), path, prefer_bearer, body))
            .await?;
        // Only a 401 can be the wrong auth scheme. A 403 is the forge's
        // answer (a branch restriction, a missing permission): re-sending it
        // as Bearer drew a 401 that hid the real reason.
        if resp.status().as_u16() == 401 {
            let alt = !prefer_bearer;
            let resp2 = self
                .http
                .send_raw(self.build(method, path, alt, body))
                .await?;
            if resp2.status().is_success() {
                set_bitbucket_prefers_bearer(key, alt);
                return Ok(resp2);
            }
        }
        self.http.into_result(resp).await
    }

    /// A read through the shared ETag/short-TTL cache (`Http::get_cached_json`),
    /// using the remembered Basic/Bearer preference and falling back on 401/403.
    async fn get_json_cached(&self, path: &str) -> Result<serde_json::Value> {
        let key = self.auth_pref_key();
        let prefer_bearer = bitbucket_prefers_bearer(&key);
        match self
            .http
            .get_cached_json(self.build(reqwest::Method::GET, path, prefer_bearer, None))
            .await
        {
            Err(Error::Forbidden(_)) => {
                let alt = !prefer_bearer;
                let res = self
                    .http
                    .get_cached_json(self.build(reqwest::Method::GET, path, alt, None))
                    .await;
                if res.is_ok() {
                    set_bitbucket_prefers_bearer(key, alt);
                }
                res
            }
            r => r,
        }
    }

    /// Plain-text read through the shared ETag/short-TTL cache (`Http::get_cached`),
    /// using the remembered Basic/Bearer preference and falling back on 401/403.
    async fn get_text_cached(&self, path: &str) -> Result<String> {
        let key = self.auth_pref_key();
        let prefer_bearer = bitbucket_prefers_bearer(&key);
        match self
            .http
            .get_cached(self.build(reqwest::Method::GET, path, prefer_bearer, None))
            .await
        {
            Err(Error::Forbidden(_)) => {
                let alt = !prefer_bearer;
                let res = self
                    .http
                    .get_cached(self.build(reqwest::Method::GET, path, alt, None))
                    .await;
                if res.is_ok() {
                    set_bitbucket_prefers_bearer(key, alt);
                }
                res
            }
            r => r,
        }
    }

    /// Send and parse the response body as JSON.
    async fn send_json(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&serde_json::Value>,
    ) -> Result<serde_json::Value> {
        let resp = self.send(method, path, body).await?;
        super::client::read_response_json_capped("bitbucket", resp).await
    }

    /// Send and return the response body as plain text.
    async fn send_text(&self, method: reqwest::Method, path: &str) -> Result<String> {
        let resp = self.send(method, path, None).await?;
        super::client::read_response_text_capped(
            "bitbucket",
            resp,
            super::client::MAX_PROVIDER_BODY_BYTES,
            false,
        )
        .await
    }

    /// `POST …/pullrequests/{id}/merge`, then — when Bitbucket answers **202
    /// Accepted** (a merge that outran its synchronous window) — poll the
    /// `Location` task-status URL until it settles (PC-6, integrations-3-02):
    /// `SUCCESS` → `Ok` (the route's 204), `FAILED` → `Error::Conflict` with
    /// Bitbucket's reason (409), still `PENDING` after `budget` → a 409 that
    /// says so. Before, any 2xx read as "merged" while the merge could still
    /// fail on a hook or a merge check. `interval`/`budget` are parameters only
    /// so the wire tests need not wait a minute.
    pub(crate) async fn merge_polling(
        &self,
        r: &RemoteRef,
        number: u64,
        strategy: MergeStrategy,
        delete_source_branch: bool,
        interval: std::time::Duration,
        budget: std::time::Duration,
    ) -> Result<()> {
        let body = merge_body(strategy, delete_source_branch);
        let path = Self::pr_path(r, &format!("/{number}/merge"));
        let resp = self.send(reqwest::Method::POST, &path, Some(&body)).await?;
        if resp.status() != reqwest::StatusCode::ACCEPTED {
            return Ok(());
        }
        let location = resp
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let still_running = || {
            Error::Conflict(
                "Bitbucket accepted the merge but hasn't finished it yet. \
                 Refresh the PR in a moment."
                    .into(),
            )
        };
        // The task URL is fetched WITH the account's credentials, so it must
        // stay on the API origin (the same rule as a `next` page cursor).
        let merge_url = reqwest::Url::parse(&self.url(&path)).ok();
        let task_url = match (location, merge_url.as_ref()) {
            (Some(loc), Some(base)) => base.join(&loc).ok().map(String::from),
            _ => None,
        };
        let Some(task_url) = task_url.filter(|u| super::client::same_origin(merge_url.as_ref(), u))
        else {
            tracing::warn!("bitbucket: 202 merge without a same-origin task-status Location");
            return Err(still_running());
        };
        let deadline = tokio::time::Instant::now() + budget;
        loop {
            tokio::time::sleep(interval).await;
            match self.send_json(reqwest::Method::GET, &task_url, None).await {
                Ok(task) => match task.get("task_status").and_then(Value::as_str) {
                    Some("SUCCESS") => return Ok(()),
                    Some("FAILED") => {
                        return Err(Error::Conflict(format!(
                            "bitbucket: the merge failed: {}",
                            merge_task_failure(&task)
                        )))
                    }
                    _ => {}
                },
                // A blip while polling says nothing about the merge itself:
                // keep asking until the budget runs out.
                Err(e) => tracing::warn!("bitbucket: merge task-status poll failed: {e}"),
            }
            if tokio::time::Instant::now() + interval > deadline {
                return Err(still_running());
            }
        }
    }

    /// Workspace-wide open pull requests for the authenticated user via
    /// `GET /2.0/workspaces/{workspace}/pullrequests/{selected_user}` (paginated
    /// through the ETag/TTL cache). Turns N per-repo calls (e.g. 168 repos in
    /// one Bitbucket workspace) into 1–2 HTTP requests. Returns
    /// `(repo_slug_lowercase, PrSummary)` pairs.
    pub(crate) async fn list_workspace_open_prs(
        &self,
        workspace: &str,
    ) -> Result<Vec<(String, PrSummary)>> {
        let me = self.me().await.ok_or_else(|| {
            Error::Conflict(
                "bitbucket workspace PR aggregation requires caller identity (GET /user)".into(),
            )
        })?;
        let selected_user = me
            .value("uuid")
            .or_else(|| me.value("account_id"))
            .ok_or_else(|| Error::Conflict("bitbucket caller identity has no user id".into()))?;
        let path = format!(
            "/workspaces/{}/pullrequests/{}?state=OPEN&pagelen=50&fields=%2Bvalues.participants,%2Bvalues.destination.repository.slug,%2Bvalues.destination.repository.full_name",
            urlencoding::encode(workspace),
            urlencoding::encode(selected_user),
        );
        let values = self.paginate_values_with(&path, true).await?;
        let mut out = Vec::with_capacity(values.len());
        for pr in &values {
            let summary = summary_for(pr, Some(&me));
            if summary.state != PrState::Open {
                continue;
            }
            let slug = vstr_opt(pr, &["destination", "repository", "slug"])
                .or_else(|| {
                    vstr_opt(pr, &["destination", "repository", "full_name"])
                        .and_then(|f| f.rsplit_once('/').map(|(_, s)| s.to_string()))
                })
                .or_else(|| vstr_opt(pr, &["destination", "repository", "name"]))
                .unwrap_or_default()
                .to_ascii_lowercase();
            if !slug.is_empty() {
                out.push((slug, summary));
            }
        }
        Ok(out)
    }

    /// Workspace members — Bitbucket's reviewer pool. Cached process-wide per
    /// workspace for 10 minutes (membership changes rarely; PR creation may
    /// resolve several names against the same list).
    async fn workspace_members(&self, workspace: &str) -> Result<Vec<Member>> {
        use std::sync::{Mutex, OnceLock};
        use std::time::{Duration, Instant};
        type Cache = Mutex<std::collections::HashMap<String, (Instant, Vec<Member>)>>;
        static CACHE: OnceLock<Cache> = OnceLock::new();
        const TTL: Duration = Duration::from_secs(600);
        const MAX_WORKSPACES: usize = 64;
        if let Some((at, members)) = CACHE
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(workspace)
        {
            if at.elapsed() < TTL {
                return Ok(members.clone());
            }
        }
        // Every page (`next`): a workspace past 100 members cached a cut list.
        let path = format!(
            "/workspaces/{}/members?pagelen=100",
            urlencoding::encode(workspace)
        );
        let members: Vec<Member> = self
            .paginate_values(&path)
            .await?
            .iter()
            .map(member_from)
            .collect();
        {
            let mut map = CACHE
                .get_or_init(Default::default)
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            if map.len() >= MAX_WORKSPACES && !map.contains_key(workspace) {
                map.retain(|_, (at, _)| at.elapsed() < TTL);
                if map.len() >= MAX_WORKSPACES {
                    if let Some(oldest) = map
                        .iter()
                        .min_by_key(|(_, (at, _))| *at)
                        .map(|(k, _)| k.clone())
                    {
                        map.remove(&oldest);
                    }
                }
            }
            map.insert(workspace.to_string(), (Instant::now(), members.clone()));
        }
        Ok(members)
    }

    /// Fetch Bitbucket Cloud commit build statuses for the source-branch HEAD
    /// commit of PR `number`. Aggregates all statuses into a [`CiStatus`].
    /// `GET /2.0/repositories/{workspace}/{repo_slug}/pullrequests/{id}/statuses`
    /// A failed read is `CiStatus::unknown()`. Follows `next`: a status
    /// past the first page used to be dropped, so a failing build there read
    /// as green.
    pub async fn fetch_ci_status(&self, r: &RemoteRef, number: u64) -> CiStatus {
        self.fetch_ci_status_with_cache(r, number, false).await
    }

    async fn fetch_ci_status_with_cache(
        &self,
        r: &RemoteRef,
        number: u64,
        cached: bool,
    ) -> CiStatus {
        let path = format!(
            "{}?pagelen=100",
            Self::pr_path(r, &format!("/{number}/statuses"))
        );
        let items = match self.paginate_values_with(&path, cached).await {
            Ok(v) => v,
            Err(_) => return CiStatus::unknown(),
        };
        if items.is_empty() {
            return CiStatus::none();
        }
        let total = items.len() as u32;
        let mut passed = 0u32;
        let mut failed = 0u32;
        let mut pending = 0u32;
        let mut url: Option<String> = None;
        for item in &items {
            if url.is_none() {
                url = vstr_opt(item, &["url"]);
            }
            // Bitbucket build status states: SUCCESSFUL | FAILED | INPROGRESS | STOPPED
            match vstr(item, &["state"]).as_str() {
                "SUCCESSFUL" => passed += 1,
                "FAILED" | "STOPPED" => failed += 1,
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
        CiStatus {
            state: state.to_string(),
            total,
            passed,
            failed,
            url,
        }
    }
}

/// One Bitbucket `diffstat` row as a summary [`FileDiff`] (no hunks). Statuses
/// are `added | removed | modified | renamed | merge conflict | …`; `old`/`new`
/// are `{path}` or null (an add has no `old`, a removal no `new`).
pub(crate) fn file_from_diffstat(v: &Value) -> FileDiff {
    let side = |k: &str| {
        v.get(k)
            .and_then(|s| s.get("path"))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    let (old, new) = (side("old"), side("new"));
    let status = match vstr(v, &["status"]).as_str() {
        "added" => FileChangeStatus::Added,
        "removed" => FileChangeStatus::Deleted,
        "renamed" => FileChangeStatus::Renamed,
        _ => FileChangeStatus::Modified,
    };
    let path = new.clone().or_else(|| old.clone()).unwrap_or_default();
    let old_path = match status {
        FileChangeStatus::Renamed => old.filter(|o| *o != path),
        _ => None,
    };
    let count = |k: &str| v.get(k).and_then(Value::as_u64).map(|n| n as u32);
    FileDiff {
        fingerprint: String::new(),
        language: crate::parse::lang_from_ext(&path),
        path,
        old_path,
        is_binary: false,
        hunks: Vec::new(),
        too_large: None,
        hunks_omitted: Some(true),
        added: count("lines_added"),
        deleted: count("lines_removed"),
        status: Some(status),
    }
}

fn summary_from(v: &Value) -> PrSummary {
    PrSummary {
        number: vu64(v, &["id"]),
        title: vstr(v, &["title"]),
        author: {
            let display = vstr(v, &["author", "display_name"]);
            if display.is_empty() {
                vstr(v, &["author", "nickname"])
            } else {
                display
            }
        },
        state: map_state(&vstr(v, &["state"])),
        source_branch: vstr(v, &["source", "branch", "name"]),
        target_branch: vstr(v, &["destination", "branch", "name"]),
        updated_at: ts(&vstr(v, &["updated_on"])),
        created_at: super::ts_opt(&vstr(v, &["created_on"])),
        url: vstr(v, &["links", "html", "href"]),
        // Bitbucket Cloud exposes a real `draft` boolean on the PR object.
        draft: Some(vbool(v, &["draft"]).unwrap_or(false)),
        ci_status: None,
        labels: vec![],
        reviewer_warnings: Vec::new(),
        head_sha: super::vstr_opt(v, &["source", "commit", "hash"]),
        is_mine: false,
        asks_me: false,
        review: review_from(v),
    }
}

/// Lists add `participants` to each PR (Bitbucket's partial-response
/// `fields=+…`), so the row's verdict needs no per-PR read.
pub(crate) const LIST_FIELDS: &str = "fields=%2Bvalues.participants";

/// The verdict of a PR object's `participants` (absent → `None`).
fn review_from(v: &Value) -> Option<PrReviewSummary> {
    let people = varr(v, &["participants"]);
    let approvals = people
        .iter()
        .filter(|p| vbool(p, &["approved"]).unwrap_or(false))
        .count() as u32;
    PrReviewSummary::from_counts(
        people
            .iter()
            .any(|p| vstr(p, &["state"]) == "changes_requested"),
        approvals,
        people.iter().any(|p| vstr(p, &["role"]) == "REVIEWER"),
    )
}

/// [`summary_from`] with `is_mine` and `asks_me` set from the stable ids.
fn summary_for(v: &Value, me: Option<&Me>) -> PrSummary {
    let mut s = summary_from(v);
    s.is_mine = v
        .get("author")
        .is_some_and(|a| identity::is_me(me, &user_keys(a)));
    // A reviewer who has not approved nor requested changes yet.
    s.asks_me = varr(v, &["participants"]).iter().any(|p| {
        vstr(p, &["role"]) == "REVIEWER"
            && !vbool(p, &["approved"]).unwrap_or(false)
            && vstr(p, &["state"]) != "changes_requested"
            && p.get("user")
                .is_some_and(|u| identity::is_me(me, &user_keys(u)))
    });
    s
}

/// A Bitbucket user object's stable ids: `uuid` and Atlassian `account_id`
/// (never `display_name`/`nickname`, which the user can change and which
/// never equal the email address a git account logs in with).
pub(crate) fn user_keys(u: &Value) -> Vec<String> {
    vec![
        identity::key("uuid", &vstr(u, &["uuid"])),
        identity::key("account_id", &vstr(u, &["account_id"])),
    ]
}

/// The PR's reviewer list. Bitbucket's `participants` also holds everyone who
/// merely commented (`role: "PARTICIPANT"`); only reviewers are listed, plus
/// any participant who approved or requested changes — that verdict counts
/// whatever their role.
pub(crate) fn reviewers_from(pr: &Value, me: Option<&Me>) -> Vec<PrReviewer> {
    varr(pr, &["participants"])
        .iter()
        .filter(|p| {
            vstr(p, &["role"]) == "REVIEWER"
                || vbool(p, &["approved"]).unwrap_or(false)
                || vstr(p, &["state"]) == "changes_requested"
        })
        .map(|p| PrReviewer {
            name: vstr(p, &["user", "display_name"]),
            approved: vbool(p, &["approved"]).unwrap_or(false),
            // `state`: "approved" | "changes_requested" | null.
            changes_requested: vstr(p, &["state"]) == "changes_requested",
            avatar_url: vstr_opt(p, &["user", "links", "avatar", "href"]),
            reviewed_at: vstr_opt(p, &["participated_on"]).map(|s| ts(&s)),
            is_me: p
                .get("user")
                .is_some_and(|u| identity::is_me(me, &user_keys(u))),
        })
        .collect()
}

/// Create-PR request body. `draft` is included only when explicitly requested
/// (a workspace plan that rejects it surfaces the provider error verbatim);
/// reviewers are `{uuid}` entries resolved from workspace members.
fn create_pr_body(req: &CreatePrReq, reviewer_uuids: &[String]) -> Value {
    let mut body = json!({
        "title": req.title,
        "description": req.description,
        "source": { "branch": { "name": req.source_branch } },
        "destination": { "branch": { "name": req.target_branch } },
    });
    if let Some(draft) = req.draft {
        body["draft"] = json!(draft);
    }
    if !reviewer_uuids.is_empty() {
        body["reviewers"] = json!(reviewer_uuids
            .iter()
            .map(|u| json!({ "uuid": u }))
            .collect::<Vec<_>>());
    }
    body
}

/// Who a `/2.0/user` payload is, for "Test connection": the display name,
/// the `nickname` when it differs, and the Atlassian account id. The old
/// `username` field is deprecated (Atlassian removed it from user objects),
/// so it is only the last fallback.
pub(crate) fn token_owner(v: &Value) -> String {
    let display = vstr(v, &["display_name"]);
    let nick = vstr(v, &["nickname"]);
    let mut out = match (display.is_empty(), nick.is_empty()) {
        (false, false) if !display.eq_ignore_ascii_case(&nick) => format!("{display} ({nick})"),
        (false, _) => display,
        (true, false) => nick,
        (true, true) => vstr(v, &["username"]),
    };
    if let Some(id) = vstr_opt(v, &["account_id"]) {
        out = if out.is_empty() {
            format!("account {id}")
        } else {
            format!("{out} · account {id}")
        };
    }
    out
}

/// One workspace member (from `/2.0/workspaces/{ws}/members`) as the fields
/// reviewer resolution + the collaborator typeahead need.
#[derive(Debug, Clone)]
struct Member {
    uuid: String,
    nickname: String,
    display_name: String,
}

fn member_from(v: &Value) -> Member {
    Member {
        uuid: vstr(v, &["user", "uuid"]),
        nickname: vstr(v, &["user", "nickname"]),
        display_name: vstr(v, &["user", "display_name"]),
    }
}

/// `…/pullrequests/{n}/comments/{cid}` for a numeric comment id (anything
/// else is refused before it can steer the request elsewhere).
fn comment_path(r: &RemoteRef, number: u64, comment_id: &str) -> Result<String> {
    let id: u64 = comment_id
        .parse()
        .map_err(|_| Error::Invalid(format!("bad comment id: {comment_id}")))?;
    Ok(Bitbucket::pr_path(r, &format!("/{number}/comments/{id}")))
}

/// `inline` object of a Bitbucket comment: `to` anchors a new-side line,
/// `from` a deleted (old-side) one — sending a deleted line as `to` pins the
/// comment to whatever new line shares the number. For a deletion on a renamed
/// file, `path` carries `old_path` when supplied.
pub(crate) fn inline_anchor(c: &NewPrCommentReq, path: &str) -> Value {
    let mut inline = serde_json::Map::new();
    let side = c.side.unwrap_or_default();
    let anchor_path = match side {
        PrCommentSide::Old => c
            .old_path
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(path),
        PrCommentSide::New => path,
    };
    inline.insert("path".into(), json!(anchor_path));
    if let Some(line) = c.line {
        let key = match side {
            PrCommentSide::Old => "from",
            PrCommentSide::New => "to",
        };
        inline.insert(key.into(), json!(line));
    }
    Value::Object(inline)
}

fn comment_from(v: &Value) -> PrComment {
    let path = vstr_opt(v, &["inline", "path"]);
    let inline_num = |k: &str| {
        v.get("inline")
            .and_then(|i| i.get(k))
            .and_then(Value::as_u64)
            .map(|l| l as u32)
    };
    // `to` = new-side line; only `from` ⇒ a comment on a deleted line.
    let (line, side) = match (inline_num("to"), inline_num("from")) {
        (Some(to), _) => (Some(to), Some(PrCommentSide::New)),
        (None, Some(from)) => (Some(from), Some(PrCommentSide::Old)),
        (None, None) => (None, None),
    };
    let outdated = v
        .get("inline")
        .and_then(|i| i.get("outdated"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    // Bitbucket marks a resolved comment with a non-null `resolution` object
    // ({user, date}); absent/null ⇒ open.
    let resolved = v.get("resolution").is_some_and(|r| !r.is_null());
    PrComment {
        id: vu64(v, &["id"]).to_string(),
        author: vstr(v, &["user", "display_name"]),
        body: vstr(v, &["content", "raw"]),
        path,
        line,
        created_at: ts(&vstr(v, &["created_on"])),
        replies: Vec::new(),
        resolved,
        thread_id: None, // stamped on thread roots by `thread_comments`
        side,
        outdated,
        can_edit: false,
        review_state: None,
        in_reply_to: v
            .get("parent")
            .and_then(|p| p.get("id"))
            .and_then(Value::as_u64)
            .map(|p| p.to_string()),
        // Bitbucket Cloud has no reactions API.
        reactions: Vec::new(),
        can_react: false,
    }
}

/// [`comment_from`] with `can_edit` set from the author's stable ids.
fn comment_for(v: &Value, me: Option<&Me>) -> PrComment {
    let mut c = comment_from(v);
    c.can_edit = v
        .get("user")
        .is_some_and(|u| identity::is_me(me, &user_keys(u)));
    c
}

/// Bitbucket's flat comment list → threads. A reply's `parent` may itself be
/// a reply, to any depth: every comment joins the thread of the ROOT of its
/// parent chain, the descendants in chronological order (each keeping its
/// `in_reply_to`). Only a real root stamps `thread_id` — Bitbucket resolves by
/// the top-level comment id. A deleted root with live replies is headed by
/// its earliest live descendant, still resolved through the root's id; a
/// comment whose parent is not in the list (a page past the cap) heads its
/// own thread without a `thread_id`, since it is not a real root.
pub(crate) fn thread_comments(values: &[Value], me: Option<&Me>) -> Vec<PrComment> {
    use std::collections::HashMap;
    fn id_of(c: &Value) -> u64 {
        vu64(c, &["id"])
    }
    fn parent_of(c: &Value) -> Option<u64> {
        c.get("parent")
            .and_then(|p| p.get("id"))
            .and_then(Value::as_u64)
    }
    fn deleted(c: &Value) -> bool {
        c.get("deleted").and_then(Value::as_bool).unwrap_or(false)
    }
    let by_id: HashMap<u64, &Value> = values
        .iter()
        .map(|c| (id_of(c), c))
        .filter(|(id, _)| *id > 0)
        .collect();
    // (root id, real root?) — a missing parent (or a cycle, cut by the hop
    // bound) makes the topmost comment found an orphan root.
    let root_of = |c: &Value| -> (u64, bool) {
        let mut cur = c;
        for _ in 0..=values.len() {
            match parent_of(cur) {
                None => return (id_of(cur), true),
                Some(p) => match by_id.get(&p) {
                    Some(&parent) => cur = parent,
                    None => return (id_of(cur), false),
                },
            }
        }
        (id_of(cur), false)
    };
    let mut order: Vec<u64> = Vec::new();
    let mut groups: HashMap<u64, (bool, Vec<&Value>)> = HashMap::new();
    for c in values.iter().filter(|c| id_of(c) > 0) {
        let (root, real) = root_of(c);
        groups
            .entry(root)
            .or_insert_with(|| {
                order.push(root);
                (real, Vec::new())
            })
            .1
            .push(c);
    }
    let mut out = Vec::with_capacity(order.len());
    for root in order {
        let Some((real, members)) = groups.remove(&root) else {
            continue;
        };
        let mut live: Vec<&Value> = members.into_iter().filter(|c| !deleted(c)).collect();
        if live.is_empty() {
            continue;
        }
        live.sort_by_cached_key(|c: &&Value| (ts(&vstr(c, &["created_on"])), id_of(c)));
        let head_at = live.iter().position(|c| id_of(c) == root).unwrap_or(0);
        let head_v: &Value = live.remove(head_at);
        let mut head = comment_for(head_v, me);
        head.in_reply_to = None;
        if real {
            head.thread_id = Some(root.to_string());
            // A deleted root still carries the thread's resolution.
            if let Some(r) = by_id.get(&root).copied() {
                if id_of(r) != id_of(head_v) {
                    head.resolved = r.get("resolution").is_some_and(|x| !x.is_null());
                }
            }
        }
        head.replies = live.into_iter().map(|c| comment_for(c, me)).collect();
        out.push(head);
    }
    out
}

#[async_trait]
impl super::GitProvider for Bitbucket {
    async fn list_prs(
        &self,
        r: &RemoteRef,
        state: PrState,
        page: u32,
        per_page: u32,
    ) -> Result<super::PrPage> {
        let states: &[&str] = match state {
            PrState::Open => &["OPEN"],
            PrState::Merged => &["MERGED"],
            PrState::Declined => &["DECLINED", "SUPERSEDED"],
            PrState::All => &["OPEN", "MERGED", "DECLINED", "SUPERSEDED"],
        };
        // Build the path with query params manually because we need to add
        // multiple `state` values and we no longer have a raw RequestBuilder
        // at this layer. Encode them directly into the URL.
        // Bitbucket caps a PR page at 50 (a larger `pagelen` is a 400).
        let mut path = format!(
            "{}?pagelen={}&page={page}&{LIST_FIELDS}",
            Self::pr_path(r, ""),
            per_page.min(50)
        );
        for s in states {
            path.push_str(&format!("&state={s}"));
        }
        let (v, me) = tokio::join!(self.get_json_cached(&path), self.me());
        let v = v?;
        Ok(super::PrPage {
            items: varr(&v, &["values"])
                .iter()
                .map(|p| summary_for(p, me.as_ref()))
                .collect(),
            // Bitbucket's cursor: present iff another page exists.
            has_more: v.get("next").and_then(Value::as_str).is_some(),
        })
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
        super::client::invalidate_scope(&format!("{}{}", self.base, Self::pr_path(r, "")));
    }

    async fn get_pr(&self, r: &RemoteRef, number: u64) -> Result<PrDetail> {
        // A PR detail must be WHOLE — follow the `next` cursor instead of
        // stopping at the first 100 comments. The PR and its comments are
        // independent, so they're fetched together.
        let pr_path = Self::pr_path(r, &format!("/{number}"));
        let comments_path = format!(
            "{}?pagelen=100",
            Self::pr_path(r, &format!("/{number}/comments"))
        );
        // The repo's merge rules (memoised per repo), the PR's tasks and its
        // build statuses are best-effort reads in the same round trip.
        let (pr, comments_v, me, ci, rules, tasks) = tokio::join!(
            self.get_json_cached(&pr_path),
            self.paginate_values(&comments_path),
            self.me(),
            self.fetch_ci_status_with_cache(r, number, true),
            self.merge_rules(r),
            self.pr_tasks(r, number),
        );
        let (pr, comments_v) = (pr?, comments_v?);
        let me = me.as_ref();
        let top = thread_comments(&comments_v, me);

        let approved_by: Vec<String> = varr(&pr, &["participants"])
            .iter()
            .filter(|p| p.get("approved").and_then(Value::as_bool).unwrap_or(false))
            .map(|p| vstr(p, &["user", "display_name"]))
            .collect();

        let reviewers = reviewers_from(&pr, me);

        let description = {
            let d = vstr(&pr, &["description"]);
            if d.is_empty() {
                vstr(&pr, &["summary", "raw"])
            } else {
                d
            }
        };

        let mut summary = summary_for(&pr, me);
        summary.ci_status = Some(ci.state.clone());
        // Merge checks only mean something while the PR can still merge.
        let merge_checks = match (&rules, summary.state) {
            (Some(rules), PrState::Open) => merge_checks(
                rules,
                &summary.target_branch,
                &pr,
                &ci,
                tasks.map(|t| t.open),
            ),
            _ => Vec::new(),
        };

        Ok(PrDetail {
            summary,
            description_md: description,
            comments: top,
            approved_by,
            reviewers,
            // Bitbucket doesn't expose a mergeable flag on the PR object.
            mergeable: None,
            reactions_supported: false,
            merge_checks,
            task_count: tasks,
        })
    }

    async fn get_pr_readiness(&self, r: &RemoteRef, number: u64) -> Result<PrDetail> {
        let pr_path = Self::pr_path(r, &format!("/{number}"));
        let (pr, me, ci, rules, tasks) = tokio::join!(
            self.get_json_cached(&pr_path),
            self.me(),
            self.fetch_ci_status_with_cache(r, number, true),
            self.merge_rules(r),
            self.pr_tasks(r, number),
        );
        let pr = pr?;
        let me = me.as_ref();
        let approved_by: Vec<String> = varr(&pr, &["participants"])
            .iter()
            .filter(|p| p.get("approved").and_then(Value::as_bool).unwrap_or(false))
            .map(|p| vstr(p, &["user", "display_name"]))
            .collect();
        let reviewers = reviewers_from(&pr, me);
        let description = {
            let d = vstr(&pr, &["description"]);
            if d.is_empty() {
                vstr(&pr, &["summary", "raw"])
            } else {
                d
            }
        };
        let mut summary = summary_for(&pr, me);
        summary.ci_status = Some(ci.state.clone());
        let merge_checks = match (&rules, summary.state) {
            (Some(rules), PrState::Open) => merge_checks(
                rules,
                &summary.target_branch,
                &pr,
                &ci,
                tasks.map(|t| t.open),
            ),
            _ => Vec::new(),
        };
        Ok(PrDetail {
            summary,
            description_md: description,
            comments: Vec::new(),
            approved_by,
            reviewers,
            mergeable: None,
            reactions_supported: false,
            merge_checks,
            task_count: tasks,
        })
    }

    async fn get_pr_diff(&self, r: &RemoteRef, number: u64) -> Result<DiffResp> {
        // Returns a redirect to the raw unified diff; reqwest follows it.
        // Routed through the ETag/TTL cache so repeated opens / review passes
        // reuse the cached diff instead of re-downloading.
        let text = self
            .get_text_cached(&Self::pr_path(
                r,
                &format!("/{number}/diff{}", self.ws_param('?')),
            ))
            .await?;
        crate::local::off_runtime(text.len(), move || crate::parse::parse_diff(&text)).await
    }

    /// `GET …/pullrequests/{n}/diffstat`: status + `lines_added/removed` per
    /// file, paged by the `next` cursor — no patch text at all.
    async fn get_pr_diff_summary(&self, r: &RemoteRef, number: u64) -> Result<Option<DiffResp>> {
        /// 40 × 500 rows = 20k files; a cursor still open past that is
        /// reported as `truncated` rather than silently passing as whole.
        const MAX_PAGES: usize = 40;
        let first = Self::pr_path(
            r,
            &format!("/{number}/diffstat?pagelen=500{}", self.ws_param('&')),
        );
        // `next` is fetched with the account's credentials: same origin only
        // (the rule `paginate_values` applies).
        let origin = reqwest::Url::parse(&self.url(&first)).ok();
        let mut page = self.get_json_cached(&first).await?;
        let mut files = Vec::new();
        let mut fetched = 1usize;
        let truncated = loop {
            files.extend(varr(&page, &["values"]).iter().map(file_from_diffstat));
            let Some(next) = page.get("next").and_then(Value::as_str).map(str::to_string) else {
                break false;
            };
            if fetched >= MAX_PAGES {
                break true;
            }
            if !super::client::same_origin(origin.as_ref(), &self.url(&next)) {
                tracing::warn!("bitbucket: ignoring cross-origin diffstat `next` link");
                break true;
            }
            page = self.get_json_cached(&next).await?;
            fetched += 1;
        };
        let mut resp = DiffResp {
            files,
            truncated: truncated.then_some(true),
            ..Default::default()
        };
        crate::parse::fill_totals(&mut resp);
        Ok(Some(resp))
    }

    /// `GET …/pullrequests/{n}/diff?path=<p>[&path=<old>]` — Bitbucket's
    /// repeatable path filter, so opening one file downloads one file.
    async fn get_pr_file_diff(
        &self,
        r: &RemoteRef,
        number: u64,
        path: &str,
        old_path: Option<&str>,
    ) -> Result<Option<DiffResp>> {
        let mut q = format!("path={}", urlencoding::encode(path));
        if let Some(old) = old_path.filter(|o| !o.is_empty() && *o != path) {
            q.push_str(&format!("&path={}", urlencoding::encode(old)));
        }
        q.push_str(&self.ws_param('&'));
        let text = self
            .send_text(
                reqwest::Method::GET,
                &Self::pr_path(r, &format!("/{number}/diff?{q}")),
            )
            .await?;
        let diff =
            crate::local::off_runtime(text.len(), move || crate::parse::parse_diff(&text)).await?;
        Ok(Some(diff))
    }

    async fn pr_diff_meta(&self, r: &RemoteRef, number: u64) -> Result<super::PrDiffMeta> {
        let pr_path = Self::pr_path(r, &format!("/{number}"));
        let pr = self.get_json_cached(&pr_path).await?;
        Ok(super::PrDiffMeta {
            head_sha: vstr_opt(&pr, &["source", "commit", "hash"]),
            base_sha: vstr_opt(&pr, &["destination", "commit", "hash"]),
            total_files: None,
        })
    }

    /// Revision-bound single-file diff for Bitbucket (OT-14.26): verifies the
    /// live PR head and destination base commits BEFORE fetching or caching the
    /// single-file patch so a push or base update between summary and file read
    /// is refused with 409 Conflict instead of caching revision B under A.
    async fn get_pr_file_diff_checked(
        &self,
        r: &RemoteRef,
        number: u64,
        path: &str,
        old_path: Option<&str>,
        expected_head_sha: Option<&str>,
        expected_base_sha: Option<&str>,
    ) -> Result<Option<(DiffResp, super::PrDiffMeta)>> {
        let pr_path = Self::pr_path(r, &format!("/{number}"));
        let pr = self.send_json(reqwest::Method::GET, &pr_path, None).await?;
        let meta = super::PrDiffMeta {
            head_sha: vstr_opt(&pr, &["source", "commit", "hash"]),
            base_sha: vstr_opt(&pr, &["destination", "commit", "hash"]),
            total_files: None,
        };
        if let Some(want_head) = expected_head_sha.map(str::trim).filter(|s| !s.is_empty()) {
            super::check_head(meta.head_sha.as_deref(), want_head)?;
        }
        if let Some(want_base) = expected_base_sha.map(str::trim).filter(|s| !s.is_empty()) {
            super::check_head(meta.base_sha.as_deref(), want_base)?;
        }
        let Some(diff) = self.get_pr_file_diff(r, number, path, old_path).await? else {
            return Ok(None);
        };
        Ok(Some((diff, meta)))
    }

    async fn create_pr(&self, r: &RemoteRef, req: &CreatePrReq) -> Result<PrSummary> {
        // Resolve reviewer names (nickname or display name, case-insensitive)
        // to workspace-member uuids. Names that don't resolve become warnings
        // on the response — they never block the PR.
        let mut uuids: Vec<String> = Vec::new();
        let mut warnings: Vec<String> = Vec::new();
        if let Some(reviewers) = req.reviewers.as_ref().filter(|l| !l.is_empty()) {
            match self.workspace_members(&r.owner).await {
                Ok(members) => {
                    uuids.reserve(reviewers.len());
                    for name in reviewers {
                        match members.iter().find(|m| {
                            m.nickname.eq_ignore_ascii_case(name)
                                || m.display_name.eq_ignore_ascii_case(name)
                                || m.uuid == *name
                        }) {
                            Some(m) => uuids.push(m.uuid.clone()),
                            None => warnings.push(format!(
                                "could not request reviewer {name}: not a member of {}",
                                r.owner
                            )),
                        }
                    }
                }
                Err(e) => warnings.push(format!(
                    "could not request reviewer(s) {}: {e}",
                    reviewers.join(", ")
                )),
            }
        }
        let body = create_pr_body(req, &uuids);
        let v = self
            .send_json(reqwest::Method::POST, &Self::pr_path(r, ""), Some(&body))
            .await?;
        let mut summary = summary_from(&v);
        // Opened with this credential: the author is the caller.
        summary.is_mine = true;
        summary.reviewer_warnings = warnings;
        Ok(summary)
    }

    async fn update_pr(&self, r: &RemoteRef, number: u64, req: &UpdatePrReq) -> Result<()> {
        if req.title.is_none() && req.description.is_none() {
            return Ok(());
        }
        // Bitbucket's PUT replaces the PR: an omitted `reviewers` clears them
        // and `title` is required, so the current values ride along.
        let pr_path = Self::pr_path(r, &format!("/{number}"));
        let pr = self.send_json(reqwest::Method::GET, &pr_path, None).await?;
        let body = json!({
            "title": req.title.clone().unwrap_or_else(|| vstr(&pr, &["title"])),
            "description": req.description.clone().unwrap_or_else(|| vstr(&pr, &["description"])),
            "reviewers": varr(&pr, &["reviewers"])
                .iter()
                .map(|u| json!({ "uuid": vstr(u, &["uuid"]) }))
                .collect::<Vec<_>>(),
        });
        self.send(reqwest::Method::PUT, &pr_path, Some(&body))
            .await
            .map(|_| ())
    }

    async fn comment(&self, r: &RemoteRef, number: u64, c: &NewPrCommentReq) -> Result<PrComment> {
        // When an inline comment is pinned to a reviewed commit_id, check the
        // PR's live head first so a push since review never mis-anchors it.
        if c.in_reply_to.is_none() && c.path.is_some() && c.line.is_some() {
            if let Some(sha) = c.commit_id.as_deref().filter(|s| !s.trim().is_empty()) {
                let pr = self
                    .send_json(
                        reqwest::Method::GET,
                        &Self::pr_path(r, &format!("/{number}")),
                        None,
                    )
                    .await?;
                let actual = vstr_opt(&pr, &["source", "commit", "hash"]);
                super::check_head(actual.as_deref(), sha)?;
            }
        }
        let mut body = serde_json::Map::new();
        body.insert("content".into(), json!({ "raw": c.body }));
        if let Some(path) = &c.path {
            body.insert("inline".into(), inline_anchor(c, path));
        }
        if let Some(reply_to) = &c.in_reply_to {
            let id: u64 = reply_to
                .parse()
                .map_err(|_| Error::Invalid(format!("bad comment id: {reply_to}")))?;
            body.insert("parent".into(), json!({ "id": id }));
        }
        let body_val = Value::Object(body);
        let v = self
            .send_json(
                reqwest::Method::POST,
                &Self::pr_path(r, &format!("/{number}/comments")),
                Some(&body_val),
            )
            .await?;
        // Just posted with this credential: it is the caller's own — and
        // its author names the caller.
        self.learn_me(v.get("user"));
        let mut pc = comment_from(&v);
        pc.can_edit = true;
        Ok(pc)
    }

    /// `PUT …/comments/{cid}` with the new `content.raw`.
    async fn edit_comment(
        &self,
        r: &RemoteRef,
        number: u64,
        comment_id: &str,
        body: &str,
    ) -> Result<PrComment> {
        let path = comment_path(r, number, comment_id)?;
        let v = self
            .send_json(
                reqwest::Method::PUT,
                &path,
                Some(&json!({ "content": { "raw": body } })),
            )
            .await?;
        self.learn_me(v.get("user"));
        let mut pc = comment_from(&v);
        pc.can_edit = true;
        Ok(pc)
    }

    /// `DELETE …/comments/{cid}`.
    async fn delete_comment(&self, r: &RemoteRef, number: u64, comment_id: &str) -> Result<()> {
        let path = comment_path(r, number, comment_id)?;
        self.send(reqwest::Method::DELETE, &path, None)
            .await
            .map(|_| ())
    }

    /// `POST .../comments/{id}/resolve` resolves; `DELETE` on the same URL
    /// reopens. `thread_id` is the top-level comment id.
    async fn resolve_pr_thread(
        &self,
        r: &RemoteRef,
        number: u64,
        thread_id: &str,
        resolved: bool,
    ) -> Result<()> {
        let id: u64 = thread_id
            .parse()
            .map_err(|_| Error::Invalid(format!("bad comment id: {thread_id}")))?;
        let path = Self::pr_path(r, &format!("/{number}/comments/{id}/resolve"));
        let method = if resolved {
            reqwest::Method::POST
        } else {
            reqwest::Method::DELETE
        };
        self.send(method, &path, None).await.map(|_| ())
    }

    /// `POST …/approve` answers the caller's participant object — the
    /// identity is learnt from it.
    async fn approve(&self, r: &RemoteRef, number: u64) -> Result<()> {
        let resp = self
            .send(
                reqwest::Method::POST,
                &Self::pr_path(r, &format!("/{number}/approve")),
                None,
            )
            .await?;
        self.learn_from_participant(resp).await;
        Ok(())
    }

    /// `DELETE …/approve` withdraws the bound account's approval.
    async fn unapprove(&self, r: &RemoteRef, number: u64) -> Result<()> {
        self.send(
            reqwest::Method::DELETE,
            &Self::pr_path(r, &format!("/{number}/approve")),
            None,
        )
        .await
        .map(|_| ())
    }

    /// `DELETE …/request-changes` withdraws the bound account's change request.
    async fn withdraw_request_changes(&self, r: &RemoteRef, number: u64) -> Result<()> {
        self.send(
            reqwest::Method::DELETE,
            &Self::pr_path(r, &format!("/{number}/request-changes")),
            None,
        )
        .await
        .map(|_| ())
    }

    /// Bitbucket's `diff`/`diffstat` take `ignore_whitespace=true`.
    fn ignoring_whitespace(&self) -> Option<std::sync::Arc<dyn super::GitProvider>> {
        Some(std::sync::Arc::new(Bitbucket {
            http: self.http.clone(),
            username: self.username.clone(),
            token: self.token.clone(),
            base: self.base.clone(),
            ignore_whitespace: true,
        }))
    }

    async fn merge(
        &self,
        r: &RemoteRef,
        number: u64,
        strategy: MergeStrategy,
        delete_source_branch: bool,
    ) -> Result<()> {
        self.merge_polling(
            r,
            number,
            strategy,
            delete_source_branch,
            MERGE_POLL_INTERVAL,
            MERGE_POLL_BUDGET,
        )
        .await
    }

    /// Bitbucket's merge endpoint takes no expected-head pin, so read the PR
    /// UNCACHED (a 15 s cached detail could hide the very push the pin is
    /// for) and compare its abbreviated `source.commit.hash` by prefix first.
    async fn merge_pinned(
        &self,
        r: &RemoteRef,
        number: u64,
        strategy: MergeStrategy,
        delete_source_branch: bool,
        expected_head_sha: Option<&str>,
    ) -> Result<()> {
        self.check_head_now(r, number, expected_head_sha).await?;
        self.merge(r, number, strategy, delete_source_branch).await
    }

    /// No forge-side pin either: the same uncached head check as a merge.
    async fn approve_pinned(&self, r: &RemoteRef, number: u64, pin: Option<&str>) -> Result<()> {
        self.check_head_now(r, number, pin).await?;
        self.approve(r, number).await
    }

    async fn decline(&self, r: &RemoteRef, number: u64) -> Result<()> {
        self.send(
            reqwest::Method::POST,
            &Self::pr_path(r, &format!("/{number}/decline")),
            None,
        )
        .await
        .map(|_| ())
    }

    async fn request_changes(&self, r: &RemoteRef, number: u64, body: Option<&str>) -> Result<()> {
        // Bitbucket's request-changes endpoint takes no body, so the reviewer's
        // reasoning would be dropped on the floor. Post it as a PR comment
        // first — the comment is what the author actually reads.
        if let Some(b) = body.map(str::trim).filter(|b| !b.is_empty()) {
            self.comment(
                r,
                number,
                &NewPrCommentReq {
                    body: b.to_string(),
                    path: None,
                    line: None,
                    in_reply_to: None,
                    side: None,
                    old_line: None,
                    commit_id: None,
                    old_path: None,
                },
            )
            .await?;
        }
        let path = Self::pr_path(r, &format!("/{number}/request-changes"));
        let resp = self.send(reqwest::Method::POST, &path, None).await?;
        self.learn_from_participant(resp).await;
        Ok(())
    }

    /// Bitbucket Cloud has no reactions API.
    async fn set_reaction(
        &self,
        _r: &RemoteRef,
        _number: u64,
        _comment_id: &str,
        _key: otto_core::api::ReactionKey,
        _on: bool,
    ) -> Result<Vec<otto_core::api::PrReaction>> {
        Err(Error::Conflict("Bitbucket Cloud has no reactions".into()))
    }

    async fn list_pr_commits(&self, r: &RemoteRef, number: u64) -> Result<Vec<PrCommit>> {
        let path = format!(
            "{}?pagelen=100",
            Self::pr_path(r, &format!("/{number}/commits"))
        );
        // Every page (`next`): a PR past 100 commits lost the rest.
        let v = self.paginate_values(&path).await?;
        let commits = v
            .iter()
            .map(|c| {
                let sha = vstr(c, &["hash"]);
                let short_sha = sha.chars().take(8).collect();
                let message = vstr(c, &["message"]);
                let subject = message.lines().next().unwrap_or("").to_string();
                let author = {
                    let display = vstr(c, &["author", "user", "display_name"]);
                    if display.is_empty() {
                        vstr(c, &["author", "raw"])
                    } else {
                        display
                    }
                };
                let date = super::ts(&vstr(c, &["date"]));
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

    /// Workspace members as collaborators (Bitbucket's reviewer pool is the
    /// workspace), filtered by `q` on nickname/display name.
    async fn list_collaborators(
        &self,
        r: &RemoteRef,
        q: &str,
    ) -> Result<Vec<otto_core::api::Collaborator>> {
        let members = self.workspace_members(&r.owner).await?;
        let needle = q.to_ascii_lowercase();
        let nb = needle.as_bytes();
        Ok(members
            .into_iter()
            .filter(|m| {
                nb.is_empty()
                    || crate::http::collaborators_routes::contains_ascii_ci_lower(&m.nickname, nb)
                    || crate::http::collaborators_routes::contains_ascii_ci_lower(
                        &m.display_name,
                        nb,
                    )
            })
            .map(|m| otto_core::api::Collaborator {
                name: if m.nickname.is_empty() {
                    m.uuid
                } else {
                    m.nickname
                },
                display_name: m.display_name,
            })
            .collect())
    }

    /// `GET /2.0/user` with the bound credentials: proves authentication and
    /// echoes app-password scopes from the `x-oauth-scopes` header when present.
    /// `login` names the owner as Bitbucket shows them ([`token_owner`]).
    async fn verify_token(&self) -> Result<super::TokenCheck> {
        let resp = self.send(reqwest::Method::GET, "/user", None).await?;
        let scopes = super::github::scopes_header(resp.headers());
        let v: Value = resp
            .json()
            .await
            .map_err(|e| Error::Upstream(format!("bitbucket decode: {e}")))?;
        identity::learn(&self.identity_key(), Me::from_keys(user_keys(&v)));
        Ok(super::TokenCheck {
            login: token_owner(&v),
            scopes,
            warning: None,
        })
    }

    async fn list_repos(
        &self,
        namespace: &str,
        query: Option<&str>,
    ) -> Result<Vec<RemoteRepoSummary>> {
        let encoded_ns = urlencoding::encode(namespace);
        let mut url = format!("/repositories/{encoded_ns}?pagelen=50&sort=-updated_on");
        if let Some(q) = query {
            if !q.is_empty() {
                let mut escaped = String::with_capacity(q.len());
                let mut start = 0usize;
                for (i, &b) in q.as_bytes().iter().enumerate() {
                    if b == b'\\' || b == b'"' {
                        escaped.push_str(&q[start..i]);
                        escaped.push('\\');
                        escaped.push(b as char);
                        start = i + 1;
                    }
                }
                escaped.push_str(&q[start..]);
                url.push_str(&format!("&q=name~%22{}%22", percent_encode_query(&escaped)));
            }
        }
        let v = self.send_json(reqwest::Method::GET, &url, None).await?;
        let repos = varr(&v, &["values"])
            .iter()
            .map(|r| {
                let full_name = vstr(r, &["full_name"]);
                let name = vstr(r, &["name"]);
                let description = vstr(r, &["description"]);
                let private = vbool(r, &["is_private"]).unwrap_or(false);
                let updated_at = vstr(r, &["updated_on"]);
                // clone links
                let clones = varr(r, &["links", "clone"]);
                let clone_url = clones
                    .iter()
                    .find(|c| vstr(c, &["name"]) == "https")
                    .map(|c| vstr(c, &["href"]))
                    .unwrap_or_default();
                let ssh_url = clones
                    .iter()
                    .find(|c| vstr(c, &["name"]) == "ssh")
                    .map(|c| vstr(c, &["href"]))
                    .unwrap_or_default();
                RemoteRepoSummary {
                    full_name,
                    name,
                    clone_url,
                    ssh_url,
                    description,
                    private,
                    updated_at,
                }
            })
            .collect();
        Ok(repos)
    }

    async fn ci_status(&self, r: &RemoteRef, number: u64) -> CiStatus {
        self.fetch_ci_status(r, number).await
    }

    /// The PR's commit build statuses, one row per status — the same endpoint
    /// [`Bitbucket::fetch_ci_status`] aggregates, kept unfolded.
    async fn list_checks(&self, r: &RemoteRef, number: u64) -> Result<Vec<PrCheck>> {
        let path = format!(
            "{}?pagelen=100",
            Self::pr_path(r, &format!("/{number}/statuses"))
        );
        let values = self.paginate_values_with(&path, true).await?;
        Ok(checks_from_statuses(
            &serde_json::json!({ "values": values }),
        ))
    }

    /// Coherent single-head snapshot of Bitbucket PR build statuses, aggregate
    /// CI, live head/base SHAs, and re-evaluated merge checks (OT-14.18).
    async fn pr_checks_snapshot(
        &self,
        r: &RemoteRef,
        number: u64,
    ) -> Result<super::PrChecksSnapshot> {
        let pr_path = Self::pr_path(r, &format!("/{number}"));
        let statuses_path = format!(
            "{}?pagelen=100",
            Self::pr_path(r, &format!("/{number}/statuses"))
        );
        let (pr_res, values_res, rules) = tokio::join!(
            self.send_json(reqwest::Method::GET, &pr_path, None),
            self.paginate_values_with(&statuses_path, true),
            self.merge_rules(r),
        );
        let pr = pr_res?;
        let values = values_res?;
        let head_sha = vstr_opt(&pr, &["source", "commit", "hash"]);
        let base_sha = vstr_opt(&pr, &["destination", "commit", "hash"]);
        let payload = serde_json::json!({ "values": values });
        let checks = checks_from_statuses(&payload);
        let mut passed = 0u32;
        let mut failed = 0u32;
        let mut pending = 0u32;
        let mut url: Option<String> = None;
        for ck in &checks {
            if url.is_none() {
                url = ck.url.clone();
            }
            match ck.state.as_str() {
                "success" => passed += 1,
                "failure" => failed += 1,
                "pending" => pending += 1,
                _ => {}
            }
        }
        let total = checks.len() as u32;
        let state = if total == 0 {
            "none"
        } else if failed > 0 {
            "failure"
        } else if pending > 0 {
            "pending"
        } else if passed > 0 {
            "success"
        } else {
            "unknown"
        };
        let ci = CiStatus {
            state: state.to_string(),
            total,
            passed,
            failed,
            url,
        };
        let dest_branch = vstr(&pr, &["destination", "branch", "name"]);
        let mc = rules
            .as_ref()
            .map(|r| merge_checks(r, &dest_branch, &pr, &ci, None))
            .unwrap_or_default();
        Ok(super::PrChecksSnapshot {
            ci,
            checks,
            tested_sha: head_sha.clone(),
            head_sha,
            base_sha,
            ci_ref: None,
            merge_commit_sha: None,
            merge_checks: mc,
        })
    }
}

/// Parse a small inline build-statuses JSON fixture into a CiStatus aggregate.
/// Used by unit tests.
#[cfg(test)]
fn parse_statuses_fixture(json_str: &str) -> CiStatus {
    let v: serde_json::Value = serde_json::from_str(json_str).unwrap_or_default();
    let items = varr(&v, &["values"]);
    if items.is_empty() {
        return CiStatus::none();
    }
    let total = items.len() as u32;
    let mut passed = 0u32;
    let mut failed = 0u32;
    let mut pending = 0u32;
    let mut url: Option<String> = None;
    for item in items {
        if url.is_none() {
            url = vstr_opt(item, &["url"]);
        }
        match vstr(item, &["state"]).as_str() {
            "SUCCESSFUL" => passed += 1,
            "FAILED" | "STOPPED" => failed += 1,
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
    CiStatus {
        state: state.to_string(),
        total,
        passed,
        failed,
        url,
    }
}

use super::PrCheck;

/// `values[]` of the PR statuses endpoint → one [`PrCheck`] per status.
/// Bitbucket build states: `SUCCESSFUL` → success, `FAILED`/`STOPPED` →
/// failure, everything else (`INPROGRESS`, …) → pending. `name` falls back to
/// the integration `key` when the status carries no display name.
pub(crate) fn checks_from_statuses(v: &Value) -> Vec<PrCheck> {
    varr(v, &["values"])
        .iter()
        .map(|item| {
            let state = match vstr(item, &["state"]).as_str() {
                "SUCCESSFUL" => "success",
                "FAILED" | "STOPPED" => "failure",
                _ => "pending",
            };
            let name = vstr(item, &["name"]);
            PrCheck {
                name: if name.is_empty() {
                    vstr(item, &["key"])
                } else {
                    name
                },
                state: state.to_string(),
                url: vstr_opt(item, &["url"]),
                started_at: vstr_opt(item, &["created_on"]),
                completed_at: vstr_opt(item, &["updated_on"]),
                target_sha: None,
            }
        })
        .collect()
}

/// How long a 202 merge's task status is polled before the route answers
/// "accepted but not finished" (PC-6), and how often.
const MERGE_POLL_BUDGET: std::time::Duration = std::time::Duration::from_secs(60);
const MERGE_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);

/// The human reason of a `FAILED` merge task: `merge_result.error.message`,
/// then `merge_result.message`, else a generic line.
fn merge_task_failure(task: &Value) -> String {
    let result = task.get("merge_result");
    result
        .and_then(|m| m.get("error"))
        .and_then(|e| e.get("message"))
        .or_else(|| result.and_then(|m| m.get("message")))
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| {
            "Bitbucket reported the merge as failed (a conflict, a hook or a merge check)".into()
        })
}

/// Pull-request merge body. `close_source_branch` is Bitbucket's spelling of
/// "delete the source branch"; kept pure so the flag is test-assertable.
pub(crate) fn merge_body(strategy: MergeStrategy, delete_source_branch: bool) -> Value {
    let strat = match strategy {
        MergeStrategy::Merge => "merge_commit",
        MergeStrategy::Squash => "squash",
        // Bitbucket has no rebase-merge; fast_forward is the closest.
        MergeStrategy::Rebase => "fast_forward",
    };
    json!({ "merge_strategy": strat, "close_source_branch": delete_source_branch })
}

#[cfg(test)]
mod tests {
    use super::{comment_from, create_pr_body, member_from, parse_statuses_fixture, summary_from};
    use otto_core::api::CreatePrReq;
    use serde_json::json;

    #[test]
    fn comment_resolution_object_maps_to_resolved() {
        let resolved = comment_from(&json!({
            "id": 7, "user": {"display_name": "Kay"}, "content": {"raw": "fix this"},
            "created_on": "2026-01-01T00:00:00Z",
            "resolution": {"user": {"display_name": "Kay"}, "date": "2026-01-02T00:00:00Z"}
        }));
        assert!(resolved.resolved);
        // Absent or null resolution ⇒ open.
        let open = comment_from(&json!({
            "id": 8, "user": {"display_name": "Kay"}, "content": {"raw": "ok"},
            "created_on": "2026-01-01T00:00:00Z"
        }));
        assert!(!open.resolved);
        let null_res = comment_from(&json!({
            "id": 9, "user": {"display_name": "Kay"}, "content": {"raw": "ok"},
            "created_on": "2026-01-01T00:00:00Z", "resolution": null
        }));
        assert!(!null_res.resolved);
    }

    fn req(draft: Option<bool>) -> CreatePrReq {
        CreatePrReq {
            title: "t".into(),
            description: "d".into(),
            source_branch: "feat/x".into(),
            target_branch: "main".into(),
            draft,
            reviewers: None,
        }
    }

    #[test]
    fn create_body_draft_and_reviewers() {
        let b = create_pr_body(&req(Some(true)), &["{u-1}".to_string()]);
        assert_eq!(b["draft"], json!(true));
        assert_eq!(b["reviewers"], json!([{ "uuid": "{u-1}" }]));
        assert_eq!(b["source"]["branch"]["name"], json!("feat/x"));
        // Absent draft / empty reviewers → keys omitted (today's payload).
        let plain = create_pr_body(&req(None), &[]);
        assert!(plain.get("draft").is_none());
        assert!(plain.get("reviewers").is_none());
    }

    #[test]
    fn summary_parses_draft_flag() {
        let s = summary_from(&json!({"id": 9, "title": "x", "state": "OPEN", "draft": true}));
        assert_eq!(s.draft, Some(true));
        // Absent flag → Some(false), not None (the old hardcoded read bug).
        let s2 = summary_from(&json!({"id": 10, "title": "y", "state": "OPEN"}));
        assert_eq!(s2.draft, Some(false));
    }

    #[test]
    fn member_mapping() {
        let m = member_from(
            &json!({"user": {"uuid": "{u-2}", "nickname": "kay", "display_name": "Kay B"}}),
        );
        assert_eq!(m.uuid, "{u-2}");
        assert_eq!(m.nickname, "kay");
        assert_eq!(m.display_name, "Kay B");
    }

    #[test]
    fn bb_ci_status_successful() {
        let fixture = r#"{"values":[
            {"state":"SUCCESSFUL","url":"https://ci.example.com/build/1"},
            {"state":"SUCCESSFUL","url":null}
        ]}"#;
        let ci = parse_statuses_fixture(fixture);
        assert_eq!(ci.state, "success");
        assert_eq!(ci.total, 2);
        assert_eq!(ci.passed, 2);
        assert_eq!(ci.failed, 0);
    }

    #[test]
    fn bb_ci_status_failed() {
        let fixture = r#"{"values":[
            {"state":"SUCCESSFUL","url":null},
            {"state":"FAILED","url":"https://ci.example.com/build/2"}
        ]}"#;
        let ci = parse_statuses_fixture(fixture);
        assert_eq!(ci.state, "failure");
        assert_eq!(ci.failed, 1);
    }

    #[test]
    fn bb_ci_status_inprogress() {
        let fixture = r#"{"values":[{"state":"INPROGRESS","url":null}]}"#;
        let ci = parse_statuses_fixture(fixture);
        assert_eq!(ci.state, "pending");
    }

    #[test]
    fn bb_ci_status_empty_is_none() {
        let ci = parse_statuses_fixture(r#"{"values":[]}"#);
        assert_eq!(ci.state, "none");
    }

    // --- per-check rows (merge modal) ---------------------------------------

    #[test]
    fn checks_rows_from_statuses() {
        let v: serde_json::Value = serde_json::from_str(
            r#"{"values":[
                {"name":"build","key":"BUILD","state":"SUCCESSFUL",
                 "url":"https://ci.example.com/b","created_on":"2026-01-01T00:00:00Z",
                 "updated_on":"2026-01-01T00:03:00Z"},
                {"name":"","key":"LINT","state":"FAILED","url":null},
                {"name":"deploy","key":"DEPLOY","state":"STOPPED","url":null},
                {"name":"e2e","key":"E2E","state":"INPROGRESS","url":null}
            ]}"#,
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
                ("build", "success"),
                // No display name → the integration key stands in.
                ("LINT", "failure"),
                ("deploy", "failure"),
                ("e2e", "pending"),
            ]
        );
        assert_eq!(rows[0].url.as_deref(), Some("https://ci.example.com/b"));
        assert_eq!(rows[0].started_at.as_deref(), Some("2026-01-01T00:00:00Z"));
    }

    #[test]
    fn merge_body_carries_delete_flag() {
        use otto_core::api::MergeStrategy;
        let b = super::merge_body(MergeStrategy::Rebase, true);
        assert_eq!(b["merge_strategy"], "fast_forward");
        assert_eq!(b["close_source_branch"], true);
        let b = super::merge_body(MergeStrategy::Merge, false);
        assert_eq!(b["merge_strategy"], "merge_commit");
        assert_eq!(b["close_source_branch"], false);
    }
}

/// PC-6 wire tests: a merge that Bitbucket answers with 202 is polled on its
/// `Location` task-status URL, against a local stub.
#[cfg(test)]
mod merge_202_tests {
    use super::{Bitbucket, RemoteRef};
    use otto_core::api::MergeStrategy;
    use otto_core::Error;
    use serde_json::json;
    use std::time::Duration;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const MERGE: &str = "/repositories/acme/app/pullrequests/7/merge";
    const TASK: &str = "/repositories/acme/app/pullrequests/7/merge/task-status/t1";

    fn rr() -> RemoteRef {
        RemoteRef {
            owner: "acme".into(),
            repo: "app".into(),
        }
    }

    async fn accepted(server: &MockServer, location: &str) {
        Mock::given(method("POST"))
            .and(path(MERGE))
            .respond_with(ResponseTemplate::new(202).insert_header("Location", location))
            .mount(server)
            .await;
    }

    async fn task(server: &MockServer, status: &str, times: Option<u64>) {
        let mut m = Mock::given(method("GET")).and(path(TASK)).respond_with(
            ResponseTemplate::new(200).set_body_json(json!({
                "task_status": status,
                "merge_result": if status == "FAILED" {
                    json!({"type": "error", "error": {"message": "Merge conflict in a.rs"}})
                } else {
                    json!(null)
                }
            })),
        );
        if let Some(n) = times {
            m = m.up_to_n_times(n);
        }
        m.mount(server).await;
    }

    async fn merge(bb: &Bitbucket, budget_ms: u64) -> otto_core::Result<()> {
        bb.merge_polling(
            &rr(),
            7,
            MergeStrategy::Squash,
            false,
            Duration::from_millis(5),
            Duration::from_millis(budget_ms),
        )
        .await
    }

    #[tokio::test]
    async fn accepted_then_pending_then_success_is_merged() {
        let server = MockServer::start().await;
        accepted(&server, &format!("{}{TASK}", server.uri())).await;
        task(&server, "PENDING", Some(2)).await;
        task(&server, "SUCCESS", None).await;
        let bb = Bitbucket::with_base("user".into(), "tok".into(), server.uri());
        merge(&bb, 5_000).await.expect("SUCCESS settles as merged");
    }

    #[tokio::test]
    async fn accepted_then_failed_is_a_conflict_with_the_reason() {
        let server = MockServer::start().await;
        accepted(&server, &format!("{}{TASK}", server.uri())).await;
        task(&server, "PENDING", Some(1)).await;
        task(&server, "FAILED", None).await;
        let bb = Bitbucket::with_base("user".into(), "tok".into(), server.uri());
        match merge(&bb, 5_000).await {
            Err(Error::Conflict(m)) => assert!(m.contains("Merge conflict in a.rs"), "{m}"),
            other => panic!("expected Conflict, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn still_pending_at_the_budget_is_a_conflict_not_merged() {
        let server = MockServer::start().await;
        accepted(&server, &format!("{}{TASK}", server.uri())).await;
        task(&server, "PENDING", None).await;
        let bb = Bitbucket::with_base("user".into(), "tok".into(), server.uri());
        match merge(&bb, 40).await {
            Err(Error::Conflict(m)) => assert!(m.contains("hasn't finished"), "{m}"),
            other => panic!("expected Conflict, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_cross_origin_task_location_is_never_fetched() {
        let server = MockServer::start().await;
        accepted(&server, "https://evil.example/task-status/t1").await;
        let bb = Bitbucket::with_base("user".into(), "tok".into(), server.uri());
        match merge(&bb, 5_000).await {
            Err(Error::Conflict(m)) => assert!(m.contains("hasn't finished"), "{m}"),
            other => panic!("expected Conflict, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_plain_200_merge_does_not_poll() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(MERGE))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": 7})))
            .mount(&server)
            .await;
        let bb = Bitbucket::with_base("user".into(), "tok".into(), server.uri());
        merge(&bb, 5_000).await.unwrap();
        // Only the POST reached the stub.
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn list_repos_encodes_namespace_and_escapes_query_quotes() {
        use crate::providers::GitProvider as _;
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"values": []})))
            .mount(&server)
            .await;
        let bb = Bitbucket::with_base("user".into(), "tok".into(), server.uri());
        bb.list_repos("team/sub?x=1", Some(r#"foo" OR is_private=true"#))
            .await
            .unwrap();
        let reqs = server.received_requests().await.unwrap();
        assert_eq!(reqs.len(), 1);
        let raw_url = reqs[0].url.as_str();
        assert!(
            reqs[0].url.path() == "/repositories/team%2Fsub%3Fx%3D1",
            "namespace must stay a single percent-encoded path segment: {raw_url}"
        );
        assert!(
            raw_url.contains("q=name~%22foo%5C%22%20OR%20is_private%3Dtrue%22"),
            "double quotes in query must be escaped before encoding: {raw_url}"
        );
    }

    #[tokio::test]
    async fn inline_comment_preserves_deletion_addition_sides_and_checks_commit_id() {
        use crate::providers::GitProvider as _;
        use otto_core::api::{NewPrCommentReq, PrCommentSide};
        use serde_json::Value;
        let server = MockServer::start().await;
        let pr_url = "/repositories/acme/app/pullrequests/7";
        let comments_url = "/repositories/acme/app/pullrequests/7/comments";

        Mock::given(method("GET"))
            .and(path(pr_url))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(
                    json!({"id": 7, "source": {"commit": {"hash": "abc123456789"}}}),
                ),
            )
            .mount(&server)
            .await;

        // 1. Moved head → Conflict before any POST is sent.
        let bb = Bitbucket::with_base("user".into(), "tok".into(), server.uri());
        let moved = NewPrCommentReq {
            body: "stale".into(),
            path: Some("src/auth.rs".into()),
            line: Some(11),
            in_reply_to: None,
            side: Some(PrCommentSide::Old),
            old_line: Some(11),
            commit_id: Some("deadbeef1234".into()),
            old_path: Some("src/old_auth.rs".into()),
        };
        let err = bb.comment(&rr(), 7, &moved).await.unwrap_err();
        assert!(matches!(err, Error::Conflict(_)), "{err:?}");
        assert_eq!(
            server
                .received_requests()
                .await
                .unwrap()
                .iter()
                .filter(|r| r.method.as_str() == "POST")
                .count(),
            0
        );

        // 2. Matching head → deletion uses `from` + `old_path`, addition uses `to` + `path`.
        Mock::given(method("POST"))
            .and(path(comments_url))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({
                "id": 99,
                "content": {"raw": "ok"},
                "user": {"display_name": "u"},
                "created_on": "2026-12-20T00:00:00Z",
                "inline": {"path": "src/old_auth.rs", "from": 11}
            })))
            .mount(&server)
            .await;
        let del_req = NewPrCommentReq {
            body: "removed check".into(),
            path: Some("src/auth.rs".into()),
            line: Some(11),
            in_reply_to: None,
            side: Some(PrCommentSide::Old),
            old_line: Some(11),
            commit_id: Some("abc1234567890000".into()),
            old_path: Some("src/old_auth.rs".into()),
        };
        let add_req = NewPrCommentReq {
            body: "added branch".into(),
            path: Some("src/auth.rs".into()),
            line: Some(11),
            in_reply_to: None,
            side: Some(PrCommentSide::New),
            old_line: None,
            commit_id: Some("abc1234567890000".into()),
            old_path: Some("src/old_auth.rs".into()),
        };
        bb.comment(&rr(), 7, &del_req).await.unwrap();
        bb.comment(&rr(), 7, &add_req).await.unwrap();

        let posts: Vec<Value> = server
            .received_requests()
            .await
            .unwrap()
            .into_iter()
            .filter(|r| r.method.as_str() == "POST")
            .map(|r| serde_json::from_slice(&r.body).unwrap())
            .collect();
        assert_eq!(posts.len(), 2);
        assert_eq!(
            posts[0]["inline"],
            json!({"path": "src/old_auth.rs", "from": 11})
        );
        assert_eq!(posts[1]["inline"], json!({"path": "src/auth.rs", "to": 11}));
    }
}
