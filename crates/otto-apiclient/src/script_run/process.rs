//! One confined process: started in the sandbox of [`SandboxPolicy::for_script`]
//! with nothing of the daemon's environment, watched while it runs, and ended
//! together with everything it started: at its end, at a limit, when the
//! caller goes away and when the daemon stops.
//!
//! It talks to Otto over two inherited descriptors (8: its questions, 9: the
//! answers, see [`Session`]); all it prints is one stream, the log.

use std::collections::BTreeMap;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use otto_sandbox::{SandboxPolicy, ScriptAccess};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

use super::pm::Session;

/// What a script may print and send in all, as for JavaScript.
const OUTPUT_CAP: usize = 32 * 1024 * 1024;
const SAMPLE_EVERY: Duration = Duration::from_millis(100);
const MIB: u64 = 1024 * 1024;

/// Bash moves its own descriptors out of the way and becomes the sandbox.
const REWIRE: &str = r#"exec 8>&1 9<&0 0</dev/null 1>&2; exec "$@""#;

const NO_SANDBOX: &str =
    "The sandbox of macOS is not available here, and scripts in this language never run without it.";

/// Set when the daemon stops: nothing starts any more.
static STOPPED: AtomicBool = AtomicBool::new(false);
/// The leaders of all groups and when they started, also of one whose sandbox
/// isn't up yet.
static LEADERS: Mutex<BTreeMap<i32, u64>> = Mutex::new(BTreeMap::new());

fn leaders() -> MutexGuard<'static, BTreeMap<i32, u64>> {
    LEADERS.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Limits {
    pub time: Duration,
    /// Processor time of each process, over all its threads.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub cpu_secs: u64,
    /// Of all processes together.
    pub memory: u64,
    /// Of all files together that it leaves in its folder.
    pub disk: u64,
    /// May start other programs.
    pub forks: bool,
}

impl Limits {
    pub const fn script(forks: bool) -> Self {
        Self {
            time: crate::scripts::SCRIPT_TIMEOUT,
            cpu_secs: 20,
            memory: crate::scripts::CHILD_MEMORY_CAP,
            disk: 64 * MIB,
            forks,
        }
    }

    pub const COMPILER: Self = Self {
        time: Duration::from_secs(60),
        cpu_secs: 480,
        memory: 3 * 1024 * MIB,
        disk: 1024 * MIB,
        forks: true,
    };
}

pub(super) struct Job<'a> {
    pub program: &'a Path,
    pub args: Vec<String>,
    pub env: Vec<(&'static str, String)>,
    pub cwd: &'a Path,
    /// Its own folder: its home and its temporary files.
    pub work: &'a Path,
    pub tool: &'a [PathBuf],
    pub read: Vec<PathBuf>,
    pub write: Vec<PathBuf>,
    pub limits: Limits,
    /// The mark of this daemon ([`super::ScriptHost`]).
    pub mark: &'a str,
}

#[derive(Debug, PartialEq)]
pub(super) enum End {
    Code(i32),
    Signal(i32),
    /// It reported its own failure ([`Session::failed`]).
    Failed,
    /// Otto ended it: why.
    Stopped(String),
}

pub(super) struct Ran {
    pub end: End,
    pub output: Vec<u8>,
}

pub(super) async fn run(
    job: Job<'_>,
    mut session: Option<&mut Session<'_>>,
) -> Result<Ran, String> {
    if !otto_sandbox::is_supported() {
        return Err(NO_SANDBOX.into());
    }
    if STOPPED.load(Ordering::SeqCst) {
        return Err("Otto is stopping.".into());
    }
    let own = format!("otto.script.run.{}", uuid::Uuid::new_v4().simple());
    let policy = SandboxPolicy::for_script(&ScriptAccess {
        tool: job.tool,
        read: &job.read,
        write: &job.write,
        fork: job.limits.forks,
        marks: &[job.mark.to_string(), own.clone()],
    });
    let (sandbox, args) = policy.wrap(&job.program.to_string_lossy(), &job.args);
    let home = job.work.to_string_lossy().into_owned();
    let mut command = Command::new("/bin/bash");
    command
        .args(["-c", REWIRE, "otto", &sandbox])
        .args(args)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "en_US.UTF-8")
        .env("HOME", &home)
        .env("TMPDIR", &home)
        .envs(job.env)
        .current_dir(job.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    sys::limit(&mut command, &job.limits);
    let from = sys::now();
    let mut child = command
        .spawn()
        .map_err(|e| format!("the script could not be started: {e}"))?;
    let group = Group::new(child.id().unwrap_or(0) as i32, own, from);
    if STOPPED.load(Ordering::SeqCst) {
        return Err("Otto is stopping.".into());
    }
    let (Some(mut answers), Some(mut questions), Some(mut printed)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Err("the script could not be started: no pipes".into());
    };

    let mut output = Vec::new();
    let mut sent = 0;
    let end = {
        let talk = async {
            let (mut asks, mut prints) = (true, true);
            let mut bytes = vec![0; 16 * 1024];
            loop {
                tokio::select! {
                    n = questions.read(&mut bytes), if asks => {
                        let n = n.unwrap_or(0);
                        asks = n > 0;
                        sent += n;
                        if let Some(session) = session.as_deref_mut() {
                            let reply = session.hear(&bytes[..n]);
                            if session.failed.is_some() {
                                return End::Failed;
                            }
                            // Gone already: its exit is next.
                            let _ = answers.write_all(&reply).await;
                        }
                    }
                    n = printed.read_buf(&mut output), if prints => {
                        prints = n.unwrap_or(0) > 0;
                    }
                    status = child.wait() => {
                        return match status {
                            Ok(status) => ended(status),
                            Err(e) => End::Stopped(format!("the script runner failed: {e}")),
                        };
                    }
                }
                if output.len() + sent > OUTPUT_CAP {
                    return End::Stopped(format!(
                        "stopped: it wrote more than {} MiB",
                        OUTPUT_CAP as u64 / MIB
                    ));
                }
            }
        };
        tokio::select! {
            end = talk => end,
            why = group.watch(&job.limits, job.work) => End::Stopped(why),
            () = tokio::time::sleep(job.limits.time) => End::Stopped(format!(
                "stopped after {} seconds",
                job.limits.time.as_secs()
            )),
        }
    };
    // Whatever it started ends with it, which also closes the pipes.
    drop(tokio::task::spawn_blocking(move || drop(group)).await);
    let rest = async {
        drain(&mut printed, &mut output).await;
        let mut last = Vec::new();
        drain(&mut questions, &mut last).await;
        last
    };
    let last = tokio::time::timeout(Duration::from_secs(2), rest).await;
    if let (Some(session), Ok(last)) = (session, last) {
        session.hear(&last);
    }
    Ok(Ran { end, output })
}

fn ended(status: std::process::ExitStatus) -> End {
    use std::os::unix::process::ExitStatusExt;
    match (status.code(), status.signal()) {
        (Some(code), _) => End::Code(code),
        (None, signal) => End::Signal(signal.unwrap_or(0)),
    }
}

async fn drain(from: &mut (impl AsyncRead + Unpin), into: &mut Vec<u8>) {
    let left = OUTPUT_CAP.saturating_sub(into.len()) as u64;
    let _ = from.take(left).read_to_end(into).await;
}

/// The processes of one run. Its mark is in the sandbox profile, which every
/// process it starts inherits for good, also one that left the process group.
struct Group {
    leader: i32,
    mark: String,
    /// Nothing that started before is part of it.
    from: u64,
}

impl Group {
    fn new(leader: i32, mark: String, from: u64) -> Self {
        // One that has no start is gone already.
        if let Some(started) = sys::started(leader) {
            leaders().insert(leader, started);
        }
        Self { leader, mark, from }
    }

    /// Why it had to be stopped: it took too much memory or disk.
    async fn watch(&self, limits: &Limits, folder: &Path) -> String {
        let mut round = 0_u32;
        loop {
            tokio::time::sleep(SAMPLE_EVERY).await;
            let mut all = sys::marked(&self.mark);
            if !all.contains(&self.leader) {
                all.push(self.leader);
            }
            let memory: u64 = all.iter().map(|pid| sys::memory(*pid)).sum();
            if memory > limits.memory {
                return format!(
                    "stopped: it used more than {} MiB of memory",
                    limits.memory / MIB
                );
            }
            round += 1;
            if !round.is_multiple_of(5) {
                continue;
            }
            let (folder, most) = (folder.to_path_buf(), limits.disk);
            let look = move || super::cache::size_over(&folder, most);
            if tokio::task::spawn_blocking(look).await.unwrap_or(false) {
                return format!(
                    "stopped: it wrote more than {} MiB to its folder",
                    limits.disk / MIB
                );
            }
        }
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        if let Some(started) = leaders().remove(&self.leader) {
            kill_group(self.leader, started);
        }
        kill_marked(&self.mark, self.from..=u64::MAX);
    }
}

/// End the group of `leader` if that is still the process that `started` then.
/// If it is gone its number can belong to anybody; what is left of the group
/// has the mark.
fn kill_group(leader: i32, started: u64) {
    if leader > 1 && sys::started(leader) == Some(started) {
        sys::kill(-leader);
    }
}

/// End every process of a mark that started in `time`, also those started
/// meanwhile. Each is looked at again right before: on a doubt it stays.
fn kill_marked(mark: &str, time: RangeInclusive<u64>) {
    for _ in 0..100 {
        let mut any = false;
        for pid in sys::marked(mark) {
            if sys::is_ours(pid, mark, &time) {
                any = true;
                sys::kill(pid);
            }
        }
        if !any {
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    tracing::warn!("processes of a script could not be ended");
}

#[cfg(test)]
pub(super) fn left(mark: &str) -> Vec<i32> {
    sys::marked(mark)
}

/// Processes a daemon that crashed left behind.
pub(super) fn sweep(mark: &str) {
    kill_marked(mark, 0..=sys::now());
}

/// End every script of this daemon and start no other.
pub(super) fn stop(mark: &str) {
    STOPPED.store(true, Ordering::SeqCst);
    for (leader, started) in leaders().iter() {
        kill_group(*leader, *started);
    }
    kill_marked(mark, 0..=u64::MAX);
}

#[cfg(target_os = "macos")]
mod sys {
    use std::ffi::{c_char, c_int, CStr, CString};
    use std::ops::RangeInclusive;

    use super::Limits;

    const PROC_UID_ONLY: u32 = 4;
    /// A global mach name, and no line in the system log about the question.
    const NAME_NO_REPORT: c_int = 2 | 0x4000_0000;

    extern "C" {
        fn sandbox_check(pid: c_int, operation: *const c_char, kind: c_int, ...) -> c_int;
        fn mach_absolute_time() -> u64;
    }

    fn own_processes() -> Vec<i32> {
        let uid = unsafe { libc::getuid() };
        let mut pids = vec![0_i32; 4096];
        loop {
            let room = std::mem::size_of_val(pids.as_slice()) as c_int;
            let used =
                unsafe { libc::proc_listpids(PROC_UID_ONLY, uid, pids.as_mut_ptr().cast(), room) };
            if used < room || pids.len() > 1 << 20 {
                pids.truncate(used.max(0) as usize / size_of::<i32>());
                pids.retain(|pid| *pid > 0);
                return pids;
            }
            pids.resize(pids.len() * 2, 0);
        }
    }

    /// The processes whose sandbox lets them look up `mark`. A process outside
    /// a sandbox may look up any name, one that has ended none. So the first
    /// question is whether it is refused another name: from then on it can only
    /// be a script or gone. The other way round, one that ends or enters
    /// another sandbox between the two questions would look like a script.
    fn has_mark(pid: i32, mark: &CStr) -> bool {
        let may = |name: &CStr| unsafe {
            sandbox_check(pid, c"mach-lookup".as_ptr(), NAME_NO_REPORT, name.as_ptr()) == 0
        };
        !may(c"otto.script.none") && may(mark)
    }

    pub fn marked(mark: &str) -> Vec<i32> {
        let Ok(mark) = CString::new(mark) else {
            return Vec::new();
        };
        let me = std::process::id() as i32;
        let mut pids = own_processes();
        pids.retain(|pid| *pid != me && has_mark(*pid, &mark));
        pids
    }

    /// Whether `pid` has the mark, started in `time`, and was one and the same
    /// process while that was asked.
    pub fn is_ours(pid: i32, mark: &str, time: &RangeInclusive<u64>) -> bool {
        let (Ok(mark), Some(start)) = (CString::new(mark), started(pid)) else {
            return false;
        };
        pid > 1 && time.contains(&start) && has_mark(pid, &mark) && started(pid) == Some(start)
    }

    /// The clock of [`started`]: nobody sets it back.
    pub fn now() -> u64 {
        unsafe { mach_absolute_time() }
    }

    /// When `pid` started; `None` when it has ended.
    pub fn started(pid: i32) -> Option<u64> {
        usage(pid).map(|usage| usage.ri_proc_start_abstime)
    }

    fn usage(pid: i32) -> Option<libc::rusage_info_v2> {
        let mut usage: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
        let at = std::ptr::from_mut(&mut usage).cast();
        let got = unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V2, at) };
        (got == 0).then_some(usage)
    }

    pub fn memory(pid: i32) -> u64 {
        usage(pid).map_or(0, |usage| usage.ri_phys_footprint)
    }

    /// A process, or with a negative number its group.
    pub fn kill(pid: i32) {
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }

    pub fn limit(command: &mut tokio::process::Command, limits: &Limits) {
        let mut set = vec![
            (libc::RLIMIT_CORE, 0),
            (libc::RLIMIT_CPU, limits.cpu_secs),
            (libc::RLIMIT_FSIZE, limits.disk),
            (libc::RLIMIT_NOFILE, 1024),
        ];
        if limits.forks {
            // Counted over all processes of this user.
            set.push((libc::RLIMIT_NPROC, own_processes().len() as u64 + 128));
        }
        let open = unsafe { libc::getdtablesize() }.min(65_536);
        // SAFETY: only setrlimit and fcntl, both async-signal-safe.
        unsafe {
            command.pre_exec(move || {
                for (what, most) in &set {
                    let mut limit: libc::rlimit = std::mem::zeroed();
                    libc::getrlimit(*what, &mut limit);
                    limit.rlim_cur = (*most).min(limit.rlim_max);
                    limit.rlim_max = limit.rlim_cur;
                    if libc::setrlimit(*what, &limit) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                // No open file of the daemon goes along, whoever opened it.
                for fd in 3..open {
                    libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
                }
                Ok(())
            });
        }
    }
}

/// Never reached: without the sandbox of macOS nothing starts.
#[cfg(not(target_os = "macos"))]
mod sys {
    pub fn marked(_mark: &str) -> Vec<i32> {
        Vec::new()
    }
    pub fn memory(_pid: i32) -> u64 {
        0
    }
    pub fn kill(_pid: i32) {}
    pub fn is_ours(_pid: i32, _mark: &str, _time: &std::ops::RangeInclusive<u64>) -> bool {
        false
    }
    pub fn now() -> u64 {
        0
    }
    pub fn started(_pid: i32) -> Option<u64> {
        None
    }
    pub fn limit(_command: &mut tokio::process::Command, _limits: &super::Limits) {}
}

#[cfg(all(test, target_os = "macos"))]
#[allow(clippy::disallowed_methods)] // fixtures: blocking is fine here
mod tests {
    use super::*;
    use std::process::{Child, Command};

    /// A process that carries `mark`, as a script does.
    fn carrying(mark: &str) -> Child {
        let profile = format!(
            "(version 1)(allow default)(deny mach-lookup)(allow mach-lookup (global-name \"{mark}\"))"
        );
        let mut command = Command::new("/usr/bin/sandbox-exec");
        let child = command.args(["-p", &profile, "/bin/sleep", "60"]).spawn();
        let child = child.unwrap();
        while !sys::marked(mark).contains(&(child.id() as i32)) {
            std::thread::sleep(Duration::from_millis(5));
        }
        child
    }

    fn runs(child: &mut Child) -> bool {
        std::thread::sleep(Duration::from_millis(50));
        child.try_wait().unwrap().is_none()
    }

    #[test]
    fn only_a_process_with_the_mark_that_started_in_time_is_ended() {
        if !otto_sandbox::is_supported() {
            return;
        }
        let mark = format!("otto.script.run.{}", uuid::Uuid::new_v4().simple());
        let before = sys::now();
        let mut child = carrying(&mark);
        let after = sys::now();
        // Older than the run, newer than the sweep, another mark: it stays.
        kill_marked(&mark, after..=u64::MAX);
        kill_marked(&mark, 0..=before);
        kill_marked("otto.script.run.other", 0..=u64::MAX);
        assert!(runs(&mut child));
        let pid = child.id() as i32;
        assert!(!sys::is_ours(pid, "otto.script.run.other", &(0..=u64::MAX)));
        // Its start is the same through the sandbox and the program in it.
        kill_marked(&mark, before..=after);
        assert!(!runs(&mut child));
        assert_eq!(sys::started(pid), None);
    }

    #[test]
    fn a_group_is_ended_only_with_the_leader_it_was_made_for() {
        use std::os::unix::process::CommandExt;
        let mut command = Command::new("/bin/sleep");
        let mut child = command.arg("60").process_group(0).spawn().unwrap();
        let pid = child.id() as i32;
        let started = sys::started(pid).unwrap();
        // The number was given to another process meanwhile.
        kill_group(pid, started - 1);
        assert!(runs(&mut child));
        kill_group(pid, started);
        assert!(!runs(&mut child));
    }
}
