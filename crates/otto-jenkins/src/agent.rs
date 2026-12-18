//! The routes behind the governed agent tools (DESIGN §10): a job as an agent
//! needs it (parameters, recent builds, pending inputs), a build plan (the
//! dry run: branch resolved, values checked, production named, nothing
//! sent), the build itself, and a bounded wait.
//!
//! An agent reaches the build only through `otto.jenkins_build`: the governed path
//! gates it (approval or an operator's rule) and replays the approved call as
//! the person, so `check_confirm` refuses an agent credential here exactly as on
//! the console's own `/build`. Audited `jenkins.build` like the console's.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use otto_core::auth::AuthUser;
use otto_core::domain::Environment;
use otto_core::redact::redact_data_text;
use otto_core::{Error, Id};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::builds::{self, BuildSummary};
use crate::client::{job_path, JenkinsClient};
use crate::controllers::{self, JenkinsController};
use crate::http::{audit, ApiResult};
use crate::inputs::{self, InputStep};
use crate::jobs::{self, JobKind, ParamDef};
use crate::JenkinsCtx;

/// The longest wait one call holds (well under the stdio bridge's 20 s).
pub const MAX_WAIT_S: u64 = 12;
const POLL: Duration = Duration::from_secs(2);
const RECENT: usize = 10;
/// Running builds whose pending inputs a job read checks.
const WAITING_CHECKED: usize = 3;

pub fn router() -> Router<Arc<dyn JenkinsCtx>> {
    Router::new()
        .route("/jenkins/controllers/{id}/agent/job", get(job_route))
        .route(
            "/jenkins/controllers/{id}/agent/build-plan",
            post(plan_route),
        )
        .route("/jenkins/controllers/{id}/agent/build", post(build_route))
        .route("/jenkins/controllers/{id}/agent/wait", get(wait_route))
}

async fn open(ctx: &dyn JenkinsCtx, id: &Id) -> ApiResult<(JenkinsController, JenkinsClient)> {
    let ctl = controllers::get(&ctx.pool(), id).await?;
    let c = controllers::client_for(ctx, &ctl).await?;
    Ok((ctl, c))
}

#[derive(Deserialize)]
struct JobQ {
    job: String,
}

#[derive(Debug, Serialize)]
pub struct WaitingBuild {
    pub number: u64,
    pub inputs: Vec<InputStep>,
}

#[derive(Debug, Serialize)]
pub struct AgentJob {
    pub job: String,
    pub controller: String,
    pub environment: Environment,
    pub prod_pattern: String,
    pub parameters: Vec<ParamDef>,
    pub builds: Vec<BuildSummary>,
    /// Running builds paused on an input step (the newest few).
    pub waiting: Vec<WaitingBuild>,
}

async fn job_route(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path(id): Path<Id>,
    Query(q): Query<JobQ>,
) -> ApiResult<Json<AgentJob>> {
    let (ctl, c) = open(ctx.as_ref(), &id).await?;
    let (parameters, builds) = tokio::join!(
        jobs::parameters(&c, &q.job),
        builds::list_builds(&c, &q.job, RECENT)
    );
    let builds = builds?;
    let waiting_res = futures_util::future::try_join_all(
        builds
            .iter()
            .filter(|b| b.building)
            .take(WAITING_CHECKED)
            .map(|b| {
                let number = b.number;
                let (c, ctl, job) = (&c, &ctl, &q.job);
                async move {
                    let inputs = inputs::pending(c, ctl, job, number).await?;
                    Ok::<_, crate::client::JenkinsError>((number, inputs))
                }
            }),
    )
    .await?;
    let waiting: Vec<WaitingBuild> = waiting_res
        .into_iter()
        .filter(|(_, inputs)| !inputs.is_empty())
        .map(|(number, inputs)| WaitingBuild { number, inputs })
        .collect();
    Ok(Json(AgentJob {
        job: q.job,
        controller: ctl.name.clone(),
        environment: ctl.environment,
        prod_pattern: ctl.prod_pattern.clone(),
        parameters: parameters.unwrap_or_default(),
        builds,
        waiting,
    }))
}

/// `POST …/agent/build-plan` and `…/agent/build`.
#[derive(Debug, Default, Deserialize)]
pub struct PlanReq {
    pub job: String,
    /// A multibranch project's branch, else the value of the job's one
    /// branch parameter.
    #[serde(default)]
    pub branch: Option<String>,
    /// Strings, booleans or numbers.
    #[serde(default)]
    pub parameters: BTreeMap<String, Value>,
    #[serde(default)]
    pub confirm_name: Option<String>,
}

/// What a build would start: the dry run's answer.
#[derive(Debug, Serialize)]
pub struct BuildPlan {
    /// The job that would be built (a multibranch branch resolved).
    pub job: String,
    pub controller: String,
    pub environment: Environment,
    /// The controller is tagged `prod` or the job's name contains a word of its
    /// production pattern.
    pub production: bool,
    /// The Jenkins user the build is started as.
    pub as_user: String,
    /// The values as audited (passwords "set").
    pub parameters: BTreeMap<String, String>,
    #[serde(skip)]
    send: Vec<(String, String)>,
}

/// A multibranch branch's item name: Jenkins encodes `/` (and `%`).
fn branch_item(branch: &str) -> String {
    let mut out = String::with_capacity(branch.len());
    let mut start = 0usize;
    for (i, &b) in branch.as_bytes().iter().enumerate() {
        let rep = match b {
            b'%' => "%25",
            b'/' => "%2F",
            _ => continue,
        };
        out.push_str(&branch[start..i]);
        out.push_str(rep);
        start = i + 1;
    }
    out.push_str(&branch[start..]);
    out
}

fn as_text(name: &str, v: &Value) -> Result<String, Error> {
    match v {
        Value::String(s) => Ok(s.clone()),
        Value::Bool(b) => Ok(b.to_string()),
        Value::Number(n) => Ok(n.to_string()),
        _ => Err(Error::Invalid(format!(
            "parameter {name}: a string, boolean or number"
        ))),
    }
}

/// Check the values against the job's own definitions (pure).
pub fn check_values(
    job: &str,
    defs: &[ParamDef],
    given: &BTreeMap<String, String>,
) -> Result<(), Error> {
    for (name, v) in given {
        let Some(d) = defs.iter().find(|d| &d.name == name) else {
            let known: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
            return Err(Error::Invalid(if known.is_empty() {
                format!("{job} takes no parameters (got {name})")
            } else {
                format!("{name} is not a parameter of {job}: {}", known.join(", "))
            }));
        };
        match d.kind.as_str() {
            "choice" if !d.choices.iter().any(|c| c == v) => {
                return Err(Error::Invalid(format!(
                    "{name} must be one of: {}",
                    d.choices.join(", ")
                )))
            }
            "boolean" if v != "true" && v != "false" => {
                return Err(Error::Invalid(format!(
                    "{name} is a checkbox: true or false"
                )))
            }
            _ => {}
        }
    }
    Ok(())
}

pub async fn plan(
    c: &JenkinsClient,
    ctl: &JenkinsController,
    req: &PlanReq,
) -> Result<BuildPlan, Error> {
    let mut job = req.job.trim().trim_matches('/').to_string();
    let mut given = BTreeMap::new();
    for (k, v) in &req.parameters {
        given.insert(k.clone(), as_text(k, v)?);
    }
    if let Some(branch) = req
        .branch
        .as_deref()
        .map(str::trim)
        .filter(|b| !b.is_empty())
    {
        let class: Value = c
            .get_json(&format!("{}api/json?tree=_class", job_path(&job)))
            .await?;
        let class = class["_class"].as_str().unwrap_or_default();
        if JobKind::from_class(class) == JobKind::Multibranch {
            job = format!("{job}/{}", branch_item(branch));
        } else {
            let defs = jobs::parameters(c, &job).await?;
            let named: Vec<&str> = defs
                .iter()
                .map(|d| d.name.as_str())
                .filter(|n| crate::reads::contains_ascii_ci(n, "branch"))
                .collect();
            match named.as_slice() {
                [one] => {
                    if !given.contains_key(*one) {
                        given.insert((*one).to_string(), branch.to_string());
                    }
                }
                [] => {
                    return Err(Error::Invalid(format!(
                        "{job} takes no branch: it is not a multibranch project and has no branch parameter"
                    )))
                }
                many => {
                    return Err(Error::Invalid(format!(
                        "{job} has several branch parameters ({}): pass the one you mean in parameters",
                        many.join(", ")
                    )))
                }
            }
        }
    }
    let defs = jobs::parameters(c, &job).await?;
    check_values(&job, &defs, &given)?;
    let parameters = given
        .iter()
        .map(|(k, v)| {
            let plain = defs.iter().any(|d| &d.name == k && d.kind != "password");
            let shown = if plain {
                redact_data_text(v).value
            } else {
                "set".into()
            };
            (k.clone(), shown)
        })
        .collect();
    Ok(BuildPlan {
        production: ctl.environment == Environment::Prod
            || inputs::matches_pattern(&ctl.prod_pattern, &job),
        controller: ctl.name.clone(),
        environment: ctl.environment,
        as_user: ctl.username.clone(),
        parameters,
        send: given.into_iter().collect(),
        job,
    })
}

async fn plan_route(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path(id): Path<Id>,
    Json(req): Json<PlanReq>,
) -> ApiResult<Json<Value>> {
    let (ctl, c) = open(ctx.as_ref(), &id).await?;
    let p = plan(&c, &ctl, &req).await?;
    let mut v = serde_json::to_value(&p).unwrap_or_default();
    v["dry_run"] = json!(true);
    Ok(Json(v))
}

async fn build_route(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<PlanReq>,
) -> ApiResult<Json<Value>> {
    let (ctl, c) = open(ctx.as_ref(), &id).await?;
    // Refuse an agent credential (and a missing confirm) before anything is read.
    crate::console::check_confirm(&ctl, req.job.trim(), "build", req.confirm_name.as_deref())?;
    let p = plan(&c, &ctl, &req).await?;
    let t = crate::actions::trigger(&c, &p.job, &p.send).await?;
    audit(
        ctx.as_ref(),
        &user,
        "build",
        &id,
        json!({ "job": p.job, "parameters": p.parameters, "queue_id": t.queue_id, "production": p.production }),
    )
    .await;
    Ok(Json(
        json!({ "job": p.job, "queue_id": t.queue_id, "production": p.production }),
    ))
}

#[derive(Deserialize)]
struct WaitQ {
    job: String,
    number: u64,
    #[serde(default)]
    timeout_s: Option<u64>,
}

async fn wait_route(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path(id): Path<Id>,
    Query(q): Query<WaitQ>,
) -> ApiResult<Json<Value>> {
    let (ctl, c) = open(ctx.as_ref(), &id).await?;
    let limit = Duration::from_secs(q.timeout_s.unwrap_or(MAX_WAIT_S).min(MAX_WAIT_S));
    let started = Instant::now();
    loop {
        let b = builds::summary(&c, &q.job, q.number).await?;
        if !b.building {
            return Ok(Json(json!({ "build": b, "still_running": false })));
        }
        if started.elapsed() + POLL > limit {
            // Say why it is still running when a person must answer.
            let inputs = inputs::pending(&c, &ctl, &q.job, q.number).await?;
            return Ok(Json(json!({
                "build": b,
                "still_running": true,
                "waited_s": started.elapsed().as_secs(),
                "waiting_for_input": inputs,
            })));
        }
        tokio::time::sleep(POLL).await;
    }
}
