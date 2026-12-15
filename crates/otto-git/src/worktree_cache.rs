//! Non-blocking 60 s worktrees cache for `GET /repos/{id}/worktrees` and
//! `GET /repos/{id}/overview`.
//!
//! Running `git status` across 10 linked worktrees takes ~625 ms on `otto_os`.
//! Serving from this cache on warm hits drops `/worktrees` to `<0.1 ms` (with
//! main worktree counts refreshed in O(1) from `status_cache`), while cold
//! reads return immediately via `worktree_list_detailed_skip_main()` and
//! populate full linked worktree counts asynchronously in the background.
//! Explicit `?fresh=true` and worktree mutations still run blocking probes.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Mutex as StdMutex, OnceLock};
use std::time::{Duration, Instant};

use otto_core::api::WorktreeInfo;
use otto_core::Result;

use crate::diff_cache::SingleFlight;
use crate::local::LocalGit;

pub(crate) const WORKTREES_CACHE_TTL: Duration = Duration::from_secs(60);
pub(crate) const WORKTREES_CACHE_MAX: usize = 64;

/// Cached `(ref_gen, at, all_dirty_known, rows)` per `repo_id`.
type WorktreesMemo = HashMap<String, (u64, Instant, bool, Vec<WorktreeInfo>)>;

fn cache() -> &'static StdMutex<WorktreesMemo> {
    static C: OnceLock<StdMutex<WorktreesMemo>> = OnceLock::new();
    C.get_or_init(|| StdMutex::new(HashMap::new()))
}

fn flights() -> &'static SingleFlight<Vec<WorktreeInfo>> {
    static F: OnceLock<SingleFlight<Vec<WorktreeInfo>>> = OnceLock::new();
    F.get_or_init(SingleFlight::new)
}

fn bg_warming() -> &'static StdMutex<HashSet<String>> {
    static W: OnceLock<StdMutex<HashSet<String>>> = OnceLock::new();
    W.get_or_init(|| StdMutex::new(HashSet::new()))
}

/// Remove `repo_id` from the worktrees cache (on repo delete or worktree
/// create/remove/prune).
pub(crate) fn invalidate(repo_id: &str) {
    cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(repo_id);
}

/// Patch the main worktree row's `(changes, untracked, dirty, dirty_known, risks)`
/// in O(1) from `status_cache` if main's status was computed recently.
pub(crate) fn refresh_main_from_status_cache(rows: &mut [WorktreeInfo], repo_path: &Path) {
    if let Some((changes, untracked)) = crate::status_cache::fresh_counts_for_path(repo_path) {
        for w in rows.iter_mut() {
            if w.is_main && !w.prunable {
                w.changes = changes;
                w.untracked = untracked;
                w.dirty = changes + untracked > 0;
                w.dirty_known = true;
                w.risks = crate::gitops::removal_risks(w);
            }
        }
    }
}

pub(crate) fn insert(repo_id: String, ref_gen: u64, rows: Vec<WorktreeInfo>) {
    let all_known = rows.iter().all(|w| w.prunable || w.dirty_known);
    let mut m = cache().lock().unwrap_or_else(|p| p.into_inner());
    if m.len() >= WORKTREES_CACHE_MAX && !m.contains_key(&repo_id) {
        m.retain(|_, (_, at, _, _)| at.elapsed() < WORKTREES_CACHE_TTL);
        if m.len() >= WORKTREES_CACHE_MAX {
            if let Some(oldest) = m
                .iter()
                .min_by_key(|(_, (_, at, _, _))| *at)
                .map(|(k, _)| k.clone())
            {
                m.remove(&oldest);
            }
        }
    }
    m.insert(repo_id, (ref_gen, Instant::now(), all_known, rows));
}

/// Return cached worktree rows if still valid for `repo_id`'s current
/// `ref_generation` (refreshing main's counts in O(1) from `status_cache`).
pub(crate) fn get_cached(repo_id: &str, repo_path: &Path) -> Option<Vec<WorktreeInfo>> {
    let ref_gen = crate::status_cache::ref_generation(repo_id);
    let mut rows = cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(repo_id)
        .filter(|(g, at, _, _)| *g == ref_gen && at.elapsed() < WORKTREES_CACHE_TTL)
        .map(|(_, _, _, rows)| rows.clone())?;
    refresh_main_from_status_cache(&mut rows, repo_path);
    Some(rows)
}

fn spawn_background_full_warm(repo_id: String, ref_gen: u64, git: LocalGit) {
    let inserted = bg_warming()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(repo_id.clone());
    if !inserted {
        return;
    }
    tokio::spawn(async move {
        if let Ok(mut rows) = git.worktree_list_detailed().await {
            refresh_main_from_status_cache(&mut rows, git.path());
            if crate::status_cache::ref_generation(&repo_id) == ref_gen {
                insert(repo_id.clone(), ref_gen, rows);
            }
        }
        bg_warming()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&repo_id);
    });
}

/// Non-blocking cached `GET /repos/{id}/worktrees`:
/// - Warm hit (`<60 s`, same `ref_generation`): `<0.1 ms`, 0 subprocesses.
/// - Cold miss: runs fast non-blocking `worktree_list_detailed_skip_main()`
///   (~8–15 ms, never blocking on 10 linked worktree `git status` spawns) and
///   warms full linked worktree counts asynchronously in the background so
///   subsequent reads serve complete `dirty_known = true` rows from RAM.
pub(crate) async fn get_nonblocking(repo_id: &str, git: &LocalGit) -> Result<Vec<WorktreeInfo>> {
    if let Some(hit) = get_cached(repo_id, git.path()) {
        return Ok(hit);
    }
    let ref_gen = crate::status_cache::ref_generation(repo_id);
    let flight_key = format!("nb\0{repo_id}\0{ref_gen}");
    let git = git.clone();
    let repo_id_owned = repo_id.to_string();
    flights()
        .run(&flight_key, move || async move {
            let mut rows = git.worktree_list_detailed_skip_main().await?;
            refresh_main_from_status_cache(&mut rows, git.path());
            let all_known = rows.iter().all(|w| w.prunable || w.dirty_known);
            if crate::status_cache::ref_generation(&repo_id_owned) == ref_gen {
                insert(repo_id_owned.clone(), ref_gen, rows.clone());
                if !all_known {
                    spawn_background_full_warm(repo_id_owned, ref_gen, git);
                }
            }
            Ok(rows)
        })
        .await
}

/// Blocking authoritative `GET /repos/{id}/worktrees?fresh=true`: runs full
/// parallelized worktree status probes and refreshes the 60 s cache.
pub(crate) async fn get_fresh(repo_id: &str, git: &LocalGit) -> Result<Vec<WorktreeInfo>> {
    let ref_gen = crate::status_cache::ref_generation(repo_id);
    let flight_key = format!("fresh\0{repo_id}\0{ref_gen}");
    let git = git.clone();
    let repo_id_owned = repo_id.to_string();
    flights()
        .run(&flight_key, move || async move {
            let mut rows = git.worktree_list_detailed().await?;
            refresh_main_from_status_cache(&mut rows, git.path());
            if crate::status_cache::ref_generation(&repo_id_owned) == ref_gen {
                insert(repo_id_owned, ref_gen, rows.clone());
            }
            Ok(rows)
        })
        .await
}
