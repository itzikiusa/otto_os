//! Warm, mutable lookup indexes and the publication boundary shared by API
//! mutations and external scans. No source files are owned by these caches.
use crate::{
    resolve::ResolveIndex,
    store::{NoteRow, Store},
    types::DirEntry,
};
use otto_core::{Error, Result};
use sqlx::Row;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Mutex, RwLock,
};

/// Max added/removed paths in a single structural delta that qualify for
/// targeted indexed link reconciliation (`links_mentioning` + `dst_path IN`)
/// before falling back to a full `all_links_full` pass.
pub(crate) const TARGETED_RECONCILE_MAX_PATHS: usize = 50;

/// ASCII plain stem eligible for indexed `links_mentioning` lookup.
/// Non-ASCII or special characters that markdown links might percent-encode
/// return `None` so callers safely fall back to full link reconciliation.
pub(crate) fn plain_mention_stem(path: &str) -> Option<String> {
    let file = path.rsplit('/').next().unwrap_or(path);
    let stem = if file.len() >= 3 && file[file.len() - 3..].eq_ignore_ascii_case(".md") {
        &file[..file.len() - 3]
    } else {
        file
    };
    let plain = !stem.is_empty()
        && stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b));
    plain.then(|| stem.to_ascii_lowercase())
}

#[derive(Default, Clone)]
pub(crate) enum DirtyLinkScope {
    #[default]
    Clean,
    Targeted {
        added: HashSet<String>,
        removed: HashSet<String>,
    },
    Full,
}

#[derive(Clone)]
pub(crate) struct IndexRecord {
    pub path: String,
    pub title: Option<String>,
    pub kind: String,
    pub okf_type: Option<String>,
    pub reserved: bool,
    pub aliases: Vec<String>,
    /// Last-modified timestamp (nanoseconds since UNIX epoch), used to rank
    /// empty-query Quick Switcher results by recency (`mtime_ns DESC`).
    pub mtime_ns: i64,
    /// Hash of everything the graph reads from this note (title, type,
    /// reserved, tags, link targets). `None` = unknown (hydrated from the DB),
    /// so the first re-index of such a note counts as a graph change.
    pub graph_sig: Option<u64>,
    /// Hash of `tags_json` and full outgoing link attributes; unchanged prose
    /// autosaves skip deleting and reinserting tags/links in SQLite.
    pub tags_links_sig: Option<u64>,
    /// Lower-cased switcher candidates `[title, path, aliases…]`, built once
    /// per (re)index instead of per record per keystroke (F8).
    pub search_lc: Vec<String>,
}
impl IndexRecord {
    pub fn with_search(mut self) -> Self {
        self.search_lc = std::iter::once(self.title.as_deref().unwrap_or(""))
            .chain(std::iter::once(self.path.as_str()))
            .chain(self.aliases.iter().map(String::as_str))
            .map(str::to_lowercase)
            .collect();
        self
    }
    #[allow(dead_code)]
    pub fn note(row: &NoteRow) -> Self {
        Self {
            path: row.path.clone(),
            title: Some(row.title.clone()),
            kind: "note".into(),
            okf_type: row.okf_type.clone(),
            reserved: row.reserved,
            aliases: serde_json::from_str(&row.aliases_json).unwrap_or_default(),
            mtime_ns: row.mtime_ns,
            graph_sig: None,
            tags_links_sig: None,
            search_lc: Vec::new(),
        }
        .with_search()
    }
    pub fn from_prepared(note: &crate::prepare::PreparedNote) -> Self {
        let row = &note.row;
        Self {
            path: row.path.clone(),
            title: Some(row.title.clone()),
            kind: "note".into(),
            okf_type: row.okf_type.clone(),
            reserved: row.reserved,
            aliases: note.aliases.clone(),
            mtime_ns: row.mtime_ns,
            graph_sig: None,
            tags_links_sig: None,
            search_lc: Vec::new(),
        }
        .with_search()
    }
    pub fn file(path: String) -> Self {
        Self {
            path,
            title: None,
            kind: "file".into(),
            okf_type: None,
            reserved: false,
            aliases: vec![],
            mtime_ns: 0,
            graph_sig: None,
            tags_links_sig: None,
            search_lc: Vec::new(),
        }
    }
    fn entry(&self) -> DirEntry {
        DirEntry {
            path: self.path.clone(),
            name: self.path.rsplit('/').next().unwrap_or(&self.path).into(),
            title: self.title.clone(),
            kind: self.kind.clone(),
            okf_type: self.okf_type.clone(),
            reserved: self.reserved,
            children: 0,
        }
    }
}
#[derive(Default)]
pub(crate) struct VaultIndexes {
    pub records: BTreeMap<String, IndexRecord>,
    pub resolver: Arc<ResolveIndex>,
    directories: HashMap<String, BTreeMap<String, DirEntry>>,
}
impl VaultIndexes {
    pub fn upsert(&mut self, record: IndexRecord) {
        let added = !self.records.contains_key(&record.path);
        let parent = record.path.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
        let dir_entry = record.entry();
        if let Some(entries) = self.directories.get_mut(parent) {
            entries.insert(record.path.clone(), dir_entry);
        } else {
            let mut entries = BTreeMap::new();
            entries.insert(record.path.clone(), dir_entry);
            self.directories.insert(parent.to_string(), entries);
        }
        if added {
            Arc::make_mut(&mut self.resolver).insert(record.path.clone());
            for (i, _) in record.path.match_indices('/') {
                let path = &record.path[..i];
                let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
                if let Some(entries) = self.directories.get_mut(parent) {
                    if let Some(entry) = entries.get_mut(path) {
                        entry.children += 1;
                    } else {
                        entries.insert(
                            path.to_string(),
                            DirEntry {
                                path: path.to_string(),
                                name: name.to_string(),
                                kind: "dir".into(),
                                children: 1,
                                title: None,
                                okf_type: None,
                                reserved: false,
                            },
                        );
                    }
                } else {
                    let mut entries = BTreeMap::new();
                    entries.insert(
                        path.to_string(),
                        DirEntry {
                            path: path.to_string(),
                            name: name.to_string(),
                            kind: "dir".into(),
                            children: 1,
                            title: None,
                            okf_type: None,
                            reserved: false,
                        },
                    );
                    self.directories.insert(parent.to_string(), entries);
                }
            }
        }
        self.records.insert(record.path.clone(), record);
    }
    pub fn remove(&mut self, path: &str) {
        if self.records.remove(path).is_none() {
            return;
        }
        Arc::make_mut(&mut self.resolver).remove(path);
        let parent = path.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
        if let Some(entries) = self.directories.get_mut(parent) {
            entries.remove(path);
        }
        for (i, _) in path.match_indices('/').rev() {
            let prefix = &path[..i];
            let parent = prefix.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
            if let Some(entries) = self.directories.get_mut(parent) {
                if let Some(entry) = entries.get_mut(prefix) {
                    entry.children = entry.children.saturating_sub(1);
                    if entry.children == 0 {
                        entries.remove(prefix);
                        self.directories.remove(prefix);
                    }
                }
            }
        }
    }
    pub fn dir_unsorted(&self, path: &str) -> Vec<DirEntry> {
        self.directories
            .get(path)
            .into_iter()
            .flat_map(|m| m.values().cloned())
            .collect()
    }
}

#[derive(Default)]
struct ScanFence {
    active: bool,
    paths: HashMap<String, u64>,
}
#[derive(Default)]
pub(crate) struct IndexState {
    pub publication: tokio::sync::Mutex<()>,
    pub cache: RwLock<Option<VaultIndexes>>,
    epoch: AtomicU64,
    /// Monotonic milliseconds since process epoch of the last vault index use
    /// (`0` = never touched); drives idle [`VaultIndexes`] eviction.
    last_used_ms: AtomicU64,
    retired: AtomicBool,
    pub links_dirty: AtomicBool,
    dirty_link_scope: Mutex<DirtyLinkScope>,
    /// Physical directories from the last complete scan, including empty
    /// ones. Watchers compare existence here rather than inferring folders
    /// from file descendants, and `/dir` serves child dirs directly from here
    /// while the FSEvents watcher is healthy and `disk_dirs_scanned` is true.
    pub disk_dirs: Mutex<std::collections::HashSet<String>>,
    /// Parent-to-immediate-children index built alongside `disk_dirs` for O(1) folder expansion.
    pub disk_dir_children: Mutex<HashMap<String, Vec<String>>>,
    /// True once at least one complete scan has populated `disk_dirs`.
    pub disk_dirs_scanned: AtomicBool,
    fence: Mutex<ScanFence>,
    #[cfg(test)]
    pub(crate) hydration_pause: Mutex<
        Option<(
            tokio::sync::oneshot::Sender<()>,
            tokio::sync::oneshot::Receiver<()>,
        )>,
    >,
    #[cfg(test)]
    pub(crate) publication_pause: Mutex<
        Option<(
            tokio::sync::oneshot::Sender<()>,
            tokio::sync::oneshot::Receiver<()>,
        )>,
    >,
}
impl IndexState {
    /// The caller must not already hold publication: hydration owns that gate
    /// through its consistent DB snapshot and cache publication.
    pub async fn ensure(&self, store: &Store, vault: i64) -> Result<()> {
        self.touch();
        self.check_active()?;
        if self
            .cache
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
        {
            return Ok(());
        }
        let _guard = self.publication.lock().await;
        self.check_active()?;
        if self
            .cache
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
        {
            return Ok(());
        }
        store.get_vault_metadata(vault).await?;
        #[cfg(test)]
        store.all_reads.fetch_add(1, Ordering::Relaxed);
        let mut tx = store.pool().begin_read().await.map_err(db_error)?;
        let notes = sqlx::query("SELECT path,title,okf_type,reserved,aliases_json,mtime_ns FROM vault_notes WHERE vault_id=? ORDER BY path").bind(vault).fetch_all(&mut *tx).await.map_err(db_error)?;
        let files = sqlx::query_scalar::<_, String>(
            "SELECT path FROM vault_files WHERE vault_id=? ORDER BY path",
        )
        .bind(vault)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        #[cfg(test)]
        {
            let pause = self.hydration_pause.lock().unwrap().take();
            if let Some((started, resume)) = pause {
                let _ = started.send(());
                let _ = resume.await;
            }
        }

        let records: Vec<_> = notes
            .into_iter()
            .map(|r| {
                IndexRecord {
                    path: r.get("path"),
                    title: Some(r.get("title")),
                    kind: "note".into(),
                    okf_type: r.get("okf_type"),
                    reserved: r.get::<i64, _>("reserved") != 0,
                    aliases: serde_json::from_str(&r.get::<String, _>("aliases_json"))
                        .unwrap_or_default(),
                    mtime_ns: r.get("mtime_ns"),
                    graph_sig: None,
                    tags_links_sig: None,
                    search_lc: Vec::new(),
                }
                .with_search()
            })
            .chain(files.into_iter().map(IndexRecord::file))
            .collect();
        let cache = tokio::task::spawn_blocking(move || {
            let mut index = VaultIndexes::default();
            for record in records {
                index.upsert(record);
            }
            index
        })
        .await
        .map_err(|e| Error::Internal(format!("Vault index hydration: {e}")))?;
        // Clean cold hydration preserves `links_dirty` as-is (interrupted scans
        // are flagged by `scan()` when `scan_state != "idle"` or by `IndexRepair`).
        *self.cache.write().unwrap_or_else(|e| e.into_inner()) = Some(cache);
        Ok(())
    }
    pub fn mark_links_dirty_full(&self) {
        *self
            .dirty_link_scope
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = DirtyLinkScope::Full;
        self.links_dirty.store(true, Ordering::Release);
    }
    pub fn mark_links_added(&self, paths: impl IntoIterator<Item = String>) {
        self.mark_links_delta(paths, std::iter::empty());
    }
    pub fn mark_links_removed(&self, paths: impl IntoIterator<Item = String>) {
        self.mark_links_delta(std::iter::empty(), paths);
    }
    fn mark_links_delta(
        &self,
        added_iter: impl IntoIterator<Item = String>,
        removed_iter: impl IntoIterator<Item = String>,
    ) {
        let mut scope = self
            .dirty_link_scope
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut any = false;
        if matches!(*scope, DirtyLinkScope::Clean) {
            *scope = DirtyLinkScope::Targeted {
                added: HashSet::new(),
                removed: HashSet::new(),
            };
        }
        if let DirtyLinkScope::Targeted { added, removed } = &mut *scope {
            let mut promote = false;
            for p in added_iter {
                any = true;
                if plain_mention_stem(&p).is_none() {
                    promote = true;
                }
                added.insert(p);
            }
            for p in removed_iter {
                any = true;
                if plain_mention_stem(&p).is_none() {
                    promote = true;
                }
                removed.insert(p);
            }
            if promote || added.len() + removed.len() > TARGETED_RECONCILE_MAX_PATHS {
                *scope = DirtyLinkScope::Full;
            }
        } else {
            any = true;
        }
        if any {
            self.links_dirty.store(true, Ordering::Release);
        }
    }
    pub fn dirty_link_scope(&self) -> DirtyLinkScope {
        let scope = self
            .dirty_link_scope
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if matches!(scope, DirtyLinkScope::Clean) && self.links_dirty.load(Ordering::Acquire) {
            DirtyLinkScope::Full
        } else {
            scope
        }
    }
    pub fn clear_links_dirty(&self) {
        *self
            .dirty_link_scope
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = DirtyLinkScope::Clean;
        self.links_dirty.store(false, Ordering::Release);
    }

    /// Full link re-resolution offloaded to `spawn_blocking` on an `Arc<ResolveIndex>`
    /// so `cache.read()` is never held across resolution and Tokio workers never stall.
    /// Returns `true` when at least one link destination changed in SQLite.
    pub async fn reconcile_full(&self, store: &Store, id: i64) -> Result<bool> {
        let rows = store.all_links_full(id).await?;
        let resolver = {
            let cache = self.cache.read().unwrap_or_else(|e| e.into_inner());
            let index = cache
                .as_ref()
                .ok_or_else(|| Error::Conflict("Vault index is refreshing; retry".into()))?;
            Arc::clone(&index.resolver)
        };
        let changed = tokio::task::spawn_blocking(move || {
            rows.into_iter()
                .filter_map(|(rowid, src, raw, dst)| {
                    let next = resolver.resolve(&src, &raw);
                    (next != dst).then_some((rowid, next))
                })
                .collect::<Vec<_>>()
        })
        .await
        .map_err(|e| Error::Internal(format!("reconcile links join: {e}")))?;
        if changed.is_empty() {
            return Ok(false);
        }
        store.update_link_destinations(id, &changed).await?;
        Ok(true)
    }

    /// Reconcile links according to `dirty_link_scope()`: targeted indexed
    /// lookups for small deltas (`<= 50` plain-stem paths), full `reconcile_full`
    /// otherwise. Returns `true` when at least one link destination changed.
    pub async fn reconcile_dirty(&self, store: &Store, id: i64) -> Result<bool> {
        match self.dirty_link_scope() {
            DirtyLinkScope::Clean => Ok(false),
            DirtyLinkScope::Full => self.reconcile_full(store, id).await,
            DirtyLinkScope::Targeted { added, removed } => {
                let added_vec: Vec<String> = added.into_iter().collect();
                let removed_vec: Vec<String> = removed.into_iter().collect();
                self.reconcile_delta(store, id, &added_vec, &removed_vec)
                    .await
            }
        }
    }

    /// Targeted indexed link reconciliation for a small set of added/removed paths:
    /// queries only `links_mentioning(stem)` (indexed by `idx_vault_links_raw_base_lc`)
    /// plus `dst_path IN (removed)` (indexed by `idx_vault_links_dst`), falling back
    /// to full `reconcile_full` if `added + removed > 50` or any stem is non-plain.
    pub async fn reconcile_delta(
        &self,
        store: &Store,
        id: i64,
        added: &[String],
        removed: &[String],
    ) -> Result<bool> {
        if added.is_empty() && removed.is_empty() {
            return Ok(false);
        }
        if added.len() + removed.len() > TARGETED_RECONCILE_MAX_PATHS {
            return self.reconcile_full(store, id).await;
        }
        let mut stems = HashSet::new();
        for p in added.iter().chain(removed.iter()) {
            let Some(stem) = plain_mention_stem(p) else {
                return self.reconcile_full(store, id).await;
            };
            stems.insert(stem);
        }

        let mut seen_rowids = HashSet::new();
        let mut candidates: Vec<(i64, String, String, Option<String>)> = Vec::new();
        for stem in stems {
            for row in store.links_mentioning(id, &stem).await? {
                if seen_rowids.insert(row.0) {
                    candidates.push(row);
                }
            }
        }
        if !removed.is_empty() {
            for chunk in removed.chunks(400) {
                let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                    "SELECT rowid, src_path, raw_target, dst_path FROM vault_links WHERE vault_id = ",
                );
                qb.push_bind(id).push(" AND dst_path IN (");
                let mut sep = qb.separated(", ");
                for p in chunk {
                    sep.push_bind(p);
                }
                qb.push(")");
                let rows = qb
                    .build()
                    .fetch_all(store.pool())
                    .await
                    .map_err(|e| Error::Internal(format!("vault.links_by_dst: {e}")))?;
                for r in rows {
                    let rowid: i64 = r.get("rowid");
                    if seen_rowids.insert(rowid) {
                        candidates.push((
                            rowid,
                            r.get("src_path"),
                            r.get("raw_target"),
                            r.get("dst_path"),
                        ));
                    }
                }
            }
        }
        if candidates.is_empty() {
            return Ok(false);
        }

        let resolver = {
            let cache = self.cache.read().unwrap_or_else(|e| e.into_inner());
            let index = cache
                .as_ref()
                .ok_or_else(|| Error::Conflict("Vault index is refreshing; retry".into()))?;
            Arc::clone(&index.resolver)
        };
        let changed = if candidates.len() >= 256 {
            tokio::task::spawn_blocking(move || {
                candidates
                    .into_iter()
                    .filter_map(|(rowid, src, raw, dst)| {
                        let next = resolver.resolve(&src, &raw);
                        (next != dst).then_some((rowid, next))
                    })
                    .collect::<Vec<_>>()
            })
            .await
            .map_err(|e| Error::Internal(format!("reconcile links delta join: {e}")))?
        } else {
            candidates
                .into_iter()
                .filter_map(|(rowid, src, raw, dst)| {
                    let next = resolver.resolve(&src, &raw);
                    (next != dst).then_some((rowid, next))
                })
                .collect::<Vec<_>>()
        };
        if changed.is_empty() {
            return Ok(false);
        }
        store.update_link_destinations(id, &changed).await?;
        Ok(true)
    }
    pub fn start_scan(&self) -> u64 {
        let mut fence = self.fence.lock().unwrap_or_else(|e| e.into_inner());
        fence.active = true;
        fence.paths.clear();
        self.epoch.load(Ordering::Relaxed)
    }
    pub fn finish_scan(&self) {
        let mut fence = self.fence.lock().unwrap_or_else(|e| e.into_inner());
        fence.active = false;
        fence.paths.clear();
    }
    /// Prefixes match directory boundaries. Call before every structural move
    /// and include rewritten sources outside the moved directory.
    pub fn mutated(&self, paths: &[&str]) {
        let epoch = self.epoch.fetch_add(1, Ordering::Relaxed) + 1;
        let mut fence = self.fence.lock().unwrap_or_else(|e| e.into_inner());
        if fence.active {
            for path in paths {
                fence.paths.insert((*path).into(), epoch);
            }
        }
    }
    pub fn changed_since(&self, path: &str, epoch: u64) -> bool {
        self.fence
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .paths
            .iter()
            .any(|(prefix, version)| {
                *version > epoch
                    && (path == prefix
                        || path
                            .strip_prefix(prefix)
                            .is_some_and(|s| s.starts_with('/')))
            })
    }
    pub fn check_active(&self) -> Result<()> {
        if self.retired.load(Ordering::Acquire) {
            return Err(Error::Conflict("Vault was unregistered".into()));
        }
        Ok(())
    }
    pub fn record_disk_dir(&self, rel: &str) {
        if !self.disk_dirs_scanned.load(Ordering::Acquire) {
            return;
        }
        let mut dirs = self.disk_dirs.lock().unwrap_or_else(|e| e.into_inner());
        let mut inserted = Vec::new();
        for (i, _) in rel.match_indices('/') {
            let p = &rel[..i];
            if dirs.insert(p.to_string()) {
                inserted.push(p.to_string());
            }
        }
        if !rel.is_empty() && dirs.insert(rel.to_string()) {
            inserted.push(rel.to_string());
        }
        if !inserted.is_empty() {
            let mut children = self
                .disk_dir_children
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            for d in inserted {
                let parent = d.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
                let list = children.entry(parent.to_string()).or_default();
                if !list.contains(&d) {
                    list.push(d);
                    list.sort();
                }
            }
        }
    }

    /// Caller owns publication; existing scan/read handles cannot republish.
    pub fn retire(&self) {
        self.retired.store(true, Ordering::Release);
        self.disk_dirs_scanned.store(false, Ordering::Release);
        self.disk_dirs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.disk_dir_children
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.invalidate();
    }
    pub fn invalidate(&self) {
        *self.cache.write().unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub fn touch(&self) {
        self.last_used_ms.store(monotonic_ms(), Ordering::Relaxed);
    }

    /// Drop the derived in-memory `VaultIndexes` when this vault has been idle
    /// for at least `ttl` and no scan/hydration holds `publication`. Next
    /// access re-hydrates transparently from SQLite in `<10 ms`.
    pub fn try_evict_idle(&self, ttl: std::time::Duration) -> bool {
        let last = self.last_used_ms.load(Ordering::Relaxed);
        let ttl_ms = ttl.as_millis() as u64;
        if last == 0 || monotonic_ms().saturating_sub(last) < ttl_ms {
            return false;
        }
        let Ok(_pub_guard) = self.publication.try_lock() else {
            return false;
        };
        let last_now = self.last_used_ms.load(Ordering::Relaxed);
        if last_now == 0 || monotonic_ms().saturating_sub(last_now) < ttl_ms {
            return false;
        }
        let mut cache = self.cache.write().unwrap_or_else(|e| e.into_inner());
        if cache.is_some() {
            *cache = None;
            true
        } else {
            false
        }
    }
}

fn monotonic_ms() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let start = *START.get_or_init(std::time::Instant::now);
    (start.elapsed().as_millis() as u64).max(1)
}
fn db_error(e: sqlx::Error) -> Error {
    Error::Internal(format!("Vault index: {e}"))
}

#[cfg(test)]
mod poison_tests {
    use super::*;

    #[test]
    fn index_state_recovers_after_poisoned_locks() {
        let state = Arc::new(IndexState::default());
        let poison = state.clone();
        let _ = std::thread::spawn(move || {
            let _f = poison.fence.lock().unwrap();
            let _c = poison.cache.write().unwrap();
            let _d = poison.disk_dirs.lock().unwrap();
            let _s = poison.dirty_link_scope.lock().unwrap();
            panic!("intentional poison");
        })
        .join();
        let epoch = state.start_scan();
        state.mutated(&["notes/a.md"]);
        assert!(state.changed_since("notes/a.md", epoch));
        state.finish_scan();
        state.mark_links_dirty_full();
        assert!(matches!(state.dirty_link_scope(), DirtyLinkScope::Full));
        state.clear_links_dirty();
        state.retire();
    }
}
