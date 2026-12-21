//! The vault engine: registration, scanning (incremental, coalesced), note
//! CRUD with trash + rename-rewrites-links, search/switcher/tags/backlinks,
//! and the graph payload. Files on disk are the source of truth throughout.

use std::collections::{HashMap, HashSet};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use otto_core::keyed_lock::KeyedLocks;
use otto_core::{Error, Result};
use otto_state::DbPool;
use rustix::fd::OwnedFd;
use rustix::fs::{AtFlags, FileType, Mode, OFlags};
use rustix::io::Errno;
use sha2::{Digest, Sha256};

use crate::graph_build::{assemble_graph, finish_graph, graph_sig, NodeTable};
use crate::parse;
use crate::resolve::ResolveIndex;
use crate::scan::{self, WalkResult, MAX_FTS_BYTES};
use crate::store::Store;
use crate::types::*;

trait MutexExt<T> {
    fn lock_ok(&self) -> std::sync::MutexGuard<'_, T>;
}
impl<T> MutexExt<T> for Mutex<T> {
    fn lock_ok(&self) -> std::sync::MutexGuard<'_, T> {
        self.lock().unwrap_or_else(|e| e.into_inner())
    }
}
trait RwLockExt<T> {
    fn read_ok(&self) -> std::sync::RwLockReadGuard<'_, T>;
    fn write_ok(&self) -> std::sync::RwLockWriteGuard<'_, T>;
}
impl<T> RwLockExt<T> for std::sync::RwLock<T> {
    fn read_ok(&self) -> std::sync::RwLockReadGuard<'_, T> {
        self.read().unwrap_or_else(|e| e.into_inner())
    }
    fn write_ok(&self) -> std::sync::RwLockWriteGuard<'_, T> {
        self.write().unwrap_or_else(|e| e.into_inner())
    }
}

/// Reads served without a rescan for this long after the last one (freshness
/// window — external edits surface within it; API/MCP writes rescan eagerly).
/// The Vault page polls status every 5 s: at 5 s here every poll walked the
/// whole tree (10k files ≈ 27 ms of stat calls) and wrote `scan_state` twice.
const STALE_AFTER_SECS: i64 = 30;
/// Scan publication batch bounds (F7): notes per transaction, and prepared
/// body bytes held at once (a few 4 MiB notes close a batch early).
const SCAN_BATCH_NOTES: usize = 200;
const SCAN_BATCH_BYTES: usize = 16 * 1024 * 1024;
/// Non-note files (and removals) verified and published per publication-lock
/// hold and per transaction during a scan.
const SCAN_BATCH_FILES: usize = 500;

type VaultWriteKey = String;
type VaultWriteLock = Arc<tokio::sync::Mutex<()>>;
/// (vault, source, target) → (source content hash, context line).
type BacklinkCtxCache = HashMap<(i64, String, String), (String, String, std::time::Instant)>;
/// (graph generation the payloads were built against, [(opts key, payload)]).
/// ((generation, graph generation), counts) — see `status_counts`.
type StatusCountsEntry = ((i64, i64), crate::store::StatusCounts);
#[derive(Clone)]
struct CachedGraph {
    payload: Arc<GraphPayload>,
    json: Arc<tokio::sync::OnceCell<axum::body::Bytes>>,
    est_bytes: usize,
}
type GraphCacheEntry = (i64, Vec<(String, CachedGraph)>);
/// Cached graph payloads kept per vault (full view + a few local views),
/// also bounded by estimated payload+JSON bytes.
const GRAPH_CACHE_PER_VAULT: usize = 6;
const GRAPH_CACHE_MAX_BYTES_PER_VAULT: usize = 16 * 1024 * 1024;

fn estimate_graph_bytes(p: &GraphPayload) -> usize {
    let text: usize = p.paths.iter().chain(&p.titles).map(|s| s.len() + 24).sum();
    text.saturating_add(p.edges.len().saturating_mul(8))
        .saturating_add(p.paths.len().saturating_mul(32))
}
/// Backlinks per page when the caller names no limit, and the most one
/// request may ask for (each row may read its source note for context).
const BACKLINKS_DEFAULT_LIMIT: usize = 100;
const BACKLINKS_MAX_LIMIT: usize = 200;

/// What a guarded replace finds at its target just before the rename.
enum Recheck {
    Absent,
    /// Not a regular file (FIFO, socket, device).
    Special,
    Regular(Vec<u8>),
}

/// Test-only: run a closure (an "external editor" save) at the exact point
/// a guarded replace re-checks its target, keyed by the target's file name.
#[cfg(test)]
type SaveRaceHook = Box<dyn FnOnce() + Send>;
#[cfg(test)]
pub(crate) static SAVE_RACE_HOOKS: Mutex<Vec<(String, SaveRaceHook)>> = Mutex::new(Vec::new());

/// Created only while publication is held, and dropped before that lock. Errors
/// or cancellation after a durable write invalidate derived caches, never source.
struct IndexRepair<'a> {
    state: &'a crate::index::IndexState,
    last_scan: Arc<AtomicI64>,
    /// The vault's graph generation: an aborted publication may have left
    /// the DB ahead of the caches, so cached graphs are retired too.
    graph: Arc<AtomicI64>,
    complete: bool,
}
impl Drop for IndexRepair<'_> {
    fn drop(&mut self) {
        if !self.complete {
            self.state.invalidate();
            self.state.mark_links_dirty_full();
            self.last_scan.store(0, Ordering::Relaxed);
            self.graph.fetch_add(1, Ordering::Relaxed);
        }
    }
}

pub struct VaultEngine {
    store: Store,
    preparation: crate::prepare::Preparation,
    indexes: Mutex<HashMap<i64, Arc<crate::index::IndexState>>>,
    #[cfg(test)]
    walks: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    graph_builds: std::sync::atomic::AtomicUsize,
    /// Test hook: a rename's link rewrite of this source fails.
    #[cfg(test)]
    rename_fail: Mutex<Option<String>>,
    /// Test hook: a rename signals once the file has moved, then waits.
    #[cfg(test)]
    rename_pause: Mutex<
        Option<(
            tokio::sync::oneshot::Sender<()>,
            tokio::sync::oneshot::Receiver<()>,
        )>,
    >,
    #[cfg(test)]
    scan_pause: Mutex<
        Option<(
            tokio::sync::oneshot::Sender<()>,
            tokio::sync::oneshot::Receiver<()>,
        )>,
    >,
    #[cfg(test)]
    scan_override: Mutex<Option<WalkResult>>,
    /// Per-vault scan serialization + coalescing. A kick while running sets
    /// the rerun bit: a completed walk cannot observe a later filesystem edit.
    scans: Mutex<HashMap<i64, Arc<tokio::sync::Mutex<()>>>>,
    pending_scans: Mutex<HashMap<i64, bool>>,
    /// Unix seconds of the last completed scan per vault (staleness probe).
    last_scan: Mutex<HashMap<i64, Arc<AtomicI64>>>,
    /// Vaults whose row already reads `idle` from a scan this process ran: a
    /// background rescan that changes nothing then writes no `scan_state`.
    quiet_scans: Mutex<HashSet<i64>>,
    /// Backlink context lines keyed (vault, source, target) → (source content
    /// hash, line): a backlinks call re-reads only sources whose indexed hash
    /// moved, not every linking file in full.
    backlink_ctx: Mutex<BacklinkCtxCache>,
    generations: Mutex<HashMap<i64, Arc<AtomicI64>>>,
    /// Graph-shape change token per vault: bumped only when something the
    /// graph reads moves (a note added/removed, its links, title, tags, type
    /// or reserved flag, or a link re-resolving) — a body-only save keeps it.
    graph_generations: Mutex<HashMap<i64, Arc<AtomicI64>>>,
    /// Built graph payloads per vault, valid for one graph generation and
    /// keyed by the request options (a few entries: full + local views).
    graph_cache: Mutex<HashMap<i64, GraphCacheEntry>>,
    /// Single-flight locks per `(vault_id, opts_key)` so concurrent cold
    /// `GET /vault/graph` calls coalesce onto one build instead of N.
    graph_flights: KeyedLocks<(i64, String)>,
    /// Serialize physical-root mutations, including legacy registrations of
    /// the same root under different ids, folder moves and link rewrites.
    /// Scans have their own lock; mutation holders may await a scan.
    writes: Mutex<HashMap<VaultWriteKey, VaultWriteLock>>,
    fts_ok: std::sync::atomic::AtomicU8, // 0 unknown / 1 yes / 2 no
    fts_probe: tokio::sync::Mutex<()>,
    fts_failed_at: Mutex<Option<std::time::Instant>>,
    /// Full-text backfill/rebuild state and the snippet scratch connection
    /// (`search_index.rs`).
    pub(crate) search_index: crate::search_index::SearchIndexes,
    #[cfg(test)]
    pub(crate) okf_pause: Mutex<
        Option<(
            tokio::sync::oneshot::Sender<()>,
            tokio::sync::oneshot::Receiver<()>,
        )>,
    >,
    /// FSEvents watchers per vault (F2) — see `watch.rs`. Off in unit tests
    /// unless a test opts in (counter-asserting tests must stay deterministic).
    pub(crate) watches: Mutex<HashMap<i64, crate::watch::VaultWatch>>,
    pub(crate) watch_starting: Mutex<HashSet<i64>>,
    pub(crate) watch_enabled: std::sync::atomic::AtomicBool,
    #[cfg(test)]
    pub(crate) watch_kicks: std::sync::atomic::AtomicUsize,
    /// `(generation, graph generation)` → the status COUNTs (F2): the page's
    /// 5 s status poll runs no aggregate SQL while nothing changed.
    status_counts: Mutex<HashMap<i64, StatusCountsEntry>>,
}

impl VaultEngine {
    pub fn new(pool: impl Into<DbPool>) -> Self {
        let pool: DbPool = pool.into();
        Self {
            store: Store::new(pool),
            preparation: Default::default(),
            indexes: Default::default(),
            #[cfg(test)]
            walks: Default::default(),
            #[cfg(test)]
            graph_builds: Default::default(),
            #[cfg(test)]
            rename_fail: Default::default(),
            #[cfg(test)]
            rename_pause: Default::default(),
            #[cfg(test)]
            scan_pause: Default::default(),
            #[cfg(test)]
            scan_override: Default::default(),
            scans: Mutex::new(HashMap::new()),
            pending_scans: Mutex::new(HashMap::new()),
            last_scan: Mutex::new(HashMap::new()),
            quiet_scans: Mutex::new(HashSet::new()),
            backlink_ctx: Mutex::new(HashMap::new()),
            generations: Mutex::new(HashMap::new()),
            graph_generations: Mutex::new(HashMap::new()),
            graph_cache: Mutex::new(HashMap::new()),
            graph_flights: KeyedLocks::new(),
            writes: Mutex::new(HashMap::new()),
            fts_ok: std::sync::atomic::AtomicU8::new(0),
            fts_probe: Default::default(),
            fts_failed_at: Default::default(),
            search_index: Default::default(),
            #[cfg(test)]
            okf_pause: Default::default(),
            watches: Mutex::new(HashMap::new()),
            watch_starting: Mutex::new(HashSet::new()),
            watch_enabled: std::sync::atomic::AtomicBool::new(cfg!(not(test))),
            #[cfg(test)]
            watch_kicks: Default::default(),
            status_counts: Mutex::new(HashMap::new()),
        }
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    pub(crate) async fn fts_ready(&self) -> bool {
        match self.fts_ok.load(Ordering::Relaxed) {
            1 => true,
            2 => false,
            _ => {
                let _probe = self.fts_probe.lock().await;
                match self.fts_ok.load(Ordering::Relaxed) {
                    1 => return true,
                    2 => return false,
                    _ => {}
                }
                if self
                    .fts_failed_at
                    .lock_ok()
                    .is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(30))
                {
                    return false;
                }
                match self.store.try_ensure_fts().await {
                    Ok(ok) => {
                        self.fts_ok.store(if ok { 1 } else { 2 }, Ordering::Relaxed);
                        if ok {
                            // The probe may have marked unchanged files for
                            // backfill. Do not leave them behind a fresh 10m
                            // timestamp if recovery was triggered by a read.
                            for last in self.last_scan.lock_ok().values() {
                                last.store(0, Ordering::Relaxed);
                            }
                        }
                        ok
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "vault FTS probe failed; retrying later");
                        *self.fts_failed_at.lock_ok() = Some(std::time::Instant::now());
                        false
                    }
                }
            }
        }
    }

    /// FTS5 already probed and available (no probe, no await).
    pub(crate) fn fts_known_ready(&self) -> bool {
        self.fts_ok.load(Ordering::Relaxed) == 1
    }

    async fn fts_indexing(&self) -> crate::store::FtsIndexing {
        if self.fts_ready().await {
            crate::store::FtsIndexing::Enabled
        } else if self.fts_ok.load(Ordering::Relaxed) == 2 {
            crate::store::FtsIndexing::Unavailable
        } else {
            crate::store::FtsIndexing::Retry
        }
    }

    // -- registration ---------------------------------------------------------

    /// Register an existing directory (created if `root` is None → a fresh
    /// vault under `~/.otto/vault/<slug>`). Kicks a full scan in the background.
    /// Trusted/internal callers only: no root restriction — HTTP routes for
    /// non-root users go through [`Self::register_as`] with `unrestricted: false`.
    pub async fn register(
        self: &Arc<Self>,
        ws: &str,
        name: &str,
        root: Option<String>,
        okf: bool,
    ) -> Result<VaultRec> {
        self.register_as(ws, name, root, okf, true).await
    }

    /// Refuse a vault root a NON-root caller may not register: a vault serves
    /// every non-hidden file under its root to the workspace's Viewers (and
    /// accepts text writes there), so the root must not be `/`, `$HOME`, inside
    /// Otto's data dir / a credential dir, or CONTAIN one (S7-01). The path
    /// may not exist yet — it is vetted before anything is created.
    pub fn vet_shared_root(raw: &str) -> Result<PathBuf> {
        let expanded = PathBuf::from(otto_core::paths::expand_tilde(raw.trim()));
        let canon =
            otto_core::secret_paths::canonicalize_prospective(&expanded).ok_or_else(|| {
                Error::Invalid(format!(
                    "vault root must be an absolute path without `..`: {raw}"
                ))
            })?;
        if let Some(why) = otto_core::secret_paths::subtree_root_denial(&canon) {
            return Err(Error::Forbidden(format!(
                "{why}; only the root user can register this vault root"
            )));
        }
        Ok(canon)
    }

    /// [`Self::register`] with the caller's privilege: `unrestricted: false`
    /// (non-root HTTP callers) vets the root with [`Self::vet_shared_root`]
    /// before creating it and again once it is canonical.
    pub async fn register_as(
        self: &Arc<Self>,
        ws: &str,
        name: &str,
        root: Option<String>,
        okf: bool,
        unrestricted: bool,
    ) -> Result<VaultRec> {
        let name = name.trim();
        if name.is_empty() {
            return Err(Error::Invalid("vault name is required".into()));
        }
        let root_path = match root {
            Some(r) if !r.trim().is_empty() => {
                if !unrestricted {
                    Self::vet_shared_root(&r)?;
                }
                let p = PathBuf::from(otto_core::paths::expand_tilde(r.trim()));
                tokio::task::spawn_blocking(move || -> Result<PathBuf> {
                    if p.is_file() {
                        return Err(Error::Invalid(format!("not a directory: {}", p.display())));
                    }
                    if !p.is_dir() {
                        // A path that doesn't exist yet is a request for a fresh
                        // vault there (Obsidian's "create vault" behavior) — never
                        // touches existing data.
                        std::fs::create_dir_all(&p)
                            .map_err(|e| Error::Invalid(format!("create {}: {e}", p.display())))?;
                    }
                    p.canonicalize()
                        .map_err(|e| Error::Invalid(format!("vault root: {e}")))
                })
                .await
                .map_err(|e| Error::Internal(format!("prepare vault root: {e}")))??
            }
            _ => {
                let base = dirs::home_dir()
                    .unwrap_or_else(|| PathBuf::from("/tmp"))
                    .join(".otto")
                    .join("vault")
                    .join(slug(name));
                tokio::task::spawn_blocking(move || -> Result<PathBuf> {
                    std::fs::create_dir_all(&base)
                        .map_err(|e| Error::Internal(format!("create vault dir: {e}")))?;
                    base.canonicalize()
                        .map_err(|e| Error::Invalid(format!("vault root: {e}")))
                })
                .await
                .map_err(|e| Error::Internal(format!("prepare vault root: {e}")))??
            }
        };
        let canon = root_path;
        if !unrestricted {
            // Re-vet the resolved root: a symlink swapped in after the first
            // check must not land the vault on a protected tree.
            Self::vet_shared_root(&canon.to_string_lossy())?;
        }
        let id = self
            .store
            .create_vault(ws, name, &canon.to_string_lossy(), okf)
            .await?;
        self.kick_scan(id);
        self.store.get_vault(id).await
    }

    pub async fn list(&self, ws: &str) -> Result<Vec<VaultRec>> {
        // Vaults are a GLOBAL library (like connections): every workspace sees
        // them all. `ws` stays in the signature for the route shape/RBAC only.
        let _ = ws;
        self.store.list_vaults().await
    }

    /// Vault fetch. Vaults are GLOBAL: `ws` is the caller's workspace (already
    /// role-checked by the route) and no longer restricts which vault an id
    /// may address — `ws_id` on the row is provenance, not a boundary.
    pub async fn get_scoped(&self, ws: &str, id: i64) -> Result<VaultRec> {
        let _ = ws;
        self.store.get_vault_metadata(id).await
    }

    pub async fn patch(
        &self,
        ws: &str,
        id: i64,
        name: Option<&str>,
        okf: Option<bool>,
    ) -> Result<VaultRec> {
        self.get_scoped(ws, id).await?;
        self.store.patch_vault(id, name, okf).await?;
        self.store.get_vault(id).await
    }

    /// Unregister — index rows only; the files on disk are untouched.
    pub async fn unregister(&self, ws: &str, id: i64) -> Result<()> {
        let v = self.get_scoped(ws, id).await?;
        let write = self.write_lock(&v.root_path);
        let _write = write.lock().await;
        let state = self.index_state(id);
        let _publication = state.publication.lock().await;
        self.store.delete_vault(id).await?;
        state.retire();
        self.indexes.lock_ok().remove(&id);
        self.last_scan.lock_ok().remove(&id);
        self.generations.lock_ok().remove(&id);
        self.graph_generations.lock_ok().remove(&id);
        self.graph_cache.lock_ok().remove(&id);
        self.status_counts.lock_ok().remove(&id);
        self.search_index.evict_switcher(id);
        self.stop_watch(id);
        Ok(())
    }

    pub(crate) fn index_state(&self, id: i64) -> Arc<crate::index::IndexState> {
        let state = self.indexes.lock_ok().entry(id).or_default().clone();
        state.touch();
        state
    }

    /// Drop in-memory `VaultIndexes` (plus derived graph & switcher caches) for
    /// vaults idle for at least 30 minutes. Re-hydrates on demand from SQLite
    /// in `<10 ms`.
    pub fn sweep_idle(&self) -> usize {
        self.sweep_idle_with_ttl(std::time::Duration::from_secs(30 * 60))
    }

    pub fn sweep_idle_with_ttl(&self, ttl: std::time::Duration) -> usize {
        let entries: Vec<(i64, Arc<crate::index::IndexState>)> = self
            .indexes
            .lock_ok()
            .iter()
            .map(|(&id, st)| (id, Arc::clone(st)))
            .collect();
        let mut evicted = 0usize;
        for (id, state) in entries {
            if state.try_evict_idle(ttl) {
                evicted += 1;
                let mut gc = self.graph_cache.lock_ok();
                gc.remove(&id);
                if gc.is_empty() {
                    gc.shrink_to_fit();
                }
                self.search_index.evict_switcher(id);
            }
        }
        evicted
    }

    /// Caller owns publication. Ordinary note updates never load global links.
    /// Publish a batch of scanned notes under ONE publication-lock hold and
    /// ONE transaction (F7). Same fencing as the per-note path: paths an API
    /// write touched since `epoch` are skipped. Links resolve against the
    /// pre-batch resolver; any added path sets `links_dirty`, so the scan's
    /// closing reconcile pass re-resolves everything. Returns `true` when the
    /// batch could not be published (index refreshing → scan incomplete).
    async fn index_scan_batch(
        &self,
        id: i64,
        state: &crate::index::IndexState,
        epoch: u64,
        batch: Vec<crate::prepare::PreparedNote>,
    ) -> Result<bool> {
        let _publication = state.publication.lock().await;
        state.check_active()?;
        let mut notes: Vec<_> = batch
            .into_iter()
            .filter(|n| !state.changed_since(&n.row.path, epoch))
            .collect();
        if notes.is_empty() {
            return Ok(false);
        }
        if notes.len() == 1 {
            if state.cache.read_ok().is_none() {
                return Ok(true);
            }
            if let Some(note) = notes.pop() {
                self.index_prepared(id, state, note, false).await?;
            }
            return Ok(false);
        }
        let mut records = Vec::with_capacity(notes.len());
        let mut added_paths = Vec::new();
        let mut graph_changed = false;
        {
            let cached = state.cache.read_ok();
            let Some(index) = cached.as_ref() else {
                return Ok(true);
            };
            for note in &mut notes {
                let old = index.records.get(&note.row.path);
                for link in &mut note.links {
                    link.dst_path = index.resolver.resolve(&note.row.path, &link.raw_target);
                }
                let sig = graph_sig(note);
                if old.is_none() {
                    added_paths.push(note.row.path.clone());
                }
                graph_changed |= old.and_then(|r| r.graph_sig) != Some(sig);
                let mut record = crate::index::IndexRecord::from_prepared(note);
                record.graph_sig = Some(sig);
                records.push(record);
            }
        }
        let added = !added_paths.is_empty();
        if added {
            state.mark_links_added(added_paths);
        }
        // A failed batch transaction rolled back (DB not ahead of the
        // caches): publish note by note instead, so one bad file costs only
        // itself — exactly the pre-batch behaviour, error included.
        if let Err(e) = self
            .store
            .index_notes(id, &notes, self.fts_indexing().await)
            .await
        {
            tracing::debug!(vault = id, error = %e, "vault scan batch failed; retrying per note");
            // `notes` is in preparation-completion order (parallel), so a bad
            // file must not strand the notes that finished after it: publish
            // every note and surface the first error once all were tried.
            let mut first_err = None;
            for note in notes {
                if let Err(e) = self.index_prepared(id, state, note, false).await {
                    first_err.get_or_insert(e);
                }
            }
            if let Some(e) = first_err {
                return Err(e);
            }
            return Ok(false);
        }
        let mut repair = IndexRepair {
            state,
            last_scan: self.last_scan_cell(id),
            graph: self.graph_generation(id),
            complete: false,
        };
        #[cfg(test)]
        Self::pause_publication(state).await;
        {
            let mut cached = state.cache.write_ok();
            let cache = cached.as_mut().expect("publication owns cache");
            for record in records {
                cache.upsert(record);
            }
        }
        self.generation(id).fetch_add(1, Ordering::Relaxed);
        if graph_changed || added {
            self.graph_generation(id).fetch_add(1, Ordering::Relaxed);
        }
        repair.complete = true;
        Ok(false)
    }

    async fn index_prepared(
        &self,
        id: i64,
        state: &crate::index::IndexState,
        mut note: crate::prepare::PreparedNote,
        reconcile_added: bool,
    ) -> Result<bool> {
        state.check_active()?;
        let (added, old_sig, old_tl_sig) = {
            let cached = state.cache.read_ok();
            let index = cached
                .as_ref()
                .ok_or_else(|| Error::Conflict("Vault index is refreshing; retry".into()))?;
            let old = index.records.get(&note.row.path);
            let added = old.is_none();
            let old_sig = old.and_then(|r| r.graph_sig);
            let old_tl_sig = old.and_then(|r| r.tags_links_sig);
            if added && reconcile_added {
                for link in &mut note.links {
                    link.dst_path = index.resolver.resolve_with_overlay(
                        &note.row.path,
                        &note.row.path,
                        &link.raw_target,
                    );
                }
            } else {
                for link in &mut note.links {
                    link.dst_path = index.resolver.resolve(&note.row.path, &link.raw_target);
                }
            }
            (added, old_sig, old_tl_sig)
        };
        let mut incoming = vec![];
        if added && reconcile_added {
            // F9: only a link whose raw target mentions the new file's stem can
            // re-resolve to it (case-folded superset filter in SQL); a stem with
            // characters a link might percent-encode falls back to every row.
            let file = note.row.path.rsplit('/').next().unwrap_or(&note.row.path);
            let stem = file.to_ascii_lowercase();
            let stem = stem.strip_suffix(".md").unwrap_or(&stem);
            let plain = !stem.is_empty()
                && stem
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b));
            let rows = if plain {
                self.store.links_mentioning(id, stem).await?
            } else {
                self.store.all_links_full(id).await?
            };
            let cached = state.cache.read_ok();
            let index = cached
                .as_ref()
                .ok_or_else(|| Error::Conflict("Vault index is refreshing; retry".into()))?;
            for (rowid, source, raw, dst) in rows {
                if source == note.row.path {
                    continue;
                }
                let next = index
                    .resolver
                    .resolve_with_overlay(&note.row.path, &source, &raw);
                if next != dst {
                    incoming.push((rowid, next));
                }
            }
        }
        if added && !reconcile_added {
            state.mark_links_added(std::iter::once(note.row.path.clone()));
        }
        let sig = graph_sig(&note);
        let tl_sig = crate::graph_build::tags_links_sig(&note);
        let rewrite_tags_links = added || old_tl_sig != Some(tl_sig);
        let graph_changed = added || old_sig != Some(sig) || !incoming.is_empty();
        let mut record = crate::index::IndexRecord::from_prepared(&note);
        record.graph_sig = Some(sig);
        record.tags_links_sig = Some(tl_sig);
        let mut repair = IndexRepair {
            state,
            last_scan: self.last_scan_cell(id),
            graph: self.graph_generation(id),
            complete: true,
        };
        self.store
            .index_note_delta(
                id,
                &note,
                &incoming,
                self.fts_indexing().await,
                rewrite_tags_links,
                || repair.complete = false,
            )
            .await?;
        #[cfg(test)]
        Self::pause_publication(state).await;
        state
            .cache
            .write_ok()
            .as_mut()
            .expect("publication owns cache")
            .upsert(record);
        self.generation(id).fetch_add(1, Ordering::Relaxed);
        if graph_changed {
            self.graph_generation(id).fetch_add(1, Ordering::Relaxed);
        }
        repair.complete = true;
        Ok(added)
    }

    #[cfg(test)]
    async fn pause_publication(state: &crate::index::IndexState) {
        let pause = state.publication_pause.lock_ok().take();
        if let Some((started, resume)) = pause {
            let _ = started.send(());
            let _ = resume.await;
        }
    }

    pub(crate) async fn reconcile_links(
        &self,
        id: i64,
        state: &crate::index::IndexState,
    ) -> Result<()> {
        if state.reconcile_full(&self.store, id).await? {
            self.graph_generation(id).fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    }

    pub(crate) async fn reconcile_dirty_links(
        &self,
        id: i64,
        state: &crate::index::IndexState,
    ) -> Result<()> {
        if state.reconcile_dirty(&self.store, id).await? {
            self.graph_generation(id).fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    }

    pub(crate) async fn reconcile_links_delta(
        &self,
        id: i64,
        state: &crate::index::IndexState,
        added: &[String],
        removed: &[String],
    ) -> Result<()> {
        if state
            .reconcile_delta(&self.store, id, added, removed)
            .await?
        {
            self.graph_generation(id).fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    }

    // -- scanning ---------------------------------------------------------------

    fn scan_lock(&self, id: i64) -> Arc<tokio::sync::Mutex<()>> {
        self.scans.lock_ok().entry(id).or_default().clone()
    }

    fn last_scan_cell(&self, id: i64) -> Arc<AtomicI64> {
        self.last_scan.lock_ok().entry(id).or_default().clone()
    }

    pub(crate) fn generation(&self, id: i64) -> Arc<AtomicI64> {
        self.generations
            .lock_ok()
            .entry(id)
            .or_insert_with(|| {
                Arc::new(AtomicI64::new(
                    chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0),
                ))
            })
            .clone()
    }

    pub(crate) fn graph_generation(&self, id: i64) -> Arc<AtomicI64> {
        self.graph_generations
            .lock_ok()
            .entry(id)
            .or_insert_with(|| {
                Arc::new(AtomicI64::new(
                    chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0),
                ))
            })
            .clone()
    }

    pub(crate) fn write_lock(&self, root: &str) -> VaultWriteLock {
        self.writes
            .lock_ok()
            .entry(root.to_string())
            .or_default()
            .clone()
    }

    /// Fire-and-forget scan kick (coalesced). Observed invalidations mark an
    /// active scan to rerun so no change between scan start and finish is lost.
    pub fn kick_scan(self: &Arc<Self>, id: i64) {
        self.kick_scan_inner(id, true);
    }

    /// Join-only scan kick for freshness reads: if a scan is already running,
    /// join it without scheduling a redundant second full-vault pass.
    pub fn kick_scan_join_only(self: &Arc<Self>, id: i64) {
        self.kick_scan_inner(id, false);
    }

    fn kick_scan_inner(self: &Arc<Self>, id: i64, rerun_if_active: bool) {
        {
            let mut pending = self.pending_scans.lock_ok();
            if let Some(rerun) = pending.get_mut(&id) {
                if rerun_if_active {
                    *rerun = true;
                }
                return;
            }
            pending.insert(id, false);
        }
        let eng = self.clone();
        tokio::spawn(async move {
            loop {
                let _ = eng.scan(id).await;
                let rerun = {
                    let mut pending = eng.pending_scans.lock_ok();
                    if pending.get(&id) == Some(&true) {
                        pending.insert(id, false);
                        true
                    } else {
                        pending.remove(&id);
                        false
                    }
                };
                if !rerun {
                    break;
                }
            }
            eng.kick_search_backfill(id);
        });
    }

    /// Ensure freshness before a read: if the last completed scan is older than
    /// the staleness window, kick a background scan (non-blocking).
    /// With a healthy FSEvents watcher (F2) external changes trigger their own
    /// scan, so the window stretches to a 10-minute safety net.
    pub fn ensure_fresh(self: &Arc<Self>, id: i64) {
        self.ensure_watch(id);
        let cell = self.last_scan_cell(id);
        let now = chrono::Utc::now().timestamp();
        let window = self.stale_after(id).unwrap_or(STALE_AFTER_SECS);
        if now - cell.load(Ordering::Relaxed) > window {
            self.kick_scan_join_only(id);
        }
        self.kick_search_backfill(id);
    }

    /// Rescan after a filesystem mutation that has ALREADY succeeded (move to
    /// trash, rename, restore). A scan failure here must not turn the call
    /// into an error: the UI would stay on the old path and later recreate
    /// the moved note there. Log it and retry in the background instead.
    pub(crate) async fn rescan_after_mutation(self: &Arc<Self>, id: i64) {
        if let Err(e) = self.scan(id).await {
            tracing::warn!(vault = id, error = %e, "vault rescan after mutation failed; retrying in background");
            self.kick_scan(id);
        }
    }

    /// Incremental scan (parse changed, drop removed, re-resolve links).
    /// Explicit scans always run after acquiring the lock: an older scan may
    /// have walked a path before our write, even if it completed after it.
    /// Background read kicks are coalesced separately in kick_scan().
    pub async fn scan(&self, id: i64) -> Result<()> {
        let lock = self.scan_lock(id);
        let _guard = lock.lock().await;
        let v = self.store.get_vault(id).await?;
        if v.scan_state != "idle" || v.last_scan_at.is_none() {
            self.index_state(id).mark_links_dirty_full();
        }
        let root = PathBuf::from(&v.root_path);
        if !root.is_dir() {
            self.quiet_scans.lock_ok().remove(&id);
            self.store
                .set_scan_state(
                    id,
                    &format!("error: vault root missing: {}", v.root_path),
                    false,
                )
                .await?;
            return Err(Error::Conflict(format!(
                "vault root missing: {}",
                v.root_path
            )));
        }
        // A quiet vault (row already `idle`) skips the `scanning` write, and
        // its `idle` + `last_scan_at` write too unless the scan changed the
        // index — freshness rescans are mostly no-ops.
        let quiet = self.quiet_scans.lock_ok().contains(&id);
        if !quiet {
            self.store.set_scan_state(id, "scanning", false).await?;
        }
        let gen_before = self.generation(id).load(Ordering::Relaxed);
        let res = self.scan_inner(id, &root).await;
        match &res {
            Ok(()) => {
                let changed = self.generation(id).load(Ordering::Relaxed) != gen_before;
                if !quiet || changed {
                    self.store.set_scan_state(id, "idle", true).await?;
                }
                self.quiet_scans.lock_ok().insert(id);
                self.last_scan_cell(id)
                    .store(chrono::Utc::now().timestamp(), Ordering::Relaxed);
            }
            Err(e) => {
                self.quiet_scans.lock_ok().remove(&id);
                let _ = self
                    .store
                    .set_scan_state(id, &format!("error: {e}"), false)
                    .await;
            }
        }
        res
    }

    async fn scan_inner(&self, id: i64, root: &Path) -> Result<()> {
        // A successful first probe marks missing FTS rows for re-preparation,
        // including unchanged files indexed by a previous fallback-only boot.
        self.fts_ready().await;
        let state = self.index_state(id);
        state.ensure(&self.store, id).await?;
        let epoch = {
            let _publication = state.publication.lock().await;
            state.start_scan()
        };
        struct Finish(Arc<crate::index::IndexState>);
        impl Drop for Finish {
            fn drop(&mut self) {
                self.0.finish_scan();
            }
        }
        let _finish = Finish(state.clone());
        #[cfg(test)]
        self.walks.fetch_add(1, Ordering::Relaxed);
        let root_owned = root.to_path_buf();
        let walk: WalkResult = tokio::task::spawn_blocking(move || scan::walk(&root_owned))
            .await
            .map_err(|e| Error::Internal(format!("walk join: {e}")))?
            .map_err(|e| Error::Internal(format!("walk: {e}")))?;
        #[cfg(test)]
        let walk = self.scan_override.lock_ok().take().unwrap_or(walk);
        #[cfg(test)]
        {
            let pause = self.scan_pause.lock_ok().take();
            if let Some((started, resume)) = pause {
                let _ = started.send(());
                let _ = resume.await;
            }
        }
        let note_sigs = self.store.note_sigs(id).await?;
        let file_sigs = self.store.file_sigs(id).await?;
        let (mut changed_notes, removed_notes) = scan::diff(&walk.notes, &note_sigs);
        let (changed_files, removed_files) = scan::diff(&walk.files, &file_sigs);
        if note_sigs
            .iter()
            .any(|(_, size, _)| *size > MAX_FTS_BYTES as i64)
        {
            let legacy: Vec<String> = sqlx::query_scalar(
                "SELECT path FROM vault_notes WHERE vault_id=? AND size>? AND content_index_status='full'",
            )
            .bind(id)
            .bind(MAX_FTS_BYTES as i64)
            .fetch_all(self.store.pool())
            .await
            .map_err(|e| Error::Internal(e.to_string()))?;
            if !legacy.is_empty() {
                let present: HashSet<_> = walk.notes.iter().map(|e| e.rel.as_str()).collect();
                let mut changed: HashSet<_> = changed_notes.iter().cloned().collect();
                for path in legacy {
                    if present.contains(path.as_str()) && changed.insert(path.clone()) {
                        changed_notes.push(path);
                    }
                }
            }
        }
        let mut incomplete = !walk.complete;
        // Bounded parallel preparation (up to 4 in flight) retains ≤
        // SCAN_BATCH_NOTES / SCAN_BATCH_BYTES and commits each batch in one tx.
        const PREP_CONCURRENCY: usize = 4;
        let mut batch: Vec<crate::prepare::PreparedNote> = Vec::new();
        let mut batch_bytes = 0usize;
        let mut pending = changed_notes.into_iter();
        let mut inflight: tokio::task::JoinSet<(String, Result<crate::prepare::PreparedNote>)> =
            tokio::task::JoinSet::new();
        let spawn_next = |pending: &mut std::vec::IntoIter<String>,
                          inflight: &mut tokio::task::JoinSet<(
            String,
            Result<crate::prepare::PreparedNote>,
        )>| {
            while inflight.len() < PREP_CONCURRENCY {
                let Some(rel) = pending.next() else { break };
                if state.changed_since(&rel, epoch) {
                    continue;
                }
                let prep = self.preparation.clone();
                let full = root.join(&rel);
                inflight.spawn(async move {
                    let res = prep.file(full, rel.clone()).await;
                    (rel, res)
                });
            }
        };
        spawn_next(&mut pending, &mut inflight);
        while let Some(joined) = inflight.join_next().await {
            spawn_next(&mut pending, &mut inflight);
            let Ok((rel, res)) = joined else {
                incomplete = true;
                continue;
            };
            match res {
                Ok(prepared) => {
                    batch_bytes += prepared.body.len();
                    batch.push(prepared);
                    if batch.len() >= SCAN_BATCH_NOTES || batch_bytes >= SCAN_BATCH_BYTES {
                        batch_bytes = 0;
                        incomplete |= self
                            .index_scan_batch(id, &state, epoch, std::mem::take(&mut batch))
                            .await?;
                    }
                }
                Err(Error::Conflict(_)) => incomplete = true,
                Err(e) => {
                    tracing::warn!(vault = id, path = %rel, error = %e, "vault note skipped by scan");
                }
            }
        }
        if !batch.is_empty() {
            incomplete |= self.index_scan_batch(id, &state, epoch, batch).await?;
        }
        let file_sizes: HashMap<_, _> = walk
            .files
            .iter()
            .map(|e| (e.rel.as_str(), (e.size, e.mtime_ns)))
            .collect();
        // Batch-stat changed non-note files in one `spawn_blocking` outside
        // `publication.lock()`, then re-fence `changed_since` under the lock.
        for chunk in changed_files.chunks(SCAN_BATCH_FILES) {
            let candidates: Vec<(String, i64, i64)> = chunk
                .iter()
                .filter(|rel| !state.changed_since(rel, epoch))
                .filter_map(|rel| {
                    file_sizes
                        .get(rel.as_str())
                        .map(|&(size, mtime)| (rel.clone(), size, mtime))
                })
                .collect();
            if candidates.is_empty() {
                continue;
            }
            let root_owned = root.to_path_buf();
            let (mut verified, chunk_incomplete) = tokio::task::spawn_blocking(move || {
                scan::verify_changed_files_batch(&root_owned, candidates)
            })
            .await
            .map_err(|e| Error::Internal(format!("stat files join: {e}")))?;
            incomplete |= chunk_incomplete;
            let _publication = state.publication.lock().await;
            state.check_active()?;
            verified.retain(|(rel, ..)| !state.changed_since(rel, epoch));
            if verified.is_empty() {
                continue;
            }
            let added_files: Vec<String> = state
                .cache
                .read_ok()
                .as_ref()
                .map(|cache| {
                    verified
                        .iter()
                        .filter(|(rel, ..)| !cache.records.contains_key(rel))
                        .map(|(rel, ..)| rel.clone())
                        .collect()
                })
                .unwrap_or_default();
            if !added_files.is_empty() {
                state.mark_links_added(added_files);
            }
            let mut repair = IndexRepair {
                state: &state,
                last_scan: self.last_scan_cell(id),
                graph: self.graph_generation(id),
                complete: false,
            };
            self.store.upsert_files_batch(id, &verified).await?;
            #[cfg(test)]
            Self::pause_publication(&state).await;
            {
                let mut cached = state.cache.write_ok();
                if let Some(cache) = cached.as_mut() {
                    for (rel, ..) in verified {
                        cache.upsert(crate::index::IndexRecord::file(rel));
                    }
                } else {
                    incomplete = true;
                }
            }
            self.generation(id).fetch_add(1, Ordering::Relaxed);
            repair.complete = true;
        }
        // Any enumeration/preparation error suppresses pruning for this scan.
        if !incomplete {
            let filter_protected = !otto_core::secret_paths::protected_set().in_protected_dir(root);
            let removed: Vec<(String, bool)> = removed_notes
                .into_iter()
                .map(|p| (p, true))
                .chain(removed_files.into_iter().map(|p| (p, false)))
                .collect();
            // Batch-verify removals in one `spawn_blocking` outside
            // `publication.lock()`, then re-fence `changed_since` under the lock.
            for chunk in removed.chunks(SCAN_BATCH_FILES) {
                let candidates: Vec<(String, bool)> = chunk
                    .iter()
                    .filter(|(rel, _)| !state.changed_since(rel, epoch))
                    .cloned()
                    .collect();
                if candidates.is_empty() {
                    continue;
                }
                let root_owned = root.to_path_buf();
                let (mut notes, mut files, chunk_incomplete) =
                    tokio::task::spawn_blocking(move || {
                        scan::verify_removed_batch(&root_owned, candidates, filter_protected)
                    })
                    .await
                    .map_err(|e| Error::Internal(format!("stat removed join: {e}")))?;
                incomplete |= chunk_incomplete;
                let _publication = state.publication.lock().await;
                state.check_active()?;
                notes.retain(|rel| !state.changed_since(rel, epoch));
                files.retain(|rel| !state.changed_since(rel, epoch));
                if notes.is_empty() && files.is_empty() {
                    continue;
                }
                state.mark_links_removed(notes.iter().chain(files.iter()).cloned());
                let mut repair = IndexRepair {
                    state: &state,
                    last_scan: self.last_scan_cell(id),
                    graph: self.graph_generation(id),
                    complete: false,
                };
                self.store.remove_notes_batch(id, &notes).await?;
                self.store.remove_files_batch(id, &files).await?;
                #[cfg(test)]
                Self::pause_publication(&state).await;
                if let Some(cache) = state.cache.write_ok().as_mut() {
                    for rel in notes.iter().chain(files.iter()) {
                        cache.remove(rel);
                    }
                }
                self.generation(id).fetch_add(1, Ordering::Relaxed);
                if !notes.is_empty() {
                    self.graph_generation(id).fetch_add(1, Ordering::Relaxed);
                }
                repair.complete = true;
            }
        }
        if state.links_dirty.load(Ordering::Acquire) {
            let _publication = state.publication.lock().await;
            state.check_active()?;
            self.reconcile_dirty_links(id, &state).await?;
            state.clear_links_dirty();
        }
        if incomplete {
            return Err(Error::Conflict(
                "Vault scan incomplete; existing index entries were preserved, retry scan".into(),
            ));
        }
        let directories: HashSet<_> = walk.directories.into_iter().collect();
        let mut indexed_dirs = state.disk_dirs.lock_ok();
        if *indexed_dirs != directories {
            *state.disk_dir_children.lock_ok() = rebuild_disk_dir_children(&directories);
            *indexed_dirs = directories;
            self.generation(id).fetch_add(1, Ordering::Relaxed);
        }
        state.disk_dirs_scanned.store(true, Ordering::Release);
        Ok(())
    }

    /// Targeted reconciliation for watcher-reported file paths: updates only
    /// the affected notes/files instead of walking the entire vault tree.
    /// Returns `Ok(true)` if handled completely, or `Ok(false)` when the caller
    /// should fall back to a full `kick_scan` (e.g. cold cache, conflict, or
    /// incomplete batch).
    pub(crate) async fn reconcile_paths(
        &self,
        id: i64,
        root: &Path,
        changed_notes: Vec<String>,
        changed_files: Vec<(String, i64, i64)>,
        removed_notes: Vec<String>,
        removed_files: Vec<String>,
    ) -> Result<bool> {
        let lock = self.scan_lock(id);
        let _guard = lock.lock().await;
        #[cfg(test)]
        if self.scan_override.lock_ok().is_some() || self.scan_pause.lock_ok().is_some() {
            return Ok(false);
        }
        let state = self.index_state(id);
        if state.cache.read_ok().is_none() || !state.disk_dirs_scanned.load(Ordering::Acquire) {
            return Ok(false);
        }
        self.fts_ready().await;
        let epoch = {
            let _publication = state.publication.lock().await;
            state.start_scan()
        };
        struct Finish(Arc<crate::index::IndexState>);
        impl Drop for Finish {
            fn drop(&mut self) {
                self.0.finish_scan();
            }
        }
        let _finish = Finish(state.clone());
        let gen_before = self.generation(id).load(Ordering::Relaxed);
        let mut incomplete = false;

        // 1. Prepare and index changed notes (bounded parallel + batching).
        const PREP_CONCURRENCY: usize = 4;
        let mut batch: Vec<crate::prepare::PreparedNote> = Vec::new();
        let mut batch_bytes = 0usize;
        let mut pending = changed_notes.into_iter();
        let mut inflight: tokio::task::JoinSet<(String, Result<crate::prepare::PreparedNote>)> =
            tokio::task::JoinSet::new();
        let spawn_next = |pending: &mut std::vec::IntoIter<String>,
                          inflight: &mut tokio::task::JoinSet<(
            String,
            Result<crate::prepare::PreparedNote>,
        )>| {
            while inflight.len() < PREP_CONCURRENCY {
                let Some(rel) = pending.next() else { break };
                if state.changed_since(&rel, epoch) {
                    continue;
                }
                let prep = self.preparation.clone();
                let full = root.join(&rel);
                inflight.spawn(async move {
                    let res = prep.file(full, rel.clone()).await;
                    (rel, res)
                });
            }
        };
        spawn_next(&mut pending, &mut inflight);
        while let Some(joined) = inflight.join_next().await {
            spawn_next(&mut pending, &mut inflight);
            let Ok((rel, res)) = joined else {
                incomplete = true;
                continue;
            };
            match res {
                Ok(prepared) => {
                    batch_bytes += prepared.body.len();
                    batch.push(prepared);
                    if batch.len() >= SCAN_BATCH_NOTES || batch_bytes >= SCAN_BATCH_BYTES {
                        batch_bytes = 0;
                        incomplete |= self
                            .index_scan_batch(id, &state, epoch, std::mem::take(&mut batch))
                            .await?;
                    }
                }
                Err(Error::Conflict(_)) => incomplete = true,
                Err(e) => {
                    tracing::warn!(vault = id, path = %rel, error = %e, "vault note skipped by targeted reconcile");
                }
            }
        }
        if !batch.is_empty() {
            incomplete |= self.index_scan_batch(id, &state, epoch, batch).await?;
        }

        // 2. Verify and upsert changed non-note files.
        if !changed_files.is_empty() {
            let candidates: Vec<(String, i64, i64)> = changed_files
                .into_iter()
                .filter(|(rel, ..)| !state.changed_since(rel, epoch))
                .collect();
            if !candidates.is_empty() {
                let root_owned = root.to_path_buf();
                let (mut verified, chunk_incomplete) = tokio::task::spawn_blocking(move || {
                    scan::verify_changed_files_batch(&root_owned, candidates)
                })
                .await
                .map_err(|e| Error::Internal(format!("stat files join: {e}")))?;
                incomplete |= chunk_incomplete;
                let _publication = state.publication.lock().await;
                state.check_active()?;
                verified.retain(|(rel, ..)| !state.changed_since(rel, epoch));
                if !verified.is_empty() {
                    let added_files: Vec<String> = state
                        .cache
                        .read_ok()
                        .as_ref()
                        .map(|cache| {
                            verified
                                .iter()
                                .filter(|(rel, ..)| !cache.records.contains_key(rel))
                                .map(|(rel, ..)| rel.clone())
                                .collect()
                        })
                        .unwrap_or_default();
                    if !added_files.is_empty() {
                        state.mark_links_added(added_files);
                    }
                    let mut repair = IndexRepair {
                        state: &state,
                        last_scan: self.last_scan_cell(id),
                        graph: self.graph_generation(id),
                        complete: false,
                    };
                    self.store.upsert_files_batch(id, &verified).await?;
                    {
                        let mut cached = state.cache.write_ok();
                        if let Some(cache) = cached.as_mut() {
                            for (rel, ..) in verified {
                                cache.upsert(crate::index::IndexRecord::file(rel));
                            }
                        } else {
                            incomplete = true;
                        }
                    }
                    self.generation(id).fetch_add(1, Ordering::Relaxed);
                    repair.complete = true;
                }
            }
        }

        // 3. Verify and prune removed notes & files.
        if !incomplete && (!removed_notes.is_empty() || !removed_files.is_empty()) {
            let filter_protected = !otto_core::secret_paths::protected_set().in_protected_dir(root);
            let candidates: Vec<(String, bool)> = removed_notes
                .into_iter()
                .map(|p| (p, true))
                .chain(removed_files.into_iter().map(|p| (p, false)))
                .filter(|(rel, _)| !state.changed_since(rel, epoch))
                .collect();
            if !candidates.is_empty() {
                let root_owned = root.to_path_buf();
                let (mut notes, mut files, chunk_incomplete) =
                    tokio::task::spawn_blocking(move || {
                        scan::verify_removed_batch(&root_owned, candidates, filter_protected)
                    })
                    .await
                    .map_err(|e| Error::Internal(format!("stat removed join: {e}")))?;
                incomplete |= chunk_incomplete;
                let _publication = state.publication.lock().await;
                state.check_active()?;
                notes.retain(|rel| !state.changed_since(rel, epoch));
                files.retain(|rel| !state.changed_since(rel, epoch));
                if !notes.is_empty() || !files.is_empty() {
                    state.mark_links_removed(notes.iter().chain(files.iter()).cloned());
                    let mut repair = IndexRepair {
                        state: &state,
                        last_scan: self.last_scan_cell(id),
                        graph: self.graph_generation(id),
                        complete: false,
                    };
                    self.store.remove_notes_batch(id, &notes).await?;
                    self.store.remove_files_batch(id, &files).await?;
                    if let Some(cache) = state.cache.write_ok().as_mut() {
                        for rel in notes.iter().chain(files.iter()) {
                            cache.remove(rel);
                        }
                    }
                    self.generation(id).fetch_add(1, Ordering::Relaxed);
                    if !notes.is_empty() {
                        self.graph_generation(id).fetch_add(1, Ordering::Relaxed);
                    }
                    repair.complete = true;
                }
            }
        }

        if state.links_dirty.load(Ordering::Acquire) {
            let _publication = state.publication.lock().await;
            state.check_active()?;
            self.reconcile_dirty_links(id, &state).await?;
            state.clear_links_dirty();
        }

        if incomplete {
            return Ok(false);
        }
        let changed = self.generation(id).load(Ordering::Relaxed) != gen_before;
        if changed {
            self.store.set_scan_state(id, "idle", true).await?;
        }
        self.last_scan_cell(id)
            .store(chrono::Utc::now().timestamp(), Ordering::Relaxed);
        Ok(true)
    }

    pub async fn status(self: &Arc<Self>, ws: &str, id: i64) -> Result<VaultStatus> {
        let v = self.get_scoped(ws, id).await?;
        let v_root = v.root_path.clone();
        self.ensure_fresh(id);
        let key = (
            self.generation(id).load(Ordering::Relaxed),
            self.graph_generation(id).load(Ordering::Relaxed),
        );
        let cached = self
            .status_counts
            .lock_ok()
            .get(&id)
            .filter(|(k, _)| *k == key)
            .map(|(_, c)| *c);
        let (mut status, counts) = self.store.status_with_metadata(v, cached).await?;
        if cached.is_none() {
            self.status_counts.lock_ok().insert(id, (key, counts));
        }
        status.generation = Some(key.0.to_string());
        status.graph_generation = Some(key.1.to_string());
        status.tracked_recovery = Self::tracked_recovery_dirs(&v_root).await;
        status.search_index = self.search_index_status(id).await;
        Ok(status)
    }

    // -- path safety -------------------------------------------------------------

    /// Validate a client-supplied vault-relative path: no absolutes, no `..`,
    /// no backslashes, no NUL, not into `.trash`/hidden dirs.
    pub(crate) fn check_rel(path: &str) -> Result<String> {
        let p = path.trim().trim_start_matches("./");
        if p.is_empty() {
            return Err(Error::Invalid("empty path".into()));
        }
        if p.starts_with('/') || p.contains('\\') || p.contains('\0') || p.len() > 1024 {
            return Err(Error::Invalid(format!("invalid path: {path}")));
        }
        for seg in p.split('/') {
            if seg == ".." || seg == "." || seg.is_empty() {
                return Err(Error::Invalid(format!("invalid path: {path}")));
            }
            if seg.starts_with('.') {
                return Err(Error::Invalid(format!(
                    "hidden segments are not allowed: {path}"
                )));
            }
        }
        Ok(p.to_string())
    }

    /// Absolute path of `rel` inside the vault, symlink-escape-guarded: the
    /// canonicalized parent must stay under the canonicalized root.
    pub(crate) fn abs_guarded(root: &str, rel: &str) -> Result<PathBuf> {
        let rootc = Path::new(root)
            .canonicalize()
            .map_err(|e| Error::Conflict(format!("vault root missing: {e}")))?;
        let target = rootc.join(rel);
        let mut existing = target.parent().unwrap_or(&rootc);
        while !existing.exists() && existing != rootc {
            existing = existing.parent().unwrap_or(&rootc);
        }
        if let Ok(pc) = existing.canonicalize() {
            if !pc.starts_with(&rootc) {
                return Err(Error::Forbidden("path escapes the vault".into()));
            }
        }
        Self::refuse_protected(&rootc, &target)?;
        Ok(target)
    }

    /// Fully canonicalized path of an EXISTING `rel` for reads that follow the
    /// path (asset streaming, backlink context). `abs_guarded` only vets the
    /// parent, so a final-component symlink (`logo.png -> ~/.ssh/id_rsa`)
    /// escaped the vault; here the resolved target itself must stay inside.
    pub(crate) fn abs_confined(root: &str, rel: &str) -> Result<PathBuf> {
        let rootc = Path::new(root)
            .canonicalize()
            .map_err(|e| Error::Conflict(format!("vault root missing: {e}")))?;
        Self::abs_confined_root(&rootc, rel)
    }

    /// [`Self::abs_confined`] when the caller already canonicalized `rootc`
    /// once across a batch of paths.
    fn abs_confined_root(rootc: &Path, rel: &str) -> Result<PathBuf> {
        let resolved = rootc
            .join(rel)
            .canonicalize()
            .map_err(|_| Error::NotFound(rel.to_string()))?;
        if !resolved.starts_with(rootc) {
            return Err(Error::Forbidden("path escapes the vault".into()));
        }
        Self::refuse_protected(rootc, &resolved)?;
        Ok(resolved)
    }

    /// Every canonical note/asset path a vault reads or writes: never a
    /// key-like file name, and never inside Otto's data dir / a credential dir
    /// unless the vault ROOT itself was (deliberately, by root) placed there.
    /// Covers vaults registered before roots were vetted (S7-01) — a legacy
    /// `~` vault can't stream `Library/Application Support/Otto/otto.db`.
    ///
    /// A path that CONTAINS a protected dir is refused too (S7-303): on a
    /// legacy vault rooted at `~/Library`, renaming or trashing
    /// `Application Support` would carry the live data dir along.
    fn refuse_protected(rootc: &Path, path: &Path) -> Result<()> {
        use otto_core::secret_paths as sp;
        let set = sp::protected_set();
        if set.in_protected_dir(rootc) {
            // Root deliberately placed a vault there: only key-like names.
            return if sp::is_denied_file(path) {
                Err(Error::Forbidden(
                    "path holds credentials or Otto's own state".into(),
                ))
            } else {
                Ok(())
            };
        }
        if sp::is_denied_file(path) || set.in_protected_dir(path) {
            return Err(Error::Forbidden(
                "path holds credentials or Otto's own state".into(),
            ));
        }
        if let Some(p) = set.contained_in(path) {
            return Err(Error::Forbidden(format!(
                "path contains {}, which holds credentials or Otto's own state",
                p.display()
            )));
        }
        Ok(())
    }

    /// Open (and create where absent) every parent component relative to a held
    /// vault directory capability. `NOFOLLOW` on each hop prevents a concurrent
    /// symlink swap from redirecting later reads or the final rename.
    pub(crate) fn text_parent(root: &str, rel: &str) -> Result<(OwnedFd, String)> {
        let mut parts = rel.split('/').peekable();
        let mut parent = rustix::fs::open(
            root,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|e| Error::Conflict(format!("open vault root: {e}")))?;
        let dir_mode = Mode::RWXU | Mode::RGRP | Mode::XGRP | Mode::ROTH | Mode::XOTH;
        while let Some(part) = parts.next() {
            if part.is_empty() || part == "." || part == ".." || part.contains('\0') {
                return Err(Error::Forbidden(format!("invalid path segment: {rel}")));
            }
            if parts.peek().is_none() {
                return Ok((parent, part.to_string()));
            }
            let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let next = match rustix::fs::openat(&parent, part, flags, Mode::empty()) {
                Ok(fd) => fd,
                Err(Errno::NOENT) => {
                    match rustix::fs::mkdirat(&parent, part, dir_mode) {
                        Ok(()) | Err(Errno::EXIST) => {}
                        Err(e) => {
                            return Err(Error::Internal(format!(
                                "create text artifact directory {part}: {e}"
                            )))
                        }
                    }
                    rustix::fs::openat(&parent, part, flags, Mode::empty()).map_err(|e| {
                        if matches!(e, Errno::LOOP | Errno::NOTDIR) {
                            Error::Forbidden("path escapes the vault".into())
                        } else {
                            Error::Internal(format!("open text artifact directory {part}: {e}"))
                        }
                    })?
                }
                Err(Errno::LOOP | Errno::NOTDIR) => {
                    return Err(Error::Forbidden("path escapes the vault".into()))
                }
                Err(e) => {
                    return Err(Error::Internal(format!(
                        "open text artifact directory {part}: {e}"
                    )))
                }
            };
            parent = next;
        }
        Err(Error::Invalid(format!("invalid path: {rel}")))
    }

    fn text_file_bytes_sync(parent: &OwnedFd, name: &str) -> Result<Option<Vec<u8>>> {
        use std::io::Read as _;
        match rustix::fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) if FileType::from_raw_mode(stat.st_mode).is_symlink() => {
                return Err(Error::Forbidden(
                    "text artifact target must not be a symlink".into(),
                ))
            }
            Ok(_) => {}
            Err(Errno::NOENT) => return Ok(None),
            Err(e) => {
                return Err(Error::Internal(format!(
                    "inspect text artifact {name}: {e}"
                )))
            }
        }
        let fd = match rustix::fs::openat(
            parent,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(fd) => fd,
            Err(Errno::NOENT) => return Ok(None),
            Err(Errno::LOOP) => {
                return Err(Error::Forbidden(
                    "text artifact target must not be a symlink".into(),
                ))
            }
            Err(e) => return Err(Error::Internal(format!("open text artifact {name}: {e}"))),
        };
        let mut file = std::fs::File::from(fd);
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .map_err(|e| Error::Internal(format!("read text artifact {name}: {e}")))?;
        Ok(Some(bytes))
    }

    pub(crate) async fn text_file_bytes(parent: &OwnedFd, name: &str) -> Result<Option<Vec<u8>>> {
        let parent_dup = parent
            .try_clone()
            .map_err(|e| Error::Internal(format!("dup parent dir fd: {e}")))?;
        let name_owned = name.to_string();
        tokio::task::spawn_blocking(move || Self::text_file_bytes_sync(&parent_dup, &name_owned))
            .await
            .map_err(|e| Error::Internal(format!("read text artifact task: {e}")))?
    }

    /// Write a unique same-directory temp and rename it relative to the held
    /// parent capability. Parent path replacement cannot redirect either step.
    pub(crate) async fn atomic_replace_at(
        parent: &OwnedFd,
        name: &str,
        bytes: &[u8],
    ) -> Result<()> {
        Self::atomic_replace_guarded(parent, name, bytes, None).await
    }

    /// [`Self::atomic_replace_at`] that refuses to replace a file someone
    /// else changed: `unchanged` holds the bytes the caller's conflict check
    /// passed on (`None` = the file was absent). The temp is written and
    /// flushed FIRST, then the target is re-read and compared immediately
    /// before the rename, so an external editor's save during the history
    /// snapshot and temp write is never overwritten. An absent target is
    /// created with `NOREPLACE`, closing that window completely. A mismatch is
    /// the ordinary "changed on disk" conflict; the editor's bytes stay on disk.
    pub(crate) async fn atomic_replace_if_unchanged(
        parent: &OwnedFd,
        name: &str,
        bytes: &[u8],
        unchanged: Option<&[u8]>,
        what: &str,
    ) -> Result<()> {
        Self::atomic_replace_guarded(parent, name, bytes, Some((unchanged, what))).await
    }

    /// The target as it is right before a guarded rename, read through the
    /// held parent fd: `NOFOLLOW` (a swapped-in symlink is refused) and
    /// `NONBLOCK` (a FIFO put in its place cannot park the save), and only a
    /// regular file's bytes are read (checked by `fstat` on the opened fd).
    fn recheck_target_sync(parent: &OwnedFd, name: &str) -> Result<Recheck> {
        use std::io::Read as _;
        let fd = match rustix::fs::openat(
            parent,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(fd) => fd,
            Err(Errno::NOENT) => return Ok(Recheck::Absent),
            Err(Errno::LOOP) => {
                return Err(Error::Forbidden(
                    "text artifact target must not be a symlink".into(),
                ))
            }
            // ENXIO: a socket or a write-only FIFO end — not a regular file.
            Err(Errno::NXIO | Errno::OPNOTSUPP) => return Ok(Recheck::Special),
            Err(e) => {
                return Err(Error::Internal(format!(
                    "recheck text artifact {name}: {e}"
                )))
            }
        };
        let stat = rustix::fs::fstat(&fd)
            .map_err(|e| Error::Internal(format!("recheck text artifact {name}: {e}")))?;
        if !FileType::from_raw_mode(stat.st_mode).is_file() {
            return Ok(Recheck::Special);
        }
        let mut file = std::fs::File::from(fd);
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .map_err(|e| Error::Internal(format!("recheck text artifact {name}: {e}")))?;
        Ok(Recheck::Regular(bytes))
    }

    /// Offload the entire temp-write + `sync_all` + guarded recheck +
    /// `renameat` + APFS directory `fsync` sequence into a single blocking task
    /// so directory `fsync` never stalls a Tokio worker thread.
    async fn atomic_replace_guarded(
        parent: &OwnedFd,
        name: &str,
        bytes: &[u8],
        guard: Option<(Option<&[u8]>, &str)>,
    ) -> Result<()> {
        let parent_dup = parent
            .try_clone()
            .map_err(|e| Error::Internal(format!("dup parent dir fd: {e}")))?;
        let name_owned = name.to_string();
        let bytes_owned = bytes.to_vec();
        let guard_owned = guard.map(|(exp, what)| (exp.map(|b| b.to_vec()), what.to_string()));
        tokio::task::spawn_blocking(move || {
            Self::atomic_replace_guarded_sync(&parent_dup, &name_owned, &bytes_owned, guard_owned)
        })
        .await
        .map_err(|e| Error::Internal(format!("replace text artifact task: {e}")))?
    }

    fn atomic_replace_guarded_sync(
        parent: &OwnedFd,
        name: &str,
        bytes: &[u8],
        guard: Option<(Option<Vec<u8>>, String)>,
    ) -> Result<()> {
        use std::io::Write as _;
        let temp = format!(".{name}.otto-tmp-{}", otto_core::new_id());
        let mode = rustix::fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)
            .map(|stat| Mode::from_bits_truncate(stat.st_mode & 0o777))
            .unwrap_or(Mode::RUSR | Mode::WUSR);
        let fd = rustix::fs::openat(
            parent,
            temp.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            mode,
        )
        .map_err(|e| Error::Internal(format!("create text artifact temp {temp}: {e}")))?;
        let write = (|| -> Result<()> {
            let mut file = std::fs::File::from(fd);
            file.write_all(bytes)
                .map_err(|e| Error::Internal(format!("write text artifact temp {temp}: {e}")))?;
            file.sync_all()
                .map_err(|e| Error::Internal(format!("flush text artifact temp {temp}: {e}")))?;
            drop(file);
            match &guard {
                None => rustix::fs::renameat(parent, temp.as_str(), parent, name)
                    .map_err(|e| Error::Internal(format!("replace text artifact {name}: {e}")))?,
                Some((expected, what)) => {
                    #[cfg(test)]
                    {
                        // Taken out first: no lock is held while the hook runs.
                        let hook = {
                            let mut hooks = SAVE_RACE_HOOKS.lock_ok();
                            let at = hooks.iter().position(|(n, _)| n == name);
                            at.map(|i| hooks.remove(i).1)
                        };
                        if let Some(hook) = hook {
                            hook();
                        }
                    }
                    match Self::recheck_target_sync(parent, name)? {
                        Recheck::Absent if expected.is_some() => {
                            return Err(Error::Conflict(format!(
                                "{what} changed on disk (removed meanwhile)"
                            )))
                        }
                        // A FIFO/socket/device holds no readable content to
                        // lose (and reading it again would block): only an
                        // existing-target replace may proceed over it.
                        Recheck::Special if expected.is_none() => {
                            return Err(Error::Conflict(format!(
                                "{what} changed on disk (created meanwhile)"
                            )))
                        }
                        Recheck::Regular(now) if expected.as_deref() != Some(now.as_slice()) => {
                            return Err(Error::Conflict(format!(
                                "{what} changed on disk (hash {})",
                                hex_sha256(&now)
                            )))
                        }
                        _ => {}
                    }
                    if expected.is_none() {
                        rustix::fs::renameat_with(
                            parent,
                            temp.as_str(),
                            parent,
                            name,
                            rustix::fs::RenameFlags::NOREPLACE,
                        )
                        .map_err(|e| match e {
                            Errno::EXIST => Error::Conflict(format!(
                                "{what} changed on disk (created meanwhile)"
                            )),
                            e => Error::Internal(format!("create text artifact {name}: {e}")),
                        })?;
                    } else {
                        rustix::fs::renameat(parent, temp.as_str(), parent, name).map_err(|e| {
                            Error::Internal(format!("replace text artifact {name}: {e}"))
                        })?;
                    }
                }
            }
            rustix::fs::fsync(parent)
                .map_err(|e| Error::Internal(format!("flush text artifact directory: {e}")))
        })();
        if write.is_err() {
            let _ = rustix::fs::unlinkat(parent, temp.as_str(), AtFlags::empty());
        }
        write
    }

    // -- notes ---------------------------------------------------------------------

    pub async fn dir(self: &Arc<Self>, ws: &str, id: i64, path: &str) -> Result<DirListing> {
        let v = self.get_scoped(ws, id).await?;
        self.ensure_fresh(id);
        let rel = if path.trim().is_empty() {
            String::new()
        } else {
            Self::check_rel(path)?
        };
        let state = self.index_state(id);
        state.ensure(&self.store, id).await?;
        let mut entries = state
            .cache
            .read_ok()
            .as_ref()
            .ok_or_else(|| Error::Conflict("Vault index is refreshing; retry".into()))?
            .dir_unsorted(&rel);
        // Files use the warm metadata index; physical directories must also
        // exist without any indexed descendants. When the FSEvents watcher is
        // healthy and a complete scan has populated `disk_dirs`, derive direct
        // child folders in memory; otherwise read just this one level off-runtime.
        let dirs =
            if self.stale_after(id).is_some() && state.disk_dirs_scanned.load(Ordering::Acquire) {
                state
                    .disk_dir_children
                    .lock_ok()
                    .get(&rel)
                    .cloned()
                    .unwrap_or_default()
            } else {
                let root = PathBuf::from(v.root_path);
                let directory = rel.clone();
                tokio::task::spawn_blocking(move || scan::child_directories(&root, &directory))
                    .await
                    .map_err(|e| Error::Internal(format!("directory listing task: {e}")))?
                    .map_err(|e| Error::Internal(format!("list vault directories: {e}")))?
            };
        let counts: HashMap<_, _> = entries
            .iter()
            .filter(|e| e.kind == "dir")
            .map(|e| (e.path.clone(), e.children))
            .collect();
        entries.retain(|e| e.kind != "dir");
        for path in dirs {
            entries.push(DirEntry {
                name: path.rsplit('/').next().unwrap_or(&path).into(),
                children: counts.get(&path).copied().unwrap_or(0),
                path,
                kind: "dir".into(),
                title: None,
                okf_type: None,
                reserved: false,
            });
        }
        entries.sort_by_cached_key(|e| (e.kind != "dir", !e.reserved, e.name.to_lowercase()));
        Ok(DirListing { path: rel, entries })
    }

    pub async fn note(self: &Arc<Self>, ws: &str, id: i64, path: &str) -> Result<NoteFull> {
        let v = self.get_scoped(ws, id).await?;
        self.ensure_fresh(id);
        let rel = Self::check_rel(path)?;
        let root_path = v.root_path;
        let rel_io = rel.clone();
        let bytes = tokio::task::spawn_blocking(move || -> Result<Vec<u8>> {
            let abs = Self::abs_guarded(&root_path, &rel_io)?;
            if !abs.exists() {
                return Err(Error::NotFound(format!("note {rel_io}")));
            }
            let (parent, name) = Self::text_parent(&root_path, &rel_io)?;
            Self::text_file_bytes_sync(&parent, &name)?
                .ok_or_else(|| Error::NotFound(format!("note {rel_io}")))
        })
        .await
        .map_err(|e| Error::Internal(format!("note read task: {e}")))??;
        let raw =
            String::from_utf8(bytes).map_err(|_| Error::Invalid("note is not UTF-8".into()))?;
        // Metadata and hash describe these exact response bytes, even if an
        // external scan has not indexed them yet. Parsing uses the same limit.
        let (mut prepared, raw) = self.preparation.text_for_read(rel.clone(), raw).await?;
        let state = self.index_state(id);
        state.ensure(&self.store, id).await?;
        {
            let cache = state.cache.read_ok();
            let index = cache
                .as_ref()
                .ok_or_else(|| Error::Conflict("Vault index is refreshing; retry".into()))?;
            if index.records.contains_key(&rel) {
                for link in &mut prepared.links {
                    link.dst_path = index.resolver.resolve(&rel, &link.raw_target);
                }
            } else {
                for link in &mut prepared.links {
                    link.dst_path =
                        index
                            .resolver
                            .resolve_with_overlay(&rel, &rel, &link.raw_target);
                }
            }
        }
        Ok(NoteFull {
            meta: prepared.meta(),
            raw,
            outgoing: prepared.links,
        })
    }

    pub async fn write_note(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        path: &str,
        content: &str,
        if_hash: Option<&str>,
    ) -> Result<NoteMeta> {
        self.write_note_opts(ws, id, path, content, if_hash, false)
            .await
    }

    /// [`Self::write_note`] with `autosave`: an editor autosave, whose history
    /// revision may coalesce with the same note's open one (F1). Agent writes,
    /// restores, renames and deletes always pass `false` → their own revision.
    pub async fn write_note_opts(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        path: &str,
        content: &str,
        if_hash: Option<&str>,
        autosave: bool,
    ) -> Result<NoteMeta> {
        let v = self.get_scoped(ws, id).await?;
        let rel = Self::check_rel(path)?;
        if !ends_with_md_ci(&rel) {
            return Err(Error::Invalid("notes must end in .md".into()));
        }
        // Protected-path rule shared with read/rename/delete/restore.
        Self::abs_guarded(&v.root_path, &rel)?;
        let lock = self.write_lock(&v.root_path);
        let _guard = lock.lock().await;
        let state = self.index_state(id);
        state.ensure(&self.store, id).await?;
        let mut prepared = self
            .preparation
            .bytes(rel.clone(), content.as_bytes(), 0)
            .await?;
        let _publication = state.publication.lock().await;
        if state.cache.read_ok().is_none() {
            return Err(Error::Conflict(
                "Vault index is refreshing; retry save".into(),
            ));
        }
        let (parent, name) = Self::text_parent(&v.root_path, &rel)?;
        let before = Self::text_file_bytes(&parent, &name).await?;
        if let Some(expected) = if_hash {
            let current = before.as_deref().map(hex_sha256).unwrap_or_default();
            if current != expected {
                return Err(Error::Conflict(format!(
                    "note changed on disk (hash {current})"
                )));
            }
        }
        let revision = Self::prepare_revision(
            &v.root_path,
            &rel,
            before.as_deref(),
            content.as_bytes(),
            "note write",
            autosave,
        )
        .await?;
        state.mutated(&[&rel]);
        let mut repair = IndexRepair {
            state: &state,
            last_scan: self.last_scan_cell(id),
            graph: self.graph_generation(id),
            complete: false,
        };
        if if_hash.is_some() {
            Self::atomic_replace_if_unchanged(
                &parent,
                &name,
                content.as_bytes(),
                before.as_deref(),
                "note",
            )
            .await?;
        } else {
            Self::atomic_replace_at(&parent, &name, content.as_bytes()).await?;
        }
        Self::commit_revision(&v.root_path, revision).await?;
        let written = rustix::fs::statat(&parent, name.as_str(), AtFlags::SYMLINK_NOFOLLOW)
            .map_err(|e| Error::Internal(format!("written note metadata: {e}")))?;
        prepared.row.mtime_ns = stat_mtime_ns(&written);
        let meta = prepared.meta();
        self.index_prepared(id, &state, prepared, true).await?;
        repair.complete = true;
        Ok(meta)
    }

    /// Write a guarded, UTF-8 documentation artifact that is not a Markdown
    /// note. This keeps OpenAPI/D2/JSON deliverables inside the same traversal,
    /// symlink, optimistic-concurrency, size, and rescan boundary as notes.
    pub async fn write_text_file(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        path: &str,
        content: &str,
        if_hash: Option<&str>,
    ) -> Result<VaultTextFile> {
        let v = self.get_scoped(ws, id).await?;
        let rel = Self::check_rel(path)?;
        let ext = std::path::Path::new(&rel)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !matches!(
            ext.as_str(),
            "yaml" | "yml" | "json" | "d2" | "mmd" | "txt" | "csv"
        ) {
            return Err(Error::UnsupportedMedia(format!(
                "text artifacts must end in .yaml, .yml, .json, .d2, .mmd, .txt, or .csv (got {path})"
            )));
        }
        Self::abs_guarded(&v.root_path, &rel)?;
        let bytes = content.as_bytes();
        if bytes.len() as u64 > MAX_FTS_BYTES {
            return Err(Error::PayloadTooLarge(format!(
                "text artifact is {} bytes; maximum is {MAX_FTS_BYTES}",
                bytes.len()
            )));
        }
        let lock = self.write_lock(&v.root_path);
        let _guard = lock.lock().await;
        let state = self.index_state(id);
        state.ensure(&self.store, id).await?;
        let _publication = state.publication.lock().await;
        let added = !state
            .cache
            .read_ok()
            .as_ref()
            .ok_or_else(|| Error::Conflict("Vault index is refreshing; retry".into()))?
            .records
            .contains_key(&rel);
        let (parent, name) = Self::text_parent(&v.root_path, &rel)?;
        let before = Self::text_file_bytes(&parent, &name).await?;
        if let Some(expected) = if_hash {
            let current = before.as_deref().map(hex_sha256).unwrap_or_default();
            if current != expected {
                return Err(Error::Conflict(format!(
                    "text artifact changed on disk (hash {current})"
                )));
            }
        } else if rustix::fs::statat(&parent, name.as_str(), AtFlags::SYMLINK_NOFOLLOW)
            .is_ok_and(|stat| FileType::from_raw_mode(stat.st_mode).is_symlink())
        {
            return Err(Error::Forbidden(
                "text artifact target must not be a symlink".into(),
            ));
        }
        let revision = Self::prepare_revision(
            &v.root_path,
            &rel,
            before.as_deref(),
            bytes,
            "artifact write",
            false,
        )
        .await?;
        state.mutated(&[&rel]);
        let mut repair = IndexRepair {
            state: &state,
            last_scan: self.last_scan_cell(id),
            graph: self.graph_generation(id),
            complete: false,
        };
        if if_hash.is_some() {
            Self::atomic_replace_if_unchanged(
                &parent,
                &name,
                bytes,
                before.as_deref(),
                "text artifact",
            )
            .await?;
        } else {
            Self::atomic_replace_at(&parent, &name, bytes).await?;
        }
        Self::commit_revision(&v.root_path, revision).await?;
        let written = rustix::fs::statat(&parent, name.as_str(), AtFlags::SYMLINK_NOFOLLOW)
            .map_err(|e| Error::Internal(format!("written artifact metadata: {e}")))?;
        self.store
            .upsert_file(id, &rel, written.st_size, stat_mtime_ns(&written))
            .await?;
        state
            .cache
            .write_ok()
            .as_mut()
            .expect("publication owns cache")
            .upsert(crate::index::IndexRecord::file(rel.clone()));
        if added {
            self.reconcile_links_delta(id, &state, std::slice::from_ref(&rel), &[])
                .await?;
        }
        self.generation(id).fetch_add(1, Ordering::Relaxed);
        repair.complete = true;
        Ok(VaultTextFile {
            path: rel,
            size: bytes.len() as i64,
            hash: hex_sha256(bytes),
        })
    }

    /// Soft delete → `<vault>/.trash/<path>` (never destroys user files).
    pub async fn delete_note(self: &Arc<Self>, ws: &str, id: i64, path: &str) -> Result<()> {
        let v = self.get_scoped(ws, id).await?;
        let lock = self.write_lock(&v.root_path);
        let _guard = lock.lock().await;
        let rel = Self::check_rel(path)?;
        let state = self.index_state(id);
        state.ensure(&self.store, id).await?;
        let publication = state.publication.lock().await;
        state.mutated(&[&rel]);
        let abs = Self::abs_guarded(&v.root_path, &rel)?;
        if !abs.exists() {
            return Err(Error::NotFound(format!("note {rel}")));
        }
        // Never put a later deletion inside an earlier trashed folder:
        // restoring that folder would silently take both manifest entries.
        let entry_id = otto_core::new_id().to_string();
        let top = rel.split('/').next().unwrap_or(&rel);
        let stored_path = if Path::new(&v.root_path)
            .join(".trash")
            .join(top)
            .symlink_metadata()
            .is_ok()
        {
            let leaf = rel.rsplit('/').next().unwrap_or(&rel);
            let name = format!("{leaf}-{entry_id}");
            if name.len() <= 255 {
                name
            } else {
                entry_id.clone()
            }
        } else {
            rel.clone()
        };
        // Write the manifest before moving: a crash after the move still leaves
        // the original destination and deletion timestamp recoverable.
        let entry = VaultTrashEntry {
            id: entry_id,
            original_path: rel.clone(),
            stored_path,
            deleted_at: chrono::Utc::now().to_rfc3339(),
            kind: if abs.is_dir() { "dir" } else { "file" }.into(),
        };
        Self::record_trash(&v.root_path, &entry).await?;
        let (source_parent, source_name) = Self::text_parent(&v.root_path, &rel)?;
        let (trash_parent, trash_name) =
            Self::text_parent(&v.root_path, &format!(".trash/{}", entry.stored_path))?;
        rustix::fs::renameat_with(
            &source_parent,
            source_name.as_str(),
            &trash_parent,
            trash_name.as_str(),
            rustix::fs::RenameFlags::NOREPLACE,
        )
        .map_err(|e| Error::Internal(format!("trash move: {e}")))?;
        Self::end_autosaves(&v.root_path, &rel);
        let is_dir = entry.kind == "dir";
        let (removed_notes, removed_files) = {
            let guard = state.cache.read_ok();
            let mut notes = Vec::new();
            let mut files = Vec::new();
            if let Some(cache) = guard.as_ref() {
                if is_dir {
                    let prefix = format!("{rel}/");
                    for (p, rec) in cache.records.range(prefix.clone()..) {
                        if !p.starts_with(&prefix) {
                            break;
                        }
                        if rec.kind == "note" {
                            notes.push(p.clone());
                        } else {
                            files.push(p.clone());
                        }
                    }
                } else if let Some(rec) = cache.records.get(&rel) {
                    if rec.kind == "note" {
                        notes.push(rel.clone());
                    } else {
                        files.push(rel.clone());
                    }
                }
            }
            (notes, files)
        };
        if let Err(e) = async {
            if !removed_notes.is_empty() {
                self.store.remove_notes_batch(id, &removed_notes).await?;
                for p in &removed_notes {
                    self.store.fts_remove(id, p).await;
                }
            }
            if !removed_files.is_empty() {
                self.store.remove_files_batch(id, &removed_files).await?;
            }
            if let Some(cache) = state.cache.write_ok().as_mut() {
                for p in removed_notes.iter().chain(removed_files.iter()) {
                    cache.remove(p);
                }
            }
            if is_dir && state.disk_dirs_scanned.load(Ordering::Acquire) {
                let prefix = format!("{rel}/");
                let mut dirs = state.disk_dirs.lock_ok();
                let before = dirs.len();
                dirs.retain(|d| d != &rel && !d.starts_with(&prefix));
                if dirs.len() != before {
                    *state.disk_dir_children.lock_ok() = rebuild_disk_dir_children(&dirs);
                }
            }
            if !removed_notes.is_empty() || !removed_files.is_empty() {
                let removed_all: Vec<String> = removed_notes
                    .iter()
                    .chain(removed_files.iter())
                    .cloned()
                    .collect();
                self.reconcile_links_delta(id, &state, &[], &removed_all)
                    .await?;
                if !removed_notes.is_empty() {
                    self.graph_generation(id).fetch_add(1, Ordering::Relaxed);
                }
            }
            self.generation(id).fetch_add(1, Ordering::Relaxed);
            Ok::<_, Error>(())
        }
        .await
        {
            tracing::warn!(vault = id, path = %rel, error = %e, "vault delta after delete failed; falling back to rescan");
            drop(publication);
            self.rescan_after_mutation(id).await;
        }
        Ok(())
    }

    pub async fn create_folder(self: &Arc<Self>, ws: &str, id: i64, path: &str) -> Result<()> {
        let v = self.get_scoped(ws, id).await?;
        let lock = self.write_lock(&v.root_path);
        let _guard = lock.lock().await;
        let rel = Self::check_rel(path)?;
        let abs = Self::abs_guarded(&v.root_path, &rel)?;
        tokio::fs::create_dir_all(&abs)
            .await
            .map_err(|e| Error::Internal(format!("mkdir: {e}")))?;
        let state = self.index_state(id);
        state.record_disk_dir(&rel);
        self.generation(id).fetch_add(1, Ordering::Relaxed);
        self.kick_scan(id);
        Ok(())
    }

    // -- rename (file or folder) + link rewrite ------------------------------------

    /// Move a note or folder and rewrite every link to it.
    ///
    /// The work runs in its own task, which owns the vault write lock and
    /// the index publication guard; the caller only awaits it
    /// (concurrency-async-6-01). A dropped request (a closed window, the MCP
    /// bridge's 20 s budget) therefore never stops a rename between the move
    /// and the last backlink rewrite + rescan — the index would keep the old
    /// path and half the backlinks would point at nothing.
    pub async fn rename(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        from: &str,
        to: &str,
    ) -> Result<RenameResult> {
        let (this, ws, from, to) = (
            Arc::clone(self),
            ws.to_string(),
            from.to_string(),
            to.to_string(),
        );
        tokio::spawn(async move { this.rename_to_completion(&ws, id, &from, &to).await })
            .await
            .map_err(|e| Error::Internal(format!("vault rename task: {e}")))?
    }

    async fn rename_to_completion(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        from: &str,
        to: &str,
    ) -> Result<RenameResult> {
        let v = self.get_scoped(ws, id).await?;
        let lock = self.write_lock(&v.root_path);
        let _guard = lock.lock().await;
        let from_rel = Self::check_rel(from)?;
        let to_rel = Self::check_rel(to)?;
        if from_rel == to_rel {
            return Err(Error::Invalid("from and to are the same path".into()));
        }
        let state = self.index_state(id);
        state.ensure(&self.store, id).await?;
        let publication = state.publication.lock().await;
        state.mutated(&[&from_rel, &to_rel]);
        let root = v.root_path.clone();
        let from_abs = Self::abs_guarded(&root, &from_rel)?;
        let to_abs = Self::abs_guarded(&root, &to_rel)?;
        let case_only = if from_rel.is_ascii() && to_rel.is_ascii() {
            from_rel.eq_ignore_ascii_case(&to_rel)
        } else {
            from_rel.to_lowercase() == to_rel.to_lowercase()
        };
        let is_dir = {
            let from_abs = from_abs.clone();
            let to_abs = to_abs.clone();
            let from_rel_err = from_rel.clone();
            let to_rel_err = to_rel.clone();
            tokio::task::spawn_blocking(move || -> Result<bool> {
                if !from_abs.exists() {
                    return Err(Error::NotFound(from_rel_err));
                }
                let is_dir = from_abs.is_dir();
                if to_abs.exists() {
                    let source = std::fs::metadata(&from_abs)
                        .map_err(|e| Error::Internal(format!("rename source identity: {e}")))?;
                    let target = std::fs::metadata(&to_abs)
                        .map_err(|e| Error::Internal(format!("rename target identity: {e}")))?;
                    // Equal spelling after lowercasing does not imply one entry on a
                    // case-sensitive volume. Canonical paths also distinguish hardlinks.
                    let same_entry = source.dev() == target.dev()
                        && source.ino() == target.ino()
                        && std::fs::canonicalize(&from_abs).ok()
                            == std::fs::canonicalize(&to_abs).ok();
                    if !case_only || !same_entry {
                        return Err(Error::Conflict(format!("target exists: {to_rel_err}")));
                    }
                }
                Ok(is_dir)
            })
            .await
            .map_err(|e| Error::Internal(format!("rename precheck: {e}")))??
        };
        // Everything fallible that only READS the index runs before the move:
        // once the file has moved, nothing below may return early (the
        // index would keep the old path while the disk has the new one).
        // Moved-path map (old rel → new rel) and pre-move resolver from warm index.
        let (moved, ix_before) = {
            let guard = state.cache.read_ok();
            let ix = guard
                .as_ref()
                .ok_or_else(|| Error::Conflict("Vault index is refreshing; retry".into()))?;
            let mut moved: HashMap<String, String> = HashMap::new();
            if is_dir {
                let prefix = format!("{from_rel}/");
                for p in ix
                    .records
                    .keys()
                    .skip_while(|k| k.as_str() < prefix.as_str())
                {
                    let Some(rest) = p.strip_prefix(&prefix) else {
                        break;
                    };
                    moved.insert(p.clone(), format!("{to_rel}/{rest}"));
                }
            } else {
                moved.insert(from_rel.clone(), to_rel.clone());
            }
            (moved, ix.resolver.clone())
        };

        // Sources that link to any moved path (their links need rewriting) +
        // moved notes themselves (their RELATIVE md links now start elsewhere).
        let old_keys: Vec<String> = moved.keys().cloned().collect();
        let mut affected: HashSet<String> = self
            .store
            .linking_sources_batch(id, &old_keys)
            .await?
            .into_iter()
            .collect();
        for (old, new) in &moved {
            if ends_with_md_ci(old) {
                affected.remove(old); // it moved — rewrite at its NEW path
                affected.insert(new.clone());
            }
        }

        let moved_new_to_old: HashMap<&String, &String> =
            moved.iter().map(|(o, n)| (n, o)).collect();
        // …and AFTER it: every rewritten raw is checked against this so a
        // shortened form can never land on a different note (a same-folder
        // or now-ambiguous basename wins over the moved target).
        let mut ix_after = (*ix_before).clone();
        for (old, new) in &moved {
            ix_after.remove(old);
            ix_after.insert(new.clone());
        }

        // Only the parents created here are taken back if the move fails.
        let created = crate::created_dirs::create_parents(&to_abs, &to_rel)
            .map_err(|e| Error::Internal(format!("mkdir: {e}")))?;
        // NOREPLACE closes the existence-check race with external editors too.
        let move_exclusive = |from: &Path, to: &Path| {
            rustix::fs::renameat_with(
                rustix::fs::CWD,
                from,
                rustix::fs::CWD,
                to,
                rustix::fs::RenameFlags::NOREPLACE,
            )
            .map_err(|e| {
                if e == Errno::EXIST {
                    Error::Conflict(format!("target exists: {}", to.display()))
                } else {
                    Error::Internal(format!("rename: {e}"))
                }
            })
        };
        if case_only {
            let tmp = from_abs.with_file_name(format!(".otto-rename-{}", otto_core::new_id()));
            move_exclusive(&from_abs, &tmp)?;
            if let Err(error) = move_exclusive(&tmp, &to_abs) {
                if let Err(rollback) = move_exclusive(&tmp, &from_abs) {
                    return Err(Error::Internal(format!(
                        "{error}; rollback failed: {rollback}; source retained at {}",
                        tmp.display()
                    )));
                }
                crate::created_dirs::remove_created(&created);
                return Err(error);
            }
        } else if let Err(error) = move_exclusive(&from_abs, &to_abs) {
            crate::created_dirs::remove_created(&created);
            return Err(error);
        }
        Self::end_autosaves(&root, &from_rel);
        Self::end_autosaves(&root, &to_rel);
        #[cfg(test)]
        {
            let pause = self.rename_pause.lock_ok().take();
            if let Some((moved, resume)) = pause {
                let _ = moved.send(());
                let _ = resume.await;
            }
        }

        let mut links_updated = 0i64;
        let mut links_failed: Vec<String> = Vec::new();
        for src in &affected {
            match self
                .rewrite_moved_links(
                    &state,
                    &root,
                    src,
                    &moved,
                    &moved_new_to_old,
                    &ix_before,
                    &ix_after,
                )
                .await
            {
                Ok(n) => links_updated += n,
                Err(e) => {
                    tracing::warn!(vault = id, source = %src, error = %e, "vault rename: link rewrite failed");
                    links_failed.push(src.clone());
                }
            }
        }
        links_failed.sort();

        // One scan picks up the moved files, rewritten sources, and re-resolves
        // everything (including newly-ambiguous basenames).
        drop(publication);
        self.rescan_after_mutation(id).await;
        Ok(RenameResult {
            from: from_rel,
            to: to_rel,
            links_updated,
            links_failed,
        })
    }

    /// Rewrite one source's links after a move; returns the links changed.
    /// A failure leaves that source untouched and never aborts the rename.
    #[allow(clippy::too_many_arguments)]
    async fn rewrite_moved_links(
        &self,
        state: &crate::index::IndexState,
        root: &str,
        src: &str,
        moved: &HashMap<String, String>,
        moved_new_to_old: &HashMap<&String, &String>,
        ix_before: &ResolveIndex,
        ix_after: &ResolveIndex,
    ) -> Result<i64> {
        #[cfg(test)]
        if self.rename_fail.lock_ok().as_deref() == Some(src) {
            return Err(Error::Internal("injected rewrite failure".into()));
        }
        let src_now = src.to_string();
        let abs = Self::abs_guarded(root, &src_now)?;
        // A source removed since the index was read has nothing left to fix;
        // any other read failure (not UTF-8, permissions) must surface in
        // `links_failed` — it used to count as "0 links, success".
        let content = match tokio::fs::read_to_string(&abs).await {
            Ok(content) => content,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(Error::Internal(format!("read {src_now}: {e}"))),
        };
        // The source itself may have moved: resolve raw targets from its OLD
        // location (that is how they were written).
        let src_before = moved_new_to_old
            .get(&src_now)
            .map(|o| (*o).clone())
            .unwrap_or_else(|| src_now.clone());
        let mut count_here = 0i64;
        let new_content = parse::rewrite_links(&content, |kind, raw| {
            let dst_old = ix_before.resolve(&src_before, raw)?;
            let moved_to = moved.get(&dst_old);
            let src_moved = src_before != src_now;
            if moved_to.is_none() && !src_moved {
                return None;
            }
            let desired = moved_to.unwrap_or(&dst_old);
            // Still lands on the same note from where the source now
            // lives (unchanged basename, `/`-absolute to a stayed note…).
            if ix_after.resolve(&src_now, raw).as_ref() == Some(desired) {
                return None;
            }
            let src_dir_now = src_now.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
            // Target moved → its new home in the link's own style; target
            // stayed but THIS note moved → recompute relative forms (md,
            // wiki and embeds alike) from the new folder.
            let styled = new_raw_for(raw, kind, src_dir_now, desired);
            let fixed = resolving_raw(ix_after, &src_now, kind, styled, desired);
            if fixed == raw {
                return None;
            }
            count_here += 1;
            Some(fixed)
        });
        if new_content != content && count_here > 0 {
            // An external editor that saved since the read above wins: the
            // source is reported in `links_failed`, never overwritten.
            let (parent, name) = Self::text_parent(root, &src_now)?;
            if Self::text_file_bytes(&parent, &name).await?.as_deref() != Some(content.as_bytes()) {
                return Err(Error::Conflict(format!(
                    "{src_now} changed while its links were being rewritten"
                )));
            }
            let revision = Self::prepare_revision(
                root,
                &src_now,
                Some(content.as_bytes()),
                new_content.as_bytes(),
                "rename links",
                false,
            )
            .await?;
            state.mutated(&[&src_now]);
            Self::atomic_replace_if_unchanged(
                &parent,
                &name,
                new_content.as_bytes(),
                Some(content.as_bytes()),
                &src_now,
            )
            .await?;
            Self::commit_revision(root, revision).await?;
            return Ok(count_here);
        }
        Ok(0)
    }
    // -- search / switcher / tags / backlinks ---------------------------------------

    pub async fn search(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        req: &SearchReq,
    ) -> Result<Vec<SearchHit>> {
        self.search_with_opts(ws, id, req, SearchOpts::default())
            .await
    }

    /// Like [`Self::search`], with caller-controlled options (e.g.
    /// `include_snippets: false` to skip `.md` disk reads when the caller
    /// discards snippets). Also skips the `search_index_status` query since
    /// only hits are returned.
    pub async fn search_with_opts(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        req: &SearchReq,
        opts: SearchOpts,
    ) -> Result<Vec<SearchHit>> {
        let (hits, _) = self.search_hits_inner(ws, id, req, opts).await?;
        Ok(hits)
    }

    /// [`Self::search`] plus the index completeness the hits were drawn from.
    pub async fn search_page(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        req: &SearchReq,
    ) -> Result<SearchPage> {
        self.search_page_with_opts(ws, id, req, SearchOpts::default())
            .await
    }

    /// [`Self::search_page`] with caller-controlled [`SearchOpts`].
    pub async fn search_page_with_opts(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        req: &SearchReq,
        opts: SearchOpts,
    ) -> Result<SearchPage> {
        let (hits, has_text) = self.search_hits_inner(ws, id, req, opts).await?;
        let index = if !has_text {
            None
        } else {
            self.search_index_status(id).await
        };
        Ok(SearchPage { hits, index })
    }

    async fn search_hits_inner(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        req: &SearchReq,
        opts: SearchOpts,
    ) -> Result<(Vec<SearchHit>, bool)> {
        let v = self.get_scoped(ws, id).await?;
        self.ensure_fresh(id);
        let limit = if req.limit == 0 || req.limit > 200 {
            50
        } else {
            req.limit
        } as i64;
        // Operator syntax inside the query string:
        // tag:x path:y type:z status:s stale:true|false orphan:true|false links-to:note
        let parsed = parse_search_query(
            &req.query,
            req.tag.clone(),
            req.path_prefix.clone(),
            req.okf_type.clone(),
        );
        let text = parsed.text;
        // Filters run in SQL before the LIMIT (a tagged match ranked below
        // the first page is still found) — no whole-table reads per search.
        let tag = parsed.tag.map(|t| t.trim_start_matches('#').to_string());
        let path_prefix = parsed
            .path_prefix
            .map(|p| p.trim_start_matches('/').to_string());
        let okf_type = parsed.okf_type;
        let okf_status = parsed.okf_status;
        let links_to = parsed.links_to;
        let filters = crate::store::SearchFilters {
            tag: tag.as_deref().filter(|t| !t.is_empty()),
            path_prefix: path_prefix.as_deref().filter(|p| !p.is_empty()),
            okf_type: okf_type.as_deref().filter(|t| !t.is_empty()),
            okf_status: okf_status.as_deref().filter(|s| !s.is_empty()),
            stale: parsed.stale,
            orphan: parsed.orphan,
            links_to: links_to.as_deref().filter(|l| !l.is_empty()),
        };
        use crate::store::SearchMode;
        let has_text = !text.trim().is_empty();
        let mut fts_page = None;
        let hits = if has_text && self.fts_ready().await {
            let expr = fts_expr(&text);
            let got = if expr.is_empty() {
                Vec::new()
            } else {
                self.store
                    .search_filtered(id, SearchMode::Fts(&expr), &filters, limit)
                    .await
                    .unwrap_or_default()
            };
            if !got.is_empty() {
                fts_page = Some(expr);
            }
            if got.is_empty() {
                self.store
                    .search_filtered(id, SearchMode::Like(&text), &filters, limit)
                    .await?
            } else {
                got
            }
        } else if has_text {
            self.store
                .search_filtered(id, SearchMode::Like(&text), &filters, limit)
                .await?
        } else {
            self.store
                .search_filtered(id, SearchMode::FilterOnly, &filters, limit)
                .await?
        };
        let mut hits: Vec<SearchHit> = hits
            .into_iter()
            .map(|(path, title, snippet, score, reserved)| SearchHit {
                path,
                title,
                snippet,
                score,
                reserved,
            })
            .collect();
        if opts.include_snippets {
            if let Some(expr) = fts_page {
                self.fill_snippets(&v.root_path, &expr, &mut hits).await;
            }
        }
        Ok((hits, has_text))
    }

    pub async fn switcher(self: &Arc<Self>, ws: &str, id: i64, q: &str) -> Result<Vec<SwitchHit>> {
        self.get_scoped(ws, id).await?;
        self.ensure_fresh(id);
        let state = self.index_state(id);
        state.ensure(&self.store, id).await?;
        let gen = self.generation(id).load(Ordering::Relaxed);
        let graph_gen = self.graph_generation(id).load(Ordering::Relaxed);
        // Acquire the index read lock ONLY long enough to grab/build the
        // generation-keyed Arc snapshot, then score off-lock on a blocking worker.
        let cands = {
            let cached = state.cache.read_ok();
            let ix = cached
                .as_ref()
                .ok_or_else(|| Error::Conflict("Vault index is refreshing; retry".into()))?;
            self.search_index.switcher_snapshot(id, gen, graph_gen, ix)
        };
        let q_owned = q.to_string();
        tokio::task::spawn_blocking(move || {
            crate::search_index::SearchIndexes::score_switcher(&cands, &q_owned)
        })
        .await
        .map_err(|e| Error::Internal(format!("Vault switcher: {e}")))
    }

    pub async fn tags(self: &Arc<Self>, ws: &str, id: i64) -> Result<Vec<TagCount>> {
        self.get_scoped(ws, id).await?;
        self.ensure_fresh(id);
        self.store.tag_counts(id).await
    }

    pub async fn backlinks(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        path: &str,
    ) -> Result<Vec<Backlink>> {
        Ok(self
            .backlinks_page(ws, id, path, 0, BACKLINKS_DEFAULT_LIMIT)
            .await?
            .backlinks)
    }

    /// One page of backlinks with their context snippets, plus the total.
    /// `limit` 0 means the default; anything above [`BACKLINKS_MAX_LIMIT`] is
    /// clamped, so neither a hub note's fan-in nor a caller (the UI, an MCP
    /// agent) can make one request read and ship thousands of rows.
    pub async fn backlinks_page(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        path: &str,
        offset: usize,
        limit: usize,
    ) -> Result<BacklinkPage> {
        let v = self.get_scoped(ws, id).await?;
        self.ensure_fresh(id);
        let rel = Self::check_rel(path)?;
        let limit = match limit {
            0 => BACKLINKS_DEFAULT_LIMIT,
            n => n.min(BACKLINKS_MAX_LIMIT),
        };
        let stem = rel.rsplit('/').next().unwrap_or(&rel);
        let stem_noext = stem.strip_suffix(".md").unwrap_or(stem).to_lowercase();
        let rel_lower = rel.to_lowercase();
        let (rows, total) = self
            .store
            .backlinks_hashed_page(id, &rel, offset, limit)
            .await?;
        let mut contexts: Vec<Option<String>> = vec![None; rows.len()];
        let mut misses: Vec<(usize, String, String)> = Vec::new();
        {
            let now = std::time::Instant::now();
            let mut cache = self.backlink_ctx.lock_ok();
            for (idx, (src, _, _, hash)) in rows.iter().enumerate() {
                let key = (id, src.clone(), rel.clone());
                if let Some((_, c, touched)) = cache
                    .get_mut(&key)
                    .filter(|(h, _, _)| !hash.is_empty() && h == hash)
                {
                    *touched = now;
                    contexts[idx] = Some(c.clone());
                } else {
                    misses.push((idx, src.clone(), hash.clone()));
                }
            }
        }
        if !misses.is_empty() {
            let root_path = v.root_path.clone();
            let stem_owned = stem_noext;
            let rel_owned = rel_lower;
            let computed = tokio::task::spawn_blocking(move || {
                let rootc = Path::new(&root_path).canonicalize().ok();
                let mut line_buf = String::new();
                misses
                    .into_iter()
                    .map(|(idx, src, hash)| {
                        let ctx = rootc
                            .as_deref()
                            .and_then(|rc| Self::abs_confined_root(rc, &src).ok())
                            .and_then(|abs| {
                                scan::backlink_context_from_file(
                                    &abs,
                                    &stem_owned,
                                    &rel_owned,
                                    &mut line_buf,
                                )
                            })
                            .unwrap_or_default();
                        (idx, src, hash, ctx)
                    })
                    .collect::<Vec<_>>()
            })
            .await
            .map_err(|e| Error::Internal(format!("backlink context join: {e}")))?;
            let now = std::time::Instant::now();
            let mut cache = self.backlink_ctx.lock_ok();
            if cache.len() + computed.len() >= 20_000 {
                let mut oldest: Vec<_> = cache
                    .iter()
                    .map(|(key, (_, _, touched))| (key.clone(), *touched))
                    .collect();
                if oldest.len() > 1_000 {
                    oldest.select_nth_unstable_by_key(1_000, |(_, touched)| *touched);
                    oldest.truncate(1_000);
                }
                for (key, _) in oldest {
                    cache.remove(&key);
                }
            }
            for (idx, src, hash, c) in computed {
                cache.insert((id, src, rel.clone()), (hash, c.clone(), now));
                contexts[idx] = Some(c);
            }
        }
        let out = rows
            .into_iter()
            .zip(contexts)
            .map(|((src, title, kind, _), ctx)| Backlink {
                path: src,
                title,
                context: ctx.unwrap_or_default(),
                kind,
            })
            .collect();
        Ok(BacklinkPage {
            backlinks: out,
            total,
            offset,
            limit,
        })
    }

    /// Maximum asset size streamed by `/asset` (50 MiB).
    pub const MAX_ASSET_BYTES: usize = 50 * 1024 * 1024;

    /// Absolute, guarded path of an attachment for streaming.
    pub async fn asset_path(&self, ws: &str, id: i64, path: &str) -> Result<PathBuf> {
        let v = self.get_scoped(ws, id).await?;
        let rel = Self::check_rel(path)?;
        let root_path = v.root_path.clone();
        tokio::task::spawn_blocking(move || {
            let abs = Self::abs_confined(&root_path, &rel).map_err(|e| match e {
                Error::NotFound(_) => Error::NotFound(format!("asset {rel}")),
                other => other,
            })?;
            if !abs.is_file() {
                return Err(Error::NotFound(format!("asset {rel}")));
            }
            Ok(abs)
        })
        .await
        .map_err(|e| Error::Internal(format!("asset task failed: {e}")))?
    }

    /// Resolve, confine, and safely read an attachment in one blocking hop:
    /// opens with `O_NOFOLLOW | O_NONBLOCK`, verifies it is a regular file, and
    /// caps the read at [`Self::MAX_ASSET_BYTES`] so a swapped symlink, FIFO,
    /// or oversized file cannot escape or OOM the daemon.
    pub async fn read_asset(&self, ws: &str, id: i64, path: &str) -> Result<(PathBuf, Vec<u8>)> {
        self.read_asset_capped(ws, id, path, Self::MAX_ASSET_BYTES)
            .await
    }

    /// Resolve, confine, and safely open an attachment for streaming without
    /// buffering the entire file in RAM. Enforces the same `O_NOFOLLOW |
    /// O_NONBLOCK`, regular-file, and [`Self::MAX_ASSET_BYTES`] checks as
    /// [`Self::read_asset`].
    pub async fn open_asset(
        &self,
        ws: &str,
        id: i64,
        path: &str,
    ) -> Result<(PathBuf, tokio::fs::File, u64)> {
        let v = self.get_scoped(ws, id).await?;
        let rel = Self::check_rel(path)?;
        let root_path = v.root_path.clone();
        let cap = Self::MAX_ASSET_BYTES;
        tokio::task::spawn_blocking(move || {
            let abs = Self::abs_confined(&root_path, &rel).map_err(|e| match e {
                Error::NotFound(_) => Error::NotFound(format!("asset {rel}")),
                other => other,
            })?;
            let (file, len) = open_regular_file_capped_sync(&abs, &rel, cap)?;
            Ok((abs, tokio::fs::File::from_std(file), len))
        })
        .await
        .map_err(|e| Error::Internal(format!("asset open task failed: {e}")))?
    }

    pub(crate) async fn read_asset_capped(
        &self,
        ws: &str,
        id: i64,
        path: &str,
        cap: usize,
    ) -> Result<(PathBuf, Vec<u8>)> {
        let v = self.get_scoped(ws, id).await?;
        let rel = Self::check_rel(path)?;
        let root_path = v.root_path.clone();
        tokio::task::spawn_blocking(move || {
            let abs = Self::abs_confined(&root_path, &rel).map_err(|e| match e {
                Error::NotFound(_) => Error::NotFound(format!("asset {rel}")),
                other => other,
            })?;
            let bytes = read_regular_file_capped_sync(&abs, &rel, cap)?;
            Ok((abs, bytes))
        })
        .await
        .map_err(|e| Error::Internal(format!("asset read task failed: {e}")))?
    }

    // -- graph -----------------------------------------------------------------

    /// The cached payload itself (F8): a hit is an `Arc` bump, never a deep
    /// copy of a 10k-node / 50k-edge graph.
    pub async fn graph(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        o: &GraphOpts,
    ) -> Result<Arc<GraphPayload>> {
        self.get_scoped(ws, id).await?;
        self.ensure_fresh(id);
        self.graph_cached(id, o).await
    }

    /// Pre-serialized JSON bytes of [`Self::graph`]: serialized at most once per
    /// cached graph entry inside an async single-flight `OnceCell` on the
    /// blocking pool so concurrent cold readers never duplicate `serde_json`.
    pub async fn graph_json(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        o: &GraphOpts,
    ) -> Result<axum::body::Bytes> {
        self.get_scoped(ws, id).await?;
        self.ensure_fresh(id);
        let cached = self.graph_cached_entry(id, o).await?;
        let payload = Arc::clone(&cached.payload);
        let bytes = cached
            .json
            .get_or_try_init(|| async move {
                let vec = tokio::task::spawn_blocking(move || serde_json::to_vec(payload.as_ref()))
                    .await
                    .map_err(|e| Error::Internal(format!("vault graph serialize task: {e}")))?
                    .map_err(|e| Error::Internal(format!("vault graph serialize: {e}")))?;
                Ok::<axum::body::Bytes, Error>(axum::body::Bytes::from(vec))
            })
            .await?;
        Ok(bytes.clone())
    }

    /// Graph payload through the per-vault cache: a request repeated within
    /// one graph generation (every body-only autosave, every status poll that
    /// bumped only the content generation) is served without touching the DB.
    pub(crate) async fn graph_cached(&self, id: i64, o: &GraphOpts) -> Result<Arc<GraphPayload>> {
        Ok(self.graph_cached_entry(id, o).await?.payload)
    }

    async fn graph_cached_entry(&self, id: i64, o: &GraphOpts) -> Result<CachedGraph> {
        let key = format!("{o:?}");
        let lookup = |gen: i64| -> Option<CachedGraph> {
            self.graph_cache
                .lock_ok()
                .get(&id)
                .filter(|(g, _)| *g == gen)
                .and_then(|(_, entries)| entries.iter().find(|(k, _)| *k == key))
                .map(|(_, p)| p.clone())
        };
        let gen = self.graph_generation(id).load(Ordering::Relaxed);
        if let Some(hit) = lookup(gen) {
            return Ok(hit);
        }
        // Single-flight coalescing per `(vault_id, opts_key)`: concurrent cold
        // requests wait for the first build and share its cached entry + JSON.
        let _flight = self.graph_flights.lock(&(id, key.clone())).await;
        let gen = self.graph_generation(id).load(Ordering::Relaxed);
        if let Some(hit) = lookup(gen) {
            return Ok(hit);
        }
        let built = Arc::new(if o.mode == "local" {
            self.graph_local_indexed(id, o).await?
        } else {
            self.graph_build(id, o).await?
        });
        #[cfg(test)]
        self.graph_builds.fetch_add(1, Ordering::Relaxed);
        let est_bytes = estimate_graph_bytes(&built);
        let cached = CachedGraph {
            payload: built,
            json: Arc::new(tokio::sync::OnceCell::new()),
            est_bytes,
        };
        // Built against `gen`: if the shape moved meanwhile, a later request
        // sees a newer generation and rebuilds — never a stale hit.
        if est_bytes <= GRAPH_CACHE_MAX_BYTES_PER_VAULT {
            let mut cache = self.graph_cache.lock_ok();
            let entry = cache.entry(id).or_insert_with(|| (gen, Vec::new()));
            if entry.0 != gen {
                *entry = (gen, Vec::new());
            }
            entry.1.retain(|(k, _)| *k != key);
            let mut used_bytes: usize = entry.1.iter().map(|(_, g)| g.est_bytes).sum();
            while !entry.1.is_empty()
                && (entry.1.len() >= GRAPH_CACHE_PER_VAULT
                    || used_bytes.saturating_add(est_bytes) > GRAPH_CACHE_MAX_BYTES_PER_VAULT)
            {
                let (_, dropped) = entry.1.remove(0);
                used_bytes = used_bytes.saturating_sub(dropped.est_bytes);
            }
            entry.1.push((key, cached.clone()));
        }
        Ok(cached)
    }

    /// Read note metadata from the warm `IndexState.cache` when populated,
    /// falling back to SQLite only for missing paths (or when cold).
    #[allow(clippy::type_complexity)]
    async fn resolve_notes_meta(
        &self,
        id: i64,
        paths: &[String],
        meta: &mut HashMap<String, Option<(String, Option<String>, bool)>>,
    ) -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let mut missing = Vec::new();
        {
            let state = self.index_state(id);
            let guard = state.cache.read_ok();
            if let Some(ix) = guard.as_ref() {
                for p in paths {
                    if meta.contains_key(p) {
                        continue;
                    }
                    if let Some(r) = ix.records.get(p) {
                        if r.kind == "note" {
                            meta.insert(
                                p.clone(),
                                Some((
                                    r.title.clone().unwrap_or_default(),
                                    r.okf_type.clone(),
                                    r.reserved,
                                )),
                            );
                        } else {
                            meta.insert(p.clone(), None);
                        }
                    } else {
                        missing.push(p.clone());
                    }
                }
            } else {
                for p in paths {
                    if !meta.contains_key(p) {
                        missing.push(p.clone());
                    }
                }
            }
        }
        if !missing.is_empty() {
            for (p, m) in self.store.notes_meta_for(id, &missing).await? {
                meta.insert(p, m);
            }
        }
        Ok(())
    }

    /// Local mode: a BFS over indexed link, ghost, and tag tables touching only
    /// the focus neighbourhood instead of scanning every note, link and tag in
    /// the vault.
    async fn graph_local_indexed(&self, id: i64, o: &GraphOpts) -> Result<GraphPayload> {
        #[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        enum LocalNode {
            Note(String),
            Ghost(String),
            Tag(String),
        }

        let focus = o
            .path
            .as_deref()
            .ok_or_else(|| Error::Invalid("local graph requires `path`".into()))?;
        let focus_rel = Self::check_rel(focus)?;
        let include_reserved = o.reserved;
        let orphans_ok = o.orphans.unwrap_or(true);
        let depth = o.depth.clamp(1, 3);
        let visible = |m: &Option<(String, Option<String>, bool)>| {
            m.as_ref().is_some_and(|(_, _, r)| include_reserved || !*r)
        };
        let mut meta: HashMap<String, Option<(String, Option<String>, bool)>> = HashMap::new();
        self.resolve_notes_meta(id, std::slice::from_ref(&focus_rel), &mut meta)
            .await?;
        if !visible(meta.get(&focus_rel).unwrap_or(&None)) {
            return Err(Error::NotFound(format!("note {focus_rel}")));
        }
        // Breadth-first and capped (crate::local_graph): the nearest nodes
        // win; `found` counts every visible node the walk saw, admitted or not.
        let focus_node = LocalNode::Note(focus_rel);
        let mut keep: Vec<LocalNode> = vec![focus_node.clone()];
        let mut seen: HashSet<LocalNode> = HashSet::from([focus_node.clone()]);
        let mut edges: HashSet<(LocalNode, LocalNode)> = HashSet::new();
        let mut ghost_raw: HashMap<String, String> = HashMap::new();
        let mut frontier = vec![focus_node];
        let mut truncated = false;
        let mut found = 1u64;
        for _ in 0..depth {
            if frontier.is_empty() || truncated {
                break;
            }
            let mut note_frontier = Vec::new();
            let mut ghost_frontier = Vec::new();
            let mut tag_frontier = Vec::new();
            for n in &frontier {
                match n {
                    LocalNode::Note(p) => note_frontier.push(p.clone()),
                    LocalNode::Ghost(k) => ghost_frontier.push(k.clone()),
                    LocalNode::Tag(t) => tag_frontier.push(t.clone()),
                }
            }
            let (pairs, out_ghosts, out_tags, in_ghosts, in_tags) = tokio::try_join!(
                async {
                    if note_frontier.is_empty() {
                        Ok(Vec::new())
                    } else {
                        self.store.link_neighbors(id, &note_frontier).await
                    }
                },
                async {
                    if !o.ghosts || note_frontier.is_empty() {
                        Ok(Vec::new())
                    } else {
                        self.store.ghost_links_for_sources(id, &note_frontier).await
                    }
                },
                async {
                    if !o.tags || note_frontier.is_empty() {
                        Ok(HashMap::new())
                    } else {
                        self.store.note_tags_for(id, &note_frontier).await
                    }
                },
                async {
                    if !o.ghosts || ghost_frontier.is_empty() {
                        Ok(Vec::new())
                    } else {
                        self.store.ghost_sources_for_keys(id, &ghost_frontier).await
                    }
                },
                async {
                    if !o.tags || tag_frontier.is_empty() {
                        Ok(Vec::new())
                    } else {
                        self.store.tag_notes_for(id, &tag_frontier).await
                    }
                },
            )?;
            let fresh: Vec<String> = pairs
                .iter()
                .flat_map(|(s, d)| [s, d])
                .chain(in_ghosts.iter().map(|(s, _)| s))
                .chain(in_tags.iter().map(|(p, _)| p))
                .filter(|p| !meta.contains_key(*p))
                .cloned()
                .collect::<HashSet<_>>()
                .into_iter()
                .collect();
            self.resolve_notes_meta(id, &fresh, &mut meta).await?;

            let mut ties: HashMap<LocalNode, usize> = HashMap::new();
            let mut layer: Vec<(LocalNode, LocalNode)> = Vec::new();
            let mut push_edge = |a: LocalNode, b: LocalNode| {
                if a == b {
                    return;
                }
                if !seen.contains(&a) {
                    *ties.entry(a.clone()).or_default() += 1;
                }
                if !seen.contains(&b) {
                    *ties.entry(b.clone()).or_default() += 1;
                }
                layer.push((a, b));
            };
            for (s, d) in pairs {
                if s == d
                    || !visible(meta.get(&s).unwrap_or(&None))
                    || !visible(meta.get(&d).unwrap_or(&None))
                {
                    continue;
                }
                push_edge(LocalNode::Note(s), LocalNode::Note(d));
            }
            for (src, raw) in out_ghosts.into_iter().chain(in_ghosts) {
                if !visible(meta.get(&src).unwrap_or(&None)) {
                    continue;
                }
                let key = raw.trim().to_lowercase();
                ghost_raw.entry(key.clone()).or_insert(raw);
                push_edge(LocalNode::Note(src), LocalNode::Ghost(key));
            }
            for (src, tags_vec) in out_tags {
                if !visible(meta.get(&src).unwrap_or(&None)) {
                    continue;
                }
                for tag in tags_vec {
                    push_edge(LocalNode::Note(src.clone()), LocalNode::Tag(tag));
                }
            }
            for (src, tag) in in_tags {
                if !visible(meta.get(&src).unwrap_or(&None)) {
                    continue;
                }
                push_edge(LocalNode::Note(src), LocalNode::Tag(tag));
            }
            found += ties.len() as u64;
            let room = crate::local_graph::MAX_NODES.saturating_sub(keep.len());
            let (admitted, over) = crate::local_graph::admit_layer(ties, room);
            truncated |= over;
            let mut next = Vec::with_capacity(admitted.len());
            for n in admitted {
                seen.insert(n.clone());
                keep.push(n.clone());
                next.push(n);
            }
            edges.extend(
                layer
                    .into_iter()
                    .filter(|(a, b)| seen.contains(a) && seen.contains(b)),
            );
            frontier = next;
        }
        // Edges among kept nodes the BFS frontier never walked (the outer
        // ring links to each other) — one more indexed hop over the ring.
        if !frontier.is_empty() {
            let mut note_frontier = Vec::new();
            let mut ghost_frontier = Vec::new();
            let mut tag_frontier = Vec::new();
            for n in &frontier {
                match n {
                    LocalNode::Note(p) => note_frontier.push(p.clone()),
                    LocalNode::Ghost(k) => ghost_frontier.push(k.clone()),
                    LocalNode::Tag(t) => tag_frontier.push(t.clone()),
                }
            }
            let (pairs, out_ghosts, out_tags, in_ghosts, in_tags) = tokio::try_join!(
                async {
                    if note_frontier.is_empty() {
                        Ok(Vec::new())
                    } else {
                        self.store.link_neighbors(id, &note_frontier).await
                    }
                },
                async {
                    if !o.ghosts || note_frontier.is_empty() {
                        Ok(Vec::new())
                    } else {
                        self.store.ghost_links_for_sources(id, &note_frontier).await
                    }
                },
                async {
                    if !o.tags || note_frontier.is_empty() {
                        Ok(HashMap::new())
                    } else {
                        self.store.note_tags_for(id, &note_frontier).await
                    }
                },
                async {
                    if !o.ghosts || ghost_frontier.is_empty() {
                        Ok(Vec::new())
                    } else {
                        self.store.ghost_sources_for_keys(id, &ghost_frontier).await
                    }
                },
                async {
                    if !o.tags || tag_frontier.is_empty() {
                        Ok(Vec::new())
                    } else {
                        self.store.tag_notes_for(id, &tag_frontier).await
                    }
                },
            )?;
            for (s, d) in pairs {
                let (a, b) = (LocalNode::Note(s), LocalNode::Note(d));
                if a != b && seen.contains(&a) && seen.contains(&b) {
                    edges.insert((a, b));
                }
            }
            for (src, raw) in out_ghosts.into_iter().chain(in_ghosts) {
                let key = raw.trim().to_lowercase();
                let (a, b) = (LocalNode::Note(src), LocalNode::Ghost(key));
                if seen.contains(&a) && seen.contains(&b) {
                    edges.insert((a, b));
                }
            }
            for (src, tags_vec) in out_tags {
                let a = LocalNode::Note(src);
                if seen.contains(&a) {
                    for tag in tags_vec {
                        let b = LocalNode::Tag(tag);
                        if seen.contains(&b) {
                            edges.insert((a.clone(), b));
                        }
                    }
                }
            }
            for (src, tag) in in_tags {
                let (a, b) = (LocalNode::Note(src), LocalNode::Tag(tag));
                if seen.contains(&a) && seen.contains(&b) {
                    edges.insert((a, b));
                }
            }
        }
        let total_edges = edges.len() as u64;
        let rank: HashMap<LocalNode, usize> = keep
            .iter()
            .enumerate()
            .map(|(i, p)| (p.clone(), i))
            .collect();
        let (edges, dropped) = crate::local_graph::cap_edges(&rank, edges);
        truncated |= dropped;
        let kept_notes: Vec<String> = keep
            .iter()
            .filter_map(|n| match n {
                LocalNode::Note(p) => Some(p.clone()),
                _ => None,
            })
            .collect();
        let tags = self.store.note_tags_for(id, &kept_notes).await?;
        let mut nodes = NodeTable::default();
        let mut index: HashMap<LocalNode, u32> = HashMap::new();
        keep.sort();
        for node in &keep {
            match node {
                LocalNode::Note(p) => {
                    let Some(Some((title, ty, reserved))) = meta.get(p) else {
                        continue;
                    };
                    let service = p
                        .split_once('/')
                        .map(|(d, _)| d.to_string())
                        .unwrap_or_else(|| SERVICE_ROOT.into());
                    let i = nodes.push(
                        p.clone(),
                        title.clone(),
                        if *reserved { NODE_RESERVED } else { 0 },
                        ty.clone().unwrap_or_default(),
                        service,
                        tags.get(p).cloned().unwrap_or_default(),
                    );
                    index.insert(node.clone(), i);
                }
                LocalNode::Ghost(key) => {
                    let raw = ghost_raw.get(key).unwrap_or(key);
                    let i = nodes.push(
                        format!("ghost:{raw}"),
                        raw.clone(),
                        NODE_GHOST,
                        TYPE_GHOST.into(),
                        SERVICE_GHOST.into(),
                        Vec::new(),
                    );
                    index.insert(node.clone(), i);
                }
                LocalNode::Tag(tag) => {
                    let i = nodes.push(
                        format!("tag:{tag}"),
                        format!("#{tag}"),
                        NODE_TAG,
                        TYPE_TAG.into(),
                        SERVICE_TAGS.into(),
                        Vec::new(),
                    );
                    index.insert(node.clone(), i);
                }
            }
        }
        let mut edge_list: Vec<(u32, u32)> = edges
            .iter()
            .filter_map(|(s, d)| Some((*index.get(s)?, *index.get(d)?)))
            .collect();
        edge_list.sort_unstable();
        let flat: Vec<u32> = edge_list.iter().flat_map(|(a, b)| [*a, *b]).collect();
        let mut payload = finish_graph(nodes, flat, truncated, orphans_ok);
        if truncated {
            payload.total_nodes = Some(found);
            payload.total_edges = Some(total_edges);
        }
        Ok(payload)
    }

    /// Build the global/local graph. The SQL reads run concurrently over
    /// covering indexes (reusing warm `IndexState.cache` for note metadata when
    /// populated); the O(N+E) assembly runs on the blocking pool so a 10k-note
    /// vault never stalls a tokio worker.
    async fn graph_build(&self, id: i64, o: &GraphOpts) -> Result<GraphPayload> {
        // Validate the focus up front (cheap) so a bad `path` fails before
        // any row is read.
        if o.mode == "local" {
            let focus = o
                .path
                .as_deref()
                .ok_or_else(|| Error::Invalid("local graph requires `path`".into()))?;
            Self::check_rel(focus)?;
        }
        let cached_notes = {
            let state = self.index_state(id);
            let guard = state.cache.read_ok();
            guard.as_ref().map(|ix| {
                ix.records
                    .values()
                    .filter(|r| r.kind == "note")
                    .map(|r| {
                        (
                            r.path.clone(),
                            r.title.clone().unwrap_or_default(),
                            r.okf_type.clone(),
                            r.reserved,
                        )
                    })
                    .collect::<Vec<_>>()
            })
        };
        let (notes, (edges_raw, ghost_rows), tag_rows) = match cached_notes {
            Some(notes) => {
                let (links, tag_rows) = tokio::try_join!(
                    self.store.all_graph_links(id, o.ghosts),
                    self.store.all_note_tags(id),
                )?;
                (notes, links, tag_rows)
            }
            None => tokio::try_join!(
                self.store.all_notes(id),
                self.store.all_graph_links(id, o.ghosts),
                self.store.all_note_tags(id),
            )?,
        };
        let o = o.clone();
        tokio::task::spawn_blocking(move || {
            assemble_graph(&notes, &edges_raw, &tag_rows, ghost_rows, &o)
        })
        .await
        .map_err(|e| Error::Internal(format!("vault graph build: {e}")))?
    }
}

/// Build a parent -> sorted direct-child directory map from `disk_dirs`.
fn rebuild_disk_dir_children(dirs: &HashSet<String>) -> HashMap<String, Vec<String>> {
    let mut children: HashMap<String, Vec<String>> = HashMap::new();
    for d in dirs {
        if d.is_empty() {
            continue;
        }
        let parent = d.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
        children
            .entry(parent.to_string())
            .or_default()
            .push(d.clone());
    }
    for list in children.values_mut() {
        list.sort();
    }
    children
}

#[allow(dead_code)]
fn direct_child_dirs(dirs: &HashSet<String>, parent: &str) -> Vec<String> {
    if parent.is_empty() {
        dirs.iter()
            .filter(|d| !d.is_empty() && !d.contains('/'))
            .cloned()
            .collect()
    } else {
        let prefix = format!("{parent}/");
        dirs.iter()
            .filter(|d| {
                d.strip_prefix(&prefix)
                    .is_some_and(|rest| !rest.is_empty() && !rest.contains('/'))
            })
            .cloned()
            .collect()
    }
}

/// New raw target for a link whose destination moved. Preserves the author's
/// style: wiki path/basename form + extension presence; md links become a
/// fresh relative path.
fn new_raw_for(old_raw: &str, kind: &str, src_dir_now: &str, new_dst: &str) -> String {
    match kind {
        "md" => {
            if old_raw.starts_with('/') {
                format!("/{new_dst}")
            } else {
                relative_path(src_dir_now, new_dst)
            }
        }
        _ => {
            let had_ext = ends_with_md_ci(old_raw);
            let stripped = if had_ext {
                new_dst.to_string()
            } else {
                new_dst.strip_suffix(".md").unwrap_or(new_dst).to_string()
            };
            if old_raw.starts_with('/') {
                format!("/{stripped}")
            } else if old_raw.contains('/') {
                stripped
            } else {
                // Basename style — keep it short.
                let base = stripped.rsplit('/').next().unwrap_or(&stripped);
                base.to_string()
            }
        }
    }
}

/// `styled` if it resolves (from `src`) to `dst`; otherwise the full vault
/// path, then the `/`-absolute form — so a rewrite never retargets a link to a
/// different note that happens to share the shortened name.
fn resolving_raw(ix: &ResolveIndex, src: &str, kind: &str, styled: String, dst: &str) -> String {
    let lands = |cand: &str| ix.resolve(src, cand).as_deref() == Some(dst);
    if lands(&styled) {
        return styled;
    }
    let full = if kind == "md" || ends_with_md_ci(&styled) {
        dst.to_string()
    } else {
        dst.strip_suffix(".md").unwrap_or(dst).to_string()
    };
    let absolute = format!("/{full}");
    if lands(&full) {
        full
    } else if lands(&absolute) {
        absolute
    } else {
        styled
    }
}

#[inline]
pub(crate) fn ends_with_md_ci(path: &str) -> bool {
    let b = path.as_bytes();
    b.len() >= 3 && b[b.len() - 3..].eq_ignore_ascii_case(b".md")
}

/// Relative path from `from_dir` (vault-relative dir, "" = root) to `to`.
fn relative_path(from_dir: &str, to: &str) -> String {
    let from_parts: Vec<&str> = if from_dir.is_empty() {
        vec![]
    } else {
        from_dir.split('/').collect()
    };
    let to_parts: Vec<&str> = to.split('/').collect();
    let common = from_parts
        .iter()
        .zip(to_parts.iter())
        .take_while(|(a, b)| a == b)
        .count();
    let ups = from_parts.len() - common;
    let mut out: Vec<String> = std::iter::repeat_n("..".to_string(), ups).collect();
    out.extend(to_parts[common..].iter().map(|s| s.to_string()));
    out.join("/")
}

/// Subsequence fuzzy score (mirrors `fuzzyMatch` in
/// `ui/src/lib/commandSearch.ts`): boundary + consecutive bonuses, gap
/// penalty. `None` when not a subsequence. Zero-allocation ASCII fast path +
/// zero-allocation Unicode iterator fallback.
pub(crate) fn fuzzy_score(query: &str, cand: &str) -> Option<f32> {
    if query.is_empty() {
        return Some(0.0);
    }
    if query.is_ascii() && cand.is_ascii() {
        let q = query.as_bytes();
        let c = cand.as_bytes();
        if q.len() > c.len() {
            return None;
        }
        let mut score = 0.0f32;
        let mut qi = 0usize;
        let mut last_hit: Option<usize> = None;
        for (i, &ch) in c.iter().enumerate() {
            if qi < q.len() && ch.eq_ignore_ascii_case(&q[qi]) {
                let boundary = i == 0 || matches!(c[i - 1], b' ' | b'/' | b'-' | b'_' | b'.');
                score += 1.0
                    + if boundary { 1.5 } else { 0.0 }
                    + if last_hit == Some(i.wrapping_sub(1)) {
                        1.0
                    } else {
                        0.0
                    };
                last_hit = Some(i);
                qi += 1;
                if qi == q.len() {
                    break;
                }
            }
        }
        if qi < q.len() {
            return None;
        }
        return Some(score - (c.len() as f32) * 0.01);
    }
    let mut q_iter = query.chars();
    let mut cur_q = q_iter.next();
    let mut score = 0.0f32;
    let mut last_hit: Option<usize> = None;
    let mut prev: Option<char> = None;
    let mut c_len = 0usize;
    for (i, ch) in cand.chars().enumerate() {
        c_len = i + 1;
        if let Some(qch) = cur_q {
            if ch.eq_ignore_ascii_case(&qch) {
                let boundary = i == 0 || matches!(prev, Some(' ' | '/' | '-' | '_' | '.'));
                score += 1.0
                    + if boundary { 1.5 } else { 0.0 }
                    + if last_hit == Some(i.wrapping_sub(1)) {
                        1.0
                    } else {
                        0.0
                    };
                last_hit = Some(i);
                cur_q = q_iter.next();
            }
        }
        prev = Some(ch);
    }
    if cur_q.is_some() {
        return None;
    }
    // Shorter candidates win ties.
    Some(score - (c_len as f32) * 0.01)
}

/// Build a safe FTS5 MATCH expression: quoted `"phrase words"` stay exact
/// adjacent phrases in FTS5; unquoted terms become `"term"*` prefix matches.
pub(crate) fn fts_expr(text: &str) -> String {
    let mut out = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(&ch) = chars.peek() {
        if ch.is_whitespace() {
            chars.next();
            continue;
        }
        if ch == '"' {
            chars.next();
            let mut phrase = String::new();
            for c in chars.by_ref() {
                if c == '"' {
                    break;
                }
                phrase.push(c);
            }
            let mut quoted = String::with_capacity(phrase.len() + 2);
            quoted.push('"');
            for (i, word) in phrase.split_whitespace().enumerate() {
                if i > 0 {
                    quoted.push(' ');
                }
                quoted.push_str(word);
            }
            if quoted.len() > 1 {
                quoted.push('"');
                out.push(quoted);
            }
        } else {
            let mut term = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_whitespace() || c == '"' {
                    break;
                }
                term.push(c);
                chars.next();
            }
            if !term.is_empty() {
                out.push(format!("\"{term}\"*"));
            }
        }
    }
    out.join(" ")
}

/// rustix uses signed nanoseconds on macOS, unsigned c_ulong/u32 on Linux.
/// Valid stat nanoseconds are below one billion, so both fit our signed index.
#[allow(clippy::unnecessary_cast)] // Stat field widths/signedness vary by target.
pub(crate) fn stat_mtime_ns(stat: &rustix::fs::Stat) -> i64 {
    (stat.st_mtime as i64)
        .saturating_mul(1_000_000_000)
        .saturating_add(stat.st_mtime_nsec as i64)
}

fn hex_sha256(b: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(b);
    hex::encode(h.finalize())
}

fn slug(s: &str) -> String {
    let mut out: String = s
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '-' })
        .collect();
    while out.contains("--") {
        out = out.replace("--", "-");
    }
    out.trim_matches('-').to_string()
}

/// Open `abs` without following a symlink or blocking on a FIFO, verify it is
/// a regular file, and check its length is at most `cap` bytes.
fn open_regular_file_capped_sync(
    abs: &Path,
    rel: &str,
    cap: usize,
) -> Result<(std::fs::File, u64)> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(
            (rustix::fs::OFlags::NONBLOCK | rustix::fs::OFlags::NOFOLLOW).bits() as i32,
        );
    }

    let file = options.open(abs).map_err(|e| {
        #[cfg(unix)]
        if e.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error()) {
            return Error::Forbidden(format!("asset {rel}: symlink refused"));
        }
        match e.kind() {
            std::io::ErrorKind::NotFound => Error::NotFound(format!("asset {rel}")),
            std::io::ErrorKind::PermissionDenied => {
                Error::Forbidden(format!("asset {rel}: permission denied"))
            }
            _ => Error::Internal(format!("open asset {rel}: {e}")),
        }
    })?;

    let meta = file
        .metadata()
        .map_err(|e| Error::Internal(format!("stat asset {rel}: {e}")))?;
    if !meta.is_file() {
        return if meta.is_dir() {
            Err(Error::NotFound(format!("asset {rel}")))
        } else {
            Err(Error::Forbidden(format!("asset {rel}: not a regular file")))
        };
    }

    let len = meta.len();
    if len > cap as u64 {
        return Err(Error::PayloadTooLarge(format!(
            "asset {rel} exceeds {cap} byte limit"
        )));
    }
    Ok((file, len))
}

/// Open `abs` without following a symlink or blocking on a FIFO, verify it is
/// a regular file, and read at most `cap` bytes (reading `cap + 1` to detect
/// truncation without loading an unbounded file into memory).
fn read_regular_file_capped_sync(abs: &Path, rel: &str, cap: usize) -> Result<Vec<u8>> {
    use std::io::Read;

    let (file, _) = open_regular_file_capped_sync(abs, rel, cap)?;

    let mut bytes = Vec::with_capacity(cap.min(64 * 1024));
    file.take(cap as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| Error::Internal(format!("read asset {rel}: {e}")))?;
    if bytes.len() > cap {
        return Err(Error::PayloadTooLarge(format!(
            "asset {rel} exceeds {cap} byte limit"
        )));
    }
    Ok(bytes)
}

#[cfg(test)]
mod asset_read_tests {
    use super::*;

    #[test]
    fn read_regular_file_capped_enforces_cap_and_regular_files() {
        let td = tempfile::tempdir().unwrap();
        let ok = td.path().join("ok.bin");
        std::fs::write(&ok, b"12345").unwrap();
        assert_eq!(
            read_regular_file_capped_sync(&ok, "ok.bin", 5).unwrap(),
            b"12345"
        );

        let big = td.path().join("big.bin");
        std::fs::write(&big, b"123456").unwrap();
        assert!(matches!(
            read_regular_file_capped_sync(&big, "big.bin", 5),
            Err(Error::PayloadTooLarge(_))
        ));

        let sub = td.path().join("subdir");
        std::fs::create_dir(&sub).unwrap();
        assert!(matches!(
            read_regular_file_capped_sync(&sub, "subdir", 5),
            Err(Error::NotFound(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn read_regular_file_capped_refuses_symlink_with_o_nofollow() {
        let td = tempfile::tempdir().unwrap();
        let target = td.path().join("real.txt");
        std::fs::write(&target, b"secret").unwrap();
        let link = td.path().join("link.txt");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let err = read_regular_file_capped_sync(&link, "link.txt", 1024).unwrap_err();
        assert!(
            matches!(err, Error::Forbidden(_)),
            "expected Forbidden on symlink open, got {err:?}"
        );
    }

    #[test]
    fn fts_expr_filters_empty_quote_stripped_tokens() {
        assert_eq!(fts_expr("\""), "");
        assert_eq!(fts_expr("\"\" \"\"\""), "");
        // Unquoted terms are prefix matches; a quoted run stays an exact phrase
        // (an unterminated quote runs to the end of the text).
        assert_eq!(fts_expr("alpha \" beta"), "\"alpha\"* \"beta\"");
        assert_eq!(fts_expr("\"hello\" \"world\""), "\"hello\" \"world\"");
        assert_eq!(
            fts_expr("deploy \"rollback  plan\" now"),
            "\"deploy\"* \"rollback plan\" \"now\"*"
        );
    }

    #[test]
    fn text_parent_rejects_traversal_and_invalid_segments() {
        let td = tempfile::tempdir().unwrap();
        let root = td.path().to_string_lossy().to_string();
        for bad in [
            "../outside.md",
            "a/../b.md",
            "a/..",
            "./note.md",
            "a/./b.md",
            "",
            "/leading.md",
            "a//b.md",
            "a/trailing/",
        ] {
            let err = VaultEngine::text_parent(&root, bad).unwrap_err();
            assert!(
                matches!(err, Error::Forbidden(_)),
                "expected Forbidden for {bad:?}, got {err:?}"
            );
        }
    }

    #[test]
    fn parse_search_query_extracts_okf_predicates_and_preserves_terms() {
        let p = parse_search_query(
            "status:stable TYPE:runbook stale:true orphan:false links-to:arch/api.md tag:#ops deploy",
            None,
            None,
            None,
        );
        assert_eq!(p.okf_status.as_deref(), Some("stable"));
        assert_eq!(p.okf_type.as_deref(), Some("runbook"));
        assert_eq!(p.stale, Some(true));
        assert_eq!(p.orphan, Some(false));
        assert_eq!(p.links_to.as_deref(), Some("arch/api.md"));
        assert_eq!(p.tag.as_deref(), Some("ops"));
        assert_eq!(p.text, "deploy");
    }

    #[tokio::test]
    async fn search_structured_okf_predicates_work_with_fts_and_links() {
        let td = tempfile::tempdir().unwrap();
        let root = td.path();
        std::fs::create_dir_all(root.join("ops")).unwrap();
        std::fs::write(
            root.join("ops/runbook.md"),
            "---\ntype: runbook\nstatus: stable\nreview_at: 2099-01-01\ntags: [ops]\n---\n# Deploy Runbook\n\nSee [[target]] for architecture.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("ops/legacy.md"),
            "---\ntype: runbook\nstatus: draft\nreview_at: 2020-01-01\ntags: [ops]\n---\n# Legacy Deploy\n\nOld deployment steps.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("ops/flagged-stale.md"),
            "---\ntype: note\nstatus: stale\n---\n# Stale Note\n\nNeeds refresh.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("target.md"),
            "---\ntype: reference\nstatus: stable\n---\n# Target Architecture\n\nReferenced by runbook.\n",
        )
        .unwrap();

        let pool = otto_state::db::test_pool().await;
        let eng = Arc::new(VaultEngine::new(pool));
        let v = eng
            .register(
                "ws1",
                "Vault",
                Some(root.to_str().unwrap().to_string()),
                false,
            )
            .await
            .unwrap();
        eng.scan(v.id).await.unwrap();
        let paths = |hits: Vec<SearchHit>| -> Vec<String> {
            let mut p: Vec<String> = hits.into_iter().map(|h| h.path).collect();
            p.sort();
            p
        };

        // status:stable + free-text term
        let stable_deploy = eng
            .search(
                "ws1",
                v.id,
                &SearchReq {
                    query: "status:stable deploy".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(paths(stable_deploy), vec!["ops/runbook.md"]);

        // stale:true catches both past review_at and status:stale
        let stale = eng
            .search(
                "ws1",
                v.id,
                &SearchReq {
                    query: "stale:true".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(paths(stale), vec!["ops/flagged-stale.md", "ops/legacy.md"]);

        // orphan:false returns only target.md (inbound link from ops/runbook.md)
        let linked = eng
            .search(
                "ws1",
                v.id,
                &SearchReq {
                    query: "orphan:false".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(paths(linked), vec!["target.md"]);

        // orphan:true excludes target.md
        let orphans = eng
            .search(
                "ws1",
                v.id,
                &SearchReq {
                    query: "orphan:true".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(
            paths(orphans),
            vec!["ops/flagged-stale.md", "ops/legacy.md", "ops/runbook.md"]
        );

        // links-to:target returns ops/runbook.md
        let links_to = eng
            .search(
                "ws1",
                v.id,
                &SearchReq {
                    query: "links-to:target".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(paths(links_to), vec!["ops/runbook.md"]);
    }

    #[tokio::test]
    async fn search_links_to_variants_and_skip_snippets_parity() {
        let td = tempfile::tempdir().unwrap();
        let root = td.path();
        std::fs::create_dir_all(root.join("svc/sub")).unwrap();
        std::fs::create_dir_all(root.join("other/sub")).unwrap();
        std::fs::write(
            root.join("svc/sub/api.md"),
            "---\ntype: service\nstatus: stable\n---\n# Service API\n\nPrimary endpoint specification.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("other/sub/api.md"),
            "---\ntype: service\nstatus: draft\n---\n# Other API\n\nSecondary endpoint specification.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("caller-svc.md"),
            "# Caller Svc\n\nLinks to [[svc/sub/api.md]] and [[ghost-target]].\n",
        )
        .unwrap();
        std::fs::write(
            root.join("caller-other.md"),
            "# Caller Other\n\nLinks to [other](other/sub/api.md).\n",
        )
        .unwrap();

        let pool = otto_state::db::test_pool().await;
        let eng = Arc::new(VaultEngine::new(pool));
        let v = eng
            .register(
                "ws1",
                "Vault",
                Some(root.to_str().unwrap().to_string()),
                false,
            )
            .await
            .unwrap();
        eng.scan(v.id).await.unwrap();
        let paths = |hits: Vec<SearchHit>| -> Vec<String> {
            let mut p: Vec<String> = hits.into_iter().map(|h| h.path).collect();
            p.sort();
            p
        };

        // 1. Exact path with slash + .md
        assert_eq!(
            paths(
                eng.search(
                    "ws1",
                    v.id,
                    &SearchReq {
                        query: "links-to:svc/sub/api.md".into(),
                        ..Default::default()
                    },
                )
                .await
                .unwrap()
            ),
            vec!["caller-svc.md"]
        );
        // 2. Suffix path with slash + .md matches both svc/sub/api.md and other/sub/api.md
        assert_eq!(
            paths(
                eng.search(
                    "ws1",
                    v.id,
                    &SearchReq {
                        query: "links-to:sub/api.md".into(),
                        ..Default::default()
                    },
                )
                .await
                .unwrap()
            ),
            vec!["caller-other.md", "caller-svc.md"]
        );
        // 3. Path with slash, without .md
        assert_eq!(
            paths(
                eng.search(
                    "ws1",
                    v.id,
                    &SearchReq {
                        query: "links-to:other/sub/api".into(),
                        ..Default::default()
                    },
                )
                .await
                .unwrap()
            ),
            vec!["caller-other.md"]
        );
        // 4. Bare filename with .md and without .md
        assert_eq!(
            paths(
                eng.search(
                    "ws1",
                    v.id,
                    &SearchReq {
                        query: "links-to:api.md".into(),
                        ..Default::default()
                    },
                )
                .await
                .unwrap()
            ),
            vec!["caller-other.md", "caller-svc.md"]
        );
        assert_eq!(
            paths(
                eng.search(
                    "ws1",
                    v.id,
                    &SearchReq {
                        query: "links-to:api".into(),
                        ..Default::default()
                    },
                )
                .await
                .unwrap()
            ),
            vec!["caller-other.md", "caller-svc.md"]
        );
        // 5. Unresolved raw_target match
        assert_eq!(
            paths(
                eng.search(
                    "ws1",
                    v.id,
                    &SearchReq {
                        query: "links-to:ghost-target".into(),
                        ..Default::default()
                    },
                )
                .await
                .unwrap()
            ),
            vec!["caller-svc.md"]
        );
        // 6. Creating ghost-target.md reconciles the unresolved link via indexed links_mentioning
        eng.write_note(
            "ws1",
            v.id,
            "ghost-target.md",
            "# Ghost\n\nNow exists.\n",
            None,
        )
        .await
        .unwrap();
        let out = eng.store.outgoing(v.id, "caller-svc.md").await.unwrap();
        assert!(
            out.iter().any(|l| l.raw_target == "ghost-target"
                && l.dst_path.as_deref() == Some("ghost-target.md")),
            "newly created note should resolve existing link via links_mentioning: {out:?}"
        );

        // 7. include_snippets: false skips disk reads (leaves snippets empty & does not touch snippet_cache)
        let req = SearchReq {
            query: "endpoint".into(),
            limit: 10,
            ..Default::default()
        };
        let fast_hits = eng
            .search_with_opts(
                "ws1",
                v.id,
                &req,
                SearchOpts {
                    include_snippets: false,
                },
            )
            .await
            .unwrap();
        assert_eq!(fast_hits.len(), 2);
        assert!(
            fast_hits.iter().all(|h| h.snippet.is_empty()),
            "include_snippets=false must not read snippets: {fast_hits:?}"
        );
        assert!(
            eng.search_index.snippet_cache.lock().unwrap().is_empty(),
            "include_snippets=false must not touch fill_snippets / snippet_cache"
        );
        // With snippets enabled, same hit paths & populated snippets
        let full_hits = eng.search("ws1", v.id, &req).await.unwrap();
        assert_eq!(paths(fast_hits), paths(full_hits.clone()));
        assert!(full_hits.iter().any(|h| !h.snippet.is_empty()));
    }
}

#[derive(Debug, Default)]
struct ParsedSearchQuery {
    tag: Option<String>,
    path_prefix: Option<String>,
    okf_type: Option<String>,
    okf_status: Option<String>,
    stale: Option<bool>,
    orphan: Option<bool>,
    links_to: Option<String>,
    text: String,
}

fn parse_bool_predicate(val: &str) -> Option<bool> {
    match val.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Some(true),
        "false" | "0" | "no" => Some(false),
        _ => None,
    }
}

/// Split a search query into tokens, keeping double-quoted phrases (`"a b"`)
/// and quoted predicate values (`path:"Team Docs/"`) intact as single tokens.
fn tokenize_search_query(query: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    for ch in query.chars() {
        if ch == '"' {
            in_quotes = !in_quotes;
            cur.push(ch);
        } else if ch.is_whitespace() && !in_quotes {
            if !cur.is_empty() {
                tokens.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

fn strip_outer_quotes(val: &str) -> &str {
    val.strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or_else(|| val.trim_matches('"'))
}

fn parse_search_query(
    query: &str,
    mut tag: Option<String>,
    mut path_prefix: Option<String>,
    mut okf_type: Option<String>,
) -> ParsedSearchQuery {
    let mut okf_status = None;
    let mut stale = None;
    let mut orphan = None;
    let mut links_to = None;
    let mut terms: Vec<String> = Vec::new();
    for tok in tokenize_search_query(query) {
        if let Some((key, raw_val)) = tok.split_once(':') {
            let val = strip_outer_quotes(raw_val);
            match key.to_ascii_lowercase().as_str() {
                "tag" if !val.is_empty() => {
                    tag = Some(val.trim_start_matches('#').to_string());
                    continue;
                }
                "path" if !val.is_empty() => {
                    path_prefix = Some(val.to_string());
                    continue;
                }
                "type" if !val.is_empty() => {
                    okf_type = Some(val.to_string());
                    continue;
                }
                "status" if !val.is_empty() => {
                    okf_status = Some(val.to_string());
                    continue;
                }
                "stale" => {
                    if let Some(b) = parse_bool_predicate(val) {
                        stale = Some(b);
                        continue;
                    }
                }
                "orphan" => {
                    if let Some(b) = parse_bool_predicate(val) {
                        orphan = Some(b);
                        continue;
                    }
                }
                "links-to" | "links_to" if !val.is_empty() => {
                    links_to = Some(val.to_string());
                    continue;
                }
                _ => {}
            }
        }
        terms.push(tok);
    }
    ParsedSearchQuery {
        tag,
        path_prefix,
        okf_type,
        okf_status,
        stale,
        orphan,
        links_to,
        text: terms.join(" "),
    }
}

#[cfg(test)]
#[path = "performance_tests.rs"]
mod performance_tests;

#[cfg(test)]
#[path = "durability_tests.rs"]
mod durability_tests;

#[cfg(test)]
#[path = "rename_tests.rs"]
mod rename_tests;

#[cfg(test)]
mod graph_json_tests {
    use super::*;

    #[tokio::test]
    async fn concurrent_graph_json_shares_single_flight_serialization() {
        let engine = Arc::new(VaultEngine::new(otto_state::db::test_pool().await));
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.md"), "# A\n[[b]]").unwrap();
        std::fs::write(dir.path().join("b.md"), "# B").unwrap();
        let id = engine
            .store
            .create_vault("ws", "T", dir.path().to_str().unwrap(), false)
            .await
            .unwrap();
        engine.scan(id).await.unwrap();
        let opts = GraphOpts::default();
        let mut tasks = tokio::task::JoinSet::new();
        for _ in 0..8 {
            let e = Arc::clone(&engine);
            let o = opts.clone();
            tasks.spawn(async move { e.graph_json("ws", id, &o).await.unwrap() });
        }
        let mut results = Vec::new();
        while let Some(res) = tasks.join_next().await {
            results.push(res.unwrap());
        }
        assert_eq!(engine.graph_builds.load(Ordering::Relaxed), 1);
        let first_ptr = results[0].as_ptr();
        assert!(results
            .iter()
            .all(|b| b.as_ptr() == first_ptr && !b.is_empty()));
    }

    #[tokio::test]
    async fn sweep_idle_drops_vault_indexes_and_rehydrates_on_demand() {
        let engine = VaultEngine::new(otto_state::db::test_pool().await);
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("note.md"), "# Idle Evict\nhello").unwrap();
        let id = engine
            .store
            .create_vault("ws", "Idle", dir.path().to_str().unwrap(), false)
            .await
            .unwrap();
        engine.scan(id).await.unwrap();
        // Hydrate index cache.
        let state = engine.index_state(id);
        state.ensure(&engine.store, id).await.unwrap();
        assert!(state.cache.read().unwrap().is_some());
        // With large TTL, active vault stays resident.
        assert_eq!(
            engine.sweep_idle_with_ttl(std::time::Duration::from_secs(3600)),
            0
        );
        assert!(state.cache.read().unwrap().is_some());
        // With zero TTL, derived VaultIndexes are dropped to reclaim RSS.
        assert_eq!(engine.sweep_idle_with_ttl(std::time::Duration::ZERO), 1);
        assert!(state.cache.read().unwrap().is_none());
        // Next read transparently re-hydrates from SQLite.
        state.ensure(&engine.store, id).await.unwrap();
        assert!(state.cache.read().unwrap().is_some());
    }

    #[tokio::test]
    async fn engine_recovers_after_poisoned_registry_locks() {
        let engine = Arc::new(VaultEngine::new(otto_state::db::test_pool().await));
        let poison = engine.clone();
        let _ = std::thread::spawn(move || {
            let _a = poison.indexes.lock().unwrap();
            let _b = poison.last_scan.lock().unwrap();
            let _c = poison.graph_cache.lock().unwrap();
            let _d = poison.status_counts.lock().unwrap();
            panic!("intentional poison");
        })
        .join();
        let _state = engine.index_state(42);
        assert_eq!(engine.sweep_idle_with_ttl(std::time::Duration::ZERO), 0);
    }
}
