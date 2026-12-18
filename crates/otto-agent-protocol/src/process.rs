//! The child process over stdio: newline-delimited JSON in both directions.
//!
//! [`spawn_child`] starts the (already safety-prepared) command in its own
//! process group with piped stdin/stdout/stderr and returns a [`ChildHandle`]:
//! a stdin line sender and an ordered message stream — every stdout line,
//! then exactly one [`ChildMsg::Exited`] (after stdout drained, so no line
//! ever arrives after the exit). Stderr is never parsed; its tail rides the
//! exit message for diagnostics.

use std::collections::VecDeque;
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot, Notify};

/// One stdout line larger than this is discarded (reported as
/// [`ChildMsg::Overlong`]) instead of buffering without bound.
pub const MAX_LINE_BYTES: usize = 16 * 1024 * 1024;
/// Bytes of stderr kept for the exit diagnostic.
const STDERR_TAIL: usize = 4096;
/// Backpressure: a slow consumer pauses the stdout reader, which pauses the
/// child once its pipe fills. Bounded by BOTH line count and total queued bytes
/// so 256 max-size lines cannot pin 4 GiB in RAM.
const CHANNEL_DEPTH: usize = 256;
const MAX_STDOUT_QUEUE_BYTES: usize = 16 * 1024 * 1024;

/// The command, as the safety pipeline left it.
#[derive(Debug, Clone)]
pub struct ChildCommand {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: String,
    pub env: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChildMsg {
    Line(String),
    /// A line over [`MAX_LINE_BYTES`] was dropped (its length).
    Overlong(usize),
    Exited {
        code: Option<i32>,
        stderr_tail: String,
    },
}

/// Commands sent to the waiter task that owns the `tokio::process::Child`.
/// Because that task is the sole reaper, signals sent through it can never
/// target a recycled PID after the child exits.
#[derive(Debug, Clone, Copy)]
pub enum ChildControl {
    Signal(i32),
    /// Wait `grace` for graceful exit, then `SIGTERM`, then `grace`, then `SIGKILL`.
    Stop(std::time::Duration),
}

/// The live child. Dropping the stdin sender closes the child's stdin (EOF),
/// which every supported CLI treats as "exit".
pub struct ChildHandle<S = mpsc::UnboundedSender<String>> {
    pub pid: u32,
    pub stdin: S,
    pub control: mpsc::UnboundedSender<ChildControl>,
    pub messages: mpsc::Receiver<ChildMsg>,
}

impl<S> ChildHandle<S> {
    pub(crate) fn map_stdin<T>(self, f: impl FnOnce(S) -> T) -> ChildHandle<T> {
        ChildHandle {
            pid: self.pid,
            stdin: f(self.stdin),
            control: self.control,
            messages: self.messages,
        }
    }
}

pub(crate) enum ProcessStdin {
    Pipe(mpsc::UnboundedSender<StdinWrite>),
    Virtual(mpsc::UnboundedSender<String>),
}

impl ProcessStdin {
    pub(crate) fn send(&self, line: String) -> bool {
        match self {
            Self::Pipe(tx) => tx.send(StdinWrite::new(line, None)).is_ok(),
            Self::Virtual(tx) => tx.send(line).is_ok(),
        }
    }
}

pub(crate) struct StdinWrite {
    line: String,
    reply: Option<oneshot::Sender<bool>>,
}

impl StdinWrite {
    pub(crate) fn new(line: String, reply: Option<oneshot::Sender<bool>>) -> Self {
        Self { line, reply }
    }

    pub(crate) async fn write(self, stdin: &mut (impl tokio::io::AsyncWrite + Unpin)) -> bool {
        let mut bytes = self.line.into_bytes();
        bytes.push(b'\n');
        let written = stdin.write_all(&bytes).await.is_ok() && stdin.flush().await.is_ok();
        if let Some(reply) = self.reply {
            let _ = reply.send(written);
        }
        written
    }
}

/// Signal the child's whole process group (its tools included).
pub fn signal_group(pid: u32, sig: i32) {
    let Ok(pgid) = libc::pid_t::try_from(pid) else {
        return;
    };
    if pgid <= 1 {
        return;
    }
    // SAFETY: plain syscall on a pid we spawned as a group leader.
    unsafe {
        libc::killpg(pgid, sig);
    }
}

/// Where a runtime's children start: the OS (`spawn_child`, or a holder)
/// unless [`crate::RuntimeConfig::transport`] names another — the in-memory
/// fake agents of `crate::scripted` (feature `test-util`), which never use
/// holders. A child it returns with `pid` 0 is never signalled or scanned by
/// pid.
pub trait ChildTransport: Send + Sync + 'static {
    fn spawn(&self, cmd: &ChildCommand) -> std::io::Result<ChildHandle>;
}

impl std::fmt::Debug for dyn ChildTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ChildTransport")
    }
}

pub fn spawn_child(cmd: &ChildCommand) -> std::io::Result<ChildHandle> {
    Ok(spawn_confirmable_child(cmd)?.map_stdin(|pipe| {
        let (tx, mut rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(line) = rx.recv().await {
                if pipe.send(StdinWrite::new(line, None)).is_err() {
                    break;
                }
            }
        });
        tx
    }))
}

pub(crate) fn spawn_confirmable_child(
    cmd: &ChildCommand,
) -> std::io::Result<ChildHandle<mpsc::UnboundedSender<StdinWrite>>> {
    let mut command = Command::new(&cmd.program);
    command
        .args(&cmd.args)
        .current_dir(&cmd.cwd)
        .envs(cmd.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    let mut child = command.spawn()?;
    let pid = child.id().unwrap_or(0);
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| std::io::Error::other("piped stdin unavailable"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| std::io::Error::other("piped stdout unavailable"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| std::io::Error::other("piped stderr unavailable"))?;

    let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<StdinWrite>();
    tokio::spawn(async move {
        while let Some(write) = stdin_rx.recv().await {
            if !write.write(&mut stdin).await {
                break;
            }
        }
    });

    let tail = Arc::new(Mutex::new(Vec::<u8>::new()));
    let stderr_task = tokio::spawn(drain_stderr(stderr, Arc::clone(&tail)));

    let (tx, rx) = stdout_channel();
    let (ctrl_tx, mut ctrl_rx) = mpsc::unbounded_channel::<ChildControl>();
    let reader_tx = tx.clone();
    let reader = tokio::spawn(read_lines_queued(stdout, reader_tx));
    tokio::spawn(async move {
        let status = wait_with_control(&mut child, pid, &mut ctrl_rx).await;
        // Drop control channel once reaped so late signals are guaranteed no-ops.
        drop(ctrl_rx);
        let _ = reader.await;
        let _ = stderr_task.await;
        let code = status.ok().and_then(|s| s.code());
        let stderr_tail = {
            let t = tail.lock().unwrap_or_else(|e| e.into_inner());
            String::from_utf8_lossy(&t).into_owned()
        };
        let _ = tx.send(ChildMsg::Exited { code, stderr_tail }).await;
    });

    Ok(ChildHandle {
        pid,
        stdin: stdin_tx,
        control: ctrl_tx,
        messages: rx,
    })
}

/// Drive `child.wait()` while servicing PID-reuse-safe signals/stops.
/// Because `child` is owned exclusively here, `signal_group(pid, ...)` can
/// only ever run BEFORE `child.wait()` reaps `pid`.
async fn wait_with_control(
    child: &mut tokio::process::Child,
    pid: u32,
    ctrl_rx: &mut mpsc::UnboundedReceiver<ChildControl>,
) -> std::io::Result<std::process::ExitStatus> {
    loop {
        tokio::select! {
            biased;
            status = child.wait() => return status,
            Some(cmd) = ctrl_rx.recv() => match cmd {
                ChildControl::Signal(sig) => signal_group(pid, sig),
                ChildControl::Stop(grace) => {
                    tokio::select! {
                        biased;
                        status = child.wait() => return status,
                        _ = tokio::time::sleep(grace) => {}
                    }
                    signal_group(pid, libc::SIGTERM);
                    tokio::select! {
                        biased;
                        status = child.wait() => return status,
                        _ = tokio::time::sleep(grace) => {}
                    }
                    signal_group(pid, libc::SIGKILL);
                    return child.wait().await;
                }
            },
        }
    }
}

struct StdoutQueueInner {
    items: VecDeque<(ChildMsg, usize)>,
    bytes: usize,
    senders_closed: bool,
    receiver_closed: bool,
}

struct StdoutQueue {
    inner: Mutex<StdoutQueueInner>,
    space_notify: Notify,
    item_notify: Notify,
    senders: AtomicUsize,
}

struct StdoutSender {
    queue: Arc<StdoutQueue>,
}

impl Clone for StdoutSender {
    fn clone(&self) -> Self {
        self.queue.senders.fetch_add(1, Ordering::Relaxed);
        Self {
            queue: Arc::clone(&self.queue),
        }
    }
}

impl Drop for StdoutSender {
    fn drop(&mut self) {
        if self.queue.senders.fetch_sub(1, Ordering::AcqRel) == 1 {
            {
                let mut q = self.queue.inner.lock().unwrap_or_else(|e| e.into_inner());
                q.senders_closed = true;
            }
            self.queue.item_notify.notify_one();
        }
    }
}

fn msg_bytes(msg: &ChildMsg) -> usize {
    match msg {
        ChildMsg::Line(s) => s.len(),
        ChildMsg::Exited { stderr_tail, .. } => stderr_tail.len(),
        ChildMsg::Overlong(_) => 64,
    }
}

impl StdoutSender {
    async fn send(&self, msg: ChildMsg) -> Result<(), ()> {
        let bytes = msg_bytes(&msg);
        loop {
            let space = self.queue.space_notify.notified();
            tokio::pin!(space);
            space.as_mut().enable();
            {
                let mut q = self.queue.inner.lock().unwrap_or_else(|e| e.into_inner());
                if q.receiver_closed {
                    return Err(());
                }
                let fits = q.items.is_empty()
                    || (q.items.len() < CHANNEL_DEPTH
                        && q.bytes.saturating_add(bytes) <= MAX_STDOUT_QUEUE_BYTES);
                if fits {
                    q.bytes = q.bytes.saturating_add(bytes);
                    q.items.push_back((msg, bytes));
                    drop(q);
                    self.queue.item_notify.notify_one();
                    return Ok(());
                }
            }
            space.await;
        }
    }
}

fn stdout_channel() -> (StdoutSender, mpsc::Receiver<ChildMsg>) {
    let queue = Arc::new(StdoutQueue {
        inner: Mutex::new(StdoutQueueInner {
            items: VecDeque::new(),
            bytes: 0,
            senders_closed: false,
            receiver_closed: false,
        }),
        space_notify: Notify::new(),
        item_notify: Notify::new(),
        senders: AtomicUsize::new(1),
    });
    // Single-slot downstream channel keeps backpressure tight (at most one
    // message sits outside the byte-budgeted queue).
    let (out_tx, out_rx) = mpsc::channel::<ChildMsg>(1);
    let q = Arc::clone(&queue);
    tokio::spawn(async move {
        loop {
            let Ok(permit) = out_tx.reserve().await else {
                let mut inner = q.inner.lock().unwrap_or_else(|e| e.into_inner());
                inner.receiver_closed = true;
                inner.items.clear();
                inner.bytes = 0;
                drop(inner);
                q.space_notify.notify_waiters();
                return;
            };
            let item = self::next_stdout_item(&q).await;
            let Some((msg, bytes)) = item else {
                return;
            };
            {
                let mut inner = q.inner.lock().unwrap_or_else(|e| e.into_inner());
                inner.bytes = inner.bytes.saturating_sub(bytes);
            }
            q.space_notify.notify_waiters();
            permit.send(msg);
        }
    });
    (StdoutSender { queue }, out_rx)
}

async fn next_stdout_item(q: &Arc<StdoutQueue>) -> Option<(ChildMsg, usize)> {
    loop {
        let notified = q.item_notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        {
            let mut inner = q.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(item) = inner.items.pop_front() {
                return Some(item);
            }
            if inner.senders_closed {
                return None;
            }
        }
        notified.await;
    }
}

#[cfg(test)]
async fn read_lines<R: AsyncRead + Unpin>(stdout: R, tx: mpsc::Sender<ChildMsg>) {
    let (qtx, mut qrx) = stdout_channel();
    let fwd = tokio::spawn(async move {
        while let Some(msg) = qrx.recv().await {
            if tx.send(msg).await.is_err() {
                break;
            }
        }
    });
    read_lines_queued(stdout, qtx).await;
    let _ = fwd.await;
}

async fn read_lines_queued<R: AsyncRead + Unpin>(stdout: R, tx: StdoutSender) {
    let mut reader = BufReader::new(stdout);
    let mut line: Vec<u8> = Vec::new();
    let mut overlong = 0usize;
    while let Ok(buf) = reader.fill_buf().await {
        if buf.is_empty() {
            break;
        }
        let (chunk, done, used) = match buf.iter().position(|&b| b == b'\n') {
            Some(i) => (&buf[..i], true, i + 1),
            None => (buf, false, buf.len()),
        };
        if overlong > 0 || line.len() + chunk.len() > MAX_LINE_BYTES {
            overlong += line.len() + chunk.len();
            line.clear();
        } else {
            line.extend_from_slice(chunk);
        }
        reader.consume(used);
        if done {
            let msg = if overlong > 0 {
                ChildMsg::Overlong(std::mem::take(&mut overlong))
            } else {
                let mut text = String::from_utf8_lossy(&line).into_owned();
                if text.ends_with('\r') {
                    text.pop();
                }
                line.clear();
                if text.trim().is_empty() {
                    continue;
                }
                ChildMsg::Line(text)
            };
            if tx.send(msg).await.is_err() {
                break;
            }
        }
    }
    // A final unterminated line still counts.
    if overlong == 0 && !line.is_empty() {
        let text = String::from_utf8_lossy(&line).into_owned();
        if !text.trim().is_empty() {
            let _ = tx.send(ChildMsg::Line(text)).await;
        }
    }
}

async fn drain_stderr<R: AsyncRead + Unpin>(mut stderr: R, tail: Arc<Mutex<Vec<u8>>>) {
    let mut buf = [0u8; 4096];
    loop {
        match stderr.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let mut t = tail.lock().unwrap_or_else(|e| e.into_inner());
                t.extend_from_slice(&buf[..n]);
                if t.len() > STDERR_TAIL {
                    let cut = t.len() - STDERR_TAIL;
                    t.drain(..cut);
                }
            }
        }
    }
}

/// A failed spawn as the API reports it: a missing or unusable CLI is the
/// caller's to fix (400), a timeout upstream, the rest internal.
pub(crate) fn map_spawn_error(
    provider: &str,
    program: &str,
    e: std::io::Error,
) -> otto_core::Error {
    use otto_core::Error;
    let msg = format!("could not start {provider} ({program}): {e}");
    match e.kind() {
        std::io::ErrorKind::NotFound
        | std::io::ErrorKind::PermissionDenied
        | std::io::ErrorKind::InvalidInput => Error::Invalid(msg),
        std::io::ErrorKind::TimedOut => Error::Upstream(msg),
        _ => Error::Internal(msg),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn lines_then_exit_in_order_with_overlong_dropped() {
        let (mut w, r) = tokio::io::duplex(1 << 16);
        let (tx, mut rx) = mpsc::channel(16);
        let reader = tokio::spawn(read_lines(r, tx));
        w.write_all(b"one\r\n\n  \ntwo\n").await.unwrap();
        w.write_all(b"tail-no-newline").await.unwrap();
        drop(w);
        reader.await.unwrap();
        let mut got = Vec::new();
        while let Some(m) = rx.recv().await {
            got.push(m);
        }
        assert_eq!(
            got,
            vec![
                ChildMsg::Line("one".into()),
                ChildMsg::Line("two".into()),
                ChildMsg::Line("tail-no-newline".into()),
            ]
        );
    }

    #[tokio::test]
    async fn overlong_line_is_reported_not_buffered() {
        let (mut w, r) = tokio::io::duplex(1 << 16);
        let (tx, mut rx) = mpsc::channel(16);
        let reader = tokio::spawn(read_lines(r, tx));
        let writer = tokio::spawn(async move {
            let chunk = vec![b'x'; 1 << 20];
            for _ in 0..17 {
                w.write_all(&chunk).await.unwrap();
            }
            w.write_all(b"\nafter\n").await.unwrap();
        });
        let first = rx.recv().await.unwrap();
        assert!(
            matches!(first, ChildMsg::Overlong(n) if n >= MAX_LINE_BYTES),
            "{first:?}"
        );
        assert_eq!(rx.recv().await.unwrap(), ChildMsg::Line("after".into()));
        writer.await.unwrap();
        drop(reader);
    }

    #[tokio::test]
    async fn control_channel_closes_once_child_exits_preventing_post_reap_signals() {
        let mut handle = spawn_child(&ChildCommand {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), "exit 0".into()],
            cwd: "/tmp".into(),
            env: vec![],
        })
        .expect("spawn");
        let exited = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while let Some(msg) = handle.messages.recv().await {
                if matches!(msg, ChildMsg::Exited { code: Some(0), .. }) {
                    return true;
                }
            }
            false
        })
        .await
        .expect("timely exit");
        assert!(exited);
        assert!(
            handle
                .control
                .send(ChildControl::Stop(std::time::Duration::from_millis(10)))
                .is_err(),
            "control channel must be closed once child is reaped"
        );
    }

    #[tokio::test]
    async fn stdout_channel_bounds_queued_bytes() {
        let (tx, mut rx) = stdout_channel();
        // First message enters queue (then forwarder moves it into the 1-slot channel).
        tx.send(ChildMsg::Line("a".repeat(9 * 1024 * 1024)))
            .await
            .unwrap();
        tx.send(ChildMsg::Line("b".repeat(9 * 1024 * 1024)))
            .await
            .unwrap();
        // Queue now holds ~9 MiB; a third 9 MiB message exceeds MAX_STDOUT_QUEUE_BYTES (16 MiB)
        // and must block until the consumer drains one item.
        let blocked = tokio::time::timeout(
            std::time::Duration::from_millis(50),
            tx.send(ChildMsg::Line("c".repeat(9 * 1024 * 1024))),
        )
        .await;
        assert!(
            blocked.is_err(),
            "stdout queue should apply byte-budget backpressure"
        );
        assert!(matches!(rx.recv().await, Some(ChildMsg::Line(_))));
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            tx.send(ChildMsg::Line("c".repeat(9 * 1024 * 1024))),
        )
        .await
        .expect("send unblocked after consumer recv")
        .expect("send ok");
    }
}
