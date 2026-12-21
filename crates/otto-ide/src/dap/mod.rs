//! Full Debug Adapter Protocol (DAP) Engine (`crates/otto-ide/src/dap`).
//!
//! Architecture:
//! - [`wire`]: Hardened `Content-Length` DAP framing (`MAX_MESSAGE_BYTES = 16 MiB`).
//! - [`adapters`]: Language-aware adapter discovery & launch/attach builders for
//!   Go (`dlv dap`), Python (`debugpy.adapter` + zero-install stdlib `bdb` bridge),
//!   Rust (`codelldb` / `lldb-dap` + `cargo --message-format=json` artifact locator),
//!   JavaScript/TypeScript (`js-debug` + zero-install Node V8 Inspector bridge),
//!   Java (`java-debug` + zero-install `jdb`/JDWP bridge), and runtime IDE plugins.
//! - [`session`]: Stateful [`DapManager`] managing live debug sessions, breakpoint
//!   sync, stepping, variable expansion, REPL evaluation, automatic `stopped`
//!   inspection, IntelliJ-style inline ghost variable values, and SSE broadcasts.

pub mod adapters;
pub(crate) mod adapters_cpp;
pub(crate) mod adapters_dotnet;
pub(crate) mod adapters_env;
pub(crate) mod adapters_go_py;
pub(crate) mod adapters_js_tests;
pub(crate) mod adapters_jvm_js;
mod adapters_kotest;
pub(crate) mod adapters_py;
pub(crate) mod adapters_rust_sh;
pub(crate) mod adapters_shell;
pub(crate) mod adapters_zig;
pub(crate) mod java_bridge;
pub(crate) mod lldb_bridge;
pub(crate) mod node_bridge;
pub(crate) mod processes;
pub(crate) mod py_bridge;
pub(crate) mod rust_build_cache;
mod rust_build_depinfo;
pub mod session;
pub(crate) mod session_children;
pub mod session_diagnostics;
pub(crate) mod session_entry;
pub(crate) mod session_inline;
pub(crate) mod session_inspect;
mod session_memory;
pub(crate) mod session_steps;
pub(crate) mod session_transport;
pub(crate) mod shell_bridge;
#[cfg(unix)]
mod shell_bridge_eval;
mod shell_prelude;
pub mod source_binding;
pub(crate) mod start_error;
pub mod wire;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use otto_core::{Error, Result};
use otto_ssh::{SshTunnel, SshTunnelConfig};
use tokio::process::{Child, Command};

use crate::types::{IdeSshSpec, IdeTargetKind, IdeTargetSpec};

pub use adapters::{resolve_dap_adapter, DapAdapterTransport, ResolvedDapAdapter};
pub use java_bridge::JavaJdwpBridgeSpec;
pub type JavaJdbBridgeSpec = JavaJdwpBridgeSpec;
pub use node_bridge::NodeInspectorBridgeSpec;
pub use session::{DapManager, DapSessionResourceMetrics, DapStartContext, DapStopSignal};
pub use session_diagnostics::{
    annotate_db_watch_visibility, compare_stop_variables, evaluate_watch_pause_freshness,
    explain_skipped_breakpoints, group_exceptions_by_project_frame, highlight_blocked_lock_owners,
    link_log_line_to_stop, plan_watch_evaluation_for_step, retain_selected_watches_for_restart,
    AdapterBreakpointResponse, AutoStepWatchBudget, BlockedLockHighlight, CapturedExceptionEvent,
    ChangedVariableEntry, DbIsolationLevel, DbWatchTxContext, DbWatchVisibilityAnnotation,
    DebuggerStopMarker, ExceptionFrameGroup, LogStopLink, SkippedBreakpointCategory,
    SkippedBreakpointExplanation, StopVariableComparison, ThreadLockReport,
    UnityDomainReloadReport, UnityDomainReloadTracker, UnityFailedBreakpointBinding,
    WatchEvalAction, WatchEvalPlanItem, WatchExpressionItem, WatchPauseFreshness,
};
pub use shell_bridge::ShellBridgeSpec;
pub use source_binding::{
    check_before_step, load_source_at_revision, verify_source_bindings, BuildArtifactFingerprint,
    FileBindingCheck, RebuildPrompt, SourceBindingAction, SourceBindingReport, SourceBindingStatus,
    SourceMismatchReason, StepPreflightVerdict,
};
pub use wire::{DapEvent, DapMessage, DapReader, DapRequest, DapResponse, DapWriter};

/// Owns background child processes, Unix process-group IDs, temp IPC dirs, and SSH tunnels.
#[derive(Default)]
pub struct BridgeGuard {
    children: Mutex<Vec<Child>>,
    pgids: Mutex<Vec<u32>>,
    tunnels: Mutex<Vec<SshTunnel>>,
    temp_dirs: Mutex<Vec<PathBuf>>,
    companions: Mutex<Vec<Arc<BridgeGuard>>>,
    /// A companion's output lines (`dotnet test`), forwarded to the session console.
    output: Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<String>>>,
    /// Set by [`Self::kill_all`] (Stop): a build the bridge runs meanwhile (HotSwap) stops too.
    killed: Arc<std::sync::atomic::AtomicBool>,
}

impl BridgeGuard {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub(crate) fn push_companion(&self, other: Arc<BridgeGuard>) {
        if let Ok(mut guard) = self.companions.lock() {
            guard.push(other);
        }
    }

    pub(crate) fn set_output(&self, rx: tokio::sync::mpsc::UnboundedReceiver<String>) {
        *self.output.lock().unwrap_or_else(|e| e.into_inner()) = Some(rx);
    }

    pub(crate) fn take_output(&self) -> Option<tokio::sync::mpsc::UnboundedReceiver<String>> {
        self.output.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    pub(crate) fn has_companion(&self) -> bool {
        self.companions.lock().is_ok_and(|c| !c.is_empty())
    }

    /// The exit code of the first companion's process, once it has exited.
    pub(crate) fn companion_exit_code(&self) -> Option<i32> {
        let comps = self.companions.lock().ok()?;
        let mut children = comps.first()?.children.lock().ok()?;
        let status = children.first_mut()?.try_wait().ok()??;
        Some(status.code().unwrap_or(-1))
    }

    pub(crate) fn push_child(&self, child: Child) {
        if let Some(pid) = child.id() {
            if let Ok(mut pg) = self.pgids.lock() {
                pg.push(pid);
            }
        }
        if let Ok(mut guard) = self.children.lock() {
            guard.push(child);
        }
    }

    pub(crate) fn push_tunnel(&self, tunnel: SshTunnel) {
        if let Ok(mut guard) = self.tunnels.lock() {
            guard.push(tunnel);
        }
    }

    pub(crate) fn push_temp_dir(&self, dir: PathBuf) {
        if let Ok(mut guard) = self.temp_dirs.lock() {
            guard.push(dir);
        }
    }

    pub(crate) fn pids(&self) -> Vec<u32> {
        self.pgids.lock().map(|g| g.clone()).unwrap_or_default()
    }

    /// The cancel flag [`Self::kill_all`] sets.
    pub(crate) fn killed_flag(&self) -> Arc<std::sync::atomic::AtomicBool> {
        Arc::clone(&self.killed)
    }

    pub(crate) fn kill_all(&self) {
        self.killed
            .store(true, std::sync::atomic::Ordering::Release);
        #[cfg(unix)]
        let pgids_to_kill: Vec<u32> = self
            .pgids
            .lock()
            .map(|mut g| g.drain(..).collect())
            .unwrap_or_default();
        if let Ok(mut guard) = self.children.lock() {
            for child in guard.iter_mut() {
                let _ = child.start_kill();
            }
            guard.clear();
        }
        if let Ok(mut guard) = self.tunnels.lock() {
            guard.clear();
        }
        let dirs_to_remove: Vec<PathBuf> = self
            .temp_dirs
            .lock()
            .map(|mut d| d.drain(..).collect())
            .unwrap_or_default();

        let companions_to_kill: Vec<Arc<BridgeGuard>> = self
            .companions
            .lock()
            .map(|mut c| c.drain(..).collect())
            .unwrap_or_default();
        for comp in companions_to_kill {
            comp.kill_all();
        }

        #[cfg(unix)]
        for pgid in pgids_to_kill {
            crate::lsp_host::pool_spawn::terminate_process_group(pgid);
        }

        if !dirs_to_remove.is_empty() {
            std::thread::spawn(move || {
                for d in dirs_to_remove {
                    #[allow(clippy::disallowed_methods)] // dedicated cleanup OS thread
                    let _ = std::fs::remove_dir_all(d);
                }
            });
        }
    }
}

impl Drop for BridgeGuard {
    fn drop(&mut self) {
        self.kill_all();
    }
}

/// Validate and convert [`IdeSshSpec`] into [`SshTunnelConfig`].
pub(crate) fn ssh_tunnel_config(ssh: &IdeSshSpec) -> Result<SshTunnelConfig> {
    ssh.to_ssh_tunnel_config()
}

fn build_ssh_remote_command(
    ssh: &IdeSshSpec,
    command: &str,
    args: &[String],
    cwd: &str,
    env: &BTreeMap<String, String>,
    kill_on_stdin_eof: bool,
) -> Result<(Command, Option<Vec<u8>>)> {
    for k in env.keys() {
        if !crate::target::ssh_exec::valid_env_key(k) {
            return Err(Error::Invalid(format!(
                "invalid environment variable name '{k}'"
            )));
        }
    }
    let (mut ssh_args, dest) = crate::target::ssh_exec::build_ssh_cli_args(ssh, None)?;
    let exec_line = crate::target::ssh_exec::build_remote_exec_line(cwd, command, args, env);
    let env_preamble = crate::target::ssh_exec::build_remote_stdin_env_preamble(env);
    let remote_body = if kill_on_stdin_eof {
        crate::target::ssh_exec::wrap_remote_stdio_with_eof_kill_and_env(
            &exec_line,
            env_preamble.as_ref().map(|(r, _)| r.as_str()),
        )
    } else {
        match env_preamble.as_ref() {
            Some((reader, _)) => format!("{reader} {exec_line}"),
            None => exec_line,
        }
    };
    ssh_args.push("--".into());
    ssh_args.push(dest);
    ssh_args.push(format!(
        "sh -lc {}",
        crate::target::ssh_exec::posix_quote(&remote_body)
    ));
    let mut cmd = Command::new("ssh");
    cmd.args(&ssh_args).kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    Ok((cmd, env_preamble.map(|(_, b)| b)))
}

/// Spawn a child process with piped stdio on either a Local or Remote SSH target.
///
/// Clears ambient daemon environment variables before applying `env` so non-root
/// debug subprocesses never inherit daemon credentials or cloud tokens.
pub(crate) async fn spawn_target_process(
    target: &IdeTargetSpec,
    ssh: Option<&IdeSshSpec>,
    command: &str,
    args: &[String],
    cwd: &str,
    env: &BTreeMap<String, String>,
) -> Result<Child> {
    target.validate()?;
    match target.kind {
        IdeTargetKind::Local => {
            let mut cmd = Command::new(command);
            cmd.args(args)
                .current_dir(cwd)
                .env_clear()
                .envs(crate::environments::shell_env::collect_safe_non_root_base_env())
                .envs(env)
                .kill_on_drop(true)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            #[cfg(unix)]
            cmd.process_group(0);
            cmd.spawn()
                .map_err(|e| Error::Upstream(format!("failed to spawn '{command}': {e}")))
        }
        IdeTargetKind::Ssh => {
            let spec = ssh.ok_or_else(|| {
                Error::Invalid("SSH connection metadata required for remote debug target".into())
            })?;
            let (mut cmd, preamble) =
                build_ssh_remote_command(spec, command, args, cwd, env, true)?;
            cmd.stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            let mut child = cmd.spawn().map_err(|e| {
                Error::Upstream(format!("failed to spawn remote '{command}' via ssh: {e}"))
            })?;
            crate::target::ssh_exec::write_ssh_env_preamble(&mut child, preamble, false).await?;
            Ok(child)
        }
    }
}

/// Execute a bounded probe/build command on the target and capture stdout/stderr
/// (the last [`crate::proc_group::HELPER_OUTPUT_CAP`] bytes of each).
pub(crate) async fn run_target_command(
    target: &IdeTargetSpec,
    ssh: Option<&IdeSshSpec>,
    command: &str,
    args: &[String],
    cwd: &str,
    env: &BTreeMap<String, String>,
    timeout: Duration,
) -> Result<std::process::Output> {
    target.validate()?;
    let child = match target.kind {
        IdeTargetKind::Local => {
            let mut cmd = Command::new(command);
            cmd.args(args)
                .current_dir(cwd)
                .env_clear()
                .envs(crate::environments::shell_env::collect_safe_non_root_base_env())
                .envs(env)
                .kill_on_drop(true)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            #[cfg(unix)]
            cmd.process_group(0);
            cmd.spawn()
                .map_err(|e| Error::Upstream(format!("failed to spawn '{command}': {e}")))?
        }
        IdeTargetKind::Ssh => {
            let spec = ssh.ok_or_else(|| {
                Error::Invalid("SSH connection metadata required for remote debug target".into())
            })?;
            let (mut cmd, preamble) =
                build_ssh_remote_command(spec, command, args, cwd, env, false)?;
            if preamble.is_some() {
                cmd.stdin(Stdio::piped());
            } else {
                cmd.stdin(Stdio::null());
            }
            cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
            let mut c = cmd.spawn().map_err(|e| {
                Error::Upstream(format!("failed to spawn remote '{command}' via ssh: {e}"))
            })?;
            if preamble.is_some() {
                crate::target::ssh_exec::write_ssh_env_preamble(&mut c, preamble, true).await?;
            }
            c
        }
    };
    // Its own process group: a timeout, or this future being dropped by a Stop
    // that cancels a debug start, kills the whole group (cargo's rustc
    // children, `sh -lc`'s javac), and each stream is capped.
    match crate::proc_group::wait_bounded(child, timeout, crate::proc_group::HELPER_OUTPUT_CAP)
        .await
    {
        Ok(out) => Ok(out),
        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => Err(Error::Upstream(format!(
            "'{command}' timed out after {}s",
            timeout.as_secs()
        ))),
        Err(e) => Err(Error::Upstream(format!("'{command}' failed: {e}"))),
    }
}

/// POSIX shell lines that create (or verify) `$HOME/.otto/cache/<sub>` as `DIR`: every
/// level owned by the SSH user, `0700`, never a symlink — never the shared `/tmp` (SEC3-1).
pub(crate) fn ssh_private_cache_dir_script(sub: &str) -> String {
    format!(
        "set -eu\n\
         umask 077\n\
         BASE=\"$HOME/.otto\"\n\
         CACHE=\"$BASE/cache\"\n\
         DIR=\"$CACHE/{sub}\"\n\
         for d in \"$BASE\" \"$CACHE\" \"$DIR\"; do\n\
           if [ -L \"$d\" ]; then echo 'otto: refusing symlink cache dir' >&2; exit 1; fi\n\
           if [ ! -d \"$d\" ]; then mkdir -m 700 \"$d\"; fi\n\
           if [ ! -O \"$d\" ]; then echo 'otto: cache dir not owned by SSH user' >&2; exit 1; fi\n\
           chmod 700 \"$d\"\n\
         done\n"
    )
}

/// The SSH user's private `$HOME/.otto/cache/<sub>` directory (absolute path) for the
/// executables a debug start builds, so another host user can't swap the binary the
/// debugger launches (SEC3-1).
pub(crate) async fn ssh_private_cache_dir(
    target: &IdeTargetSpec,
    ssh: Option<&IdeSshSpec>,
    sub: &str,
    cwd: &str,
    env: &BTreeMap<String, String>,
) -> Result<String> {
    let script = format!(
        "{}printf 'DIR:%s\\n' \"$DIR\"\n",
        ssh_private_cache_dir_script(sub)
    );
    let out = run_target_command(
        target,
        ssh,
        "sh",
        &["-c".into(), script],
        cwd,
        env,
        crate::proc_group::BUILD_STEP_TIMEOUT,
    )
    .await?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|l| l.trim().strip_prefix("DIR:"))
        .filter(|d| out.status.success() && d.starts_with('/'))
        .map(String::from)
        .ok_or_else(|| {
            Error::Upstream(format!(
                "cannot prepare private debug directory on the SSH host: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ))
        })
}

/// Read source file text safely (local disk confined to workspace roots + `secret_paths` guard,
/// or remote SSH) for computing IntelliJ-style inline ghost variable values around `paused_line`.
pub(crate) async fn read_target_file_for_inline(
    target: &IdeTargetSpec,
    ssh: Option<&IdeSshSpec>,
    path: &str,
    caller_is_root: bool,
) -> Option<String> {
    const MAX_INLINE_FILE_BYTES: u64 = 512 * 1024;
    match target.kind {
        IdeTargetKind::Local => {
            let candidate = if std::path::Path::new(path).is_absolute() {
                PathBuf::from(path)
            } else {
                PathBuf::from(&target.root).join(path)
            };
            let canon = tokio::fs::canonicalize(&candidate).await.ok()?;
            if !caller_is_root {
                if crate::target::enforce_non_root_path(&canon).is_err() {
                    return None;
                }
                let mut allowed = false;
                for r in std::iter::once(target.root.clone()).chain(target.merged_extra_roots()) {
                    if let Ok(cr) = tokio::fs::canonicalize(&r).await {
                        if canon.starts_with(&cr) {
                            allowed = true;
                            break;
                        }
                    }
                }
                if !allowed {
                    return None;
                }
            }
            let meta = tokio::fs::metadata(&canon).await.ok()?;
            if !meta.is_file() || meta.len() > MAX_INLINE_FILE_BYTES {
                return None;
            }
            tokio::fs::read_to_string(&canon).await.ok()
        }
        IdeTargetKind::Ssh => {
            let args = vec![
                "-c".to_string(),
                MAX_INLINE_FILE_BYTES.to_string(),
                "--".to_string(),
                path.to_string(),
            ];
            let out = run_target_command(
                target,
                ssh,
                "head",
                &args,
                &target.root,
                &BTreeMap::new(),
                Duration::from_secs(4),
            )
            .await
            .ok()?;
            if !out.status.success() {
                return None;
            }
            String::from_utf8(out.stdout).ok()
        }
    }
}
