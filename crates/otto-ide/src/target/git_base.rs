//! Clean `HEAD` blob reader (`GET /ide/fs/git-base`) for IDE gutter change markers.
//!
//! Resolves the enclosing Git repository starting from the file's own parent
//! directory (supporting multi-root secondary project folders, git worktrees, and
//! submodules across both Local and SSH targets), passes `GIT_OPTIONAL_LOCKS=0` on
//! every read-only `git` invocation, guards staged rename scans behind a fast
//! `git ls-files --stage -- <rel_path>` check, propagates real `git cat-file`
//! errors, and caps blob reads at `MAX_FILE_READ_BYTES`.

use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use dashmap::DashMap;
use otto_core::keyed_lock::KeyedLocks;
use otto_core::{Error, Result};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use crate::lsp_host::pool_spawn::kill_process_group_sync;
use crate::types::IdeGitBaseResp;

use super::fs_ops::enforce_non_root_path;
use super::path_resolve::{remote_parent, resolve_remote_in_roots_or_sdk};
use super::sdk_paths::{is_virtual_archive_uri, resolve_local_readable_lazy};
use super::ssh_exec::write_ssh_env_preamble;
use super::{
    resolve_local_prospective_in_roots, ResolvedTarget, TargetManager, MAX_FILE_READ_BYTES,
};

const GIT_BASE_TIMEOUT: Duration = Duration::from_secs(2);
const SSH_GIT_BASE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_PORCELAIN_BYTES: u64 = 2 * 1024 * 1024;
const TOPLEVEL_CACHE_TTL: Duration = Duration::from_secs(30);
const TOPLEVEL_CACHE_CAP: usize = 128;

struct PgKillGuard(Option<u32>);

impl Drop for PgKillGuard {
    fn drop(&mut self) {
        if let Some(pgid) = self.0.take() {
            #[cfg(unix)]
            kill_process_group_sync(pgid);
            #[cfg(not(unix))]
            let _ = pgid;
        }
    }
}

fn toplevel_cache() -> &'static DashMap<PathBuf, (Instant, Option<PathBuf>)> {
    static CACHE: OnceLock<DashMap<PathBuf, (Instant, Option<PathBuf>)>> = OnceLock::new();
    CACHE.get_or_init(DashMap::new)
}

fn hardened_git_ro() -> tokio::process::Command {
    let mut cmd = otto_git_cmd::hardened_command();
    cmd.env("GIT_OPTIONAL_LOCKS", "0");
    cmd
}

pub(super) fn ssh_git_env() -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    env.insert("GIT_OPTIONAL_LOCKS".into(), "0".into());
    env.insert(
        "GIT_CONFIG_PARAMETERS".into(),
        otto_git_cmd::HARDENED_GIT_CONFIG.into(),
    );
    env.insert("GIT_TERMINAL_PROMPT".into(), "0".into());
    env.insert("GIT_PAGER".into(), "cat".into());
    env
}

pub(crate) fn normalize_git_rel_path(rel: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg.to_str()?;
                if s.is_empty() || s == "." || s == ".." {
                    return None;
                }
                parts.push(s);
            }
            _ => return None,
        }
    }
    if parts.is_empty() {
        return None;
    }
    let joined = parts.join("/");
    if joined.trim_start().starts_with('-')
        || joined.chars().any(|c| c == '\0' || c == '\n' || c == '\r')
    {
        return None;
    }
    Some(joined)
}

fn nearest_existing_ancestor(file_path: &Path) -> Option<PathBuf> {
    let mut cur = file_path.parent();
    while let Some(d) = cur {
        if d.is_dir() {
            return Some(d.to_path_buf());
        }
        cur = d.parent();
    }
    None
}

fn cache_toplevel(key: PathBuf, val: Option<PathBuf>) {
    let cache = toplevel_cache();
    if cache.len() >= TOPLEVEL_CACHE_CAP {
        cache.retain(|_, (ts, _)| ts.elapsed() < TOPLEVEL_CACHE_TTL);
        if cache.len() >= TOPLEVEL_CACHE_CAP {
            if let Some(k) = cache.iter().next().map(|e| e.key().clone()) {
                cache.remove(&k);
            }
        }
    }
    cache.insert(key, (Instant::now(), val));
}

enum FastToplevelWalk {
    Resolved(Option<PathBuf>),
    NeedGit,
}

#[allow(clippy::disallowed_methods)] // bounded ancestor stat walk executed inside spawn_blocking
fn fast_walk_git_toplevel(probe_dir: &Path) -> FastToplevelWalk {
    if std::env::var_os("GIT_DIR").is_some() || std::env::var_os("GIT_WORK_TREE").is_some() {
        return FastToplevelWalk::NeedGit;
    }
    let cache = toplevel_cache();
    let mut cur = Some(probe_dir);
    let mut steps = 0usize;
    while let Some(dir) = cur {
        if steps > 64 {
            return FastToplevelWalk::NeedGit;
        }
        steps += 1;
        if let Some(hit) = cache.get(dir) {
            if hit.0.elapsed() < TOPLEVEL_CACHE_TTL {
                let ans = hit.1.clone();
                drop(hit);
                if dir != probe_dir {
                    cache_toplevel(probe_dir.to_path_buf(), ans.clone());
                }
                return FastToplevelWalk::Resolved(ans);
            }
        }
        let dot_git = dir.join(".git");
        if let Ok(meta) = std::fs::symlink_metadata(&dot_git) {
            if meta.is_dir() && dot_git.join("HEAD").exists() {
                let resolved = if otto_core::paths::is_broad_non_project_root(dir) {
                    None
                } else {
                    std::fs::canonicalize(dir)
                        .ok()
                        .filter(|c| !otto_core::paths::is_broad_non_project_root(c))
                };
                cache_toplevel(dir.to_path_buf(), resolved.clone());
                if dir != probe_dir {
                    cache_toplevel(probe_dir.to_path_buf(), resolved.clone());
                }
                return FastToplevelWalk::Resolved(resolved);
            }
            // `.git` file (worktree/submodule) or symlink — defer to `git rev-parse`.
            return FastToplevelWalk::NeedGit;
        }
        if otto_core::paths::is_broad_non_project_root(dir) {
            cache_toplevel(probe_dir.to_path_buf(), None);
            return FastToplevelWalk::Resolved(None);
        }
        cur = dir.parent();
    }
    cache_toplevel(probe_dir.to_path_buf(), None);
    FastToplevelWalk::Resolved(None)
}

async fn resolve_git_toplevel(probe_dir: &Path) -> Option<PathBuf> {
    if let Some(hit) = toplevel_cache().get(probe_dir) {
        if hit.0.elapsed() < TOPLEVEL_CACHE_TTL {
            return hit.1.clone();
        }
    }

    let probe_walk = probe_dir.to_path_buf();
    if let Ok(FastToplevelWalk::Resolved(ans)) =
        tokio::task::spawn_blocking(move || fast_walk_git_toplevel(&probe_walk)).await
    {
        return ans;
    }

    let mut cmd = hardened_git_ro();
    cmd.arg("-C")
        .arg(probe_dir)
        .args(["rev-parse", "--show-toplevel"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);

    // Only an answer git actually gave is cached: a spawn failure or timeout
    // must not pin "not a repo" (and an empty gutter baseline) for the TTL.
    let mut definitive = false;
    let resolved = async {
        let mut child = cmd.spawn().ok()?;
        let mut guard = PgKillGuard(child.id());
        let stdout = child.stdout.take()?;
        let mut buf = Vec::new();
        let ok = tokio::time::timeout(GIT_BASE_TIMEOUT, async {
            stdout.take(16 * 1024).read_to_end(&mut buf).await.ok()?;
            let status = child.wait().await.ok()?;
            definitive = true;
            status.success().then_some(())
        })
        .await
        .ok()
        .flatten();
        ok?;
        guard.0 = None;
        let raw = std::str::from_utf8(&buf).ok()?.trim().to_string();
        if raw.is_empty() {
            return None;
        }
        tokio::task::spawn_blocking(move || {
            let p = PathBuf::from(&raw);
            if otto_core::paths::is_broad_non_project_root(&p) {
                return None;
            }
            #[allow(clippy::disallowed_methods)]
            let canon = std::fs::canonicalize(&p).ok()?;
            if otto_core::paths::is_broad_non_project_root(&canon) {
                return None;
            }
            Some(canon)
        })
        .await
        .ok()
        .flatten()
    }
    .await;

    if !definitive {
        return resolved;
    }
    if let Some(ref top) = resolved {
        cache_toplevel(top.clone(), Some(top.clone()));
    }
    cache_toplevel(probe_dir.to_path_buf(), resolved.clone());
    resolved
}

pub(crate) fn is_missing_head_blob(stderr: &str) -> bool {
    let low = stderr.to_ascii_lowercase();
    const FATAL_CORRUPTION_OR_PERM: &[&str] = &[
        "corrupt",
        "permission denied",
        "dubious ownership",
        "unable to open",
        "unable to read",
        "unable to unpack",
        "inflate:",
        "short read",
        "bad object",
        "packfile",
    ];
    if FATAL_CORRUPTION_OR_PERM.iter().any(|m| low.contains(m)) {
        return false;
    }
    const MISSING_MARKERS: &[&str] = &[
        "not a valid object name",
        "does not exist in",
        "exists on disk, but not in",
        "invalid object name",
        "bad revision",
        "unknown revision",
        "ambiguous argument",
        "is a tree",
    ];
    MISSING_MARKERS.iter().any(|m| low.contains(m))
}

struct HeadBlobData {
    content: Option<String>,
    binary: bool,
    truncated: bool,
}

fn decode_head_blob_bytes(mut out_buf: Vec<u8>, cap: usize) -> HeadBlobData {
    let truncated = out_buf.len() > cap;
    if truncated {
        out_buf.truncate(cap);
    }
    if out_buf.contains(&0) {
        return HeadBlobData {
            content: None,
            binary: true,
            truncated,
        };
    }
    let slice = if truncated {
        otto_core::text::trim_incomplete_utf8_tail(&out_buf)
    } else {
        out_buf.as_slice()
    };
    let Ok(s) = std::str::from_utf8(slice) else {
        return HeadBlobData {
            content: None,
            binary: true,
            truncated,
        };
    };
    HeadBlobData {
        content: Some(s.to_owned()),
        binary: false,
        truncated,
    }
}

const CAT_FILE_POOL_CAP: usize = 8;
const CAT_FILE_IDLE_TTL: Duration = Duration::from_secs(120);
const CAT_FILE_MAX_DRAIN_BYTES: usize = 4 * 1024 * 1024;

static CAT_FILE_LOCKS: KeyedLocks<PathBuf> = KeyedLocks::new();

struct CatFileBatchWorker {
    _child: tokio::process::Child,
    _pg_guard: PgKillGuard,
    stdin: tokio::process::ChildStdin,
    stdout: BufReader<tokio::process::ChildStdout>,
    stderr_bytes: std::sync::Arc<std::sync::atomic::AtomicU64>,
    last_used: Instant,
}

#[derive(Default)]
struct CatFilePool {
    workers: HashMap<PathBuf, CatFileBatchWorker>,
    reaper_running: bool,
}

fn cat_file_pool() -> &'static Mutex<CatFilePool> {
    static POOL: OnceLock<Mutex<CatFilePool>> = OnceLock::new();
    POOL.get_or_init(|| Mutex::new(CatFilePool::default()))
}

fn cache_cat_file_worker(key: PathBuf, mut worker: CatFileBatchWorker) {
    worker.last_used = Instant::now();
    let mut pool = cat_file_pool().lock().unwrap_or_else(|e| e.into_inner());
    let workers = &mut pool.workers;
    if workers.len() >= CAT_FILE_POOL_CAP && !workers.contains_key(&key) {
        if let Some(oldest) = workers
            .iter()
            .min_by_key(|(_, w)| w.last_used)
            .map(|(k, _)| k.clone())
        {
            workers.remove(&oldest);
        }
    }
    workers.insert(key, worker);
    if pool.reaper_running {
        return;
    }
    pool.reaper_running = true;
    tokio::spawn(async {
        loop {
            tokio::time::sleep(CAT_FILE_IDLE_TTL / 2).await;
            let mut pool = cat_file_pool().lock().unwrap_or_else(|e| e.into_inner());
            pool.workers
                .retain(|_, worker| worker.last_used.elapsed() < CAT_FILE_IDLE_TTL);
            if pool.workers.is_empty() {
                pool.reaper_running = false;
                break;
            }
        }
    });
}

fn spawn_cat_file_batch(toplevel: &Path) -> std::io::Result<CatFileBatchWorker> {
    let mut cmd = hardened_git_ro();
    cmd.arg("-C")
        .arg(toplevel)
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);

    let mut child = cmd.spawn()?;
    let pg_guard = PgKillGuard(child.id());
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| std::io::Error::other("missing git cat-file --batch stdin"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| std::io::Error::other("missing git cat-file --batch stdout"))?;
    let stderr_bytes = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    if let Some(mut stderr) = child.stderr.take() {
        let counter = std::sync::Arc::clone(&stderr_bytes);
        tokio::spawn(async move {
            let mut buf = [0u8; 512];
            while let Ok(n) = stderr.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                counter.fetch_add(n as u64, std::sync::atomic::Ordering::Release);
            }
        });
    }
    Ok(CatFileBatchWorker {
        _child: child,
        _pg_guard: pg_guard,
        stdin,
        stdout: BufReader::with_capacity(64 * 1024, stdout),
        stderr_bytes,
        last_used: Instant::now(),
    })
}

enum BatchOutcome {
    Blob { data: HeadBlobData, keep: bool },
    Missing { keep: bool },
}

async fn query_cat_file_batch(
    worker: &mut CatFileBatchWorker,
    rel_path: &str,
    cap: usize,
) -> std::io::Result<BatchOutcome> {
    let query = format!("HEAD:{rel_path}\n");
    let stderr_before = worker
        .stderr_bytes
        .load(std::sync::atomic::Ordering::Acquire);
    tokio::time::timeout(GIT_BASE_TIMEOUT, async {
        worker.stdin.write_all(query.as_bytes()).await?;
        worker.stdin.flush().await?;

        let mut header = String::new();
        let n = worker.stdout.read_line(&mut header).await?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "git cat-file --batch EOF",
            ));
        }
        let trimmed = header.trim_end_matches(['\r', '\n']);
        if trimmed.ends_with(" missing") || trimmed.ends_with(" ambiguous") {
            // Corrupt loose/packed objects cause `git cat-file --batch` to write
            // `error: ...` to stderr BEFORE printing `<ref> missing` on stdout.
            // Yield once so the stderr drainer observes any bytes already written
            // to the pipe, and if stderr grew, fall back to oneshot so the real
            // git error propagates as HTTP 500.
            tokio::task::yield_now().await;
            if worker
                .stderr_bytes
                .load(std::sync::atomic::Ordering::Acquire)
                != stderr_before
            {
                return Err(std::io::Error::other(
                    "git cat-file --batch reported stderr on missing object",
                ));
            }
            return Ok(BatchOutcome::Missing { keep: true });
        }
        let mut parts = trimmed.split_whitespace();
        let _oid = parts.next().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "malformed cat-file header")
        })?;
        let obj_type = parts.next().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "malformed cat-file type")
        })?;
        let size: usize = parts.next().and_then(|s| s.parse().ok()).ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "malformed cat-file size")
        })?;

        if obj_type != "blob" {
            let drain = size.saturating_add(1);
            if drain <= CAT_FILE_MAX_DRAIN_BYTES {
                let mut sink = tokio::io::sink();
                let copied =
                    tokio::io::copy(&mut (&mut worker.stdout).take(drain as u64), &mut sink)
                        .await?;
                if copied == drain as u64 {
                    return Ok(BatchOutcome::Missing { keep: true });
                }
            }
            return Ok(BatchOutcome::Missing { keep: false });
        }

        if size <= cap {
            let mut out_buf = vec![0u8; size];
            worker.stdout.read_exact(&mut out_buf).await?;
            let mut nl = [0u8; 1];
            worker.stdout.read_exact(&mut nl).await?;
            return Ok(BatchOutcome::Blob {
                data: decode_head_blob_bytes(out_buf, cap),
                keep: true,
            });
        }

        let read_len = cap + 1;
        let mut out_buf = vec![0u8; read_len];
        worker.stdout.read_exact(&mut out_buf).await?;
        let rem = size.saturating_sub(read_len).saturating_add(1);
        let keep = if rem <= CAT_FILE_MAX_DRAIN_BYTES {
            let mut sink = tokio::io::sink();
            tokio::io::copy(&mut (&mut worker.stdout).take(rem as u64), &mut sink)
                .await
                .is_ok_and(|c| c == rem as u64)
        } else {
            false
        };
        Ok(BatchOutcome::Blob {
            data: decode_head_blob_bytes(out_buf, cap),
            keep,
        })
    })
    .await
    .map_err(|_| {
        std::io::Error::new(std::io::ErrorKind::TimedOut, "git cat-file --batch timeout")
    })?
}

async fn read_head_blob(toplevel: &Path, rel_path: &str) -> Result<Option<HeadBlobData>> {
    let cap = MAX_FILE_READ_BYTES as usize;
    let repo_key = toplevel.to_path_buf();
    let _repo_lock = CAT_FILE_LOCKS.lock(&repo_key).await;

    let cached_worker = {
        let mut pool = cat_file_pool().lock().unwrap_or_else(|e| e.into_inner());
        pool.workers
            .retain(|_, w| w.last_used.elapsed() < CAT_FILE_IDLE_TTL);
        pool.workers.remove(&repo_key)
    };

    let (mut worker, was_reused) = match cached_worker {
        Some(w) => (w, true),
        None => match spawn_cat_file_batch(toplevel) {
            Ok(w) => (w, false),
            Err(_) => return read_head_blob_oneshot(toplevel, rel_path).await,
        },
    };

    let first_try = query_cat_file_batch(&mut worker, rel_path, cap).await;
    let outcome = match first_try {
        Ok(res) => Ok(res),
        Err(_) if was_reused => {
            // Reused worker exited/repacked; restart once cleanly.
            drop(worker);
            match spawn_cat_file_batch(toplevel) {
                Ok(mut fresh) => {
                    let retry = query_cat_file_batch(&mut fresh, rel_path, cap).await;
                    worker = fresh;
                    retry
                }
                Err(_) => return read_head_blob_oneshot(toplevel, rel_path).await,
            }
        }
        Err(e) => Err(e),
    };

    match outcome {
        Ok(BatchOutcome::Blob { data, keep }) => {
            if keep {
                cache_cat_file_worker(repo_key, worker);
            }
            Ok(Some(data))
        }
        Ok(BatchOutcome::Missing { keep }) => {
            if keep {
                cache_cat_file_worker(repo_key, worker);
            }
            Ok(None)
        }
        Err(_) => {
            // Fall back to one-shot `git cat-file blob` so real git stderr errors
            // (corrupt packfile, permission denied, dubious ownership) propagate verbatim.
            drop(worker);
            read_head_blob_oneshot(toplevel, rel_path).await
        }
    }
}

async fn read_head_blob_oneshot(toplevel: &Path, rel_path: &str) -> Result<Option<HeadBlobData>> {
    let spec = format!("HEAD:{rel_path}");
    let mut cmd = hardened_git_ro();
    cmd.arg("-C")
        .arg(toplevel)
        .args(["cat-file", "blob", &spec])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);

    let mut child = cmd
        .spawn()
        .map_err(|e| Error::Internal(format!("spawn git cat-file: {e}")))?;
    let mut guard = PgKillGuard(child.id());
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| Error::Internal("missing git cat-file stdout".into()))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| Error::Internal("missing git cat-file stderr".into()))?;

    let cap = MAX_FILE_READ_BYTES as usize;
    let mut out_buf = Vec::new();
    let mut err_buf = Vec::new();
    let outcome = tokio::time::timeout(GIT_BASE_TIMEOUT, async {
        let read_out = async {
            stdout
                .take((cap + 1) as u64)
                .read_to_end(&mut out_buf)
                .await
        };
        let read_err = async { stderr.take(8192).read_to_end(&mut err_buf).await };
        let (ro, re) = tokio::join!(read_out, read_err);
        ro?;
        re?;
        if out_buf.len() > cap {
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Ok::<Option<std::process::ExitStatus>, std::io::Error>(None);
        }
        let status = child.wait().await?;
        Ok(Some(status))
    })
    .await
    .map_err(|_| Error::Upstream("git cat-file timed out after 2s".into()))?
    .map_err(|e| Error::Internal(format!("read git cat-file: {e}")))?;

    guard.0 = None;
    if let Some(status) = outcome {
        if !status.success() {
            let err_str = String::from_utf8_lossy(&err_buf);
            if is_missing_head_blob(&err_str) {
                return Ok(None);
            }
            return Err(Error::Internal(format!(
                "git cat-file HEAD:{rel_path} failed: {}",
                err_str.trim()
            )));
        }
    }

    Ok(Some(decode_head_blob_bytes(out_buf, cap)))
}

async fn is_local_staged_in_index(toplevel: &Path, rel_path: &str) -> bool {
    let mut cmd = hardened_git_ro();
    cmd.arg("-C")
        .arg(toplevel)
        .args(["ls-files", "--stage", "--", rel_path])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);

    let Ok(mut child) = cmd.spawn() else {
        return false;
    };
    let mut guard = PgKillGuard(child.id());
    let Some(stdout) = child.stdout.take() else {
        return false;
    };
    let mut buf = Vec::new();
    let ok = tokio::time::timeout(GIT_BASE_TIMEOUT, async {
        stdout.take(8192).read_to_end(&mut buf).await.ok()?;
        let status = child.wait().await.ok()?;
        status.success().then_some(())
    })
    .await
    .ok()
    .flatten();
    if ok.is_none() {
        return false;
    }
    guard.0 = None;
    !buf.iter().all(u8::is_ascii_whitespace)
}

pub(crate) fn parse_diff_rename_orig(buf: &[u8], rel_path: &str) -> Option<String> {
    let records: Vec<&[u8]> = buf.split(|&b| b == 0).collect();
    let mut idx = 0;
    while idx < records.len() {
        let rec = records[idx];
        if rec.is_empty() {
            idx += 1;
            continue;
        }
        let status = rec[0];
        if status == b'R' || status == b'C' {
            let orig_bytes = records.get(idx + 1).copied()?;
            let dest_bytes = records.get(idx + 2).copied()?;
            if dest_bytes == rel_path.as_bytes() {
                let orig_str = std::str::from_utf8(orig_bytes).ok()?;
                return normalize_git_rel_path(Path::new(orig_str));
            }
            idx += 3;
        } else {
            idx += 2;
        }
    }
    None
}

async fn detect_porcelain_rename_orig(toplevel: &Path, rel_path: &str) -> Option<String> {
    // Compare HEAD tree vs `.git/index` only (zero worktree stat calls or submodule
    // filter runs — avoids full-repo `git status` on large repositories).
    let mut cmd = hardened_git_ro();
    cmd.arg("-C")
        .arg(toplevel)
        .args([
            "diff",
            "--cached",
            "--name-status",
            "-z",
            "-M",
            "--diff-filter=RC",
            "--ignore-submodules=dirty",
            "HEAD",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);

    let mut child = cmd.spawn().ok()?;
    let mut guard = PgKillGuard(child.id());
    let stdout = child.stdout.take()?;
    let mut buf = Vec::new();
    let ok = tokio::time::timeout(GIT_BASE_TIMEOUT, async {
        stdout
            .take(MAX_PORCELAIN_BYTES)
            .read_to_end(&mut buf)
            .await
            .ok()?;
        let status = child.wait().await.ok()?;
        status.success().then_some(())
    })
    .await
    .ok()
    .flatten();
    ok?;
    guard.0 = None;

    parse_diff_rename_orig(&buf, rel_path)
}

fn orig_path_allowed_for_non_root(
    orig_abs: &Path,
    root: &Path,
    additional_roots: &[PathBuf],
    readonly_roots: &[PathBuf],
) -> bool {
    #[allow(clippy::disallowed_methods)]
    let check_path = orig_abs.canonicalize().ok().or_else(|| {
        orig_abs
            .parent()
            .and_then(|p| p.canonicalize().ok())
            .and_then(|cp| orig_abs.file_name().map(|n| cp.join(n)))
    });
    let Some(cand) = check_path else {
        return false;
    };
    if enforce_non_root_path(&cand).is_err() {
        return false;
    }
    std::iter::once(root)
        .chain(additional_roots.iter().map(PathBuf::as_path))
        .chain(readonly_roots.iter().map(PathBuf::as_path))
        .any(|allowed| cand.starts_with(allowed))
}

fn is_broad_remote_git_root(top: &str, remote_home: &str) -> bool {
    let clean = top.trim_end_matches('/');
    if clean.is_empty() {
        return true;
    }
    const BROAD_REMOTE: &[&str] = &[
        "/",
        "/Users",
        "/home",
        "/root",
        "/tmp",
        "/private/tmp",
        "/var",
        "/private/var",
        "/etc",
        "/private/etc",
        "/opt",
        "/usr",
    ];
    if BROAD_REMOTE.contains(&clean) {
        return true;
    }
    let h = remote_home.trim_end_matches('/');
    !h.is_empty() && clean == h
}

/// `Ok(None)` = genuinely not in a repo (the probe script exits 0 then); an
/// SSH failure is an error, so the UI never caches a missing baseline for it.
pub(super) async fn resolve_ssh_git_toplevel_and_rel(
    mgr: &TargetManager,
    target: &ResolvedTarget,
    remote_file: &str,
) -> Result<Option<(String, String)>> {
    let Some(parent) = remote_parent(remote_file) else {
        return Ok(None);
    };
    let q_file = shell_words::quote(remote_file);
    let q_parent = shell_words::quote(&parent);
    let script = format!(
        "export GIT_OPTIONAL_LOCKS=0; \
         f={q_file}; d={q_parent}; suffix=\"\"; \
         while [ ! -d \"$d\" ] && [ \"$d\" != \"/\" ] && [ -n \"$d\" ]; do \
           b=$(basename \"$d\"); \
           if [ -n \"$suffix\" ]; then suffix=\"$b/$suffix\"; else suffix=\"$b\"; fi; \
           d=$(dirname \"$d\"); \
         done; \
         [ -d \"$d\" ] || exit 0; \
         top=$(git -C \"$d\" rev-parse --show-toplevel 2>/dev/null) || exit 0; \
         [ -n \"$top\" ] || exit 0; \
         pd=$(cd \"$d\" 2>/dev/null && pwd -P) || pd=\"$d\"; \
         fn=$(basename \"$f\"); \
         if [ -n \"$suffix\" ]; then pf=\"$pd/$suffix/$fn\"; else pf=\"$pd/$fn\"; fi; \
         ph=$(cd \"$HOME\" 2>/dev/null && pwd -P || printf '%s' \"$HOME\"); \
         printf 'TOP:%s\\nFILE:%s\\nHOME:%s\\n' \"$top\" \"$pf\" \"$ph\""
    );
    let env = ssh_git_env();
    let out = mgr
        .exec_shell(target, &script, None, &env, SSH_GIT_BASE_TIMEOUT)
        .await?;
    if out.exit_code != 0 {
        return Err(Error::Upstream(format!(
            "remote git probe failed (exit {})",
            out.exit_code
        )));
    }
    Ok(parse_ssh_git_probe(&out.stdout, remote_file))
}

fn parse_ssh_git_probe(stdout: &str, remote_file: &str) -> Option<(String, String)> {
    let mut top = String::new();
    let mut phys_file = String::new();
    let mut r_home = String::new();
    for line in stdout.lines() {
        if let Some(v) = line.strip_prefix("TOP:") {
            top = v.trim().to_string();
        } else if let Some(v) = line.strip_prefix("FILE:") {
            phys_file = v.trim().to_string();
        } else if let Some(v) = line.strip_prefix("HOME:") {
            r_home = v.trim().to_string();
        }
    }
    if top.is_empty() || is_broad_remote_git_root(&top, &r_home) {
        return None;
    }
    let top_clean = top.trim_end_matches('/');
    let rel_raw = phys_file
        .strip_prefix(&format!("{top_clean}/"))
        .or_else(|| remote_file.strip_prefix(&format!("{top_clean}/")))?;
    let rel_norm = normalize_git_rel_path(Path::new(rel_raw))?;
    Some((top_clean.to_string(), rel_norm))
}

async fn read_ssh_head_blob(
    mgr: &TargetManager,
    target: &ResolvedTarget,
    toplevel: &str,
    rel_path: &str,
) -> Result<Option<HeadBlobData>> {
    let args = vec![
        "-C".to_string(),
        toplevel.to_string(),
        "cat-file".to_string(),
        "blob".to_string(),
        format!("HEAD:{rel_path}"),
    ];
    let env = ssh_git_env();
    let (mut cmd, preamble) =
        mgr.build_piped_command_with_preamble(target, "git", &args, None, &env)?;
    let mut child = cmd
        .spawn()
        .map_err(|e| Error::Upstream(format!("spawn ssh git cat-file: {e}")))?;
    write_ssh_env_preamble(&mut child, preamble, true).await?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| Error::Internal("missing ssh git cat-file stdout".into()))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| Error::Internal("missing ssh git cat-file stderr".into()))?;

    let cap = MAX_FILE_READ_BYTES as usize;
    let mut out_buf = Vec::new();
    let mut err_buf = Vec::new();
    let outcome = tokio::time::timeout(SSH_GIT_BASE_TIMEOUT, async {
        let read_out = async {
            stdout
                .take((cap + 1) as u64)
                .read_to_end(&mut out_buf)
                .await
        };
        let read_err = async { stderr.take(8192).read_to_end(&mut err_buf).await };
        let (ro, re) = tokio::join!(read_out, read_err);
        ro?;
        re?;
        if out_buf.len() > cap {
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Ok::<Option<std::process::ExitStatus>, std::io::Error>(None);
        }
        let status = child.wait().await?;
        Ok(Some(status))
    })
    .await
    .map_err(|_| Error::Upstream("ssh git cat-file timed out".into()))?
    .map_err(|e| Error::Upstream(format!("read ssh git cat-file: {e}")))?;

    if let Some(status) = outcome {
        if !status.success() {
            let err_str = String::from_utf8_lossy(&err_buf);
            if is_missing_head_blob(&err_str) {
                return Ok(None);
            }
            return Err(Error::Internal(format!(
                "git cat-file HEAD:{rel_path} failed: {}",
                err_str.trim()
            )));
        }
    }
    Ok(Some(decode_head_blob_bytes(out_buf, cap)))
}

async fn detect_ssh_staged_rename_orig(
    mgr: &TargetManager,
    target: &ResolvedTarget,
    toplevel: &str,
    rel_path: &str,
) -> Option<String> {
    let env = ssh_git_env();
    let ls_args = vec![
        "-C".to_string(),
        toplevel.to_string(),
        "ls-files".to_string(),
        "--stage".to_string(),
        "--".to_string(),
        rel_path.to_string(),
    ];
    let ls_out = mgr
        .exec_command(target, "git", &ls_args, None, &env, SSH_GIT_BASE_TIMEOUT)
        .await
        .ok()?;
    if ls_out.exit_code != 0 || ls_out.stdout.trim().is_empty() {
        return None;
    }

    let st_args = vec![
        "-C".to_string(),
        toplevel.to_string(),
        "diff".to_string(),
        "--cached".to_string(),
        "--name-status".to_string(),
        "-z".to_string(),
        "-M".to_string(),
        "--diff-filter=RC".to_string(),
        "--ignore-submodules=dirty".to_string(),
        "HEAD".to_string(),
    ];
    let (mut cmd, preamble) = mgr
        .build_piped_command_with_preamble(target, "git", &st_args, None, &env)
        .ok()?;
    let mut child = cmd.spawn().ok()?;
    let mut guard = PgKillGuard(child.id());
    write_ssh_env_preamble(&mut child, preamble, true)
        .await
        .ok()?;
    let stdout = child.stdout.take()?;
    let mut buf = Vec::new();
    let ok = tokio::time::timeout(SSH_GIT_BASE_TIMEOUT, async {
        stdout
            .take(MAX_PORCELAIN_BYTES)
            .read_to_end(&mut buf)
            .await
            .ok()?;
        let status = child.wait().await.ok()?;
        status.success().then_some(())
    })
    .await
    .ok()
    .flatten();
    ok?;
    guard.0 = None;
    parse_diff_rename_orig(&buf, rel_path)
}

pub(super) async fn read_git_base_for_target(
    mgr: &TargetManager,
    target: &ResolvedTarget,
    path: &str,
) -> Result<IdeGitBaseResp> {
    if is_virtual_archive_uri(path) {
        return Ok(IdeGitBaseResp::not_in_repo());
    }
    match target {
        ResolvedTarget::Ssh {
            root,
            additional_roots,
            ..
        } => {
            let (remote_file, _) = resolve_remote_in_roots_or_sdk(root, additional_roots, path)?;
            let Some((toplevel, rel_path)) =
                resolve_ssh_git_toplevel_and_rel(mgr, target, &remote_file).await?
            else {
                return Ok(IdeGitBaseResp::not_in_repo());
            };
            if let Some(blob) = read_ssh_head_blob(mgr, target, &toplevel, &rel_path).await? {
                return Ok(IdeGitBaseResp {
                    in_repo: true,
                    repo_root: Some(toplevel),
                    rel_path: Some(rel_path),
                    head_exists: true,
                    content: blob.content,
                    binary: blob.binary,
                    truncated: blob.truncated,
                });
            }
            if let Some(orig_rel) =
                detect_ssh_staged_rename_orig(mgr, target, &toplevel, &rel_path).await
            {
                let orig_remote = format!("{toplevel}/{orig_rel}");
                if resolve_remote_in_roots_or_sdk(root, additional_roots, &orig_remote).is_ok() {
                    if let Some(blob) =
                        read_ssh_head_blob(mgr, target, &toplevel, &orig_rel).await?
                    {
                        return Ok(IdeGitBaseResp {
                            in_repo: true,
                            repo_root: Some(toplevel),
                            rel_path: Some(rel_path),
                            head_exists: true,
                            content: blob.content,
                            binary: blob.binary,
                            truncated: blob.truncated,
                        });
                    }
                }
            }
            Ok(IdeGitBaseResp {
                in_repo: true,
                repo_root: Some(toplevel),
                rel_path: Some(rel_path),
                head_exists: false,
                content: None,
                binary: false,
                truncated: false,
            })
        }
        ResolvedTarget::Local {
            root,
            additional_roots,
            readonly_roots,
            is_root_user,
            ..
        } => {
            let r_c = root.clone();
            let ar_c = additional_roots.clone();
            let ro_c = readonly_roots.clone();
            let is_root = *is_root_user;
            let p_c = path.to_string();
            let local_read = tokio::task::spawn_blocking(move || {
                resolve_local_readable_lazy(&r_c, &ar_c, &ro_c, is_root, &p_c)
            })
            .await
            .map_err(|e| Error::Internal(format!("join resolve_local_readable: {e}")))?;

            let file_path = match local_read {
                Ok((canon, _)) => canon,
                Err(Error::NotFound(_)) => {
                    let (prospective, _) = resolve_local_prospective_in_roots(
                        root,
                        additional_roots,
                        *is_root_user,
                        path,
                        false,
                    )
                    .await?;
                    prospective
                }
                Err(other) => return Err(other),
            };
            let Some(probe_dir) = nearest_existing_ancestor(&file_path) else {
                return Ok(IdeGitBaseResp::not_in_repo());
            };
            let Some(toplevel) = resolve_git_toplevel(&probe_dir).await else {
                return Ok(IdeGitBaseResp::not_in_repo());
            };
            let Ok(raw_rel) = file_path.strip_prefix(&toplevel) else {
                return Ok(IdeGitBaseResp::not_in_repo());
            };
            let Some(rel_path) = normalize_git_rel_path(raw_rel) else {
                return Ok(IdeGitBaseResp::not_in_repo());
            };
            let repo_root_str = toplevel.to_string_lossy().into_owned();

            if let Some(blob) = read_head_blob(&toplevel, &rel_path).await? {
                return Ok(IdeGitBaseResp {
                    in_repo: true,
                    repo_root: Some(repo_root_str),
                    rel_path: Some(rel_path),
                    head_exists: true,
                    content: blob.content,
                    binary: blob.binary,
                    truncated: blob.truncated,
                });
            }

            if is_local_staged_in_index(&toplevel, &rel_path).await {
                if let Some(orig_rel) = detect_porcelain_rename_orig(&toplevel, &rel_path).await {
                    let orig_abs = toplevel.join(&orig_rel);
                    let r_c = root.clone();
                    let ar_c = additional_roots.clone();
                    let ro_c = readonly_roots.clone();
                    let allowed = if *is_root_user {
                        true
                    } else {
                        tokio::task::spawn_blocking(move || {
                            orig_path_allowed_for_non_root(&orig_abs, &r_c, &ar_c, ro_c.as_slice())
                        })
                        .await
                        .unwrap_or(false)
                    };
                    if allowed {
                        if let Some(blob) = read_head_blob(&toplevel, &orig_rel).await? {
                            return Ok(IdeGitBaseResp {
                                in_repo: true,
                                repo_root: Some(repo_root_str),
                                rel_path: Some(rel_path),
                                head_exists: true,
                                content: blob.content,
                                binary: blob.binary,
                                truncated: blob.truncated,
                            });
                        }
                    }
                }
            }

            Ok(IdeGitBaseResp {
                in_repo: true,
                repo_root: Some(repo_root_str),
                rel_path: Some(rel_path),
                head_exists: false,
                content: None,
                binary: false,
                truncated: false,
            })
        }
    }
}

#[cfg(test)]
mod s22_tests {
    use super::*;

    #[test]
    fn ssh_git_env_includes_hardened_git_config_parity() {
        let env = ssh_git_env();
        assert_eq!(env.get("GIT_OPTIONAL_LOCKS").map(String::as_str), Some("0"));
        assert_eq!(
            env.get("GIT_CONFIG_PARAMETERS").map(String::as_str),
            Some(otto_git_cmd::HARDENED_GIT_CONFIG)
        );
        assert_eq!(
            env.get("GIT_TERMINAL_PROMPT").map(String::as_str),
            Some("0")
        );
        assert_eq!(env.get("GIT_PAGER").map(String::as_str), Some("cat"));
    }

    #[tokio::test]
    async fn detect_porcelain_rename_orig_ignores_dirty_submodules() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let sub = repo.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let ran = tmp.path().join("filter-ran");
        let filt = tmp.path().join("filt.sh");
        std::fs::write(
            &filt,
            format!("#!/bin/sh\ntouch '{}'\ncat\n", ran.display()),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&filt, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let git_run = |dir: &Path, args: &[&str]| {
            let dir = dir.to_path_buf();
            let args: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
            async move {
                let st = otto_git_cmd::hardened_command()
                    .current_dir(&dir)
                    .args(&args)
                    .status()
                    .await
                    .unwrap();
                assert!(st.success(), "git {args:?} failed in {}", dir.display());
            }
        };
        git_run(&repo, &["init", "-q"]).await;
        std::fs::write(repo.join("a.txt"), "hello\n").unwrap();
        git_run(&repo, &["add", "a.txt"]).await;
        git_run(
            &repo,
            &[
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "init",
            ],
        )
        .await;
        git_run(&sub, &["init", "-q"]).await;
        std::fs::write(sub.join("f"), "a").unwrap();
        git_run(&sub, &["add", "f"]).await;
        git_run(
            &sub,
            &[
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "s",
            ],
        )
        .await;
        git_run(&sub, &["config", "filter.x.clean", filt.to_str().unwrap()]).await;
        std::fs::write(sub.join(".gitattributes"), "* filter=x\n").unwrap();
        std::fs::write(sub.join("f"), "b").unwrap();
        git_run(&repo, &["add", "sub"]).await;
        let _ = std::fs::remove_file(&ran);

        let _ = detect_porcelain_rename_orig(&repo, "a.txt").await;
        assert!(
            !ran.exists(),
            "git_base status ran an embedded submodule's filter.x.clean"
        );
    }
}
