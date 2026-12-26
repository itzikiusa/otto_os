//! `kubectl` runner — the only way this crate talks to a cluster.
//!
//! Contract (`docs/design/aws-k8s-consoles.md` §1, §4.1): `tokio::process::Command`
//! (never a shell string), `kill_on_drop(true)`, a per-call timeout (30 s
//! default; logs/exec streams are handled elsewhere without one), `-o json`
//! everywhere and normalisation in Rust. Failures are classified from stderr:
//!
//! - binary missing ⇒ `Error::Invalid("kubectl not installed — …")` — the UI keys
//!   off the `not installed` prefix to show the installer panel;
//! - `forbidden` ⇒ `Error::Forbidden("cluster RBAC: <first line>")` (the
//!   capability probe deliberately does NOT run `auth can-i --list`);
//! - `NotFound` from the API server ⇒ `Error::NotFound`;
//! - anything else ⇒ `Error::Invalid` with a **redacted** stderr tail.

use std::process::Stdio;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use otto_core::{Error, Result};
use otto_state::K8sCluster;
use serde_json::Value;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::sync::{Semaphore, SemaphorePermit};

/// Default per-call wall clock for one kubectl invocation.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
/// `--request-timeout` handed to every non-streaming kubectl call (§4.1).
pub const REQUEST_TIMEOUT: &str = "20s";
/// Message prefix the UI matches to offer the installer.
pub const NOT_INSTALLED_MSG: &str =
    "kubectl not installed — open the Kubernetes module to install it";

/// Daemon-wide cap on concurrent `kubectl` children spawned through [`run_raw`].
/// Splits permits across an interactive lane (clicks/refreshes) and a
/// background lane (health checks, scrapes, sweeps) so background fan-outs
/// never starve interactive UI calls (mirrors `otto-aws/src/cli.rs`).
pub const MAX_CONCURRENT_CHILDREN: usize = 12;
pub const BACKGROUND_PERMITS: usize = 6;
pub const INTERACTIVE_PERMITS: usize = MAX_CONCURRENT_CHILDREN - BACKGROUND_PERMITS;

/// Which share of the child cap a `kubectl` call draws from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    Interactive,
    Background,
    Stream,
}

tokio::task_local! {
    static LANE: Lane;
}

/// Run `f` with every `kubectl` call inside it on the background lane.
pub async fn background<F: std::future::Future>(f: F) -> F::Output {
    LANE.scope(Lane::Background, f).await
}

/// Run `f` with every `kubectl` call inside it outside the child cap.
pub async fn uncapped<F: std::future::Future>(f: F) -> F::Output {
    LANE.scope(Lane::Stream, f).await
}

/// The lane of the current task (`Interactive` outside any scope).
pub fn current_lane() -> Lane {
    LANE.try_with(|l| *l).unwrap_or(Lane::Interactive)
}

fn interactive_sem() -> &'static Semaphore {
    static SEM: OnceLock<Semaphore> = OnceLock::new();
    SEM.get_or_init(|| Semaphore::new(INTERACTIVE_PERMITS))
}

fn background_sem() -> &'static Semaphore {
    static SEM: OnceLock<Semaphore> = OnceLock::new();
    SEM.get_or_init(|| Semaphore::new(BACKGROUND_PERMITS))
}

async fn acquire_lane(lane: Lane) -> Result<Option<SemaphorePermit<'static>>> {
    let closed = |_| Error::Internal("k8s runner closed".into());
    let (fg, bg) = (interactive_sem(), background_sem());
    match lane {
        Lane::Stream => Ok(None),
        Lane::Background => bg.acquire().await.map(Some).map_err(closed),
        Lane::Interactive => {
            if let Ok(p) = fg.try_acquire() {
                return Ok(Some(p));
            }
            if let Ok(p) = bg.try_acquire() {
                return Ok(Some(p));
            }
            tokio::select! {
                p = fg.acquire() => p.map(Some).map_err(closed),
                p = bg.acquire() => p.map(Some).map_err(closed),
            }
        }
    }
}

/// Raw result of one CLI run (contract §1 `CliOutput`).
#[derive(Debug, Clone)]
pub struct CliOutput {
    pub status: i32,
    pub stdout: String,
    pub stderr: String,
    pub duration_ms: u64,
}

/// Run `program args…` with `env` added to the daemon environment, feeding
/// `stdin` when given, bounded by `timeout`. Non-zero exit is an error (see the
/// module doc for the classification); callers that want the raw exit use
/// [`run_raw`].
pub async fn run(
    program: &str,
    args: &[String],
    env: &[(String, String)],
    timeout: Duration,
    stdin: Option<&[u8]>,
) -> Result<CliOutput> {
    let out = run_raw(program, args, env, timeout, stdin).await?;
    if out.status != 0 {
        return Err(classify_failure(program, &out.stderr));
    }
    Ok(out)
}

/// Like [`run`] but a non-zero exit is returned as data, not an error. A
/// missing binary / spawn failure / timeout is still an error.
pub async fn run_raw(
    program: &str,
    args: &[String],
    env: &[(String, String)],
    timeout: Duration,
    stdin: Option<&[u8]>,
) -> Result<CliOutput> {
    // A spawn + its run (kubectl, k9s, aws): its own span, no argv.
    let run = run_raw_untraced(program, args, env, timeout, stdin);
    otto_telemetry::context::measure_result("k8s.cli.exec", run).await
}

async fn acquire_lane_until(
    program: &str,
    lane: Lane,
    timeout: Duration,
    deadline: tokio::time::Instant,
) -> Result<Option<SemaphorePermit<'static>>> {
    match tokio::time::timeout_at(deadline, acquire_lane(lane)).await {
        Ok(res) => res,
        Err(_) => Err(Error::Upstream(format!(
            "{program} busy: queued for {}s waiting for a kubectl slot",
            timeout.as_secs()
        ))),
    }
}

async fn run_raw_untraced(
    program: &str,
    args: &[String],
    env: &[(String, String)],
    timeout: Duration,
    stdin: Option<&[u8]>,
) -> Result<CliOutput> {
    let started = Instant::now();
    let deadline = tokio::time::Instant::now() + timeout;
    let _permit = acquire_lane_until(program, current_lane(), timeout, deadline).await?;
    if tokio::time::Instant::now() >= deadline {
        return Err(Error::Upstream(format!(
            "{program} busy: queued for {}s waiting for a kubectl slot",
            timeout.as_secs()
        )));
    }
    let mut cmd = Command::new(program);
    otto_core::aws_env::apply_aws_env(
        cmd.args(args),
        env.iter().map(|(k, v)| (k.as_str(), v.as_str())),
    )
    .stdin(if stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true);
    let mut child = cmd.spawn().map_err(|e| spawn_error(program, &e))?;
    if let Some(bytes) = stdin {
        if let Some(mut pipe) = child.stdin.take() {
            let owned = bytes.to_vec();
            // Write in a task so a child that never reads stdin can't deadlock
            // us against a full pipe; errors here surface as a non-zero exit.
            tokio::spawn(async move {
                let _ = pipe.write_all(&owned).await;
                let _ = pipe.shutdown().await;
            });
        }
    }
    let (status, stdout, stderr) = match tokio::time::timeout_at(
        deadline,
        read_raw_bounded(program, &mut child, MAX_RAW_STDOUT, MAX_RAW_STDERR),
    )
    .await
    {
        Ok(res) => res?,
        Err(_) => {
            return Err(Error::Upstream(format!(
                "{program} timed out after {}s",
                timeout.as_secs()
            )))
        }
    };
    Ok(CliOutput {
        status,
        stdout: bytes_to_string(stdout),
        stderr: bytes_to_string(stderr),
        duration_ms: started.elapsed().as_millis() as u64,
    })
}

fn bytes_to_string(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

/// Hard cap on stdout buffered by [`run_raw`] (32 MiB).
const MAX_RAW_STDOUT: usize = 32 * 1024 * 1024;
/// Hard cap on stderr retained by [`run_raw`] (1 MiB; extra bytes drained).
const MAX_RAW_STDERR: usize = 1024 * 1024;

async fn read_raw_bounded(
    program: &str,
    child: &mut tokio::process::Child,
    stdout_cap: usize,
    stderr_cap: usize,
) -> Result<(i32, Vec<u8>, Vec<u8>)> {
    use tokio::io::AsyncReadExt;
    let (Some(mut out), Some(mut err)) = (child.stdout.take(), child.stderr.take()) else {
        return Err(Error::Internal(format!("{program}: no stdio pipes")));
    };
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut obuf = vec![0u8; 64 * 1024];
    let mut ebuf = vec![0u8; 8 * 1024];
    let (mut out_done, mut err_done) = (false, false);
    while !(out_done && err_done) {
        tokio::select! {
            r = out.read(&mut obuf), if !out_done => {
                let n = r.map_err(|e| Error::Internal(format!("{program}: {e}")))?;
                if n == 0 {
                    out_done = true;
                } else if stdout.len().saturating_add(n) > stdout_cap {
                    let _ = child.start_kill();
                    let _ = child.wait().await;
                    return Err(Error::Upstream(format!(
                        "{program} output exceeded {stdout_cap} bytes limit"
                    )));
                } else {
                    stdout.extend_from_slice(&obuf[..n]);
                }
            }
            r = err.read(&mut ebuf), if !err_done => {
                let n = r.map_err(|e| Error::Internal(format!("{program}: {e}")))?;
                if n == 0 {
                    err_done = true;
                } else {
                    let take = n.min(stderr_cap.saturating_sub(stderr.len()));
                    stderr.extend_from_slice(&ebuf[..take]);
                }
            }
        }
    }
    let status = child
        .wait()
        .await
        .map_err(|e| Error::Internal(format!("{program}: {e}")))?
        .code()
        .unwrap_or(-1);
    Ok((status, stdout, stderr))
}

/// Bytes of stderr kept by [`run_raw_capped`] (the classification only
/// reads the first lines).
const CAPPED_STDERR: usize = 64 * 1024;

/// [`run_raw`] for an output whose size the caller does not control (a pod's
/// `/proxy` body): stdout is read incrementally and the child is killed once
/// `cap` bytes arrived, instead of `wait_with_output` buffering ALL of it
/// before any cap applies (S6-09). A capped run reports exit 0 — the cut was
/// ours — with `stdout` holding the first `cap` bytes.
pub async fn run_raw_capped(
    program: &str,
    args: &[String],
    env: &[(String, String)],
    timeout: Duration,
    cap: usize,
) -> Result<CliOutput> {
    use tokio::io::AsyncReadExt;
    let started = Instant::now();
    let deadline = tokio::time::Instant::now() + timeout;
    let _permit = acquire_lane_until(program, current_lane(), timeout, deadline).await?;
    if tokio::time::Instant::now() >= deadline {
        return Err(Error::Upstream(format!(
            "{program} busy: queued for {}s waiting for a kubectl slot",
            timeout.as_secs()
        )));
    }
    let mut cmd = Command::new(program);
    otto_core::aws_env::apply_aws_env(
        cmd.args(args),
        env.iter().map(|(k, v)| (k.as_str(), v.as_str())),
    )
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true);
    let mut child = cmd.spawn().map_err(|e| spawn_error(program, &e))?;
    let (Some(mut out), Some(mut err)) = (child.stdout.take(), child.stderr.take()) else {
        return Err(Error::Internal(format!("{program}: no stdio pipes")));
    };
    let read = async {
        let mut stdout: Vec<u8> = Vec::new();
        let mut stderr: Vec<u8> = Vec::new();
        let mut buf = vec![0u8; 64 * 1024];
        let mut ebuf = vec![0u8; 8 * 1024];
        let (mut out_done, mut err_done, mut capped) = (false, false, false);
        while !(out_done && err_done) {
            tokio::select! {
                r = out.read(&mut buf), if !out_done => {
                    let n = r?;
                    if n == 0 {
                        out_done = true;
                    } else {
                        let take = n.min(cap.saturating_sub(stdout.len()));
                        stdout.extend_from_slice(&buf[..take]);
                        if stdout.len() >= cap {
                            capped = true;
                            break;
                        }
                    }
                }
                r = err.read(&mut ebuf), if !err_done => {
                    let n = r?;
                    if n == 0 {
                        err_done = true;
                    } else {
                        let take = n.min(CAPPED_STDERR.saturating_sub(stderr.len()));
                        stderr.extend_from_slice(&ebuf[..take]);
                    }
                }
            }
        }
        let status = if capped {
            let _ = child.start_kill();
            let _ = child.wait().await;
            0
        } else {
            child.wait().await?.code().unwrap_or(-1)
        };
        Ok::<_, std::io::Error>((status, stdout, stderr))
    };
    // On timeout `read` (and its borrow of `child`) is dropped; `child` drops
    // at return and `kill_on_drop` ends the process.
    let (status, stdout, stderr) = match tokio::time::timeout_at(deadline, read).await {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => return Err(Error::Internal(format!("{program}: {e}"))),
        Err(_) => {
            return Err(Error::Upstream(format!(
                "{program} timed out after {}s",
                timeout.as_secs()
            )))
        }
    };
    Ok(CliOutput {
        status,
        stdout: bytes_to_string(stdout),
        stderr: bytes_to_string(stderr),
        duration_ms: started.elapsed().as_millis() as u64,
    })
}

/// Map a spawn error: ENOENT ⇒ the `not installed` invariant the UI relies on.
pub fn spawn_error(program: &str, e: &std::io::Error) -> Error {
    if e.kind() == std::io::ErrorKind::NotFound {
        return Error::Invalid(not_installed_message(program));
    }
    Error::Internal(format!("spawn {program}: {e}"))
}

/// The `not installed` message for a tool (kubectl / k9s).
pub fn not_installed_message(program: &str) -> String {
    let tool = std::path::Path::new(program)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(program);
    if tool == "kubectl" {
        NOT_INSTALLED_MSG.to_string()
    } else {
        format!("{tool} not installed — open the Kubernetes module to install it")
    }
}

/// Message prefix for an API server that rejected the credentials (KS-2) —
/// typically a stale cached exec token after an SSO re-login / rotated keys.
pub const CREDENTIALS_REJECTED_MSG: &str =
    "credentials rejected — re-authenticate (e.g. aws sso login), then Refresh";

/// Does this stderr say the API server rejected the credentials?
pub fn is_unauthorized_stderr(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("(unauthorized)")
        || lower.contains("you must be logged in")
        || lower.contains("error: unauthorized")
        || lower.contains("unauthorized:")
}

/// Is `e` the classified [`CREDENTIALS_REJECTED_MSG`] failure?
pub fn is_credentials_rejected(e: &Error) -> bool {
    matches!(e, Error::Invalid(m) if m.starts_with(CREDENTIALS_REJECTED_MSG))
}

/// Classify a non-zero kubectl exit from its stderr (contract §4.6).
pub fn classify_failure(program: &str, stderr: &str) -> Error {
    let first = first_meaningful_line(stderr);
    let lower = first.to_ascii_lowercase();
    // The sign-in relay's answer (gate.rs), wherever kubectl put it.
    if let Some(message) = otto_core::signin::signed_out_in(stderr) {
        return Error::Upstream(message.to_string());
    }
    // The relay could not connect. Behind an HTTP gate kubectl calls it Forbidden,
    // which is not the cluster's word. The last one is kubectl's own summary.
    if let Some(at) = stderr.rfind(crate::gate::UNREACHABLE) {
        return Error::Upstream(redact(&first_meaningful_line(&stderr[at..])));
    }
    // No sign-in, and kubectl shows where the gate sent it.
    if stderr.contains(".cloudflareaccess.com") {
        return Error::Invalid(otto_core::signin::GATE_WITHOUT_SIGNIN.into());
    }
    if is_unauthorized_stderr(stderr) {
        return Error::Invalid(format!("{CREDENTIALS_REJECTED_MSG}: {}", redact(&first)));
    }
    if lower.contains("forbidden") {
        return Error::Forbidden(format!("cluster RBAC: {}", redact(&first)));
    }
    if lower.contains("(notfound)")
        || lower.contains("not found") && lower.contains("error from server")
    {
        return Error::NotFound(redact(&first));
    }
    if lower.contains("executable file not found") || lower.contains("command not found") {
        return Error::Invalid(not_installed_message(program));
    }
    let tail = redact(&tail_lines(stderr, 6));
    let tool = std::path::Path::new(program)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(program);
    if tail.is_empty() {
        Error::Invalid(format!("{tool} failed"))
    } else {
        Error::Invalid(format!("{tool}: {tail}"))
    }
}

/// First non-blank stderr line (kubectl prefixes the real reason on line one).
pub fn first_meaningful_line(s: &str) -> String {
    s.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .to_string()
}

fn tail_lines(s: &str, n: usize) -> String {
    let lines: Vec<&str> = s.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let start = lines.len().saturating_sub(n);
    lines[start..].join("\n")
}

/// Redact secrets (tokens, keys, PEM blocks) before an error message leaves the
/// daemon — kubectl happily echoes bearer tokens on TLS/auth failures.
pub fn redact(s: &str) -> String {
    strip_aws_keys(&otto_core::redact::redact_text(s).value)
}

/// Blank AWS access-key ids (`AKIA…`/`ASIA…` + 16 upper-alnum) wherever they
/// appear — `otto_core::redact` only classifies whole whitespace-delimited
/// words, so `token=AKIA…` or `(AKIA…)` would slip through. EKS token errors
/// from the `aws eks get-token` exec plugin do embed them.
pub fn strip_aws_keys(s: &str) -> String {
    if !s.contains("AKIA") && !s.contains("ASIA") {
        return s.to_string();
    }
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < b.len() {
        let is_key = i + 20 <= b.len()
            && (b[i..].starts_with(b"AKIA") || b[i..].starts_with(b"ASIA"))
            && b[i + 4..i + 20]
                .iter()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
            && (i + 20 == b.len() || !b[i + 20].is_ascii_alphanumeric());
        if is_key {
            out.push_str("[redacted]");
            i += 20;
        } else {
            // Advance one UTF-8 scalar.
            let Some(ch) = s[i..].chars().next() else {
                break;
            };
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// A kubectl handle bound to one cluster: the base flags + injected env
/// (for `eks` clusters the linked AWS account's credentials, so the kubeconfig's
/// `aws eks get-token` exec plugin can mint a token).
#[derive(Debug, Clone)]
pub struct Kubectl {
    /// Program path (located binary, or bare `kubectl` for PATH lookup).
    pub program: String,
    /// Flags every call starts with — see [`base_args`].
    pub base: Vec<String>,
    /// Same flags without `--request-timeout`, for exec/logs -f/k9s streams.
    pub base_stream: Vec<String>,
    pub env: Vec<(String, String)>,
    /// URL path prefix from the active context's `cluster.server` (e.g.
    /// `"/k8s/clusters/c-k6cbk"` for Rancher proxies; `""` for root API servers).
    /// `kubectl get --raw` and `kubectl proxy` strip the server path when a
    /// request starts with `/`, so callers prepend this via [`Self::raw_path`].
    pub api_prefix: String,
    /// KS-2: set when this handle uses a CACHED exec-token overlay. On a
    /// credentials-rejected failure the runner calls it once — it drops the
    /// cached token and builds a fresh handle — and retries the call.
    pub reauth: Option<Reauth>,
}

/// Rebuild a handle after dropping a stale cached token (see [`Kubectl::reauth`]).
#[derive(Clone)]
pub struct Reauth(
    pub std::sync::Arc<dyn Fn() -> crate::BoxFut<'static, Result<Kubectl>> + Send + Sync + 'static>,
);

impl std::fmt::Debug for Reauth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Reauth(..)")
    }
}

/// Retry decision for KS-2: only a credentials-rejected failure on a handle
/// that used a cached overlay is worth one retry with a fresh token.
pub fn should_reauth(e: &Error, has_reauth: bool) -> bool {
    has_reauth && is_credentials_rejected(e)
}

/// §4.1: `["--kubeconfig", path?, "--context", ctx, "--request-timeout", "20s"]`
/// — `--kubeconfig` omitted when the row has no path (kubectl's own default
/// resolution). We never pass `-o wide`; `-o json` is appended per call.
pub fn base_args(cluster: &K8sCluster) -> Vec<String> {
    let mut v = base_args_stream(cluster);
    v.push("--request-timeout".into());
    v.push(REQUEST_TIMEOUT.into());
    v
}

/// Base flags WITHOUT `--request-timeout` — kubectl applies that value to the
/// underlying HTTP client, which would tear down a long-lived `exec` / `logs -f`
/// stream mid-flight. Only used for streaming invocations and PTY sessions.
pub fn base_args_stream(cluster: &K8sCluster) -> Vec<String> {
    let mut v = Vec::with_capacity(6);
    if let Some(p) = cluster
        .kubeconfig_path
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
    {
        v.push("--kubeconfig".into());
        v.push(p.to_string());
    }
    v.push("--context".into());
    v.push(cluster.context_name.clone());
    v
}

impl Kubectl {
    pub fn new(
        program: impl Into<String>,
        cluster: &K8sCluster,
        env: Vec<(String, String)>,
    ) -> Self {
        let api_prefix = kubeconfig_api_prefix(
            cluster.kubeconfig_path.as_deref(),
            &cluster.context_name,
            &env,
        );
        Self {
            program: program.into(),
            base: base_args(cluster),
            base_stream: base_args_stream(cluster),
            env,
            api_prefix,
            reauth: None,
        }
    }

    /// The kubeconfig server's base path prefix (e.g. `"/k8s/clusters/c-abc"`),
    /// or `""` when the API server is mounted at `/`.
    pub fn api_prefix(&self) -> &str {
        &self.api_prefix
    }

    /// Prefix a root-relative Kubernetes API path (e.g. `"/api/v1/..."`) with
    /// [`Self::api_prefix`] for `kubectl get --raw` and `kubectl proxy`.
    pub fn raw_path(&self, path: &str) -> String {
        apply_api_prefix(&self.api_prefix, path)
    }

    /// Attach the KS-2 re-auth hook (cached-overlay handles only).
    pub fn with_reauth(mut self, reauth: Reauth) -> Self {
        self.reauth = Some(reauth);
        self
    }

    /// Stable identity key for this handle's target cluster (kubeconfig + context),
    /// used for per-cluster admission limits and short-lived caches.
    pub(crate) fn cluster_key(&self) -> String {
        self.base_stream.join("\u{1f}")
    }

    /// Full argv for a non-streaming call: base flags + `args`.
    pub fn argv<I, S>(&self, args: I) -> Vec<String>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut v = self.base.clone();
        v.extend(args.into_iter().map(Into::into));
        v
    }

    /// Full argv for a streaming call (no `--request-timeout`).
    pub fn argv_stream<I, S>(&self, args: I) -> Vec<String>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut v = self.base_stream.clone();
        v.extend(args.into_iter().map(Into::into));
        v
    }

    /// Run `kubectl <base> <args>` with the default timeout.
    pub async fn run<I, S>(&self, args: I) -> Result<CliOutput>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.run_timeout(args, DEFAULT_TIMEOUT).await
    }

    pub async fn run_timeout<I, S>(&self, args: I, timeout: Duration) -> Result<CliOutput>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let args: Vec<String> = args.into_iter().map(Into::into).collect();
        let argv = self.argv(args.iter().cloned());
        tracing::debug!(program = %self.program, args = ?argv, "kubectl");
        match run(&self.program, &argv, &self.env, timeout, None).await {
            Err(e) if should_reauth(&e, self.reauth.is_some()) => {
                if let Some(reauth) = self.reauth.as_ref() {
                    tracing::info!(
                        "k8s: cached exec token rejected — dropping it and retrying once"
                    );
                    let fresh = (reauth.0)().await?;
                    let argv = fresh.argv(args);
                    run(&fresh.program, &argv, &fresh.env, timeout, None).await
                } else {
                    Err(e)
                }
            }
            other => other,
        }
    }

    /// Run a step whose NON-ZERO exit is an expected outcome (e.g. `rollout
    /// status` that is not complete yet), returning the raw output. Auth
    /// failures are still errors, never "not complete" (S6-16): a stale cached
    /// EKS token gets the same one re-auth retry as [`Self::run_timeout`], and
    /// a credentials rejection or `Forbidden` that persists is classified.
    pub async fn run_tolerant<I, S>(&self, args: I, timeout: Duration) -> Result<CliOutput>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        fn auth_failure(program: &str, out: &CliOutput) -> Option<Error> {
            if out.status == 0 {
                return None;
            }
            let e = classify_failure(program, &out.stderr);
            (is_credentials_rejected(&e)
                || e.code() == "signed_out"
                || out
                    .stderr
                    .as_bytes()
                    .windows(9)
                    .any(|w| w.eq_ignore_ascii_case(b"forbidden")))
            .then_some(e)
        }
        let args: Vec<String> = args.into_iter().map(Into::into).collect();
        let argv = self.argv(args.iter().cloned());
        let out = run_raw(&self.program, &argv, &self.env, timeout, None).await?;
        match auth_failure(&self.program, &out) {
            None => Ok(out),
            Some(e) if should_reauth(&e, self.reauth.is_some()) => {
                if let Some(reauth) = self.reauth.as_ref() {
                    tracing::info!(
                        "k8s: cached exec token rejected — dropping it and retrying once"
                    );
                    let fresh = (reauth.0)().await?;
                    let argv = fresh.argv(args);
                    let out = run_raw(&fresh.program, &argv, &fresh.env, timeout, None).await?;
                    match auth_failure(&fresh.program, &out) {
                        None => Ok(out),
                        Some(e) => Err(e),
                    }
                } else {
                    Err(e)
                }
            }
            Some(e) => Err(e),
        }
    }

    /// [`Self::run_timeout`] with stdout capped at `cap` bytes (see
    /// [`run_raw_capped`]); same re-auth retry and failure classification.
    pub async fn run_timeout_capped<I, S>(
        &self,
        args: I,
        timeout: Duration,
        cap: usize,
    ) -> Result<CliOutput>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        async fn once(
            program: &str,
            argv: &[String],
            env: &[(String, String)],
            timeout: Duration,
            cap: usize,
        ) -> Result<CliOutput> {
            let out = run_raw_capped(program, argv, env, timeout, cap).await?;
            if out.status != 0 {
                return Err(classify_failure(program, &out.stderr));
            }
            Ok(out)
        }
        let args: Vec<String> = args.into_iter().map(Into::into).collect();
        let argv = self.argv(args.iter().cloned());
        tracing::debug!(program = %self.program, args = ?argv, "kubectl (capped)");
        match once(&self.program, &argv, &self.env, timeout, cap).await {
            Err(e) if should_reauth(&e, self.reauth.is_some()) => {
                if let Some(reauth) = self.reauth.as_ref() {
                    tracing::info!(
                        "k8s: cached exec token rejected — dropping it and retrying once"
                    );
                    let fresh = (reauth.0)().await?;
                    let argv = fresh.argv(args);
                    once(&fresh.program, &argv, &fresh.env, timeout, cap).await
                } else {
                    Err(e)
                }
            }
            other => other,
        }
    }

    /// Run and parse stdout as JSON (`-o json` must be part of `args`).
    pub async fn json<I, S>(&self, args: I) -> Result<Value>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let out = self.run(args).await?;
        parse_json(&out.stdout)
    }
}

/// Prefix a root-relative Kubernetes API path with a server base path (e.g.
/// Rancher's `/k8s/clusters/c-abc`), avoiding double-prefixing.
pub fn apply_api_prefix(api_prefix: &str, path: &str) -> String {
    if api_prefix.is_empty() {
        return path.to_string();
    }
    if path == api_prefix
        || path
            .strip_prefix(api_prefix)
            .is_some_and(|rest| rest.starts_with('/') || rest.starts_with('?'))
    {
        return path.to_string();
    }
    if path.starts_with('/') {
        format!("{api_prefix}{path}")
    } else {
        format!("{api_prefix}/{path}")
    }
}

/// Extract a normalised path prefix from a kubeconfig `cluster.server` URL
/// (`https://rancher.example/k8s/clusters/c-abc/` → `"/k8s/clusters/c-abc"`,
/// `https://k8s.example:6443` → `""`).
pub fn extract_server_path_prefix(server: &str) -> String {
    let s = server.trim();
    let Some((_, after_scheme)) = s.split_once("://") else {
        return String::new();
    };
    let Some(slash) = after_scheme.find('/') else {
        return String::new();
    };
    let path_and_rest = &after_scheme[slash..];
    let path_only = path_and_rest.split(['?', '#']).next().unwrap_or("");
    let trimmed = path_only.trim_end_matches('/');
    if trimmed.is_empty() || trimmed == "/" {
        return String::new();
    }
    if trimmed.split('/').any(|seg| seg == "..")
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return String::new();
    }
    trimmed.to_string()
}

/// Extract the active context's `cluster.server` path prefix from one
/// kubeconfig YAML document.
pub fn server_path_prefix_from_yaml(yaml: &str, context_name: &str) -> Option<String> {
    server_path_prefix_from_yamls(&[yaml], context_name)
}

/// Extract the active context's `cluster.server` path prefix across one or
/// more kubeconfig YAML documents using client-go first-wins merge precedence
/// (`current-context`, `contexts`, and `clusters` may live in separate files in
/// a multi-file `KUBECONFIG`).
pub fn server_path_prefix_from_yamls<S: AsRef<str>>(
    yamls: &[S],
    context_name: &str,
) -> Option<String> {
    use std::collections::HashMap;
    let mut current_ctx: Option<String> = None;
    let mut contexts: HashMap<String, String> = HashMap::new();
    let mut clusters: HashMap<String, String> = HashMap::new();

    for raw in yamls {
        let Ok(doc) = serde_yaml::from_str::<Value>(raw.as_ref()) else {
            continue;
        };
        if current_ctx.is_none() {
            if let Some(c) = doc
                .get("current-context")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                current_ctx = Some(c.to_string());
            }
        }
        if let Some(list) = doc.get("contexts").and_then(Value::as_array) {
            for item in list {
                if let (Some(name), Some(cluster)) = (
                    item.get("name").and_then(Value::as_str),
                    item.pointer("/context/cluster").and_then(Value::as_str),
                ) {
                    contexts
                        .entry(name.to_string())
                        .or_insert_with(|| cluster.to_string());
                }
            }
        }
        if let Some(list) = doc.get("clusters").and_then(Value::as_array) {
            for item in list {
                if let (Some(name), Some(server)) = (
                    item.get("name").and_then(Value::as_str),
                    item.pointer("/cluster/server").and_then(Value::as_str),
                ) {
                    clusters
                        .entry(name.to_string())
                        .or_insert_with(|| server.to_string());
                }
            }
        }
    }

    let target_ctx = if context_name.trim().is_empty() {
        current_ctx.as_deref()?
    } else {
        context_name.trim()
    };
    let cluster_name = contexts.get(target_ctx)?;
    let server = clusters.get(cluster_name)?;
    Some(extract_server_path_prefix(server))
}

/// Resolve the active context's server path prefix from the kubeconfig file(s)
/// kubectl will load (merging multi-file `KUBECONFIG` lists with first-wins
/// precedence), memoised by `(all contributing (path, mtime), context)`.
fn kubeconfig_api_prefix(
    kubeconfig_path: Option<&str>,
    context_name: &str,
    env: &[(String, String)],
) -> String {
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::time::SystemTime;

    let files: Vec<PathBuf> =
        if let Some(p) = kubeconfig_path.map(str::trim).filter(|p| !p.is_empty()) {
            std::env::split_paths(p).collect()
        } else {
            let env_kc = env
                .iter()
                .find(|(k, _)| k == "KUBECONFIG")
                .map(|(_, v)| v.clone())
                .or_else(|| std::env::var("KUBECONFIG").ok())
                .filter(|v| !v.trim().is_empty());
            match env_kc {
                Some(v) => std::env::split_paths(&v).collect(),
                None => dirs::home_dir()
                    .map(|h| vec![h.join(".kube").join("config")])
                    .unwrap_or_default(),
            }
        };

    let mut existing: Vec<(PathBuf, u128)> = Vec::new();
    for path in files {
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if !meta.is_file() || meta.len() > 4 * 1024 * 1024 {
            continue;
        }
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        existing.push((path, mtime));
    }
    if existing.is_empty() {
        return String::new();
    }

    type ApiPrefixKey = (Vec<(PathBuf, u128)>, String);
    type ApiPrefixCache = Mutex<(u64, HashMap<ApiPrefixKey, (u64, String)>)>;
    static CACHE: OnceLock<ApiPrefixCache> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let ctx_key = context_name.trim().to_string();
    let key = (existing.clone(), ctx_key.clone());

    {
        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        let (tick, map) = &mut *guard;
        if let Some((used, cached)) = map.get_mut(&key) {
            *tick = tick.wrapping_add(1);
            *used = *tick;
            return cached.clone();
        }
    }

    let mut yamls = Vec::with_capacity(existing.len());
    for (path, _) in &existing {
        if let Ok(raw) = std::fs::read_to_string(path) {
            yamls.push(raw);
        }
    }
    let prefix = server_path_prefix_from_yamls(&yamls, &ctx_key).unwrap_or_default();

    {
        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        let (tick, map) = &mut *guard;
        *tick = tick.wrapping_add(1);
        let now_tick = *tick;
        if map.len() >= 128 && !map.contains_key(&key) {
            if let Some(lru) = map
                .iter()
                .min_by_key(|(_, (used, _))| *used)
                .map(|(k, _)| k.clone())
            {
                map.remove(&lru);
            }
        }
        map.insert(key, (now_tick, prefix.clone()));
    }
    prefix
}

/// Parse kubectl's JSON output; an empty stdout (e.g. `get` with nothing to
/// show in some versions) is an empty object rather than an error.
pub fn parse_json(stdout: &str) -> Result<Value> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return Ok(Value::Object(Default::default()));
    }
    serde_json::from_str(trimmed)
        .map_err(|e| Error::Upstream(format!("kubectl returned invalid JSON: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(script: &str) -> Kubectl {
        Kubectl {
            program: "sh".into(),
            base: vec!["-c".into(), script.into()],
            base_stream: vec![],
            env: vec![],
            api_prefix: String::new(),
            reauth: None,
        }
    }

    #[test]
    fn extracts_server_path_prefix_from_kubeconfig() {
        assert_eq!(
            extract_server_path_prefix("https://rancher-prod.msdbs.com/k8s/clusters/c-k6cbk"),
            "/k8s/clusters/c-k6cbk"
        );
        assert_eq!(
            extract_server_path_prefix("https://rancher-prod.msdbs.com/k8s/clusters/c-k6cbk/"),
            "/k8s/clusters/c-k6cbk"
        );
        assert_eq!(
            extract_server_path_prefix("https://k8sapi.msdbs.com:6448"),
            ""
        );
        assert_eq!(
            extract_server_path_prefix("https://k8sapi.msdbs.com:6448/"),
            ""
        );
        assert_eq!(
            apply_api_prefix("/k8s/clusters/c-k6cbk", "/api/v1/pods"),
            "/k8s/clusters/c-k6cbk/api/v1/pods"
        );
        assert_eq!(
            apply_api_prefix("/k8s/clusters/c-k6cbk", "/k8s/clusters/c-k6cbk/api/v1/pods"),
            "/k8s/clusters/c-k6cbk/api/v1/pods"
        );
        assert_eq!(apply_api_prefix("", "/api/v1/pods"), "/api/v1/pods");

        let yaml = r#"
apiVersion: v1
kind: Config
current-context: groove-prod
contexts:
  - name: groove-prod
    context:
      cluster: groove-prod
      user: u1
  - name: direct
    context:
      cluster: direct
      user: u2
clusters:
  - name: groove-prod
    cluster:
      server: https://rancher-prod.msdbs.com/k8s/clusters/c-k6cbk
  - name: direct
    cluster:
      server: https://k8s.example:6443
"#;
        assert_eq!(
            server_path_prefix_from_yaml(yaml, "groove-prod").as_deref(),
            Some("/k8s/clusters/c-k6cbk")
        );
        assert_eq!(
            server_path_prefix_from_yaml(yaml, "direct").as_deref(),
            Some("")
        );

        // Multi-file merged KUBECONFIG: context in file 1, cluster in file 2.
        let file1 = r#"
apiVersion: v1
kind: Config
current-context: prod-ctx
contexts:
  - name: prod-ctx
    context:
      cluster: rancher-cluster
      user: u1
"#;
        let file2 = r#"
apiVersion: v1
kind: Config
clusters:
  - name: rancher-cluster
    cluster:
      server: https://rancher-prod.msdbs.com/k8s/clusters/c-k6cbk
"#;
        assert_eq!(
            server_path_prefix_from_yamls(&[file1, file2], "").as_deref(),
            Some("/k8s/clusters/c-k6cbk")
        );
    }

    /// S6-16: a tolerant step (rollout status) reports "not complete" for an
    /// ordinary non-zero exit, but a credentials rejection or Forbidden is an
    /// error — and a stale cached token gets one re-auth retry.
    #[tokio::test]
    async fn tolerant_run_surfaces_auth_failures_and_reauths_once() {
        let pending = sh("echo 'Waiting for rollout'; exit 1")
            .run_tolerant(["x"], Duration::from_secs(10))
            .await
            .unwrap();
        assert_eq!(pending.status, 1);

        let e = sh("echo 'error: You must be logged in to the server (Unauthorized)' >&2; exit 1")
            .run_tolerant(["x"], Duration::from_secs(10))
            .await
            .unwrap_err();
        assert!(is_credentials_rejected(&e), "{e}");

        let e = sh("echo 'Error from server (Forbidden): nope' >&2; exit 1")
            .run_tolerant(["x"], Duration::from_secs(10))
            .await
            .unwrap_err();
        assert!(matches!(e, Error::Forbidden(_)), "{e}");

        let stale =
            sh("echo 'error: You must be logged in to the server (Unauthorized)' >&2; exit 1")
                .with_reauth(Reauth(std::sync::Arc::new(
                    || -> crate::BoxFut<'static, Result<Kubectl>> {
                        Box::pin(async { Ok(sh("echo 'rollout complete'")) })
                    },
                )));
        let out = stale
            .run_tolerant(["x"], Duration::from_secs(10))
            .await
            .unwrap();
        assert_eq!(out.status, 0);
        assert!(out.stdout.contains("rollout complete"));
    }

    #[tokio::test]
    async fn run_raw_capped_kills_an_endless_producer_at_the_cap() {
        // S6-09: `yes` never ends — `wait_with_output` would grow without
        // bound; the capped runner stops at `cap` bytes, well inside the
        // timeout, and reports the cut as success.
        let started = Instant::now();
        let out = run_raw_capped(
            "sh",
            &["-c".into(), "yes 0123456789".into()],
            &[],
            Duration::from_secs(20),
            100_000,
        )
        .await
        .unwrap();
        assert_eq!(out.status, 0);
        assert_eq!(out.stdout.len(), 100_000);
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[tokio::test]
    async fn run_raw_capped_passes_small_output_and_exit_codes_through() {
        let out = run_raw_capped(
            "sh",
            &["-c".into(), "printf hello; echo oops >&2; exit 3".into()],
            &[],
            Duration::from_secs(20),
            1000,
        )
        .await
        .unwrap();
        assert_eq!(out.status, 3);
        assert_eq!(out.stdout, "hello");
        assert!(out.stderr.contains("oops"));
    }
    use chrono::Utc;
    use otto_core::domain::Environment;
    use otto_state::K8sClusterSource;

    fn cluster(path: Option<&str>) -> K8sCluster {
        K8sCluster {
            id: "01".into(),
            name: "c".into(),
            source: K8sClusterSource::Kubeconfig,
            kubeconfig_path: path.map(str::to_string),
            context_name: "prod-eu".into(),
            default_namespace: None,
            aws_account_id: None,
            environment: Environment::Dev,
            color: None,
            known_namespaces: Vec::new(),
            params: serde_json::json!({}),
            capabilities: None,
            created_by: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            last_used_at: None,
        }
    }

    #[test]
    fn base_args_with_and_without_kubeconfig() {
        assert_eq!(
            base_args(&cluster(Some("/x/kube.yaml"))),
            vec![
                "--kubeconfig",
                "/x/kube.yaml",
                "--context",
                "prod-eu",
                "--request-timeout",
                "20s"
            ]
        );
        assert_eq!(
            base_args(&cluster(None)),
            vec!["--context", "prod-eu", "--request-timeout", "20s"]
        );
        // Blank path is treated as NULL (UI sends "" when the field is cleared).
        assert_eq!(base_args(&cluster(Some("  "))), base_args(&cluster(None)));
        assert_eq!(
            base_args_stream(&cluster(Some("/x/kube.yaml"))),
            vec!["--kubeconfig", "/x/kube.yaml", "--context", "prod-eu"]
        );
    }

    #[test]
    fn argv_appends_after_base() {
        let k = Kubectl::new("kubectl", &cluster(None), vec![]);
        assert_eq!(
            k.argv(["get", "pods", "-o", "json"]),
            vec![
                "--context",
                "prod-eu",
                "--request-timeout",
                "20s",
                "get",
                "pods",
                "-o",
                "json"
            ]
        );
        assert_eq!(
            k.argv_stream(["logs", "-f", "p"]),
            vec!["--context", "prod-eu", "logs", "-f", "p"]
        );
    }

    #[test]
    fn forbidden_is_classified_as_rbac() {
        let e = classify_failure(
            "kubectl",
            "Error from server (Forbidden): pods is forbidden: User \"dev\" cannot list resource \"pods\" in API group \"\" in the namespace \"kube-system\"\n",
        );
        match e {
            Error::Forbidden(m) => {
                assert!(
                    m.starts_with("cluster RBAC: Error from server (Forbidden)"),
                    "{m}"
                );
                assert!(!m.contains('\n'));
            }
            other => panic!("expected Forbidden, got {other:?}"),
        }
    }

    #[test]
    fn not_found_and_generic_failures() {
        assert!(matches!(
            classify_failure(
                "kubectl",
                "Error from server (NotFound): pods \"x\" not found"
            ),
            Error::NotFound(_)
        ));
        match classify_failure(
            "/opt/bin/kubectl",
            "error: the server doesn't have a resource type \"rollouts\"",
        ) {
            Error::Invalid(m) => assert_eq!(
                m,
                "kubectl: error: the server doesn't have a resource type \"rollouts\""
            ),
            other => panic!("{other:?}"),
        }
        assert!(
            matches!(classify_failure("kubectl", ""), Error::Invalid(m) if m == "kubectl failed")
        );
    }

    #[test]
    fn error_messages_are_redacted() {
        let stderr =
            "error: You must be logged in to the server (Unauthorized) token=AKIAIOSFODNN7EXAMPLE";
        match classify_failure("kubectl", stderr) {
            Error::Invalid(m) => {
                assert!(!m.contains("AKIAIOSFODNN7EXAMPLE"), "{m}");
                assert!(m.contains("[redacted]"));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn unauthorized_is_classified_as_credentials_rejected() {
        for stderr in [
            "error: You must be logged in to the server (Unauthorized)",
            "E1003 memcache.go:265] couldn't get current server API group list: the server has asked for the client to provide credentials\nerror: You must be logged in to the server (the server has asked for the client to provide credentials)",
            "Error from server (Unauthorized): pods is forbidden",
        ] {
            let e = classify_failure("kubectl", stderr);
            assert!(is_credentials_rejected(&e), "{stderr} => {e:?}");
        }
        assert!(!is_credentials_rejected(&classify_failure(
            "kubectl",
            "Error from server (NotFound): pods \"x\" not found"
        )));
    }

    #[test]
    fn reauth_only_for_rejected_credentials_with_a_hook() {
        let rejected = classify_failure("kubectl", "error: Unauthorized");
        assert!(should_reauth(&rejected, true));
        assert!(!should_reauth(&rejected, false));
        let other = classify_failure("kubectl", "error: boom");
        assert!(!should_reauth(&other, true));
    }

    #[test]
    fn missing_binary_is_not_installed() {
        let e = spawn_error(
            "kubectl",
            &std::io::Error::from(std::io::ErrorKind::NotFound),
        );
        assert!(matches!(e, Error::Invalid(m) if m == NOT_INSTALLED_MSG));
        let e = spawn_error(
            "/data/bin/k9s",
            &std::io::Error::from(std::io::ErrorKind::NotFound),
        );
        assert!(matches!(e, Error::Invalid(m) if m.starts_with("k9s not installed")));
    }

    #[tokio::test]
    async fn run_reports_enoent_as_not_installed() {
        let r = run(
            "/definitely/not/a/kubectl",
            &["version".to_string()],
            &[],
            Duration::from_secs(5),
            None,
        )
        .await;
        assert!(matches!(r, Err(Error::Invalid(m)) if m.contains("not installed")));
    }

    #[tokio::test]
    async fn run_raw_returns_exit_status_and_feeds_stdin() {
        let out = run_raw(
            "sh",
            &["-c".to_string(), "cat; exit 3".to_string()],
            &[],
            Duration::from_secs(5),
            Some(b"hello"),
        )
        .await
        .unwrap();
        assert_eq!(out.status, 3);
        assert_eq!(out.stdout, "hello");
        assert!(matches!(
            run("sh", &["-c".into(), "echo boom >&2; exit 1".into()], &[], Duration::from_secs(5), None).await,
            Err(Error::Invalid(m)) if m == "sh: boom"
        ));
    }

    #[tokio::test]
    async fn run_times_out() {
        let r = run(
            "sh",
            &["-c".to_string(), "sleep 5".to_string()],
            &[],
            Duration::from_millis(200),
            None,
        )
        .await;
        assert!(matches!(r, Err(Error::Upstream(m)) if m.contains("timed out")));
    }

    #[test]
    fn parse_json_tolerates_empty() {
        assert!(parse_json("  \n").unwrap().is_object());
        assert_eq!(parse_json("{\"a\":1}").unwrap()["a"], 1);
        assert!(parse_json("nope").is_err());
    }

    #[tokio::test]
    async fn read_raw_bounded_kills_and_rejects_oversized_stdout() {
        let mut child = Command::new("/bin/sh")
            .args(["-c", "dd if=/dev/zero bs=1024 count=64 2>/dev/null"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let err = read_raw_bounded("kubectl", &mut child, 4096, 1024)
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Upstream(ref m) if m.contains("exceeded 4096")));
    }

    /// P1-043: a CLI run is its own span.
    #[tokio::test]
    async fn a_cli_run_is_a_span() {
        let (out, names) = otto_telemetry::context::capture(run_raw(
            "sh",
            &["-c".into(), "echo hi".into()],
            &[],
            Duration::from_secs(10),
            None,
        ))
        .await;
        assert_eq!(out.unwrap().stdout.trim(), "hi");
        assert_eq!(names, ["k8s.cli.exec"]);
    }
}
