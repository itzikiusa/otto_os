//! The reader's own process. A repository is somebody else's text: whatever it
//! does to the reader (endless recursion, a hang, all the memory) must cost one
//! reading and never the daemon with its open sessions.
//!
//! The daemon starts `ottod` with [`CHILD_ARG`] ([`set_reader_host`] names the
//! binary) and sends one [`Task`] as a line of JSON on stdin. The child answers
//! [`Message`]s, one per line: its progress, then the result. It runs at a low
//! priority with nothing of the daemon's environment but [`PASSED`]. It is
//! killed when the reading is cancelled, takes too long or answers too much;
//! and because stdin stays open until then, it also ends by itself when the
//! daemon is gone.
//!
//! The security scan has the Go files of a project read the same way
//! ([`go_routes`]).
//!
//! What comes back is JSON nested at most as deep as `serde_json` allows, so
//! the daemon can walk it without the same danger.

use std::fmt;
use std::future::Future;
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use otto_apiclient::scripts::{spawn_memory_watchdog, CHILD_EXIT_OOM};
use otto_apispec::routes::{find_go_routes, may_hold_routes, GoRoutes, GoSource};
use otto_apispec::{ProgressFn, ReadControl, ReadProgress};
use otto_core::cancel_signal::CancelSignal;
use otto_core::{Error, Result};
use otto_sessions::admission::lower_priority;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::Semaphore;

use crate::read::{blocking, read, DocsFile, Found};
use crate::spec::hide_secrets;

/// `argv[1]` that makes `ottod` call [`child_main`].
pub const CHILD_ARG: &str = "repo-reader";

/// What the child may see of the daemon's environment: where Go keeps the
/// modules a repository uses.
const PASSED: [&str; 3] = ["HOME", "GOPATH", "GOMODCACHE"];

/// Resident memory a child may use. The largest repository that is read whole
/// is half a gigabyte of text. macOS has no working limit to set from outside,
/// so the child watches itself and exits.
const MEMORY: u64 = 4 * 1024 * 1024 * 1024;

struct Limits {
    time: Duration,
    /// Bytes of everything the child says.
    answer: u64,
}

const REPO: Limits = Limits {
    time: Duration::from_secs(10 * 60),
    answer: 64 * 1024 * 1024,
};
const SPEC: Limits = Limits {
    time: Duration::from_secs(60),
    answer: 64 * 1024 * 1024,
};
/// Only the routes are looked for, in one repository of a project.
const GO_ROUTES: Limits = Limits {
    time: Duration::from_secs(2 * 60),
    answer: 64 * 1024 * 1024,
};

/// Imported files parsed at the same time.
static SPECS: Semaphore = Semaphore::const_new(2);

/// Repositories whose Go routes are looked for at the same time.
static GO_READERS: Semaphore = Semaphore::const_new(2);

static HOST: OnceLock<PathBuf> = OnceLock::new();

/// Name the executable that answers to [`CHILD_ARG`]. The first call wins.
pub fn set_reader_host(exe: PathBuf) {
    let _ = HOST.set(exe);
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Task {
    Repo {
        root: PathBuf,
        docs: Option<DocsFile>,
    },
    /// An OpenAPI file somebody imports.
    Spec(String),
    /// Go files by their paths in the repository.
    GoRoutes { root: PathBuf, files: Vec<String> },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Message {
    Progress(ReadProgress),
    Repo(Box<Found>),
    Spec(Value),
    GoRoutes(GoRoutes),
    /// The reader itself says why there is no result.
    Failed(String),
}

/// Why there is no answer at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    Start,
    Stopped,
    Memory,
    Slow,
    TooLarge,
    Unreadable,
    Cancelled,
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Fault::Start => "the reader could not be started. Restart Otto and try again",
            Fault::Stopped => "the reader stopped unexpectedly",
            Fault::Memory => "it needs too much memory",
            Fault::Slow => "it took too long",
            Fault::TooLarge => "the result is too large",
            Fault::Unreadable => "the reader gave no usable answer",
            Fault::Cancelled => "it was cancelled",
        })
    }
}

/// Read the repository in `root`. Dropping the future stops the reader.
pub(crate) async fn repo(
    root: &Path,
    docs: Option<DocsFile>,
    progress: Arc<ProgressFn>,
) -> Result<Found> {
    let task = Task::Repo {
        root: root.to_path_buf(),
        docs,
    };
    let fault = match run(task, &REPO, progress).await {
        Ok(Message::Repo(found)) => return Ok(*found),
        Ok(Message::Failed(why)) => return Err(Error::Invalid(why)),
        Ok(_) => Fault::Unreadable,
        Err(fault) => fault,
    };
    Err(Error::internal_public(format!(
        "Couldn't read this repository: {fault}"
    )))
}

/// Parse an OpenAPI file; the result has no secret in it any more.
pub(crate) async fn spec(text: String) -> Result<Value> {
    let _turn = SPECS
        .acquire()
        .await
        .map_err(|e| Error::Internal(e.to_string()))?;
    let fault = match run(Task::Spec(text), &SPEC, Arc::new(|_| {})).await {
        Ok(Message::Spec(spec)) => return Ok(spec),
        Ok(Message::Failed(why)) => return Err(Error::Invalid(why)),
        Ok(_) => Fault::Unreadable,
        Err(fault) => fault,
    };
    Err(Error::internal_public(format!(
        "Couldn't read this file: {fault}"
    )))
}

/// Find the routes that `files`, Go files of the repository in `root`,
/// register. Blocks its thread, so it belongs on one that may block. The error
/// is the reason in words.
pub fn go_routes(
    root: &Path,
    files: Vec<String>,
    stop: &CancelSignal,
) -> std::result::Result<GoRoutes, String> {
    let task = Task::GoRoutes {
        root: root.to_path_buf(),
        files,
    };
    let reading = async {
        let _turn = GO_READERS.acquire().await.map_err(|_| Fault::Start)?;
        run(task, &GO_ROUTES, Arc::new(|_| {})).await
    };
    let fault = match wait_for(reading, stop) {
        Ok(Message::GoRoutes(found)) => return Ok(found),
        Ok(Message::Failed(why)) => return Err(why),
        Ok(_) => Fault::Unreadable,
        Err(fault) => fault,
    };
    Err(fault.to_string())
}

/// Run a reading from a thread without a runtime. `stop` drops it, which
/// kills its child.
fn wait_for(
    reading: impl Future<Output = std::result::Result<Message, Fault>>,
    stop: &CancelSignal,
) -> std::result::Result<Message, Fault> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| {
            tracing::error!(%error, "repository reader: no runtime to wait on");
            Fault::Start
        })?;
    let result = runtime.block_on(async {
        tokio::select! {
            biased;
            () = stop.cancelled() => Err(Fault::Cancelled),
            result = reading => result,
        }
    });
    // Without a child the work may still be on a thread of its own.
    runtime.shutdown_background();
    result
}

async fn run(
    task: Task,
    limits: &Limits,
    progress: Arc<ProgressFn>,
) -> std::result::Result<Message, Fault> {
    match HOST.get() {
        Some(exe) => {
            let mut cmd = Command::new(exe);
            cmd.arg(CHILD_ARG);
            in_child(cmd, task, limits, &progress).await
        }
        // Tests have no daemon binary to start. A release daemon never reads
        // in its own process.
        None if cfg!(any(test, debug_assertions)) => in_process(task, progress).await,
        None => Err(Fault::Start),
    }
}

/// Stops a reader on another thread when nobody waits for it any more.
struct StopOnDrop(Arc<AtomicBool>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

async fn in_process(task: Task, progress: Arc<ProgressFn>) -> std::result::Result<Message, Fault> {
    let control = ReadControl {
        cancel: Arc::default(),
        progress: Some(progress),
    };
    let _stop = StopOnDrop(control.cancel.clone());
    blocking(move || work(task, &control))
        .await
        .map_err(|_| Fault::Stopped)
}

async fn in_child(
    mut cmd: Command,
    task: Task,
    limits: &Limits,
    progress: &Arc<ProgressFn>,
) -> std::result::Result<Message, Fault> {
    let job = blocking(move || line(&task))
        .await
        .ok()
        .and_then(std::io::Result::ok)
        .ok_or(Fault::Start)?;
    cmd.env_clear();
    for name in PASSED {
        if let Some(value) = std::env::var_os(name) {
            cmd.env(name, value);
        }
    }
    cmd.current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = cmd.spawn().map_err(|error| {
        tracing::error!(%error, "repository reader: it did not start");
        Fault::Start
    })?;
    if let Some(pid) = child.id() {
        let _ = lower_priority(pid);
    }
    let talk = converse(&mut child, &job, limits.answer, progress);
    let result = tokio::time::timeout(limits.time, talk)
        .await
        .unwrap_or(Err(Fault::Slow));
    if let Err(fault) = &result {
        tracing::warn!(?fault, "repository reader: no result");
    }
    // The answer is here or will not come.
    let _ = child.kill().await;
    result
}

/// Send the task and follow the child to its result.
async fn converse(
    child: &mut Child,
    job: &[u8],
    most: u64,
    progress: &Arc<ProgressFn>,
) -> std::result::Result<Message, Fault> {
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        return Err(Fault::Start);
    };
    // A child that is already gone does not take it; its status says why.
    let _ = stdin.write_all(job).await;
    let _ = stdin.flush().await;
    let mut said = BufReader::new(stdout.take(most + 1));
    let mut total = 0;
    loop {
        let mut line = Vec::new();
        let read = said.read_until(b'\n', &mut line).await;
        total += line.len() as u64;
        if total > most {
            return Err(Fault::TooLarge);
        }
        if read.is_err() || line.last() != Some(&b'\n') {
            drop(stdin);
            let status = child.wait().await.map_err(|_| Fault::Stopped)?;
            tracing::warn!(%status, "repository reader: it ended early");
            return Err(match status.code() {
                Some(CHILD_EXIT_OOM) => Fault::Memory,
                _ => Fault::Stopped,
            });
        }
        let message = blocking(move || serde_json::from_slice::<Message>(&line))
            .await
            .ok()
            .and_then(std::result::Result::ok)
            .ok_or(Fault::Unreadable)?;
        match message {
            Message::Progress(p) => progress(p),
            result => return Ok(result),
        }
    }
}

fn line(what: &impl Serialize) -> std::io::Result<Vec<u8>> {
    let mut line = serde_json::to_vec(what)?;
    line.push(b'\n');
    Ok(line)
}

fn work(task: Task, control: &ReadControl) -> Message {
    let result = match task {
        Task::Repo { root, docs } => {
            read(&root, docs, control).map(|found| Message::Repo(Box::new(found)))
        }
        Task::Spec(text) => otto_apispec::parse_spec(&text).map(|mut spec| {
            hide_secrets(&mut spec);
            Message::Spec(spec)
        }),
        Task::GoRoutes { root, files } => {
            let sources = files.into_iter().map(|rel| {
                // The text is kept where routes may be, the rest is read on demand.
                let text = std::fs::read_to_string(root.join(&rel))
                    .ok()
                    .filter(|text| may_hold_routes(text));
                GoSource { rel, text }
            });
            let found = find_go_routes(&root, sources.collect());
            Ok(Message::GoRoutes(found))
        }
    };
    result.unwrap_or_else(|e| Message::Failed(e.to_string()))
}

/// The child: one task from stdin, its messages to stdout. `false`: there was
/// no task, or nobody took the answer.
pub fn child_main() -> bool {
    spawn_memory_watchdog(MEMORY);
    let mut job = Vec::new();
    if std::io::stdin().lock().read_until(b'\n', &mut job).is_err() {
        return false;
    }
    let Ok(task) = serde_json::from_slice::<Task>(&job) else {
        return false;
    };
    // The daemon holds the other end until it has its answer.
    let watch = std::thread::Builder::new()
        .name("repo-reader-parent".into())
        .spawn(|| {
            let mut rest = [0; 64];
            while matches!(std::io::stdin().read(&mut rest), Ok(n) if n > 0) {}
            std::process::exit(1);
        });
    if watch.is_err() {
        return false;
    }
    let control = ReadControl {
        cancel: Arc::default(),
        progress: Some(Arc::new(|p| {
            if !say(&Message::Progress(p)) {
                std::process::exit(1);
            }
        })),
    };
    say(&work(task, &control))
}

fn say(message: &Message) -> bool {
    let Ok(line) = line(message) else {
        return false;
    };
    let mut out = std::io::stdout().lock();
    out.write_all(&line).is_ok() && out.flush().is_ok()
}

#[cfg(all(test, unix))]
mod tests {
    use std::sync::Mutex;
    use std::time::Instant;

    use super::*;

    const SHORT: Limits = Limits {
        time: Duration::from_secs(20),
        answer: 100_000,
    };

    fn sh(script: &str) -> Command {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", script]);
        cmd
    }

    fn task() -> Task {
        Task::Spec("openapi: 3.0.3".into())
    }

    fn quiet() -> Arc<ProgressFn> {
        Arc::new(|_| {})
    }

    async fn fault(script: &str, limits: &Limits) -> Fault {
        in_child(sh(script), task(), limits, &quiet())
            .await
            .unwrap_err()
    }

    /// The process id a child wrote to `file`.
    async fn started(file: &Path) -> String {
        for _ in 0..200 {
            let pid = std::fs::read_to_string(file).unwrap_or_default();
            if pid.ends_with('\n') {
                return pid.trim().to_owned();
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("the reader did not start");
    }

    async fn assert_ends(pid: &str) {
        for _ in 0..200 {
            let alive = Command::new("/bin/kill")
                .args(["-0", pid])
                .stderr(Stdio::null())
                .status();
            if !alive.await.unwrap().success() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("the reader outlived its reading");
    }

    #[tokio::test]
    async fn a_reader_that_dies_is_one_failed_reading() {
        assert_eq!(
            fault("read job; kill -ABRT $$", &SHORT).await,
            Fault::Stopped
        );
        assert_eq!(fault("exit 0", &SHORT).await, Fault::Stopped);
        // Half an answer is none.
        let half = r#"read job; printf '{"spec":'"#;
        assert_eq!(fault(half, &SHORT).await, Fault::Stopped);
        let memory = format!("read job; exit {CHILD_EXIT_OOM}");
        assert_eq!(fault(&memory, &SHORT).await, Fault::Memory);
        let gone = Command::new("/nonexistent/ottod");
        let gone = in_child(gone, task(), &SHORT, &quiet()).await;
        assert_eq!(gone.unwrap_err(), Fault::Start);
    }

    #[tokio::test]
    async fn a_reader_that_hangs_is_stopped() {
        let limits = Limits {
            time: Duration::from_millis(300),
            ..SHORT
        };
        let started = Instant::now();
        assert_eq!(fault("exec /bin/sleep 60", &limits).await, Fault::Slow);
        assert!(started.elapsed() < Duration::from_secs(20));
    }

    #[tokio::test]
    async fn an_endless_or_senseless_answer_is_refused() {
        assert_eq!(
            fault("exec /bin/cat /dev/zero", &SHORT).await,
            Fault::TooLarge
        );
        assert_eq!(
            fault("read job; echo hello", &SHORT).await,
            Fault::Unreadable
        );
        // Nested deeper than the daemon could walk.
        let (open, close) = ("[".repeat(5_000), "]".repeat(5_000));
        let deep = format!("read job; echo '{{\"spec\":{open}{close}}}'");
        assert_eq!(fault(&deep, &SHORT).await, Fault::Unreadable);
    }

    #[tokio::test]
    async fn a_reader_reports_progress_and_then_its_result() {
        let dir = tempfile::tempdir().unwrap();
        let env = dir.path().join("env");
        let script = format!(
            r#"read job; /usr/bin/env > '{}'
            echo '{{"progress":{{"files_done":1,"files_total":2,"step":"reading"}}}}'
            echo '{{"spec":{{"openapi":"3.0.3"}}}}'
            exec /bin/sleep 60"#,
            env.display()
        );
        let seen = Arc::new(Mutex::new(Vec::new()));
        let progress: Arc<ProgressFn> = {
            let seen = seen.clone();
            Arc::new(move |p| seen.lock().unwrap().push((p.files_done, p.files_total)))
        };
        let answer = in_child(sh(&script), task(), &SHORT, &progress).await;
        let Ok(Message::Spec(spec)) = answer else {
            panic!("{answer:?}");
        };
        assert_eq!(spec["openapi"], "3.0.3");
        assert_eq!(*seen.lock().unwrap(), [(1, 2)]);
        // Nothing of the daemon's environment; here that of the test.
        let env = std::fs::read_to_string(env).unwrap();
        assert!(!env.contains("CARGO"), "{env}");
    }

    #[tokio::test]
    async fn a_cancelled_reader_is_killed() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("pid");
        let script = format!("echo $$ > '{}'; exec /bin/sleep 60", file.display());
        let reading =
            tokio::spawn(async move { in_child(sh(&script), task(), &SHORT, &quiet()).await });
        let pid = started(&file).await;
        reading.abort();
        assert!(reading.await.unwrap_err().is_cancelled());
        assert_ends(&pid).await;
    }

    #[tokio::test]
    async fn a_cancelled_scan_kills_its_reader() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("pid");
        let script = format!("echo $$ > '{}'; exec /bin/sleep 60", file.display());
        let stop = CancelSignal::new();
        let waiting = {
            let stop = stop.clone();
            blocking(move || {
                let progress = quiet();
                wait_for(in_child(sh(&script), task(), &SHORT, &progress), &stop)
            })
        };
        let cancel = async {
            let pid = started(&file).await;
            stop.cancel();
            pid
        };
        let (result, pid) = tokio::join!(waiting, cancel);
        assert_eq!(result.unwrap().unwrap_err(), Fault::Cancelled);
        assert_ends(&pid).await;
    }

    #[test]
    fn the_go_routes_of_a_scan_are_found() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("go.mod"), "module example.com/shop\n").unwrap();
        let main = r#"package main

import "net/http"

func main() {
	http.HandleFunc(itemsPath, items)
}

func items(w http.ResponseWriter, r *http.Request) {}
"#;
        std::fs::write(dir.path().join("main.go"), main).unwrap();
        let paths = "package main\n\nconst itemsPath = \"/items\"\n";
        std::fs::write(dir.path().join("paths.go"), paths).unwrap();
        let files = vec!["main.go".to_owned(), "paths.go".to_owned()];
        let found = go_routes(dir.path(), files, &CancelSignal::new()).unwrap();
        let routes: Vec<_> = found.routes.iter().map(|r| (&*r.path, &*r.file)).collect();
        assert_eq!(routes, [("/items", "main.go")]);
        // They cross the pipe unchanged.
        let sent = line(&Message::GoRoutes(found.clone())).unwrap();
        let Ok(Message::GoRoutes(back)) = serde_json::from_slice(&sent) else {
            panic!("not a result");
        };
        assert_eq!(back.routes, found.routes);

        let stop = CancelSignal::new();
        stop.cancel();
        let refused = go_routes(dir.path(), Vec::new(), &stop).unwrap_err();
        assert_eq!(refused, "it was cancelled");
    }

    #[tokio::test]
    async fn without_a_child_the_answers_are_the_same() {
        let dir = tempfile::tempdir().unwrap();
        let text = "openapi: 3.0.3\ninfo: {title: t, version: '1'}\npaths: {}\n";
        std::fs::write(dir.path().join("openapi.yaml"), text).unwrap();
        let found = repo(dir.path(), None, quiet()).await.unwrap();
        assert_eq!(found.report.spec_file.as_deref(), Some("openapi.yaml"));
        assert_eq!(spec(text.into()).await.unwrap()["info"]["title"], "t");
        let refused = spec("just: yaml".into()).await.unwrap_err();
        assert!(matches!(refused, Error::Invalid(_)), "{refused}");
        // A result crosses the pipe unchanged.
        let sent = line(&Message::Repo(Box::new(found.clone()))).unwrap();
        let Ok(Message::Repo(back)) = serde_json::from_slice(&sent) else {
            panic!("not a result");
        };
        assert_eq!(back.spec, found.spec);
    }

    #[test]
    fn the_reason_reaches_the_person() {
        let shown =
            Error::internal_public(format!("Couldn't read this repository: {}", Fault::Stopped));
        assert_eq!(
            shown.public_message(),
            "Couldn't read this repository: the reader stopped unexpectedly"
        );
    }
}
