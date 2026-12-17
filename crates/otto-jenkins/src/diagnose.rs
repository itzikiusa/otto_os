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
use crate::client::JenkinsClient;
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
pub(crate) fn without_userinfo(url: &str) -> String {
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
        n = r.hits.iter().fold(n, |acc, h| acc.saturating_add(h.count));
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

/// Most continuation calls Diagnose spends hunting failures past the first
/// call's suite-page budget (each call is itself bounded by page + deadline caps).
const DIAGNOSE_TEST_ROUNDS: usize = 6;

/// The JUnit summary with up to [`DIAGNOSE_TESTS`] failing cases. The first
/// call scans a bounded number of suite pages; when it ends without enough
/// failures and reports a continuation, keep paging from there so failures
/// beyond the first pages are not silently missed.
async fn failing_tests(
    c: &JenkinsClient,
    job: &str,
    number: u64,
) -> crate::client::JResult<Option<builds::TestSummary>> {
    let Some(mut sum) = builds::test_failures_page(
        c,
        job,
        number,
        0,
        DIAGNOSE_TESTS,
        builds::TEST_DISCOVERY_DEADLINE,
    )
    .await?
    else {
        return Ok(None);
    };
    for _ in 0..DIAGNOSE_TEST_ROUNDS {
        let Some(offset) = sum.next_suite_offset else {
            break;
        };
        if sum.failures.len() >= DIAGNOSE_TESTS {
            break;
        }
        let Some(more) = builds::test_failures_page(
            c,
            job,
            number,
            offset,
            DIAGNOSE_TESTS - sum.failures.len(),
            builds::TEST_DISCOVERY_DEADLINE,
        )
        .await?
        else {
            break;
        };
        sum.failures.extend(more.failures);
        sum.next_suite_offset = more.next_suite_offset;
        sum.truncated = more.truncated;
    }
    Ok(Some(sum))
}

pub async fn diagnose_context(
    c: &JenkinsClient,
    job: &str,
    number: u64,
) -> otto_core::Result<DiagnoseContext> {
    let (detail_and_remotes, stages, tests) = tokio::join!(
        builds::build_detail_with_remotes(c, job, number),
        builds::stages(c, job, number),
        failing_tests(c, job, number),
    );
    let ((detail, raw_remotes), stages, tests) = (detail_and_remotes?, stages?, tests?);
    let remotes: Vec<String> = raw_remotes.iter().map(|u| without_userinfo(u)).collect();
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
        remotes,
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

    /// 700 suites, the only failure in suite 520 (past the first call's 10-page
    /// budget): Diagnose must follow the continuation instead of reporting none.
    #[tokio::test]
    async fn failing_tests_follow_the_continuation_past_the_first_pages() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).to_string();
                    let line = req.lines().next().unwrap_or("").to_string();
                    let body = if line.contains("tree=failCount") {
                        r#"{"passCount":699,"failCount":1,"skipCount":0}"#.to_string()
                    } else {
                        let after = line
                            .split(['{'])
                            .nth(1)
                            .or_else(|| line.split("%7B").nth(1));
                        let start: usize = after
                            .and_then(|r| r.split([',', '%']).next())
                            .and_then(|d| d.parse().ok())
                            .unwrap_or(0);
                        let suites: Vec<Value> = (start..(start + 50).min(700))
                            .map(|i| {
                                let status = if i == 520 { "FAILED" } else { "PASSED" };
                                serde_json::json!({"cases":[{"className":format!("S{i}"),"name":"t","status":status,"errorDetails":"boom"}]})
                            })
                            .collect();
                        serde_json::json!({ "suites": suites }).to_string()
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });
        let c = JenkinsClient::new(&crate::client::Target {
            url: format!("http://127.0.0.1:{port}/"),
            username: "u".into(),
            token: "t".into(),
            allow_private: true,
        })
        .unwrap();
        let first = builds::test_summary(&c, "app", 3).await.unwrap().unwrap();
        assert!(
            first.failures.is_empty(),
            "first call stops at its page budget"
        );
        assert_eq!(first.next_suite_offset, Some(500));
        let sum = failing_tests(&c, "app", 3).await.unwrap().unwrap();
        assert_eq!(sum.failures.len(), 1);
        assert_eq!(sum.failures[0].class_name, "S520");
        srv.abort();
    }
}
