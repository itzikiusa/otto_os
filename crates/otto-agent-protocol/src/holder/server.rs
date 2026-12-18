//! Detached `runtime-holder` process server (`ottod runtime-holder --socket <path>`).
//!
//! Owns one structured-runtime child process in an independent session (`setsid`),
//! keeps its stdin pipe open across `ottod` restarts, buffers stdout/stderr in a
//! bounded 16 MiB [`LineRing`], and replays unacknowledged output on re-attach.

use std::io::Read;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::BufReader;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{UnixListener, UnixStream};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::holder::pipes::{
    redirect_stdio_to_devnull, spawn_child_pipes, terminate_child_group, ChildPipeEvent, StdinCmd,
};
use crate::holder::protocol::{
    checkpoint_acked_seq, read_frame, read_tolerant_frame, write_frame, DaemonFrame,
    HolderExitStatus, HolderFrame, HolderReady, HolderSignal, HolderSpawnSpec, LineRing,
    DEFAULT_EXIT_LINGER, DEFAULT_ORPHAN_TTL, ERROR_PREFIX, HOLDER_ENV, MAX_RING_BYTES,
    PROTO_VERSION, READY_PREFIX, SOCKET_WATCHDOG_INTERVAL,
};
use crate::process::signal_group;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// Bound the holder's live outbound client queue. A full queue is backpressure,
/// never a disconnect: the serve loop stops pulling child pipe events until the
/// writer drains (see [`next_pipe_wake`]), so the bounded pipe channel and then
/// the child's stdout pipe absorb the burst while the loop keeps serving client
/// frames (stdin, checkpoint, detach, a superseding reconnect).
const HOLDER_OUT_QUEUE_DEPTH: usize = 1024;

enum ClientIn {
    Ready {
        conn_id: u64,
        reader: BufReader<OwnedReadHalf>,
        writer: OwnedWriteHalf,
    },
    Frame {
        conn_id: u64,
        frame: DaemonFrame,
    },
    Disconnected {
        conn_id: u64,
    },
}

struct ActiveClient {
    id: u64,
    out_tx: mpsc::Sender<HolderFrame>,
    reader_task: JoinHandle<()>,
    writer_task: JoinHandle<()>,
}

impl ActiveClient {
    /// Best-effort, non-blocking send for the one frame sent to a client being
    /// replaced (`Superseded`); live output goes through a reserved permit.
    fn send(&self, frame: HolderFrame) -> bool {
        self.out_tx.try_send(frame).is_ok()
    }

    fn close(self) {
        self.reader_task.abort();
        drop(self.out_tx);
        drop(self.writer_task);
    }
}

/// What the serve loop's pipe branch woke for.
enum PipeWake {
    /// A child pipe event, with a slot already reserved in the active client's
    /// outbound queue (`None` when no client was attached).
    Event(ChildPipeEvent, Option<mpsc::OwnedPermit<HolderFrame>>),
    /// The active client's writer is gone (socket write failed / closed).
    ClientGone,
    /// Every child pipe sender dropped.
    Closed,
}

/// Await room in the active client's outbound queue BEFORE taking the next
/// child pipe event, so a full queue backpressures the pipe readers instead of
/// dropping the client (which `held_proc` would read as a transport failure and
/// fail a healthy turn). Both awaits are cancel-safe: losing the `select!` race
/// drops the reservation and leaves the event queued.
async fn next_pipe_wake(
    pipe_rx: &mut mpsc::Receiver<ChildPipeEvent>,
    out_tx: Option<mpsc::Sender<HolderFrame>>,
) -> PipeWake {
    let permit = match out_tx {
        Some(tx) => match tx.reserve_owned().await {
            Ok(permit) => Some(permit),
            Err(_) => return PipeWake::ClientGone,
        },
        None => None,
    };
    match pipe_rx.recv().await {
        Some(ev) => PipeWake::Event(ev, permit),
        None => PipeWake::Closed,
    }
}

/// CLI entry point shared by `ottod runtime-holder --socket <path>` and the
/// standalone `otto-runtime-holder --socket <path>` binary.
#[allow(clippy::disallowed_methods)]
pub fn run_from_args_and_stdin() -> i32 {
    let socket_path = match parse_socket_arg(std::env::args().skip(1)) {
        Ok(p) => p,
        Err(e) => {
            println!("{ERROR_PREFIX}{e}");
            let _ = std::io::Write::flush(&mut std::io::stdout());
            return 2;
        }
    };
    match run_holder_cli(&socket_path) {
        Ok(()) => 0,
        Err(e) => {
            println!("{ERROR_PREFIX}{e}");
            let _ = std::io::Write::flush(&mut std::io::stdout());
            1
        }
    }
}

fn parse_socket_arg(mut args: impl Iterator<Item = String>) -> Result<PathBuf, String> {
    while let Some(arg) = args.next() {
        if arg == "runtime-holder" {
            continue;
        }
        if arg == "--socket" {
            let val = args
                .next()
                .ok_or_else(|| "missing value after --socket".to_string())?;
            return Ok(PathBuf::from(val));
        }
        if let Some(val) = arg.strip_prefix("--socket=") {
            if val.is_empty() {
                return Err("empty --socket path".into());
            }
            return Ok(PathBuf::from(val));
        }
    }
    Err("missing required --socket <path> argument".into())
}

/// Temporarily applies a restrictive process umask and restores the prior mask
/// on drop so child processes spawned afterwards inherit the caller's umask.
struct UmaskGuard {
    prev: libc::mode_t,
}

impl UmaskGuard {
    fn set(mask: libc::mode_t) -> Self {
        // SAFETY: `umask` is always safe to call and returns the previous mask.
        let prev = unsafe { libc::umask(mask) };
        Self { prev }
    }
}

impl Drop for UmaskGuard {
    fn drop(&mut self) {
        // SAFETY: restores the process umask previously returned by `libc::umask`.
        unsafe {
            libc::umask(self.prev);
        }
    }
}

/// Read [`HolderSpawnSpec`] from stdin, bind `socket_path`, spawn the child,
/// emit `READY_PREFIX` on stdout, detach stdio, and serve reconnects.
#[allow(clippy::disallowed_methods)]
pub fn run_holder_cli(socket_path: &Path) -> Result<(), String> {
    if std::env::var_os(HOLDER_ENV).is_none() {
        return Err(format!("{HOLDER_ENV} must be set"));
    }
    // SAFETY: ignoring SIGPIPE lets broken UDS / child stdin writes surface as EPIPE.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }

    let mut raw_spec = String::new();
    std::io::stdin()
        .read_to_string(&mut raw_spec)
        .map_err(|e| format!("read holder spec from stdin: {e}"))?;
    let spec: HolderSpawnSpec =
        serde_json::from_str(&raw_spec).map_err(|e| format!("invalid holder spec json: {e}"))?;

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("build holder tokio runtime: {e}"))?;
    rt.block_on(serve_holder(socket_path, spec))
}

async fn serve_holder(socket_path: &Path, spec: HolderSpawnSpec) -> Result<(), String> {
    if tokio::fs::symlink_metadata(socket_path).await.is_ok() {
        if UnixStream::connect(socket_path).await.is_ok() {
            return Err(format!(
                "runtime holder socket already active: {}",
                socket_path.display()
            ));
        }
        let _ = tokio::fs::remove_file(socket_path).await;
    }
    // Restrict umask to 0077 only while creating the socket dir and binding the
    // UDS (closing the bind-to-chmod TOCTOU window), then restore it before
    // spawning the held agent so the child inherits the caller's normal umask.
    let (listener, bound_socket_id) = {
        let _umask = UmaskGuard::set(0o077);
        if let Some(parent) = socket_path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| format!("create holder socket dir {}: {e}", parent.display()))?;
            let _ =
                tokio::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700)).await;
        }
        let listener = UnixListener::bind(socket_path)
            .map_err(|e| format!("bind holder socket {}: {e}", socket_path.display()))?;
        tokio::fs::set_permissions(socket_path, std::fs::Permissions::from_mode(0o600))
            .await
            .map_err(|e| format!("chmod holder socket {}: {e}", socket_path.display()))?;
        let bound_socket_id = tokio::fs::symlink_metadata(socket_path)
            .await
            .ok()
            .map(|m| (m.dev(), m.ino()));
        (listener, bound_socket_id)
    };

    let mut cmd = Command::new(&spec.command.program);
    cmd.args(&spec.command.args)
        .current_dir(&spec.command.cwd)
        .envs(
            spec.command
                .env
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str())),
        )
        .env_remove(HOLDER_ENV)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(false);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let _ = tokio::fs::remove_file(socket_path).await;
            return Err(format!("spawn child {}: {e}", spec.command.program));
        }
    };

    let child_pid = child.id().unwrap_or(0);
    let child_stdin = child
        .stdin
        .take()
        .ok_or_else(|| "child stdin pipe unavailable".to_string())?;
    let child_stdout = child
        .stdout
        .take()
        .ok_or_else(|| "child stdout pipe unavailable".to_string())?;
    let child_stderr = child
        .stderr
        .take()
        .ok_or_else(|| "child stderr pipe unavailable".to_string())?;

    let ready = HolderReady {
        holder_pid: std::process::id(),
        child_pid,
    };
    let ready_json = serde_json::to_string(&ready).map_err(|e| e.to_string())?;
    println!("{READY_PREFIX}{ready_json}");
    let _ = std::io::Write::flush(&mut std::io::stdout());
    redirect_stdio_to_devnull();

    let (stdin_tx, mut pipe_rx, stderr_tail) =
        spawn_child_pipes(child, child_stdin, child_stdout, child_stderr);
    let mut stdin_tx = Some(stdin_tx);

    let linger_dur = spec
        .exit_linger_ms
        .map(Duration::from_millis)
        .unwrap_or(DEFAULT_EXIT_LINGER);
    let orphan_dur = spec
        .orphan_ttl_ms
        .map(Duration::from_millis)
        .unwrap_or(DEFAULT_ORPHAN_TTL);
    let watchdog_every = SOCKET_WATCHDOG_INTERVAL.min(orphan_dur.max(Duration::from_millis(50)));
    let mut watchdog_tick = tokio::time::interval(watchdog_every);
    watchdog_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    watchdog_tick.tick().await;

    let mut ring = LineRing::new(MAX_RING_BYTES);
    let mut checkpoint: serde_json::Value = spec.initial_checkpoint;
    let mut exited: Option<HolderExitStatus> = None;
    let mut active_client: Option<ActiveClient> = None;
    let mut next_conn_id: u64 = 1;
    let (client_in_tx, mut client_in_rx) = mpsc::unbounded_channel::<ClientIn>();
    let mut linger_deadline: Option<Instant> = None;
    let mut orphan_deadline: Option<Instant> = Some(Instant::now() + orphan_dur);
    let mut pipe_closed = false;

    loop {
        let linger_sleep = async {
            match linger_deadline {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending::<()>().await,
            }
        };
        let orphan_sleep = async {
            match orphan_deadline {
                Some(at) if active_client.is_none() => tokio::time::sleep_until(at).await,
                _ => std::future::pending::<()>().await,
            }
        };

        tokio::select! {
            accepted = listener.accept() => {
                if let Ok((stream, _)) = accepted {
                    let conn_id = next_conn_id;
                    next_conn_id += 1;
                    let tx = client_in_tx.clone();
                    tokio::spawn(async move {
                        let (read_half, write_half) = stream.into_split();
                        let mut reader = BufReader::new(read_half);
                        let mut buf = Vec::new();
                        let hello = tokio::time::timeout(
                            HANDSHAKE_TIMEOUT,
                            read_frame::<_, DaemonFrame>(&mut reader, &mut buf),
                        ).await;
                        if let Ok(Ok(Some(DaemonFrame::Hello { .. }))) = hello {
                            let _ = tx.send(ClientIn::Ready { conn_id, reader, writer: write_half });
                        }
                    });
                }
            }
            wake = next_pipe_wake(&mut pipe_rx, active_client.as_ref().map(|c| c.out_tx.clone())),
                if !pipe_closed =>
            {
                let (pipe_ev, permit) = match wake {
                    PipeWake::Event(ev, permit) => (ev, permit),
                    PipeWake::Closed => {
                        pipe_closed = true;
                        continue;
                    }
                    PipeWake::ClientGone => {
                        // Same as a reader-side disconnect; the ring keeps
                        // every unacked line for the next attach's replay.
                        if let Some(prev) = active_client.take() {
                            prev.close();
                        }
                        if exited.is_some() {
                            linger_deadline = Some(Instant::now() + linger_dur);
                            orphan_deadline = None;
                        } else {
                            orphan_deadline = Some(Instant::now() + orphan_dur);
                        }
                        continue;
                    }
                };
                match pipe_ev {
                    ChildPipeEvent::Line { stream, text } => {
                        let entry = ring.push_line(stream, text);
                        if let Some(permit) = permit {
                            permit.send(HolderFrame::Line { entry });
                        }
                    }
                    ChildPipeEvent::Overlong { stream, bytes } => {
                        let entry = ring.push_overlong(stream, bytes);
                        if let Some(permit) = permit {
                            permit.send(HolderFrame::Line { entry });
                        }
                    }
                    ChildPipeEvent::Exited { code } => {
                        let tail_str = {
                            let guard = stderr_tail.lock().unwrap_or_else(|e| e.into_inner());
                            String::from_utf8_lossy(&guard).into_owned()
                        };
                        let status = HolderExitStatus { code, stderr_tail: tail_str };
                        exited = Some(status.clone());
                        stdin_tx = None;
                        orphan_deadline = None;
                        if let Some(permit) = permit {
                            permit.send(HolderFrame::Exit { status });
                        } else {
                            linger_deadline = Some(Instant::now() + linger_dur);
                        }
                    }
                }
            }
            Some(cin) = client_in_rx.recv() => {
                match cin {
                    ClientIn::Ready { conn_id, mut reader, mut writer } => {
                        if let Some(prev) = active_client.take() {
                            let _ = prev.send(HolderFrame::Superseded);
                            prev.close();
                        }
                        linger_deadline = None;
                        orphan_deadline = None;
                        let (out_tx, mut out_rx) =
                            mpsc::channel::<HolderFrame>(HOLDER_OUT_QUEUE_DEPTH);
                        let hello = HolderFrame::Hello {
                            proto_version: PROTO_VERSION,
                            stdin_ack: true,
                            holder_pid: std::process::id(),
                            child_pid,
                            checkpoint: checkpoint.clone(),
                            exited: exited.clone(),
                        };
                        let initial_replay =
                            ring.replay_after(checkpoint_acked_seq(&checkpoint));

                        let writer_task = tokio::spawn(async move {
                            if write_frame(&mut writer, &hello).await.is_err() {
                                return;
                            }
                            for entry in initial_replay {
                                if write_frame(&mut writer, &HolderFrame::ReplayLine { entry })
                                    .await
                                    .is_err()
                                {
                                    return;
                                }
                            }
                            if write_frame(&mut writer, &HolderFrame::ReplayDone)
                                .await
                                .is_err()
                            {
                                return;
                            }
                            while let Some(frame) = out_rx.recv().await {
                                if write_frame(&mut writer, &frame).await.is_err() {
                                    break;
                                }
                            }
                        });
                        let in_tx = client_in_tx.clone();
                        let reader_task = tokio::spawn(async move {
                            let mut buf = Vec::new();
                            while let Ok(Some(maybe_frame)) =
                                read_tolerant_frame::<_, DaemonFrame>(&mut reader, &mut buf).await
                            {
                                let Some(frame) = maybe_frame else {
                                    continue;
                                };
                                if in_tx.send(ClientIn::Frame { conn_id, frame }).is_err() {
                                    return;
                                }
                            }
                            let _ = in_tx.send(ClientIn::Disconnected { conn_id });
                        });
                        active_client = Some(ActiveClient {
                            id: conn_id,
                            out_tx,
                            reader_task,
                            writer_task,
                        });
                    }
                    ClientIn::Frame { conn_id, frame } => {
                        if active_client.as_ref().map(|c| c.id) != Some(conn_id) {
                            continue;
                        }
                        match frame {
                            DaemonFrame::Hello { .. } => {}
                            DaemonFrame::Stdin { line } => {
                                if let Some(tx) = &stdin_tx {
                                    let _ = tx.send(StdinCmd::Write(crate::process::StdinWrite::new(line, None)));
                                }
                            }
                            DaemonFrame::StdinConfirmed { id, line } => {
                                let (reply, receipt) = tokio::sync::oneshot::channel();
                                if let Some(tx) = &stdin_tx {
                                    let write = crate::process::StdinWrite::new(line, Some(reply));
                                    let _ = tx.send(StdinCmd::Write(write));
                                } else {
                                    drop(reply);
                                }
                                if let Some(out) = active_client.as_ref().map(|c| c.out_tx.clone())
                                {
                                    tokio::spawn(async move {
                                        let written = receipt.await.unwrap_or(false);
                                        let _ = out.send(HolderFrame::StdinAck { id, written }).await;
                                    });
                                }
                            }
                            DaemonFrame::CloseStdin => {
                                if let Some(tx) = stdin_tx.take() {
                                    let _ = tx.send(StdinCmd::Close);
                                }
                            }
                            DaemonFrame::Signal { signal } => {
                                if exited.is_none() {
                                    let sig = match signal {
                                        HolderSignal::Interrupt => libc::SIGINT,
                                        HolderSignal::Terminate => libc::SIGTERM,
                                        HolderSignal::Kill => libc::SIGKILL,
                                    };
                                    signal_group(child_pid, sig);
                                }
                            }
                            DaemonFrame::Checkpoint { checkpoint: cp } => {
                                ring.prune_acked(checkpoint_acked_seq(&cp));
                                checkpoint = cp;
                            }
                            DaemonFrame::Detach => {
                                if let Some(prev) = active_client.take() {
                                    prev.close();
                                }
                                if exited.is_some() {
                                    linger_deadline = Some(Instant::now() + linger_dur);
                                    orphan_deadline = None;
                                } else {
                                    orphan_deadline = Some(Instant::now() + orphan_dur);
                                }
                            }
                            DaemonFrame::Shutdown { grace_ms } => {
                                let _ = tokio::fs::remove_file(socket_path).await;
                                if let Some(prev) = active_client.take() {
                                    prev.close();
                                }
                                if let Some(tx) = stdin_tx.take() {
                                    let _ = tx.send(StdinCmd::Close);
                                }
                                if exited.is_none() {
                                    terminate_child_group(
                                        child_pid,
                                        &mut pipe_rx,
                                        Duration::from_millis(grace_ms.min(5_000)),
                                    )
                                    .await;
                                }
                                break;
                            }
                        }
                    }
                    ClientIn::Disconnected { conn_id } => {
                        if active_client.as_ref().map(|c| c.id) == Some(conn_id) {
                            if let Some(prev) = active_client.take() {
                                prev.close();
                            }
                            if exited.is_some() {
                                linger_deadline = Some(Instant::now() + linger_dur);
                                orphan_deadline = None;
                            } else {
                                orphan_deadline = Some(Instant::now() + orphan_dur);
                            }
                        }
                    }
                }
            }
            _ = watchdog_tick.tick(), if active_client.is_none() => {
                let socket_intact = match (bound_socket_id, tokio::fs::symlink_metadata(socket_path).await) {
                    (Some((dev, ino)), Ok(m)) => m.dev() == dev && m.ino() == ino,
                    (None, Ok(_)) => true,
                    (_, Err(_)) => false,
                };
                if !socket_intact {
                    if let Some(tx) = stdin_tx.take() {
                        let _ = tx.send(StdinCmd::Close);
                    }
                    if exited.is_none() {
                        terminate_child_group(child_pid, &mut pipe_rx, Duration::from_millis(500)).await;
                    }
                    break;
                }
            }
            () = orphan_sleep => {
                let _ = tokio::fs::remove_file(socket_path).await;
                if let Some(tx) = stdin_tx.take() {
                    let _ = tx.send(StdinCmd::Close);
                }
                if exited.is_none() {
                    terminate_child_group(child_pid, &mut pipe_rx, Duration::from_millis(500)).await;
                }
                break;
            }
            () = linger_sleep => {
                let _ = tokio::fs::remove_file(socket_path).await;
                break;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::UmaskGuard;

    #[test]
    fn umask_guard_applies_077_and_restores_previous_mask_on_drop() {
        let initial = unsafe {
            let cur = libc::umask(0o022);
            libc::umask(cur);
            cur
        };
        {
            let _guard = UmaskGuard::set(0o077);
            let during = unsafe { libc::umask(0o077) };
            assert_eq!(during, 0o077);
        }
        let after = unsafe { libc::umask(initial) };
        assert_eq!(after, initial);
    }
}
