//! Shared SSH tunnelling via the system `ssh` client.
//!
//! We shell out to `ssh` rather than embedding an SSH stack, so the tunnel
//! honours the user's ssh-agent, `~/.ssh/config`, and known_hosts — the same
//! model the rest of Otto already uses for connection profiles. Two forwarding
//! modes share the same liveness/teardown machinery:
//!
//! - **Local forward** (`ssh -N -L <local>:<remote_host>:<remote_port>`): a
//!   fixed local port maps to one remote endpoint. Used for the single-endpoint
//!   database engines (MySQL, Redis, ClickHouse), whose driver connects to the
//!   local end.
//! - **Dynamic SOCKS5** (`ssh -N -D <local>`): a local SOCKS5 proxy through
//!   which a SOCKS-aware client resolves + dials arbitrary hosts from the SSH
//!   server's network. Used for MongoDB (Atlas SRV/replica-set topology) and
//!   for the Kafka brokers proxy (MSK advertises per-broker private DNS names a
//!   single local forward can't represent).
//!
//! This crate is intentionally dependency-light (just `otto-core` + `tokio` +
//! `serde` + `tracing`) so any feature crate can reuse it without pulling in a
//! driver stack.

use std::sync::Mutex;
use std::time::Duration;

use otto_core::{Error, Result};
use serde::{Deserialize, Serialize};
use tokio::net::TcpListener;
use tokio::process::{Child, Command};

pub mod diagnose;
mod mux;
pub mod sftp;
pub use diagnose::{diagnose as diagnose_ssh_stderr, diagnose_terminal_output, SshDiagnosis};
pub use sftp::{SftpEntry, SftpParams, SftpSession};

/// Return the live `ControlPath` socket for `cfg` if Otto's global bastion
/// `MuxPool` already has a warm ControlMaster for that bastion (zero spawns,
/// `<1 µs`). Lets SSH terminals and SFTP sessions multiplex over an already
/// authenticated bastion connection in ~15–40 ms instead of cold TCP+KEX+auth.
pub fn existing_mux_control_path(cfg: &SshTunnelConfig) -> Option<std::path::PathBuf> {
    mux::MuxPool::global().existing_control_path(cfg)
}

/// Ensure a warm ControlMaster exists for `cfg` in Otto's global bastion
/// `MuxPool` and return its `ControlPath` socket (best-effort `None` if mux
/// is unavailable).
pub async fn ensure_mux_control_path(cfg: &SshTunnelConfig) -> Option<std::path::PathBuf> {
    if let Some(path) = existing_mux_control_path(cfg) {
        return Some(path);
    }
    let _lease = mux::MuxPool::global().lease_master(cfg).await.ok()?;
    existing_mux_control_path(cfg)
}

/// SSH tunnel config. Auth uses the system ssh client, so it honours the
/// ssh-agent, `~/.ssh/config`, and known_hosts. Provide an `identity_file` for
/// key auth, or rely on the agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshTunnelConfig {
    pub host: String,
    #[serde(default = "default_ssh_port")]
    pub port: u16,
    /// SSH username. Empty/absent = let ssh resolve it (`~/.ssh/config` `User`,
    /// else the local login name) — the target is then a bare `host`.
    #[serde(default)]
    pub user: String,
    /// Path to a private key on disk (optional; agent is used otherwise).
    #[serde(default)]
    pub identity_file: Option<String>,
    /// Optional ProxyJump chain (`ssh -J`): `[user@]host[:port]`, comma-separated
    /// for several hops, e.g. `ops@outer.example.com,inner-bastion`. The jump
    /// hops authenticate with the agent / `~/.ssh/config` (`identity_file`
    /// applies to `host` only). Absent = connect to `host` directly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_jump: Option<String>,
}

fn default_ssh_port() -> u16 {
    22
}

/// A bastion host `ssh` can only read as a DESTINATION: a hostname / IPv4
/// literal ([`otto_core::network_profiles::valid_host`] — no leading `-`, no
/// spaces or shell/option syntax) or an IPv6 literal. Profiles can come from
/// imported third-party connection files, and a "host" that starts with `-`
/// would otherwise reach `ssh`'s argv as an option.
pub fn valid_ssh_host(host: &str) -> bool {
    otto_core::network_profiles::valid_host(host) || host.parse::<std::net::Ipv6Addr>().is_ok()
}

/// An SSH user name that cannot be read as an option or split the argument:
/// empty (let ssh resolve it), or no leading `-` and no whitespace / control
/// characters.
pub fn valid_ssh_user(user: &str) -> bool {
    user.is_empty()
        || (!user.starts_with('-') && !user.chars().any(|c| c.is_whitespace() || c.is_control()))
}

/// A ProxyJump chain `ssh -J` cannot read as an option or split: one or more
/// comma-separated `[user@]host[:port]` hops, none empty, none starting with
/// `-`, and no whitespace / control characters anywhere (the same rule the
/// terminal builder applies to its `jump`).
pub fn valid_proxy_jump(jump: &str) -> bool {
    !jump.is_empty()
        && jump
            .split(',')
            .all(|hop| !hop.is_empty() && !hop.starts_with('-'))
        && !jump.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// `ssh` args that reach the destination through `jump`. `-J` lets the hop
/// pick its own key (`~/.ssh/config`, the agent), so with an explicit
/// `identity` a single hop goes through a `ProxyCommand` that uses that key
/// too. A multi-hop chain keeps `-J`.
pub fn jump_args(jump: &str, identity: Option<&str>) -> Vec<String> {
    proxy_args(jump, identity, false)
}

/// For explicit host-key inspection, do not enroll a new key via Otto's
/// generated ProxyCommand. Standard -J chains retain OpenSSH's own policy.
pub fn inspection_jump_args(jump: &str, identity: Option<&str>) -> Vec<String> {
    proxy_args(jump, identity, true)
}

fn proxy_args(jump: &str, identity: Option<&str>, strict: bool) -> Vec<String> {
    let Some(identity) = identity.filter(|i| !i.is_empty() && !jump.contains(',')) else {
        return vec!["-J".into(), jump.into()];
    };
    let (dest, port) = match jump.rsplit_once(':') {
        Some((d, p)) if p.parse::<u16>().is_ok() && (d.ends_with(']') || !d.contains(':')) => {
            (d, Some(p))
        }
        _ => (jump, None),
    };
    // ProxyCommand runs through the shell after ssh expands `%` tokens.
    let push_quoted = |out: &mut String, s: &str, strip_brackets: bool| {
        out.push('\'');
        for ch in s.chars() {
            if strip_brackets && matches!(ch, '[' | ']') {
                continue;
            }
            match ch {
                '%' => out.push_str("%%"),
                '\'' => out.push_str(r"'\''"),
                _ => out.push(ch),
            }
        }
        out.push('\'');
    };
    let mut cmd = String::with_capacity(220 + identity.len() + dest.len());
    cmd.push_str("ProxyCommand=ssh -i ");
    push_quoted(&mut cmd, identity, false);
    cmd.push_str(" -o IdentitiesOnly=yes -o BatchMode=yes -o StrictHostKeyChecking=");
    cmd.push_str(if strict {
        "yes -o UpdateHostKeys=no"
    } else {
        "accept-new"
    });
    cmd.push_str(
        " -o ConnectTimeout=10 -o GSSAPIAuthentication=no \
         -o ControlMaster=no -o ControlPath=none",
    );
    if let Some(port) = port {
        cmd.push_str(" -p ");
        cmd.push_str(port);
    }
    cmd.push_str(" -W %h:%p -- ");
    push_quoted(&mut cmd, dest, true);
    vec!["-o".into(), cmd]
}

/// An identity-file path safe to pass to `ssh -i` and `ProxyCommand`:
/// non-empty and free of control characters (including newlines / NUL).
pub fn valid_identity_file(path: &str) -> bool {
    !path.is_empty() && !path.chars().any(char::is_control)
}

impl SshTunnelConfig {
    /// The ProxyJump chain, when one is set (blank counts as unset).
    pub(crate) fn jump(&self) -> Option<&str> {
        self.proxy_jump.as_deref().filter(|j| !j.trim().is_empty())
    }

    /// Refuse a host / user / jump chain / identity path `ssh` could misread
    /// (see [`valid_ssh_host`], [`valid_ssh_user`], [`valid_proxy_jump`],
    /// [`valid_identity_file`]). Checked before every tunnel is opened and when
    /// a profile carrying a tunnel is saved.
    pub fn validate(&self) -> Result<()> {
        if !valid_ssh_host(&self.host) {
            return Err(Error::Invalid(format!(
                "ssh tunnel host '{}' is not a valid hostname or IP address",
                self.host
            )));
        }
        if !valid_ssh_user(&self.user) {
            return Err(Error::Invalid(format!(
                "ssh tunnel user '{}' is not a valid user name",
                self.user
            )));
        }
        if let Some(id) = self.identity_file.as_deref().filter(|s| !s.is_empty()) {
            if !valid_identity_file(id) {
                return Err(Error::Invalid(
                    "ssh identity_file must not contain control characters or newlines".into(),
                ));
            }
        }
        if let Some(jump) = self.jump() {
            if !valid_proxy_jump(jump) {
                return Err(Error::Invalid(format!(
                    "ssh tunnel jump host '{jump}' must be [user@]host[:port] hops separated by commas, \
                     with no spaces and none starting with '-'"
                )));
            }
        }
        Ok(())
    }
}

enum TunnelBackend {
    /// Standalone `ssh -N -L` or `ssh -N -D` child process.
    Standalone(Mutex<Child>),
    /// Local (`-L`) or dynamic SOCKS5 (`-D`) forward multiplexed over a shared
    /// private bastion ControlMaster.
    Multiplexed(mux::MuxForward),
}

/// A live SSH port-forward. Dropping tears down the tunnel: either killing the
/// standalone `ssh` child or cancelling the `-L` forward on its shared bastion
/// ControlMaster. Safe to share behind `Arc<SshTunnel>` and probe via `&self`.
pub struct SshTunnel {
    backend: TunnelBackend,
    local_port: u16,
    /// Last line ssh wrote to stderr, kept by the drain task so a tunnel that
    /// dies mid-use still has a diagnostic to report. Empty until ssh says
    /// something.
    last_stderr: std::sync::Arc<Mutex<String>>,
}

impl SshTunnel {
    pub fn local_host(&self) -> &'static str {
        "127.0.0.1"
    }
    pub fn local_port(&self) -> u16 {
        self.local_port
    }

    /// Whether the underlying tunnel is still usable: for a standalone forward
    /// the `ssh` child hasn't exited; for a multiplexed forward its bastion
    /// ControlMaster is still alive and its control socket is present.
    pub fn is_alive(&self) -> bool {
        match &self.backend {
            TunnelBackend::Standalone(child) => match child.lock() {
                Ok(mut child) => matches!(child.try_wait(), Ok(None)),
                // A poisoned lock means a prior holder panicked; treat as dead so we
                // re-open rather than reuse an unknown-state tunnel.
                Err(_) => false,
            },
            TunnelBackend::Multiplexed(fwd) => fwd.is_alive(),
        }
    }

    /// The last line ssh wrote to stderr (drained continuously after launch),
    /// for the death report when a tunnel dies mid-use. `None` until ssh has
    /// said anything.
    pub fn last_stderr(&self) -> Option<String> {
        self.last_stderr
            .lock()
            .ok()
            .map(|s| s.clone())
            .filter(|s| !s.is_empty())
    }

    /// Open a local port-forward (`ssh -L`) from an ephemeral local port to
    /// `remote_host:remote_port` through the SSH server in `cfg`.
    ///
    /// First attempts to attach `-L` to Otto's private bastion-scoped
    /// ControlMaster pool (`-O forward`, ~10–30 ms on a warm bastion). If the
    /// bastion refuses multiplexing or control startup fails, falls back
    /// transparently to a standalone `ssh -N -L` process.
    pub async fn open(
        cfg: &SshTunnelConfig,
        remote_host: &str,
        remote_port: u16,
    ) -> Result<SshTunnel> {
        cfg.validate()?;
        if !valid_ssh_host(remote_host) {
            return Err(Error::Invalid(format!(
                "ssh tunnel remote host '{remote_host}' is not a valid hostname or IP address"
            )));
        }
        let launch =
            Self::open_local_via_pool(mux::MuxPool::global(), cfg, remote_host, remote_port, "ssh");
        otto_telemetry::context::measure_result("ssh.tunnel.open", launch).await
    }

    /// Launch an explicitly pinned session forward. Never switch to another
    /// port on collision: a client could then reach somebody else's listener.
    pub async fn open_on_port(
        cfg: &SshTunnelConfig,
        remote_host: &str,
        remote_port: u16,
        local_port: u16,
    ) -> Result<SshTunnel> {
        cfg.validate()?;
        if !valid_ssh_host(remote_host) || remote_port == 0 || local_port < 1024 {
            return Err(Error::Invalid("invalid SSH port forward".into()));
        }
        let args = local_forward_args(cfg, local_port, remote_host, remote_port);
        Self::launch_program("ssh", args, local_port).await
    }

    async fn open_local_via_pool(
        pool: &mux::MuxPool,
        cfg: &SshTunnelConfig,
        remote_host: &str,
        remote_port: u16,
        program: &str,
    ) -> Result<SshTunnel> {
        match pool.open_local(cfg, remote_host, remote_port).await {
            Ok((fwd, local_port)) => {
                let last_stderr = fwd.last_stderr();
                return Ok(SshTunnel {
                    backend: TunnelBackend::Multiplexed(fwd),
                    local_port,
                    last_stderr,
                });
            }
            Err(mux::MuxOpenError::Fatal(err)) => return Err(err),
            Err(mux::MuxOpenError::Fallback(err)) => {
                tracing::debug!(
                    target: "otto_ssh",
                    host = %cfg.host,
                    "bastion ControlMaster unavailable ({err}); falling back to standalone ssh -L"
                );
            }
        }
        Self::launch_program_with_retry(program, |local_port| {
            local_forward_args(cfg, local_port, remote_host, remote_port)
        })
        .await
    }

    /// Open a dynamic SOCKS5 forward (`ssh -D`) on an ephemeral local port
    /// through the SSH server in `cfg`. A SOCKS-aware client then resolves +
    /// dials arbitrary hosts from the SSH server's network.
    ///
    /// First attempts to attach `-D` to Otto's private bastion-scoped
    /// ControlMaster pool (`-O forward -D`, reusing any warm master for the
    /// bastion). If `-O forward -D` or multiplexing is unsupported/rejected,
    /// falls back cleanly to a standalone `ssh -N -D` process; bastion
    /// connect/auth/timeout errors surface immediately.
    pub async fn open_socks(cfg: &SshTunnelConfig) -> Result<SshTunnel> {
        cfg.validate()?;
        let launch = Self::open_socks_via_pool(mux::MuxPool::global(), cfg, "ssh");
        otto_telemetry::context::measure_result("ssh.tunnel.open", launch).await
    }

    async fn open_socks_via_pool(
        pool: &mux::MuxPool,
        cfg: &SshTunnelConfig,
        program: &str,
    ) -> Result<SshTunnel> {
        match pool.open_socks(cfg).await {
            Ok((fwd, local_port)) => {
                let last_stderr = fwd.last_stderr();
                return Ok(SshTunnel {
                    backend: TunnelBackend::Multiplexed(fwd),
                    local_port,
                    last_stderr,
                });
            }
            Err(mux::MuxOpenError::Fatal(err)) => return Err(err),
            Err(mux::MuxOpenError::Fallback(err)) => {
                tracing::debug!(
                    target: "otto_ssh",
                    host = %cfg.host,
                    "bastion ControlMaster unavailable for SOCKS ({err}); falling back to standalone ssh -D"
                );
            }
        }
        Self::launch_program_with_retry(program, |local_port| socks_forward_args(cfg, local_port))
            .await
    }

    /// Reserve a port + launch, retrying (with a fresh port) when ssh loses the
    /// bind race for the reserved port — the one failure mode where trying
    /// again genuinely helps. Auth/network errors surface on the first attempt.
    async fn launch_program_with_retry(
        program: &str,
        build_args: impl Fn(u16) -> Vec<String>,
    ) -> Result<SshTunnel> {
        const ATTEMPTS: usize = 3;
        let mut last_err = None;
        for _ in 0..ATTEMPTS {
            let local_port = free_local_port().await?;
            match Self::launch_program(program, build_args(local_port), local_port).await {
                Ok(t) => return Ok(t),
                Err(e) => {
                    let msg = e.to_string().to_ascii_lowercase();
                    let bind_race = msg.contains("bind") || msg.contains("address already in use");
                    last_err = Some(e);
                    if !bind_race {
                        break;
                    }
                }
            }
        }
        Err(last_err.unwrap_or_else(|| Error::Upstream("ssh tunnel failed".into())))
    }

    /// Spawn `ssh` with the prepared args and wait for the forward to come up.
    /// Shared by both forwarding modes.
    ///
    /// Readiness is ssh's OWN "Local forwarding listening on 127.0.0.1 port N."
    /// line (`LogLevel=DEBUG1`, see [`base_args`]), not a bare TCP probe. The
    /// reserved port is released before ssh binds it, and OpenSSH binds `-L` /
    /// `-D` only AFTER authentication — so for the whole connect, host-key and
    /// auth phase a foreign process that grabbed the port would answer a probe
    /// while ssh is still alive, and the tunnel's first client (a DB driver,
    /// with its password) would talk to that process. OpenSSH calls `bind()`
    /// and `listen()` before logging that line (and exits on bind failure via
    /// `ExitOnForwardFailure`), so once the line arrives the listener is ssh's
    /// and already accepting connections — waking immediately via [`StderrTap`]
    /// avoids both a polling delay and a redundant dummy TCP connect.
    async fn launch_program(
        program: &str,
        args: Vec<String>,
        local_port: u16,
    ) -> Result<SshTunnel> {
        let mut cmd = Command::new(program);
        cmd.args(&args);
        Self::launch_command(cmd, local_port, Duration::from_secs(12)).await
    }

    async fn launch_command(
        mut cmd: Command,
        local_port: u16,
        timeout: Duration,
    ) -> Result<SshTunnel> {
        cmd.kill_on_drop(true)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped());

        let mut child = cmd
            .spawn()
            .map_err(|e| Error::Upstream(format!("failed to start ssh tunnel: {e}")))?;
        // Drain stderr from the start, for the tunnel's lifetime: it carries
        // the readiness line, and ssh warnings (rekey, keepalive, channel
        // errors, debug1) otherwise fill the ~64 KiB pipe buffer and BLOCK ssh
        // — wedging the tunnel while `is_alive()` still reports true.
        let mut tap = StderrTap::spawn(child.stderr.take(), local_port);

        let deadline = tokio::time::Instant::now() + timeout;
        let timeout_msg = format!("did not become ready within {}s", timeout.as_secs());

        let ready = tokio::select! {
            status = child.wait() => {
                let reason = match status {
                    Ok(s) => format!("exited early ({s})"),
                    Err(e) => format!("exited early ({e})"),
                };
                return Err(tap.exit_error(&reason).await);
            }
            ready = tap.wait_ready() => ready,
            _ = tokio::time::sleep_until(deadline) => {
                // Killing ssh closes its stderr, so whatever it said about the
                // stall (a hung jump host, an unanswered DNS lookup) is readable.
                let _ = child.start_kill();
                return Err(tap.exit_error(&timeout_msg).await);
            }
        };

        if ready {
            if let Ok(Some(status)) = child.try_wait() {
                return Err(tap.exit_error(&format!("exited early ({status})")).await);
            }
            return Ok(SshTunnel {
                backend: TunnelBackend::Standalone(Mutex::new(child)),
                local_port,
                last_stderr: tap.last,
            });
        }

        // Stderr closed without a readiness line: wait for the child's exit
        // status (bounded by the same deadline) so early-exit diagnostics match.
        tokio::select! {
            status = child.wait() => {
                let reason = match status {
                    Ok(s) => format!("exited early ({s})"),
                    Err(e) => format!("exited early ({e})"),
                };
                Err(tap.exit_error(&reason).await)
            }
            _ = tokio::time::sleep_until(deadline) => {
                let _ = child.start_kill();
                Err(tap.exit_error(&timeout_msg).await)
            }
        }
    }
}

/// True for ssh's debug1 line announcing its own bind of `127.0.0.1:port`
/// (`Local forwarding listening on 127.0.0.1 port N.`, logged for both `-L` and
/// `-D`). The trailing `.` keeps port 80 from matching a line about port 8080.
fn is_forward_ready_line(line: &str, port: u16) -> bool {
    line.contains(&format!(
        "Local forwarding listening on 127.0.0.1 port {port}."
    ))
}

/// True for ssh's debug1 line announcing a ControlMaster has entered its
/// multiplexed session loop after binding its control socket.
fn is_master_ready_line(line: &str) -> bool {
    line.contains("Entering interactive session.")
        || line.contains("setting up multiplex master socket")
}

/// ssh's stderr, read line by line from spawn on. Keeps the non-debug text for
/// the early-exit diagnosis (bounded), the last non-debug line for a death
/// report, and signals `ready_rx` immediately on the forward's readiness line.
pub(crate) struct StderrTap {
    ready_rx: tokio::sync::watch::Receiver<bool>,
    text: std::sync::Arc<Mutex<String>>,
    pub(crate) last: std::sync::Arc<Mutex<String>>,
    task: Option<tokio::task::JoinHandle<()>>,
}

/// Cap on the stderr text kept for a diagnosis — the explanation is in the
/// first lines; a chatty ssh must not grow the buffer for the tunnel's life.
const STDERR_KEEP: usize = 16 * 1024;

impl StderrTap {
    fn spawn(err: Option<tokio::process::ChildStderr>, port: u16) -> StderrTap {
        Self::spawn_matching(err, move |line| is_forward_ready_line(line, port))
    }

    pub(crate) fn spawn_master(err: Option<tokio::process::ChildStderr>) -> StderrTap {
        Self::spawn_matching(err, is_master_ready_line)
    }

    fn spawn_matching(
        err: Option<tokio::process::ChildStderr>,
        is_ready: impl Fn(&str) -> bool + Send + 'static,
    ) -> StderrTap {
        let (ready_tx, ready_rx) = tokio::sync::watch::channel(false);
        let text = std::sync::Arc::new(Mutex::new(String::new()));
        let last = std::sync::Arc::new(Mutex::new(String::new()));
        let task = err.map(|err| {
            let (text, last) = (text.clone(), last.clone());
            tokio::spawn(async move {
                use tokio::io::AsyncBufReadExt;
                let mut lines = tokio::io::BufReader::new(err).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let line = line.trim().to_string();
                    if line.is_empty() {
                        continue;
                    }
                    if is_ready(&line) {
                        ready_tx.send_replace(true);
                    }
                    if line.starts_with("debug") {
                        tracing::trace!(target: "otto_ssh", "ssh tunnel stderr: {line}");
                        continue;
                    }
                    tracing::debug!(target: "otto_ssh", "ssh tunnel stderr: {line}");
                    {
                        let mut t = text.lock().unwrap_or_else(|e| e.into_inner());
                        if t.len() < STDERR_KEEP {
                            t.push_str(&line);
                            t.push('\n');
                        }
                    }
                    *last.lock().unwrap_or_else(|e| e.into_inner()) = line;
                }
            })
        });
        StderrTap {
            ready_rx,
            text,
            last,
            task,
        }
    }

    #[cfg(test)]
    fn forward_ready(&self) -> bool {
        *self.ready_rx.borrow()
    }

    /// Wait until ssh emits the readiness line (`true`) or stderr closes
    /// before it ever does (`false`).
    pub(crate) async fn wait_ready(&mut self) -> bool {
        self.ready_rx.wait_for(|&r| r).await.is_ok()
    }

    /// The error for a tunnel whose `ssh` exited (or was killed) before the
    /// forward came up: ssh's own explanation, de-noised and with a fix hint
    /// ([`diagnose::diagnose`]), else `fallback`. Waiting for stderr's end is
    /// bounded — a grandchild (ProxyCommand) can keep the pipe open after ssh
    /// itself is gone.
    pub(crate) async fn exit_error(&mut self, fallback: &str) -> Error {
        if let Some(task) = self.task.take() {
            let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
        }
        let buf = self.text.lock().map(|t| t.clone()).unwrap_or_default();
        let diagnosis = diagnose::diagnose(&buf);
        if diagnosis.is_empty() {
            Error::Upstream(format!("ssh tunnel {fallback}"))
        } else {
            Error::Upstream(format!("ssh tunnel failed: {diagnosis}"))
        }
    }
}

impl Drop for SshTunnel {
    fn drop(&mut self) {
        // `&mut self` gives us exclusive access; `get_mut` avoids needing to
        // handle lock poisoning here. For `Multiplexed`, `MuxForward`'s own
        // `Drop` sends `-O cancel -L ...` and decrements the master refcount.
        if let TunnelBackend::Standalone(child) = &mut self.backend {
            if let Ok(child) = child.get_mut() {
                let _ = child.start_kill();
            }
        }
    }
}

/// Ask the OS for a free local TCP port by binding to :0, then releasing it.
pub async fn free_local_port() -> Result<u16> {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|e| Error::Internal(format!("reserve local port: {e}")))?;
    let port = listener
        .local_addr()
        .map_err(|e| Error::Internal(format!("read local port: {e}")))?
        .port();
    drop(listener);
    Ok(port)
}

/// macOS: a key passphrase saved once with `ssh-add --apple-use-keychain`
/// unlocks a passphrase-protected key without a prompt (every tunnel, mux
/// master and SFTP session runs with `BatchMode=yes`, so ssh cannot ask).
pub(crate) const KEYCHAIN_OPTS: &[&str] = if cfg!(target_os = "macos") {
    &[
        "-o",
        "IgnoreUnknown=UseKeychain",
        "-o",
        "UseKeychain=yes",
        "-o",
        "AddKeysToAgent=yes",
    ]
} else {
    &[]
};

/// The shared `ssh` options every tunnel uses: no remote command (`-N`),
/// non-interactive auth (`BatchMode`), trust-on-first-use host keys
/// (`StrictHostKeyChecking=accept-new`), fail fast if the forward can't bind
/// (`ExitOnForwardFailure`), bounded connect, and a keep-alive probe. The
/// forward flag and target are appended by the per-mode builders.
///
/// `BatchMode=yes` disables the interactive "authenticity of host … can't be
/// established" prompt, so without an explicit policy a first-time host fails
/// with "Host key verification failed". `accept-new` adds an *unknown* host's
/// key to `~/.ssh/known_hosts` on first connect (what a user does by answering
/// "yes"), while still refusing to connect if a *known* host's key later
/// changes — the actual MITM signal. This is strictly safer than `=no`.
fn base_args(cfg: &SshTunnelConfig) -> Vec<String> {
    let mut args = vec![
        "-N".into(),
        "-o".into(),
        "BatchMode=yes".into(),
        // Skip Kerberos/GSSAPI negotiation (and its reverse-DNS lookup) on
        // non-interactive tunnels.
        "-o".into(),
        "GSSAPIAuthentication=no".into(),
        "-o".into(),
        "StrictHostKeyChecking=accept-new".into(),
        "-o".into(),
        "ExitOnForwardFailure=yes".into(),
        "-o".into(),
        "ConnectTimeout=10".into(),
        "-o".into(),
        "ServerAliveInterval=15".into(),
        // Two missed keep-alives (~30s) declare the path dead — the default of
        // three left a network-dead tunnel reporting "alive" for ~45s.
        "-o".into(),
        "ServerAliveCountMax=2".into(),
        // debug1 carries "Local forwarding listening on … port N", the only
        // proof the forwarded port is ssh's own listener (see `launch`).
        "-o".into(),
        "LogLevel=DEBUG1".into(),
        // Opt out of the user's `~/.ssh/config` multiplexing. As a mux client
        // of an existing ControlMaster this child never prints its own
        // readiness line (the master binds the forward), so `launch` timed
        // out; and as a ControlPersist master it would outlive `kill_on_drop`
        // and keep owning the port. Otto's tunnel always owns its connection.
        "-o".into(),
        "ControlMaster=no".into(),
        "-o".into(),
        "ControlPath=none".into(),
        "-p".into(),
        cfg.port.to_string(),
    ];
    args.extend(KEYCHAIN_OPTS.iter().map(|s| s.to_string()));
    let identity = cfg.identity_file.as_deref().filter(|s| !s.is_empty());
    if let Some(identity) = identity {
        args.push("-i".into());
        args.push(identity.to_string());
        // Don't offer every unrelated key in ssh-agent before the explicit key.
        args.push("-o".into());
        args.push("IdentitiesOnly=yes".into());
    }
    if let Some(jump) = cfg.jump() {
        args.extend(jump_args(jump, identity));
    }
    args
}

/// `ssh` args for a local port-forward: `… -L 127.0.0.1:<local>:<remote>:<port> -- user@host`.
fn local_forward_args(
    cfg: &SshTunnelConfig,
    local_port: u16,
    remote_host: &str,
    remote_port: u16,
) -> Vec<String> {
    let mut args = base_args(cfg);
    args.push("-L".into());
    args.push(format!(
        "127.0.0.1:{local_port}:{}:{remote_port}",
        forward_host(remote_host)
    ));
    // `--` ends option parsing: the destination is never read as an option.
    args.push("--".into());
    args.push(ssh_target(cfg));
    args
}

/// The remote host as ssh's `-L` spec needs it: an IPv6 literal must be
/// bracketed (`[fd00::5]`), or its colons are read as field separators and the
/// forward points at the wrong host/port. Already-bracketed and non-IPv6 hosts
/// pass through unchanged.
pub(crate) fn forward_host(host: &str) -> String {
    if host.parse::<std::net::Ipv6Addr>().is_ok() {
        format!("[{host}]")
    } else {
        host.to_string()
    }
}

/// `ssh` args for a dynamic SOCKS5 forward: `… -D 127.0.0.1:<local> -- user@host`.
fn socks_forward_args(cfg: &SshTunnelConfig, local_port: u16) -> Vec<String> {
    let mut args = base_args(cfg);
    args.push("-D".into());
    args.push(format!("127.0.0.1:{local_port}"));
    args.push("--".into());
    args.push(ssh_target(cfg));
    args
}

/// `user@host`, or a bare `host` when no user is set so ssh's own resolution
/// (`~/.ssh/config` `User`, else the local login name) applies.
pub(crate) fn ssh_target(cfg: &SshTunnelConfig) -> String {
    if cfg.user.is_empty() {
        cfg.host.clone()
    } else {
        format!("{}@{}", cfg.user, cfg.host)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> SshTunnelConfig {
        SshTunnelConfig {
            host: "bastion.example.com".into(),
            port: 2222,
            user: "itziklavon".into(),
            identity_file: Some("/home/me/.ssh/id_rsa".into()),
            proxy_jump: None,
        }
    }

    #[test]
    fn proxy_jump_is_passed_as_one_dash_j_value_before_the_destination() {
        let mut c = cfg();
        c.proxy_jump = Some("ops@outer.example.com:2200,inner".into());
        assert!(c.validate().is_ok());
        for args in [
            local_forward_args(&c, 1, "db", 3306),
            socks_forward_args(&c, 1),
        ] {
            let j = args.iter().position(|a| a == "-J").unwrap();
            assert_eq!(args[j + 1], "ops@outer.example.com:2200,inner");
            assert!(j < args.iter().position(|a| a == "--").unwrap());
        }
        // Absent or blank → no -J at all.
        assert!(!socks_forward_args(&cfg(), 1).iter().any(|a| a == "-J"));
        c.proxy_jump = Some("  ".into());
        assert!(c.validate().is_ok());
        assert!(!socks_forward_args(&c, 1).iter().any(|a| a == "-J"));
    }

    #[test]
    fn jump_with_an_identity_authenticates_the_hop_with_that_key() {
        assert_eq!(jump_args("bastion", None), vec!["-J", "bastion"]);
        assert_eq!(jump_args("a,b", Some("/k")), vec!["-J", "a,b"]);
        // Shell-quoted, and `%` doubled so ssh doesn't expand it.
        let base = r"ProxyCommand=ssh -i '/my keys/it'\''s%%' -o IdentitiesOnly=yes -o BatchMode=yes -o StrictHostKeyChecking=accept-new -o ConnectTimeout=10 -o GSSAPIAuthentication=no -o ControlMaster=no -o ControlPath=none";
        assert_eq!(
            jump_args("ops@bastion:2200", Some("/my keys/it's%")),
            vec![
                "-o".to_string(),
                format!("{base} -p 2200 -W %h:%p -- 'ops@bastion'")
            ]
        );
        assert_eq!(
            jump_args("ops@[fd00::1]:22", Some("/my keys/it's%"))[1],
            format!("{base} -p 22 -W %h:%p -- 'ops@fd00::1'")
        );
        // A tunnel with an identity uses it for the hop as well.
        let mut c = cfg();
        c.identity_file = Some("/k".into());
        c.proxy_jump = Some("bastion".into());
        let args = socks_forward_args(&c, 1);
        assert!(!args.iter().any(|a| a == "-J"));
        assert!(args
            .iter()
            .any(|a| a.starts_with("ProxyCommand=ssh -i '/k'")));
    }

    #[test]
    fn proxy_jump_cannot_smuggle_an_option() {
        for jump in ["-oProxyCommand=x", "a,-oFoo", "a b", "a,,b", "a\nb", ","] {
            let mut c = cfg();
            c.proxy_jump = Some(jump.into());
            assert!(c.validate().is_err(), "{jump:?}");
        }
        let c: SshTunnelConfig =
            serde_json::from_str(r#"{"host":"h","proxy_jump":"j1,j2"}"#).unwrap();
        assert_eq!(c.proxy_jump.as_deref(), Some("j1,j2"));
        // Unset stays out of the persisted JSON (Kafka stores this struct).
        assert!(!serde_json::to_string(&cfg())
            .unwrap()
            .contains("proxy_jump"));
    }

    #[tokio::test]
    async fn fixed_forward_rejects_invalid_routes_before_spawn() {
        // The fixed-port entry point must not silently allocate a new port
        // or attempt a standalone or direct connection on validation failure.
        for (host, remote, local) in [
            ("db.internal", 5432, 0),
            ("db.internal", 5432, 1023),
            ("db.internal", 0, 15432),
            ("-invalid", 5432, 15432),
        ] {
            assert!(matches!(
                SshTunnel::open_on_port(&cfg(), host, remote, local).await,
                Err(Error::Invalid(_))
            ));
        }
    }

    #[test]
    fn local_forward_args_shape() {
        let args = local_forward_args(&cfg(), 54321, "db.internal", 3306);
        assert_eq!(args[args.len() - 3], "127.0.0.1:54321:db.internal:3306");
        assert_eq!(args[args.len() - 2], "--");
        assert_eq!(args.last().unwrap(), "itziklavon@bastion.example.com");
        let l = args.iter().position(|a| a == "-L").unwrap();
        assert_eq!(args[l + 1], "127.0.0.1:54321:db.internal:3306");
        assert!(!args.iter().any(|a| a == "-D"));
        assert!(args.iter().any(|a| a == "BatchMode=yes"));
        assert!(args.iter().any(|a| a == "GSSAPIAuthentication=no"));
        assert!(args.iter().any(|a| a == "StrictHostKeyChecking=accept-new"));
        assert!(args.iter().any(|a| a == "ExitOnForwardFailure=yes"));
        assert!(args.iter().any(|a| a == "ServerAliveCountMax=2"));
        assert!(args.iter().any(|a| a == "IdentitiesOnly=yes"));
        #[cfg(target_os = "macos")]
        for opt in [
            "IgnoreUnknown=UseKeychain",
            "UseKeychain=yes",
            "AddKeysToAgent=yes",
        ] {
            assert!(args.iter().any(|a| a == opt), "{opt}");
        }
        assert_no_multiplexing(&args);
        assert_eq!(
            args[args.iter().position(|a| a == "-p").unwrap() + 1],
            "2222"
        );
        assert_eq!(
            args[args.iter().position(|a| a == "-i").unwrap() + 1],
            "/home/me/.ssh/id_rsa"
        );
    }

    #[test]
    fn ipv6_forward_target_is_bracketed() {
        let args = local_forward_args(&cfg(), 5000, "fd00::5", 5432);
        let l = args.iter().position(|a| a == "-L").unwrap();
        assert_eq!(args[l + 1], "127.0.0.1:5000:[fd00::5]:5432");
        // Already bracketed / hostnames / IPv4 are left alone.
        assert_eq!(forward_host("[fd00::5]"), "[fd00::5]");
        assert_eq!(forward_host("db.internal"), "db.internal");
        assert_eq!(forward_host("10.0.0.5"), "10.0.0.5");
    }

    /// A tunnel whose ssh dies before the forward is up reports ssh's real
    /// reason (not the known_hosts notice that precedes it) plus a fix.
    #[tokio::test]
    async fn early_exit_reports_the_diagnosed_reason() {
        let mut child = Command::new("sh")
            .args([
                "-c",
                "echo \"Warning: Permanently added 'h' (ED25519) to the list of known hosts.\" >&2; \
                 echo 'me@h: Permission denied (publickey).' >&2; exit 255",
            ])
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let _ = child.wait().await;
        let mut tap = StderrTap::spawn(child.stderr.take(), 1);
        let msg = tap.exit_error("exited early").await.to_string();
        assert!(msg.contains("Permission denied (publickey)"), "{msg}");
        assert!(msg.contains("ssh-add"), "{msg}");
        assert!(!msg.contains("Permanently added"), "{msg}");
    }

    /// Only ssh's own bind line for THIS port marks the forward ready — the
    /// TCP probe alone could reach a foreign listener during ssh's auth phase.
    #[test]
    fn forward_ready_line_matches_only_this_port() {
        let line = "debug1: Local forwarding listening on 127.0.0.1 port 54321.";
        assert!(is_forward_ready_line(line, 54321));
        assert!(!is_forward_ready_line(line, 5432));
        assert!(!is_forward_ready_line(
            "debug1: Local connections to 127.0.0.1:54321 forwarded to remote address db:3306",
            54321
        ));
        assert!(local_forward_args(&cfg(), 1, "h", 2)
            .iter()
            .any(|a| a == "LogLevel=DEBUG1"));
    }

    /// debug1 chatter (on for the readiness line) neither reaches the
    /// diagnosis nor wins the death report's last line.
    #[tokio::test]
    async fn stderr_tap_flags_ready_and_drops_debug_lines() {
        let mut child = Command::new("sh")
            .args([
                "-c",
                "echo 'debug1: Local forwarding listening on 127.0.0.1 port 7001.' >&2; \
                 echo 'channel 0: open failed' >&2; echo 'debug1: keepalive' >&2",
            ])
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let _ = child.wait().await;
        let mut tap = StderrTap::spawn(child.stderr.take(), 7001);
        let _ = tap.exit_error("x").await;
        assert!(tap.forward_ready());
        assert_eq!(*tap.last.lock().unwrap(), "channel 0: open failed");
        assert!(!tap.text.lock().unwrap().contains("debug1"));
    }

    #[test]
    fn socks_forward_args_shape() {
        let args = socks_forward_args(&cfg(), 1080);
        let d = args.iter().position(|a| a == "-D").unwrap();
        assert_eq!(args[d + 1], "127.0.0.1:1080");
        assert_eq!(args[args.len() - 2], "--");
        assert_eq!(args.last().unwrap(), "itziklavon@bastion.example.com");
        assert!(!args.iter().any(|a| a == "-L"));
        assert_no_multiplexing(&args);
    }

    /// Both options must be present, each as the value of its own `-o`, and
    /// before the `--` that ends ssh's option parsing.
    fn assert_no_multiplexing(args: &[String]) {
        let end = args.iter().position(|a| a == "--").unwrap();
        for opt in ["ControlMaster=no", "ControlPath=none"] {
            let i = args
                .iter()
                .position(|a| a == opt)
                .unwrap_or_else(|| panic!("{opt} missing"));
            assert!(i < end, "{opt} after --");
            assert_eq!(args[i - 1], "-o", "{opt} not an -o value");
        }
    }

    #[test]
    fn identity_omitted_when_absent() {
        let mut c = cfg();
        c.identity_file = None;
        let args = socks_forward_args(&c, 1080);
        assert!(!args.iter().any(|a| a == "-i"));
        assert!(!args.iter().any(|a| a == "IdentitiesOnly=yes"));
        assert!(args.iter().any(|a| a == "GSSAPIAuthentication=no"));
    }

    #[tokio::test]
    async fn launch_wakes_immediately_on_forward_ready_line() {
        let mut cmd = Command::new("sh");
        cmd.args([
            "-c",
            "echo 'debug1: Local forwarding listening on 127.0.0.1 port 54321.' >&2; exec sleep 30",
        ]);
        let started = std::time::Instant::now();
        let tunnel = SshTunnel::launch_command(cmd, 54321, Duration::from_secs(5))
            .await
            .expect("ready line must wake launch without a dummy TCP probe");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "expected prompt event-driven wakeup, took {:?}",
            started.elapsed()
        );
        assert_eq!(tunnel.local_port(), 54321);
        assert!(tunnel.is_alive());
        drop(tunnel);
    }

    #[tokio::test]
    async fn launch_surfaces_early_exit_without_polling_delay() {
        let mut cmd = Command::new("sh");
        cmd.args([
            "-c",
            "echo 'me@h: Permission denied (publickey).' >&2; exit 255",
        ]);
        let err = SshTunnel::launch_command(cmd, 54322, Duration::from_secs(5))
            .await
            .err()
            .expect("early exit must fail");
        let msg = err.to_string();
        assert!(msg.contains("Permission denied (publickey)"), "{msg}");
    }

    #[tokio::test]
    async fn launch_times_out_when_ready_line_never_arrives() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "exec sleep 30"]);
        let err = SshTunnel::launch_command(cmd, 54323, Duration::from_millis(80))
            .await
            .err()
            .expect("stalled ssh must time out");
        assert!(err.to_string().contains("did not become ready"), "{err}");
    }

    /// A profile (possibly imported) can never smuggle an option into ssh's
    /// argv through its host or user.
    #[test]
    fn tunnel_host_and_user_are_validated() {
        assert!(cfg().validate().is_ok());
        let mut bare = cfg();
        bare.user = String::new();
        assert!(bare.validate().is_ok());
        for host in ["10.0.0.5", "bastion-1.internal", "fe80::1", "[fe80::1]"] {
            let mut c = cfg();
            c.host = host.into();
            assert!(c.validate().is_ok(), "{host}");
        }
        for host in ["", "-oFoo=bar", "host name", "a;b"] {
            let mut c = cfg();
            c.host = host.into();
            assert!(c.validate().is_err(), "{host:?}");
        }
        for user in ["-oFoo=bar", "a b", "a\nb"] {
            let mut c = cfg();
            c.user = user.into();
            assert!(c.validate().is_err(), "{user:?}");
        }
    }

    #[test]
    fn ssh_config_default_port() {
        let c: SshTunnelConfig = serde_json::from_str(r#"{"host":"h","user":"u"}"#).unwrap();
        assert_eq!(c.port, 22);
        assert!(c.identity_file.is_none());
    }

    #[test]
    fn tunnel_rejects_control_chars_in_identity_file() {
        let mut c = cfg();
        c.identity_file = Some("/tmp/key\nProxyCommand=id".into());
        assert!(c.validate().is_err());
        c.identity_file = Some("/tmp/key\0bad".into());
        assert!(c.validate().is_err());
    }

    #[tokio::test]
    async fn tunnel_open_rejects_invalid_remote_host() {
        let err = SshTunnel::open(&cfg(), "-oProxyCommand=evil", 5432)
            .await
            .err()
            .expect("invalid remote_host must fail");
        assert!(matches!(err, Error::Invalid(_)));
    }

    #[test]
    fn bastion_key_and_mux_socket_path_respect_sun_path_limit_and_permissions() {
        let c1 = cfg();
        let mut c2 = cfg();
        c2.proxy_jump = Some("jump.example.com".into());
        let k1 = mux::BastionKey::from_config(&c1);
        let k2 = mux::BastionKey::from_config(&c2);
        assert_ne!(k1, k2);
        assert_ne!(k1.short_hash(), k2.short_hash());
        assert_eq!(k1.short_hash().len(), 16);

        let dir = mux::ensure_mux_dir(None).expect("create mux dir");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "mux dir must be 0700");
        }
        let sample_sock = dir.join(format!("{}-9999.s", k1.short_hash()));
        assert!(
            sample_sock.as_os_str().len() < 104,
            "socket path {} must stay under macOS 104-byte sun_path limit",
            sample_sock.display()
        );

        let margs = mux::master_args(&c1, &sample_sock, Some(("-L", "127.0.0.1:4444:db:3306")));
        assert!(margs.iter().any(|a| a == "-v"));
        assert!(!margs.iter().any(|a| a == "LogLevel=ERROR"));
        assert!(margs.iter().any(|a| a == "-M"));
        assert!(margs.iter().any(|a| a == "-N"));
        assert!(margs.iter().any(|a| a == "-L"));
        assert!(margs.iter().any(|a| a == "ControlPersist=no"));
        let s_idx = margs.iter().position(|a| a == "-S").unwrap();
        assert_eq!(margs[s_idx + 1], sample_sock.to_string_lossy());
    }

    /// A dead daemon's `omux-<pid>` dir (and its stale sockets) is swept; a
    /// live process's dir, and anything not named `omux-<pid>`, is kept.
    #[test]
    fn sweep_removes_only_dead_daemons_mux_dirs() {
        let base = std::env::temp_dir().join(format!("omux-sweep-test-{}", std::process::id()));
        let mut live = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let dead = base.join("omux-999999");
        let alive = base.join(format!("omux-{}", live.id()));
        let other = base.join("omux-test-1");
        for d in [&dead, &alive, &other] {
            std::fs::create_dir_all(d).unwrap();
            std::fs::write(d.join("x.s"), b"").unwrap();
        }
        mux::sweep_dead_mux_dirs(&base);
        let _ = live.kill();
        let _ = live.wait();
        assert!(!dead.exists(), "dead daemon's dir must go");
        assert!(alive.join("x.s").exists(), "a live pid's dir is kept");
        assert!(other.exists(), "not an omux-<pid> dir");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Write a mock executable `ssh` script in a unique temp dir for deterministic
    /// ControlMaster pool tests (no network, no real ssh).
    fn write_mock_ssh(dir: &std::path::Path, script: &str) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("mock-ssh.sh");
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[tokio::test]
    async fn mux_pool_shares_single_flight_master_reuses_forwards_and_reaps_cleanly() {
        let base = std::env::temp_dir().join(format!(
            "omux-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&base).unwrap();
        let log_path = base.join("events.log");
        let sock_dir = base.join("s");
        let script = format!(
            r#"#!/bin/sh
LOG="{}"
IS_MASTER=0
CTL_OP=""
SOCK=""
FWD=""
PREV=""
for arg in "$@"; do
  if [ "$arg" = "-M" ]; then IS_MASTER=1; fi
  if [ "$PREV" = "-O" ]; then CTL_OP="$arg"; fi
  if [ "$PREV" = "-S" ]; then SOCK="$arg"; fi
  if [ "$PREV" = "-L" ]; then FWD="$arg"; fi
  PREV="$arg"
done
if [ "$IS_MASTER" = "1" ]; then
  echo "MASTER_START $SOCK $FWD" >> "$LOG"
  sleep 0.03
  touch "$SOCK"
  echo "debug1: Entering interactive session." >&2
  exec sleep 30
fi
if [ "$CTL_OP" = "forward" ]; then
  echo "FORWARD $SOCK $FWD" >> "$LOG"
  [ -e "$SOCK" ] || exit 255
  exit 0
fi
if [ "$CTL_OP" = "cancel" ]; then
  echo "CANCEL $SOCK $FWD" >> "$LOG"
  # The final cancellation can still hold its lease after logging.
  if [ "$(grep -c '^CANCEL ' "$LOG")" = 5 ]; then sleep 0.1; fi
  exit 0
fi
if [ "$CTL_OP" = "exit" ]; then
  echo "EXIT $SOCK" >> "$LOG"
  rm -f "$SOCK"
  exit 0
fi
exit 255
"#,
            log_path.display()
        );
        let mock_ssh = write_mock_ssh(&base, &script);
        let pool = mux::MuxPool::for_tests(
            mock_ssh.clone(),
            sock_dir,
            Duration::from_millis(40),
            Duration::from_secs(5),
        );
        let c = cfg();

        // 4 concurrent opens on the same bastion must share ONE master (single-flight).
        let mut tasks = Vec::new();
        for i in 0..4u16 {
            let pool = std::sync::Arc::clone(&pool);
            let c = c.clone();
            let prog = mock_ssh.to_string_lossy().into_owned();
            tasks.push(tokio::spawn(async move {
                SshTunnel::open_local_via_pool(&pool, &c, "db.internal", 3306 + i, &prog)
                    .await
                    .unwrap()
            }));
        }
        let mut tunnels = Vec::new();
        for t in tasks {
            let tun = t.await.unwrap();
            assert!(tun.is_alive());
            tunnels.push(tun);
        }

        // Sequential 5th open reuses the warm master.
        let t5 = SshTunnel::open_local_via_pool(
            &pool,
            &c,
            "db2.internal",
            5432,
            &mock_ssh.to_string_lossy(),
        )
        .await
        .unwrap();
        assert!(t5.is_alive());
        tunnels.push(t5);

        let log_now = std::fs::read_to_string(&log_path).unwrap();
        assert_eq!(
            log_now
                .lines()
                .filter(|l| l.starts_with("MASTER_START "))
                .count(),
            1,
            "all 5 tunnels must share 1 bastion master: {log_now}"
        );
        // The 1st tunnel carries its `-L` directly on `start_master` (saving 1
        // ssh spawn on cold bastions); the other 4 attach via `-O forward`.
        assert_eq!(
            log_now
                .lines()
                .filter(|l| l.starts_with("FORWARD "))
                .count(),
            4,
            "subsequent 4 tunnels attach via -O forward (1st rides on start_master): {log_now}"
        );

        // A cancel logs before its process exits. The worker releases the
        // forward lease and starts the idle TTL only after it has waited for
        // that exit. Exercise the actual reaper until it sees the idle master.
        assert_eq!(pool.reap_idle().await, 0, "active master must stay alive");
        drop(tunnels);
        let reaped = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let count = pool.reap_idle().await;
                if count != 0 {
                    break count;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("master did not become idle after cancelling all forwards");
        assert_eq!(reaped, 1);
        let log_final = std::fs::read_to_string(&log_path).unwrap();
        assert_eq!(
            log_final
                .lines()
                .filter(|l| l.starts_with("CANCEL "))
                .count(),
            5,
            "dropping each multiplexed tunnel must run -O cancel: {log_final}"
        );
        assert_eq!(
            log_final.lines().filter(|l| l.starts_with("EXIT ")).count(),
            1,
            "idle master must be cleanly shut down with -O exit: {log_final}"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn mux_failure_falls_back_gracefully_to_standalone_local_forward() {
        let base = std::env::temp_dir().join(format!(
            "omux-fallback-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&base).unwrap();
        let sock_dir = base.join("s");
        // Mock ssh that refuses -M (restrictive bastion) but succeeds on standalone -L.
        let script = r#"#!/bin/sh
PREV=""
LOCAL_PORT=""
for arg in "$@"; do
  if [ "$arg" = "-M" ]; then
    echo "ControlMaster disabled on this host" >&2
    exit 255
  fi
  if [ "$PREV" = "-L" ]; then
    # 127.0.0.1:<local>:<remote>:<port>
    LOCAL_PORT=$(echo "$arg" | cut -d: -f2)
  fi
  PREV="$arg"
done
echo "debug1: Local forwarding listening on 127.0.0.1 port ${LOCAL_PORT}." >&2
exec sleep 30
"#;
        let mock_ssh = write_mock_ssh(&base, script);
        let pool = mux::MuxPool::for_tests(
            mock_ssh.clone(),
            sock_dir,
            Duration::from_secs(60),
            Duration::from_secs(5),
        );
        let tunnel = SshTunnel::open_local_via_pool(
            &pool,
            &cfg(),
            "db.internal",
            3306,
            &mock_ssh.to_string_lossy(),
        )
        .await
        .expect("mux rejection must transparently fall back to standalone ssh -N -L");
        assert!(tunnel.is_alive());
        assert!(matches!(tunnel.backend, TunnelBackend::Standalone(_)));
        drop(tunnel);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn mux_fatal_master_error_does_not_fall_back_to_standalone() {
        let base = std::env::temp_dir().join(format!(
            "omux-fatal-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&base).unwrap();
        let log_path = base.join("calls.log");
        let sock_dir = base.join("s");
        let script = format!(
            r#"#!/bin/sh
echo "CALL $*" >> "{}"
echo "me@bastion.example.com: Permission denied (publickey)." >&2
exit 255
"#,
            log_path.display()
        );
        let mock_ssh = write_mock_ssh(&base, &script);
        let pool = mux::MuxPool::for_tests(
            mock_ssh.clone(),
            sock_dir,
            Duration::from_secs(60),
            Duration::from_secs(5),
        );
        let err = SshTunnel::open_local_via_pool(
            &pool,
            &cfg(),
            "db.internal",
            3306,
            &mock_ssh.to_string_lossy(),
        )
        .await
        .err()
        .expect("auth failure must fail immediately");
        assert!(err.to_string().contains("Permission denied"), "{err}");
        let log = std::fs::read_to_string(&log_path).unwrap();
        assert_eq!(
            log.lines().count(),
            1,
            "fatal master failure must not invoke a second standalone ssh: {log}"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn mux_pool_supports_socks_forward_and_falls_back_when_ctl_d_rejected() {
        let base = std::env::temp_dir().join(format!(
            "omux-socks-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&base).unwrap();
        let log_path = base.join("events.log");
        let sock_dir = base.join("s");
        let script = format!(
            r#"#!/bin/sh
LOG="{}"
IS_MASTER=0
CTL_OP=""
SOCK=""
DFWD=""
PREV=""
for arg in "$@"; do
  if [ "$arg" = "-M" ]; then IS_MASTER=1; fi
  if [ "$PREV" = "-O" ]; then CTL_OP="$arg"; fi
  if [ "$PREV" = "-S" ]; then SOCK="$arg"; fi
  if [ "$PREV" = "-D" ]; then DFWD="$arg"; fi
  PREV="$arg"
done
if [ "$IS_MASTER" = "1" ]; then
  echo "MASTER_START $SOCK $DFWD" >> "$LOG"
  touch "$SOCK"
  echo "debug1: Entering interactive session." >&2
  exec sleep 30
fi
if [ "$CTL_OP" = "forward" ] && [ -n "$DFWD" ]; then
  echo "SOCKS_FORWARD $SOCK $DFWD" >> "$LOG"
  exit 0
fi
if [ "$CTL_OP" = "cancel" ] && [ -n "$DFWD" ]; then
  echo "SOCKS_CANCEL $SOCK $DFWD" >> "$LOG"
  exit 0
fi
exit 255
"#,
            log_path.display()
        );
        let mock_ssh = write_mock_ssh(&base, &script);
        let pool = mux::MuxPool::for_tests(
            mock_ssh.clone(),
            sock_dir,
            Duration::from_secs(60),
            Duration::from_secs(5),
        );
        let tunnel = SshTunnel::open_socks_via_pool(&pool, &cfg(), &mock_ssh.to_string_lossy())
            .await
            .expect("mux SOCKS forward must succeed on warm master");
        assert!(tunnel.is_alive());
        assert!(matches!(tunnel.backend, TunnelBackend::Multiplexed(_)));
        drop(tunnel);
        for _ in 0..40 {
            let log = std::fs::read_to_string(&log_path).unwrap_or_default();
            if log.lines().any(|l| l.starts_with("SOCKS_CANCEL ")) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        let log = std::fs::read_to_string(&log_path).unwrap();
        assert!(
            log.lines()
                .any(|l| l.starts_with("MASTER_START ") && l.contains("127.0.0.1:")),
            "initial SOCKS -D rides directly on start_master: {log}"
        );
        assert!(log.contains("SOCKS_CANCEL "), "{log}");
        let _ = std::fs::remove_dir_all(&base);
    }
}
