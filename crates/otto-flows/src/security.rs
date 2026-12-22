//! Security Review with live targets (docs/design/security-review-flow.md §d):
//! the run's set-up, the daemon host the server implements (otto-flows keeps
//! no otto-security dependency), the lanes' records, the report a run exports
//! and the run-scoped routes agents and the Review tab call.

use std::fmt::Write as _;
use std::sync::Arc;

use axum::{
    Extension, Json, Router,
    extract::{Path, Query, State},
    http::header,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use otto_core::{
    Error, Id, Result,
    auth::{AuthContext, AuthUser},
    cancel_signal::CancelSignal,
    domain::WorkspaceRole,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::api::{ApiResult, FlowsCtx, run_access};
use crate::service::FlowsService;
use crate::types::*;

/// The preset a security set-up belongs to ("Security Review", `/security`).
pub const PRESET: &str = "security-audit";
/// The step between the scan and the triage when a run has a set-up.
pub const PENTEST_STEP: &str = "pentest";
/// The lanes (pentest-checklist.md §4) by key, as the wizard names them.
pub const LANES: [(&str, &str); 6] = [
    ("access_control", "L1 Access control"),
    ("auth_session", "L2 Authentication & session"),
    ("injection", "L3 Injection"),
    ("server_side", "L4 Server-side & files"),
    ("exposure", "L5 Exposure & configuration"),
    ("business_logic", "L6 Business logic & races"),
];
/// The deterministic checks the person may pick.
pub const CHECKS: [&str; 7] = ["sast", "deps", "secrets", "iac", "dast", "nuclei", "zap"];

/// Run-level checkpoints the summary and the export read.
pub(crate) const JOB_KEY: &str = "security:job";
pub(crate) const LANES_KEY: &str = "security:lanes";
pub(crate) const TRIAGE_KEY: &str = "security:triage";

/// `FlowPresetConfig.security`: the wizard's set-up (`config_override.security`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SecurityRunConfig {
    pub checks: Vec<String>,
    pub lanes: Vec<String>,
    pub targets: Vec<SecurityRunTarget>,
    /// Repository roots for the source checks; empty = the flow folder.
    pub repos: Vec<String>,
    /// `false` = report only: the fix tail is off and the run is read-only.
    pub fix: bool,
    /// The authorization context every agent prompt carries, written at
    /// start from the stored confirmations, never from the request.
    pub authorization: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SecurityRunTarget {
    pub target_id: String,
    /// Profile ids; `None` = unauthenticated.
    pub primary: Option<String>,
    pub secondary: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Confirmed,
    Questionable,
    Dismissed,
}

/// A finding of the daemon's checks, with the verdict its rule allows
/// ("confirmed by Otto") and its meta (severity, CWE, target, request ids).
#[derive(Deserialize)]
pub struct JobFinding {
    pub finding: ReportFlowFindingReq,
    pub verdict: Option<Verdict>,
    pub meta: Map<String, Value>,
}

/// What the deterministic job returns.
#[derive(Default, Deserialize)]
#[serde(default)]
pub struct ScanReport {
    pub findings: Vec<JobFinding>,
    /// One line per check: ran, skipped and why (the report's Coverage).
    pub notes: Vec<String>,
    /// Files agents read instead of re-deriving (routes per target, …):
    /// name → items, each with a `title`.
    pub context: Vec<(String, Vec<Value>)>,
}

/// The daemon side, implemented by the server over otto-security.
#[async_trait::async_trait]
pub trait SecurityHost: Send + Sync + 'static {
    /// Check that every target is in `workspace`, confirmed and unexpired and
    /// its accounts belong to it, and return the authorization context and
    /// the targets' repositories (checked against the person's workspaces
    /// when each target was saved).
    async fn admit(&self, workspace: &Id, cfg: &SecurityRunConfig)
    -> Result<(String, Vec<String>)>;
    /// The deterministic checks (D1–D10) for the run's set-up. Until a host
    /// has them, the scan notes that none ran.
    async fn scan(
        &self,
        _run: &ThreadFlowRun,
        cfg: &SecurityRunConfig,
        _cancel: &CancelSignal,
    ) -> Result<ScanReport> {
        let ran = cfg.targets.is_empty() && cfg.checks.is_empty();
        let notes =
            (!ran).then(|| "Otto's deterministic checks are not in this build; none ran.".into());
        Ok(ScanReport {
            notes: notes.into_iter().collect(),
            ..ScanReport::default()
        })
    }
    /// `otto.security_run_cases`: `caller` is a thread of `run`. Until a
    /// host has them, cases are refused (409).
    async fn run_cases(
        &self,
        _run: &ThreadFlowRun,
        _cfg: &SecurityRunConfig,
        _caller: &Id,
        _cases: Value,
    ) -> Result<Value> {
        Err(Error::Conflict(
            "Test cases are not in this build of Otto.".into(),
        ))
    }
    /// The run's targets for the agents' context file: names, URLs,
    /// repositories, methods, excluded paths, account names and roles. Never
    /// a credential.
    async fn targets(&self, run: &ThreadFlowRun, cfg: &SecurityRunConfig) -> Result<Value>;
    /// One redacted request record of the run's log.
    async fn request(&self, run: &Id, request_id: &str) -> Result<Value>;
}

/// What every agent of a run with targets is told after the authorization
/// context (docs/design/security-review-flow.md §d).
pub(crate) const RULES: &str = "Describe test cases for otto.security_run_cases; do not write scripts or tools that send requests. Stay inside the listed targets and paths. No denial of service, brute force, request smuggling, or guessing credentials.";

/// An agent's verdict word, any case; anything else is no verdict.
pub(crate) fn lenient_verdict<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<Verdict>, D::Error> {
    let raw = Option::<Value>::deserialize(d)?;
    Ok(raw
        .as_ref()
        .and_then(Value::as_str)
        .and_then(|s| serde_json::from_value(json!(s.trim().to_ascii_lowercase())).ok()))
}

/// The triage of an unverified finding: the skeptic's `status` and
/// `verdict`, over the daemon's own verdict, which stands unless the skeptic
/// dismisses it. Confirmed is verified, dismissed refuted, questionable stays
/// unverified.
pub(crate) fn triaged(
    daemon: Option<Verdict>,
    status: FindingStatus,
    said: Option<Verdict>,
) -> (FindingStatus, Verdict) {
    let verdict = if status == FindingStatus::Refuted || said == Some(Verdict::Dismissed) {
        Verdict::Dismissed
    } else if daemon == Some(Verdict::Confirmed) {
        Verdict::Confirmed
    } else {
        said.unwrap_or(Verdict::Confirmed)
    };
    let status = match verdict {
        Verdict::Confirmed => FindingStatus::Verified,
        Verdict::Dismissed => FindingStatus::Refuted,
        Verdict::Questionable => FindingStatus::Unverified,
    };
    (status, verdict)
}

/// The set-up of `run` when it tests live targets.
pub(crate) fn live(config: &FlowPresetConfig) -> Option<&SecurityRunConfig> {
    config.security.as_ref().filter(|s| !s.targets.is_empty())
}

/// Check a start's set-up and shape the run: the pentest step after the
/// scan, and a report-only run reads only.
pub(crate) async fn admit(
    service: &FlowsService,
    workspace: &Id,
    preset: &str,
    config: &mut FlowPresetConfig,
    person: bool,
    reach: &crate::api::Reach<'_>,
) -> Result<()> {
    let Some(sec) = config.security.as_mut() else {
        return Ok(());
    };
    if preset != PRESET {
        return Err(Error::Invalid(
            "a security set-up belongs to the Security Review preset".into(),
        ));
    }
    if let Some(bad) = (sec.lanes.iter()).find(|l| !LANES.iter().any(|(k, _)| k == l)) {
        return Err(Error::Invalid(format!("unknown security lane {bad}")));
    }
    if let Some(bad) = sec.checks.iter().find(|c| !CHECKS.contains(&c.as_str())) {
        return Err(Error::Invalid(format!("unknown security check {bad}")));
    }
    sec.authorization.clear();
    if sec.targets.is_empty() {
        // Lanes describe cases for live targets; without one there is none.
        sec.lanes.clear();
    } else if !person {
        return Err(Error::Forbidden(
            "only a signed-in person can start a security review against live targets".into(),
        ));
    }
    let host = service.security_host()?;
    let mut target_repos = Vec::new();
    if !sec.targets.is_empty() {
        (sec.authorization, target_repos) = host.admit(workspace, sec).await?;
    }
    // The source checks read these folders: where the run itself may work, or
    // a target's repository, which may be in another of the person's workspaces.
    for repo in &mut sec.repos {
        if !target_repos.contains(repo) {
            *repo = crate::api::checkout_scope(&service.store.pool, workspace, repo, reach).await?;
        }
    }
    let (fix, pentest) = (sec.fix, !sec.targets.is_empty());
    if pentest && !config.steps.iter().any(|s| s.key == PENTEST_STEP) {
        let at = (config.steps.iter())
            .position(|s| s.key == "security_scan")
            .map_or(0, |i| i + 1);
        config.steps.insert(
            at,
            FlowStepSpec {
                key: PENTEST_STEP.into(),
                title: "Pentest".into(),
                kind: StepKind::Scan,
                enabled: true,
                skippable: true,
                delegate_to_ai: false,
                multi_model: false,
                budget_secs: 0,
                description: "One agent per lane reads the code and describes test cases; Otto sends every request.".into(),
            },
        );
    }
    if !fix {
        config.read_only = true;
        for step in &mut config.steps {
            use StepKind::*;
            if matches!(
                step.kind,
                TaskList | Implement | VerifyGate | TaskReview | FullReview | FixLoop
            ) {
                step.enabled = false;
            }
        }
    }
    Ok(())
}

/// A lane's outcome (the Review tab's lane states and the Coverage section).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LaneState {
    pub lane: String,
    /// `done`, `declined` or `failed`.
    pub state: String,
    pub provider: String,
    pub model: Option<String>,
    pub reason: String,
    pub findings: usize,
}

impl LaneState {
    /// "declined by codex/gpt-5: reason".
    pub(crate) fn line(&self) -> String {
        let title = LANES
            .iter()
            .find(|(k, _)| *k == self.lane)
            .map_or(self.lane.as_str(), |(_, t)| t);
        let by = match &self.model {
            Some(model) => format!("{}/{model}", self.provider),
            None => self.provider.clone(),
        };
        match self.state.as_str() {
            "done" => format!("{title}: done by {by}, {} finding(s)", self.findings),
            state => format!("{title}: {state} by {by}: {}", self.reason),
        }
    }
}

/// The run's Coverage: the job's notes, each lane, the triage.
#[derive(Default)]
pub(crate) struct Coverage {
    pub checks: Vec<String>,
    pub lanes: Vec<LaneState>,
    pub triage: Option<String>,
}

pub(crate) async fn coverage(service: &FlowsService, run: &str) -> Result<Coverage> {
    let store = &service.store;
    let (checks, lanes, triage) = (
        store.checkpoint(run, JOB_KEY).await?,
        store.checkpoint(run, LANES_KEY).await?,
        store.checkpoint(run, TRIAGE_KEY).await?,
    );
    Ok(Coverage {
        checks: checks
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default(),
        lanes: lanes
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default(),
        triage: triage.and_then(|v| v.as_str().map(str::to_string)),
    })
}

fn meta_str<'a>(f: &'a ThreadFlowFinding, key: &str) -> Option<&'a str> {
    f.meta
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

fn request_ids(f: &ThreadFlowFinding) -> Vec<&str> {
    (f.meta.get("request_ids").and_then(Value::as_array))
        .map(|ids| ids.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

fn reported(f: &ThreadFlowFinding) -> bool {
    f.duplicate_of.is_none() && f.lens.starts_with("security")
}

fn verdict_of(f: &ThreadFlowFinding) -> &'static str {
    match f.verdict {
        Some(Verdict::Confirmed) => "confirmed",
        Some(Verdict::Questionable) => "questionable",
        Some(Verdict::Dismissed) => "dismissed",
        None => "not reviewed by an agent",
    }
}

/// The security section of the summary, built from the records alone, so
/// the report stands when every agent declined.
pub(crate) fn report_markdown(snap: &FlowRunSnapshot, cov: &Coverage) -> String {
    let mut md = String::from("## Security review\n");
    let findings: Vec<_> = snap.findings.iter().filter(|f| reported(f)).collect();
    let count = |v: Option<Verdict>| findings.iter().filter(|f| f.verdict == v).count();
    let _ = writeln!(
        md,
        "{} finding(s): {} confirmed, {} questionable, {} dismissed, {} not reviewed by an agent.",
        findings.len(),
        count(Some(Verdict::Confirmed)),
        count(Some(Verdict::Questionable)),
        count(Some(Verdict::Dismissed)),
        count(None),
    );
    for (title, verdict) in [
        ("Confirmed", Some(Verdict::Confirmed)),
        ("Questionable (open proof gap)", Some(Verdict::Questionable)),
        ("Not reviewed by an agent", None),
        ("Dismissed", Some(Verdict::Dismissed)),
    ] {
        let rows: Vec<_> = findings.iter().filter(|f| f.verdict == verdict).collect();
        if rows.is_empty() {
            continue;
        }
        let _ = writeln!(md, "\n### {title}");
        for f in rows {
            let severity = meta_str(f, "severity").map_or_else(
                || {
                    serde_json::to_value(f.severity)
                        .unwrap_or_default()
                        .as_str()
                        .unwrap_or_default()
                        .to_string()
                },
                str::to_string,
            );
            let at = match (f.file_path.as_str(), f.line_start, meta_str(f, "target")) {
                ("", _, Some(target)) => format!(" ({target})"),
                ("", _, None) => String::new(),
                (path, Some(line), _) => format!(" ({path}:{line})"),
                (path, None, _) => format!(" ({path})"),
            };
            let _ = write!(md, "- **{severity}** {}{at}: {}", f.title, f.claim);
            let ids = request_ids(f);
            if !ids.is_empty() {
                let _ = write!(md, " Requests: {}.", ids.join(", "));
            }
            if let Some(note) = f.verifier_note.as_deref().filter(|n| !n.is_empty()) {
                let _ = write!(md, " Triage: {note}");
            }
            md.push('\n');
        }
    }
    md.push_str("\n## Coverage\n");
    for line in &cov.checks {
        let _ = writeln!(md, "- {line}");
    }
    for lane in &cov.lanes {
        let _ = writeln!(md, "- {}", lane.line());
    }
    if let Some(triage) = &cov.triage {
        let _ = writeln!(md, "- Triage: {triage}");
    }
    if cov.checks.is_empty() && cov.lanes.is_empty() && cov.triage.is_none() {
        md.push_str("- Nothing ran.\n");
    }
    md
}

/// The run's findings as SARIF 2.1.0 (dismissed ones as suppressed results).
pub(crate) fn sarif(snap: &FlowRunSnapshot) -> Value {
    let results: Vec<Value> = (snap.findings.iter().filter(|f| reported(f)))
        .map(|f| {
            let level = match (meta_str(f, "severity"), f.severity) {
                (Some("critical" | "high"), _) | (None, Severity::Blocker | Severity::Major) => {
                    "error"
                }
                (Some("medium"), _) | (None, Severity::Minor) => "warning",
                _ => "note",
            };
            let mut item = json!({
                "ruleId": meta_str(f, "engine").unwrap_or(&f.lens),
                "level": level,
                "message": {"text": format!("{}: {}", f.title, f.claim)},
                "partialFingerprints": {"otto/v1": meta_str(f, "fingerprint").unwrap_or(&f.fingerprint)},
                "properties": {
                    "verdict": verdict_of(f), "status": f.status, "evidence": f.evidence,
                    "target": meta_str(f, "target"), "request_ids": request_ids(f),
                    "cwe": meta_str(f, "cwe"), "cve": meta_str(f, "cve"),
                },
            });
            if !f.file_path.is_empty() {
                let mut location = json!({"artifactLocation": {"uri": f.file_path.trim_start_matches("./")}});
                if let Some(line) = f.line_start.filter(|l| *l > 0) {
                    location["region"] = json!({"startLine": line});
                }
                item["locations"] = json!([{"physicalLocation": location}]);
            }
            if f.verdict == Some(Verdict::Dismissed) {
                item["suppressions"] = json!([{"kind": "external",
                    "justification": f.verifier_note.clone().unwrap_or_default()}]);
            }
            item
        })
        .collect();
    json!({
        "version": "2.1.0",
        "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
        "runs": [{"tool": {"driver": {"name": "Otto Security Review"}}, "results": results}],
    })
}

/// A thread (root or worker) of `run`.
async fn thread_of(service: &FlowsService, snap: &FlowRunSnapshot, session: &Id) -> bool {
    snap.run.root_session_id.as_ref() == Some(session)
        || snap
            .agents
            .iter()
            .any(|a| a.session_id.as_ref() == Some(session))
        || service.executor.flow_run_of(session).await.as_ref() == Some(&snap.run.id)
}

/// The run's live set-up, for an agent of that run or a person.
async fn scoped(
    ctx: &dyn FlowsCtx,
    user: &otto_core::domain::User,
    auth: Option<&AuthContext>,
    run: &Id,
    thread_only: bool,
) -> Result<(FlowRunSnapshot, SecurityRunConfig)> {
    run_access(ctx, user, auth, run, WorkspaceRole::Editor).await?;
    let service = ctx.flows();
    let snap = service.store.snapshot(run).await?;
    // An internal MCP credential is a session's like an API token is.
    let session = auth.and_then(|a| a.managed_session_id.as_ref().or(a.mcp_session_id.as_ref()));
    let ours = match session {
        Some(session) => thread_of(service, &snap, session).await,
        None => !thread_only,
    };
    if !ours {
        return Err(Error::Forbidden(
            "only a thread of this Security Review may use its targets".into(),
        ));
    }
    let cfg = live(&snap.run.config)
        .cloned()
        .ok_or_else(|| Error::Conflict("this flow has no security targets".into()))?;
    Ok((snap, cfg))
}

#[derive(Deserialize)]
struct CasesReq {
    cases: Value,
}

async fn run_cases(
    State(ctx): State<Arc<dyn FlowsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path(run): Path<Id>,
    Json(req): Json<CasesReq>,
) -> ApiResult<Json<Value>> {
    let auth = auth.as_deref();
    let (snap, cfg) = scoped(&*ctx, &user, auth, &run, true).await?;
    if snap.run.status != RunStatus::Running {
        return Err(Error::Conflict("the Security Review is not running".into()).into());
    }
    let session = auth
        .and_then(|a| a.managed_session_id.as_ref())
        .ok_or_else(|| {
            Error::Forbidden("only a thread of this Security Review runs cases".into())
        })?;
    let host = ctx.flows().security_host()?;
    Ok(Json(
        host.run_cases(&snap.run, &cfg, session, req.cases).await?,
    ))
}

async fn request(
    State(ctx): State<Arc<dyn FlowsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path((run, request_id)): Path<(Id, String)>,
) -> ApiResult<Json<Value>> {
    scoped(&*ctx, &user, auth.as_deref(), &run, false).await?;
    let host = ctx.flows().security_host()?;
    Ok(Json(host.request(&run, &request_id).await?))
}

#[derive(Deserialize)]
struct ReportQuery {
    format: Option<String>,
}

async fn report(
    State(ctx): State<Arc<dyn FlowsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path(run): Path<Id>,
    Query(q): Query<ReportQuery>,
) -> ApiResult<Response> {
    run_access(&*ctx, &user, auth.as_deref(), &run, WorkspaceRole::Editor).await?;
    let service = ctx.flows();
    let snap = service.store.snapshot(&run).await?;
    if snap.run.config.security.is_none() {
        return Err(Error::Conflict("this flow is not a Security Review".into()).into());
    }
    let cov = coverage(service, &run).await?;
    let (mime, body) = match q.format.as_deref().unwrap_or("sarif") {
        "sarif" => ("application/sarif+json", sarif(&snap).to_string()),
        "markdown" => ("text/markdown; charset=utf-8", report_markdown(&snap, &cov)),
        "json" => {
            let findings: Vec<_> = snap.findings.iter().filter(|f| reported(f)).collect();
            let body = json!({"run_id": run, "title": snap.run.title, "findings": findings,
                "coverage": {"checks": cov.checks, "lanes": cov.lanes, "triage": cov.triage}});
            ("application/json", body.to_string())
        }
        other => return Err(Error::Invalid(format!("unknown report format {other}")).into()),
    };
    Ok(([(header::CONTENT_TYPE, mime)], body).into_response())
}

pub(crate) fn router() -> Router<Arc<dyn FlowsCtx>> {
    Router::new()
        .route(
            "/thread-flows/runs/{run_id}/security/cases",
            post(run_cases),
        )
        .route(
            "/thread-flows/runs/{run_id}/security/requests/{request_id}",
            get(request),
        )
        .route("/thread-flows/runs/{run_id}/security/report", get(report))
}
