//! Runs the ACP client calls a driver hands over ([`DriverEvent::ClientCall`]:
//! `fs/*`, `terminal/*`) off the session lock and feeds the result back.
//! Files stay inside the session folder (canonical paths, so no `..` or
//! symlink escapes); a terminal's argv already carries the agent's own
//! sandbox wrapper. Terminal output is kept up to its byte limit and also
//! streamed into the tool row as it arrives.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use dashmap::DashMap;
use serde_json::{json, Value};
use tokio::io::AsyncReadExt;
use tokio::sync::watch;

use super::{apply_step_with_activity, Inner, Live, State};
use crate::driver::ClientOp;
use otto_core::Id;

/// Open client terminals, per session (at most [`MAX_TERMINALS`] each): a
/// session's lookups and its limit never walk another session's terminals.
static TERMINALS: LazyLock<DashMap<Id, HashMap<String, Arc<Terminal>>>> =
    LazyLock::new(DashMap::new);
const MAX_TERMINALS: usize = 16;
const DEFAULT_BYTE_LIMIT: usize = 1 << 20;
const MAX_FILE_BYTES: u64 = 8 << 20;

#[derive(Default)]
struct OutputRing {
    chunks: VecDeque<String>,
    bytes: usize,
    truncated: bool,
}

impl OutputRing {
    fn push(&mut self, chunk: &str, limit: usize) {
        if chunk.is_empty() {
            return;
        }
        if limit == 0 {
            self.truncated = true;
            return;
        }
        if chunk.len() >= limit {
            self.chunks.clear();
            let start = chunk.ceil_char_boundary(chunk.len() - limit);
            let tail = &chunk[start..];
            self.bytes = tail.len();
            self.chunks.push_back(tail.to_string());
            self.truncated = true;
            return;
        }
        self.bytes += chunk.len();
        self.chunks.push_back(chunk.to_string());
        while self.bytes > limit {
            let Some(front_len) = self.chunks.front().map(String::len) else {
                self.bytes = 0;
                break;
            };
            if self.bytes.saturating_sub(front_len) >= limit {
                self.chunks.pop_front();
                self.bytes = self.bytes.saturating_sub(front_len);
                self.truncated = true;
            } else {
                let excess = self.bytes - limit;
                if let Some(front) = self.chunks.front_mut() {
                    let cut = front.ceil_char_boundary(excess.min(front.len()));
                    front.drain(..cut);
                    self.bytes = self.bytes.saturating_sub(cut);
                    self.truncated = true;
                }
                break;
            }
        }
    }

    fn render(&self) -> (String, bool) {
        let mut out = String::with_capacity(self.bytes);
        for chunk in &self.chunks {
            out.push_str(chunk);
        }
        (out, self.truncated)
    }
}

struct Terminal {
    output: Mutex<OutputRing>,
    exit: watch::Receiver<Option<(Option<i32>, Option<String>)>>,
    /// The command's process group (it leads its own): a kill reaches
    /// everything it started, also after the shell itself exited.
    pgid: Option<i32>,
    /// The group was empty when the command exited, or was killed: its id
    /// may be reused by an unrelated group, so it is never signalled again.
    gone: std::sync::atomic::AtomicBool,
}

/// Start `op` for the session `st` belongs to.
pub(super) fn start(inner: &Inner, st: &mut State, id: String, op: ClientOp) {
    let (Some(inner), Some(live), Some(epoch)) = (
        inner.me.upgrade(),
        inner.live.get(&st.session.id).map(|l| Arc::clone(&l)),
        st.proc.as_ref().map(|p| p.epoch),
    ) else {
        return;
    };
    let sid = st.session.id.clone();
    let waiting = matches!(op, ClientOp::TerminalWait { .. });
    let turn = st.turn.as_mut().map(|t| {
        if waiting {
            t.client_terminal_waits += 1;
        }
        t.id.clone()
    });
    let poll = matches!(op, ClientOp::TerminalOutput { .. });
    tokio::spawn(async move {
        let result = run(&inner, &live, epoch, &sid, turn.as_ref(), op).await;
        let progress = turn.as_ref().filter(|_| !poll);
        deliver(&inner, &live, epoch, progress, waiting, |d| {
            d.on_client_result(&id, result)
        });
    });
}

/// The session's terminals end with it, or with its agent process (close,
/// exit, a replaced process, idle release): their commands are killed.
pub(super) fn drop_session(sid: &Id) {
    if let Some((_, terms)) = TERMINALS.remove(sid) {
        terms.values().for_each(|t| kill(t));
    }
}

fn deliver(
    inner: &Inner,
    live: &Live,
    epoch: u64,
    progress: Option<&Id>,
    finished_wait: bool,
    f: impl FnOnce(&mut dyn crate::driver::StructuredDriver) -> crate::driver::DriverStep,
) {
    let mut st = live.lock();
    let Some(proc) = st.proc.as_mut().filter(|p| p.epoch == epoch) else {
        return;
    };
    let step = f(proc.driver.as_mut());
    // A read can finish without a timeline event. Re-arm idle settlement
    // once the driver's last client wait is cleared. Output from a terminal
    // left running by an earlier turn cannot keep a later turn alive.
    let current = if let Some(turn) = st.turn.as_mut().filter(|t| progress == Some(&t.id)) {
        if finished_wait {
            turn.client_terminal_waits = turn.client_terminal_waits.saturating_sub(1);
        }
        true
    } else {
        false
    };
    if !current && !step.writes.is_empty() {
        live.deadline_changed.notify_waiters();
    }
    apply_step_with_activity(inner, live, &mut st, step, false, true, current);
}

/// `path` (absolute) inside `root`, both canonical. A file that does not
/// exist yet is checked through its folder.
async fn confined(root: &str, path: &str, must_exist: bool) -> Result<PathBuf, String> {
    let outside = || format!("{path} is outside this thread's folder");
    let p = Path::new(path);
    if !p.is_absolute() {
        return Err(format!("{path} is not an absolute path"));
    }
    let root = tokio::fs::canonicalize(root)
        .await
        .map_err(|e| e.to_string())?;
    let real = match tokio::fs::canonicalize(p).await {
        Ok(r) => r,
        Err(_) if !must_exist => {
            let (Some(dir), Some(name)) = (p.parent(), p.file_name()) else {
                return Err(outside());
            };
            tokio::fs::canonicalize(dir)
                .await
                .map_err(|e| format!("{}: {e}", dir.display()))?
                .join(name)
        }
        Err(e) => return Err(format!("{path}: {e}")),
    };
    real.starts_with(&root).then_some(real).ok_or_else(outside)
}

/// Write `path` without following a symbolic link at it: a dangling link
/// inside the folder (only its parent is canonical) must not carry the
/// write outside it. Only a regular file (or a new one) is written: opening
/// a FIFO blocks until a reader comes. `O_NOFOLLOW` / `O_NONBLOCK` also
/// close the check-then-open race.
async fn write_no_follow(path: &Path, content: &str) -> std::io::Result<()> {
    use tokio::io::AsyncWriteExt;
    if let Ok(m) = tokio::fs::symlink_metadata(path).await {
        if m.file_type().is_symlink() {
            return Err(std::io::Error::other("is a symbolic link; not followed"));
        }
        if !m.is_file() {
            return Err(std::io::Error::other("is not a regular file"));
        }
    }
    let mut f = tokio::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .await?;
    f.write_all(content.as_bytes()).await?;
    // tokio's File hands the write to a blocking task: without a flush the
    // answer (and the file's next reader) can come before the bytes land.
    f.flush().await
}

/// The text a write replaces, for its diff row: a regular file within the
/// read cap only (opening a FIFO blocks for good; a huge file fills memory).
async fn old_text(real: &Path) -> Option<String> {
    let m = tokio::fs::symlink_metadata(real).await.ok()?;
    if !m.file_type().is_file() || m.len() > MAX_FILE_BYTES {
        return None;
    }
    tokio::fs::read_to_string(real).await.ok()
}

/// A regular file within the read cap (reading a FIFO blocks for good).
/// Checked on the opened file and read through a cap: a swap after a check
/// can't block it or read past the cap (review R3-010).
async fn read_capped(real: &Path, path: &str) -> Result<String, String> {
    let err = |e: std::io::Error| format!("{path}: {e}");
    let f = tokio::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(real)
        .await
        .map_err(err)?;
    if !f.metadata().await.map_err(err)?.is_file() {
        return Err(format!("{path} is not a regular file"));
    }
    let mut s = String::new();
    f.take(MAX_FILE_BYTES + 1)
        .read_to_string(&mut s)
        .await
        .map_err(err)?;
    if s.len() as u64 > MAX_FILE_BYTES {
        return Err(format!("{path} is larger than {} MB", MAX_FILE_BYTES >> 20));
    }
    Ok(s)
}

async fn run(
    inner: &Arc<Inner>,
    live: &Arc<Live>,
    epoch: u64,
    sid: &Id,
    turn: Option<&Id>,
    op: ClientOp,
) -> Result<Value, String> {
    let term = |tid: &str| {
        TERMINALS
            .get(sid)
            .and_then(|terms| terms.get(tid).cloned())
            .ok_or_else(|| format!("no terminal {tid}"))
    };
    match op {
        ClientOp::ReadFile {
            root,
            path,
            line,
            limit,
        } => {
            let real = confined(&root, &path, true).await?;
            let text = read_capped(&real, &path).await?;
            let content = match (line, limit) {
                (None, None) => text,
                (l, n) => {
                    let skip = l.unwrap_or(1).saturating_sub(1) as usize;
                    let take = n.map_or(usize::MAX, |n| n as usize);
                    text.split_inclusive('\n').skip(skip).take(take).collect()
                }
            };
            Ok(json!({"content": content}))
        }
        ClientOp::WriteFile {
            root,
            path,
            content,
        } => {
            let real = confined(&root, &path, false).await?;
            let old = old_text(&real).await;
            write_no_follow(&real, &content)
                .await
                .map_err(|e| format!("{path}: {e}"))?;
            Ok(json!({"old": old}))
        }
        ClientOp::TerminalCreate {
            root,
            terminal_id,
            program,
            args,
            env,
            cwd,
            byte_limit,
        } => {
            let cwd_real = confined(&root, &cwd, true).await?;
            if TERMINALS
                .get(sid)
                .is_some_and(|terms| terms.len() >= MAX_TERMINALS)
            {
                return Err(format!("at most {MAX_TERMINALS} terminals at once"));
            }
            let mut cmd = tokio::process::Command::new(&program);
            cmd.args(&args)
                .envs(env)
                .current_dir(&cwd_real)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .process_group(0)
                .kill_on_drop(true);
            let mut child = cmd
                .spawn()
                .map_err(|e| format!("could not start {program}: {e}"))?;
            let (tx, rx) = watch::channel(None);
            let t = Arc::new(Terminal {
                output: Mutex::new(OutputRing::default()),
                exit: rx,
                pgid: child.id().map(|p| p as i32),
                gone: Default::default(),
            });
            let limit = output_limit(byte_limit);
            let pipes = [
                child
                    .stdout
                    .take()
                    .map(|p| Box::new(p) as Box<dyn tokio::io::AsyncRead + Send + Unpin>),
                child
                    .stderr
                    .take()
                    .map(|p| Box::new(p) as Box<dyn tokio::io::AsyncRead + Send + Unpin>),
            ];
            let inserted = {
                let mut terms = TERMINALS.entry(sid.clone()).or_default();
                if terms.len() >= MAX_TERMINALS {
                    false
                } else {
                    terms.insert(terminal_id.clone(), Arc::clone(&t));
                    true
                }
            };
            if !inserted {
                kill(&t);
                return Err(format!("at most {MAX_TERMINALS} terminals at once"));
            }
            // The session closed (or its agent went) while this started: its
            // drop_session ran before the insert, so nothing else kills it.
            // Checked after the insert: a drop under the lock after it sees it.
            if live.lock().proc.as_ref().map(|p| p.epoch) != Some(epoch) {
                if let Some(mut terms) = TERMINALS.get_mut(sid) {
                    terms.remove(&terminal_id);
                }
                TERMINALS.remove_if(sid, |_, terms| terms.is_empty());
                kill(&t);
                return Err("the session ended".into());
            }
            let mut readers = Vec::new();
            for mut pipe in pipes.into_iter().flatten() {
                let turn = turn.cloned();
                let (t, inner, live, tid) = (
                    Arc::clone(&t),
                    Arc::clone(inner),
                    Arc::clone(live),
                    terminal_id.clone(),
                );
                readers.push(tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    while let Ok(n) = pipe.read(&mut buf).await {
                        if n == 0 {
                            break;
                        }
                        let chunk = String::from_utf8_lossy(&buf[..n]).into_owned();
                        {
                            let mut o = t.output.lock().unwrap_or_else(|e| e.into_inner());
                            o.push(&chunk, limit);
                        }
                        deliver(&inner, &live, epoch, turn.as_ref(), false, |d| {
                            d.on_client_output(&tid, &chunk)
                        });
                    }
                }));
            }
            tokio::spawn(async move {
                // The command's own exit decides, not its pipes: a background
                // process it left (`npm run dev &`) keeps them open.
                let status = child.wait().await.ok();
                if group_gone(t.pgid) {
                    t.gone.store(true, std::sync::atomic::Ordering::Release);
                }
                let _ = tokio::time::timeout(std::time::Duration::from_millis(200), async {
                    for r in readers {
                        let _ = r.await;
                    }
                })
                .await;
                use std::os::unix::process::ExitStatusExt;
                let _ = tx.send(Some((
                    status.and_then(|s| s.code()),
                    status.and_then(|s| s.signal()).map(|s| s.to_string()),
                )));
            });
            Ok(json!({}))
        }
        ClientOp::TerminalOutput { terminal_id } => {
            let t = term(&terminal_id)?;
            let (output, truncated) = t.output.lock().unwrap_or_else(|e| e.into_inner()).render();
            let exit = t
                .exit
                .borrow()
                .clone()
                .map(|(code, signal)| json!({"exitCode": code, "signal": signal}));
            Ok(json!({"output": output, "truncated": truncated, "exitStatus": exit}))
        }
        ClientOp::TerminalWait { terminal_id } => {
            let mut rx = term(&terminal_id)?.exit.clone();
            let (code, signal) = rx
                .wait_for(Option::is_some)
                .await
                .map_err(|_| "the terminal went away".to_string())?
                .clone()
                .unwrap_or_default();
            Ok(json!({"exitCode": code, "signal": signal}))
        }
        ClientOp::TerminalKill { terminal_id } => {
            kill(&*term(&terminal_id)?);
            Ok(json!({}))
        }
        ClientOp::TerminalRelease { terminal_id } => {
            let released = TERMINALS
                .get_mut(sid)
                .and_then(|mut terms| terms.remove(&terminal_id));
            TERMINALS.remove_if(sid, |_, terms| terms.is_empty());
            if let Some(t) = released {
                kill(&t);
            }
            Ok(json!({}))
        }
    }
}

/// The agent's `outputByteLimit`, never above Otto's own cap.
fn output_limit(asked: Option<u64>) -> usize {
    asked.map_or(DEFAULT_BYTE_LIMIT, |b| {
        usize::try_from(b)
            .unwrap_or(usize::MAX)
            .min(DEFAULT_BYTE_LIMIT)
    })
}

/// No process of ours is left in the group `pgid`: `ESRCH` to a null
/// signal, or `EPERM` (the id was reused by another user's group).
fn group_gone(pgid: Option<i32>) -> bool {
    // SAFETY: signal 0 only checks that the group exists.
    pgid.filter(|&g| g > 1).is_some_and(|g| {
        (unsafe { libc::killpg(g, 0) }) == -1
            && matches!(
                std::io::Error::last_os_error().raw_os_error(),
                Some(libc::ESRCH | libc::EPERM)
            )
    })
}

fn kill(t: &Terminal) {
    if t.gone.load(std::sync::atomic::Ordering::Acquire) {
        return;
    }
    if let Some(pgid) = t.pgid.filter(|&g| g > 1) {
        // SAFETY: a plain signal to the process group this terminal created.
        unsafe {
            libc::killpg(pgid, libc::SIGKILL);
        }
        // SIGKILL ended every process in the group and none can join it
        // again: once the shell is reaped its id is free for reuse, so it is
        // never signalled again.
        t.gone.store(true, std::sync::atomic::Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_agents_output_limit_is_clamped_to_otto_s() {
        assert_eq!(output_limit(Some(u64::MAX)), DEFAULT_BYTE_LIMIT);
        assert_eq!(output_limit(Some(4096)), 4096);
        assert_eq!(output_limit(None), DEFAULT_BYTE_LIMIT);
    }

    /// Review R1-024: a write over a FIFO or an over-cap file answers at once
    /// without its old text (the open blocked on a FIFO for good).
    #[tokio::test]
    async fn a_write_reads_the_old_text_of_a_regular_capped_file_only() {
        let root = tempfile::tempdir().unwrap();
        let fifo = root.path().join("pipe");
        let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        // SAFETY: a plain mkfifo on a path in a temp dir.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        let old = tokio::time::timeout(std::time::Duration::from_secs(2), old_text(&fifo)).await;
        assert_eq!(old, Ok(None), "no blocking read of a FIFO");
        let big = root.path().join("big.log");
        std::fs::File::create(&big)
            .unwrap()
            .set_len(MAX_FILE_BYTES + 1)
            .unwrap();
        assert_eq!(old_text(&big).await, None);
        let small = root.path().join("a.txt");
        std::fs::write(&small, "hi").unwrap();
        assert_eq!(old_text(&small).await.as_deref(), Some("hi"));
        // Round 2: the write and the read themselves refuse it, at once.
        let quick = std::time::Duration::from_secs(2);
        let w = tokio::time::timeout(quick, write_no_follow(&fifo, "x")).await;
        assert!(w.expect("the write blocked on a FIFO").is_err());
        let r = tokio::time::timeout(quick, read_capped(&fifo, "pipe")).await;
        assert!(r.expect("the read blocked on a FIFO").is_err());
        assert!(read_capped(&root.path().join("."), ".").await.is_err());
        assert!(read_capped(&big, "big.log").await.is_err(), "over the cap");
        assert_eq!(read_capped(&small, "a.txt").await.as_deref(), Ok("hi"));
    }

    /// Review R1-049: a command's group is "gone" only once nothing is left
    /// in it, so a kill still reaches a background child it left.
    #[test]
    fn a_terminals_group_is_gone_only_when_empty() {
        use std::os::unix::process::CommandExt;
        let group = |script: &str| {
            let mut c = std::process::Command::new("/bin/sh");
            c.args(["-c", script]).process_group(0);
            let mut child = c.spawn().unwrap();
            let pgid = child.id() as i32;
            child.wait().unwrap();
            pgid
        };
        assert!(group_gone(Some(group("exit 0"))));
        let left = group("sleep 5 >/dev/null 2>&1 & exit 0");
        assert!(
            !group_gone(Some(left)),
            "its background child is still in it"
        );
        // Review R2-006 / R3-002: a kill ends the group and marks it gone,
        // also while the reaped shell's exit is not published yet (the pipe
        // drain), so a later release never signals its reused id.
        let (_tx, exit) = watch::channel(None);
        let t = Terminal {
            output: Mutex::new(OutputRing::default()),
            exit,
            pgid: Some(left),
            gone: Default::default(),
        };
        kill(&t);
        assert!(t.gone.load(std::sync::atomic::Ordering::Acquire));
    }

    /// A dangling link in the folder points outside it: the write is
    /// refused and nothing lands at the link's target.
    #[tokio::test]
    async fn a_write_never_follows_a_dangling_symlink_out_of_the_folder() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("planted.plist");
        let link = root.path().join("a.txt");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let root_s = root.path().canonicalize().unwrap().display().to_string();
        let path = format!("{root_s}/a.txt");
        let real = confined(&root_s, &path, false).await.unwrap();
        let err = write_no_follow(&real, "x").await.unwrap_err();
        assert!(err.to_string().contains("symbolic link"), "{err}");
        assert!(!target.exists(), "nothing written outside the folder");
        // A plain new file still works.
        let ok = confined(&root_s, &format!("{root_s}/b.txt"), false)
            .await
            .unwrap();
        write_no_follow(&ok, "hi").await.unwrap();
        assert_eq!(
            std::fs::read_to_string(root.path().join("b.txt")).unwrap(),
            "hi"
        );
        // The bytes are on disk when the write answers (tokio's File writes in
        // a blocking task; without a flush this read raced it: 1 run in ~25).
        let big = "y".repeat(4 << 20);
        write_no_follow(&ok, &big).await.unwrap();
        assert_eq!(
            std::fs::metadata(root.path().join("b.txt")).unwrap().len(),
            big.len() as u64
        );
    }

    #[test]
    fn output_ring_truncates_across_chunks_on_utf8_boundaries() {
        let mut ring = OutputRing::default();
        ring.push("aaaa", 6);
        ring.push("bb", 6);
        ring.push("€€", 6); // 6 bytes total -> drops "aaaa" and "bb" cleanly
        assert_eq!(ring.render(), ("€€".into(), true));

        let mut ring2 = OutputRing::default();
        ring2.push("123€456", 5); // trims "123€" past the 3-byte '€' cleanly -> "456"
        assert_eq!(ring2.render(), ("456".into(), true));
    }

    #[tokio::test]
    async fn terminal_cwd_is_confined_and_release_prunes_empty_session_entry() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let root_s = root.path().canonicalize().unwrap().display().to_string();
        let outside_s = outside.path().canonicalize().unwrap().display().to_string();

        assert!(confined(&root_s, "../outside", true).await.is_err());
        assert!(confined(&root_s, &outside_s, true).await.is_err());
        assert!(confined(&root_s, &root_s, true).await.is_ok());

        let sid: Id = format!("test-term-{}", otto_core::new_id());
        let (_tx, exit) = watch::channel(None);
        let t = Arc::new(Terminal {
            output: Mutex::new(OutputRing::default()),
            exit,
            pgid: None,
            gone: Default::default(),
        });
        TERMINALS
            .entry(sid.clone())
            .or_default()
            .insert("term-1".into(), t);
        assert!(TERMINALS.contains_key(&sid));

        let released = TERMINALS
            .get_mut(&sid)
            .and_then(|mut terms| terms.remove("term-1"));
        TERMINALS.remove_if(&sid, |_, terms| terms.is_empty());
        assert!(released.is_some());
        assert!(
            !TERMINALS.contains_key(&sid),
            "releasing the last terminal must remove the session entry"
        );
    }
}
