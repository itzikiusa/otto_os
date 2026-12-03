//! Builds: list, detail, stages, progressive log, tests, artefacts.
//!
//! Stages come from Pipeline Graph View (`{build}/stages/tree`, parallel
//! branches nested as children) when installed, else Stage View
//! (`{build}/wfapi/describe`, flat), else none — settled live on the harness.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::client::{job_path, JResult, JenkinsClient, JenkinsError};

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

/// The newest `limit` builds of `job`, newest first.
pub async fn list_builds(c: &JenkinsClient, job: &str, limit: usize) -> JResult<Vec<BuildSummary>> {
    #[derive(Deserialize)]
    struct Raw {
        #[serde(default)]
        builds: Vec<RawBuild>,
    }
    let raw: Raw = c
        .get_json(&format!(
            "{}api/json?tree=builds[number,result,building,timestamp,duration]{{0,{}}}",
            job_path(job),
            limit.clamp(1, 100)
        ))
        .await?;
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
    pub commit: String,
    pub message: String,
    pub author: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Artifact {
    pub file_name: String,
    pub relative_path: String,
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
}

/// Status, causes, parameters, revision, changes and artefacts of one build.
pub async fn build_detail(c: &JenkinsClient, job: &str, number: u64) -> JResult<BuildDetail> {
    let v: Value = c
        .get_json(&format!(
            "{}api/json?tree=number,result,building,timestamp,duration,estimatedDuration,displayName,\
             artifacts[fileName,relativePath],actions[_class,causes[shortDescription],parameters[_class,name,value],\
             lastBuiltRevision[SHA1,branch[name]]],changeSets[items[commitId,msg,author[fullName]]]",
            build_path(job, number)
        ))
        .await?;
    Ok(parse_detail(&v))
}

fn s(v: &Value, k: &str) -> String {
    v.get(k)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn parse_detail(v: &Value) -> BuildDetail {
    let actions = v
        .get("actions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut causes = Vec::new();
    let mut parameters = Vec::new();
    let mut revision = None;
    let mut branch = None;
    for a in &actions {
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
            let secret = s(p, "_class").contains("Password");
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
    let changes = v
        .get("changeSets")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .flat_map(|cs| {
            cs.get("items")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        })
        .map(|i| BuildChange {
            commit: s(&i, "commitId"),
            message: s(&i, "msg"),
            author: i
                .get("author")
                .map(|a| s(a, "fullName"))
                .unwrap_or_default(),
        })
        .collect();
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
/// avoiding a wasted 404 RTT on every 3 s refresh for StageView-only controllers.
const STAGE_SOURCE_TTL: Duration = Duration::from_secs(10 * 60);
static STAGE_SOURCE: LazyLock<Mutex<HashMap<String, (StageSource, Instant)>>> =
    LazyLock::new(Mutex::default);

fn cached_stage_source(base_url: &str) -> Option<StageSource> {
    let mut map = STAGE_SOURCE.lock().unwrap_or_else(|p| p.into_inner());
    match map.get(base_url) {
        Some((src, at)) if at.elapsed() < STAGE_SOURCE_TTL => Some(*src),
        Some(_) => {
            map.remove(base_url);
            None
        }
        None => None,
    }
}

pub(crate) fn remember_stage_source(base_url: &str, src: StageSource) {
    if matches!(src, StageSource::GraphView | StageSource::StageView) {
        let mut map = STAGE_SOURCE.lock().unwrap_or_else(|p| p.into_inner());
        map.retain(|_, (_, at)| at.elapsed() < STAGE_SOURCE_TTL);
        map.insert(base_url.to_string(), (src, Instant::now()));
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
    let b = build_path(job, number);
    let base = c.base().as_str();
    if cached_stage_source(base) == Some(StageSource::StageView) {
        match c.get_json::<Value>(&format!("{b}wfapi/describe")).await {
            Ok(v) => return Ok(parse_wfapi_stages(&v)),
            Err(JenkinsError::NotFound(_)) => {
                // Unexpected 404: invalidate cache and probe normally (could be
                // a freestyle build or controller plugin change).
                forget_stage_source(base);
            }
            Err(e) => return Err(e),
        }
    }
    match c.get_json::<Value>(&format!("{b}stages/tree")).await {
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
    match c.get_json::<Value>(&format!("{b}wfapi/describe")).await {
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
pub fn strip_console_notes(raw: &str) -> String {
    const OPEN: &str = "\u{1b}[8mha:";
    const CLOSE: &str = "\u{1b}[0m";
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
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
    out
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
    Ok(LogChunk {
        text: strip_console_notes(&reply.text()).replace("\r\n", "\n"),
        next_offset,
        more: reply.header("x-more-data") == Some("true"),
    })
}

/// The log of one stage node (Graph View's `stages/log?nodeId=`).
pub async fn stage_log(
    c: &JenkinsClient,
    job: &str,
    number: u64,
    node_id: &str,
) -> JResult<String> {
    let reply = c
        .get(&format!(
            "{}stages/log?nodeId={}",
            build_path(job, number),
            crate::client::encode_segment(node_id)
        ))
        .await?;
    Ok(strip_console_notes(&reply.text()).replace("\r\n", "\n"))
}

/// A failed (or skipped) test case.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TestCase {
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
}

pub const MAX_TEST_CASES: usize = 200;

/// The JUnit summary of a build; `None` when the build recorded no tests.
pub async fn test_summary(
    c: &JenkinsClient,
    job: &str,
    number: u64,
) -> JResult<Option<TestSummary>> {
    let path = format!(
        "{}testReport/api/json?tree=failCount,passCount,skipCount,suites[cases[className,name,status,errorDetails]]",
        build_path(job, number)
    );
    let v: Value = match c.get_json(&path).await {
        Ok(v) => v,
        Err(JenkinsError::NotFound(_)) => return Ok(None),
        Err(e) => return Err(e),
    };
    let n = |k: &str| v.get(k).and_then(Value::as_u64).unwrap_or_default();
    let failures = v
        .get("suites")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .flat_map(|su| {
            su.get("cases")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        })
        .filter(|cs| {
            matches!(
                cs.get("status").and_then(Value::as_str),
                Some("FAILED" | "REGRESSION")
            )
        })
        .take(MAX_TEST_CASES)
        .map(|cs| TestCase {
            class_name: s(&cs, "className"),
            name: s(&cs, "name"),
            status: s(&cs, "status"),
            error: cs
                .get("errorDetails")
                .and_then(Value::as_str)
                .map(str::to_string),
        })
        .collect();
    Ok(Some(TestSummary {
        passed: n("passCount"),
        failed: n("failCount"),
        skipped: n("skipCount"),
        failures,
    }))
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
}
