//! Daemon-side spawn, attach, and reconnect client for detached `runtime-holder` processes.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::OwnedReadHalf;
use tokio::net::UnixStream;
use tokio::process::Command;
use tokio::sync::{mpsc, watch};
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

/// Handle to an attached `runtime-holder` Unix domain socket.
pub struct HolderClient {
    cmd_tx: mpsc::UnboundedSender<ClientCmd>,
    cp_tx: watch::Sender<Option<HolderCheckpoint>>,
    writer_task: JoinHandle<()>,
    socket_path: PathBuf,
    stdin_acks: Option<watch::Receiver<Option<(u64, bool)>>>,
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
        let mut receipts = self.stdin_acks.clone()?;
        let id = self.next_stdin_id.fetch_add(1, Ordering::Relaxed);
        self.cmd_tx
            .send(ClientCmd::StdinConfirmed { id, line })
            .ok()?;
        Some(async move {
            receipts
                .wait_for(|ack| ack.is_some_and(|(got, _)| got >= id))
                .await
                .is_ok_and(|ack| *ack == Some((id, true)))
        })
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
    let mut stdin = holder.stdin.take().expect("piped holder stdin");
    let stdout = holder.stdout.take().expect("piped holder stdout");
    let mut stderr = holder.stderr.take().expect("piped holder stderr");

    let payload = serde_json::to_vec(spec)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
    stdin.write_all(&payload).await?;
    drop(stdin);

    let ready = tokio::time::timeout(STARTUP_TIMEOUT, read_ready_line(stdout, &mut stderr))
        .await
        .map_err(|_| {
            io::Error::new(io::ErrorKind::TimedOut, "runtime-holder startup timed out")
        })??;

    // Reap the holder process asynchronously if it ever exits during our lifetime;
    // dropping the JoinHandle on daemon exit leaves the holder running (`kill_on_drop(false)`).
    tokio::spawn(async move {
        let _ = holder.wait().await;
    });

    let adopted = adopt_socket_inner(socket_path, true).await?;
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
    });

    let (ev_tx, ev_rx) = mpsc::channel::<HolderEvent>(EVENT_CHANNEL_DEPTH);
    let (initial_for_stream, returned_replay) = if inline_initial_replay {
        ((replay_lines, exited.clone()), Vec::new())
    } else {
        ((Vec::new(), None), replay_lines)
    };
    let (ack_tx, ack_rx) = watch::channel(None);
    tokio::spawn(stream_holder_events(
        reader,
        ev_tx,
        initial_for_stream,
        ack_tx,
    ));

    let client = HolderClient {
        cmd_tx,
        cp_tx,
        writer_task,
        socket_path: socket_path.to_path_buf(),
        stdin_acks: stdin_ack.then_some(ack_rx),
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
    ack_tx: watch::Sender<Option<(u64, bool)>>,
) {
    for entry in initial.0 {
        if ev_tx.send(HolderEvent::Line(entry)).await.is_err() {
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
                let _ = ev_tx.send(HolderEvent::Disconnected).await;
                return;
            }
            HolderFrame::StdinAck { id, written } => {
                ack_tx.send_replace(Some((id, written)));
            }
            HolderFrame::Hello { .. } | HolderFrame::ReplayDone => {}
        }
    }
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
