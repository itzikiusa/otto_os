//! Daemon-side spawn, attach, and reconnect client for detached `runtime-holder` processes.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::OwnedReadHalf;
use tokio::net::UnixStream;
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::holder::paths::HolderLauncher;
use crate::holder::protocol::{
    read_frame, read_tolerant_frame, write_frame, DaemonCheckpointFrame, DaemonFrame,
    HolderCheckpoint, HolderExitStatus, HolderFrame, HolderReady, HolderSignal, HolderSpawnSpec,
    SequencedLine, ERROR_PREFIX, HOLDER_ENV, PROTO_VERSION, READY_PREFIX,
};

const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const EVENT_CHANNEL_DEPTH: usize = 512;

/// Events streamed from an attached [`HolderClient`] to `AgentRuntime`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HolderEvent {
    Line(SequencedLine),
    Exited {
        code: Option<i32>,
        stderr_tail: String,
    },
    /// Socket closed without a child `Exit` (daemon detaching or superseded).
    Disconnected,
}

enum ClientCmd {
    Stdin(String),
    StdinConfirmed { id: u64, line: String },
    CloseStdin,
    Signal(HolderSignal),
    Detach(Box<HolderCheckpoint>),
    Shutdown { grace_ms: u64 },
}

type PendingStdinAcks = Arc<Mutex<HashMap<u64, oneshot::Sender<bool>>>>;

/// Handle to an attached `runtime-holder` Unix domain socket.
pub struct HolderClient {
    cmd_tx: mpsc::UnboundedSender<ClientCmd>,
    cp_tx: watch::Sender<Option<HolderCheckpoint>>,
    writer_task: JoinHandle<()>,
    socket_path: PathBuf,
    stdin_acks: Option<PendingStdinAcks>,
    next_stdin_id: AtomicU64,
}

impl HolderClient {
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    pub fn send_stdin(&self, line: String) -> bool {
        self.cmd_tx.send(ClientCmd::Stdin(line)).is_ok()
    }

    pub(crate) fn supports_stdin_confirmation(&self) -> bool {
        self.stdin_acks.is_some()
    }

    pub(crate) fn send_stdin_confirmed(
        &self,
        line: String,
    ) -> Option<impl std::future::Future<Output = bool> + use<>> {
        let pending = self.stdin_acks.as_ref()?.clone();
        let id = self.next_stdin_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, tx);
        if self
            .cmd_tx
            .send(ClientCmd::StdinConfirmed { id, line })
            .is_err()
        {
            pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            return None;
        }
        Some(async move { rx.await.unwrap_or(false) })
    }

    pub fn close_stdin(&self) {
        let _ = self.cmd_tx.send(ClientCmd::CloseStdin);
    }

    pub fn signal(&self, sig: HolderSignal) {
        let _ = self.cmd_tx.send(ClientCmd::Signal(sig));
    }

    /// Coalesced O(1) checkpoint update; latest state wins without queuing.
    pub fn update_checkpoint(&self, checkpoint: HolderCheckpoint) {
        self.cp_tx.send_replace(Some(checkpoint));
    }

    #[cfg(test)]
    pub(crate) fn for_test() -> (Self, watch::Receiver<Option<HolderCheckpoint>>) {
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<ClientCmd>();
        let (cp_tx, cp_rx) = watch::channel::<Option<HolderCheckpoint>>(None);
        let writer_task = tokio::spawn(async move { while cmd_rx.recv().await.is_some() {} });
        (
            Self {
                cmd_tx,
                cp_tx,
                writer_task,
                socket_path: PathBuf::from("/tmp/otto-holder-test.sock"),
                stdin_acks: None,
                next_stdin_id: AtomicU64::new(0),
            },
            cp_rx,
        )
    }

    /// Flush the final checkpoint + `DETACH` so the holder and child remain
    /// alive across `ottod` restart.
    pub async fn detach_with_checkpoint(self, checkpoint: HolderCheckpoint) {
        let _ = self.cmd_tx.send(ClientCmd::Detach(Box::new(checkpoint)));
        let _ = tokio::time::timeout(Duration::from_millis(1500), self.writer_task).await;
    }

    /// Explicitly terminate the held child + holder and unlink its socket.
    pub fn shutdown_fire_and_forget(&self, grace: Duration) {
        let grace_ms = u64::try_from(grace.as_millis()).unwrap_or(5_000);
        let _ = self.cmd_tx.send(ClientCmd::Shutdown { grace_ms });
    }

    /// Explicitly terminate the held child + holder and wait for command flush.
    pub async fn shutdown(self, grace: Duration) {
        let grace_ms = u64::try_from(grace.as_millis()).unwrap_or(5_000);
        let _ = self.cmd_tx.send(ClientCmd::Shutdown { grace_ms });
        let _ = tokio::time::timeout(Duration::from_millis(1500), self.writer_task).await;
    }
}

pub struct HeldChild {
    pub holder_pid: u32,
    pub child_pid: u32,
    pub client: HolderClient,
    pub events: mpsc::Receiver<HolderEvent>,
}

pub struct AdoptedHolder {
    pub socket_path: PathBuf,
    pub holder_pid: u32,
    pub child_pid: u32,
    pub checkpoint: HolderCheckpoint,
    pub exited: Option<HolderExitStatus>,
    pub replay_lines: Vec<SequencedLine>,
    pub client: HolderClient,
    pub events: mpsc::Receiver<HolderEvent>,
}

/// Spawn a detached `runtime-holder` process, wait for its `READY` line, and
/// attach a live [`HolderClient`].
pub async fn spawn_held(
    launcher: &HolderLauncher,
    socket_path: &Path,
    spec: &HolderSpawnSpec,
) -> io::Result<HeldChild> {
    spawn_held_with_timeout(launcher, socket_path, spec, STARTUP_TIMEOUT).await
}

async fn kill_and_reap_holder(mut child: tokio::process::Child, pid: Option<u32>) {
    if let Some(p) = pid.filter(|&p| p > 1 && p != std::process::id()) {
        // SAFETY: `runtime-holder` ran `setsid()` so `-pid` is its own process group.
        unsafe {
            let _ = libc::kill(-(p as libc::pid_t), libc::SIGKILL);
        }
    }
    let _ = child.kill().await;
    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
}

async fn spawn_held_with_timeout(
    launcher: &HolderLauncher,
    socket_path: &Path,
    spec: &HolderSpawnSpec,
    startup_timeout: Duration,
) -> io::Result<HeldChild> {
    if tokio::fs::symlink_metadata(socket_path).await.is_ok() {
        best_effort_shutdown_socket(socket_path).await;
        let _ = tokio::fs::remove_file(socket_path).await;
    }
    let mut cmd = Command::new(&launcher.program);
    cmd.args(&launcher.prefix_args)
        .arg("--socket")
        .arg(socket_path)
        .env(HOLDER_ENV, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(false);
    // SAFETY: `setsid()` places `runtime-holder` in a new session so signals to
    // `ottod`'s process group never propagate to the holder or its child CLI.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }

    let mut holder = cmd.spawn()?;
    let holder_os_pid = holder.id();
    let (Some(mut stdin), Some(stdout), Some(mut stderr)) = (
        holder.stdin.take(),
        holder.stdout.take(),
        holder.stderr.take(),
    ) else {
        kill_and_reap_holder(holder, holder_os_pid).await;
        return Err(io::Error::other("piped holder stdio unavailable"));
    };

    let payload = match serde_json::to_vec(spec) {
        Ok(p) => p,
        Err(e) => {
            kill_and_reap_holder(holder, holder_os_pid).await;
            return Err(io::Error::new(io::ErrorKind::InvalidInput, e.to_string()));
        }
    };
    if let Err(e) = stdin.write_all(&payload).await {
        drop(stdin);
        kill_and_reap_holder(holder, holder_os_pid).await;
        let _ = tokio::fs::remove_file(socket_path).await;
        return Err(e);
    }
    drop(stdin);

    let ready =
        match tokio::time::timeout(startup_timeout, read_ready_line(stdout, &mut stderr)).await {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => {
                kill_and_reap_holder(holder, holder_os_pid).await;
                let _ = tokio::fs::remove_file(socket_path).await;
                return Err(e);
            }
            Err(_) => {
                kill_and_reap_holder(holder, holder_os_pid).await;
                let _ = tokio::fs::remove_file(socket_path).await;
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "runtime-holder startup timed out",
                ));
            }
        };

    let adopted = match adopt_socket_inner(socket_path, true).await {
        Ok(a) => a,
        Err(e) => {
            best_effort_shutdown_socket(socket_path).await;
            if ready.holder_pid > 1 && ready.holder_pid != std::process::id() {
                // SAFETY: `runtime-holder` ran `setsid()` so `-pid` is its own process group.
                unsafe {
                    let _ = libc::kill(-(ready.holder_pid as libc::pid_t), libc::SIGKILL);
                }
            }
            kill_and_reap_holder(holder, holder_os_pid).await;
            let _ = tokio::fs::remove_file(socket_path).await;
            return Err(e);
        }
    };

    // Reap the holder process asynchronously if it ever exits during our lifetime;
    // dropping the JoinHandle on daemon exit leaves the holder running (`kill_on_drop(false)`).
    tokio::spawn(async move {
        let _ = holder.wait().await;
    });

    Ok(HeldChild {
        holder_pid: ready.holder_pid,
        child_pid: adopted.child_pid.max(ready.child_pid),
        client: adopted.client,
        events: adopted.events,
    })
}

/// Best-effort teardown of an unadoptable `<sid>.sock` during boot recovery:
/// if a live `runtime-holder` is listening on `socket_path`, send `SHUTDOWN`
/// and (when its `HELLO` reports valid PIDs that remain alive) terminate the
/// orphaned child group + holder before the caller unlinks the socket file.
pub async fn best_effort_shutdown_socket(socket_path: &Path) {
    let Ok(Ok(stream)) =
        tokio::time::timeout(Duration::from_millis(500), UnixStream::connect(socket_path)).await
    else {
        return;
    };
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut buf = Vec::new();
    let _ = write_frame(
        &mut write_half,
        &DaemonFrame::Hello {
            proto_version: PROTO_VERSION,
        },
    )
    .await;
    let pids = match tokio::time::timeout(
        Duration::from_millis(300),
        read_frame::<_, serde_json::Value>(&mut reader, &mut buf),
    )
    .await
    {
        Ok(Ok(Some(v))) => {
            let hpid = v
                .get("holder_pid")
                .and_then(|x| x.as_u64())
                .and_then(|n| u32::try_from(n).ok());
            let cpid = v
                .get("child_pid")
                .and_then(|x| x.as_u64())
                .and_then(|n| u32::try_from(n).ok());
            Some((hpid, cpid))
        }
        _ => None,
    };
    // Snapshot `(pid, lstart)` BEFORE requesting shutdown so a fallback kill
    // after the grace window can never target a recycled PID.
    let before_cpid_lstart = match pids.and_then(|(_, c)| c) {
        Some(p) if p > 1 && p != std::process::id() => process_lstart(p).await.map(|s| (p, s)),
        _ => None,
    };
    let before_hpid_lstart = match pids.and_then(|(h, _)| h) {
        Some(p) if p > 1 && p != std::process::id() => process_lstart(p).await.map(|s| (p, s)),
        _ => None,
    };
    const SHUTDOWN_GRACE_MS: u64 = 500;
    let _ = write_frame(
        &mut write_half,
        &DaemonFrame::Shutdown {
            grace_ms: SHUTDOWN_GRACE_MS,
        },
    )
    .await;
    let _ = write_half.shutdown().await;
    if before_cpid_lstart.is_some() || before_hpid_lstart.is_some() {
        tokio::time::sleep(Duration::from_millis(SHUTDOWN_GRACE_MS + 150)).await;
        if let Some((cpid, expected)) = before_cpid_lstart {
            if process_lstart(cpid).await.as_deref() == Some(expected.as_str()) {
                crate::process::signal_group(cpid, libc::SIGKILL);
            }
        }
        if let Some((hpid, expected)) = before_hpid_lstart {
            if process_lstart(hpid).await.as_deref() == Some(expected.as_str()) {
                // SAFETY: verified identical `(pid, lstart)` to the connected holder.
                unsafe {
                    let _ = libc::kill(hpid as libc::pid_t, libc::SIGTERM);
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
                if process_lstart(hpid).await.as_deref() == Some(expected.as_str()) {
                    unsafe {
                        let _ = libc::kill(hpid as libc::pid_t, libc::SIGKILL);
                    }
                }
            }
        }
    }
}

/// Query a process's `lstart` via `ps` so PID-reuse checks match `descendants.rs`.
async fn process_lstart(pid: u32) -> Option<String> {
    let mut cmd = tokio::process::Command::new("ps");
    cmd.args(["-o", "lstart=", "-p", &pid.to_string()])
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(2), cmd.output())
        .await
        .ok()?
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// Attach to an existing `runtime-holder` socket during daemon boot recovery.
pub async fn adopt_socket(socket_path: &Path) -> io::Result<AdoptedHolder> {
    adopt_socket_inner(socket_path, false).await
}

async fn adopt_socket_inner(
    socket_path: &Path,
    inline_initial_replay: bool,
) -> io::Result<AdoptedHolder> {
    let stream = tokio::time::timeout(CONNECT_TIMEOUT, UnixStream::connect(socket_path))
        .await
        .map_err(|_| {
            io::Error::new(io::ErrorKind::TimedOut, "connect holder socket timed out")
        })??;
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut buf = Vec::new();

    write_frame(
        &mut write_half,
        &DaemonFrame::Hello {
            proto_version: PROTO_VERSION,
        },
    )
    .await?;

    let (holder_pid, child_pid, checkpoint, exited, replay_lines, stdin_ack) =
        tokio::time::timeout(CONNECT_TIMEOUT, async {
            let hello = read_frame::<_, HolderFrame>(&mut reader, &mut buf)
                .await?
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::UnexpectedEof, "holder closed before HELLO")
                })?;
            let HolderFrame::Hello {
                proto_version,
                stdin_ack,
                holder_pid,
                child_pid,
                checkpoint,
                exited,
            } = hello
            else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unexpected initial frame from runtime holder",
                ));
            };
            if proto_version != PROTO_VERSION {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unsupported runtime holder protocol version {proto_version}"),
                ));
            }
            let cp = HolderCheckpoint::from_wire_value(checkpoint)?;
            let mut replay = Vec::new();
            loop {
                let maybe_frame = read_tolerant_frame::<_, HolderFrame>(&mut reader, &mut buf)
                    .await?
                    .ok_or_else(|| {
                        io::Error::new(io::ErrorKind::UnexpectedEof, "holder closed during replay")
                    })?;
                let Some(frame) = maybe_frame else {
                    continue;
                };
                match frame {
                    HolderFrame::ReplayLine { entry } => replay.push(entry),
                    HolderFrame::ReplayDone => break,
                    HolderFrame::Superseded => {
                        return Err(io::Error::new(
                            io::ErrorKind::ConnectionAborted,
                            "holder connection superseded during attach",
                        ));
                    }
                    _ => {}
                }
            }
            Ok::<_, io::Error>((holder_pid, child_pid, cp, exited, replay, stdin_ack))
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "holder handshake timed out"))??;

    let pending_acks: PendingStdinAcks = Arc::new(Mutex::new(HashMap::new()));
    let writer_acks = Arc::clone(&pending_acks);
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<ClientCmd>();
    let (cp_tx, mut cp_rx) = watch::channel::<Option<HolderCheckpoint>>(None);
    let writer_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(ClientCmd::Stdin(line)) => {
                            if write_frame(&mut write_half, &DaemonFrame::Stdin { line }).await.is_err() {
                                break;
                            }
                        }
                        Some(ClientCmd::StdinConfirmed { id, line }) => {
                            if write_frame(&mut write_half, &DaemonFrame::StdinConfirmed { id, line }).await.is_err() {
                                writer_acks.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                                break;
                            }
                        }
                        Some(ClientCmd::CloseStdin) => {
                            if write_frame(&mut write_half, &DaemonFrame::CloseStdin).await.is_err() {
                                break;
                            }
                        }
                        Some(ClientCmd::Signal(signal)) => {
                            if write_frame(&mut write_half, &DaemonFrame::Signal { signal }).await.is_err() {
                                break;
                            }
                        }
                        Some(ClientCmd::Detach(checkpoint)) => {
                            let _ = write_frame(
                                &mut write_half,
                                &DaemonCheckpointFrame::new(&checkpoint),
                            )
                            .await;
                            let _ = write_frame(&mut write_half, &DaemonFrame::Detach).await;
                            let _ = write_half.shutdown().await;
                            break;
                        }
                        Some(ClientCmd::Shutdown { grace_ms }) => {
                            let _ = write_frame(&mut write_half, &DaemonFrame::Shutdown { grace_ms }).await;
                            let _ = write_half.shutdown().await;
                            break;
                        }
                        None => break,
                    }
                }
                changed = cp_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let next_cp = cp_rx.borrow_and_update().clone();
                    if let Some(cp) = next_cp {
                        if write_frame(&mut write_half, &DaemonCheckpointFrame::new(&cp))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            }
        }
        writer_acks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    });

    let (ev_tx, ev_rx) = mpsc::channel::<HolderEvent>(EVENT_CHANNEL_DEPTH);
    let (initial_for_stream, returned_replay) = if inline_initial_replay {
        ((replay_lines, exited.clone()), Vec::new())
    } else {
        ((Vec::new(), None), replay_lines)
    };
    let reader_acks = Arc::clone(&pending_acks);
    tokio::spawn(stream_holder_events(
        reader,
        ev_tx,
        initial_for_stream,
        reader_acks,
    ));

    let client = HolderClient {
        cmd_tx,
        cp_tx,
        writer_task,
        socket_path: socket_path.to_path_buf(),
        stdin_acks: stdin_ack.then_some(pending_acks),
        next_stdin_id: AtomicU64::new(0),
    };
    Ok(AdoptedHolder {
        socket_path: socket_path.to_path_buf(),
        holder_pid,
        child_pid,
        checkpoint,
        exited,
        replay_lines: returned_replay,
        client,
        events: ev_rx,
    })
}

async fn stream_holder_events(
    mut reader: BufReader<OwnedReadHalf>,
    ev_tx: mpsc::Sender<HolderEvent>,
    initial: (Vec<SequencedLine>, Option<HolderExitStatus>),
    pending_acks: PendingStdinAcks,
) {
    for entry in initial.0 {
        if ev_tx.send(HolderEvent::Line(entry)).await.is_err() {
            pending_acks
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            return;
        }
    }
    if let Some(st) = initial.1 {
        let _ = ev_tx
            .send(HolderEvent::Exited {
                code: st.code,
                stderr_tail: st.stderr_tail,
            })
            .await;
        pending_acks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        return;
    }
    let mut exited = false;
    let mut buf = Vec::new();
    while let Ok(Some(maybe_frame)) =
        read_tolerant_frame::<_, HolderFrame>(&mut reader, &mut buf).await
    {
        let Some(frame) = maybe_frame else {
            continue;
        };
        match frame {
            HolderFrame::Line { entry } | HolderFrame::ReplayLine { entry } => {
                if ev_tx.send(HolderEvent::Line(entry)).await.is_err() {
                    pending_acks
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clear();
                    return;
                }
            }
            HolderFrame::Exit { status } => {
                // The final pipe receipt can be scheduled just after Exit.
                exited = true;
                let _ = ev_tx
                    .send(HolderEvent::Exited {
                        code: status.code,
                        stderr_tail: status.stderr_tail,
                    })
                    .await;
            }
            HolderFrame::Superseded => {
                pending_acks
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clear();
                let _ = ev_tx.send(HolderEvent::Disconnected).await;
                return;
            }
            HolderFrame::StdinAck { id, written } => {
                if let Some(tx) = pending_acks
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&id)
                {
                    let _ = tx.send(written);
                }
            }
            HolderFrame::Hello { .. } | HolderFrame::ReplayDone => {}
        }
    }
    pending_acks
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    if !exited {
        let _ = ev_tx.send(HolderEvent::Disconnected).await;
    }
}

async fn read_ready_line(
    stdout: tokio::process::ChildStdout,
    stderr: &mut tokio::process::ChildStderr,
) -> io::Result<HolderReady> {
    let mut lines = BufReader::new(stdout).lines();
    while let Some(line) = lines.next_line().await? {
        if let Some(rest) = line.strip_prefix(READY_PREFIX) {
            return serde_json::from_str(rest)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()));
        }
        if let Some(err) = line.strip_prefix(ERROR_PREFIX) {
            let kind = if err.starts_with("spawn child ") {
                io::ErrorKind::NotFound
            } else {
                io::ErrorKind::Other
            };
            return Err(io::Error::new(
                kind,
                format!("runtime-holder failed: {err}"),
            ));
        }
    }
    let mut err_buf = String::new();
    let _ = stderr.read_to_string(&mut err_buf).await;
    Err(io::Error::new(
        io::ErrorKind::UnexpectedEof,
        format!("runtime-holder exited before READY: {}", err_buf.trim()),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn concurrent_send_stdin_confirmed_both_resolve_true() {
        let pending: PendingStdinAcks = Arc::new(Mutex::new(HashMap::new()));
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<ClientCmd>();
        let (cp_tx, _cp_rx) = watch::channel::<Option<HolderCheckpoint>>(None);
        let ack_map = Arc::clone(&pending);
        let writer_task = tokio::spawn(async move {
            let mut ids = Vec::new();
            while let Some(cmd) = cmd_rx.recv().await {
                if let ClientCmd::StdinConfirmed { id, .. } = cmd {
                    ids.push(id);
                    if ids.len() == 2 {
                        // Ack out of order (id 1 before id 0) before either caller polls.
                        let mut m = ack_map.lock().unwrap();
                        if let Some(tx) = m.remove(&ids[1]) {
                            let _ = tx.send(true);
                        }
                        if let Some(tx) = m.remove(&ids[0]) {
                            let _ = tx.send(true);
                        }
                        break;
                    }
                }
            }
        });
        let client = HolderClient {
            cmd_tx,
            cp_tx,
            writer_task,
            socket_path: PathBuf::from("/tmp/test-conc-ack.sock"),
            stdin_acks: Some(pending),
            next_stdin_id: AtomicU64::new(0),
        };
        let f1 = client.send_stdin_confirmed("first".into()).unwrap();
        let f2 = client.send_stdin_confirmed("second".into()).unwrap();
        // Give writer_task a chance to ack both before either future is polled.
        tokio::task::yield_now().await;
        assert!(f1.await, "first confirmed stdin must resolve true");
        assert!(f2.await, "second confirmed stdin must resolve true");
    }

    #[tokio::test]
    async fn spawn_held_kills_holder_on_ready_timeout_and_missing_socket() {
        use crate::holder::protocol::HolderChildCommand;
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("holder.pid");
        let spec = HolderSpawnSpec {
            command: HolderChildCommand {
                program: "/usr/bin/true".into(),
                args: vec![],
                cwd: dir.path().to_string_lossy().into_owned(),
                env: vec![],
            },
            initial_checkpoint: serde_json::json!({}),
            exit_linger_ms: None,
            orphan_ttl_ms: None,
        };

        // 1. Stalled holder (records its own PID, never prints READY).
        let stall_sock = dir.path().join("stall.sock");
        let stall_launcher = HolderLauncher {
            program: PathBuf::from("/bin/sh"),
            prefix_args: vec![
                "-c".into(),
                format!("echo $$ > '{}'; sleep 30", pid_file.display()),
                "--".into(),
            ],
        };
        let err = match spawn_held_with_timeout(
            &stall_launcher,
            &stall_sock,
            &spec,
            Duration::from_millis(250),
        )
        .await
        {
            Ok(_) => panic!("stalling holder must time out"),
            Err(e) => e,
        };
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        if let Ok(pid_str) = std::fs::read_to_string(&pid_file) {
            if let Ok(pid) = pid_str.trim().parse::<i32>() {
                // SAFETY: signal 0 only checks process existence.
                assert_ne!(
                    unsafe { libc::kill(pid, 0) },
                    0,
                    "timed-out holder pid {pid} must be killed and reaped"
                );
            }
        }

        // 2. Holder prints READY with its own PID but never binds the socket.
        let pid_file2 = dir.path().join("holder2.pid");
        let nosock = dir.path().join("missing.sock");
        let nosock_launcher = HolderLauncher {
            program: PathBuf::from("/bin/sh"),
            prefix_args: vec![
                "-c".into(),
                format!(
                    "echo $$ > '{}'; printf '{READY_PREFIX}{{\"holder_pid\":%d,\"child_pid\":0}}\\n' $$; sleep 30",
                    pid_file2.display()
                ),
                "--".into(),
            ],
        };
        let err2 =
            match spawn_held_with_timeout(&nosock_launcher, &nosock, &spec, Duration::from_secs(2))
                .await
            {
                Ok(_) => panic!("holder without socket must fail"),
                Err(e) => e,
            };
        assert!(err2.kind() != io::ErrorKind::WouldBlock);
        if let Ok(pid_str) = std::fs::read_to_string(&pid_file2) {
            if let Ok(pid) = pid_str.trim().parse::<i32>() {
                assert_ne!(
                    unsafe { libc::kill(pid, 0) },
                    0,
                    "unadoptable holder pid {pid} must be killed and reaped"
                );
            }
        }
    }
}
