//! API-client scripts in Python, Shell, Go, Java and Rust. (JavaScript stays in
//! `scripts.rs`.) They get what `pm` gives a script in JavaScript, under the
//! same names, and answer with the same [`ScriptOutcome`].
//!
//! Such a script is a program of this computer, so:
//! - it only runs in the sandbox of macOS: no network, no home folder, nothing
//!   of Otto; it reads its tool and writes its own temporary folder ([`process`]);
//! - it only runs for someone who may start a shell session in the workspace,
//!   and only a text this person wrote or approved ([`rights`]).

mod cache;
pub mod http;
mod langs;
mod pm;
mod process;
pub mod rights;
mod tools;

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use tests::test_host;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use otto_core::api::ScriptLang;
use otto_core::hooks::ToolSource;
use otto_core::Id;
use otto_state::{ApiClientRepo, DbPool};
use sha2::{Digest, Sha256};

use crate::engine::ApiClientCtx;
use crate::scripts::{self, ScriptOutcome, SCRIPT_SLOTS, SCRIPT_TIMEOUT};
use cache::Digests;
use langs::Wrong;
pub use pm::Phase;
use pm::Session;
use process::{End, Job, Limits};
use tools::{Tool, Tools};

/// The longest script that runs.
pub const MOST_CODE: usize = 256 * 1024;
const MOST_FAILED: usize = 50;
const RUN_FOLDER: &str = "otto-script-";
const NO_HOST: &str = "Scripts in this language can't run here.";

/// Where compiled scripts are kept and how tools are found: one per daemon.
pub struct ScriptHost {
    dir: PathBuf,
    digests: Arc<dyn Digests>,
    source: Arc<dyn ToolSource>,
    tools: Tools,
    /// Tells the processes of this daemon's scripts from those of another.
    mark: String,
    /// One compiler at a time; the same script is compiled once.
    compiling: tokio::sync::Mutex<()>,
    /// What [`Self::prepare`] compiles, and what did not compile: a send
    /// that needs it gets that answer.
    programs: Mutex<HashMap<PathBuf, Program>>,
    #[cfg(test)]
    compiles: std::sync::atomic::AtomicUsize,
    now: fn() -> i64,
    /// How long a script may run.
    time: Duration,
}

/// How far the program of a script is.
#[derive(Debug, Clone)]
pub(crate) enum Program {
    Ready,
    Compiling,
    Failed(Failure),
}

/// Why there is none, and all the compiler said.
#[derive(Debug, Clone)]
pub(crate) struct Failure {
    pub wrong: Wrong,
    said: String,
}

impl Failure {
    /// The text itself is wrong: compiling it again says the same. Anything
    /// else (no time, no disk) may be over the next time.
    fn stays(&self) -> bool {
        self.wrong.line.is_some()
    }
}

static HOST: OnceLock<ScriptHost> = OnceLock::new();

/// Called once when the daemon starts. Ends scripts a crashed one left behind.
pub fn set_host(data_dir: &Path, source: Arc<dyn ToolSource>, pool: DbPool) {
    let digests = Arc::new(ApiClientRepo::new(pool));
    let host = HOST.get_or_init(|| ScriptHost::new(data_dir, source, digests));
    std::thread::spawn(|| {
        process::sweep(&host.mark);
        remove_old_folders();
    });
    tokio::spawn(async {
        // Nothing is compiled while Go's cache may go.
        let _one = host.compiling.lock().await;
        host.trim().await;
    });
}

/// End every running script; none starts after it. Called when the daemon stops.
pub fn stop_all() {
    if let Some(host) = HOST.get() {
        process::stop(&host.mark);
    }
}

fn host() -> Result<&'static ScriptHost, String> {
    HOST.get().ok_or_else(|| NO_HOST.to_string())
}

/// Folders of runs that never got to remove theirs.
#[allow(clippy::disallowed_methods)] // on the thread of `set_host`
fn remove_old_folders() {
    let day = Duration::from_secs(24 * 3600);
    for entry in std::fs::read_dir(std::env::temp_dir())
        .into_iter()
        .flatten()
        .flatten()
    {
        let ours = entry.file_name().to_string_lossy().starts_with(RUN_FOLDER);
        let age = entry.metadata().and_then(|m| m.modified()).ok();
        if ours
            && age
                .and_then(|at| at.elapsed().ok())
                .is_some_and(|age| age > day)
        {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

impl ScriptHost {
    pub fn new(data_dir: &Path, source: Arc<dyn ToolSource>, digests: Arc<dyn Digests>) -> Self {
        let digest = Sha256::digest(data_dir.to_string_lossy().as_bytes());
        Self {
            dir: data_dir.join("api-client-scripts"),
            digests,
            source,
            tools: Tools::default(),
            mark: format!("otto.script.{}", &hex::encode(digest)[..16]),
            compiling: tokio::sync::Mutex::new(()),
            programs: Mutex::default(),
            #[cfg(test)]
            compiles: Default::default(),
            now: || chrono::Utc::now().timestamp(),
            time: SCRIPT_TIMEOUT,
        }
    }

    async fn tool(&self, lang: ScriptLang) -> Result<Tool, String> {
        self.tools.get(lang, self.source.as_ref()).await
    }

    /// Run `code`; also the names of the variables it read. Whoever calls has
    /// checked that it may run ([`rights::check`]).
    pub(crate) async fn run(
        &self,
        lang: ScriptLang,
        code: &str,
        phase: Phase<'_>,
        vars: &BTreeMap<String, String>,
    ) -> (ScriptOutcome, Vec<String>) {
        let mut logs = String::new();
        let folder = tempfile::Builder::new().prefix(RUN_FOLDER).tempdir();
        let root = folder.as_ref().map_or(PathBuf::new(), |folder| {
            std::fs::canonicalize(folder.path()).unwrap_or_else(|_| folder.path().to_path_buf())
        });
        let mut session = Session::new(phase, vars, root.join("in"), self.now);
        let result = match &folder {
            Ok(_) => {
                self.run_in(&root, lang, code, &mut logs, &mut session)
                    .await
            }
            Err(e) => Err(Wrong::new(format!(
                "no temporary folder for the script: {e}"
            ))),
        };
        let logs = without_paths(&logs, &root);
        let wrong = result.err();
        let out = ScriptOutcome {
            logs: logs.lines().map(str::to_string).collect(),
            error_line: wrong.as_ref().and_then(|wrong| wrong.line),
            error: wrong.map(|wrong| without_paths(&wrong.text, &root)),
            tests: session.tests,
            vars: session.vars,
            request: session.request,
        };
        (out, session.read.into_iter().collect())
    }

    async fn run_in(
        &self,
        root: &Path,
        lang: ScriptLang,
        code: &str,
        logs: &mut String,
        session: &mut Session<'_>,
    ) -> Result<(), Wrong> {
        if code.len() > MOST_CODE {
            return Err(Wrong::new(format!(
                "A script has at most {} KiB.",
                MOST_CODE / 1024
            )));
        }
        let code = unix_lines(code);
        let tool = self.tool(lang).await.map_err(Wrong::new)?;
        let (given, work) = (root.join("in"), root.join("tmp"));
        for dir in [&given, &work] {
            std::fs::create_dir(dir).map_err(io)?;
        }
        let text = |path: &Path| path.to_string_lossy().into_owned();
        let mut env = Vec::new();
        let mut roots = tool.roots.clone();
        let (program, args) = match lang {
            ScriptLang::Python => {
                std::fs::write(given.join("otto.py"), langs::PYTHON_LIB).map_err(io)?;
                std::fs::write(given.join("runner.py"), langs::PYTHON_RUNNER).map_err(io)?;
                std::fs::write(given.join("script.py"), &code).map_err(io)?;
                let mut args = ["-I", "-S", "-B", "-u", "-X", "utf8"]
                    .map(String::from)
                    .to_vec();
                args.push(text(&given.join("runner.py")));
                (tool.program.clone(), args)
            }
            ScriptLang::Shell => {
                let shell = langs::shell(&code)?;
                std::fs::write(given.join("pm.sh"), langs::SHELL_LIB).map_err(io)?;
                std::fs::write(given.join("script.sh"), &code).map_err(io)?;
                let quiet = match shell {
                    "/bin/zsh" => "-f",
                    _ => "--norc",
                };
                let start = r#". "$0/pm.sh"; . "$0/script.sh""#;
                let args = vec![quiet.into(), "-c".into(), start.into(), text(&given)];
                (PathBuf::from(shell), args)
            }
            _ => {
                let entry = self.compiled(lang, &tool, &code, logs).await?;
                if lang == ScriptLang::Java {
                    let class = langs::java_class(&code)?;
                    let tmp = format!("-Djava.io.tmpdir={}", text(&work));
                    let args = [
                        "-Xmx256m",
                        "-XX:+UseSerialGC",
                        "-XX:TieredStopAtLevel=1",
                        "-XX:-UsePerfData",
                        "-Dfile.encoding=UTF-8",
                        "-Dstdout.encoding=UTF-8",
                        "-Dstderr.encoding=UTF-8",
                        &tmp,
                        "-cp",
                        &text(&entry),
                        &class,
                    ];
                    let args = args.map(String::from).to_vec();
                    roots.push(entry);
                    (tool.program.clone(), args)
                } else {
                    // What it was compiled with, it does not need any more.
                    roots = vec![entry.clone()];
                    env.push(("RUST_BACKTRACE", "0".to_string()));
                    (entry.join("script"), Vec::new())
                }
            }
        };
        let _slot = SCRIPT_SLOTS
            .acquire()
            .await
            .map_err(|e| Wrong::new(e.to_string()))?;
        let job = Job {
            program: &program,
            args,
            env,
            cwd: &work,
            work: &work,
            tool: &roots,
            read: vec![given.clone()],
            write: vec![work.clone()],
            limits: Limits {
                time: self.time,
                ..Limits::script(lang == ScriptLang::Shell)
            },
            mark: &self.mark,
        };
        let ran = process::run(job, Some(&mut *session))
            .await
            .map_err(Wrong::new)?;
        let said = String::from_utf8_lossy(&ran.output).replace("\r\n", "\n");
        logs.push_str(&said);
        if let Some((line, text)) = session.failed.take() {
            return Err(Wrong { line, text });
        }
        match ran.end {
            End::Code(0) => Ok(()),
            End::Stopped(why) => Err(Wrong::new(why)),
            End::Signal(libc::SIGXCPU) => {
                Err(Wrong::new("stopped: it used too much processor time"))
            }
            End::Signal(libc::SIGXFSZ) => {
                Err(Wrong::new("stopped: it wrote a file that is too large"))
            }
            End::Failed | End::Code(_) | End::Signal(_) => {
                if let Some((wrong, rest)) = langs::crash(lang, logs) {
                    *logs = rest;
                    return Err(wrong);
                }
                Err(Wrong {
                    line: session.last_line,
                    text: match ran.end {
                        End::Signal(signal) => format!("the script was ended by signal {signal}"),
                        End::Code(code) => format!("the script ended with code {code}"),
                        _ => "the script failed".into(),
                    },
                })
            }
        }
    }

    /// Where the compiled `code` is kept.
    fn entry(&self, lang: ScriptLang, tool: &Tool, code: &str) -> PathBuf {
        self.entry_on(std::env::consts::ARCH, lang, tool, code)
    }

    fn entry_on(&self, processor: &str, lang: ScriptLang, tool: &Tool, code: &str) -> PathBuf {
        let program = tool.program.to_string_lossy();
        let library = langs::library(lang);
        let parts = [
            lang.as_str(),
            &program,
            &tool.version,
            // Another build can have the same version.
            &tool.stamp(),
            processor,
            library,
            code,
        ];
        cache::entry(&self.dir, &parts)
    }

    /// How far the program of an approved script is. One that has to be
    /// compiled is, in the background, so that the first send doesn't wait.
    pub(crate) async fn prepare(&'static self, lang: ScriptLang, code: &str) -> Program {
        let code = unix_lines(code);
        let tool = match self.tool(lang).await {
            Ok(tool) => tool,
            Err(missing) => {
                return Program::Failed(Failure {
                    wrong: Wrong::new(missing),
                    said: String::new(),
                })
            }
        };
        if !langs::is_compiled(lang) {
            return Program::Ready;
        }
        let entry = self.entry(lang, &tool, &code);
        let ready = self.is_ready(&entry).await;
        {
            let mut programs = self.programs();
            if ready {
                programs.remove(&entry);
                return Program::Ready;
            }
            match programs.get(&entry).cloned() {
                Some(Program::Failed(failure)) => {
                    if !failure.stays() {
                        programs.remove(&entry);
                    }
                    return Program::Failed(failure);
                }
                Some(known) => return known,
                None => programs.insert(entry.clone(), Program::Compiling),
            };
        }
        tokio::spawn(async move {
            let _over = NoLonger(self, entry.clone());
            let mut said = String::new();
            if let Err(wrong) = self.compiled(lang, &tool, &code, &mut said).await {
                self.remember(entry, Failure { wrong, said });
            }
        });
        Program::Compiling
    }

    /// [`Self::prepare`], and its end when that comes within `time`.
    pub(crate) async fn prepare_within(
        &'static self,
        lang: ScriptLang,
        code: &str,
        time: Duration,
    ) -> Program {
        let until = tokio::time::Instant::now() + time;
        loop {
            let program = self.prepare(lang, code).await;
            if !matches!(program, Program::Compiling) || tokio::time::Instant::now() >= until {
                return program;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    fn programs(&self) -> MutexGuard<'_, HashMap<PathBuf, Program>> {
        self.programs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn remember(&self, entry: PathBuf, failure: Failure) {
        let mut programs = self.programs();
        if programs.len() >= MOST_FAILED {
            programs.retain(|_, one| matches!(one, Program::Compiling));
        }
        programs.insert(entry, Program::Failed(failure));
    }

    /// The folder with the compiled script; what the compiler said is logged.
    async fn compiled(
        &self,
        lang: ScriptLang,
        tool: &Tool,
        code: &str,
        logs: &mut String,
    ) -> Result<PathBuf, Wrong> {
        let entry = self.entry(lang, tool, code);
        if self.is_ready(&entry).await {
            return Ok(entry);
        }
        let _one = self.compiling.lock().await;
        if self.is_ready(&entry).await {
            return Ok(entry);
        }
        if let Some(Program::Failed(failure)) = self.programs().get(&entry) {
            if failure.stays() {
                logs.push_str(&failure.said);
                return Err(failure.wrong.clone());
            }
        }
        let _slot = SCRIPT_SLOTS
            .acquire()
            .await
            .map_err(|e| Wrong::new(e.to_string()))?;
        let folder = tempfile::Builder::new()
            .prefix(RUN_FOLDER)
            .tempdir()
            .map_err(io)?;
        let root = std::fs::canonicalize(folder.path()).map_err(io)?;
        let (src, work) = (root.join("src"), root.join("build"));
        let go_cache = cache::go_build(&self.dir);
        let out = cache::fresh(&self.dir).map_err(io)?;
        let place = std::fs::canonicalize(out.path()).map_err(io)?;
        for dir in [&src, &work, &go_cache] {
            std::fs::create_dir_all(dir).map_err(io)?;
        }
        let go_cache = std::fs::canonicalize(go_cache).map_err(io)?;
        let build = langs::build(lang, tool, code, &place, &go_cache, &work)?;
        for (name, body) in &build.files {
            let path = src.join(name);
            std::fs::create_dir_all(path.parent().unwrap_or(&src)).map_err(io)?;
            std::fs::write(path, body).map_err(io)?;
        }
        let mut write = vec![work.clone(), place.clone(), src.clone()];
        if lang == ScriptLang::Go {
            write.push(go_cache);
        }
        let job = Job {
            program: &build.program,
            args: build.args,
            env: build.env,
            cwd: &src,
            work: &work,
            tool: &tool.roots,
            read: Vec::new(),
            write,
            limits: Limits::COMPILER,
            mark: &self.mark,
        };
        #[cfg(test)]
        self.compiles
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let ran = process::run(job, None).await.map_err(Wrong::new)?;
        let said = without_paths(&String::from_utf8_lossy(&ran.output), &root);
        match ran.end {
            End::Code(0) => {}
            End::Stopped(why) => {
                logs.push_str(&said);
                return Err(Wrong::new(format!("compiling was {why}")));
            }
            _ => {
                logs.push_str(&said);
                let wrong = langs::compile_error(lang, &said);
                let failure = Failure { wrong, said };
                if failure.stays() {
                    self.remember(entry, failure.clone());
                }
                return Err(failure.wrong);
            }
        }
        let from = place.clone();
        let digest = blocking(move || cache::digest(&from)).await?;
        let kept = self.digests.put(&cache::name(&entry), &digest).await;
        kept.map_err(|e| Wrong::new(e.public_message()))?;
        let to = entry.clone();
        blocking(move || cache::keep(&place, &to)).await?;
        self.trim().await;
        Ok(entry)
    }

    /// Whether `entry` is there with the digest it was kept with.
    async fn is_ready(&self, entry: &Path) -> bool {
        let Ok(Some(kept)) = self.digests.get(&cache::name(entry)).await else {
            return false;
        };
        let entry = entry.to_path_buf();
        let look = tokio::task::spawn_blocking(move || cache::hit(&entry, &kept));
        look.await.unwrap_or(false)
    }

    /// Whoever calls holds `compiling`.
    async fn trim(&self) {
        let dir = self.dir.clone();
        if let Ok(left) = tokio::task::spawn_blocking(move || cache::trim(&dir)).await {
            if let Err(error) = self.digests.retain(&left).await {
                tracing::warn!("digests of compiled scripts: {error}");
            }
        }
    }
}

/// Ends the state `Compiling` however the compile ends, also in a panic.
struct NoLonger(&'static ScriptHost, PathBuf);

impl Drop for NoLonger {
    fn drop(&mut self) {
        let mut programs = self.0.programs();
        if matches!(programs.get(&self.1), Some(Program::Compiling)) {
            programs.remove(&self.1);
        }
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> Result<T, Wrong> {
    let done = tokio::task::spawn_blocking(work).await;
    done.unwrap_or_else(|e| Err(std::io::Error::other(e)))
        .map_err(io)
}

fn unix_lines(code: &str) -> String {
    code.replace("\r\n", "\n")
}

fn io(e: std::io::Error) -> Wrong {
    Wrong::new(format!("the script could not be prepared: {e}"))
}

/// Without the folders of this run, which mean nothing to a person.
fn without_paths(text: &str, root: &Path) -> String {
    let root = root.to_string_lossy();
    let mut text = text.to_string();
    for inner in ["/in/", "/src/", "/tmp/", "/build/"] {
        text = text.replace(&format!("{root}{inner}"), "");
    }
    text
}

/// Runs the scripts of a request for `actor`, in any language.
pub struct ScriptRunner<'a> {
    ctx: &'a dyn ApiClientCtx,
    wid: &'a Id,
    actor: &'a Id,
}

impl<'a> ScriptRunner<'a> {
    pub fn new(ctx: &'a dyn ApiClientCtx, wid: &'a Id, actor: &'a Id) -> Self {
        Self { ctx, wid, actor }
    }

    /// The outcome, and the variables the script read (none for JavaScript,
    /// whose text names them).
    pub async fn run(
        &self,
        lang: ScriptLang,
        code: &str,
        phase: Phase<'_>,
        vars: &BTreeMap<String, String>,
    ) -> (ScriptOutcome, Vec<String>) {
        if lang == ScriptLang::Js {
            let out = match phase {
                Phase::Pre(request) => scripts::run_pre_request_isolated(code, request, vars).await,
                Phase::Post(response) => {
                    scripts::run_post_response_isolated(code, response, vars).await
                }
            };
            return (out, Vec::new());
        }
        let refused = |error: String| {
            let out = ScriptOutcome {
                error: Some(error),
                vars: vars.clone(),
                ..Default::default()
            };
            (out, Vec::new())
        };
        let host = match host() {
            Ok(host) => host,
            Err(error) => return refused(error),
        };
        match rights::check(self.ctx, self.wid, self.actor, lang, code).await {
            Ok(()) => {
                let (mut out, read) = host.run(lang, code, phase, vars).await;
                if let Some(line) = out.error_line {
                    out.error = out.error.map(|error| format!("line {line}: {error}"));
                }
                (out, read)
            }
            Err(error) => refused(rights::reason(error)),
        }
    }
}
