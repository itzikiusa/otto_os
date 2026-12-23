//! Pure-filesystem stat-stamped caches for hot local git reads:
//!
//! - `RefsResp` (`GET /repos/{id}/refs` & `/overview`): skips `Repository::open`
//!   and peeling every branch/tag when `HEAD`, `packed-refs`, `config`, and
//!   loose `refs/*` metadata are unchanged.
//! - `log_fast` (`GET /repos/{id}/log`): skips `Repository::open`, ref peeling,
//!   and commit formatting when refs are unchanged.
//! - Incremental `compute_merged_oids`: caches `(base_oid, checked_oids,
//!   merged_oids)` snapshots per repo so advancing `main`/`develop` walks only
//!   the delta commits `new_base ^prev_base` instead of 50,000 commits.
//! - `push_target` & `pull_mode`: eliminates 5–6 sequential `git` spawns per
//!   read via `HEAD` + ref + `.git/config` + global gitconfig stat stamps.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use git2::Oid;
use otto_core::api::{CommitInfo, RefsResp};

use crate::ops::PullMode;
use crate::push::PushTarget;

const MAX_REFS_CACHE: usize = 64;
const MAX_LOG_CACHE: usize = 64;
const MAX_PUSH_TARGET_CACHE: usize = 64;
const MAX_PULL_MODE_CACHE: usize = 64;
const MAX_MERGED_REPOS: usize = 64;
const MAX_MERGED_BASES_PER_REPO: usize = 4;
const MAX_LOOSE_REF_STATS: usize = 512;

static TICK: AtomicU64 = AtomicU64::new(1);

fn next_tick() -> u64 {
    TICK.fetch_add(1, Ordering::Relaxed)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct FileStamp {
    pub mtime_secs: i64,
    pub mtime_nanos: u32,
    pub len: u64,
    pub ino: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IndexHeadStamp {
    pub index: Option<FileStamp>,
    pub head: Option<FileStamp>,
    pub head_bytes: Option<Vec<u8>>,
}

fn metadata_stamp(meta: &std::fs::Metadata) -> FileStamp {
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
    let (mtime_secs, mtime_nanos) = modified
        .map(|d| (d.as_secs() as i64, d.subsec_nanos()))
        .unwrap_or((0, 0));
    #[cfg(unix)]
    let ino = {
        use std::os::unix::fs::MetadataExt;
        meta.ino()
    };
    #[cfg(not(unix))]
    let ino = 0u64;
    FileStamp {
        mtime_secs,
        mtime_nanos,
        len: meta.len(),
        ino,
    }
}

pub(crate) fn file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some(metadata_stamp(&meta))
}

/// Resolve `(git_dir, common_dir)` purely via filesystem reads (no `git` spawn,
/// no `libgit2` open). Handles normal `.git/` directories and linked worktree
/// `.git` pointer files with `commondir`.
pub(crate) fn resolve_git_dirs(root: &Path) -> Option<(PathBuf, PathBuf)> {
    let dot_git = root.join(".git");
    let meta = std::fs::metadata(&dot_git).ok()?;
    let git_dir = if meta.is_dir() {
        dot_git
    } else if meta.is_file() {
        let text = std::fs::read_to_string(&dot_git).ok()?;
        let raw = text.lines().next()?.trim().strip_prefix("gitdir:")?.trim();
        if raw.is_empty() {
            return None;
        }
        let p = Path::new(raw);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            root.join(p)
        }
    } else {
        return None;
    };

    let common_dir = match std::fs::read_to_string(git_dir.join("commondir")) {
        Ok(rel) if !rel.trim().is_empty() => {
            let p = Path::new(rel.trim());
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                git_dir.join(p)
            }
        }
        _ => git_dir.clone(),
    };
    Some((git_dir, common_dir))
}

/// Snapshot of `.git/index` and `.git/HEAD` used by `status_cache` to detect
/// self-echoed `.git/index` watcher bursts after Otto's own stage/unstage.
pub(crate) fn index_head_stamp(git_dir: &Path) -> IndexHeadStamp {
    let head_path = git_dir.join("HEAD");
    IndexHeadStamp {
        index: file_stamp(&git_dir.join("index")),
        head: file_stamp(&head_path),
        head_bytes: std::fs::read(&head_path).ok(),
    }
}

/// Walk `dir` recursively, hashing each entry's relative name and `FileStamp`.
/// Returns `false` if the walk exceeds `MAX_LOOSE_REF_STATS` entries.
/// Git updates loose refs via atomic lock-file rename (changing both `ino`
/// and `mtime_nanos`), so `stat` alone catches every create/update/delete
/// without opening+reading every ref file.
fn hash_ref_tree(dir: &Path, hasher: &mut DefaultHasher, count: &mut usize) -> bool {
    let Some(dir_stamp) = file_stamp(dir) else {
        return true;
    };
    dir_stamp.hash(hasher);
    let Ok(rd) = std::fs::read_dir(dir) else {
        return false;
    };
    let mut entries: Vec<(std::ffi::OsString, PathBuf, FileStamp, bool)> = Vec::new();
    for entry in rd.flatten() {
        *count += 1;
        if *count > MAX_LOOSE_REF_STATS {
            return false;
        }
        let Ok(meta) = entry.metadata() else {
            return false;
        };
        let is_dir = meta.is_dir();
        entries.push((
            entry.file_name(),
            entry.path(),
            metadata_stamp(&meta),
            is_dir,
        ));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, path, st, is_dir) in entries {
        name.hash(hasher);
        is_dir.hash(hasher);
        st.hash(hasher);
        if is_dir && !hash_ref_tree(&path, hasher, count) {
            return false;
        }
    }
    true
}

/// Fast pure-FS stat stamp covering `HEAD`, `packed-refs`, `config`, and all
/// loose refs under `refs/` (excluding `refs/otto/`). Returns `None` if the
/// directory is not a git repo root or has more than `MAX_LOOSE_REF_STATS`
/// unpacked ref files.
pub(crate) fn refs_stat_stamp(root: &Path) -> Option<u64> {
    let (git_dir, common_dir) = resolve_git_dirs(root)?;
    let mut h = DefaultHasher::new();

    let head_path = git_dir.join("HEAD");
    file_stamp(&head_path).hash(&mut h);
    std::fs::read(&head_path).ok().hash(&mut h);

    file_stamp(&common_dir.join("packed-refs")).hash(&mut h);
    file_stamp(&common_dir.join("config")).hash(&mut h);
    file_stamp(&common_dir.join("shallow")).hash(&mut h);

    let refs_dir = common_dir.join("refs");
    file_stamp(&refs_dir).hash(&mut h);
    let mut count = 0usize;
    if let Ok(rd) = std::fs::read_dir(&refs_dir) {
        let mut tops: Vec<(std::ffi::OsString, PathBuf, bool)> = Vec::new();
        for entry in rd.flatten() {
            let name = entry.file_name();
            if name == "otto" {
                continue;
            }
            count += 1;
            if count > MAX_LOOSE_REF_STATS {
                return None;
            }
            let is_dir = entry.file_type().map(|ft| ft.is_dir()).unwrap_or(false);
            tops.push((name, entry.path(), is_dir));
        }
        tops.sort_by(|a, b| a.0.cmp(&b.0));
        for (name, path, is_dir) in tops {
            name.hash(&mut h);
            is_dir.hash(&mut h);
            if is_dir {
                if !hash_ref_tree(&path, &mut h, &mut count) {
                    return None;
                }
            } else {
                file_stamp(&path).hash(&mut h);
            }
        }
    }
    Some(h.finish())
}

fn hash_global_git_configs(h: &mut DefaultHasher) {
    for var in [
        "GIT_CONFIG_GLOBAL",
        "GIT_CONFIG_SYSTEM",
        "GIT_CONFIG_NOSYSTEM",
        "GIT_CONFIG_PARAMETERS",
        "GIT_CONFIG_COUNT",
        "XDG_CONFIG_HOME",
        "HOME",
    ] {
        if let Ok(val) = std::env::var(var) {
            var.hash(h);
            val.hash(h);
        }
    }
    if let Ok(explicit) = std::env::var("GIT_CONFIG_GLOBAL") {
        if !explicit.is_empty() {
            file_stamp(Path::new(&explicit)).hash(h);
        }
        return;
    }
    if let Ok(home) = std::env::var("HOME") {
        let home_p = Path::new(&home);
        file_stamp(&home_p.join(".gitconfig")).hash(h);
        let xdg = std::env::var("XDG_CONFIG_HOME")
            .ok()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home_p.join(".config"));
        file_stamp(&xdg.join("git").join("config")).hash(h);
    }
}

/// Pure-FS stamp for `push_target` and `pull_mode`: covers `HEAD` (and its
/// symbolic target ref), `packed-refs`, repo `.git/config`, worktree config
/// (if present), and global git config files.
pub(crate) fn config_head_stamp(root: &Path, git_bin: &Path) -> Option<u64> {
    let (git_dir, common_dir) = resolve_git_dirs(root)?;
    let mut h = DefaultHasher::new();
    git_bin.hash(&mut h);
    file_stamp(git_bin).hash(&mut h);

    let head_path = git_dir.join("HEAD");
    file_stamp(&head_path).hash(&mut h);
    let head_bytes = std::fs::read(&head_path).ok()?;
    head_bytes.hash(&mut h);

    // If HEAD is symbolic (`ref: refs/heads/...`), hash that target loose ref
    // too so committing or amending immediately invalidates the stamp.
    if let Ok(head_str) = std::str::from_utf8(&head_bytes) {
        if let Some(target) = head_str.trim().strip_prefix("ref:").map(str::trim) {
            let ref_path = common_dir.join(target);
            file_stamp(&ref_path).hash(&mut h);
            if let Ok(b) = std::fs::read(&ref_path) {
                b.hash(&mut h);
            }
        }
    }

    file_stamp(&common_dir.join("packed-refs")).hash(&mut h);
    file_stamp(&common_dir.join("config")).hash(&mut h);
    if git_dir != common_dir {
        file_stamp(&git_dir.join("config.worktree")).hash(&mut h);
    }
    file_stamp(&common_dir.join("refs").join("heads")).hash(&mut h);
    file_stamp(&common_dir.join("refs").join("remotes")).hash(&mut h);
    hash_global_git_configs(&mut h);
    Some(h.finish())
}

/// Stamp of one loose ref (a push's remote tracking ref); its packed value is
/// under [`config_head_stamp`]'s `packed-refs`.
pub(crate) fn loose_ref_stamp(root: &Path, name: &str) -> Option<u64> {
    let (_, common_dir) = resolve_git_dirs(root)?;
    let mut h = DefaultHasher::new();
    if !name.is_empty() {
        let ref_path = common_dir.join(name);
        file_stamp(&ref_path).hash(&mut h);
        std::fs::read(&ref_path).ok().hash(&mut h);
    }
    Some(h.finish())
}

// ---------------------------------------------------------------------------
// 1. Stat-stamped RefsResp cache
// ---------------------------------------------------------------------------

type RefsCacheKey = (PathBuf, Option<String>);
type RefsCacheVal = (u64, u64, RefsResp);

fn refs_cache() -> &'static Mutex<HashMap<RefsCacheKey, RefsCacheVal>> {
    static C: OnceLock<Mutex<HashMap<RefsCacheKey, RefsCacheVal>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn get_refs_cached(
    root: &Path,
    base_override: Option<&str>,
) -> std::result::Result<RefsResp, Option<u64>> {
    let Some(stamp) = refs_stat_stamp(root) else {
        return Err(None);
    };
    let key = (root.to_path_buf(), base_override.map(str::to_string));
    let mut map = refs_cache().lock().unwrap_or_else(|p| p.into_inner());
    if let Some((tick, cached_stamp, resp)) = map.get_mut(&key) {
        if *cached_stamp == stamp {
            *tick = next_tick();
            return Ok(resp.clone());
        }
    }
    Err(Some(stamp))
}

pub(crate) fn put_refs_cached(
    root: PathBuf,
    base_override: Option<String>,
    stamp: u64,
    resp: RefsResp,
) {
    let key = (root, base_override);
    let mut map = refs_cache().lock().unwrap_or_else(|p| p.into_inner());
    if map.len() >= MAX_REFS_CACHE && !map.contains_key(&key) {
        if let Some(oldest) = map
            .iter()
            .min_by_key(|(_, (t, _, _))| *t)
            .map(|(k, _)| k.clone())
        {
            map.remove(&oldest);
        }
    }
    map.insert(key, (next_tick(), stamp, resp));
}

// ---------------------------------------------------------------------------
// 2. Stat-stamped log_fast page cache
// ---------------------------------------------------------------------------

type LogPageKey = (PathBuf, bool, u32, u32, Option<String>);
type LogPageVal = (u64, u64, Vec<CommitInfo>);

fn log_fast_cache() -> &'static Mutex<HashMap<LogPageKey, LogPageVal>> {
    static C: OnceLock<Mutex<HashMap<LogPageKey, LogPageVal>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn get_log_fast_cached(
    root: &Path,
    all: bool,
    limit: u32,
    skip: u32,
    until: Option<&str>,
) -> std::result::Result<Vec<CommitInfo>, Option<u64>> {
    let Some(stamp) = refs_stat_stamp(root) else {
        return Err(None);
    };
    let key = (
        root.to_path_buf(),
        all,
        limit,
        skip,
        until.map(str::to_string),
    );
    let mut map = log_fast_cache().lock().unwrap_or_else(|p| p.into_inner());
    if let Some((tick, cached_stamp, commits)) = map.get_mut(&key) {
        if *cached_stamp == stamp {
            *tick = next_tick();
            return Ok(commits.clone());
        }
    }
    Err(Some(stamp))
}

pub(crate) fn put_log_fast_cached(
    root: PathBuf,
    all: bool,
    limit: u32,
    skip: u32,
    until: Option<String>,
    stamp: u64,
    commits: Vec<CommitInfo>,
) {
    let key = (root, all, limit, skip, until);
    let mut map = log_fast_cache().lock().unwrap_or_else(|p| p.into_inner());
    if map.len() >= MAX_LOG_CACHE && !map.contains_key(&key) {
        if let Some(oldest) = map
            .iter()
            .min_by_key(|(_, (t, _, _))| *t)
            .map(|(k, _)| k.clone())
        {
            map.remove(&oldest);
        }
    }
    map.insert(key, (next_tick(), stamp, commits));
}

// ---------------------------------------------------------------------------
// 3. Incremental compute_merged_oids snapshots
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub(crate) struct MergedSnapshot {
    pub base_oid: Oid,
    pub checked_oids: HashSet<Oid>,
    pub merged_oids: HashSet<Oid>,
}

type MergedRepoEntry = (u64, Vec<MergedSnapshot>);

fn merged_snapshots() -> &'static Mutex<HashMap<PathBuf, MergedRepoEntry>> {
    static C: OnceLock<Mutex<HashMap<PathBuf, MergedRepoEntry>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Return any recorded `MergedSnapshot`s for `root` (most recent first).
pub(crate) fn get_merged_snapshots(root: &Path) -> Vec<MergedSnapshot> {
    let mut map = merged_snapshots().lock().unwrap_or_else(|p| p.into_inner());
    if let Some((tick, list)) = map.get_mut(root) {
        *tick = next_tick();
        return list.clone();
    }
    Vec::new()
}

pub(crate) fn put_merged_snapshot(root: &Path, snap: MergedSnapshot) {
    let mut map = merged_snapshots().lock().unwrap_or_else(|p| p.into_inner());
    if map.len() >= MAX_MERGED_REPOS && !map.contains_key(root) {
        if let Some(oldest) = map
            .iter()
            .min_by_key(|(_, (t, _))| *t)
            .map(|(k, _)| k.clone())
        {
            map.remove(&oldest);
        }
    }
    let entry = map
        .entry(root.to_path_buf())
        .or_insert_with(|| (next_tick(), Vec::new()));
    entry.0 = next_tick();
    entry.1.retain(|s| s.base_oid != snap.base_oid);
    entry.1.insert(0, snap);
    if entry.1.len() > MAX_MERGED_BASES_PER_REPO {
        entry.1.truncate(MAX_MERGED_BASES_PER_REPO);
    }
}

// ---------------------------------------------------------------------------
// 4. Stat-stamped push_target cache
// ---------------------------------------------------------------------------

pub(crate) type PushTargetFull = (PushTarget, String, Option<String>, bool);

struct PushTargetEntry {
    tick: u64,
    stamp: u64,
    /// [`loose_ref_stamp`] of the value's tracking ref; None = it has none.
    tracking_stamp: Option<u64>,
    value: PushTargetFull,
}

fn push_target_cache() -> &'static Mutex<HashMap<(PathBuf, PathBuf), PushTargetEntry>> {
    static C: OnceLock<Mutex<HashMap<(PathBuf, PathBuf), PushTargetEntry>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// A miss returns the stamp to hand to [`put_push_target_cached`]: it is taken
/// here, BEFORE the target is computed, so a checkout meanwhile leaves an entry
/// that no longer matches instead of the old branch's target under the new HEAD.
pub(crate) fn get_push_target_cached(
    root: &Path,
    git_bin: &Path,
) -> std::result::Result<PushTargetFull, Option<u64>> {
    let Some(stamp) = config_head_stamp(root, git_bin) else {
        return Err(None);
    };
    let key = (root.to_path_buf(), git_bin.to_path_buf());
    let entry = {
        let mut map = push_target_cache()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        map.get_mut(&key).filter(|e| e.stamp == stamp).map(|e| {
            e.tick = next_tick();
            (e.tracking_stamp, e.value.clone())
        })
    };
    // The tracking ref is read outside the lock, like every other stamp.
    match entry {
        Some((tracking_stamp, value))
            if tracking_stamp == value.2.as_deref().and_then(|r| loose_ref_stamp(root, r)) =>
        {
            Ok(value)
        }
        _ => Err(Some(stamp)),
    }
}

/// `stamp` is the miss's; `tracking_stamp` was taken before the tracking ref
/// was read.
pub(crate) fn put_push_target_cached(
    root: &Path,
    git_bin: &Path,
    stamp: u64,
    tracking_stamp: Option<u64>,
    value: &PushTargetFull,
) {
    let key = (root.to_path_buf(), git_bin.to_path_buf());
    let mut map = push_target_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    if map.len() >= MAX_PUSH_TARGET_CACHE && !map.contains_key(&key) {
        if let Some(oldest) = map
            .iter()
            .min_by_key(|(_, e)| e.tick)
            .map(|(k, _)| k.clone())
        {
            map.remove(&oldest);
        }
    }
    map.insert(
        key,
        PushTargetEntry {
            tick: next_tick(),
            stamp,
            tracking_stamp,
            value: value.clone(),
        },
    );
}

// ---------------------------------------------------------------------------
// 5. Stat-stamped pull_mode cache
// ---------------------------------------------------------------------------

struct PullModeEntry {
    tick: u64,
    stamp: u64,
    mode: Option<PullMode>,
}

fn pull_mode_cache() -> &'static Mutex<HashMap<(PathBuf, PathBuf), PullModeEntry>> {
    static C: OnceLock<Mutex<HashMap<(PathBuf, PathBuf), PullModeEntry>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn get_pull_mode_cached(
    root: &Path,
    git_bin: &Path,
) -> std::result::Result<Option<PullMode>, Option<u64>> {
    let Some(stamp) = config_head_stamp(root, git_bin) else {
        return Err(None);
    };
    let key = (root.to_path_buf(), git_bin.to_path_buf());
    let mut map = pull_mode_cache().lock().unwrap_or_else(|p| p.into_inner());
    if let Some(entry) = map.get_mut(&key) {
        if entry.stamp == stamp {
            entry.tick = next_tick();
            return Ok(entry.mode);
        }
    }
    Err(Some(stamp))
}

pub(crate) fn put_pull_mode_cached(
    root: &Path,
    git_bin: &Path,
    stamp: u64,
    mode: Option<PullMode>,
) {
    let key = (root.to_path_buf(), git_bin.to_path_buf());
    let mut map = pull_mode_cache().lock().unwrap_or_else(|p| p.into_inner());
    if map.len() >= MAX_PULL_MODE_CACHE && !map.contains_key(&key) {
        if let Some(oldest) = map
            .iter()
            .min_by_key(|(_, e)| e.tick)
            .map(|(k, _)| k.clone())
        {
            map.remove(&oldest);
        }
    }
    map.insert(
        key,
        PullModeEntry {
            tick: next_tick(),
            stamp,
            mode,
        },
    );
}
