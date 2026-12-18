//! Go Optimization tools for the IDE (GoLand's "Go Optimization" panel):
//! escape analysis (`go build -gcflags=-m`, [`escape`]), struct field-order
//! optimization ([`layout`], sizes from `go/types` via a stdlib-only probe) and
//! pprof profiles ([`pprof`]: capture from a test/benchmark or a running
//! service's `/debug/pprof`, then a top table and a flame graph).
//!
//! Local targets only. Every tool runs on an explicit request, under the
//! project's run environment, bounded in time and output, in its own process
//! group (dropping the request or [`cancel`] kills the whole group).

pub mod escape;
pub mod layout;
pub mod pprof;

use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use dashmap::DashMap;
use otto_core::{Error, Result};
use serde::{Deserialize, Serialize};
use tokio::process::Command;
use tokio::sync::Notify;

use crate::target::ExecOutput;
use crate::toolchains::{find_executable_in, is_executable_file};
use crate::types::IdeTargetSpec;

/// Backstop for one analysis; Stop is the person's escape hatch.
pub const GO_OPT_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// Bytes kept from a tool's stdout / stderr (the head).
pub const GO_OPT_OUTPUT_CAP: usize = 32 * 1024 * 1024;

/// `POST /ide/go-opt/escape` and `/ide/go-opt/structs`.
#[derive(Debug, Clone, Deserialize)]
pub struct GoOptRunReq {
    pub target: IdeTargetSpec,
    /// Files or folders to analyse (relative to the root, or absolute inside a
    /// project root); empty = every Go module in the project.
    #[serde(default)]
    pub paths: Vec<String>,
    /// Client-chosen id that `POST /ide/go-opt/cancel` stops.
    #[serde(default)]
    pub run_id: Option<String>,
}

/// `POST /ide/go-opt/cancel`.
#[derive(Debug, Clone, Deserialize)]
pub struct GoOptCancelReq {
    pub run_id: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct GoOptCancelResp {
    /// A run with that id was live and is now stopped.
    pub cancelled: bool,
}

/// One Go module to run a tool in: its folder, the package patterns, and
/// (for file scopes) the only files whose results count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModulePlan {
    pub dir: PathBuf,
    pub patterns: Vec<String>,
    pub files: Option<Vec<PathBuf>>,
}

impl ModulePlan {
    /// Does a result at `path` belong to this plan's scope?
    pub fn keeps(&self, path: &Path) -> bool {
        self.files
            .as_ref()
            .is_none_or(|f| f.iter().any(|p| p == path))
    }
}

const SKIP_DIRS: &[&str] = &["vendor", "node_modules", "testdata"];

/// Every `go.mod` folder under `root` (itself included), at most `depth` deep.
/// Blocking: callers run it off the async workers.
#[allow(clippy::disallowed_methods)]
fn find_modules(root: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if root.join("go.mod").is_file() {
        out.push(root.to_path_buf());
    }
    let Ok(rd) = std::fs::read_dir(root) else {
        return;
    };
    if depth == 0 {
        return;
    }
    let mut dirs: Vec<PathBuf> = rd
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|e| {
            let n = e.file_name();
            let n = n.to_string_lossy();
            !n.starts_with('.') && !SKIP_DIRS.contains(&n.as_ref())
        })
        .map(|e| e.path())
        .collect();
    dirs.sort();
    for d in dirs {
        find_modules(&d, depth - 1, out);
    }
}

/// The nearest folder at or above `dir` holding a `go.mod`, not above `root`.
fn module_of(dir: &Path, root: &Path) -> Option<PathBuf> {
    dir.ancestors()
        .take_while(|d| d.starts_with(root))
        .find(|d| d.join("go.mod").is_file())
        .map(Path::to_path_buf)
}

fn pattern_for(module: &Path, dir: &Path, recursive: bool) -> String {
    let rel = dir.strip_prefix(module).unwrap_or(Path::new(""));
    let rel = rel.to_string_lossy().replace('\\', "/");
    let base = if rel.is_empty() {
        ".".to_string()
    } else {
        format!("./{rel}")
    };
    if recursive {
        format!("{}/...", base.trim_end_matches('/'))
    } else {
        base
    }
}

/// Turn a scope (files / folders, or nothing = whole project) into one plan per
/// Go module. Paths outside `roots` are refused; non-Go files are ignored.
/// Blocking (disk walk).
pub fn plan_modules(roots: &[PathBuf], paths: &[String]) -> Result<Vec<ModulePlan>> {
    let primary = roots
        .first()
        .ok_or_else(|| Error::Invalid("no project root".into()))?;
    if paths.iter().all(|p| p.trim().is_empty()) {
        let mut mods = Vec::new();
        for r in roots {
            find_modules(r, 4, &mut mods);
        }
        mods.dedup();
        if mods.is_empty() {
            return Err(Error::Invalid("no go.mod found in this project".into()));
        }
        return Ok(mods
            .into_iter()
            .map(|dir| ModulePlan {
                dir,
                patterns: vec!["./...".into()],
                files: None,
            })
            .collect());
    }
    let mut plans: Vec<ModulePlan> = Vec::new();
    for raw in paths.iter().map(|p| p.trim()).filter(|p| !p.is_empty()) {
        let cand = if Path::new(raw).is_absolute() {
            PathBuf::from(raw)
        } else {
            primary.join(raw)
        };
        let abs = std::fs::canonicalize(&cand)
            .map_err(|_| Error::NotFound(format!("'{raw}' not found")))?;
        let Some(root) = roots.iter().find(|r| abs.starts_with(r)) else {
            return Err(Error::Forbidden(format!("'{raw}' is outside the project")));
        };
        let is_file = abs.is_file();
        if is_file && abs.extension().is_none_or(|e| e != "go") {
            continue;
        }
        let dir = if is_file {
            abs.parent().unwrap_or(root).to_path_buf()
        } else {
            abs.clone()
        };
        let Some(module) = module_of(&dir, root) else {
            return Err(Error::Invalid(format!(
                "'{raw}' is not inside a Go module (no go.mod)"
            )));
        };
        let pattern = pattern_for(&module, &dir, !is_file);
        let plan_idx = match plans.iter().position(|p| p.dir == module) {
            Some(i) => i,
            None => {
                plans.push(ModulePlan {
                    dir: module,
                    patterns: Vec::new(),
                    files: Some(Vec::new()),
                });
                plans.len() - 1
            }
        };
        let plan = &mut plans[plan_idx];
        if !plan.patterns.contains(&pattern) {
            plan.patterns.push(pattern);
        }
        // A folder in scope keeps every result of its packages.
        match (&mut plan.files, is_file) {
            (Some(files), true) => files.push(abs),
            (files, false) => *files = None,
            _ => {}
        }
    }
    if plans.is_empty() {
        return Err(Error::Invalid("no Go files in this scope".into()));
    }
    Ok(plans)
}

/// The `go` the project's runs use: `$GOROOT/bin/go`, else the first on `PATH`.
pub fn go_binary(env: &BTreeMap<String, String>) -> PathBuf {
    env.get("GOROOT")
        .map(|gr| Path::new(gr).join("bin/go"))
        .filter(|p| is_executable_file(p))
        .or_else(|| {
            let dirs: Vec<PathBuf> = std::env::split_paths(env.get("PATH")?).collect();
            find_executable_in(&dirs, &["go"])
        })
        .unwrap_or_else(|| PathBuf::from("go"))
}

/// Run `go <args>` in `cwd` under `env`, bounded; the process group dies with
/// the returned future.
pub async fn run_go(
    go: &Path,
    args: &[String],
    cwd: &Path,
    env: &BTreeMap<String, String>,
    timeout: Duration,
) -> Result<ExecOutput> {
    let mut cmd = Command::new(go);
    cmd.args(args)
        .current_dir(cwd)
        .env_clear()
        .envs(env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    crate::target::ssh_exec::run_command_bounded_with_caps(
        cmd,
        None,
        timeout,
        GO_OPT_OUTPUT_CAP,
        GO_OPT_OUTPUT_CAP,
    )
    .await
    .map_err(|e| match e {
        Error::Upstream(m) if m.starts_with("failed to start") => Error::Invalid(format!(
            "couldn't start `{}` — is Go installed for this project? ({m})",
            go.display()
        )),
        other => other,
    })
}

/// The last `max` bytes of a tool's output, for an error message.
pub fn tail(text: &str, max: usize) -> String {
    let t = text.trim();
    if t.len() <= max {
        return t.to_string();
    }
    let cut = t.ceil_char_boundary(t.len().saturating_sub(max));
    format!("…{}", &t[cut..])
}

static LIVE_RUNS: LazyLock<DashMap<String, Arc<Notify>>> = LazyLock::new(DashMap::new);

/// Run `work` so that [`cancel`] with the same key stops it (its future is
/// dropped, which kills the tool's process group).
pub async fn cancellable<T>(
    key: Option<String>,
    work: impl Future<Output = Result<T>>,
) -> Result<T> {
    let Some(key) = key else { return work.await };
    let stop = Arc::new(Notify::new());
    LIVE_RUNS.insert(key.clone(), stop.clone());
    let res = tokio::select! {
        r = work => r,
        _ = stop.notified() => Err(Error::Conflict("cancelled".into())),
    };
    LIVE_RUNS.remove_if(&key, |_, v| Arc::ptr_eq(v, &stop));
    res
}

/// Stop the live run under `key`; false when none is live.
pub fn cancel(key: &str) -> bool {
    LIVE_RUNS.remove(key).map(|(_, n)| n.notify_one()).is_some()
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
