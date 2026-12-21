//! GitLab v4 client ({base|gitlab.com}/api/v4).
//!
//! Auth: `PRIVATE-TOKEN` header. Project id is the URL-encoded full path
//! (`owner%2Frepo`, nested groups included). "PRs" are merge requests keyed
//! by `iid`. Diff is assembled from `/changes` payloads (per-file hunk text).
//! Inline comments need the MR `diff_refs` shas and use discussions with a
//! text position; replies address the *discussion* id (see `comment`).

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use otto_core::api::{
    CreatePrReq, DiffResp, FileChangeStatus, FileDiff, MergeStrategy, NewPrCommentReq, PrComment,
    PrCommentSide, PrCommit, PrDetail, PrReviewer, PrState, PrSummary, UpdatePrReq,
};
use otto_core::{Error, Result};
use serde_json::{json, Value};

use crate::types::CiStatus;

use super::client::Http;
use super::identity::{self, Me};
use super::{map_state, ts, varr, vbool, vstr, vstr_opt, vu64, RemoteRef, RemoteRepoSummary};

pub(crate) mod reactions;
pub(crate) mod reviewers;

/// Percent-encode characters that must be escaped in GitLab query/path values.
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

/// Interval between polls of an in-flight GitLab rebase.
#[cfg(not(test))]
const REBASE_POLL: std::time::Duration = std::time::Duration::from_secs(1);
#[cfg(test)]
const REBASE_POLL: std::time::Duration = std::time::Duration::from_millis(5);

pub struct Gitlab {
    http: Http,
    token: String,
    base: String,
}

impl Gitlab {
    pub fn new(token: String, api_base_url: Option<String>) -> Self {
        let base = api_base_url
            .unwrap_or_else(|| "https://gitlab.com".to_string())
            .trim_end_matches('/')
            // Every path adds `/api/v4`: a base typed with it doubled (G-351).
            .trim_end_matches("/api/v4")
            .to_string();
        Self {
            // Custom `PRIVATE-TOKEN` header ⇒ never follow a cross-origin redirect.
            http: Http::new_same_origin_redirects("gitlab"),
            token,
            base,
        }
    }

    fn req(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.http
            .client()
            .request(method, format!("{}/api/v4{path}", self.base))
            .header("PRIVATE-TOKEN", &self.token)
    }

    /// The account this client authenticates as (`GET /user` → `id`), cached
    /// per credential. `None` when the lookup fails — nothing is then "you".
    pub(crate) async fn me(&self) -> Option<Me> {
        let key = identity::cache_key("gitlab", &self.base, &self.token);
        identity::cached(&key, || async {
            let v = self
                .http
                .json(self.req(reqwest::Method::GET, "/user"))
                .await?;
            Ok::<_, Error>(Me::from_keys(user_keys(&v)))
        })
        .await
    }

    /// The note behind a `PrComment.id`: a reply's id IS its note id; a
    /// thread head exposes its discussion id, whose first non-system note is
    /// read back from the discussion.
    async fn note_id(&self, r: &RemoteRef, number: u64, comment_id: &str) -> Result<u64> {
        if let Ok(n) = comment_id.parse::<u64>() {
            return Ok(n);
        }
        let disc = Self::discussion_id(comment_id)?;
        let d = self
            .http
            .json(self.req(
                reqwest::Method::GET,
                &Self::mr_path(r, &format!("/{number}/discussions/{disc}")),
            ))
            .await?;
        varr(&d, &["notes"])
            .iter()
            .find(|n| !n.get("system").and_then(Value::as_bool).unwrap_or(false))
            .map(|n| vu64(n, &["id"]))
            .filter(|id| *id > 0)
            .ok_or_else(|| Error::NotFound(format!("no note in discussion {disc}")))
    }

    /// `PRIVATE-TOKEN` pair for the raw-`reqwest` pagination helper.
    fn auth_header(&self) -> (&'static str, String) {
        ("PRIVATE-TOKEN", self.token.clone())
    }

    /// The MR row read UNCACHED (bypassing the ETag/TTL cache `get_pr` uses),
    /// with `rebase_in_progress` included — for decisions that must see the
    /// forge's state as of now.
    async fn mr_uncached(&self, r: &RemoteRef, number: u64) -> Result<Value> {
        self.http
            .json(
                self.req(
                    reqwest::Method::GET,
                    &Self::mr_path(r, &format!("/{number}")),
                )
                .query(&[("include_rebase_in_progress", "true")]),
            )
            .await
    }

    /// Poll until GitLab's async rebase finishes (≤ 60 s). Returns the MR's
    /// post-rebase head sha; a rebase that failed (`merge_error`) or never
    /// finished is a Conflict — merging then would merge the old head.
    async fn wait_for_rebase(&self, r: &RemoteRef, number: u64) -> Result<Option<String>> {
        const POLLS: u32 = 60;
        for i in 0..POLLS {
            if i > 0 {
                tokio::time::sleep(REBASE_POLL).await;
            }
            let mr = self.mr_uncached(r, number).await?;
            if mr.get("rebase_in_progress").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            if let Some(err) = vstr_opt(&mr, &["merge_error"]).filter(|e| !e.is_empty()) {
                return Err(Error::Conflict(format!("GitLab rebase failed: {err}")));
            }
            return Ok(vstr_opt(&mr, &["sha"]));
        }
        Err(Error::Conflict(
            "GitLab rebase did not finish within 60s — merge again once it has".into(),
        ))
    }

    /// A GitLab discussion id is 40 hex chars; anything else (`../`, `?`) is
    /// refused before it can steer the request to another endpoint (S2-312).
    fn discussion_id(id: &str) -> Result<&str> {
        let ok = !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_hexdigit());
        if ok {
            Ok(id)
        } else {
            Err(Error::Invalid(format!(
                "not a GitLab discussion id: {id:?}"
            )))
        }
    }

    fn project_id(r: &RemoteRef) -> String {
        urlencoding::encode(&format!("{}/{}", r.owner, r.repo)).into_owned()
    }

    fn mr_path(r: &RemoteRef, tail: &str) -> String {
        format!("/projects/{}/merge_requests{tail}", Self::project_id(r))
    }

    /// Resolve a GitLab username to its numeric user id (`GET /users?username=`
    /// is an exact-match filter). Cached process-wide per (base, username) for
    /// 10 minutes — usernames are stable and PR creation may resolve several.
    async fn resolve_user_id(&self, username: &str) -> Result<Option<u64>> {
        use std::sync::{Mutex, OnceLock};
        use std::time::{Duration, Instant};
        type Cache = Mutex<std::collections::HashMap<(String, String), (Instant, u64)>>;
        static CACHE: OnceLock<Cache> = OnceLock::new();
        const TTL: Duration = Duration::from_secs(600);
        const MAX_ENTRIES: usize = 512;
        let key = (self.base.clone(), username.to_string());
        if let Some((at, id)) = CACHE
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&key)
        {
            if at.elapsed() < TTL {
                return Ok(Some(*id));
            }
        }
        let path = format!("/users?username={}", percent_encode_query(username));
        let v = self
            .http
            .json(self.req(reqwest::Method::GET, &path))
            .await?;
        let id = varr(&v, &[])
            .first()
            .map(|u| vu64(u, &["id"]))
            .filter(|id| *id > 0);
        if let Some(id) = id {
            let mut map = CACHE
                .get_or_init(Default::default)
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            if map.len() >= MAX_ENTRIES && !map.contains_key(&key) {
                map.retain(|_, (at, _)| at.elapsed() < TTL);
                if map.len() >= MAX_ENTRIES {
                    if let Some(oldest) = map
                        .iter()
                        .min_by_key(|(_, (at, _))| *at)
                        .map(|(k, _)| k.clone())
                    {
                        map.remove(&oldest);
                    }
                }
            }
            map.insert(key, (Instant::now(), id));
        }
        Ok(id)
    }

    /// Fetch the MR pipeline (latest) for `number` and map it to [`CiStatus`].
    /// GitLab exposes `GET /projects/:id/merge_requests/:iid/pipelines`.
    /// A failed read is `CiStatus::unknown()`.
    pub async fn fetch_ci_status(&self, r: &RemoteRef, number: u64) -> CiStatus {
        let latest = match self.head_pipeline(r, number, true).await {
            Ok(Some(p)) => p,
            Ok(None) => return CiStatus::none(),
            Err(_) => return CiStatus::unknown(),
        };
        ci_from_pipeline(&latest)
    }
}

fn ci_from_pipeline(latest: &Value) -> CiStatus {
    let gl_status = vstr(latest, &["status"]);
    let url = vstr_opt(latest, &["web_url"]);
    // GitLab pipeline statuses: created, waiting_for_resource, preparing,
    // pending, running, success, failed, canceled, skipped, manual, scheduled.
    let (state, passed, failed) = match gl_status.as_str() {
        "success" => ("success", 1u32, 0u32),
        "failed" | "canceled" => ("failure", 0, 1),
        "skipped" => ("success", 1, 0), // skipped counts as passing
        "created"
        | "pending"
        | "running"
        | "waiting_for_resource"
        | "preparing"
        | "manual"
        | "scheduled" => ("pending", 0, 0),
        _ => ("none", 0, 0),
    };
    CiStatus {
        state: state.to_string(),
        total: 1,
        passed,
        failed,
        url,
    }
}

/// GitLab has no native draft flag on create — the convention is a `Draft: `
/// title prefix. Strip it (and legacy `WIP: `) when rendering our own titles so
/// they stay clean; the draft flag is computed from the prefix *before* the
/// strip.
fn strip_draft_prefix(title: &str) -> &str {
    for p in ["Draft:", "WIP:"] {
        if let Some(rest) = title.strip_prefix(p) {
            return rest.trim_start();
        }
    }
    title
}

fn summary_from(v: &Value) -> PrSummary {
    let raw_title = vstr(v, &["title"]);
    let draft = raw_title.starts_with("Draft:") || raw_title.starts_with("WIP:");
    PrSummary {
        number: vu64(v, &["iid"]),
        title: strip_draft_prefix(&raw_title).to_string(),
        author: {
            let name = vstr(v, &["author", "name"]);
            if name.is_empty() {
                vstr(v, &["author", "username"])
            } else {
                name
            }
        },
        state: map_state(&vstr(v, &["state"])),
        source_branch: vstr(v, &["source_branch"]),
        target_branch: vstr(v, &["target_branch"]),
        updated_at: ts(&vstr(v, &["updated_at"])),
        created_at: super::ts_opt(&vstr(v, &["created_at"])),
        reviewer_warnings: Vec::new(),
        head_sha: super::vstr_opt(v, &["sha"]),
        // GitLab's approvals are a separate read per MR; the list shows none.
        review: None,
        draft: Some(draft),
        ci_status: None,
        labels: v
            .get("labels")
            .and_then(|l| l.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|l| l.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default(),
        url: vstr(v, &["web_url"]),
        is_mine: false,
        asks_me: false,
    }
}

/// Approvers (the approvals read is best effort: unreadable → none; GitLab
/// has no per-approver timestamp) plus the MR's requested `reviewers[]` who
/// have not approved yet, so "who is this waiting on" has an answer.
fn reviewers_from(
    mr: &Value,
    approvals: Option<&Value>,
    me: Option<&Me>,
) -> (Vec<String>, Vec<PrReviewer>) {
    let approvers: Vec<&Value> = approvals
        .map_or(&[][..], |ap| varr(ap, &["approved_by"]))
        .iter()
        .filter_map(|e| e.get("user"))
        .filter(|u| !vstr(u, &["name"]).is_empty())
        .collect();
    let row = |u: &Value, approved: bool| PrReviewer {
        name: vstr(u, &["name"]),
        approved,
        changes_requested: false,
        avatar_url: vstr_opt(u, &["avatar_url"]),
        reviewed_at: None,
        is_me: identity::is_me(me, &user_keys(u)),
    };
    let same = |a: &Value, b: &Value| {
        let id = vu64(a, &["id"]);
        (id > 0 && id == vu64(b, &["id"])) || vstr(a, &["name"]) == vstr(b, &["name"])
    };
    let mut reviewers: Vec<PrReviewer> = approvers.iter().map(|u| row(u, true)).collect();
    reviewers.extend(
        varr(mr, &["reviewers"])
            .iter()
            .filter(|u| !vstr(u, &["name"]).is_empty() && !approvers.iter().any(|a| same(a, u)))
            .map(|u| row(u, false)),
    );
    (
        approvers.iter().map(|u| vstr(u, &["name"])).collect(),
        reviewers,
    )
}

/// [`summary_from`] with `is_mine` and `asks_me` (a listed reviewer: the
/// list carries no approvals) set from the stable ids.
fn summary_for(v: &Value, me: Option<&Me>) -> PrSummary {
    let mut s = summary_from(v);
    s.is_mine = v
        .get("author")
        .is_some_and(|a| identity::is_me(me, &user_keys(a)));
    s.asks_me = varr(v, &["reviewers"])
        .iter()
        .any(|u| identity::is_me(me, &user_keys(u)));
    s
}

/// A GitLab user object's stable id: the numeric `id` (never `name`, which
/// the user can change, nor `username`, which they can rename).
pub(crate) fn user_keys(u: &Value) -> Vec<String> {
    vec![identity::num_key(vu64(u, &["id"]))]
}

/// Create-MR request body. Draft = `Draft: ` title prefix (idempotent when the
/// caller already typed one); `reviewer_ids` only when non-empty.
fn create_mr_body(req: &CreatePrReq, reviewer_ids: &[u64]) -> Value {
    let title = if req.draft == Some(true) && !req.title.starts_with("Draft:") {
        format!("Draft: {}", req.title)
    } else {
        req.title.clone()
    };
    let mut body = json!({
        "title": title,
        "description": req.description,
        "source_branch": req.source_branch,
        "target_branch": req.target_branch,
    });
    if !reviewer_ids.is_empty() {
        body["reviewer_ids"] = json!(reviewer_ids);
    }
    body
}

/// `position` of a GitLab inline discussion. A deleted line carries only
/// `old_line`, an added line only `new_line`, and an unchanged context line
/// BOTH — GitLab 400s a context-line note that has just one of them.
pub(crate) fn text_position(c: &NewPrCommentReq, path: &str, line: u32, mr: &Value) -> Value {
    let mut pos = json!({
        "position_type": "text",
        "base_sha": vstr(mr, &["diff_refs", "base_sha"]),
        "start_sha": vstr(mr, &["diff_refs", "start_sha"]),
        "head_sha": vstr(mr, &["diff_refs", "head_sha"]),
        "old_path": c.old_path.as_deref().unwrap_or(path),
        "new_path": path,
    });
    match c.side.unwrap_or_default() {
        PrCommentSide::Old => pos["old_line"] = json!(line),
        PrCommentSide::New => {
            pos["new_line"] = json!(line);
            if let Some(old) = c.old_line {
                pos["old_line"] = json!(old);
            }
        }
    }
    pos
}

/// A note this credential just wrote: the caller's own.
fn own(mut c: PrComment) -> PrComment {
    c.can_edit = true;
    c
}

fn note_to_comment(note: &Value, id_override: Option<String>) -> PrComment {
    let path = vstr_opt(note, &["position", "new_path"])
        .or_else(|| vstr_opt(note, &["position", "old_path"]));
    let pos_num = |k: &str| {
        note.get("position")
            .and_then(|p| p.get(k))
            .and_then(Value::as_u64)
            .map(|l| l as u32)
    };
    // Only `old_line` ⇒ the note sits on a deleted line.
    let (line, side) = match (pos_num("new_line"), pos_num("old_line")) {
        (Some(n), _) => (Some(n), Some(PrCommentSide::New)),
        (None, Some(o)) => (Some(o), Some(PrCommentSide::Old)),
        (None, None) => (None, None),
    };
    // Notes carry `resolvable` + `resolved` booleans; the head note's state is
    // the thread's state.
    let resolved = note
        .get("resolved")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    PrComment {
        id: id_override.unwrap_or_else(|| vu64(note, &["id"]).to_string()),
        author: vstr(note, &["author", "name"]),
        body: vstr(note, &["body"]),
        path,
        line,
        created_at: ts(&vstr(note, &["created_at"])),
        replies: Vec::new(),
        resolved,
        thread_id: None, // stamped on resolvable thread heads in get_pr
        side,
        outdated: false,
        can_edit: false,
        review_state: None,
        in_reply_to: None,
        // Filled by `Gitlab::fill_reactions` (award emoji).
        reactions: Vec::new(),
        can_react: true,
    }
}

/// [`note_to_comment`] with `can_edit` set from the note author's id, and
/// `outdated` when the note is anchored to a diff version older than the
/// MR's current head (`mr_head`, the MR's `diff_refs.head_sha`). GitLab
/// re-anchors a note whose line survives a push; one it could not carry
/// over keeps its old `position.head_sha` — pinned to today's diff it would
/// sit on an unrelated line.
fn note_for(
    note: &Value,
    id_override: Option<String>,
    me: Option<&Me>,
    mr_head: &str,
) -> PrComment {
    let mut c = note_to_comment(note, id_override);
    c.can_edit = note
        .get("author")
        .is_some_and(|a| identity::is_me(me, &user_keys(a)));
    let note_head = vstr(note, &["position", "head_sha"]);
    c.outdated =
        c.line.is_some() && !mr_head.is_empty() && !note_head.is_empty() && note_head != mr_head;
    c
}

/// `detailed_merge_status` (+ `blocking_discussions_resolved`) of an open MR
/// as merge checks: the thread rule when GitLab reports it, then the one
/// blocking reason GitLab names — or "Ready to merge". Statuses GitLab is
/// still computing (`checking`, `unchecked`, `preparing`, …) add nothing.
pub(crate) fn merge_checks_from(mr: &Value) -> Vec<otto_core::api::MergeCheck> {
    use otto_core::api::MergeCheck;
    if vstr(mr, &["state"]) != "opened" {
        return Vec::new();
    }
    let check = |key: &str, label: &str, passed: bool, detail: Option<&str>| MergeCheck {
        key: key.into(),
        label: label.into(),
        passed,
        detail: detail.map(str::to_string),
    };
    let mut out = Vec::new();
    let status = vstr(mr, &["detailed_merge_status"]);
    let threads = vbool(mr, &["blocking_discussions_resolved"])
        .or((status == "discussions_not_resolved").then_some(false));
    if let Some(ok) = threads {
        out.push(check("discussions", "All threads resolved", ok, None));
    }
    let blocked = |key: &str, label: &str, detail: Option<&str>| check(key, label, false, detail);
    match status.as_str() {
        "mergeable" => out.push(check("mergeable", "Ready to merge", true, None)),
        "not_approved" => out.push(blocked("approvals", "All required approvals given", None)),
        "ci_must_pass" => out.push(blocked("pipeline", "Pipeline succeeded", None)),
        "ci_still_running" => out.push(blocked(
            "pipeline",
            "Pipeline succeeded",
            Some("Still running"),
        )),
        "draft_status" => out.push(blocked("draft", "Not a draft", None)),
        "conflict" => out.push(blocked("conflicts", "No merge conflicts", None)),
        "need_rebase" => out.push(blocked("rebase", "Rebased onto the target branch", None)),
        "requested_changes" => out.push(blocked(
            "no_changes_requested",
            "No changes requested",
            None,
        )),
        "blocked_status" => out.push(blocked("dependencies", "No blocking merge requests", None)),
        "external_status_checks" => out.push(blocked(
            "status_checks",
            "External status checks passed",
            None,
        )),
        "jira_association_missing" => out.push(blocked("jira", "Linked to a Jira issue", None)),
        // Covered by the thread row above; still computing; or closed.
        ""
        | "discussions_not_resolved"
        | "checking"
        | "unchecked"
        | "preparing"
        | "approvals_syncing"
        | "not_open" => {}
        other => out.push(blocked(
            "mergeable",
            "Ready to merge",
            Some(other.replace('_', " ").as_str()),
        )),
    }
    out
}

#[async_trait]
impl super::GitProvider for Gitlab {
    async fn list_prs(
        &self,
        r: &RemoteRef,
        state: PrState,
        page: u32,
        per_page: u32,
    ) -> Result<super::PrPage> {
        let mut rb = self
            .req(reqwest::Method::GET, &Self::mr_path(r, ""))
            .query(&[
                ("per_page", per_page.to_string()),
                ("page", page.to_string()),
            ]);
        rb = match state {
            PrState::Open => rb.query(&[("state", "opened")]),
            PrState::Merged => rb.query(&[("state", "merged")]),
            PrState::Declined => rb.query(&[("state", "closed")]),
            PrState::All => rb,
        };
        // Through the ETag cache (a remount within the TTL makes no request).
        // GitLab answers with `x-next-page` (empty on the last page); older /
        // proxied instances only set `Link` — the cached page's `next` is
        // either one.
        let (page, me) = tokio::join!(self.http.get_cached_page(rb), self.me());
        let (body, next) = page?;
        let has_more = next.is_some();
        let v: Value = serde_json::from_str(&body)
            .map_err(|e| otto_core::Error::Upstream(format!("gitlab: bad json: {e}")))?;
        Ok(super::PrPage {
            items: varr(&v, &[])
                .iter()
                .map(|m| summary_for(m, me.as_ref()))
                .collect(),
            has_more,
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
        super::client::invalidate_scope(&format!("{}/api/v4{}", self.base, Self::mr_path(r, "")));
    }

    async fn get_pr(&self, r: &RemoteRef, number: u64) -> Result<PrDetail> {
        // The MR, its discussions, approvals and pipeline status are
        // independent reads — fetched together (≈1 forge RTT, not 4).
        //
        // Discussions: first non-system note is the thread head, rest replies.
        // For threads the exposed comment id is the DISCUSSION id so that
        // replies can target it (`in_reply_to`). An MR detail must be WHOLE, so
        // follow `Link rel="next"` rather than stopping at the first 100.
        let (mr, discussions, approvals, ci, me) = tokio::join!(
            self.http.get_cached_json(self.req(
                reqwest::Method::GET,
                &Self::mr_path(r, &format!("/{number}")),
            )),
            self.http.paginate_json_cached(
                self.req(
                    reqwest::Method::GET,
                    &Self::mr_path(r, &format!("/{number}/discussions")),
                )
                .query(&[("per_page", "100")]),
                self.http.client(),
                self.auth_header(),
            ),
            self.http.get_cached_json(self.req(
                reqwest::Method::GET,
                &Self::mr_path(r, &format!("/{number}/approvals")),
            )),
            // Best-effort CI pipeline status — never fails the MR fetch.
            self.fetch_ci_status(r, number),
            self.me(),
        );
        let (mr, discussions) = (mr?, discussions?);
        let me = me.as_ref();
        let mr_head = vstr(&mr, &["diff_refs", "head_sha"]);
        let mut comments: Vec<PrComment> = Vec::new();
        // Per comment: its notes' ids (head first) — for the award reads.
        let mut note_ids: Vec<Vec<u64>> = Vec::new();
        for d in &discussions {
            let disc_id = vstr(d, &["id"]);
            let notes: Vec<&Value> = varr(d, &["notes"])
                .iter()
                .filter(|n| !n.get("system").and_then(Value::as_bool).unwrap_or(false))
                .collect();
            let Some(first) = notes.first() else { continue };
            let mut head = note_for(first, Some(disc_id.clone()), me, &mr_head);
            // Resolve targets the discussion; only resolvable threads get one.
            if first
                .get("resolvable")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                head.thread_id = Some(disc_id);
            }
            for reply in &notes[1..] {
                head.replies.push(note_for(reply, None, me, &mr_head));
            }
            comments.push(head);
            note_ids.push(notes.iter().map(|n| vu64(n, &["id"])).collect());
        }
        self.fill_reactions(r, number, &mut comments, &note_ids, me)
            .await;

        let (approved_by, reviewers) = reviewers_from(&mr, approvals.as_ref().ok(), me);

        let mergeable = match vstr(&mr, &["merge_status"]).as_str() {
            "can_be_merged" => Some(true),
            "cannot_be_merged" => Some(false),
            _ => None,
        };

        let mut summary = summary_for(&mr, me);
        summary.ci_status = Some(ci.state.clone());

        Ok(PrDetail {
            summary,
            description_md: vstr(&mr, &["description"]),
            comments,
            approved_by,
            reviewers,
            mergeable,
            reactions_supported: true,
            merge_checks: merge_checks_from(&mr),
            task_count: None,
        })
    }

    async fn get_pr_readiness(&self, r: &RemoteRef, number: u64) -> Result<PrDetail> {
        let (mr, approvals, ci, me) = tokio::join!(
            self.http.get_cached_json(self.req(
                reqwest::Method::GET,
                &Self::mr_path(r, &format!("/{number}")),
            )),
            self.http.get_cached_json(self.req(
                reqwest::Method::GET,
                &Self::mr_path(r, &format!("/{number}/approvals")),
            )),
            self.fetch_ci_status(r, number),
            self.me(),
        );
        let mr = mr?;
        let me = me.as_ref();
        let (approved_by, reviewers) = reviewers_from(&mr, approvals.as_ref().ok(), me);
        let mergeable = match vstr(&mr, &["merge_status"]).as_str() {
            "can_be_merged" => Some(true),
            "cannot_be_merged" => Some(false),
            _ => None,
        };
        let mut summary = summary_for(&mr, me);
        summary.ci_status = Some(ci.state.clone());
        Ok(PrDetail {
            summary,
            description_md: vstr(&mr, &["description"]),
            comments: Vec::new(),
            approved_by,
            reviewers,
            mergeable,
            reactions_supported: true,
            merge_checks: merge_checks_from(&mr),
            task_count: None,
        })
    }

    async fn get_pr_diff(&self, r: &RemoteRef, number: u64) -> Result<DiffResp> {
        let v = self
            .http
            .get_cached_json(self.req(
                reqwest::Method::GET,
                &Self::mr_path(r, &format!("/{number}/changes")),
            ))
            .await?;
        crate::local::off_runtime(usize::MAX, move || {
            let mut files = Vec::new();
            for ch in varr(&v, &["changes"]) {
                let new_path = vstr(ch, &["new_path"]);
                let old_path = vstr(ch, &["old_path"]);
                let renamed = ch
                    .get("renamed_file")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                    || (old_path != new_path && !old_path.is_empty());
                let diff_text = vstr(ch, &["diff"]);
                let is_binary = diff_text.is_empty()
                    || diff_text.starts_with("Binary files")
                    || diff_text.contains("GIT binary patch");
                let hunks = if is_binary {
                    Vec::new()
                } else {
                    crate::parse::parse_hunks(&diff_text)
                };
                let flag = |k: &str| ch.get(k).and_then(Value::as_bool).unwrap_or(false);
                let status = if flag("new_file") {
                    FileChangeStatus::Added
                } else if flag("deleted_file") {
                    FileChangeStatus::Deleted
                } else if renamed {
                    FileChangeStatus::Renamed
                } else {
                    FileChangeStatus::Modified
                };
                let mut file = FileDiff {
                    fingerprint: String::new(),
                    path: new_path,
                    old_path: if renamed { Some(old_path) } else { None },
                    is_binary: is_binary && !diff_text.is_empty(),
                    hunks,
                    too_large: None,
                    hunks_omitted: None,
                    added: None,
                    deleted: None,
                    status: Some(status),
                    language: None,
                };
                crate::parse::fill_counts(&mut file);
                files.push(file);
            }
            // GitLab has no patch-free stat API for an MR (`/diffs` pages still
            // carry every patch), but `/changes` is already bounded server-side:
            // past its file/line limits it sets `overflow` and omits the rest —
            // say so instead of passing the cut list off as the whole MR.
            let mut resp = DiffResp {
                files,
                truncated: (vbool(&v, &["overflow"]) == Some(true)).then_some(true),
                ..Default::default()
            };
            crate::parse::fill_totals(&mut resp);
            resp
        })
        .await
    }

    async fn create_pr(&self, r: &RemoteRef, req: &CreatePrReq) -> Result<PrSummary> {
        // GitLab takes reviewers as ids on the create call — resolve all
        // usernames concurrently (cached); names that don't resolve become
        // warnings on the response, they never block the MR.
        let names = req.reviewers.as_deref().unwrap_or_default();
        let resolved = futures_util::future::join_all(
            names
                .iter()
                .map(|name| async move { (name, self.resolve_user_id(name).await) }),
        )
        .await;
        let mut reviewer_ids: Vec<u64> = Vec::with_capacity(names.len());
        let mut warnings: Vec<String> = Vec::new();
        for (name, res) in resolved {
            match res {
                Ok(Some(id)) => reviewer_ids.push(id),
                Ok(None) => {
                    warnings.push(format!("could not request reviewer {name}: no such user"))
                }
                Err(e) => warnings.push(format!("could not request reviewer {name}: {e}")),
            }
        }
        let v = self
            .http
            .json(
                self.req(reqwest::Method::POST, &Self::mr_path(r, ""))
                    .json(&create_mr_body(req, &reviewer_ids)),
            )
            .await?;
        let mut summary = summary_from(&v);
        // Opened with this credential: the author is the caller.
        summary.is_mine = true;
        summary.reviewer_warnings = warnings;
        Ok(summary)
    }

    async fn update_pr(&self, r: &RemoteRef, number: u64, req: &UpdatePrReq) -> Result<()> {
        let mut body = serde_json::Map::new();
        if let Some(t) = &req.title {
            body.insert("title".into(), json!(t));
        }
        if let Some(d) = &req.description {
            body.insert("description".into(), json!(d));
        }
        if body.is_empty() {
            return Ok(());
        }
        self.http
            .ok(self
                .req(
                    reqwest::Method::PUT,
                    &Self::mr_path(r, &format!("/{number}")),
                )
                .json(&Value::Object(body)))
            .await
    }

    async fn comment(&self, r: &RemoteRef, number: u64, c: &NewPrCommentReq) -> Result<PrComment> {
        // Reply to an existing discussion (id = discussion id, as exposed by get_pr).
        if let Some(disc_id) = &c.in_reply_to {
            let disc_id = Self::discussion_id(disc_id)?;
            let v = self
                .http
                .json(
                    self.req(
                        reqwest::Method::POST,
                        &Self::mr_path(r, &format!("/{number}/discussions/{disc_id}/notes")),
                    )
                    .json(&json!({ "body": c.body })),
                )
                .await?;
            return Ok(own(note_to_comment(&v, None)));
        }
        // Inline comment → discussion with a text position (needs diff_refs).
        if let (Some(path), Some(line)) = (&c.path, c.line) {
            let mr = self
                .http
                .json(self.req(
                    reqwest::Method::GET,
                    &Self::mr_path(r, &format!("/{number}")),
                ))
                .await?;
            // The author pushed while the reviewer typed: line 40 of the diff
            // they read is not line 40 of today's — refuse, never mis-anchor.
            if let Some(sha) = c.commit_id.as_deref().filter(|s| !s.trim().is_empty()) {
                super::check_head(
                    mr.pointer("/diff_refs/head_sha").and_then(Value::as_str),
                    sha,
                )?;
            }
            let v = self
                .http
                .json(
                    self.req(
                        reqwest::Method::POST,
                        &Self::mr_path(r, &format!("/{number}/discussions")),
                    )
                    .json(&json!({
                        "body": c.body,
                        "position": text_position(c, path, line, &mr),
                    })),
                )
                .await?;
            let disc_id = vstr_opt(&v, &["id"]);
            let note = varr(&v, &["notes"]).first().cloned().unwrap_or(v.clone());
            return Ok(own(note_to_comment(&note, disc_id)));
        }
        // General note; a file comment (path, no line) names its file.
        let body = match c.path.as_deref().filter(|p| !p.is_empty()) {
            Some(p) => format!("`{p}`\n\n{}", c.body),
            None => c.body.clone(),
        };
        let v = self
            .http
            .json(
                self.req(
                    reqwest::Method::POST,
                    &Self::mr_path(r, &format!("/{number}/notes")),
                )
                .json(&json!({ "body": body })),
            )
            .await?;
        Ok(own(note_to_comment(&v, None)))
    }

    /// `PUT …/merge_requests/{iid}/notes/{note_id}` — the MR notes API covers
    /// discussion notes too. A thread head keeps its discussion id as `id`.
    async fn edit_comment(
        &self,
        r: &RemoteRef,
        number: u64,
        comment_id: &str,
        body: &str,
    ) -> Result<PrComment> {
        let note = self.note_id(r, number, comment_id).await?;
        let v = self
            .http
            .json(
                self.req(
                    reqwest::Method::PUT,
                    &Self::mr_path(r, &format!("/{number}/notes/{note}")),
                )
                .json(&json!({ "body": body })),
            )
            .await?;
        let keep_id = (comment_id.parse::<u64>().is_err()).then(|| comment_id.to_string());
        Ok(own(note_to_comment(&v, keep_id)))
    }

    /// The MR's `diff_refs`: `base_sha` is already the merge base, so the
    /// diff is the plain `base_sha..head_sha`. (GitLab's MR diff API has no
    /// documented whitespace switch — the web UI's `w=1` is not REST.)
    async fn pr_diff_target(
        &self,
        r: &RemoteRef,
        number: u64,
    ) -> Result<Option<crate::local::DiffTarget>> {
        let mr = self
            .http
            .get_cached_json(self.req(
                reqwest::Method::GET,
                &Self::mr_path(r, &format!("/{number}")),
            ))
            .await?;
        let base = vstr(&mr, &["diff_refs", "base_sha"]);
        let head = vstr(&mr, &["diff_refs", "head_sha"]);
        Ok((!base.is_empty() && !head.is_empty())
            .then_some(crate::local::DiffTarget::Range(base, head)))
    }

    /// Award emoji on the note — see [`reactions`].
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

    /// `DELETE …/merge_requests/{iid}/notes/{note_id}`.
    async fn delete_comment(&self, r: &RemoteRef, number: u64, comment_id: &str) -> Result<()> {
        let note = self.note_id(r, number, comment_id).await?;
        self.http
            .ok(self.req(
                reqwest::Method::DELETE,
                &Self::mr_path(r, &format!("/{number}/notes/{note}")),
            ))
            .await
    }

    /// `PUT .../discussions/{disc_id}?resolved=` toggles the whole thread.
    /// `thread_id` is the discussion id (the head comment's exposed id).
    async fn resolve_pr_thread(
        &self,
        r: &RemoteRef,
        number: u64,
        thread_id: &str,
        resolved: bool,
    ) -> Result<()> {
        let thread_id = Self::discussion_id(thread_id)?;
        self.http
            .ok(self
                .req(
                    reqwest::Method::PUT,
                    &Self::mr_path(r, &format!("/{number}/discussions/{thread_id}")),
                )
                .query(&[("resolved", if resolved { "true" } else { "false" })]))
            .await
    }

    async fn approve(&self, r: &RemoteRef, number: u64) -> Result<()> {
        self.approve_pinned(r, number, None).await
    }

    /// GitLab refuses (409 "SHA does not match HEAD") an approval whose `sha`
    /// is no longer the MR head.
    async fn approve_pinned(&self, r: &RemoteRef, number: u64, pin: Option<&str>) -> Result<()> {
        let rb = self.req(
            reqwest::Method::POST,
            &Self::mr_path(r, &format!("/{number}/approve")),
        );
        let rb = match pin.map(str::trim).filter(|s| !s.is_empty()) {
            Some(sha) => rb.json(&json!({ "sha": sha })),
            None => rb,
        };
        self.http.ok(rb).await.map_err(super::pinned_merge_err)
    }

    /// `POST …/unapprove` withdraws the bound account's approval. (GitLab's
    /// "request changes" here is a plain note — there is no state to
    /// withdraw, so `withdraw_request_changes` stays unsupported.)
    async fn unapprove(&self, r: &RemoteRef, number: u64) -> Result<()> {
        self.http
            .ok(self.req(
                reqwest::Method::POST,
                &Self::mr_path(r, &format!("/{number}/unapprove")),
            ))
            .await
    }

    async fn merge(
        &self,
        r: &RemoteRef,
        number: u64,
        strategy: MergeStrategy,
        delete_source_branch: bool,
    ) -> Result<()> {
        self.merge_pinned(r, number, strategy, delete_source_branch, None)
            .await
    }

    /// GitLab takes the pin natively: `sha` in the merge body makes the forge
    /// refuse (409 "SHA does not match HEAD of source branch") when the MR's
    /// head moved — atomic, unlike a read-then-merge.
    async fn merge_pinned(
        &self,
        r: &RemoteRef,
        number: u64,
        strategy: MergeStrategy,
        delete_source_branch: bool,
        expected_head_sha: Option<&str>,
    ) -> Result<()> {
        let pin = expected_head_sha.map(str::trim).filter(|s| !s.is_empty());
        // The `sha` the merge call is pinned to (None ⇒ unpinned).
        let mut merge_sha = pin.map(str::to_string);
        if strategy == MergeStrategy::Rebase {
            // A rebase REWRITES the head, so the reviewed sha would always miss
            // afterwards: check it before rebasing — on an UNCACHED read (the
            // 15 s ETag cache would let a push from seconds ago through, and
            // the rebase would then merge commits nobody reviewed; S2-306).
            if let Some(want) = pin {
                let mr = self.mr_uncached(r, number).await?;
                super::check_head(vstr_opt(&mr, &["sha"]).as_deref(), want)?;
            }
            // Rebase the source branch (async on GitLab's side) and wait for
            // it to finish, then pin the merge to the head the rebase produced
            // — a push landing between the two is refused by the forge.
            self.http
                .ok(self.req(
                    reqwest::Method::PUT,
                    &Self::mr_path(r, &format!("/{number}/rebase")),
                ))
                .await?;
            let rebased = self.wait_for_rebase(r, number).await?;
            if pin.is_some() {
                merge_sha = rebased;
            }
        }
        self.http
            .ok(self
                .req(
                    reqwest::Method::PUT,
                    &Self::mr_path(r, &format!("/{number}/merge")),
                )
                .json(&{
                    let mut body = merge_body(strategy, delete_source_branch);
                    if let Some(sha) = merge_sha.as_deref() {
                        body["sha"] = serde_json::json!(sha);
                    }
                    body
                }))
            .await
            .map_err(super::pinned_merge_err)
    }

    async fn decline(&self, r: &RemoteRef, number: u64) -> Result<()> {
        self.http
            .ok(self
                .req(
                    reqwest::Method::PUT,
                    &Self::mr_path(r, &format!("/{number}")),
                )
                .json(&json!({ "state_event": "close" })))
            .await
    }

    async fn request_changes(&self, r: &RemoteRef, number: u64, body: Option<&str>) -> Result<()> {
        let b = body.unwrap_or("Changes requested.");
        self.http
            .ok(self
                .req(
                    reqwest::Method::POST,
                    &Self::mr_path(r, &format!("/{number}/notes")),
                )
                .json(&json!({ "body": b })))
            .await
    }

    async fn list_pr_commits(&self, r: &RemoteRef, number: u64) -> Result<Vec<PrCommit>> {
        // Every page (`Link rel="next"`): an MR past 100 commits lost the rest.
        let v = self
            .http
            .paginate_json_cached(
                self.req(
                    reqwest::Method::GET,
                    &Self::mr_path(r, &format!("/{number}/commits")),
                )
                .query(&[("per_page", "100")]),
                self.http.client(),
                self.auth_header(),
            )
            .await?;
        let commits = v
            .iter()
            .map(|c| {
                let sha = vstr(c, &["id"]);
                let short_sha = vstr(c, &["short_id"]);
                let subject = vstr(c, &["title"]);
                let author = vstr(c, &["author_name"]);
                let date = super::ts(&vstr(c, &["created_at"]));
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

    /// Project members (direct + inherited) — the set GitLab accepts as MR
    /// reviewers. `query` filters server-side; we filter again locally for the
    /// cached/empty-query path.
    async fn list_collaborators(
        &self,
        r: &RemoteRef,
        q: &str,
    ) -> Result<Vec<otto_core::api::Collaborator>> {
        let mut path = format!("/projects/{}/members/all?per_page=100", Self::project_id(r));
        if !q.is_empty() {
            path.push_str(&format!("&query={}", percent_encode_query(q)));
        }
        // Every page: the picker always asks with an empty query and filters
        // locally, so member #101+ could never be found as a reviewer.
        let v = self
            .http
            .paginate_json_cached(
                self.req(reqwest::Method::GET, &path),
                self.http.client(),
                self.auth_header(),
            )
            .await?;
        Ok(v.iter().map(member_to_collaborator).collect())
    }

    /// `GET /user` with the bound token: proves authentication. GitLab exposes
    /// no scopes header on this call — scopes stay empty.
    /// `GET /user` proves the token; its scopes come from the PAT
    /// introspection (best effort — an OAuth token has none to read).
    async fn verify_token(&self) -> Result<super::TokenCheck> {
        let (v, pat) = tokio::join!(
            self.http.json(self.req(reqwest::Method::GET, "/user")),
            self.http
                .json(self.req(reqwest::Method::GET, "/personal_access_tokens/self")),
        );
        let scopes = pat.map_or_else(
            |_| Vec::new(),
            |p| {
                varr(&p, &["scopes"])
                    .iter()
                    .filter_map(|s| s.as_str().map(str::to_string))
                    .collect()
            },
        );
        Ok(super::TokenCheck {
            login: vstr(&v?, &["username"]),
            warning: super::write_scope_warning(
                otto_core::domain::GitProviderKind::Gitlab,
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
            let visibility = vstr(v, &["visibility"]);
            RemoteRepoSummary {
                full_name: vstr(v, &["path_with_namespace"]),
                name: {
                    let n = vstr(v, &["name"]);
                    if n.is_empty() {
                        vstr(v, &["path"])
                    } else {
                        n
                    }
                },
                clone_url: vstr(v, &["http_url_to_repo"]),
                ssh_url: vstr(v, &["ssh_url_to_repo"]),
                description: vstr(v, &["description"]),
                private: visibility != "public",
                updated_at: vstr(v, &["last_activity_at"]),
            }
        }

        let encoded_ns = urlencoding::encode(namespace).into_owned();
        let mut base_path =
            format!("/groups/{encoded_ns}/projects?per_page=50&order_by=last_activity_at&include_subgroups=true");
        if let Some(q) = query {
            if !q.is_empty() {
                base_path.push_str(&format!("&search={}", percent_encode_query(q)));
            }
        }
        match self
            .http
            .json(self.req(reqwest::Method::GET, &base_path))
            .await
        {
            Ok(v) => Ok(varr(&v, &[]).iter().map(repo_from).collect()),
            // Only a 404 means "not a group": a rate limit is not a missing user.
            Err(otto_core::Error::NotFound(_)) => {
                let mut user_path = format!("/users/{encoded_ns}/projects?per_page=50");
                if let Some(q) = query {
                    if !q.is_empty() {
                        user_path.push_str(&format!("&search={}", percent_encode_query(q)));
                    }
                }
                let v = self
                    .http
                    .json(self.req(reqwest::Method::GET, &user_path))
                    .await?;
                Ok(varr(&v, &[]).iter().map(repo_from).collect())
            }
            Err(e) => Err(e),
        }
    }

    async fn pr_diff_meta(&self, r: &RemoteRef, number: u64) -> Result<super::PrDiffMeta> {
        let mr = self
            .http
            .get_cached_json(self.req(
                reqwest::Method::GET,
                &Self::mr_path(r, &format!("/{number}")),
            ))
            .await?;
        Ok(super::PrDiffMeta {
            head_sha: vstr_opt(&mr, &["diff_refs", "head_sha"]).or_else(|| vstr_opt(&mr, &["sha"])),
            base_sha: vstr_opt(&mr, &["diff_refs", "base_sha"]),
            total_files: mr
                .get("changes_count")
                .and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse::<u64>().ok())),
        })
    }

    async fn ci_status(&self, r: &RemoteRef, number: u64) -> CiStatus {
        self.fetch_ci_status(r, number).await
    }

    /// Jobs of the MR head's pipeline — GitLab's per-check unit — every page,
    /// plus its bridges (downstream / child pipelines). An MR with no pipeline
    /// for its head yields no rows rather than an error.
    async fn list_checks(&self, r: &RemoteRef, number: u64) -> Result<Vec<PrCheck>> {
        let Some(pipeline_id) = self
            .head_pipeline(r, number, false)
            .await?
            .map(|p| vu64(&p, &["id"]))
            .filter(|id| *id > 0)
        else {
            return Ok(Vec::new());
        };
        let rows = |kind: &str| {
            let path = format!(
                "/projects/{}/pipelines/{pipeline_id}/{kind}",
                Self::project_id(r)
            );
            self.http.paginate_json(
                self.req(reqwest::Method::GET, &path)
                    .query(&[("per_page", "100")]),
                self.http.client(),
                self.auth_header(),
            )
        };
        // A failing job on page 2 used to read green.
        let (jobs, bridges) = tokio::try_join!(rows("jobs"), rows("bridges"))?;
        Ok(checks_from_jobs(&Value::Array([jobs, bridges].concat())))
    }

    /// Coherent single-head snapshot of GitLab MR pipeline jobs, aggregate CI,
    /// live head/base/merge-result SHAs, and merge requirements (OT-14.18 / OT-14.19).
    async fn pr_checks_snapshot(
        &self,
        r: &RemoteRef,
        number: u64,
    ) -> Result<super::PrChecksSnapshot> {
        let mr = self
            .http
            .json(self.req(
                reqwest::Method::GET,
                &Self::mr_path(r, &format!("/{number}")),
            ))
            .await?;
        let head_sha =
            vstr_opt(&mr, &["diff_refs", "head_sha"]).or_else(|| vstr_opt(&mr, &["sha"]));
        let base_sha = vstr_opt(&mr, &["diff_refs", "base_sha"]);
        let merge_commit_sha = vstr_opt(&mr, &["merge_commit_sha"]);
        let merge_checks = merge_checks_from(&mr);
        let pipeline = self.head_pipeline(r, number, false).await?;
        let (checks, ci, tested_sha, ci_ref) = if let Some(p) = pipeline {
            let pid = vu64(&p, &["id"]);
            let p_sha = vstr_opt(&p, &["sha"]).or_else(|| head_sha.clone());
            let p_ref = vstr_opt(&p, &["ref"]);
            let rows = if pid > 0 {
                let fetch = |kind: &str| {
                    let path = format!("/projects/{}/pipelines/{pid}/{kind}", Self::project_id(r));
                    self.http.paginate_json(
                        self.req(reqwest::Method::GET, &path)
                            .query(&[("per_page", "100")]),
                        self.http.client(),
                        self.auth_header(),
                    )
                };
                let (jobs, bridges) = tokio::try_join!(fetch("jobs"), fetch("bridges"))?;
                checks_from_jobs(&Value::Array([jobs, bridges].concat()))
            } else {
                Vec::new()
            };
            let ci = ci_from_pipeline(&p);
            (rows, ci, p_sha, p_ref)
        } else {
            (Vec::new(), CiStatus::none(), head_sha.clone(), None)
        };
        Ok(super::PrChecksSnapshot {
            ci,
            checks,
            head_sha,
            base_sha,
            tested_sha,
            ci_ref,
            merge_commit_sha,
            merge_checks,
        })
    }

    /// GitLab exposes the current PAT via `GET /personal_access_tokens/self`,
    /// whose `expires_at` is a `YYYY-MM-DD` date (or null = never expires).
    /// We treat the date as end-of-day UTC. Tokens that don't expire ⇒ `None`.
    async fn token_expiry(&self) -> Result<Option<DateTime<Utc>>> {
        let v = self
            .http
            .json(self.req(reqwest::Method::GET, "/personal_access_tokens/self"))
            .await?;
        Ok(vstr_opt(&v, &["expires_at"]).and_then(|s| parse_gitlab_expiry(&s)))
    }
}

impl Gitlab {
    /// The newest pipeline of the MR's HEAD commit (its `sha`). The newest
    /// pipeline overall may be the previous head's (`[skip ci]`, a `rules:`
    /// miss, the seconds before GitLab creates one): green for unbuilt code.
    async fn head_pipeline(
        &self,
        r: &RemoteRef,
        number: u64,
        cached: bool,
    ) -> Result<Option<Value>> {
        let get = |tail: String| {
            let rb = self.req(reqwest::Method::GET, &Self::mr_path(r, &tail));
            async move {
                if cached {
                    self.http.get_cached_json(rb).await
                } else {
                    self.http.json(rb).await
                }
            }
        };
        let (mr, list) = tokio::try_join!(
            get(format!("/{number}")),
            get(format!("/{number}/pipelines?per_page=20"))
        )?;
        let head = vstr(&mr, &["sha"]);
        Ok(varr(&list, &[])
            .iter()
            .find(|p| !head.is_empty() && vstr(p, &["sha"]) == head)
            .cloned())
    }
}

/// One project-member row → common DTO (`username` is the requestable handle).
fn member_to_collaborator(v: &Value) -> otto_core::api::Collaborator {
    let username = vstr(v, &["username"]);
    let name = vstr(v, &["name"]);
    otto_core::api::Collaborator {
        display_name: if name.is_empty() {
            username.clone()
        } else {
            name
        },
        name: username,
    }
}

/// Parse GitLab's `expires_at` (`YYYY-MM-DD` date, occasionally full RFC3339).
/// A bare date is interpreted as 23:59:59 UTC on that day so we don't warn a
/// day early.
fn parse_gitlab_expiry(s: &str) -> Option<DateTime<Utc>> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Some(dt.with_timezone(&Utc));
    }
    if let Ok(date) = chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        let ndt = date.and_hms_opt(23, 59, 59)?;
        return Some(DateTime::<Utc>::from_naive_utc_and_offset(ndt, Utc));
    }
    None
}

/// Parse a small inline pipeline-list JSON fixture into a CiStatus aggregate.
/// Used by unit tests; not part of the public API.
#[cfg(test)]
fn parse_pipeline_fixture(json_str: &str) -> crate::types::CiStatus {
    let v: serde_json::Value = serde_json::from_str(json_str).unwrap_or_default();
    let pipelines = varr(&v, &[]);
    let Some(latest) = pipelines.first() else {
        return crate::types::CiStatus::none();
    };
    let gl_status = vstr(latest, &["status"]);
    let url = vstr_opt(latest, &["web_url"]);
    let (state, passed, failed) = match gl_status.as_str() {
        "success" => ("success", 1u32, 0u32),
        "failed" | "canceled" => ("failure", 0, 1),
        "skipped" => ("success", 1, 0),
        "created"
        | "pending"
        | "running"
        | "waiting_for_resource"
        | "preparing"
        | "manual"
        | "scheduled" => ("pending", 0, 0),
        _ => ("none", 0, 0),
    };
    crate::types::CiStatus {
        state: state.to_string(),
        total: 1,
        passed,
        failed,
        url,
    }
}

use super::PrCheck;

/// Pipeline `jobs[]` → one [`PrCheck`] per job. GitLab job statuses:
/// `success` → success, `failed` with `allow_failure` → neutral, `failed`/
/// `canceled` → failure, `skipped`/`manual` → skipped, everything still
/// queued or running (`created`, `pending`, `running`,
/// `waiting_for_resource`, `preparing`, `scheduled`) → pending.
pub(crate) fn checks_from_jobs(v: &Value) -> Vec<PrCheck> {
    varr(v, &[])
        .iter()
        .map(|job| {
            let state = match vstr(job, &["status"]).as_str() {
                "success" => "success",
                // `allow_failure: true`: GitLab says "passed with warnings".
                "failed" if job.get("allow_failure") == Some(&Value::Bool(true)) => "neutral",
                "failed" | "canceled" => "failure",
                // An optional manual job never runs on its own.
                "skipped" | "manual" => "skipped",
                _ => "pending",
            };
            PrCheck {
                name: vstr(job, &["name"]),
                state: state.to_string(),
                url: vstr_opt(job, &["web_url"]),
                started_at: vstr_opt(job, &["started_at"]),
                completed_at: vstr_opt(job, &["finished_at"]),
                target_sha: None,
            }
        })
        .collect()
}

/// Merge-request merge body. GitLab takes the source-branch deletion as a flag
/// on the merge itself, so this stays a pure function the tests can assert on.
pub(crate) fn merge_body(strategy: MergeStrategy, delete_source_branch: bool) -> Value {
    json!({
        "squash": strategy == MergeStrategy::Squash,
        "should_remove_source_branch": delete_source_branch,
    })
}

#[cfg(test)]
mod tests {
    use super::{
        create_mr_body, member_to_collaborator, note_to_comment, parse_gitlab_expiry,
        parse_pipeline_fixture, strip_draft_prefix, summary_from, Gitlab,
    };

    /// G-351: a self-hosted base typed with `/api/v4` is not doubled.
    #[test]
    fn api_base_with_api_v4_is_not_doubled() {
        for base in ["https://x/api/v4/", "https://x/api/v4", "https://x/"] {
            let g = Gitlab::new("t".into(), Some(base.into()));
            let req = g.req(reqwest::Method::GET, "/user").build().unwrap();
            assert_eq!(req.url().as_str(), "https://x/api/v4/user", "{base}");
        }
    }

    /// S2-312: only a hex discussion id reaches the API path.
    #[test]
    fn discussion_ids_are_hex_only() {
        let id = "6a9c1750b37d513a43987b574953fceb50b03ce7";
        assert_eq!(Gitlab::discussion_id(id).unwrap(), id);
        for bad in [
            "",
            "../../../users",
            "abc?x=1",
            "abc/def",
            "zz",
            &"a".repeat(65),
        ] {
            assert!(Gitlab::discussion_id(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn note_resolved_flag_maps() {
        let n = note_to_comment(
            &json!({"id": 5, "author": {"name": "Ada"}, "body": "b",
                    "created_at": "2026-01-01T00:00:00Z",
                    "resolvable": true, "resolved": true}),
            Some("disc-1".into()),
        );
        assert!(n.resolved);
        assert_eq!(n.id, "disc-1");
        let open = note_to_comment(
            &json!({"id": 6, "author": {"name": "Ada"}, "body": "b",
                    "created_at": "2026-01-01T00:00:00Z", "resolvable": true}),
            None,
        );
        assert!(!open.resolved);
    }
    use chrono::{Datelike, Timelike};
    use otto_core::api::CreatePrReq;
    use serde_json::json;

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
    fn draft_becomes_title_prefix() {
        assert_eq!(
            create_mr_body(&req(Some(true)), &[])["title"],
            json!("Draft: t")
        );
        assert_eq!(create_mr_body(&req(None), &[])["title"], json!("t"));
        assert_eq!(create_mr_body(&req(Some(false)), &[])["title"], json!("t"));
        // Idempotent when the caller already typed the prefix.
        let mut r = req(Some(true));
        r.title = "Draft: t".into();
        assert_eq!(create_mr_body(&r, &[])["title"], json!("Draft: t"));
    }

    #[test]
    fn reviewer_ids_only_when_non_empty() {
        assert!(create_mr_body(&req(None), &[])
            .get("reviewer_ids")
            .is_none());
        assert_eq!(
            create_mr_body(&req(None), &[5, 7])["reviewer_ids"],
            json!([5, 7])
        );
    }

    #[test]
    fn draft_prefix_is_stripped_on_read() {
        assert_eq!(strip_draft_prefix("Draft: hello"), "hello");
        assert_eq!(strip_draft_prefix("WIP: hello"), "hello");
        assert_eq!(strip_draft_prefix("plain"), "plain");
        let s = summary_from(&json!({"iid": 3, "title": "Draft: clean me", "state": "opened"}));
        assert_eq!(s.draft, Some(true));
        assert_eq!(s.title, "clean me");
        let s2 = summary_from(&json!({"iid": 4, "title": "regular", "state": "opened"}));
        assert_eq!(s2.draft, Some(false));
        assert_eq!(s2.title, "regular");
    }

    #[test]
    fn member_mapping() {
        let c = member_to_collaborator(&json!({"username": "ada", "name": "Ada L"}));
        assert_eq!(c.name, "ada");
        assert_eq!(c.display_name, "Ada L");
    }

    #[test]
    fn bare_date_is_end_of_day_utc() {
        let dt = parse_gitlab_expiry("2024-12-31").expect("parsed");
        assert_eq!(dt.year(), 2024);
        assert_eq!(dt.month(), 12);
        assert_eq!(dt.day(), 31);
        assert_eq!(dt.hour(), 23);
        assert_eq!(dt.minute(), 59);
    }

    #[test]
    fn rfc3339_passes_through() {
        let dt = parse_gitlab_expiry("2025-03-10T10:00:00Z").expect("parsed");
        assert_eq!(dt.day(), 10);
        assert_eq!(dt.hour(), 10);
    }

    #[test]
    fn empty_or_garbage_is_none() {
        assert!(parse_gitlab_expiry("").is_none());
        assert!(parse_gitlab_expiry("nope").is_none());
    }

    // --- CI pipeline aggregation tests (inline JSON fixtures) -----------------

    #[test]
    fn pipeline_success() {
        let fixture = r#"[{"status":"success","web_url":"https://gitlab.example.com/pipe/1"}]"#;
        let ci = parse_pipeline_fixture(fixture);
        assert_eq!(ci.state, "success");
        assert_eq!(ci.passed, 1);
        assert!(ci.url.is_some());
    }

    #[test]
    fn pipeline_failed() {
        let fixture = r#"[{"status":"failed","web_url":null}]"#;
        let ci = parse_pipeline_fixture(fixture);
        assert_eq!(ci.state, "failure");
        assert_eq!(ci.failed, 1);
    }

    #[test]
    fn pipeline_pending() {
        let fixture = r#"[{"status":"running","web_url":null}]"#;
        let ci = parse_pipeline_fixture(fixture);
        assert_eq!(ci.state, "pending");
    }

    #[test]
    fn pipeline_empty_is_none() {
        let ci = parse_pipeline_fixture(r#"[]"#);
        assert_eq!(ci.state, "none");
    }

    // --- per-check rows (merge modal) ---------------------------------------

    #[test]
    fn checks_rows_from_jobs() {
        let v: serde_json::Value = serde_json::from_str(
            r#"[
                {"name":"build","status":"success","web_url":"https://gl.example.com/j/1",
                 "started_at":"2026-01-01T00:00:00Z","finished_at":"2026-01-01T00:02:00Z"},
                {"name":"lint","status":"failed","web_url":null},
                {"name":"lint-opt","status":"failed","allow_failure":true,"web_url":null},
                {"name":"deploy","status":"manual","web_url":null},
                {"name":"docs","status":"skipped","web_url":null},
                {"name":"e2e","status":"running","web_url":null}
            ]"#,
        )
        .unwrap();
        let rows = super::checks_from_jobs(&v);
        let got: Vec<(&str, &str)> = rows
            .iter()
            .map(|c| (c.name.as_str(), c.state.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("build", "success"),
                ("lint", "failure"),
                ("lint-opt", "neutral"),
                ("deploy", "skipped"),
                ("docs", "skipped"),
                ("e2e", "pending"),
            ]
        );
        assert_eq!(rows[0].url.as_deref(), Some("https://gl.example.com/j/1"));
        assert_eq!(
            rows[0].completed_at.as_deref(),
            Some("2026-01-01T00:02:00Z")
        );
    }

    #[test]
    fn merge_body_carries_delete_flag() {
        use otto_core::api::MergeStrategy;
        let b = super::merge_body(MergeStrategy::Squash, true);
        assert_eq!(b["squash"], true);
        assert_eq!(b["should_remove_source_branch"], true);
        let b = super::merge_body(MergeStrategy::Merge, false);
        assert_eq!(b["squash"], false);
        assert_eq!(b["should_remove_source_branch"], false);
    }

    #[test]
    fn text_position_preserves_deletion_addition_context_and_old_path() {
        use super::text_position;
        use otto_core::api::{NewPrCommentReq, PrCommentSide};
        use serde_json::json;
        let mr = json!({
            "diff_refs": {
                "base_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "start_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "head_sha": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            }
        });
        let del = NewPrCommentReq {
            body: "removed guard".into(),
            path: Some("src/auth.rs".into()),
            line: Some(11),
            in_reply_to: None,
            side: Some(PrCommentSide::Old),
            old_line: Some(11),
            commit_id: Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into()),
            old_path: Some("src/old_auth.rs".into()),
        };
        let add = NewPrCommentReq {
            body: "added branch".into(),
            path: Some("src/auth.rs".into()),
            line: Some(11),
            in_reply_to: None,
            side: Some(PrCommentSide::New),
            old_line: None,
            commit_id: Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into()),
            old_path: Some("src/old_auth.rs".into()),
        };
        let ctx = NewPrCommentReq {
            body: "context line".into(),
            path: Some("src/auth.rs".into()),
            line: Some(12),
            in_reply_to: None,
            side: Some(PrCommentSide::New),
            old_line: Some(10),
            commit_id: Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into()),
            old_path: None,
        };
        let p_del = text_position(&del, "src/auth.rs", 11, &mr);
        assert_eq!(p_del["old_path"], "src/old_auth.rs");
        assert_eq!(p_del["new_path"], "src/auth.rs");
        assert_eq!(p_del["old_line"], 11);
        assert!(p_del.get("new_line").is_none());

        let p_add = text_position(&add, "src/auth.rs", 11, &mr);
        assert_eq!(p_add["old_path"], "src/old_auth.rs");
        assert_eq!(p_add["new_path"], "src/auth.rs");
        assert_eq!(p_add["new_line"], 11);
        assert!(p_add.get("old_line").is_none());

        let p_ctx = text_position(&ctx, "src/auth.rs", 12, &mr);
        assert_eq!(p_ctx["new_line"], 12);
        assert_eq!(p_ctx["old_line"], 10);
    }
}
