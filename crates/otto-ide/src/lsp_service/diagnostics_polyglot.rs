//! Fast Python, Shell (`bash`/`zsh`), JS/TS, and Rust syntax & import diagnostics.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};

use regex::Regex;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::target::ssh_exec::{read_pipe_capped, ProcessGroupKillGuard};
use crate::types::{IdeDiagnostic, IdeQuickFix};

use super::java_diag::make_delete_line_edit;
use super::navigation_ext::resolve_js_ts_module_files;

const MAX_DIAG_OUTPUT_BYTES: usize = 256 * 1024;
const DIAG_CMD_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_SUBPROC_DIAG_CACHE: usize = 256;
const CPP_DIAG_CACHE_TTL: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct SubprocDiagKey {
    pub(super) kind: &'static str,
    pub(super) path: String,
    pub(super) content_hash: [u8; 32],
    pub(super) extra: String,
}

type SubprocDiagCacheMap = HashMap<SubprocDiagKey, (u64, Instant, Vec<IdeDiagnostic>)>;

static SUBPROC_DIAG_CACHE: OnceLock<Mutex<SubprocDiagCacheMap>> = OnceLock::new();
static SUBPROC_DIAG_TICK: AtomicU64 = AtomicU64::new(1);

#[cfg(test)]
static SUBPROC_DIAG_SPAWNS: AtomicU64 = AtomicU64::new(0);

#[cfg(test)]
pub(super) fn subproc_diag_spawn_count() -> u64 {
    SUBPROC_DIAG_SPAWNS.load(Ordering::Relaxed)
}

pub(super) fn diag_content_hash(content: &str) -> [u8; 32] {
    Sha256::digest(content.as_bytes()).into()
}

pub(super) fn diag_env_fingerprint(env_map: &BTreeMap<String, String>) -> String {
    let mut hasher = Sha256::new();
    for (k, v) in env_map {
        if !crate::environments::is_dangerous_loader_env_key(k) {
            hasher.update(k.as_bytes());
            hasher.update(b"=");
            hasher.update(v.as_bytes());
            hasher.update(b"\0");
        }
    }
    hex::encode(hasher.finalize())
}

pub(super) fn diag_cache_get(
    key: &SubprocDiagKey,
    ttl: Option<Duration>,
) -> Option<Vec<IdeDiagnostic>> {
    let cache = SUBPROC_DIAG_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    let entry = guard.get_mut(key)?;
    if ttl.is_some_and(|limit| entry.1.elapsed() >= limit) {
        guard.remove(key);
        return None;
    }
    entry.0 = SUBPROC_DIAG_TICK.fetch_add(1, Ordering::Relaxed);
    Some(entry.2.clone())
}

pub(super) fn diag_cache_put(key: SubprocDiagKey, diags: Vec<IdeDiagnostic>) {
    let tick = SUBPROC_DIAG_TICK.fetch_add(1, Ordering::Relaxed);
    let cache = SUBPROC_DIAG_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if !guard.contains_key(&key) && guard.len() >= MAX_SUBPROC_DIAG_CACHE {
        if let Some(oldest) = guard
            .iter()
            .min_by_key(|(_, (t, _, _))| *t)
            .map(|(k, _)| k.clone())
        {
            guard.remove(&oldest);
        }
    }
    guard.insert(key, (tick, Instant::now(), diags));
}

struct InflightPathEntry {
    seq: u64,
    last_hash: [u8; 32],
    active: usize,
    tx: tokio::sync::watch::Sender<u64>,
}

type InflightDiagMap = HashMap<(&'static str, String), InflightPathEntry>;

static INFLIGHT_DIAG_PATHS: OnceLock<Mutex<InflightDiagMap>> = OnceLock::new();

/// Per-path superseding guard: when a newer diagnostic request arrives for the
/// same `(kind, path)` with different content, any older in-flight subprocess
/// is cancelled immediately (reaping its process group via `kill_on_drop`).
pub(super) struct SupersedeToken {
    key: (&'static str, String),
    seq: u64,
    rx: tokio::sync::watch::Receiver<u64>,
}

pub(super) fn begin_supersede(
    kind: &'static str,
    path: &str,
    content_hash: [u8; 32],
) -> SupersedeToken {
    let key = (kind, path.to_string());
    let map = INFLIGHT_DIAG_PATHS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    let (seq, rx) = match guard.get_mut(&key) {
        Some(entry) => {
            if entry.last_hash != content_hash {
                entry.seq = entry.seq.saturating_add(1);
                entry.last_hash = content_hash;
                let _ = entry.tx.send(entry.seq);
            }
            entry.active += 1;
            (entry.seq, entry.tx.subscribe())
        }
        None => {
            let (tx, rx) = tokio::sync::watch::channel(1u64);
            guard.insert(
                key.clone(),
                InflightPathEntry {
                    seq: 1,
                    last_hash: content_hash,
                    active: 1,
                    tx,
                },
            );
            (1, rx)
        }
    };
    SupersedeToken { key, seq, rx }
}

impl SupersedeToken {
    pub(super) async fn run_cancellable<F, T>(mut self, fut: F) -> Option<T>
    where
        F: Future<Output = T>,
    {
        let target = self.seq;
        let superseded = async {
            loop {
                if *self.rx.borrow_and_update() > target {
                    return;
                }
                if self.rx.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            }
        };
        tokio::select! {
            biased;
            _ = superseded => None,
            val = fut => Some(val),
        }
    }
}

impl Drop for SupersedeToken {
    fn drop(&mut self) {
        if let Some(map) = INFLIGHT_DIAG_PATHS.get() {
            let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = guard.get_mut(&self.key) {
                entry.active = entry.active.saturating_sub(1);
                if entry.active == 0 {
                    guard.remove(&self.key);
                }
            }
        }
    }
}

/// Spawn a syntax-check command, feed `input` to its stdin CONCURRENTLY with
/// draining stdout/stderr (avoiding >64 KiB pipe deadlocks), cap output bytes,
/// and reap the entire process group if the 2s budget expires.
async fn run_stdin_diag_cmd(
    mut cmd: Command,
    input: &[u8],
    read_stderr: bool,
    timeout: Duration,
) -> Option<(bool, String)> {
    cmd.kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);

    #[cfg(test)]
    SUBPROC_DIAG_SPAWNS.fetch_add(1, Ordering::Relaxed);
    let mut child = cmd.spawn().ok()?;
    let mut guard = ProcessGroupKillGuard::new(child.id());
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let res = tokio::time::timeout(timeout, async {
        let feed = async move {
            if let Some(mut si) = stdin {
                let _ = si.write_all(input).await;
                let _ = si.shutdown().await;
            }
        };
        let read_out = async move {
            match stdout {
                Some(r) => read_pipe_capped(r, MAX_DIAG_OUTPUT_BYTES).await.ok(),
                None => Some(Vec::new()),
            }
        };
        let read_err = async move {
            match stderr {
                Some(r) => read_pipe_capped(r, MAX_DIAG_OUTPUT_BYTES).await.ok(),
                None => Some(Vec::new()),
            }
        };
        let (_, out_bytes, err_bytes) = tokio::join!(feed, read_out, read_err);
        let status = child.wait().await.ok()?;
        let bytes = if read_stderr { err_bytes? } else { out_bytes? };
        Some((
            status.success(),
            String::from_utf8_lossy(&bytes).into_owned(),
        ))
    })
    .await
    .ok()
    .flatten();

    if res.is_some() {
        guard.disarm();
    }
    res
}

pub(super) async fn analyze_python_diagnostics(
    path: &str,
    content: &str,
    env_map: &BTreeMap<String, String>,
) -> Vec<IdeDiagnostic> {
    let py_bin = env_map
        .get("VIRTUAL_ENV")
        .map(|v| PathBuf::from(v).join("bin/python3"))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("python3"));
    let content_hash = diag_content_hash(content);
    let key = SubprocDiagKey {
        kind: "python",
        path: path.to_string(),
        content_hash,
        extra: py_bin.to_string_lossy().into_owned(),
    };
    if let Some(cached) = diag_cache_get(&key, None) {
        return cached;
    }

    let token = begin_supersede("python", path, content_hash);
    let script = "import ast,json,sys\nsrc=sys.stdin.read()\ntry:\n ast.parse(src)\nexcept SyntaxError as e:\n print(json.dumps({'line':e.lineno or 1,'col':e.offset or 1,'msg':e.msg}))\n";
    let mut cmd = Command::new(py_bin);
    // `-I` runs Python in isolated mode: ignores `PYTHONPATH` / `PYTHON*` env vars
    // and omits CWD / user site-packages from `sys.path` so workspace `sitecustomize.py`
    // or shadowed stdlib modules can never execute during passive syntax checks.
    cmd.args(["-I", "-c", script])
        .env_clear()
        .envs(crate::environments::shell_env::collect_safe_non_root_base_env());
    for (k, v) in env_map {
        if !crate::environments::is_dangerous_loader_env_key(k) {
            cmd.env(k, v);
        }
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let Some(cmd_res) = token
        .run_cancellable(run_stdin_diag_cmd(
            cmd,
            content.as_bytes(),
            false,
            DIAG_CMD_TIMEOUT,
        ))
        .await
    else {
        return Vec::new();
    };
    let diags = if let Some((_, stdout)) = cmd_res {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(stdout.trim()) {
            let ln = val.get("line").and_then(|v| v.as_u64()).unwrap_or(1) as u32;
            let col = val.get("col").and_then(|v| v.as_u64()).unwrap_or(1) as u32;
            let msg = val
                .get("msg")
                .and_then(|v| v.as_str())
                .unwrap_or("SyntaxError")
                .to_string();
            vec![IdeDiagnostic {
                line: ln,
                col,
                end_line: ln,
                end_col: col + 1,
                severity: "error".into(),
                code: "syntax_error".into(),
                source: "python".into(),
                message: msg,
                quick_fixes: Vec::new(),
            }]
        } else {
            find_simple_unused_imports(path, "python", content)
        }
    } else {
        find_simple_unused_imports(path, "python", content)
    };
    diag_cache_put(key, diags.clone());
    diags
}

pub(super) async fn analyze_shell_diagnostics(
    path: &str,
    lang: &str,
    content: &str,
) -> Vec<IdeDiagnostic> {
    let is_zsh = lang == "zsh"
        || path.ends_with(".zsh")
        || content
            .lines()
            .next()
            .is_some_and(|l| l.starts_with("#!") && l.contains("zsh"));
    // The bash the runner and debugger prefer (Homebrew 5), so bash-4+
    // syntax (`|&`, `;;&`) is not a false error under macOS's 3.2.
    let bin = if is_zsh {
        "/bin/zsh"
    } else {
        ["/opt/homebrew/bin/bash", "/usr/local/bin/bash"]
            .into_iter()
            .find(|b| Path::new(b).is_file())
            .unwrap_or("/bin/bash")
    };
    let content_hash = diag_content_hash(content);
    let key = SubprocDiagKey {
        kind: "shell",
        path: path.to_string(),
        content_hash,
        extra: bin.to_string(),
    };
    if let Some(cached) = diag_cache_get(&key, None) {
        return cached;
    }

    let token = begin_supersede("shell", path, content_hash);
    let mut cmd = Command::new(bin);
    cmd.arg("-n")
        .env_clear()
        .envs(crate::environments::shell_env::collect_safe_non_root_base_env())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let Some(cmd_res) = token
        .run_cancellable(run_stdin_diag_cmd(
            cmd,
            content.as_bytes(),
            true,
            DIAG_CMD_TIMEOUT,
        ))
        .await
    else {
        return Vec::new();
    };
    let Some((ok, stderr)) = cmd_res else {
        return Vec::new();
    };
    let diags = if ok {
        Vec::new()
    } else {
        static RE_SH: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"(?:line |:)(\d+):\s*(.+)$").expect("valid static regex"));
        let re = &*RE_SH;
        let mut diags = Vec::new();
        for line in stderr.lines() {
            if let Some(cap) = re.captures(line) {
                let ln: u32 = cap[1].parse().unwrap_or(1);
                diags.push(IdeDiagnostic {
                    line: ln,
                    col: 1,
                    end_line: ln,
                    end_col: 2,
                    severity: "error".into(),
                    code: "syntax_error".into(),
                    source: if is_zsh { "zsh" } else { "bash" }.into(),
                    message: cap[2].trim().to_string(),
                    quick_fixes: Vec::new(),
                });
            }
        }
        diags
    };
    diag_cache_put(key, diags.clone());
    diags
}

pub(super) fn analyze_js_ts_diagnostics(
    path: &str,
    content: &str,
    project_roots: &[PathBuf],
) -> Vec<IdeDiagnostic> {
    let lines: Vec<&str> = content.lines().collect();
    let mut out = Vec::new();
    let origin = Path::new(path);
    if origin.is_absolute() && origin.parent().is_some_and(|p| p.is_dir()) {
        for (idx, &raw) in lines.iter().enumerate() {
            let t = raw.trim();
            if (t.starts_with("import ") || t.starts_with("export ")) && t.contains("from ") {
                if let Some(spec) = super::navigation_imports::extract_last_quoted(t) {
                    if spec.starts_with('.')
                        && resolve_js_ts_module_files(&spec, origin, project_roots).is_empty()
                    {
                        let ln = (idx + 1) as u32;
                        let del_edit = make_delete_line_edit(path, &lines, ln);
                        out.push(IdeDiagnostic {
                            line: ln,
                            col: 1,
                            end_line: ln,
                            end_col: (raw.encode_utf16().count() as u32).max(1),
                            severity: "error".into(),
                            code: "unresolved_import".into(),
                            source: "otto-ts".into(),
                            message: format!("Cannot find module '{spec}'"),
                            quick_fixes: vec![IdeQuickFix {
                                title: format!("Remove unresolved import '{spec}'"),
                                line: ln,
                                end_line: ln,
                                replacement: String::new(),
                                delete_line: true,
                                is_preferred: true,
                                edits: vec![del_edit],
                            }],
                        });
                    }
                }
            }
        }
    }
    out.extend(find_simple_unused_imports(path, "typescript", content));
    out
}

pub(super) fn analyze_rust_diagnostics(path: &str, content: &str) -> Vec<IdeDiagnostic> {
    find_simple_unused_imports(path, "rust", content)
}

pub(super) async fn analyze_zig_diagnostics(
    path: &str,
    content: &str,
    env_map: &BTreeMap<String, String>,
) -> Vec<IdeDiagnostic> {
    if path.ends_with(".zon") {
        return find_simple_unused_imports(path, "zig", content);
    }
    let content_hash = diag_content_hash(content);
    let key = SubprocDiagKey {
        kind: "zig",
        path: path.to_string(),
        content_hash,
        extra: diag_env_fingerprint(env_map),
    };
    if let Some(cached) = diag_cache_get(&key, None) {
        return cached;
    }

    let token = begin_supersede("zig", path, content_hash);
    let mut cmd = Command::new("zig");
    cmd.arg("ast-check")
        .env_clear()
        .envs(crate::environments::shell_env::collect_safe_non_root_base_env());
    for (k, v) in env_map {
        if !crate::environments::is_dangerous_loader_env_key(k) {
            cmd.env(k, v);
        }
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let Some(cmd_res) = token
        .run_cancellable(run_stdin_diag_cmd(
            cmd,
            content.as_bytes(),
            true,
            DIAG_CMD_TIMEOUT,
        ))
        .await
    else {
        return Vec::new();
    };
    let diags = if let Some((ok, stderr)) = cmd_res {
        if !ok {
            let parsed = parse_zig_ast_check_stderr(&stderr);
            if !parsed.is_empty() {
                diag_cache_put(key, parsed.clone());
                return parsed;
            }
        }
        find_simple_unused_imports(path, "zig", content)
    } else {
        find_simple_unused_imports(path, "zig", content)
    };
    diag_cache_put(key, diags.clone());
    diags
}

pub(crate) fn parse_zig_ast_check_stderr(stderr: &str) -> Vec<IdeDiagnostic> {
    static RE_ZIG: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^.+?:(\d+):(\d+):\s*(error|warning|note):\s*(.+)$")
            .expect("valid static regex")
    });
    let re = &*RE_ZIG;
    let mut diags = Vec::new();
    for line in stderr.lines() {
        let trimmed = line.trim_end_matches('\r');
        if let Some(cap) = re.captures(trimmed) {
            let ln: u32 = cap[1].parse().unwrap_or(1);
            let col: u32 = cap[2].parse().unwrap_or(1);
            let sev = match &cap[3] {
                "warning" => "warning",
                "note" => "info",
                _ => "error",
            };
            diags.push(IdeDiagnostic {
                line: ln,
                col,
                end_line: ln,
                end_col: col + 1,
                severity: sev.into(),
                code: "zig_ast_check".into(),
                source: "zig".into(),
                message: cap[4].trim().to_string(),
                quick_fixes: Vec::new(),
            });
        }
    }
    diags
}

#[allow(clippy::disallowed_methods)]
fn resolve_cpp_include_dirs_sync(path: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(parent) = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .and_then(|p| std::fs::canonicalize(p).ok())
        .filter(|p| p.is_dir() && !p.to_string_lossy().starts_with('-'))
    {
        if let Some(grand) = parent.parent().filter(|p| p.is_dir()) {
            if let Ok(inc) = std::fs::canonicalize(grand.join("include")) {
                if inc.is_dir() && !inc.to_string_lossy().starts_with('-') {
                    dirs.push(parent);
                    dirs.push(inc);
                    return dirs;
                }
            }
        }
        dirs.push(parent);
    }
    dirs
}

pub(super) async fn analyze_cpp_diagnostics(
    path: &str,
    lang: &str,
    content: &str,
    env_map: &BTreeMap<String, String>,
) -> Vec<IdeDiagnostic> {
    let lower = path.to_ascii_lowercase();
    let is_c = lang == "c" && !lower.ends_with(".hpp") && !lower.ends_with(".hxx");
    let compiler = if is_c { "clang" } else { "clang++" };
    let content_hash = diag_content_hash(content);
    let key = SubprocDiagKey {
        kind: "cpp",
        path: path.to_string(),
        content_hash,
        extra: format!("{compiler}:{}", diag_env_fingerprint(env_map)),
    };
    if let Some(cached) = diag_cache_get(&key, Some(CPP_DIAG_CACHE_TTL)) {
        return cached;
    }

    let token = begin_supersede("cpp", path, content_hash);
    let path_owned = PathBuf::from(path);
    let include_dirs =
        tokio::task::spawn_blocking(move || resolve_cpp_include_dirs_sync(&path_owned))
            .await
            .unwrap_or_default();

    let mut cmd = Command::new(compiler);
    cmd.args([
        "-fsyntax-only",
        "-fno-color-diagnostics",
        "-x",
        if is_c { "c" } else { "c++" },
    ]);
    if !is_c {
        cmd.arg("-std=c++20");
    }
    for dir in include_dirs {
        cmd.arg("-I").arg(dir);
    }
    cmd.arg("-")
        .env_clear()
        .envs(crate::environments::shell_env::collect_safe_non_root_base_env());
    for (k, v) in env_map {
        if !crate::environments::is_dangerous_loader_env_key(k) {
            cmd.env(k, v);
        }
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let Some(cmd_res) = token
        .run_cancellable(run_stdin_diag_cmd(
            cmd,
            content.as_bytes(),
            true,
            DIAG_CMD_TIMEOUT,
        ))
        .await
    else {
        return Vec::new();
    };
    let Some((ok, stderr)) = cmd_res else {
        return Vec::new();
    };
    let diags = if ok {
        Vec::new()
    } else {
        parse_clang_stderr(&stderr)
    };
    diag_cache_put(key, diags.clone());
    diags
}

pub(crate) fn parse_clang_stderr(stderr: &str) -> Vec<IdeDiagnostic> {
    static RE_CLANG: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^.+?:(\d+):(\d+):\s*(fatal error|error|warning|note):\s*(.+)$")
            .expect("valid static regex")
    });
    let re = &*RE_CLANG;
    let mut diags = Vec::new();
    let has_stdin = stderr.lines().any(|l| l.starts_with("<stdin>:"));
    for line in stderr.lines() {
        let trimmed = line.trim_end_matches('\r');
        // Ignore diagnostics from included system headers when stdin (`<stdin>`) fails.
        if has_stdin && !trimmed.starts_with("<stdin>:") {
            continue;
        }
        if let Some(cap) = re.captures(trimmed) {
            let ln: u32 = cap[1].parse().unwrap_or(1);
            let col: u32 = cap[2].parse().unwrap_or(1);
            let sev = match &cap[3] {
                "warning" => "warning",
                "note" => "info",
                _ => "error",
            };
            diags.push(IdeDiagnostic {
                line: ln,
                col,
                end_line: ln,
                end_col: col + 1,
                severity: sev.into(),
                code: "clang_syntax".into(),
                source: "clang".into(),
                message: cap[4].trim().to_string(),
                quick_fixes: Vec::new(),
            });
        }
    }
    diags
}

pub(super) async fn analyze_kotlin_diagnostics(
    path: &str,
    content: &str,
    _env_map: &BTreeMap<String, String>,
) -> Vec<IdeDiagnostic> {
    // Fast stateless fallback when kotlin-language-server is unavailable:
    // flag unused imports (non-wildcard, non-operator/extension-like).
    find_simple_unused_imports(path, "kotlin", content)
}

pub fn parse_kotlinc_stderr(stderr: &str) -> Vec<IdeDiagnostic> {
    static RE_KT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^.+?:(\d+):(\d+):\s*(error|warning|info):\s*(.+)$")
            .expect("valid static regex")
    });
    let re = &*RE_KT;
    let mut diags = Vec::new();
    for line in stderr.lines() {
        let trimmed = line.trim_end_matches('\r');
        if let Some(cap) = re.captures(trimmed) {
            let ln: u32 = cap[1].parse().unwrap_or(1);
            let col: u32 = cap[2].parse().unwrap_or(1);
            let sev = match &cap[3] {
                "warning" => "warning",
                "info" => "info",
                _ => "error",
            };
            diags.push(IdeDiagnostic {
                line: ln,
                col,
                end_line: ln,
                end_col: col + 1,
                severity: sev.into(),
                code: "kotlinc".into(),
                source: "kotlinc".into(),
                message: cap[4].trim().to_string(),
                quick_fixes: Vec::new(),
            });
        }
    }
    diags
}

fn find_simple_unused_imports(path: &str, lang: &str, content: &str) -> Vec<IdeDiagnostic> {
    let lines: Vec<&str> = content.lines().collect();
    let mut imports: Vec<(u32, String)> = Vec::new();
    let mut in_triple = false;
    for (idx, &raw) in lines.iter().enumerate() {
        let ln = (idx + 1) as u32;
        let t = raw.trim();
        if lang == "python" {
            // `import x` text inside a docstring or a triple-quoted template is not an import.
            let quotes = t.matches("\"\"\"").count() + t.matches("'''").count();
            let was_in = in_triple;
            in_triple ^= quotes % 2 == 1;
            if was_in || quotes > 0 {
                continue;
            }
        }
        match lang {
            "rust" => {
                if let Some(rest) = t.strip_prefix("use ").and_then(|s| s.strip_suffix(';')) {
                    if !rest.contains('{') && !rest.contains('*') {
                        let sym = rest
                            .split(" as ")
                            .last()
                            .and_then(|s| s.rsplit("::").next())
                            .unwrap_or("")
                            .trim();
                        if !sym.is_empty() && sym != "self" {
                            imports.push((ln, sym.to_string()));
                        }
                    }
                }
            }
            "python" => {
                // `import yaml  # type: ignore`: the comment is not part of the name.
                let code = t.split('#').next().unwrap_or("").trim();
                if let Some(rest) = code.strip_prefix("import ") {
                    if !rest.contains(',') {
                        let sym = rest
                            .split(" as ")
                            .last()
                            .and_then(|s| s.rsplit('.').next())
                            .unwrap_or("")
                            .trim();
                        if !sym.is_empty() {
                            imports.push((ln, sym.to_string()));
                        }
                    }
                }
            }
            "typescript" | "javascript"
                if t.starts_with("import ")
                    && t.contains(" from ")
                    && !t.contains(',')
                    && !t.contains('*') =>
            {
                let head = t.split(" from ").next().unwrap_or("");
                let head = head.trim_start_matches("import").trim_start();
                // `import type { X }`, not `import typeorm`.
                let head = head.strip_prefix("type ").unwrap_or(head);
                let sym = head
                    .trim_matches(|c: char| matches!(c, '{' | '}' | ' '))
                    .split(" as ")
                    .last()
                    .unwrap_or("")
                    .trim();
                if !sym.is_empty() {
                    imports.push((ln, sym.to_string()));
                }
            }
            "zig" => {
                if let Some(rest) = t.strip_prefix("const ") {
                    if let Some((lhs, rhs)) = rest.split_once('=') {
                        let rhs_t = rhs.trim();
                        if rhs_t.starts_with("@import(") && rhs_t.ends_with(';') {
                            let sym = lhs.trim();
                            if !sym.is_empty()
                                && sym != "_"
                                && sym.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                            {
                                imports.push((ln, sym.to_string()));
                            }
                        }
                    }
                }
            }
            "kotlin" => {
                let code = t
                    .split("//")
                    .next()
                    .unwrap_or("")
                    .trim()
                    .trim_end_matches(';');
                if let Some(rest) = code.strip_prefix("import ") {
                    if !rest.contains('*') {
                        let sym = rest
                            .split(" as ")
                            .last()
                            .and_then(|s| s.rsplit('.').next())
                            .unwrap_or("")
                            .trim();
                        if !sym.is_empty()
                            && sym.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                        {
                            imports.push((ln, sym.to_string()));
                        }
                    }
                }
            }
            _ => {}
        }
    }

    if imports.is_empty() {
        return Vec::new();
    }

    let import_lns: HashSet<u32> = imports.iter().map(|(l, _)| *l).collect();
    let mut unused_syms: HashSet<&str> = imports.iter().map(|(_, s)| s.as_str()).collect();
    for (idx, &raw) in lines.iter().enumerate() {
        if import_lns.contains(&((idx + 1) as u32)) {
            continue;
        }
        let bytes = raw.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            let b = bytes[i];
            if b.is_ascii_alphanumeric() || b == b'_' {
                let start = i;
                i += 1;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                if b.is_ascii_alphabetic() || b == b'_' {
                    unused_syms.remove(&raw[start..i]);
                    if unused_syms.is_empty() {
                        return Vec::new();
                    }
                }
            } else {
                i += 1;
            }
        }
    }

    let mut out = Vec::with_capacity(unused_syms.len());
    for &(ln, ref sym) in &imports {
        if unused_syms.contains(sym.as_str()) {
            let del_edit = make_delete_line_edit(path, &lines, ln);
            out.push(IdeDiagnostic {
                line: ln,
                col: 1,
                end_line: ln,
                end_col: (lines[(ln - 1) as usize].encode_utf16().count() as u32).max(1),
                severity: "warning".into(),
                code: "unused_import".into(),
                source: format!("otto-{lang}"),
                message: format!("Unused import '{sym}'"),
                quick_fixes: vec![IdeQuickFix {
                    title: format!("Remove unused import '{sym}'"),
                    line: ln,
                    end_line: ln,
                    replacement: String::new(),
                    delete_line: true,
                    // A text heuristic: never the one-key default fix.
                    is_preferred: false,
                    edits: vec![del_edit],
                }],
            });
        }
    }
    out
}

#[cfg(test)]
mod python_unused_import_tests {
    use super::find_simple_unused_imports;

    #[test]
    fn noqa_comments_and_imports_inside_triple_quoted_text_are_not_flagged() {
        let src = "import validate_skill  # noqa: E402\nimport yaml  # type: ignore\nimport os\nTPL = f\"\"\"\nimport {{ RouterOutlet }} from '@angular/router';\n\"\"\"\nvalidate_skill.run(yaml.safe_load(TPL))\n";
        let diags = find_simple_unused_imports("x.py", "python", src);
        let lines: Vec<u32> = diags.iter().map(|d| d.line).collect();
        assert_eq!(lines, vec![3], "only `os` is unused: {diags:?}");
    }

    #[tokio::test]
    async fn large_inputs_over_pipe_buffer_do_not_deadlock_polyglot_diagnostics() {
        use super::{analyze_python_diagnostics, analyze_shell_diagnostics};
        use std::collections::BTreeMap;

        // >128 KiB (> 64 KiB OS pipe buffer) with a syntax error at the very end.
        let mut big_py = String::with_capacity(160_000);
        for i in 0..4000 {
            big_py.push_str(&format!("x_{i} = {i} + 12345678901234567890\n"));
        }
        big_py.push_str("def broken(:\n");
        let py_diags = analyze_python_diagnostics("big.py", &big_py, &BTreeMap::new()).await;
        assert!(
            py_diags
                .iter()
                .any(|d| d.code == "syntax_error" && d.line >= 4000),
            "expected syntax error at tail of >128 KiB python file: {py_diags:?}"
        );

        let mut big_sh = String::with_capacity(160_000);
        for i in 0..4000 {
            big_sh.push_str(&format!("var_{i}='0123456789abcdef0123456789'\n"));
        }
        big_sh.push_str("if [ 1 -eq 1 ]; then\n");
        let sh_diags = analyze_shell_diagnostics("big.sh", "bash", &big_sh).await;
        assert!(
            sh_diags.iter().any(|d| d.code == "syntax_error"),
            "expected syntax error at tail of >128 KiB shell file: {sh_diags:?}"
        );
    }

    #[tokio::test]
    async fn repeated_polyglot_diagnostics_hit_cache_and_superseding_cancels_stale() {
        use super::{
            analyze_python_diagnostics, analyze_shell_diagnostics, begin_supersede,
            diag_content_hash, subproc_diag_spawn_count,
        };
        use std::collections::BTreeMap;
        use std::time::Duration;

        let py_src = "import os\nprint(os.getcwd())\n";
        let d1 = analyze_python_diagnostics("cache_hit_test.py", py_src, &BTreeMap::new()).await;
        let after_cold = subproc_diag_spawn_count();
        let d2 = analyze_python_diagnostics("cache_hit_test.py", py_src, &BTreeMap::new()).await;
        let after_warm = subproc_diag_spawn_count();
        assert_eq!(d1.len(), d2.len());
        assert_eq!(
            after_cold, after_warm,
            "unchanged python file must spawn 0 subprocesses on repeat"
        );

        let sh_src = "echo hello\n";
        let s1 = analyze_shell_diagnostics("cache_hit_test.sh", "bash", sh_src).await;
        let sh_cold = subproc_diag_spawn_count();
        let s2 = analyze_shell_diagnostics("cache_hit_test.sh", "bash", sh_src).await;
        let sh_warm = subproc_diag_spawn_count();
        assert_eq!(s1.len(), s2.len());
        assert_eq!(
            sh_cold, sh_warm,
            "unchanged shell file must spawn 0 subprocesses on repeat"
        );

        // Superseding guard: newer content for the same path cancels older in-flight task.
        let tok_old = begin_supersede("python", "supersede_test.py", diag_content_hash("v1"));
        let old_task = tokio::spawn(async move {
            tok_old
                .run_cancellable(async {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    42u32
                })
                .await
        });
        tokio::task::yield_now().await;
        let tok_new = begin_supersede("python", "supersede_test.py", diag_content_hash("v2"));
        assert!(
            old_task.await.unwrap().is_none(),
            "older in-flight diagnostic must be cancelled when newer content arrives"
        );
        assert_eq!(tok_new.run_cancellable(async { 99u32 }).await, Some(99));
    }

    #[tokio::test]
    #[ignore = "empirical before/after benchmark for IA-5 Python diagnostics"]
    async fn bench_ia5_python_diagnostics_cold_vs_cached() {
        use super::{analyze_python_diagnostics, subproc_diag_spawn_count};
        use std::collections::BTreeMap;

        let path = "bench_ia5_py_file.py";
        let src = "import json\ndef load(s):\n    return json.loads(s)\n";
        let env = BTreeMap::new();

        let t0 = std::time::Instant::now();
        let d1 = analyze_python_diagnostics(path, src, &env).await;
        let cold_ms = t0.elapsed().as_secs_f64() * 1000.0;

        let before = subproc_diag_spawn_count();
        let t1 = std::time::Instant::now();
        let d2 = analyze_python_diagnostics(path, src, &env).await;
        let warm_ms = t1.elapsed().as_secs_f64() * 1000.0;
        let warm_spawns = subproc_diag_spawn_count() - before;
        assert_eq!(d1.len(), d2.len());
        assert_eq!(warm_spawns, 0);
        eprintln!(
            "IA-5 PYTHON DIAG BENCH:\n\
             BEFORE (cold python3 -I spawn): {cold_ms:.2} ms\n\
             AFTER  (warm cached, 0 spawns): {warm_ms:.4} ms ({:.1}x)",
            cold_ms / warm_ms.max(0.0001)
        );
    }
}
