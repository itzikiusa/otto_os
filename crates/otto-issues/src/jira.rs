//! Jira Cloud / Server REST API v3 client.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use futures_util::future::join_all;

use otto_core::domain::{IssueDetail, IssueProject, IssueSummary, MyWorkIssue};
use otto_core::keyed_lock::KeyedLocks;
use otto_core::{Error, Result};

use crate::adf::adf_to_markdown;
use crate::atlassian::AtlassianTransport;
use crate::md_adf::markdown_to_adf;

mod create;
mod update;

pub use update::build_update_issue_body;

/// Issues requested per `/search/jql` call (the endpoint's max is 100).
const JQL_PAGE: u32 = 100;
/// Issues returned per `search_jql` call — the offset-paged contract the UI's
/// "Load more" relies on (a full window ⇒ there may be more).
const JQL_WINDOW: u32 = 25;
/// Fields every search asks for — what [`IssueSummary`] is built from.
const SUMMARY_FIELDS: &str = "summary,status,issuetype,parent,assignee,fixVersions,updated";
/// Memoised walks kept at once / how long one stays valid.
const JQL_WALKS_MAX: usize = 32;
const JQL_WALK_TTL: Duration = Duration::from_secs(600);
/// Pages of issues kept per walk (8 × 100 summaries — small).
const JQL_PAGES_KEPT: usize = 8;

/// One (account, JQL) token walk: which `nextPageToken` fetches the page at
/// each offset, plus the most recent pages themselves. `/search/jql` is
/// token-paginated only, so without this every offset request re-walked the
/// result set from page 0.
#[derive(Default)]
struct JqlWalk {
    /// Page start offset → the token that fetches it (offset 0 needs none).
    tokens: std::collections::BTreeMap<u32, String>,
    /// Page start offset → (its issues, the token for the page after it).
    pages: std::collections::BTreeMap<u32, (Vec<IssueSummary>, Option<String>)>,
    touched: Option<std::time::Instant>,
}

impl JqlWalk {
    /// The best place to resume a walk for a window starting at `start`: the
    /// greatest known page start ≤ `start` and its token.
    fn resume(&self, start: u32) -> (u32, Option<String>) {
        self.tokens
            .range(..=start)
            .next_back()
            .map(|(o, t)| (*o, Some(t.clone())))
            .unwrap_or((0, None))
    }

    fn cached_page(&self, offset: u32) -> Option<(Vec<IssueSummary>, Option<String>)> {
        self.pages.get(&offset).cloned()
    }

    fn record(&mut self, offset: u32, issues: Vec<IssueSummary>, next: Option<String>) {
        let n = issues.len() as u32;
        if n > 0 {
            if let Some(t) = &next {
                self.tokens.insert(offset + n, t.clone());
            }
        }
        self.pages.insert(offset, (issues, next));
        while self.pages.len() > JQL_PAGES_KEPT {
            let Some(first) = self.pages.keys().next().copied() else {
                break;
            };
            self.pages.remove(&first);
        }
        self.touched = Some(std::time::Instant::now());
    }
}

static JQL_WALKS: OnceLock<Mutex<HashMap<u64, JqlWalk>>> = OnceLock::new();

/// TTL & capacity for bounded Jira metadata caches.
const PROJECTS_CACHE_TTL: Duration = Duration::from_secs(5 * 60);
const PROJECTS_CACHE_MAX: usize = 64;
const ISSUE_TYPES_CACHE_TTL: Duration = Duration::from_secs(10 * 60);
const ISSUE_TYPES_CACHE_MAX: usize = 128;
const DEV_STATUS_APPS_TTL: Duration = Duration::from_secs(15 * 60);
const DEV_STATUS_APPS_MAX: usize = 64;

type CachedProjects = (Instant, (Vec<IssueProject>, bool));
type CachedIssueTypes = (Instant, Vec<String>);
type CachedDevApps = (Instant, Vec<String>);

static PROJECTS_CACHE: OnceLock<Mutex<HashMap<u64, CachedProjects>>> = OnceLock::new();
static PROJECTS_LOCKS: KeyedLocks<u64> = KeyedLocks::new();
static ISSUE_TYPES_CACHE: OnceLock<Mutex<HashMap<u64, CachedIssueTypes>>> = OnceLock::new();
static ISSUE_TYPES_LOCKS: KeyedLocks<u64> = KeyedLocks::new();
static DEV_STATUS_ACTIVE_APPS: OnceLock<Mutex<HashMap<u64, CachedDevApps>>> = OnceLock::new();

/// Hash `(base_url, auth_header, extras...)` into a `u64` cache key so no raw
/// credential ever lives in an in-memory cache map.
pub(super) fn meta_cache_key(base_url: &str, auth_header: &str, parts: &[&str]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    base_url.trim_end_matches('/').hash(&mut h);
    auth_header.hash(&mut h);
    for p in parts {
        0u8.hash(&mut h);
        p.hash(&mut h);
    }
    h.finish()
}

pub(super) fn ttl_cache_get<V: Clone>(
    cell: &OnceLock<Mutex<HashMap<u64, (Instant, V)>>>,
    key: u64,
    ttl: Duration,
) -> Option<V> {
    let map = cell
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    match map.get(&key) {
        Some((at, v)) if at.elapsed() < ttl => Some(v.clone()),
        _ => None,
    }
}

pub(super) fn ttl_cache_put<V>(
    cell: &OnceLock<Mutex<HashMap<u64, (Instant, V)>>>,
    key: u64,
    value: V,
    ttl: Duration,
    max_entries: usize,
) {
    let mut map = cell
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    if map.len() >= max_entries && !map.contains_key(&key) {
        map.retain(|_, (at, _)| at.elapsed() < ttl);
        while map.len() >= max_entries {
            let Some(oldest) = map.iter().min_by_key(|(_, (at, _))| *at).map(|(k, _)| *k) else {
                break;
            };
            map.remove(&oldest);
        }
    }
    map.insert(key, (Instant::now(), value));
}

/// Walk-cache key: the account (auth header — never stored, only hashed) and
/// the exact JQL.
fn jql_walk_key(base_url: &str, auth_header: &str, jql: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    base_url.trim_end_matches('/').hash(&mut h);
    auth_header.hash(&mut h);
    jql.hash(&mut h);
    h.finish()
}

/// Run `f` on the walk cache (expired / excess walks evicted first). Never
/// held across an await. A poisoned lock degrades to an empty scratch map.
fn jql_walks<R>(f: impl FnOnce(&mut HashMap<u64, JqlWalk>) -> R) -> R {
    let cache = JQL_WALKS.get_or_init(|| Mutex::new(HashMap::new()));
    match cache.lock() {
        Ok(mut map) => {
            map.retain(|_, w| w.touched.is_none_or(|t| t.elapsed() < JQL_WALK_TTL));
            while map.len() > JQL_WALKS_MAX {
                let oldest = map.iter().min_by_key(|(_, w)| w.touched).map(|(k, _)| *k);
                match oldest {
                    Some(k) => {
                        map.remove(&k);
                    }
                    None => break,
                }
            }
            f(&mut map)
        }
        Err(_) => f(&mut HashMap::new()),
    }
}

/// A lightweight reference to a comment that was just created.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CommentRef {
    pub id: String,
    pub url: Option<String>,
}

/// A Jira issue comment with its body rendered as Markdown.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct IssueComment {
    pub id: String,
    pub author: String,
    pub body_md: String,
    pub created: String,
}

/// A Jira user (assignee, reporter, commenter, etc.)
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct JiraUser {
    pub account_id: String,
    pub display_name: String,
    pub avatar_url: Option<String>,
}

/// A generic issue field, with a display name and a stringified value.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct JiraField {
    /// The raw Jira field key (e.g. `"customfield_10016"`).
    pub key: String,
    /// Human-readable display name sourced from `?expand=names`.
    pub name: String,
    /// Stringified field value (never empty — caller skips nulls/empties).
    pub value: String,
}

/// One selectable value for an editable Jira field (option, version, component, user, …).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FieldOption {
    /// Identifier to send back in the PUT body — Jira `id`, or `accountId` for users,
    /// or the `value`/`key`/`name` fallback. Labels key on their own string value.
    pub id: String,
    /// Human-readable label for the dropdown.
    pub label: String,
}

/// A field the current user is allowed to edit, as reported by `editmeta`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct EditableField {
    /// Raw Jira field key (e.g. `"customfield_10016"`, `"labels"`, `"priority"`).
    pub key: String,
    /// Display name (editmeta `name`).
    pub name: String,
    /// Schema type: `string`, `number`, `option`, `array`, `date`, `datetime`, `user`,
    /// `priority`, `version`, `component`, … (editmeta `schema.type`).
    pub schema_type: String,
    /// For `array` types, the element type (editmeta `schema.items`, e.g. `option`, `string`, `user`).
    pub items: Option<String>,
    /// Allowed values when the field is constrained (option / array-of-option / version / component / priority).
    pub allowed_values: Vec<FieldOption>,
    /// Whether Jira marks the field required.
    pub required: bool,
}

/// An attachment on a Jira issue.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct JiraAttachment {
    pub id: String,
    pub filename: String,
    pub mime: String,
    pub size: i64,
    pub created: String,
    pub author: String,
}

/// A link to another issue (or epic / parent / subtask relationship).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct JiraLink {
    /// Relationship label e.g. "blocks", "is blocked by", "Epic", "Parent", "Subtask".
    pub rel: String,
    /// Linked issue key (e.g. "PROJ-42").
    pub key: String,
    pub summary: String,
    pub status: String,
    pub issue_type: String,
}

/// A field required or exposed by a Jira transition screen
/// (`GET /rest/api/3/issue/{key}/transitions?expand=transitions.fields`, OT-32.11).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TransitionField {
    pub key: String,
    pub name: String,
    pub required: bool,
    pub schema_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_values: Vec<FieldOption>,
    #[serde(default)]
    pub has_default_value: bool,
}

/// A status transition available for an issue.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct JiraTransition {
    pub id: String,
    pub name: String,
    pub to_status: String,
    /// Transition screen fields returned by `?expand=transitions.fields` (OT-32.11).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_fields: Vec<TransitionField>,
}

/// A single entry in the issue changelog.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct JiraChangelogEntry {
    pub author: String,
    pub created: String,
    pub items: Vec<JiraChangeItem>,
}

/// One field change within a changelog entry.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct JiraChangeItem {
    pub field: String,
    pub from: String,
    pub to: String,
}

/// Full issue detail — everything the Product section needs.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct IssueFull {
    pub key: String,
    /// Numeric Jira issue id (top-level `"id"` of the issue resource). Needed by
    /// the dev-status API, which keys on the numeric id rather than the issue key.
    pub id: String,
    pub summary: String,
    pub status: String,
    pub issue_type: String,
    pub url: String,
    pub description_md: String,
    pub assignee: Option<JiraUser>,
    pub reporter: Option<JiraUser>,
    pub priority: Option<String>,
    pub labels: Vec<String>,
    /// All non-empty fields including custom ones (display label + stringified value).
    pub fields: Vec<JiraField>,
    pub comments: Vec<IssueComment>,
    pub history: Vec<JiraChangelogEntry>,
    pub attachments: Vec<JiraAttachment>,
    pub links: Vec<JiraLink>,
    /// Story points or time estimate, e.g. "5 pts" or "1d 2h".
    pub estimate: Option<String>,
}

/// A branch surfaced by Jira's dev-status integration.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DevBranch {
    pub name: String,
    pub url: String,
    pub repo: String,
    pub last_commit: Option<String>,
}

/// A commit surfaced by Jira's dev-status integration.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DevCommit {
    /// Commit hash (full or short `displayId` as returned by the dev tool).
    pub id: String,
    pub message: String,
    pub url: String,
    pub author: String,
    pub timestamp: String,
    pub repo: String,
}

/// A pull request surfaced by Jira's dev-status integration.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DevPr {
    pub id: String,
    pub name: String,
    pub url: String,
    pub status: String,
    pub repo: String,
    pub last_update: String,
}

/// Aggregated development info (branches / commits / PRs) linked to an issue
/// across all detected dev tools. Empty vecs are normal (no integration connected).
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct DevStatus {
    pub branches: Vec<DevBranch>,
    pub commits: Vec<DevCommit>,
    pub pull_requests: Vec<DevPr>,
}

/// The result of a successful issue creation.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CreatedIssue {
    pub key: String,
    pub url: String,
}

/// Build the JSON body for `POST /rest/api/3/issue`.
///
/// Factored out as a pure function so it can be unit-tested without network.
pub fn build_create_issue_body(
    project_key: &str,
    issue_type: &str,
    summary: &str,
    adf: serde_json::Value,
) -> serde_json::Value {
    serde_json::json!({
        "fields": {
            "project": { "key": project_key },
            "issuetype": { "name": issue_type },
            "summary": summary,
            "description": adf
        }
    })
}

/// A thin Jira REST client scoped to one account. The HTTP layer (client
/// cache, cleartext refusal, status mapping) is the shared
/// [`AtlassianTransport`]; this keeps the Jira paths and parsers.
pub struct JiraClient {
    t: AtlassianTransport,
}

/// Page cap for [`JiraClient::list_projects`] (100 projects per page).
const PROJECT_PAGES_MAX: usize = 20;

impl JiraClient {
    /// A client for one site + credential. Every request goes through
    /// [`AtlassianTransport::http`], so an `http://` (non-loopback) site is
    /// refused before the Basic header could leave in cleartext.
    pub fn new(base_url: &str, email: &str, token: &str) -> Self {
        let base = base_url.trim_end_matches('/').to_string();
        Self {
            t: AtlassianTransport::new("jira", base, email, token),
        }
    }

    /// Status-check and decode one project-list response.
    async fn project_body(&self, resp: reqwest::Response) -> Result<serde_json::Value> {
        let resp = self.t.check(resp, "jira project list").await?;
        crate::atlassian::read_json_capped(resp, "jira project list").await
    }

    /// List projects available in the Jira instance, ordered by name.
    /// Uses `/rest/api/3/project/search` (Cloud); falls back to `/rest/api/3/project`
    /// (Server / older Cloud) if the paginated endpoint 404s.
    ///
    /// The paginated endpoint is walked with `startAt` until `isLast` (or an
    /// empty page), capped at [`PROJECT_PAGES_MAX`] pages — a single request
    /// used to silently truncate instances with more than 100 projects.
    pub async fn list_projects(&self) -> Result<Vec<IssueProject>> {
        Ok(self.list_projects_paged().await?.0)
    }

    /// [`Self::list_projects`] plus whether the walk stopped at
    /// [`PROJECT_PAGES_MAX`] (`true` = later projects exist but are not
    /// shown — the picker says so).
    pub async fn list_projects_paged(&self) -> Result<(Vec<IssueProject>, bool)> {
        self.list_projects_paged_opts(false).await
    }

    /// Cached [`Self::list_projects_paged`] with single-flight coalescing and
    /// an optional `refresh` bypass (`?refresh=1`).
    pub async fn list_projects_paged_opts(
        &self,
        refresh: bool,
    ) -> Result<(Vec<IssueProject>, bool)> {
        // Validate TLS / SSRF before touching the cache.
        self.t.http()?;
        let cache_key = meta_cache_key(&self.t.base, &self.t.auth_header, &["projects"]);
        if !refresh {
            if let Some(hit) = ttl_cache_get(&PROJECTS_CACHE, cache_key, PROJECTS_CACHE_TTL) {
                return Ok(hit);
            }
        }
        let _flight = PROJECTS_LOCKS.lock(&cache_key).await;
        if !refresh {
            if let Some(hit) = ttl_cache_get(&PROJECTS_CACHE, cache_key, PROJECTS_CACHE_TTL) {
                return Ok(hit);
            }
        }
        let fetched = self.fetch_projects_paged().await?;
        ttl_cache_put(
            &PROJECTS_CACHE,
            cache_key,
            fetched.clone(),
            PROJECTS_CACHE_TTL,
            PROJECTS_CACHE_MAX,
        );
        Ok(fetched)
    }

    async fn fetch_projects_paged(&self) -> Result<(Vec<IssueProject>, bool)> {
        const PAGE: usize = 100;
        let search_url = format!("{}/rest/api/3/project/search", self.t.base);
        let mut all: Vec<serde_json::Value> = Vec::new();
        let mut start_at: usize = 0;
        let mut complete = false;
        for page_no in 0..PROJECT_PAGES_MAX {
            let start_s = start_at.to_string();
            let page_s = PAGE.to_string();
            let req = self
                .t
                .http()?
                .get(&search_url)
                .header("Authorization", &self.t.auth_header)
                .header("Accept", "application/json")
                .query(&[
                    ("maxResults", page_s.as_str()),
                    ("orderBy", "name"),
                    ("startAt", start_s.as_str()),
                ]);
            let resp = self.t.send_raw(req, "jira project/search").await?;

            if page_no == 0 && resp.status() == reqwest::StatusCode::NOT_FOUND {
                // Fall back to the bare-array endpoint (Server / older
                // Cloud), which returns every visible project at once.
                let fallback_url = format!("{}/rest/api/3/project", self.t.base);
                let req = self
                    .t
                    .http()?
                    .get(&fallback_url)
                    .header("Authorization", &self.t.auth_header)
                    .header("Accept", "application/json")
                    .query(&[("orderBy", "name")]);
                let r = self.t.send_raw(req, "jira project list fallback").await?;
                let mut body = self.project_body(r).await?;
                all = body.as_array_mut().map(std::mem::take).unwrap_or_default();
                complete = true;
                break;
            }

            let mut body = self.project_body(resp).await?;
            let is_last_flag = body.get("isLast").and_then(|v| v.as_bool());
            let total_opt = body.get("total").and_then(|v| v.as_u64());
            let page = body
                .get_mut("values")
                .and_then(|v| v.as_array_mut())
                .map(std::mem::take)
                .unwrap_or_default();
            let got = page.len();
            all.extend(page);
            start_at += got;
            let is_last = is_last_flag
                // No `isLast`: fall back to the total, else a short page.
                .unwrap_or(match total_opt {
                    Some(total) => start_at as u64 >= total,
                    None => got < PAGE,
                });
            if got == 0 || is_last {
                complete = true;
                break;
            }
        }
        if !complete {
            // The cap, not the last page: never silent.
            tracing::warn!(
                pages = PROJECT_PAGES_MAX,
                fetched = all.len(),
                "jira: project list TRUNCATED at the page cap — later projects are not shown"
            );
        }
        let projects_arr = all.as_slice();

        let mut results = Vec::with_capacity(projects_arr.len());
        for p in projects_arr {
            let key = p
                .get("key")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let name = p
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if !key.is_empty() {
                results.push(IssueProject { key, name });
            }
        }
        Ok((results, !complete))
    }

    /// Search for issues. Uses `/rest/api/3/search/jql` first; falls back to
    /// `/rest/api/3/search` if the new endpoint is not available.
    ///
    /// When `project` is `Some(key)`, the JQL is scoped to that project and
    /// the query `q` is interpreted as:
    ///   - all-digits → matches by number (`KEY-<q>`) OR text
    ///   - full key pattern → matches by key exactly
    ///   - otherwise → text/summary search within the project
    ///
    /// When `project` is `None`, the original unrestricted behaviour is kept.
    /// `start_at` enables cursor-style pagination ("load more"). Pass `0` for the
    /// first page. An empty `q` uses the recency-default JQL so the picker is useful
    /// without the user having typed anything.
    pub async fn search(
        &self,
        q: &str,
        project: Option<&str>,
        start_at: u32,
    ) -> Result<Vec<IssueSummary>> {
        let jql = build_jql(q, project);
        self.search_jql(&jql, start_at).await
    }

    /// Run a raw, caller-built JQL query (e.g. `project = X AND issuetype = Story
    /// AND assignee = "..."`) and return brief issue summaries. Used by analytics
    /// plugins that need precise JQL control beyond `search`'s text/key builder.
    ///
    /// The newer `/rest/api/3/search/jql` endpoint is TOKEN-paginated — it
    /// silently IGNORES `startAt`, so offset paging against it re-fetched page 1
    /// forever ("Load more" appended duplicates). We keep the offset-based
    /// signature for callers and walk `nextPageToken` internally until the
    /// requested window is covered. The classic `/rest/api/3/search` fallback
    /// (only reached when the new endpoint is missing — 404/405) honors
    /// `startAt` directly.
    pub async fn search_jql(&self, jql: &str, start_at: u32) -> Result<Vec<IssueSummary>> {
        self.search_jql_window(jql, start_at, JQL_WINDOW).await
    }

    /// [`Self::search_jql`] with a caller-chosen window (clamped to
    /// 1..=[`JQL_PAGE`]) — a raw-JQL caller listing a whole release wants up
    /// to 100 hits per call, not the picker's 25.
    pub async fn search_jql_window(
        &self,
        jql: &str,
        start_at: u32,
        window: u32,
    ) -> Result<Vec<IssueSummary>> {
        let window = window.clamp(1, JQL_PAGE);
        // Hard cap on one token walk (Jira calls per request) — a runaway
        // "load more" can't turn into an unbounded crawl.
        const MAX_PAGES: u32 = 10;
        let fields = SUMMARY_FIELDS;
        let new_url = format!("{}/rest/api/3/search/jql", self.t.base);
        let key = jql_walk_key(&self.t.base, &self.t.auth_header, jql);
        let page_size = JQL_PAGE.to_string();

        // Resume from the memoised token nearest to `start_at` — "Load more"
        // used to re-walk every page from 0, so the Nth click made N sequential
        // Jira calls (12–28 s by click 40, backlog B6 / SE-07). A fresh search
        // (start_at 0) always starts a fresh walk.
        let (mut offset, mut token) = jql_walks(|walks| {
            if start_at == 0 {
                walks.remove(&key);
                return (0, None);
            }
            walks
                .get(&key)
                .map(|w| w.resume(start_at))
                .unwrap_or((0, None))
        });

        let window_end = start_at.saturating_add(window);
        let mut out: Vec<IssueSummary> = Vec::new();
        for _ in 0..MAX_PAGES {
            // A page this walk already fetched (the 4 "load more" windows of
            // one 100-issue page cost one Jira call).
            let cached = jql_walks(|walks| walks.get(&key).and_then(|w| w.cached_page(offset)));
            let (issues, next) = match cached {
                Some(hit) => hit,
                None => {
                    let mut req = self
                        .t
                        .http()?
                        .get(&new_url)
                        .header("Authorization", &self.t.auth_header)
                        .header("Accept", "application/json")
                        .query(&[
                            ("jql", jql),
                            ("maxResults", page_size.as_str()),
                            ("fields", fields),
                        ]);
                    if let Some(t) = &token {
                        req = req.query(&[("nextPageToken", t.as_str())]);
                    }
                    let resp = self.t.send_raw(req, "jira search").await?;

                    if !resp.status().is_success() {
                        // New endpoint UNAVAILABLE (404/405 — older Server/DC):
                        // classic fallback (startAt works there). Only sensible on
                        // the first page — a mid-walk failure surfaces. Any other
                        // failure (a JQL 400, 401, 429, 5xx) is the real answer:
                        // falling back masked it behind the classic endpoint's
                        // "410 Gone" on Cloud.
                        if token.is_none() && new_search_unavailable(resp.status()) {
                            return self.search_jql_classic(jql, start_at, window, fields).await;
                        }
                        // Classified + body capped (a short 429 was already
                        // retried once by the transport).
                        return Err(self.t.fail(resp, "jira search").await);
                    }

                    let body: serde_json::Value =
                        crate::atlassian::read_json_capped(resp, "jira search").await?;
                    let issues = self.parse_issue_summaries(&body);
                    let next = body
                        .get("nextPageToken")
                        .and_then(|v| v.as_str())
                        .map(str::to_string);
                    let (i2, n2) = (issues.clone(), next.clone());
                    jql_walks(|walks| walks.entry(key).or_default().record(offset, i2, n2));
                    (issues, next)
                }
            };

            let n = issues.len() as u32;
            for (i, issue) in issues.into_iter().enumerate() {
                let at = offset + i as u32;
                if at >= start_at && at < window_end {
                    out.push(issue);
                }
            }
            offset += n;
            token = next;
            if offset >= window_end || token.is_none() || n == 0 {
                break;
            }
        }
        // The page cap ran out before the walk reached the window: the
        // memoised token for this "load more" depth expired (or was evicted),
        // and re-walking from 0 can't get there within one request. An empty
        // Ok here read as "no more results" and ended the list silently.
        if out.is_empty() && start_at > 0 && offset < start_at && token.is_some() {
            return Err(Error::Invalid(
                "result window expired — refine the search or start it again".into(),
            ));
        }
        Ok(out)
    }

    /// The caller's open assigned issues (the Focus view's "my work"): every
    /// `assignee = currentUser()` issue not in a Done status category, newest
    /// activity first, with parent + project fields so the client can rebuild
    /// the epic → story → subtask hierarchy. One page of 100 — a personal
    /// backlog deeper than that isn't a focus view any more.
    pub async fn my_work(&self) -> Result<Vec<MyWorkIssue>> {
        let jql = "assignee = currentUser() AND statusCategory != Done ORDER BY updated DESC";
        let fields = "summary,status,issuetype,parent,project,priority,updated";
        let new_url = format!("{}/rest/api/3/search/jql", self.t.base);
        let req = self
            .t
            .http()?
            .get(&new_url)
            .header("Authorization", &self.t.auth_header)
            .header("Accept", "application/json")
            .query(&[("jql", jql), ("maxResults", "100"), ("fields", fields)]);
        let resp = self.t.send_raw(req, "jira my-work").await?;

        let body: serde_json::Value = if resp.status().is_success() {
            crate::atlassian::read_json_capped(resp, "jira my-work").await?
        } else if !new_search_unavailable(resp.status()) {
            // A real failure — surface it instead of the classic endpoint's 410.
            return Err(self.t.fail(resp, "jira my-work search").await);
        } else {
            // Classic `/rest/api/3/search` fallback (same rule as search_jql).
            let req = self
                .t
                .http()?
                .get(format!("{}/rest/api/3/search", self.t.base))
                .header("Authorization", &self.t.auth_header)
                .header("Accept", "application/json")
                .query(&[
                    ("jql", jql),
                    ("maxResults", "100"),
                    ("startAt", "0"),
                    ("fields", fields),
                ]);
            let resp = self.t.send(req, "jira my-work search").await?;
            crate::atlassian::read_json_capped(resp, "jira my-work").await?
        };
        Ok(self.parse_my_work(&body))
    }

    /// Shape a search response's `issues` array into [`MyWorkIssue`]s.
    fn parse_my_work(&self, body: &serde_json::Value) -> Vec<MyWorkIssue> {
        fn s(v: &serde_json::Value, path: &[&str]) -> Option<String> {
            let mut cur = v;
            for p in path {
                cur = cur.get(p)?;
            }
            cur.as_str().map(str::to_string)
        }
        let issues = body
            .get("issues")
            .and_then(|v| v.as_array())
            .map(|a| a.as_slice())
            .unwrap_or(&[]);
        let mut results = Vec::with_capacity(issues.len());
        let empty = serde_json::Value::Null;
        for issue in issues {
            let Some(key) = issue.get("key").and_then(|v| v.as_str()) else {
                continue;
            };
            let f = issue.get("fields").unwrap_or(&empty);
            results.push(MyWorkIssue {
                key: key.to_string(),
                summary: s(f, &["summary"]).unwrap_or_default(),
                status: s(f, &["status", "name"]).unwrap_or_default(),
                issue_type: s(f, &["issuetype", "name"]).unwrap_or_default(),
                url: format!("{}/browse/{}", self.t.base, key),
                project_key: s(f, &["project", "key"]).unwrap_or_default(),
                project_name: s(f, &["project", "name"]).unwrap_or_default(),
                parent_key: s(f, &["parent", "key"]),
                parent_summary: s(f, &["parent", "fields", "summary"]),
                parent_type: s(f, &["parent", "fields", "issuetype", "name"]),
                priority: s(f, &["priority", "name"]),
                updated_at: s(f, &["updated"]),
            });
        }
        results
    }

    /// Classic `/rest/api/3/search` offset-paginated fallback.
    async fn search_jql_classic(
        &self,
        jql: &str,
        start_at: u32,
        window: u32,
        fields: &str,
    ) -> Result<Vec<IssueSummary>> {
        let fallback_url = format!("{}/rest/api/3/search", self.t.base);
        let start_at_s = start_at.to_string();
        let window_s = window.to_string();
        let req = self
            .t
            .http()?
            .get(&fallback_url)
            .header("Authorization", &self.t.auth_header)
            .header("Accept", "application/json")
            .query(&[
                ("jql", jql),
                ("maxResults", window_s.as_str()),
                ("startAt", start_at_s.as_str()),
                ("fields", fields),
            ]);
        let resp = self.t.send(req, "jira search").await?;

        let body: serde_json::Value =
            crate::atlassian::read_json_capped(resp, "jira search").await?;
        Ok(self.parse_issue_summaries(&body))
    }

    /// Shape a search response's `issues` array into [`IssueSummary`]s.
    fn parse_issue_summaries(&self, body: &serde_json::Value) -> Vec<IssueSummary> {
        let issues = body
            .get("issues")
            .and_then(|v| v.as_array())
            .map(|a| a.as_slice())
            .unwrap_or(&[]);
        let mut results = Vec::with_capacity(issues.len());
        let empty = serde_json::Value::Null;
        for issue in issues {
            let key = issue
                .get("key")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let fields = issue.get("fields").unwrap_or(&empty);
            let summary = fields
                .get("summary")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let status = fields
                .get("status")
                .and_then(|s| s.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let issue_type = fields
                .get("issuetype")
                .and_then(|s| s.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let url = format!("{}/browse/{}", self.t.base, key);
            let text_at = |path: &[&str]| -> Option<String> {
                let mut cur = fields;
                for p in path {
                    cur = cur.get(p)?;
                }
                cur.as_str().filter(|s| !s.is_empty()).map(str::to_string)
            };
            let fix_versions = fields
                .get("fixVersions")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.get("name").and_then(|n| n.as_str()))
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            results.push(IssueSummary {
                parent_key: text_at(&["parent", "key"]),
                assignee: text_at(&["assignee", "displayName"]),
                fix_versions,
                updated: text_at(&["updated"]),
                key,
                summary,
                status,
                issue_type,
                url,
            });
        }
        results
    }

    /// Fetch a single issue by key (e.g. "PROJ-123").
    pub async fn get_issue(&self, key: &str) -> Result<IssueDetail> {
        let url = format!("{}/rest/api/3/issue/{}", self.t.base, path_seg(key));
        let req = self
            .t
            .http()?
            .get(&url)
            .header("Authorization", &self.t.auth_header)
            .header("Accept", "application/json")
            .query(&[("fields", "summary,status,issuetype,assignee,description")]);
        let resp = self.t.send(req, &format!("jira issue {key}")).await?;

        let body: serde_json::Value =
            crate::atlassian::read_json_capped(resp, "jira issue").await?;

        let empty = serde_json::Value::Null;
        let fields = body.get("fields").unwrap_or(&empty);

        let summary = fields
            .get("summary")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let status = fields
            .get("status")
            .and_then(|s| s.get("name"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let issue_type = fields
            .get("issuetype")
            .and_then(|s| s.get("name"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let assignee = fields
            .get("assignee")
            .and_then(|a| a.get("displayName"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        // Jira ADF description is a JSON object — convert it to Markdown.
        let description = match fields.get("description") {
            Some(desc) if !desc.is_null() => adf_to_markdown(desc),
            _ => String::new(),
        };
        let url = format!("{}/browse/{}", self.t.base, key);

        Ok(IssueDetail {
            key: key.to_string(),
            summary,
            status,
            issue_type,
            url,
            description,
            assignee,
        })
    }

    /// Post a comment on an issue. The Markdown `body_text` is converted to
    /// validated ADF ([`markdown_to_adf`]) before sending.
    ///
    /// Returns a [`CommentRef`] with the new comment's `id` and optional `self` URL.
    pub async fn add_comment(&self, key: &str, body_text: &str) -> Result<CommentRef> {
        let url = format!("{}/rest/api/3/issue/{}/comment", self.t.base, path_seg(key));
        let adf_body = markdown_to_adf(body_text)?;
        let payload = serde_json::json!({ "body": adf_body });

        let req = self
            .t
            .http()?
            .post(&url)
            .header("Authorization", &self.t.auth_header)
            .header("Accept", "application/json")
            .header("Content-Type", "application/json")
            .json(&payload);
        let resp = self.t.send(req, &format!("jira add_comment {key}")).await?;

        let body: serde_json::Value =
            crate::atlassian::read_json_capped(resp, "jira add_comment").await?;

        let id = body
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let comment_url = body
            .get("self")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        Ok(CommentRef {
            id,
            url: comment_url,
        })
    }

    /// List comments on an issue, ordered by creation time (oldest first).
    ///
    /// Each comment's ADF body is converted to Markdown via [`adf_to_markdown`].
    pub async fn list_comments(&self, key: &str) -> Result<Vec<IssueComment>> {
        self.walk_comments(key, None).await
    }

    /// Comments created at or after `since` (the story watcher's cursor
    /// timestamp; RFC3339-ish, compared lexicographically like the cursor),
    /// oldest first. SE-13: walks NEWEST-first (`orderBy=-created`) and stops
    /// at the first page that reaches an older comment, so a quiet issue with
    /// 2,000 comments costs one request per tick instead of 20 — and only the
    /// new bodies are converted. If the server ignores the ordering (a page
    /// comes back ascending) the walk falls back to reading every page.
    pub async fn list_comments_since(&self, key: &str, since: &str) -> Result<Vec<IssueComment>> {
        self.walk_comments(key, Some(since)).await
    }

    async fn walk_comments(&self, key: &str, since: Option<&str>) -> Result<Vec<IssueComment>> {
        let url = format!("{}/rest/api/3/issue/{}/comment", self.t.base, path_seg(key));

        // Paginate to the LAST page: the endpoint returns one default-sized
        // page ordered oldest-first, so on a busy issue the NEWEST comments —
        // exactly what the story watcher needs — fell off the end and were
        // never seen. Capped at 20 pages of 100 (2000 comments).
        const PAGE: u64 = 100;
        const MAX_PAGES: u64 = 20;
        let order = if since.is_some() {
            "-created"
        } else {
            "created"
        };
        let mut all: Vec<serde_json::Value> = Vec::new();
        let mut start_at: u64 = 0;
        let mut complete = false;
        for _ in 0..MAX_PAGES {
            let start_s = start_at.to_string();
            let max_s = PAGE.to_string();
            let req = self
                .t
                .http()?
                .get(&url)
                .header("Authorization", &self.t.auth_header)
                .header("Accept", "application/json")
                .query(&[
                    ("orderBy", order),
                    ("startAt", start_s.as_str()),
                    ("maxResults", max_s.as_str()),
                ]);
            let resp = self
                .t
                .send(req, &format!("jira list_comments {key}"))
                .await?;

            let mut body: serde_json::Value =
                crate::atlassian::read_json_capped(resp, "jira list_comments").await?;
            let total = body.get("total").and_then(|v| v.as_u64()).unwrap_or(0);
            let page: Vec<serde_json::Value> = body
                .get_mut("comments")
                .and_then(|v| v.as_array_mut())
                .map(std::mem::take)
                .unwrap_or_default();
            let got = page.len() as u64;
            start_at += got;
            let reached_cursor = match since {
                Some(ts) => {
                    let (kept, reached) = newest_first_page_since(page, ts);
                    all.extend(kept);
                    reached
                }
                None => {
                    all.extend(page);
                    false
                }
            };
            if reached_cursor || start_at >= total {
                complete = true;
                break;
            }
            if got == 0 {
                break;
            }
        }
        if !complete {
            return Err(Error::Upstream(format!(
                "jira comments for {key} are incomplete after {start_at} rows; backlog exceeds the page limit or the upstream page was empty; cursor has not advanced"
            )));
        }
        if since.is_some() {
            // Newest-first on the wire (or ascending on a server that ignored
            // `-created`); callers get oldest-first either way.
            all.sort_by(|a, b| cmp_created(comment_created(a), comment_created(b)));
        }

        let comments = all.as_slice();

        let mut results = Vec::with_capacity(comments.len());
        for c in comments {
            let id = c
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let author = c
                .get("author")
                .and_then(|a| a.get("displayName"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let created = comment_created(c).to_string();
            // The body is ADF; convert to markdown. Fall back to empty string if absent.
            let body_md = match c.get("body") {
                Some(adf) if !adf.is_null() => adf_to_markdown(adf),
                _ => String::new(),
            };
            results.push(IssueComment {
                id,
                author,
                body_md,
                created,
            });
        }
        Ok(results)
    }

    /// Fetch the full issue detail: description, comments, changelog, attachments, links,
    /// all non-empty fields with display names.
    ///
    /// Uses `GET /rest/api/3/issue/{key}?expand=changelog,names&fields=*all`
    pub async fn get_issue_full(&self, key: &str) -> Result<IssueFull> {
        let url = format!("{}/rest/api/3/issue/{}", self.t.base, path_seg(key));
        let req = self
            .t
            .http()?
            .get(&url)
            .header("Authorization", &self.t.auth_header)
            .header("Accept", "application/json")
            .query(&[("expand", "changelog,names"), ("fields", "*all")]);
        let resp = self.t.send(req, &format!("jira issue full {key}")).await?;

        let body: serde_json::Value =
            crate::atlassian::read_json_capped(resp, "jira get_issue_full").await?;

        let empty = serde_json::Value::Null;
        let names = body.get("names").unwrap_or(&empty);
        Ok(parse_issue_full(&body, names, &self.t.base))
    }

    /// Lightweight fetch of just the attachment IDs belonging to an issue.
    ///
    /// Used by `GET /issue/{account_id}/{key}/attachment/{attachment_id}` to
    /// verify membership without downloading `*all` fields, changelog, or names.
    ///
    /// Uses `GET /rest/api/3/issue/{key}?fields=attachment`.
    pub async fn get_attachment_ids(&self, key: &str) -> Result<Vec<String>> {
        let url = format!("{}/rest/api/3/issue/{}", self.t.base, path_seg(key));
        let req = self
            .t
            .http()?
            .get(&url)
            .header("Authorization", &self.t.auth_header)
            .header("Accept", "application/json")
            .query(&[("fields", "attachment")]);
        let resp = self
            .t
            .send(req, &format!("jira issue attachments {key}"))
            .await?;

        let body: serde_json::Value =
            crate::atlassian::read_json_capped(resp, "jira get_attachment_ids").await?;

        Ok(body
            .get("fields")
            .and_then(|f| f.get("attachment"))
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|a| a.get("id").and_then(|v| v.as_str()).map(str::to_string))
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Resolve an issue key to its numeric Jira id with a lightweight fetch.
    ///
    /// The dev-status API keys on the numeric id, not the issue key. Rather than
    /// re-fetching the heavy `*all` expansion via [`Self::get_issue_full`], we ask
    /// only for the top-level `id` (always returned regardless of `fields`).
    ///
    /// Uses `GET /rest/api/3/issue/{key}?fields=id`.
    pub async fn get_issue_id(&self, key: &str) -> Result<String> {
        let url = format!("{}/rest/api/3/issue/{}", self.t.base, path_seg(key));
        let req = self
            .t
            .http()?
            .get(&url)
            .header("Authorization", &self.t.auth_header)
            .header("Accept", "application/json")
            .query(&[("fields", "id")]);
        let resp = self.t.send(req, &format!("jira issue id {key}")).await?;

        let body: serde_json::Value =
            crate::atlassian::read_json_capped(resp, "jira get_issue_id").await?;

        Ok(body
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string())
    }

    /// Aggregate branches / commits / PRs linked to an issue across every dev tool.
    ///
    /// First queries `GET /rest/dev-status/latest/issue/summary?issueId=...` so
    /// issues with no linked dev items return immediately in **1 HTTP call**,
    /// and linked issues fetch only the active `(applicationType, dataType)`
    /// detail endpoints (**1–3 calls** instead of 12).
    ///
    /// If `/summary` is unsupported (e.g. older Jira Server / fixture mocks),
    /// falls back to probing `/detail` and caches the site's active
    /// `applicationType`s for 15 minutes so subsequent issues only query active
    /// SCM integrations. Per-combo errors are swallowed and this method never
    /// hard-errors on a missing dev tool.
    pub async fn dev_status(&self, issue_id: &str) -> Result<DevStatus> {
        const APP_TYPES: [&str; 4] = ["github", "bitbucket", "gitlab", "stash"];
        const DATA_TYPES: [&str; 3] = ["pullrequest", "branch", "repository"];

        let client = self.t.http()?;
        let site_key = meta_cache_key(&self.t.base, &self.t.auth_header, &["dev-status-apps"]);

        // 1. Ask `/issue/summary` which (applicationType, dataType) pairs have
        //    non-zero counts for this issue.
        let summary_url = format!("{}/rest/dev-status/latest/issue/summary", self.t.base);
        let summary_resp = client
            .get(&summary_url)
            .header("Authorization", &self.t.auth_header)
            .header("Accept", "application/json")
            .query(&[("issueId", issue_id)])
            .send()
            .await
            .ok();
        let summary_body = match summary_resp {
            Some(r) if r.status().is_success() => crate::atlassian::read_json_capped::<
                serde_json::Value,
            >(r, "jira dev-status summary")
            .await
            .ok(),
            _ => None,
        };

        let mut combos: Vec<(String, &'static str)> = Vec::new();
        let mut learned_from_probe = false;
        if let Some(summary) = summary_body
            .as_ref()
            .and_then(|b| b.get("summary"))
            .and_then(|s| s.as_object())
        {
            for &dt in &DATA_TYPES {
                let Some(dt_obj) = summary.get(dt) else {
                    continue;
                };
                let mut added_for_dt = false;
                if let Some(by_inst) = dt_obj.get("byInstanceType").and_then(|v| v.as_object()) {
                    for (app, info) in by_inst {
                        let count = info.get("count").and_then(|v| v.as_u64()).unwrap_or(0);
                        if count > 0 {
                            combos.push((app.clone(), dt));
                            added_for_dt = true;
                        }
                    }
                }
                if !added_for_dt {
                    let overall = dt_obj
                        .get("overall")
                        .and_then(|o| o.get("count"))
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0);
                    if overall > 0 {
                        let apps =
                            ttl_cache_get(&DEV_STATUS_ACTIVE_APPS, site_key, DEV_STATUS_APPS_TTL)
                                .filter(|v| !v.is_empty())
                                .unwrap_or_else(|| {
                                    APP_TYPES.iter().map(|s| (*s).to_string()).collect()
                                });
                        for app in apps {
                            combos.push((app, dt));
                        }
                    }
                }
            }
            if combos.is_empty() {
                return Ok(DevStatus::default());
            }
        } else if let Some(active_apps) =
            ttl_cache_get(&DEV_STATUS_ACTIVE_APPS, site_key, DEV_STATUS_APPS_TTL)
        {
            if active_apps.is_empty() {
                return Ok(DevStatus::default());
            }
            for app in active_apps {
                for &dt in &DATA_TYPES {
                    combos.push((app.clone(), dt));
                }
            }
        } else {
            learned_from_probe = true;
            for &app in &APP_TYPES {
                for &dt in &DATA_TYPES {
                    combos.push((app.to_string(), dt));
                }
            }
        }

        let detail_url = format!("{}/rest/dev-status/latest/issue/detail", self.t.base);
        let futures = combos.iter().map(|(app_type, data_type)| {
            let url = detail_url.clone();
            let auth = self.t.auth_header.clone();
            let http = client.clone();
            let issue_id = issue_id.to_string();
            let app_type = app_type.clone();
            let data_type = *data_type;
            async move {
                let resp = match http
                    .get(&url)
                    .header("Authorization", &auth)
                    .header("Accept", "application/json")
                    .query(&[
                        ("issueId", issue_id.as_str()),
                        ("applicationType", app_type.as_str()),
                        ("dataType", data_type),
                    ])
                    .send()
                    .await
                {
                    Ok(r) => r,
                    Err(_) => return (app_type, false, None),
                };
                if !resp.status().is_success() {
                    return (app_type, false, None);
                }
                let body = crate::atlassian::read_json_capped::<serde_json::Value>(
                    resp,
                    "jira dev-status detail",
                )
                .await
                .ok();
                (app_type, true, body)
            }
        });

        let results = join_all(futures).await;

        let mut active_apps: Vec<String> = Vec::new();
        let mut out = DevStatus::default();
        for (app_type, ok, body) in results {
            if learned_from_probe && ok && !active_apps.contains(&app_type) {
                active_apps.push(app_type);
            }
            if let Some(body) = body {
                merge_dev_detail(&mut out, &body);
            }
        }
        if learned_from_probe {
            ttl_cache_put(
                &DEV_STATUS_ACTIVE_APPS,
                site_key,
                active_apps,
                DEV_STATUS_APPS_TTL,
                DEV_STATUS_APPS_MAX,
            );
        }

        // The same item can surface under multiple combos — dedupe before returning.
        dedupe_dev_status(&mut out);
        Ok(out)
    }

    /// List the available status transitions for an issue, expanding any
    /// transition screen fields so callers can preview required fields before
    /// submitting an update (OT-32.11).
    ///
    /// Uses `GET /rest/api/3/issue/{key}/transitions?expand=transitions.fields`
    pub async fn list_transitions(&self, key: &str) -> Result<Vec<JiraTransition>> {
        let url = format!(
            "{}/rest/api/3/issue/{}/transitions?expand=transitions.fields",
            self.t.base,
            path_seg(key)
        );
        let req = self
            .t
            .http()?
            .get(&url)
            .header("Authorization", &self.t.auth_header)
            .header("Accept", "application/json");
        let resp = self
            .t
            .send(req, &format!("jira list_transitions {key}"))
            .await?;

        let body: serde_json::Value =
            crate::atlassian::read_json_capped(resp, "jira list_transitions").await?;

        Ok(parse_transitions(&body))
    }

    /// Transition an issue to a new status.
    ///
    /// Uses `POST /rest/api/3/issue/{key}/transitions` with `{"transition":{"id":"..."}}`
    pub async fn transition_issue(&self, key: &str, transition_id: &str) -> Result<()> {
        self.transition_issue_with_fields(key, transition_id, None)
            .await
    }

    /// Transition an issue to a new status while supplying optional transition
    /// screen fields (OT-32.11).
    pub async fn transition_issue_with_fields(
        &self,
        key: &str,
        transition_id: &str,
        fields: Option<&serde_json::Map<String, serde_json::Value>>,
    ) -> Result<()> {
        let url = format!(
            "{}/rest/api/3/issue/{}/transitions",
            self.t.base,
            path_seg(key)
        );
        let mut payload = serde_json::json!({ "transition": { "id": transition_id } });
        if let Some(map) = fields.filter(|m| !m.is_empty()) {
            payload["fields"] = serde_json::Value::Object(map.clone());
        }

        let req = self
            .t
            .http()?
            .post(&url)
            .header("Authorization", &self.t.auth_header)
            .header("Accept", "application/json")
            .header("Content-Type", "application/json")
            .json(&payload);
        self.t
            .send(req, &format!("jira transition_issue {key}"))
            .await?;

        Ok(())
    }

    /// List users assignable to an issue.
    ///
    /// Uses `GET /rest/api/3/user/assignable/search?issueKey={key}`
    pub async fn list_assignable(&self, key: &str) -> Result<Vec<JiraUser>> {
        let url = format!("{}/rest/api/3/user/assignable/search", self.t.base);
        let req = self
            .t
            .http()?
            .get(&url)
            .header("Authorization", &self.t.auth_header)
            .header("Accept", "application/json")
            .query(&[("issueKey", key), ("maxResults", "50")]);
        let resp = self
            .t
            .send(req, &format!("jira list_assignable {key}"))
            .await?;

        let body: serde_json::Value =
            crate::atlassian::read_json_capped(resp, "jira list_assignable").await?;

        let users = body.as_array().map(|a| a.as_slice()).unwrap_or(&[]);
        Ok(users.iter().map(parse_user).collect())
    }

    /// Assign an issue to a user, or unassign with an
    /// [`is_unassign`](crate::tracker::is_unassign) value (`"-1"`, `"none"`,
    /// empty).
    ///
    /// Uses `PUT /rest/api/3/issue/{key}/assignee` with `{"accountId":"..."}`;
    /// an unassign sends `{"accountId": null}` — on Jira Cloud `"-1"` would
    /// assign the project's DEFAULT assignee instead.
    pub async fn assign_issue(&self, key: &str, account_id: &str) -> Result<()> {
        let url = format!(
            "{}/rest/api/3/issue/{}/assignee",
            self.t.base,
            path_seg(key)
        );
        let account = if crate::tracker::is_unassign(account_id) {
            serde_json::Value::Null
        } else {
            serde_json::json!(account_id.trim())
        };
        let payload = serde_json::json!({ "accountId": account });

        let req = self
            .t
            .http()?
            .put(&url)
            .header("Authorization", &self.t.auth_header)
            .header("Accept", "application/json")
            .header("Content-Type", "application/json")
            .json(&payload);
        self.t
            .send(req, &format!("jira assign_issue {key}"))
            .await?;

        Ok(())
    }

    /// Hard byte cap for proxied Jira attachments (50 MiB).
    pub const MAX_ATTACHMENT_BYTES: usize = 50 * 1024 * 1024;

    /// Fetch the raw bytes of an attachment, returning `(content_type, bytes)`.
    ///
    /// Uses `GET /rest/api/3/attachment/content/{attachment_id}`.
    /// The Jira Cloud REST v3 endpoint redirects to a signed CDN URL on another
    /// host; our authenticated client stops on cross-origin redirects so the
    /// Basic `Authorization` header is NEVER sent to another host. Any 3xx
    /// redirect is followed manually without `Authorization` after verifying no
    /// HTTPS→HTTP downgrade and passing `otto_netguard` SSRF checks. The body
    /// is streamed with a hard [`Self::MAX_ATTACHMENT_BYTES`] cap.
    pub async fn attachment_bytes(&self, attachment_id: &str) -> Result<(String, Vec<u8>)> {
        self.attachment_bytes_capped(attachment_id, Self::MAX_ATTACHMENT_BYTES)
            .await
    }

    pub(crate) async fn attachment_bytes_capped(
        &self,
        attachment_id: &str,
        cap: usize,
    ) -> Result<(String, Vec<u8>)> {
        const MAX_CDN_HOPS: usize = 5;
        let what = format!("jira attachment {attachment_id}");
        let url = format!(
            "{}/rest/api/3/attachment/content/{}",
            self.t.base,
            path_seg(attachment_id)
        );
        let req = self
            .t
            .http()?
            .get(&url)
            .header("Authorization", &self.t.auth_header);
        let mut resp = self.t.send_raw(req, &what).await?;
        let mut current_url = resp.url().clone();
        let mut saw_https = current_url.scheme() == "https";

        for _ in 0..MAX_CDN_HOPS {
            if !resp.status().is_redirection() {
                break;
            }
            let Some(loc) = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
            else {
                break;
            };
            let next = current_url
                .join(loc)
                .map_err(|e| Error::Upstream(format!("{what} redirect url: {e}")))?;
            if !matches!(next.scheme(), "http" | "https") {
                return Err(Error::Invalid(format!(
                    "{what}: blocked redirect scheme {}",
                    next.scheme()
                )));
            }
            if saw_https && next.scheme() != "https" {
                return Err(Error::Invalid(format!(
                    "{what}: blocked HTTPS to HTTP redirect downgrade"
                )));
            }
            if let Some(host) = next.host_str() {
                let bare = host
                    .strip_prefix('[')
                    .and_then(|h| h.strip_suffix(']'))
                    .unwrap_or(host);
                if otto_netguard::is_metadata_hostname(bare) {
                    return Err(Error::Invalid(format!(
                        "{what}: blocked redirect target (SSRF guard)"
                    )));
                }
            }
            if self.t.allow_loopback {
                otto_netguard::precheck_url_allow_local(next.as_str())
                    .map_err(|e| Error::Invalid(format!("{what} redirect: {e}")))?;
            } else {
                otto_netguard::check_url(next.as_str())
                    .await
                    .map_err(|e| Error::Invalid(format!("{what} redirect: {e}")))?;
            }
            let hop_client =
                crate::atlassian::build_attachment_hop_client(saw_https, self.t.allow_loopback)?;
            // Cross-origin redirect (same-origin redirects were already followed
            // by the initial client): NEVER forward `Authorization`.
            let next_req = hop_client.get(next.clone());
            resp = next_req
                .send()
                .await
                .map_err(|e| Error::Upstream(format!("{what} redirect request: {e}")))?;
            saw_https |= next.scheme() == "https";
            current_url = next;
        }

        let mut resp = self.t.check(resp, &what).await?;
        let mime = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("application/octet-stream")
            .to_string();

        if let Some(cl) = resp.content_length() {
            if cl > cap as u64 {
                return Err(Error::PayloadTooLarge(format!(
                    "{what} exceeds {cap} byte limit"
                )));
            }
        }
        let mut bytes = Vec::with_capacity(
            resp.content_length()
                .map(|n| (n as usize).min(cap).min(64 * 1024))
                .unwrap_or(0),
        );
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| Error::Upstream(format!("{what} read: {e}")))?
        {
            if bytes.len().saturating_add(chunk.len()) > cap {
                return Err(Error::PayloadTooLarge(format!(
                    "{what} exceeds {cap} byte limit"
                )));
            }
            bytes.extend_from_slice(&chunk);
        }

        Ok((mime, bytes))
    }

    /// Update the description of an issue. The `body_md` Markdown is converted to ADF.
    pub async fn update_description(&self, key: &str, body_md: &str) -> Result<()> {
        let url = format!("{}/rest/api/3/issue/{}", self.t.base, path_seg(key));
        self.ensure_description_preservable(key).await?;
        let adf_body = markdown_to_adf(body_md)?;
        let payload = serde_json::json!({
            "fields": {
                "description": adf_body
            }
        });

        let req = self
            .t
            .http()?
            .put(&url)
            .header("Authorization", &self.t.auth_header)
            .header("Accept", "application/json")
            .header("Content-Type", "application/json")
            .json(&payload);
        self.t
            .send(req, &format!("jira update_description {key}"))
            .await?;

        Ok(())
    }

    /// The issue's raw description ADF (`Value::Null` when it has none).
    async fn description_adf(&self, key: &str) -> Result<serde_json::Value> {
        let url = format!("{}/rest/api/3/issue/{}", self.t.base, path_seg(key));
        let req = self
            .t
            .http()?
            .get(&url)
            .header("Authorization", &self.t.auth_header)
            .header("Accept", "application/json")
            .query(&[("fields", "description")]);
        let resp = self.t.send(req, &format!("jira description {key}")).await?;
        let body: serde_json::Value =
            crate::atlassian::read_json_capped(resp, "jira description").await?;
        Ok(body
            .get("fields")
            .and_then(|f| f.get("description"))
            .cloned()
            .unwrap_or(serde_json::Value::Null))
    }

    /// Fetch the set of fields the caller may edit on an issue.
    ///
    /// Uses `GET /rest/api/3/issue/{key}/editmeta` and flattens the
    /// `fields` map into a `Vec<EditableField>` sorted by display name.
    pub async fn editmeta(&self, key: &str) -> Result<Vec<EditableField>> {
        let url = format!(
            "{}/rest/api/3/issue/{}/editmeta",
            self.t.base,
            path_seg(key)
        );
        let req = self
            .t
            .http()?
            .get(&url)
            .header("Authorization", &self.t.auth_header)
            .header("Accept", "application/json");
        let resp = self.t.send(req, &format!("jira editmeta {key}")).await?;

        let body: serde_json::Value =
            crate::atlassian::read_json_capped(resp, "jira editmeta").await?;

        Ok(parse_editmeta(&body))
    }

    /// Update arbitrary issue fields. `fields` is the caller-built object placed
    /// under the top-level `"fields"` key, e.g. `{ "customfield_10016": 5 }`.
    ///
    /// Uses `PUT /rest/api/3/issue/{key}` with `{"fields": fields}`.
    pub async fn update_fields(&self, key: &str, fields: serde_json::Value) -> Result<()> {
        let url = format!("{}/rest/api/3/issue/{}", self.t.base, path_seg(key));
        let payload = serde_json::json!({ "fields": fields });

        let req = self
            .t
            .http()?
            .put(&url)
            .header("Authorization", &self.t.auth_header)
            .header("Accept", "application/json")
            .header("Content-Type", "application/json")
            .json(&payload);
        self.t
            .send(req, &format!("jira update_fields {key}"))
            .await?;

        Ok(())
    }

    /// Create a new issue.
    ///
    /// Uses `POST /rest/api/3/issue` with the body built by
    /// [`build_create_issue_body`].  Returns a [`CreatedIssue`] containing the
    /// new issue key and its browse URL.
    pub async fn create_issue(
        &self,
        project_key: &str,
        issue_type: &str,
        summary: &str,
        description_md: &str,
    ) -> Result<CreatedIssue> {
        let url = format!("{}/rest/api/3/issue", self.t.base);
        let adf = markdown_to_adf(description_md)?;
        let payload = build_create_issue_body(project_key, issue_type, summary, adf);

        let req = self
            .t
            .http()?
            .post(&url)
            .header("Authorization", &self.t.auth_header)
            .header("Accept", "application/json")
            .header("Content-Type", "application/json")
            .json(&payload);
        let resp = self.t.send(req, "jira create_issue").await?;

        let body: serde_json::Value =
            crate::atlassian::read_json_capped(resp, "jira create_issue").await?;

        let key = body
            .get("key")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let issue_url = format!("{}/browse/{}", self.t.base, key);

        Ok(CreatedIssue {
            key,
            url: issue_url,
        })
    }

    /// List the issue types available in a project, filtering out sub-task types.
    ///
    /// Uses `GET /rest/api/3/project/{project_key}` and reads
    /// `issueTypes[].name` from the response.  Sub-task types (where
    /// `subtask == true`) are excluded so callers only see top-level types
    /// such as "Story", "Task", "Bug", and "Epic".
    pub async fn list_issue_types(&self, project_key: &str) -> Result<Vec<String>> {
        self.list_issue_types_opts(project_key, false).await
    }

    /// Cached [`Self::list_issue_types`] with single-flight coalescing and an
    /// optional `refresh` bypass (`?refresh=1`).
    pub async fn list_issue_types_opts(
        &self,
        project_key: &str,
        refresh: bool,
    ) -> Result<Vec<String>> {
        self.t.http()?;
        let cache_key = meta_cache_key(
            &self.t.base,
            &self.t.auth_header,
            &["issue-types", project_key],
        );
        if !refresh {
            if let Some(hit) = ttl_cache_get(&ISSUE_TYPES_CACHE, cache_key, ISSUE_TYPES_CACHE_TTL) {
                return Ok(hit);
            }
        }
        let _flight = ISSUE_TYPES_LOCKS.lock(&cache_key).await;
        if !refresh {
            if let Some(hit) = ttl_cache_get(&ISSUE_TYPES_CACHE, cache_key, ISSUE_TYPES_CACHE_TTL) {
                return Ok(hit);
            }
        }
        let url = format!(
            "{}/rest/api/3/project/{}",
            self.t.base,
            path_seg(project_key)
        );
        let req = self
            .t
            .http()?
            .get(&url)
            .header("Authorization", &self.t.auth_header)
            .header("Accept", "application/json");
        let resp = self
            .t
            .send(req, &format!("jira list_issue_types {project_key}"))
            .await?;

        let body: serde_json::Value =
            crate::atlassian::read_json_capped(resp, "jira list_issue_types").await?;

        let types: Vec<String> = body
            .get("issueTypes")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter(|t| {
                        // Filter out subtask types
                        !t.get("subtask").and_then(|v| v.as_bool()).unwrap_or(false)
                    })
                    .filter_map(|t| {
                        t.get("name")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                    })
                    .collect()
            })
            .unwrap_or_default();

        ttl_cache_put(
            &ISSUE_TYPES_CACHE,
            cache_key,
            types.clone(),
            ISSUE_TYPES_CACHE_TTL,
            ISSUE_TYPES_CACHE_MAX,
        );
        Ok(types)
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Pure parsing helpers (testable without network)
// ─────────────────────────────────────────────────────────────────────────────

/// Parse a Jira user node `{accountId, displayName, avatarUrls}` into [`JiraUser`].
fn parse_user(v: &serde_json::Value) -> JiraUser {
    let account_id = v
        .get("accountId")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let display_name = v
        .get("displayName")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    // Prefer 48×48 avatar; fall back to any size.
    let avatar_url = v
        .get("avatarUrls")
        .and_then(|a| {
            a.get("48x48")
                .or_else(|| a.get("32x32"))
                .or_else(|| a.get("24x24"))
                .or_else(|| a.get("16x16"))
        })
        .and_then(|v| v.as_str())
        .map(str::to_string);
    JiraUser {
        account_id,
        display_name,
        avatar_url,
    }
}

/// Stringify a Jira field value to a human-readable string.
///
/// Priority: `displayName` → `name` → `value` → `key` → compact JSON.
pub(crate) fn stringify_value(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::Null => String::new(),
        serde_json::Value::Bool(b) => b.to_string(),
        serde_json::Value::Number(n) => {
            // For whole-number floats (e.g. story points = 8.0), strip the ".0"
            // so the value renders as "8" rather than "8.0".
            if let Some(f) = n.as_f64() {
                if f.fract() == 0.0 && f.abs() < 1e15 {
                    return format!("{}", f as i64);
                }
            }
            n.to_string()
        }
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Array(arr) => {
            let parts: Vec<String> = arr
                .iter()
                .filter(|e| !e.is_null())
                .map(stringify_value)
                .filter(|s| !s.is_empty())
                .collect();
            parts.join(", ")
        }
        serde_json::Value::Object(_) => {
            // Try common display keys in priority order.
            for key in &["displayName", "name", "value", "key"] {
                if let Some(s) = v.get(key).and_then(|vv| vv.as_str()) {
                    if !s.is_empty() {
                        return s.to_string();
                    }
                }
            }
            // Compact JSON fallback.
            v.to_string()
        }
    }
}

/// Parse a `transitions` response body into a list of [`JiraTransition`],
/// including any expanded `fields` metadata (`?expand=transitions.fields`).
pub(crate) fn parse_transitions(body: &serde_json::Value) -> Vec<JiraTransition> {
    let arr = body
        .get("transitions")
        .and_then(|v| v.as_array())
        .map(|a| a.as_slice())
        .unwrap_or(&[]);

    arr.iter()
        .filter_map(|t| {
            let id = t.get("id")?.as_str()?.to_string();
            let name = t
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let to_status = t
                .get("to")
                .and_then(|s| s.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let mut required_fields = parse_transition_fields(t.get("fields"));
            required_fields.sort_by(|a, b| b.required.cmp(&a.required).then(a.name.cmp(&b.name)));
            Some(JiraTransition {
                id,
                name,
                to_status,
                required_fields,
            })
        })
        .collect()
}

fn parse_transition_fields(fields_val: Option<&serde_json::Value>) -> Vec<TransitionField> {
    let Some(map) = fields_val.and_then(|v| v.as_object()) else {
        return Vec::new();
    };
    map.iter()
        .map(|(key, meta)| {
            let name = meta
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or(key)
                .to_string();
            let required = meta
                .get("required")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let schema_type = meta
                .get("schema")
                .and_then(|s| s.get("type"))
                .and_then(|v| v.as_str())
                .unwrap_or("string")
                .to_string();
            let items = meta
                .get("schema")
                .and_then(|s| s.get("items"))
                .and_then(|v| v.as_str())
                .map(ToString::to_string);
            let has_default_value = meta
                .get("hasDefaultValue")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let allowed_values = meta
                .get("allowedValues")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|opt| {
                            let id = opt
                                .get("id")
                                .and_then(|v| v.as_str())
                                .or_else(|| opt.get("name").and_then(|v| v.as_str()))
                                .or_else(|| opt.get("value").and_then(|v| v.as_str()))?
                                .to_string();
                            let label = opt
                                .get("name")
                                .and_then(|v| v.as_str())
                                .or_else(|| opt.get("value").and_then(|v| v.as_str()))
                                .unwrap_or(&id)
                                .to_string();
                            Some(FieldOption { id, label })
                        })
                        .collect()
                })
                .unwrap_or_default();
            TransitionField {
                key: key.clone(),
                name,
                required,
                schema_type,
                items,
                allowed_values,
                has_default_value,
            }
        })
        .collect()
}

/// Parse an `editmeta` response body into a list of [`EditableField`].
///
/// Iterates the `fields` map `{fieldId → meta}` and flattens each entry. Fields
/// the UI already handles through dedicated controls (status/assignee via the
/// transition/assignee cards, summary/description via their own editors, plus the
/// container fields comment/attachment/issuelinks) are skipped to avoid double
/// editors. Mirrors the `skip_keys` set in [`parse_issue_full`].
pub(crate) fn parse_editmeta(body: &serde_json::Value) -> Vec<EditableField> {
    // Fields with their own dedicated UI affordances — keep them out of the
    // generic editor so we never render two controls for the same field.
    let skip_keys: std::collections::HashSet<&str> = [
        "summary",
        "description",
        "status",
        "issuetype",
        "assignee", // assignee has its own card + assignable search flow
        "reporter", // reporter has its own read-only row; generic editor is wrong for it
        "issuelinks",
        "comment",
        "attachment",
    ]
    .into_iter()
    .collect();

    let fields_obj = match body.get("fields").and_then(|v| v.as_object()) {
        Some(o) => o,
        None => return Vec::new(),
    };

    let mut out: Vec<EditableField> = Vec::new();
    for (fkey, meta) in fields_obj {
        if skip_keys.contains(fkey.as_str()) {
            continue;
        }
        let name = meta
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or(fkey.as_str())
            .to_string();
        let schema = meta.get("schema");
        let schema_type = schema
            .and_then(|s| s.get("type"))
            .and_then(|v| v.as_str())
            .unwrap_or("string")
            .to_string();
        let items = schema
            .and_then(|s| s.get("items"))
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let required = meta
            .get("required")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        // Allowed values: option / version / component / priority / user-typed
        // fields constrain the choices. Labels and free-text arrays have none.
        let allowed_values: Vec<FieldOption> = meta
            .get("allowedValues")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .map(|opt| {
                        // id: prefer the stable identifier Jira expects back in the PUT.
                        let id = opt
                            .get("id")
                            .and_then(|v| v.as_str())
                            .or_else(|| opt.get("accountId").and_then(|v| v.as_str()))
                            .or_else(|| opt.get("key").and_then(|v| v.as_str()))
                            .or_else(|| opt.get("value").and_then(|v| v.as_str()))
                            .or_else(|| opt.get("name").and_then(|v| v.as_str()))
                            .unwrap_or("")
                            .to_string();
                        let label = stringify_value(opt);
                        FieldOption { id, label }
                    })
                    .collect()
            })
            .unwrap_or_default();

        out.push(EditableField {
            key: fkey.clone(),
            name,
            schema_type,
            items,
            allowed_values,
            required,
        });
    }
    // Sort for deterministic output (mirror extra_fields in parse_issue_full).
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// Parse the full issue JSON (from `?expand=changelog,names,renderedFields&fields=*all`)
/// into an [`IssueFull`].
///
/// `names` is the sibling `names` map `{fieldKey → displayLabel}` returned alongside
/// the issue when `expand=names` is used.
pub fn parse_issue_full(
    body: &serde_json::Value,
    names: &serde_json::Value,
    base_url: &str,
) -> IssueFull {
    let key = body
        .get("key")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    // Top-level numeric id (distinct from the human-readable key) — the dev-status
    // API keys on this rather than on the issue key.
    let id = body
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let url = format!("{}/browse/{}", base_url, key);

    let empty = serde_json::Value::Null;
    let fields = body.get("fields").unwrap_or(&empty);

    let summary = fields
        .get("summary")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let status = fields
        .get("status")
        .and_then(|s| s.get("name"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let issue_type = fields
        .get("issuetype")
        .and_then(|s| s.get("name"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let description_md = match fields.get("description") {
        Some(desc) if !desc.is_null() => adf_to_markdown(desc),
        _ => String::new(),
    };

    let assignee = fields
        .get("assignee")
        .filter(|v| !v.is_null())
        .map(parse_user);

    let reporter = fields
        .get("reporter")
        .filter(|v| !v.is_null())
        .map(parse_user);

    let priority = fields
        .get("priority")
        .and_then(|p| p.get("name"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let labels: Vec<String> = fields
        .get("labels")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    // ── Attachments ──────────────────────────────────────────────────────────
    let attachments: Vec<JiraAttachment> = fields
        .get("attachment")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|a| {
                    let id = a.get("id")?.as_str()?.to_string();
                    let filename = a
                        .get("filename")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let mime = a
                        .get("mimeType")
                        .and_then(|v| v.as_str())
                        .unwrap_or("application/octet-stream")
                        .to_string();
                    let size = a.get("size").and_then(|v| v.as_i64()).unwrap_or(0);
                    let created = a
                        .get("created")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let author = a
                        .get("author")
                        .and_then(|au| au.get("displayName"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    Some(JiraAttachment {
                        id,
                        filename,
                        mime,
                        size,
                        created,
                        author,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    // ── Links (issuelinks + parent + subtasks + epic) ────────────────────────
    let mut links: Vec<JiraLink> = Vec::new();

    // issuelinks
    if let Some(arr) = fields.get("issuelinks").and_then(|v| v.as_array()) {
        for link in arr {
            let link_type = link.get("type");
            let inward_name = link_type
                .and_then(|t| t.get("inward"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let outward_name = link_type
                .and_then(|t| t.get("outward"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();

            // A link has either inwardIssue or outwardIssue (not both)
            if let Some(issue) = link.get("inwardIssue") {
                if let Some(lk) = extract_linked_issue(issue, &inward_name) {
                    links.push(lk);
                }
            }
            if let Some(issue) = link.get("outwardIssue") {
                if let Some(lk) = extract_linked_issue(issue, &outward_name) {
                    links.push(lk);
                }
            }
        }
    }

    // parent
    if let Some(parent) = fields.get("parent").filter(|v| !v.is_null()) {
        if let Some(lk) = extract_linked_issue(parent, "Parent") {
            links.push(lk);
        }
    }

    // epic link (classic `customfield_10014` string key)
    if let Some(epic_key) = fields
        .get("customfield_10014")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    {
        links.push(JiraLink {
            rel: "Epic".to_string(),
            key: epic_key.to_string(),
            summary: String::new(),
            status: String::new(),
            issue_type: "Epic".to_string(),
        });
    }

    // subtasks
    if let Some(arr) = fields.get("subtasks").and_then(|v| v.as_array()) {
        for sub in arr {
            if let Some(lk) = extract_linked_issue(sub, "Subtask") {
                links.push(lk);
            }
        }
    }

    // ── Comments ─────────────────────────────────────────────────────────────
    let comments: Vec<IssueComment> = fields
        .get("comment")
        .and_then(|c| c.get("comments"))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .map(|c| {
                    let id = c
                        .get("id")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let author = c
                        .get("author")
                        .and_then(|a| a.get("displayName"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let created = c
                        .get("created")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let body_md = match c.get("body") {
                        Some(adf) if !adf.is_null() => adf_to_markdown(adf),
                        _ => String::new(),
                    };
                    IssueComment {
                        id,
                        author,
                        body_md,
                        created,
                    }
                })
                .collect()
        })
        .unwrap_or_default();

    // ── Changelog ────────────────────────────────────────────────────────────
    let history: Vec<JiraChangelogEntry> = body
        .get("changelog")
        .and_then(|cl| cl.get("histories"))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .map(|entry| {
                    let author = entry
                        .get("author")
                        .and_then(|a| a.get("displayName"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let created = entry
                        .get("created")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let items: Vec<JiraChangeItem> = entry
                        .get("items")
                        .and_then(|v| v.as_array())
                        .map(|items| {
                            items
                                .iter()
                                .map(|item| {
                                    let field = item
                                        .get("field")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("")
                                        .to_string();
                                    let from = item
                                        .get("fromString")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("")
                                        .to_string();
                                    let to = item
                                        .get("toString")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("")
                                        .to_string();
                                    JiraChangeItem { field, from, to }
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    JiraChangelogEntry {
                        author,
                        created,
                        items,
                    }
                })
                .collect()
        })
        .unwrap_or_default();

    // ── Estimate (story points first, then time tracking) ────────────────────
    let estimate = parse_issue_estimate(fields, names);

    // ── Generic fields (all non-empty, with display name from `names`) ───────
    let skip_keys: std::collections::HashSet<&str> = [
        "summary",
        "description",
        "status",
        "issuetype",
        "assignee",
        "reporter",
        "priority",
        "labels",
        "attachment",
        "issuelinks",
        "parent",
        "subtasks",
        "comment",
        "customfield_10014", // epic link (handled above)
        "worklog",
        "watches",
        "votes",
        "timetracking",
        "aggregateprogress",
        "progress",
        "creator",
    ]
    .into_iter()
    .collect();

    let mut extra_fields: Vec<JiraField> = Vec::new();
    if let Some(fields_obj) = fields.as_object() {
        for (fkey, fval) in fields_obj {
            if skip_keys.contains(fkey.as_str()) || fval.is_null() {
                continue;
            }
            let stringified = stringify_value(fval);
            if stringified.is_empty() {
                continue;
            }
            // Look up the display name from the `names` map (expand=names).
            let display_name = names
                .get(fkey)
                .and_then(|v| v.as_str())
                .unwrap_or(fkey.as_str())
                .to_string();
            extra_fields.push(JiraField {
                key: fkey.clone(),
                name: display_name,
                value: stringified,
            });
        }
    }
    // Sort for deterministic output.
    extra_fields.sort_by(|a, b| a.name.cmp(&b.name));

    IssueFull {
        key,
        id,
        summary,
        status,
        issue_type,
        url,
        description_md,
        assignee,
        reporter,
        priority,
        labels,
        fields: extra_fields,
        comments,
        history,
        attachments,
        links,
        estimate,
    }
}

/// Extract the best available estimate (story points first, then time tracking).
fn parse_issue_estimate(fields: &serde_json::Value, names: &serde_json::Value) -> Option<String> {
    // 1. Story points: scan numeric fields first (skips 95%+ non-numeric Jira
    //    fields without touching `names` or allocating) and match "story point"
    //    case-insensitively with zero String allocations.
    if let Some(fields_obj) = fields.as_object() {
        const NEEDLE: &[u8] = b"story point";
        for (fkey, fval) in fields_obj {
            let Some(n) = fval.as_f64() else {
                continue;
            };
            let Some(display_name) = names.get(fkey).and_then(|v| v.as_str()) else {
                continue;
            };
            let hb = display_name.as_bytes();
            let has_story_point = hb.len() >= NEEDLE.len()
                && (0..=hb.len() - NEEDLE.len()).any(|i| {
                    (hb[i] | 0x20) == b's'
                        && hb[i + 1..i + NEEDLE.len()].eq_ignore_ascii_case(&NEEDLE[1..])
                });
            if has_story_point {
                // Drop trailing ".0" for whole numbers.
                let formatted = if n.fract() == 0.0 {
                    format!("{} pts", n as i64)
                } else {
                    format!("{} pts", n)
                };
                return Some(formatted);
            }
        }
    }

    // 2. timetracking.originalEstimate (human-readable string, e.g. "2d 4h")
    if let Some(tt_orig) = fields
        .get("timetracking")
        .and_then(|tt| tt.get("originalEstimate"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
    {
        return Some(tt_orig);
    }

    // 3. timeoriginalestimate (seconds integer)
    let secs_opt = fields
        .get("timeoriginalestimate")
        .and_then(|v| v.as_i64())
        .filter(|&s| s > 0)
        .or_else(|| {
            fields
                .get("aggregatetimeoriginalestimate")
                .and_then(|v| v.as_i64())
                .filter(|&s| s > 0)
        });

    secs_opt.map(|secs| {
        // 8h work day = 28800 seconds
        let days = secs / 28800;
        let rem = secs % 28800;
        let hours = rem / 3600;
        let mins = (rem % 3600) / 60;
        let mut parts = Vec::new();
        if days > 0 {
            parts.push(format!("{}d", days));
        }
        if hours > 0 {
            parts.push(format!("{}h", hours));
        }
        if mins > 0 {
            parts.push(format!("{}m", mins));
        }
        if parts.is_empty() {
            format!("{}s", secs)
        } else {
            parts.join(" ")
        }
    })
}

/// Extract a [`JiraLink`] from a linked-issue sub-object.
fn extract_linked_issue(issue: &serde_json::Value, rel: &str) -> Option<JiraLink> {
    let key = issue.get("key")?.as_str()?.to_string();
    let empty = serde_json::Value::Null;
    let f = issue.get("fields").unwrap_or(&empty);
    let summary = f
        .get("summary")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let status = f
        .get("status")
        .and_then(|s| s.get("name"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let issue_type = f
        .get("issuetype")
        .and_then(|s| s.get("name"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    Some(JiraLink {
        rel: rel.to_string(),
        key,
        summary,
        status,
        issue_type,
    })
}

/// Build a JQL query from a search string and optional project key.
///
/// Empty `q` (no typed search) → recency default: issues assigned to the current
/// user ordered by last-updated, so the picker is useful before any text is typed.
///
/// When `project` is `Some(key)`:
///   - all-digits `q` → `project = "KEY" AND (key = "KEY-q" OR summary ~ "q*" OR text ~ "q")`
///   - full issue-key `q` → `project = "KEY" AND key = "q"`
///   - text `q` → `project = "KEY" AND (summary ~ "q*" OR text ~ "q")`
///
/// When `project` is `None`, falls back to the original unrestricted behaviour.
pub(crate) fn build_jql(q: &str, project: Option<&str>) -> String {
    // Empty query: return recently-updated issues for the current user so the
    // picker has content before any typing.
    if q.trim().is_empty() {
        let base = "assignee = currentUser() ORDER BY updated DESC";
        return match project {
            Some(proj) => {
                let ep = escape_jql(proj);
                format!("project = \"{ep}\" AND {base}")
            }
            None => base.to_string(),
        };
    }

    let eq = escape_jql(q);
    match project {
        Some(proj) => {
            let ep = escape_jql(proj);
            let inner = if q.chars().all(|c| c.is_ascii_digit()) && !q.is_empty() {
                // Numeric-only: likely a ticket number.
                format!("(key = \"{ep}-{eq}\" OR summary ~ \"{eq}*\" OR text ~ \"{eq}\")")
            } else if is_issue_key(q) {
                // Full key typed explicitly.
                format!("key = \"{eq}\"")
            } else {
                // Name / text search within the project.
                format!("(summary ~ \"{eq}*\" OR text ~ \"{eq}\")")
            };
            format!("project = \"{ep}\" AND {inner} ORDER BY updated DESC")
        }
        None => {
            // Original behaviour: key match or full-text search.
            if is_issue_key(q) {
                format!("key = \"{eq}\" ORDER BY updated DESC")
            } else {
                format!("text ~ \"{eq}\" OR summary ~ \"{eq}*\" ORDER BY updated DESC")
            }
        }
    }
}

pub(crate) fn is_issue_key(s: &str) -> bool {
    // ^[A-Z][A-Z0-9]+-\d+$
    let mut chars = s.chars();
    // Must start with uppercase letter
    match chars.next() {
        Some(c) if c.is_ascii_uppercase() => {}
        _ => return false,
    }
    let mut found_dash = false;
    let mut after_dash_digits = 0usize;
    for c in chars {
        if !found_dash {
            if c == '-' {
                found_dash = true;
            } else if !c.is_ascii_alphanumeric() || !c.is_ascii_uppercase() && !c.is_ascii_digit() {
                return false;
            }
        } else {
            if c.is_ascii_digit() {
                after_dash_digits += 1;
            } else {
                return false;
            }
        }
    }
    found_dash && after_dash_digits > 0
}

/// Escape double quotes in a JQL string value.
/// Percent-encode one URL path segment (an issue key, project key or
/// attachment id). Keys come from users, agents and imported URLs; unencoded,
/// a crafted value such as `X/../../myself` walked the request to a different
/// Jira endpoint. Real keys (`PROJ-123`, `10042`) contain only unreserved
/// characters and pass through unchanged.
pub(crate) fn path_seg(s: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    // `.` / `..` survive the escaping above but are still path steps.
    if out == "." || out == ".." {
        return out.replace('.', "%2E");
    }
    out
}

/// Whether a `/rest/api/3/search/jql` failure means "this deployment has no
/// such endpoint" (→ try the classic `/rest/api/3/search`) rather than a real
/// error about the request.
fn new_search_unavailable(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 404 | 405)
}

/// Escape user text for a double-quoted JQL string literal. Backslashes FIRST
/// (then quotes): escaping only `"` let `x\" OR …` close the literal early
/// (JQL injection within the user's read scope), turned `C:\Users` into an
/// invalid escape and left a trailing `\` unterminated. Line breaks become
/// spaces — a search box never means a newline.
fn escape_jql(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace(['\n', '\r', '\t'], " ")
}

/// Read a string field, falling back through alternate keys, ending in `""`.
fn dev_str(v: &serde_json::Value, key: &str) -> String {
    v.get(key)
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string()
}

/// Merge one dev-status `detail` response into the running aggregate.
///
/// Shape (`GET /rest/dev-status/latest/issue/detail`):
/// ```text
/// { "detail": [ { "repositories": [ { "name", "commits": [...], "branches": [...],
///                                     "pullRequests": [...] } ],
///                 "pullRequests": [...] } ] }
/// ```
/// PRs appear both at `detail[].pullRequests` and (for some tools) nested under
/// `repositories[].pullRequests`; both paths are scanned. Extraction is lenient —
/// missing fields default to `""` rather than dropping the whole item.
pub(crate) fn merge_dev_detail(out: &mut DevStatus, body: &serde_json::Value) {
    let details = match body.get("detail").and_then(|d| d.as_array()) {
        Some(d) => d,
        None => return,
    };
    for d in details {
        // Repositories: commits + branches (+ possibly nested pull requests).
        if let Some(repos) = d.get("repositories").and_then(|r| r.as_array()) {
            for repo in repos {
                let repo_name = dev_str(repo, "name");
                if let Some(commits) = repo.get("commits").and_then(|c| c.as_array()) {
                    for c in commits {
                        // `id` falls back to the shorter `displayId`.
                        let id = {
                            let full = dev_str(c, "id");
                            if full.is_empty() {
                                dev_str(c, "displayId")
                            } else {
                                full
                            }
                        };
                        // Author is an object (`{name}`) in the standard shape; tolerate a
                        // bare string too.
                        let author = c
                            .get("author")
                            .and_then(|a| a.get("name").and_then(|n| n.as_str()))
                            .or_else(|| c.get("author").and_then(|a| a.as_str()))
                            .unwrap_or("")
                            .to_string();
                        let timestamp = {
                            let t = dev_str(c, "authorTimestamp");
                            if !t.is_empty() {
                                t
                            } else {
                                let t = dev_str(c, "timestamp");
                                if !t.is_empty() {
                                    t
                                } else {
                                    dev_str(c, "date")
                                }
                            }
                        };
                        out.commits.push(DevCommit {
                            id,
                            message: dev_str(c, "message"),
                            url: dev_str(c, "url"),
                            author,
                            timestamp,
                            repo: repo_name.clone(),
                        });
                    }
                }
                if let Some(branches) = repo.get("branches").and_then(|b| b.as_array()) {
                    for b in branches {
                        let last_commit = b.get("lastCommit").and_then(|lc| {
                            lc.get("displayId")
                                .and_then(|x| x.as_str())
                                .or_else(|| lc.get("id").and_then(|x| x.as_str()))
                                .map(|s| s.to_string())
                        });
                        out.branches.push(DevBranch {
                            name: dev_str(b, "name"),
                            url: dev_str(b, "url"),
                            repo: repo_name.clone(),
                            last_commit,
                        });
                    }
                }
                if let Some(prs) = repo.get("pullRequests").and_then(|p| p.as_array()) {
                    for pr in prs {
                        out.pull_requests.push(extract_dev_pr(pr, &repo_name));
                    }
                }
            }
        }
        // Pull requests at the detail level (the common GitHub/Bitbucket shape).
        if let Some(prs) = d.get("pullRequests").and_then(|p| p.as_array()) {
            for pr in prs {
                out.pull_requests.push(extract_dev_pr(pr, ""));
            }
        }
        // Branches at the detail level (dataType=branch responses from some tools
        // return branches here with a nested `repository` object rather than under
        // repositories[].branches).
        if let Some(branches) = d.get("branches").and_then(|b| b.as_array()) {
            for b in branches {
                let repo_name = b
                    .get("repository")
                    .and_then(|r| r.get("name"))
                    .and_then(|n| n.as_str())
                    .unwrap_or("")
                    .to_string();
                let last_commit = b.get("lastCommit").and_then(|lc| {
                    lc.get("displayId")
                        .and_then(|x| x.as_str())
                        .or_else(|| lc.get("id").and_then(|x| x.as_str()))
                        .map(|s| s.to_string())
                });
                out.branches.push(DevBranch {
                    name: dev_str(b, "name"),
                    url: dev_str(b, "url"),
                    repo: repo_name,
                    last_commit,
                });
            }
        }
        // Commits at the detail level (some tools return them outside repositories).
        if let Some(commits) = d.get("commits").and_then(|c| c.as_array()) {
            for c in commits {
                let repo_name = c
                    .get("repository")
                    .and_then(|r| r.get("name"))
                    .and_then(|n| n.as_str())
                    .unwrap_or("")
                    .to_string();
                let id = {
                    let full = dev_str(c, "id");
                    if full.is_empty() {
                        dev_str(c, "displayId")
                    } else {
                        full
                    }
                };
                let author = c
                    .get("author")
                    .and_then(|a| a.get("name").and_then(|n| n.as_str()))
                    .or_else(|| c.get("author").and_then(|a| a.as_str()))
                    .unwrap_or("")
                    .to_string();
                let timestamp = {
                    let t = dev_str(c, "authorTimestamp");
                    if !t.is_empty() {
                        t
                    } else {
                        let t = dev_str(c, "timestamp");
                        if !t.is_empty() {
                            t
                        } else {
                            dev_str(c, "date")
                        }
                    }
                };
                out.commits.push(DevCommit {
                    id,
                    message: dev_str(c, "message"),
                    url: dev_str(c, "url"),
                    author,
                    timestamp,
                    repo: repo_name,
                });
            }
        }
    }
}

/// Extract a [`DevPr`] from a dev-status pull-request object.
///
/// The repository name is read from `source.repository.name` (the standard
/// dev-status shape), falling back to `destination.repository.name`, then to the
/// `default_repo` hint (used when PRs are nested under a repository), then `""`.
fn extract_dev_pr(pr: &serde_json::Value, default_repo: &str) -> DevPr {
    let repo = pr
        .get("source")
        .and_then(|s| s.get("repository"))
        .and_then(|r| r.get("name"))
        .and_then(|n| n.as_str())
        .or_else(|| {
            pr.get("destination")
                .and_then(|s| s.get("repository"))
                .and_then(|r| r.get("name"))
                .and_then(|n| n.as_str())
        })
        .map(|s| s.to_string())
        .unwrap_or_else(|| default_repo.to_string());
    let last_update = {
        let t = dev_str(pr, "lastUpdate");
        if !t.is_empty() {
            t
        } else {
            let t = dev_str(pr, "updated");
            if !t.is_empty() {
                t
            } else {
                dev_str(pr, "date")
            }
        }
    };
    DevPr {
        id: dev_str(pr, "id"),
        name: dev_str(pr, "name"),
        url: dev_str(pr, "url"),
        status: dev_str(pr, "status"),
        repo,
        last_update,
    }
}

/// Dedupe each Dev* vec after aggregation — the same item can appear under
/// multiple `applicationType`/`dataType` combos. First-seen order is preserved
/// (the combo loop order is fixed, so the result is deterministic).
pub(crate) fn dedupe_dev_status(status: &mut DevStatus) {
    use std::collections::HashSet;
    let mut seen: HashSet<(String, String)> = HashSet::new();
    status
        .branches
        .retain(|b| seen.insert((b.repo.clone(), b.name.clone())));
    seen.clear();
    status
        .commits
        .retain(|c| seen.insert((c.repo.clone(), c.id.clone())));
    seen.clear();
    status
        .pull_requests
        .retain(|p| seen.insert((p.repo.clone(), p.id.clone())));
}

/// A comment's `created` timestamp ("" when absent).
fn comment_created(c: &serde_json::Value) -> &str {
    c.get("created").and_then(|v| v.as_str()).unwrap_or("")
}

/// Order two tracker timestamps by the instant they name. Jira renders
/// `created` in the caller's profile zone (`2026-10-25T02:50:00.000+0300`),
/// so its offset changes at a DST switch (and when the profile zone does):
/// compared as strings, `02:20+0200` sorted BEFORE `02:50+0300` although it
/// is 30 minutes later, and the story watcher dropped every comment of that
/// hour for good. Strings that don't parse (RFC 3339 or Jira's `%z` form)
/// fall back to plain string order.
pub fn cmp_created(a: &str, b: &str) -> std::cmp::Ordering {
    fn instant(s: &str) -> Option<chrono::DateTime<chrono::FixedOffset>> {
        chrono::DateTime::parse_from_rfc3339(s)
            .or_else(|_| chrono::DateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f%z"))
            .ok()
    }
    match (instant(a), instant(b)) {
        (Some(x), Some(y)) => x.cmp(&y),
        _ => a.cmp(b),
    }
}

/// SE-13: filter one page of a `-created` walk to comments at or after `since`
/// and report whether the cursor was reached (an older comment is on the
/// page, so every later page is older still). A page that is NOT descending
/// means the server ignored `-created`; it never ends the walk early, so a
/// new comment on a later page is never missed.
fn newest_first_page_since(
    page: Vec<serde_json::Value>,
    since: &str,
) -> (Vec<serde_json::Value>, bool) {
    let descending = page
        .windows(2)
        .all(|w| cmp_created(comment_created(&w[0]), comment_created(&w[1])).is_ge());
    let mut reached = false;
    let mut kept = Vec::with_capacity(page.len());
    for c in page {
        if cmp_created(comment_created(&c), since).is_ge() {
            kept.push(c);
        } else {
            reached = true;
        }
    }
    (kept, reached && descending)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn issues(from: u32, n: u32) -> Vec<IssueSummary> {
        (from..from + n)
            .map(|i| IssueSummary {
                key: format!("K-{i}"),
                ..Default::default()
            })
            .collect()
    }

    /// architecture-3-02: Jira refuses a cleartext site exactly like
    /// Confluence — the Basic `email:token` header must never leave over
    /// plain http (loopback dev servers stay allowed).
    #[tokio::test]
    async fn refuses_a_cleartext_site_before_sending_the_credential() {
        let c = JiraClient::new("http://example.com", "me@x", "token");
        let err = c.list_projects().await.expect_err("http:// is refused");
        assert!(matches!(err, Error::Invalid(_)), "{err:?}");
        assert!(err.to_string().contains("jira base url"), "{err}");
        let err = c.list_transitions("K-1").await.expect_err("every call");
        assert!(matches!(err, Error::Invalid(_)), "{err:?}");
    }

    #[test]
    fn issue_summaries_carry_parent_assignee_and_fix_versions() {
        let c = JiraClient::new("https://acme.atlassian.net", "me@x", "t");
        let body = serde_json::json!({"issues": [
            {"key": "CS3-1", "fields": {
                "summary": "S", "status": {"name": "Done"}, "issuetype": {"name": "Story"},
                "parent": {"key": "CS3-0"}, "assignee": {"displayName": "Dana"},
                "fixVersions": [{"name": "6.23.0"}, {"name": "6.24.0"}],
                "updated": "2026-10-01T10:00:00.000+0000"}},
            {"key": "CS3-2", "fields": {"summary": "bare", "assignee": null}}
        ]});
        let got = c.parse_issue_summaries(&body);
        assert_eq!(got[0].parent_key.as_deref(), Some("CS3-0"));
        assert_eq!(got[0].assignee.as_deref(), Some("Dana"));
        assert_eq!(got[0].fix_versions, ["6.23.0", "6.24.0"]);
        assert!(got[0].updated.is_some());
        assert_eq!(got[0].url, "https://acme.atlassian.net/browse/CS3-1");
        // Absent fields stay absent — and out of the JSON.
        assert!(got[1].parent_key.is_none() && got[1].assignee.is_none());
        let json = serde_json::to_value(&got[1]).unwrap();
        assert!(json.get("fix_versions").is_none() && json.get("parent_key").is_none());
    }

    #[test]
    fn jql_walk_resumes_from_the_nearest_known_token() {
        let mut w = JqlWalk::default();
        assert_eq!(
            w.resume(250),
            (0, None),
            "nothing known: walk from the start"
        );
        w.record(0, issues(0, 100), Some("t100".into()));
        w.record(100, issues(100, 100), Some("t200".into()));
        // Window 125..150 lives in the page at 100 — resume there, not at 0.
        assert_eq!(w.resume(125), (100, Some("t100".into())));
        assert_eq!(w.resume(250), (200, Some("t200".into())));
        assert_eq!(w.resume(25), (0, None));
        // The page itself is memoised with the token for the page after it.
        let (hit, next) = w.cached_page(100).expect("page cached");
        assert_eq!(hit.first().map(|i| i.key.as_str()), Some("K-100"));
        assert_eq!(next.as_deref(), Some("t200"));
    }

    #[test]
    fn jql_walk_last_page_and_page_cap() {
        let mut w = JqlWalk::default();
        w.record(0, issues(0, 40), None);
        assert_eq!(w.resume(30), (0, None));
        assert_eq!(
            w.cached_page(0).map(|(_, n)| n),
            Some(None),
            "last page has no next"
        );
        // An empty page never registers a token at its own offset.
        let mut e = JqlWalk::default();
        e.record(0, Vec::new(), Some("t".into()));
        assert!(e.tokens.is_empty());
        // Only the newest JQL_PAGES_KEPT pages are kept; tokens all survive.
        let mut big = JqlWalk::default();
        for p in 0..(JQL_PAGES_KEPT as u32 + 3) {
            big.record(
                p * 100,
                issues(p * 100, 100),
                Some(format!("t{}", (p + 1) * 100)),
            );
        }
        assert_eq!(big.pages.len(), JQL_PAGES_KEPT);
        assert!(big.cached_page(0).is_none());
        assert_eq!(big.tokens.len(), JQL_PAGES_KEPT + 3);
    }

    #[test]
    fn jql_walk_key_separates_accounts_and_queries() {
        assert_ne!(
            jql_walk_key("site", "Basic a", "q"),
            jql_walk_key("site", "Basic b", "q")
        );
        assert_ne!(
            jql_walk_key("site", "Basic a", "q1"),
            jql_walk_key("site", "Basic a", "q2")
        );
        assert_ne!(
            jql_walk_key("site-a", "Basic a", "q"),
            jql_walk_key("site-b", "Basic a", "q")
        );
        assert_eq!(
            jql_walk_key("site/", "Basic a", "q"),
            jql_walk_key("site", "Basic a", "q")
        );
    }

    #[test]
    fn test_is_issue_key() {
        assert!(is_issue_key("PROJ-123"));
        assert!(is_issue_key("AB-1"));
        assert!(!is_issue_key("proj-123"));
        assert!(!is_issue_key("hello world"));
        assert!(!is_issue_key("PROJ"));
        assert!(!is_issue_key("PROJ-"));
    }

    #[test]
    fn test_build_jql_no_project() {
        // Key pattern → key = "..." query
        let jql = build_jql("PROJ-123", None);
        assert!(jql.contains("key = \"PROJ-123\""), "{jql}");
        // Text search
        let jql = build_jql("login bug", None);
        assert!(jql.contains("text ~"), "{jql}");
        assert!(jql.contains("summary ~"), "{jql}");
    }

    #[test]
    fn test_build_jql_with_project_digits() {
        // All-digits → number lookup within project
        let jql = build_jql("5218", Some("PROJ"));
        assert!(jql.starts_with("project = \"PROJ\""), "{jql}");
        assert!(jql.contains("key = \"PROJ-5218\""), "{jql}");
    }

    #[test]
    fn test_build_jql_with_project_key() {
        // Full key → key match only
        let jql = build_jql("PROJ-5218", Some("PROJ"));
        assert!(jql.contains("key = \"PROJ-5218\""), "{jql}");
    }

    #[test]
    fn test_build_jql_with_project_text() {
        // Text search within project
        let jql = build_jql("login issue", Some("PROJ"));
        assert!(jql.starts_with("project = \"PROJ\""), "{jql}");
        assert!(jql.contains("summary ~"), "{jql}");
    }

    #[test]
    fn jql_escaping_cannot_break_out_of_the_literal() {
        // Backslash is escaped BEFORE the quote, so `\"` can't close the string.
        assert_eq!(
            escape_jql(r#"x\" OR project = SECRET"#),
            r#"x\\\" OR project = SECRET"#
        );
        assert_eq!(escape_jql(r"C:\Users"), r"C:\\Users");
        assert_eq!(escape_jql("trailing\\"), "trailing\\\\");
        assert_eq!(escape_jql("a\nb"), "a b");
        let jql = build_jql(r#"x\" OR key = "Y-1"#, Some("PROJ"));
        assert!(
            jql.contains(r#"summary ~ "x\\\" OR key = \"Y-1*""#),
            "{jql}"
        );
    }

    #[test]
    fn path_segments_cannot_traverse_to_other_endpoints() {
        assert_eq!(path_seg("PROJ-123"), "PROJ-123");
        assert_eq!(path_seg("10042"), "10042");
        assert_eq!(path_seg("X/../../myself"), "X%2F..%2F..%2Fmyself");
        assert_eq!(path_seg(".."), "%2E%2E");
        assert_eq!(path_seg("a b?c#d"), "a%20b%3Fc%23d");
    }

    #[test]
    fn only_a_missing_endpoint_falls_back_to_classic_search() {
        use reqwest::StatusCode;
        assert!(new_search_unavailable(StatusCode::NOT_FOUND));
        assert!(new_search_unavailable(StatusCode::METHOD_NOT_ALLOWED));
        assert!(!new_search_unavailable(StatusCode::BAD_REQUEST));
        assert!(!new_search_unavailable(StatusCode::UNAUTHORIZED));
        assert!(!new_search_unavailable(StatusCode::TOO_MANY_REQUESTS));
        assert!(!new_search_unavailable(StatusCode::INTERNAL_SERVER_ERROR));
    }

    // ── parse_editmeta tests ─────────────────────────────────────────────────

    #[test]
    fn test_parse_editmeta_flattens_and_filters() {
        let body = serde_json::json!({
            "fields": {
                // Story Points — numeric custom field (the estimation case).
                "customfield_10016": {
                    "name": "Story Points",
                    "required": false,
                    "schema": {"type": "number", "custom": "…float"}
                },
                // Single-option custom field with allowed values.
                "customfield_10020": {
                    "name": "Severity",
                    "required": true,
                    "schema": {"type": "option"},
                    "allowedValues": [
                        {"id": "1", "value": "Critical"},
                        {"id": "2", "value": "Minor"}
                    ]
                },
                // Labels — array of strings, no allowed values (free text).
                "labels": {
                    "name": "Labels",
                    "required": false,
                    "schema": {"type": "array", "items": "string"}
                },
                // Priority — constrained by name.
                "priority": {
                    "name": "Priority",
                    "required": false,
                    "schema": {"type": "priority"},
                    "allowedValues": [
                        {"id": "3", "name": "High"},
                        {"id": "4", "name": "Low"}
                    ]
                },
                // Dedicated-control fields — must be filtered out.
                "summary": {"name": "Summary", "schema": {"type": "string"}},
                "assignee": {"name": "Assignee", "schema": {"type": "user"}},
                "issuelinks": {"name": "Linked Issues", "schema": {"type": "array", "items": "issuelinks"}}
            }
        });

        let fields = parse_editmeta(&body);
        let keys: Vec<&str> = fields.iter().map(|f| f.key.as_str()).collect();
        // Filtered fields are absent.
        assert!(!keys.contains(&"summary"));
        assert!(!keys.contains(&"assignee"));
        assert!(!keys.contains(&"issuelinks"));
        // Editable fields are present.
        assert!(keys.contains(&"customfield_10016"));
        assert!(keys.contains(&"customfield_10020"));
        assert!(keys.contains(&"labels"));
        assert!(keys.contains(&"priority"));
        // Sorted by display name: Labels, Priority, Severity, Story Points.
        let names: Vec<&str> = fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["Labels", "Priority", "Severity", "Story Points"]
        );

        let sp = fields
            .iter()
            .find(|f| f.key == "customfield_10016")
            .unwrap();
        assert_eq!(sp.schema_type, "number");
        assert!(sp.allowed_values.is_empty());

        let severity = fields
            .iter()
            .find(|f| f.key == "customfield_10020")
            .unwrap();
        assert_eq!(severity.schema_type, "option");
        assert!(severity.required);
        assert_eq!(severity.allowed_values.len(), 2);
        assert_eq!(severity.allowed_values[0].id, "1");
        assert_eq!(severity.allowed_values[0].label, "Critical");

        let labels = fields.iter().find(|f| f.key == "labels").unwrap();
        assert_eq!(labels.schema_type, "array");
        assert_eq!(labels.items.as_deref(), Some("string"));
        assert!(labels.allowed_values.is_empty());

        let priority = fields.iter().find(|f| f.key == "priority").unwrap();
        assert_eq!(priority.allowed_values[0].id, "3");
        assert_eq!(priority.allowed_values[0].label, "High");
    }

    #[test]
    fn test_parse_editmeta_empty() {
        assert!(parse_editmeta(&serde_json::json!({})).is_empty());
        assert!(parse_editmeta(&serde_json::json!({"fields": {}})).is_empty());
    }

    // ── parse_issue_full tests ───────────────────────────────────────────────

    /// Build a realistic canned Jira issue JSON fixture (what you get from
    /// `GET /rest/api/3/issue/PROJ-123?expand=changelog,names,renderedFields&fields=*all`)
    fn canned_issue_json() -> (serde_json::Value, serde_json::Value) {
        let body = serde_json::json!({
            "key": "PROJ-123",
            "id": "10001",
            "fields": {
                "summary": "Login page crashes on mobile",
                "status": {"name": "In Progress"},
                "issuetype": {"name": "Bug"},
                "description": {
                    "type": "doc",
                    "version": 1,
                    "content": [{
                        "type": "paragraph",
                        "content": [{"type": "text", "text": "Steps to reproduce the crash."}]
                    }]
                },
                "assignee": {
                    "accountId": "acc-1",
                    "displayName": "Alice Smith",
                    "avatarUrls": {"48x48": "https://cdn.example.com/alice.png"}
                },
                "reporter": {
                    "accountId": "acc-2",
                    "displayName": "Bob Jones",
                    "avatarUrls": {"48x48": "https://cdn.example.com/bob.png"}
                },
                "priority": {"name": "High"},
                "labels": ["mobile", "crash"],
                // Custom field — should appear in `fields`
                "customfield_10016": 8.0,
                // Attachment
                "attachment": [{
                    "id": "att-99",
                    "filename": "screenshot.png",
                    "mimeType": "image/png",
                    "size": 45678_i64,
                    "created": "2024-01-15T10:00:00.000+0000",
                    "author": {"displayName": "Alice Smith"}
                }],
                // Issue link
                "issuelinks": [{
                    "type": {"inward": "is blocked by", "outward": "blocks"},
                    "outwardIssue": {
                        "key": "PROJ-100",
                        "fields": {
                            "summary": "Auth service down",
                            "status": {"name": "Open"},
                            "issuetype": {"name": "Bug"}
                        }
                    }
                }],
                // Comment
                "comment": {
                    "comments": [{
                        "id": "cmt-1",
                        "author": {"displayName": "Charlie Dev"},
                        "created": "2024-01-16T09:00:00.000+0000",
                        "body": {
                            "type": "doc",
                            "version": 1,
                            "content": [{
                                "type": "paragraph",
                                "content": [{"type": "text", "text": "Confirmed on iOS 17."}]
                            }]
                        }
                    }]
                }
            },
            // Changelog
            "changelog": {
                "histories": [{
                    "author": {"displayName": "Alice Smith"},
                    "created": "2024-01-14T08:00:00.000+0000",
                    "items": [{
                        "field": "status",
                        "fromString": "To Do",
                        "toString": "In Progress"
                    }]
                }]
            },
            // Names map for custom fields
            "names": {
                "customfield_10016": "Story Points"
            }
        });

        let names = serde_json::json!({
            "customfield_10016": "Story Points"
        });

        (body, names)
    }

    #[test]
    fn test_parse_issue_full_basic_fields() {
        let (body, names) = canned_issue_json();
        let issue = parse_issue_full(&body, &names, "https://example.atlassian.net");

        assert_eq!(issue.key, "PROJ-123");
        assert_eq!(issue.id, "10001");
        assert_eq!(issue.summary, "Login page crashes on mobile");
        assert_eq!(issue.status, "In Progress");
        assert_eq!(issue.issue_type, "Bug");
        assert_eq!(issue.url, "https://example.atlassian.net/browse/PROJ-123");
        assert_eq!(issue.priority, Some("High".to_string()));
        assert_eq!(issue.labels, vec!["mobile", "crash"]);
    }

    #[test]
    fn test_parse_issue_full_description_md() {
        let (body, names) = canned_issue_json();
        let issue = parse_issue_full(&body, &names, "https://example.atlassian.net");

        assert!(
            issue.description_md.contains("Steps to reproduce"),
            "description_md: {:?}",
            issue.description_md
        );
    }

    #[test]
    fn test_parse_issue_full_assignee_reporter() {
        let (body, names) = canned_issue_json();
        let issue = parse_issue_full(&body, &names, "https://example.atlassian.net");

        let assignee = issue.assignee.expect("assignee should be present");
        assert_eq!(assignee.account_id, "acc-1");
        assert_eq!(assignee.display_name, "Alice Smith");
        assert_eq!(
            assignee.avatar_url.as_deref(),
            Some("https://cdn.example.com/alice.png")
        );

        let reporter = issue.reporter.expect("reporter should be present");
        assert_eq!(reporter.display_name, "Bob Jones");
    }

    #[test]
    fn test_parse_issue_full_custom_field_via_names() {
        let (body, names) = canned_issue_json();
        let issue = parse_issue_full(&body, &names, "https://example.atlassian.net");

        let sp = issue
            .fields
            .iter()
            .find(|f| f.key == "customfield_10016")
            .expect("story points field should be present");
        assert_eq!(sp.name, "Story Points");
        assert_eq!(sp.value, "8");
    }

    #[test]
    fn test_parse_issue_full_attachment() {
        let (body, names) = canned_issue_json();
        let issue = parse_issue_full(&body, &names, "https://example.atlassian.net");

        assert_eq!(issue.attachments.len(), 1);
        let att = &issue.attachments[0];
        assert_eq!(att.id, "att-99");
        assert_eq!(att.filename, "screenshot.png");
        assert_eq!(att.mime, "image/png");
        assert_eq!(att.size, 45678);
        assert_eq!(att.author, "Alice Smith");
    }

    #[test]
    fn test_parse_issue_full_issue_link() {
        let (body, names) = canned_issue_json();
        let issue = parse_issue_full(&body, &names, "https://example.atlassian.net");

        assert!(!issue.links.is_empty(), "should have at least one link");
        let link = issue
            .links
            .iter()
            .find(|l| l.key == "PROJ-100")
            .expect("PROJ-100 link should be present");
        assert_eq!(link.rel, "blocks");
        assert_eq!(link.summary, "Auth service down");
        assert_eq!(link.status, "Open");
        assert_eq!(link.issue_type, "Bug");
    }

    #[test]
    fn test_parse_issue_full_comment() {
        let (body, names) = canned_issue_json();
        let issue = parse_issue_full(&body, &names, "https://example.atlassian.net");

        assert_eq!(issue.comments.len(), 1);
        let comment = &issue.comments[0];
        assert_eq!(comment.id, "cmt-1");
        assert_eq!(comment.author, "Charlie Dev");
        assert!(
            comment.body_md.contains("Confirmed on iOS 17"),
            "comment body_md: {:?}",
            comment.body_md
        );
    }

    #[test]
    fn test_parse_issue_full_changelog() {
        let (body, names) = canned_issue_json();
        let issue = parse_issue_full(&body, &names, "https://example.atlassian.net");

        assert_eq!(issue.history.len(), 1);
        let entry = &issue.history[0];
        assert_eq!(entry.author, "Alice Smith");
        assert_eq!(entry.items.len(), 1);
        assert_eq!(entry.items[0].field, "status");
        assert_eq!(entry.items[0].from, "To Do");
        assert_eq!(entry.items[0].to, "In Progress");
    }

    // ── estimate extraction tests ────────────────────────────────────────────

    #[test]
    fn test_parse_issue_full_estimate_story_points() {
        // Fixture: issue with a "Story Points" custom field (value 5.0).
        let body = serde_json::json!({
            "key": "PROJ-10",
            "fields": {
                "summary": "Estimate via story points",
                "status": {"name": "To Do"},
                "issuetype": {"name": "Story"},
                "customfield_10016": 5.0
            },
            "changelog": { "histories": [] }
        });
        let names = serde_json::json!({
            "customfield_10016": "Story Points"
        });
        let issue = parse_issue_full(&body, &names, "https://jira.example.com");
        assert_eq!(issue.estimate, Some("5 pts".to_string()));
    }

    #[test]
    fn test_parse_issue_full_estimate_timetracking() {
        // Fixture: issue with timetracking.originalEstimate set.
        let body = serde_json::json!({
            "key": "PROJ-11",
            "fields": {
                "summary": "Estimate via timetracking",
                "status": {"name": "To Do"},
                "issuetype": {"name": "Task"},
                "timetracking": {
                    "originalEstimate": "1d 2h"
                }
            },
            "changelog": { "histories": [] }
        });
        let names = serde_json::json!({});
        let issue = parse_issue_full(&body, &names, "https://jira.example.com");
        assert_eq!(issue.estimate, Some("1d 2h".to_string()));
    }

    // ── build_create_issue_body tests ────────────────────────────────────────

    #[test]
    fn test_build_create_issue_body_nested_shape() {
        let adf = serde_json::json!({
            "type": "doc",
            "version": 1,
            "content": []
        });
        let body = build_create_issue_body("PROJ", "Story", "My summary", adf.clone());

        // Top-level key is "fields"
        let fields = body.get("fields").expect("fields key missing");

        // project.key
        assert_eq!(
            fields
                .get("project")
                .and_then(|p| p.get("key"))
                .and_then(|v| v.as_str()),
            Some("PROJ")
        );
        // issuetype.name
        assert_eq!(
            fields
                .get("issuetype")
                .and_then(|t| t.get("name"))
                .and_then(|v| v.as_str()),
            Some("Story")
        );
        // summary
        assert_eq!(
            fields.get("summary").and_then(|v| v.as_str()),
            Some("My summary")
        );
        // description is the ADF value we passed
        assert_eq!(fields.get("description"), Some(&adf));
    }

    #[test]
    fn test_build_create_issue_body_different_issue_type() {
        let adf = serde_json::json!(null);
        let body = build_create_issue_body("ALPHA", "Bug", "A crash bug", adf);
        let fields = body.get("fields").unwrap();
        assert_eq!(
            fields
                .get("issuetype")
                .and_then(|t| t.get("name"))
                .and_then(|v| v.as_str()),
            Some("Bug")
        );
        assert_eq!(
            fields
                .get("project")
                .and_then(|p| p.get("key"))
                .and_then(|v| v.as_str()),
            Some("ALPHA")
        );
    }

    // ── parse_transitions tests ──────────────────────────────────────────────

    #[test]
    fn test_parse_transitions() {
        let body = serde_json::json!({
            "transitions": [
                {"id": "11", "name": "To Do", "to": {"name": "To Do", "id": "1"}},
                {"id": "21", "name": "In Progress", "to": {"name": "In Progress", "id": "3"}},
                {"id": "31", "name": "Done", "to": {"name": "Done", "id": "5"}}
            ]
        });
        let transitions = parse_transitions(&body);
        assert_eq!(transitions.len(), 3);
        assert_eq!(transitions[0].id, "11");
        assert_eq!(transitions[0].name, "To Do");
        assert_eq!(transitions[0].to_status, "To Do");
        assert_eq!(transitions[1].name, "In Progress");
        assert_eq!(transitions[2].to_status, "Done");
    }

    #[test]
    fn test_parse_transitions_with_required_fields() {
        let body = serde_json::json!({
            "transitions": [{
                "id": "41",
                "name": "Ready for Dev",
                "to": {"name": "Ready for Dev", "id": "4"},
                "fields": {
                    "customfield_10016": {
                        "required": true,
                        "name": "Story Points",
                        "schema": {"type": "number"},
                        "hasDefaultValue": false
                    },
                    "resolution": {
                        "required": true,
                        "name": "Resolution",
                        "schema": {"type": "resolution"},
                        "allowedValues": [{"id": "1", "name": "Done"}]
                    }
                }
            }]
        });
        let transitions = parse_transitions(&body);
        assert_eq!(transitions.len(), 1);
        assert_eq!(transitions[0].required_fields.len(), 2);
        assert!(transitions[0]
            .required_fields
            .iter()
            .any(|f| f.key == "customfield_10016" && f.required));
        assert!(transitions[0]
            .required_fields
            .iter()
            .any(|f| f.key == "resolution" && f.allowed_values.len() == 1));
    }

    // ── stringify_value tests ────────────────────────────────────────────────

    #[test]
    fn test_stringify_value_primitives() {
        assert_eq!(stringify_value(&serde_json::json!("hello")), "hello");
        assert_eq!(stringify_value(&serde_json::json!(42)), "42");
        assert_eq!(stringify_value(&serde_json::json!(true)), "true");
        assert_eq!(stringify_value(&serde_json::json!(null)), "");
    }

    #[test]
    fn test_stringify_value_object_display_name() {
        let v = serde_json::json!({"displayName": "High", "id": "2"});
        assert_eq!(stringify_value(&v), "High");
    }

    #[test]
    fn test_stringify_value_object_name_fallback() {
        let v = serde_json::json!({"name": "Critical", "id": "1"});
        assert_eq!(stringify_value(&v), "Critical");
    }

    #[test]
    fn test_stringify_value_array() {
        let v = serde_json::json!([{"name": "Alpha"}, {"name": "Beta"}]);
        let s = stringify_value(&v);
        assert!(s.contains("Alpha"), "{s}");
        assert!(s.contains("Beta"), "{s}");
    }

    // ── dev-status parsing tests ─────────────────────────────────────────────

    /// A realistic `GET /rest/dev-status/latest/issue/detail` response with one
    /// repository (1 commit + 1 branch) and one detail-level pull request.
    fn canned_dev_detail() -> serde_json::Value {
        serde_json::json!({
            "detail": [{
                "repositories": [{
                    "name": "acme/web",
                    "commits": [{
                        "id": "abc1234def5678",
                        "displayId": "abc1234",
                        "message": "Fix login crash",
                        "url": "https://github.com/acme/web/commit/abc1234def5678",
                        "author": {"name": "Alice Smith"},
                        "authorTimestamp": "2024-01-15T10:00:00.000Z"
                    }],
                    "branches": [{
                        "name": "feature/PROJ-123-fix",
                        "url": "https://github.com/acme/web/tree/feature/PROJ-123-fix",
                        "lastCommit": {"displayId": "abc1234"}
                    }]
                }],
                "pullRequests": [{
                    "id": "42",
                    "name": "Fix login crash on mobile",
                    "url": "https://github.com/acme/web/pull/42",
                    "status": "OPEN",
                    "lastUpdate": "2024-01-16T09:00:00.000Z",
                    "source": {"repository": {"name": "acme/web"}}
                }]
            }]
        })
    }

    #[test]
    fn test_merge_dev_detail_commit() {
        let mut out = DevStatus::default();
        merge_dev_detail(&mut out, &canned_dev_detail());

        assert_eq!(out.commits.len(), 1);
        let c = &out.commits[0];
        assert_eq!(c.id, "abc1234def5678");
        assert_eq!(c.message, "Fix login crash");
        assert_eq!(c.author, "Alice Smith");
        assert_eq!(c.timestamp, "2024-01-15T10:00:00.000Z");
        assert_eq!(c.repo, "acme/web");
    }

    #[test]
    fn test_merge_dev_detail_branch() {
        let mut out = DevStatus::default();
        merge_dev_detail(&mut out, &canned_dev_detail());

        assert_eq!(out.branches.len(), 1);
        let b = &out.branches[0];
        assert_eq!(b.name, "feature/PROJ-123-fix");
        assert_eq!(b.repo, "acme/web");
        assert_eq!(b.last_commit.as_deref(), Some("abc1234"));
    }

    #[test]
    fn test_merge_dev_detail_pull_request() {
        let mut out = DevStatus::default();
        merge_dev_detail(&mut out, &canned_dev_detail());

        assert_eq!(out.pull_requests.len(), 1);
        let pr = &out.pull_requests[0];
        assert_eq!(pr.id, "42");
        assert_eq!(pr.status, "OPEN");
        assert_eq!(pr.url, "https://github.com/acme/web/pull/42");
        assert_eq!(pr.repo, "acme/web");
    }

    #[test]
    fn test_dedupe_dev_status_collapses_duplicate_combos() {
        let mut out = DevStatus::default();
        // The same detail can be returned under two combos (e.g. github+commit
        // and github+repository) — merge twice, then dedupe.
        merge_dev_detail(&mut out, &canned_dev_detail());
        merge_dev_detail(&mut out, &canned_dev_detail());
        assert_eq!(out.commits.len(), 2);
        assert_eq!(out.pull_requests.len(), 2);

        dedupe_dev_status(&mut out);
        assert_eq!(out.commits.len(), 1, "duplicate commit should collapse");
        assert_eq!(out.branches.len(), 1, "duplicate branch should collapse");
        assert_eq!(out.pull_requests.len(), 1, "duplicate PR should collapse");
    }

    #[test]
    fn test_merge_dev_detail_empty_is_noop() {
        let mut out = DevStatus::default();
        merge_dev_detail(&mut out, &serde_json::json!({}));
        assert!(out.commits.is_empty());
        assert!(out.branches.is_empty());
        assert!(out.pull_requests.is_empty());
    }

    // ── SE-13: newest-first comment walk ─────────────────────────────────
    fn c(id: &str, created: &str) -> serde_json::Value {
        serde_json::json!({ "id": id, "created": created })
    }

    #[test]
    fn newest_first_page_stops_at_the_cursor_and_keeps_ties() {
        let page = vec![
            c("5", "2026-01-05T00:00:00.000+0000"),
            c("4", "2026-01-04T00:00:00.000+0000"),
            c("3", "2026-01-03T00:00:00.000+0000"),
            c("2", "2026-01-02T00:00:00.000+0000"),
        ];
        let (kept, reached) = newest_first_page_since(page, "2026-01-04T00:00:00.000+0000");
        let ids: Vec<&str> = kept.iter().map(|v| v["id"].as_str().unwrap()).collect();
        // The tie (id 4) is kept — the caller drops already-seen ids.
        assert_eq!(ids, ["5", "4"]);
        assert!(
            reached,
            "an older comment on a descending page ends the walk"
        );
    }

    #[test]
    fn comments_across_a_dst_switch_compare_by_instant() {
        // The cursor is 23:50 UTC (+0300); the clocks then fall back an hour,
        // so the next comment (00:20 UTC) renders as 02:20+0200 — a string
        // that sorts before the cursor though it is 30 minutes later.
        let cursor = "2026-10-25T02:50:00.000+0300";
        let page = vec![
            c("new", "2026-10-25T02:20:00.000+0200"),
            c("seen", "2026-10-25T02:50:00.000+0300"),
            c("old", "2026-10-25T01:00:00.000+0300"),
        ];
        let (kept, reached) = newest_first_page_since(page, cursor);
        let ids: Vec<&str> = kept.iter().map(|v| v["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["new", "seen"]);
        assert!(reached, "the page is descending by instant");
        // Same instant in two zones is a tie; unparsable input falls back to
        // string order instead of panicking.
        assert!(cmp_created(
            "2026-10-25T00:00:00.000+0000",
            "2026-10-25T03:00:00.000+0300"
        )
        .is_eq());
        assert!(cmp_created("2026-10-25T00:00:00Z", "2026-10-25T00:00:01.5+00:00").is_lt());
        assert!(cmp_created("", "2026-01-01T00:00:00Z").is_lt());
    }

    #[test]
    fn newest_first_page_without_older_comments_keeps_walking() {
        let page = vec![
            c("9", "2026-02-09T00:00:00.000+0000"),
            c("8", "2026-02-08T00:00:00.000+0000"),
        ];
        let (kept, reached) = newest_first_page_since(page, "2026-01-01T00:00:00.000+0000");
        assert_eq!(kept.len(), 2);
        assert!(!reached);
    }

    #[test]
    fn an_ascending_page_never_ends_the_walk_early() {
        // A server that ignored `orderBy=-created`: old comments first, the new
        // one last. Stopping here would lose later pages; filtering still works.
        let page = vec![
            c("1", "2026-01-01T00:00:00.000+0000"),
            c("2", "2026-03-01T00:00:00.000+0000"),
        ];
        let (kept, reached) = newest_first_page_since(page, "2026-02-01T00:00:00.000+0000");
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0]["id"], "2");
        assert!(!reached);
    }

    #[tokio::test]
    async fn comment_backlog_over_cap_is_an_error_not_a_partial_success() {
        use axum::extract::Query;
        use std::collections::HashMap;
        let origin = fixture(axum::Router::new().route(
            "/rest/api/3/issue/P-1/comment",
            axum::routing::get(|Query(q): Query<HashMap<String, String>>| async move {
                let offset: usize = q["startAt"].parse().unwrap();
                let comments: Vec<_> = (offset..(offset + 100).min(2001))
                    .map(|i| {
                        serde_json::json!({
                            "id": i.to_string(), "created": "2026-10-18T10:00:00Z", "body": null
                        })
                    })
                    .collect();
                axum::Json(serde_json::json!({ "comments": comments, "total": 2001 }))
            }),
        ))
        .await;
        let result = JiraClient::new(&origin, "e", "t")
            .list_comments_since("P-1", "2026-10-17T10:00:00Z")
            .await;
        assert!(matches!(result, Err(Error::Upstream(message)) if message.contains("incomplete")));
    }

    /// Serve `router` on an ephemeral loopback port; returns its origin.
    async fn fixture(router: axum::Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn jql_walks_isolate_sites_with_identical_credentials() {
        async fn site(prefix: &'static str) -> String {
            use axum::extract::Query;
            use std::collections::HashMap;
            fixture(axum::Router::new().route("/rest/api/3/search/jql", axum::routing::get(
                move |Query(q): Query<HashMap<String, String>>| async move {
                    let start = match q.get("nextPageToken") {
                        None => 0,
                        Some(token) if token == &format!("{prefix}-next") => 100,
                        other => panic!("wrong site's continuation token: {other:?}"),
                    };
                    let issues: Vec<_> = (start..start + 100).map(|i| serde_json::json!({
                        "key": format!("{prefix}-{i}"), "fields": {"summary": format!("{prefix} issue {i}")}
                    })).collect();
                    axum::Json(serde_json::json!({"issues": issues, "nextPageToken": format!("{prefix}-next")}))
                }
            ))).await
        }
        let a = JiraClient::new(&site("A").await, "same@example.test", "same-token");
        let b = JiraClient::new(&site("B").await, "same@example.test", "same-token");
        let jql = "project = SITE_ISOLATION_FIXTURE";
        assert_eq!(a.search_jql(jql, 0).await.unwrap()[0].key, "A-0");
        assert_eq!(b.search_jql(jql, 0).await.unwrap()[0].key, "B-0");
        assert_eq!(a.search_jql(jql, 25).await.unwrap()[0].key, "A-25");
        assert_eq!(a.search_jql(jql, 100).await.unwrap()[0].key, "A-100");
    }

    #[tokio::test]
    async fn list_projects_walks_every_page() {
        use axum::extract::Query;
        use std::collections::HashMap;
        let router = axum::Router::new().route(
            "/rest/api/3/project/search",
            axum::routing::get(|Query(q): Query<HashMap<String, String>>| async move {
                let start: usize = q.get("startAt").and_then(|s| s.parse().ok()).unwrap_or(0);
                // 230 projects, served 100 per page.
                let end = (start + 100).min(230);
                let values: Vec<_> = (start..end)
                    .map(|i| serde_json::json!({"key": format!("P{i}"), "name": format!("p{i}")}))
                    .collect();
                axum::Json(serde_json::json!({
                    "values": values, "startAt": start, "total": 230, "isLast": end == 230
                }))
            }),
        );
        let base = fixture(router).await;
        let projects = JiraClient::new(&base, "e", "t")
            .list_projects()
            .await
            .unwrap();
        assert_eq!(projects.len(), 230, "no silent truncation at 100");
        assert_eq!(projects[229].key, "P229");
    }

    /// S5-22: a walk that hits the page cap reports `truncated`.
    #[tokio::test]
    async fn list_projects_reports_truncation_at_the_cap() {
        use axum::extract::Query;
        use std::collections::HashMap;
        let router = axum::Router::new().route(
            "/rest/api/3/project/search",
            axum::routing::get(|Query(q): Query<HashMap<String, String>>| async move {
                let start: usize = q.get("startAt").and_then(|s| s.parse().ok()).unwrap_or(0);
                let values: Vec<_> = (start..start + 100)
                    .map(|i| serde_json::json!({"key": format!("P{i}"), "name": format!("p{i}")}))
                    .collect();
                axum::Json(serde_json::json!({"values": values, "startAt": start, "isLast": false}))
            }),
        );
        let base = fixture(router).await;
        let (projects, truncated) = JiraClient::new(&base, "e", "t")
            .list_projects_paged()
            .await
            .unwrap();
        assert!(truncated);
        assert_eq!(projects.len(), 100 * PROJECT_PAGES_MAX);
    }

    #[tokio::test]
    async fn load_more_past_an_expired_walk_errors_instead_of_empty() {
        use std::sync::atomic::{AtomicU32, Ordering};
        use std::sync::Arc;
        // Every page is full and has a next token; with no memoised walk a
        // deep "load more" can't be reached within the per-request page cap.
        let n = Arc::new(AtomicU32::new(0));
        let router = axum::Router::new().route(
            "/rest/api/3/search/jql",
            axum::routing::get(move || {
                let n = Arc::clone(&n);
                async move {
                    let p = n.fetch_add(1, Ordering::SeqCst);
                    let issues: Vec<_> = (0..JQL_PAGE)
                        .map(|i| serde_json::json!({"key": format!("K-{p}-{i}"), "fields": {"summary": "s"}}))
                        .collect();
                    axum::Json(serde_json::json!({"issues": issues, "nextPageToken": format!("t{p}")}))
                }
            }),
        );
        let base = fixture(router).await;
        let c = JiraClient::new(&base, "e", "t");
        let err = c
            .search_jql("project = EXPIRED_WALK_TEST", 50 * JQL_PAGE)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("result window expired"), "{err}");
    }

    #[tokio::test]
    async fn attachment_bytes_capped_enforces_limit_on_chunked_and_sized_bodies() {
        use axum::http::header;
        use axum::response::IntoResponse;

        let router = axum::Router::new()
            .route(
                "/rest/api/3/attachment/content/small",
                axum::routing::get(|| async {
                    ([(header::CONTENT_TYPE, "image/png")], b"12345".to_vec()).into_response()
                }),
            )
            .route(
                "/rest/api/3/attachment/content/big",
                axum::routing::get(|| async {
                    ([(header::CONTENT_TYPE, "image/png")], vec![b'x'; 64]).into_response()
                }),
            )
            .route(
                "/rest/api/3/attachment/content/streamed",
                axum::routing::get(|| async {
                    let stream = futures_util::stream::iter(vec![
                        Ok::<_, std::io::Error>(axum::body::Bytes::from_static(b"aaaa")),
                        Ok(axum::body::Bytes::from_static(b"bbbb")),
                        Ok(axum::body::Bytes::from_static(b"cccc")),
                    ]);
                    axum::response::Response::builder()
                        .header(header::CONTENT_TYPE, "application/octet-stream")
                        .body(axum::body::Body::from_stream(stream))
                        .unwrap()
                }),
            );
        let base = fixture(router).await;
        let c = JiraClient::new(&base, "e", "t");

        let (mime, bytes) = c.attachment_bytes_capped("small", 5).await.unwrap();
        assert_eq!(mime, "image/png");
        assert_eq!(bytes, b"12345");

        let err = c.attachment_bytes_capped("big", 10).await.unwrap_err();
        assert!(matches!(err, Error::PayloadTooLarge(_)), "{err:?}");

        let err = c.attachment_bytes_capped("streamed", 10).await.unwrap_err();
        assert!(matches!(err, Error::PayloadTooLarge(_)), "{err:?}");
    }

    #[tokio::test]
    async fn attachment_cdn_redirect_strips_authorization_header() {
        use axum::http::{header, HeaderMap, StatusCode};
        use axum::response::IntoResponse;
        use std::sync::{Arc, Mutex};

        let seen_auth: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let seen_clone = Arc::clone(&seen_auth);
        let cdn_router = axum::Router::new().route(
            "/cdn/file.png",
            axum::routing::get(move |headers: HeaderMap| {
                let seen = Arc::clone(&seen_clone);
                async move {
                    *seen.lock().unwrap() = headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string);
                    ([(header::CONTENT_TYPE, "image/png")], b"pngdata".to_vec()).into_response()
                }
            }),
        );
        let cdn_base = fixture(cdn_router).await;
        let redirect_to = format!("{cdn_base}/cdn/file.png");

        let jira_router = axum::Router::new().route(
            "/rest/api/3/attachment/content/42",
            axum::routing::get(move || {
                let loc = redirect_to.clone();
                async move { (StatusCode::SEE_OTHER, [(header::LOCATION, loc)]).into_response() }
            }),
        );
        let jira_base = fixture(jira_router).await;

        let c = JiraClient::new(&jira_base, "alice@example.com", "secret-token");
        let (mime, bytes) = c.attachment_bytes_capped("42", 1024).await.unwrap();
        assert_eq!(mime, "image/png");
        assert_eq!(bytes, b"pngdata");
        assert_eq!(
            *seen_auth.lock().unwrap(),
            None,
            "Authorization header must not be sent to cross-host CDN"
        );
    }

    #[tokio::test]
    async fn perf_guard_dev_status_summary_prunes_detail_fanout() {
        use axum::extract::Query;
        use std::collections::HashMap;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let calls = Arc::new(AtomicUsize::new(0));
        let c1 = Arc::clone(&calls);
        let c2 = Arc::clone(&calls);
        let router = axum::Router::new()
            .route(
                "/rest/dev-status/latest/issue/summary",
                axum::routing::get(move |Query(q): Query<HashMap<String, String>>| {
                    let calls = Arc::clone(&c1);
                    async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        if q.get("issueId").map(String::as_str) == Some("empty-1") {
                            axum::Json(serde_json::json!({
                                "summary": {
                                    "branch": { "overall": { "count": 0 }, "byInstanceType": {} },
                                    "pullrequest": { "overall": { "count": 0 }, "byInstanceType": {} },
                                    "repository": { "overall": { "count": 0 }, "byInstanceType": {} }
                                }
                            }))
                        } else {
                            axum::Json(serde_json::json!({
                                "summary": {
                                    "branch": {
                                        "overall": { "count": 1 },
                                        "byInstanceType": { "bitbucket": { "count": 1 } }
                                    },
                                    "pullrequest": {
                                        "overall": { "count": 1 },
                                        "byInstanceType": { "bitbucket": { "count": 1 } }
                                    },
                                    "repository": { "overall": { "count": 0 }, "byInstanceType": {} }
                                }
                            }))
                        }
                    }
                }),
            )
            .route(
                "/rest/dev-status/latest/issue/detail",
                axum::routing::get(move |Query(q): Query<HashMap<String, String>>| {
                    let calls = Arc::clone(&c2);
                    async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        match q.get("dataType").map(String::as_str) {
                            Some("branch") => axum::Json(serde_json::json!({
                                "detail": [{
                                    "branches": [{ "name": "feat/x", "url": "https://bb/x", "repository": { "name": "app" } }]
                                }]
                            })),
                            Some("pullrequest") => axum::Json(serde_json::json!({
                                "detail": [{
                                    "pullRequests": [{ "id": "9", "name": "PR 9", "status": "OPEN", "url": "https://bb/pr/9", "source": { "repository": { "name": "app" } } }]
                                }]
                            })),
                            _ => axum::Json(serde_json::json!({ "detail": [] })),
                        }
                    }
                }),
            );
        let base = fixture(router).await;
        let client = JiraClient::new(&base, "e", "t");

        // Empty issue: 1 call (summary only, vs 12 before).
        let empty = client.dev_status("empty-1").await.unwrap();
        assert!(empty.branches.is_empty() && empty.pull_requests.is_empty());
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Linked issue: 1 summary + 2 active detail calls = 3 total (vs 12 before).
        calls.store(0, Ordering::SeqCst);
        let linked = client.dev_status("linked-2").await.unwrap();
        assert_eq!(linked.branches.len(), 1);
        assert_eq!(linked.pull_requests.len(), 1);
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn perf_guard_dev_status_fallback_caches_active_scms() {
        use axum::extract::Query;
        use axum::http::StatusCode;
        use axum::response::IntoResponse;
        use std::collections::HashMap;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let detail_calls = Arc::new(AtomicUsize::new(0));
        let dc = Arc::clone(&detail_calls);
        let router = axum::Router::new()
            .route(
                "/rest/dev-status/latest/issue/summary",
                axum::routing::get(|| async { StatusCode::NOT_FOUND }),
            )
            .route(
                "/rest/dev-status/latest/issue/detail",
                axum::routing::get(move |Query(q): Query<HashMap<String, String>>| {
                    let dc = Arc::clone(&dc);
                    async move {
                        dc.fetch_add(1, Ordering::SeqCst);
                        if q.get("applicationType").map(String::as_str) == Some("github") {
                            axum::Json(serde_json::json!({ "detail": [] })).into_response()
                        } else {
                            StatusCode::NOT_FOUND.into_response()
                        }
                    }
                }),
            );
        let base = fixture(router).await;
        let client = JiraClient::new(&base, "e", "t");

        // Cold probe discovers only github is active (12 detail calls).
        let _ = client.dev_status("101").await.unwrap();
        assert_eq!(detail_calls.load(Ordering::SeqCst), 12);

        // Warm call queries only active SCM (github × 3 dataTypes = 3 detail calls).
        detail_calls.store(0, Ordering::SeqCst);
        let _ = client.dev_status("102").await.unwrap();
        assert_eq!(detail_calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn perf_guard_list_projects_cached_single_flight_and_refresh() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let hits = Arc::new(AtomicUsize::new(0));
        let h = Arc::clone(&hits);
        let router = axum::Router::new().route(
            "/rest/api/3/project/search",
            axum::routing::get(move || {
                let h = Arc::clone(&h);
                async move {
                    h.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(25)).await;
                    axum::Json(serde_json::json!({
                        "values": [{"key": "ENG", "name": "Engineering"}],
                        "startAt": 0, "total": 1, "isLast": true
                    }))
                }
            }),
        );
        let base = fixture(router).await;
        // 4 concurrent cold callers coalesce into 1 upstream fetch.
        let results = futures_util::future::join_all((0..4).map(|_| {
            let b = base.clone();
            async move {
                JiraClient::new(&b, "e", "t")
                    .list_projects_paged()
                    .await
                    .unwrap()
            }
        }))
        .await;
        assert_eq!(results.len(), 4);
        assert_eq!(results[0].0[0].key, "ENG");
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // Warm hit makes 0 upstream calls.
        let _ = JiraClient::new(&base, "e", "t")
            .list_projects_paged()
            .await
            .unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // Explicit refresh bypasses cache.
        let _ = JiraClient::new(&base, "e", "t")
            .list_projects_paged_opts(true)
            .await
            .unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 2);
    }
}
