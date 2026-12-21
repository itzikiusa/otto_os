//! SFTP file browsing/transfer by driving the system `sftp` binary.
//!
//! Otto has no embedded SSH stack — to reuse a connection's *exact* auth
//! (keys, ssh-agent, `~/.ssh/config`, `ProxyJump`/bastion) we shell out to the
//! system `sftp` client, exactly as [`crate::SshTunnel`] does for `ssh`. The
//! daemon runs on the user's Mac, so sftp `get`/`put` read/write the user's
//! real local disk.
//!
//! Each [`SftpSession`] owns a private `ControlMaster`/`ControlPersist` socket
//! (under a unique temp dir, cleaned up on `Drop`) so the multiple batch
//! invocations a browse session makes reuse one multiplexed connection — fast
//! even through a bastion. Every method runs `sftp -b -`, feeding batch
//! commands on stdin and capturing stdout/stderr; on a non-zero exit the
//! stderr is surfaced as the error.

pub mod wire;

use std::path::PathBuf;
use std::process::Stdio;

use otto_core::{Error, Result};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

/// Connect-timeout (seconds) handed to `sftp -o ConnectTimeout`.
const CONNECT_TIMEOUT_SECS: u32 = 12;

/// Bound on a metadata op (`pwd`, `ls`, `mkdir`, `rm`, `rename`). These finish in
/// well under a second on a live link; a hang means the multiplexed connection
/// died under us (laptop sleep, Wi-Fi/VPN change), so fail fast and reconnect.
const META_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// Bound on a whole-file `get` / `put` (the governed transfer path applies its
/// own, caller-chosen limit on top).
const TRANSFER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);

/// How often [`SftpSession::download_prefix`] checks how far the `get` got.
const PREFIX_POLL: std::time::Duration = std::time::Duration::from_millis(50);

/// One directory entry from a remote `ls -la` longname listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SftpEntry {
    pub name: String,
    /// "dir" | "file" | "symlink" | "other".
    pub kind: String,
    pub size: u64,
    /// The raw date/time field from the listing (e.g. "Jun 20 12:00" or
    /// "Jun 20  2025"); `None` if it couldn't be located.
    pub mtime: Option<String>,
    /// `mtime` as sortable ISO 8601 in the server's local time: `YYYY-MM-DDTHH:MM`
    /// for recent files, `YYYY-MM-DD` for older ones; `None` if unparseable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified: Option<String>,
    /// The 10-char permission string (e.g. "drwxr-xr-x").
    pub perms: String,
    /// For symlinks, the link target (the part after " -> "); `None` otherwise.
    pub symlink_target: Option<String>,
}

/// Connection params for an SFTP session — the SSH subset of a connection
/// profile. Auth is the system ssh client's (agent / `identity_file` / config).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SftpParams {
    pub host: String,
    pub port: Option<u16>,
    pub user: Option<String>,
    /// Path to a private key on disk (optional; agent/config used otherwise).
    pub identity_file: Option<String>,
    /// `ProxyJump` spec (`-J`), e.g. `bastion.example.com` (optional).
    pub jump: Option<String>,
}

impl SftpParams {
    /// Validate host, user, jump chain, and identity file using the same rules
    /// as [`crate::SshTunnelConfig::validate`] so malformed fields cannot
    /// inject options or control characters into `sftp` / `ProxyCommand`.
    pub fn validate(&self) -> Result<()> {
        if !crate::valid_ssh_host(&self.host) {
            return Err(Error::Invalid(format!(
                "sftp host '{}' is not a valid hostname or IP address",
                self.host
            )));
        }
        if let Some(user) = self.user.as_deref().filter(|s| !s.is_empty()) {
            if !crate::valid_ssh_user(user) {
                return Err(Error::Invalid(format!(
                    "sftp user '{user}' is not a valid user name"
                )));
            }
        }
        if let Some(id) = self.identity_file.as_deref().filter(|s| !s.is_empty()) {
            if !crate::valid_identity_file(id) {
                return Err(Error::Invalid(
                    "sftp identity_file must not contain control characters or newlines".into(),
                ));
            }
        }
        if let Some(jump) = self.jump.as_deref().filter(|s| !s.trim().is_empty()) {
            if !crate::valid_proxy_jump(jump) {
                return Err(Error::Invalid(format!(
                    "sftp jump host '{jump}' must be [user@]host[:port] hops separated by commas, \
                     with no spaces and none starting with '-'"
                )));
            }
        }
        Ok(())
    }
}

/// A live SFTP "session": a set of base `sftp` args plus a private control
/// socket. Methods run `sftp -b -` per op; the control master keeps the
/// underlying connection warm between ops.
pub struct SftpSession {
    params: SftpParams,
    program: PathBuf,
    #[cfg(test)]
    probe_timeout: std::time::Duration,
    #[cfg(test)]
    probe_started: Option<tokio::sync::mpsc::Sender<u32>>,
    /// Unique temp dir holding the ControlMaster socket; removed on drop.
    ctl_dir: PathBuf,
    ctl_path: String,
}

impl SftpSession {
    /// Build a session from connection params. Creates a private temp dir for
    /// the control socket. No network I/O happens until the first method call.
    pub fn new(params: SftpParams) -> Result<Self> {
        Self::with_program(params, PathBuf::from("sftp"))
    }

    /// Inject the executable for isolated transport fixtures. HTTP callers never
    /// control this value; production uses the system SFTP client.
    #[doc(hidden)]
    pub fn with_program(params: SftpParams, program: PathBuf) -> Result<Self> {
        params.validate()?;
        // A unique dir per session keeps the control socket private (0700 by
        // mkdir default under TMPDIR) and lets Drop clean it up wholesale.
        let ctl_dir = ctl_dir_in(&std::env::temp_dir());
        std::fs::create_dir_all(&ctl_dir)
            .map_err(|e| Error::Internal(format!("create sftp control dir: {e}")))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&ctl_dir, std::fs::Permissions::from_mode(0o700))
                .map_err(|e| Error::Internal(format!("secure sftp control dir: {e}")))?;
        }
        let ctl_path = ctl_dir.join("ctl.sock").to_string_lossy().into_owned();
        Ok(Self {
            params,
            program,
            #[cfg(test)]
            probe_timeout: std::time::Duration::from_millis(500),
            #[cfg(test)]
            probe_started: None,
            ctl_dir,
            ctl_path,
        })
    }

    fn tunnel_config(&self) -> crate::SshTunnelConfig {
        crate::SshTunnelConfig {
            host: self.params.host.clone(),
            port: self.params.port.unwrap_or(22),
            user: self.params.user.clone().unwrap_or_default(),
            identity_file: self.params.identity_file.clone(),
            proxy_jump: self.params.jump.clone(),
        }
    }

    /// The common `sftp` args every op uses: batch/non-interactive auth,
    /// `GSSAPIAuthentication=no` (eliminates VPN/Kerberos stalls), the
    /// same trust-on-first-use host-key policy [`crate::SshTunnel`] uses
    /// (`StrictHostKeyChecking=accept-new` — under `BatchMode` a first-time host
    /// would otherwise fail with "Host key verification failed"), a bounded
    /// connect, and either a warm shared `MuxPool` control socket or a
    /// per-session ControlMaster socket. The target (`user@host`) is appended
    /// by the caller via [`Self::target`].
    fn base_args(&self) -> Vec<String> {
        self.client_args(false)
    }

    // The subsystem and batch clients must see the same profile, ProxyJump,
    // authentication options and ControlPath. Only the client syntax differs.
    fn client_args(&self, subsystem: bool) -> Vec<String> {
        let p = &self.params;
        // Reuse a warm bastion ControlMaster from Otto's shared MuxPool when
        // running the real system `sftp` client so SFTP opens in ~15–40 ms
        // over an already-authenticated bastion (no cold TCP+KEX+auth).
        let shared_mux_ctl = (self.program == std::path::Path::new("sftp"))
            .then(|| crate::existing_mux_control_path(&self.tunnel_config()))
            .flatten();
        let mut args = vec![
            if subsystem { "-T" } else { "-b" }.into(),
            if subsystem { "-s" } else { "-" }.into(),
            "-o".into(),
            "BatchMode=yes".into(),
            "-o".into(),
            "GSSAPIAuthentication=no".into(),
            "-o".into(),
            "StrictHostKeyChecking=accept-new".into(),
            "-o".into(),
            format!("ConnectTimeout={CONNECT_TIMEOUT_SECS}"),
            "-o".into(),
            "ControlMaster=auto".into(),
        ];
        if let Some(mux_ctl) = shared_mux_ctl {
            args.push("-o".into());
            args.push(format!("ControlPath={}", mux_ctl.display()));
        } else {
            args.extend([
                "-o".into(),
                format!("ControlPath={}", self.ctl_path),
                "-o".into(),
                "ControlPersist=60s".into(),
            ]);
        }
        args.extend([
            // The ControlMaster outlives a single op, so it must notice a dead
            // path itself: without keep-alives a master whose network vanished
            // (sleep, Wi-Fi/VPN switch) stays "up" for TCP's ~2h timeout and
            // every later browse attaches to it and hangs. Two missed probes
            // (~30s) make it exit; the next op then dials a fresh connection.
            "-o".into(),
            "ServerAliveInterval=15".into(),
            "-o".into(),
            "ServerAliveCountMax=2".into(),
        ]);
        if let Some(port) = p.port {
            args.extend([if subsystem { "-p" } else { "-P" }.into(), port.to_string()]);
        }
        args.extend(crate::KEYCHAIN_OPTS.iter().map(|s| s.to_string()));
        let identity = p.identity_file.as_deref().filter(|s| !s.is_empty());
        if let Some(identity) = identity {
            args.push("-i".into());
            args.push(identity.to_string());
        }
        if let Some(jump) = p.jump.as_deref().filter(|s| !s.is_empty()) {
            args.extend(crate::jump_args(jump, identity));
        }
        // `--` ends option parsing: the destination is never read as an option
        // (a profile host like `-oProxyCommand=…` would otherwise run locally).
        args.push("--".into());
        args.push(self.target());
        if subsystem {
            args.push("sftp".into());
        }
        args
    }

    /// `user@host` (or `host` when no user is set), matching `build_command`.
    fn target(&self) -> String {
        match self.params.user.as_deref().filter(|s| !s.is_empty()) {
            Some(user) => format!("{user}@{}", self.params.host),
            None => self.params.host.clone(),
        }
    }

    /// Run `sftp -b -` feeding `batch` on stdin; return stdout on success or the
    /// stderr (first non-empty line, else whole) as the error on a non-zero
    /// exit. Secrets are never in argv (key/agent auth) so args are safe.
    async fn run(&self, batch: &str) -> Result<String> {
        self.run_bounded(batch, META_TIMEOUT).await
    }

    /// [`Self::run`] with an explicit bound. On timeout the shared control
    /// master is torn down as well: the usual cause is a connection that died
    /// silently (sleep / network change), and leaving its master in place would
    /// make every following op attach to it and hang the same way.
    async fn run_bounded(&self, batch: &str, limit: std::time::Duration) -> Result<String> {
        match tokio::time::timeout(limit, self.run_inner(batch)).await {
            Ok(result) => result,
            Err(_) => {
                self.reset_master().await;
                Err(Error::Upstream(format!(
                    "SFTP operation timed out after {}s — the connection may have dropped \
                     (sleep or network change); Otto reset it, so retry",
                    limit.as_secs()
                )))
            }
        }
    }

    /// Close this session's ControlMaster (`ssh -O exit`, bounded) and remove a
    /// leftover socket so the next op dials a fresh connection. Best-effort.
    pub async fn reset_master(&self) {
        let path = std::path::Path::new(&self.ctl_path);
        if !tokio::fs::try_exists(path).await.unwrap_or(false) {
            return;
        }
        let exit = Command::new("ssh")
            .args([
                "-o",
                &format!("ControlPath={}", self.ctl_path),
                "-O",
                "exit",
                "--",
                &self.target(),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .status();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), exit).await;
        let _ = tokio::fs::remove_file(path).await;
    }

    async fn run_inner(&self, batch: &str) -> Result<String> {
        let mut cmd = Command::new(&self.program);
        cmd.args(self.base_args())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd
            .spawn()
            .map_err(|e| Error::Upstream(format!("failed to start sftp: {e}")))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(batch.as_bytes())
                .await
                .map_err(|e| Error::Upstream(format!("sftp stdin write: {e}")))?;
            // Trailing newline + EOF so the last command runs and sftp exits.
            let _ = stdin.write_all(b"\n").await;
            drop(stdin);
        }
        let out = child
            .wait_with_output()
            .await
            .map_err(|e| Error::Upstream(format!("sftp wait: {e}")))?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            // The explanatory line, not ssh's known_hosts / post-quantum
            // notices that precede it, plus a fix hint for connect failures.
            let diagnosis = crate::diagnose::diagnose(&String::from_utf8_lossy(&out.stderr));
            let msg = if diagnosis.is_empty() {
                format!("sftp exited with {}", out.status)
            } else {
                diagnosis.to_string()
            };
            Err(Error::Upstream(msg))
        }
    }

    /// Resolve the remote working/home dir to an absolute path (anchors the UI).
    pub async fn pwd(&self) -> Result<String> {
        let out = self.run("pwd").await?;
        parse_pwd(&out)
            .ok_or_else(|| Error::Upstream("could not resolve remote working directory".into()))
    }

    /// List a remote directory via `ls -la`, parsing the longname listing.
    pub async fn list(&self, path: &str) -> Result<Vec<SftpEntry>> {
        Ok(self.list_capped(path, usize::MAX).await?.0)
    }

    /// Resolve the remote working directory AND list it (capped at `max`
    /// entries) in a SINGLE `sftp -b -` spawn (`pwd\nls -la`), eliminating the
    /// cold double-spawn on initial SFTP browse.
    pub async fn pwd_and_list_capped(&self, max: usize) -> Result<(String, Vec<SftpEntry>, bool)> {
        let batch = "pwd\nls -la";
        match tokio::time::timeout(META_TIMEOUT, self.pwd_and_list_capped_inner(batch, max)).await {
            Ok(result) => result,
            Err(_) => {
                self.reset_master().await;
                Err(Error::Upstream(format!(
                    "SFTP operation timed out after {}s — the connection may have dropped \
                     (sleep or network change); Otto reset it, so retry",
                    META_TIMEOUT.as_secs()
                )))
            }
        }
    }

    async fn pwd_and_list_capped_inner(
        &self,
        batch: &str,
        max: usize,
    ) -> Result<(String, Vec<SftpEntry>, bool)> {
        let (pwd, entries, truncated) = self.stream_listing_batch(batch, max, true).await?;
        let path = pwd
            .ok_or_else(|| Error::Upstream("could not resolve remote working directory".into()))?;
        Ok((path, entries, truncated))
    }

    /// [`Self::list`] keeping at most `max` entries; the flag is `true` when
    /// the directory held more (a 100k-entry spool/maildir/`/tmp` would
    /// otherwise ship a multi-MB JSON array the UI can't lay out).
    ///
    /// Streams stdout incrementally and stops reading / terminates the `sftp`
    /// child as soon as `max + 1` entries are observed so oversized directories
    /// do not allocate full stdout buffers before capping.
    pub async fn list_capped(&self, path: &str, max: usize) -> Result<(Vec<SftpEntry>, bool)> {
        // Listing an explicit directory makes OpenSSH prefix every filename
        // with that path. Enter it first so returned identities are basenames.
        let batch = format!("cd {}\nls -la", quote_path_checked(path)?);
        match tokio::time::timeout(META_TIMEOUT, self.stream_listing_batch(&batch, max, false))
            .await
        {
            Ok(Ok((_, entries, truncated))) => Ok((entries, truncated)),
            Ok(Err(e)) => Err(e),
            Err(_) => {
                self.reset_master().await;
                Err(Error::Upstream(format!(
                    "SFTP operation timed out after {}s — the connection may have dropped \
                     (sleep or network change); Otto reset it, so retry",
                    META_TIMEOUT.as_secs()
                )))
            }
        }
    }

    async fn stream_listing_batch(
        &self,
        batch: &str,
        max: usize,
        capture_pwd: bool,
    ) -> Result<(Option<String>, Vec<SftpEntry>, bool)> {
        let mut cmd = Command::new(&self.program);
        cmd.args(self.base_args())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let child = cmd
            .spawn()
            .map_err(|e| Error::Upstream(format!("failed to start sftp: {e}")))?;
        let mut child_guard = ProbeChild(Some(child));
        let child = child_guard
            .0
            .as_mut()
            .ok_or_else(|| Error::Internal("missing sftp child handle".into()))?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| Error::Internal("missing sftp piped stdin".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| Error::Internal("missing sftp piped stdout".into()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| Error::Internal("missing sftp piped stderr".into()))?;

        let write_stdin = async move {
            stdin.write_all(batch.as_bytes()).await?;
            // Trailing newline + EOF so the last command runs and sftp exits.
            stdin.write_all(b"\n").await?;
            stdin.shutdown().await?;
            drop(stdin);
            Ok::<(), std::io::Error>(())
        };
        let read_stdout = stream_listing_stdout(stdout, max, capture_pwd);
        let read_stderr = bounded_stderr_drain(stderr);
        tokio::pin!(write_stdin);
        tokio::pin!(read_stdout);
        tokio::pin!(read_stderr);

        let mut stdin_done = false;
        type ListingOut = (Option<String>, Vec<SftpEntry>, bool);
        let mut stdout_res: Option<std::io::Result<ListingOut>> = None;
        let mut stderr_res: Option<std::io::Result<Vec<u8>>> = None;

        while stdout_res.is_none() || stderr_res.is_none() || !stdin_done {
            tokio::select! {
                res = &mut write_stdin, if !stdin_done => {
                    stdin_done = true;
                    // BrokenPipe is expected if sftp exited early (e.g. connect failure);
                    // stderr diagnosis below carries the real reason.
                    if let Err(e) = res {
                        if e.kind() != std::io::ErrorKind::BrokenPipe {
                            return Err(Error::Upstream(format!("sftp stdin write: {e}")));
                        }
                    }
                }
                res = &mut read_stdout, if stdout_res.is_none() => {
                    match res {
                        Ok((pwd, entries, true)) => {
                            if let Some(mut child) = child_guard.0.take() {
                                let _ = child.start_kill();
                                let _ = child.wait().await;
                            }
                            return Ok((pwd, entries, true));
                        }
                        other => stdout_res = Some(other),
                    }
                }
                res = &mut read_stderr, if stderr_res.is_none() => {
                    stderr_res = Some(res);
                }
            }
        }

        let (pwd, entries, truncated) = stdout_res
            .ok_or_else(|| Error::Internal("missing sftp stdout result".into()))?
            .map_err(|e| Error::Upstream(format!("sftp stdout read: {e}")))?;
        let stderr_bytes = stderr_res
            .ok_or_else(|| Error::Internal("missing sftp stderr result".into()))?
            .map_err(|e| Error::Upstream(format!("sftp stderr read: {e}")))?;
        let mut child = child_guard
            .0
            .take()
            .ok_or_else(|| Error::Internal("missing sftp child handle".into()))?;
        let status = child
            .wait()
            .await
            .map_err(|e| Error::Upstream(format!("sftp wait: {e}")))?;
        if status.success() {
            Ok((pwd, entries, truncated))
        } else {
            let diagnosis = crate::diagnose::diagnose(&String::from_utf8_lossy(&stderr_bytes));
            let msg = if diagnosis.is_empty() {
                format!("sftp exited with {status}")
            } else {
                diagnosis.to_string()
            };
            Err(Error::Upstream(msg))
        }
    }

    /// Check whether a remote path already exists (`file`, `dir`, or `symlink`).
    /// Returns `Ok(false)` only on an authoritative not-found error; transport,
    /// auth, and permission errors are propagated.
    pub async fn exists(&self, path: &str) -> Result<bool> {
        let batch = file_probe_command(path)?;
        match self.run(&batch).await {
            Ok(_) => Ok(true),
            Err(Error::Upstream(msg)) if is_sftp_not_found(&msg) => Ok(false),
            Err(err) => Err(err),
        }
    }

    /// Best-effort exact-file metadata, bounded independently of transfers and
    /// directory browsing. A stalled probe cannot hold progress for >500ms.
    pub async fn file_size(&self, path: &str) -> Result<u64> {
        let batch = file_probe_command(path)?;
        let output = self.run_probe(&batch).await?;
        parse_file_size(&output, path)
            .ok_or_else(|| Error::Upstream("SFTP file size unavailable or ambiguous".into()))
    }

    async fn run_probe(&self, batch: &str) -> Result<String> {
        let mut command = Command::new(&self.program);
        command
            .args(self.base_args())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let child = command
            .spawn()
            .map_err(|e| Error::Upstream(format!("failed to start sftp probe: {e}")))?;
        #[cfg(test)]
        if let (Some(started), Some(pid)) = (&self.probe_started, child.id()) {
            let _ = started.try_send(pid);
        }
        let mut owned = ProbeChild(Some(child));
        let child = owned
            .0
            .as_mut()
            .ok_or_else(|| Error::Internal("missing sftp probe child handle".into()))?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| Error::Internal("missing sftp probe piped stdin".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| Error::Internal("missing sftp probe piped stdout".into()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| Error::Internal("missing sftp probe piped stderr".into()))?;
        let work = async {
            tokio::try_join!(
                async move {
                    stdin.write_all(batch.as_bytes()).await?;
                    stdin.write_all(b"\n").await?;
                    stdin.shutdown().await?;
                    drop(stdin);
                    Ok::<(), std::io::Error>(())
                },
                bounded_probe_output(stdout),
                bounded_probe_output(stderr),
                child.wait(),
            )
        };
        #[cfg(not(test))]
        let deadline = std::time::Duration::from_millis(500);
        #[cfg(test)]
        let deadline = self.probe_timeout;
        let (_, stdout, stderr, status) = tokio::time::timeout(deadline, work)
            .await
            .map_err(|_| Error::Upstream("SFTP progress probe timed out".into()))?
            .map_err(|e| Error::Upstream(format!("SFTP progress probe: {e}")))?;
        // wait() completed, so this child has already been reaped.
        owned.0.take();
        if !status.success() {
            let message = String::from_utf8_lossy(&stderr);
            return Err(Error::Upstream(
                message
                    .lines()
                    .find(|line| !line.trim().is_empty())
                    .unwrap_or("SFTP progress probe failed")
                    .to_string(),
            ));
        }
        Ok(String::from_utf8_lossy(&stdout).into_owned())
    }

    /// Download a remote file to a local path (sftp `get`).
    pub async fn download(&self, remote: &str, local: &str) -> Result<()> {
        let batch = format!(
            "get {} {}",
            quote_path_checked(remote)?,
            quote_path_checked(local)?
        );
        self.run_bounded(&batch, TRANSFER_TIMEOUT).await.map(|_| ())
    }

    /// Download at most about `cap` bytes of a remote file to `local` — the
    /// text-preview path, which must not pull a multi-GB log just to show its
    /// first MiB. Runs the same whole-file `get`, polling the local file's
    /// length; once it passes `cap` the transfer is cancelled (dropping the
    /// op kills the `sftp` client — `kill_on_drop`), leaving a prefix of at
    /// least `cap` bytes behind. Pure SFTP (`get`), so it works on SFTP-only
    /// accounts with no remote shell. Returns `true` when the file is larger
    /// than `cap` (stopped early, or completed over the cap).
    pub async fn download_prefix(&self, remote: &str, local: &str, cap: u64) -> Result<bool> {
        let batch = format!(
            "get {} {}",
            quote_path_checked(remote)?,
            quote_path_checked(local)?
        );
        let get = self.run_bounded(&batch, TRANSFER_TIMEOUT);
        get_until_cap(get, std::path::Path::new(local), cap, PREFIX_POLL).await
    }

    /// Upload a local file to a remote path (sftp `put`).
    pub async fn upload(&self, local: &str, remote: &str) -> Result<()> {
        let batch = format!(
            "put {} {}",
            quote_path_checked(local)?,
            quote_path_checked(remote)?
        );
        self.run_bounded(&batch, TRANSFER_TIMEOUT).await.map(|_| ())
    }

    /// Create a remote directory.
    pub async fn mkdir(&self, path: &str) -> Result<()> {
        let batch = format!("mkdir {}", quote_path_checked(path)?);
        self.run(&batch).await.map(|_| ())
    }

    /// Remove a remote file.
    pub async fn remove(&self, path: &str) -> Result<()> {
        let batch = format!("rm {}", quote_path_checked(path)?);
        self.run(&batch).await.map(|_| ())
    }

    /// Remove a remote directory.
    pub async fn rmdir(&self, path: &str) -> Result<()> {
        let batch = format!("rmdir {}", quote_path_checked(path)?);
        self.run(&batch).await.map(|_| ())
    }

    /// Atomically publish a staged file at an unused destination. OpenSSH's
    /// hardlink extension fails if `to` already exists. Unsupported servers
    /// fail the operation without replacing the destination.
    pub async fn publish_no_replace(&self, from: &str, to: &str) -> Result<()> {
        let batch = format!(
            "ln {} {}",
            quote_path_checked(from)?,
            quote_path_checked(to)?
        );
        self.run(&batch).await.map(|_| ())
    }

    /// Rename/move a remote path.
    pub async fn rename(&self, from: &str, to: &str) -> Result<()> {
        let batch = format!(
            "rename {} {}",
            quote_path_checked(from)?,
            quote_path_checked(to)?
        );
        self.run(&batch).await.map(|_| ())
    }
}

struct SftpCleanupJob {
    dir: PathBuf,
    path: String,
    target: String,
}

fn cleanup_control_sync(job: SftpCleanupJob) {
    if std::path::Path::new(&job.path).exists() {
        if let Ok(mut child) = std::process::Command::new("ssh")
            .args([
                "-o",
                &format!("ControlPath={}", job.path),
                "-O",
                "exit",
                "--",
                &job.target,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            loop {
                if child.try_wait().ok().flatten().is_some() {
                    break;
                }
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
    }
    let _ = std::fs::remove_dir_all(job.dir);
}

fn sftp_reaper() -> &'static std::sync::mpsc::SyncSender<SftpCleanupJob> {
    static TX: std::sync::OnceLock<std::sync::mpsc::SyncSender<SftpCleanupJob>> =
        std::sync::OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::sync_channel::<SftpCleanupJob>(256);
        let _ = std::thread::Builder::new()
            .name("otto-sftp-reaper".into())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    cleanup_control_sync(job);
                }
            });
        tx
    })
}

impl Drop for SftpSession {
    fn drop(&mut self) {
        // Never block an async request and never spawn an unbounded OS thread
        // per dropped session: prefer the current Tokio runtime, falling back
        // to a single bounded background reaper thread.
        let job = SftpCleanupJob {
            dir: self.ctl_dir.clone(),
            path: self.ctl_path.clone(),
            target: self.target(),
        };
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                if tokio::fs::try_exists(&job.path).await.unwrap_or(false) {
                    let exit = Command::new("ssh")
                        .args([
                            "-o",
                            &format!("ControlPath={}", job.path),
                            "-O",
                            "exit",
                            "--",
                            &job.target,
                        ])
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .kill_on_drop(true)
                        .status();
                    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), exit).await;
                }
                let _ = tokio::fs::remove_dir_all(&job.dir).await;
            });
            return;
        }
        if sftp_reaper().try_send(job).is_err() {
            let _ = std::fs::remove_dir_all(&self.ctl_dir);
        }
    }
}

/// The session's control dir under `tmp`, or under `/tmp` when that path would
/// be too long: OpenSSH binds the master at `<ControlPath>.<16 random chars>`
/// before renaming it, and macOS caps a socket path at 103 bytes (its default
/// 49-byte TMPDIR does not fit, and the master then silently never starts).
fn ctl_dir_in(tmp: &std::path::Path) -> PathBuf {
    let name = format!("otto-sftp-{}", uniq_token());
    let candidate = tmp.join(&name);
    if candidate.as_os_str().len() + "/ctl.sock".len() + 17 <= 103 {
        candidate
    } else {
        PathBuf::from("/tmp").join(name)
    }
}

/// A short, collision-resistant token for the control-socket dir name. Avoids a
/// uuid dep: pid + a monotonic counter + the coarse wall clock are unique enough
/// for a per-process temp dir.
fn uniq_token() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{pid}-{n}-{nanos}")
}

/// Drive a whole-file transfer `get` writing to `local`, stopping it once the
/// local file holds more than `cap` bytes. `true` = the file exceeds the cap.
/// OpenSSH's sftp-server answers pipelined reads in order, so the bytes on
/// disk are a contiguous prefix whenever the length is sampled.
async fn get_until_cap<F>(
    get: F,
    local: &std::path::Path,
    cap: u64,
    poll: std::time::Duration,
) -> Result<bool>
where
    F: std::future::Future<Output = Result<String>>,
{
    let len = || async { tokio::fs::metadata(local).await.map(|m| m.len()).ok() };
    tokio::pin!(get);
    let mut tick = tokio::time::interval(poll);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            done = &mut get => {
                done?;
                return Ok(len().await.is_some_and(|n| n > cap));
            }
            _ = tick.tick() => {
                // Returning drops `get` → the sftp child is killed mid-transfer.
                if len().await.is_some_and(|n| n > cap) {
                    return Ok(true);
                }
            }
        }
    }
}

/// The caller can drop a probe while either pipe or wait is pending. Keep the
/// child owned until kill + wait completes; never leave a zombie to the caller.
struct ProbeChild(Option<tokio::process::Child>);
impl Drop for ProbeChild {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.start_kill();
            if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                runtime.spawn(async move {
                    let _ = child.wait().await;
                });
            }
        }
    }
}
async fn bounded_probe_output(
    mut stream: impl tokio::io::AsyncRead + Unpin,
) -> std::io::Result<Vec<u8>> {
    const LIMIT: usize = 32 * 1024;
    let mut output = Vec::new();
    let mut buffer = [0u8; 4096];
    loop {
        let count = stream.read(&mut buffer).await?;
        if count == 0 {
            return Ok(output);
        }
        if output.len() + count > LIMIT {
            return Err(std::io::Error::other("SFTP probe output limit exceeded"));
        }
        output.extend_from_slice(&buffer[..count]);
    }
}

/// Drain stderr while capping retained bytes so a noisy `sftp` process can
/// never block on a full pipe or allocate unbounded memory.
async fn bounded_stderr_drain(
    mut stream: impl tokio::io::AsyncRead + Unpin,
) -> std::io::Result<Vec<u8>> {
    const LIMIT: usize = 64 * 1024;
    let mut output = Vec::new();
    let mut buffer = [0u8; 4096];
    loop {
        let count = stream.read(&mut buffer).await?;
        if count == 0 {
            return Ok(output);
        }
        if output.len() < LIMIT {
            let take = (LIMIT - output.len()).min(count);
            output.extend_from_slice(&buffer[..take]);
        }
    }
}

/// Incrementally parse `ls -la` stdout lines (and optionally capture `pwd`'s
/// `Remote working directory:` line), stopping as soon as an entry past `max`
/// is observed so oversized directories never buffer all stdout.
async fn stream_listing_stdout(
    mut stream: impl tokio::io::AsyncRead + Unpin,
    max: usize,
    capture_pwd: bool,
) -> std::io::Result<(Option<String>, Vec<SftpEntry>, bool)> {
    const MAX_LINE_BYTES: usize = 64 * 1024;
    let mut pwd: Option<String> = None;
    let mut entries = Vec::new();
    let mut line_buf = Vec::new();
    let mut oversized_line = false;
    let mut read_buf = [0u8; 8192];

    loop {
        let count = stream.read(&mut read_buf).await?;
        if count == 0 {
            if !oversized_line && !line_buf.is_empty() {
                let raw = String::from_utf8_lossy(&line_buf);
                let line = raw.strip_suffix('\r').unwrap_or(&raw);
                if capture_pwd && pwd.is_none() {
                    if let Some(p) = parse_pwd(line) {
                        pwd = Some(p);
                    }
                }
                if let Some(entry) = parse_longname_line(line) {
                    if entries.len() >= max {
                        return Ok((pwd, entries, true));
                    }
                    entries.push(entry);
                }
            }
            return Ok((pwd, entries, false));
        }

        let mut chunk = &read_buf[..count];
        while !chunk.is_empty() {
            if let Some(pos) = chunk.iter().position(|&b| b == b'\n') {
                if !oversized_line && line_buf.len() + pos <= MAX_LINE_BYTES {
                    line_buf.extend_from_slice(&chunk[..pos]);
                    let raw = String::from_utf8_lossy(&line_buf);
                    let line = raw.strip_suffix('\r').unwrap_or(&raw);
                    if capture_pwd && pwd.is_none() {
                        if let Some(p) = parse_pwd(line) {
                            pwd = Some(p);
                        }
                    }
                    if let Some(entry) = parse_longname_line(line) {
                        if entries.len() >= max {
                            return Ok((pwd, entries, true));
                        }
                        entries.push(entry);
                    }
                }
                line_buf.clear();
                oversized_line = false;
                chunk = &chunk[pos + 1..];
            } else {
                if !oversized_line {
                    if line_buf.len() + chunk.len() > MAX_LINE_BYTES {
                        line_buf.clear();
                        oversized_line = true;
                    } else {
                        line_buf.extend_from_slice(chunk);
                    }
                }
                break;
            }
        }
    }
}

fn is_sftp_not_found(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("not found") || lower.contains("no such file")
}

fn parse_file_size(output: &str, path: &str) -> Option<u64> {
    let mut records = output
        .lines()
        .map(str::trim_start)
        .filter(|line| looks_like_mode(line));
    let mut rest = records.next()?;
    if records.next().is_some() || !rest.starts_with('-') {
        return None;
    }
    let mut size = None;
    for column in 0..8 {
        let end = rest.find(char::is_whitespace)?;
        if column == 4 {
            size = rest[..end].parse::<u64>().ok();
        }
        // The final separator is one space. Any more are part of the
        // relative filename, just as in parse_longname_line.
        rest = if column == 7 {
            rest[end..].strip_prefix(' ')?
        } else {
            rest[end..].trim_start()
        };
    }
    // Retain repeated spaces in the path.
    // Numeric OpenSSH listings supply the full path (relative if requested so).
    use std::path::Component;
    let visible = std::path::Path::new(rest)
        .components()
        .filter(|c| *c != Component::CurDir);
    let requested = std::path::Path::new(path)
        .components()
        .filter(|c| *c != Component::CurDir);
    if visible.eq(requested) {
        size
    } else {
        None
    }
}

/// OpenSSH makeargv escapes quoted ? [ * itself. Braces need one explicit
/// escape preserved by makeargv for its subsequent GLOB_BRACE expansion.
/// See openssh-portable/sftp.c makeargv and do_globbed_ls.
fn file_probe_command(path: &str) -> Result<String> {
    if path.is_empty() || path.chars().any(char::is_control) {
        return Err(Error::Invalid("invalid SFTP progress path".into()));
    }
    let mut out = String::from("@ls -ln \"");
    if !path.starts_with('/') {
        out.push_str("./");
    }
    for ch in path.chars() {
        if matches!(ch, '"' | '\\' | '{' | '}') {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('"');
    if out.len() >= 8192 {
        return Err(Error::Invalid("SFTP progress path is too long".into()));
    }
    Ok(out)
}

/// Double-quote a remote/local path for an sftp batch command, escaping the
/// characters that are special inside double quotes (`"` and `\`). sftp's batch
/// parser honours double quotes, so this keeps names with spaces intact.
fn quote(path: &str) -> String {
    let mut out = String::with_capacity(path.len() + 2);
    out.push('"');
    for ch in path.chars() {
        if ch == '"' || ch == '\\' {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('"');
    out
}

/// Quote a path for an sftp batch command, REJECTING any control character.
///
/// `sftp -b` is line-oriented and supports a `!cmd` local-shell escape, so a
/// path containing a newline (or CR) could split the batch and smuggle a
/// `!command` onto its own line — local command execution from a hostile remote
/// filename the user merely browses/clicks. No legitimate path component holds a
/// control char, so reject them all up front (defence in depth: also covers the
/// caller-supplied local path that gets interpolated into `get`/`put`).
fn quote_checked(path: &str) -> Result<String> {
    if path.chars().any(char::is_control) {
        return Err(Error::Upstream(
            "path contains a control character (rejected for safety)".into(),
        ));
    }
    Ok(quote(path))
}

/// Like [`quote_checked`], and prefixes leading-`-` relative paths with `./`
/// so OpenSSH `sftp` commands (`get`/`put`/`rm`/`mkdir`/`rename`/`cd`) never
/// interpret a filename like `-r` or `-a` as an option flag.
fn quote_path_checked(path: &str) -> Result<String> {
    if path.starts_with('-') {
        quote_checked(&format!("./{path}"))
    } else {
        quote_checked(path)
    }
}

/// Parse the absolute path out of sftp `pwd` output. The client prints a line
/// like `Remote working directory: /home/me`; we also tolerate a bare path.
fn parse_pwd(out: &str) -> Option<String> {
    for line in out.lines() {
        // Directory names can end in whitespace or contain ": /". Only
        // remove the prefix of a labeled response, never path characters.
        let line = line.trim_start();
        if line.starts_with('/') {
            return Some(line.to_string());
        }
        if let Some((_, path)) = line.split_once(": ") {
            let path = path.trim_start();
            if path.starts_with('/') {
                return Some(path.to_string());
            }
        }
    }
    None
}

/// Parse a remote `ls -la` longname listing into entries.
///
/// Robust by design: only lines whose first token looks like a mode string
/// (`^[-dlbcps][rwxsStT-]{9}`) are considered — this filters command echoes,
/// the `sftp>` prompt, blank lines, and "total N" headers. From a kept line:
/// perms = field 0, size = field 4 (numeric), name = the exact suffix after
/// the eight metadata fields. OpenSSH does not add classification indicators
/// or link targets to this command; literal suffixes remain part of the name.
/// The entry type comes from `perms[0]`.
/// The "." entry is excluded.
/// Directory listings are cut at this many entries (`truncated: true`).
pub const MAX_LIST_ENTRIES: usize = 20_000;

#[cfg(test)]
fn parse_longname_listing(out: &str) -> Vec<SftpEntry> {
    parse_longname_listing_capped(out, usize::MAX).0
}

fn parse_longname_line(raw: &str) -> Option<SftpEntry> {
    let trimmed = raw.trim_start();
    if !looks_like_mode(trimmed) {
        return None;
    }
    // Consume just the eight metadata fields. The separator after the
    // timestamp is ONE space; everything after it belongs to the filename,
    // including leading, repeated and trailing spaces. OpenSSH formats its
    // own long listing and does not add -F indicators or symlink targets.
    let mut rest = trimmed;
    let mut fields = Vec::with_capacity(8);
    for column in 0..8 {
        let end = rest.find(char::is_whitespace)?;
        fields.push(&rest[..end]);
        rest = if column == 7 {
            &rest[end + 1..]
        } else {
            rest[end..].trim_start()
        };
    }
    if fields.len() != 8 || rest.is_empty() {
        return None;
    }
    let perms = fields[0].to_string();
    let size = fields[4].parse().unwrap_or(0);
    let mtime = Some(fields[5..8].join(" "));
    let modified = ls_date_iso(fields[5], fields[6], fields[7], today());
    let kind = match perms.as_bytes()[0] {
        b'd' => "dir",
        b'l' => "symlink",
        b'-' => "file",
        _ => "other",
    }
    .to_string();
    let name = rest.to_string();
    if name == "." {
        return None;
    }
    Some(SftpEntry {
        name,
        kind,
        size,
        mtime,
        modified,
        perms,
        symlink_target: None,
    })
}

/// Today's UTC date as (year, month, day).
fn today() -> (i64, u32, u32) {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    // Civil date from days since 1970-01-01 (H. Hinnant's algorithm).
    let z = secs.div_euclid(86_400) + 719_468;
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (z.div_euclid(146_097) * 400 + yoe + i64::from(m <= 2), m, d)
}

/// `ls -l`'s date words ("Jun 20 12:00" or "Jun 20 2025") as ISO 8601. The
/// no-year form is the most recent such date not in the future (a day of
/// slack for the server's time zone).
fn ls_date_iso(mon: &str, day: &str, year_or_time: &str, today: (i64, u32, u32)) -> Option<String> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let m = MONTHS.iter().position(|x| *x == mon)? as u32 + 1;
    let d: u32 = day.parse().ok().filter(|d| (1..=31).contains(d))?;
    if let Some((h, min)) = year_or_time.split_once(':') {
        let (h, min): (u32, u32) = (h.parse().ok()?, min.parse().ok()?);
        let (ty, tm, td) = today;
        let leap = ty % 4 == 0 && (ty % 100 != 0 || ty % 400 == 0);
        let last_day = match tm {
            2 if leap => 29,
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        };
        // One day's slack must also cross month and year boundaries.
        let tomorrow = if td < last_day {
            (ty, tm, td + 1)
        } else if tm == 12 {
            (ty + 1, 1, 1)
        } else {
            (ty, tm + 1, 1)
        };
        let y = if (m, d) > (tomorrow.1, tomorrow.2) {
            tomorrow.0 - 1
        } else {
            tomorrow.0
        };
        Some(format!("{y:04}-{m:02}-{d:02}T{h:02}:{min:02}"))
    } else {
        let y: i64 = year_or_time.parse().ok()?;
        Some(format!("{y:04}-{m:02}-{d:02}"))
    }
}

/// Parse at most `max` entries; the flag reports that a further entry existed.
#[cfg(test)]
fn parse_longname_listing_capped(out: &str, max: usize) -> (Vec<SftpEntry>, bool) {
    let mut entries = Vec::new();
    for raw in out.lines() {
        let Some(entry) = parse_longname_line(raw) else {
            continue;
        };
        if entries.len() >= max {
            return (entries, true);
        }
        entries.push(entry);
    }
    (entries, false)
}

/// True when `s` begins with a 10-char unix mode string:
/// type char in `[-dlbcps]` followed by 9 perm chars in `[rwxsStT-]`.
fn looks_like_mode(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() < 10 {
        return false;
    }
    let type_ok = matches!(bytes[0], b'-' | b'd' | b'l' | b'b' | b'c' | b'p' | b's');
    if !type_ok {
        return false;
    }
    bytes[1..10]
        .iter()
        .all(|&b| matches!(b, b'r' | b'w' | b'x' | b's' | b'S' | b't' | b'T' | b'-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quote_checked_rejects_control_chars() {
        // A newline would split the sftp batch line and let a planted filename
        // smuggle a `!local-command` — must be rejected (local RCE guard).
        assert!(quote_checked("foo\n!touch /tmp/PWNED").is_err());
        assert!(quote_checked("a\rb").is_err());
        assert!(quote_checked("a\tb").is_err());
        assert!(quote_checked("a\0b").is_err());
        // Ordinary names (incl. spaces/quotes/backslashes) still quote fine.
        assert_eq!(quote_checked("normal name").unwrap(), "\"normal name\"");
        assert_eq!(quote_checked(r#"a"b\c"#).unwrap(), r#""a\"b\\c""#);
    }

    #[test]
    fn listing_cap_sets_truncated() {
        let mut out = String::from("total 1\ndrwxr-xr-x 2 me staff 64 Jun 20 12:00 .\n");
        for i in 0..50 {
            out.push_str(&format!("-rw-r--r-- 1 me staff {i} Jun 20 12:00 f{i}\n"));
        }
        let (e, truncated) = parse_longname_listing_capped(&out, 20);
        assert!(truncated, "more entries than the cap");
        assert_eq!(e.len(), 20);
        assert_eq!(e[0].name, "f0");
        assert_eq!(e[19].name, "f19");
        // Exactly at the cap is complete, not truncated ("." never counts).
        let (e, truncated) = parse_longname_listing_capped(&out, 50);
        assert_eq!((e.len(), truncated), (50, false));
    }

    #[test]
    fn parses_dirs_and_files() {
        let out = "\
total 24
drwxr-xr-x    5 me   staff   160 Jun 20 12:00 .
drwxr-xr-x   12 me   staff   384 Jun 19 09:30 ..
drwxr-xr-x    3 me   staff    96 Jun 20 12:00 src
-rw-r--r--    1 me   staff  1024 Jun 20 12:00 README.md
";
        let e = parse_longname_listing(out);
        // "." excluded; ".." kept (a real navigable entry); src + README.
        assert_eq!(e.len(), 3);
        assert_eq!(e[0].name, "..");
        assert_eq!(e[0].kind, "dir");
        let src = e.iter().find(|x| x.name == "src").unwrap();
        assert_eq!(src.kind, "dir");
        assert_eq!(src.size, 96);
        let readme = e.iter().find(|x| x.name == "README.md").unwrap();
        assert_eq!(readme.kind, "file");
        assert_eq!(readme.size, 1024);
        assert_eq!(readme.perms, "-rw-r--r--");
        assert_eq!(readme.mtime.as_deref(), Some("Jun 20 12:00"));
    }

    #[test]
    fn parses_name_with_spaces() {
        let out = "-rw-r--r--  1 me staff 2048 Jun 20 12:00 My Report Final (v2).pdf\n";
        let e = parse_longname_listing(out);
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].name, "My Report Final (v2).pdf");
        assert_eq!(e[0].size, 2048);
        assert_eq!(e[0].kind, "file");
    }

    #[test]
    fn parses_symlink_with_target() {
        let out = "lrwxr-xr-x  1 me staff 11 Jun 20 12:00 current\n";
        let e = parse_longname_listing(out);
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].name, "current");
        assert_eq!(e[0].kind, "symlink");
        assert!(e[0].symlink_target.is_none());
    }

    #[test]
    fn parses_both_date_forms() {
        let out = "\
-rw-r--r--  1 me staff  10 Jun 20 12:00 recent.txt
-rw-r--r--  1 me staff  20 Jun 20  2025 old.txt
";
        let e = parse_longname_listing(out);
        assert_eq!(e.len(), 2);
        let recent = e.iter().find(|x| x.name == "recent.txt").unwrap();
        assert_eq!(recent.mtime.as_deref(), Some("Jun 20 12:00"));
        let old = e.iter().find(|x| x.name == "old.txt").unwrap();
        assert_eq!(old.mtime.as_deref(), Some("Jun 20 2025"));
        assert_eq!(old.modified.as_deref(), Some("2025-06-20"));
        assert!(recent
            .modified
            .as_deref()
            .unwrap()
            .ends_with("-06-20T12:00"));
    }

    /// The no-year form is this year unless that would be in the future.
    #[test]
    fn ls_dates_become_sortable_iso() {
        let jan_5 = (2026, 1, 5);
        assert_eq!(
            ls_date_iso("Jan", "02", "09:00", jan_5).as_deref(),
            Some("2026-01-02T09:00")
        );
        assert_eq!(
            ls_date_iso("Dec", "30", "23:15", jan_5).as_deref(),
            Some("2025-12-30T23:15")
        );
        assert_eq!(
            ls_date_iso("Jan", "6", "08:00", jan_5).as_deref(),
            Some("2026-01-06T08:00")
        );
        assert_eq!(
            ls_date_iso("Dec", "30", "2025", jan_5).as_deref(),
            Some("2025-12-30")
        );
        assert_eq!(ls_date_iso("Juin", "30", "2025", jan_5), None);
        let (y, m, d) = today();
        assert!(y >= 2026 && (1..=12).contains(&m) && (1..=31).contains(&d));
    }

    #[test]
    fn sftp_date_slack_crosses_month_and_year_boundaries() {
        for (today, month, year) in [
            ((2026, 2, 28), "Mar", "2026-03"),
            ((2028, 2, 29), "Mar", "2028-03"),
            ((2028, 2, 28), "Mar", "2027-03"),
            ((2026, 12, 31), "Jan", "2027-01"),
            ((2026, 4, 30), "May", "2026-05"),
        ] {
            assert_eq!(
                ls_date_iso(month, "1", "00:05", today).unwrap(),
                format!("{year}-01T00:05")
            );
        }
    }

    #[test]
    fn filters_echo_and_prompt_lines() {
        // A stray command echo, the sftp prompt, and a "total" header must all
        // be filtered — only real listing rows survive.
        let out = "\
sftp> ls -la \"/home/me\"
ls -la /home/me
total 8
drwxr-xr-x  2 me staff 64 Jun 20 12:00 keep
not-a-mode-string here we go
";
        let e = parse_longname_listing(out);
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].name, "keep");
        assert_eq!(e[0].kind, "dir");
    }

    #[test]
    fn preserves_literal_suffixes_and_spaces() {
        for name in [
            "mydir@",
            "run.sh*",
            " leading",
            "trailing ",
            "a  b",
            "backup -> old",
        ] {
            let out = format!("-rw-r--r--  1 me staff 64 Jun 20 12:00 {name}\n");
            let entries = parse_longname_listing(&out);
            assert_eq!(entries[0].name, name);
            assert!(entries[0].symlink_target.is_none());
        }
    }

    #[test]
    fn sftp_pwd_keeps_literal_path_characters() {
        assert_eq!(
            parse_pwd("Remote working directory: /home/work  \r\n").as_deref(),
            Some("/home/work  ")
        );
        assert_eq!(
            parse_pwd("/archive: /active \n").as_deref(),
            Some("/archive: /active ")
        );
    }

    #[test]
    fn parse_pwd_from_labeled_line() {
        assert_eq!(
            parse_pwd("Remote working directory: /home/me\n").as_deref(),
            Some("/home/me")
        );
        assert_eq!(parse_pwd("/var/www\n").as_deref(), Some("/var/www"));
        assert_eq!(parse_pwd("sftp> pwd\nno path here"), None);
    }

    #[test]
    fn quote_escapes_specials() {
        assert_eq!(quote("/a/b c"), "\"/a/b c\"");
        assert_eq!(quote(r#"/a/"x"#), "\"/a/\\\"x\"");
        assert_eq!(quote(r"/a\b"), "\"/a\\\\b\"");
    }

    #[test]
    fn base_args_shape() {
        let s = SftpSession::new(SftpParams {
            host: "h.example.com".into(),
            port: Some(2222),
            user: Some("deploy".into()),
            identity_file: Some("/home/me/.ssh/id_ed25519".into()),
            jump: Some("bastion.example.com".into()),
        })
        .unwrap();
        let args = s.base_args();
        assert_eq!(args[0], "-b");
        assert_eq!(args[1], "-");
        assert!(args.iter().any(|a| a == "BatchMode=yes"));
        assert!(args.iter().any(|a| a == "StrictHostKeyChecking=accept-new"));
        assert!(args.iter().any(|a| a.starts_with("ControlPath=")));
        assert!(args.iter().any(|a| a == "ControlPersist=60s"));
        // The shared master must detect a dead path (sleep / network change).
        assert!(args.iter().any(|a| a == "ServerAliveInterval=15"));
        assert!(args.iter().any(|a| a == "ServerAliveCountMax=2"));
        assert_eq!(args[args.len() - 2], "--");
        assert_eq!(
            args[args.iter().position(|a| a == "-P").unwrap() + 1],
            "2222"
        );
        assert_eq!(
            args[args.iter().position(|a| a == "-i").unwrap() + 1],
            "/home/me/.ssh/id_ed25519"
        );
        // With an identity, the hop authenticates with that key too.
        assert!(!args.iter().any(|a| a == "-J"));
        assert!(args.iter().any(|a| a
            .starts_with("ProxyCommand=ssh -i '/home/me/.ssh/id_ed25519'")
            && a.ends_with("-W %h:%p -- 'bastion.example.com'")));
        assert_eq!(args.last().unwrap(), "deploy@h.example.com");
    }

    #[test]
    fn base_args_omit_identity_and_jump_when_absent() {
        let s = SftpSession::new(SftpParams {
            host: "h".into(),
            port: None,
            user: None,
            identity_file: None,
            jump: None,
        })
        .unwrap();
        let args = s.base_args();
        assert!(!args.iter().any(|a| a == "-P"));
        assert!(!args.iter().any(|a| a == "-i"));
        assert!(!args.iter().any(|a| a == "-J"));
        assert_eq!(args.last().unwrap(), "h");
    }

    #[test]
    fn sftp_params_validate_rejects_malformed_fields_and_dash_paths_are_prefixed() {
        let bad_host = SftpSession::new(SftpParams {
            host: "-oProxyCommand=evil".into(),
            port: None,
            user: None,
            identity_file: None,
            jump: None,
        });
        assert!(matches!(bad_host, Err(Error::Invalid(_))));

        let bad_user = SftpSession::new(SftpParams {
            host: "h.example.com".into(),
            port: None,
            user: Some("-bad".into()),
            identity_file: None,
            jump: None,
        });
        assert!(matches!(bad_user, Err(Error::Invalid(_))));

        let bad_jump = SftpSession::new(SftpParams {
            host: "h.example.com".into(),
            port: None,
            user: None,
            identity_file: None,
            jump: Some("-oProxyCommand=evil".into()),
        });
        assert!(matches!(bad_jump, Err(Error::Invalid(_))));

        let bad_id = SftpSession::new(SftpParams {
            host: "h.example.com".into(),
            port: None,
            user: None,
            identity_file: Some("/tmp/id\n-oEvil=1".into()),
            jump: None,
        });
        assert!(matches!(bad_id, Err(Error::Invalid(_))));

        assert_eq!(quote_path_checked("-r").unwrap(), "\"./-r\"");
        assert_eq!(quote_path_checked("/abs/-r").unwrap(), "\"/abs/-r\"");
    }
}

#[cfg(all(test, unix))]
mod file_size_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    fn fixture(script: &str) -> SftpSession {
        let mut session = SftpSession::new(SftpParams {
            host: "fixture.invalid".into(),
            port: None,
            user: None,
            identity_file: None,
            jump: None,
        })
        .unwrap();
        let program = session.ctl_dir.join("fixture-sftp");
        std::fs::write(
            &program,
            format!("#!/usr/bin/env python3\nimport sys,pathlib,os\n{script}\n"),
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        session.program = program;
        session.probe_timeout = std::time::Duration::from_secs(3);
        session
    }
    #[tokio::test]
    async fn file_size_probes_exact_staging_path_and_bounds_ambiguity() {
        let session=fixture("pathlib.Path(__file__).with_name('batch').write_text(sys.stdin.read())\nprint('-rw-r--r-- 1 1000 1000 321 Sep 13 10:00 /remote/stage')");
        assert_eq!(session.file_size("/remote/stage").await.unwrap(), 321);
        assert_eq!(
            std::fs::read_to_string(session.ctl_dir.join("batch")).unwrap(),
            "@ls -ln \"/remote/stage\"\n"
        );
        let session=fixture("sys.stdin.read()\nprint('-rw-r--r-- 1 1 1 3 Sep 13 10:00 one\\n-rw-r--r-- 1 1 1 4 Sep 13 10:00 two')");
        assert!(session.file_size("/remote/stage").await.is_err());
        let session =
            fixture("sys.stdin.read()\nprint('drwxr-xr-x 1 1 1 3 Sep 13 10:00 /remote/stage')");
        assert!(session.file_size("/remote/stage").await.is_err());
    }
    #[test]
    fn file_size_literal_path_does_not_add_glob_patterns() {
        assert_eq!(
            file_probe_command("-stage").unwrap(),
            "@ls -ln \"./-stage\""
        );
        assert_eq!(
            file_probe_command("/a/{b,c} [x]*?").unwrap(),
            r#"@ls -ln "/a/\{b,c\} [x]*?""#
        );
        assert_eq!(
            file_probe_command(r#"/a/"x\y"#).unwrap(),
            r#"@ls -ln "/a/\"x\\y""#
        );
        assert!(file_probe_command("a\n!command").is_err());
        assert!(file_probe_command("").is_err());
    }
    #[test]
    fn sftp_size_probe_distinguishes_leading_spaces() {
        let listing = "-rw-r--r-- 1 1 1 7 Mar 12 2026  name";
        assert_eq!(parse_file_size(listing, " name"), Some(7));
        assert_eq!(parse_file_size(listing, "name"), None);
    }

    #[test]
    fn file_size_parser_preserves_spaces_and_rejects_directory_child() {
        let line = "-rw-r--r-- 1 1 1 42 Sep 13 10:00 /a  b/.stage";
        assert_eq!(parse_file_size(line, "/a  b/.stage"), Some(42));
        assert_eq!(parse_file_size(line, "/a b/.stage"), None);
        assert_eq!(
            parse_file_size("-rw-r--r-- 1 1 1 42 Sep 13 10:00 /stage/child", "/stage"),
            None
        );
        assert_eq!(
            parse_file_size("-rw-r--r-- 1 1 1 42 Sep 13 10:00 /.stage", "//.stage"),
            Some(42)
        );
    }
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn directory_listing_preserves_real_openssh_names() {
        let session =
            fixture("os.execv('/usr/bin/sftp',['sftp','-b','-','-D','/usr/libexec/sftp-server'])");
        let names = [
            "a  b",
            " leading",
            "trailing ",
            "report@",
            "report*",
            "backup -> old",
            "{x,y}",
        ];
        let directory = session.ctl_dir.join("files");
        std::fs::create_dir(&directory).unwrap();
        for name in names {
            std::fs::write(directory.join(name), name.as_bytes()).unwrap();
        }
        std::os::unix::fs::symlink("a  b", directory.join("link -> literal")).unwrap();
        let entries = session.list(directory.to_str().unwrap()).await.unwrap();
        for name in names {
            assert!(
                entries.iter().any(|e| e.name == name && e.kind == "file"),
                "missing exact {name:?}: {entries:?}"
            );
        }
        assert!(!entries
            .iter()
            .any(|e| e.name == "." || e.name.starts_with('/')));
        assert!(entries
            .iter()
            .any(|e| e.name == "link -> literal" && e.kind == "symlink"));
        // The selected double-space name must be the identity used by mutation.
        session
            .rename(
                directory.join("a  b").to_str().unwrap(),
                directory.join("renamed").to_str().unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(std::fs::read(directory.join("renamed")).unwrap(), b"a  b");
        session
            .remove(directory.join("report@").to_str().unwrap())
            .await
            .unwrap();
        assert!(!directory.join("report@").exists());
        assert!(directory.join("report*").exists());
    }

    /// Exercise the actual OpenSSH batch/glob parser over local stdio only:
    /// no ssh process, listener, host credentials or network connection.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn file_size_real_openssh_literal_paths_over_local_stdio() {
        let session =
            fixture("os.execv('/usr/bin/sftp',['sftp','-b','-','-D','/usr/libexec/sftp-server'])");
        for name in [
            "a  b",
            "{x,y}",
            "[x]*?",
            r"back\slash",
            "quote\"",
            "-option",
        ] {
            let path = session.ctl_dir.join(name);
            std::fs::write(&path, b"fixture-data").unwrap();
            assert_eq!(
                session.file_size(path.to_str().unwrap()).await.unwrap(),
                12,
                "{name}"
            );
        }
    }
    /// A long TMPDIR (macOS's default is 49 bytes) leaves room for OpenSSH's
    /// temporary `.<16 chars>` suffix: the master socket must still bind.
    #[test]
    fn control_socket_path_fits_sun_path_with_a_long_tmpdir() {
        let tmp =
            std::path::Path::new("/var/folders/6p/t4qb4qmd2jj3gvd85w0shhmc0000gn/T/xxxxxxxxxxx");
        assert_eq!(tmp.as_os_str().len(), 60);
        let ctl = ctl_dir_in(tmp).join("ctl.sock");
        assert!(ctl.as_os_str().len() + 17 <= 103, "{}", ctl.display());
        assert!(ctl.starts_with("/tmp"));
        // A short temp root keeps its own dir.
        assert!(ctl_dir_in(std::path::Path::new("/t")).starts_with("/t"));
    }

    /// A hung op (a master whose network died during sleep) fails within its
    /// bound and drops the control socket, so the next op reconnects instead
    /// of attaching to the same dead master.
    #[tokio::test]
    async fn timed_out_op_resets_the_control_master() {
        let session = fixture("import time\nsys.stdin.read()\ntime.sleep(30)");
        std::fs::write(&session.ctl_path, b"stale").unwrap();
        let started = std::time::Instant::now();
        let error = session
            .run_bounded("ls -la \"/x\"", std::time::Duration::from_millis(400))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("timed out after 0s"), "{error}");
        assert!(error.contains("retry"), "{error}");
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        assert!(!std::path::Path::new(&session.ctl_path).exists());
    }

    /// A transfer that keeps growing past the cap is cancelled at the cap
    /// instead of running to completion (the preview must not pull a whole
    /// multi-GB file); one that finishes under it reports "not truncated".
    #[tokio::test]
    async fn get_until_cap_stops_a_growing_file_and_passes_small_ones() {
        let dir = std::env::temp_dir().join(format!("otto-sftp-cap-{}", uniq_token()));
        std::fs::create_dir_all(&dir).unwrap();
        let big = dir.join("big");
        let writer = {
            let big = big.clone();
            async move {
                use tokio::io::AsyncWriteExt;
                let mut f = tokio::fs::File::create(&big).await.unwrap();
                // Never completes on its own: 4 KiB every 5 ms, forever.
                loop {
                    f.write_all(&[b'x'; 4096]).await.unwrap();
                    f.flush().await.unwrap();
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            }
        };
        let poll = std::time::Duration::from_millis(10);
        let truncated = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            get_until_cap(writer, &big, 64 * 1024, poll),
        )
        .await
        .expect("stopped at the cap, not run forever")
        .unwrap();
        assert!(truncated);
        let len = std::fs::metadata(&big).unwrap().len();
        assert!(len > 64 * 1024, "a full cap-sized prefix is on disk: {len}");
        // The writer was dropped: the file stops growing.
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(std::fs::metadata(&big).unwrap().len(), len);

        let small = dir.join("small");
        let done = {
            let small = small.clone();
            async move {
                tokio::fs::write(&small, b"hello").await.unwrap();
                Ok(String::new())
            }
        };
        assert!(!get_until_cap(done, &small, 64 * 1024, poll).await.unwrap());
        // Completed over the cap (grew between polls) still reports truncated.
        let over = {
            let small = small.clone();
            async move {
                tokio::fs::write(&small, vec![b'y'; 100]).await.unwrap();
                Ok(String::new())
            }
        };
        assert!(
            get_until_cap(over, &small, 10, std::time::Duration::from_secs(60))
                .await
                .unwrap()
        );
        // A failed transfer surfaces its error.
        let failed = async { Err::<String, _>(Error::Upstream("no such file".into())) };
        assert!(get_until_cap(failed, &small, 10, poll).await.is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// End to end over a fixture `sftp` whose `get` streams forever: the
    /// prefix download returns promptly, truncated, with the client killed.
    #[tokio::test]
    async fn download_prefix_cancels_an_oversized_get() {
        let session = fixture(
            "import time,shlex\nline=sys.stdin.read().strip()\nlocal=shlex.split(line)[2]\nf=open(local,'wb')\nwhile True:\n    f.write(b'z'*8192); f.flush(); time.sleep(0.002)",
        );
        let local = session.ctl_dir.join("preview");
        let started = std::time::Instant::now();
        let truncated = session
            .download_prefix("/var/log/huge.log", local.to_str().unwrap(), 32 * 1024)
            .await
            .unwrap();
        assert!(truncated);
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        assert!(std::fs::metadata(&local).unwrap().len() > 32 * 1024);
        // A get that completes under the cap is a plain, untruncated download.
        let session = fixture(
            "import shlex\nline=sys.stdin.read().strip()\nopen(shlex.split(line)[2],'wb').write(b'tiny')",
        );
        let local = session.ctl_dir.join("preview");
        assert!(!session
            .download_prefix("/etc/motd", local.to_str().unwrap(), 32 * 1024)
            .await
            .unwrap());
        assert_eq!(std::fs::read(&local).unwrap(), b"tiny");
    }

    /// A failed op reports the explanatory stderr line, not the known_hosts
    /// notice ssh prints first.
    #[tokio::test]
    async fn failed_op_reports_the_diagnosed_line() {
        let session = fixture(
            "sys.stdin.read()\nsys.stderr.write(\"Warning: Permanently added 'h' (ED25519) to the list of known hosts.\\nme@h: Permission denied (publickey).\\nConnection closed\\n\")\nsys.exit(255)",
        );
        let error = session.pwd().await.unwrap_err().to_string();
        assert!(
            error.contains("me@h: Permission denied (publickey)."),
            "{error}"
        );
        assert!(!error.contains("Permanently added"), "{error}");
        assert!(error.contains("ssh-add"), "{error}");
    }

    #[tokio::test]
    async fn file_size_rejects_stdout_and_stderr_over_budget() {
        for fd in [1, 2] {
            let session = fixture(&format!("sys.stdin.read()\nos.write({fd},b'x'*65536)"));
            let error = session.file_size("/stage").await.unwrap_err().to_string();
            assert!(error.contains("output limit"), "{error}");
        }
    }
    #[tokio::test]
    async fn list_capped_streams_and_stops_child_at_cap() {
        let mut session = fixture("");
        let pid_path = session.ctl_dir.join("list-pid");
        let quoted = format!("'{}'", pid_path.to_string_lossy().replace('\'', "'\\''"));
        std::fs::write(
            &session.program,
            format!(
                "#!/usr/bin/env python3\nimport os, sys, time\n\
                 open({quoted}, 'w').write(str(os.getpid()))\n\
                 sys.stdin.read()\n\
                 i = 0\n\
                 while True:\n    print(f'-rw-r--r-- 1 me staff {{i}} Jun 20 12:00 f{{i}}', flush=True)\n    i += 1\n    if i > 25:\n        time.sleep(0.05)\n"
            ),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&session.program, std::fs::Permissions::from_mode(0o700)).unwrap();
        let started = std::time::Instant::now();
        let (entries, truncated) = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            session.list_capped("/var/spool/huge", 20),
        )
        .await
        .expect("list_capped must stop without waiting for infinite stdout")
        .unwrap();
        assert!(truncated);
        assert_eq!(entries.len(), 20);
        assert_eq!(entries[0].name, "f0");
        assert_eq!(entries[19].name, "f19");
        assert!(started.elapsed() < std::time::Duration::from_secs(3));
        let pid = std::fs::read_to_string(&pid_path).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                let status = tokio::process::Command::new("kill")
                    .args(["-0", pid.trim()])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .await
                    .unwrap();
                if !status.success() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        // Clean session drop
        session.probe_timeout = std::time::Duration::from_secs(1);
    }

    #[tokio::test]
    async fn exists_reports_present_missing_and_propagates_errors() {
        let missing = fixture(
            "sys.stdin.read()\nsys.stderr.write('Can\\'t ls: \"/remote/missing\" not found\\n')\nsys.exit(1)",
        );
        assert!(!missing.exists("/remote/missing").await.unwrap());

        let present =
            fixture("sys.stdin.read()\nprint('-rw-r--r-- 1 1 1 10 Sep 13 10:00 /remote/file')");
        assert!(present.exists("/remote/file").await.unwrap());

        let denied = fixture(
            "sys.stdin.read()\nsys.stderr.write('me@h: Permission denied (publickey).\\n')\nsys.exit(255)",
        );
        assert!(denied.exists("/remote/file").await.is_err());
    }

    #[tokio::test]
    async fn file_size_timeout_and_cancellation_reap_owned_child() {
        for abort in [false, true] {
            // Observe the owned PID at spawn. Waiting for a child-written file
            // races the probe deadline on a loaded runner.
            let mut fixture = fixture("import time; sys.stdin.read(); time.sleep(60)");
            let (started, mut pids) = tokio::sync::mpsc::channel(1);
            fixture.probe_started = Some(started);
            fixture.probe_timeout = std::time::Duration::from_millis(400);
            let task = tokio::spawn(async move { fixture.file_size("/stage").await });
            let pid = tokio::time::timeout(std::time::Duration::from_secs(4), pids.recv())
                .await
                .expect("probe did not start")
                .expect("probe exited before spawn")
                .to_string();
            if abort {
                task.abort();
                assert!(task.await.unwrap_err().is_cancelled());
            } else {
                let err = task.await.unwrap().unwrap_err();
                assert!(err.to_string().contains("probe timed out"), "{err}");
            }
            tokio::time::timeout(std::time::Duration::from_secs(2), async {
                loop {
                    let status = tokio::process::Command::new("kill")
                        .args(["-0", pid.trim()])
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status()
                        .await
                        .unwrap();
                    if !status.success() {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
        }
    }

    #[tokio::test]
    async fn bench_t3_2_sftp_single_spawn_and_gssapi() {
        let dir = std::env::temp_dir().join(format!(
            "otto-sftp-t32-bench-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let prog = dir.join("mock-sftp");
        let spawn_log = dir.join("spawns.log");
        // Simulates 40 ms SSH connect/channel overhead per sftp process spawn.
        let script = format!(
            r#"#!/bin/sh
echo "SPAWN $*" >> "{}"
sleep 0.04
while IFS= read -r line; do
  case "$line" in
    pwd)
      echo "sftp> pwd"
      echo "Remote working directory: /home/deploy"
      ;;
    "ls -la")
      echo "sftp> ls -la"
      echo "drwxr-xr-x    2 deploy   deploy       4096 Dec 15 10:00 app"
      echo "-rw-r--r--    1 deploy   deploy       1024 Dec 15 10:00 config.toml"
      ;;
  esac
done
"#,
            spawn_log.display()
        );
        std::fs::write(&prog, script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&prog, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        let session = SftpSession::with_program(
            SftpParams {
                host: "bastion.example.com".into(),
                port: Some(22),
                user: Some("deploy".into()),
                identity_file: None,
                jump: None,
            },
            prog,
        )
        .unwrap();
        let args = session.base_args();
        assert!(
            args.iter().any(|a| a == "GSSAPIAuthentication=no"),
            "T3-2 SFTP must pass GSSAPIAuthentication=no: {args:?}"
        );

        // BEFORE: 2 serial spawns (`pwd()` then `list_capped()`).
        let t0 = std::time::Instant::now();
        let old_pwd = session.pwd().await.unwrap();
        let (old_entries, old_trunc) = session.list_capped(&old_pwd, 100).await.unwrap();
        let before_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let before_spawns = std::fs::read_to_string(&spawn_log).unwrap().lines().count();
        assert_eq!(old_pwd, "/home/deploy");
        assert_eq!(old_entries.len(), 2);
        assert!(!old_trunc);
        assert_eq!(before_spawns, 2);

        // AFTER: 1 batched spawn (`pwd_and_list_capped()`).
        std::fs::write(&spawn_log, "").unwrap();
        let t0 = std::time::Instant::now();
        let (new_pwd, new_entries, new_trunc) = session.pwd_and_list_capped(100).await.unwrap();
        let after_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let after_spawns = std::fs::read_to_string(&spawn_log).unwrap().lines().count();
        assert_eq!(new_pwd, "/home/deploy");
        assert_eq!(new_entries.len(), 2);
        assert!(!new_trunc);
        assert_eq!(after_spawns, 1);

        eprintln!(
            "T3-2 SFTP initial browse (40 ms RTT mock): BEFORE {:.2} ms ({} spawns) -> AFTER {:.2} ms ({} spawn) | {:.2}x",
            before_ms,
            before_spawns,
            after_ms,
            after_spawns,
            before_ms / after_ms.max(0.001)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
