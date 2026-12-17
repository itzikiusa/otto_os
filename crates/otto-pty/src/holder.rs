//! PTY holders — a PTY that outlives the daemon.
//!
//! A *holder* is a small detached process (`ottod pty-holder`, a re-exec of
//! the daemon binary) that owns ONE session's PTY master and child process,
//! keeps its own screen emulator (so it can repaint a fresh attach), and serves
//! a single client over a unix socket. The daemon spawns sessions through a
//! holder ([`crate::PtyHandle::spawn_held`]) instead of owning the PTY itself,
//! so restarting the daemon — a deploy (`launchctl kickstart`), a crash, an
//! app relaunch — no longer closes the PTY master (which used to SIGHUP every
//! shell and agent CLI). On startup the new daemon lists the holder sockets
//! ([`HolderConfig::sockets`]) and re-adopts each one
//! ([`crate::PtyHandle::adopt`]): it gets the same live process, its screen
//! and its scrollback, and streams on from there.
//!
//! ## Process model
//!
//! - The daemon launches `<launcher.program> <launcher.args…>` with
//!   [`HOLDER_ENV`]`=1`, in a NEW SESSION (`setsid`), so neither launchd's
//!   process-group kill of the daemon job nor a terminal hangup reaches it.
//!   The launch request ([`HolderSpawn`]: socket path, command, grid, opaque
//!   meta) travels on stdin — never argv, which `ps` shows to every user.
//! - The holder binds its socket (0600, in a 0700 directory), spawns the child
//!   in a fresh PTY, prints one [`READY_PREFIX`] line on stdout and detaches
//!   its stdio. The daemon reaps it if it exits while the daemon lives; after
//!   a daemon restart launchd (pid 1) does.
//! - One client at a time: a new connection replaces the previous one (a
//!   restarted daemon adopting it while the old one is still shutting down);
//!   the replaced client is told so ([`frame::SUPERSEDED`]) and lets go
//!   instead of fighting back.
//! - The holder exits once its child has exited AND either the client released
//!   it ([`frame::RELEASE`], sent by the daemon once it saw the exit, or when it
//!   deliberately closed the session) or no client came back within
//!   [`HolderConfig::exit_linger`]. A holder no daemon has attached to for
//!   [`HolderConfig::orphan_ttl`] kills its child — Otto uninstalled or stopped
//!   for good must not leave processes running forever — and one whose socket
//!   file disappeared (its directory was wiped) does the same at once: nobody
//!   can ever reach it again.
//!
//! ## Wire protocol (version handshake)
//!
//! Frames are `[u8 kind][u32 big-endian length][payload]`. The client opens
//! with [`frame::HELLO`] (`{proto_major, proto_minor, client}`); the holder
//! answers [`frame::HELLO_ACK`] with its [`HolderInfo`] (JSON, unknown fields
//! ignored) and, when the majors match, a [`frame::SNAPSHOT`] of its screen +
//! history followed by live [`frame::OUTPUT`]. Compatibility rules:
//!
//! - [`PROTO_MAJOR`] changes only for an incompatible frame layout. A daemon
//!   adopts only holders of its own major ([`AdoptError::Incompatible`]
//!   otherwise — the caller then ends that holder and falls back to resuming
//!   the session the old way).
//! - Minor bumps add frames/fields; both sides ignore frame kinds they do not
//!   know, and JSON payloads ignore unknown fields.
//! - FROZEN forever, whatever the major: the frame header, `HELLO`,
//!   `HELLO_ACK`, `KILL` and `RELEASE`. A daemon can therefore always tell an
//!   older or newer holder to end its child and exit ([`terminate`]).

use std::io::{self, BufRead, BufReader, Read, Write};

use bytes::Bytes;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use otto_core::{Error, Result};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot, watch, Notify};

use crate::ring::RingBuffer;
use crate::{CommandSpec, PtyHandle, EMULATOR_SCROLLBACK_LINES};

/// Incompatible-layout version of the wire protocol (see the module docs).
pub const PROTO_MAJOR: u32 = 1;
/// Additive revision of the wire protocol.
pub const PROTO_MINOR: u32 = 3;
// 1.1: `HolderInfo::last_output_unix_ms` (additive; older holders send none).
// 1.2: `frame::HISTORY_CAP`.
// 1.3: `frame::SNAPSHOT_REQ` / `frame::SNAPSHOT_RESP`.

/// Environment marker the launcher sets on the holder process. A holder entry
/// point refuses to run without it; it never reaches the session's child.
pub const HOLDER_ENV: &str = "OTTO_PTY_HOLDER";
/// Stdout line prefix a holder prints once its socket is bound and its child
/// is running (followed by a JSON object).
pub const READY_PREFIX: &str = "OTTO-PTY-HOLDER-READY ";
/// Stdout line prefix a holder prints when it could not start.
pub const ERROR_PREFIX: &str = "OTTO-PTY-HOLDER-ERROR ";

/// Default [`HolderConfig::orphan_ttl`]: a day without any daemon attached.
pub const DEFAULT_ORPHAN_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// Default [`HolderConfig::exit_linger`]: how long a holder whose child exited
/// keeps the exit code + final screen for a daemon that is not connected.
pub const DEFAULT_EXIT_LINGER: Duration = Duration::from_secs(10 * 60);

/// How long the launcher waits for a holder's READY line.
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(10);
/// Handshake (HELLO → HELLO_ACK → SNAPSHOT) and control-write timeout.
pub(crate) const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a finished client connection keeps reading the control frames
/// (KILL / RELEASE) its client sent before hanging up.
const CLIENT_DRAIN: Duration = Duration::from_millis(500);
/// `sun_path` is 104 bytes on macOS (108 on Linux), NUL included. Keep a
/// margin so a socket path never silently truncates.
const MAX_SOCKET_PATH: usize = 100;

/// Frame kinds and the codec. See the module docs for which are frozen.
pub(crate) mod frame {
    use std::io::{self, IoSlice, Read, Write};

    use bytes::{Bytes, BytesMut};
    use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

    /// client → holder, JSON [`super::Hello`]. FROZEN.
    pub const HELLO: u8 = 0x01;
    /// holder → client, JSON [`super::HolderInfo`]. FROZEN.
    pub const HELLO_ACK: u8 = 0x02;
    /// holder → client: `[u16 cols][u16 rows][screen + history bytes]`.
    pub const SNAPSHOT: u8 = 0x03;
    /// holder → client: raw PTY output.
    pub const OUTPUT: u8 = 0x04;
    /// holder → client, JSON `{code}`: the child exited.
    pub const EXITED: u8 = 0x05;
    /// holder → client: another client took over (a newer daemon adopted us);
    /// this connection is about to close. The old client must neither
    /// reconnect (that would kick the new owner back) nor report an exit.
    pub const SUPERSEDED: u8 = 0x06;
    /// client → holder: `[u64 seq][bytes]` to write to the PTY.
    pub const INPUT: u8 = 0x10;
    /// holder → client, JSON [`super::InputAck`].
    pub const INPUT_ACK: u8 = 0x11;
    /// client → holder: `[u16 cols][u16 rows]`.
    pub const RESIZE: u8 = 0x12;
    /// client → holder: `[u32 lines]` — the emulator's scrollback cap (minor
    /// 2, perf 01 N1). The daemon shrinks it for a long-unviewed session and
    /// restores it on attach, so the holder's copy of the history is bounded
    /// like the daemon's mirror. Older holders ignore it (unknown kind).
    pub const HISTORY_CAP: u8 = 0x13;
    /// client → holder: `[u32 seq][u32 lines]` — on-demand formatted snapshot.
    pub const SNAPSHOT_REQ: u8 = 0x14;
    /// holder → client: `[u32 seq][u16 cols][u16 rows][snapshot bytes]`.
    pub const SNAPSHOT_RESP: u8 = 0x15;
    /// client → holder: no longer needed — exit once the child is gone. FROZEN.
    pub const RELEASE: u8 = 0x7E;
    /// client → holder: end the child (HUP → TERM → KILL escalation). FROZEN.
    pub const KILL: u8 = 0x7F;

    /// Largest accepted payload (a 4000-row history snapshot at 500 columns
    /// formats to a few MiB).
    pub const MAX_FRAME: usize = 64 << 20;

    /// Reusable read slab size for daemon-side `reader_loop` (`read_sync_into`).
    const READ_SLAB_BLOCK: usize = 64 * 1024;

    #[inline]
    pub fn header(kind: u8, payload_len: usize) -> [u8; 5] {
        let len = (payload_len as u32).to_be_bytes();
        [kind, len[0], len[1], len[2], len[3]]
    }

    #[cfg(test)]
    pub fn encode(kind: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(5 + payload.len());
        out.extend_from_slice(&header(kind, payload.len()));
        out.extend_from_slice(payload);
        out
    }

    /// Write a frame header + up to 3 payload slices via vectored I/O without
    /// copying the payload into an intermediate buffer.
    pub fn write_parts_sync(w: &mut impl Write, kind: u8, parts: &[&[u8]]) -> io::Result<()> {
        let payload_len = parts
            .iter()
            .try_fold(0usize, |acc, p| acc.checked_add(p.len()))
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "pty holder frame too large")
            })?;
        check_len(payload_len)?;
        let hdr = header(kind, payload_len);
        let mut slices: [&[u8]; 4] = [&hdr, &[], &[], &[]];
        let mut count = 1usize;
        for &p in parts {
            if !p.is_empty() {
                if count >= slices.len() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "too many pty holder frame parts",
                    ));
                }
                slices[count] = p;
                count += 1;
            }
        }
        let mut idx = 0usize;
        let mut off = 0usize;
        while idx < count {
            let mut ios = [IoSlice::new(&[]); 4];
            ios[0] = IoSlice::new(&slices[idx][off..]);
            let mut n_ios = 1usize;
            for s in &slices[idx + 1..count] {
                ios[n_ios] = IoSlice::new(s);
                n_ios += 1;
            }
            match w.write_vectored(&ios[..n_ios]) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "failed to write whole frame",
                    ));
                }
                Ok(mut n) => {
                    while idx < count && n > 0 {
                        let rem = slices[idx].len() - off;
                        if n >= rem {
                            n -= rem;
                            idx += 1;
                            off = 0;
                        } else {
                            off += n;
                            n = 0;
                        }
                    }
                }
                Err(ref e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Async counterpart to [`write_parts_sync`]: zero-copy vectored write for
    /// holder output chunks and multi-MB snapshots.
    pub async fn write_parts_async(
        w: &mut (impl AsyncWrite + Unpin),
        kind: u8,
        parts: &[&[u8]],
    ) -> io::Result<()> {
        let payload_len = parts
            .iter()
            .try_fold(0usize, |acc, p| acc.checked_add(p.len()))
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "pty holder frame too large")
            })?;
        check_len(payload_len)?;
        let hdr = header(kind, payload_len);
        let mut slices: [&[u8]; 4] = [&hdr, &[], &[], &[]];
        let mut count = 1usize;
        for &p in parts {
            if !p.is_empty() {
                if count >= slices.len() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "too many pty holder frame parts",
                    ));
                }
                slices[count] = p;
                count += 1;
            }
        }
        let mut idx = 0usize;
        let mut off = 0usize;
        while idx < count {
            let mut ios = [IoSlice::new(&[]); 4];
            ios[0] = IoSlice::new(&slices[idx][off..]);
            let mut n_ios = 1usize;
            for s in &slices[idx + 1..count] {
                ios[n_ios] = IoSlice::new(s);
                n_ios += 1;
            }
            match w.write_vectored(&ios[..n_ios]).await {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "failed to write whole frame",
                    ));
                }
                Ok(mut n) => {
                    while idx < count && n > 0 {
                        let rem = slices[idx].len() - off;
                        if n >= rem {
                            n -= rem;
                            idx += 1;
                            off = 0;
                        } else {
                            off += n;
                            n = 0;
                        }
                    }
                }
                Err(ref e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn check_len(len: usize) -> io::Result<()> {
        if len > MAX_FRAME {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "pty holder frame too large",
            ));
        }
        Ok(())
    }

    pub fn read_sync(r: &mut impl Read) -> io::Result<(u8, Vec<u8>)> {
        let mut hdr = [0u8; 5];
        r.read_exact(&mut hdr)?;
        let len = u32::from_be_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]) as usize;
        check_len(len)?;
        let mut buf = vec![0u8; len];
        r.read_exact(&mut buf)?;
        Ok((hdr[0], buf))
    }

    /// Read a frame into a reusable `BytesMut` slab (`split_to(len).freeze()`),
    /// eliminating per-chunk `vec![0u8; len]` allocations on the output path.
    pub fn read_sync_into(r: &mut impl Read, slab: &mut BytesMut) -> io::Result<(u8, Bytes)> {
        let mut hdr = [0u8; 5];
        r.read_exact(&mut hdr)?;
        let len = u32::from_be_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]) as usize;
        check_len(len)?;
        if len == 0 {
            return Ok((hdr[0], Bytes::new()));
        }
        if len > READ_SLAB_BLOCK {
            let mut buf = vec![0u8; len];
            r.read_exact(&mut buf)?;
            return Ok((hdr[0], Bytes::from(buf)));
        }
        if slab.len() < len {
            *slab = BytesMut::zeroed(READ_SLAB_BLOCK);
        }
        r.read_exact(&mut slab[..len])?;
        Ok((hdr[0], slab.split_to(len).freeze()))
    }

    pub async fn read_async(r: &mut (impl AsyncRead + Unpin)) -> io::Result<(u8, Vec<u8>)> {
        let mut hdr = [0u8; 5];
        r.read_exact(&mut hdr).await?;
        let len = u32::from_be_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]) as usize;
        check_len(len)?;
        let mut buf = vec![0u8; len];
        r.read_exact(&mut buf).await?;
        Ok((hdr[0], buf))
    }

    /// `[u16 cols][u16 rows]` prefix of SNAPSHOT / RESIZE payloads.
    pub fn grid(cols: u16, rows: u16) -> [u8; 4] {
        let c = cols.to_be_bytes();
        let r = rows.to_be_bytes();
        [c[0], c[1], r[0], r[1]]
    }

    pub fn parse_grid(p: &[u8]) -> Option<(u16, u16, &[u8])> {
        if p.len() < 4 {
            return None;
        }
        Some((
            u16::from_be_bytes([p[0], p[1]]),
            u16::from_be_bytes([p[2], p[3]]),
            &p[4..],
        ))
    }
}

/// The client's opening frame.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Hello {
    pub proto_major: u32,
    #[serde(default)]
    pub proto_minor: u32,
    #[serde(default)]
    pub client: String,
}

impl Hello {
    pub(crate) fn ours() -> Self {
        Self {
            proto_major: PROTO_MAJOR,
            proto_minor: PROTO_MINOR,
            client: format!("otto-pty {}", env!("CARGO_PKG_VERSION")),
        }
    }
}

/// What a holder says about itself on every attach ([`frame::HELLO_ACK`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HolderInfo {
    pub proto_major: u32,
    #[serde(default)]
    pub proto_minor: u32,
    /// The holder build (`otto-pty <version>`), for logs.
    #[serde(default)]
    pub holder_version: String,
    pub holder_pid: u32,
    /// The child's pid (the holder is its parent).
    #[serde(default)]
    pub child_pid: Option<u32>,
    /// Unix epoch milliseconds when the child was spawned.
    #[serde(default)]
    pub started_at_ms: u64,
    /// The holder emulator's current grid.
    pub cols: u16,
    pub rows: u16,
    /// `Some(code)` once the child has exited (the holder lingers so a
    /// reconnecting daemon can learn the exit; see the module docs).
    #[serde(default)]
    pub exited: Option<i32>,
    /// Opaque caller metadata given at spawn ([`crate::PtyHandle::spawn_held`]).
    #[serde(default)]
    pub meta: serde_json::Value,
    /// Unix epoch milliseconds of the child's most recent output (its spawn
    /// time when it has printed nothing). An adopting daemon back-dates its
    /// last-output clock from this, so a restart does not reset the session's
    /// idle clock. `0` = unknown (a protocol 1.0 holder).
    #[serde(default)]
    pub last_output_unix_ms: u64,
}

/// [`frame::INPUT_ACK`] payload.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct InputAck {
    pub seq: u64,
    #[serde(default)]
    pub error: Option<String>,
    /// The child is gone: no later input can succeed either.
    #[serde(default)]
    pub closed: bool,
}

/// The launch request a holder reads from stdin.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HolderSpawn {
    pub socket: PathBuf,
    pub command: CommandSpec,
    pub cols: u16,
    pub rows: u16,
    #[serde(default)]
    pub meta: serde_json::Value,
    #[serde(default)]
    pub orphan_ttl_secs: Option<u64>,
    #[serde(default)]
    pub exit_linger_secs: Option<u64>,
}

/// How to start a holder process.
#[derive(Debug, Clone)]
pub struct HolderLauncher {
    pub program: PathBuf,
    pub args: Vec<String>,
}

impl HolderLauncher {
    pub fn new(program: impl Into<PathBuf>, args: Vec<String>) -> Self {
        Self {
            program: program.into(),
            args,
        }
    }

    /// Re-run THIS executable with `args` — the daemon's `ottod pty-holder`.
    pub fn current_exe(args: Vec<String>) -> std::io::Result<Self> {
        Ok(Self::new(std::env::current_exe()?, args))
    }
}

/// Where holders live and how they are started.
#[derive(Debug, Clone)]
pub struct HolderConfig {
    /// Private (0700) directory holding one `<random>.sock` per holder.
    pub dir: PathBuf,
    pub launcher: HolderLauncher,
    pub orphan_ttl: Duration,
    pub exit_linger: Duration,
}

impl HolderConfig {
    pub fn new(dir: impl Into<PathBuf>, launcher: HolderLauncher) -> Self {
        Self {
            dir: dir.into(),
            launcher,
            orphan_ttl: DEFAULT_ORPHAN_TTL,
            exit_linger: DEFAULT_EXIT_LINGER,
        }
    }

    /// The holder directory for a daemon data dir: `<data_dir>/pty-holders`,
    /// or — when that is too long for a unix socket path (`sun_path` is ~104
    /// bytes) — a per-data-dir directory under the per-user temp dir. `None`
    /// when neither fits (the caller then spawns PTYs locally).
    pub fn for_data_dir(data_dir: &Path, launcher: HolderLauncher) -> Option<Self> {
        let preferred = data_dir.join("pty-holders");
        if socket_path_fits(&preferred) {
            return Some(Self::new(preferred, launcher));
        }
        let fallback = std::env::temp_dir().join(format!("otto-ptyh-{:08x}", fnv32(data_dir)));
        socket_path_fits(&fallback).then(|| Self::new(fallback, launcher))
    }

    /// Create the directory (0700) and make sure it is ours and private —
    /// anyone who can connect to a holder socket can type into its session.
    pub fn ensure_dir(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o700))?;
        let meta = std::fs::metadata(&self.dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            // SAFETY: plain getter syscall.
            let uid = unsafe { libc::geteuid() };
            if meta.uid() != uid {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("{} is not owned by this user", self.dir.display()),
                ));
            }
        }
        let _ = meta;
        Ok(())
    }

    /// A fresh, unique socket path for a new holder.
    pub fn new_socket_path(&self) -> PathBuf {
        self.dir.join(format!("{:016x}.sock", random_u64()))
    }

    /// Every holder socket currently in the directory (live or stale).
    pub fn sockets(&self) -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut out: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "sock"))
            .collect();
        out.sort();
        out
    }
}

fn socket_path_fits(dir: &Path) -> bool {
    // "<16 hex>.sock" + the separator.
    dir.as_os_str().len() + 1 + 21 <= MAX_SOCKET_PATH
}

fn fnv32(p: &Path) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in p.as_os_str().as_encoded_bytes() {
        h ^= u32::from(*b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

fn random_u64() -> u64 {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut h = RandomState::new().build_hasher();
    h.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    h.write_u32(std::process::id());
    h.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
    );
    h.finish()
}

fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

// ── process-wide detach ─────────────────────────────────────────────────────

static DETACH_ALL: AtomicBool = AtomicBool::new(false);

/// From now on, dropping a held [`PtyHandle`] never kills its child or
/// releases its holder (as if every handle were [`PtyHandle::detach`]ed). The
/// daemon calls this as it begins shutting down, so no teardown path — a
/// dropped map, an unwinding task — can end a session that is meant to survive
/// the restart.
pub fn detach_all_on_drop() {
    DETACH_ALL.store(true, Ordering::SeqCst);
}

pub(crate) fn detaching_all() -> bool {
    DETACH_ALL.load(Ordering::SeqCst)
}

// ── launcher (daemon side) ──────────────────────────────────────────────────

/// Start a holder for `spec` and attach to it (see [`PtyHandle::spawn_held`]).
pub(crate) fn spawn_and_attach(
    config: &HolderConfig,
    spec: &CommandSpec,
    cols: u16,
    rows: u16,
    meta: serde_json::Value,
) -> Result<PtyHandle> {
    config
        .ensure_dir()
        .map_err(|e| Error::Internal(format!("pty holder dir {}: {e}", config.dir.display())))?;
    let socket = config.new_socket_path();
    let request = HolderSpawn {
        socket: socket.clone(),
        command: spec.clone(),
        cols,
        rows,
        meta,
        orphan_ttl_secs: Some(config.orphan_ttl.as_secs()),
        exit_linger_secs: Some(config.exit_linger.as_secs()),
    };
    let payload = serde_json::to_vec(&request)
        .map_err(|e| Error::Internal(format!("pty holder request: {e}")))?;

    let mut cmd = std::process::Command::new(&config.launcher.program);
    cmd.args(&config.launcher.args)
        .env(HOLDER_ENV, "1")
        .current_dir("/")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: setsid is async-signal-safe; it runs in the forked child
        // before exec. A new session takes the holder out of the daemon's
        // process group (launchd kills that group when the job exits).
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    let mut child = cmd.spawn().map_err(|e| {
        Error::Internal(format!(
            "start pty holder {}: {e}",
            config.launcher.program.display()
        ))
    })?;
    let holder_pid = child.id();
    if let Some(mut stdin) = child.stdin.take() {
        if let Err(e) = stdin.write_all(&payload) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Error::Internal(format!("pty holder request: {e}")));
        }
    }
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(Error::Internal("pty holder: no stdout".into()));
    };

    // One thread per holder this daemon launched: read its verdict, then
    // observe exit without reaping, mark `holder_state` exited (preventing
    // timeout cleanup from signalling a recycled PID), and finally reap it.
    let holder_state = Arc::new(crate::ChildState::default());
    let (tx, rx) = std::sync::mpsc::channel::<std::result::Result<(), String>>();
    {
        let holder_state = Arc::clone(&holder_state);
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            let mut verdict = Err("pty holder exited before it was ready".to_string());
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        // Matched anywhere in the line: a test harness may have
                        // printed an unterminated banner ("test x ... ") first.
                        if line.contains(READY_PREFIX) {
                            verdict = Ok(());
                            break;
                        }
                        if let Some(at) = line.find(ERROR_PREFIX) {
                            verdict = Err(line[at + ERROR_PREFIX.len()..].trim().to_string());
                            break;
                        }
                        // Anything else (a test harness banner) is noise.
                    }
                }
            }
            let _ = tx.send(verdict);
            drop(reader);
            crate::wait_exit_unreaped(holder_pid);
            holder_state.mark_exited();
            let _ = child.wait();
        });
    }
    match rx.recv_timeout(LAUNCH_TIMEOUT) {
        Ok(Ok(())) => {}
        Ok(Err(msg)) => return Err(Error::Internal(format!("pty holder: {msg}"))),
        Err(_) => {
            // A holder that is up but slow may already have spawned the
            // child: end it through the holder first (KILL escalates past an
            // ignored HUP), or SIGKILLing only the holder orphans a child
            // that ignores HUP (review S1-24). Bounded by the escalation.
            let ended_cleanly = if terminate(&socket).is_ok() {
                crate::held::wait_holder_gone(
                    &socket,
                    Duration::from_secs(2 * crate::KILL_GRACE.as_secs() + 1),
                )
                .is_ok()
            } else {
                false
            };
            // Signal ONLY under `holder_state` while the child is still
            // unreaped — never a PID that exited (e.g. via `terminate`) and
            // was already reaped by the waiter thread above.
            if !ended_cleanly {
                #[cfg(unix)]
                {
                    let _ = holder_state.signal_pid(holder_pid, libc::SIGKILL);
                }
            }
            let _ = std::fs::remove_file(&socket);
            return Err(Error::Internal(format!(
                "pty holder did not start within {}s",
                LAUNCH_TIMEOUT.as_secs()
            )));
        }
    }
    match crate::held::adopt(&socket) {
        Ok(handle) => Ok(handle),
        Err(e) => {
            // Running but unreachable: end it rather than leak its child.
            let _ = terminate(&socket);
            Err(Error::Internal(format!("attach to new pty holder: {e}")))
        }
    }
}

/// Why [`PtyHandle::adopt`] failed.
#[derive(Debug)]
pub enum AdoptError {
    /// Nothing is listening on the socket any more (the holder is gone); the
    /// stale socket file was removed.
    Stale,
    /// A holder answered with a protocol major this build cannot drive. Only
    /// the frozen frames work with it: [`terminate`] it.
    Incompatible(Box<HolderInfo>),
    /// Anything else (I/O, a malformed handshake).
    Failed(String),
}

impl std::fmt::Display for AdoptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AdoptError::Stale => write!(f, "pty holder is gone (stale socket)"),
            AdoptError::Incompatible(info) => write!(
                f,
                "pty holder speaks protocol {}.{} ({}), this build {PROTO_MAJOR}.{PROTO_MINOR}",
                info.proto_major, info.proto_minor, info.holder_version
            ),
            AdoptError::Failed(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for AdoptError {}

/// Tell the holder at `socket` to end its child and exit, using only the
/// frozen frames — works with a holder of ANY protocol version. Best-effort.
pub fn terminate(socket: &Path) -> std::io::Result<()> {
    let mut s = std::os::unix::net::UnixStream::connect(socket)?;
    s.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    s.set_write_timeout(Some(HANDSHAKE_TIMEOUT))?;
    let hello = serde_json::to_vec(&Hello::ours()).unwrap_or_default();
    frame::write_parts_sync(&mut s, frame::HELLO, &[&hello])?;
    // Wait for the ack so our KILL is processed by THIS connection's handler
    // (not dropped as pre-handshake noise). No ack = a wedged holder that
    // never claimed this connection: the KILL would be lost, so this is a
    // failure, not a success (review S1-08).
    let (kind, _) = frame::read_sync(&mut s)?;
    if kind != frame::HELLO_ACK {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("pty holder: unexpected frame {kind:#x} instead of HELLO_ACK"),
        ));
    }
    frame::write_parts_sync(&mut s, frame::KILL, &[])?;
    frame::write_parts_sync(&mut s, frame::RELEASE, &[])?;
    // Give the holder a moment to read them before we hang up.
    let mut sink = [0u8; 4096];
    let deadline = Instant::now() + Duration::from_millis(300);
    let _ = s.set_read_timeout(Some(Duration::from_millis(100)));
    while Instant::now() < deadline {
        match s.read(&mut sink) {
            Ok(0) => break,
            _ => continue,
        }
    }
    Ok(())
}

// ── the holder process ──────────────────────────────────────────────────────

/// Entry point of a holder process (`ottod pty-holder`): read the
/// [`HolderSpawn`] request from stdin, start the child, serve until done.
/// Returns the process exit code. Refuses to run unless [`HOLDER_ENV`] is set
/// (it is not a command for humans).
pub fn run_from_stdin() -> i32 {
    if std::env::var_os(HOLDER_ENV).is_none() {
        eprintln!("pty-holder: internal command, started by the Otto daemon");
        return 2;
    }
    let mut raw = Vec::new();
    if let Err(e) = std::io::stdin().read_to_end(&mut raw) {
        return fail(None, &format!("read request: {e}"));
    }
    let request: HolderSpawn = match serde_json::from_slice(&raw) {
        Ok(r) => r,
        Err(e) => return fail(None, &format!("parse request: {e}")),
    };
    run(request)
}

/// Run a holder in-process for an explicit test-harness entry point: when the
/// current process was launched as a holder ([`HOLDER_ENV`] is set) this runs
/// it and EXITS the process; otherwise it returns immediately. Lets a test
/// binary serve as its own holder executable (see [`HolderLauncher`]).
pub fn run_if_holder_process() {
    if std::env::var_os(HOLDER_ENV).is_some() {
        std::process::exit(run_from_stdin());
    }
}

fn fail(socket: Option<&Path>, msg: &str) -> i32 {
    if let Some(s) = socket {
        let _ = std::fs::remove_file(s);
    }
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{ERROR_PREFIX}{}", msg.replace('\n', " "));
    let _ = out.flush();
    1
}

fn run(request: HolderSpawn) -> i32 {
    // Private by construction: the socket is created 0600.
    #[cfg(unix)]
    // SAFETY: plain syscall.
    unsafe {
        libc::umask(0o077);
    }
    let socket = request.socket.clone();
    if socket.exists() {
        let _ = std::fs::remove_file(&socket);
    }
    let listener = match std::os::unix::net::UnixListener::bind(&socket) {
        Ok(l) => l,
        Err(e) => return fail(None, &format!("bind {}: {e}", socket.display())),
    };
    let _ = std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600));

    // The holder never reads its raw ring (attach snapshots come from the
    // emulator; search is daemon-side), so it keeps none at all (N1).
    let handle = match PtyHandle::spawn_local(
        &request.command,
        request.cols,
        request.rows,
        RingBuffer::disabled(),
    ) {
        Ok(h) => Arc::new(h),
        Err(e) => return fail(Some(&socket), &e.to_string()),
    };
    let started_at_ms = unix_ms();
    {
        let ready = serde_json::json!({
            "holder_pid": std::process::id(),
            "child_pid": handle.pid(),
        });
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{READY_PREFIX}{ready}");
        let _ = out.flush();
    }
    detach_stdio();

    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(_) => {
            let _ = handle.kill();
            let _ = std::fs::remove_file(&socket);
            return 1;
        }
    };
    let shared = Arc::new(Shared {
        handle: Arc::clone(&handle),
        socket: socket.clone(),
        holder_pid: std::process::id(),
        started_at_ms,
        meta: request.meta,
        released: AtomicBool::new(false),
        gen: AtomicU64::new(0),
        kick: watch::channel(0).0,
        active: Mutex::new(None),
        last_client: Mutex::new(Instant::now()),
        exited_at: Mutex::new(None),
        wake: Notify::new(),
        orphan_ttl: request
            .orphan_ttl_secs
            .map(Duration::from_secs)
            .unwrap_or(DEFAULT_ORPHAN_TTL),
        exit_linger: request
            .exit_linger_secs
            .map(Duration::from_secs)
            .unwrap_or(DEFAULT_EXIT_LINGER),
    });
    runtime.block_on(serve(listener, Arc::clone(&shared)));
    let _ = std::fs::remove_file(&socket);
    drop(runtime);
    0
}

/// Point stdin/stdout/stderr at /dev/null: the launcher's pipes close (it has
/// its READY line) and nothing later can block on them.
fn detach_stdio() {
    #[cfg(unix)]
    // SAFETY: plain fd syscalls on a freshly opened descriptor.
    unsafe {
        let fd = libc::open(c"/dev/null".as_ptr(), libc::O_RDWR);
        if fd >= 0 {
            libc::dup2(fd, 0);
            libc::dup2(fd, 1);
            libc::dup2(fd, 2);
            if fd > 2 {
                libc::close(fd);
            }
        }
    }
}

struct Shared {
    handle: Arc<PtyHandle>,
    /// Our own socket path: once it is gone (its directory was wiped — a test
    /// harness tearing down a throwaway data dir, an uninstall) no daemon can
    /// ever reach us again, so we end the child instead of waiting out the
    /// orphan TTL.
    socket: PathBuf,
    holder_pid: u32,
    started_at_ms: u64,
    meta: serde_json::Value,
    /// The client said it no longer needs us: exit once the child is gone.
    released: AtomicBool,
    gen: AtomicU64,
    /// Current client generation: a client whose generation is no longer
    /// current stops (it was replaced by a newer connection).
    kick: watch::Sender<u64>,
    active: Mutex<Option<u64>>,
    /// When the last client left (holder start until the first one comes).
    last_client: Mutex<Instant>,
    exited_at: Mutex<Option<Instant>>,
    wake: Notify,
    orphan_ttl: Duration,
    exit_linger: Duration,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Shared {
    fn exit_code(&self) -> Option<i32> {
        *self.handle.on_exit().borrow()
    }

    fn info(&self) -> HolderInfo {
        let (cols, rows) = self.handle.size();
        HolderInfo {
            proto_major: PROTO_MAJOR,
            proto_minor: PROTO_MINOR,
            holder_version: format!("otto-pty {}", env!("CARGO_PKG_VERSION")),
            holder_pid: self.holder_pid,
            child_pid: self.handle.pid(),
            started_at_ms: self.started_at_ms,
            cols,
            rows,
            exited: self.exit_code(),
            meta: self.meta.clone(),
            last_output_unix_ms: unix_ms()
                .saturating_sub(self.handle.last_output_at().elapsed().as_millis() as u64),
        }
    }

    /// Make a new connection THE client, replacing any previous one.
    fn claim(&self) -> u64 {
        let gen = self.gen.fetch_add(1, Ordering::SeqCst) + 1;
        *lock(&self.active) = Some(gen);
        self.kick.send_replace(gen);
        gen
    }

    fn release_claim(&self, gen: u64) {
        let mut active = lock(&self.active);
        if *active == Some(gen) {
            *active = None;
            *lock(&self.last_client) = Instant::now();
        }
        drop(active);
        self.wake.notify_one();
    }

    fn is_connected(&self) -> bool {
        lock(&self.active).is_some()
    }

    /// The lifecycle rules from the module docs. True = exit now.
    fn should_exit(&self) -> bool {
        let connected = self.is_connected();
        if self.exit_code().is_some() {
            let exited_at = *lock(&self.exited_at).get_or_insert_with(Instant::now);
            if self.released.load(Ordering::SeqCst) || !self.socket.exists() {
                return true;
            }
            return !connected && exited_at.elapsed() >= self.exit_linger;
        }
        if connected {
            return false;
        }
        if !self.socket.exists() {
            // Unreachable for good: end the child once; exit once it is gone.
            if !self.released.swap(true, Ordering::SeqCst) {
                let _ = self.handle.kill();
            }
            return false;
        }
        if lock(&self.last_client).elapsed() >= self.orphan_ttl {
            // No daemon for a whole TTL: end the child once; exit once it is gone.
            if !self.released.swap(true, Ordering::SeqCst) {
                let _ = self.handle.kill();
            }
        }
        false
    }
}

async fn serve(listener: std::os::unix::net::UnixListener, sh: Arc<Shared>) {
    let _ = listener.set_nonblocking(true);
    let Ok(listener) = tokio::net::UnixListener::from_std(listener) else {
        let _ = sh.handle.kill();
        return;
    };
    let mut exit_rx = sh.handle.on_exit();
    let mut exit_seen = false;
    loop {
        // While a client is connected, exit and disconnect wake us directly;
        // polling every 5 s (instead of 500 ms) avoids redundant wakeups and
        // stat() calls across dozens of live holder processes.
        let poll_interval = if sh.is_connected() {
            Duration::from_secs(5)
        } else {
            Duration::from_millis(500)
        };
        tokio::select! {
            accepted = listener.accept() => {
                if let Ok((stream, _)) = accepted {
                    tokio::spawn(serve_client(stream, Arc::clone(&sh)));
                }
            }
            _ = sh.wake.notified() => {}
            // Once: the sender is dropped right after publishing the code, and
            // a closed watch would resolve `changed()` in a busy loop.
            _ = wait_exit(&mut exit_rx), if !exit_seen => exit_seen = true,
            _ = tokio::time::sleep(poll_interval) => {}
        }
        if sh.should_exit() {
            return;
        }
    }
}

async fn write_frame(
    w: &mut (impl AsyncWrite + Unpin),
    kind: u8,
    payload: &[u8],
) -> std::io::Result<()> {
    frame::write_parts_async(w, kind, &[payload]).await
}

async fn wait_exit(rx: &mut watch::Receiver<Option<i32>>) -> i32 {
    // Copy the code out first: the watch guard is not `Send` and must not
    // live across the `pending()` await below.
    let code = rx
        .wait_for(|v| v.is_some())
        .await
        .map(|v| (*v).unwrap_or(-1));
    match code {
        Ok(code) => code,
        Err(_) => std::future::pending().await,
    }
}

/// Maximum post-capture live output buffered while an on-demand snapshot is
/// formatting on the blocking pool. Draining `out` continuously prevents the
/// 256-slot broadcast ring from overflowing during snapshot formatting.
const POST_SNAP_BUFFER_MAX: usize = 2 * 1024 * 1024;

enum ClientSnapshot {
    Requested {
        seq: u32,
        grid: [u8; 4],
        data: Vec<u8>,
    },
    RequestedResync {
        seq: u32,
        grid: [u8; 4],
        mirror_data: Vec<u8>,
        resp_data: Vec<u8>,
        output: tokio::sync::broadcast::Receiver<Bytes>,
    },
    Resync(crate::OutputSnapshot),
}

struct PostSnapQueue {
    chunks: std::collections::VecDeque<Bytes>,
    bytes: usize,
    lagged: bool,
}

impl PostSnapQueue {
    fn new() -> Self {
        Self {
            chunks: std::collections::VecDeque::new(),
            bytes: 0,
            lagged: false,
        }
    }

    fn push(&mut self, chunk: Bytes) {
        if self.lagged {
            return;
        }
        if self.bytes.saturating_add(chunk.len()) > POST_SNAP_BUFFER_MAX {
            self.mark_lagged();
            return;
        }
        self.bytes += chunk.len();
        self.chunks.push_back(chunk);
    }

    fn mark_lagged(&mut self) {
        self.chunks.clear();
        self.bytes = 0;
        self.lagged = true;
    }
}

async fn capture_resync(
    handle: Arc<PtyHandle>,
) -> std::result::Result<crate::OutputSnapshot, tokio::task::JoinError> {
    tokio::task::spawn_blocking(move || handle.snapshot_and_subscribe(EMULATOR_SCROLLBACK_LINES))
        .await
}

fn spawn_requested_resync(
    handle: Arc<PtyHandle>,
    seq: u32,
    lines: usize,
    mirror_lines: usize,
) -> tokio::task::JoinHandle<ClientSnapshot> {
    tokio::task::spawn_blocking(move || {
        let (capture, output) = handle.capture_and_subscribe_lines(lines.max(mirror_lines));
        let (cols, rows) = capture.size();
        let mirror_data = capture.format(mirror_lines);
        let resp_data = if lines == mirror_lines {
            mirror_data.clone()
        } else {
            capture.format(lines)
        };
        ClientSnapshot::RequestedResync {
            seq,
            grid: frame::grid(cols, rows),
            mirror_data,
            resp_data,
            output,
        }
    })
}

/// Pull the next control operation from `ctrl_rx`, coalescing any back-to-back
/// queued `ControlOp::Resize` frames so a rapid drag/layout burst runs ONE
/// `vt100::Grid::rewrap()` + ONE `TIOCSWINSZ`/`SIGWINCH` at the latest
/// `(cols, rows)` instead of N. Non-Resize ops (`HistoryCap`, `Snapshot`) act
/// as strict ordering barriers and are stashed in `carry` for the next call.
fn recv_coalesced_control_op(
    ctrl_rx: &std::sync::mpsc::Receiver<ControlOp>,
    carry: &mut Option<ControlOp>,
) -> Option<ControlOp> {
    let first = match carry.take() {
        Some(op) => op,
        None => ctrl_rx.recv().ok()?,
    };
    let ControlOp::Resize(mut cols, mut rows) = first else {
        return Some(first);
    };
    loop {
        match ctrl_rx.try_recv() {
            Ok(ControlOp::Resize(next_cols, next_rows)) => {
                cols = next_cols;
                rows = next_rows;
            }
            Ok(other) => {
                *carry = Some(other);
                break;
            }
            Err(_) => break,
        }
    }
    Some(ControlOp::Resize(cols, rows))
}

async fn forward_snapshot_prefix(
    wr: &mut tokio::net::unix::OwnedWriteHalf,
    out: &mut tokio::sync::broadcast::Receiver<Bytes>,
    pending: usize,
) -> io::Result<bool> {
    for _ in 0..pending {
        match out.try_recv() {
            Ok(bytes) => write_frame(wr, frame::OUTPUT, &bytes).await?,
            Err(_) => return Ok(false),
        }
    }
    Ok(true)
}

async fn serve_client(stream: tokio::net::UnixStream, sh: Arc<Shared>) {
    let (mut rd, mut wr) = stream.into_split();
    let hello = match tokio::time::timeout(HANDSHAKE_TIMEOUT, frame::read_async(&mut rd)).await {
        Ok(Ok((frame::HELLO, payload))) => payload,
        _ => return,
    };
    let (client_major, client_minor) = serde_json::from_slice::<Hello>(&hello)
        .map(|h| (h.proto_major, h.proto_minor))
        .unwrap_or((0, 0));
    let gen = sh.claim();
    let mut kick = sh.kick.subscribe();
    let info = serde_json::to_vec(&sh.info()).unwrap_or_default();
    if write_frame(&mut wr, frame::HELLO_ACK, &info).await.is_err() {
        sh.release_claim(gen);
        return;
    }
    if client_major != PROTO_MAJOR {
        // A client of another major: it can only use the frozen frames.
        frozen_only(rd, &sh).await;
        sh.release_claim(gen);
        return;
    }
    // Minor >= 3 daemons keep a shallow live mirror (`SHALLOW_MIRROR_SCROLLBACK`)
    // and request deeper history on demand via `SNAPSHOT_REQ`, so live lag
    // resyncs only need to repair the shallow mirror instead of shipping 4,000
    // rows that the daemon immediately drops.
    let mirror_resync_lines = if client_minor >= 3 {
        crate::SHALLOW_MIRROR_SCROLLBACK
    } else {
        EMULATOR_SCROLLBACK_LINES
    };

    // Read this client's frames BEFORE the (possibly large, slow) SNAPSHOT
    // write: a terminate()-style client sends KILL right after HELLO_ACK,
    // and a racing newer client's HELLO could kick this one while the
    // snapshot is still being written — the KILL must not be left unread
    // in the socket buffer (review S1-08).
    let superseded = Arc::new(AtomicBool::new(false));
    let (ack_tx, mut ack_rx) = mpsc::unbounded_channel::<InputAck>();
    let (in_tx, in_rx) = mpsc::unbounded_channel::<InputRequest>();
    let input_task = tokio::spawn(input_loop(Arc::clone(&sh.handle), in_rx, ack_tx));
    let (ctrl_tx, ctrl_rx) = std::sync::mpsc::channel::<ControlOp>();
    let (snap_req_tx, mut snap_req_rx) = mpsc::unbounded_channel::<(u32, usize)>();
    let ctrl_handle = Arc::clone(&sh.handle);
    let ctrl_snap_tx = snap_req_tx.clone();
    std::thread::spawn(move || {
        let mut carry = None;
        while let Some(op) = recv_coalesced_control_op(&ctrl_rx, &mut carry) {
            match op {
                ControlOp::Resize(cols, rows) => {
                    let _ = ctrl_handle.resize(cols, rows);
                }
                ControlOp::HistoryCap(lines) => {
                    ctrl_handle.set_history_cap(lines);
                }
                ControlOp::Snapshot { seq, lines } => {
                    let _ = ctrl_snap_tx.send((seq, lines));
                }
            }
        }
    });
    let (eof_tx, mut eof_rx) = oneshot::channel::<()>();
    let mut reader_task = tokio::spawn(client_reader(
        rd,
        Arc::clone(&sh),
        in_tx.clone(),
        ctrl_tx,
        eof_tx,
        Arc::clone(&superseded),
    ));

    let snap = capture_resync(Arc::clone(&sh.handle)).await;
    let Ok(snap) = snap else {
        superseded.store(true, Ordering::SeqCst);
        input_task.abort();
        reader_task.abort();
        sh.release_claim(gen);
        return;
    };
    let grid = frame::grid(snap.cols, snap.rows);
    let snapshot_sent = frame::write_parts_async(&mut wr, frame::SNAPSHOT, &[&grid, &snap.data])
        .await
        .is_ok();
    let mut out = snap.output;
    let mut exit_rx = sh.handle.on_exit();
    let mut exit_sent = false;
    let mut snap_pending: Option<tokio::task::JoinHandle<ClientSnapshot>> = None;
    let mut post_snap: Option<PostSnapQueue> = None;

    if snapshot_sent {
        loop {
            tokio::select! {
                        changed = kick.changed() => {
                            if changed.is_err() || *kick.borrow() != gen {
                                superseded.store(true, Ordering::SeqCst);
                                let _ = write_frame(&mut wr, frame::SUPERSEDED, &[]).await;
                                break;
                            }
                        }
                        _ = &mut eof_rx => break,
                        Some((seq, lines)) = snap_req_rx.recv(), if snap_pending.is_none() => {
                            let (capture, pending) = sh.handle.capture_with_pending_output(&out);
                            let task = tokio::task::spawn_blocking(move || {
                                let (cols, rows) = capture.size();
                                ClientSnapshot::Requested {
                                    seq,
                                    grid: frame::grid(cols, rows),
                                    data: capture.format(lines),
                                }
                            });
                            // Forward pre-capture chunks NOW so `out` sits at the
                            // exact capture boundary and can keep draining while
                            // `capture.format(lines)` runs on the blocking pool.
                            match forward_snapshot_prefix(&mut wr, &mut out, pending).await {
                                Ok(true) => {
                                    snap_pending = Some(task);
                                    post_snap = Some(PostSnapQueue::new());
                                }
                                Err(_) => {
                                    task.abort();
                                    break;
                                }
                                Ok(false) => {
                                    task.abort();
                                    snap_pending = Some(spawn_requested_resync(
                                        Arc::clone(&sh.handle),
                                        seq,
                                        lines,
                                        mirror_resync_lines,
                                    ));
                                }
                            }
                        }
                        res = async {
                            match snap_pending.as_mut() {
                                Some(task) => task.await,
                                None => std::future::pending().await,
                            }
                        }, if snap_pending.is_some() => {
                            snap_pending = None;
                            let queued = post_snap.take();
                            let Ok(snap) = res else {
                                break;
                            };
                            match snap {
                                ClientSnapshot::Requested { seq, grid, data } => {
                                    if frame::write_parts_async(&mut wr, frame::SNAPSHOT_RESP, &[&seq.to_be_bytes(), &grid, &data]).await.is_err() {
                                        break;
                                    }
                                    if let Some(queue) = queued {
                                        if queue.lagged {
                                            let h = Arc::clone(&sh.handle);
                                            snap_pending = Some(tokio::task::spawn_blocking(move || {
                                                ClientSnapshot::Resync(h.snapshot_and_subscribe(mirror_resync_lines))
                                            }));
                                        } else {
                                            let mut failed = false;
                                            for chunk in queue.chunks {
                                                if write_frame(&mut wr, frame::OUTPUT, &chunk).await.is_err() {
                                                    failed = true;
                                                    break;
                                                }
                                            }
                                            if failed {
                                                break;
                                            }
                                        }
                                    }
                                }
                                ClientSnapshot::RequestedResync { seq, grid, mirror_data, resp_data, output } => {
                                    out = output;
                                    if frame::write_parts_async(&mut wr, frame::SNAPSHOT, &[&grid, &mirror_data]).await.is_err() {
                                        break;
                                    }
                                    if frame::write_parts_async(&mut wr, frame::SNAPSHOT_RESP, &[&seq.to_be_bytes(), &grid, &resp_data]).await.is_err() {
                                        break;
                                    }
                                }
                                ClientSnapshot::Resync(snap) => {
                                    out = snap.output;
                                    let grid = frame::grid(snap.cols, snap.rows);
                                    if frame::write_parts_async(&mut wr, frame::SNAPSHOT, &[&grid, &snap.data]).await.is_err() {
                                        break;
                                    }
                                }
                            }
                        }
                        chunk = out.recv(), if snap_pending.is_none() || post_snap.is_some() => {
                            match (chunk, post_snap.as_mut()) {
                                (Ok(bytes), Some(queue)) => queue.push(bytes),
                                (Err(tokio::sync::broadcast::error::RecvError::Lagged(_)), Some(queue)) => {
                                    queue.mark_lagged();
                                }
                                (Ok(bytes), None) => {
                                    if write_frame(&mut wr, frame::OUTPUT, &bytes).await.is_err() {
                                        break;
                                    }
                                }
                                (Err(tokio::sync::broadcast::error::RecvError::Lagged(_)), None) => {
                                    // This client fell behind: repair its mirror
                                    // with a shallow resync off the executor.
                                    let h = Arc::clone(&sh.handle);
                                    snap_pending = Some(tokio::task::spawn_blocking(move || {
                                        ClientSnapshot::Resync(h.snapshot_and_subscribe(mirror_resync_lines))
                                    }));
                                }
                                (Err(tokio::sync::broadcast::error::RecvError::Closed), _) => break,
                            }
                        }
                        Some(ack) = ack_rx.recv() => {
                            let payload = serde_json::to_vec(&ack).unwrap_or_default();
                            if write_frame(&mut wr, frame::INPUT_ACK, &payload).await.is_err() {
                                break;
                            }
                        }
                        code = wait_exit(&mut exit_rx), if !exit_sent && snap_pending.is_none() => {
                            // The child can exit after consuming input but before
                            // input_loop resumes to enqueue its ACK. A queue barrier
                            // covers all input already accepted by client_reader;
                            // draining only ready ACKs can report a delivered write
                            // as lost. Share the existing final-drain deadline: a
                            // stuck writer must not hold up EXITED indefinitely.
                            let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
                            let (settled, settlement) = oneshot::channel();
                            if in_tx.send(InputRequest::Barrier(settled)).is_ok() {
                                let _ = tokio::time::timeout_at(deadline, settlement).await;
                            }
                            // Final output first: wait (bounded — a grandchild may keep
                            // the tty open) for the reader to drain, then forward what
                            // the receiver still holds, then the exit itself.
                            let mut done = sh.handle.output_closed();
                            let _ = tokio::time::timeout_at(deadline, done.wait_for(|d| *d)).await;
                            let mut failed = false;
                            loop {
                                match out.try_recv() {
                                    Ok(bytes) => {
                                        if write_frame(&mut wr, frame::OUTPUT, &bytes).await.is_err() {
                                            failed = true;
                                            break;
                                        }
                                    }
                                    Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => continue,
                                    Err(_) => break,
                                }
                            }
                            // Acks for input the child consumed before exiting go out
                            // before the exit too: the client fails a still-pending write
                            // on EXITED, which reported delivered input as lost.
                            while let Ok(ack) = ack_rx.try_recv() {
                                let payload = serde_json::to_vec(&ack).unwrap_or_default();
                                if write_frame(&mut wr, frame::INPUT_ACK, &payload).await.is_err() {
                                    failed = true;
                                    break;
                                }
                            }
                            if failed {
                                break;
                            }
                            let payload = serde_json::json!({ "code": code }).to_string();
                            if write_frame(&mut wr, frame::EXITED, payload.as_bytes()).await.is_err() {
                                break;
                            }
                            exit_sent = true;
                            sh.wake.notify_one();
                        }
            }
        }
    }
    // Whatever ended this connection — a kick, OR a write that failed because
    // the client already hung up — drain the control frames it sent first (a
    // KILL / RELEASE racing the end) until it hangs up. Aborting the reader
    // straight away lost them: a daemon dropping its handle (KILL + RELEASE,
    // then close) while we were writing output or the EXITED frame got EPIPE
    // here, and the unread KILL left the child running (the holder lingering
    // for the orphan TTL) or the unread RELEASE kept an exited holder around
    // for the exit linger. Only control frames count from here on (input
    // belongs to no one now). Bounded: a client that hung up is at EOF at
    // once, a superseded daemon closes on SUPERSEDED, a terminate() client
    // within 300 ms.
    superseded.store(true, Ordering::SeqCst);
    if let Some(task) = snap_pending.take() {
        task.abort();
    }
    input_task.abort();
    let _ = wr.shutdown().await;
    let _ = tokio::time::timeout(CLIENT_DRAIN, &mut reader_task).await;
    reader_task.abort();
    sh.release_claim(gen);
}

enum ControlOp {
    Resize(u16, u16),
    HistoryCap(usize),
    Snapshot { seq: u32, lines: usize },
}

/// Inbound frames of the current client.
async fn client_reader(
    mut rd: tokio::net::unix::OwnedReadHalf,
    sh: Arc<Shared>,
    in_tx: mpsc::UnboundedSender<InputRequest>,
    ctrl_tx: std::sync::mpsc::Sender<ControlOp>,
    eof_tx: oneshot::Sender<()>,
    superseded: Arc<AtomicBool>,
) {
    loop {
        let frame = frame::read_async(&mut rd).await;
        if superseded.load(Ordering::SeqCst) {
            // Replaced by a newer client: only the frozen control frames
            // still count (input / resizes belong to the new client).
            match frame {
                Ok((kind, _)) => {
                    control_frame(&sh, kind);
                    continue;
                }
                Err(_) => break,
            }
        }
        match frame {
            Ok((frame::INPUT, payload)) if payload.len() >= 8 => {
                let mut seq = [0u8; 8];
                seq.copy_from_slice(&payload[..8]);
                if in_tx
                    .send(InputRequest::Write(
                        u64::from_be_bytes(seq),
                        payload[8..].to_vec(),
                    ))
                    .is_err()
                {
                    break;
                }
            }
            Ok((frame::RESIZE, payload)) => {
                if let Some((cols, rows, _)) = frame::parse_grid(&payload) {
                    let _ = ctrl_tx.send(ControlOp::Resize(cols, rows));
                }
            }
            Ok((frame::HISTORY_CAP, payload)) if payload.len() >= 4 => {
                let lines = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
                let _ = ctrl_tx.send(ControlOp::HistoryCap(lines as usize));
            }
            Ok((frame::SNAPSHOT_REQ, payload)) if payload.len() >= 8 => {
                let seq = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
                let lines = u32::from_be_bytes([payload[4], payload[5], payload[6], payload[7]]);
                let _ = ctrl_tx.send(ControlOp::Snapshot {
                    seq,
                    lines: lines as usize,
                });
            }
            // KILL / RELEASE; unknown kinds are ignored (forward compatibility).
            Ok((kind, _)) => control_frame(&sh, kind),
            Err(_) => break,
        }
    }
    let _ = eof_tx.send(());
}

/// Handle a frozen control frame (anything else is ignored).
fn control_frame(sh: &Shared, kind: u8) {
    match kind {
        frame::KILL => {
            let _ = sh.handle.kill();
        }
        frame::RELEASE => {
            sh.released.store(true, Ordering::SeqCst);
            sh.wake.notify_one();
        }
        _ => {}
    }
}

/// A client of a different protocol major: honour only KILL / RELEASE.
async fn frozen_only(mut rd: tokio::net::unix::OwnedReadHalf, sh: &Shared) {
    while let Ok((kind, _)) = frame::read_async(&mut rd).await {
        control_frame(sh, kind);
    }
}

enum InputRequest {
    Write(u64, Vec<u8>),
    Barrier(oneshot::Sender<()>),
}

/// Write the client's input to the PTY in order, acknowledging each job once
/// it reached the tty (the daemon-side writer thread waits for that, keeping
/// the old "delivered" semantics of a local write).
async fn input_loop(
    handle: Arc<PtyHandle>,
    mut rx: mpsc::UnboundedReceiver<InputRequest>,
    acks: mpsc::UnboundedSender<InputAck>,
) {
    while let Some(request) = rx.recv().await {
        let (seq, data) = match request {
            InputRequest::Write(seq, data) => (seq, data),
            InputRequest::Barrier(settled) => {
                let _ = settled.send(());
                continue;
            }
        };
        let res = handle.write_async(&data, Duration::from_secs(120)).await;
        let ack = InputAck {
            seq,
            error: res.err().map(|e| e.to_string()),
            closed: handle.has_exited(),
        };
        if acks.send(ack).is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn deep_snapshot_forwards_queued_bytes_up_to_the_boundary() {
        let (source, mut viewer) = tokio::net::UnixStream::pair().unwrap();
        let (_, mut writer) = source.into_split();
        let (tx, mut out) = tokio::sync::broadcast::channel(16);
        tx.send(Bytes::from_static(b"old-a")).unwrap();
        tx.send(Bytes::from_static(b"old-b")).unwrap();
        let pending = out.len();
        tx.send(Bytes::from_static(b"new")).unwrap();

        assert!(forward_snapshot_prefix(&mut writer, &mut out, pending)
            .await
            .unwrap());
        for expected in [b"old-a", b"old-b"] {
            let (kind, body) = frame::read_async(&mut viewer).await.unwrap();
            assert_eq!(kind, frame::OUTPUT);
            assert_eq!(&body, expected);
        }
        assert_eq!(out.try_recv().unwrap(), Bytes::from_static(b"new"));
    }

    /// Deliver to a real PTY, but hold the writer's completion until the test
    /// releases it. This forces the child-exit / input-ack scheduling race.
    struct DelayedCompletion {
        input: crate::InputQueue,
        release: std::sync::mpsc::Receiver<()>,
        fail: bool,
    }

    impl Write for DelayedCompletion {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            let result = self.input.send_blocking(data);
            let _ = self.release.recv();
            if self.fail {
                return Err(std::io::Error::other("controlled tty write failure"));
            }
            result.map(|()| data.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    async fn exiting_client(
        fail: bool,
    ) -> (
        tokio::net::UnixStream,
        Arc<Shared>,
        std::sync::mpsc::SyncSender<()>,
        tokio::task::JoinHandle<()>,
    ) {
        let mut handle = PtyHandle::spawn(&CommandSpec {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), "read line; exit 0".into()],
            cwd: Some("/tmp".into()),
            env: vec![],
        })
        .unwrap();
        let (release, gate) = std::sync::mpsc::sync_channel(1);
        handle.input_tx = crate::spawn_writer(
            Box::new(DelayedCompletion {
                input: handle.input_tx.clone(),
                release: gate,
                fail,
            }),
            Arc::clone(&handle.mirror.echo),
        );
        let sh = Arc::new(Shared {
            handle: Arc::new(handle),
            socket: PathBuf::new(),
            holder_pid: std::process::id(),
            started_at_ms: 0,
            meta: serde_json::Value::Null,
            released: AtomicBool::new(false),
            gen: AtomicU64::new(0),
            kick: watch::channel(0).0,
            active: Mutex::new(None),
            last_client: Mutex::new(Instant::now()),
            exited_at: Mutex::new(None),
            wake: Notify::new(),
            orphan_ttl: DEFAULT_ORPHAN_TTL,
            exit_linger: DEFAULT_EXIT_LINGER,
        });
        let (mut client, server) = tokio::net::UnixStream::pair().unwrap();
        let task = tokio::spawn(serve_client(server, Arc::clone(&sh)));
        write_frame(
            &mut client,
            frame::HELLO,
            &serde_json::to_vec(&Hello::ours()).unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(
            frame::read_async(&mut client).await.unwrap().0,
            frame::HELLO_ACK
        );
        assert_eq!(
            frame::read_async(&mut client).await.unwrap().0,
            frame::SNAPSHOT
        );
        let mut input = 7u64.to_be_bytes().to_vec();
        input.extend_from_slice(b"exit\n");
        write_frame(&mut client, frame::INPUT, &input)
            .await
            .unwrap();
        // Actual child exit proves that the held write already reached the tty.
        let mut exit = sh.handle.on_exit();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), wait_exit(&mut exit))
                .await
                .unwrap(),
            0
        );
        (client, sh, release, task)
    }

    async fn next_non_output(client: &mut tokio::net::UnixStream) -> (u8, Vec<u8>) {
        loop {
            let message = frame::read_async(client).await.unwrap();
            if message.0 != frame::OUTPUT {
                return message;
            }
        }
    }

    #[tokio::test]
    async fn delivered_input_is_acknowledged_before_child_exit() {
        let (mut client, _sh, release, task) = exiting_client(false).await;
        // The completion is deliberately withheld, not a slow real process.
        // EXITED here would make the daemon fail successfully delivered input.
        let (kind, payload) = {
            let next = next_non_output(&mut client);
            tokio::pin!(next);
            assert!(
                tokio::time::timeout(Duration::from_millis(100), &mut next)
                    .await
                    .is_err(),
                "EXITED overtook the input completion"
            );
            release.send(()).unwrap();
            tokio::time::timeout(Duration::from_secs(5), next)
                .await
                .unwrap()
        };
        assert_eq!(kind, frame::INPUT_ACK);
        let ack: InputAck = serde_json::from_slice(&payload).unwrap();
        assert_eq!(ack.seq, 7);
        assert!(
            ack.error.is_none(),
            "delivered input failed: {:?}",
            ack.error
        );
        assert_eq!(next_non_output(&mut client).await.0, frame::EXITED);
        drop(client);
        tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn failed_input_is_not_acknowledged_as_delivered_on_exit() {
        let (mut client, _sh, release, task) = exiting_client(true).await;
        release.send(()).unwrap();
        let (kind, payload) =
            tokio::time::timeout(Duration::from_secs(5), next_non_output(&mut client))
                .await
                .unwrap();
        assert_eq!(kind, frame::INPUT_ACK);
        let ack: InputAck = serde_json::from_slice(&payload).unwrap();
        assert_eq!(ack.seq, 7);
        assert!(ack
            .error
            .as_deref()
            .unwrap()
            .contains("controlled tty write failure"));
        assert!(ack.closed);
        assert_eq!(next_non_output(&mut client).await.0, frame::EXITED);
        drop(client);
        tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn stuck_input_does_not_block_exit_or_gain_a_success_ack() {
        let (mut client, _sh, _release, task) = exiting_client(false).await;
        let (kind, _) = tokio::time::timeout(Duration::from_secs(2), next_non_output(&mut client))
            .await
            .expect("input settlement exceeded the final-drain bound");
        assert_eq!(kind, frame::EXITED, "unsettled input must not gain an ACK");
        drop(client);
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn disconnected_client_does_not_leave_exit_waiting_for_input() {
        let (client, _sh, _release, task) = exiting_client(false).await;
        drop(client);
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("disconnected holder waited indefinitely for input")
            .unwrap();
    }

    #[test]
    fn frame_round_trip_and_size_guard() {
        let enc = frame::encode(frame::OUTPUT, b"hello");
        let (kind, payload) = frame::read_sync(&mut &enc[..]).unwrap();
        assert_eq!(kind, frame::OUTPUT);
        assert_eq!(payload, b"hello");
        let mut huge = vec![frame::OUTPUT];
        huge.extend_from_slice(&((frame::MAX_FRAME as u32) + 1).to_be_bytes());
        assert!(frame::read_sync(&mut &huge[..]).is_err());
        let (c, r, rest) = frame::parse_grid(&[0, 120, 0, 40, 9]).unwrap();
        assert_eq!((c, r, rest), (120, 40, &[9u8][..]));
        assert_eq!(frame::grid(120, 40), [0, 120, 0, 40]);
    }

    #[test]
    fn socket_dir_falls_back_when_the_data_dir_is_too_long() {
        let launcher = HolderLauncher::new("/bin/false", vec![]);
        let short = HolderConfig::for_data_dir(Path::new("/tmp/otto"), launcher.clone()).unwrap();
        assert_eq!(short.dir, Path::new("/tmp/otto/pty-holders"));
        let long = format!("/tmp/{}", "x".repeat(120));
        if let Some(cfg) = HolderConfig::for_data_dir(Path::new(&long), launcher) {
            assert!(cfg.dir.starts_with(std::env::temp_dir()));
            assert!(socket_path_fits(&cfg.dir));
        }
        let p = short.new_socket_path();
        assert!(p.as_os_str().len() <= MAX_SOCKET_PATH);
        assert_ne!(p, short.new_socket_path(), "socket names are unique");
    }

    /// Holder info stays readable by an older/newer peer: unknown fields are
    /// ignored and missing optional ones default (the version handshake).
    #[test]
    fn holder_info_is_forward_and_backward_compatible() {
        let newer = serde_json::json!({
            "proto_major": 1, "proto_minor": 7, "holder_pid": 42, "cols": 80, "rows": 24,
            "some_future_field": {"x": 1}
        });
        let info: HolderInfo = serde_json::from_value(newer).unwrap();
        assert_eq!(info.proto_major, 1);
        assert_eq!(info.child_pid, None);
        assert_eq!(info.exited, None);
        assert!(info.meta.is_null());
    }

    #[test]
    fn control_op_coalesces_consecutive_resizes_and_preserves_barriers() {
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(ControlOp::Resize(150, 40)).unwrap();
        tx.send(ControlOp::Resize(140, 40)).unwrap();
        tx.send(ControlOp::Resize(120, 40)).unwrap();
        tx.send(ControlOp::Snapshot {
            seq: 1,
            lines: 4000,
        })
        .unwrap();
        tx.send(ControlOp::Resize(110, 40)).unwrap();
        tx.send(ControlOp::Resize(100, 40)).unwrap();
        tx.send(ControlOp::HistoryCap(1000)).unwrap();
        tx.send(ControlOp::Resize(90, 30)).unwrap();
        drop(tx);

        let mut carry = None;
        let mut drained = Vec::new();
        while let Some(op) = recv_coalesced_control_op(&rx, &mut carry) {
            drained.push(op);
        }
        assert_eq!(drained.len(), 5);
        assert!(matches!(drained[0], ControlOp::Resize(120, 40)));
        assert!(matches!(
            drained[1],
            ControlOp::Snapshot {
                seq: 1,
                lines: 4000
            }
        ));
        assert!(matches!(drained[2], ControlOp::Resize(100, 40)));
        assert!(matches!(drained[3], ControlOp::HistoryCap(1000)));
        assert!(matches!(drained[4], ControlOp::Resize(90, 30)));
    }

    #[test]
    fn perf_guard_coalesced_resize_15_to_1() {
        let (tx, rx) = std::sync::mpsc::channel();
        for i in 0..15u16 {
            tx.send(ControlOp::Resize(80 + i * 4, 24 + (i % 5)))
                .unwrap();
        }
        drop(tx);

        let mut carry = None;
        let mut applied = Vec::new();
        while let Some(op) = recv_coalesced_control_op(&rx, &mut carry) {
            applied.push(op);
        }
        assert_eq!(
            applied.len(),
            1,
            "15 back-to-back resizes must coalesce into 1 applied resize"
        );
        assert!(matches!(applied[0], ControlOp::Resize(136, 28)));
    }

    #[tokio::test]
    async fn snapshot_request_drains_live_output_without_duplicating_snapshot() {
        let handle = PtyHandle::spawn(&CommandSpec {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                "i=1; while [ $i -le 30 ]; do printf 'PRE_%02d\\n' $i; i=$((i+1)); done; \
                 printf 'READY\\n'; read x; \
                 j=1; while [ $j -le 400 ]; do printf 'BURST_%04d\\n' $j; j=$((j+1)); done; \
                 printf 'AFTER_DONE\\n'; sleep 2"
                    .into(),
            ],
            cwd: Some("/tmp".into()),
            env: vec![],
        })
        .unwrap();
        let sh = Arc::new(Shared {
            handle: Arc::new(handle),
            socket: PathBuf::new(),
            holder_pid: std::process::id(),
            started_at_ms: 0,
            meta: serde_json::Value::Null,
            released: AtomicBool::new(false),
            gen: AtomicU64::new(0),
            kick: watch::channel(0).0,
            active: Mutex::new(None),
            last_client: Mutex::new(Instant::now()),
            exited_at: Mutex::new(None),
            wake: Notify::new(),
            orphan_ttl: DEFAULT_ORPHAN_TTL,
            exit_linger: DEFAULT_EXIT_LINGER,
        });
        let (mut client, server) = tokio::net::UnixStream::pair().unwrap();
        let task = tokio::spawn(serve_client(server, Arc::clone(&sh)));
        write_frame(
            &mut client,
            frame::HELLO,
            &serde_json::to_vec(&Hello::ours()).unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(
            frame::read_async(&mut client).await.unwrap().0,
            frame::HELLO_ACK
        );
        assert_eq!(
            frame::read_async(&mut client).await.unwrap().0,
            frame::SNAPSHOT
        );

        // Wait until READY is on screen.
        let deadline = Instant::now() + Duration::from_secs(5);
        while !sh.handle.screen_rows().iter().any(|r| r.contains("READY")) {
            assert!(Instant::now() < deadline, "READY never arrived");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // Trigger burst AND request a deep snapshot concurrently.
        let mut input = 1u64.to_be_bytes().to_vec();
        input.extend_from_slice(b"go\n");
        write_frame(&mut client, frame::INPUT, &input)
            .await
            .unwrap();
        let mut req = [0u8; 8];
        req[..4].copy_from_slice(&42u32.to_be_bytes());
        req[4..].copy_from_slice(&(EMULATOR_SCROLLBACK_LINES as u32).to_be_bytes());
        write_frame(&mut client, frame::SNAPSHOT_REQ, &req)
            .await
            .unwrap();

        let mut got_resp = false;
        let mut extra_snapshots = 0usize;
        let mut combined = String::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !(got_resp && combined.contains("AFTER_DONE")) {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for resp+burst"
            );
            let (kind, payload) =
                tokio::time::timeout(Duration::from_secs(2), frame::read_async(&mut client))
                    .await
                    .unwrap()
                    .unwrap();
            match kind {
                frame::SNAPSHOT => extra_snapshots += 1,
                frame::SNAPSHOT_RESP => {
                    let seq = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
                    assert_eq!(seq, 42);
                    got_resp = true;
                    combined.push_str(&String::from_utf8_lossy(&payload[8..]));
                }
                frame::OUTPUT => combined.push_str(&String::from_utf8_lossy(&payload)),
                _ => {}
            }
        }
        assert!(got_resp);
        assert_eq!(
            extra_snapshots, 0,
            "requested snapshot under burst must not emit a duplicate SNAPSHOT frame"
        );
        assert!(combined.contains("PRE_01"));
        assert!(combined.contains("AFTER_DONE"));
        let _ = sh.handle.kill();
        drop(client);
        let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
    }

    #[tokio::test]
    async fn write_parts_rejects_oversized_frame_and_excess_parts_without_panicking() {
        let mut sink = Vec::new();
        let four: [&[u8]; 4] = [b"a", b"b", b"c", b"d"];
        assert_eq!(
            frame::write_parts_sync(&mut sink, frame::OUTPUT, &four)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            frame::write_parts_async(&mut sink, frame::OUTPUT, &four)
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        let half = vec![0u8; (frame::MAX_FRAME / 2) + 1];
        assert_eq!(
            frame::write_parts_sync(&mut sink, frame::OUTPUT, &[&half, &half])
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(
            frame::write_parts_async(&mut sink, frame::OUTPUT, &[&half, &half])
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }
}
