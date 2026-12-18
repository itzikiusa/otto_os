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
//! Extended Choice fields (checkboxes, multi-select, radio buttons, single
//! select) export no options over REST: those come from Jenkins' own input
//! page (`{build}/input/`), read bounded and parsed, never run. A field drawn
//! in any shape Otto does not recognise leaves the step to Jenkins, so Otto
//! never shows a form that could send another answer than Jenkins' own.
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
use scraper::{ElementRef, Html, Selector};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::builds::{self, Stage};
use crate::client::{job_path, JResult, JenkinsClient, JenkinsError};
use crate::controllers::{self, JenkinsController};
use crate::http::{audit, ApiResult};
use crate::JenkinsCtx;

/// Kinds the approval dialog (and `otto.jenkins_build_action`) can fill.
pub const FILLABLE: [&str; 7] = [
    "string",
    "text",
    "boolean",
    "choice",
    "password",
    "multi_select",
    "radio",
];

/// Extended Choice types (Stage View's `type`) Otto fills from the input
/// page, and the kind each becomes.
const EXTENDED: [(&str, &str); 4] = [
    ("PT_CHECKBOX", "multi_select"),
    ("PT_MULTI_SELECT", "multi_select"),
    ("PT_RADIO", "radio"),
    ("PT_SINGLE_SELECT", "choice"),
];

/// The input page is read up to this size; past it the step goes to Jenkins.
const PAGE_CAP: usize = 4 * 1024 * 1024;

/// One field of an input step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InputParam {
    pub name: String,
    /// `string`, `text`, `boolean`, `choice`, `password`, `multi_select`,
    /// `radio`, or Jenkins' own type name for a kind Otto cannot fill.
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
    /// That user's display name, when Jenkins has one other than the id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub as_user_name: Option<String>,
    pub environment: Environment,
    pub prod_pattern: String,
    pub inputs: Vec<InputStep>,
}

/// An input step a build has already answered, read back from Jenkins: the
/// run's `InputAction` (did it ask at all), Stage View's flow nodes (stage,
/// when) and each step's own log ("Approved by <user>", linked to the user's
/// id) or its error ("Rejected by …", the id from the run's `Rejection`).
/// Jenkins keeps the submitted values only on the flow node
/// (`InputSubmittedAction`), which no API exports — so they are not here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnsweredInput {
    /// The stage the step ran in.
    pub stage: String,
    /// The step's message: Jenkins logs it only for a step without fields.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// `approved` or `rejected`.
    pub outcome: String,
    /// Who answered, as Jenkins shows the user (display name).
    pub by: String,
    /// The Jenkins user id, when Jenkins names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by_id: Option<String>,
    /// When (ms since the epoch): the end of the step's wait.
    pub at_ms: u64,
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
        .route(
            "/jenkins/controllers/{id}/input/answered",
            get(answered_route),
        )
}

/// Does `text` contain a word of `pattern` (comma-separated, trimmed,
/// case-insensitive)? An empty pattern matches nothing.
pub fn matches_pattern(pattern: &str, text: &str) -> bool {
    let mut text_lower: Option<String> = None;
    let mut word_lower = String::new();
    for raw in pattern.split(',') {
        let word = raw.trim();
        if word.is_empty() {
            continue;
        }
        if word.is_ascii() {
            if crate::reads::contains_ascii_ci(text, word) {
                return true;
            }
        } else {
            let tl = text_lower.get_or_insert_with(|| text.to_lowercase());
            word_lower.clear();
            for ch in word.chars() {
                word_lower.extend(ch.to_lowercase());
            }
            if tl.contains(word_lower.as_str()) {
                return true;
            }
        }
    }
    false
}

fn param_kind(type_name: &str) -> String {
    match type_name {
        "StringParameterDefinition" => "string",
        "TextParameterDefinition" => "text",
        "BooleanParameterDefinition" => "boolean",
        "ChoiceParameterDefinition" => "choice",
        "PasswordParameterDefinition" => "password",
        other => other,
    }
    .into()
}

fn is_extended(p: &Value) -> bool {
    EXTENDED.iter().any(|(t, _)| p["type"] == *t)
}

/// An Extended Choice field of step `id` as Jenkins' own input page draws it:
/// its options in page order and its default (what is ticked / selected) —
/// the controls Jenkins' form sends from. `None` for any shape not
/// recognised: another control in the field, an option whose label is not
/// its value, no or a repeated option, two defaults for a one-of field.
fn extended_field(
    doc: &Html,
    id: &str,
    name: &str,
    type_name: &str,
) -> Option<(Vec<String>, Option<Value>)> {
    let sel = |s: &str| Selector::parse(s).expect("static selector");
    let form = doc
        .select(&sel("form"))
        .find(|f| f.attr("name") == Some(id))?;
    let fields: Vec<Vec<ElementRef>> = form
        .select(&sel(r#"div[name="parameter"]"#))
        .filter_map(|div| {
            let controls: Vec<ElementRef> = div
                .select(&sel("input, select, textarea, button"))
                .collect();
            let (head, rest) = controls.split_first()?;
            (head.attr("type") == Some("hidden")
                && head.attr("name") == Some("name")
                && head.attr("value") == Some(name))
            .then(|| rest.to_vec())
        })
        .collect();
    let [controls] = fields.as_slice() else {
        return None;
    };
    let text = |e: ElementRef| e.text().collect::<String>().trim().to_string();
    // Jenkins' form keeps the part of a control's name after the last dot.
    let named_value =
        |e: &ElementRef| e.attr("name").and_then(|n| n.rsplit('.').next()) == Some("value");
    let options: Vec<(String, bool)> = match (type_name, controls.as_slice()) {
        ("PT_CHECKBOX" | "PT_RADIO", boxes) => {
            let (kind, sent) = if type_name == "PT_RADIO" {
                ("radio", "value")
            } else {
                ("checkbox", "json")
            };
            boxes
                .iter()
                .map(|b| {
                    let v = b.attr(sent)?;
                    let label = b
                        .next_siblings()
                        .find_map(ElementRef::wrap)
                        .filter(|l| l.value().name() == "label");
                    (b.value().name() == "input"
                        && b.attr("type") == Some(kind)
                        && named_value(b)
                        && label.map(text).as_deref() == Some(v))
                    .then(|| (v.to_string(), b.attr("checked").is_some()))
                })
                .collect::<Option<_>>()?
        }
        ("PT_MULTI_SELECT" | "PT_SINGLE_SELECT", [s])
            if s.value().name() == "select"
                && named_value(s)
                && s.attr("multiple").is_some() == (type_name == "PT_MULTI_SELECT") =>
        {
            s.select(&sel("option"))
                .map(|o| {
                    let v = o.attr("value")?;
                    (text(o) == v).then(|| (v.to_string(), o.attr("selected").is_some()))
                })
                .collect::<Option<_>>()?
        }
        _ => return None,
    };
    let choices: Vec<String> = options.iter().map(|(v, _)| v.clone()).collect();
    let unique: std::collections::BTreeSet<&String> = choices.iter().collect();
    if choices.is_empty() || unique.len() != choices.len() {
        return None;
    }
    let picked: Vec<&String> = options
        .iter()
        .filter(|(_, on)| *on)
        .map(|(v, _)| v)
        .collect();
    let default = match (type_name, picked.as_slice()) {
        ("PT_CHECKBOX" | "PT_MULTI_SELECT", _) => Some(json!(picked)),
        (_, []) => None,
        (_, [one]) => Some(json!(one)),
        _ => return None,
    };
    Some((choices, default))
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

/// Parse `pendingInputActions` (+ the submitter rules by input id, and the
/// input page for Extended Choice fields).
fn parse_pending(
    c: &JenkinsClient,
    ctl: &JenkinsController,
    raw: &Value,
    submitters: &BTreeMap<String, String>,
    stage: Option<String>,
    page: Option<&str>,
) -> Vec<InputStep> {
    let doc = page.map(Html::parse_document);
    raw.as_array()
        .into_iter()
        .flatten()
        .map(|a| {
            let id = str_of(a, "id");
            let parameters: Vec<InputParam> = a
                .get("inputs")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|p| {
                    let type_name = str_of(p, "type");
                    let mut kind = param_kind(&type_name);
                    let mut choices: Vec<String> = p
                        .pointer("/definition/choices")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(|c| c.as_str().map(str::to_string))
                        .collect();
                    let mut default = p.pointer("/definition/defaultVal").cloned();
                    let extended = EXTENDED.iter().find(|(t, _)| *t == type_name);
                    if let (Some((_, k)), Some(doc)) = (extended, &doc) {
                        if let Some((c, d)) =
                            extended_field(doc, &id, &str_of(p, "name"), &type_name)
                        {
                            (kind, choices, default) = (k.to_string(), c, d);
                        }
                    }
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
    let raw = raw?;
    // Extended Choice options: Jenkins' own input page (bounded; a cut page
    // leaves those fields, and so their steps, to Jenkins).
    let extended = raw
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| a.get("inputs").and_then(Value::as_array))
        .flatten()
        .any(is_extended);
    let page = if extended {
        match c.get_prefix(&format!("{b}input/"), PAGE_CAP).await {
            Ok((r, false)) => Some(String::from_utf8_lossy(&r.body).into_owned()),
            _ => None,
        }
    } else {
        None
    };
    Ok(parse_pending(
        c,
        ctl,
        &raw,
        &submitters,
        stage,
        page.as_deref(),
    ))
}

/// The answer one input-step flow node holds (`node`: its Stage View
/// description; `log`: its `wfapi/log` text, HTML); `None` for a step not
/// answered by a person (still waiting, timed out, the build aborted).
/// `rejecters`: display name → id, from the run's `Rejection` causes.
pub fn answer_of(
    stage: &str,
    node: &Value,
    log: &str,
    rejecters: &BTreeMap<String, String>,
) -> Option<AnsweredInput> {
    let doc = Html::parse_fragment(log);
    let text: String = doc.root_element().text().collect();
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let approved = lines.iter().find_map(|l| l.strip_prefix("Approved by "));
    let (outcome, by, by_id) = match approved {
        Some(by) => {
            let sel = Selector::parse("a[href]").expect("static selector");
            let id = doc
                .select(&sel)
                .filter(|a| a.text().collect::<String>().trim() == by)
                .find_map(|a| {
                    a.attr("href")?
                        .rsplit_once("/user/")
                        .map(|(_, id)| percent_decode(id.trim_end_matches('/')))
                });
            ("approved", by.to_string(), id)
        }
        None => {
            let by = node
                .pointer("/error/message")?
                .as_str()?
                .strip_prefix("Rejected by ")?;
            ("rejected", by.to_string(), rejecters.get(by).cloned())
        }
    };
    // A step without fields logs its message, then "<ok> or Abort".
    let message = lines
        .iter()
        .position(|l| l.ends_with(" or Abort"))
        .map(|end| lines[..end].join("\n"))
        .filter(|m| !m.is_empty());
    let ms = |k: &str| node.get(k).and_then(Value::as_u64).unwrap_or(0);
    Some(AnsweredInput {
        stage: stage.to_string(),
        message,
        outcome: outcome.into(),
        by,
        by_id,
        at_ms: ms("startTimeMillis") + ms("durationMillis"),
    })
}

/// The input steps build `number` of `job` has answered, in order. A
/// finished build's answer never changes (a caller may keep it). One read
/// when the build asked nothing; else Stage View's stages, each stage's
/// nodes and each input step's log.
pub async fn answered(c: &JenkinsClient, job: &str, number: u64) -> JResult<Vec<AnsweredInput>> {
    // Shared like the build's other reads: for good once it is seen finished.
    let ttl = crate::builds::ttl(c, job, number);
    let j = job.to_string();
    let body = c
        .shared(
            &format!("{}{number}/#answered", job_path(job)),
            ttl,
            |c| async move {
                let a = answered_read(&c, &j, number).await?;
                serde_json::to_vec(&a).map_err(|e| JenkinsError::Upstream(e.to_string()))
            },
        )
        .await?;
    serde_json::from_slice(&body).map_err(|e| JenkinsError::Upstream(e.to_string()))
}

async fn answered_read(c: &JenkinsClient, job: &str, number: u64) -> JResult<Vec<AnsweredInput>> {
    use futures_util::future::join_all;
    let b = format!("{}{number}/", job_path(job));
    let run: Value = c
        .get_json(&format!(
            "{b}api/json?tree=actions[_class,causes[shortDescription,user[id]]]"
        ))
        .await?;
    let actions = run["actions"].as_array().cloned().unwrap_or_default();
    if !actions.iter().any(|a| {
        a["_class"]
            .as_str()
            .is_some_and(|k| k.ends_with(".InputAction"))
    }) {
        return Ok(Vec::new());
    }
    let rejecters: BTreeMap<String, String> = actions
        .iter()
        .filter_map(|a| a["causes"].as_array())
        .flatten()
        .filter_map(|c| {
            let by = c["shortDescription"]
                .as_str()?
                .strip_prefix("Rejected by ")?;
            Some((by.to_string(), c.pointer("/user/id")?.as_str()?.to_string()))
        })
        .collect();
    let described: Value = c.get_json(&format!("{b}wfapi/describe")).await?;
    let stages: Vec<(String, String)> = described["stages"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|s| (str_of(s, "id"), str_of(s, "name")))
        .collect();
    let get = |path: String| async move { c.get_json::<Value>(&path).await };
    let reads = join_all(
        stages
            .iter()
            .map(|(id, _)| get(format!("{b}execution/node/{id}/wfapi/describe"))),
    )
    .await;
    let nodes: Vec<(&str, Value)> = stages
        .iter()
        .zip(reads)
        .filter_map(|((_, name), r)| Some((name.as_str(), r.ok()?)))
        .flat_map(|(name, d)| {
            d["stageFlowNodes"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|n| n["name"] == "Wait for interactive input")
                .map(move |n| (name, n))
        })
        .collect();
    let logs = join_all(
        nodes
            .iter()
            .map(|(_, n)| get(format!("{b}execution/node/{}/wfapi/log", str_of(n, "id")))),
    )
    .await;
    Ok(nodes
        .iter()
        .zip(logs)
        .filter_map(|((stage, n), log)| {
            answer_of(stage, n, log.ok()?["text"].as_str()?, &rejecters)
        })
        .collect())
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
                "radio" => {
                    // None picked (a radio with no default) sends "", as Jenkins' form does.
                    let s = v.map(as_text).unwrap_or_default();
                    if !s.is_empty() && !p.choices.contains(&s) {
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
                    // In the page's order, as Jenkins' form sends them (Extended
                    // Choice joins them with the field's delimiter in that order).
                    json!(p
                        .choices
                        .iter()
                        .filter(|c| picked.contains(c))
                        .collect::<Vec<_>>())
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
        None if count == 1 => steps.into_iter().next().ok_or_else(|| {
            Error::Conflict("The build is not waiting on an input.".into())
        }),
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
    // Live, never a saved copy: the step acted on is the one Jenkins has now.
    let steps = crate::client::with_kept(
        crate::client::Reading::Fresh,
        pending(c, ctl, &req.job, req.number),
    )
    .await
    .0?;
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

/// The card's read (`kept=1`): a saved copy answers at once
/// (`X-Otto-Refreshing: 1`) while Jenkins is read behind; a plain read or
/// `fresh=1` (the dialog) waits for Jenkins. An
/// answer never acts on it: [`answer`] reads the steps live itself.
async fn pending_route(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path(id): Path<Id>,
    Query(q): Query<PendingQ>,
) -> ApiResult<axum::response::Response> {
    use axum::response::IntoResponse;
    let (ctl, c) = open(ctx.as_ref(), &id).await?;
    let key = format!("{}{}/#pending", job_path(&q.job), q.number);
    let body = c
        .shared(&key, std::time::Duration::ZERO, move |c| async move {
            let (inputs, me) = tokio::join!(
                pending(&c, &ctl, &q.job, q.number),
                c.get_json::<Value>("me/api/json?tree=fullName"),
            );
            let out = PendingInputs {
                inputs: inputs?,
                as_user_name: me
                    .ok()
                    .map(|v| str_of(&v, "fullName"))
                    .filter(|n| !n.is_empty() && *n != ctl.username),
                job: q.job,
                number: q.number,
                as_user: ctl.username.clone(),
                environment: ctl.environment,
                prod_pattern: ctl.prod_pattern.clone(),
            };
            serde_json::to_vec(&out).map_err(|e| JenkinsError::Upstream(e.to_string()))
        })
        .await?;
    Ok((
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        body.to_vec(),
    )
        .into_response())
}

async fn answered_route(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path(id): Path<Id>,
    Query(q): Query<PendingQ>,
) -> ApiResult<Json<Vec<AnsweredInput>>> {
    let (_, c) = open(ctx.as_ref(), &id).await?;
    Ok(Json(answered(&c, &q.job, q.number).await?))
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
    // The answer shows on the very next read, not after the paused TTL.
    crate::builds::forget(&c, &req.job, req.number);
    if let Some(root) = ctx.log_cache_root() {
        crate::joblog::cache::wake(&root, &id, &req.job, req.number).await;
    }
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
