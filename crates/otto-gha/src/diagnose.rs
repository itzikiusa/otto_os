//! Evidence-backed failure investigation for GitHub Actions (OT-25.26):
//! builds a bounded, redacted, immutable failure evidence packet for one job
//! of a workflow run, pinned to its exact `head_sha` revision.
//!
//! `GET /gha/connections/{id}/diagnose?repo=&run_id=&job_id=&attempt=` (View).
//! Strictly read-only: performs only GET reads against GitHub, never mutates
//! the local checkout, never triggers workflows, and never publishes PRs.

use std::path::Path;
use std::sync::Arc;

use axum::extract::{Path as AxumPath, Query, State};
use axum::{Extension, Json};
use otto_core::auth::AuthUser;
use otto_core::redact::redact_data_text;
use otto_core::{Error, Id, Result};
use otto_jenkins::diagnose::{
    evidence_digest, extract_failed_command, tail_bytes, DIAGNOSE_LOG_LINES,
};
use otto_jenkins::http::ApiResult;
use otto_jenkins::joblog::parse::{split_ts, strip_ansi};
use otto_jenkins::joblog::read as log_read;
use otto_jenkins::joblog::routes::LogSource;
use otto_jenkins::joblog::{BlockStatus, Kind, Outline, StageStatus};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::client::Gh;
use crate::http::{file_at_commit, jobs_of, open_repo, resolve_run_attempt};
use crate::runs::{self, Job, Step};
use crate::GhaCtx;

/// Max bytes of redacted job/step log included in an evidence packet.
pub const DIAGNOSE_LOG_BYTES: usize = 64 * 1024;
/// Max bytes of the pinned workflow definition included in an evidence packet.
pub const DIAGNOSE_WORKFLOW_BYTES: usize = 64 * 1024;
/// Max check-run annotations fetched for the target job.
pub const DIAGNOSE_MAX_ANNOTATIONS: usize = 50;

#[derive(Debug, Default, Deserialize)]
pub struct DiagnoseQ {
    pub repo: Option<String>,
    pub run_id: Option<i64>,
    pub job_id: Option<i64>,
    pub attempt: Option<i64>,
}

/// One redacted check-run annotation bound to the target job.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GhaDiagnoseAnnotation {
    pub level: String,
    pub path: String,
    pub start_line: i64,
    pub end_line: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_details: Option<String>,
}

/// Explicit read-only guardrails carried with the evidence packet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InvestigationGuard {
    pub mode: &'static str,
    pub allow_checkout_mutation: bool,
    pub allow_pr_publish: bool,
    pub requires_approval_for_repro: bool,
}

impl Default for InvestigationGuard {
    fn default() -> Self {
        Self {
            mode: "read_only",
            allow_checkout_mutation: false,
            allow_pr_publish: false,
            requires_approval_for_repro: true,
        }
    }
}

/// Immutable, bounded, redacted evidence packet for one GitHub Actions job.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GhaDiagnoseContext {
    pub provider: &'static str,
    /// Deterministic SHA-256 hex digest over the canonical redacted packet.
    pub packet_digest: String,
    pub repo: String,
    pub remote: String,
    pub workflow_id: i64,
    pub workflow_name: String,
    pub workflow_path: String,
    pub run_id: i64,
    pub run_number: i64,
    pub run_attempt: i64,
    pub event: String,
    pub display_title: String,
    pub head_sha: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head_branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    pub job_id: i64,
    pub job_name: String,
    pub job_status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job_conclusion: Option<String>,
    pub job_html_url: String,
    pub runner_labels: Vec<String>,
    /// One line per step: `Run cargo test: failure (2.0 s)`.
    pub steps: Vec<String>,
    /// First failing step of the job, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed_step: Option<String>,
    /// Failing command extracted from the failing step's shell block / log.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed_command: Option<String>,
    /// Bounded, ANSI-free, redacted log excerpt.
    pub log: String,
    /// `step`, `job`, or `pending`.
    pub log_source: &'static str,
    /// Earlier lines omitted before `log`.
    pub log_lines_dropped: usize,
    pub annotations: Vec<GhaDiagnoseAnnotation>,
    pub annotations_truncated: bool,
    /// Workflow definition at `head_sha`, bounded and redacted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_excerpt: Option<String>,
    pub workflow_truncated: bool,
    /// Total secret matches replaced across every text field.
    pub redacted: usize,
    pub guard: InvestigationGuard,
}

pub fn is_failed_conclusion(conclusion: Option<&str>) -> bool {
    matches!(
        conclusion,
        Some("failure" | "timed_out" | "startup_failure")
    )
}

/// Select the requested job (strictly by `job_id`, never silently falling back
/// to another job), or when omitted the first failed job, else first completed
/// job, else first job in the attempt.
pub fn pick_target_job(jobs: &[Job], requested_job_id: Option<i64>) -> Result<&Job> {
    if let Some(id) = requested_job_id {
        return jobs.iter().find(|j| j.id == id).ok_or_else(|| {
            Error::NotFound(format!("Job {id} was not found in this run attempt."))
        });
    }
    jobs.iter()
        .find(|j| is_failed_conclusion(j.conclusion.as_deref()))
        .or_else(|| jobs.iter().find(|j| j.status == "completed"))
        .or_else(|| jobs.first())
        .ok_or_else(|| Error::NotFound("This workflow run attempt has no jobs.".into()))
}

/// The first step whose conclusion indicates failure.
pub fn pick_failed_step(steps: &[Step]) -> Option<&Step> {
    steps
        .iter()
        .find(|s| is_failed_conclusion(s.conclusion.as_deref()))
}

fn duration_text(ms: Option<i64>) -> String {
    let Some(ms) = ms else {
        return String::new();
    };
    if ms < 60_000 {
        format!(" ({:.1} s)", ms.max(0) as f64 / 1000.0)
    } else {
        format!(" ({} min {} s)", ms / 60_000, (ms % 60_000) / 1000)
    }
}

pub fn format_step_lines(steps: &[Step]) -> Vec<String> {
    let mut ordered: Vec<&Step> = steps.iter().collect();
    ordered.sort_by_key(|s| s.number);
    ordered
        .into_iter()
        .map(|s| {
            let state = s.conclusion.as_deref().unwrap_or(s.status.as_str());
            format!("{}: {}{}", s.name, state, duration_text(s.duration_ms))
        })
        .collect()
}

/// Cap workflow YAML cleanly at [`DIAGNOSE_WORKFLOW_BYTES`] on a line boundary.
pub fn cap_workflow_excerpt(raw: &str) -> (String, bool) {
    if raw.len() <= DIAGNOSE_WORKFLOW_BYTES {
        return (raw.to_string(), false);
    }
    let cut = raw.floor_char_boundary(DIAGNOSE_WORKFLOW_BYTES);
    let end = raw[..cut].rfind('\n').unwrap_or(cut);
    (raw[..end].to_string(), true)
}

/// Extract a bounded, ANSI-free tail excerpt and failing command from a parsed
/// job log on disk.
pub fn extract_log_excerpt(
    log_path: &Path,
    outline: &Outline,
    failed_step: Option<&str>,
) -> std::io::Result<(String, &'static str, usize, Option<String>)> {
    let target_stage = failed_step
        .and_then(|name| {
            outline
                .stages
                .iter()
                .find(|s| s.id > 0 && s.name == name && s.status == StageStatus::Failed)
                .or_else(|| outline.stages.iter().find(|s| s.id > 0 && s.name == name))
        })
        .or_else(|| {
            outline
                .stages
                .iter()
                .find(|s| s.id > 0 && s.status == StageStatus::Failed)
        })
        .or_else(|| outline.stages.first());

    let Some(stage) = target_stage else {
        return Ok((String::new(), "job", 0, None));
    };

    let source = if stage.id > 0 { "step" } else { "job" };
    let start = stage.lines[0];
    let end = stage.lines[1].min(outline.lines);
    let max_lines = DIAGNOSE_LOG_LINES as u32;
    let from = if end.saturating_sub(start) > max_lines {
        end - max_lines
    } else {
        start
    };
    let dropped = from.saturating_sub(start) as usize;

    let mut lines = Vec::with_capacity(end.saturating_sub(from) as usize);
    log_read::each(log_path, outline, from, end, |_, raw| {
        let text = String::from_utf8_lossy(raw);
        let (_, body) = split_ts(&text);
        lines.push(strip_ansi(body).into_owned());
        true
    })?;

    let joined = lines.join("\n");
    let bounded = tail_bytes(&joined, DIAGNOSE_LOG_BYTES).to_string();

    // Prefer the failed shell block's explicit command from the parsed outline,
    // then any shell block in the target stage, else fall back to log parsing.
    let stage_blocks = outline.stage_blocks(stage.id);
    let failed_command = stage_blocks
        .iter()
        .find(|b| b.kind == Kind::Shell && b.status == BlockStatus::Failed)
        .or_else(|| stage_blocks.iter().find(|b| b.kind == Kind::Shell))
        .and_then(|b| {
            b.fields
                .get("command")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .map(str::to_string)
        })
        .or_else(|| extract_failed_command(&bounded));

    Ok((bounded, source, dropped, failed_command))
}

fn parse_annotations(v: &Value) -> (Vec<GhaDiagnoseAnnotation>, bool) {
    let notes = v.as_array().map_or(&[][..], Vec::as_slice);
    let truncated = notes.len() > DIAGNOSE_MAX_ANNOTATIONS;
    fn s<'a>(a: &'a Value, k: &str) -> &'a str {
        a.get(k).and_then(Value::as_str).unwrap_or_default()
    }
    let mut out: Vec<GhaDiagnoseAnnotation> = notes
        .iter()
        .take(DIAGNOSE_MAX_ANNOTATIONS)
        .map(|a| GhaDiagnoseAnnotation {
            level: s(a, "annotation_level").to_string(),
            path: s(a, "path").to_string(),
            start_line: a.get("start_line").and_then(Value::as_i64).unwrap_or(0),
            end_line: a.get("end_line").and_then(Value::as_i64).unwrap_or(0),
            title: {
                let t = s(a, "title");
                (!t.is_empty()).then(|| t.to_string())
            },
            message: s(a, "message").to_string(),
            raw_details: {
                let d = s(a, "raw_details");
                (!d.is_empty()).then(|| d.to_string())
            },
        })
        .collect();
    out.sort_by_key(|a| match a.level.as_str() {
        "failure" => 0,
        "warning" => 1,
        _ => 2,
    });
    (out, truncated)
}

fn compute_gha_digest(ctx: &GhaDiagnoseContext) -> String {
    let wf_id = ctx.workflow_id.to_string();
    let run_id = ctx.run_id.to_string();
    let run_number = ctx.run_number.to_string();
    let run_attempt = ctx.run_attempt.to_string();
    let job_id = ctx.job_id.to_string();
    let dropped = ctx.log_lines_dropped.to_string();
    let annotations = ctx
        .annotations
        .iter()
        .map(|a| {
            format!(
                "{}:{}:{}:{}:{}",
                a.level,
                a.path,
                a.start_line,
                a.title.as_deref().unwrap_or(""),
                a.message
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let steps = ctx.steps.join("\n");
    let fields: Vec<(&str, &str)> = vec![
        ("provider", ctx.provider),
        ("repo", ctx.repo.as_str()),
        ("workflow_id", wf_id.as_str()),
        ("workflow_path", ctx.workflow_path.as_str()),
        ("run_id", run_id.as_str()),
        ("run_number", run_number.as_str()),
        ("run_attempt", run_attempt.as_str()),
        ("head_sha", ctx.head_sha.as_str()),
        ("head_branch", ctx.head_branch.as_deref().unwrap_or("")),
        ("job_id", job_id.as_str()),
        ("job_name", ctx.job_name.as_str()),
        (
            "job_conclusion",
            ctx.job_conclusion.as_deref().unwrap_or(""),
        ),
        ("failed_step", ctx.failed_step.as_deref().unwrap_or("")),
        (
            "failed_command",
            ctx.failed_command.as_deref().unwrap_or(""),
        ),
        ("log_source", ctx.log_source),
        ("log_lines_dropped", dropped.as_str()),
        ("log", ctx.log.as_str()),
        ("steps", steps.as_str()),
        ("annotations", annotations.as_str()),
        (
            "workflow_excerpt",
            ctx.workflow_excerpt.as_deref().unwrap_or(""),
        ),
    ];
    evidence_digest(&fields)
}

/// Pass every text field through `redact_data_text`, count replacements, and
/// bind `packet_digest` to the redacted evidence packet.
pub fn redact_context(mut ctx: GhaDiagnoseContext) -> GhaDiagnoseContext {
    let mut n = 0usize;
    let mut clean = |s: &mut String| {
        let r = redact_data_text(s);
        n = r.hits.iter().fold(n, |acc, h| acc.saturating_add(h.count));
        *s = r.value;
    };
    clean(&mut ctx.repo);
    clean(&mut ctx.remote);
    clean(&mut ctx.workflow_name);
    clean(&mut ctx.workflow_path);
    clean(&mut ctx.event);
    clean(&mut ctx.display_title);
    clean(&mut ctx.head_sha);
    ctx.head_branch.iter_mut().for_each(&mut clean);
    ctx.actor.iter_mut().for_each(&mut clean);
    clean(&mut ctx.job_name);
    clean(&mut ctx.job_status);
    ctx.job_conclusion.iter_mut().for_each(&mut clean);
    clean(&mut ctx.job_html_url);
    ctx.runner_labels.iter_mut().for_each(&mut clean);
    ctx.steps.iter_mut().for_each(&mut clean);
    ctx.failed_step.iter_mut().for_each(&mut clean);
    ctx.failed_command.iter_mut().for_each(&mut clean);
    clean(&mut ctx.log);
    for a in &mut ctx.annotations {
        clean(&mut a.level);
        clean(&mut a.path);
        a.title.iter_mut().for_each(&mut clean);
        clean(&mut a.message);
        a.raw_details.iter_mut().for_each(&mut clean);
    }
    ctx.workflow_excerpt.iter_mut().for_each(&mut clean);
    ctx.redacted = n;
    ctx.packet_digest = compute_gha_digest(&ctx);
    ctx
}

async fn fetch_job_annotations(
    gh: &Gh,
    repo: &str,
    job_id: i64,
) -> (Vec<GhaDiagnoseAnnotation>, bool) {
    match gh
        .get(
            &format!("repos/{repo}/check-runs/{job_id}/annotations"),
            &[("per_page", (DIAGNOSE_MAX_ANNOTATIONS + 1).to_string())],
        )
        .await
    {
        Ok(v) => parse_annotations(&v),
        Err(_) => (Vec::new(), true),
    }
}

/// `GET /gha/connections/{id}/diagnose?repo=&run_id=&job_id=&attempt=`
pub(crate) async fn handler(
    State(ctx): State<Arc<dyn GhaCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    AxumPath(id): AxumPath<Id>,
    Query(q): Query<DiagnoseQ>,
) -> ApiResult<Json<GhaDiagnoseContext>> {
    let (conn, gh, repo) = open_repo(ctx.as_ref(), &user, &id, q.repo.as_deref()).await?;
    let run_id = q
        .run_id
        .ok_or_else(|| Error::Invalid("run_id is required.".into()))?;

    let latest = gh
        .get(&format!("repos/{repo}/actions/runs/{run_id}"), &[])
        .await?;
    let (attempts, attempt) = resolve_run_attempt(&latest, q.attempt);
    let shown = if attempt == attempts {
        latest
    } else {
        gh.get(
            &format!("repos/{repo}/actions/runs/{run_id}/attempts/{attempt}"),
            &[],
        )
        .await?
    };
    let run = runs::run(&repo, &shown, attempts);
    let jobs = jobs_of(&gh, &repo, run_id, attempt).await?;
    let job = pick_target_job(&jobs, q.job_id)?.clone();
    let failed_step = pick_failed_step(&job.steps).map(|s| s.name.clone());
    let steps = format_step_lines(&job.steps);

    let wf_fut = async {
        if run.path.is_empty() || run.summary.head_sha.is_empty() {
            return (None, false);
        }
        match file_at_commit(&gh, &conn.id, &repo, &run.path, &run.summary.head_sha).await {
            Ok(text) => {
                let (excerpt, truncated) = cap_workflow_excerpt(&text);
                (Some(excerpt), truncated)
            }
            Err(_) => (None, false),
        }
    };
    let ann_fut = fetch_job_annotations(&gh, &repo, job.id);
    let snap_fut = async {
        let Ok(job_num) = u64::try_from(job.id) else {
            return None;
        };
        <dyn GhaCtx as LogSource>::snap(ctx.as_ref(), Some(&user), &id, &repo, job_num, false)
            .await
            .ok()
    };

    let ((workflow_excerpt, workflow_truncated), (annotations, annotations_truncated), snap) =
        tokio::join!(wf_fut, ann_fut, snap_fut);

    let (log, log_source, log_lines_dropped, failed_command) = match snap {
        Some(s) if !s.pending => {
            let log_path = s.log;
            let outline = s.o;
            let step_name = failed_step.clone();
            tokio::task::spawn_blocking(move || {
                extract_log_excerpt(&log_path, &outline, step_name.as_deref())
            })
            .await
            .map_err(|e| Error::Internal(format!("GitHub Actions diagnose log read: {e}")))?
            .map_err(|e| Error::Internal(format!("GitHub Actions diagnose log read: {e}")))?
        }
        _ => (String::new(), "pending", 0, None),
    };

    Ok(Json(redact_context(GhaDiagnoseContext {
        provider: "github_actions",
        packet_digest: String::new(),
        remote: format!("https://github.com/{repo}"),
        repo,
        workflow_id: run.summary.workflow_id,
        workflow_name: run.summary.name,
        workflow_path: run.path,
        run_id: run.summary.id,
        run_number: run.summary.run_number,
        run_attempt: attempt,
        event: run.summary.event,
        display_title: run.summary.display_title,
        head_sha: run.summary.head_sha,
        head_branch: run.summary.head_branch,
        actor: run.summary.actor.map(|a| a.login),
        job_id: job.id,
        job_name: job.name,
        job_status: job.status,
        job_conclusion: job.conclusion,
        job_html_url: job.html_url,
        runner_labels: job.labels,
        steps,
        failed_step,
        failed_command,
        log,
        log_source,
        log_lines_dropped,
        annotations,
        annotations_truncated,
        workflow_excerpt,
        workflow_truncated,
        redacted: 0,
        guard: InvestigationGuard::default(),
    })))
}

#[cfg(test)]
#[allow(clippy::disallowed_methods)]
mod tests {
    use super::*;
    use crate::log::{parse_all, StepInfo};
    use crate::runs::ms;
    use serde_json::json;

    fn sample_job(id: i64, name: &str, conclusion: Option<&str>) -> Job {
        runs::job(&json!({
            "id": id,
            "name": name,
            "status": "completed",
            "conclusion": conclusion,
            "run_attempt": 1,
            "labels": ["ubuntu-latest"],
            "html_url": format!("https://github.com/acme/shop/actions/runs/10/job/{id}"),
            "steps": [
                {"number": 1, "name": "Set up job", "status": "completed", "conclusion": "success", "started_at": "2026-01-02T03:04:05Z", "completed_at": "2026-01-02T03:04:05Z"},
                {"number": 2, "name": "Run cargo test", "status": "completed", "conclusion": conclusion.unwrap_or("success"), "started_at": "2026-01-02T03:04:06Z", "completed_at": "2026-01-02T03:04:09Z"}
            ]
        }))
    }

    #[test]
    fn pick_target_job_strictly_honors_job_id_and_defaults_to_first_failed() {
        let jobs = vec![
            sample_job(1, "lint", Some("success")),
            sample_job(2, "test", Some("failure")),
            sample_job(3, "build", Some("timed_out")),
        ];
        assert_eq!(pick_target_job(&jobs, None).unwrap().id, 2);
        assert_eq!(pick_target_job(&jobs, Some(3)).unwrap().id, 3);
        let err = pick_target_job(&jobs, Some(999)).unwrap_err();
        assert!(matches!(err, Error::NotFound(_)));
    }

    #[test]
    fn extract_log_excerpt_selects_failed_step_strips_ansi_and_finds_command() {
        let log = "\
2026-01-02T03:04:05.0000000Z Current runner version: '2.320.0'
2026-01-02T03:04:06.0000000Z ##[group]Run cargo test --package shop-cart
2026-01-02T03:04:06.1000000Z cargo test --package shop-cart
2026-01-02T03:04:06.2000000Z ##[endgroup]
2026-01-02T03:04:07.0000000Z \x1b[31mFAIL\x1b[0m cart::discount_rounding
2026-01-02T03:04:08.0000000Z ##[error]Process completed with exit code 101.
";
        let steps = vec![
            StepInfo {
                name: "Set up job".into(),
                conclusion: Some("success".into()),
                start: ms(Some("2026-01-02T03:04:05Z")),
                end: ms(Some("2026-01-02T03:04:05Z")),
            },
            StepInfo {
                name: "Run cargo test".into(),
                conclusion: Some("failure".into()),
                start: ms(Some("2026-01-02T03:04:06Z")),
                end: ms(Some("2026-01-02T03:04:08Z")),
            },
        ];
        let outline = parse_all(log.as_bytes(), steps, Some("failure"));
        let tmp = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(tmp.path(), log).unwrap();

        let (excerpt, source, dropped, cmd) =
            extract_log_excerpt(tmp.path(), &outline, Some("Run cargo test")).unwrap();
        assert_eq!(source, "step");
        assert_eq!(dropped, 0);
        assert_eq!(cmd.as_deref(), Some("cargo test --package shop-cart"));
        assert!(excerpt.contains("FAIL cart::discount_rounding"));
        assert!(!excerpt.contains("\x1b["), "ANSI codes must be stripped");
        assert!(
            !excerpt.contains("Current runner version"),
            "must scope excerpt to failing step"
        );
    }

    #[test]
    fn redact_context_scrubs_secrets_in_log_annotations_and_workflow_inputs() {
        let token = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
        let workflow_fixture = format!(
            "name: CI\non:\n  workflow_dispatch:\n    inputs:\n      api_key:\n        default: \"{token}\"\n"
        );
        let ctx = redact_context(GhaDiagnoseContext {
            provider: "github_actions",
            packet_digest: String::new(),
            repo: "acme/shop".into(),
            remote: "https://github.com/acme/shop".into(),
            workflow_id: 4,
            workflow_name: "CI".into(),
            workflow_path: ".github/workflows/ci.yml".into(),
            run_id: 103,
            run_number: 13,
            run_attempt: 1,
            event: "workflow_dispatch".into(),
            display_title: "Verify cart totals".into(),
            head_sha: "0123456789abcdef0123456789abcdef01234567".into(),
            head_branch: Some("main".into()),
            actor: Some("dev1".into()),
            job_id: 21,
            job_name: "test".into(),
            job_status: "completed".into(),
            job_conclusion: Some("failure".into()),
            job_html_url: "https://github.com/acme/shop/actions/runs/103/job/21".into(),
            runner_labels: vec!["ubuntu-latest".into()],
            steps: vec!["Run cargo test: failure (3.0 s)".into()],
            failed_step: Some("Run cargo test".into()),
            failed_command: Some("cargo test --test cart".into()),
            log: format!("FAIL cart with leaked {token}"),
            log_source: "step",
            log_lines_dropped: 0,
            annotations: vec![GhaDiagnoseAnnotation {
                level: "failure".into(),
                path: "src/cart.rs".into(),
                start_line: 42,
                end_line: 42,
                title: Some("Assertion failed".into()),
                message: format!("header had {token}"),
                raw_details: None,
            }],
            annotations_truncated: false,
            workflow_excerpt: Some(workflow_fixture),
            workflow_truncated: false,
            redacted: 0,
            guard: InvestigationGuard::default(),
        });
        assert!(
            ctx.redacted >= 3,
            "expected >=3 redacted hits, got {}",
            ctx.redacted
        );
        assert!(!ctx.log.contains(token));
        assert!(!ctx.annotations[0].message.contains(token));
        assert!(!ctx.workflow_excerpt.as_deref().unwrap().contains(token));
        assert_eq!(ctx.packet_digest.len(), 64);
        assert_eq!(ctx.packet_digest, compute_gha_digest(&ctx));
        assert_eq!(ctx.guard.mode, "read_only");
        assert!(!ctx.guard.allow_checkout_mutation);
        assert!(!ctx.guard.allow_pr_publish);
        assert!(ctx.guard.requires_approval_for_repro);
    }

    #[test]
    fn cap_workflow_excerpt_truncates_on_line_boundary() {
        let line = "  - name: step\n";
        let huge = line.repeat(6000);
        assert!(huge.len() > DIAGNOSE_WORKFLOW_BYTES);
        let (capped, truncated) = cap_workflow_excerpt(&huge);
        assert!(truncated);
        assert!(capped.len() <= DIAGNOSE_WORKFLOW_BYTES);
        assert!(capped.ends_with("  - name: step"));
    }
}
