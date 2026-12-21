//! GitHub's runs, jobs, workflows and workflow files mapped to what the page
//! shows: run and job rows, the jobs graph (the workflow file's `needs`),
//! the dispatch form (its `workflow_dispatch` inputs) and the History tab's
//! numbers. Pure: no IO.

use std::collections::{BTreeMap, BTreeSet};

use otto_core::{Error, Result};
use serde::Serialize;
use serde_json::{Map, Value};

fn s(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).map(str::to_owned)
}

fn n(v: &Value, k: &str) -> i64 {
    v.get(k).and_then(Value::as_i64).unwrap_or_default()
}

/// RFC 3339 → Unix ms.
pub fn ms(t: Option<&str>) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(t?)
        .ok()
        .map(|d| d.timestamp_millis())
}

fn span(from: Option<&str>, to: Option<&str>) -> Option<i64> {
    Some(ms(to)? - ms(from)?).filter(|d| *d >= 0)
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Actor {
    pub login: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avatar_url: Option<String>,
}

fn actor(v: Option<&Value>) -> Option<Actor> {
    let v = v?;
    Some(Actor {
        login: s(v, "login")?,
        avatar_url: s(v, "avatar_url"),
    })
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunSummary {
    pub id: i64,
    pub repo: String,
    pub workflow_id: i64,
    pub name: String,
    pub display_title: String,
    pub run_number: i64,
    pub run_attempt: i64,
    pub event: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conclusion: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head_branch: Option<String>,
    pub head_sha: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor: Option<Actor>,
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_started_at: Option<String>,
    pub updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    pub html_url: String,
}

pub fn run_summary(repo: &str, v: &Value) -> RunSummary {
    let status = s(v, "status").unwrap_or_default();
    let started = s(v, "run_started_at");
    let updated = s(v, "updated_at").unwrap_or_default();
    RunSummary {
        id: n(v, "id"),
        repo: repo.into(),
        workflow_id: n(v, "workflow_id"),
        name: s(v, "name").unwrap_or_default(),
        display_title: s(v, "display_title").unwrap_or_default(),
        run_number: n(v, "run_number"),
        run_attempt: n(v, "run_attempt").max(1),
        event: s(v, "event").unwrap_or_default(),
        conclusion: s(v, "conclusion"),
        head_branch: s(v, "head_branch"),
        head_sha: s(v, "head_sha").unwrap_or_default(),
        actor: actor(v.get("actor")),
        created_at: s(v, "created_at").unwrap_or_default(),
        duration_ms: (status == "completed")
            .then(|| span(started.as_deref(), Some(&updated)))
            .flatten(),
        run_started_at: started,
        updated_at: updated,
        html_url: s(v, "html_url").unwrap_or_default(),
        status,
    }
}

/// A runs list's `workflow_runs`.
pub fn run_rows(repo: &str, v: &Value) -> Vec<RunSummary> {
    v.get("workflow_runs")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .map(|r| run_summary(repo, r))
        .collect()
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HeadCommit {
    pub id: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Run {
    #[serde(flatten)]
    pub summary: RunSummary,
    pub path: String,
    pub attempts: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub triggering_actor: Option<Actor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head_commit: Option<HeadCommit>,
    pub pull_requests: Vec<i64>,
}

/// `latest`: the run as GitHub shows it now (its `run_attempt` is the
/// number of attempts); `v`: the attempt shown.
pub fn run(repo: &str, v: &Value, attempts: i64) -> Run {
    Run {
        summary: run_summary(repo, v),
        path: s(v, "path").unwrap_or_default(),
        attempts: attempts.max(1),
        triggering_actor: actor(v.get("triggering_actor")),
        head_commit: v
            .get("head_commit")
            .filter(|c| c.is_object())
            .map(|c| HeadCommit {
                id: s(c, "id").unwrap_or_default(),
                message: s(c, "message").unwrap_or_default(),
                author: c.get("author").and_then(|a| s(a, "name")),
                timestamp: s(c, "timestamp"),
            }),
        pull_requests: v
            .get("pull_requests")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .map(|p| n(p, "number"))
            .collect(),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Step {
    pub number: i64,
    pub name: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conclusion: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Job {
    pub id: i64,
    pub name: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conclusion: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runner_name: Option<String>,
    pub labels: Vec<String>,
    pub html_url: String,
    pub run_attempt: i64,
    pub steps: Vec<Step>,
    /// "pending": GitHub serves the log only once the job has finished.
    pub log: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
}

pub fn job(v: &Value) -> Job {
    let status = s(v, "status").unwrap_or_default();
    let (created, started, completed) =
        (s(v, "created_at"), s(v, "started_at"), s(v, "completed_at"));
    Job {
        id: n(v, "id"),
        name: s(v, "name").unwrap_or_default(),
        log: if status == "completed" {
            "available"
        } else {
            "pending"
        },
        status,
        conclusion: s(v, "conclusion"),
        duration_ms: span(started.as_deref(), completed.as_deref()),
        created_at: created,
        started_at: started,
        completed_at: completed,
        runner_name: s(v, "runner_name").filter(|r| !r.is_empty()),
        labels: v
            .get("labels")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .filter_map(|l| l.as_str().map(str::to_owned))
            .collect(),
        html_url: s(v, "html_url").unwrap_or_default(),
        run_attempt: n(v, "run_attempt").max(1),
        steps: v
            .get("steps")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .map(|st| {
                let (a, b) = (s(st, "started_at"), s(st, "completed_at"));
                Step {
                    number: n(st, "number"),
                    name: s(st, "name").unwrap_or_default(),
                    status: s(st, "status").unwrap_or_default(),
                    conclusion: s(st, "conclusion"),
                    duration_ms: span(a.as_deref(), b.as_deref()),
                    started_at: a,
                    completed_at: b,
                }
            })
            .collect(),
        node: None,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Workflow {
    pub id: i64,
    pub name: String,
    pub path: String,
    pub state: String,
    pub html_url: String,
}

pub fn workflow(v: &Value) -> Workflow {
    Workflow {
        id: n(v, "id"),
        name: s(v, "name").unwrap_or_default(),
        path: s(v, "path").unwrap_or_default(),
        state: s(v, "state").unwrap_or_default(),
        html_url: s(v, "html_url").unwrap_or_default(),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Environment {
    pub id: i64,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub html_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Reviewer {
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Pending {
    pub environment: Environment,
    pub wait_timer: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wait_timer_started_at: Option<String>,
    pub current_user_can_approve: bool,
    pub reviewers: Vec<Reviewer>,
    pub production: bool,
}

/// `GET …/pending_deployments`, with each environment's production flag.
pub fn pending(v: &Value, prod_pattern: &str) -> Vec<Pending> {
    v.as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .map(|p| {
            let env = p.get("environment").cloned().unwrap_or_default();
            let name = s(&env, "name").unwrap_or_default();
            Pending {
                production: crate::conns::is_prod(prod_pattern, &name),
                environment: Environment {
                    id: n(&env, "id"),
                    html_url: s(&env, "html_url"),
                    name,
                },
                wait_timer: n(p, "wait_timer"),
                wait_timer_started_at: s(p, "wait_timer_started_at"),
                current_user_can_approve: p
                    .get("current_user_can_approve")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                reviewers: p
                    .get("reviewers")
                    .and_then(Value::as_array)
                    .map_or(&[][..], Vec::as_slice)
                    .iter()
                    .map(|r| {
                        let who = r.get("reviewer").cloned().unwrap_or_default();
                        Reviewer {
                            kind: s(r, "type").unwrap_or_default(),
                            name: s(&who, "login")
                                .or_else(|| s(&who, "name"))
                                .unwrap_or_default(),
                        }
                    })
                    .collect(),
            }
        })
        .collect()
}

// ---- the workflow file ----------------------------------------------------

fn yaml(text: &str) -> std::result::Result<serde_yaml::Value, String> {
    serde_yaml::from_str(text).map_err(|e| format!("The workflow file is not valid YAML ({e})."))
}

fn ystr(v: &serde_yaml::Value) -> Option<String> {
    match v {
        serde_yaml::Value::String(s) => Some(s.clone()),
        serde_yaml::Value::Bool(b) => Some(b.to_string()),
        serde_yaml::Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// The workflow's triggers (`on:`; YAML 1.1 readers see `on` as `true`).
fn triggers(doc: &serde_yaml::Value) -> Option<&serde_yaml::Value> {
    doc.get("on")
        .or_else(|| doc.get(serde_yaml::Value::Bool(true)))
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Node {
    pub key: String,
    pub name: String,
    pub needs: Vec<String>,
    pub jobs: Vec<i64>,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conclusion: Option<String>,
    pub matrix: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uses: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Graph {
    pub source: &'static str,
    pub nodes: Vec<Node>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The status and conclusion of several jobs together: running wins, then
/// waiting / queued; once all completed, a failure wins, then cancelled.
fn fold(jobs: &[&Job], run_done: bool) -> (String, Option<String>) {
    if jobs.is_empty() {
        return if run_done {
            ("completed".into(), Some("skipped".into()))
        } else {
            ("queued".into(), None)
        };
    }
    const ACTIVE: [&str; 5] = ["in_progress", "waiting", "pending", "requested", "queued"];
    const FAIL_ORDER: [&str; 6] = [
        "failure",
        "timed_out",
        "startup_failure",
        "cancelled",
        "action_required",
        "stale",
    ];
    let mut best_active: Option<usize> = None;
    let mut best_fail: Option<usize> = None;
    let mut all_skipped = true;
    let mut has_neutral = false;
    let mut has_success = false;
    for j in jobs {
        if let Some(rank) = ACTIVE.iter().position(|&st| j.status == st) {
            best_active = Some(best_active.map_or(rank, |cur| cur.min(rank)));
            if best_active == Some(0) {
                return (ACTIVE[0].into(), None);
            }
        }
        match j.conclusion.as_deref() {
            Some("skipped") => {}
            Some("neutral") => {
                all_skipped = false;
                has_neutral = true;
            }
            Some("success") => {
                all_skipped = false;
                has_success = true;
            }
            other => {
                all_skipped = false;
                if let Some(c) = other {
                    if let Some(rank) = FAIL_ORDER.iter().position(|&f| f == c) {
                        best_fail = Some(best_fail.map_or(rank, |cur| cur.min(rank)));
                    }
                }
            }
        }
    }
    if let Some(rank) = best_active {
        return (ACTIVE[rank].into(), None);
    }
    let conclusion = best_fail.map(|r| FAIL_ORDER[r].to_owned()).or_else(|| {
        Some(if all_skipped {
            "skipped".into()
        } else if has_neutral && !has_success {
            "neutral".into()
        } else {
            "success".into()
        })
    });
    ("completed".into(), conclusion)
}

/// Every job of the run its own node, no edges (the file could not be read).
fn flat(jobs: &mut [Job], error: String) -> Graph {
    let nodes = jobs
        .iter_mut()
        .map(|j| {
            j.node = Some(j.id.to_string());
            Node {
                key: j.id.to_string(),
                name: j.name.clone(),
                needs: Vec::new(),
                jobs: vec![j.id],
                status: j.status.clone(),
                conclusion: j.conclusion.clone(),
                matrix: false,
                uses: None,
            }
        })
        .collect();
    Graph {
        source: "jobs",
        nodes,
        error: Some(error),
    }
}

/// The jobs graph: one node per job of the workflow file (`needs` as edges),
/// a matrix's jobs and a reusable workflow's jobs grouped under it, and each
/// job's `node` set. `file`: the workflow file at the run's commit.
pub fn graph(file: std::result::Result<&str, String>, jobs: &mut [Job], run_done: bool) -> Graph {
    let doc = match file.and_then(yaml) {
        Ok(d) => d,
        Err(e) => return flat(jobs, e),
    };
    let Some(defs) = doc.get("jobs").and_then(serde_yaml::Value::as_mapping) else {
        return flat(jobs, "The workflow file has no jobs.".into());
    };
    // (key, display name, display is a prefix before an expression, def)
    let mut keys: Vec<(String, String, bool, &serde_yaml::Value)> = Vec::new();
    for (k, def) in defs {
        let Some(key) = ystr(k) else { continue };
        let named = def
            .get("name")
            .and_then(ystr)
            .unwrap_or_else(|| key.clone());
        let (display, expr) = match named.find("${{") {
            Some(i) => (named[..i].trim().to_string(), true),
            None => (named, false),
        };
        let display = if display.is_empty() {
            key.clone()
        } else {
            display
        };
        keys.push((key, display, expr, def));
    }
    // Each job to the node whose name it carries (the longest that fits).
    let mut members: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let mut strays = Vec::new();
    for (ji, j) in jobs.iter().enumerate() {
        let fits = |d: &str, expr: bool| {
            j.name.strip_prefix(d).is_some_and(|rest| {
                rest.is_empty() || rest.starts_with(" (") || rest.starts_with(" / ") || expr
            })
        };
        let best = keys
            .iter()
            .enumerate()
            .filter(|(_, (_, d, expr, _))| fits(d, *expr))
            .max_by_key(|(_, (_, d, expr, _))| (d.len(), !*expr && j.name == *d))
            .map(|(i, _)| i);
        match best {
            Some(i) => members.entry(i).or_default().push(ji),
            None => strays.push(ji),
        }
    }
    let mut nodes = Vec::new();
    for (i, (key, display, _, def)) in keys.iter().enumerate() {
        let idx = members.get(&i).cloned().unwrap_or_default();
        let js: Vec<&Job> = idx.iter().map(|&x| &jobs[x]).collect();
        let (status, conclusion) = fold(&js, run_done);
        let needs = match def.get("needs") {
            Some(serde_yaml::Value::Sequence(v)) => v.iter().filter_map(ystr).collect(),
            Some(v) => ystr(v).into_iter().collect(),
            None => Vec::new(),
        };
        nodes.push(Node {
            key: key.clone(),
            name: display.clone(),
            needs,
            jobs: js.iter().map(|j| j.id).collect(),
            status,
            conclusion,
            matrix: def.get("strategy").and_then(|s| s.get("matrix")).is_some(),
            uses: def.get("uses").and_then(ystr),
        });
        for &x in &idx {
            jobs[x].node = Some(key.clone());
        }
    }
    let error = (!strays.is_empty()).then(|| {
        format!(
            "{} job(s) match no job of the workflow file and are shown on their own.",
            strays.len()
        )
    });
    for x in strays {
        let j = &mut jobs[x];
        j.node = Some(j.id.to_string());
        nodes.push(Node {
            key: j.id.to_string(),
            name: j.name.clone(),
            needs: Vec::new(),
            jobs: vec![j.id],
            status: j.status.clone(),
            conclusion: j.conclusion.clone(),
            matrix: false,
            uses: None,
        });
    }
    Graph {
        source: "workflow_file",
        nodes,
        error,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Input {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<String>>,
}

/// Whether the file declares `on: workflow_dispatch`, and its inputs in order.
pub fn dispatch_inputs(text: &str) -> std::result::Result<(bool, Vec<Input>), String> {
    let doc = yaml(text)?;
    let Some(on) = triggers(&doc) else {
        return Ok((false, Vec::new()));
    };
    let wd = match on {
        serde_yaml::Value::String(s) => return Ok((s == "workflow_dispatch", Vec::new())),
        serde_yaml::Value::Sequence(v) => {
            return Ok((
                v.iter().any(|t| t.as_str() == Some("workflow_dispatch")),
                Vec::new(),
            ))
        }
        serde_yaml::Value::Mapping(m) => match m.get("workflow_dispatch") {
            Some(wd) => wd,
            None => return Ok((false, Vec::new())),
        },
        _ => return Ok((false, Vec::new())),
    };
    let mut inputs = Vec::new();
    if let Some(defs) = wd.get("inputs").and_then(serde_yaml::Value::as_mapping) {
        for (k, d) in defs {
            let Some(name) = ystr(k) else { continue };
            let kind = d
                .get("type")
                .and_then(ystr)
                .unwrap_or_else(|| "string".into());
            inputs.push(Input {
                name,
                description: d.get("description").and_then(ystr),
                required: d
                    .get("required")
                    .and_then(serde_yaml::Value::as_bool)
                    .unwrap_or(false),
                default: d
                    .get("default")
                    .and_then(|v| serde_json::to_value(v).ok())
                    .filter(|v| !v.is_null()),
                options: d
                    .get("options")
                    .and_then(serde_yaml::Value::as_sequence)
                    .map(|o| o.iter().filter_map(ystr).collect()),
                kind,
            });
        }
    }
    Ok((true, inputs))
}

/// `given` checked against the declared inputs; the values to send (GitHub
/// takes strings) — a missing optional input is left to its default.
pub fn check_inputs(decl: &[Input], given: &Map<String, Value>) -> Result<Map<String, Value>> {
    let mut out = Map::new();
    for (k, v) in given {
        let Some(d) = decl.iter().find(|d| &d.name == k) else {
            return Err(Error::Invalid(format!(
                "The workflow has no input \"{k}\" (it declares: {}).",
                decl.iter()
                    .map(|d| d.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        };
        let text = match v {
            Value::String(s) => s.clone(),
            Value::Bool(b) => b.to_string(),
            Value::Number(n) => n.to_string(),
            _ => {
                return Err(Error::Invalid(format!(
                    "Input \"{k}\" takes a single value."
                )))
            }
        };
        match d.kind.as_str() {
            "boolean" if text != "true" && text != "false" => {
                return Err(Error::Invalid(format!(
                    "Input \"{k}\" is true or false, not \"{text}\"."
                )))
            }
            "number" if !text.parse::<f64>().is_ok_and(f64::is_finite) => {
                return Err(Error::Invalid(format!(
                    "Input \"{k}\" is a number, not \"{text}\"."
                )))
            }
            "choice" if !d.options.as_ref().is_some_and(|o| o.contains(&text)) => {
                return Err(Error::Invalid(format!(
                    "Input \"{k}\" is one of {}, not \"{text}\".",
                    d.options.clone().unwrap_or_default().join(", ")
                )))
            }
            _ => {}
        }
        out.insert(k.clone(), Value::String(text));
    }
    if let Some(d) = decl.iter().find(|d| {
        d.required && d.default.is_none() && out.get(&d.name).is_none_or(|v| v.as_str() == Some(""))
    }) {
        return Err(Error::Invalid(format!(
            "Input \"{}\" needs a value.",
            d.name
        )));
    }
    if out.len() > 25 {
        return Err(Error::Invalid("GitHub takes at most 25 inputs.".into()));
    }
    Ok(out)
}

// ---- history --------------------------------------------------------------

#[derive(Debug, Default, Clone, serde::Deserialize)]
pub struct HistoryFilter {
    pub status: Option<String>,
    pub branch: Option<String>,
    pub actor: Option<String>,
    pub event: Option<String>,
    pub q: Option<String>,
}

pub(crate) fn failed(conclusion: Option<&str>) -> bool {
    matches!(
        conclusion,
        Some("failure" | "timed_out" | "startup_failure")
    )
}

/// Count runs where each job name failed. Unreadable runs provide no sample.
pub(crate) fn most_failing_job(reads: Vec<Result<Vec<Job>>>) -> Option<(String, u32, usize)> {
    let mut sampled = 0;
    let mut counts = BTreeMap::new();
    for jobs in reads.into_iter().flatten() {
        sampled += 1;
        let names: BTreeSet<_> = jobs
            .into_iter()
            .filter(|j| failed(j.conclusion.as_deref()))
            .map(|j| j.name)
            .collect();
        for name in names {
            *counts.entry(name).or_insert(0) += 1;
        }
    }
    counts
        .into_iter()
        .max_by_key(|(_, n)| *n)
        .map(|(name, failures)| (name, failures, sampled))
}

impl HistoryFilter {
    pub fn keeps(&self, r: &RunSummary) -> bool {
        let eq = |want: &Option<String>, have: Option<&str>| {
            want.as_deref()
                .filter(|w| !w.is_empty())
                .is_none_or(|w| have == Some(w))
        };
        let status_ok = match self.status.as_deref().unwrap_or("") {
            "" => true,
            "running" => r.status != "completed",
            "failure" => failed(r.conclusion.as_deref()),
            c => r.conclusion.as_deref() == Some(c),
        };
        let q_raw = self.q.as_deref().unwrap_or("");
        if !status_ok
            || !eq(&self.branch, r.head_branch.as_deref())
            || !eq(&self.actor, r.actor.as_ref().map(|a| a.login.as_str()))
            || !eq(&self.event, Some(&r.event))
        {
            return false;
        }
        if q_raw.is_empty() {
            return true;
        }
        let q = q_raw.to_lowercase();
        let ascii_q = q.is_ascii();
        let field_has = |f: &str| {
            if ascii_q {
                contains_ascii_ci_lower(f, q.as_bytes())
            } else {
                f.to_lowercase().contains(&q)
            }
        };
        [
            r.display_title.as_str(),
            r.head_branch.as_deref().unwrap_or(""),
            r.actor.as_ref().map_or("", |a| a.login.as_str()),
            r.head_sha.as_str(),
        ]
        .iter()
        .any(|f| field_has(f))
            || q.strip_prefix('#').map_or_else(
                || q.bytes().all(|b| b.is_ascii_digit()) && r.run_number.to_string().contains(&q),
                |number| {
                    (number == "0" || !number.starts_with('0'))
                        && number.parse::<i64>().ok() == Some(r.run_number)
                },
            )
    }
}

fn contains_ascii_ci_lower(haystack: &str, needle_lower: &[u8]) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    let hb = haystack.as_bytes();
    if needle_lower.len() > hb.len() {
        return false;
    }
    let first = needle_lower[0];
    let first_hi = first.to_ascii_uppercase();
    for i in 0..=(hb.len() - needle_lower.len()) {
        let b = hb[i];
        if (b == first || b == first_hi)
            && hb[i..i + needle_lower.len()].eq_ignore_ascii_case(needle_lower)
        {
            return true;
        }
    }
    false
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Stats {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub success_rate: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub median_duration_ms: Option<i64>,
    pub branches: Vec<String>,
    pub actors: Vec<String>,
    pub events: Vec<String>,
}

/// Success rate and median duration over `kept`'s finished runs (a
/// cancelled or skipped run is neither); the filter menus' values from `all`.
pub fn stats(all: &[RunSummary], kept: &[&RunSummary]) -> Stats {
    let finished: Vec<&&RunSummary> = kept
        .iter()
        .filter(|r| r.conclusion.as_deref() == Some("success") || failed(r.conclusion.as_deref()))
        .collect();
    let ok = finished
        .iter()
        .filter(|r| r.conclusion.as_deref() == Some("success"))
        .count();
    let mut durations: Vec<i64> = finished.iter().filter_map(|r| r.duration_ms).collect();
    durations.sort_unstable();
    let set = |f: &dyn Fn(&RunSummary) -> Option<String>| -> Vec<String> {
        all.iter()
            .filter_map(f)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    };
    Stats {
        success_rate: (!finished.is_empty()).then(|| ok as f64 / finished.len() as f64),
        median_duration_ms: (!durations.is_empty())
            .then(|| durations[(durations.len() - 1) / 2].midpoint(durations[durations.len() / 2])),
        branches: set(&|r| r.head_branch.clone()),
        actors: set(&|r| r.actor.as_ref().map(|a| a.login.clone())),
        events: set(&|r| Some(r.event.clone())),
    }
}

#[cfg(test)]
mod tests;
