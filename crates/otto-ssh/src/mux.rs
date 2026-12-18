//! Private daemon-owned bastion `ControlMaster` multiplexing pool.
//!
//! Opening a 2nd+ database or tunnel behind the same SSH bastion used to pay a
//! full TCP + SSH KEX + auth + ProxyJump handshake (~300 ms – 2 s) every time.
//! This pool maintains one private `ssh -N -M -S <sock> -o ControlPersist=no`
//! master per bastion key `(host, port, user, identity_file, proxy_jump,
//! extra_options)` under a `0700` temp directory with a short hashed socket
//! filename (well under macOS's 104-byte Unix domain socket `sun_path` limit).
//!
//! Local (`-L`) and dynamic SOCKS5 (`-D`) forwards attach via
//! `ssh -S <sock> -O forward -L/-D ...` (~10–30 ms) and detach on `Drop` via
//! `ssh -S <sock> -O cancel -L/-D ...`. Unused masters are cleanly shut down
//! via `-O exit` once idle. Only multiplexing/control-forwarding rejections
//! fall back to a standalone `ssh -N -L`/`-D`; bastion connect/auth/timeout
//! failures surface immediately without a second handshake.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::{Duration, Instant};

use otto_core::keyed_lock::KeyedLocks;
use otto_core::{Error, Result};
use tokio::process::{Child, Command};

use crate::{forward_host, free_local_port, jump_args, ssh_target, SshTunnelConfig, StderrTap};

/// How long an unused bastion ControlMaster (zero active forwards) stays warm
/// before the idle reaper shuts it down cleanly with `ssh -O exit`.
/// Aligned with `TUNNEL_IDLE_TTL` (1,800 s) so idle bastions aren't reaped early.
const MUX_IDLE_TTL: Duration = Duration::from_secs(1800);
/// Startup timeout for a new bastion ControlMaster.
const MASTER_START_TIMEOUT: Duration = Duration::from_secs(12);
/// Timeout for a control command (`-O forward`, `-O cancel`, `-O exit`).
const CTL_CMD_TIMEOUT: Duration = Duration::from_secs(5);
/// Timeout for `-O cancel` / `-O exit` during drop/teardown.
const TEARDOWN_CMD_TIMEOUT: Duration = Duration::from_secs(2);

/// Categorized error from opening a forward through the bastion ControlMaster pool.
pub(crate) enum MuxOpenError {
    /// Multiplexing or control forwarding itself was unsupported/rejected —
    /// caller should fall back transparently to standalone `ssh -N -L`/`-D`.
    Fallback(Error),
    /// Fatal bastion connection/auth/DNS/host-key/timeout error during master
    /// startup — a standalone `ssh` to the same bastion would fail identically
    /// after burning a second timeout.
    Fatal(Error),
}

/// True only when an error from master startup indicates ControlMaster /
/// ControlPath / multiplexing itself is rejected or unsupported (not a bastion
/// network, DNS, host-key, auth, or timeout failure).
fn is_mux_unsupported_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    if lower.contains("did not become ready")
        || lower.contains("permission denied")
        || lower.contains("could not resolve")
        || lower.contains("connection refused")
        || lower.contains("host key")
        || lower.contains("no route to host")
        || lower.contains("network is unreachable")
        || lower.contains("timed out")
        || lower.contains("connection reset")
        || lower.contains("connection closed")
    {
        return false;
    }
    lower.contains("controlmaster")
        || lower.contains("controlpath")
        || lower.contains("controlpersist")
        || lower.contains("control socket")
        || lower.contains("multiplex")
        || lower.contains("unix domain socket")
        || lower.contains("too long for unix")
        || lower.contains("bad configuration option")
}

/// Unique identity of a bastion SSH connection for ControlMaster sharing.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct BastionKey {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub identity_file: Option<String>,
    pub proxy_jump: Option<String>,
    pub extra_options: Vec<String>,
}

impl BastionKey {
    pub(crate) fn from_config(cfg: &SshTunnelConfig) -> Self {
        Self {
            host: cfg.host.clone(),
            port: cfg.port,
            user: cfg.user.clone(),
            identity_file: cfg
                .identity_file
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            proxy_jump: cfg
                .proxy_jump
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            extra_options: Vec::new(),
        }
    }

    /// Deterministic 64-bit FNV-1a hex digest of the key fields for short
    /// socket filenames (keeps `sun_path` well under macOS's 104-byte limit).
    pub(crate) fn short_hash(&self) -> String {
        let mut h: u64 = 0xcbf29ce484222325;
        let mut mix = |bytes: &[u8]| {
            for &b in bytes {
                h ^= b as u64;
                h = h.wrapping_mul(0x100000001b3);
            }
            h ^= 0xff;
            h = h.wrapping_mul(0x100000001b3);
        };
        mix(self.host.as_bytes());
        mix(&self.port.to_le_bytes());
        mix(self.user.as_bytes());
        mix(self.identity_file.as_deref().unwrap_or("").as_bytes());
        mix(self.proxy_jump.as_deref().unwrap_or("").as_bytes());
        for opt in &self.extra_options {
            mix(opt.as_bytes());
        }
        format!("{h:016x}")
    }
}

/// Remove the `omux-<pid>` dirs of daemons that are gone (each restart left one
/// full of dead sockets), first asking any master a crash orphaned to exit.
pub(crate) fn sweep_dead_mux_dirs(parent: &Path) {
    let quiet = || std::process::Stdio::null();
    for entry in std::fs::read_dir(parent).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|n| n.strip_prefix("omux-")) else {
            continue;
        };
        let Ok(pid_num) = pid.parse::<u32>() else {
            continue;
        };
        let alive = pid_num == std::process::id()
            || std::process::Command::new("kill")
                .args(["-0", pid])
                .stdin(quiet())
                .stdout(quiet())
                .stderr(quiet())
                .status()
                .is_ok_and(|s| s.success());
        if alive {
            continue;
        }
        for sock in std::fs::read_dir(entry.path())
            .into_iter()
            .flatten()
            .flatten()
        {
            if let Ok(mut child) = std::process::Command::new("ssh")
                .arg("-o")
                .arg(format!("ControlPath={}", sock.path().display()))
                .args(["-O", "exit", "omux-sweep"])
                .stdin(quiet())
                .stdout(quiet())
                .stderr(quiet())
                .spawn()
            {
                let deadline = Instant::now() + TEARDOWN_CMD_TIMEOUT;
                loop {
                    if child.try_wait().ok().flatten().is_some() {
                        break;
                    }
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
        let _ = std::fs::remove_dir_all(entry.path());
    }
}

/// Ensure a `0700` temp directory for Otto's private ControlMaster sockets,
/// choosing a short path so `<dir>/<hash16>-<seq>.s` never exceeds macOS's
/// 104-byte `sun_path` limit.
pub(crate) fn ensure_mux_dir(base_override: Option<&Path>) -> Result<PathBuf> {
    let dir = match base_override {
        Some(p) => p.to_path_buf(),
        None => {
            let pid = std::process::id();
            let candidate = std::env::temp_dir().join(format!("omux-{pid}"));
            let dir = if candidate.as_os_str().len() <= 72 {
                candidate
            } else {
                PathBuf::from(format!("/tmp/omux-{pid}"))
            };
            static SWEPT: std::sync::Once = std::sync::Once::new();
            if !cfg!(test) {
                SWEPT.call_once(|| sweep_dead_mux_dirs(dir.parent().unwrap_or(Path::new("/tmp"))));
            }
            dir
        }
    };
    let verify_real_dir = |p: &Path| -> Result<()> {
        let meta = std::fs::symlink_metadata(p)
            .map_err(|e| Error::Internal(format!("stat ssh mux dir: {e}")))?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(Error::Internal(format!(
                "refusing non-directory ssh mux path {}",
                p.display()
            )));
        }
        Ok(())
    };
    if std::fs::symlink_metadata(&dir).is_ok() {
        verify_real_dir(&dir)?;
    } else {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = std::fs::DirBuilder::new();
            builder.recursive(true).mode(0o700);
            builder
                .create(&dir)
                .map_err(|e| Error::Internal(format!("create ssh mux dir: {e}")))?;
        }
        #[cfg(not(unix))]
        {
            std::fs::create_dir_all(&dir)
                .map_err(|e| Error::Internal(format!("create ssh mux dir: {e}")))?;
        }
        verify_real_dir(&dir)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| Error::Internal(format!("secure ssh mux dir: {e}")))?;
    }
    Ok(dir)
}

fn next_socket_path(dir: &Path, key: &BastionKey) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    dir.join(format!("{}-{seq}.s", key.short_hash()))
}

/// Cache window for `MuxMaster::is_alive()` to avoid hammering `try_wait` +
/// `stat(ctl_path)` on rapid consecutive mux commands.
const ALIVE_CACHE_MS: u64 = 250;

/// A live bastion ControlMaster process and its private control socket.
pub(crate) struct MuxMaster {
    program: PathBuf,
    target: String,
    ctl_path: PathBuf,
    child: StdMutex<Child>,
    last_stderr: Arc<StdMutex<String>>,
    active_forwards: AtomicUsize,
    last_used: StdMutex<Instant>,
    started_at: Instant,
    alive: AtomicBool,
    last_alive_check_ms: AtomicU64,
}

impl MuxMaster {
    /// True while the master `ssh` process has not exited and its control
    /// socket still exists on disk (cached briefly with `AtomicBool` + timestamp).
    pub(crate) fn is_alive(&self) -> bool {
        if !self.alive.load(Ordering::Acquire) {
            return false;
        }
        let now_ms = self.started_at.elapsed().as_millis() as u64;
        let last_ms = self.last_alive_check_ms.load(Ordering::Relaxed);
        if last_ms > 0 && now_ms.saturating_sub(last_ms) < ALIVE_CACHE_MS {
            return true;
        }
        self.check_alive_now()
    }

    fn check_alive_now(&self) -> bool {
        let running = match self.child.lock() {
            Ok(mut child) => matches!(child.try_wait(), Ok(None)),
            Err(_) => false,
        };
        let ok = running && self.ctl_path.exists();
        if ok {
            let now_ms = (self.started_at.elapsed().as_millis() as u64).max(1);
            self.last_alive_check_ms.store(now_ms, Ordering::Relaxed);
        } else {
            self.alive.store(false, Ordering::Release);
        }
        ok
    }

    pub(crate) fn last_stderr(&self) -> Arc<StdMutex<String>> {
        Arc::clone(&self.last_stderr)
    }

    pub(crate) fn active_forwards(&self) -> usize {
        self.active_forwards.load(Ordering::SeqCst)
    }

    pub(crate) fn idle_elapsed(&self) -> Duration {
        self.last_used
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .elapsed()
    }

    fn touch(&self) {
        *self.last_used.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
    }

    fn acquire_lease(self: &Arc<Self>) -> MuxLease {
        self.active_forwards.fetch_add(1, Ordering::SeqCst);
        self.touch();
        MuxLease {
            master: Arc::clone(self),
        }
    }

    /// Gracefully shut down the master via `ssh -S <sock> -O exit`, falling
    /// back to killing the child and removing any leftover socket file.
    pub(crate) async fn shutdown(&self) {
        self.alive.store(false, Ordering::Release);
        if tokio::fs::try_exists(&self.ctl_path).await.unwrap_or(false) {
            let ctl = self.ctl_path.to_string_lossy().into_owned();
            let exit = Command::new(&self.program)
                .args(["-S", &ctl, "-O", "exit", "--", &self.target])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .status();
            let _ = tokio::time::timeout(TEARDOWN_CMD_TIMEOUT, exit).await;
        }
        let _ = self
            .child
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .start_kill();
        let _ = tokio::fs::remove_file(&self.ctl_path).await;
    }
}

impl Drop for MuxMaster {
    fn drop(&mut self) {
        let _ = self
            .child
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .start_kill();
        let ctl_path = self.ctl_path.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let _ = tokio::fs::remove_file(ctl_path).await;
            });
        } else {
            let _ = std::fs::remove_file(ctl_path);
        }
    }
}

/// RAII refcount lease on a [`MuxMaster`]. While any lease is held, the idle
/// reaper will not evict or shut down the master.
pub(crate) struct MuxLease {
    master: Arc<MuxMaster>,
}

impl MuxLease {
    pub(crate) fn master(&self) -> &Arc<MuxMaster> {
        &self.master
    }
}

impl Drop for MuxLease {
    fn drop(&mut self) {
        self.master.touch();
        self.master.active_forwards.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A live `-L` or `-D` forward attached to a shared [`MuxMaster`].
pub(crate) struct MuxForward {
    lease: MuxLease,
    forward_flag: &'static str,
    forward_spec: String,
    target: String,
}

impl MuxForward {
    pub(crate) fn is_alive(&self) -> bool {
        self.lease.master().is_alive()
    }

    pub(crate) fn last_stderr(&self) -> Arc<StdMutex<String>> {
        self.lease.master().last_stderr()
    }
}

struct CancelJob {
    program: PathBuf,
    ctl_path: PathBuf,
    forward_flag: &'static str,
    forward_spec: String,
    target: String,
    _lease: MuxLease,
}

fn cancel_forward_sync(job: CancelJob) {
    if job.ctl_path.exists() {
        let ctl = job.ctl_path.to_string_lossy().into_owned();
        if let Ok(mut child) = std::process::Command::new(&job.program)
            .args([
                "-S",
                &ctl,
                "-O",
                "cancel",
                job.forward_flag,
                &job.forward_spec,
                "--",
                &job.target,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            let deadline = Instant::now() + TEARDOWN_CMD_TIMEOUT;
            loop {
                if child.try_wait().ok().flatten().is_some() {
                    break;
                }
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
    // `_lease` drops here, decrementing `active_forwards` and updating `last_used`.
}

fn cancel_reaper() -> &'static std::sync::mpsc::SyncSender<CancelJob> {
    static TX: OnceLock<std::sync::mpsc::SyncSender<CancelJob>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::sync_channel::<CancelJob>(256);
        let _ = std::thread::Builder::new()
            .name("otto-ssh-mux-cancel".into())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    cancel_forward_sync(job);
                }
            });
        tx
    })
}

impl Drop for MuxForward {
    fn drop(&mut self) {
        let master = self.lease.master();
        // Transfer the active refcount to the teardown task so the master stays
        // referenced until `-O cancel` finishes (avoiding racing `-O exit`).
        let held_lease = master.acquire_lease();
        let job = CancelJob {
            program: master.program.clone(),
            ctl_path: master.ctl_path.clone(),
            forward_flag: self.forward_flag,
            forward_spec: self.forward_spec.clone(),
            target: self.target.clone(),
            _lease: held_lease,
        };
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                if tokio::fs::try_exists(&job.ctl_path).await.unwrap_or(false) {
                    let ctl = job.ctl_path.to_string_lossy().into_owned();
                    let cancel = Command::new(&job.program)
                        .args([
                            "-S",
                            &ctl,
                            "-O",
                            "cancel",
                            job.forward_flag,
                            &job.forward_spec,
                            "--",
                            &job.target,
                        ])
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .kill_on_drop(true)
                        .status();
                    let _ = tokio::time::timeout(TEARDOWN_CMD_TIMEOUT, cancel).await;
                }
                drop(job._lease);
            });
            return;
        }
        let _ = cancel_reaper().try_send(job);
    }
}

/// Build `ssh` arguments for a private bastion ControlMaster.
///
/// Uses `-v` (OpenSSH `DEBUG1`) rather than `LogLevel=ERROR` so `StderrTap`
/// receives the readiness lines (`setting up multiplex master socket`,
/// `Entering interactive session.`, `Local forwarding listening on ...`)
/// immediately instead of polling `try_exists` every 15 ms; `StderrTap` drops
/// `debug*` lines from user-facing error buffers.
///
/// When `initial_forward` is `Some((flag, spec))`, the initial `-L`/`-D`
/// forward is opened directly on the master process, eliminating the second
/// `ssh -S <ctl> -O forward` spawn on cold bastions.
pub(crate) fn master_args(
    cfg: &SshTunnelConfig,
    ctl_path: &Path,
    initial_forward: Option<(&str, &str)>,
) -> Vec<String> {
    let mut args = vec![
        "-v".into(),
        "-N".into(),
        "-M".into(),
        "-S".into(),
        ctl_path.to_string_lossy().into_owned(),
        "-o".into(),
        "ControlPersist=no".into(),
        "-o".into(),
        "BatchMode=yes".into(),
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
        "-o".into(),
        "ServerAliveCountMax=2".into(),
        "-p".into(),
        cfg.port.to_string(),
    ];
    args.extend(crate::KEYCHAIN_OPTS.iter().map(|s| s.to_string()));
    let identity = cfg.identity_file.as_deref().filter(|s| !s.is_empty());
    if let Some(identity) = identity {
        args.push("-i".into());
        args.push(identity.to_string());
        args.push("-o".into());
        args.push("IdentitiesOnly=yes".into());
    }
    if let Some(jump) = cfg.jump() {
        args.extend(jump_args(jump, identity));
    }
    if let Some((flag, spec)) = initial_forward {
        args.push(flag.into());
        args.push(spec.into());
    }
    args.push("--".into());
    args.push(ssh_target(cfg));
    args
}

/// Build `ssh` arguments to add a `-L` or `-D` forward on a running ControlMaster.
pub(crate) fn ctl_forward_args(
    ctl_path: &Path,
    forward_flag: &str,
    forward_spec: &str,
    target: &str,
) -> Vec<String> {
    vec![
        "-S".into(),
        ctl_path.to_string_lossy().into_owned(),
        "-O".into(),
        "forward".into(),
        "-o".into(),
        "BatchMode=yes".into(),
        "-o".into(),
        "ExitOnForwardFailure=yes".into(),
        forward_flag.into(),
        forward_spec.into(),
        "--".into(),
        target.into(),
    ]
}

/// Bastion-scoped ControlMaster pool with single-flight master startup per
/// [`BastionKey`] and idle master reaping.
pub(crate) struct MuxPool {
    program: PathBuf,
    dir_override: Option<PathBuf>,
    idle_ttl: Duration,
    start_timeout: Duration,
    masters: StdMutex<HashMap<BastionKey, Arc<MuxMaster>>>,
    gates: KeyedLocks<BastionKey>,
}

impl MuxPool {
    pub(crate) fn global() -> &'static Arc<Self> {
        static POOL: OnceLock<Arc<MuxPool>> = OnceLock::new();
        let pool = POOL.get_or_init(|| {
            Arc::new(MuxPool {
                program: PathBuf::from("ssh"),
                dir_override: None,
                idle_ttl: MUX_IDLE_TTL,
                start_timeout: MASTER_START_TIMEOUT,
                masters: StdMutex::new(HashMap::new()),
                gates: KeyedLocks::new(),
            })
        });
        ensure_mux_reaper(pool);
        pool
    }

    #[cfg(test)]
    pub(crate) fn for_tests(
        program: PathBuf,
        dir: PathBuf,
        idle_ttl: Duration,
        start_timeout: Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
            program,
            dir_override: Some(dir),
            idle_ttl,
            start_timeout,
            masters: StdMutex::new(HashMap::new()),
            gates: KeyedLocks::new(),
        })
    }

    /// Reap dead masters and unused masters idle longer than `self.idle_ttl`,
    /// shutting each one down cleanly with `ssh -O exit`.
    pub(crate) async fn reap_idle(&self) -> usize {
        let evicted: Vec<Arc<MuxMaster>> = {
            let mut masters = self.masters.lock().unwrap_or_else(|e| e.into_inner());
            let mut stale_keys = Vec::new();
            for (k, m) in masters.iter() {
                let dead = !m.check_alive_now();
                let idle = m.active_forwards() == 0 && m.idle_elapsed() >= self.idle_ttl;
                if dead || idle {
                    stale_keys.push(k.clone());
                }
            }
            stale_keys
                .into_iter()
                .filter_map(|k| masters.remove(&k))
                .collect()
        };
        let count = evicted.len();
        for master in evicted {
            master.shutdown().await;
        }
        count
    }

    /// Return the live ControlMaster socket path for `cfg` if one is already
    /// warm in this pool (zero spawns, `<1 µs`). Touches `last_used` so the
    /// idle reaper keeps it warm for the attaching terminal/SFTP client.
    pub(crate) fn existing_control_path(&self, cfg: &SshTunnelConfig) -> Option<PathBuf> {
        let key = BastionKey::from_config(cfg);
        let masters = self.masters.lock().unwrap_or_else(|e| e.into_inner());
        let master = masters.get(&key)?;
        if master.is_alive() {
            master.touch();
            Some(master.ctl_path.clone())
        } else {
            None
        }
    }

    /// Acquire a refcounted lease on a live ControlMaster for `cfg`, starting
    /// one with single-flight coordination per [`BastionKey`] if needed.
    pub(crate) async fn lease_master(
        &self,
        cfg: &SshTunnelConfig,
    ) -> std::result::Result<MuxLease, MuxOpenError> {
        let key = BastionKey::from_config(cfg);

        // Fast path: reuse live master without holding lock across `.await`.
        if let Some(lease) = self.try_lease_existing(&key) {
            return Ok(lease);
        }

        // Single-flight startup per bastion key so concurrent opens share one master.
        let _guard = self.gates.lock(&key).await;

        if let Some(lease) = self.try_lease_existing(&key) {
            return Ok(lease);
        }

        // Evict any dead entry for this key before starting a fresh master.
        let old = self
            .masters
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
        if let Some(old) = old {
            old.shutdown().await;
        }

        let master = Arc::new(self.start_master(cfg, &key, None).await?);
        let lease = master.acquire_lease();
        self.masters
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, master);
        Ok(lease)
    }

    fn try_lease_existing(&self, key: &BastionKey) -> Option<MuxLease> {
        let masters = self.masters.lock().unwrap_or_else(|e| e.into_inner());
        let master = masters.get(key)?;
        if master.is_alive() {
            Some(master.acquire_lease())
        } else {
            None
        }
    }

    fn evict_if_same(&self, key: &BastionKey, master: &Arc<MuxMaster>) {
        let mut masters = self.masters.lock().unwrap_or_else(|e| e.into_inner());
        if masters.get(key).is_some_and(|m| Arc::ptr_eq(m, master)) {
            masters.remove(key);
        }
    }

    async fn start_master(
        &self,
        cfg: &SshTunnelConfig,
        key: &BastionKey,
        initial_forward: Option<(&str, &str)>,
    ) -> std::result::Result<MuxMaster, MuxOpenError> {
        let dir_override = self.dir_override.clone();
        let dir = tokio::task::spawn_blocking(move || ensure_mux_dir(dir_override.as_deref()))
            .await
            .map_err(|e| MuxOpenError::Fallback(Error::Internal(format!("ssh mux dir task: {e}"))))?
            .map_err(MuxOpenError::Fallback)?;
        let ctl_path = next_socket_path(&dir, key);
        let target = ssh_target(cfg);
        let args = master_args(cfg, &ctl_path, initial_forward);

        let mut cmd = Command::new(&self.program);
        cmd.args(&args)
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        let mut child = cmd.spawn().map_err(|e| {
            MuxOpenError::Fatal(Error::Upstream(format!(
                "failed to start ssh control master: {e}"
            )))
        })?;
        let mut tap = StderrTap::spawn_master(child.stderr.take());
        let deadline = tokio::time::Instant::now() + self.start_timeout;
        let mut saw_ready = false;
        let mut stderr_closed = false;

        let classify_exit = |err: Error| {
            if is_mux_unsupported_error(&err.to_string()) {
                MuxOpenError::Fallback(err)
            } else {
                MuxOpenError::Fatal(err)
            }
        };

        loop {
            if tokio::fs::try_exists(&ctl_path).await.unwrap_or(false) {
                if let Ok(Some(status)) = child.try_wait() {
                    let _ = tokio::fs::remove_file(&ctl_path).await;
                    let err = tap.exit_error(&format!("exited early ({status})")).await;
                    return Err(classify_exit(err));
                }
                let now_inst = Instant::now();
                return Ok(MuxMaster {
                    program: self.program.clone(),
                    target,
                    ctl_path,
                    child: StdMutex::new(child),
                    last_stderr: tap.last,
                    active_forwards: AtomicUsize::new(0),
                    last_used: StdMutex::new(now_inst),
                    started_at: now_inst,
                    alive: AtomicBool::new(true),
                    last_alive_check_ms: AtomicU64::new(1),
                });
            }

            let now = tokio::time::Instant::now();
            if now >= deadline {
                let _ = child.start_kill();
                let _ = tokio::fs::remove_file(&ctl_path).await;
                let err = tap
                    .exit_error(&format!(
                        "control master did not become ready within {}s",
                        self.start_timeout.as_secs()
                    ))
                    .await;
                return Err(MuxOpenError::Fatal(err));
            }

            let poll = tokio::time::sleep(Duration::from_millis(15).min(deadline - now));
            tokio::select! {
                status = child.wait() => {
                    let reason = match status {
                        Ok(s) => format!("exited early ({s})"),
                        Err(e) => format!("exited early ({e})"),
                    };
                    let _ = tokio::fs::remove_file(&ctl_path).await;
                    let err = tap.exit_error(&reason).await;
                    return Err(classify_exit(err));
                }
                ready = tap.wait_ready(), if !saw_ready && !stderr_closed => {
                    if ready {
                        saw_ready = true;
                    } else {
                        stderr_closed = true;
                    }
                }
                _ = poll => {}
            }
        }
    }

    /// Open a local `-L` forward through a pooled bastion ControlMaster.
    pub(crate) async fn open_local(
        &self,
        cfg: &SshTunnelConfig,
        remote_host: &str,
        remote_port: u16,
    ) -> std::result::Result<(MuxForward, u16), MuxOpenError> {
        let remote = forward_host(remote_host);
        self.open_forward(cfg, "-L", |local_port| {
            format!("127.0.0.1:{local_port}:{remote}:{remote_port}")
        })
        .await
    }

    /// Open a dynamic SOCKS5 `-D` forward through a pooled bastion ControlMaster.
    pub(crate) async fn open_socks(
        &self,
        cfg: &SshTunnelConfig,
    ) -> std::result::Result<(MuxForward, u16), MuxOpenError> {
        self.open_forward(cfg, "-D", |local_port| format!("127.0.0.1:{local_port}"))
            .await
    }

    async fn open_forward(
        &self,
        cfg: &SshTunnelConfig,
        forward_flag: &'static str,
        build_spec: impl Fn(u16) -> String,
    ) -> std::result::Result<(MuxForward, u16), MuxOpenError> {
        let key = BastionKey::from_config(cfg);
        let target = ssh_target(cfg);

        // Fast path: warm master already exists → attach `-L`/`-D` via `-O forward`.
        let lease = if let Some(lease) = self.try_lease_existing(&key) {
            lease
        } else {
            // Single-flight cold startup: pass the initial `-L`/`-D` forward
            // directly on `start_master` so cold bastions pay 1 `ssh` spawn
            // instead of 2 (`-M` + `-O forward`).
            let _guard = self.gates.lock(&key).await;
            if let Some(lease) = self.try_lease_existing(&key) {
                lease
            } else {
                let old = self
                    .masters
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&key);
                if let Some(old) = old {
                    old.shutdown().await;
                }
                let local_port = free_local_port().await.map_err(MuxOpenError::Fatal)?;
                let forward_spec = build_spec(local_port);
                let master = Arc::new(
                    self.start_master(cfg, &key, Some((forward_flag, forward_spec.as_str())))
                        .await?,
                );
                let lease = master.acquire_lease();
                self.masters
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(key, master);
                return Ok((
                    MuxForward {
                        lease,
                        forward_flag,
                        forward_spec,
                        target,
                    },
                    local_port,
                ));
            }
        };

        const ATTEMPTS: usize = 3;
        let mut last_err = None;
        for _ in 0..ATTEMPTS {
            let local_port = free_local_port().await.map_err(MuxOpenError::Fatal)?;
            let forward_spec = build_spec(local_port);
            let args = ctl_forward_args(
                &lease.master().ctl_path,
                forward_flag,
                &forward_spec,
                &target,
            );
            let output = tokio::time::timeout(
                CTL_CMD_TIMEOUT,
                Command::new(&self.program)
                    .args(&args)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::piped())
                    .kill_on_drop(true)
                    .output(),
            )
            .await;

            match output {
                Ok(Ok(out)) if out.status.success() => {
                    return Ok((
                        MuxForward {
                            lease,
                            forward_flag,
                            forward_spec,
                            target,
                        },
                        local_port,
                    ));
                }
                Ok(Ok(out)) => {
                    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    let lower = stderr.to_ascii_lowercase();
                    let bind_race = lower.contains("bind")
                        || lower.contains("address already in use")
                        || lower.contains("port forwarding failed");
                    last_err = Some(Error::Upstream(if stderr.is_empty() {
                        format!("ssh mux forward failed ({})", out.status)
                    } else {
                        format!("ssh mux forward failed: {stderr}")
                    }));
                    if !bind_race {
                        break;
                    }
                }
                Ok(Err(e)) => {
                    last_err = Some(Error::Upstream(format!("ssh mux forward spawn: {e}")));
                    break;
                }
                Err(_) => {
                    last_err = Some(Error::Upstream("ssh mux forward timed out".into()));
                    break;
                }
            }
        }

        // If the master died underneath us, drop it from the pool so future
        // opens don't retry against a dead socket.
        if !lease.master().check_alive_now() {
            let key = BastionKey::from_config(cfg);
            self.evict_if_same(&key, lease.master());
        }
        Err(MuxOpenError::Fallback(last_err.unwrap_or_else(|| {
            Error::Upstream("ssh mux forward failed".into())
        })))
    }
}

fn ensure_mux_reaper(pool: &Arc<MuxPool>) {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let pool = Arc::clone(pool);
            handle.spawn(async move {
                let tick = (MUX_IDLE_TTL / 4).max(Duration::from_secs(10));
                loop {
                    tokio::time::sleep(tick).await;
                    let _ = pool.reap_idle().await;
                }
            });
        }
    });
}

#[cfg(test)]
mod security_tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn ensure_mux_dir_refuses_symlink_path() {
        let dir = std::env::temp_dir().join(format!("otto-mux-symtest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("real");
        std::fs::create_dir_all(&target).unwrap();
        let link = dir.join("sym-mux");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let err = ensure_mux_dir(Some(&link)).unwrap_err();
        assert!(
            err.to_string().contains("non-directory"),
            "expected symlink refusal, got {err}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
