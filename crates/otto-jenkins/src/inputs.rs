//! Input steps — "approvals" (design ci-redesign §5).
//!
//! A Pipeline paused on `input` is read from Stage View's
//! `{build}/wfapi/pendingInputActions` (message, the OK caption, the
//! parameter definitions and the proceed / abort URLs) plus the run's own
//! `InputAction` export for the submitter rule. Otto POSTs to the URLs
//! Jenkins returned (their shape differs between plugin versions), after
//! checking they stay on the controller: proceed sends
//! `json={"parameter":[{name,value}…]}` (pipeline-stage-view's
//! `InputStepTest`), abort an empty form.
//!
//! Writes are `ci:Edit`, confirm like Build / Abort (the body's
//! `confirm_name` is the job's full name; typed by the person when the step
//! is a production one) and refuse an agent session's credential outright
//! ([`crate::console::check_confirm`]); an agent answers only through the
//! governed `otto.jenkins_build_action`. A step is a **production** one when
//! the controller is tagged `prod` or its message, id or stage name contains
//! a word of the controller's `prod_pattern` (default `prod`).
//! Audited `jenkins.input_proceed` / `jenkins.input_abort`.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use otto_core::auth::AuthUser;
use otto_core::domain::Environment;
use otto_core::redact::redact_data_text;
use otto_core::{Error, Id};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::builds::{self, Stage};
use crate::client::{job_path, JResult, JenkinsClient, JenkinsError};
use crate::controllers::{self, JenkinsController};
use crate::http::{audit, ApiResult};
use crate::JenkinsCtx;

/// Kinds the approval dialog (and `otto.jenkins_build_action`) can fill.
pub const FILLABLE: [&str; 6] = [
    "string",
    "text",
    "boolean",
    "choice",
    "password",
    "multi_select",
];

/// One field of an input step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InputParam {
    pub name: String,
    /// `string`, `text`, `boolean`, `choice`, `password`, `multi_select`,
    /// or Jenkins' own type name for a kind Otto cannot fill.
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Never set for a password.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<String>,
    /// A password's default: sent when the person leaves it empty, never shown.
    #[serde(skip)]
    secret_default: Option<Value>,
}

/// One pending `input` of a build.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InputStep {
    pub id: String,
    pub message: String,
    /// The OK button's caption (`ok:`; Jenkins' default "Proceed").
    pub proceed_text: String,
    /// Who may answer (`submitter:`, comma-separated users / groups); none =
    /// anyone with Job/Build.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submitter: Option<String>,
    pub parameters: Vec<InputParam>,
    /// The stage the build is paused in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    /// Asks for the job's name before proceeding (see the module doc).
    pub production: bool,
    /// Every parameter is one Otto can fill; otherwise answer it in Jenkins.
    pub fillable: bool,
    /// Jenkins' own page for this build's inputs (absolute).
    pub jenkins_url: String,
    #[serde(skip)]
    proceed_url: String,
    #[serde(skip)]
    abort_url: String,
}

/// `GET …/input`: a build's pending input steps.
#[derive(Debug, Clone, Serialize)]
pub struct PendingInputs {
    pub job: String,
    pub number: u64,
    /// The Jenkins user every answer is sent as (the controller's).
    pub as_user: String,
    pub environment: Environment,
    pub prod_pattern: String,
    pub inputs: Vec<InputStep>,
}

/// A build paused on an input (the jobs pane's "Waiting for input").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitingBuild {
    pub job: String,
    pub number: u64,
}

pub fn router() -> Router<Arc<dyn JenkinsCtx>> {
    Router::new()
        .route("/jenkins/controllers/{id}/input", get(pending_route))
        .route(
            "/jenkins/controllers/{id}/input/proceed",
            post(proceed_route),
        )
        .route("/jenkins/controllers/{id}/input/abort", post(abort_route))
}

/// Does `text` contain a word of `pattern` (comma-separated, trimmed,
/// case-insensitive)? An empty pattern matches nothing.
pub fn matches_pattern(pattern: &str, text: &str) -> bool {
    let text = text.to_lowercase();
    pattern
        .split(',')
        .map(|w| w.trim().to_lowercase())
        .any(|w| !w.is_empty() && text.contains(&w))
}

fn param_kind(type_name: &str, has_choices: bool) -> String {
    match type_name {
        "StringParameterDefinition" => "string".into(),
        "TextParameterDefinition" => "text".into(),
        "BooleanParameterDefinition" => "boolean".into(),
        "ChoiceParameterDefinition" => "choice".into(),
        "PasswordParameterDefinition" => "password".into(),
        // Extended Choice's multi kinds, when Jenkins exposes the choices.
        t if has_choices && (t.contains("MULTI") || t.contains("CHECKBOX")) => {
            "multi_select".into()
        }
        other => other.into(),
    }
}

fn str_of(v: &Value, k: &str) -> String {
    v.get(k)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// The stage a paused build waits in: the innermost `paused` one.
fn paused_stage(stages: &[Stage]) -> Option<String> {
    stages.iter().find_map(|s| {
        paused_stage(&s.children).or_else(|| (s.status == "paused").then(|| s.name.clone()))
    })
}

/// Parse `pendingInputActions` (+ the submitter rules by input id).
fn parse_pending(
    c: &JenkinsClient,
    ctl: &JenkinsController,
    raw: &Value,
    submitters: &BTreeMap<String, String>,
    stage: Option<String>,
) -> Vec<InputStep> {
    raw.as_array()
        .into_iter()
        .flatten()
        .map(|a| {
            let parameters: Vec<InputParam> = a
                .get("inputs")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|p| {
                    let choices: Vec<String> = p
                        .pointer("/definition/choices")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(|c| c.as_str().map(str::to_string))
                        .collect();
                    let kind = param_kind(&str_of(p, "type"), !choices.is_empty());
                    let default = p.pointer("/definition/defaultVal").cloned();
                    let secret = kind == "password";
                    InputParam {
                        name: str_of(p, "name"),
                        secret_default: default.clone().filter(|_| secret),
                        default: default.filter(|_| !secret),
                        description: str_of(p, "description"),
                        kind,
                        choices,
                    }
                })
                .collect();
            let id = str_of(a, "id");
            let message = str_of(a, "message");
            let production = ctl.environment == Environment::Prod
                || [Some(&message), Some(&id), stage.as_ref()]
                    .into_iter()
                    .flatten()
                    .any(|t| matches_pattern(&ctl.prod_pattern, t));
            let redirect = str_of(a, "redirectApprovalUrl");
            InputStep {
                proceed_text: Some(str_of(a, "proceedText"))
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| "Proceed".into()),
                submitter: submitters.get(&id).cloned(),
                fillable: parameters
                    .iter()
                    .all(|p| FILLABLE.contains(&p.kind.as_str())),
                parameters,
                stage: stage.clone(),
                production,
                jenkins_url: c
                    .base()
                    .join(&redirect)
                    .map(|u| u.to_string())
                    .unwrap_or_default(),
                proceed_url: str_of(a, "proceedUrl"),
                abort_url: str_of(a, "abortUrl"),
                id,
                message,
            }
        })
        .collect()
}

/// The `submitter` of each pending input, from the run's `InputAction`.
fn parse_submitters(v: &Value) -> BTreeMap<String, String> {
    v.get("actions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|a| a.get("executions").and_then(Value::as_array))
        .flatten()
        .filter_map(|e| {
            let sub = e.pointer("/input/submitter").and_then(Value::as_str)?;
            Some((str_of(e, "id"), sub.to_string()))
        })
        .collect()
}

/// A build's pending input steps. Three reads at once: the steps, the
/// submitter rules (best effort) and the stages (for the stage name).
pub async fn pending(
    c: &JenkinsClient,
    ctl: &JenkinsController,
    job: &str,
    number: u64,
) -> JResult<Vec<InputStep>> {
    let b = format!("{}{number}/", job_path(job));
    let (steps_path, subs_path) = (
        format!("{b}wfapi/pendingInputActions"),
        format!("{b}api/json?tree=actions[executions[id,input[submitter]]]"),
    );
    let (raw, subs, stages) = tokio::join!(
        c.get_json::<Value>(&steps_path),
        c.get_json::<Value>(&subs_path),
        builds::stages(c, job, number),
    );
    let submitters = subs.as_ref().map(parse_submitters).unwrap_or_default();
    let stage = stages.ok().and_then(|s| paused_stage(&s.stages));
    Ok(parse_pending(c, ctl, &raw?, &submitters, stage))
}

/// `url` (as Jenkins returned it: absolute path or URL) as a path relative
/// to the controller base — refused unless it stays on the controller.
fn on_controller(c: &JenkinsClient, url: &str) -> JResult<String> {
    let base = c.base();
    let full = base.join(url).map_err(|e| {
        JenkinsError::Upstream(format!("Jenkins returned a bad input URL {url}: {e}"))
    })?;
    let rel = full
        .path()
        .strip_prefix(base.path())
        .filter(|_| full.origin() == base.origin());
    match rel {
        Some(rel) => Ok(match full.query() {
            Some(q) => format!("{rel}?{q}"),
            None => rel.to_string(),
        }),
        None => Err(JenkinsError::Refused(format!(
            "Jenkins returned an input URL outside the controller ({url}); answer it in Jenkins."
        ))),
    }
}

/// The values Otto sends for `step`: every fillable field, `given` first,
/// else its default (a password's from `step`, which Otto reads fresh and
/// never shows). Refuses a name the step does not declare, a choice it does
/// not offer, a non-boolean for a checkbox, and a step with a kind Otto
/// cannot fill.
pub fn input_values(
    step: &InputStep,
    given: &BTreeMap<String, Value>,
) -> Result<Vec<Value>, Error> {
    if !step.fillable {
        return Err(Error::Invalid(format!(
            "\"{}\" has a field Otto can't fill; answer it in Jenkins: {}",
            step.message, step.jenkins_url
        )));
    }
    if let Some(unknown) = given
        .keys()
        .find(|k| !step.parameters.iter().any(|p| &p.name == *k))
    {
        let names: Vec<&str> = step.parameters.iter().map(|p| p.name.as_str()).collect();
        return Err(Error::Invalid(format!(
            "\"{unknown}\" is not a field of this input; it declares: {}",
            if names.is_empty() {
                "none".into()
            } else {
                names.join(", ")
            }
        )));
    }
    let as_text = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_string);
    step.parameters
        .iter()
        .map(|p| {
            let v = given
                .get(&p.name)
                .filter(|v| !(p.kind == "password" && v.as_str() == Some("")))
                .or(p.default.as_ref())
                .or(p.secret_default.as_ref());
            let value = match p.kind.as_str() {
                "boolean" => match v {
                    None => json!(false),
                    Some(Value::Bool(b)) => json!(b),
                    Some(Value::String(s)) if s == "true" || s == "false" => json!(s == "true"),
                    Some(other) => {
                        return Err(Error::Invalid(format!(
                            "{} is a checkbox: send true or false, not {other}",
                            p.name
                        )))
                    }
                },
                "choice" => {
                    let s = v
                        .map(as_text)
                        .or_else(|| p.choices.first().cloned())
                        .unwrap_or_default();
                    if !p.choices.contains(&s) {
                        return Err(Error::Invalid(format!(
                            "{} must be one of: {} (not \"{s}\")",
                            p.name,
                            p.choices.join(", ")
                        )));
                    }
                    json!(s)
                }
                "multi_select" => {
                    let picked: Vec<String> = match v {
                        Some(Value::Array(a)) => a.iter().map(as_text).collect(),
                        Some(Value::String(s)) if !s.is_empty() => {
                            s.split(',').map(|x| x.trim().to_string()).collect()
                        }
                        _ => Vec::new(),
                    };
                    if let Some(bad) = picked.iter().find(|x| !p.choices.contains(x)) {
                        return Err(Error::Invalid(format!(
                            "{} offers: {} (not \"{bad}\")",
                            p.name,
                            p.choices.join(", ")
                        )));
                    }
                    json!(picked)
                }
                _ => json!(v.map(as_text).unwrap_or_default()),
            };
            Ok(json!({ "name": p.name, "value": value }))
        })
        .collect()
}

fn step_or_err(steps: Vec<InputStep>, input_id: Option<&str>) -> Result<InputStep, Error> {
    let count = steps.len();
    match input_id.filter(|s| !s.is_empty()) {
        Some(id) => steps.into_iter().find(|s| s.id == id).ok_or_else(|| {
            Error::Conflict(format!(
                "The build is no longer waiting on input \"{id}\" (it was answered, or it moved on)."
            ))
        }),
        None if count == 1 => Ok(steps.into_iter().next().expect("one step")),
        None if count == 0 => Err(Error::Conflict(
            "The build is not waiting on an input.".into(),
        )),
        None => Err(Error::Invalid(format!(
            "The build waits on {count} inputs: name one with input_id."
        ))),
    }
}

/// Proceed (`proceed`, with `req.values`) or abort one pending input, after the
/// person's confirmation. Returns the step that was answered.
pub async fn answer(
    c: &JenkinsClient,
    ctl: &JenkinsController,
    req: &AnswerReq,
    proceed: bool,
) -> Result<(InputStep, Vec<Value>), Error> {
    // Refused before anything reaches the controller.
    if otto_core::auth::request_is_agent() {
        return Err(Error::Forbidden(crate::console::AGENT_REFUSED.into()));
    }
    let steps = pending(c, ctl, &req.job, req.number).await?;
    let step = step_or_err(steps, req.input_id.as_deref())?;
    let verb = if proceed { "approve" } else { "reject" };
    crate::console::check_confirm(ctl, &req.job, verb, req.confirm_name.as_deref()).map_err(
        |e| match e {
            Error::Invalid(_) if step.production => Error::Invalid(format!(
                "\"{}\" is a production step: type the job's name \"{}\" to {verb} it.",
                step.message, req.job
            )),
            other => other,
        },
    )?;
    let (url, form, values) = if proceed {
        let values = input_values(&step, &req.values)?;
        let body = json!({ "parameter": values }).to_string();
        (&step.proceed_url, vec![("json".to_string(), body)], values)
    } else {
        (&step.abort_url, Vec::new(), Vec::new())
    };
    match c.post_form(&on_controller(c, url)?, &form).await {
        Ok(_) | Err(JenkinsError::Redirected(_)) => Ok((step, values)),
        Err(e) => Err(e.into()),
    }
}

#[derive(Deserialize)]
struct PendingQ {
    job: String,
    number: u64,
}

/// `POST …/input/proceed` and `…/input/abort`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AnswerReq {
    pub job: String,
    pub number: u64,
    /// The step to answer; may be left out when only one is pending.
    #[serde(default)]
    pub input_id: Option<String>,
    /// Field values (proceed only): string, boolean, or an array for a
    /// multi-select. A field left out takes its default.
    #[serde(default)]
    pub values: BTreeMap<String, Value>,
    #[serde(default)]
    pub confirm_name: Option<String>,
}

async fn open(ctx: &dyn JenkinsCtx, id: &Id) -> ApiResult<(JenkinsController, JenkinsClient)> {
    let ctl = controllers::get(&ctx.pool(), id).await?;
    let c = controllers::client_for(ctx, &ctl).await?;
    Ok((ctl, c))
}

async fn pending_route(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path(id): Path<Id>,
    Query(q): Query<PendingQ>,
) -> ApiResult<Json<PendingInputs>> {
    let (ctl, c) = open(ctx.as_ref(), &id).await?;
    let inputs = pending(&c, &ctl, &q.job, q.number).await?;
    Ok(Json(PendingInputs {
        job: q.job,
        number: q.number,
        as_user: ctl.username.clone(),
        environment: ctl.environment,
        prod_pattern: ctl.prod_pattern.clone(),
        inputs,
    }))
}

/// The answers as the audit row keeps them: a password "set", the rest
/// redacted like the log.
fn audited_values(step: &InputStep, values: &[Value]) -> Value {
    values
        .iter()
        .map(|v| {
            let name = str_of(v, "name");
            let secret = step
                .parameters
                .iter()
                .any(|p| p.name == name && p.kind == "password");
            let shown = match &v["value"] {
                _ if secret => json!("set"),
                Value::String(s) => json!(redact_data_text(s).value),
                other => other.clone(),
            };
            (name, shown)
        })
        .collect::<serde_json::Map<_, _>>()
        .into()
}

async fn answer_route(
    ctx: Arc<dyn JenkinsCtx>,
    user: otto_core::domain::User,
    id: Id,
    req: AnswerReq,
    proceed: bool,
) -> ApiResult<StatusCode> {
    let (ctl, c) = open(ctx.as_ref(), &id).await?;
    let (step, values) = answer(&c, &ctl, &req, proceed).await?;
    let action = if proceed {
        "input_proceed"
    } else {
        "input_abort"
    };
    audit(
        ctx.as_ref(),
        &user,
        action,
        &id,
        json!({
            "job": req.job, "number": req.number, "input_id": step.id,
            "message": redact_data_text(&step.message).value,
            "values": audited_values(&step, &values),
            "production": step.production, "as_user": ctl.username,
        }),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

async fn proceed_route(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<AnswerReq>,
) -> ApiResult<StatusCode> {
    answer_route(ctx, user, id, req, true).await
}

async fn abort_route(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<AnswerReq>,
) -> ApiResult<StatusCode> {
    answer_route(ctx, user, id, req, false).await
}

/// `%XX` → byte (a Jenkins URL segment back to the name it encodes).
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |j: usize| b.get(j).and_then(|c| (*c as char).to_digit(16));
        match (b[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(h), Some(l)) => {
                out.push((h * 16 + l) as u8);
                i += 3;
            }
            (c, ..) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A run URL (`…/job/team/job/app/5/`) as (`team/app`, 5), relative to
/// the controller base; `None` for anything else. Only the path counts:
/// Jenkins writes its configured root URL, which differs from the one Otto
/// uses behind a proxy or a tunnel (nothing is fetched from it).
fn run_of(base: &reqwest::Url, url: &str) -> Option<WaitingBuild> {
    let full = base.join(url).ok()?;
    let rel = full.path().strip_prefix(base.path())?;
    let segs: Vec<&str> = rel.trim_end_matches('/').split('/').collect();
    let (number, path) = segs.split_last()?;
    if path.is_empty() || path.len() % 2 != 0 || path.chunks(2).any(|p| p[0] != "job") {
        return None;
    }
    Some(WaitingBuild {
        job: path
            .chunks(2)
            .map(|p| percent_decode(p[1]))
            .collect::<Vec<_>>()
            .join("/"),
        number: number.parse().ok()?,
    })
}

/// The `tree=` part the status read's `computer/api/json` adds: each
/// running Pipeline holds a one-off executor whose run says whether it waits
/// on input — so "Waiting for input" costs no request of its own.
pub const WAITING_TREE: &str = "oneOffExecutors[currentExecutable[url,actions[waitingForInput]]]";

/// The builds paused on input, from a `computer/api/json` answer that asked
/// for [`WAITING_TREE`].
pub fn waiting_from_computers(base: &reqwest::Url, v: &Value) -> Vec<WaitingBuild> {
    let mut out: Vec<WaitingBuild> = v
        .get("computer")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|n| n.get("oneOffExecutors").and_then(Value::as_array))
        .flatten()
        .filter_map(|e| e.get("currentExecutable"))
        .filter(|run| {
            run.get("actions")
                .and_then(Value::as_array)
                .is_some_and(|a| a.iter().any(|x| x["waitingForInput"] == json!(true)))
        })
        .filter_map(|run| run_of(base, run.get("url")?.as_str()?))
        .collect();
    out.sort_by(|a, b| (&a.job, a.number).cmp(&(&b.job, b.number)));
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_production_pattern_is_comma_words_case_insensitive() {
        assert!(matches_pattern("prod", "Deploy to PRODUCTION?"));
        assert!(matches_pattern(" live , prod ", "go live"));
        assert!(!matches_pattern("prod", "Deploy to staging?"));
        assert!(!matches_pattern("", "prod"));
        assert!(!matches_pattern(" , ", "prod"));
    }

    #[test]
    fn run_urls_become_job_and_number() {
        let base = reqwest::Url::parse("https://ci.example.com/jenkins/").unwrap();
        assert_eq!(
            run_of(
                &base,
                "https://ci.example.com/jenkins/job/team/job/svc/job/feature%252Fx/12/"
            ),
            Some(WaitingBuild {
                job: "team/svc/feature%2Fx".into(),
                number: 12
            })
        );
        assert_eq!(
            run_of(&base, "/jenkins/job/my%20app/3/"),
            Some(WaitingBuild {
                job: "my app".into(),
                number: 3
            })
        );
        assert_eq!(
            run_of(&base, "https://ci.example.com/jenkins/computer/x/"),
            None
        );
        assert_eq!(
            run_of(&base, "http://10.0.0.5:8080/jenkins/job/a/1/"),
            Some(WaitingBuild {
                job: "a".into(),
                number: 1
            }),
            "Jenkins' own root URL (a proxy or tunnel in between)"
        );
        assert_eq!(run_of(&base, "https://ci.example.com/other/job/a/1/"), None);
    }
}
