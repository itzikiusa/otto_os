//! Builds: list, detail, stages, progressive log, tests, artefacts.
//!
//! Stages come from Pipeline Graph View (`{build}/stages/tree`, parallel
//! branches nested as children) when installed, else Stage View
//! (`{build}/wfapi/describe`, flat), else none — settled live on the harness.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::client::{forget_changing, job_path, JResult, JenkinsClient, JenkinsError, FOREVER};

/// One row of a job's build list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BuildSummary {
    pub number: u64,
    /// `SUCCESS`, `FAILURE`, `UNSTABLE`, `ABORTED`, `NOT_BUILT`; `None` while running.
    pub result: Option<String>,
    pub building: bool,
    /// Start, epoch milliseconds.
    pub timestamp: i64,
    pub duration_ms: i64,
}

#[derive(Deserialize)]
pub(crate) struct RawBuild {
    number: u64,
    #[serde(default)]
    result: Option<String>,
    #[serde(default)]
    building: bool,
    #[serde(default)]
    timestamp: i64,
    #[serde(default)]
    duration: i64,
}

impl From<RawBuild> for BuildSummary {
    fn from(b: RawBuild) -> Self {
        Self {
            number: b.number,
            result: b.result,
            building: b.building,
            timestamp: b.timestamp,
            duration_ms: b.duration,
        }
    }
}

fn build_path(job: &str, number: u64) -> String {
    format!("{}{number}/", job_path(job))
}

/// How long a read of a running build is shared: every page polling it
/// costs Jenkins one request a second at most.
pub const LIVE_TTL: Duration = Duration::from_secs(1);
/// The same while it waits for input (a stage is `paused`): an answer given
/// in Jenkins itself shows within this.
pub const PAUSED_TTL: Duration = Duration::from_secs(15);
/// Builds remembered as finished at most (then the set starts over).
const FINISHED_MAX: usize = 50_000;

/// Builds seen finished, and paused builds with when, by
/// [`JenkinsClient::key`] of their path (so per controller and credential).
static FINISHED: LazyLock<Mutex<HashMap<String, i64>>> = LazyLock::new(Mutex::default);
static PAUSED: LazyLock<Mutex<HashMap<String, Instant>>> = LazyLock::new(Mutex::default);

/// A read of `number` saw it `building` or not (started at `started`). A
/// finished build never changes: what is read of it from now on is kept
/// ([`FOREVER`], and on disk for good: [`crate::kept::seal`]), and what was
/// kept while it ran is dropped. The same number with another start time is
/// another build (a recreated job): all of the old one goes.
fn note_state(c: &JenkinsClient, job: &str, number: u64, building: bool, started: i64) {
    if building {
        return;
    }
    let path = build_path(job, number);
    let k = c.key(&path);
    let before = {
        let mut f = FINISHED.lock().unwrap_or_else(|p| p.into_inner());
        if f.len() >= FINISHED_MAX {
            f.clear();
        }
        f.insert(k.clone(), started)
    };
    if before != Some(started) {
        PAUSED.lock().unwrap_or_else(|p| p.into_inner()).remove(&k);
        if before.is_some() {
            crate::client::forget_under(&k);
        }
        forget_changing(&k);
        crate::kept::seal(c, &path, started);
    }
}

/// Forget what is kept of a running build (an abort or an input answered
/// from Otto): its next read asks Jenkins.
pub fn forget(c: &JenkinsClient, job: &str, number: u64) {
    let path = build_path(job, number);
    let k = c.key(&path);
    PAUSED.lock().unwrap_or_else(|p| p.into_inner()).remove(&k);
    forget_changing(&k);
    crate::kept::drop_group(c, &path);
}

/// Forget the saved copies of `job` itself (its build list): a build was
/// started, so its next read waits for Jenkins.
pub fn forget_job(c: &JenkinsClient, job: &str) {
    crate::kept::drop_group(c, &job_path(job));
}

/// Forget what is held in memory (a daemon restart does; tests).
pub fn forget_memory() {
    FINISHED.lock().unwrap_or_else(|p| p.into_inner()).clear();
    PAUSED.lock().unwrap_or_else(|p| p.into_inner()).clear();
}

/// The build waits for input (a stage read in the last [`PAUSED_TTL`] said so).
pub fn is_paused(c: &JenkinsClient, job: &str, number: u64) -> bool {
    let k = c.key(&build_path(job, number));
    let mut p = PAUSED.lock().unwrap_or_else(|p| p.into_inner());
    p.retain(|_, at| at.elapsed() < PAUSED_TTL);
    p.contains_key(&k)
}

/// How long a read of the build may be shared: [`FOREVER`] once it is seen
/// finished (in this run, or sealed on disk before it), [`PAUSED_TTL`]
/// while it waits for input, else [`LIVE_TTL`].
pub fn ttl(c: &JenkinsClient, job: &str, number: u64) -> Duration {
    let path = build_path(job, number);
    let known = match FINISHED
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .entry(c.key(&path))
    {
        std::collections::hash_map::Entry::Occupied(_) => true,
        std::collections::hash_map::Entry::Vacant(v) => crate::kept::sealed(c, &path)
            .map(|started| v.insert(started))
            .is_some(),
    };
    if known {
        FOREVER
    } else if is_paused(c, job, number) {
        PAUSED_TTL
    } else {
        LIVE_TTL
    }
}

/// GET a build's `rest` (after `<job>/<number>/`) as JSON, shared for [`ttl`].
async fn build_json<T: serde::de::DeserializeOwned>(
    c: &JenkinsClient,
    job: &str,
    number: u64,
    rest: &str,
) -> JResult<T> {
    c.get_json_shared(
        &format!("{}{rest}", build_path(job, number)),
        ttl(c, job, number),
    )
    .await
}

/// One build's state (number, result, building, start, duration).
pub async fn summary(c: &JenkinsClient, job: &str, number: u64) -> JResult<BuildSummary> {
    let raw: RawBuild = build_json(
        c,
        job,
        number,
        "api/json?tree=number,result,building,timestamp,duration",
    )
    .await?;
    note_state(c, job, number, raw.building, raw.timestamp);
    Ok(raw.into())
}

/// The newest `limit` builds of `job`, newest first.
pub async fn list_builds(c: &JenkinsClient, job: &str, limit: usize) -> JResult<Vec<BuildSummary>> {
    #[derive(Deserialize)]
    struct Raw {
        #[serde(default)]
        builds: Vec<RawBuild>,
    }
    let raw: Raw = c
        .get_json_shared(
            &format!(
                "{}api/json?tree=builds[number,result,building,timestamp,duration]{{0,{}}}",
                job_path(job),
                limit.clamp(1, 100)
            ),
            Duration::ZERO,
        )
        .await?;
    for b in &raw.builds {
        note_state(c, job, b.number, b.building, b.timestamp);
    }
    Ok(raw.builds.into_iter().map(Into::into).collect())
}

/// A parameter value of a build. Password values are never read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BuildParam {
    pub name: String,
    /// The value; `None` for a password parameter (shown as "set").
    pub value: Option<Value>,
    pub secret: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BuildChange {
    /// Stable only within this build. Never expose controller-specific repository metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository_group: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<usize>,
    pub commit: String,
    pub message: String,
    pub author: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Artifact {
    pub file_name: String,
    pub relative_path: String,
}

fn default_true() -> bool {
    true
}

fn is_true(b: &bool) -> bool {
    *b
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// One typed cause entry on a build (for exact rebuild/replay correlation).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildCauseInfo {
    pub short_description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    /// `ReplayCause.originalNumber` when Jenkins supplies it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_number: Option<u64>,
}

/// Compact build cause record for bounded rebuild/replay correlation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildCauses {
    pub number: u64,
    pub building: bool,
    pub causes: Vec<BuildCauseInfo>,
}

/// The build page header: status, causes, parameters, revision, changes,
/// artefacts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BuildDetail {
    #[serde(flatten)]
    pub summary: BuildSummary,
    pub display_name: String,
    pub estimated_duration_ms: i64,
    /// "Started by user otto-builder", "Replayed #3", …
    pub causes: Vec<String>,
    pub parameters: Vec<BuildParam>,
    /// The job's own checkout: the LAST `BuildData` (libraries come first).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub changes: Vec<BuildChange>,
    pub artifacts: Vec<Artifact>,
    /// `false` when `changes` and `artifacts` were omitted for a fast header/live read.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub extras_loaded: bool,
}

/// Status, causes, parameters, revision, changes and artefacts of one build.
pub async fn build_detail(c: &JenkinsClient, job: &str, number: u64) -> JResult<BuildDetail> {
    let v: Value = build_json(
        c,
        job,
        number,
        "api/json?tree=number,result,building,timestamp,duration,estimatedDuration,displayName,\
         artifacts[fileName,relativePath],actions[_class,causes[shortDescription],parameters[_class,name,value],\
         lastBuiltRevision[SHA1,branch[name]]],changeSets[items[commitId,msg,author[fullName]],repositoryId]",
    )
    .await?;
    let detail = parse_detail(&v);
    note_state(
        c,
        job,
        number,
        detail.summary.building,
        detail.summary.timestamp,
    );
    Ok(detail)
}

/// Header fields of one build without secondary `artifacts` or `changeSets`.
pub async fn build_header_detail(
    c: &JenkinsClient,
    job: &str,
    number: u64,
) -> JResult<BuildDetail> {
    let v: Value = build_json(
        c,
        job,
        number,
        "api/json?tree=number,result,building,timestamp,duration,estimatedDuration,displayName,\
         actions[_class,causes[shortDescription],parameters[_class,name,value],\
         lastBuiltRevision[SHA1,branch[name]]]",
    )
    .await?;
    let mut detail = parse_detail(&v);
    note_state(
        c,
        job,
        number,
        detail.summary.building,
        detail.summary.timestamp,
    );
    detail.extras_loaded = false;
    Ok(detail)
}

/// Lightweight status fields for running-build polling (no actions, changes, or artifacts).
pub async fn build_live_detail(c: &JenkinsClient, job: &str, number: u64) -> JResult<BuildDetail> {
    let v: Value = build_json(
        c,
        job,
        number,
        "api/json?tree=number,result,building,timestamp,duration,estimatedDuration,displayName",
    )
    .await?;
    let mut detail = parse_detail(&v);
    note_state(
        c,
        job,
        number,
        detail.summary.building,
        detail.summary.timestamp,
    );
    detail.extras_loaded = false;
    Ok(detail)
}

/// Secondary build collections (`changeSets` and `artifacts`), loaded on demand.
pub async fn build_extras(
    c: &JenkinsClient,
    job: &str,
    number: u64,
) -> JResult<(Vec<BuildChange>, Vec<Artifact>)> {
    let v: Value = build_json(
        c,
        job,
        number,
        "api/json?tree=artifacts[fileName,relativePath],changeSets[items[commitId,msg,author[fullName]],repositoryId]",
    )
    .await?;
    let d = parse_detail(&v);
    Ok((d.changes, d.artifacts))
}

/// Compact build causes for the newest `limit` builds in a single bounded read.
pub async fn list_build_causes(
    c: &JenkinsClient,
    job: &str,
    limit: usize,
) -> JResult<Vec<BuildCauses>> {
    let v: Value = c
        .get_json(&format!(
            "{}api/json?tree=builds[number,building,actions[_class,causes[_class,shortDescription,originalNumber]]]{{0,{}}}",
            job_path(job),
            limit.clamp(1, 30)
        ))
        .await?;
    Ok(v.get("builds")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|b| {
            let causes = b
                .get("actions")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .flat_map(|a| {
                    a.get("causes")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                })
                .map(|cause| BuildCauseInfo {
                    short_description: s(cause, "shortDescription"),
                    class: cause
                        .get("_class")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    original_number: cause.get("originalNumber").and_then(Value::as_u64),
                })
                .collect();
            BuildCauses {
                number: b.get("number").and_then(Value::as_u64).unwrap_or_default(),
                building: b.get("building").and_then(Value::as_bool).unwrap_or(false),
                causes,
            }
        })
        .collect())
}

/// Same as [`build_detail`] plus the remote URLs from the last `BuildData`
/// action, in a single Jenkins GET (used by `diagnose`).
pub(crate) async fn build_detail_with_remotes(
    c: &JenkinsClient,
    job: &str,
    number: u64,
) -> JResult<(BuildDetail, Vec<String>)> {
    let v: Value = c
        .get_json(&format!(
            "{}api/json?tree=number,result,building,timestamp,duration,estimatedDuration,displayName,\
             artifacts[fileName,relativePath],actions[_class,causes[shortDescription],parameters[_class,name,value],\
             lastBuiltRevision[SHA1,branch[name]],remoteUrls],changeSets[items[commitId,msg,author[fullName]],repositoryId]",
            build_path(job, number)
        ))
        .await?;
    let remotes = v
        .get("actions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|a| a.get("remoteUrls").and_then(Value::as_array))
        .next_back()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    let detail = if v.get("number").is_some() {
        parse_detail(&v)
    } else {
        // Fallback for mocks that dispatch `remoteUrls` separately from build detail.
        build_detail(c, job, number).await?
    };
    Ok((detail, remotes))
}

fn s(v: &Value, k: &str) -> String {
    v.get(k)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

pub(crate) fn parse_detail(v: &Value) -> BuildDetail {
    let actions = v
        .get("actions")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut causes = Vec::new();
    let mut parameters = Vec::new();
    let mut revision = None;
    let mut branch = None;
    for a in actions {
        for cause in a
            .get("causes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            causes.push(s(cause, "shortDescription"));
        }
        for p in a
            .get("parameters")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let secret = p
                .get("_class")
                .and_then(Value::as_str)
                .is_some_and(|c| c.contains("Password"));
            parameters.push(BuildParam {
                name: s(p, "name"),
                value: if secret {
                    None
                } else {
                    p.get("value").cloned()
                },
                secret,
            });
        }
        if let Some(rev) = a.get("lastBuiltRevision") {
            revision = rev.get("SHA1").and_then(Value::as_str).map(str::to_string);
            branch = rev
                .get("branch")
                .and_then(Value::as_array)
                .and_then(|b| b.first())
                .map(|b| s(b, "name"));
        }
    }
    // Keep checkout provenance. Some SCMs supply a repository id, while
    // others only identify the checkout. Never infer a repo from the SHA.
    let mut repositories = std::collections::HashMap::new();
    let mut changes = Vec::new();
    for (index, cs) in v
        .get("changeSets")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
    {
        let repository_group = cs
            .get("repositoryId")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .map(|id| {
                let next = repositories.len() + 1;
                *repositories.entry(id).or_insert(next)
            });
        for i in cs
            .get("items")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            changes.push(BuildChange {
                repository_group,
                checkout: Some(index + 1),
                commit: s(i, "commitId"),
                message: s(i, "msg"),
                author: i
                    .get("author")
                    .map(|a| s(a, "fullName"))
                    .unwrap_or_default(),
            });
        }
    }
    let artifacts = v
        .get("artifacts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|a| Artifact {
            file_name: s(a, "fileName"),
            relative_path: s(a, "relativePath"),
        })
        .collect();
    BuildDetail {
        summary: BuildSummary {
            number: v.get("number").and_then(Value::as_u64).unwrap_or_default(),
            result: v.get("result").and_then(Value::as_str).map(str::to_string),
            building: v.get("building").and_then(Value::as_bool).unwrap_or(false),
            timestamp: v
                .get("timestamp")
                .and_then(Value::as_i64)
                .unwrap_or_default(),
            duration_ms: v
                .get("duration")
                .and_then(Value::as_i64)
                .unwrap_or_default(),
        },
        display_name: s(v, "displayName"),
        estimated_duration_ms: v
            .get("estimatedDuration")
            .and_then(Value::as_i64)
            .unwrap_or_default(),
        causes,
        parameters,
        revision,
        branch,
        changes,
        artifacts,
        extras_loaded: true,
    }
}

/// Which plugin a stage list came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageSource {
    GraphView,
    StageView,
    /// Neither plugin answered: console only.
    None,
}

/// One stage (or parallel branch) of a run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stage {
    /// Flow-node id (`stages/log?nodeId=` / `execution/node/<id>`).
    pub id: String,
    pub name: String,
    /// Lower-case: `success`, `failed`, `running`, `skipped`,
    /// `aborted`, `unstable`, `not_built`, `paused`, `queued`, …
    pub status: String,
    pub start_ms: i64,
    pub duration_ms: i64,
    /// Parallel branches of this stage (Graph View only; Stage View is flat).
    pub children: Vec<Stage>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stages {
    pub source: StageSource,
    pub stages: Vec<Stage>,
}

fn graph_stage(v: &Value) -> Stage {
    Stage {
        id: s(v, "id"),
        name: s(v, "name"),
        status: s(v, "state").to_ascii_lowercase(),
        start_ms: v
            .get("startTimeMillis")
            .and_then(Value::as_i64)
            .unwrap_or_default(),
        duration_ms: v
            .get("totalDurationMillis")
            .and_then(Value::as_i64)
            .unwrap_or_default(),
        children: v
            .get("children")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(graph_stage)
            .collect(),
    }
}

/// Stage View says `FAILED`, `IN_PROGRESS`, `NOT_EXECUTED`, …; mapped onto
/// Graph View's lower-case words so callers see one vocabulary.
fn wfapi_status(raw: &str) -> String {
    match raw {
        "IN_PROGRESS" => "running".into(),
        "NOT_EXECUTED" => "skipped".into(),
        "PAUSED_PENDING_INPUT" => "paused".into(),
        other => other.to_ascii_lowercase(),
    }
}

/// Cached per-controller stage plugin capability (`GraphView` vs `StageView`),
/// avoiding a wasted 404 RTT on every 3 s refresh for StageView-only
/// controllers. Kept until an unexpected 404 or an edit of the controller
/// (a plugin is rarely removed; an expiry only re-paid the probe after idling).
static STAGE_SOURCE: LazyLock<Mutex<HashMap<String, StageSource>>> = LazyLock::new(Mutex::default);

fn cached_stage_source(base_url: &str) -> Option<StageSource> {
    STAGE_SOURCE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(base_url)
        .copied()
}

pub(crate) fn remember_stage_source(base_url: &str, src: StageSource) {
    if matches!(src, StageSource::GraphView | StageSource::StageView) {
        let mut map = STAGE_SOURCE.lock().unwrap_or_else(|p| p.into_inner());
        map.insert(base_url.to_string(), src);
    }
}

/// Evict cached stage-plugin capability for a controller (on edit/delete or
/// unexpected 404).
pub(crate) fn forget_stage_source(base_url: &str) {
    STAGE_SOURCE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(base_url);
}

fn parse_graph_stages(v: &Value) -> Stages {
    let list = v
        .pointer("/data/stages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Stages {
        source: StageSource::GraphView,
        stages: list.iter().map(graph_stage).collect(),
    }
}

fn parse_wfapi_stages(v: &Value) -> Stages {
    Stages {
        source: StageSource::StageView,
        stages: v
            .get("stages")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|st| Stage {
                id: s(st, "id"),
                name: s(st, "name"),
                status: wfapi_status(&s(st, "status")),
                start_ms: st
                    .get("startTimeMillis")
                    .and_then(Value::as_i64)
                    .unwrap_or_default(),
                duration_ms: st
                    .get("durationMillis")
                    .and_then(Value::as_i64)
                    .unwrap_or_default(),
                children: Vec::new(),
            })
            .collect(),
    }
}

/// The stages of a run, from whichever plugin the controller has.
/// Caches `GraphView` vs `StageView` per controller for 10 min so StageView
/// controllers don't eat a `stages/tree` 404 RTT on every refresh.
pub async fn stages(c: &JenkinsClient, job: &str, number: u64) -> JResult<Stages> {
    let s = stages_read(c, job, number).await?;
    let k = c.key(&build_path(job, number));
    let mut paused = PAUSED.lock().unwrap_or_else(|p| p.into_inner());
    if s.stages.iter().any(|s| s.status == "paused") {
        paused.insert(k, Instant::now());
    } else {
        paused.remove(&k);
    }
    Ok(s)
}

async fn stages_read(c: &JenkinsClient, job: &str, number: u64) -> JResult<Stages> {
    let base = c.base().as_str();
    if cached_stage_source(base) == Some(StageSource::StageView) {
        match build_json::<Value>(c, job, number, "wfapi/describe").await {
            Ok(v) => return Ok(parse_wfapi_stages(&v)),
            Err(JenkinsError::NotFound(_)) => {
                // Unexpected 404: invalidate cache and probe normally (could be
                // a freestyle build or controller plugin change).
                forget_stage_source(base);
            }
            Err(e) => return Err(e),
        }
    }
    match build_json::<Value>(c, job, number, "stages/tree").await {
        Ok(v) => {
            remember_stage_source(base, StageSource::GraphView);
            return Ok(parse_graph_stages(&v));
        }
        Err(JenkinsError::NotFound(_)) => {
            if cached_stage_source(base) == Some(StageSource::GraphView) {
                forget_stage_source(base);
            }
        }
        Err(e) => return Err(e),
    }
    match build_json::<Value>(c, job, number, "wfapi/describe").await {
        Ok(v) => {
            remember_stage_source(base, StageSource::StageView);
            Ok(parse_wfapi_stages(&v))
        }
        Err(JenkinsError::NotFound(_)) => Ok(Stages {
            source: StageSource::None,
            stages: Vec::new(),
        }),
        Err(e) => Err(e),
    }
}

/// One read of the console from a byte offset.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LogChunk {
    /// The text after `start` as `consoleText` shows it: hidden console
    /// notes removed, CRLF line ends as LF.
    pub text: String,
    /// The offset to ask for next (`X-Text-Size`).
    pub next_offset: u64,
    /// `X-More-Data: true`: the build is still writing.
    pub more: bool,
}

/// Jenkins embeds hidden console notes (`ESC[8mha:<base64>ESC[0m`) in
/// `progressiveText`; `consoleText` strips them, so do we.
/// Borrows `raw` with zero allocations when no console notes are present.
pub fn strip_console_notes_cow(raw: &str) -> Cow<'_, str> {
    const OPEN: &str = "\u{1b}[8mha:";
    const CLOSE: &str = "\u{1b}[0m";
    let Some(first) = raw.find(OPEN) else {
        return Cow::Borrowed(raw);
    };
    let mut out = String::with_capacity(raw.len());
    out.push_str(&raw[..first]);
    let mut rest = match raw[first..].find(CLOSE) {
        Some(j) => &raw[first + j + CLOSE.len()..],
        None => "",
    };
    while let Some(i) = rest.find(OPEN) {
        out.push_str(&rest[..i]);
        match rest[i..].find(CLOSE) {
            Some(j) => rest = &rest[i + j + CLOSE.len()..],
            None => {
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    Cow::Owned(out)
}

/// Jenkins embeds hidden console notes (`ESC[8mha:<base64>ESC[0m`) in
/// `progressiveText`; `consoleText` strips them, so do we.
pub fn strip_console_notes(raw: &str) -> String {
    strip_console_notes_cow(raw).into_owned()
}

fn clean_log_text(raw: String) -> String {
    let stripped = match strip_console_notes_cow(&raw) {
        Cow::Borrowed(_) => raw,
        Cow::Owned(s) => s,
    };
    if stripped.contains('\r') {
        stripped.replace("\r\n", "\n")
    } else {
        stripped
    }
}

/// The console's size in (LF) bytes: a HEAD answers `X-Text-Size` without the
/// body (a `start` past the end would make Jenkins send all of it).
pub async fn log_size(c: &JenkinsClient, job: &str, number: u64) -> JResult<u64> {
    let head = c
        .send(
            reqwest::Method::HEAD,
            &format!("{}logText/progressiveText?start=0", build_path(job, number)),
            None,
            0,
        )
        .await?;
    Ok(head
        .header("x-text-size")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0))
}

/// The console from byte `start` (`logText/progressiveText`).
pub async fn progressive_log(
    c: &JenkinsClient,
    job: &str,
    number: u64,
    start: u64,
) -> JResult<LogChunk> {
    let reply = c
        .get(&format!(
            "{}logText/progressiveText?start={start}",
            build_path(job, number)
        ))
        .await?;
    let next_offset = reply
        .header("x-text-size")
        .and_then(|v| v.parse().ok())
        .unwrap_or(start);
    let more = reply.header("x-more-data") == Some("true");
    Ok(LogChunk {
        text: clean_log_text(reply.into_text()),
        next_offset,
        more,
    })
}

/// Rolling tail byte budget retained in memory when streaming a stage log.
pub const STAGE_LOG_KEEP_BYTES: usize = 512 * 1024;
/// Hard byte budget for newly appended content on a stage-log follow.
pub const STAGE_LOG_MAX_READ_BYTES: usize = 8 * 1024 * 1024;
/// Per-request time budget for a stage-log read.
pub const STAGE_LOG_TIMEOUT: Duration = Duration::from_secs(10);

/// Bounded tail (or incremental delta) of one stage node's log.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StageLogChunk {
    pub text: String,
    pub next_offset: u64,
    pub dropped_lines: usize,
    pub truncated: bool,
    pub incremental: bool,
}

/// Stream one stage node's log (Graph View's `stages/log?nodeId=`) using a
/// bounded rolling tail window and stage-specific byte/time budgets.
/// When `start` is provided, bytes before `start` are skipped without buffering
/// so live ticks only clean and return the newly appended suffix.
pub async fn stage_log_tail(
    c: &JenkinsClient,
    job: &str,
    number: u64,
    node_id: &str,
    start: Option<u64>,
) -> JResult<StageLogChunk> {
    let path = format!(
        "{}stages/log?nodeId={}",
        build_path(job, number),
        crate::client::encode_segment(node_id)
    );
    let skip = start.unwrap_or(0);
    let mut tail = c
        .get_tail(
            &path,
            skip,
            STAGE_LOG_KEEP_BYTES,
            STAGE_LOG_MAX_READ_BYTES,
            STAGE_LOG_TIMEOUT,
        )
        .await?;
    // If the stage log shrank below `start`, fall back to a fresh tail read.
    if skip > 0 && !tail.incremental {
        tail = c
            .get_tail(
                &path,
                0,
                STAGE_LOG_KEEP_BYTES,
                STAGE_LOG_MAX_READ_BYTES,
                STAGE_LOG_TIMEOUT,
            )
            .await?;
    }
    let raw = String::from_utf8(tail.body)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
    Ok(StageLogChunk {
        text: clean_log_text(raw),
        next_offset: tail.total_bytes,
        dropped_lines: tail.dropped_lines,
        truncated: tail.truncated,
        incremental: tail.incremental,
    })
}

/// The log of one stage node (Graph View's `stages/log?nodeId=`), bounded by
/// stage byte and time budgets.
pub async fn stage_log(
    c: &JenkinsClient,
    job: &str,
    number: u64,
    node_id: &str,
) -> JResult<String> {
    Ok(stage_log_tail(c, job, number, node_id, None).await?.text)
}

/// A failed (or skipped) test case.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TestCase {
    /// Jenkins JUnit pipeline block ids, when supplied. Only exact Graph View
    /// stage ids can be linked, never a failure name or a log fragment.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enclosing_blocks: Vec<String>,
    pub class_name: String,
    pub name: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TestSummary {
    pub passed: u64,
    pub failed: u64,
    pub skipped: u64,
    /// Failing cases first, at most [`MAX_TEST_CASES`].
    pub failures: Vec<TestCase>,
    /// `false` when only counts were returned and failure details should be fetched on demand.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub failures_loaded: bool,
    /// Suite offset to resume failure discovery from when more suites remain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_suite_offset: Option<usize>,
    /// `true` when failure discovery stopped early due to deadline or caps.
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncated: bool,
}

pub const MAX_TEST_CASES: usize = 200;
/// Bounded suite page size when fetching JUnit failure details (M06).
const TEST_SUITES_PAGE_SIZE: usize = 50;
/// Safety ceiling on total suite pages scanned for a build.
const MAX_TEST_SUITE_PAGES: usize = 200;
/// Maximum suite pages fetched in a single API call so one build never stalls on 200 serial reads.
const MAX_TEST_SUITE_PAGES_PER_CALL: usize = 10;
/// Wall-clock deadline for one JUnit failure discovery call.
pub const TEST_DISCOVERY_DEADLINE: Duration = Duration::from_secs(5);

#[derive(Deserialize)]
struct RawTestCounts {
    #[serde(rename = "passCount", default)]
    pass_count: u64,
    #[serde(rename = "failCount", default)]
    fail_count: u64,
    #[serde(rename = "skipCount", default)]
    skip_count: u64,
}

#[derive(Deserialize)]
struct RawTestCase {
    #[serde(rename = "className", default)]
    class_name: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    status: String,
    #[serde(rename = "errorDetails", default)]
    error_details: Option<String>,
}

/// Stream-parse a JUnit `suites` JSON payload, retaining only failing cases up
/// to `limit` without building a full `serde_json::Value` DOM or retaining
/// passing cases in memory. Returns `(failures, suites_seen)`.
fn parse_failed_cases_page(bytes: &[u8], limit: usize) -> JResult<(Vec<TestCase>, usize)> {
    use serde::de::{self, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};

    struct SuiteSeed<'a> {
        failures: &'a mut Vec<TestCase>,
        limit: usize,
    }

    impl<'de> de::DeserializeSeed<'de> for SuiteSeed<'_> {
        type Value = ();

        fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
            struct SuiteVisitor<'a> {
                failures: &'a mut Vec<TestCase>,
                limit: usize,
            }
            impl<'de> Visitor<'de> for SuiteVisitor<'_> {
                type Value = ();
                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("a JUnit suite object")
                }
                fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
                    let start = self.failures.len();
                    let mut blocks = Vec::new();
                    while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                        if key == "enclosingBlocks" && start < self.limit {
                            if let Some(ids) = map.next_value::<Option<Vec<Value>>>()? {
                                blocks = ids
                                    .iter()
                                    .filter_map(|id| {
                                        if let Some(n) = id.as_u64() {
                                            return Some(n.to_string());
                                        }
                                        let id = id.as_str()?;
                                        (!id.is_empty()
                                            && id.len() <= 32
                                            && id.bytes().all(|b| b.is_ascii_digit()))
                                        .then(|| id.to_owned())
                                    })
                                    .take(32)
                                    .collect();
                            }
                        } else if key == "cases" && self.failures.len() < self.limit {
                            map.next_value_seed(CasesSeed {
                                failures: self.failures,
                                limit: self.limit,
                            })?;
                        } else {
                            let _: IgnoredAny = map.next_value()?;
                        }
                    }
                    for case in &mut self.failures[start..] {
                        case.enclosing_blocks.clone_from(&blocks);
                    }
                    Ok(())
                }
            }
            deserializer.deserialize_map(SuiteVisitor {
                failures: self.failures,
                limit: self.limit,
            })
        }
    }

    struct CasesSeed<'a> {
        failures: &'a mut Vec<TestCase>,
        limit: usize,
    }

    impl<'de> de::DeserializeSeed<'de> for CasesSeed<'_> {
        type Value = ();

        fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
            struct CasesVisitor<'a> {
                failures: &'a mut Vec<TestCase>,
                limit: usize,
            }
            impl<'de> Visitor<'de> for CasesVisitor<'_> {
                type Value = ();
                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("a JUnit cases sequence")
                }
                fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
                    while self.failures.len() < self.limit {
                        let Some(raw) = seq.next_element::<RawTestCase>()? else {
                            return Ok(());
                        };
                        if matches!(raw.status.as_str(), "FAILED" | "REGRESSION") {
                            self.failures.push(TestCase {
                                enclosing_blocks: Vec::new(),
                                class_name: raw.class_name,
                                name: raw.name,
                                status: raw.status,
                                error: raw.error_details,
                            });
                        }
                    }
                    while seq.next_element::<IgnoredAny>()?.is_some() {}
                    Ok(())
                }
            }
            deserializer.deserialize_seq(CasesVisitor {
                failures: self.failures,
                limit: self.limit,
            })
        }
    }

    struct SuitesSeed<'a> {
        failures: &'a mut Vec<TestCase>,
        limit: usize,
    }

    impl<'de> de::DeserializeSeed<'de> for SuitesSeed<'_> {
        type Value = usize;

        fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<usize, D::Error> {
            struct SuitesVisitor<'a> {
                failures: &'a mut Vec<TestCase>,
                limit: usize,
            }
            impl<'de> Visitor<'de> for SuitesVisitor<'_> {
                type Value = usize;
                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("a JUnit suites sequence")
                }
                fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<usize, A::Error> {
                    let mut seen = 0usize;
                    while self.failures.len() < self.limit {
                        if seq
                            .next_element_seed(SuiteSeed {
                                failures: self.failures,
                                limit: self.limit,
                            })?
                            .is_none()
                        {
                            return Ok(seen);
                        }
                        seen += 1;
                    }
                    while seq.next_element::<IgnoredAny>()?.is_some() {
                        seen += 1;
                    }
                    Ok(seen)
                }
            }
            deserializer.deserialize_seq(SuitesVisitor {
                failures: self.failures,
                limit: self.limit,
            })
        }
    }

    struct ReportSeed {
        limit: usize,
    }

    impl<'de> de::DeserializeSeed<'de> for ReportSeed {
        type Value = (Vec<TestCase>, usize);

        fn deserialize<D: Deserializer<'de>>(
            self,
            deserializer: D,
        ) -> Result<Self::Value, D::Error> {
            struct ReportVisitor {
                limit: usize,
            }
            impl<'de> Visitor<'de> for ReportVisitor {
                type Value = (Vec<TestCase>, usize);
                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("a JUnit testReport object")
                }
                fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                    let mut failures = Vec::new();
                    let mut suites_seen = 0usize;
                    while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                        if key == "suites" {
                            suites_seen = map.next_value_seed(SuitesSeed {
                                failures: &mut failures,
                                limit: self.limit,
                            })?;
                        } else {
                            let _: IgnoredAny = map.next_value()?;
                        }
                    }
                    Ok((failures, suites_seen))
                }
            }
            deserializer.deserialize_map(ReportVisitor { limit: self.limit })
        }
    }

    let mut de = serde_json::Deserializer::from_slice(bytes);
    de::DeserializeSeed::deserialize(ReportSeed { limit }, &mut de)
        .map_err(|e| JenkinsError::Upstream(format!("testReport JSON: {e}")))
}

/// Fetch ONLY the JUnit pass/fail/skip counts in one cheap request (no suite paging).
/// `None` when the build recorded no tests.
pub async fn test_counts(
    c: &JenkinsClient,
    job: &str,
    number: u64,
) -> JResult<Option<TestSummary>> {
    let base = build_path(job, number);
    let counts_path = format!("{base}testReport/api/json?tree=failCount,passCount,skipCount");
    let counts: RawTestCounts = match c.get_json_shared(&counts_path, ttl(c, job, number)).await {
        Ok(v) => v,
        Err(JenkinsError::NotFound(_)) => return Ok(None),
        Err(e) => return Err(e),
    };
    let has_failures = counts.fail_count > 0;
    Ok(Some(TestSummary {
        passed: counts.pass_count,
        failed: counts.fail_count,
        skipped: counts.skip_count,
        failures: Vec::new(),
        failures_loaded: !has_failures,
        next_suite_offset: has_failures.then_some(0),
        truncated: false,
    }))
}

/// Fetch JUnit failure details starting at `start_suite`, bounded by
/// `MAX_TEST_SUITE_PAGES_PER_CALL`, `max_failures`, and an overall wall-clock
/// `deadline`. Returns continuation metadata (`next_suite_offset`) when more
/// suites remain so the caller can page on demand without blocking the build page.
pub async fn test_failures_page(
    c: &JenkinsClient,
    job: &str,
    number: u64,
    start_suite: usize,
    max_failures: usize,
    deadline: Duration,
) -> JResult<Option<TestSummary>> {
    let base = build_path(job, number);
    let counts_path = format!("{base}testReport/api/json?tree=failCount,passCount,skipCount");
    let counts: RawTestCounts = match c.get_json_shared(&counts_path, ttl(c, job, number)).await {
        Ok(v) => v,
        Err(JenkinsError::NotFound(_)) => return Ok(None),
        Err(e) => return Err(e),
    };
    if counts.fail_count == 0 {
        return Ok(Some(TestSummary {
            passed: counts.pass_count,
            failed: 0,
            skipped: counts.skip_count,
            failures: Vec::new(),
            failures_loaded: true,
            next_suite_offset: None,
            truncated: false,
        }));
    }

    let want = usize::try_from(counts.fail_count)
        .unwrap_or(max_failures)
        .min(max_failures);
    let max_suite_offset = MAX_TEST_SUITE_PAGES * TEST_SUITES_PAGE_SIZE;
    let mut failures = Vec::with_capacity(want.min(MAX_TEST_CASES));
    let mut next_offset = start_suite;
    let mut more_suites = false;
    let mut hit_deadline = false;
    let stop_at = Instant::now() + deadline;

    for page in 0..MAX_TEST_SUITE_PAGES_PER_CALL {
        if next_offset >= max_suite_offset {
            break;
        }
        let remaining = want.saturating_sub(failures.len());
        if remaining == 0 {
            break;
        }
        if page > 0 && Instant::now() >= stop_at {
            hit_deadline = true;
            more_suites = true;
            break;
        }
        let start = next_offset;
        let end = start + TEST_SUITES_PAGE_SIZE;
        let path = format!(
            "{base}testReport/api/json?tree=suites[cases[className,name,status,errorDetails],enclosingBlocks]{{{start},{end}}}"
        );
        let remain_budget = stop_at
            .checked_duration_since(Instant::now())
            .unwrap_or(Duration::from_millis(1));
        let reply =
            match tokio::time::timeout(remain_budget, c.get_shared(&path, ttl(c, job, number)))
                .await
            {
                Ok(Ok(r)) => r,
                Ok(Err(JenkinsError::NotFound(_))) => {
                    more_suites = false;
                    break;
                }
                Ok(Err(e)) => return Err(e),
                Err(_) => {
                    hit_deadline = true;
                    more_suites = true;
                    break;
                }
            };
        let (mut page_failures, suites_seen) = parse_failed_cases_page(&reply, remaining)?;
        failures.append(&mut page_failures);
        next_offset = start + suites_seen;
        // Stop once we have reached the end of the suites list (or when a
        // server ignored the range slice and returned every suite at once).
        if suites_seen != TEST_SUITES_PAGE_SIZE {
            more_suites = false;
            break;
        }
        more_suites = failures.len() < want && next_offset < max_suite_offset;
    }

    let next_suite_offset = (more_suites && failures.len() < want).then_some(next_offset);
    let truncated = hit_deadline
        || next_suite_offset.is_some()
        || (counts.fail_count as usize > failures.len()
            && start_suite == 0
            && failures.len() >= want);

    Ok(Some(TestSummary {
        passed: counts.pass_count,
        failed: counts.fail_count,
        skipped: counts.skip_count,
        failures,
        failures_loaded: true,
        next_suite_offset,
        truncated,
    }))
}

/// The JUnit summary of a build; `None` when the build recorded no tests.
///
/// Loads counts first (`failCount,passCount,skipCount`) so passing suites never
/// transfer or parse their full case lists; when failures exist, pages suites
/// in bounded slices under [`TEST_DISCOVERY_DEADLINE`] and stops as soon as all
/// failures, [`MAX_TEST_CASES`], or the deadline/page budget is reached.
pub async fn test_summary(
    c: &JenkinsClient,
    job: &str,
    number: u64,
) -> JResult<Option<TestSummary>> {
    test_failures_page(c, job, number, 0, MAX_TEST_CASES, TEST_DISCOVERY_DEADLINE).await
}

/// Start downloading one artefact (`relative_path` from
/// [`BuildDetail::artifacts`]); the caller streams the body, of any size.
pub async fn download_artifact(
    c: &JenkinsClient,
    job: &str,
    number: u64,
    relative_path: &str,
) -> JResult<reqwest::Response> {
    if relative_path
        .split('/')
        .any(|seg| seg == ".." || seg.is_empty())
    {
        return Err(JenkinsError::Refused(format!(
            "{relative_path} is not an artefact path."
        )));
    }
    let encoded: Vec<String> = relative_path
        .split('/')
        .map(crate::client::encode_segment)
        .collect();
    c.get_stream(&format!(
        "{}artifact/{}",
        build_path(job, number),
        encoded.join("/")
    ))
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_notes_are_stripped_like_console_text() {
        let raw = "Started by user \u{1b}[8mha:////4AmC+LCAA=\u{1b}[0motto-builder\nok\n";
        assert_eq!(
            strip_console_notes(raw),
            "Started by user otto-builder\nok\n"
        );
        assert_eq!(strip_console_notes("plain"), "plain");
    }

    #[test]
    fn checkouts_and_junit_cases_keep_their_sources() {
        let d = parse_detail(&serde_json::json!({"changeSets": [
            {"repositoryId": "private-a", "items": [{"commitId":"same"}]},
            {"repositoryId": "private-a", "items": [{"commitId":"same"}]},
            {"repositoryId": "private-b", "items": [{"commitId":"same"}]},
            {"items": [{"commitId":"same"}]}
        ]}));
        assert_eq!(
            d.changes
                .iter()
                .map(|c| c.repository_group)
                .collect::<Vec<_>>(),
            vec![Some(1), Some(1), Some(2), None]
        );
        assert_eq!(d.changes[2].checkout, Some(3));
        assert!(!serde_json::to_string(&d.changes)
            .unwrap()
            .contains("private-"));
        let (cases, _) = parse_failed_cases_page(
            br#"{"suites":[
            {"cases":[{"status":"FAILED"}],"enclosingBlocks":["4",3]},
            {"enclosingBlocks":["6"],"cases":[{"status":"REGRESSION"}]}
        ]}"#,
            2,
        )
        .unwrap();
        assert_eq!(cases[0].enclosing_blocks, ["4", "3"]);
        assert_eq!(cases[1].enclosing_blocks, ["6"]);
    }

    #[test]
    fn detail_keeps_the_jobs_own_revision_and_hides_passwords() {
        let v: Value = serde_json::from_str(
            r##"{"number":3,"result":"SUCCESS","building":false,"timestamp":1,"duration":2,"displayName":"#3",
            "actions":[{"_class":"hudson.model.CauseAction","causes":[{"shortDescription":"Started by user otto-builder"}]},
              {"_class":"hudson.model.ParametersAction","parameters":[
                {"_class":"hudson.model.StringParameterValue","name":"GREETING","value":"hi"},
                {"_class":"hudson.model.PasswordParameterValue","name":"PW"}]},
              {"_class":"hudson.plugins.git.util.BuildData","lastBuiltRevision":{"SHA1":"lib","branch":[{"name":"main"}]}},
              {},
              {"_class":"hudson.plugins.git.util.BuildData","lastBuiltRevision":{"SHA1":"app","branch":[{"name":"refs/remotes/origin/main"}]}}],
            "artifacts":[{"fileName":"app.txt","relativePath":"out/app.txt"}],
            "changeSets":[{"items":[{"commitId":"c1","msg":"m","author":{"fullName":"a"}}]}]}"##,
        )
        .unwrap();
        let d = parse_detail(&v);
        assert_eq!(d.causes, vec!["Started by user otto-builder"]);
        assert_eq!(d.revision.as_deref(), Some("app"));
        assert_eq!(d.parameters[1].value, None);
        assert!(d.parameters[1].secret);
        assert_eq!(d.artifacts[0].relative_path, "out/app.txt");
        assert_eq!(d.changes[0].commit, "c1");
    }

    #[test]
    fn failed_cases_page_skips_passing_and_caps_at_limit() {
        let payload = serde_json::json!({
            "suites": [
                {
                    "cases": [
                        {"className": "A", "name": "ok1", "status": "PASSED"},
                        {"className": "A", "name": "f1", "status": "FAILED", "errorDetails": "boom"},
                        {"className": "A", "name": "skip1", "status": "SKIPPED"}
                    ]
                },
                {
                    "cases": [
                        {"className": "B", "name": "r1", "status": "REGRESSION", "errorDetails": "reg"},
                        {"className": "B", "name": "f2", "status": "FAILED", "errorDetails": "ignored"}
                    ]
                }
            ]
        })
        .to_string();
        let (failures, suites_seen) = parse_failed_cases_page(payload.as_bytes(), 2).unwrap();
        assert_eq!(suites_seen, 2);
        assert_eq!(failures.len(), 2);
        assert_eq!(failures[0].name, "f1");
        assert_eq!(failures[0].error.as_deref(), Some("boom"));
        assert_eq!(failures[1].name, "r1");
        assert_eq!(failures[1].status, "REGRESSION");
    }

    #[tokio::test]
    async fn test_summary_skips_suites_when_no_failures_and_stops_early_when_found() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let suite_reqs = Arc::new(AtomicUsize::new(0));
        let suite_reqs_srv = suite_reqs.clone();

        let srv = tokio::spawn(async move {
            for _ in 0..4 {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let body = if first_line.contains("/1/testReport/api/json?tree=failCount") {
                    r#"{"passCount":10000,"failCount":0,"skipCount":2}"#.to_string()
                } else if first_line.contains("/2/testReport/api/json?tree=failCount") {
                    r#"{"passCount":500,"failCount":1,"skipCount":0}"#.to_string()
                } else if first_line.contains("/2/testReport/api/json?tree=suites") {
                    suite_reqs_srv.fetch_add(1, Ordering::SeqCst);
                    let mut suites = Vec::with_capacity(TEST_SUITES_PAGE_SIZE);
                    suites.push(serde_json::json!({
                        "cases": [
                            {"className": "S0", "name": "pass", "status": "PASSED"},
                            {"className": "S0", "name": "boom", "status": "FAILED", "errorDetails": "err"}
                        ]
                    }));
                    for i in 1..TEST_SUITES_PAGE_SIZE {
                        suites.push(serde_json::json!({
                            "cases": [{"className": format!("S{i}"), "name": "ok", "status": "PASSED"}]
                        }));
                    }
                    serde_json::json!({ "suites": suites }).to_string()
                } else {
                    suite_reqs_srv.fetch_add(1, Ordering::SeqCst);
                    r#"{"suites":[]}"#.to_string()
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let client = JenkinsClient::new(&crate::client::Target {
            url: format!("http://{addr}/"),
            username: "u".into(),
            token: "t".into(),
            allow_private: true,
        })
        .unwrap();

        // Build #1 has 0 failures: must NOT request suites at all.
        let passing = test_summary(&client, "app", 1).await.unwrap().unwrap();
        assert_eq!(
            (passing.passed, passing.failed, passing.skipped),
            (10000, 0, 2)
        );
        assert!(passing.failures.is_empty());
        assert_eq!(suite_reqs.load(Ordering::SeqCst), 0);

        // Build #2 has 1 failure in page 0 (full 50-suite page): stops after page 0
        // because all `failCount` failures were already collected.
        let failing = test_summary(&client, "app", 2).await.unwrap().unwrap();
        assert_eq!((failing.passed, failing.failed), (500, 1));
        assert_eq!(failing.failures.len(), 1);
        assert_eq!(failing.failures[0].name, "boom");
        assert_eq!(suite_reqs.load(Ordering::SeqCst), 1);

        srv.abort();
    }
}
