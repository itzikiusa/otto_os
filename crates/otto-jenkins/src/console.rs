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
use crate::jobs::{self, JobNode, ParamDef};
use crate::nodes::{self, Agents, QueueItem, QueueState};
use crate::JenkinsCtx;

/// Lines one log answer carries at most (design §6: the UI keeps only the
/// visible window plus 2,000 lines); older ones are counted in
/// `dropped_lines`.
pub const MAX_LOG_LINES: usize = 2_000;
/// Builds a job view lists.
const BUILDS_LISTED: usize = 30;
/// Bytes of a long console the first read starts from its end (well over
/// [`MAX_LOG_LINES`] lines); the rest is "open the full log in Jenkins".
const LOG_TAIL_BYTES: u64 = 1024 * 1024;
/// Job-tree levels read when the caller names none: the UI loads deeper
/// folders as they are opened.
pub const DEFAULT_TREE_DEPTH: u8 = 2;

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
        .route("/jenkins/controllers/{id}/job", get(job_view))
        .route(
            "/jenkins/controllers/{id}/build",
            get(build_view).post(build),
        )
        .route("/jenkins/controllers/{id}/log", get(log))
        .route("/jenkins/controllers/{id}/stage-log", get(stage_log))
        .route("/jenkins/controllers/{id}/artifact", get(artifact))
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
    match body.rmatch_indices('\n').nth(max.saturating_sub(1)) {
        Some((i, _)) => (&text[i + 1..], body[..i].matches('\n').count() + 1),
        None => (text, 0),
    }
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
}

#[derive(Deserialize)]
struct JobQ {
    job: String,
}

#[derive(Deserialize)]
struct BuildQ {
    job: String,
    number: u64,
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
}

#[derive(Deserialize)]
struct ArtifactQ {
    job: String,
    number: u64,
    path: String,
}

/// GET …/jobs?folder=&depth= — the tree under `folder` (root when absent),
/// `depth` levels (1–4, default 2) in one request.
async fn job_tree(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path(id): Path<Id>,
    Query(q): Query<TreeQ>,
) -> ApiResult<Json<Vec<JobNode>>> {
    let (_, c) = open(ctx.as_ref(), &id).await?;
    let folder = q.folder.as_deref().filter(|f| !f.is_empty());
    Ok(Json(
        jobs::job_tree(&c, folder, q.depth.unwrap_or(DEFAULT_TREE_DEPTH)).await?,
    ))
}

/// The "Queue n · Agents x/y online" strip and its popover.
#[derive(Debug, Serialize)]
pub struct JenkinsStatus {
    pub queue: Vec<QueueItem>,
    pub agents: Agents,
}

async fn status(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path(id): Path<Id>,
) -> ApiResult<Json<JenkinsStatus>> {
    let (_, c) = open(ctx.as_ref(), &id).await?;
    let (queue, agents) = tokio::join!(nodes::queue(&c), nodes::agents(&c));
    Ok(Json(JenkinsStatus {
        queue: queue?,
        agents: agents?,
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

/// A job: its newest builds, the Build form's parameters, and whether the
/// controller's user may build it.
#[derive(Debug, Serialize)]
pub struct JobView {
    pub builds: Vec<BuildSummary>,
    pub parameters: Vec<ParamDef>,
    pub can_build: bool,
}

async fn job_view(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path(id): Path<Id>,
    Query(q): Query<JobQ>,
) -> ApiResult<Json<JobView>> {
    let (_, c) = open(ctx.as_ref(), &id).await?;
    let (builds, parameters, can_build) = tokio::join!(
        builds::list_builds(&c, &q.job, BUILDS_LISTED),
        jobs::parameters(&c, &q.job),
        jobs::can_build(&c, &q.job),
    );
    Ok(Json(JobView {
        builds: builds?,
        parameters: parameters?,
        can_build: can_build?,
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
    for f in tests.iter_mut().flat_map(|t| &mut t.failures) {
        if let Some(e) = &mut f.error {
            *e = redact_data_text(e).value;
        }
    }
}

async fn build_view(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path(id): Path<Id>,
    Query(q): Query<BuildQ>,
) -> ApiResult<Json<BuildView>> {
    let (_, c) = open(ctx.as_ref(), &id).await?;
    let (detail, stages, tests) = tokio::join!(
        builds::build_detail(&c, &q.job, q.number),
        builds::stages(&c, &q.job, q.number),
        builds::test_summary(&c, &q.job, q.number),
    );
    let mut detail = detail?;
    let (stages, stages_error) = match stages {
        Ok(s) => (s, None),
        Err(e) => (
            Stages {
                source: builds::StageSource::None,
                stages: Vec::new(),
            },
            Some(e.message().to_string()),
        ),
    };
    let (mut tests, tests_error) = match tests {
        Ok(t) => (t, None),
        Err(e) => (None, Some(e.message().to_string())),
    };
    redact_view(&mut detail, &mut tests);
    Ok(Json(BuildView {
        detail,
        stages,
        tests,
        stages_error,
        tests_error,
    }))
}

/// A log answer: the chunk after `start` (its last [`MAX_LOG_LINES`]).
#[derive(Debug, Serialize)]
pub struct LogView {
    #[serde(flatten)]
    pub chunk: LogChunk,
    /// Lines of this chunk left out before `text`.
    pub dropped_lines: usize,
    /// The first read of a long log began at its last [`LOG_TAIL_BYTES`]:
    /// the lines before were not read (nor counted in `dropped_lines`).
    pub truncated: bool,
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
    let truncated = start > q.start;
    let slice_start = if truncated {
        chunk.text.find('\n').map_or(0, |i| i + 1)
    } else {
        0
    };
    let (kept, dropped_lines) = keep_tail(&chunk.text[slice_start..], MAX_LOG_LINES);
    if slice_start > 0 || dropped_lines > 0 {
        chunk.text = kept.to_string();
    }
    Ok(Json(LogView {
        chunk,
        dropped_lines,
        truncated,
    }))
}

#[derive(Debug, Serialize)]
pub struct StageLog {
    pub text: String,
    pub dropped_lines: usize,
}

async fn stage_log(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path(id): Path<Id>,
    Query(q): Query<StageLogQ>,
) -> ApiResult<Json<StageLog>> {
    let (_, c) = open(ctx.as_ref(), &id).await?;
    let text = builds::stage_log(&c, &q.job, q.number, &q.node).await?;
    let (kept, dropped_lines) = keep_tail(&text, MAX_LOG_LINES);
    Ok(Json(StageLog {
        text: kept.to_string(),
        dropped_lines,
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
                format!("attachment; filename=\"{}\"", download_name(&q.path)),
            ),
        ],
        Body::from_stream(resp.bytes_stream()),
    )
        .into_response();
    if let Some(len) = len {
        out.headers_mut().insert(header::CONTENT_LENGTH, len.into());
    }
    Ok(out)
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
    audit(
        ctx.as_ref(),
        &user,
        "build",
        &id,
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
    actions::abort(&c, &req.job, req.number).await?;
    audit(
        ctx.as_ref(),
        &user,
        "abort",
        &id,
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
) -> ApiResult<axum::http::StatusCode> {
    let (ctl, c) = open(ctx.as_ref(), &id).await?;
    check_confirm(&ctl, &req.job, "rebuild", req.confirm_name.as_deref())?;
    actions::rebuild(&c, &req.job, req.number).await?;
    audit(
        ctx.as_ref(),
        &user,
        "rebuild",
        &id,
        json!({ "job": req.job, "number": req.number }),
    )
    .await;
    Ok(axum::http::StatusCode::NO_CONTENT)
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
                class_name: "app.T".into(),
                name: "t".into(),
                status: "FAILED".into(),
                error: Some(format!("token {GH} rejected")),
            }],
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
}
