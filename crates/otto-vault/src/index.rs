//! Warm, mutable lookup indexes and the publication boundary shared by API
//! mutations and external scans. No source files are owned by these caches.
use crate::{
    resolve::ResolveIndex,
    store::{NoteRow, Store},
    types::DirEntry,
};
use otto_core::{Error, Result};
use sqlx::Row;
use std::collections::{BTreeMap, HashMap};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Mutex, RwLock,
};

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
    pub resolver: ResolveIndex,
    directories: HashMap<String, BTreeMap<String, DirEntry>>,
}
impl VaultIndexes {
    pub fn upsert(&mut self, record: IndexRecord) {
        let added = !self.records.contains_key(&record.path);
        let parent = record.path.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
        self.directories
            .entry(parent.into())
            .or_default()
            .insert(record.path.clone(), record.entry());
        if added {
            self.resolver.insert(record.path.clone());
            for (i, _) in record.path.match_indices('/') {
                let path = &record.path[..i];
                let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
                let entry = self
                    .directories
                    .entry(parent.into())
                    .or_default()
                    .entry(path.into())
                    .or_insert_with(|| DirEntry {
                        path: path.into(),
                        name: name.into(),
                        kind: "dir".into(),
                        children: 0,
                        title: None,
                        okf_type: None,
                        reserved: false,
                    });
                entry.children += 1;
            }
        }
        self.records.insert(record.path.clone(), record);
    }
    pub fn remove(&mut self, path: &str) {
        if self.records.remove(path).is_none() {
            return;
        }
        self.resolver.remove(path);
        let parent = path.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
        if let Some(entries) = self.directories.get_mut(parent) {
            entries.remove(path);
        }
        for (i, _) in path.match_indices('/').rev() {
            let prefix = &path[..i];
            let parent = prefix.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
            if let Some(entries) = self.directories.get_mut(parent) {
                if let Some(entry) = entries.get_mut(prefix) {
                    entry.children -= 1;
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
    retired: AtomicBool,
    pub links_dirty: AtomicBool,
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
        self.check_active()?;
        if self.cache.read().unwrap().is_some() {
            return Ok(());
        }
        let _guard = self.publication.lock().await;
        self.check_active()?;
        if self.cache.read().unwrap().is_some() {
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
        // A cold rebuild also repairs an interrupted previous process scan.
        self.links_dirty.store(true, Ordering::Relaxed);
        *self.cache.write().unwrap() = Some(cache);
        Ok(())
    }
    pub fn start_scan(&self) -> u64 {
        let mut fence = self.fence.lock().unwrap();
        fence.active = true;
        fence.paths.clear();
        self.epoch.load(Ordering::Relaxed)
    }
    pub fn finish_scan(&self) {
        let mut fence = self.fence.lock().unwrap();
        fence.active = false;
        fence.paths.clear();
    }
    /// Prefixes match directory boundaries. Call before every structural move
    /// and include rewritten sources outside the moved directory.
    pub fn mutated(&self, paths: &[&str]) {
        let epoch = self.epoch.fetch_add(1, Ordering::Relaxed) + 1;
        let mut fence = self.fence.lock().unwrap();
        if fence.active {
            for path in paths {
                fence.paths.insert((*path).into(), epoch);
            }
        }
    }
    pub fn changed_since(&self, path: &str, epoch: u64) -> bool {
        self.fence
            .lock()
            .unwrap()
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
        let mut dirs = self.disk_dirs.lock().unwrap();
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
            let mut children = self.disk_dir_children.lock().unwrap();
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
        self.disk_dirs.lock().unwrap().clear();
        self.disk_dir_children.lock().unwrap().clear();
        self.invalidate();
    }
    pub fn invalidate(&self) {
        *self.cache.write().unwrap() = None;
    }
}
fn db_error(e: sqlx::Error) -> Error {
    Error::Internal(format!("Vault index: {e}"))
}
