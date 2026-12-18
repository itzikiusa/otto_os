//! Process execution and host environment probing abstractions.
//!
//! All simulator commands run as explicit argv arrays (never via `/bin/sh -c`)
//! with strict timeouts. Behind [`CommandRunner`] and [`HostProbe`], production
//! uses [`SystemCommandRunner`] / [`SystemHostProbe`] while tests inject
//! deterministic fakes so every platform state and endpoint can be verified
//! even on hosts without Xcode runtimes or the Android SDK.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};

use crate::types::MAX_LOG_LINE_BYTES;

/// Specification for running a host CLI command.
#[derive(Debug, Clone)]
pub struct CmdSpec {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub stdin: Option<Vec<u8>>,
    pub timeout: Duration,
    pub max_output_bytes: Option<usize>,
}

impl CmdSpec {
    pub fn new(
        program: impl Into<String>,
        args: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        Self {
            program: program.into(),
            args: args.into_iter().map(Into::into).collect(),
            env: Vec::new(),
            stdin: None,
            timeout: Duration::from_secs(30),
            max_output_bytes: None,
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn with_stdin(mut self, stdin: Vec<u8>) -> Self {
        self.stdin = Some(stdin);
        self
    }

    pub fn with_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    pub fn with_max_output_bytes(mut self, max_bytes: usize) -> Self {
        self.max_output_bytes = Some(max_bytes);
        self
    }
}

/// Captured command output.
#[derive(Debug, Clone, Default)]
pub struct CmdOutput {
    pub exit_code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl CmdOutput {
    pub fn success(&self) -> bool {
        self.exit_code == 0
    }

    pub fn stdout_str(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    pub fn stderr_str(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }

    pub fn combined_err(&self) -> String {
        let err = self.stderr_str();
        let trimmed = err.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
        let out = self.stdout_str();
        let trimmed = out.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
        format!("exit code {}", self.exit_code)
    }
}

/// A handle to a live line-streaming child process (logcat / simctl log stream /
/// xcodebuild). Both stdout and stderr are drained concurrently into `rx`,
/// and the process exit code is delivered via `exit_rx`.
/// Dropping this handle cancels the reader tasks and kills the underlying child.
pub struct LogStreamHandle {
    pub rx: mpsc::Receiver<String>,
    pub exit_rx: oneshot::Receiver<i32>,
    abort: Option<tokio::task::AbortHandle>,
}

impl LogStreamHandle {
    pub fn new(
        rx: mpsc::Receiver<String>,
        exit_rx: oneshot::Receiver<i32>,
        abort: Option<tokio::task::AbortHandle>,
    ) -> Self {
        Self { rx, exit_rx, abort }
    }

    /// Wait for the streamed child process to exit and return its exit code
    /// (`-1` if the channel closed without a code).
    pub async fn wait_exit(&mut self) -> i32 {
        (&mut self.exit_rx).await.unwrap_or(-1)
    }
}

impl Drop for LogStreamHandle {
    fn drop(&mut self) {
        if let Some(a) = self.abort.take() {
            a.abort();
        }
    }
}

#[async_trait]
pub trait CommandRunner: Send + Sync {
    /// Run a command to completion, returning captured stdout/stderr.
    async fn run(&self, spec: CmdSpec) -> otto_core::Result<CmdOutput>;

    /// Run a command to completion with null stdin/stdout/stderr (used for
    /// `adb start-server` so the forked adb daemon never inherits piped FDs
    /// and hangs `wait_with_output()`).
    async fn run_silent(&self, spec: CmdSpec) -> otto_core::Result<i32>;

    /// Spawn a long-lived background process (e.g., `emulator -avd ...`) detached
    /// from the HTTP request lifecycle.
    async fn spawn_detached(&self, spec: CmdSpec) -> otto_core::Result<()>;

    /// Spawn a streaming command whose stdout and stderr lines are pushed over a channel.
    async fn spawn_log_stream(&self, spec: CmdSpec) -> otto_core::Result<LogStreamHandle>;

    /// Run a command and stream bounded stdout lines through `tx` up to
    /// `max_bytes` total output so large command output is filtered in O(ring)
    /// memory. Default delegates to `run` for test fakes.
    async fn stream_stdout_lines(
        &self,
        spec: CmdSpec,
        max_bytes: usize,
        tx: mpsc::Sender<String>,
    ) -> otto_core::Result<CmdOutput> {
        let out = self.run(spec).await?;
        let mut sent_bytes = 0usize;
        let mut slice = out.stdout.as_slice();
        if slice.ends_with(b"\n") {
            slice = &slice[..slice.len() - 1];
        }
        if !slice.is_empty() {
            for raw_line in slice.split(|&b| b == b'\n') {
                let line_bytes = raw_line
                    .split_last()
                    .filter(|(&last, _)| last == b'\r')
                    .map_or(raw_line, |(_, rest)| rest);
                let line = if line_bytes.len() > MAX_LOG_LINE_BYTES {
                    let mut s =
                        String::from_utf8_lossy(&line_bytes[..MAX_LOG_LINE_BYTES]).into_owned();
                    s.push_str("… [truncated]");
                    s
                } else {
                    String::from_utf8_lossy(line_bytes).into_owned()
                };
                sent_bytes = sent_bytes.saturating_add(line.len().saturating_add(1));
                if tx.send(line).await.is_err() || sent_bytes >= max_bytes {
                    break;
                }
            }
        }
        Ok(CmdOutput {
            exit_code: out.exit_code,
            stdout: Vec::new(),
            stderr: out.stderr,
        })
    }
}

/// Host filesystem and environment probe for dynamic SDK discovery.
pub trait HostProbe: Send + Sync {
    fn path_exists(&self, path: &Path) -> bool;
    fn is_executable(&self, path: &Path) -> bool;
    fn read_to_string(&self, path: &Path) -> Option<String>;
    fn list_dir(&self, path: &Path) -> Vec<String>;
    fn env_var(&self, key: &str) -> Option<String>;
    fn home_dir(&self) -> Option<PathBuf>;
    fn which(&self, bin: &str) -> Option<PathBuf>;
}

// ---------------------------------------------------------------------------
// Production implementations
// ---------------------------------------------------------------------------

async fn read_to_end_bounded<R: AsyncRead + Unpin>(
    mut reader: R,
    limit: usize,
) -> std::io::Result<(Vec<u8>, bool)> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 8192];
    let mut exceeded = false;
    loop {
        let n = reader.read(&mut tmp).await?;
        if n == 0 {
            break;
        }
        let remaining = limit.saturating_sub(buf.len());
        if remaining > 0 {
            let take = n.min(remaining);
            buf.extend_from_slice(&tmp[..take]);
            if n > take {
                exceeded = true;
            }
        } else {
            exceeded = true;
        }
    }
    Ok((buf, exceeded))
}

async fn read_bounded_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> std::io::Result<Option<String>> {
    let mut buf = Vec::new();
    let mut truncated = false;
    let mut saw_any = false;
    loop {
        let chunk = reader.fill_buf().await?;
        if chunk.is_empty() {
            break;
        }
        saw_any = true;
        if let Some(pos) = chunk.iter().position(|&b| b == b'\n') {
            if !truncated {
                let take = pos.min(max_bytes.saturating_sub(buf.len()));
                buf.extend_from_slice(&chunk[..take]);
                if pos > take {
                    truncated = true;
                }
            }
            reader.consume(pos + 1);
            break;
        }
        if !truncated {
            let take = chunk.len().min(max_bytes.saturating_sub(buf.len()));
            buf.extend_from_slice(&chunk[..take]);
            if chunk.len() > take {
                truncated = true;
            }
        }
        let len = chunk.len();
        reader.consume(len);
    }
    if !saw_any {
        return Ok(None);
    }
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    let mut s = String::from_utf8_lossy(&buf).into_owned();
    if truncated {
        s.push_str("… [truncated]");
    }
    Ok(Some(s))
}

#[derive(Debug, Default)]
pub struct SystemCommandRunner;

#[async_trait]
impl CommandRunner for SystemCommandRunner {
    async fn run(&self, spec: CmdSpec) -> otto_core::Result<CmdOutput> {
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if spec.stdin.is_some() {
            cmd.stdin(Stdio::piped());
        } else {
            cmd.stdin(Stdio::null());
        }
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().map_err(|e| {
            otto_core::Error::Upstream(format!("failed to spawn {}: {e}", spec.program))
        })?;
        let stdin_bytes = spec.stdin;
        if let Some(limit) = spec.max_output_bytes {
            let stdout = child.stdout.take();
            let stderr = child.stderr.take();
            let err_limit = limit.min(1024 * 1024);
            let prog = spec.program.clone();
            let res = tokio::time::timeout(spec.timeout, async move {
                if let Some(input) = stdin_bytes {
                    if let Some(mut stdin) = child.stdin.take() {
                        let _ = stdin.write_all(&input).await;
                        let _ = stdin.shutdown().await;
                    }
                }
                let out_fut = async {
                    match stdout {
                        Some(out) => read_to_end_bounded(out, limit).await,
                        None => Ok((Vec::new(), false)),
                    }
                };
                let err_fut = async {
                    match stderr {
                        Some(err) => read_to_end_bounded(err, err_limit).await,
                        None => Ok((Vec::new(), false)),
                    }
                };
                let (out_res, err_res, status_res) = tokio::join!(out_fut, err_fut, child.wait());
                let (stdout_buf, stdout_exceeded) = out_res?;
                let (stderr_buf, _) = err_res?;
                let status = status_res?;
                Ok::<_, std::io::Error>((status, stdout_buf, stderr_buf, stdout_exceeded))
            })
            .await
            .map_err(|_| {
                otto_core::Error::Upstream(format!(
                    "{} timed out after {}s",
                    spec.program,
                    spec.timeout.as_secs()
                ))
            })?
            .map_err(|e| {
                otto_core::Error::Upstream(format!("{} execution failed: {e}", spec.program))
            })?;
            let (status, stdout_buf, stderr_buf, stdout_exceeded) = res;
            if stdout_exceeded {
                return Err(otto_core::Error::PayloadTooLarge(format!(
                    "{prog} output exceeded {limit} byte limit"
                )));
            }
            return Ok(CmdOutput {
                exit_code: status.code().unwrap_or(-1),
                stdout: stdout_buf,
                stderr: stderr_buf,
            });
        }
        let out = tokio::time::timeout(spec.timeout, async move {
            if let Some(input) = stdin_bytes {
                if let Some(mut stdin) = child.stdin.take() {
                    let _ = stdin.write_all(&input).await;
                    let _ = stdin.shutdown().await;
                }
            }
            child.wait_with_output().await
        })
        .await
        .map_err(|_| {
            otto_core::Error::Upstream(format!(
                "{} timed out after {}s",
                spec.program,
                spec.timeout.as_secs()
            ))
        })?
        .map_err(|e| {
            otto_core::Error::Upstream(format!("{} execution failed: {e}", spec.program))
        })?;
        Ok(CmdOutput {
            exit_code: out.status.code().unwrap_or(-1),
            stdout: out.stdout,
            stderr: out.stderr,
        })
    }

    async fn run_silent(&self, spec: CmdSpec) -> otto_core::Result<i32> {
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().map_err(|e| {
            otto_core::Error::Upstream(format!("failed to spawn {}: {e}", spec.program))
        })?;
        let status = tokio::time::timeout(spec.timeout, child.wait())
            .await
            .map_err(|_| {
                otto_core::Error::Upstream(format!(
                    "{} timed out after {}s",
                    spec.program,
                    spec.timeout.as_secs()
                ))
            })?
            .map_err(|e| {
                otto_core::Error::Upstream(format!("{} execution failed: {e}", spec.program))
            })?;
        Ok(status.code().unwrap_or(-1))
    }

    async fn spawn_detached(&self, spec: CmdSpec) -> otto_core::Result<()> {
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().map_err(|e| {
            otto_core::Error::Upstream(format!("failed to spawn {}: {e}", spec.program))
        })?;
        // Reap the detached child when it eventually exits so Unix never keeps
        // a `<defunct>` zombie entry around in the daemon's process table.
        tokio::spawn(async move {
            let _ = child.wait().await;
        });
        Ok(())
    }

    async fn spawn_log_stream(&self, spec: CmdSpec) -> otto_core::Result<LogStreamHandle> {
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().map_err(|e| {
            otto_core::Error::Upstream(format!("failed to spawn {}: {e}", spec.program))
        })?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        // 64 * 8 KiB = 512 KiB aggregate queued log byte budget.
        let (tx, rx) = mpsc::channel::<String>(64);
        let (exit_tx, exit_rx) = oneshot::channel::<i32>();

        let handle = tokio::spawn(async move {
            // Drain stdout and stderr concurrently so neither pipe buffer can fill
            // and deadlock the child, then report the exit code.
            let out_tx = tx.clone();
            let out_task = tokio::spawn(async move {
                if let Some(out) = stdout {
                    let mut reader = BufReader::new(out);
                    while let Ok(Some(line)) =
                        read_bounded_line(&mut reader, MAX_LOG_LINE_BYTES).await
                    {
                        if out_tx.send(line).await.is_err() {
                            break;
                        }
                    }
                }
            });
            let err_tx = tx.clone();
            let err_task = tokio::spawn(async move {
                if let Some(err) = stderr {
                    let mut reader = BufReader::new(err);
                    while let Ok(Some(line)) =
                        read_bounded_line(&mut reader, MAX_LOG_LINE_BYTES).await
                    {
                        if err_tx.send(line).await.is_err() {
                            break;
                        }
                    }
                }
            });
            drop(tx);
            let _ = tokio::join!(out_task, err_task);
            let code = child.wait().await.ok().and_then(|s| s.code()).unwrap_or(-1);
            let _ = exit_tx.send(code);
        });
        Ok(LogStreamHandle::new(
            rx,
            exit_rx,
            Some(handle.abort_handle()),
        ))
    }

    async fn stream_stdout_lines(
        &self,
        spec: CmdSpec,
        max_bytes: usize,
        tx: mpsc::Sender<String>,
    ) -> otto_core::Result<CmdOutput> {
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().map_err(|e| {
            otto_core::Error::Upstream(format!("failed to spawn {}: {e}", spec.program))
        })?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let res = tokio::time::timeout(spec.timeout, async move {
            let out_fut = async move {
                let mut total = 0usize;
                if let Some(out) = stdout {
                    let mut reader = BufReader::new(out);
                    while let Some(line) =
                        read_bounded_line(&mut reader, MAX_LOG_LINE_BYTES).await?
                    {
                        total = total.saturating_add(line.len().saturating_add(1));
                        if tx.send(line).await.is_err() || total >= max_bytes {
                            break;
                        }
                    }
                }
                Ok::<(), std::io::Error>(())
            };
            let err_fut = async move {
                match stderr {
                    Some(err) => read_to_end_bounded(err, 64 * 1024).await.map(|(b, _)| b),
                    None => Ok(Vec::new()),
                }
            };
            let (out_res, err_res, status_res) = tokio::join!(out_fut, err_fut, child.wait());
            out_res?;
            let stderr_buf = err_res?;
            let status = status_res?;
            Ok::<_, std::io::Error>((status, stderr_buf))
        })
        .await
        .map_err(|_| {
            otto_core::Error::Upstream(format!(
                "{} timed out after {}s",
                spec.program,
                spec.timeout.as_secs()
            ))
        })?
        .map_err(|e| {
            otto_core::Error::Upstream(format!("{} execution failed: {e}", spec.program))
        })?;
        Ok(CmdOutput {
            exit_code: res.0.code().unwrap_or(-1),
            stdout: Vec::new(),
            stderr: res.1,
        })
    }
}

#[derive(Debug, Default)]
pub struct SystemHostProbe;

impl HostProbe for SystemHostProbe {
    fn path_exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn is_executable(&self, path: &Path) -> bool {
        if !path.is_file() {
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::metadata(path)
                .map(|m| (m.permissions().mode() & 0o111) != 0)
                .unwrap_or(false)
        }
        #[cfg(not(unix))]
        {
            true
        }
    }

    fn read_to_string(&self, path: &Path) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }

    #[allow(clippy::disallowed_methods)] // sync HostProbe impl: shallow single-level SDK dir check (10s cached)
    fn list_dir(&self, path: &Path) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(path) else {
            return Vec::new();
        };
        let mut out: Vec<String> = entries
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        out.sort();
        out
    }

    fn env_var(&self, key: &str) -> Option<String> {
        std::env::var(key).ok().filter(|v| !v.trim().is_empty())
    }

    fn home_dir(&self) -> Option<PathBuf> {
        dirs::home_dir()
    }

    fn which(&self, bin: &str) -> Option<PathBuf> {
        let path_var = std::env::var_os("PATH")?;
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(bin);
            if self.is_executable(&candidate) {
                return Some(candidate);
            }
        }
        // Fallback standard macOS Homebrew / system locations when launched under launchd.
        for fallback in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"] {
            let candidate = Path::new(fallback).join(bin);
            if self.is_executable(&candidate) {
                return Some(candidate);
            }
        }
        None
    }
}

// ---------------------------------------------------------------------------
// Test / fake implementations
// ---------------------------------------------------------------------------

#[cfg(any(test, feature = "test-util"))]
pub mod fake {
    use super::*;
    use std::collections::{HashMap, HashSet};
    use std::sync::{Arc, Mutex};

    type MatcherFn = Box<dyn Fn(&CmdSpec) -> Option<CmdOutput> + Send + Sync>;

    /// Deterministic command runner for unit and integration tests.
    #[derive(Clone, Default)]
    pub struct FakeCommandRunner {
        inner: Arc<Mutex<FakeRunnerInner>>,
    }

    #[derive(Default)]
    struct FakeRunnerInner {
        handlers: Vec<MatcherFn>,
        log_lines: Vec<String>,
        log_exit_code: i32,
        log_delay: Option<Duration>,
        recorded: Vec<(String, Vec<String>)>,
        detached: Vec<(String, Vec<String>)>,
    }

    impl FakeCommandRunner {
        pub fn new() -> Self {
            Self::default()
        }

        /// Register a matcher; later registrations take precedence so tests can
        /// override state transitions cleanly.
        pub fn on<F>(&self, f: F)
        where
            F: Fn(&CmdSpec) -> Option<CmdOutput> + Send + Sync + 'static,
        {
            self.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .handlers
                .push(Box::new(f));
        }

        pub fn on_exact(&self, program_suffix: &str, args: &[&str], out: CmdOutput) {
            let suffix = program_suffix.to_string();
            let expected: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
            self.on(move |spec| {
                let prog_matches =
                    spec.program == suffix || spec.program.ends_with(&format!("/{suffix}"));
                if prog_matches && spec.args == expected {
                    Some(out.clone())
                } else {
                    None
                }
            });
        }

        pub fn set_log_lines(&self, lines: Vec<String>) {
            self.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .log_lines = lines;
        }

        pub fn set_log_exit_code(&self, code: i32) {
            self.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .log_exit_code = code;
        }

        pub fn set_log_delay(&self, delay: Duration) {
            self.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .log_delay = Some(delay);
        }

        pub fn recorded(&self) -> Vec<(String, Vec<String>)> {
            self.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .recorded
                .clone()
        }

        pub fn clear_recorded(&self) {
            self.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .recorded
                .clear();
        }

        pub fn detached(&self) -> Vec<(String, Vec<String>)> {
            self.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .detached
                .clone()
        }
    }

    #[async_trait]
    impl CommandRunner for FakeCommandRunner {
        async fn run(&self, spec: CmdSpec) -> otto_core::Result<CmdOutput> {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .recorded
                .push((spec.program.clone(), spec.args.clone()));
            for handler in guard.handlers.iter().rev() {
                if let Some(out) = handler(&spec) {
                    return Ok(out);
                }
            }
            Ok(CmdOutput {
                exit_code: 1,
                stdout: Vec::new(),
                stderr: format!("unmocked command: {} {:?}", spec.program, spec.args).into_bytes(),
            })
        }

        async fn run_silent(&self, spec: CmdSpec) -> otto_core::Result<i32> {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .recorded
                .push((spec.program.clone(), spec.args.clone()));
            for handler in guard.handlers.iter().rev() {
                if let Some(out) = handler(&spec) {
                    return Ok(out.exit_code);
                }
            }
            Ok(0)
        }

        async fn spawn_detached(&self, spec: CmdSpec) -> otto_core::Result<()> {
            self.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .detached
                .push((spec.program, spec.args));
            Ok(())
        }

        async fn spawn_log_stream(&self, spec: CmdSpec) -> otto_core::Result<LogStreamHandle> {
            let (lines, exit_code, delay) = {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                guard
                    .recorded
                    .push((spec.program.clone(), spec.args.clone()));
                (
                    guard.log_lines.clone(),
                    guard.log_exit_code,
                    guard.log_delay,
                )
            };
            let (tx, rx) = mpsc::channel(64);
            let (exit_tx, exit_rx) = oneshot::channel();
            let h = tokio::spawn(async move {
                if let Some(d) = delay {
                    tokio::time::sleep(d).await;
                }
                for line in lines {
                    if tx.send(line).await.is_err() {
                        break;
                    }
                }
                let _ = exit_tx.send(exit_code);
            });
            Ok(LogStreamHandle::new(rx, exit_rx, Some(h.abort_handle())))
        }
    }

    /// Deterministic host filesystem & environment probe for tests.
    #[derive(Clone, Default)]
    pub struct FakeHostProbe {
        inner: Arc<Mutex<FakeProbeInner>>,
    }

    #[derive(Default)]
    struct FakeProbeInner {
        existing: HashSet<PathBuf>,
        executables: HashSet<PathBuf>,
        files: HashMap<PathBuf, String>,
        dirs: HashMap<PathBuf, Vec<String>>,
        envs: HashMap<String, String>,
        bins: HashMap<String, PathBuf>,
        home: Option<PathBuf>,
    }

    impl FakeHostProbe {
        pub fn new() -> Self {
            let p = Self::default();
            p.set_home("/Users/tester");
            p
        }

        pub fn set_home(&self, home: impl Into<PathBuf>) {
            self.inner.lock().unwrap_or_else(|e| e.into_inner()).home = Some(home.into());
        }

        pub fn add_path(&self, path: impl Into<PathBuf>) {
            self.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .existing
                .insert(path.into());
        }

        pub fn add_executable(&self, path: impl Into<PathBuf>) {
            let p = path.into();
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.existing.insert(p.clone());
            g.executables.insert(p);
        }

        pub fn add_file(&self, path: impl Into<PathBuf>, content: impl Into<String>) {
            let p = path.into();
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.existing.insert(p.clone());
            g.files.insert(p, content.into());
        }

        pub fn add_dir(&self, path: impl Into<PathBuf>, entries: Vec<String>) {
            let p = path.into();
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.existing.insert(p.clone());
            g.dirs.insert(p, entries);
        }

        pub fn set_env(&self, key: impl Into<String>, value: impl Into<String>) {
            self.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .envs
                .insert(key.into(), value.into());
        }

        pub fn add_which(&self, bin: impl Into<String>, path: impl Into<PathBuf>) {
            let p = path.into();
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.existing.insert(p.clone());
            g.executables.insert(p.clone());
            g.bins.insert(bin.into(), p);
        }
    }

    impl HostProbe for FakeHostProbe {
        fn path_exists(&self, path: &Path) -> bool {
            self.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .existing
                .contains(path)
        }

        fn is_executable(&self, path: &Path) -> bool {
            self.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .executables
                .contains(path)
        }

        fn read_to_string(&self, path: &Path) -> Option<String> {
            self.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .files
                .get(path)
                .cloned()
        }

        fn list_dir(&self, path: &Path) -> Vec<String> {
            self.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .dirs
                .get(path)
                .cloned()
                .unwrap_or_default()
        }

        fn env_var(&self, key: &str) -> Option<String> {
            self.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .envs
                .get(key)
                .cloned()
        }

        fn home_dir(&self) -> Option<PathBuf> {
            self.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .home
                .clone()
        }

        fn which(&self, bin: &str) -> Option<PathBuf> {
            self.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .bins
                .get(bin)
                .cloned()
        }
    }

    pub fn ok_out(stdout: impl Into<Vec<u8>>) -> CmdOutput {
        CmdOutput {
            exit_code: 0,
            stdout: stdout.into(),
            stderr: Vec::new(),
        }
    }

    pub fn err_out(stderr: impl Into<Vec<u8>>) -> CmdOutput {
        CmdOutput {
            exit_code: 1,
            stdout: Vec::new(),
            stderr: stderr.into(),
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn spawn_detached_reaps_exited_child_without_zombie() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("child.pid");
        let runner = SystemCommandRunner;
        runner
            .spawn_detached(CmdSpec::new(
                "/bin/sh",
                [
                    "-c".to_string(),
                    format!("echo $$ > '{}'", pid_file.display()),
                ],
            ))
            .await
            .unwrap();
        let mut pid = None;
        for _ in 0..40 {
            if let Ok(s) = tokio::fs::read_to_string(&pid_file).await {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    pid = Some(trimmed.to_string());
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let pid = pid.expect("detached child should write its pid");
        // Wait briefly for the spawned reaper task to `wait()` the exited child.
        let mut reaped = false;
        for _ in 0..40 {
            let out = tokio::process::Command::new("/bin/ps")
                .args(["-o", "stat=", "-p", &pid])
                .output()
                .await
                .unwrap();
            let stat = String::from_utf8_lossy(&out.stdout);
            if stat.trim().is_empty() {
                reaped = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            reaped,
            "detached child pid {pid} should be reaped, not zombie"
        );
    }
}
