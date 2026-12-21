//! The console routes (design §3 "Jenkins page", §4 layer 4): the job tree,
//! the queue / agents strip, a job's builds and parameters, a build page
//! (header, stages, tests), its log, artefacts, and Build / Abort / Rebuild.
//!
//! Reads are `jenkins:View`; the three writes are `jenkins:Edit`
//! ([`crate::route_capability`]) and confirm (decision 8): the body's
//! `confirm_name` must be the job's full name — the UI sends it after its
//! confirmation, typed by the person on a prod controller. An agent session's
//! credential never gives that confirmation: the route refuses it outright
//! (403), the rule `otto.k8s_action` follows (a governed tool call a person
//! approved replays as that person). Every write is audited as
//! `jenkins.build` / `jenkins.abort` / `jenkins.rebuild`; password
//! parameters are recorded as "set".

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use otto_core::auth::AuthUser;
use otto_core::domain::Environment;
use otto_core::redact::redact_data_text;
use otto_core::{Error, Id, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::actions::{self, Triggered};
use crate::builds::{self, BuildDetail, BuildSummary, LogChunk, Stages, TestSummary};
use crate::client::{JenkinsClient, JenkinsError};
use crate::controllers::{self, JenkinsController};
use crate::http::{audit, ApiErr, ApiResult};
use crate::jobs::{self, ParamDef};
use crate::nodes::{self, Agents, QueueItem, QueueState};
use crate::JenkinsCtx;

/// Lines one log answer carries at most (design §6: the UI keeps only the
/// visible window plus 2,000 lines); older ones are counted in
/// `dropped_lines`.
pub const MAX_LOG_LINES: usize = 2_000;
/// Maximum UTF-8 bytes retained for a single console/stage log line before
/// truncating with an omission marker.
pub const MAX_LOG_LINE_BYTES: usize = 16 * 1024;
/// Maximum UTF-8 bytes retained across a single log response.
pub const MAX_LOG_TOTAL_BYTES: usize = 512 * 1024;
/// Builds a job view lists.
const BUILDS_LISTED: usize = 30;
/// Bytes of a long console the first read starts from its end (well over
/// [`MAX_LOG_LINES`] lines); the rest is "open the full log in Jenkins".
const LOG_TAIL_BYTES: u64 = 1024 * 1024;
/// Job-tree levels read when the caller names none: the UI loads deeper
/// folders as they are opened.
pub const DEFAULT_TREE_DEPTH: u8 = 2;

fn is_zero(n: &usize) -> bool {
    *n == 0
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// The refusal for a write an agent session's credential asked for.
pub const AGENT_REFUSED: &str = "an agent session's credential cannot start, abort or rebuild a \
     Jenkins build — a person signed in to Otto must confirm it, or approve the agent's tool call";

impl From<JenkinsError> for ApiErr {
    fn from(e: JenkinsError) -> Self {
        ApiErr(e.into())
    }
}

pub fn router() -> Router<Arc<dyn JenkinsCtx>> {
    Router::new()
        .route("/jenkins/controllers/{id}/jobs", get(job_tree))
        .route("/jenkins/controllers/{id}/status", get(status))
        .route("/jenkins/controllers/{id}/queue/{item}", get(queue_item))
        .route(
            "/jenkins/controllers/{id}/queue/{item}/cancel",
            post(cancel_queue_item),
        )
        .route(
            "/jenkins/controllers/{id}/resolve-renamed-job",
            get(resolve_renamed_job),
        )
        .route("/jenkins/controllers/{id}/job", get(job_view))
        .route(
            "/jenkins/controllers/{id}/build",
            get(build_view).post(build),
        )
        .route("/jenkins/controllers/{id}/log", get(log))
        .route("/jenkins/controllers/{id}/stage-log", get(stage_log))
        .route("/jenkins/controllers/{id}/artifact", get(artifact))
        .route(
            "/jenkins/controllers/{id}/artifact/save",
            post(artifact_save),
        )
        .route("/jenkins/controllers/{id}/abort", post(abort))
        .route("/jenkins/controllers/{id}/rebuild", post(rebuild))
}

async fn open(ctx: &dyn JenkinsCtx, id: &Id) -> ApiResult<(JenkinsController, JenkinsClient)> {
    let c = controllers::get(&ctx.pool(), id).await?;
    let client = controllers::client_for(ctx, &c).await?;
    Ok((c, client))
}

/// The last [`MAX_LOG_LINES`] lines of `text` and how many came before them.
pub fn keep_tail(text: &str, max: usize) -> (&str, usize) {
    let body = text.strip_suffix('\n').unwrap_or(text);
    if max == 0 {
        if text.is_empty() {
            return ("", 0);
        }
        return ("", body.matches('\n').count() + 1);
    }
    match body.rmatch_indices('\n').nth(max - 1) {
        Some((i, _)) => (&text[i + 1..], body[..i].matches('\n').count() + 1),
        None => (text, 0),
    }
}

/// Bound `text` by line count, per-line byte cap, and total byte cap so one
/// huge line without newlines cannot defeat log retention. Returns
/// `(bounded_text, dropped_lines, omitted_bytes, truncated)`.
pub fn bound_log_text(
    text: &str,
    max_lines: usize,
    max_line_bytes: usize,
    max_total_bytes: usize,
) -> (String, usize, usize, bool) {
    let (mut tail, mut dropped_lines) = keep_tail(text, max_lines);
    let mut truncated = dropped_lines > 0;
    let mut omitted_bytes = 0usize;

    // Fast path: already within both total-byte and per-line budgets.
    if tail.len() <= max_total_bytes && tail.split('\n').all(|line| line.len() <= max_line_bytes) {
        return (tail.to_string(), dropped_lines, 0, truncated);
    }

    // Trim complete leading lines until total bytes fit (leaving at least the last line).
    while tail.len() > max_total_bytes {
        let Some(nl) = tail.find('\n') else {
            break;
        };
        if nl + 1 >= tail.len() {
            break;
        }
        tail = &tail[nl + 1..];
        dropped_lines += 1;
        truncated = true;
    }

    let mut out = String::with_capacity(tail.len().min(max_total_bytes + 64));
    for seg in tail.split_inclusive('\n') {
        let has_nl = seg.ends_with('\n');
        let line = seg.strip_suffix('\n').unwrap_or(seg);
        if line.len() > max_line_bytes {
            let cut = line.floor_char_boundary(max_line_bytes);
            let omitted = line.len().saturating_sub(cut);
            omitted_bytes += omitted;
            truncated = true;
            out.push_str(&line[..cut]);
            let _ = write!(out, " … [truncated {omitted} bytes]");
            if has_nl {
                out.push('\n');
            }
        } else {
            out.push_str(seg);
        }
    }

    // Enforce total cap if omission markers nudged the buffer slightly over.
    while out.len() > max_total_bytes {
        let Some(nl) = out.find('\n') else {
            break;
        };
        if nl + 1 >= out.len() {
            break;
        }
        out.drain(..=nl);
        dropped_lines += 1;
        truncated = true;
    }

    (out, dropped_lines, omitted_bytes, truncated)
}

/// Decision 8: a person confirmed this write on this job.
pub fn check_confirm(
    c: &JenkinsController,
    job: &str,
    verb: &str,
    confirm: Option<&str>,
) -> Result<()> {
    if otto_core::auth::request_is_agent() {
        return Err(Error::Forbidden(AGENT_REFUSED.into()));
    }
    if confirm.map(str::trim) == Some(job) {
        return Ok(());
    }
    Err(Error::Invalid(if c.environment == Environment::Prod {
        format!(
            "{} is a production controller: type the job's name \"{job}\" to {verb} it.",
            c.name
        )
    } else {
        format!("Confirm before you {verb} {job}: confirm_name must be the job's full name.")
    }))
}

#[derive(Deserialize)]
struct TreeQ {
    folder: Option<String>,
    depth: Option<u8>,
    offset: Option<usize>,
    limit: Option<usize>,
    paged: Option<bool>,
}

#[derive(Deserialize)]
struct StatusQ {
    summary: Option<bool>,
    queue_offset: Option<usize>,
    queue_limit: Option<usize>,
    agent_offset: Option<usize>,
    agent_limit: Option<usize>,
}

#[derive(Deserialize)]
struct JobQ {
    job: String,
    probe_only: Option<bool>,
    include_causes: Option<bool>,
    causes_limit: Option<usize>,
}

#[derive(Deserialize)]
struct BuildQ {
    job: String,
    number: u64,
    mode: Option<String>,
    tests: Option<String>,
    suite_offset: Option<usize>,
}

#[derive(Deserialize)]
struct LogQ {
    job: String,
    number: u64,
    #[serde(default)]
    start: u64,
}

#[derive(Deserialize)]
struct StageLogQ {
    job: String,
    number: u64,
    node: String,
    #[serde(default)]
    start: Option<u64>,
}

#[derive(Deserialize)]
struct ArtifactQ {
    job: String,
    number: u64,
    path: String,
}

/// GET …/jobs?folder=&depth=&offset=&limit=&paged= — the tree under `folder`
/// (root when absent), `depth` levels (1–4, default 2) in one request.
/// When `paged=true`, returns `{ jobs, has_more, next_offset }`; otherwise
/// returns the legacy `Vec<JobNode>` array (with `X-Jenkins-Next-Offset` when
/// more children exist).
async fn job_tree(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path(id): Path<Id>,
    Query(q): Query<TreeQ>,
) -> ApiResult<Response> {
    let (_, c) = open(ctx.as_ref(), &id).await?;
    let folder = q.folder.as_deref().filter(|f| !f.is_empty());
    let page = jobs::job_tree_page(
        &c,
        folder,
        q.depth.unwrap_or(DEFAULT_TREE_DEPTH),
        q.offset.unwrap_or(0),
        q.limit.unwrap_or(jobs::MAX_JOBS),
    )
    .await?;
    if q.paged == Some(true) {
        return Ok(Json(page).into_response());
    }
    let next_offset = page.next_offset;
    let mut resp = Json(page.jobs).into_response();
    if let Some(next) = next_offset {
        if let Ok(val) = header::HeaderValue::from_str(&next.to_string()) {
            resp.headers_mut().insert(
                header::HeaderName::from_static("x-jenkins-next-offset"),
                val,
            );
        }
    }
    Ok(resp)
}

/// The "Queue n · Agents x/y online" strip and its popover.
#[derive(Debug, Serialize)]
pub struct JenkinsStatus {
    pub queue: Vec<QueueItem>,
    pub agents: Agents,
    /// `true` when `summary=true` returned count-only projections without full inventories.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary_only: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agents_online: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agents_total: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue_has_more: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agents_has_more: Option<bool>,
    /// Builds paused on an input step (the jobs pane's "Waiting for input"),
    /// read in the same `computer` request as the agents.
    pub waiting_input: Vec<crate::inputs::WaitingBuild>,
}

async fn status(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path(id): Path<Id>,
    Query(q): Query<StatusQ>,
) -> ApiResult<Json<JenkinsStatus>> {
    let (_, c) = open(ctx.as_ref(), &id).await?;
    if q.summary == Some(true) {
        let (qc, ac) = tokio::join!(nodes::queue_count(&c), nodes::agents_counts(&c));
        let qc = qc?;
        let (ac, waiting_input) = ac?;
        return Ok(Json(JenkinsStatus {
            queue: Vec::new(),
            agents: Agents {
                busy_executors: ac.busy_executors,
                total_executors: ac.total_executors,
                agents: Vec::new(),
                waiting_input: Vec::new(),
            },
            waiting_input,
            summary_only: Some(true),
            queue_count: Some(qc),
            agents_online: Some(ac.online),
            agents_total: Some(ac.total),
            queue_has_more: None,
            agents_has_more: None,
        }));
    }
    let (queue, agents) = tokio::join!(nodes::queue(&c), nodes::agents(&c));
    let mut queue = queue?;
    let mut agents = agents?;
    let waiting_input = std::mem::take(&mut agents.waiting_input);
    let queue_count = queue.len();
    let agents_total = agents.agents.len();
    let agents_online = agents.agents.iter().filter(|a| !a.offline).count();

    let queue_has_more = if let Some(limit) = q.queue_limit.map(|l| l.clamp(1, 500)) {
        let offset = q.queue_offset.unwrap_or(0).min(queue.len());
        let end = offset.saturating_add(limit).min(queue.len());
        let more = end < queue.len();
        queue = queue[offset..end].to_vec();
        Some(more)
    } else {
        None
    };

    let agents_has_more = if let Some(limit) = q.agent_limit.map(|l| l.clamp(1, 500)) {
        let offset = q.agent_offset.unwrap_or(0).min(agents.agents.len());
        let end = offset.saturating_add(limit).min(agents.agents.len());
        let more = end < agents.agents.len();
        agents.agents = agents.agents[offset..end].to_vec();
        Some(more)
    } else {
        None
    };

    Ok(Json(JenkinsStatus {
        queue,
        agents,
        summary_only: None,
        queue_count: Some(queue_count),
        agents_online: Some(agents_online),
        agents_total: Some(agents_total),
        queue_has_more,
        agents_has_more,
        waiting_input,
    }))
}

/// GET …/queue/{item} — a triggered build's queue item (until it has a number).
async fn queue_item(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path((id, item)): Path<(Id, u64)>,
) -> ApiResult<Json<QueueState>> {
    let (_, c) = open(ctx.as_ref(), &id).await?;
    Ok(Json(nodes::queue_item(&c, item).await?))
}

#[derive(Debug, Default, Deserialize)]
struct CancelQueueReq {
    #[serde(default)]
    job: Option<String>,
    #[serde(default)]
    confirm_name: Option<String>,
}

/// Outcome of the production queue-cancel preflight gate (OT-25.27).
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ProdQueueCancelGate {
    /// Authoritative non-empty job identity resolved and confirmed.
    Proceed(String),
    /// Queue item already left the queue and started executing; no cancel POST should be sent.
    AlreadyStarted(actions::QueueCancelOutcome),
}

/// Validate production confirmation for cancelling a queued item against the
/// authoritative job identity resolved from the queue item (OT-25.27).
/// Never falls back to caller-supplied `req_job` on Production.
pub(crate) fn validate_prod_queue_cancel(
    ctl: &JenkinsController,
    item: u64,
    resolved_task: Option<&str>,
    req_job: Option<&str>,
    req_confirm_name: Option<&str>,
) -> Result<String> {
    if ctl.environment != Environment::Prod {
        return Ok(resolved_task
            .or(req_job)
            .map(str::trim)
            .unwrap_or_default()
            .to_string());
    }
    let resolved = resolved_task.map(str::trim).filter(|s| !s.is_empty());
    let supplied_job = req_job.map(str::trim).filter(|s| !s.is_empty());
    let confirm = req_confirm_name.map(str::trim).filter(|s| !s.is_empty());

    // Fail fast on missing confirmation before accepting any cancel on Prod.
    if confirm.is_none() {
        let target_label = resolved
            .or(supplied_job)
            .map(|j| format!(" ({j})"))
            .unwrap_or_default();
        return Err(Error::Invalid(format!(
            "{} is a production controller: type the job name to confirm cancelling queued item #{item}{target_label}.",
            ctl.name
        )));
    }

    // Production REQUIRES a resolved non-empty job identity from Jenkins;
    // never accept caller-supplied `req_job` as authoritative.
    let authoritative_job = resolved.ok_or_else(|| {
        Error::Invalid(format!(
            "{} is a production controller: could not verify the owning job for queued item #{item}; cancellation was not sent.",
            ctl.name
        ))
    })?;

    // Reject spoofed `job` field when the queue item resolves to a different job.
    if let Some(sup) = supplied_job {
        if authoritative_job != sup {
            return Err(Error::Invalid(format!(
                "Queue item #{item} belongs to \"{authoritative_job}\", not \"{sup}\". Confirm \"{authoritative_job}\" to cancel it on production controller {}.",
                ctl.name
            )));
        }
    }

    check_confirm(ctl, authoritative_job, "cancel queued item for", confirm)?;
    Ok(authoritative_job.to_string())
}

/// Evaluate a production queue-item lookup before posting a cancellation (OT-25.27).
/// Lookup errors never fall back to caller fields; already-started items return
/// `AlreadyStarted` without posting a cancel.
pub(crate) fn evaluate_prod_queue_lookup(
    ctl: &JenkinsController,
    item: u64,
    lookup: crate::client::JResult<QueueState>,
    req_job: Option<&str>,
    req_confirm_name: Option<&str>,
) -> Result<ProdQueueCancelGate> {
    let state = match lookup {
        Ok(st) => st,
        Err(e) => {
            return Err(Error::Upstream(format!(
                "{} is a production controller: queue item #{item} could not be verified before cancelling ({e}); queue identity is unavailable and no cancellation was sent.",
                ctl.name
            )));
        }
    };
    if state.build_number.is_some() {
        return Ok(ProdQueueCancelGate::AlreadyStarted(
            actions::classify_queue_cancel_race(item, false, Some(&state)),
        ));
    }
    let resolved_task = Some(state.item.task.trim()).filter(|t| !t.is_empty());
    let authoritative =
        validate_prod_queue_cancel(ctl, item, resolved_task, req_job, req_confirm_name)?;
    Ok(ProdQueueCancelGate::Proceed(authoritative))
}

/// Execute a queue cancellation with the production lookup & confirmation gate (OT-25.27).
pub(crate) async fn execute_queue_cancel(
    ctl: &JenkinsController,
    c: &JenkinsClient,
    item: u64,
    req_job: Option<&str>,
    req_confirm_name: Option<&str>,
) -> Result<actions::QueueCancelOutcome> {
    if ctl.environment == Environment::Prod {
        // Reject omitted confirmation immediately without contacting Jenkins.
        if req_confirm_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_none()
        {
            validate_prod_queue_cancel(ctl, item, None, req_job, None)?;
        }
        // Resolve the authoritative job identity from Jenkins; fail closed on any lookup error.
        let lookup = nodes::queue_item(c, item).await;
        match evaluate_prod_queue_lookup(ctl, item, lookup, req_job, req_confirm_name)? {
            ProdQueueCancelGate::AlreadyStarted(outcome) => return Ok(outcome),
            ProdQueueCancelGate::Proceed(_) => {}
        }
    }
    actions::cancel_queue_item(c, item)
        .await
        .map_err(Error::from)
}

/// POST …/queue/{item}/cancel — cancel a queued Jenkins item by queue ID and
/// gracefully report when it already started as a build (OT-25.27).
async fn cancel_queue_item(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, item)): Path<(Id, u64)>,
    body: axum::body::Bytes,
) -> ApiResult<Json<actions::QueueCancelOutcome>> {
    if otto_core::auth::request_is_agent() {
        return Err(ApiErr(Error::Forbidden(AGENT_REFUSED.into())));
    }
    let (ctl, c) = open(ctx.as_ref(), &id).await?;
    let req: CancelQueueReq = if body.is_empty() {
        CancelQueueReq::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|e| ApiErr(Error::Invalid(format!("Invalid cancel request: {e}"))))?
    };
    let outcome = execute_queue_cancel(
        &ctl,
        &c,
        item,
        req.job.as_deref(),
        req.confirm_name.as_deref(),
    )
    .await?;
    audit(
        ctx.as_ref(),
        &user,
        "queue_cancel",
        &ctl.id,
        json!({ "queue_id": item, "outcome": outcome }),
    )
    .await;
    Ok(Json(outcome))
}

#[derive(Debug, Deserialize)]
struct RenameResolveQ {
    job: String,
    #[serde(default)]
    remote: Option<String>,
    #[serde(default)]
    revision: Option<String>,
    #[serde(default)]
    build: Option<u64>,
}

/// GET …/resolve-renamed-job?job=&remote=&revision=&build= — detect a renamed Jenkins
/// job when a saved build link stops resolving (OT-25.24).
async fn resolve_renamed_job(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path(id): Path<Id>,
    Query(q): Query<RenameResolveQ>,
) -> ApiResult<Json<jobs::RenamedJobResolution>> {
    let (_, c) = open(ctx.as_ref(), &id).await?;
    let res = jobs::resolve_renamed_job(
        &c,
        &q.job,
        q.remote.as_deref(),
        q.revision.as_deref(),
        q.build,
    )
    .await?;
    Ok(Json(res))
}

/// A job: its newest builds, the Build form's parameters, and whether the
/// controller's user may build it.
#[derive(Debug, Serialize)]
pub struct JobView {
    pub builds: Vec<BuildSummary>,
    pub parameters: Vec<ParamDef>,
    pub can_build: bool,
    /// Present when the optional HTML Build-permission probe failed (readable
    /// `builds` and `parameters` are still returned).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub can_build_error: Option<String>,
    /// Populated when `include_causes=true` (single bounded call for rebuild/replay correlation).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build_causes: Option<Vec<builds::BuildCauses>>,
}

async fn job_view(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path(id): Path<Id>,
    Query(q): Query<JobQ>,
) -> ApiResult<Json<JobView>> {
    let (_, c) = open(ctx.as_ref(), &id).await?;
    if q.probe_only == Some(true) {
        let (can_build, can_build_error) = match jobs::can_build(&c, &q.job).await {
            Ok(v) => (v, None),
            Err(e) => (false, Some(e.message().to_string())),
        };
        return Ok(Json(JobView {
            builds: Vec::new(),
            parameters: Vec::new(),
            can_build,
            can_build_error,
            build_causes: None,
        }));
    }
    if q.include_causes == Some(true) {
        let causes = builds::list_build_causes(&c, &q.job, q.causes_limit.unwrap_or(15)).await?;
        return Ok(Json(JobView {
            builds: Vec::new(),
            parameters: Vec::new(),
            can_build: false,
            can_build_error: None,
            build_causes: Some(causes),
        }));
    }
    let (builds, parameters, can_build) = tokio::join!(
        builds::list_builds(&c, &q.job, BUILDS_LISTED),
        jobs::parameters(&c, &q.job),
        jobs::can_build(&c, &q.job),
    );
    let (can_build, can_build_error) = match can_build {
        Ok(v) => (v, None),
        Err(e) => (false, Some(e.message().to_string())),
    };
    Ok(Json(JobView {
        builds: builds?,
        parameters: parameters?,
        can_build,
        can_build_error,
        build_causes: None,
    }))
}

/// The build page: header, stages, tests (`None` when it recorded none).
/// A failed stages or tests read leaves the rest standing, its reason in
/// `stages_error` / `tests_error`.
#[derive(Debug, Serialize)]
pub struct BuildView {
    pub detail: BuildDetail,
    pub stages: Stages,
    pub tests: Option<TestSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stages_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tests_error: Option<String>,
}

fn redact_tests(tests: &mut Option<TestSummary>) {
    for f in tests.iter_mut().flat_map(|t| &mut t.failures) {
        if let Some(e) = &mut f.error {
            *e = redact_data_text(e).value;
        }
    }
}

/// Parameter values, failed-test text and commit messages are written by
/// whoever ran or committed: redacted like the log (`diagnose` does the
/// same), for the page and `otto.jenkins_get_build` alike.
fn redact_view(detail: &mut BuildDetail, tests: &mut Option<TestSummary>) {
    for p in &mut detail.parameters {
        if let Some(serde_json::Value::String(v)) = &mut p.value {
            *v = redact_data_text(v).value;
        }
    }
    for ch in &mut detail.changes {
        ch.message = redact_data_text(&ch.message).value;
    }
    redact_tests(tests);
}

fn split_stages_result(res: crate::client::JResult<Stages>) -> (Stages, Option<String>) {
    match res {
        Ok(s) => (s, None),
        Err(e) => (
            Stages {
                source: builds::StageSource::None,
                stages: Vec::new(),
            },
            Some(e.message().to_string()),
        ),
    }
}

fn split_tests_result(
    res: crate::client::JResult<Option<TestSummary>>,
) -> (Option<TestSummary>, Option<String>) {
    match res {
        Ok(t) => (t, None),
        Err(e) => (None, Some(e.message().to_string())),
    }
}

async fn build_view(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path(id): Path<Id>,
    Query(q): Query<BuildQ>,
) -> ApiResult<Response> {
    let (_, c) = open(ctx.as_ref(), &id).await?;
    match q.mode.as_deref() {
        Some("stages") => {
            let (stages, stages_error) =
                split_stages_result(builds::stages(&c, &q.job, q.number).await);
            return Ok(Json(json!({
                "stages": stages,
                "stages_error": stages_error,
            }))
            .into_response());
        }
        Some("tests") => {
            let (mut tests, tests_error) = split_tests_result(
                builds::test_failures_page(
                    &c,
                    &q.job,
                    q.number,
                    q.suite_offset.unwrap_or(0),
                    builds::MAX_TEST_CASES,
                    builds::TEST_DISCOVERY_DEADLINE,
                )
                .await,
            );
            redact_tests(&mut tests);
            return Ok(Json(json!({
                "tests": tests,
                "tests_error": tests_error,
            }))
            .into_response());
        }
        Some("extras") => {
            let (mut changes, artifacts) = builds::build_extras(&c, &q.job, q.number).await?;
            for ch in &mut changes {
                ch.message = redact_data_text(&ch.message).value;
            }
            return Ok(Json(json!({
                "changes": changes,
                "artifacts": artifacts,
                "extras_loaded": true,
            }))
            .into_response());
        }
        Some("live") => {
            let (detail, stages) = tokio::join!(
                builds::build_live_detail(&c, &q.job, q.number),
                builds::stages(&c, &q.job, q.number),
            );
            let detail = detail?;
            let (stages, stages_error) = split_stages_result(stages);
            return Ok(Json(BuildView {
                detail,
                stages,
                tests: None,
                stages_error,
                tests_error: None,
            })
            .into_response());
        }
        Some("header") => {
            let tests_mode = q.tests.as_deref().unwrap_or("counts");
            let (detail, stages, tests) = tokio::join!(
                builds::build_header_detail(&c, &q.job, q.number),
                builds::stages(&c, &q.job, q.number),
                async {
                    match tests_mode {
                        "none" => Ok(None),
                        "full" => builds::test_summary(&c, &q.job, q.number).await,
                        _ => builds::test_counts(&c, &q.job, q.number).await,
                    }
                }
            );
            let mut detail = detail?;
            let (stages, stages_error) = split_stages_result(stages);
            let (mut tests, tests_error) = split_tests_result(tests);
            redact_view(&mut detail, &mut tests);
            return Ok(Json(BuildView {
                detail,
                stages,
                tests,
                stages_error,
                tests_error,
            })
            .into_response());
        }
        _ => {}
    }

    let tests_mode = q.tests.as_deref().unwrap_or("full");
    let (detail, stages, tests) = tokio::join!(
        builds::build_detail(&c, &q.job, q.number),
        builds::stages(&c, &q.job, q.number),
        async {
            match tests_mode {
                "none" => Ok(None),
                "counts" => builds::test_counts(&c, &q.job, q.number).await,
                _ => builds::test_summary(&c, &q.job, q.number).await,
            }
        }
    );
    let mut detail = detail?;
    let (stages, stages_error) = split_stages_result(stages);
    let (mut tests, tests_error) = split_tests_result(tests);
    redact_view(&mut detail, &mut tests);
    Ok(Json(BuildView {
        detail,
        stages,
        tests,
        stages_error,
        tests_error,
    })
    .into_response())
}

/// A log answer: the chunk after `start` (its last [`MAX_LOG_LINES`]).
#[derive(Debug, Serialize)]
pub struct LogView {
    #[serde(flatten)]
    pub chunk: LogChunk,
    /// Lines of this chunk left out before `text`.
    pub dropped_lines: usize,
    /// The first read of a long log began at its last [`LOG_TAIL_BYTES`], or
    /// oversized lines/chunks were capped to protect memory.
    pub truncated: bool,
    /// Bytes omitted from overly long lines within `text`.
    #[serde(skip_serializing_if = "is_zero")]
    pub omitted_bytes: usize,
    /// Present when streaming resumed from a non-zero offset (OT-25.17).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resume_from_offset: Option<u64>,
}

async fn log(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path(id): Path<Id>,
    Query(q): Query<LogQ>,
) -> ApiResult<Json<LogView>> {
    let (_, c) = open(ctx.as_ref(), &id).await?;
    // The first read asks the size and reads only the tail: a log of any
    // length opens, without reading megabytes for 2,000 lines.
    let mut start = q.start;
    if start == 0 {
        start = builds::log_size(&c, &q.job, q.number)
            .await?
            .saturating_sub(LOG_TAIL_BYTES);
    }
    let mut chunk = builds::progressive_log(&c, &q.job, q.number, start).await?;
    let tail_started = start > q.start;
    let slice_start = if tail_started {
        chunk.text.find('\n').map_or(0, |i| i + 1)
    } else {
        0
    };
    let (bounded, dropped_lines, omitted_bytes, byte_truncated) = bound_log_text(
        &chunk.text[slice_start..],
        MAX_LOG_LINES,
        MAX_LOG_LINE_BYTES,
        MAX_LOG_TOTAL_BYTES,
    );
    chunk.text = bounded;
    Ok(Json(LogView {
        chunk,
        dropped_lines,
        truncated: tail_started || byte_truncated,
        omitted_bytes,
        resume_from_offset: (q.start > 0).then_some(q.start),
    }))
}

#[derive(Debug, Serialize)]
pub struct StageLog {
    pub text: String,
    pub dropped_lines: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<u64>,
    #[serde(skip_serializing_if = "is_false")]
    pub truncated: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub incremental: bool,
    #[serde(skip_serializing_if = "is_zero")]
    pub omitted_bytes: usize,
}

async fn stage_log(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path(id): Path<Id>,
    Query(q): Query<StageLogQ>,
) -> ApiResult<Json<StageLog>> {
    let (_, c) = open(ctx.as_ref(), &id).await?;
    let chunk = builds::stage_log_tail(&c, &q.job, q.number, &q.node, q.start).await?;
    let (bounded, extra_dropped, omitted_bytes, byte_truncated) = bound_log_text(
        &chunk.text,
        MAX_LOG_LINES,
        MAX_LOG_LINE_BYTES,
        MAX_LOG_TOTAL_BYTES,
    );
    Ok(Json(StageLog {
        text: bounded,
        dropped_lines: chunk.dropped_lines.saturating_add(extra_dropped),
        next_offset: Some(chunk.next_offset),
        truncated: chunk.truncated || byte_truncated,
        incremental: chunk.incremental && !byte_truncated && extra_dropped == 0,
        omitted_bytes,
    }))
}

/// The file name a download offers: the last path segment, quotes and
/// control characters replaced.
fn download_name(path: &str) -> String {
    path.rsplit('/')
        .next()
        .unwrap_or("artefact")
        .chars()
        .map(|ch| {
            if ch == '"' || ch == '\\' || ch.is_control() {
                '_'
            } else {
                ch
            }
        })
        .collect()
}

/// Build a valid RFC 5987 `Content-Disposition` header value for an artifact
/// filename. Sanitizes the ASCII `filename="..."` fallback to visible ASCII
/// (`0x20..=0x7E`, excluding `"`, `\`, `;`) and appends `filename*=UTF-8''...`
/// when non-ASCII characters are present.
fn content_disposition_attachment(path: &str) -> String {
    let raw = download_name(path);
    let ascii: String = raw
        .chars()
        .map(|ch| {
            if ch.is_ascii()
                && (0x20..=0x7e).contains(&(ch as u8))
                && !matches!(ch, '"' | '\\' | ';')
            {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if raw.is_ascii() {
        format!("attachment; filename=\"{ascii}\"")
    } else {
        let mut encoded = String::with_capacity(raw.len() * 3);
        for b in raw.as_bytes() {
            if b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'!' | b'#'
                        | b'$'
                        | b'&'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
            {
                encoded.push(*b as char);
            } else {
                use std::fmt::Write;
                let _ = write!(&mut encoded, "%{b:02X}");
            }
        }
        format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{encoded}")
    }
}

async fn artifact(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path(id): Path<Id>,
    Query(q): Query<ArtifactQ>,
) -> ApiResult<Response> {
    let (_, c) = open(ctx.as_ref(), &id).await?;
    let resp = builds::download_artifact(&c, &q.job, q.number, &q.path).await?;
    let len = resp.content_length();
    let mut out = (
        [
            (header::CONTENT_TYPE, "application/octet-stream".to_string()),
            (
                header::CONTENT_DISPOSITION,
                content_disposition_attachment(&q.path),
            ),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
            (header::CACHE_CONTROL, "no-store".to_string()),
        ],
        Body::from_stream(resp.bytes_stream()),
    )
        .into_response();
    if let Some(len) = len {
        out.headers_mut().insert(header::CONTENT_LENGTH, len.into());
    }
    Ok(out)
}

/// POST …/artifact/save — the artefact written into the person's Downloads
/// folder (the desktop app's download; see `crate::save`).
async fn artifact_save(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path(id): Path<Id>,
    Query(q): Query<ArtifactQ>,
) -> ApiResult<Json<crate::save::Saved>> {
    crate::save::person_only()?;
    let dir = ctx
        .downloads_dir()
        .ok_or_else(|| Error::Invalid("Otto can't find your Downloads folder.".into()))?;
    let (_, c) = open(ctx.as_ref(), &id).await?;
    let resp = builds::download_artifact(&c, &q.job, q.number, &q.path).await?;
    Ok(Json(
        crate::save::to_dir(&dir, &download_name(&q.path), resp.bytes_stream()).await?,
    ))
}

/// POST …/build — start `job` (a multibranch project: scan it).
#[derive(Debug, Deserialize)]
pub struct BuildReq {
    pub job: String,
    #[serde(default)]
    pub parameters: BTreeMap<String, String>,
    #[serde(default)]
    pub confirm_name: Option<String>,
}

/// POST …/abort and …/rebuild.
#[derive(Debug, Deserialize)]
pub struct RunReq {
    pub job: String,
    pub number: u64,
    #[serde(default)]
    pub confirm_name: Option<String>,
}

async fn build(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<BuildReq>,
) -> ApiResult<Json<Triggered>> {
    let (ctl, c) = open(ctx.as_ref(), &id).await?;
    check_confirm(&ctl, &req.job, "build", req.confirm_name.as_deref())?;
    let kinds: BTreeMap<String, String> = jobs::parameters(&c, &req.job)
        .await
        .map(|defs| defs.into_iter().map(|d| (d.name, d.kind)).collect())
        .unwrap_or_default();
    let shown = audited_parameters(&kinds, &req.parameters);
    let params: Vec<(String, String)> = req.parameters.clone().into_iter().collect();
    let t = actions::trigger(&c, &req.job, &params).await?;
    builds::forget_job(&c, &req.job);
    audit(
        ctx.as_ref(),
        &user,
        "build",
        &ctl.id,
        json!({ "job": req.job, "parameters": shown, "queue_id": t.queue_id }),
    )
    .await;
    Ok(Json(t))
}

/// The parameters as the build audit row keeps them: every name; a value
/// only for a parameter the job declares as not a password, and redacted
/// like the log (an audit row lives forever); "set" otherwise.
fn audited_parameters(
    kinds: &BTreeMap<String, String>,
    given: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    given
        .iter()
        .map(|(k, v)| {
            let plain = kinds.get(k).is_some_and(|kind| kind != "password");
            let shown = if plain {
                redact_data_text(v).value
            } else {
                "set".into()
            };
            (k.clone(), shown)
        })
        .collect()
}

async fn abort(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<RunReq>,
) -> ApiResult<axum::http::StatusCode> {
    let (ctl, c) = open(ctx.as_ref(), &id).await?;
    check_confirm(&ctl, &req.job, "abort", req.confirm_name.as_deref())?;
    // A stop on a finished build does nothing: say so instead of "ok".
    if let Some(result) = actions::finished(&c, &req.job, req.number).await? {
        return Err(ApiErr(otto_core::Error::Conflict(format!(
            "{} #{} already finished ({result}): nothing was aborted.",
            req.job, req.number
        ))));
    }
    actions::abort(&c, &req.job, req.number).await?;
    builds::forget(&c, &req.job, req.number);
    audit(
        ctx.as_ref(),
        &user,
        "abort",
        &ctl.id,
        json!({ "job": req.job, "number": req.number }),
    )
    .await;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

async fn rebuild(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<RunReq>,
) -> ApiResult<Json<Triggered>> {
    let (ctl, c) = open(ctx.as_ref(), &id).await?;
    check_confirm(&ctl, &req.job, "rebuild", req.confirm_name.as_deref())?;
    let t = actions::rebuild(&c, &req.job, req.number).await?;
    builds::forget_job(&c, &req.job);
    audit(
        ctx.as_ref(),
        &user,
        "rebuild",
        &ctl.id,
        json!({ "job": req.job, "number": req.number, "queue_id": t.queue_id }),
    )
    .await;
    Ok(Json(t))
}

#[cfg(test)]
mod tests {
    use super::*;
    use otto_core::auth::{with_request_credential, RequestCredential};

    fn controller(env: Environment) -> JenkinsController {
        serde_json::from_value(json!({
            "id": "c1", "name": "ci", "url": "https://ci/", "username": "u", "has_token": true,
            "environment": env, "allow_private": false,
            "created_at": "2026-11-28T00:00:00Z", "updated_at": "2026-11-28T00:00:00Z"
        }))
        .unwrap()
    }

    #[test]
    fn the_log_keeps_its_last_lines_and_counts_the_rest() {
        assert_eq!(keep_tail("a\nb\nc\n", 2), ("b\nc\n", 1));
        assert_eq!(keep_tail("a\nb\nc", 2), ("b\nc", 1));
        assert_eq!(keep_tail("a\nb\n", 2), ("a\nb\n", 0));
        assert_eq!(keep_tail("", 2), ("", 0));
        let big: String = (0..5000).map(|i| format!("line {i}\n")).collect();
        let (kept, dropped) = keep_tail(&big, MAX_LOG_LINES);
        assert_eq!(dropped, 3000);
        assert!(kept.starts_with("line 3000\n") && kept.ends_with("line 4999\n"));
        // max = 0 must drop all lines and keep nothing.
        assert_eq!(keep_tail("a\nb\nc\n", 0), ("", 3));
        assert_eq!(keep_tail("a\nb\nc", 0), ("", 3));
        assert_eq!(keep_tail("", 0), ("", 0));
    }

    #[test]
    fn bound_log_text_reports_truncated_when_lines_are_dropped() {
        let log = "line1\nline2\nline3\nline4\n";
        let (bounded, dropped, omitted, truncated) = bound_log_text(log, 2, 1024, 1024);
        assert_eq!(bounded, "line3\nline4\n");
        assert_eq!(dropped, 2);
        assert_eq!(omitted, 0);
        assert!(
            truncated,
            "truncated must be true when keep_tail drops lines"
        );
        let (_, dropped2, _, truncated2) = bound_log_text("a\nb\n", 2, 1024, 1024);
        assert_eq!(dropped2, 0);
        assert!(!truncated2);
    }

    const GH: &str = "ghp_1234567890abcdef1234567890abcdef1234";

    /// What a person or a commit wrote is redacted like the log (B3): the
    /// page and `otto.jenkins_get_build` read the same view.
    #[test]
    fn parameter_test_and_commit_text_is_redacted() {
        let mut detail: BuildDetail = serde_json::from_value(json!({
            "number": 1, "result": "FAILURE", "building": false, "timestamp": 0, "duration_ms": 0,
            "display_name": "#1", "estimated_duration_ms": 0, "causes": [],
            "parameters": [
                {"name": "GREETING", "value": format!("hi {GH}"), "secret": false},
                {"name": "N", "value": 3, "secret": false},
                {"name": "PW", "secret": true}],
            "changes": [{"commit": "c1", "message": format!("rotate {GH}"), "author": "a"}],
            "artifacts": []
        }))
        .unwrap();
        let mut tests = Some(TestSummary {
            passed: 0,
            failed: 1,
            skipped: 0,
            failures: vec![builds::TestCase {
                enclosing_blocks: Vec::new(),
                class_name: "app.T".into(),
                name: "t".into(),
                status: "FAILED".into(),
                error: Some(format!("token {GH} rejected")),
            }],
            failures_loaded: true,
            next_suite_offset: None,
            truncated: false,
        });
        redact_view(&mut detail, &mut tests);
        let all = serde_json::to_string(&(&detail, &tests)).unwrap();
        assert!(!all.contains(GH), "{all}");
        assert!(all.contains("hi ") && all.contains("rejected"), "{all}");
        assert_eq!(detail.parameters[1].value, Some(json!(3)));
    }

    /// The build audit row keeps every name, a declared non-password value
    /// redacted, and "set" for a password or an undeclared parameter.
    #[test]
    fn the_build_audit_keeps_names_and_redacted_values() {
        let kinds: BTreeMap<String, String> = [("GREETING", "string"), ("PW", "password")]
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .into();
        let given: BTreeMap<String, String> = [("GREETING", GH), ("PW", "pw"), ("OTHER", "x")]
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .into();
        let shown = audited_parameters(&kinds, &given);
        assert_eq!(shown.len(), 3);
        assert!(!shown["GREETING"].contains(GH), "{shown:?}");
        assert_eq!(shown["PW"], "set");
        assert_eq!(shown["OTHER"], "set");
        assert_eq!(
            audited_parameters(&kinds, &[("GREETING".into(), "hello".into())].into())["GREETING"],
            "hello"
        );
    }

    #[test]
    fn a_download_name_is_the_last_segment_without_quotes() {
        assert_eq!(download_name("out/app.txt"), "app.txt");
        assert_eq!(download_name("a/b\"c\n.txt"), "b_c_.txt");
    }

    #[test]
    fn content_disposition_handles_macos_narrow_nbsp_and_unicode_filenames() {
        for raw in [
            "dir/Screenshot 2026-12-18 at 10.00.00\u{202f}AM.png",
            "dir/עברית.pdf",
        ] {
            let val = content_disposition_attachment(raw);
            assert!(
                axum::http::HeaderValue::try_from(val.as_str()).is_ok(),
                "invalid HeaderValue: {val}"
            );
            assert!(val.contains("filename*=UTF-8''"), "{val}");
        }
    }

    /// Decision 8: a person's confirm with the job's name passes; a missing or
    /// wrong one is refused (prod names the typed confirmation); an agent
    /// credential is refused even with the right name.
    #[tokio::test]
    async fn only_a_person_confirms_a_write() {
        let person = RequestCredential::default();
        let agent = RequestCredential {
            agent: true,
            root_withheld: false,
        };
        let dev = controller(Environment::Dev);
        let prod = controller(Environment::Prod);
        let run = |cred, c: JenkinsController, confirm: Option<&'static str>| async move {
            with_request_credential(cred, async move {
                check_confirm(&c, "team/app", "build", confirm)
            })
            .await
        };
        assert!(run(person, dev.clone(), Some("team/app")).await.is_ok());
        assert!(run(person, prod.clone(), Some(" team/app ")).await.is_ok());
        assert!(matches!(
            run(person, dev.clone(), None).await,
            Err(Error::Invalid(_))
        ));
        let typed = run(person, prod.clone(), Some("team")).await.unwrap_err();
        assert!(
            typed.to_string().contains("production controller"),
            "{typed}"
        );
        let refused = run(agent, dev, Some("team/app")).await.unwrap_err();
        assert!(
            matches!(refused, Error::Forbidden(ref m) if m == AGENT_REFUSED),
            "{refused:?}"
        );
        assert!(matches!(
            run(agent, prod, None).await,
            Err(Error::Forbidden(_))
        ));
    }

    #[tokio::test]
    async fn prod_queue_cancel_enforces_confirmation_against_resolved_job_identity() {
        let person = RequestCredential::default();
        let prod = controller(Environment::Prod);
        let dev = controller(Environment::Dev);

        with_request_credential(person, async move {
            // 1. Omitted body/confirmation on Prod is rejected without contacting Jenkins.
            let omitted =
                validate_prod_queue_cancel(&prod, 91, Some("prod/deploy"), None, None).unwrap_err();
            assert!(
                matches!(omitted, Error::Invalid(_))
                    && omitted.to_string().contains("production controller"),
                "{omitted}"
            );

            // 2. Omitted job in request still enforces confirmation against resolved queue task.
            let ok_omitted_job = validate_prod_queue_cancel(
                &prod,
                91,
                Some("prod/deploy"),
                None,
                Some("prod/deploy"),
            );
            assert_eq!(ok_omitted_job.unwrap(), "prod/deploy");

            // 3. Mismatched confirm_name against resolved task is rejected.
            let mismatch = validate_prod_queue_cancel(
                &prod,
                91,
                Some("prod/deploy"),
                Some("prod/deploy"),
                Some("wrong/job"),
            )
            .unwrap_err();
            assert!(matches!(mismatch, Error::Invalid(_)), "{mismatch}");

            // 4. Spoofed `job` + matching spoofed `confirm_name` is rejected when queue resolves to another task.
            let spoofed = validate_prod_queue_cancel(
                &prod,
                91,
                Some("prod/deploy"),
                Some("dev/harmless"),
                Some("dev/harmless"),
            )
            .unwrap_err();
            assert!(
                matches!(spoofed, Error::Invalid(_)) && spoofed.to_string().contains("prod/deploy"),
                "{spoofed}"
            );

            // 5. Correct job + confirmation on Prod passes.
            let ok = validate_prod_queue_cancel(
                &prod,
                91,
                Some("prod/deploy"),
                Some("prod/deploy"),
                Some("prod/deploy"),
            );
            assert_eq!(ok.unwrap(), "prod/deploy");

            // 6. Missing or empty resolved job identity on Prod is rejected even when
            // caller-provided `job` and `confirm_name` match (OT-25.27).
            let missing_resolved = validate_prod_queue_cancel(
                &prod,
                91,
                None,
                Some("prod/deploy"),
                Some("prod/deploy"),
            )
            .unwrap_err();
            assert!(
                matches!(missing_resolved, Error::Invalid(_))
                    && missing_resolved
                        .to_string()
                        .contains("production controller"),
                "{missing_resolved}"
            );
            let empty_resolved = validate_prod_queue_cancel(
                &prod,
                91,
                Some("   "),
                Some("prod/deploy"),
                Some("prod/deploy"),
            )
            .unwrap_err();
            assert!(
                matches!(empty_resolved, Error::Invalid(_)),
                "{empty_resolved}"
            );

            // 7. Lookup failure on Prod returns unavailable (Upstream) even with matching caller fields.
            let lookup_failed = evaluate_prod_queue_lookup(
                &prod,
                91,
                Err(JenkinsError::Upstream("503 Service Unavailable".into())),
                Some("prod/deploy"),
                Some("prod/deploy"),
            )
            .unwrap_err();
            assert!(
                matches!(lookup_failed, Error::Upstream(_))
                    && lookup_failed.to_string().contains("unavailable"),
                "{lookup_failed}"
            );

            // 8. Already-started queue item on Prod returns AlreadyStarted without posting a cancel.
            let already_started = evaluate_prod_queue_lookup(
                &prod,
                91,
                Ok(QueueState {
                    item: QueueItem {
                        id: 91,
                        task: "prod/deploy".into(),
                        why: None,
                        blocked: false,
                        stuck: false,
                        in_queue_since: 1_700_000_000_000,
                    },
                    cancelled: false,
                    build_number: Some(142),
                }),
                Some("prod/deploy"),
                Some("prod/deploy"),
            )
            .unwrap();
            assert!(
                matches!(
                    already_started,
                    ProdQueueCancelGate::AlreadyStarted(
                        actions::QueueCancelOutcome::AlreadyStarted {
                            queue_id: 91,
                            build_number: 142,
                            ..
                        }
                    )
                ),
                "{already_started:?}"
            );

            // 9. Non-prod allows empty confirmation.
            assert!(validate_prod_queue_cancel(&dev, 91, Some("dev/app"), None, None).is_ok());
        })
        .await;
    }

    #[tokio::test]
    async fn prod_queue_cancel_lookup_failure_never_posts_cancellation_even_with_matching_caller_fields(
    ) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let cancel_posts = Arc::new(AtomicUsize::new(0));
        let posts_clone = cancel_posts.clone();

        let app = axum::Router::new()
            .route(
                "/queue/item/{id}/api/json",
                axum::routing::get(|| async { axum::http::StatusCode::SERVICE_UNAVAILABLE }),
            )
            .route(
                "/queue/cancelItem",
                axum::routing::post(move || {
                    let posts = posts_clone.clone();
                    async move {
                        posts.fetch_add(1, Ordering::SeqCst);
                        axum::http::StatusCode::NO_CONTENT
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let prod = controller(Environment::Prod);
        let client = JenkinsClient::new(&crate::client::Target {
            url: format!("http://{addr}/"),
            username: "u".into(),
            token: "t".into(),
            allow_private: true,
        })
        .unwrap();

        let err = with_request_credential(RequestCredential::default(), async {
            execute_queue_cancel(&prod, &client, 91, Some("prod/deploy"), Some("prod/deploy")).await
        })
        .await
        .unwrap_err();

        assert!(
            matches!(err, Error::Upstream(_)) && err.to_string().contains("unavailable"),
            "expected unavailable error, got {err:?}"
        );
        assert_eq!(
            cancel_posts.load(Ordering::SeqCst),
            0,
            "POST queue/cancelItem must NEVER be sent when prod queue lookup fails"
        );
        server.abort();
    }
}
