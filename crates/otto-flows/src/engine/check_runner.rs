//! Command checks Otto runs itself (`checks_run_by_daemon`): a passing check
//! costs seconds of machine time and no agent turn, and its evidence says
//! truthfully that Otto ran it.
//!
//! A command runs through otto-automation's `verify_command` (the one runner
//! of the workflow `script`/`check` nodes): `/bin/sh -c` in its own process
//! group — the whole group is killed on cancel and when the future is dropped
//! (a daemon shutdown included) — the daemon's environment
//! scrubbed, `PATH` from the cached login shell, and the Seatbelt profile a
//! session of the verifier's provider gets in that folder (the host's
//! `SessionManager::process_sandbox_policy`, the same decision and profile as
//! a session spawn). When the person turned the process sandbox off for
//! sessions, the command runs unconfined exactly as an agent would; it never
//! runs with more than an agent's privileges.
//!
//! No clock ends a command. The run's lead (or the person) is asked about one
//! that seems to hang, see [`super::waits`].

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures_util::future::{BoxFuture, join_all};
use otto_automation::verify_command::{self, End, Pulse, Spec};
use otto_core::{Id, Result, new_id};
use serde::{Deserialize, Serialize};
use tokio::sync::{Semaphore, mpsc};

use super::waits::Ended;
use super::{RepoCheckpoint, Stage};
use crate::heavy_lock::HeavyLockManager;
use crate::service::checkpoint;
use crate::token_opt::is_owned;
use crate::types::*;

/// Light commands Otto runs at once, daemon-wide.
const LIGHT_PARALLEL: usize = 2;
static LIGHT: Semaphore = Semaphore::const_new(LIGHT_PARALLEL);
/// A light command counts for `LIGHT_PARALLEL` this long; a longer one goes on
/// beside the next, so that it holds up no other check.
const LIGHT_SLOT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 5 * 60 });
/// Bytes of each stream kept in memory (the newest).
const CAPTURE_BYTES: usize = 64 * 1024;
/// The stored output: its first `HEAD_BYTES` and the rest from its end.
pub(crate) const TAIL_BYTES: usize = 8 * 1024;
const HEAD_BYTES: usize = 1024;

/// What the daemon hands Otto's check runner.
#[async_trait]
pub trait CheckHost: Send + Sync + 'static {
    /// The Seatbelt policy an agent session of `provider` in `cwd` would run
    /// under; `None` when sessions run unconfined (the setting is off or
    /// excludes `provider`, or the host has no Seatbelt).
    async fn sandbox(&self, provider: &str, cwd: &Path) -> Option<otto_sandbox::SandboxPolicy>;
    /// `PATH` of the cached login shell, so cargo/npm resolve as in a session.
    fn login_path(&self) -> Option<String>;
}

/// Where Otto runs a round's checks when it has no checkout of its own: the
/// flow folder the run integrates into. For a run on its own branch that is
/// the flow folder inside the run's worktree (`cwd` may already be it: the
/// driver hands stages the worktree's folder); a read-only run or one from
/// before own branches uses the person's checkout as before.
pub(super) fn check_cwd(cwd: &str, repo: &RepoCheckpoint) -> PathBuf {
    let in_worktree = (repo.one().zip(repo.run_root("")))
        .is_some_and(|(one, root)| one.branch.is_some() && Path::new(cwd).starts_with(root));
    if in_worktree {
        return PathBuf::from(cwd);
    }
    repo.work_dir(cwd).unwrap_or_else(|| PathBuf::from(cwd))
}

/// A command Otto is asked to run.
#[derive(Default)]
pub(super) struct Job {
    pub(super) command: String,
    pub(super) heavy: bool,
    /// A person asked for it again then: an earlier run does not answer it.
    pub(super) since: Option<DateTime<Utc>>,
    /// The part of the stamp its result depends on, when that is known: a pass
    /// stands as long as this part is the same.
    pub(super) on: Option<String>,
    /// It only prepares the checkout for the other commands of its project:
    /// it is run when one of them is, and nobody waits for its result.
    pub(super) setup: bool,
}

/// One command's run by Otto.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Ran {
    pub(crate) command: String,
    pub(crate) exit_code: Option<i32>,
    pub(crate) passed: bool,
    #[serde(default)]
    pub(crate) timed_out: bool,
    /// Redacted; at most `TAIL_BYTES` (head and tail).
    pub(crate) output_tail: String,
    pub(crate) duration_secs: f64,
    pub(crate) lock_wait_secs: f64,
    /// It ran but could not decide the check in the sandbox: what it needs.
    pub(crate) blocked: Option<String>,
    /// Otto could not start it (the check goes to the verifier instead).
    pub(crate) not_run: Option<String>,
    /// It failed for want of the project's dependencies, which a fresh
    /// checkout does not have: the verifier installs them and runs it.
    #[serde(default)]
    pub(crate) needs_setup: bool,
    /// When it ended.
    #[serde(default)]
    pub(crate) at: DateTime<Utc>,
    /// Otto's earlier pass on the same tree, not run again.
    #[serde(default)]
    pub(crate) reused: bool,
    /// What a failure said, line by line (see `old_errors`); `None` when it
    /// said more than was kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) lines: Option<Vec<String>>,
    /// Stopped by a decision, or decided by another command: why it says
    /// nothing about the check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) given_up: Option<String>,
    /// Who decided that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) given_up_by: Option<Id>,
    /// The other command that ran in its place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) ran_as: Option<String>,
}

/// Who looks after a running command, and may decide to stop it.
pub(crate) trait Watched: Sync {
    /// Resolves only with a decision that ends `running`. `command` is the
    /// check's own; `other`: another one may take its place.
    fn watch<'a>(
        &'a self,
        owner: &'a Id,
        command: &'a str,
        running: &'a str,
        pulse: &'a Pulse,
        other: bool,
    ) -> BoxFuture<'a, Ended>;
    /// `owner` ended.
    fn over<'a>(&'a self, owner: &'a Id) -> BoxFuture<'a, ()>;
}

impl Ran {
    /// The same failure as `other`: exit code and output, whatever numbers
    /// (times, counts, checkout paths' ids) differ.
    pub(super) fn fails_like(&self, other: &Ran) -> bool {
        let words = |r: &Ran| {
            let mut words: Vec<String> = (r.output_tail.split_whitespace())
                .filter(|w| !w.contains('/'))
                .map(|w| w.chars().filter(|c| !c.is_ascii_digit()).collect())
                .collect();
            words.retain(|w| !w.is_empty());
            words
        };
        !self.passed
            && !other.passed
            && self.exit_code == other.exit_code
            && words(self) == words(other)
    }

    /// The command itself decided, not its surroundings.
    fn settled(&self) -> bool {
        self.exit_code.is_some()
            && self.given_up.is_none()
            && !self.timed_out
            && !self.needs_setup
            && self.blocked.is_none()
            && self.not_run.is_none()
    }
}

/// How a round's commands run.
pub(crate) struct Runner<'a> {
    pub(crate) cwd: &'a Path,
    pub(crate) sandbox: Option<&'a otto_sandbox::SandboxPolicy>,
    pub(crate) path: Option<String>,
    pub(crate) run_id: &'a str,
    /// The heavy-command lock, when the run uses it.
    pub(crate) lock: Option<&'a Arc<HeavyLockManager>>,
    pub(crate) watch: Option<&'a dyn Watched>,
}

impl Runner<'_> {
    /// [`Self::run_each`], for the results together.
    #[cfg(test)]
    pub(crate) async fn run<S, F>(
        &self,
        jobs: impl IntoIterator<Item = (String, bool)>,
        stop: S,
    ) -> Option<HashMap<String, Ran>>
    where
        S: Fn() -> F,
        F: Future<Output = ()>,
    {
        self.run_each(jobs, stop, &|_| ()).await
    }

    /// Run each distinct command of `jobs` (`(command, heavy)`) once: light
    /// ones `LIGHT_PARALLEL` at a time, heavy ones one by one through the
    /// heavy lock. `ended` gets each run as soon as it ends, so that a slow one
    /// holds back only its own result. Keyed by the trimmed command; `None`
    /// when `stop` resolved.
    pub(crate) async fn run_each<S, F>(
        &self,
        jobs: impl IntoIterator<Item = (String, bool)>,
        stop: S,
        ended: &(dyn Fn(&Ran) + Sync),
    ) -> Option<HashMap<String, Ran>>
    where
        S: Fn() -> F,
        F: Future<Output = ()>,
    {
        let mut distinct: Vec<(String, bool)> = Vec::new();
        for (command, heavy) in jobs {
            let command = command.trim().to_string();
            if command.is_empty() {
                continue;
            }
            match distinct.iter_mut().find(|(c, _)| *c == command) {
                Some((_, h)) => *h |= heavy,
                None => distinct.push((command, heavy)),
            }
        }
        let stop = &stop;
        let mut out = HashMap::new();
        // What the others need first: they fail in a checkout without it.
        let (first, distinct): (Vec<_>, Vec<_>) =
            distinct.into_iter().partition(|(c, _)| installs(c));
        for (command, heavy) in first {
            let ran = otto_core::heap(|| self.one(&command, heavy, stop)).await?;
            ended(&ran);
            out.insert(command, ran);
        }
        let (heavy, light): (Vec<_>, Vec<_>) = distinct.into_iter().partition(|(_, h)| *h);
        let light = join_all(light.into_iter().map(|(command, _)| async move {
            let slot = tokio::select! {
                slot = LIGHT.acquire() => slot,
                () = stop() => return (command, None),
            };
            let ran = async {
                let mut ran = otto_core::heap(|| self.one(&command, false, stop));
                let done = tokio::select! {
                    ran = &mut ran => Some(ran),
                    () = tokio::time::sleep(LIGHT_SLOT) => None,
                };
                drop(slot);
                match done {
                    Some(ran) => ran,
                    None => ran.await,
                }
            };
            let ran = ran.await;
            ran.iter().for_each(ended);
            (command, ran)
        }));
        let heavy = async {
            let mut out = Vec::new();
            for (command, _) in heavy {
                let ran = otto_core::heap(|| self.one(&command, true, stop)).await;
                let stopped = ran.is_none();
                ran.iter().for_each(ended);
                out.push((command, ran));
                if stopped {
                    break;
                }
            }
            out
        };
        let (light, heavy) = tokio::join!(light, heavy);
        for (command, ran) in light.into_iter().chain(heavy) {
            out.insert(command, ran?);
        }
        Some(out)
    }

    async fn one<S, F>(&self, command: &str, heavy: bool, stop: &S) -> Option<Ran>
    where
        S: Fn() -> F,
        F: Future<Output = ()>,
    {
        let mut ran = Ran {
            command: command.to_string(),
            ..Ran::default()
        };
        let lease = match self.lock.filter(|_| heavy) {
            Some(lock) => {
                let holder = format!("otto-check-{}", new_id());
                match lock
                    .hold_for_command(self.run_id, holder, command, stop())
                    .await
                {
                    Ok(Some(lease)) => Some(lease),
                    Ok(None) => return None,
                    Err(error) => {
                        ran.not_run = Some(format!("the heavy lock refused it: {error}"));
                        return Some(ran);
                    }
                }
            }
            None => None,
        };
        ran.lock_wait_secs = lease.as_ref().map_or(0.0, |l| secs(l.waited));
        // An empty CDPATH, as a flow worker gets: a profile's value cannot
        // send `cd ui` elsewhere.
        let mut env = vec![("CDPATH".to_string(), String::new())];
        if let Some(path) = &self.path {
            env.push(("PATH".into(), path.clone()));
        }
        // Its own temp folder, gone when it ends: commands and agents running
        // beside it cannot delete each other's files. Short, for sockets.
        let temp = match tempfile::Builder::new().prefix("otto-ck-").tempdir() {
            Ok(temp) => temp,
            Err(error) => {
                ran.not_run = Some(format!("no temp folder for it: {error}"));
                return Some(ran);
            }
        };
        env.push(("TMPDIR".into(), temp.path().to_string_lossy().into_owned()));
        let sandbox = self.sandbox.map(|policy| {
            let mut policy = policy.clone();
            let real = temp.path().canonicalize();
            policy.writable_roots.push(temp.path().to_path_buf());
            policy.writable_roots.extend(real);
            policy
        });
        let cwd = self.cwd.to_string_lossy();
        let tag = format!("flow-{}", self.run_id);
        let mut running = command.to_string();
        let done = loop {
            let (pulse, owner) = (Pulse::default(), new_id());
            let spec = Spec {
                env: &env,
                sandbox: sandbox.as_ref(),
                cache_tag: Some(&tag),
                output_cap: CAPTURE_BYTES,
                pulse: Some(&pulse),
                ..Spec::new(&cwd, &running, None)
            };
            let mut ended = None;
            let told = async {
                match self.watch {
                    // Another command only where the sandbox holds it in.
                    Some(watch) => {
                        let other = sandbox.is_some();
                        watch.watch(&owner, command, &running, &pulse, other).await
                    }
                    None => std::future::pending().await,
                }
            };
            let done = otto_core::heap(|| {
                verify_command::execute(&spec, async {
                    tokio::select! {
                        () = stop() => {}
                        word = told => ended = Some(word),
                    }
                })
            })
            .await;
            if let Some(watch) = self.watch {
                watch.over(&owner).await;
            }
            // A decision about a command that ended by itself is void.
            let Some(ended) = ended.filter(|_| matches!(done.end, End::Canceled)) else {
                break done;
            };
            let how = ended.how.trim();
            if ended.word == WaitWord::Again {
                // Nothing in it may reach another system or lose work.
                if sandbox.is_some() && crate::command_rules::repeatable(how) && !how.is_empty() {
                    running = how.to_string();
                }
                continue;
            }
            ran.given_up = Some(ended.why);
            ran.given_up_by = Some(ended.by);
            break done;
        };
        drop(lease);
        if running != command {
            ran.ran_as = Some(running);
        }
        ran.at = Utc::now();
        ran.duration_secs = done.duration_ms as f64 / 1000.0;
        let output = otto_core::redact::redact_text(&done.output).value;
        ran.output_tail = head_and_tail(&output);
        if done.output.len() < CAPTURE_BYTES {
            ran.lines = Some(super::old_errors::lines(&output, &cwd));
        }
        match done.end {
            End::Exited(code) => {
                ran.exit_code = Some(code);
                ran.passed = code == 0;
                ran.lines = ran.lines.filter(|_| code != 0);
                if !ran.passed {
                    ran.needs_setup = needs_setup(code, &done.output);
                    ran.blocked = blocked(code, &done.output, self.sandbox.is_some());
                }
            }
            End::TimedOut => ran.timed_out = true,
            End::Canceled if ran.given_up.is_some() => {}
            End::Canceled => return None,
            End::Failed(why) => ran.not_run = Some(why),
        }
        if ran.passed && ran.ran_as.is_some() {
            // It says less than the check's own command would.
            ran.passed = false;
            ran.given_up =
                Some("its command was stopped, and only another one passed in its place".into());
            ran.given_up_by = Some(BY_AI.into());
        }
        Some(ran)
    }
}

fn secs(d: Duration) -> f64 {
    (d.as_millis() as f64 / 100.0).round() / 10.0
}

/// At most `TAIL_BYTES` of `text`: its first `HEAD_BYTES` and its end.
pub(crate) fn head_and_tail(text: &str) -> String {
    if text.len() <= TAIL_BYTES {
        return text.to_string();
    }
    let head = &text[..text.floor_char_boundary(HEAD_BYTES)];
    let tail = crate::executor::tail(text, TAIL_BYTES - HEAD_BYTES - 64);
    let omitted = text.len() - head.len() - tail.len();
    format!("{head}\n[… {omitted} bytes omitted …]\n{tail}")
}

/// What a failed command needed that its sandboxed run did not have; `None`
/// is an ordinary failure for a fixer. Narrow on purpose:
/// - the command could not start (exit 126/127) or Seatbelt denied it
///   (`sandbox-exec:` / `deny(1)` lines) decide alone;
/// - a missing network, service or variable counts only when the output has
///   no test runner's or compiler's own verdict, so a test that prints
///   "connection refused" while failing stays the fixer's.
pub(crate) fn blocked(code: i32, output: &str, sandboxed: bool) -> Option<String> {
    let lower = output.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    if code == 127 && has(&["command not found", "not found"]) {
        return Some("a tool that is not installed on the login shell's PATH".into());
    }
    let denied = sandboxed && has(&["sandbox-exec:", "deny(1)"]);
    if denied || (sandboxed && code == 126 && has(&["operation not permitted"])) {
        return Some("access the sandbox denies (writes outside the run's folder)".into());
    }
    // A runner's or compiler's own verdict: the code ran and judged itself.
    if has(&[
        "test result:",
        "panicked at",
        "assert",
        "tests passed",
        "tests failed",
        "failed tests",
        "--- fail",
        "failures:",
        " passing",
        " failing",
        "tests:",
        "error[e",
        "traceback",
        "expected",
        "1 failed",
        "failed,",
    ]) {
        return None;
    }
    if has(&[
        "could not resolve host",
        "name or service not known",
        "nodename nor servname",
        "temporary failure in name resolution",
        "network is unreachable",
        "getaddrinfo enotfound",
    ]) {
        return Some("network access".into());
    }
    if has(&[
        "connection refused",
        "econnrefused",
        "could not connect to server",
    ]) {
        return Some("a running service (a connection was refused)".into());
    }
    if has(&["environment variable"]) && has(&["not set", "not present", "missing"]) {
        return Some("a secret or environment variable the sandboxed run does not get".into());
    }
    if sandboxed && has(&["operation not permitted"]) {
        return Some("access the sandbox denies (writes outside the run's folder)".into());
    }
    None
}

/// Whether `command` only installs what a project's other commands need.
pub(super) fn installs(command: &str) -> bool {
    let Some((argv, _)) = super::review::resource_args(command) else {
        return false;
    };
    let program = argv[0].rsplit('/').next().unwrap_or_default();
    let mut words = (argv.iter().skip(1).map(String::as_str)).filter(|a| !a.starts_with('-'));
    let words = (words.next(), words.next());
    match program {
        "npm" => matches!(words.0, Some("ci" | "install" | "i")),
        "pnpm" | "bun" => matches!(words.0, Some("install" | "i")),
        "yarn" => matches!(words.0, None | Some("install")),
        "npx" => words == (Some("playwright"), Some("install")),
        "go" => words == (Some("mod"), Some("download")),
        "cargo" => words.0 == Some("fetch"),
        "pip" | "pip3" | "poetry" | "bundle" | "composer" => words.0 == Some("install"),
        "uv" => words.0 == Some("sync"),
        _ => false,
    }
}

/// Whether `install` prepares the folder `command` runs in; one that does not
/// say where counts for every folder.
fn serves(install: &str, command: &str) -> bool {
    let folder = super::review::command_folder;
    folder(install).is_none_or(|home| {
        folder(command).is_none_or(|there| is_owned(&there, std::slice::from_ref(&home)))
    })
}

/// An install that passed on this tree left nothing in a new checkout of it:
/// it runs again when another command of its project still does.
fn install_again(out: &mut HashMap<String, Ran>, todo: &mut Vec<(String, bool)>) {
    let again: Vec<String> = (out.keys())
        .filter(|c| installs(c) && todo.iter().any(|(other, _)| serves(c, other)))
        .cloned()
        .collect();
    for command in again {
        out.remove(&command);
        todo.push((command, false));
    }
}

/// Whether a failure says the project's dependencies are not installed: a
/// tool the shell cannot find, a package (not a file of the project) that
/// does not resolve, or a browser its test runner has not downloaded. Doubt
/// goes to the verifier, whose own run then decides.
fn needs_setup(code: i32, output: &str) -> bool {
    let lower = output.to_ascii_lowercase();
    let package = |marker: &str| {
        (lower.match_indices(marker))
            .filter_map(|(at, _)| lower[at + marker.len()..].chars().next())
            .any(|c| !matches!(c, '.' | '/'))
    };
    (code == 127 && lower.contains("not found"))
        || package("cannot find module '")
        || package("cannot find package '")
        || package("no module named '")
        || lower.contains("npx canceled due to missing packages")
        || lower.contains("cannot find package '/") && lower.contains("/node_modules/")
        || lower.contains("executable doesn't exist at") && lower.contains("playwright install")
}

/// Changed files between trees `from` and `to`, relative to `cwd`.
async fn changed_files(cwd: &Path, from: &str, to: &str) -> Result<Vec<String>> {
    let out = crate::token_opt::git(
        cwd,
        &[
            "diff",
            "--name-only",
            "--relative",
            "--no-ext-diff",
            "--no-renames",
            from,
            to,
            "--",
        ],
    )
    .await?;
    Ok(String::from_utf8_lossy(&out)
        .lines()
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect())
}

/// The outcome of Otto's pass over a round's commands.
pub(super) enum Pass {
    /// Otto does not run them here; the verifier agent does.
    Off,
    /// The run stopped meanwhile.
    Stopped,
    Ran(HashMap<String, Ran>),
}

/// The run-wide checkpoint of Otto's own run of `command` on tree `stamp`.
fn ran_key(stamp: &str, command: &str) -> String {
    format!("otto-run:{}", short_hash(&format!("{stamp}\0{command}")))
}

/// The run-wide checkpoint of when a person asked for check `id` again.
pub(crate) fn asked_again_key(id: &str) -> String {
    format!("otto-asked-again:{id}")
}

/// The checkpoint holding the tree a check passed on, by Otto.
pub(super) fn ran_tree_key(check: &str) -> String {
    format!("otto-ran-{check}")
}

impl Stage<'_> {
    /// Run `jobs` in `cwd`; with `stamp` that is a checkout of Otto's own, of
    /// that tree, and what already passed on it, or on the part of it the job
    /// depends on, is not run again (whatever step asked); a failure always is.
    /// Only its own runs count, never an agent's word. `told` gets each result
    /// as soon as it is there, a pass once it is kept. `Off` when
    /// the preset turned the runner off, the daemon wired no host, or a
    /// read-only run's verifier would get the forced read-only profile Otto
    /// cannot reproduce without a sandbox.
    pub(super) async fn run_commands(
        &self,
        cwd: &Path,
        stamp: Option<&str>,
        jobs: Vec<Job>,
        told: &(dyn Fn(Ran) + Sync),
    ) -> Result<Pass> {
        if !self.run.config.checks_run_by_daemon || jobs.is_empty() {
            return Ok(Pass::Off);
        }
        let Some(host) = self.service.check_host() else {
            return Ok(Pass::Off);
        };
        let (mut out, mut todo) = (HashMap::new(), Vec::new());
        let (mut parts, mut setup) = (HashMap::new(), Vec::new());
        for job in jobs {
            let command = job.command.trim();
            if job.setup {
                setup.push(command.to_string());
                continue;
            }
            for on in [stamp, stamp.and(job.on.as_deref())].into_iter().flatten() {
                if out.contains_key(command) {
                    break;
                }
                let prior = (self.service.store)
                    .checkpoint(&self.run.id, &ran_key(on, command))
                    .await?;
                if let Some(prior) = prior
                    && let Ok(ran) = serde_json::from_value::<Ran>(prior)
                    // A failure may be chance (a neighbour, a port): run it again.
                    && ran.passed
                    && job.since.is_none_or(|since| ran.at > since)
                {
                    out.insert(
                        command.to_string(),
                        Ran {
                            reused: true,
                            ..ran
                        },
                    );
                }
            }
            let command = command.to_string();
            if let Some(on) = job.on {
                parts.insert(command.clone(), on);
            }
            todo.push((command, job.heavy));
        }
        todo.retain(|(command, _)| !out.contains_key(command));
        install_again(&mut out, &mut todo);
        // A new checkout has nothing installed, whichever batch the install's
        // own check is in.
        for command in setup {
            if todo.iter().any(|(other, _)| serves(&command, other)) {
                todo.push((command, false));
            }
        }
        out.values().cloned().for_each(told);
        if todo.is_empty() {
            return Ok(Pass::Ran(out));
        }
        // The provider the verifier turn would run as, then those of the
        // run's other agents, then a shell's: one of them confined is enough
        // to confine what Otto runs for them.
        let roles = &self.run.config.roles;
        let mut providers: Vec<String> = Vec::new();
        for role in [
            &self.verifier(),
            &roles.implementer,
            &roles.fixer,
            &roles.planner,
        ] {
            let resolved = (self.service.executor)
                .resolve(&self.run.workspace_id, role)
                .await;
            providers.extend(resolved.ok().and_then(|a| a.provider));
        }
        providers.push("shell".into());
        let mut sandbox = None;
        for (i, provider) in providers.iter().enumerate() {
            if sandbox.is_none() && !providers[..i].contains(provider) {
                sandbox = host.sandbox(provider, cwd).await;
            }
        }
        if sandbox.is_none() && self.run.config.read_only && stamp.is_none() {
            return Ok(Pass::Off);
        }
        let runner = Runner {
            cwd,
            sandbox: sandbox.as_ref(),
            path: host.login_path(),
            run_id: &self.run.id,
            lock: self.run.config.use_heavy_lock.then_some(&self.service.lock),
            watch: Some(self),
        };
        let (tx, mut ended) = mpsc::unbounded_channel::<Ran>();
        let run = async move {
            let each = |ran: &Ran| {
                let _ = tx.send(ran.clone());
            };
            otto_core::heap(|| runner.run_each(todo, || self.stopped(), &each)).await
        };
        let keep = async {
            let mut kept = Ok(());
            while let Some(ran) = ended.recv().await {
                if let Some(stamp) = stamp.filter(|_| ran.passed && kept.is_ok()) {
                    let save = (self.service.store).change(&self.run.id, |_, out| {
                        let part = parts.get(&ran.command).map(String::as_str);
                        for on in std::iter::once(stamp).chain(part) {
                            checkpoint(out, &ran_key(on, &ran.command), &ran);
                        }
                        Ok(())
                    });
                    kept = save.await;
                }
                told(ran);
            }
            kept
        };
        let (ran, kept) = tokio::join!(otto_core::heap(|| run), keep);
        kept?;
        let Some(ran) = ran else {
            return Ok(Pass::Stopped);
        };
        out.extend(ran);
        Ok(Pass::Ran(out))
    }

    /// Resolves once the run is cancelled, paused or moved past this step.
    async fn stopped(&self) {
        let poll = async {
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                match self.service.store.run(&self.run.id).await {
                    Ok(run)
                        if matches!(run.status, RunStatus::Running | RunStatus::WaitingInput)
                            && run.current_step_id.as_ref() == Some(&self.step.id) => {}
                    Ok(_) => return,
                    Err(error) => {
                        tracing::warn!(run_id = %self.run.id, %error, "watching a Thread Flow for Otto's check run");
                    }
                }
            }
        };
        tokio::select! {
            () = self.cancel.cancelled() => {}
            () = poll => {}
        }
    }

    /// How `command` ends on the run's starting tree, run once per command in a
    /// checkout of it (kept for the run); `None` when that is unknown (no Git,
    /// Otto off, it could not decide).
    pub(super) async fn on_base(&self, command: &str, heavy: bool) -> Result<Option<Ran>> {
        let Some(base) = self.repo.baseline() else {
            return Ok(None);
        };
        let key = baseline_key(command.trim());
        if let Some(prior) = self.prior(&key).await? {
            // An earlier build kept only whether it failed.
            let ran: Option<Ran> = serde_json::from_value(prior).ok();
            return Ok(ran.filter(Ran::settled));
        }
        let path = (self.service.worktrees.join(&self.run.id))
            .join(format!("otto-baseline-{}", self.step.step_order));
        let ran = self.once_on_tree(&base, &path, command, heavy).await?;
        // One that was given up stays unknown; it is not tried every round.
        let ran = ran.filter(|r| r.settled() || r.given_up.is_some());
        if let Some(ran) = &ran {
            self.mark(&key, serde_json::json!(ran)).await?;
        }
        Ok(ran.filter(Ran::settled))
    }

    /// How `command` ends on the tree `stamp`, checked out at `path`.
    pub(super) async fn on_tree(
        &self,
        stamp: &str,
        path: &Path,
        command: &str,
        heavy: bool,
    ) -> Result<Option<Ran>> {
        let ran = self.once_on_tree(stamp, path, command, heavy).await?;
        Ok(ran.filter(Ran::settled))
    }

    async fn once_on_tree(
        &self,
        stamp: &str,
        path: &Path,
        command: &str,
        heavy: bool,
    ) -> Result<Option<Ran>> {
        self.ready_checkout(path, self.workspace(path, stamp))
            .await?;
        let job = Job {
            command: command.to_string(),
            heavy,
            ..Job::default()
        };
        let cwd = self.subdir(path);
        let told = |_: Ran| ();
        let pass = self.run_commands(&cwd, Some(stamp), vec![job], &told);
        let Pass::Ran(mut ran) = pass.await? else {
            return Ok(None);
        };
        Ok(ran.remove(command.trim()))
    }

    /// Passed command checks Otto ran whose linked tasks' files the fixes
    /// since did not change: the regression pass leaves them passed. A check
    /// without linked tasks, one a fix owns, or in a folder that held several
    /// repositories from the start is run again.
    pub(super) async fn unaffected_passes(&self, snap: &FlowRunSnapshot) -> Result<HashSet<Id>> {
        let mut keep = HashSet::new();
        if !self.tracks_runs() {
            return Ok(keep);
        }
        let Some(now) = self.stamp().await? else {
            return Ok(keep);
        };
        let mut diffs: HashMap<String, Vec<String>> = HashMap::new();
        for c in snap.checks.iter().filter(|c| {
            c.status == CheckStatus::Passed
                && c.kind == CheckKind::Command
                && !c.task_ids.is_empty()
                && c.evidence
                    .last()
                    .is_some_and(|e| e.run_by == CheckRunBy::Otto)
        }) {
            let owned: Vec<String> = (snap.tasks.iter())
                .filter(|t| c.task_ids.contains(&t.id))
                .flat_map(|t| t.owned_files.iter().cloned())
                .collect();
            if owned.is_empty() || owned.iter().any(|f| f == "." || f.is_empty()) {
                continue;
            }
            let Some(then) = (self.prior(&ran_tree_key(&c.id)).await?)
                .and_then(|v| v.as_str().map(str::to_string))
            else {
                continue;
            };
            if !diffs.contains_key(&then) {
                diffs.insert(then.clone(), self.changed_since(&then, &now).await?);
            }
            if !diffs[&then].iter().any(|f| is_owned(f, &owned)) {
                keep.insert(c.id.clone());
            }
        }
        Ok(keep)
    }

    /// Whether what a check saw is kept, so that its pass can stand.
    pub(super) fn tracks_runs(&self) -> bool {
        self.repo.one().is_some() || self.repo.picked.is_some()
    }

    /// The files that differ between two stamps, relative to the flow folder.
    pub(super) async fn changed_since(&self, then: &str, now: &str) -> Result<Vec<String>> {
        if self.repo.one().is_some() {
            return changed_files(Path::new(&self.run.cwd), then, now).await;
        }
        let then = super::split_stamp(then);
        let mut changed = Vec::new();
        for (rel, now) in super::split_stamp(now) {
            let Some(repo) = self.repo.repos.get(&rel) else {
                continue;
            };
            // One that joined since is seen from where it started.
            let then = then.get(&rel).unwrap_or(&repo.baseline);
            if *then != now {
                let files = changed_files(Path::new(&repo.root), then, &now).await?;
                changed.extend(files.into_iter().map(|f| format!("{rel}/{f}")));
            }
        }
        Ok(changed)
    }
}

/// The checkpoint of `command` on the run's starting tree.
pub(super) fn baseline_key(command: &str) -> String {
    format!("otto-baseline-{}", short_hash(command))
}

pub(super) fn short_hash(text: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(text)
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::Repo;

    fn repo(branch: Option<&str>, root: &str, checkout: Option<&str>) -> RepoCheckpoint {
        let mut repos = std::collections::BTreeMap::new();
        repos.insert(
            String::new(),
            Repo {
                root: root.into(),
                baseline: String::new(),
                clean_head: None,
                head_ref: None,
                checkout: checkout.map(Into::into),
                branch: branch.map(Into::into),
                base_branch: None,
                base_sha: None,
                reason: None,
            },
        );
        RepoCheckpoint {
            repos,
            picked: None,
        }
    }

    #[test]
    fn checks_run_in_the_runs_worktree_when_it_has_a_branch() {
        let own = repo(Some("otto/flow-1"), "/data/wt/flow-1", Some("/me/repo"));
        // The person's flow folder maps into the run's worktree…
        assert_eq!(
            check_cwd("/me/repo/svc", &own),
            Path::new("/data/wt/flow-1/svc")
        );
        // …and a folder already inside the worktree stays.
        assert_eq!(
            check_cwd("/data/wt/flow-1/svc", &own),
            Path::new("/data/wt/flow-1/svc")
        );
        // A read-only or legacy run: the checkout, as before.
        let legacy = repo(None, "/me/repo", None);
        assert_eq!(
            check_cwd("/me/repo/svc", &legacy),
            Path::new("/me/repo/svc")
        );
    }

    use super::*;
    use std::time::Instant;

    fn runner(cwd: &Path) -> Runner<'_> {
        Runner {
            cwd,
            sandbox: None,
            path: None,
            run_id: "run",
            lock: None,
            watch: None,
        }
    }

    async fn run(r: &Runner<'_>, jobs: &[(&str, bool)]) -> HashMap<String, Ran> {
        let jobs = jobs.iter().map(|(c, h)| (c.to_string(), *h));
        r.run(jobs, std::future::pending).await.unwrap()
    }

    #[tokio::test]
    async fn a_pass_a_failure_with_its_exit_code_and_its_output() {
        let dir = tempfile::tempdir().unwrap();
        let r = runner(dir.path());
        let ran = run(
            &r,
            &[
                ("echo ok > done.txt", false),
                ("echo boom >&2; exit 3", false),
            ],
        )
        .await;
        let pass = &ran["echo ok > done.txt"];
        assert!(pass.passed && pass.exit_code == Some(0) && pass.blocked.is_none());
        assert!(dir.path().join("done.txt").exists(), "ran in its folder");
        let fail = &ran["echo boom >&2; exit 3"];
        assert_eq!((fail.passed, fail.exit_code), (false, Some(3)));
        assert!(fail.output_tail.contains("boom"), "{}", fail.output_tail);
        assert!(fail.blocked.is_none() && !fail.timed_out);
    }

    #[tokio::test]
    async fn identical_commands_run_once_and_heavy_ones_wait_for_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        let lock = Arc::new(HeavyLockManager::default());
        let r = Runner {
            lock: Some(&lock),
            ..runner(dir.path())
        };
        let ran = run(
            &r,
            &[
                ("echo x >> count.txt", false),
                ("  echo x >> count.txt ", true),
                ("echo y >> other.txt", false),
            ],
        )
        .await;
        assert_eq!(ran.len(), 2);
        let count = std::fs::read_to_string(dir.path().join("count.txt")).unwrap();
        assert_eq!(count, "x\n", "a shared command ran once");
        assert!(ran["echo x >> count.txt"].passed);
        assert!(lock.status().holder.is_none(), "the lock is released");
    }

    /// Stops every `sleep 30` once: `words` are its decisions, in order.
    struct Lead(std::sync::Mutex<Vec<(WaitWord, &'static str)>>);

    impl Watched for Lead {
        fn watch<'a>(
            &'a self,
            _: &'a Id,
            _: &'a str,
            running: &'a str,
            _: &'a Pulse,
            _: bool,
        ) -> BoxFuture<'a, Ended> {
            Box::pin(async move {
                if !running.contains("sleep 30") {
                    return std::future::pending().await;
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
                let (word, how) = self.0.lock().unwrap().remove(0);
                Ended {
                    kind: WaitKind::Command,
                    what: running.into(),
                    after: Duration::from_millis(300),
                    word,
                    why: "it hangs".into(),
                    how: how.into(),
                    by: BY_AI.into(),
                }
            })
        }

        fn over<'a>(&'a self, _: &'a Id) -> BoxFuture<'a, ()> {
            Box::pin(async {})
        }
    }

    #[tokio::test]
    async fn a_decision_stops_the_process_group_and_the_check_says_nothing() {
        let dir = tempfile::tempdir().unwrap();
        // A second `again` runs the same command: without a sandbox another
        // one is refused.
        let lead = Lead(std::sync::Mutex::new(vec![
            (WaitWord::Again, "touch other"),
            (WaitWord::Without, ""),
        ]));
        let r = Runner {
            watch: Some(&lead),
            ..runner(dir.path())
        };
        let start = Instant::now();
        let ran = run(
            &r,
            &[("echo here; (sleep 2; touch late) & sleep 30", false)],
        )
        .await;
        let ran = &ran["echo here; (sleep 2; touch late) & sleep 30"];
        assert!(!ran.passed && ran.exit_code.is_none() && !ran.timed_out);
        assert_eq!(ran.given_up.as_deref(), Some("it hangs"));
        assert!(ran.output_tail.contains("here") && !ran.settled());
        assert!(start.elapsed() < Duration::from_secs(5));
        tokio::time::sleep(Duration::from_millis(2300)).await;
        assert!(!dir.path().join("late").exists(), "no orphan survived");
        assert!(!dir.path().join("other").exists(), "ran unconfined");
    }

    /// Two that hang do not keep the others of this Mac waiting.
    #[tokio::test]
    async fn long_commands_do_not_hold_up_the_others() {
        let dir = tempfile::tempdir().unwrap();
        let r = runner(dir.path());
        let mut jobs = vec![("sleep 20; true", false), ("sleep 20; :", false)];
        jobs.extend([("touch one", false), ("touch two", false)]);
        let jobs = jobs.iter().map(|(c, h)| (c.to_string(), *h));
        let stop = || tokio::time::sleep(Duration::from_secs(5));
        assert!(r.run(jobs, stop).await.is_none());
        assert!(dir.path().join("one").exists() && dir.path().join("two").exists());
    }

    #[tokio::test]
    async fn cancellation_stops_the_command_and_its_children() {
        let dir = tempfile::tempdir().unwrap();
        let r = runner(dir.path());
        let jobs = vec![("(sleep 1; touch late) & sleep 30".to_string(), false)];
        let start = Instant::now();
        let out = r
            .run(jobs, || tokio::time::sleep(Duration::from_millis(200)))
            .await;
        assert!(out.is_none(), "a stopped run records nothing");
        assert!(start.elapsed() < Duration::from_secs(5));
        tokio::time::sleep(Duration::from_millis(1300)).await;
        assert!(!dir.path().join("late").exists());
    }

    #[tokio::test]
    async fn output_is_capped_to_head_and_tail_and_redacted() {
        let dir = tempfile::tempdir().unwrap();
        let r = runner(dir.path());
        let cmd = "echo FIRST; i=0; while [ $i -lt 5000 ]; do echo line$i; i=$((i+1)); done; \
                   echo token=ghp_abcdefghijklmnopqrstuvwxyz0123456789AB; exit 1";
        let ran = run(&r, &[(cmd, false)]).await;
        let out = &ran[cmd].output_tail;
        assert!(out.len() <= TAIL_BYTES, "{}", out.len());
        assert!(out.starts_with("FIRST") && out.contains("bytes omitted"));
        assert!(out.contains("line4999"));
        assert!(
            !out.contains("ghp_abcdefghij"),
            "a secret was stored: {out}"
        );
    }

    #[test]
    fn missing_dependencies_are_told_from_missing_project_files() {
        assert!(needs_setup(127, "sh: vitest: command not found"));
        assert!(needs_setup(1, "Error: Cannot find module 'left-pad'"));
        assert!(needs_setup(
            1,
            "ERR: Cannot find package '@acme/x' imported"
        ));
        assert!(needs_setup(
            1,
            "ModuleNotFoundError: No module named 'pytest'"
        ));
        assert!(needs_setup(
            1,
            "npm error npx canceled due to missing packages and no YES option: [\"prettier@3.0.0\"]"
        ));
        assert!(needs_setup(
            1,
            "Error: Cannot find package '/repo/node_modules/playwright/index.js' imported from /repo/verify.mjs"
        ));
        assert!(needs_setup(
            1,
            "browserType.launch: Executable doesn't exist at /cache/chrome\nPlease run: npx playwright install"
        ));
        assert!(!needs_setup(1, "Error: Cannot find module './cli.js'"));
        assert!(!needs_setup(
            1,
            "Error: Cannot find module '/repo/src/cli.js'"
        ));
        assert!(!needs_setup(1, "test failed: 404 not found"));
    }

    #[test]
    fn installs_are_told_from_other_commands() {
        for yes in [
            "npm ci",
            "cd web && env \"PATH=/opt/bin:$PATH\" npm ci",
            "pnpm install --frozen-lockfile",
            "yarn",
            "go mod download",
            "npx playwright install chromium",
        ] {
            assert!(installs(yes), "{yes}");
        }
        for no in [
            "npm test",
            "yarn build",
            "go test ./...",
            "npm run install-check",
            "npm ci && npm test",
            "npx prettier --check install",
        ] {
            assert!(!installs(no), "{no}");
        }
    }

    #[tokio::test]
    async fn an_install_ends_before_the_commands_that_need_it() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let npm = dir.path().join("npm");
        std::fs::write(&npm, "#!/bin/sh\nsleep 0.4\ntouch installed\n").unwrap();
        std::fs::set_permissions(&npm, std::fs::Permissions::from_mode(0o755)).unwrap();
        let r = Runner {
            path: Some(format!("{}:/usr/bin:/bin", dir.path().display())),
            ..runner(dir.path())
        };
        let ran = run(
            &r,
            &[
                ("test -f installed", false),
                ("test -f installed && true", true),
                ("npm ci", false),
            ],
        )
        .await;
        assert_eq!(ran.len(), 3);
        assert!(ran.values().all(|r| r.passed), "{ran:?}");
    }

    #[test]
    fn a_fresh_checkout_installs_again_for_what_still_runs() {
        let passed = |command: &str| {
            let ran = Ran {
                command: command.into(),
                passed: true,
                ..Ran::default()
            };
            (command.to_string(), ran)
        };
        let mut out = HashMap::from([passed("npm ci"), passed("npm run lint")]);
        let mut todo = Vec::new();
        install_again(&mut out, &mut todo);
        assert!(todo.is_empty() && out.len() == 2, "nothing left to run");
        todo.push(("npm test".to_string(), false));
        install_again(&mut out, &mut todo);
        assert!(todo.contains(&("npm ci".to_string(), false)), "{todo:?}");
        assert!(!out.contains_key("npm ci") && out.contains_key("npm run lint"));
    }

    #[test]
    fn an_install_is_for_the_commands_of_its_project() {
        for (install, command, yes) in [
            ("npm ci", "cd web && npm test", true),
            ("cd web && npm ci", "cd web && npm test", true),
            ("cd web && npm ci", "cd web/app && npm test", true),
            ("cd web && npm ci", "cd api && go test ./...", false),
        ] {
            assert_eq!(serves(install, command), yes, "{install} for {command}");
        }
        let ran = Ran {
            command: "cd web && npm ci".into(),
            passed: true,
            ..Ran::default()
        };
        let mut out = HashMap::from([(ran.command.clone(), ran)]);
        let mut todo = vec![("cd api && go test ./...".to_string(), false)];
        install_again(&mut out, &mut todo);
        assert_eq!((out.len(), todo.len()), (1, 1), "web has nothing to run");
    }

    #[tokio::test]
    async fn a_command_needing_what_the_sandbox_lacks_is_blocked() {
        let dir = tempfile::tempdir().unwrap();
        let r = runner(dir.path());
        let ran = run(&r, &[("otto-no-such-tool-xyz --version", false)]).await;
        let ran = &ran["otto-no-such-tool-xyz --version"];
        assert_eq!(ran.exit_code, Some(127));
        assert!(ran.blocked.as_deref().unwrap().contains("not installed"));
        assert_eq!(
            blocked(1, "Error: connect ECONNREFUSED 127.0.0.1:5432", false).as_deref(),
            Some("a running service (a connection was refused)")
        );
        assert_eq!(
            blocked(6, "curl: (6) Could not resolve host: example.com", true).as_deref(),
            Some("network access")
        );
        assert!(blocked(1, "test a ... FAILED", true).is_none());
        // A test's own text is not the environment: its runner judged it.
        let test_said = "test retries_on_refusal ... FAILED\nError: connect ECONNREFUSED \
                         127.0.0.1:5432\ntest result: FAILED. 3 passed; 1 failed";
        assert!(blocked(101, test_said, true).is_none());
        assert!(blocked(1, "AssertionError: Could not resolve host stub", false).is_none());
        assert!(blocked(1, "sandbox-exec: deny(1) file-write-create /x", true).is_some());
        assert!(blocked(1, "rm: x: Operation not permitted", false).is_none());
        assert!(blocked(1, "rm: x: Operation not permitted", true).is_some());
    }

    #[test]
    fn evidence_stored_before_the_runner_reads_as_run_by_the_agent() {
        let e: CheckEvidence = serde_json::from_value(serde_json::json!({"round":1,
            "kind":"command","passed":true,"summary":"ok","command":"cargo test",
            "exit_code":0,"output_tail":"","value":null,"files":[],"session_id":"s",
            "at":"2026-12-08T00:00:00Z"}))
        .unwrap();
        assert_eq!(e.run_by, CheckRunBy::Agent);
        assert!(e.duration_secs.is_none() && !e.timed_out && e.blocked.is_none());
        let config: FlowPresetConfig = serde_json::from_value(serde_json::json!({})).unwrap();
        assert!(!config.checks_run_by_daemon, "opt-in");
    }

    /// The sandbox an agent session gets is the one the command runs under:
    /// a write outside the run's folder is denied.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_sandboxed_check_cannot_write_outside_its_folder() {
        if !otto_sandbox::is_supported() {
            return;
        }
        let root = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let root_path = std::fs::canonicalize(root.path()).unwrap();
        let cwd = root_path.join("run");
        std::fs::create_dir_all(&cwd).unwrap();
        let outside = root_path.join("outside.txt");
        let policy = otto_sandbox::SandboxPolicy::for_agent(
            &cwd,
            &root_path.join("home"),
            &root_path.join("Otto"),
            &[],
            otto_sandbox::NetworkPolicy::None,
        );
        let r = Runner {
            sandbox: Some(&policy),
            ..runner(&cwd)
        };
        let cmd = format!("echo ok > inside.txt && echo no > '{}'", outside.display());
        let ran = run(&r, &[(cmd.as_str(), false)]).await;
        assert!(cwd.join("inside.txt").exists(), "its folder stays writable");
        assert!(!outside.exists(), "a write outside the folder got through");
        let ran = &ran[cmd.as_str()];
        assert!(!ran.passed);
        assert!(
            ran.blocked
                .as_deref()
                .unwrap_or_default()
                .contains("sandbox")
        );
    }
}
