//! Live project-tree refresh: one OS file watcher (FSEvents on macOS, inotify
//! on Linux) per open local IDE project root.
//!
//! The tree lists a folder once per expand, so a file created by a terminal,
//! an agent or a `git checkout` stayed invisible until the folder was closed
//! and re-opened. Now each IDE window holds a lease (`POST /ide/fs/watch`): its
//! project roots plus the folders it has expanded. A change that creates,
//! removes or renames an entry directly inside one of those folders emits one
//! [`Event::IdeFsChanged`] naming the folders to re-list.
//!
//! Cheap by construction: only expanded folders count, so a build writing into
//! a collapsed `target/` (or `node_modules`, or `.git` internals) sends
//! nothing, and content-only writes (a save) never re-list. A burst — a branch
//! switch touching 10k files — is debounced per root into one event carrying
//! at most the window's expanded folders.
//!
//! Bounded: a root is watched while at least one lease names it. A window
//! re-posts its lease every minute and releases it (empty `roots`) when it
//! leaves the project; a lease silent for [`LEASE_TTL`] (a closed tab, a
//! crashed window) is dropped. Remote SSH targets are not watched.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::time::{Duration, Instant};

use dashmap::DashMap;

use notify::event::ModifyKind;
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use otto_core::event::Event;
use otto_core::Id;
use tokio::sync::broadcast;

/// Trailing debounce after the first change of a burst.
const DEBOUNCE: Duration = Duration::from_millis(150);
/// Minimum spacing between two flushes of the same root.
const MIN_GAP: Duration = Duration::from_millis(400);
/// A lease not re-posted for this long is dropped (the UI re-posts every 60 s).
pub const LEASE_TTL: Duration = Duration::from_secs(180);
/// How often expired leases are swept while any exist.
const REAP_EVERY: Duration = Duration::from_secs(60);

type LeaseKey = (Id, String);

/// One window's view of a project: the roots it shows and the folders it has
/// expanded (canonical path → the client's spelling, echoed back in events).
struct Lease {
    roots: Vec<PathBuf>,
    dirs: HashMap<PathBuf, String>,
    touched: Instant,
}

/// What the notify callback thread shares with the flush task.
struct RootShared {
    root: PathBuf,
    /// Union of every lease's expanded folders under `root`.
    interest: RwLock<HashSet<PathBuf>>,
    pending: Mutex<Pending>,
}

/// Maximum distinct paths buffered per root before promoting debounced
/// cache invalidation to a root-level invalidation.
const MAX_PENDING_INVALIDATE_PATHS: usize = 256;

static WATCHED_ROOT_GENS: OnceLock<DashMap<PathBuf, u64>> = OnceLock::new();
static NEXT_WATCH_GEN: AtomicU64 = AtomicU64::new(1);

fn watched_root_gens() -> &'static DashMap<PathBuf, u64> {
    WATCHED_ROOT_GENS.get_or_init(DashMap::new)
}

fn bump_root_generation(root: &Path) {
    let next = NEXT_WATCH_GEN.fetch_add(1, Ordering::Relaxed);
    watched_root_gens().insert(root.to_path_buf(), next);
}

/// Combined watcher generation across `roots`, or `None` if any root does not
/// currently have an active OS watcher.
pub(crate) fn watched_roots_generation(roots: &[PathBuf]) -> Option<u64> {
    if roots.is_empty() {
        return None;
    }
    let gens = watched_root_gens();
    let mut acc: u64 = 0x9E37_79B9_7F4A_7C15;
    for r in roots {
        let g = gens.get(r).map(|v| *v)?;
        acc = acc.rotate_left(13) ^ g.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }
    Some(acc)
}

#[derive(Default)]
struct Pending {
    dirs: HashSet<PathBuf>,
    /// A dropped-events rescan: every watched folder may be stale.
    all: bool,
    /// Deduplicated paths queued for debounced file-index invalidation.
    index_paths: HashSet<PathBuf>,
    /// Deduplicated paths queued for debounced dir-listing invalidation (entry create/remove/rename only).
    listing_paths: HashSet<PathBuf>,
    /// True when rescan/overflow requires full root cache invalidation.
    invalidate_all: bool,
    scheduled: bool,
    last_flush: Option<Instant>,
}

struct RootWatch {
    /// Owns the OS stream; its callback holds the `RootShared`.
    _watcher: RecommendedWatcher,
    shared: Arc<RootShared>,
}

#[derive(Default)]
struct Inner {
    leases: HashMap<LeaseKey, Lease>,
    roots: HashMap<PathBuf, RootWatch>,
    events: Option<broadcast::Sender<Event>>,
    reaping: bool,
}

/// Registry of project-root watchers and the leases that keep them alive.
#[derive(Default)]
pub struct FsWatchRegistry {
    inner: Arc<Mutex<Inner>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Can this change add, drop or rename a directory entry? Content and
/// metadata writes cannot; an unknown kind might.
fn changes_listing(kind: &EventKind) -> bool {
    matches!(
        kind,
        EventKind::Create(_)
            | EventKind::Remove(_)
            | EventKind::Modify(ModifyKind::Name(_))
            | EventKind::Any
            | EventKind::Other
    )
}

/// Skip noisy build/VCS/dependency subtrees before invalidating caches,
/// checking expanded-folder interest, or scheduling debounced flushes.
fn is_noisy_watch_path(path: &Path, root: &Path) -> bool {
    let rel = path.strip_prefix(root).unwrap_or(path);
    rel.components().any(|c| {
        matches!(
            c.as_os_str().to_str(),
            Some("target" | "node_modules" | ".git" | "dist" | ".next" | "__pycache__" | ".venv")
        )
    })
}

/// `dir` (as the client spells it) mapped under the canonical root whose
/// spelling is its longest prefix; `None` when it is under none of them.
fn canonical_dir(dir: &str, roots: &[(String, PathBuf)]) -> Option<PathBuf> {
    let dir = dir.trim_end_matches('/');
    roots
        .iter()
        .filter_map(|(spelled, canon)| {
            let spelled = spelled.trim_end_matches('/');
            let rest = dir.strip_prefix(spelled)?;
            if rest.is_empty() {
                return Some((spelled.len(), canon.clone()));
            }
            let rest = rest.strip_prefix('/')?;
            Some((spelled.len(), canon.join(rest)))
        })
        .max_by_key(|(len, _)| *len)
        .map(|(_, p)| p)
}

/// The events one flush of `root` sends: per lease watching it, the lease's
/// changed folders (all of them under `root` after a rescan) in its spelling.
fn events_for(
    leases: &HashMap<LeaseKey, Lease>,
    root: &Path,
    dirs: &HashSet<PathBuf>,
    all: bool,
) -> Vec<Event> {
    let mut out = Vec::new();
    for ((user_id, client_id), lease) in leases {
        if !lease.roots.iter().any(|r| r == root) {
            continue;
        }
        let mut hit: Vec<String> = lease
            .dirs
            .iter()
            .filter(|(c, _)| c.starts_with(root) && (all || dirs.contains(*c)))
            .map(|(_, s)| s.clone())
            .collect();
        if hit.is_empty() {
            continue;
        }
        hit.sort();
        out.push(Event::IdeFsChanged {
            user_id: user_id.clone(),
            client_id: client_id.clone(),
            dirs: hit,
        });
    }
    out
}

impl FsWatchRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Replace the lease of `client_id` (one IDE window of `user_id`): the
    /// `(spelling, resolved path)` of each project root it shows and the
    /// folders it has expanded. Empty `roots` releases it. Arms watchers for
    /// newly named roots, drops those no lease names any more, and returns the
    /// roots (client spelling) that are watched. Blocking (canonicalizes and
    /// arms OS watchers): call it from `spawn_blocking` inside a tokio runtime.
    pub fn set_lease(
        &self,
        user_id: &Id,
        client_id: &str,
        roots: Vec<(String, PathBuf)>,
        dirs: &[String],
        events: broadcast::Sender<Event>,
    ) -> Vec<String> {
        let roots: Vec<(String, PathBuf)> = roots
            .into_iter()
            .filter_map(|(s, p)| Some((s, std::fs::canonicalize(p).ok()?)))
            .collect();
        let key = (user_id.clone(), client_id.to_string());
        let (watched, dropped) = {
            let mut g = lock(&self.inner);
            g.events = Some(events);
            if roots.is_empty() {
                g.leases.remove(&key);
            } else {
                let lease = Lease {
                    roots: roots.iter().map(|(_, c)| c.clone()).collect(),
                    dirs: dirs
                        .iter()
                        .filter_map(|d| Some((canonical_dir(d, &roots)?, d.clone())))
                        .collect(),
                    touched: Instant::now(),
                };
                g.leases.insert(key, lease);
            }
            let dropped = self.reconcile(&mut g, Instant::now());
            if !g.leases.is_empty() && !g.reaping {
                if let Ok(rt) = tokio::runtime::Handle::try_current() {
                    g.reaping = true;
                    rt.spawn(reap_loop(Arc::downgrade(&self.inner)));
                }
            }
            let watched = roots
                .into_iter()
                .filter(|(_, c)| g.roots.contains_key(c))
                .map(|(s, _)| s)
                .collect();
            (watched, dropped)
        };
        // Drop OS watchers (FSEvents/inotify teardown) AFTER releasing `Mutex<Inner>`.
        drop(dropped);
        watched
    }

    /// Number of project roots with a live OS watcher.
    pub fn watched_roots(&self) -> usize {
        lock(&self.inner).roots.len()
    }

    /// Drop leases silent since before `now - LEASE_TTL` and their watchers.
    #[cfg(test)]
    pub(crate) fn reap_at(&self, now: Instant) {
        let dropped = {
            let mut g = lock(&self.inner);
            self.reconcile(&mut g, now)
        };
        drop(dropped);
    }

    /// Expire stale leases, arm/disarm roots to match the live ones, and
    /// refresh each root's interest set. Returns disarmed watchers so callers
    /// drop them after releasing `Mutex<Inner>`.
    fn reconcile(&self, g: &mut Inner, now: Instant) -> Vec<RootWatch> {
        g.leases
            .retain(|_, l| now.saturating_duration_since(l.touched) < LEASE_TTL);
        let wanted: HashSet<PathBuf> = g
            .leases
            .values()
            .flat_map(|l| l.roots.iter().cloned())
            .collect();
        let removed_keys: Vec<PathBuf> = g
            .roots
            .keys()
            .filter(|r| !wanted.contains(*r))
            .cloned()
            .collect();
        let mut dropped = Vec::with_capacity(removed_keys.len());
        for key in removed_keys {
            if let Some(w) = g.roots.remove(&key) {
                watched_root_gens().remove(&key);
                dropped.push(w);
            }
        }
        for root in wanted {
            if let Entry::Vacant(slot) = g.roots.entry(root) {
                if let Some(w) = arm(slot.key(), Arc::downgrade(&self.inner)) {
                    bump_root_generation(slot.key());
                    slot.insert(w);
                }
            }
        }
        for (root, w) in &g.roots {
            let interest = g
                .leases
                .values()
                .flat_map(|l| l.dirs.keys())
                .filter(|d| d.starts_with(root))
                .cloned()
                .collect();
            *w.shared.interest.write().unwrap_or_else(|e| e.into_inner()) = interest;
        }
        dropped
    }
}

async fn reap_loop(inner: Weak<Mutex<Inner>>) {
    loop {
        tokio::time::sleep(REAP_EVERY).await;
        let Some(inner) = inner.upgrade() else { return };
        let reg = FsWatchRegistry { inner };
        let (dropped, done) = {
            let mut g = lock(&reg.inner);
            let dropped = reg.reconcile(&mut g, Instant::now());
            let done = if g.leases.is_empty() {
                g.reaping = false;
                true
            } else {
                false
            };
            (dropped, done)
        };
        if !dropped.is_empty() {
            let _ = tokio::task::spawn_blocking(move || drop(dropped)).await;
        }
        if done {
            return;
        }
    }
}

/// Start watching `root` (canonical). `None` for a broad non-project root
/// (`/`, `/Users`, …) or when the OS refuses the watch: that tree still
/// refreshes on expand and on window focus.
fn arm(root: &Path, inner: Weak<Mutex<Inner>>) -> Option<RootWatch> {
    if otto_core::paths::is_broad_non_project_root(root) {
        return None;
    }
    let rt = tokio::runtime::Handle::try_current().ok()?;
    let shared = Arc::new(RootShared {
        root: root.to_path_buf(),
        interest: RwLock::new(HashSet::new()),
        pending: Mutex::new(Pending::default()),
    });
    let cb = shared.clone();
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        let Ok(ev) = res else { return };
        let rescan = ev.need_rescan();
        let is_listing = changes_listing(&ev.kind);
        let is_data_modify = matches!(
            ev.kind,
            EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Any)
        );
        if !rescan && !is_listing && !is_data_modify {
            return;
        }
        if !rescan
            && !ev.paths.is_empty()
            && ev.paths.iter().all(|p| is_noisy_watch_path(p, &cb.root))
        {
            return;
        }
        bump_root_generation(&cb.root);
        let hits: Vec<PathBuf> = if rescan || is_listing {
            let interest = cb.interest.read().unwrap_or_else(|e| e.into_inner());
            ev.paths
                .iter()
                .filter(|p| !is_noisy_watch_path(p, &cb.root))
                .filter_map(|p| p.parent())
                .filter(|d| interest.contains(*d))
                .map(Path::to_path_buf)
                .collect()
        } else {
            Vec::new()
        };
        let mut p = lock(&cb.pending);
        if rescan || ev.paths.is_empty() {
            p.invalidate_all = true;
            p.index_paths.clear();
            p.listing_paths.clear();
        } else if !p.invalidate_all {
            for path in &ev.paths {
                if is_noisy_watch_path(path, &cb.root) {
                    continue;
                }
                if p.index_paths.len() >= MAX_PENDING_INVALIDATE_PATHS {
                    p.invalidate_all = true;
                    p.index_paths.clear();
                    p.listing_paths.clear();
                    break;
                }
                p.index_paths.insert(path.clone());
                if is_listing {
                    p.listing_paths.insert(path.clone());
                }
            }
        }
        p.all |= rescan;
        p.dirs.extend(hits);
        let has_work = p.invalidate_all || !p.index_paths.is_empty() || p.all || !p.dirs.is_empty();
        if has_work && !p.scheduled {
            p.scheduled = true;
            rt.spawn(flush_later(inner.clone(), cb.clone()));
        }
    })
    .ok()?;
    watcher.watch(root, RecursiveMode::Recursive).ok()?;
    Some(RootWatch {
        _watcher: watcher,
        shared,
    })
}

/// Wait out the debounce (and the per-root gap), invalidate deduplicated caches,
/// then send what piled up for watched tree listings.
async fn flush_later(inner: Weak<Mutex<Inner>>, shared: Arc<RootShared>) {
    let wait = {
        let p = lock(&shared.pending);
        p.last_flush
            .map(|t| MIN_GAP.saturating_sub(t.elapsed()))
            .unwrap_or_default()
            .max(DEBOUNCE)
    };
    tokio::time::sleep(wait).await;
    // Taken and unscheduled together: a change landing after this schedules
    // the next flush instead of being swallowed.
    let (dirs, all, invalidate_all, listing_paths, index_paths) = {
        let mut p = lock(&shared.pending);
        p.scheduled = false;
        p.last_flush = Some(Instant::now());
        (
            std::mem::take(&mut p.dirs),
            std::mem::take(&mut p.all),
            std::mem::take(&mut p.invalidate_all),
            std::mem::take(&mut p.listing_paths),
            std::mem::take(&mut p.index_paths),
        )
    };
    if invalidate_all || !index_paths.is_empty() || !listing_paths.is_empty() {
        let root_clone = shared.root.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if invalidate_all {
                crate::target::invalidate_dir_listing_cache_for(&root_clone);
                crate::target::invalidate_file_index_cache(&root_clone);
            } else {
                for lp in &listing_paths {
                    crate::target::invalidate_dir_listing_cache_for(lp);
                }
                let batch: Vec<PathBuf> = index_paths.into_iter().collect();
                crate::target::invalidate_file_index_cache_batch(&batch);
            }
        })
        .await;
    }
    if !all && dirs.is_empty() {
        return;
    }
    let Some(inner) = inner.upgrade() else { return };
    let g = lock(&inner);
    let Some(tx) = g.events.clone() else { return };
    for ev in events_for(&g.leases, &shared.root, &dirs, all) {
        let _ = tx.send(ev);
    }
}

#[cfg(test)]
#[path = "fs_watch_tests.rs"]
mod tests;
