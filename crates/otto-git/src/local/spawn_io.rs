//! How a spawned git's output is read and bounded, and how its process
//! group is ended: the stdout/stderr caps, the early-stop hook, the
//! daemon-wide read cap and the group kill. Split out of `local.rs` (LOC
//! ratchet); re-exported there so `crate::local::kill_group` & co. resolve.

use tokio::io::AsyncReadExt;

use super::GitCmd;

/// Ceiling on the stdout ANY single git spawn may buffer. Nothing Otto asks
/// for legitimately comes close (a full 100k-line commit diff is ~10 MB, a
/// 100k-commit `log` page ~25 MB); it exists so `log limit=0` on a monorepo, a
/// blame of a generated file or a runaway `show` fails fast instead of growing
/// the daemon without bound. A read is killed the moment it crosses; a
/// write/remote spawn is never killed mid-flight (index.lock) — its surplus is
/// drained and dropped.
pub(crate) const GIT_STDOUT_CAP: usize = 128 * 1024 * 1024;

/// Concurrent read-only gits allowed at once, daemon-wide (G-033):
/// `OTTO_GIT_MAX_READS`, default the core count (at least 4).
pub(crate) fn read_slots() -> &'static tokio::sync::Semaphore {
    static S: std::sync::OnceLock<tokio::sync::Semaphore> = std::sync::OnceLock::new();
    S.get_or_init(|| tokio::sync::Semaphore::new(read_slot_count()))
}

pub(crate) fn read_slot_count() -> usize {
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get().max(4));
    super::env_secs("OTTO_GIT_MAX_READS", cores as u64) as usize
}

/// How long the pipes may stay open after git exited ([`LocalGit::spawn_capture`]).
pub(crate) const PIPE_GRACE: std::time::Duration = std::time::Duration::from_secs(1);

/// stderr retained for error text; anything past it is drained and dropped.
pub(crate) const GIT_STDERR_CAP: usize = 1024 * 1024;

/// What a spawn does when stdout crosses its limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Overflow {
    /// `Error::Upstream` (a read is killed first).
    Error,
    /// Keep the first `limit` bytes and report success with `cut`.
    Truncate,
}

/// Early-stop hook for a streamed read: called after every chunk with the
/// buffer so far and where the new bytes start; `Some(n)` keeps `buf[..n]`
/// and kills git (reads only).
pub(crate) type StopFn = Box<dyn FnMut(&[u8], usize) -> Option<usize> + Send>;

/// How a spawn's stdout is bounded ([`LocalGit::spawn_capture`]).
pub(crate) struct StdoutLimit {
    pub(crate) max: usize,
    pub(crate) overflow: Overflow,
    pub(crate) stop: Option<StopFn>,
}

impl StdoutLimit {
    /// The crate-wide ceiling, failing on overflow.
    pub(crate) fn ceiling() -> Self {
        Self {
            max: GIT_STDOUT_CAP,
            overflow: Overflow::Error,
            stop: None,
        }
    }

    pub(crate) fn of(c: &GitCmd) -> Self {
        match c.limit {
            Some((max, overflow)) => Self {
                max: max.min(GIT_STDOUT_CAP),
                overflow,
                stop: None,
            },
            None => Self::ceiling(),
        }
    }
}

/// Why a capped read ended before EOF.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cut {
    None,
    /// The [`StopFn`] asked for it.
    Stopped,
    /// stdout crossed [`StdoutLimit::max`].
    Overflow,
}

/// Read `stdout` in chunks up to `limit`. On a stop/overflow of a READ the
/// whole process group is SIGKILLed right here — a read writes nothing, and
/// killing before returning is what lets the concurrent stderr drain see EOF.
/// Any other class keeps draining (and dropping) so git finishes normally.
pub(crate) async fn read_stdout_capped(
    mut stdout: tokio::process::ChildStdout,
    limit: &mut StdoutLimit,
    kill_pid: Option<libc::pid_t>,
) -> std::io::Result<(Vec<u8>, Cut)> {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    let mut cut = Cut::None;
    loop {
        let n = stdout.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        if cut != Cut::None {
            continue; // non-read class: drain to EOF, keep nothing more
        }
        let start = buf.len();
        buf.extend_from_slice(&chunk[..n]);
        if let Some(stop) = limit.stop.as_mut() {
            if let Some(keep) = stop(&buf, start) {
                buf.truncate(keep);
                cut = Cut::Stopped;
            }
        }
        if cut == Cut::None && buf.len() > limit.max {
            buf.truncate(limit.max);
            cut = Cut::Overflow;
        }
        if cut != Cut::None {
            if let Some(pid) = kill_pid.filter(|&p| p > 1) {
                // SAFETY: signalling the process group we created with
                // `process_group(0)`; ESRCH (already gone) is ignored.
                unsafe {
                    libc::kill(-pid, libc::SIGKILL);
                }
                break;
            }
        }
    }
    Ok((buf, cut))
}

/// Drain stderr, keeping the first [`GIT_STDERR_CAP`] bytes.
pub(crate) async fn read_stderr_capped(
    mut stderr: tokio::process::ChildStderr,
) -> std::io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    let mut chunk = vec![0u8; 16 * 1024];
    loop {
        let n = stderr.read(&mut chunk).await?;
        if n == 0 {
            return Ok(buf);
        }
        let room = GIT_STDERR_CAP.saturating_sub(buf.len());
        buf.extend_from_slice(&chunk[..n.min(room)]);
    }
}

/// SIGTERM the whole process group (git plus the `ssh` / `git-remote-https`
/// children it forked), give it 2 s to unwind — git removes `index.lock` on
/// SIGTERM — then SIGKILL whatever is left.
pub(crate) async fn kill_group(pid: libc::pid_t) {
    if pid <= 1 {
        return;
    }
    // SAFETY: signalling a process group we created ourselves with
    // `process_group(0)`; ESRCH (already gone and reaped) is ignored.
    unsafe {
        libc::kill(-pid, libc::SIGTERM);
    }
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    unsafe {
        libc::kill(-pid, libc::SIGKILL);
    }
}
