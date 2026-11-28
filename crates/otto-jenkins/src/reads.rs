//! The read routes behind the agents' Jenkins tools (design §4 layer 7,
//! first slice): a flat, searchable job list, a bounded and redacted slice
//! of a build's console (the whole log or one stage), the Declarative linter
//! on text or on a file in the caller's workspace, and the step catalogue.
//! All `jenkins:View` ([`crate::route_capability`]); none writes to Jenkins
//! (the linter only parses).

use std::ops::Range;
use std::path::PathBuf;

use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use otto_core::auth::AuthContext;
use otto_core::{Error, Id, Result};
use otto_state::{SessionsRepo, WorkspacesRepo};
use serde::{Deserialize, Serialize};

use crate::client::{job_path, JenkinsClient};
use crate::controllers::{self, JenkinsController};
use crate::http::ApiResult;
use crate::jobs::{self, JobKind, JobNode};
use crate::pipeline::{self, LintResult};
use crate::steps::{self, Step};
use crate::{builds, JenkinsCtx};

/// Lines a log slice carries at most (design §4 layer 7: 2,000).
pub const MAX_LINES: usize = 2_000;
/// Lines a log slice carries when the caller names none.
pub const DEFAULT_TAIL: usize = 200;
/// Raw log bytes read per slice by default / at most. Hidden console notes
/// count, so the text is shorter.
pub const DEFAULT_MAX_BYTES: usize = 128 * 1024;
pub const MAX_MAX_BYTES: usize = 512 * 1024;
/// Largest Jenkinsfile read from the workspace.
pub const MAX_JENKINSFILE: u64 = 1024 * 1024;

pub fn router<S: JenkinsCtx>() -> Router<S> {
    Router::new()
        .route("/jenkins/controllers/{id}/job-list", get(job_list::<S>))
        .route("/jenkins/controllers/{id}/log-slice", get(log_slice::<S>))
        .route("/jenkins/controllers/{id}/lint", post(lint::<S>))
        .route("/jenkins/controllers/{id}/steps", get(steps_route::<S>))
}

async fn open<S: JenkinsCtx>(ctx: &S, id: &Id) -> Result<(JenkinsController, JenkinsClient)> {
    let c = controllers::get(&ctx.pool(), id).await?;
    let client = controllers::client_for(ctx, &c).await?;
    Ok((c, client))
}

#[derive(Deserialize)]
struct JobListQ {
    folder: Option<String>,
    q: Option<String>,
    depth: Option<u8>,
    offset: Option<usize>,
    limit: Option<usize>,
}

/// One job of the flat list.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct JobRow {
    pub full_name: String,
    pub kind: JobKind,
    /// Jenkins' ball colour: `red` = the last build failed, `*_anime` = running.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_build: Option<builds::BuildSummary>,
}

#[derive(Debug, Serialize)]
pub struct JobList {
    pub jobs: Vec<JobRow>,
    /// Jobs matching the query in all.
    pub total: usize,
    /// `offset` of the next page, when there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<usize>,
}

/// The tree depth-first, filtered by `q` (case-insensitive, in the full name).
pub fn flatten(nodes: Vec<JobNode>, q: &str, out: &mut Vec<JobRow>) {
    for n in nodes {
        if n.full_name.to_lowercase().contains(q) {
            out.push(JobRow {
                full_name: n.full_name,
                kind: n.kind,
                color: n.color,
                last_build: n.last_build,
            });
        }
        if let Some(kids) = n.children {
            flatten(kids, q, out);
        }
    }
}

/// GET …/job-list?folder=&q=&depth=&offset=&limit= — the jobs under
/// `folder` (root when absent), `depth` levels (1–4, default 3), as one
/// flat page (`limit` 1–500, default 100).
async fn job_list<S: JenkinsCtx>(
    State(ctx): State<S>,
    Path(id): Path<Id>,
    Query(q): Query<JobListQ>,
) -> ApiResult<Json<JobList>> {
    let (_, c) = open(&ctx, &id).await?;
    let folder = q.folder.as_deref().filter(|f| !f.is_empty());
    let tree = jobs::job_tree(&c, folder, q.depth.unwrap_or(3))
        .await
        .map_err(Error::from)?;
    let mut rows = Vec::new();
    flatten(
        tree,
        &q.q.unwrap_or_default().trim().to_lowercase(),
        &mut rows,
    );
    let total = rows.len();
    let offset = q.offset.unwrap_or(0).min(total);
    let limit = q.limit.unwrap_or(100).clamp(1, 500);
    let jobs: Vec<JobRow> = rows.into_iter().skip(offset).take(limit).collect();
    let next = offset + jobs.len();
    Ok(Json(JobList {
        jobs,
        total,
        next_offset: (next < total).then_some(next),
    }))
}

#[derive(Deserialize)]
struct SliceQ {
    job: String,
    number: u64,
    node: Option<String>,
    tail: Option<usize>,
    offset: Option<u64>,
    max_bytes: Option<usize>,
}

/// A bounded piece of a build's console.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LogSlice {
    /// The lines, as `consoleText` shows them, secrets redacted.
    pub text: String,
    /// Raw log offset `text` starts at (0 for a stage).
    pub start: u64,
    /// The `offset` to read on from; none for a stage.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<u64>,
    /// Lines before `text` were left out (a tail of a longer log).
    pub truncated: bool,
    /// More follows `next_offset` (the build is still writing, or the
    /// slice ended at its cap).
    pub more: bool,
}

/// Whole lines of `raw` (LF line ends) and whether any were left out.
/// `from_end`: the last `lines` lines, skipping a partial first line when
/// `partial_head` (the read began mid-log). Else the first `lines` lines,
/// a partial last one held back when `partial_tail` (the read hit its cap).
/// A single line longer than the read is kept whole either way.
fn whole_lines(
    raw: &[u8],
    lines: usize,
    from_end: bool,
    partial_head: bool,
    partial_tail: bool,
) -> (Range<usize>, bool) {
    let nl: Vec<usize> = raw
        .iter()
        .enumerate()
        .filter_map(|(i, b)| (*b == b'\n').then_some(i))
        .collect();
    if from_end {
        let first = if partial_head {
            nl.first().map_or(0, |i| i + 1)
        } else {
            0
        };
        // Line starts after `first`, a final newline starting none.
        let starts: Vec<usize> = nl
            .iter()
            .map(|i| i + 1)
            .filter(|s| *s > first && *s < raw.len())
            .collect();
        match starts.len().checked_sub(lines - 1) {
            Some(i) if i > 0 => (starts[i - 1]..raw.len(), true),
            _ => (first..raw.len(), first > 0),
        }
    } else if nl.len() > lines {
        (0..nl[lines - 1] + 1, true)
    } else if partial_tail {
        let to = nl.last().map_or(raw.len(), |i| i + 1);
        (0..to, to < raw.len())
    } else {
        (0..raw.len(), false)
    }
}

/// GET …/log-slice?job=&number=&node=&tail=&offset=&max_bytes= — a bounded
/// read of a build's console, never the whole of a long log:
/// - default: the last `tail` lines (200, at most 2,000) of the last
///   `max_bytes` raw bytes (128 KiB, at most 512 KiB);
/// - `offset`: forward from that raw offset (a previous `next_offset`), at
///   most `max_bytes` and `tail` lines;
/// - `node`: the tail of one stage's log (a stage id from the build page).
async fn log_slice<S: JenkinsCtx>(
    State(ctx): State<S>,
    Path(id): Path<Id>,
    Query(q): Query<SliceQ>,
) -> ApiResult<Json<LogSlice>> {
    let (_, c) = open(&ctx, &id).await?;
    let lines = q
        .tail
        .unwrap_or(if q.offset.is_some() {
            MAX_LINES
        } else {
            DEFAULT_TAIL
        })
        .clamp(1, MAX_LINES);
    let max_bytes = q
        .max_bytes
        .unwrap_or(DEFAULT_MAX_BYTES)
        .clamp(1024, MAX_MAX_BYTES);
    let mut slice = match q.node.as_deref().filter(|n| !n.is_empty()) {
        Some(node) => {
            let text = builds::stage_log(&c, &q.job, q.number, node)
                .await
                .map_err(Error::from)?;
            let tail = text.len().saturating_sub(max_bytes);
            let raw = &text.as_bytes()[tail..];
            let (keep, cut) = whole_lines(raw, lines, true, tail > 0, false);
            LogSlice {
                text: String::from_utf8_lossy(&raw[keep]).into_owned(),
                start: 0,
                next_offset: None,
                truncated: cut,
                more: false,
            }
        }
        None => console_slice(&c, &q.job, q.number, q.offset, lines, max_bytes).await?,
    };
    slice.text = otto_core::redact::redact_data_text(&slice.text).value;
    Ok(Json(slice))
}

/// A bounded read of the whole console (see [`log_slice`]): the last
/// `lines` lines of the last `max_bytes` raw bytes, or with `offset` the
/// lines from there. Never reads more than about `2 * max_bytes`.
pub async fn console_slice(
    c: &JenkinsClient,
    job: &str,
    number: u64,
    offset: Option<u64>,
    lines: usize,
    max_bytes: usize,
) -> Result<LogSlice> {
    let path = format!("{}{number}/logText/progressiveText", job_path(job));
    let start = match offset {
        Some(o) => o,
        // A HEAD answers the log's size without its body (checked on the
        // harness; a `start` past the end makes Jenkins send it all).
        None => {
            let head = c
                .send(reqwest::Method::HEAD, &format!("{path}?start=0"), None, 0)
                .await?;
            let size: u64 = head
                .header("x-text-size")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            size.saturating_sub(max_bytes as u64)
        }
    };
    // progressiveText ends lines in CRLF where the log file (and so every
    // offset) has LF: read up to twice the bytes, count the LF form.
    let (reply, mut capped) = c
        .get_prefix(&format!("{path}?start={start}"), 2 * max_bytes)
        .await?;
    let b = &reply.body;
    let mut raw: Vec<u8> = Vec::with_capacity(b.len());
    for (i, ch) in b.iter().enumerate() {
        if !(*ch == b'\r' && b.get(i + 1) == Some(&b'\n')) {
            raw.push(*ch);
        }
    }
    if raw.len() > max_bytes {
        raw.truncate(max_bytes);
        capped = true;
    }
    let forward = offset.is_some();
    let (keep, cut) = whole_lines(&raw, lines, !forward, !forward && start > 0, capped);
    let stopped = capped || (forward && cut);
    let size: Option<u64> = reply.header("x-text-size").and_then(|v| v.parse().ok());
    let end = start + keep.end as u64;
    Ok(LogSlice {
        text: builds::strip_console_notes(&String::from_utf8_lossy(&raw[keep.clone()])),
        start: start + keep.start as u64,
        next_offset: Some(if stopped { end } else { size.unwrap_or(end) }),
        truncated: !forward && cut,
        more: stopped || reply.header("x-more-data") == Some("true"),
    })
}

#[derive(Deserialize)]
struct LintReq {
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    workspace_id: Option<Id>,
}

#[derive(Debug, Serialize)]
pub struct LintResp {
    #[serde(flatten)]
    pub result: LintResult,
    /// The file linted, when the call named a `path`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

/// A Jenkinsfile the caller may read: `path` relative to the calling agent
/// session's folder (else the workspace root), or absolute; it must resolve
/// inside that folder or the workspace root.
async fn workspace_file(
    pool: &otto_state::DbPool,
    auth: &AuthContext,
    path: &str,
    workspace_id: Option<&Id>,
) -> Result<(PathBuf, String)> {
    let session = match &auth.managed_session_id {
        Some(sid) => SessionsRepo::new(pool.clone()).get(sid).await.ok(),
        None => None,
    };
    let ws_id = workspace_id
        .or(session.as_ref().map(|s| &s.workspace_id))
        .cloned()
        .ok_or_else(|| {
            Error::Invalid("Pass workspace_id with path, or send the file's text.".into())
        })?;
    let ws_id = &ws_id;
    let repo = WorkspacesRepo::new(pool.clone());
    if repo.role_of(&auth.effective_user, ws_id).await?.is_none() {
        return Err(Error::Forbidden("not a member of this workspace".into()));
    }
    let mut bases = vec![PathBuf::from(repo.get(ws_id).await?.root_path)];
    if let Some(s) = session.filter(|s| &s.workspace_id == ws_id && !s.cwd.is_empty()) {
        bases.insert(0, PathBuf::from(s.cwd));
    }
    let wanted = bases[0].join(path); // an absolute `path` replaces the base
    let found = tokio::task::spawn_blocking(move || {
        bases
            .iter()
            .find_map(|b| otto_core::paths::resolves_under(b, &wanted))
            .filter(|f| f.is_file())
    })
    .await
    .map_err(|e| Error::Internal(format!("resolve {path}: {e}")))?
    .ok_or_else(|| {
        Error::Forbidden(format!(
            "{path} is not a file inside the workspace or the session's folder"
        ))
    })?;
    let len = tokio::fs::metadata(&found)
        .await
        .map_err(|e| Error::Invalid(format!("{path}: {e}")))?
        .len();
    if len > MAX_JENKINSFILE {
        return Err(Error::PayloadTooLarge(format!(
            "{path} is over 1 MiB; that is no Jenkinsfile"
        )));
    }
    let text = tokio::fs::read_to_string(&found)
        .await
        .map_err(|e| Error::Invalid(format!("{path} is not readable text ({e})")))?;
    Ok((found, text))
}

/// POST …/lint {text} | {path, workspace_id?} — the controller's
/// Declarative linter (`validateJenkinsfile`, Overall/Read).
async fn lint<S: JenkinsCtx>(
    State(ctx): State<S>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Id>,
    Json(req): Json<LintReq>,
) -> ApiResult<Json<LintResp>> {
    let (text, file) = match (
        req.text,
        req.path.as_deref().filter(|p| !p.trim().is_empty()),
    ) {
        (Some(t), None) => (t, None),
        (None, Some(p)) => {
            let (found, text) =
                workspace_file(&ctx.pool(), &auth, p, req.workspace_id.as_ref()).await?;
            (text, Some(found.display().to_string()))
        }
        _ => return Err(Error::Invalid("Send either text or path.".into()).into()),
    };
    let (_, c) = open(&ctx, &id).await?;
    let result = pipeline::lint(&c, &text).await.map_err(Error::from)?;
    Ok(Json(LintResp { result, file }))
}

#[derive(Deserialize)]
struct StepsQ {
    q: Option<String>,
    limit: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct StepsResp {
    pub steps: Vec<Step>,
    pub total: usize,
}

/// GET …/steps?q=&limit= — steps and global variables the controller's
/// plugins provide (its GDSL), searched by name and title (`limit` 1–100,
/// default 20).
async fn steps_route<S: JenkinsCtx>(
    State(ctx): State<S>,
    Path(id): Path<Id>,
    Query(q): Query<StepsQ>,
) -> ApiResult<Json<StepsResp>> {
    let (ctl, c) = open(&ctx, &id).await?;
    let all = steps::catalogue(&c, &format!("{}|{}", ctl.id, ctl.url))
        .await
        .map_err(Error::from)?;
    let (steps, total) = steps::search(
        &all,
        q.q.as_deref().unwrap_or(""),
        q.limit.unwrap_or(20).clamp(1, 100),
    );
    Ok(Json(StepsResp { steps, total }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cut(raw: &str, lines: usize, from_end: bool, head: bool, tail: bool) -> (String, bool) {
        let (r, c) = whole_lines(raw.as_bytes(), lines, from_end, head, tail);
        (raw[r].to_string(), c)
    }

    #[test]
    fn a_tail_keeps_whole_last_lines() {
        assert_eq!(
            cut("a\nb\nc\n", 2, true, false, false),
            ("b\nc\n".into(), true)
        );
        assert_eq!(
            cut("a\nb\nc\n", 5, true, false, false),
            ("a\nb\nc\n".into(), false)
        );
        // A read that started mid-log drops its partial first line.
        assert_eq!(
            cut("artial\nb\nc\n", 5, true, true, false),
            ("b\nc\n".into(), true)
        );
        assert_eq!(cut("a\nb\nc", 2, true, false, false), ("b\nc".into(), true));
        assert_eq!(
            cut("a\nb\nc\n", 1, true, false, false),
            ("c\n".into(), true)
        );
        // One line longer than the read is kept rather than lost.
        assert_eq!(
            cut("no newline", 5, true, true, false),
            ("no newline".into(), false)
        );
    }

    #[test]
    fn a_forward_read_stops_at_whole_lines() {
        assert_eq!(
            cut("a\nb\nc\n", 2, false, false, false),
            ("a\nb\n".into(), true)
        );
        // Cut at the byte cap: the partial last line waits for the next read.
        assert_eq!(
            cut("a\nb\npart", 10, false, false, true),
            ("a\nb\n".into(), true)
        );
        assert_eq!(
            cut("a\nb\n", 10, false, false, true),
            ("a\nb\n".into(), false)
        );
        assert_eq!(cut("a\nb", 10, false, false, false), ("a\nb".into(), false));
        assert_eq!(
            cut("one long line", 10, false, false, true),
            ("one long line".into(), false)
        );
    }

    #[test]
    fn the_flat_list_is_depth_first_and_filtered() {
        let tree: Vec<JobNode> = serde_json::from_value(serde_json::json!([
            {"name":"team","full_name":"team","kind":"folder","class":"F","children":[
                {"name":"app","full_name":"team/app","kind":"pipeline","class":"P","color":"red"},
                {"name":"svc","full_name":"team/svc","kind":"multibranch","class":"M","children":[
                    {"name":"main","full_name":"team/svc/main","kind":"pipeline","class":"P","color":"blue"}]}]}]))
        .unwrap();
        let mut all = Vec::new();
        flatten(tree.clone(), "", &mut all);
        let names: Vec<&str> = all.iter().map(|r| r.full_name.as_str()).collect();
        assert_eq!(names, ["team", "team/app", "team/svc", "team/svc/main"]);
        let mut svc = Vec::new();
        flatten(tree, "svc", &mut svc);
        assert_eq!(svc.len(), 2);
        assert_eq!(svc[1].color.as_deref(), Some("blue"));
    }
}
