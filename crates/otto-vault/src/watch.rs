//! Per-vault filesystem watcher (F2). Replaces "walk the whole vault every
//! 30 s while the page is open" with "walk only when something on disk
//! actually changed".
//!
//! An FSEvents watcher (via `notify`) feeds touched paths into a per-vault
//! task that debounces them ([`DEBOUNCE_MS`]) and then checks ONLY those
//! paths: hidden segments (`.otto-history`, `.trash`, `.git`, …) and
//! `node_modules` are ignored, and a path whose lstat `(size, mtime)` still
//! equals its indexed signature is dropped — which is exactly what the
//! engine's own guarded writes look like after they re-index. Anything else
//! (an external edit, a new or removed note, a folder moved in/out, overflow)
//! kicks the regular incremental scan, which keeps all of its epoch /
//! `changed_since` fencing. While a watcher is healthy the freshness window
//! stretches to [`STALE_AFTER_WATCHED_SECS`] (a safety-net full walk); any
//! watcher error marks it unhealthy and the 30 s window returns.
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

use notify::{RecursiveMode, Watcher};

use crate::VaultEngine;

/// Quiet period after the last event before the touched paths are checked.
pub(crate) const DEBOUNCE_MS: u64 = 300;
/// Freshness window while the vault's watcher is healthy (safety net only).
pub(crate) const STALE_AFTER_WATCHED_SECS: i64 = 600;
/// More touched paths than this in one burst → just scan (bulk change).
const MAX_CHECKED_PATHS: usize = 256;
/// A sustained stream must still make progress; neither queued events nor a
/// single event may retain an unbounded list of paths.
const MAX_BURST_MS: u64 = 1000;
const MAX_QUEUED_EVENTS: usize = 16;

/// One running watcher. Dropping it stops the FSEvents stream; the debounce
/// task then sees its channel close and exits.
pub(crate) struct VaultWatch {
    _watcher: notify::RecommendedWatcher,
    pub(crate) healthy: Arc<AtomicBool>,
}

#[derive(Debug)]
enum Touch {
    Paths(Vec<PathBuf>),
    /// Rescan needed regardless of paths (overflow / rescan flag / error).
    Rescan,
}

enum TouchedAction {
    Unchanged,
    FullScan,
    Targeted {
        changed_notes: Vec<String>,
        changed_files: Vec<(String, i64, i64)>,
        removed_notes: Vec<String>,
        removed_files: Vec<String>,
    },
}

/// Record dropped paths after a full queue.
fn request_rescan(tx: &tokio::sync::mpsc::Sender<Touch>, overflow: &AtomicBool) {
    overflow.store(true, Ordering::Release);
    // The consumer may have drained the queue before the flag was published.
    // Sending again either wakes it or proves queued work exists AFTER the
    // publication; a closed receiver no longer needs a rescan.
    let _ = tx.try_send(Touch::Rescan);
}

/// The vault-relative form of `abs`, or `None` when the scanner never
/// indexes it (outside the root, hidden segment, `node_modules`).
pub(crate) fn indexable_rel(root: &Path, abs: &Path) -> Option<String> {
    let rel = abs.strip_prefix(root).ok()?;
    let mut parts = Vec::new();
    for c in rel.components() {
        let s = c.as_os_str().to_str()?;
        if crate::scan::is_skipped_dir(s) {
            return None;
        }
        parts.push(s);
    }
    // Same protected-dir filter as the walk (S7-303).
    {
        use otto_core::secret_paths as sp;
        let set = sp::protected_set();
        if !set.in_protected_dir(root) && (set.in_protected_dir(abs) || sp::is_denied_file(abs)) {
            return None;
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

impl VaultEngine {
    /// Start the watcher for `id` once (idempotent, non-blocking). Called from
    /// the freshness probe, so only vaults someone is looking at get one.
    pub(crate) fn ensure_watch(self: &Arc<Self>, id: i64) {
        if !self.watch_enabled.load(Ordering::Relaxed) {
            return;
        }
        {
            let mut starting = self.watch_starting.lock().unwrap();
            if self.watches.lock().unwrap().contains_key(&id) || !starting.insert(id) {
                return;
            }
        }
        let eng = Arc::downgrade(self);
        tokio::spawn(async move {
            let Some(e) = eng.upgrade() else { return };
            let started = match e.store().get_vault_metadata(id).await {
                Ok(v) => {
                    let e_watch = Arc::clone(&e);
                    let root = PathBuf::from(v.root_path);
                    tokio::task::spawn_blocking(move || e_watch.start_watch(id, root))
                        .await
                        .unwrap_or(false)
                }
                Err(_) => false,
            };
            // `unregister` deletes the row BEFORE its `stop_watch`, so a vault
            // unregistered inside the window above (its `stop_watch` found
            // nothing yet) reads as NotFound here: drop the watcher we just
            // inserted instead of leaking an FSEvents stream for a dead id.
            if started && e.retired_while_starting(id).await {
                e.stop_watch(id);
            }
            e.watch_starting.lock().unwrap().remove(&id);
            if !started {
                tracing::debug!(vault = id, "vault watcher unavailable; polling freshness");
            }
        });
    }

    fn start_watch(self: &Arc<Self>, id: i64, root: PathBuf) -> bool {
        // FSEvents reports canonical paths (/private/var/… for /var/…).
        let root = std::fs::canonicalize(&root).unwrap_or(root);
        let (tx, rx) = tokio::sync::mpsc::channel::<Touch>(MAX_QUEUED_EVENTS);
        let overflow = Arc::new(AtomicBool::new(false));
        let cb_overflow = overflow.clone();
        let healthy = Arc::new(AtomicBool::new(true));
        let cb_healthy = healthy.clone();
        let cb_root = root.clone();
        let watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            let touch = match res {
                Ok(ev) if matches!(ev.kind, notify::EventKind::Access(_)) => return,
                Ok(ev) if ev.need_rescan() || ev.paths.len() > MAX_CHECKED_PATHS => Touch::Rescan,
                Ok(ev) => {
                    // Drop what the index never holds (`.git`, hidden dirs,
                    // `node_modules`) BEFORE queueing: one guarded write's
                    // git commit fires dozens of `.git/objects` events, which
                    // filled the 16-slot queue → overflow → a full rescan on
                    // every self-write (seen on macOS FSEvents).
                    let ps: Vec<PathBuf> = ev
                        .paths
                        .into_iter()
                        .filter(|p| indexable_rel(&cb_root, p).is_some())
                        .collect();
                    if ps.is_empty() {
                        return;
                    }
                    Touch::Paths(ps)
                }
                Err(_) => {
                    cb_healthy.store(false, Ordering::Relaxed);
                    Touch::Rescan
                }
            };
            if matches!(
                tx.try_send(touch),
                Err(tokio::sync::mpsc::error::TrySendError::Full(_))
            ) {
                // Preserve dropped paths and ensure the consumer observes the
                // overflow even if it drained the queue concurrently.
                request_rescan(&tx, &cb_overflow);
            }
        });
        let Ok(mut watcher) = watcher else {
            return false;
        };
        if watcher.watch(&root, RecursiveMode::Recursive).is_err() {
            return false;
        }
        self.watches.lock().unwrap().insert(
            id,
            VaultWatch {
                _watcher: watcher,
                healthy: healthy.clone(),
            },
        );
        tokio::spawn(Self::watch_loop(
            Arc::downgrade(self),
            id,
            root,
            rx,
            overflow,
        ));
        true
    }

    async fn watch_loop(
        eng: Weak<Self>,
        id: i64,
        root: PathBuf,
        mut rx: tokio::sync::mpsc::Receiver<Touch>,
        overflow: Arc<AtomicBool>,
    ) {
        while let Some(first) = rx.recv().await {
            let mut rescan = false;
            let mut paths: HashSet<String> = HashSet::new();
            let mut absorb = |t: Touch, rescan: &mut bool| {
                if *rescan {
                    return;
                }
                match t {
                    Touch::Rescan => {
                        *rescan = true;
                        paths.clear();
                    }
                    Touch::Paths(ps) => {
                        for p in ps {
                            if let Some(rel) = indexable_rel(&root, &p) {
                                paths.insert(rel);
                                if paths.len() > MAX_CHECKED_PATHS {
                                    *rescan = true;
                                    paths.clear();
                                    break;
                                }
                            }
                        }
                    }
                }
            };
            absorb(first, &mut rescan);
            let deadline =
                tokio::time::Instant::now() + std::time::Duration::from_millis(MAX_BURST_MS);
            // Bound a burst even when recv is perpetually ready. A timeout
            // alone may keep accepting immediately-ready messages forever.
            loop {
                let now = tokio::time::Instant::now();
                if now >= deadline {
                    break;
                }
                let quiet = now + std::time::Duration::from_millis(DEBOUNCE_MS);
                match tokio::time::timeout_at(deadline.min(quiet), rx.recv()).await {
                    Ok(Some(t)) => absorb(t, &mut rescan),
                    Ok(None) | Err(_) => break,
                }
            }
            rescan |= overflow.swap(false, Ordering::AcqRel);
            let Some(e) = eng.upgrade() else { return };
            if !rescan && paths.is_empty() {
                continue;
            }
            if rescan || paths.len() > MAX_CHECKED_PATHS {
                #[cfg(test)]
                e.watch_kicks.fetch_add(1, Ordering::Relaxed);
                e.kick_scan(id);
                continue;
            }
            match e.classify_touched_paths(id, &root, paths).await {
                TouchedAction::Unchanged => {}
                TouchedAction::FullScan => {
                    #[cfg(test)]
                    e.watch_kicks.fetch_add(1, Ordering::Relaxed);
                    e.kick_scan(id);
                }
                TouchedAction::Targeted {
                    changed_notes,
                    changed_files,
                    removed_notes,
                    removed_files,
                } => {
                    #[cfg(test)]
                    e.watch_kicks.fetch_add(1, Ordering::Relaxed);
                    match e
                        .reconcile_paths(
                            id,
                            &root,
                            changed_notes,
                            changed_files,
                            removed_notes,
                            removed_files,
                        )
                        .await
                    {
                        Ok(true) => {}
                        Ok(false) | Err(_) => e.kick_scan(id),
                    }
                }
            }
        }
    }

    /// Classify watcher-reported paths into either no-op, targeted file
    /// reconciliation (no directory walk), or full-scan fallback (directories,
    /// ambiguous renames, unindexed parent folders, or symlinks).
    async fn classify_touched_paths(
        &self,
        id: i64,
        root: &Path,
        paths: HashSet<String>,
    ) -> TouchedAction {
        let sigs = match self
            .store()
            .sigs_for(id, paths.iter().map(String::as_str))
            .await
        {
            Ok(sigs) => sigs,
            Err(_) => return TouchedAction::FullScan,
        };
        let root_owned = root.to_path_buf();
        let filter_protected = !otto_core::secret_paths::protected_set().in_protected_dir(root);
        let probe = tokio::task::spawn_blocking(move || {
            let mut changed_notes = Vec::new();
            let mut changed_files = Vec::new();
            let mut removed_notes = Vec::new();
            let mut removed_files = Vec::new();
            let mut new_parents = Vec::new();
            for rel in &paths {
                let indexed = sigs.get(rel);
                let full = root_owned.join(rel);
                match std::fs::symlink_metadata(&full) {
                    Ok(meta) if meta.is_dir() => return None,
                    Ok(meta) if meta.is_file() => {
                        if filter_protected && otto_core::secret_paths::is_denied_file(&full) {
                            if indexed.is_some() {
                                return None;
                            }
                            continue;
                        }
                        let size = meta.len() as i64;
                        let mtime = crate::prepare::mtime(&meta);
                        let differs = indexed.is_none_or(|&(s, m)| s != size || m != mtime);
                        if differs {
                            if let Some((parent, _)) = rel.rsplit_once('/') {
                                if indexed.is_none() {
                                    new_parents.push(parent.to_string());
                                }
                            }
                            if rel.to_lowercase().ends_with(".md") {
                                changed_notes.push(rel.clone());
                            } else {
                                changed_files.push((rel.clone(), size, mtime));
                            }
                        }
                    }
                    // Symlinks / FIFOs: if indexed, fall back to full scan to prune safely.
                    Ok(_) => {
                        if indexed.is_some() {
                            return None;
                        }
                    }
                    Err(_) if indexed.is_some() => {
                        if rel.to_lowercase().ends_with(".md") {
                            removed_notes.push(rel.clone());
                        } else {
                            removed_files.push(rel.clone());
                        }
                    }
                    // Unindexed path disappeared: could be a deleted directory or rename.
                    Err(_) => return None,
                }
            }
            Some((
                changed_notes,
                changed_files,
                removed_notes,
                removed_files,
                new_parents,
            ))
        })
        .await;
        let Ok(Some((changed_notes, changed_files, removed_notes, removed_files, new_parents))) =
            probe
        else {
            return TouchedAction::FullScan;
        };
        if !new_parents.is_empty() {
            let state = self.index_state(id);
            let indexed_dirs = state.disk_dirs.lock().unwrap();
            if new_parents.iter().any(|p| !indexed_dirs.contains(p)) {
                return TouchedAction::FullScan;
            }
        }
        if changed_notes.is_empty()
            && changed_files.is_empty()
            && removed_notes.is_empty()
            && removed_files.is_empty()
        {
            return TouchedAction::Unchanged;
        }
        TouchedAction::Targeted {
            changed_notes,
            changed_files,
            removed_notes,
            removed_files,
        }
    }

    /// True when any touched path disagrees with the index: its lstat
    /// `(size, mtime)` differs from the stored signature, it vanished while
    /// indexed, or it appeared unindexed. A directory counts only when the
    /// last complete walk disagrees about its existence (including empty
    /// folders) — FSEvents reports a folder move once, not per descendant.
    #[cfg(test)]
    async fn touched_paths_differ(&self, id: i64, root: &Path, paths: HashSet<String>) -> bool {
        let sigs = match self
            .store()
            .sigs_for(id, paths.iter().map(String::as_str))
            .await
        {
            Ok(sigs) => sigs,
            Err(_) => return true,
        };
        let root = root.to_path_buf();
        // (changed, [(dir rel, present)] needing a subtree check)
        let probe = tokio::task::spawn_blocking(move || {
            let mut dirs = Vec::new();
            for rel in &paths {
                let indexed = sigs.get(rel);
                let changed = match std::fs::symlink_metadata(root.join(rel)) {
                    Ok(meta) if meta.is_dir() => {
                        dirs.push((rel.clone(), true));
                        false
                    }
                    Ok(meta) if meta.is_file() => indexed.is_none_or(|&(size, mtime)| {
                        size != meta.len() as i64 || mtime != crate::prepare::mtime(&meta)
                    }),
                    // Symlinks / FIFOs are never indexed by the walk.
                    Ok(_) => indexed.is_some(),
                    Err(_) if indexed.is_some() => true,
                    Err(_) => {
                        dirs.push((rel.clone(), false));
                        false
                    }
                };
                if changed {
                    return (true, Vec::new());
                }
            }
            (false, dirs)
        })
        .await;
        let Ok((changed, dirs)) = probe else {
            return true;
        };
        if changed {
            return true;
        }
        let state = self.index_state(id);
        let indexed_dirs = state.disk_dirs.lock().unwrap();
        dirs.iter()
            .any(|(rel, present)| indexed_dirs.contains(rel) != *present)
    }

    /// Freshness window for `id`: long while its watcher is healthy.
    pub(crate) fn stale_after(&self, id: i64) -> Option<i64> {
        self.watches
            .lock()
            .unwrap()
            .get(&id)
            .filter(|w| w.healthy.load(Ordering::Relaxed))
            .map(|_| STALE_AFTER_WATCHED_SECS)
    }

    pub(crate) fn stop_watch(&self, id: i64) {
        self.watches.lock().unwrap().remove(&id);
    }

    /// Whether vault `id` is gone (only a definite NotFound counts: a
    /// transient DB error keeps the watcher).
    async fn retired_while_starting(&self, id: i64) -> bool {
        matches!(
            self.store().get_vault_metadata(id).await,
            Err(otto_core::Error::NotFound(_))
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// concurrency-async-4-02: a watcher inserted after `unregister`'s
    /// `stop_watch` already ran is recognised (row gone) and dropped, while a
    /// live vault keeps its watcher.
    #[tokio::test]
    async fn watcher_started_for_an_unregistered_vault_is_dropped() {
        let e = Arc::new(VaultEngine::new(otto_state::db::test_pool().await));
        let dir = tempfile::tempdir().unwrap();
        let id = e
            .store()
            .create_vault("ws", "Race", dir.path().to_str().unwrap(), false)
            .await
            .unwrap();
        assert!(e.start_watch(id, dir.path().to_path_buf()));
        assert!(!e.retired_while_starting(id).await, "live vault keeps it");
        // unregister's delete + stop_watch landed inside the start window.
        e.store().delete_vault(id).await.unwrap();
        e.stop_watch(id);
        assert!(e.start_watch(id, dir.path().to_path_buf()));
        assert!(e.retired_while_starting(id).await);
        e.stop_watch(id);
        assert!(!e.watches.lock().unwrap().contains_key(&id));
    }

    #[tokio::test]
    async fn empty_directory_events_are_detected_and_publish_generation() {
        let e = Arc::new(VaultEngine::new(otto_state::db::test_pool().await));
        let dir = tempfile::tempdir().unwrap();
        let id = e
            .store()
            .create_vault("ws", "Dirs", dir.path().to_str().unwrap(), false)
            .await
            .unwrap();
        e.scan(id).await.unwrap();
        let before = e.status("ws", id).await.unwrap().generation;
        let touched = || HashSet::from(["empty".to_string()]);
        std::fs::create_dir(dir.path().join("empty")).unwrap();
        assert!(e.touched_paths_differ(id, dir.path(), touched()).await);
        e.scan(id).await.unwrap();
        let added = e.status("ws", id).await.unwrap().generation;
        assert_ne!(before, added);
        assert!(!e.touched_paths_differ(id, dir.path(), touched()).await);
        std::fs::remove_dir(dir.path().join("empty")).unwrap();
        assert!(e.touched_paths_differ(id, dir.path(), touched()).await);
        e.scan(id).await.unwrap();
        assert_ne!(added, e.status("ws", id).await.unwrap().generation);
        assert!(!e.touched_paths_differ(id, dir.path(), touched()).await);
    }

    #[tokio::test]
    async fn continuous_events_do_not_starve_index_refresh() {
        let engine = Arc::new(VaultEngine::new(otto_state::db::test_pool().await));
        let dir = tempfile::tempdir().unwrap();
        let id = engine
            .store()
            .create_vault("ws", "Burst", dir.path().to_str().unwrap(), false)
            .await
            .unwrap();
        std::fs::write(dir.path().join("a.md"), "# Before").unwrap();
        engine.scan(id).await.unwrap();
        std::fs::write(dir.path().join("a.md"), "# After the external edit").unwrap();
        let (tx, rx) = tokio::sync::mpsc::channel(MAX_QUEUED_EVENTS);
        let task = tokio::spawn(VaultEngine::watch_loop(
            Arc::downgrade(&engine),
            id,
            dir.path().to_path_buf(),
            rx,
            Arc::new(AtomicBool::new(false)),
        ));
        let path = dir.path().join("a.md");
        let producer = tokio::spawn(async move {
            for _ in 0..100 {
                if tx.send(Touch::Paths(vec![path.clone()])).await.is_err() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
        });
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        let kicks = engine.watch_kicks.load(Ordering::Relaxed);
        producer.abort();
        task.abort();
        assert!(
            kicks > 0,
            "continuous events must publish a bounded burst before waiting for silence"
        );
    }

    #[tokio::test]
    async fn overflow_published_after_queue_drain_still_wakes_consumer() {
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        let overflow = AtomicBool::new(false);
        tx.try_send(Touch::Paths(vec![])).unwrap();
        assert!(matches!(
            tx.try_send(Touch::Rescan),
            Err(tokio::sync::mpsc::error::TrySendError::Full(_))
        ));
        // Callback is descheduled immediately after Full. The consumer drains
        // and completes its batch before the callback publishes overflow.
        rx.try_recv().unwrap();
        assert!(!overflow.swap(false, Ordering::AcqRel));
        request_rescan(&tx, &overflow);
        assert!(overflow.load(Ordering::Acquire));
        assert!(
            matches!(rx.try_recv(), Ok(Touch::Rescan)),
            "late overflow must schedule a new batch even when no more filesystem events arrive"
        );
    }

    #[test]
    fn hidden_and_outside_paths_are_not_indexable() {
        let root = Path::new("/v");
        assert_eq!(
            indexable_rel(root, Path::new("/v/a.md")).as_deref(),
            Some("a.md")
        );
        assert_eq!(
            indexable_rel(root, Path::new("/v/d/b.png")).as_deref(),
            Some("d/b.png")
        );
        assert_eq!(
            indexable_rel(root, Path::new("/v/.otto-history/x/meta.json")),
            None
        );
        assert_eq!(
            indexable_rel(root, Path::new("/v/d/.a.md.otto-tmp-1")),
            None
        );
        assert_eq!(indexable_rel(root, Path::new("/v/node_modules/x.md")), None);
        assert_eq!(indexable_rel(root, Path::new("/elsewhere/a.md")), None);
        assert_eq!(indexable_rel(root, Path::new("/v")), None);
    }
}
