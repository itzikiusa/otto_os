//! "Try on controller (Replay)…" (design §4 layer 3 subset, decisions 6c and
//! 8): which job's build an edited Jenkinsfile replays against, what the
//! confirmation shows (the script of that build, and the steps of the edited
//! script that reach outside — deploy / publish / push / credentials /
//! input), and the replay itself.
//!
//! * `GET …/replay-targets?remote=&branch=` (View): every Pipeline job with a
//!   build, and the default — the one job whose last build checked out the
//!   project's git remote (for a multibranch project: the job of the current
//!   branch). None or several: the person picks.
//! * `POST …/replay/preview` (Edit): the base build's script, whether the
//!   controller's user may replay it (and why not), the deploy markers and
//!   the controller's lint errors of the edited script.
//! * `POST …/replay` (Edit): confirmed like Build (`confirm_name` = the job's
//!   full name, typed on prod; an agent session's credential is refused),
//!   linted first (a Declarative script the linter refuses is never posted),
//!   audited as `jenkins.replay`; answers the replayed build's queue item or
//!   number (Jenkins' `replay/run` answers only a redirect to the job).

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use otto_core::auth::AuthUser;
use otto_core::{Error, Id};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::actions;
use crate::client::{job_path, JResult, JenkinsClient, JenkinsError};
use crate::console::check_confirm;
use crate::controllers;
use crate::dsl::{self, Call, Expr, PipelineKind, Span};
use crate::http::{audit, ApiResult};
use crate::pipeline::{self, LintError};
use crate::JenkinsCtx;

pub fn router() -> Router<Arc<dyn JenkinsCtx>> {
    Router::new()
        .route("/jenkins/controllers/{id}/replay-targets", get(targets))
        .route("/jenkins/controllers/{id}/replay/preview", post(preview))
        .route("/jenkins/controllers/{id}/replay/follow", get(follow_once))
        .route("/jenkins/controllers/{id}/replay", post(run))
}

// ---- which build ----

/// A git remote as a comparable key: `git@host:a/b.git`,
/// `https://user@host/a/b` and `ssh://git@host/a/b.git/` → `host/a/b`.
pub fn normalize_remote(url: &str) -> String {
    let u = url.trim().to_ascii_lowercase();
    let scp = !u.contains("://");
    let rest = u.split_once("://").map_or(u.as_str(), |(_, r)| r);
    let rest = rest.rsplit_once('@').map_or(rest, |(_, r)| r);
    let rest = if scp {
        rest.replacen(':', "/", 1)
    } else {
        rest.to_string()
    };
    // A port is not part of the repository (ssh://host:22/x vs host:x).
    let rest = match rest.split_once('/') {
        Some((host, path)) => format!("{}/{path}", host.split(':').next().unwrap_or(host)),
        None => rest,
    };
    let rest = rest.trim_end_matches('/');
    rest.strip_suffix(".git").unwrap_or(rest).to_string()
}

/// A branch job's name is URL-encoded (`feature%2Fx`).
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let hex = |c: u8| (c as char).to_digit(16);
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if let (b'%', Some(Some(hi)), Some(Some(lo))) = (
            b[i],
            b.get(i + 1).map(|&c| hex(c)),
            b.get(i + 2).map(|&c| hex(c)),
        ) {
            out.push((hi * 16 + lo) as u8);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A Pipeline job an edited Jenkinsfile can replay against.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReplayJob {
    pub job: String,
    /// The branch of a multibranch project's job (decoded: `feature/x`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub last_build: u64,
    /// Its last build checked out the project's remote.
    pub matches: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReplayTargets {
    /// Matching jobs first, then every other Pipeline job with a build.
    pub jobs: Vec<ReplayJob>,
    /// The job to preselect; `None` = ask.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    /// How the default was found, or why the person has to pick.
    pub why: String,
}

/// At most 200 jobs per level (a job past that is not offered here; the
/// console's tree still pages to it).
const TARGETS_TREE: &str = "jobs[name,_class,lastBuild[number,actions[remoteUrls]],\
    jobs[name,_class,lastBuild[number,actions[remoteUrls]],\
    jobs[name,_class,lastBuild[number,actions[remoteUrls]]]{0,200}]{0,200}]{0,200}";

/// Pipeline jobs, their last build and the remotes it checked out (three
/// levels: folder → multibranch → branch), in one request.
pub async fn replay_targets(
    c: &JenkinsClient,
    remote: Option<&str>,
    branch: Option<&str>,
) -> JResult<ReplayTargets> {
    let v: Value = c.get_json(&format!("api/json?tree={TARGETS_TREE}")).await?;
    Ok(pick_targets(&v, remote, branch))
}

fn collect(
    list: &Value,
    prefix: &str,
    in_multibranch: bool,
    out: &mut Vec<(ReplayJob, Vec<String>)>,
) {
    for j in list.as_array().into_iter().flatten() {
        let name = j.get("name").and_then(Value::as_str).unwrap_or_default();
        let full = if prefix.is_empty() {
            name.to_string()
        } else {
            format!("{prefix}/{name}")
        };
        let class = j.get("_class").and_then(Value::as_str).unwrap_or_default();
        if class.ends_with(".WorkflowJob") {
            let Some(last) = j.pointer("/lastBuild/number").and_then(Value::as_u64) else {
                continue;
            };
            let remotes = j
                .pointer("/lastBuild/actions")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|a| a.get("remoteUrls").and_then(Value::as_array))
                .flatten()
                .filter_map(Value::as_str)
                .map(normalize_remote)
                .collect();
            let branch = in_multibranch.then(|| percent_decode(name));
            out.push((
                ReplayJob {
                    job: full,
                    branch,
                    last_build: last,
                    matches: false,
                },
                remotes,
            ));
        } else if let Some(children) = j.get("jobs") {
            collect(
                children,
                &full,
                class.ends_with(".WorkflowMultiBranchProject"),
                out,
            );
        }
    }
}

fn pick_targets(root: &Value, remote: Option<&str>, branch: Option<&str>) -> ReplayTargets {
    let mut all = Vec::new();
    collect(
        root.get("jobs").unwrap_or(&Value::Null),
        "",
        false,
        &mut all,
    );
    let want = remote.map(normalize_remote).filter(|r| !r.is_empty());
    let mut jobs: Vec<ReplayJob> = all
        .into_iter()
        .map(|(mut j, remotes)| {
            j.matches = want.as_ref().is_some_and(|w| remotes.contains(w));
            j
        })
        .collect();
    jobs.sort_by_key(|j| !j.matches);
    let Some(want) = want else {
        return ReplayTargets {
            jobs,
            default: None,
            why:
                "This file has no git remote, so Otto can't tell which job builds it: pick the job."
                    .into(),
        };
    };
    let matching: Vec<&ReplayJob> = jobs.iter().filter(|j| j.matches).collect();
    // A multibranch project's job of the current branch is the most specific.
    let on_branch: Vec<&ReplayJob> = matching
        .iter()
        .copied()
        .filter(|j| j.branch.is_some() && j.branch.as_deref() == branch)
        .collect();
    let fit = if on_branch.is_empty() {
        matching
            .iter()
            .copied()
            .filter(|j| j.branch.is_none())
            .collect()
    } else {
        on_branch
    };
    let (default, why) = match fit.as_slice() {
        [one] => (
            Some(one.job.clone()),
            match &one.branch {
                Some(b) => format!(
                    "{} builds branch {b} of {want}; its last build is #{}.",
                    one.job, one.last_build
                ),
                None => format!(
                    "The last build of {} (#{}) checked out {want}.",
                    one.job, one.last_build
                ),
            },
        ),
        [] if matching.is_empty() => (
            None,
            format!("No job's last build checked out {want}: pick the job to replay against."),
        ),
        [] => (
            None,
            format!(
                "{} jobs build {want}, none of them branch {}: pick one.",
                matching.len(),
                branch.unwrap_or("?")
            ),
        ),
        many => (None, format!("{} jobs build {want}: pick one.", many.len())),
    };
    ReplayTargets { jobs, default, why }
}

#[derive(Deserialize)]
struct TargetsQ {
    remote: Option<String>,
    branch: Option<String>,
}

async fn targets(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path(id): Path<Id>,
    Query(q): Query<TargetsQ>,
) -> ApiResult<Json<ReplayTargets>> {
    let ctl = controllers::get(&ctx.pool(), &id).await?;
    let c = controllers::client_for(ctx.as_ref(), &ctl).await?;
    let branch = q.branch.as_deref().filter(|b| !b.is_empty());
    Ok(Json(replay_targets(&c, q.remote.as_deref(), branch).await?))
}

// ---- what reaches outside ----

/// A step of the script that reaches outside the build: a person should know
/// before a Replay with real agents and real credentials runs it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeployMarker {
    /// 1-based line of the step (of the matching line inside a shell script).
    pub line: u32,
    /// The innermost enclosing `stage('…')`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    /// `deploy`, `publish`, `credentials` or `input`.
    pub kind: &'static str,
    /// What was found ("kubectl apply -f k8s/", "withCredentials(demo-token)").
    pub text: String,
}

/// Shell commands that deploy or publish (design §4 layer 3's list, plus
/// the common publish commands): the command, then its verb words in order
/// later in the same command (`kubectl -n prod apply`). A best-effort scan.
const SHELL_MARKERS: &[(&[&str], &str)] = &[
    (&["kubectl", "apply"], "deploy"),
    (&["kubectl", "set", "image"], "deploy"),
    (&["kubectl", "rollout", "restart"], "deploy"),
    (&["helm", "upgrade"], "deploy"),
    (&["helm", "install"], "deploy"),
    (&["terraform", "apply"], "deploy"),
    (&["tofu", "apply"], "deploy"),
    (&["argocd", "app", "sync"], "deploy"),
    (&["aws", "ecs", "update-service"], "deploy"),
    (&["docker", "push"], "publish"),
    (&["helm", "push"], "publish"),
    (&["git", "push"], "publish"),
    (&["npm", "publish"], "publish"),
    (&["mvn", "deploy"], "publish"),
    (&["./mvnw", "deploy"], "publish"),
    (&["gradle", "publish"], "publish"),
    (&["./gradlew", "publish"], "publish"),
];

/// Steps that bind credentials (Jenkins masks them; the build can use them).
const CREDENTIAL_STEPS: &[&str] = &[
    "withCredentials",
    "credentials",
    "sshagent",
    "withAWS",
    "withKubeConfig",
    "withDockerRegistry",
    "withRegistry",
];
const SHELL_STEPS: &[&str] = &["sh", "bat", "powershell", "pwsh"];
const MARKER_TEXT_MAX: usize = 160;

fn short(s: &str) -> String {
    let s = s.trim();
    match s.char_indices().nth(MARKER_TEXT_MAX) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_string(),
    }
}

/// Each command of a shell line (split at `;`, `&`, `|`), a path stripped
/// from its words (`/usr/local/bin/helm` → `helm`, but `./gradlew` stays).
fn shell_marker(line: &str) -> Option<&'static str> {
    line.split([';', '&', '|']).find_map(|cmd| {
        let words: Vec<&str> = cmd
            .split(|c: char| c.is_whitespace() || c == '(' || c == '\'' || c == '"')
            .filter(|w| !w.is_empty())
            .map(|w| {
                if w.starts_with("./") {
                    w
                } else {
                    w.rsplit('/').next().unwrap_or(w)
                }
            })
            .collect();
        SHELL_MARKERS.iter().find_map(|(seq, kind)| {
            let (&first, tail) = seq.split_first()?;
            let at = words.iter().position(|w| *w == first)?;
            let mut rest = words.get(at + 1..)?.iter();
            tail.iter()
                .all(|verb| rest.any(|w| w == verb))
                .then_some(*kind)
        })
    })
}

/// The credential ids a credentials step names (`credentialsId: 'x'`,
/// `credentials('x')`, `sshagent(['x'])`).
fn credential_ids(call: &Call, text: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let mut walk = |e: &Expr| collect_cred_ids(e, text, &mut ids);
    for a in &call.args {
        walk(&a.value);
    }
    ids.dedup();
    ids
}

fn collect_cred_ids(e: &Expr, text: &str, ids: &mut Vec<String>) {
    match e {
        Expr::Str(s) => ids.push(s.value(text).to_string()),
        Expr::List { items, .. } => items.iter().for_each(|i| collect_cred_ids(i, text, ids)),
        Expr::Call(c) => {
            for a in &c.args {
                if a.name.as_deref().is_none_or(|n| n == "credentialsId") {
                    collect_cred_ids(&a.value, text, ids);
                }
            }
        }
        Expr::Map { entries, .. } => entries
            .iter()
            .filter(|a| a.name.as_deref() == Some("credentialsId"))
            .for_each(|a| collect_cred_ids(&a.value, text, ids)),
        _ => {}
    }
}

/// Every step of `text` that deploys, publishes, binds credentials or waits
/// for a person, in source order, each with its stage.
pub fn deploy_markers(text: &str) -> Vec<DeployMarker> {
    let parsed = dsl::parse(text);
    let mut stages: Vec<(Span, String)> = Vec::new();
    let mut found: Vec<(usize, &'static str, String)> = Vec::new();
    parsed.for_each_call(&mut |c| {
        let name = c.name.as_str();
        if name == "stage" {
            if let Some(s) = c.first_string() {
                stages.push((c.span, s.value(text).to_string()));
            }
        } else if SHELL_STEPS.contains(&name) && c.receiver.is_none() {
            let script = c.first_string().or_else(|| match c.named("script") {
                Some(Expr::Str(s)) => Some(s),
                _ => None,
            });
            if let Some(s) = script {
                let mut at = s.inner.start;
                for line in s.inner.of(text).split('\n') {
                    if let Some(kind) = shell_marker(line) {
                        found.push((at, kind, short(line)));
                    }
                    at += line.len() + 1;
                }
            }
        } else if name == "build" && c.receiver.is_none() {
            // build job: 'deploy-prod' starts another job, which may deploy.
            found.push((c.span.start, "deploy", short(c.span.of(text))));
        } else if name == "push" && c.receiver.is_some() {
            // docker.image('x').push() / app.push('latest')
            found.push((c.span.start, "publish", short(c.span.of(text))));
        } else if CREDENTIAL_STEPS.contains(&name) {
            let ids = credential_ids(c, text);
            let what = if ids.is_empty() {
                name.to_string()
            } else {
                format!("{name}({})", ids.join(", "))
            };
            found.push((c.span.start, "credentials", what));
        } else if name == "input" && c.receiver.is_none() {
            let msg = c
                .first_string()
                .or_else(|| match c.named("message") {
                    Some(Expr::Str(s)) => Some(s),
                    _ => None,
                })
                .map(|s| s.value(text).to_string());
            found.push((
                c.span.start,
                "input",
                short(&format!("input: {}", msg.unwrap_or_default())),
            ));
        }
    });
    found
        .into_iter()
        .map(|(at, kind, what)| DeployMarker {
            line: parsed.line_col(at).0,
            stage: stages
                .iter()
                .filter(|(span, _)| span.contains(at))
                .min_by_key(|(span, _)| span.end - span.start)
                .map(|(_, n)| n.clone()),
            kind,
            text: what,
        })
        .collect()
}

/// Stage-scoped deployment-effect warning shown before replaying a stage
/// whose steps deploy, publish, bind credentials, or trigger downstream jobs (OT-25.16).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StageDeployWarning {
    pub stage: String,
    /// `high` (deploy/publish on prod or destructive rollout), `medium` (non-prod deploy/credentials), `low` (input).
    pub risk_level: &'static str,
    pub requires_acknowledgement: bool,
    pub effects: Vec<DeployMarker>,
    pub summary: String,
}

/// Review entry for a shared-library script loaded by the replayed build (OT-25.28).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SharedLibraryScriptDiff {
    pub name: String,
    pub changed: bool,
    pub added_lines: usize,
    pub removed_lines: usize,
    pub preview_hunks: Vec<String>,
    pub deploy_markers: Vec<DeployMarker>,
}

/// Group deploy markers by enclosing stage and evaluate replay risk (OT-25.16).
///
/// Jenkins Replay submits the entire pipeline script (not a single isolated stage),
/// so `target_stage` is treated as informational context only and NEVER narrows
/// out deployment, publish, or credential stages that will still execute.
pub fn stage_deploy_warnings(
    markers: &[DeployMarker],
    is_prod: bool,
    target_stage: Option<&str>,
) -> Vec<StageDeployWarning> {
    let mut by_stage: std::collections::BTreeMap<String, Vec<DeployMarker>> =
        std::collections::BTreeMap::new();
    for m in markers {
        let stage_name = m
            .stage
            .clone()
            .unwrap_or_else(|| "Top-level / Pipeline".to_string());
        by_stage.entry(stage_name).or_default().push(m.clone());
    }
    by_stage
        .into_iter()
        .map(|(stage, effects)| {
            let has_deploy_or_publish = effects
                .iter()
                .any(|e| matches!(e.kind, "deploy" | "publish"));
            let has_creds = effects.iter().any(|e| e.kind == "credentials");
            let risk_level = if has_deploy_or_publish && is_prod {
                "high"
            } else if has_deploy_or_publish || has_creds {
                "medium"
            } else {
                "low"
            };
            let requires_acknowledgement = has_deploy_or_publish || (is_prod && has_creds);
            let kinds: Vec<&str> = effects.iter().map(|e| e.kind).collect();
            let scope_note = target_stage
                .map(str::trim)
                .filter(|t| !t.is_empty() && !t.eq_ignore_ascii_case(&stage))
                .map(|t| format!(" (Replay submits the full script, not only \"{t}\")"))
                .unwrap_or_default();
            let summary = format!(
                "Stage \"{stage}\" contains {} external effect(s) ({}){scope_note} — review before replaying.",
                effects.len(),
                kinds.join(", ")
            );
            StageDeployWarning {
                stage,
                risk_level,
                requires_acknowledgement,
                effects,
                summary,
            }
        })
        .collect()
}

/// Ensure every stage requiring acknowledgement in `stage_warnings` was explicitly
/// acknowledged by the caller before Replay submits the script (OT-25.16).
pub fn validate_replay_deploy_acknowledgements(
    stage_warnings: &[StageDeployWarning],
    acknowledged: &[String],
) -> otto_core::Result<()> {
    for w in stage_warnings {
        if w.requires_acknowledgement
            && !acknowledged
                .iter()
                .any(|s| s.trim().eq_ignore_ascii_case(&w.stage))
        {
            return Err(Error::Invalid(format!(
                "{} Acknowledge stage \"{}\" in acknowledge_deploy_stages before replaying.",
                w.summary, w.stage
            )));
        }
    }
    Ok(())
}

/// Diff edited shared-library scripts against the base build's loaded scripts
/// and scan each changed library script for deploy markers (OT-25.28).
pub fn diff_shared_library_scripts(
    base_loaded: &[(String, String)],
    edited: &[(String, String)],
) -> Vec<SharedLibraryScriptDiff> {
    let mut out = Vec::new();
    for (name, base_text) in base_loaded {
        let maybe_edited = edited
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, t)| t.as_str());
        let next_text = maybe_edited.unwrap_or(base_text.as_str());
        let changed = next_text != base_text.as_str();
        let mut added_lines = 0usize;
        let mut removed_lines = 0usize;
        let mut preview_hunks = Vec::new();
        if changed {
            let base_lines: Vec<&str> = base_text.lines().collect();
            let next_lines: Vec<&str> = next_text.lines().collect();
            let max_len = base_lines.len().max(next_lines.len());
            for i in 0..max_len {
                let b = base_lines.get(i).copied();
                let n = next_lines.get(i).copied();
                if b != n {
                    if let Some(old) = b {
                        removed_lines += 1;
                        if preview_hunks.len() < 24 {
                            preview_hunks.push(format!("- L{}: {old}", i + 1));
                        }
                    }
                    if let Some(new_line) = n {
                        added_lines += 1;
                        if preview_hunks.len() < 24 {
                            preview_hunks.push(format!("+ L{}: {new_line}", i + 1));
                        }
                    }
                }
            }
        }
        let mut lib_markers = deploy_markers(next_text);
        for m in &mut lib_markers {
            if m.stage.is_none() {
                m.stage = Some(format!("library:{name}"));
            }
        }
        out.push(SharedLibraryScriptDiff {
            name: name.clone(),
            changed,
            added_lines,
            removed_lines,
            preview_hunks,
            deploy_markers: lib_markers,
        });
    }
    out
}

// ---- preview and replay ----

#[derive(Debug, Deserialize)]
pub struct PreviewReq {
    pub job: String,
    pub number: u64,
    /// The edited script; absent: the base build's own.
    #[serde(default)]
    pub script: Option<String>,
    /// Optional edited shared-library scripts to include in the Replay review (OT-25.28).
    #[serde(default)]
    pub edited_scripts: Vec<(String, String)>,
    /// Optional stage name being replayed to highlight stage-scoped deploy warnings (OT-25.16).
    #[serde(default)]
    pub target_stage: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ReplayPreview {
    /// The controller's user may replay this build.
    pub can_replay: bool,
    /// Why not, with the next step.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The Jenkins user the replay runs as.
    pub user: String,
    /// The script the base build ran (empty without Run/Replay).
    pub base_script: String,
    /// Library scripts Jenkins also loaded.
    pub loaded_scripts: Vec<String>,
    /// Full base source of loaded shared-library scripts for editing/review (OT-25.28).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub loaded_script_sources: Vec<(String, String)>,
    /// Diff & deploy-effect summary of loaded/edited shared-library scripts (OT-25.28).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub loaded_script_diffs: Vec<SharedLibraryScriptDiff>,
    pub markers: Vec<DeployMarker>,
    /// Stage-scoped deployment-effect warnings (OT-25.16).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stage_deploy_warnings: Vec<StageDeployWarning>,
    /// The controller's Declarative linter on the edited script (empty for a
    /// Scripted one, which it cannot check).
    pub lint_errors: Vec<LintError>,
}

fn no_replay_reason(user: &str, job: &str) -> String {
    format!(
        "\"{user}\" may rebuild {job} but not replay it (Run/Replay permission). Ask a Jenkins admin for it, or rebuild instead."
    )
}

/// The Declarative linter's errors (none for a Scripted script).
async fn lint_errors(c: &JenkinsClient, script: &str) -> JResult<Vec<LintError>> {
    if dsl::parse(script).kind() != PipelineKind::Declarative {
        return Ok(Vec::new());
    }
    Ok(pipeline::lint(c, script).await?.errors)
}

async fn preview(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path(id): Path<Id>,
    Json(req): Json<PreviewReq>,
) -> ApiResult<Json<ReplayPreview>> {
    let ctl = controllers::get(&ctx.pool(), &id).await?;
    let c = controllers::client_for(ctx.as_ref(), &ctl).await?;
    let user = c.username().to_string();
    let form = match actions::replay_form(&c, &req.job, req.number).await {
        Ok(f) => f,
        // The replay page is 404 for a user with neither Replay nor Build.
        Err(JenkinsError::NotFound(_)) => actions::ReplayForm {
            can_replay: false,
            main_script: String::new(),
            loaded_scripts: Vec::new(),
        },
        Err(e) => return Err(e.into()),
    };
    let reason = (!form.can_replay).then(|| no_replay_reason(&user, &req.job));
    let script = req.script.as_deref().unwrap_or(&form.main_script);
    let lint = if req.script.is_some() {
        lint_errors(&c, script).await?
    } else {
        Vec::new()
    };
    let loaded_script_diffs =
        diff_shared_library_scripts(&form.loaded_scripts, &req.edited_scripts);
    let mut markers = deploy_markers(script);
    for diff in &loaded_script_diffs {
        if diff.changed {
            markers.extend(diff.deploy_markers.clone());
        }
    }
    let is_prod = ctl.environment == otto_core::domain::Environment::Prod;
    let warnings = stage_deploy_warnings(&markers, is_prod, req.target_stage.as_deref());
    let loaded_names: Vec<String> = form.loaded_scripts.iter().map(|(n, _)| n.clone()).collect();
    Ok(Json(ReplayPreview {
        can_replay: form.can_replay,
        reason,
        user,
        markers,
        stage_deploy_warnings: warnings,
        lint_errors: lint,
        loaded_scripts: loaded_names,
        loaded_script_sources: form.loaded_scripts,
        loaded_script_diffs,
        base_script: form.main_script,
    }))
}

#[derive(Debug, Deserialize)]
pub struct ReplayReq {
    pub job: String,
    /// The build replayed (its parameters and library versions are reused).
    pub number: u64,
    pub script: String,
    #[serde(default)]
    pub confirm_name: Option<String>,
    /// When `Some(false)`, return acceptance immediately with `next_build_number`
    /// so the caller follows the replayed build separately without holding the POST open.
    #[serde(default)]
    pub wait: Option<bool>,
    /// Changed shared-library scripts to include in the Replay submission (OT-25.28).
    #[serde(default)]
    pub edited_scripts: Vec<(String, String)>,
    /// Optional stage targeted for replay (OT-25.16).
    #[serde(default)]
    pub target_stage: Option<String>,
    /// Stage names whose deployment effects the user explicitly acknowledged (OT-25.16).
    #[serde(default)]
    pub acknowledge_deploy_stages: Vec<String>,
}

/// The replayed build: its queue item while it waits, its number once it
/// started (neither when it did not show within the wait).
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct ReplayStarted {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number: Option<u64>,
    /// Earliest build number the accepted replay can receive (from `nextBuildNumber` before POST).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_build_number: Option<u64>,
}

fn has_cause(v: &Value, want: &str, base: u64) -> bool {
    v.get("actions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|a| a.get("causes").and_then(Value::as_array))
        .flatten()
        .any(|c| {
            c.get("originalNumber").and_then(Value::as_u64) == Some(base)
                || c.get("shortDescription").and_then(Value::as_str) == Some(want)
        })
}

/// Find the build "Replayed #base" (number ≥ `next`) or its queue item.
fn replayed_in(builds: &Value, queue: &Value, job: &str, base: u64, next: u64) -> ReplayStarted {
    let want = format!("Replayed #{base}");
    let number = builds
        .get("builds")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|b| {
            b.get("number")
                .and_then(Value::as_u64)
                .is_some_and(|n| n >= next)
        })
        .find(|b| has_cause(b, &want, base))
        .and_then(|b| b.get("number").and_then(Value::as_u64));
    if number.is_some() {
        return ReplayStarted {
            queue_id: None,
            number,
            next_build_number: None,
        };
    }
    let path = job_path(job);
    let queue_id = queue
        .get("items")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|i| {
            i.pointer("/task/url")
                .and_then(Value::as_str)
                .is_some_and(|u| u.ends_with(&path))
        })
        .find(|i| has_cause(i, &want, base))
        .and_then(|i| i.get("id").and_then(Value::as_u64));
    ReplayStarted {
        queue_id,
        number: None,
        next_build_number: None,
    }
}

/// Replay `number` with `script`. `Ok` = Jenkins took it (audit it now);
/// the value is the build number the replay should get at the earliest
/// (the job's `nextBuildNumber` before, for [`follow_replayed`]).
pub async fn post_replay(c: &JenkinsClient, job: &str, number: u64, script: &str) -> JResult<u64> {
    post_replay_with_scripts(c, job, number, script, &[]).await
}

/// Replay `number` with `script` and any edited shared-library scripts (OT-25.28).
pub async fn post_replay_with_scripts(
    c: &JenkinsClient,
    job: &str,
    number: u64,
    script: &str,
    edited_scripts: &[(String, String)],
) -> JResult<u64> {
    let next = c
        .get_json::<Value>(&format!("{}api/json?tree=nextBuildNumber", job_path(job)))
        .await
        .ok()
        .and_then(|v| v.get("nextBuildNumber").and_then(Value::as_u64))
        .unwrap_or(number + 1);
    actions::replay(c, job, number, script, edited_scripts).await?;
    Ok(next)
}

/// Overall wall-clock budget for [`follow_replayed`] so slow upstream reads
/// cannot stretch the wait past ~10 s.
const FOLLOW_DEADLINE: Duration = Duration::from_secs(10);

async fn probe_replayed(
    c: &JenkinsClient,
    job: &str,
    number: u64,
    next: u64,
) -> std::result::Result<ReplayStarted, ()> {
    let builds_path = format!(
        "{}api/json?tree=builds[number,actions[causes[shortDescription,originalNumber]]]{{0,5}}",
        job_path(job)
    );
    let queue_path =
        "queue/api/json?tree=items[id,task[url],actions[causes[shortDescription,originalNumber]]]";
    let (builds, queue) = tokio::join!(
        c.get_json::<Value>(&builds_path),
        c.get_json::<Value>(queue_path),
    );
    let (Ok(builds), Ok(queue)) = (builds, queue) else {
        return Err(());
    };
    Ok(replayed_in(&builds, &queue, job, number, next))
}

/// Look for the replayed build (or its queue item) under a strict 10 s
/// wall-clock deadline. Best effort AFTER the replay ran: a failed read ends
/// the search with nothing found, never an error (one would invite a second,
/// real replay).
pub async fn follow_replayed(
    c: &JenkinsClient,
    job: &str,
    number: u64,
    next: u64,
) -> ReplayStarted {
    let deadline = tokio::time::Instant::now() + FOLLOW_DEADLINE;
    for _ in 0..20 {
        if tokio::time::Instant::now() >= deadline {
            break;
        }
        let found =
            match tokio::time::timeout_at(deadline, probe_replayed(c, job, number, next)).await {
                Ok(Ok(f)) => f,
                Ok(Err(())) | Err(_) => return ReplayStarted::default(),
            };
        if found.queue_id.is_some() || found.number.is_some() {
            return found;
        }
        let remain = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remain.is_zero() {
            break;
        }
        tokio::time::sleep(remain.min(Duration::from_millis(500))).await;
    }
    ReplayStarted::default()
}

#[derive(Deserialize)]
struct FollowQ {
    job: String,
    number: u64,
    next: u64,
}

/// GET …/replay/follow?job=&number=&next= — single non-blocking probe to
/// locate an already-accepted replay's queue item or build number.
async fn follow_once(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path(id): Path<Id>,
    Query(q): Query<FollowQ>,
) -> ApiResult<Json<ReplayStarted>> {
    let ctl = controllers::get(&ctx.pool(), &id).await?;
    let c = controllers::client_for(ctx.as_ref(), &ctl).await?;
    let found = probe_replayed(&c, &q.job, q.number, q.next)
        .await
        .unwrap_or_default();
    Ok(Json(found))
}

async fn run(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<ReplayReq>,
) -> ApiResult<Json<ReplayStarted>> {
    let ctl = controllers::get(&ctx.pool(), &id).await?;
    check_confirm(&ctl, &req.job, "replay", req.confirm_name.as_deref())?;
    let c = controllers::client_for(ctx.as_ref(), &ctl).await?;
    let errors = lint_errors(&c, &req.script).await?;
    if let Some(e) = errors.first() {
        return Err(Error::Invalid(format!(
            "The controller's linter refuses the edited script ({}{}), so nothing was replayed.",
            e.line.map(|l| format!("line {l}: ")).unwrap_or_default(),
            e.message
        ))
        .into());
    }
    let mut markers = deploy_markers(&req.script);
    for (name, body) in &req.edited_scripts {
        let mut lib_markers = deploy_markers(body);
        for m in &mut lib_markers {
            if m.stage.is_none() {
                m.stage = Some(format!("library:{name}"));
            }
        }
        markers.extend(lib_markers);
    }
    let is_prod = ctl.environment == otto_core::domain::Environment::Prod;
    let stage_warnings = stage_deploy_warnings(&markers, is_prod, req.target_stage.as_deref());
    validate_replay_deploy_acknowledgements(&stage_warnings, &req.acknowledge_deploy_stages)?;
    let next = post_replay_with_scripts(&c, &req.job, req.number, &req.script, &req.edited_scripts)
        .await?;
    // Jenkins replayed: the audit row comes first, whatever the reads after it do.
    audit(
        ctx.as_ref(),
        &user,
        "replay",
        &ctl.id,
        json!({
            "job": req.job,
            "base": req.number,
            "script_bytes": req.script.len(),
            "edited_libraries": req.edited_scripts.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(),
            "markers": markers.iter().map(|m| format!("{} line {}", m.kind, m.line)).collect::<Vec<_>>(),
        }),
    )
    .await;
    if req.wait == Some(false) {
        return Ok(Json(ReplayStarted {
            queue_id: None,
            number: None,
            next_build_number: Some(next),
        }));
    }
    let mut started = follow_replayed(&c, &req.job, req.number, next).await;
    started.next_build_number = Some(next);
    Ok(Json(started))
}

#[cfg(test)]
mod tests;
