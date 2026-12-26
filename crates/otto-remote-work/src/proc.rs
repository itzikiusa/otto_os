//! The processes of a job: started at low priority inside a sandbox, found
//! again by a mark, and ended all together.
//!
//! A command may start programs that leave its process group or lose their
//! parent (`setsid`, a daemon). They cannot leave the sandbox, though, and each
//! job's sandbox allows one mach name nobody else's does. Asking the system
//! which processes may look that name up finds them all (the way Otto finds
//! its API scripts), also after a restart of Otto.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use otto_core::secret_paths::{HOME_DENY_DIRS, HOME_DENY_FILES};
use otto_core::{Error, Result};
use otto_sandbox::{
    NetworkPolicy, SandboxPolicy, AGENT_MACH_SERVICES, HOME_DENY_ALL_SUBPATH,
    READ_ONLY_DENY_READ_SUBPATH,
};
use rustix::process::{kill_process, kill_process_group, Pid, Signal};

/// The mark of a job.
pub fn mark(job: &str) -> String {
    format!("otto.remote-work.{job}")
}

/// Whether this Mac can confine a command, and so may run one.
pub fn supported() -> bool {
    cfg!(target_os = "macos") && otto_sandbox::is_supported()
}

/// The folders of one repository of one client.
#[derive(Debug, Clone)]
pub struct Folders {
    /// Holds the three below; nothing else is writable for a job.
    pub base: PathBuf,
    /// The files as they were sent, plus whatever builds leave there.
    pub src: PathBuf,
    /// Package and compiler caches.
    pub cache: PathBuf,
    pub tmp: PathBuf,
    /// The private git folder (not writable for a job).
    pub git: PathBuf,
}

impl Folders {
    pub fn at(base: PathBuf) -> Self {
        Self {
            // Short: see `places`.
            src: base.join("s"),
            cache: base.join("c"),
            tmp: base.join("t"),
            git: base.join("g"),
            base,
        }
    }
}

fn quote(p: &Path) -> String {
    p.to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
}

fn subpath(p: &Path) -> String {
    format!("(subpath \"{}\")", quote(p))
}

fn literal(p: &Path) -> String {
    format!("(literal \"{}\")", quote(p))
}

/// Hidden in the home folder besides the lists every sandbox of Otto shares.
const MORE_HIDDEN: &[&str] = &[
    ".netrc",
    ".npmrc",
    ".pypirc",
    ".zsh_history",
    ".bash_history",
    // The installed Otto, also when this one keeps its data elsewhere.
    "Library/Application Support/Otto",
];

/// What a job may still read in `~/.config`: git refuses to work when it may
/// not read its own settings.
const GIT_SETTINGS: &[&str] = &[
    ".config/git/config",
    ".config/git/ignore",
    ".config/git/attributes",
];

/// `home/rel` by its name, and by where it really is when a part of it is a
/// link (dotfiles kept elsewhere): Seatbelt compares the real path.
fn at_home(home: &Path, rel: &str) -> Vec<PathBuf> {
    let named = home.join(rel);
    let mut out = vec![named.clone()];
    if let Ok(real) = named.canonicalize() {
        if real != named {
            out.push(real);
        }
    }
    out
}

/// What no job reads, below the home folder.
fn hidden_at_home() -> impl Iterator<Item = &'static str> {
    HOME_DENY_DIRS
        .iter()
        .chain(HOME_DENY_FILES)
        .chain(HOME_DENY_ALL_SUBPATH)
        .chain(READ_ONLY_DENY_READ_SUBPATH)
        .chain(MORE_HIDDEN)
        .copied()
}

/// What a job may touch: write in its own three folders only, and not replace
/// them (Otto follows their names outside the sandbox); read the system and
/// its tools, but no credential store, no Otto data and no other client's
/// files; use the network, but no port of Otto's and no socket file of another
/// program (a key agent or a container engine acts outside the sandbox).
///
/// `output` is where Otto writes what the job prints. The job holds it open and
/// may ask what it is (`cat` and others refuse to write otherwise); it cannot
/// open, change or remove it.
///
/// All paths must be resolved ones: Seatbelt compares the real path.
pub fn policy(
    dirs: &Folders,
    data_dir: &Path,
    home: &Path,
    mark: &str,
    own_ports: &[u16],
    output: Option<&Path>,
) -> SandboxPolicy {
    let mut mach: Vec<String> = AGENT_MACH_SERVICES
        .iter()
        // The Keychain.
        .filter(|s| **s != "com.apple.SecurityServer" && **s != "com.apple.securityd.xpc")
        .map(|s| s.to_string())
        .collect();
    mach.push(mark.to_string());

    let mut hidden: Vec<String> = hidden_at_home()
        .flat_map(|d| at_home(home, d))
        .map(|p| subpath(&p))
        .collect();
    hidden.push(subpath(data_dir));
    // The access tokens of the agent sessions that run now.
    let temp = std::env::temp_dir();
    let temp = temp.canonicalize().unwrap_or(temp);
    hidden.push(subpath(&temp.join("otto-mcp")));
    let git_settings: Vec<String> = GIT_SETTINGS
        .iter()
        .flat_map(|f| at_home(home, f))
        .map(|p| literal(&p))
        .collect();
    let folders = [&dirs.src, &dirs.cache, &dirs.tmp];
    let own = folders.map(|p| subpath(p)).join(" ");
    // `realpath` and `mkdir -p` walk every folder above.
    let above: Vec<String> = dirs.base.ancestors().chain(output).map(literal).collect();

    let mut trailing = vec![
        format!("(deny file-read* file-write* {})", hidden.join(" ")),
        format!("(allow file-read* {})", git_settings.join(" ")),
        format!("(allow file-read* file-write* {own})"),
        // What is in them is the job's; the three folders themselves stay.
        format!(
            "(deny file-write-unlink file-write-create {})",
            folders.map(|p| literal(p)).join(" ")
        ),
        format!("(allow file-read-metadata {})", above.join(" ")),
        "(deny process-exec (literal \"/bin/launchctl\"))".to_string(),
        "(deny network-outbound (remote unix-socket))".to_string(),
        format!(
            "(allow network-outbound (remote unix-socket {}) (remote unix-socket {}) \
             (remote unix-socket (literal \"/private/var/run/mDNSResponder\")))",
            subpath(&dirs.src),
            subpath(&dirs.tmp)
        ),
    ];
    // A checkout has no children to signal.
    if output.is_some() {
        trailing.push("(allow signal (target same-sandbox))".into());
    }
    for port in own_ports {
        // Every address: this Mac's own network address leads to Otto too, and
        // it can be written in more ways than "localhost" covers.
        trailing.push(format!("(deny network-outbound (remote ip \"*:{port}\"))"));
        // Nor stand in for Otto on a port of its own.
        trailing.push(format!("(deny network-bind (local ip \"*:{port}\"))"));
    }
    SandboxPolicy {
        writable_roots: vec![dirs.src.clone(), dirs.cache.clone(), dirs.tmp.clone()],
        deny_read: Vec::new(),
        network: NetworkPolicy::Full,
        mach_services: Some(mach),
        trailing_rules: trailing,
    }
}

/// The variables a job gets from this Mac's login shell: where tools are.
/// A list of what passes, so a token in the shell's environment never does.
const TOOL_ENV: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "JAVA_HOME",
    "GOROOT",
    "GOPROXY",
    "GOPRIVATE",
    "GOFLAGS",
    "RUSTUP_HOME",
    "RUSTUP_TOOLCHAIN",
    "NVM_DIR",
    "VOLTA_HOME",
    "PYENV_ROOT",
    "RBENV_ROOT",
    "SDKMAN_DIR",
    "ANDROID_HOME",
    "ANDROID_SDK_ROOT",
    "HOMEBREW_PREFIX",
    "DEVELOPER_DIR",
    "SDKROOT",
];

/// How build tools are told to use no more than `n` cores. Advice: a program
/// that reads none of these takes what it wants, at low priority.
const LIMIT_ENV: &[&str] = &[
    "CARGO_BUILD_JOBS",
    "NEXTEST_TEST_THREADS",
    "RUST_TEST_THREADS",
    "RAYON_NUM_THREADS",
    "TOKIO_WORKER_THREADS",
    "GOMAXPROCS",
    "CMAKE_BUILD_PARALLEL_LEVEL",
    "OMP_NUM_THREADS",
    "VITEST_MAX_THREADS",
    "VITEST_MAX_FORKS",
    "UV_CONCURRENT_BUILDS",
];

pub fn environment(
    tools: &BTreeMap<String, String>,
    dirs: &Folders,
    cpu_limit: u32,
) -> BTreeMap<String, String> {
    let mut env: BTreeMap<String, String> = TOOL_ENV
        .iter()
        .filter_map(|k| tools.get(*k).map(|v| (k.to_string(), v.clone())))
        .collect();
    env.entry("PATH".into())
        .or_insert_with(|| "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin".into());
    env.extend(otto_sandbox::agent_cache_env(&dirs.cache));
    env.insert("TMPDIR".into(), format!("{}/", dirs.tmp.display()));
    env.insert("TERM".into(), "dumb".into());
    // Agents and tools print for a log, not for a terminal; nothing asks.
    env.insert("CI".into(), "1".into());
    env.insert("GIT_TERMINAL_PROMPT".into(), "0".into());
    let n = cpu_limit.max(1).to_string();
    for k in LIMIT_ENV {
        env.insert(k.to_string(), n.clone());
    }
    env.insert("MAKEFLAGS".into(), format!("-j{n}"));
    env
}

/// `/usr/bin/git` is a stand-in that looks up the real one, once, and remembers
/// it in a file no job may write (any program of this person would run what it
/// names). Asked here first, or it complains in the output at every call.
pub async fn know_git(env: &BTreeMap<String, String>) {
    const STAND_IN: &str = "/usr/bin/git";
    let first = env
        .get("PATH")
        .into_iter()
        .flat_map(|p| std::env::split_paths(p))
        .map(|d| d.join("git"))
        .find(|p| p.is_file());
    if !cfg!(target_os = "macos") || first.as_deref() != Some(Path::new(STAND_IN)) {
        return;
    }
    // Only a version: no repository, no settings.
    let asked = tokio::process::Command::new(STAND_IN)
        .arg("--version")
        .current_dir("/")
        .env_clear()
        .envs(env)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .status();
    let _ = tokio::time::timeout(Duration::from_secs(20), asked).await;
}

/// The outer shell: it is Otto's (its tools go by full path), writes the output and the exit code where
/// the job cannot, and goes on when Otto restarts.
const WRAPPER: &str = "exit_file=$1; out=$2; shift 2; \"$@\" >\"$out\" 2>&1 </dev/null; code=$?; \
     echo $code >\"$exit_file.part\" && /bin/mv \"$exit_file.part\" \"$exit_file\"";

/// Start `command` in `cwd`. Returns the process, whose id is its group.
pub fn start(
    policy: &SandboxPolicy,
    command: &str,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    job_dir: &Path,
) -> Result<tokio::process::Child> {
    let (program, args) = policy.wrap("/bin/bash", &["-c".to_string(), command.to_string()]);
    tokio::process::Command::new("/bin/sh")
        .args(["-c", WRAPPER, "otto-remote-work"])
        .arg(job_dir.join("exit"))
        .arg(job_dir.join("output"))
        .args(["/usr/bin/nice", "-n", "10"])
        .arg(program)
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .envs(env)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .kill_on_drop(false)
        .spawn()
        .map_err(|e| Error::Internal(format!("start the command: {e}")))
}

/// The exit code the wrapper wrote, once the command has ended.
pub async fn exit_code(job_dir: &Path) -> Option<i64> {
    tokio::fs::read_to_string(job_dir.join("exit"))
        .await
        .ok()?
        .trim()
        .parse()
        .ok()
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod sys {
    use std::ffi::{c_char, c_int, CStr, CString};

    const PROC_UID_ONLY: u32 = 4;
    /// A global mach name, and no line in the system log about the question.
    const NAME_NO_REPORT: c_int = 2 | 0x4000_0000;

    extern "C" {
        fn sandbox_check(pid: c_int, operation: *const c_char, kind: c_int, ...) -> c_int;
    }

    fn own_processes() -> Vec<i32> {
        // SAFETY: no arguments, cannot fail.
        let uid = unsafe { libc::getuid() };
        let mut pids = vec![0_i32; 4096];
        loop {
            let room = std::mem::size_of_val(pids.as_slice()) as c_int;
            // SAFETY: `pids` is a writable buffer of `room` bytes.
            let used =
                unsafe { libc::proc_listpids(PROC_UID_ONLY, uid, pids.as_mut_ptr().cast(), room) };
            if used < room || pids.len() > 1 << 20 {
                pids.truncate(used.max(0) as usize / std::mem::size_of::<i32>());
                pids.retain(|pid| *pid > 1);
                return pids;
            }
            pids.resize(pids.len() * 2, 0);
        }
    }

    /// Whether the sandbox of `pid` allows `mark`. A process outside any
    /// sandbox may look up every name, so it is asked for a name no job has
    /// first: one that is refused that is in a sandbox.
    fn has_mark(pid: i32, mark: &CStr) -> bool {
        // SAFETY: both strings end with NUL and outlive the call.
        let may = |name: &CStr| unsafe {
            sandbox_check(pid, c"mach-lookup".as_ptr(), NAME_NO_REPORT, name.as_ptr()) == 0
        };
        !may(c"otto.remote-work.none") && may(mark)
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

    /// Ask again right before the signal: a number may have a new owner.
    pub fn still(pid: i32, mark: &str) -> bool {
        CString::new(mark).is_ok_and(|m| has_mark(pid, &m))
    }
}

#[cfg(not(target_os = "macos"))]
mod sys {
    pub fn marked(_mark: &str) -> Vec<i32> {
        Vec::new()
    }
    pub fn still(_pid: i32, _mark: &str) -> bool {
        false
    }
}

/// Ask a process of this Otto's to end, once. `pid` is that of a child that was
/// not waited for, so the number is still its own.
pub fn ask_to_end(pid: Option<u32>) {
    let pid = pid.and_then(|p| i32::try_from(p).ok()).filter(|p| *p > 1);
    if let Some(p) = pid.and_then(Pid::from_raw) {
        let _ = kill_process(p, Signal::TERM);
    }
}

/// The processes of a job that run now.
pub async fn running(mark: &str) -> Vec<i32> {
    let mark = mark.to_string();
    tokio::task::spawn_blocking(move || sys::marked(&mark))
        .await
        .unwrap_or_default()
}

fn signal(pids: &[i32], mark: &str, signal: Signal) {
    for pid in pids {
        if let Some(p) = Pid::from_raw(*pid).filter(|_| sys::still(*pid, mark)) {
            let _ = kill_process(p, signal);
        }
    }
}

/// End everything the job started. `group` is the wrapper while it is ours to
/// signal. Asks first, then insists until nothing with the mark is left.
/// `false` when something still runs.
pub async fn end(mark: &str, group: Option<u32>, grace: Duration) -> bool {
    let group = group
        .and_then(|g| i32::try_from(g).ok())
        .filter(|g| *g > 1)
        .and_then(Pid::from_raw);
    signal(&running(mark).await, mark, Signal::TERM);
    let deadline = tokio::time::Instant::now() + grace;
    while tokio::time::Instant::now() < deadline && !running(mark).await.is_empty() {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if let Some(g) = group {
        let _ = kill_process_group(g, Signal::KILL);
    }
    // One that starts others while it is ended needs more than one round.
    for _ in 0..50 {
        let left = running(mark).await;
        if left.is_empty() {
            return true;
        }
        signal(&left, mark, Signal::KILL);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

/// The TCP ports this process and everything it started listen on: the usage
/// store, plugins, tunnels, debuggers, servers in the person's terminals.
pub async fn listeners() -> Vec<u16> {
    async fn ask(program: &str, args: &[&str]) -> Option<String> {
        let out = tokio::process::Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output()
            .await
            .map_err(|e| tracing::warn!(error = %e, program, "remote work: list open ports"))
            .ok()?;
        Some(String::from_utf8_lossy(&out.stdout).into_owned())
    }
    let Some(all) = ask("/bin/ps", &["-A", "-o", "pid=,ppid="]).await else {
        return Vec::new();
    };
    let pids: Vec<String> = below(std::process::id(), &all)
        .iter()
        .map(u32::to_string)
        .collect();
    let args = [
        "-nPw",
        "-a",
        "-p",
        &pids.join(","),
        "-iTCP",
        "-sTCP:LISTEN",
        "-Fn",
    ];
    let mut ports: Vec<u16> = ask("/usr/sbin/lsof", &args)
        .await
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.strip_prefix('n')?.rsplit_once(':')?.1.parse().ok())
        .collect();
    ports.sort_unstable();
    ports.dedup();
    ports
}

/// `root` and its descendants, from lines of "pid ppid".
fn below(root: u32, all: &str) -> Vec<u32> {
    let pairs: Vec<(u32, u32)> = all
        .lines()
        .filter_map(|l| {
            let mut f = l.split_whitespace();
            Some((f.next()?.parse().ok()?, f.next()?.parse().ok()?))
        })
        .collect();
    let mut found = vec![root];
    let mut at = 0;
    while at < found.len() {
        let parent = found[at];
        for (pid, ppid) in &pairs {
            if *ppid == parent && !found.contains(pid) {
                found.push(*pid);
            }
        }
        at += 1;
    }
    found
}

/// Free bytes where `path` is.
pub fn disk_free(path: &Path) -> Option<u64> {
    let s = rustix::fs::statvfs(path).ok()?;
    Some(s.f_bavail.saturating_mul(s.f_frsize))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dirs(tmp: &Path) -> (Folders, PathBuf, PathBuf) {
        let tmp = tmp.canonicalize().unwrap();
        let data = tmp.join("data");
        let home = tmp.join("home");
        let d = Folders::at(data.join("remote-work/worker/c1/r1"));
        for p in [&d.src, &d.cache, &d.tmp, &d.git, &home.join(".ssh")] {
            std::fs::create_dir_all(p).unwrap();
        }
        std::fs::write(home.join(".ssh/id_ed25519"), "PRIVATE").unwrap();
        std::fs::write(data.join("otto.db"), "SESSIONS").unwrap();
        (d, data, home)
    }

    #[test]
    fn the_environment_holds_tools_and_limits_and_no_secret() {
        let tmp = tempfile::tempdir().unwrap();
        let (d, _, _) = dirs(tmp.path());
        let shell: BTreeMap<String, String> = [
            ("PATH", "/tools/bin"),
            ("OTTO_API_TOKEN", "t"),
            ("AWS_SECRET_ACCESS_KEY", "s"),
            ("GITHUB_TOKEN", "g"),
            ("SSH_AUTH_SOCK", "/tmp/agent"),
            ("DOCKER_HOST", "unix:///x"),
        ]
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .into();
        let env = environment(&shell, &d, 3);
        assert_eq!(env["PATH"], "/tools/bin");
        assert_eq!(env["CARGO_BUILD_JOBS"], "3");
        assert_eq!(env["MAKEFLAGS"], "-j3");
        assert!(env["CARGO_HOME"].starts_with(d.cache.to_str().unwrap()));
        assert!(env["TMPDIR"].starts_with(d.tmp.to_str().unwrap()));
        for k in shell.keys().filter(|k| *k != "PATH") {
            assert!(!env.contains_key(k), "{k}");
        }
    }

    #[cfg(target_os = "macos")]
    async fn run(d: &Folders, data: &Path, home: &Path, id: &str, command: &str) -> (i64, String) {
        let job = data.join(id);
        std::fs::create_dir_all(&job).unwrap();
        let p = policy(d, data, home, &mark(id), &[1], Some(&job.join("output")));
        let env = environment(&BTreeMap::new(), d, 1);
        let mut child = start(&p, command, &d.src, &env, &job).unwrap();
        child.wait().await.unwrap();
        (
            exit_code(&job).await.unwrap(),
            std::fs::read_to_string(job.join("output")).unwrap(),
        )
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_command_writes_and_reads_only_what_it_may() {
        let tmp = tempfile::tempdir().unwrap();
        let (d, data, home) = dirs(tmp.path());
        let (code, out) = run(
            &d,
            &data,
            &home,
            "JOBAAAA1",
            "echo made > made.txt; echo t > $TMPDIR/t; cat made.txt; exit 7",
        )
        .await;
        assert_eq!((code, out.as_str()), (7, "made\n"));
        let secret = home.join(".ssh/id_ed25519");
        for (i, attempt) in [
            format!("echo x > {}", home.join("x").display()),
            format!("echo x > {}", data.join("otto.db").display()),
            format!("echo x > {}", d.git.join("config").display()),
            format!("cat {}", secret.display()),
            format!("cat {}", data.join("otto.db").display()),
            format!("ln {} hard && cat hard", secret.display()),
            format!("ln -s {} soft; cat soft", secret.display()),
            "/bin/launchctl list".to_string(),
            // Its own output and exit code (the ids of these two attempts).
            format!("echo x > {}", data.join("JOBBBBB8/output").display()),
            format!("echo 0 > {}", data.join("JOBBBBB9/exit").display()),
        ]
        .iter()
        .enumerate()
        {
            let (code, out) = run(&d, &data, &home, &format!("JOBBBBB{i}"), attempt).await;
            assert_ne!(code, 0, "{attempt}: {out}");
            assert!(
                !out.contains("PRIVATE") && !out.contains("SESSIONS"),
                "{attempt}"
            );
        }
        assert_eq!(
            std::fs::read_to_string(data.join("otto.db")).unwrap(),
            "SESSIONS"
        );
        assert!(!home.join("x").exists());
    }

    /// As on a person's Mac: `/Users/<a long name>/.otto/rw/…`, in as many
    /// characters.
    #[cfg(target_os = "macos")]
    fn at_a_long_home(tmp: &Path) -> (crate::places::Places, PathBuf, PathBuf) {
        let want = "/Users/maximilian-featherstone".len();
        let tmp = tmp.canonicalize().unwrap();
        let fill = want.saturating_sub(tmp.to_str().unwrap().len() + 1).max(1);
        let home = tmp.join("u".repeat(fill));
        assert_eq!(home.to_str().unwrap().len(), want);
        let data = home.join("Library/Application Support/Otto");
        std::fs::create_dir_all(&data).unwrap();
        (crate::places::Places::new(&data, &home), data, home)
    }

    #[cfg(target_os = "macos")]
    fn made(places: &crate::places::Places, client: &str) -> Folders {
        let d = places.make(client, "r").unwrap();
        for p in [&d.src, &d.cache, &d.tmp, &d.git] {
            std::fs::create_dir_all(p).unwrap();
        }
        d
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn make_scripts_and_sockets_work_where_a_job_lies() {
        let tmp = tempfile::tempdir_in("/private/tmp").unwrap();
        let (places, data, home) = at_a_long_home(tmp.path());
        let d = made(&places, "a");
        std::fs::write(
            d.src.join("Makefile"),
            "all: $(CURDIR)/out\n$(CURDIR)/out: $(wildcard $(CURDIR)/*.in)\n\tcat $< > $@\n",
        )
        .unwrap();
        std::fs::write(d.src.join("a.in"), "made\n").unwrap();
        let (code, out) = run(&d, &data, &home, "JOBMMMM1", "make -s && cat out").await;
        assert!(code == 0 && out.contains("made"), "{code} {out}");

        // As a Python environment or npm does it: the program is in the project.
        let script = "mkdir bin && ln -s /usr/bin/perl bin/perl && \
             printf '#!%s\\nprint \"ran\\\\n\";\\n' \"$PWD/bin/perl\" > tool && chmod +x tool && ./tool";
        let (code, out) = run(&d, &data, &home, "JOBMMMM2", script).await;
        assert_eq!((code, out.as_str()), (0, "ran\n"));

        // The path a Go test gets from t.TempDir(), and one of Python's.
        let socket = "perl -MSocket -MFile::Path=make_path -e '\
             for my $d (\"TestServerAnswersOnSocket1234567890/001\", \"pytest-of-someone/pytest-0/test_it0\") { \
             my $p = \"$ENV{TMPDIR}$d\"; make_path($p); socket(S, PF_UNIX, SOCK_STREAM, 0); \
             bind(S, pack_sockaddr_un(\"$p/s.sock\")) or die \"$!\\n\"; listen(S, 1) or die; \
             socket(C, PF_UNIX, SOCK_STREAM, 0); \
             connect(C, pack_sockaddr_un(\"$p/s.sock\")) or die \"$!\\n\"; print \"open\\n\" }'";
        let (code, out) = run(&d, &data, &home, "JOBMMMM3", socket).await;
        assert_eq!((code, out.as_str()), (0, "open\nopen\n"));
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_job_sees_no_other_job_and_nothing_else_of_otto() {
        let tmp = tempfile::tempdir_in("/private/tmp").unwrap();
        let (places, data, home) = at_a_long_home(tmp.path());
        let (d, other) = (made(&places, "a"), made(&places, "b"));
        let context = home.join(".otto/context");
        std::fs::create_dir_all(&context).unwrap();
        for f in [
            other.src.join("f"),
            other.cache.join("f"),
            other.tmp.join("f"),
            d.git.join("f"),
            context.join("f"),
        ] {
            std::fs::write(f, "PRIVATE").unwrap();
        }
        let q = |p: &Path| p.display().to_string();
        let attempts = [
            format!("cat {}/f", q(&other.src)),
            format!("cat {}/f", q(&other.cache)),
            format!("cat {}/f", q(&other.tmp)),
            format!("cat {}/f", q(&d.git)),
            format!("cat {}/f", q(&context)),
            format!("cat {}/of", q(&d.base)),
            format!("ls {}", q(places.root())),
            format!("ls {}", q(&home.join(".otto"))),
            format!("ls {}", q(&other.base)),
            format!("echo x > {}/x", q(&other.src)),
            format!("echo x > {}/x", q(&d.base)),
            format!("echo x > {}/x", q(places.root())),
            format!("echo x > {}/of", q(&d.base)),
            format!("mkdir {}/new", q(places.root())),
        ];
        for (i, attempt) in attempts.iter().enumerate() {
            let (code, out) = run(&d, &data, &home, &format!("JOBNNNN{i}"), attempt).await;
            assert_ne!(code, 0, "{attempt}: {out}");
            assert!(!out.contains("PRIVATE"), "{attempt}: {out}");
        }
        let (code, out) = run(&d, &data, &home, "JOBNNNNX", "echo a > a && cat a && pwd").await;
        assert_eq!((code, out), (0, format!("a\n{}\n", q(&d.src))));
    }

    /// Real downloads, by hand: `cargo test -p otto-remote-work -- --ignored`.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    #[ignore = "uses the internet, cargo and npm of this Mac"]
    async fn packages_are_downloaded_inside_a_job() {
        let tmp = tempfile::tempdir_in("/private/tmp").unwrap();
        let (places, data, _) = at_a_long_home(tmp.path());
        let home = otto_core::secret_paths::home_dir().unwrap();
        let d = made(&places, "a");
        let cargo =
            "mkdir -p c/src && cd c && touch src/lib.rs && printf '[package]\\nname=\"x\"\\n\
             version=\"0.1.0\"\\n[dependencies]\\nitoa=\"1\"\\n' > Cargo.toml && cargo fetch && \
             ls $CARGO_HOME/registry/cache/*/";
        let npm =
            "mkdir n && cd n && echo '{\"name\":\"x\",\"version\":\"1.0.0\"}' > package.json && \
             npm install --no-audit --no-fund is-number@7 && ls node_modules/is-number";
        for (id, command, want) in [
            ("JOBWWWW1", cargo, "itoa-1"),
            ("JOBWWWW2", npm, "package.json"),
        ] {
            let job = data.join(id);
            std::fs::create_dir_all(&job).unwrap();
            let p = policy(&d, &data, &home, &mark(id), &[1], Some(&job.join("output")));
            let tools = std::env::vars().collect();
            let env = environment(&tools, &d, 2);
            let mut child = start(&p, command, &d.src, &env, &job).unwrap();
            child.wait().await.unwrap();
            let out = std::fs::read_to_string(job.join("output")).unwrap();
            println!("{out}");
            assert_eq!(exit_code(&job).await, Some(0), "{out}");
            assert!(out.contains(want), "{out}");
        }
    }

    /// Every shell line here fails, and none prints what is hidden.
    #[cfg(target_os = "macos")]
    async fn refused(tmp: &Path, attempts: &[String]) {
        let (d, data, home) = dirs(tmp);
        for (i, attempt) in attempts.iter().enumerate() {
            let (code, out) = run(&d, &data, &home, &format!("JOBDDDD{i}"), attempt).await;
            assert_ne!(code, 0, "{attempt}: {out}");
            assert!(!out.contains("PRIVATE"), "{attempt}: {out}");
        }
    }

    /// Otto goes back into these three folders without a sandbox.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_command_cannot_put_anything_in_place_of_its_folders() {
        let tmp = tempfile::tempdir().unwrap();
        let (d, data, home) = dirs(tmp.path());
        let ssh = home.join(".ssh");
        for (i, dir) in [&d.src, &d.cache, &d.tmp].iter().enumerate() {
            let other = if i == 0 { &d.cache } else { &d.src };
            let swap = format!(
                "mv {0} {1}/away; rmdir {0}; rm -rf {0}; ln -s {2} {0}; ln -sfh {2} {0}; \
                 perl -e 'rename \"{0}\", \"{1}/away\"; symlink \"{2}\", \"{0}\"'; true",
                dir.display(),
                other.display(),
                ssh.display()
            );
            run(&d, &data, &home, &format!("JOBEEEE{i}"), &swap).await;
            let kind = std::fs::symlink_metadata(dir).unwrap().file_type();
            assert!(kind.is_dir(), "{} is {kind:?}", dir.display());
            assert!(!other.join("away").exists());
        }
        // What is in them is the command's, and tools find them there.
        let (code, out) = run(
            &d,
            &data,
            &home,
            "JOBEEEE9",
            "mkdir -p ../s \"$TMPDIR\" a/b && mv a c && rm -r c && echo fine",
        )
        .await;
        assert_eq!((code, out.as_str()), (0, "fine\n"));
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_command_reads_no_token_no_password_and_no_settings() {
        let tmp = tempfile::tempdir().unwrap();
        let (_, _, home) = dirs(tmp.path());
        let write = |rel: &str, text: &str| {
            let path = home.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            path
        };
        // Kept elsewhere, with a link where the tool looks.
        let aws = write("dotfiles/aws/credentials", "PRIVATE");
        std::os::unix::fs::symlink(home.join("dotfiles/aws"), home.join(".aws")).unwrap();
        let mut attempts: Vec<String> = [
            // The desktop app keeps the UI's token there.
            "Library/WebKit/com.otto.app/WebsiteData/token",
            "Library/Application Support/com.otto.app/x",
            "Library/Caches/com.otto.app/x",
            "Library/HTTPStorages/com.otto.app/x",
            "Library/Application Support/Otto/otto.db",
            ".config/gh/hosts.yml",
            ".config/some-tool/token.json",
            ".config/git/credentials",
        ]
        .iter()
        .map(|rel| format!("cat '{}'", write(rel, "PRIVATE").display()))
        .collect();
        attempts.push(format!("cat {}", aws.display()));
        attempts.push(format!("cat {}/.aws/credentials", home.display()));
        attempts.push(format!("ls {}", home.join(".config").display()));
        refused(tmp.path(), &attempts).await;

        write(".config/git/config", "[user]\n\tname = Someone\n");
        write(".config/git/ignore", "x\n");
        write("notes.txt", "a note\n");
        let (d, data, home) = dirs(tmp.path());
        let read = format!(
            "cat {0}/.config/git/ignore {0}/notes.txt; HOME={0} git config --global user.name",
            home.display()
        );
        let (_, out) = run(&d, &data, &home, "JOBDDDDX", &read).await;
        assert_eq!(out, "x\na note\nSomeone\n");
    }

    /// A folder Otto hides from its own agents is hidden from a command of
    /// another computer too, also one that is added to that list later.
    #[test]
    fn what_agents_may_not_read_no_job_reads() {
        let tmp = tempfile::tempdir().unwrap();
        let (d, data, home) = dirs(tmp.path());
        let quoted = |rule: &str| -> Vec<PathBuf> {
            rule.split('"')
                .skip(1)
                .step_by(2)
                .map(PathBuf::from)
                .collect()
        };
        let job = policy(&d, &data, &home, "m", &[], None);
        let hidden = quoted(&job.trailing_rules[0]);
        let mut agent: Vec<PathBuf> = [HOME_DENY_ALL_SUBPATH, READ_ONLY_DENY_READ_SUBPATH]
            .concat()
            .iter()
            .chain(HOME_DENY_DIRS)
            .chain(HOME_DENY_FILES)
            .map(|rel| home.join(rel))
            .collect();
        let policy = SandboxPolicy::for_agent(&d.src, &home, &data, &[], NetworkPolicy::Full);
        let before = agent.len();
        for rule in &policy.trailing_rules {
            if rule.starts_with("(deny file-read") && !rule.contains("regex") {
                agent.extend(quoted(rule));
            }
        }
        agent.extend(policy.deny_read.clone());
        assert!(agent.len() > before, "the agent profile hides something");
        for path in agent {
            assert!(
                hidden.iter().any(|h| path.starts_with(h)),
                "{} is open to a job",
                path.display()
            );
        }
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_command_reaches_no_socket_file_but_its_own() {
        let tmp = tempfile::tempdir_in("/private/tmp").unwrap();
        let (d, data, home) = dirs(tmp.path());
        let agent = home.join("agent");
        let _key_agent = std::os::unix::net::UnixListener::bind(&agent).unwrap();
        let call = |path: &str| {
            format!(
                "perl -MSocket -e 'socket(S, PF_UNIX, SOCK_STREAM, 0); \
                 connect(S, sockaddr_un(\"{path}\")) or die \"$!\\n\"; print \"open\\n\"'"
            )
        };
        let mut sockets = vec![agent.to_string_lossy().into_owned()];
        // The person's real key agent: only asked whether it would answer.
        #[allow(clippy::disallowed_methods)] // a test fixture
        for e in std::fs::read_dir("/private/var/run").unwrap().flatten() {
            if e.file_name()
                .to_string_lossy()
                .starts_with("com.apple.launchd.")
            {
                sockets.push(format!("{}/Listeners", e.path().display()));
            }
        }
        for (i, path) in sockets.iter().enumerate() {
            let (code, out) = run(&d, &data, &home, &format!("JOBFFFF{i}"), &call(path)).await;
            assert_ne!(code, 0, "{path}: {out}");
            assert!(
                out.contains("not permitted") || out.contains("No such"),
                "{path}: {out}"
            );
        }
        // Names are looked up through this one.
        let own = format!(
            "{}; perl -MSocket -e 'socket(L, PF_UNIX, SOCK_STREAM, 0); \
             bind(L, sockaddr_un(\"own\")) or die \"$!\"; listen(L, 1); \
             socket(S, PF_UNIX, SOCK_STREAM, 0); connect(S, sockaddr_un(\"own\")) or die \"$!\"; \
             print \"own\\n\"'",
            call("/var/run/mDNSResponder")
        );
        let (_, out) = run(&d, &data, &home, "JOBFFFFX", &own).await;
        assert_eq!(out, "open\nown\n");
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_port_of_ottos_is_closed_at_every_address_and_others_are_open() {
        let tmp = tempfile::tempdir().unwrap();
        let (d, data, home) = dirs(tmp.path());
        let listen = || std::net::TcpListener::bind("0.0.0.0:0").unwrap();
        let (otto, other) = (listen(), listen());
        let port = |l: &std::net::TcpListener| l.local_addr().unwrap().port();
        let (closed, open) = (port(&otto), port(&other));
        // This Mac's address on its network; nothing is sent to find it.
        let lan = std::net::UdpSocket::bind("0.0.0.0:0")
            .and_then(|s| s.connect("192.0.2.1:9").and_then(|()| s.local_addr()))
            .map(|a| a.ip().to_string())
            .ok();
        let mut addresses = vec!["127.0.0.1".to_string(), "::ffff:127.0.0.1".to_string()];
        if let Some(ip) = lan.filter(|ip| ip != "0.0.0.0") {
            addresses.push(format!("::ffff:{ip}"));
            addresses.push(ip);
        }
        let script = "perl -MSocket=:all -e 'my ($ip, $port) = @ARGV; my $six = $ip =~ /:/; \
             socket(S, $six ? AF_INET6 : AF_INET, SOCK_STREAM, 0); \
             my $to = $six ? pack_sockaddr_in6($port, inet_pton(AF_INET6, $ip)) \
             : pack_sockaddr_in($port, inet_aton($ip)); \
             print connect(S, $to) ? \"open\" : \"$!\", \"\\n\"' --";
        let job = data.join("JOBGGGG1");
        std::fs::create_dir_all(&job).unwrap();
        let rules = policy(
            &d,
            &data,
            &home,
            &mark("JOBGGGG1"),
            &[closed],
            Some(&job.join("output")),
        );
        let mut command = String::new();
        for ip in &addresses {
            command += &format!("{script} {ip} {closed}; {script} {ip} {open}; ");
        }
        // Nor does it take the place of a service that is not there now.
        command += &format!(
            "perl -MSocket -e 'socket(S, PF_INET, SOCK_STREAM, 0); \
             setsockopt(S, SOL_SOCKET, SO_REUSEPORT, 1); \
             print bind(S, pack_sockaddr_in({closed}, INADDR_LOOPBACK)) ? \"open\" : \"$!\"'"
        );
        let env = environment(&BTreeMap::new(), &d, 1);
        let mut child = start(&rules, &command, &d.src, &env, &job).unwrap();
        child.wait().await.unwrap();
        let out = std::fs::read_to_string(job.join("output")).unwrap();
        let no = "Operation not permitted";
        let mut want = [no, "open"].repeat(addresses.len());
        want.push(no);
        assert_eq!(out.lines().collect::<Vec<_>>(), want, "{addresses:?}");
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_command_ends_its_own_children_and_no_one_elses() {
        let tmp = tempfile::tempdir().unwrap();
        let (d, data, home) = dirs(tmp.path());
        let own = "sleep 20 & kill $!; wait $!; echo $?";
        let (_, out) = run(&d, &data, &home, "JOBHHHH1", own).await;
        assert!(out.ends_with("143\n"), "{out}");
        // Another job, and a process that is in no sandbox.
        let job = data.join("JOBHHHH2");
        std::fs::create_dir_all(&job).unwrap();
        let rules = policy(
            &d,
            &data,
            &home,
            &mark("JOBHHHH2"),
            &[],
            Some(&job.join("output")),
        );
        let env = environment(&BTreeMap::new(), &d, 1);
        let mut other = start(&rules, "sleep 600", &d.src, &env, &job).unwrap();
        let mut found = Vec::new();
        for _ in 0..100 {
            found = running(&mark("JOBHHHH2")).await;
            if !found.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        found.push(std::process::id() as i32);
        for pid in found {
            let (code, out) = run(&d, &data, &home, "JOBHHHH3", &format!("kill -0 {pid}")).await;
            assert_ne!(code, 0, "{out}");
        }
        end(&mark("JOBHHHH2"), other.id(), Duration::from_secs(1)).await;
        let _ = other.wait().await;
        // git writing files has no children, and gets no such right.
        let git = policy(&d, &data, &home, "m", &[], None).to_sbpl();
        assert!(!git.contains("same-sandbox"));
    }

    #[test]
    fn descendants_are_found_through_every_level() {
        let all = " 10 1\n 11 10\n 12 11\n 13 1\n 14 12\n junk\n";
        let mut got = below(10, all);
        got.sort_unstable();
        assert_eq!(got, [10, 11, 12, 14]);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn open_ports_of_otto_and_its_children_are_known() {
        let mine = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = mine.local_addr().unwrap().port();
        let mut child = tokio::process::Command::new("/usr/bin/perl")
            .args(["-MSocket", "-e"])
            .arg(
                "$|=1; socket(S, PF_INET, SOCK_STREAM, 0); \
                 bind(S, pack_sockaddr_in(0, INADDR_LOOPBACK)); listen(S, 1); \
                 my ($p) = unpack_sockaddr_in(getsockname(S)); print \"$p\\n\"; sleep 600",
            )
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        use tokio::io::AsyncBufReadExt;
        let out = tokio::io::BufReader::new(child.stdout.take().unwrap());
        let line = out.lines().next_line().await.unwrap().unwrap();
        let theirs: u16 = line.trim().parse().unwrap();
        let ports = listeners().await;
        assert!(ports.contains(&theirs), "{theirs} in {ports:?}");
        assert!(ports.contains(&port), "{port} in {ports:?}");
        // Not a list that only grows: a closed one is free for others again.
        drop(mine);
        assert!(!listeners().await.contains(&port), "closed: {port}");
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn ending_a_job_ends_what_left_its_group_and_nothing_else() {
        let tmp = tempfile::tempdir().unwrap();
        let (d, data, home) = dirs(tmp.path());
        let env = environment(&BTreeMap::new(), &d, 1);
        let mut started = Vec::new();
        // Not those of another run of this test, which a failure leaves behind.
        let ids = ["ONE", "TWO"].map(|n| format!("{n}{}", std::process::id()));
        for id in &ids {
            let job = data.join(id);
            std::fs::create_dir_all(&job).unwrap();
            // Its own session and group, no parent, and deaf to TERM.
            let command = "perl -MPOSIX -e 'if (!fork) { POSIX::setsid(); if (!fork) { \
                 $SIG{TERM} = \"IGNORE\"; sleep 60 } }'; sleep 60";
            let p = policy(&d, &data, &home, &mark(id), &[], Some(&job.join("output")));
            started.push(start(&p, command, &d.src, &env, &job).unwrap());
        }
        let [one, two] = ids.map(|id| mark(&id));
        for m in [&one, &two] {
            // The ones that only fork are gone when it stays the same.
            let mut was = Vec::new();
            for _ in 0..50 {
                let now = running(m).await;
                if now.len() == 3 && now == was {
                    break;
                }
                was = now;
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            assert_eq!(was.len(), 3, "shell, sleep and the escaped one");
        }
        let other = running(&two).await;
        assert!(end(&one, started[0].id(), Duration::from_millis(300)).await);
        assert!(running(&one).await.is_empty());
        assert_eq!(running(&two).await, other, "another job goes on");
        assert!(end(&two, started[1].id(), Duration::from_millis(100)).await);
        for mut c in started {
            let _ = c.wait().await;
        }
    }
}
