//! Pod logs — one-shot (capped) and `follow=true` streaming.
//!
//! Non-follow: `kubectl logs …` with a 60 s wall clock and a 5 MiB cap (the tail
//! is kept — newest lines matter). Follow: the child's stdout is wrapped in an
//! axum streaming body; the `tokio::process::Child` lives inside the stream
//! state with `kill_on_drop(true)`, so when the client disconnects and axum
//! drops the body the `kubectl logs -f` process is killed with it (contract
//! §3.2). Streams use the no-`--request-timeout` base flags — kubectl applies
//! that flag to the HTTP client and would cut a long follow.

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use axum::body::Body;
use futures_util::stream;
use otto_core::{Error, Result};
use serde::Deserialize;
use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::cli::{self, Kubectl};
use crate::monitor::gateway::KubeProxy;
use crate::resources;

/// One-shot budget (covers both admission wait and execution).
pub const LOGS_TIMEOUT: Duration = Duration::from_secs(60);
/// One-shot byte cap.
pub const LOGS_CAP: usize = 5 * 1024 * 1024;
/// Daemon-wide cap on concurrent `kubectl logs` children (one-shot + follow).
/// Selector streams consume [`SELECTOR_LOG_WEIGHT`] permits because one child
/// fans out across multiple pod streams on the cluster API server.
pub const MAX_CONCURRENT_LOG_STREAMS: usize = 16;
/// Per-cluster cap on concurrent `kubectl logs` permits.
pub const MAX_CLUSTER_LOG_STREAMS: usize = 6;
/// Permit weight for selector-based log streams (which fan out across pods).
pub const SELECTOR_LOG_WEIGHT: u32 = 2;
/// Structured control-line prefix emitted when a follow child exits non-zero,
/// so the UI surfaces an inline stream error instead of log text + disconnect.
pub const STREAM_ERROR_PREFIX: &str = "\x1eotto-k8s-stream-error:";

struct LogPermits {
    _global: OwnedSemaphorePermit,
    _cluster: OwnedSemaphorePermit,
}

fn global_log_sem() -> &'static Arc<Semaphore> {
    static SEM: OnceLock<Arc<Semaphore>> = OnceLock::new();
    SEM.get_or_init(|| Arc::new(Semaphore::new(MAX_CONCURRENT_LOG_STREAMS)))
}

fn cluster_log_sem(cluster_key: &str) -> Arc<Semaphore> {
    static MAP: OnceLock<Mutex<HashMap<String, Arc<Semaphore>>>> = OnceLock::new();
    let mut m = MAP
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    if m.len() > 128 {
        m.retain(|_, s| s.available_permits() < MAX_CLUSTER_LOG_STREAMS);
    }
    m.entry(cluster_key.to_string())
        .or_insert_with(|| Arc::new(Semaphore::new(MAX_CLUSTER_LOG_STREAMS)))
        .clone()
}

fn target_weight(target: &LogTarget<'_>) -> u32 {
    match target {
        LogTarget::Pod(_) => 1,
        LogTarget::Selector(_) => SELECTOR_LOG_WEIGHT,
    }
}

fn try_acquire_log_permits(cluster_key: &str, weight: u32) -> Result<LogPermits> {
    let cluster_sem = cluster_log_sem(cluster_key);
    let cluster = cluster_sem.try_acquire_many_owned(weight).map_err(|_| {
        Error::Upstream(
            "too many concurrent log streams for this cluster — close another log view and retry"
                .into(),
        )
    })?;
    let global = global_log_sem()
        .clone()
        .try_acquire_many_owned(weight)
        .map_err(|_| {
            Error::Upstream(
                "too many concurrent Kubernetes log streams — close another log view and retry"
                    .into(),
            )
        })?;
    Ok(LogPermits {
        _global: global,
        _cluster: cluster,
    })
}

async fn acquire_log_permits_until(
    cluster_key: &str,
    weight: u32,
    deadline: tokio::time::Instant,
) -> Result<LogPermits> {
    let cluster_sem = cluster_log_sem(cluster_key);
    let cluster = tokio::time::timeout_at(deadline, cluster_sem.acquire_many_owned(weight))
        .await
        .map_err(|_| {
            Error::Upstream(
                "kubectl logs busy: too many concurrent log requests for this cluster".into(),
            )
        })?
        .map_err(|_| Error::Internal("k8s log limiter closed".into()))?;
    let global = tokio::time::timeout_at(
        deadline,
        global_log_sem().clone().acquire_many_owned(weight),
    )
    .await
    .map_err(|_| Error::Upstream("kubectl logs busy: too many concurrent log requests".into()))?
    .map_err(|_| Error::Internal("k8s log limiter closed".into()))?;
    Ok(LogPermits {
        _global: global,
        _cluster: cluster,
    })
}

/// `GET …/logs` query (contract §3.2).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct LogsQuery {
    pub container: Option<String>,
    pub tail: Option<i64>,
    pub since: Option<String>,
    #[serde(default)]
    pub previous: Option<bool>,
    #[serde(default)]
    pub follow: Option<bool>,
    #[serde(default)]
    pub timestamps: Option<bool>,
}

/// What `kubectl logs` reads from: one pod, or every pod matching a label
/// selector (a workload's `spec.selector`) — the latter with `--prefix` so
/// each line carries `[pod/<pod>/<container>] ` for the UI's per-pod filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogTarget<'a> {
    Pod(&'a str),
    Selector(&'a str),
}

/// `GET …/logs?ns=&selector=` query (workload-level logs). The log options
/// are repeated rather than `#[serde(flatten)]`ed: serde_urlencoded can't
/// deserialize numbers/bools through a flattened struct.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SelectorLogsQuery {
    pub ns: String,
    pub selector: String,
    pub container: Option<String>,
    pub tail: Option<i64>,
    pub since: Option<String>,
    #[serde(default)]
    pub previous: Option<bool>,
    #[serde(default)]
    pub follow: Option<bool>,
    #[serde(default)]
    pub timestamps: Option<bool>,
}

impl SelectorLogsQuery {
    pub fn logs(&self) -> LogsQuery {
        LogsQuery {
            container: self.container.clone(),
            tail: self.tail,
            since: self.since.clone(),
            previous: self.previous,
            follow: self.follow,
            timestamps: self.timestamps,
        }
    }
}

/// Upper bound on the pods one selector stream fans out to (kubectl's
/// `--max-log-requests`, default 5 — far too low for a real deployment).
pub const MAX_LOG_REQUESTS: usize = 100;

/// Build the `logs` argv (after the base flags) from the query.
pub fn logs_args(ns: &str, pod: &str, q: &LogsQuery) -> Vec<String> {
    target_args(ns, LogTarget::Pod(pod), q)
}

/// Reject a pod / container / namespace that could be parsed as a kubectl
/// flag (`--context=other`, `-A`, `--server=…`) — see
/// [`crate::resources::validate_name`]. The selector is passed as a single
/// `--selector=<sel>` token, so it can't smuggle a flag of its own.
pub fn validate_target(ns: &str, target: &LogTarget<'_>, q: &LogsQuery) -> Result<()> {
    resources::validate_name("namespace", ns)?;
    match target {
        LogTarget::Pod(pod) => resources::validate_name("pod", pod)?,
        LogTarget::Selector(sel) => {
            if sel.trim().is_empty() {
                return Err(Error::Invalid("selector is required".into()));
            }
        }
    }
    if let Some(c) = q
        .container
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
    {
        resources::validate_name("container", c)?;
    }
    Ok(())
}

/// Largest `--tail` we ask for: with the byte cap below it is only a hint, but
/// it stops a huge tail from making the API server stream a whole log.
pub const MAX_TAIL: i64 = 100_000;

/// `logs_args` for either target. Every option is one `--flag=value` token
/// and the pod name follows `--`, so no value can be read as a flag.
pub fn target_args(ns: &str, target: LogTarget<'_>, q: &LogsQuery) -> Vec<String> {
    let mut a: Vec<String> = vec!["logs".into()];
    let container = q
        .container
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty());
    if let LogTarget::Selector(sel) = target {
        a.push(format!("--selector={sel}"));
        a.push("--prefix".into());
        a.push(format!("--max-log-requests={MAX_LOG_REQUESTS}"));
        if container.is_none() {
            a.push("--all-containers".into());
        }
    }
    a.push(format!("--namespace={ns}"));
    if let Some(c) = container {
        a.push(format!("--container={c}"));
    }
    let tail = q.tail.unwrap_or(500).min(MAX_TAIL);
    if tail >= 0 {
        a.push(format!("--tail={tail}"));
    }
    if let Some(s) = q.since.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        // Accept both a duration ("10m") and an RFC3339 instant.
        if s.contains('T') && s.contains(':') {
            a.push(format!("--since-time={s}"));
        } else {
            a.push(format!("--since={s}"));
        }
    }
    if q.previous == Some(true) {
        a.push("--previous".into());
    }
    if q.timestamps == Some(true) {
        a.push("--timestamps".into());
    }
    if q.follow == Some(true) {
        a.push("-f".into());
    } else {
        // One-shot: the server stops at the cap instead of us buffering past it.
        a.push(format!("--limit-bytes={LOGS_CAP}"));
    }
    if let LogTarget::Pod(pod) = target {
        a.push("--".into());
        a.push(pod.into());
    }
    a
}

/// Keep the last `cap` bytes on a UTF-8 line boundary and mark truncation.
pub fn cap_tail(text: String, cap: usize) -> String {
    if text.len() <= cap {
        return text;
    }
    let mut start = text.len() - cap;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    let cut = text[start..]
        .find('\n')
        .map(|i| start + i + 1)
        .unwrap_or(start);
    format!(
        "[otto: output truncated to the last {} bytes]\n{}",
        cap,
        &text[cut..]
    )
}

/// Parse a Go-style relative duration (`30s`, `10m`, `1h30m`, `2d`) into whole
/// seconds for the K8s `/log?sinceSeconds=` query parameter. Returns `None` for
/// unrecognized syntax so the caller can fall back to `kubectl logs`.
fn parse_go_duration_secs(raw: &str) -> Option<u64> {
    let mut s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let mut total: u64 = 0;
    while !s.is_empty() {
        let digits = s.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits == 0 {
            return None;
        }
        let n: u64 = s[..digits].parse().ok()?;
        s = &s[digits..];
        let unit_end = s.bytes().take_while(|b| b.is_ascii_alphabetic()).count();
        let unit = &s[..unit_end];
        let mult: u64 = match unit {
            "s" => 1,
            "m" => 60,
            "h" => 3600,
            "d" => 86_400,
            _ => return None,
        };
        total = total.checked_add(n.checked_mul(mult)?)?;
        s = &s[unit_end..];
    }
    (total > 0).then_some(total)
}

/// Build the K8s API server `/log` URL for one-shot pod logs through
/// `list_gateway`. Returns `None` if an option cannot be represented directly
/// so the caller falls back to `kubectl logs`.
fn pod_log_gateway_path(ns: &str, pod: &str, q: &LogsQuery) -> Option<String> {
    let mut params: Vec<String> = Vec::with_capacity(6);
    if let Some(c) = q
        .container
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
    {
        params.push(format!(
            "container={}",
            crate::list_gateway::encode_query(c)
        ));
    }
    let tail = q.tail.unwrap_or(500).min(MAX_TAIL);
    if tail >= 0 {
        params.push(format!("tailLines={tail}"));
    }
    if let Some(s) = q.since.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if s.contains('T') && s.contains(':') {
            params.push(format!(
                "sinceTime={}",
                crate::list_gateway::encode_query(s)
            ));
        } else {
            let secs = parse_go_duration_secs(s)?;
            params.push(format!("sinceSeconds={secs}"));
        }
    }
    if q.previous == Some(true) {
        params.push("previous=true".into());
    }
    if q.timestamps == Some(true) {
        params.push("timestamps=true".into());
    }
    params.push(format!("limitBytes={LOGS_CAP}"));
    Some(format!(
        "/api/v1/namespaces/{ns}/pods/{pod}/log?{}",
        params.join("&")
    ))
}

/// One-shot logs (`follow` ignored): text, tail-capped.
pub async fn fetch(k: &Kubectl, ns: &str, pod: &str, q: &LogsQuery) -> Result<String> {
    fetch_via(k, None, ns, pod, q).await
}

/// One-shot pod logs routed through the console's `list_gateway` when available
/// (with automatic `kubectl logs` fallback on non-200 / gateway failure).
pub async fn fetch_via(
    k: &Kubectl,
    gw: Option<&KubeProxy>,
    ns: &str,
    pod: &str,
    q: &LogsQuery,
) -> Result<String> {
    let target = LogTarget::Pod(pod);
    validate_target(ns, &target, q)?;
    if let (Some(gw), Some(path)) = (gw, pod_log_gateway_path(ns, pod, q)) {
        let deadline = tokio::time::Instant::now() + LOGS_TIMEOUT;
        let _permits = acquire_log_permits_until(&k.cluster_key(), 1, deadline).await?;
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if !remaining.is_zero() {
            if let Ok(r) = gw
                .request(hyper::Method::GET, &path, &[], None, remaining, LOGS_CAP)
                .await
            {
                if r.status == 200 {
                    let text = String::from_utf8_lossy(&r.body).into_owned();
                    return Ok(if r.truncated {
                        format!(
                            "[otto: output truncated to the last {} bytes]\n{}",
                            LOGS_CAP, text
                        )
                    } else {
                        text
                    });
                }
            }
        }
    }
    fetch_target(k, ns, target, q).await
}

/// One-shot logs for either target.
pub async fn fetch_target(
    k: &Kubectl,
    ns: &str,
    target: LogTarget<'_>,
    q: &LogsQuery,
) -> Result<String> {
    validate_target(ns, &target, q)?;
    let deadline = tokio::time::Instant::now() + LOGS_TIMEOUT;
    let weight = target_weight(&target);
    let _permits = acquire_log_permits_until(&k.cluster_key(), weight, deadline).await?;
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    if remaining.is_zero() {
        return Err(Error::Upstream(format!(
            "{} logs busy: timed out waiting for a log slot",
            k.program
        )));
    }
    let mut q = q.clone();
    q.follow = Some(false);
    let argv = k.argv(target_args(ns, target, &q));
    let mut cmd = Command::new(&k.program);
    otto_core::aws_env::apply_aws_env(
        cmd.args(&argv),
        k.env.iter().map(|(a, b)| (a.as_str(), b.as_str())),
    )
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true);
    let child = cmd.spawn().map_err(|e| cli::spawn_error(&k.program, &e))?;
    let (status, text, stderr) =
        read_capped(child, LOGS_CAP, remaining)
            .await
            .map_err(|e| match e {
                ReadCapped::Timeout => Error::Upstream(format!(
                    "{} logs timed out after {}s",
                    k.program,
                    LOGS_TIMEOUT.as_secs()
                )),
                ReadCapped::Io(e) => Error::Internal(format!("{}: {e}", k.program)),
            })?;
    if status != 0 {
        return Err(cli::classify_failure(&k.program, &stderr));
    }
    Ok(text)
}

#[derive(Debug)]
enum ReadCapped {
    Timeout,
    Io(std::io::Error),
}

/// Read a child's stdout incrementally, keeping only its last `cap` bytes
/// (a ring — memory stays at `cap` however much kubectl prints), with stderr
/// drained concurrently into its own small ring. Past `deadline` the child is
/// killed. Returns `(exit, tail-capped stdout, stderr tail)`.
async fn read_capped(
    mut child: Child,
    cap: usize,
    deadline: Duration,
) -> std::result::Result<(i32, String, String), ReadCapped> {
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| ReadCapped::Io(std::io::Error::other("no stdout")))?;
    let (err_ring, drain) = drain_stderr(child.stderr.take());
    let read = async {
        let mut ring: std::collections::VecDeque<u8> = std::collections::VecDeque::new();
        let mut truncated = false;
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = stdout.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            ring.extend(&buf[..n]);
            if ring.len() > cap {
                let excess = ring.len() - cap;
                ring.drain(..excess);
                truncated = true;
            }
        }
        let status = child.wait().await?;
        Ok::<_, std::io::Error>((status.code().unwrap_or(-1), Vec::from(ring), truncated))
    };
    let (status, bytes, truncated) = match tokio::time::timeout(deadline, read).await {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => return Err(ReadCapped::Io(e)),
        // Dropping `read` drops `child` (kill_on_drop) — the process dies here.
        Err(_) => return Err(ReadCapped::Timeout),
    };
    if let Some(t) = drain {
        let _ = tokio::time::timeout(Duration::from_secs(2), t).await;
    }
    let stderr = {
        let raw = std::mem::take(&mut *err_ring.lock().unwrap_or_else(|p| p.into_inner()));
        String::from_utf8(raw)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
    };
    let text = String::from_utf8(bytes)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
    let text = if truncated {
        // The ring already holds the last `cap` bytes; drop the partial first
        // line and add the marker `cap_tail` would have.
        let cut = text.find('\n').map(|i| i + 1).unwrap_or(0);
        format!(
            "[otto: output truncated to the last {} bytes]\n{}",
            cap,
            &text[cut..]
        )
    } else {
        text
    };
    Ok((status, text, stderr))
}

/// Streaming logs: a `text/plain` body that stays open while `kubectl logs -f`
/// runs; dropping the body kills the child.
pub fn follow(k: &Kubectl, ns: &str, pod: &str, q: &LogsQuery) -> Result<Body> {
    follow_target(k, ns, LogTarget::Pod(pod), q)
}

/// Streaming logs for either target.
pub fn follow_target(k: &Kubectl, ns: &str, target: LogTarget<'_>, q: &LogsQuery) -> Result<Body> {
    let mut q = q.clone();
    validate_target(ns, &target, &q)?;
    let weight = target_weight(&target);
    let permits = try_acquire_log_permits(&k.cluster_key(), weight)?;
    q.follow = Some(true);
    let argv = k.argv_stream(target_args(ns, target, &q));
    let mut cmd = Command::new(&k.program);
    otto_core::aws_env::apply_aws_env(
        cmd.args(&argv),
        k.env.iter().map(|(a, b)| (a.as_str(), b.as_str())),
    )
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true);
    let mut child = cmd.spawn().map_err(|e| cli::spawn_error(&k.program, &e))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| Error::Internal("kubectl logs: no stdout".into()))?;
    let stderr = child.stderr.take();
    Ok(Body::from_stream(child_stream_with_permits(
        child,
        stdout,
        stderr,
        k.program.clone(),
        Some(permits),
    )))
}

/// Last bytes of stderr kept while a follow stream runs.
const STDERR_RING: usize = 8 * 1024;

/// Drain `stderr` for the life of the child into a ring of its last
/// `STDERR_RING` bytes. Draining concurrently matters: kubectl blocks once
/// 64 KiB of unread stderr (warnings across a 100-pod selector stream) fills
/// the pipe, which silently stalled the log stream.
fn drain_stderr(
    stderr: Option<tokio::process::ChildStderr>,
) -> (
    std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    Option<tokio::task::JoinHandle<()>>,
) {
    let ring = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let Some(mut err) = stderr else {
        return (ring, None);
    };
    let sink = ring.clone();
    let task = tokio::spawn(async move {
        let mut buf = vec![0u8; 4096];
        loop {
            match err.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let mut r = sink.lock().unwrap_or_else(|p| p.into_inner());
                    r.extend_from_slice(&buf[..n]);
                    if r.len() > STDERR_RING {
                        let cut = r.len() - STDERR_RING;
                        r.drain(..cut);
                    }
                }
            }
        }
    });
    (ring, Some(task))
}

/// Chunked reader over the child's stdout; the `Child` (and any admission
/// permits) travels inside the state so it is dropped (⇒ killed & permits
/// released) together with the stream. stderr is drained concurrently (see
/// [`drain_stderr`]); when stdout closes we await the child's exit code:
/// - non-zero exit ⇒ emits a structured [`STREAM_ERROR_PREFIX`] control line
///   carrying the classified error and exit code;
/// - zero exit with stderr warnings ⇒ appends `[kubectl] <stderr>` tail.
#[cfg(test)]
fn child_stream(
    child: Child,
    stdout: tokio::process::ChildStdout,
    stderr: Option<tokio::process::ChildStderr>,
) -> impl futures_util::Stream<Item = std::result::Result<axum::body::Bytes, std::io::Error>> {
    child_stream_with_permits(child, stdout, stderr, "kubectl".into(), None)
}

fn child_stream_with_permits(
    child: Child,
    stdout: tokio::process::ChildStdout,
    stderr: Option<tokio::process::ChildStderr>,
    program: String,
    permits: Option<LogPermits>,
) -> impl futures_util::Stream<Item = std::result::Result<axum::body::Bytes, std::io::Error>> {
    struct St {
        child: Child,
        stdout: tokio::process::ChildStdout,
        ring: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
        drain: Option<tokio::task::JoinHandle<()>>,
        program: String,
        _permits: Option<LogPermits>,
        buf: Vec<u8>,
        done: bool,
    }
    impl Drop for St {
        fn drop(&mut self) {
            if let Some(t) = self.drain.take() {
                t.abort();
            }
        }
    }
    let (ring, drain) = drain_stderr(stderr);
    stream::unfold(
        St {
            child,
            stdout,
            ring,
            drain,
            program,
            _permits: permits,
            buf: vec![0u8; 16 * 1024],
            done: false,
        },
        |mut st| async move {
            if st.done {
                return None;
            }
            match st.stdout.read(&mut st.buf).await {
                Ok(0) => {
                    st.done = true;
                    let mut tail = Vec::new();
                    // Let the drainer see stderr's EOF (the child is exiting).
                    if let Some(t) = st.drain.take() {
                        let _ = tokio::time::timeout(Duration::from_secs(2), t).await;
                    }
                    let exit_status =
                        match tokio::time::timeout(Duration::from_secs(2), st.child.wait()).await {
                            Ok(Ok(s)) => Some(s),
                            _ => {
                                let _ = st.child.start_kill();
                                None
                            }
                        };
                    let raw =
                        std::mem::take(&mut *st.ring.lock().unwrap_or_else(|p| p.into_inner()));
                    let raw_str = String::from_utf8_lossy(&raw);
                    let s = cli::redact(raw_str.trim());
                    let exit_code = exit_status.and_then(|st| st.code());
                    if exit_code != Some(0) && exit_status.is_some() {
                        let classified = cli::classify_failure(&st.program, &raw_str);
                        let payload = serde_json::json!({
                            "exit_code": exit_code.unwrap_or(-1),
                            "code": classified.code(),
                            "message": classified.to_string(),
                        });
                        tail.extend_from_slice(
                            format!("\n{STREAM_ERROR_PREFIX}{payload}\n").as_bytes(),
                        );
                    } else if !s.is_empty() {
                        tail.extend_from_slice(format!("\n[kubectl] {s}\n").as_bytes());
                    }
                    if tail.is_empty() {
                        None
                    } else {
                        Some((Ok(axum::body::Bytes::from(tail)), st))
                    }
                }
                Ok(n) => {
                    let chunk = axum::body::Bytes::copy_from_slice(&st.buf[..n]);
                    Some((Ok(chunk), st))
                }
                Err(e) => {
                    st.done = true;
                    let _ = st.child.start_kill();
                    Some((Err(e), st))
                }
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;

    #[test]
    fn selector_argv_fans_out_with_prefix() {
        let q = LogsQuery {
            tail: Some(200),
            follow: Some(true),
            ..Default::default()
        };
        assert_eq!(
            target_args("shop", LogTarget::Selector("app=web,tier=fe"), &q),
            vec![
                "logs",
                "--selector=app=web,tier=fe",
                "--prefix",
                "--max-log-requests=100",
                "--all-containers",
                "--namespace=shop",
                "--tail=200",
                "-f"
            ]
        );
        // A named container replaces --all-containers.
        let c = LogsQuery {
            container: Some("nginx".into()),
            ..Default::default()
        };
        let a = target_args("shop", LogTarget::Selector("app=web"), &c);
        assert!(!a.iter().any(|x| x == "--all-containers"));
        assert!(a.iter().any(|x| x == "--container=nginx"));
    }

    #[test]
    fn logs_argv_from_query() {
        let q = LogsQuery {
            container: Some("web".into()),
            tail: Some(100),
            since: Some("10m".into()),
            previous: Some(true),
            follow: Some(true),
            timestamps: Some(true),
        };
        assert_eq!(
            logs_args("shop", "web-1", &q),
            vec![
                "logs",
                "--namespace=shop",
                "--container=web",
                "--tail=100",
                "--since=10m",
                "--previous",
                "--timestamps",
                "-f",
                "--",
                "web-1"
            ]
        );
        let d = LogsQuery::default();
        assert_eq!(
            logs_args("shop", "web-1", &d),
            vec![
                "logs",
                "--namespace=shop",
                "--tail=500",
                "--limit-bytes=5242880",
                "--",
                "web-1"
            ]
        );
        let t = LogsQuery {
            since: Some("2026-09-01T10:00:00Z".into()),
            tail: Some(-1),
            ..Default::default()
        };
        assert_eq!(
            logs_args("shop", "p", &t),
            vec![
                "logs",
                "--namespace=shop",
                "--since-time=2026-09-01T10:00:00Z",
                "--limit-bytes=5242880",
                "--",
                "p"
            ]
        );
    }

    #[test]
    fn flag_shaped_names_are_rejected() {
        let q = LogsQuery::default();
        for bad in [
            "--context=x",
            "-A",
            "--server=https://evil.example",
            "a b",
            "",
        ] {
            assert!(
                validate_target("shop", &LogTarget::Pod(bad), &q).is_err(),
                "pod {bad:?} must be rejected"
            );
            assert!(
                validate_target(bad, &LogTarget::Pod("web-1"), &q).is_err(),
                "ns {bad:?} must be rejected"
            );
            let c = LogsQuery {
                container: Some(bad.into()),
                ..Default::default()
            };
            if !bad.is_empty() {
                assert!(validate_target("shop", &LogTarget::Pod("web-1"), &c).is_err());
            }
        }
        assert!(validate_target("shop", &LogTarget::Pod("web-1"), &q).is_ok());
        assert!(validate_target("shop", &LogTarget::Selector("app=web"), &q).is_ok());
        // The pod is always behind `--`; a selector is one `--selector=` token.
        let a = target_args("shop", LogTarget::Selector("--context=x"), &q);
        assert!(a.iter().all(|x| x != "--context=x"));
    }

    #[test]
    fn tail_is_clamped() {
        let q = LogsQuery {
            tail: Some(i64::MAX),
            ..Default::default()
        };
        let a = logs_args("shop", "p", &q);
        assert!(a.iter().any(|x| x == &format!("--tail={MAX_TAIL}")));
    }

    #[tokio::test]
    async fn read_capped_keeps_only_the_tail_in_a_ring() {
        let mut cmd = Command::new("sh");
        cmd.args([
            "-c",
            "i=0; while [ $i -lt 20000 ]; do echo \"line $i\"; i=$((i+1)); done; echo bad >&2",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
        let child = cmd.spawn().unwrap();
        let (status, text, stderr) = read_capped(child, 1000, Duration::from_secs(20))
            .await
            .unwrap();
        assert_eq!(status, 0);
        assert!(text.starts_with("[otto: output truncated to the last 1000 bytes]\n"));
        assert!(text.ends_with("line 19999\n"));
        assert!(text.len() < 1100);
        assert!(stderr.contains("bad"));
    }

    #[tokio::test]
    async fn read_capped_kills_the_child_at_the_deadline() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "echo start; while true; do sleep 0.1; done"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let child = cmd.spawn().unwrap();
        let r = read_capped(child, 1000, Duration::from_millis(300)).await;
        assert!(matches!(r, Err(ReadCapped::Timeout)));
    }

    #[test]
    fn cap_keeps_the_tail() {
        let text: String = (0..1000).map(|i| format!("line {i}\n")).collect();
        let capped = cap_tail(text.clone(), 100);
        assert!(capped.starts_with("[otto: output truncated"));
        assert!(capped.ends_with("line 999\n"));
        assert!(capped.len() < 200);
        assert_eq!(cap_tail("short".into(), 100), "short");
    }

    #[tokio::test]
    async fn follow_stream_ends_when_child_exits_and_appends_stderr() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "printf 'a\\nb\\n'; echo oops >&2"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd.spawn().unwrap();
        let out = child.stdout.take().unwrap();
        let err = child.stderr.take();
        let chunks: Vec<Vec<u8>> = child_stream(child, out, err)
            .map(|c| c.unwrap().to_vec())
            .collect()
            .await;
        let all = String::from_utf8(chunks.concat()).unwrap();
        assert!(all.starts_with("a\nb\n"));
        assert!(all.contains("[kubectl] oops"));
    }

    #[tokio::test]
    async fn heavy_stderr_does_not_stall_stdout() {
        // 200 KiB of stderr before stdout: without a concurrent drain the
        // child blocks on the full stderr pipe and stdout never arrives.
        let mut cmd = Command::new("sh");
        cmd.args([
            "-c",
            "i=0; while [ $i -lt 4000 ]; do echo 'warning: some noisy kubectl message here' >&2; i=$((i+1)); done; echo done",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
        let mut child = cmd.spawn().unwrap();
        let out = child.stdout.take().unwrap();
        let err = child.stderr.take();
        let chunks = tokio::time::timeout(
            Duration::from_secs(20),
            child_stream(child, out, err)
                .map(|c| c.unwrap().to_vec())
                .collect::<Vec<Vec<u8>>>(),
        )
        .await
        .expect("stream stalled on a full stderr pipe");
        let all = String::from_utf8(chunks.concat()).unwrap();
        assert!(all.starts_with("done\n"));
        let tail = all.split("[kubectl] ").nth(1).unwrap();
        assert!(tail.len() <= STDERR_RING + 2);
    }

    #[tokio::test]
    async fn dropping_the_stream_kills_the_child() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "echo start; while true; do sleep 0.1; done"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd.spawn().unwrap();
        let pid = child.id().unwrap().to_string();
        let out = child.stdout.take().unwrap();
        let err = child.stderr.take();
        let mut s = Box::pin(child_stream(child, out, err));
        let first = s.next().await.unwrap().unwrap();
        assert_eq!(first.as_ref(), b"start\n");
        let alive = |pid: &str| {
            std::process::Command::new("kill")
                .args(["-0", pid])
                .status()
                .unwrap()
                .success()
        };
        assert!(alive(&pid));
        drop(s);
        // kill_on_drop ⇒ SIGKILL on drop; give the kernel a beat to reap.
        for _ in 0..20 {
            if !alive(&pid) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        // A killed-but-not-yet-reaped zombie still answers kill -0; check its
        // state via ps instead: 'Z' (zombie) or gone both mean "not running".
        let ps = std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", &pid])
            .output()
            .unwrap();
        let stat = String::from_utf8_lossy(&ps.stdout).trim().to_string();
        assert!(
            stat.is_empty() || stat.starts_with('Z'),
            "child still running (stat={stat:?})"
        );
    }
}
