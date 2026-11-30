//! "Diagnose with an agent" on a failed build (design §4 layer 4): what an
//! agent session is given, bounded and redacted HERE so the person sees in
//! the UI exactly the text the agent receives — the failing stage and its
//! log tail (last [`DIAGNOSE_LOG_LINES`] lines), the stage graph in one line
//! per stage, failed tests, the build's parameters (password values never),
//! its causes, commit and the remote of the job's own checkout without its
//! userinfo (the UI reads the Jenkinsfile at that commit from a local clone
//! of that remote). Every text field goes through `redact_data_text`.
//!
//! `GET /jenkins/controllers/{id}/diagnose?job=&number=` (View). Nothing
//! here writes to Jenkins; the agent session gets text, not a credential.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::routing::get;
use axum::{Json, Router};
use otto_core::redact::redact_data_text;
use otto_core::Id;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::builds::{self, Stage, StageSource};
use crate::client::{job_path, JResult, JenkinsClient};
use crate::console::keep_tail;
use crate::controllers;
use crate::http::ApiResult;
use crate::reads;
use crate::JenkinsCtx;

/// Log lines of the failing stage an agent gets (design §4: "last 400").
pub const DIAGNOSE_LOG_LINES: usize = 400;
/// …and at most this many bytes of them.
const DIAGNOSE_LOG_BYTES: usize = 64 * 1024;
/// Failed test cases listed.
const DIAGNOSE_TESTS: usize = 20;

pub fn router() -> Router<Arc<dyn JenkinsCtx>> {
    Router::new().route("/jenkins/controllers/{id}/diagnose", get(diagnose))
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DiagnoseParam {
    pub name: String,
    /// Redacted; a password parameter reads "(set, not shown)".
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DiagnoseContext {
    pub job: String,
    pub number: u64,
    /// `FAILURE`, `UNSTABLE`, …; `None` while running.
    pub result: Option<String>,
    pub causes: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The remote(s) of the job's own checkout (the last `BuildData`).
    pub remotes: Vec<String>,
    pub parameters: Vec<DiagnoseParam>,
    /// One line per stage, parallel branches indented: `Test: failed (3.1 s)`.
    pub stages: Vec<String>,
    /// The innermost failed (else unstable) stage.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failing_stage: Option<String>,
    /// That stage's log tail (the console's tail without Graph View), redacted.
    pub log: String,
    /// `stage` or `console`.
    pub log_source: &'static str,
    /// Lines left out before `log`.
    pub log_lines_dropped: usize,
    /// `class.name: error`, redacted, at most [`DIAGNOSE_TESTS`].
    pub tests: Vec<String>,
    /// How many secrets the redaction replaced (log, tests, parameters).
    pub redacted: usize,
}

fn duration(ms: i64) -> String {
    if ms < 60_000 {
        format!("{:.1} s", ms.max(0) as f64 / 1000.0)
    } else {
        format!("{} min {} s", ms / 60_000, (ms % 60_000) / 1000)
    }
}

fn stage_lines(list: &[Stage], depth: usize, out: &mut Vec<String>) {
    for s in list {
        out.push(format!(
            "{}{}: {} ({})",
            "  ".repeat(depth),
            s.name,
            s.status,
            duration(s.duration_ms)
        ));
        stage_lines(&s.children, depth + 1, out);
    }
}

/// The innermost stage whose status passes `want` (the console's landing stage).
fn innermost<'a>(list: &'a [Stage], want: &dyn Fn(&str) -> bool) -> Option<&'a Stage> {
    list.iter()
        .find(|s| want(&s.status))
        .map(|s| innermost(&s.children, want).unwrap_or(s))
}

pub fn failing_stage(list: &[Stage]) -> Option<&Stage> {
    innermost(list, &|s| s == "failed" || s == "failure")
        .or_else(|| innermost(list, &|s| s == "unstable"))
}

/// The last `max` bytes of `text`, cut at a line start.
fn tail_bytes(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut cut = text.len() - max;
    while !text.is_char_boundary(cut) {
        cut += 1;
    }
    match text[cut..].find('\n') {
        Some(i) => &text[cut + i + 1..],
        None => &text[cut..],
    }
}

fn value_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// `https://user:token@host/x` → `https://host/x` (Jenkins keeps a remote as
/// configured; an scp-style `git@host:x` names no secret and stays).
fn without_userinfo(url: &str) -> String {
    let Some(i) = url.find("://") else {
        return url.to_string();
    };
    let rest = &url[i + 3..];
    let host_end = rest.find('/').unwrap_or(rest.len());
    match rest[..host_end].rfind('@') {
        Some(at) => format!("{}{}", &url[..i + 3], &rest[at + 1..]),
        None => url.to_string(),
    }
}

/// Every text field of `ctx` through the redaction, counting what it replaced.
fn redacted(mut ctx: DiagnoseContext) -> DiagnoseContext {
    let mut n = 0usize;
    let mut clean = |s: &mut String| {
        let r = redact_data_text(s);
        n += r.hits.iter().map(|h| h.count).sum::<usize>();
        *s = r.value;
    };
    clean(&mut ctx.job);
    ctx.causes.iter_mut().for_each(&mut clean);
    ctx.revision.iter_mut().for_each(&mut clean);
    ctx.branch.iter_mut().for_each(&mut clean);
    ctx.remotes.iter_mut().for_each(&mut clean);
    for p in &mut ctx.parameters {
        clean(&mut p.name);
        clean(&mut p.value);
    }
    ctx.stages.iter_mut().for_each(&mut clean);
    ctx.failing_stage.iter_mut().for_each(&mut clean);
    clean(&mut ctx.log);
    ctx.tests.iter_mut().for_each(&mut clean);
    ctx.redacted = n;
    ctx
}

/// The remotes of the job's own checkout: the LAST `BuildData` (libraries come first).
async fn own_remotes(c: &JenkinsClient, job: &str, number: u64) -> JResult<Vec<String>> {
    let v: Value = c
        .get_json(&format!(
            "{}{number}/api/json?tree=actions[remoteUrls]",
            job_path(job)
        ))
        .await?;
    Ok(v.get("actions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|a| a.get("remoteUrls").and_then(Value::as_array))
        .next_back()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(without_userinfo)
        .collect())
}

pub async fn diagnose_context(
    c: &JenkinsClient,
    job: &str,
    number: u64,
) -> otto_core::Result<DiagnoseContext> {
    let (detail, stages, tests, remotes) = tokio::join!(
        builds::build_detail(c, job, number),
        builds::stages(c, job, number),
        builds::test_summary(c, job, number),
        own_remotes(c, job, number),
    );
    let (detail, stages, tests) = (detail?, stages?, tests?);
    let failing = failing_stage(&stages.stages).cloned();
    let (raw_log, log_source, dropped) = match &failing {
        Some(st) if stages.source == StageSource::GraphView => {
            let text = builds::stage_log(c, job, number, &st.id).await?;
            let (kept, dropped) = keep_tail(&text, DIAGNOSE_LOG_LINES);
            (kept.to_string(), "stage", dropped)
        }
        _ => {
            let slice = reads::console_slice(
                c,
                job,
                number,
                None,
                DIAGNOSE_LOG_LINES,
                2 * DIAGNOSE_LOG_BYTES,
            )
            .await?;
            (slice.text, "console", usize::from(slice.truncated))
        }
    };
    let log = tail_bytes(&raw_log, DIAGNOSE_LOG_BYTES).to_string();
    let parameters = detail
        .parameters
        .iter()
        .map(|p| DiagnoseParam {
            name: p.name.clone(),
            value: if p.secret {
                "(set, not shown)".into()
            } else {
                p.value.as_ref().map(value_text).unwrap_or_default()
            },
        })
        .collect();
    let tests = tests
        .map(|t| {
            t.failures
                .iter()
                .filter(|f| f.status != "PASSED" && f.status != "SKIPPED")
                .take(DIAGNOSE_TESTS)
                .map(|f| {
                    format!(
                        "{}.{}: {}",
                        f.class_name,
                        f.name,
                        f.error.as_deref().unwrap_or("failed")
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let mut lines = Vec::new();
    stage_lines(&stages.stages, 0, &mut lines);
    Ok(redacted(DiagnoseContext {
        job: job.to_string(),
        number,
        result: detail.summary.result.clone(),
        causes: detail.causes.clone(),
        revision: detail.revision.clone(),
        branch: detail.branch.clone(),
        remotes: remotes.unwrap_or_default(),
        parameters,
        stages: lines,
        failing_stage: failing.map(|s| s.name),
        log,
        log_source,
        log_lines_dropped: dropped,
        tests,
        redacted: 0,
    }))
}

#[derive(Deserialize)]
struct DiagnoseQ {
    job: String,
    number: u64,
}

async fn diagnose(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path(id): Path<Id>,
    Query(q): Query<DiagnoseQ>,
) -> ApiResult<Json<DiagnoseContext>> {
    let ctl = controllers::get(&ctx.pool(), &id).await?;
    let c = controllers::client_for(ctx.as_ref(), &ctl).await?;
    Ok(Json(diagnose_context(&c, &q.job, q.number).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(name: &str, status: &str, children: Vec<Stage>) -> Stage {
        Stage {
            id: name.into(),
            name: name.into(),
            status: status.into(),
            start_ms: 0,
            duration_ms: 400,
            children,
        }
    }

    #[test]
    fn the_failing_stage_is_the_innermost_failed_branch() {
        let list = vec![
            st("Build", "success", vec![]),
            st(
                "Test",
                "failed",
                vec![st("Unit", "failed", vec![]), st("Lint", "success", vec![])],
            ),
            st("Archive", "skipped", vec![]),
        ];
        assert_eq!(failing_stage(&list).map(|s| s.name.as_str()), Some("Unit"));
        let unstable = vec![
            st("Build", "success", vec![]),
            st("Test", "unstable", vec![]),
        ];
        assert_eq!(
            failing_stage(&unstable).map(|s| s.name.as_str()),
            Some("Test")
        );
        assert!(failing_stage(&[st("Build", "success", vec![])]).is_none());
        let mut out = Vec::new();
        stage_lines(&list, 0, &mut out);
        assert_eq!(out[1], "Test: failed (0.4 s)");
        assert_eq!(out[2], "  Unit: failed (0.4 s)");
    }

    #[test]
    fn a_remote_loses_its_userinfo() {
        assert_eq!(
            without_userinfo("https://x-access-token:ghp_x@github.com/a/b.git"),
            "https://github.com/a/b.git"
        );
        assert_eq!(
            without_userinfo("ssh://git@host:22/a.git"),
            "ssh://host:22/a.git"
        );
        assert_eq!(without_userinfo("git@host:a/b.git"), "git@host:a/b.git");
        assert_eq!(without_userinfo("https://host/a@b"), "https://host/a@b");
    }

    #[test]
    fn a_long_log_keeps_its_last_whole_lines() {
        let text = "aaaa\nbbbb\ncccc\n";
        assert_eq!(tail_bytes(text, 100), text);
        assert_eq!(tail_bytes(text, 7), "cccc\n");
        assert_eq!(tail_bytes("é\nb\n", 3), "b\n");
    }
}
