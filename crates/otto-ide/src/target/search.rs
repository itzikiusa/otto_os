//! Fast multi-file search (`files`, `text`, `symbols`, `all`) across primary and
//! attached project roots on local and SSH targets.

use std::cmp::Ordering as CmpOrdering;
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant, SystemTime};

use ignore::WalkState;
use otto_core::{Error, Result};
use regex::{Regex, RegexBuilder};

use crate::types::{IdeSearchItem, IdeSearchItemKind, IdeSearchMode, IdeSearchReq, IdeSearchResp};

use super::fs_ops::{invalidate_dir_listing_cache, resolve_local_existing_in_roots};
pub(super) use super::search_replace::{replace_local_sync, replace_remote_ssh, search_remote_ssh};
use super::{enforce_non_root_path, MAX_SEARCH_FILE_BYTES};

/// Bounded TTL fallback for cached per-root file lists. FS watcher events and
/// local IDE file mutations invalidate/reconcile immediately; this bounds
/// staleness for unwatched roots.
const FILE_INDEX_TTL: Duration = Duration::from_secs(300);
/// Hard cap on cached roots so long-lived daemons cannot grow memory unbounded.
const FILE_INDEX_MAX_ROOTS: usize = 64;
/// Per-file byte cap for inclusion in the in-memory trigram index (`256 KiB`).
/// Files in `(TRIGRAM_MAX_FILE_BYTES..=MAX_SEARCH_FILE_BYTES]` or skipped
/// lockfiles/minified bundles are kept in `unindexed_docs` and always checked
/// during verification so no match is missed.
const TRIGRAM_MAX_FILE_BYTES: u64 = 256 * 1024;
/// Aggregate text byte cap per root for the in-memory trigram index (`24 MiB`).
const TRIGRAM_MAX_TOTAL_BYTES: usize = 24 * 1024 * 1024;
/// Daemon-wide cap on roots simultaneously holding a ready `TrigramIndex`.
const TRIGRAM_MAX_INDEXED_ROOTS: usize = 2;
/// Max incremental dirty/added/removed mutations before forcing a clean root rebuild.
const MAX_DIRTY_OVERLAY: usize = 256;
/// For small unwatched roots (e.g. tiny projects and unit tests), stat-verify
/// `(mtime, len)` on each search so raw external edits without watcher events
/// are never missed.
const SMALL_ROOT_STAT_VERIFY_THRESHOLD: usize = 64;
/// Cap concurrent background trigram warm-up threads across roots to 1 so
/// build scratch buffers never double under concurrent workspace opens.
const MAX_BG_TRIGRAM_BUILDS: usize = 1;

static BG_TRIGRAM_BUILDS: AtomicUsize = AtomicUsize::new(0);
static ACTIVE_SEARCH_WORKERS: AtomicUsize = AtomicUsize::new(0);

/// Skip lockfiles, minified bundles, source maps, and generated assets from
/// trigram indexing (their high-entropy hashes bloat postings tables); they are
/// kept in `unindexed_docs` so search still verifies them directly.
fn is_trigram_skip_file(path: &str) -> bool {
    let base = path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(path)
        .to_ascii_lowercase();
    matches!(
        base.as_str(),
        "cargo.lock"
            | "package-lock.json"
            | "pnpm-lock.yaml"
            | "yarn.lock"
            | "bun.lock"
            | "bun.lockb"
            | "poetry.lock"
            | "gemfile.lock"
            | "composer.lock"
            | "go.sum"
            | "flake.lock"
            | "uv.lock"
            | "pdm.lock"
            | "pipfile.lock"
    ) || base.ends_with(".min.js")
        || base.ends_with(".min.mjs")
        || base.ends_with(".min.css")
        || base.ends_with(".bundle.js")
        || base.ends_with(".chunk.js")
        || base.ends_with(".map")
        || base.ends_with(".svg")
        || base.ends_with(".lock")
}

#[derive(Clone, Hash, PartialEq, Eq)]
struct FileIndexKey {
    raw_root: PathBuf,
    canon_root: PathBuf,
    restricted: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct FileMeta {
    modified: Option<SystemTime>,
    len: u64,
}

/// Compact ASCII-folded byte-trigram inverted index stored in CSR layout
/// (`postings_data` + `(offset, len)` spans) for sub-millisecond candidate
/// narrowing on sparse text/regex queries (`I01`, `I05`).
pub(crate) struct TrigramIndex {
    postings_data: Vec<u32>,
    trigram_spans: HashMap<u32, (u32, u32)>,
    doc_meta: Vec<Option<FileMeta>>,
    /// Files skipped by trigram indexing (oversized `1..=2 MiB` or past the
    /// `150 MiB` budget) that must always be verified directly.
    unindexed_docs: Vec<u32>,
}

#[inline]
fn pack_trigram(b0: u8, b1: u8, b2: u8) -> u32 {
    ((b0.to_ascii_lowercase() as u32) << 16)
        | ((b1.to_ascii_lowercase() as u32) << 8)
        | (b2.to_ascii_lowercase() as u32)
}

type TrigramWorkerOut = (Vec<(u32, u32)>, Vec<(u32, Option<FileMeta>)>, Vec<u32>);

impl TrigramIndex {
    #[allow(clippy::disallowed_methods)]
    pub(crate) fn build(files: &[(PathBuf, String)]) -> Self {
        let total = files.len();
        if total == 0 {
            return Self {
                postings_data: Vec::new(),
                trigram_spans: HashMap::new(),
                doc_meta: Vec::new(),
                unindexed_docs: Vec::new(),
            };
        }

        // Bound background build workers to at most 2 to keep peak scratch RAM low.
        let workers = search_worker_threads().min(2).min(total);
        let next_idx = AtomicUsize::new(0);
        let indexed_bytes = AtomicUsize::new(0);
        let worker_results: Mutex<Vec<TrigramWorkerOut>> = Mutex::new(Vec::with_capacity(workers));
        const CHUNK: usize = 32;

        std::thread::scope(|scope| {
            for _ in 0..workers {
                let next_ref = &next_idx;
                let bytes_ref = &indexed_bytes;
                let results_ref = &worker_results;
                scope.spawn(move || {
                    use std::io::Read;
                    let mut local_pairs: Vec<(u32, u32)> = Vec::new();
                    let mut local_meta: Vec<(u32, Option<FileMeta>)> = Vec::new();
                    let mut local_unindexed: Vec<u32> = Vec::new();
                    let mut scratch: Vec<u8> = Vec::with_capacity(64 * 1024);
                    let mut file_tris: Vec<u32> = Vec::with_capacity(4096);

                    loop {
                        let start = next_ref.fetch_add(CHUNK, Ordering::Relaxed);
                        if start >= total {
                            break;
                        }
                        let end = (start + CHUNK).min(total);
                        for (doc_idx, (_, full_path)) in files[start..end].iter().enumerate() {
                            let doc_id = (start + doc_idx) as u32;
                            let Ok(mut f) = std::fs::File::open(full_path) else {
                                local_meta.push((doc_id, None));
                                continue;
                            };
                            let Ok(meta) = f.metadata() else {
                                local_meta.push((doc_id, None));
                                continue;
                            };
                            let len = meta.len();
                            let fmeta = FileMeta {
                                modified: meta.modified().ok(),
                                len,
                            };
                            if len > MAX_SEARCH_FILE_BYTES {
                                local_meta.push((doc_id, Some(fmeta)));
                                continue;
                            }
                            if len > TRIGRAM_MAX_FILE_BYTES || is_trigram_skip_file(full_path) {
                                local_meta.push((doc_id, Some(fmeta)));
                                local_unindexed.push(doc_id);
                                continue;
                            }
                            if len < 3 {
                                local_meta.push((doc_id, Some(fmeta)));
                                continue;
                            }
                            // Probe the first 4 KiB for binary NULs BEFORE charging
                            // the text byte budget or reading the rest of the file.
                            scratch.clear();
                            if f.by_ref().take(4096).read_to_end(&mut scratch).is_err() {
                                local_meta.push((doc_id, None));
                                continue;
                            }
                            if scratch.contains(&0) {
                                // Binary file — skip without consuming text budget or unindexed_docs.
                                local_meta.push((doc_id, Some(fmeta)));
                                continue;
                            }
                            let file_bytes = len as usize;
                            let mut cur = bytes_ref.load(Ordering::Relaxed);
                            let within_budget = loop {
                                if cur.saturating_add(file_bytes) > TRIGRAM_MAX_TOTAL_BYTES {
                                    break false;
                                }
                                match bytes_ref.compare_exchange_weak(
                                    cur,
                                    cur + file_bytes,
                                    Ordering::Relaxed,
                                    Ordering::Relaxed,
                                ) {
                                    Ok(_) => break true,
                                    Err(actual) => cur = actual,
                                }
                            };
                            if !within_budget {
                                local_meta.push((doc_id, Some(fmeta)));
                                local_unindexed.push(doc_id);
                                continue;
                            }
                            if scratch.len() == 4096 {
                                let rem =
                                    (TRIGRAM_MAX_FILE_BYTES as usize).saturating_sub(scratch.len());
                                if f.take(rem as u64 + 1).read_to_end(&mut scratch).is_err() {
                                    local_meta.push((doc_id, None));
                                    continue;
                                }
                                if scratch.len() as u64 > TRIGRAM_MAX_FILE_BYTES {
                                    local_meta.push((doc_id, Some(fmeta)));
                                    local_unindexed.push(doc_id);
                                    continue;
                                }
                            }
                            local_meta.push((doc_id, Some(fmeta)));
                            if scratch.len() < 3 {
                                continue;
                            }
                            if has_unicode_ascii_fold(&scratch) {
                                local_unindexed.push(doc_id);
                                continue;
                            }
                            file_tris.clear();
                            let mut prev_tri = u32::MAX;
                            for w in scratch.windows(3) {
                                let tri = pack_trigram(w[0], w[1], w[2]);
                                if tri != prev_tri {
                                    file_tris.push(tri);
                                    prev_tri = tri;
                                }
                            }
                            file_tris.sort_unstable();
                            file_tris.dedup();
                            local_pairs.reserve(file_tris.len());
                            for &tri in &file_tris {
                                local_pairs.push((tri, doc_id));
                            }
                        }
                    }

                    // Drop temporary per-file buffers before sorting/merging.
                    drop(scratch);
                    drop(file_tris);
                    local_pairs.sort_unstable();
                    results_ref.lock().unwrap_or_else(|e| e.into_inner()).push((
                        local_pairs,
                        local_meta,
                        local_unindexed,
                    ));
                });
            }
        });

        let parts = worker_results
            .into_inner()
            .unwrap_or_else(|e| e.into_inner());
        let mut doc_meta = vec![None; total];
        let mut unindexed_docs = Vec::new();
        let mut pair_vecs: Vec<Vec<(u32, u32)>> = Vec::with_capacity(parts.len());
        let mut total_postings = 0usize;

        for (pairs, metas, unindexed) in parts {
            for (doc_id, m) in metas {
                doc_meta[doc_id as usize] = m;
            }
            unindexed_docs.extend(unindexed);
            if !pairs.is_empty() {
                total_postings += pairs.len();
                pair_vecs.push(pairs);
            }
        }
        unindexed_docs.sort_unstable();

        // K-way merge sorted `(tri, doc_id)` streams directly into flat CSR
        // without allocating intermediate HashMaps or per-trigram Vecs.
        let mut postings_data = Vec::with_capacity(total_postings);
        let mut trigram_spans: HashMap<u32, (u32, u32)> = HashMap::new();
        let mut heads = vec![0usize; pair_vecs.len()];
        let mut cur_tri: Option<u32> = None;
        let mut cur_start = 0u32;

        loop {
            let mut best: Option<(usize, (u32, u32))> = None;
            for (w, vec) in pair_vecs.iter().enumerate() {
                let h = heads[w];
                if h < vec.len() {
                    let pair = vec[h];
                    if best.is_none_or(|(_, b)| pair < b) {
                        best = Some((w, pair));
                    }
                }
            }
            let Some((w, (tri, doc_id))) = best else {
                break;
            };
            heads[w] += 1;
            if heads[w] == pair_vecs[w].len() {
                // Release each worker buffer immediately once exhausted.
                pair_vecs[w] = Vec::new();
            }
            if cur_tri != Some(tri) {
                if let Some(prev) = cur_tri {
                    let len = postings_data.len() as u32 - cur_start;
                    trigram_spans.insert(prev, (cur_start, len));
                }
                cur_tri = Some(tri);
                cur_start = postings_data.len() as u32;
            }
            postings_data.push(doc_id);
        }
        if let Some(prev) = cur_tri {
            let len = postings_data.len() as u32 - cur_start;
            trigram_spans.insert(prev, (cur_start, len));
        }
        drop(pair_vecs);

        Self {
            postings_data,
            trigram_spans,
            doc_meta,
            unindexed_docs,
        }
    }

    #[inline]
    fn postings(&self, tri: u32) -> Option<&[u32]> {
        let &(off, len) = self.trigram_spans.get(&tri)?;
        let s = off as usize;
        Some(&self.postings_data[s..s + len as usize])
    }

    /// Intersect sorted posting lists for all unique trigrams in `folded_literal`.
    /// Returns `None` if `folded_literal.len() < 3`, or `Some(sorted_doc_ids)`.
    pub(crate) fn query_candidates(&self, folded_literal: &[u8]) -> Option<Vec<u32>> {
        if folded_literal.len() < 3 {
            return None;
        }
        let mut tris: Vec<u32> = Vec::with_capacity(folded_literal.len() - 2);
        for w in folded_literal.windows(3) {
            tris.push(pack_trigram(w[0], w[1], w[2]));
        }
        tris.sort_unstable();
        tris.dedup();

        let mut slices: Vec<&[u32]> = Vec::with_capacity(tris.len());
        for tri in tris {
            let Some(slice) = self.postings(tri) else {
                return Some(Vec::new());
            };
            slices.push(slice);
        }
        slices.sort_unstable_by_key(|s| s.len());
        let mut acc = slices[0].to_vec();
        for other in &slices[1..] {
            if acc.is_empty() {
                break;
            }
            if other.len() > acc.len().saturating_mul(8) {
                acc.retain(|id| other.binary_search(id).is_ok());
            } else {
                intersect_in_place(&mut acc, other);
            }
        }
        Some(acc)
    }
}

#[inline]
fn intersect_in_place(acc: &mut Vec<u32>, other: &[u32]) {
    let mut write = 0usize;
    let mut i = 0usize;
    let mut j = 0usize;
    while i < acc.len() && j < other.len() {
        let a = acc[i];
        let b = other[j];
        if a == b {
            acc[write] = a;
            write += 1;
            i += 1;
            j += 1;
        } else if a < b {
            i += 1;
        } else {
            j += 1;
        }
    }
    acc.truncate(write);
}

enum TrigramState {
    NotStarted,
    Building,
    Ready(Arc<TrigramIndex>),
}

struct TrigramSlot {
    state: Mutex<TrigramState>,
}

impl TrigramSlot {
    fn new() -> Self {
        Self {
            state: Mutex::new(TrigramState::NotStarted),
        }
    }

    /// Strictly ready-only lookup: never builds synchronously or blocks on a
    /// background build. Cold callers fall straight through to the fast
    /// parallel scan while background warming completes asynchronously.
    fn try_get(&self) -> Option<Arc<TrigramIndex>> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match &*guard {
            TrigramState::Ready(idx) => Some(Arc::clone(idx)),
            _ => None,
        }
    }

    fn try_start_build(&self) -> bool {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(&*guard, TrigramState::NotStarted) {
            *guard = TrigramState::Building;
            true
        } else {
            false
        }
    }

    fn finish_build(&self, idx: Arc<TrigramIndex>) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        *guard = TrigramState::Ready(idx);
    }

    fn abort_build(&self) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(&*guard, TrigramState::Building) {
            *guard = TrigramState::NotStarted;
        }
    }

    fn clear(&self) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(&*guard, TrigramState::Ready(_)) {
            *guard = TrigramState::NotStarted;
        }
    }
}

#[derive(Default)]
struct DirtyOverlay {
    dirty_docs: HashSet<u32>,
    removed_docs: HashSet<u32>,
    added_files: HashMap<PathBuf, String>,
}

impl DirtyOverlay {
    fn mutation_count(&self) -> usize {
        self.dirty_docs.len() + self.removed_docs.len() + self.added_files.len()
    }
}

struct RootIndex {
    /// `(canonical_dedup_path, display_or_full_path)` sorted by `Path::cmp`
    /// so folder-scoped searches slice contiguously in `O(log N)` (`I08`).
    files: Arc<Vec<(PathBuf, String)>>,
    walked_cap: usize,
    built_at: Instant,
    restricted: bool,
    trigrams: TrigramSlot,
    dirty: Mutex<DirtyOverlay>,
}

impl RootIndex {
    fn scope_range(&self, canon_scope: &Path) -> Range<usize> {
        let start = self
            .files
            .partition_point(|(c, _)| c.as_path() < canon_scope);
        let end = self.files[start..].partition_point(|(c, _)| c.starts_with(canon_scope)) + start;
        start..end
    }
}

fn file_index_cache() -> &'static Mutex<HashMap<FileIndexKey, Arc<RootIndex>>> {
    static CACHE: OnceLock<Mutex<HashMap<FileIndexKey, Arc<RootIndex>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

type InflightWalkSlot = Arc<(Mutex<Option<Arc<RootIndex>>>, Condvar)>;

fn inflight_walks() -> &'static Mutex<HashMap<FileIndexKey, InflightWalkSlot>> {
    static INFLIGHT: OnceLock<Mutex<HashMap<FileIndexKey, InflightWalkSlot>>> = OnceLock::new();
    INFLIGHT.get_or_init(|| Mutex::new(HashMap::new()))
}

struct InflightWalkGuard {
    key: FileIndexKey,
    slot: InflightWalkSlot,
    published: bool,
}

impl Drop for InflightWalkGuard {
    fn drop(&mut self) {
        inflight_walks()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.key);
        if !self.published {
            self.slot.1.notify_all();
        }
    }
}

fn trigram_indexed_roots() -> &'static Mutex<VecDeque<Weak<RootIndex>>> {
    static ROOTS: OnceLock<Mutex<VecDeque<Weak<RootIndex>>>> = OnceLock::new();
    ROOTS.get_or_init(|| Mutex::new(VecDeque::new()))
}

fn register_trigram_indexed_root(entry: &Arc<RootIndex>) {
    let mut roots = trigram_indexed_roots()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let ptr = Arc::as_ptr(entry);
    roots.retain(|w| w.upgrade().is_some_and(|r| Arc::as_ptr(&r) != ptr));
    roots.push_back(Arc::downgrade(entry));
    while roots.len() > TRIGRAM_MAX_INDEXED_ROOTS {
        if let Some(evicted) = roots.pop_front().and_then(|w| w.upgrade()) {
            evicted.trigrams.clear();
        }
    }
}

/// Evict cached IDE `RootIndex` entries (and their CSR trigram indexes) older
/// than [`FILE_INDEX_TTL`], shrinking backing maps when empty so idle daemons
/// release up to 48 MiB of trigram postings without waiting for the next search.
pub fn sweep_idle() -> usize {
    sweep_idle_with_ttl(FILE_INDEX_TTL)
}

fn sweep_idle_with_ttl(ttl: Duration) -> usize {
    let removed = {
        let mut cache = file_index_cache().lock().unwrap_or_else(|e| e.into_inner());
        let before = cache.len();
        cache.retain(|_, v| {
            if v.built_at.elapsed() < ttl {
                true
            } else {
                v.trigrams.clear();
                false
            }
        });
        let removed = before - cache.len();
        if cache.is_empty() {
            cache.shrink_to_fit();
        }
        removed
    };
    let mut roots = trigram_indexed_roots()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    roots.retain(|w| w.upgrade().is_some());
    if roots.is_empty() {
        roots.shrink_to_fit();
    }
    removed
}

impl super::TargetManager {
    /// Evict expired IDE search root & trigram caches to reclaim idle RSS.
    pub fn sweep_idle_search_cache() -> usize {
        sweep_idle()
    }
}

struct BgTrigramGuard {
    entry: Arc<RootIndex>,
    finished: bool,
}
impl Drop for BgTrigramGuard {
    fn drop(&mut self) {
        if !self.finished {
            self.entry.trigrams.abort_build();
        }
        BG_TRIGRAM_BUILDS.fetch_sub(1, Ordering::Relaxed);
    }
}

fn spawn_bg_trigram_warm(entry: Arc<RootIndex>) {
    if entry.files.is_empty() {
        return;
    }
    if !entry.trigrams.try_start_build() {
        return;
    }
    let prev = BG_TRIGRAM_BUILDS.fetch_add(1, Ordering::Relaxed);
    if prev >= MAX_BG_TRIGRAM_BUILDS {
        BG_TRIGRAM_BUILDS.fetch_sub(1, Ordering::Relaxed);
        entry.trigrams.abort_build();
        return;
    }
    let entry_bg = Arc::clone(&entry);
    let spawn_res = std::thread::Builder::new()
        .name("ide-trigram-warm".into())
        .spawn(move || {
            let mut guard = BgTrigramGuard {
                entry: Arc::clone(&entry_bg),
                finished: false,
            };
            let built = Arc::new(TrigramIndex::build(&entry_bg.files));
            entry_bg.trigrams.finish_build(built);
            guard.finished = true;
            register_trigram_indexed_root(&entry_bg);
        });
    if spawn_res.is_err() {
        entry.trigrams.abort_build();
        BG_TRIGRAM_BUILDS.fetch_sub(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
thread_local! {
    // These synchronous search probes must not observe walks by parallel tests.
    static FILE_INDEX_WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn is_ignored_path_component(path: &Path, owning_root: &Path) -> bool {
    let rel = path.strip_prefix(owning_root).unwrap_or(path);
    for anc in path.ancestors() {
        if anc == owning_root {
            break;
        }
        let Some(name) = anc.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        match name {
            ".git" | "node_modules" | ".svelte-kit" | "__pycache__" | ".venv" => return true,
            "target" | "build" | "dist" if is_generated_build_dir(anc, name, owning_root) => {
                return true;
            }
            _ => {}
        }
    }
    let _ = rel;
    false
}

/// Reconcile a single changed file path against cached root indexes (`I03`), or
/// drop any cached root covered by `path` (e.g. a full root or directory
/// invalidation). Matches both raw and canonical paths.
#[allow(clippy::disallowed_methods)]
pub(crate) fn invalidate_file_index_cache(path: &Path) {
    invalidate_dir_listing_cache(path);
    invalidate_file_index_cache_batch(std::slice::from_ref(&path.to_path_buf()));
}

/// Reconcile a debounced batch of changed paths against `file_index_cache` under
/// one lock acquisition (`fs_watch` calls this after coalescing bursts).
#[allow(clippy::disallowed_methods)]
pub(crate) fn invalidate_file_index_cache_batch(paths: &[PathBuf]) {
    if paths.is_empty() {
        return;
    }
    struct PreparedPath<'a> {
        raw: &'a Path,
        canon: Option<PathBuf>,
        is_dir: bool,
        is_file: bool,
        is_symlink: bool,
    }
    let prepared: Vec<PreparedPath<'_>> = paths
        .iter()
        .map(|p| {
            let canon = p.canonicalize().ok();
            let sym_meta = std::fs::symlink_metadata(p).ok();
            PreparedPath {
                raw: p.as_path(),
                canon,
                is_dir: sym_meta.as_ref().is_some_and(|m| m.is_dir()),
                is_file: sym_meta.as_ref().is_some_and(|m| m.is_file()),
                is_symlink: sym_meta
                    .as_ref()
                    .is_some_and(|m| m.file_type().is_symlink()),
            }
        })
        .collect();

    let mut cache = file_index_cache().lock().unwrap_or_else(|e| e.into_inner());
    if cache.is_empty() {
        return;
    }
    cache.retain(|k, entry| {
        let covers_root = |p: &Path| {
            p == k.raw_root
                || p == k.canon_root
                || k.raw_root.starts_with(p)
                || k.canon_root.starts_with(p)
        };
        let mut dirty_opt = None;
        let mut ignore_matchers = None;
        for item in &prepared {
            if covers_root(item.raw) || item.canon.as_deref().is_some_and(covers_root) {
                return false;
            }
            let inside_raw =
                item.raw.starts_with(&k.raw_root) || item.raw.starts_with(&k.canon_root);
            let inside_canon = item
                .canon
                .as_deref()
                .is_some_and(|c| c.starts_with(&k.raw_root) || c.starts_with(&k.canon_root));
            if !inside_raw && !inside_canon {
                continue;
            }
            // Ignore rules affect every descendant, including paths absent
            // from the current index. A one-file overlay cannot reconcile them.
            if item.is_dir
                || item.is_symlink
                || matches!(
                    item.raw.file_name().and_then(|s| s.to_str()),
                    Some(".gitignore" | ".ignore")
                )
                || item.raw.ends_with(".git/info/exclude")
            {
                return false;
            }
            let canon_file = if let Some(ref c) = item.canon {
                c.clone()
            } else if let Ok(rel) = item.raw.strip_prefix(&k.raw_root) {
                k.canon_root.join(rel)
            } else if let Ok(rel) = item.raw.strip_prefix(&k.canon_root) {
                k.canon_root.join(rel)
            } else {
                item.raw.to_path_buf()
            };
            let dirty = dirty_opt
                .get_or_insert_with(|| entry.dirty.lock().unwrap_or_else(|e| e.into_inner()));
            if item.is_file {
                if let Ok(idx) = entry
                    .files
                    .binary_search_by(|(c, _)| c.as_path().cmp(canon_file.as_path()))
                {
                    dirty.removed_docs.remove(&(idx as u32));
                    dirty.dirty_docs.insert(idx as u32);
                } else if !is_ignored_path_component(&canon_file, &k.canon_root)
                    && (!entry.restricted || enforce_non_root_path(&canon_file).is_ok())
                {
                    // A watcher reports ignored files too. Reuse one matcher
                    // per root and batch, with the same settings as the walk.
                    let Ok(rel) = canon_file.strip_prefix(&k.canon_root) else {
                        continue;
                    };
                    let rules = ignore_matchers.get_or_insert_with(|| {
                        ignore::WalkBuilder::new(&k.canon_root)
                            .hidden(false)
                            .git_ignore(true)
                            .build_matchers()
                    });
                    if rules[0].matched(rel, false).is_ignore() {
                        continue;
                    }
                    let full_str = if entry.restricted {
                        canon_file.to_string_lossy().into_owned()
                    } else {
                        item.raw.to_string_lossy().into_owned()
                    };
                    dirty.added_files.insert(canon_file, full_str);
                }
            } else if let Ok(idx) = entry
                .files
                .binary_search_by(|(c, _)| c.as_path().cmp(canon_file.as_path()))
            {
                dirty.dirty_docs.remove(&(idx as u32));
                dirty.removed_docs.insert(idx as u32);
            } else if dirty.added_files.remove(&canon_file).is_none() {
                let range = entry.scope_range(&canon_file);
                if !range.is_empty() {
                    return false;
                }
            }
            if dirty.mutation_count() > MAX_DIRTY_OVERLAY {
                return false;
            }
        }
        true
    });
}

#[allow(clippy::disallowed_methods)]
fn cached_root_index_cancellable(
    root: &Path,
    restricted: bool,
    cap: usize,
    min_walk_cap: usize,
    cancel: Option<&AtomicBool>,
) -> Option<Arc<RootIndex>> {
    let canon = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let key = FileIndexKey {
        raw_root: root.to_path_buf(),
        canon_root: canon.clone(),
        restricted,
    };

    loop {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return None;
        }
        {
            let mut cache = file_index_cache().lock().unwrap_or_else(|e| e.into_inner());
            cache.retain(|_, v| v.built_at.elapsed() < FILE_INDEX_TTL);
            if let Some(entry) = cache.get(&key) {
                let sufficient = entry.walked_cap >= cap || entry.files.len() < entry.walked_cap;
                if sufficient {
                    return Some(Arc::clone(entry));
                }
            }
        }

        // Single-flight per root generation (`I03`): concurrent cold callers share one walk.
        let (slot, is_owner) = {
            let mut inflight = inflight_walks().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = inflight.get(&key) {
                (Arc::clone(existing), false)
            } else {
                let s: InflightWalkSlot = Arc::new((Mutex::new(None), Condvar::new()));
                inflight.insert(key.clone(), Arc::clone(&s));
                (s, true)
            }
        };

        if !is_owner {
            let mut g = slot.0.lock().unwrap_or_else(|e| e.into_inner());
            while g.is_none() {
                if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                    return None;
                }
                let (ng, timed_out) = slot
                    .1
                    .wait_timeout(g, Duration::from_millis(25))
                    .unwrap_or_else(|e| e.into_inner());
                g = ng;
                if timed_out.timed_out() {
                    let still_inflight = inflight_walks()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .contains_key(&key);
                    if !still_inflight {
                        break;
                    }
                }
            }
            if let Some(entry) = g.as_ref() {
                let sufficient = entry.walked_cap >= cap || entry.files.len() < entry.walked_cap;
                if sufficient {
                    return Some(Arc::clone(entry));
                }
            }
            continue;
        }

        let mut guard = InflightWalkGuard {
            key: key.clone(),
            slot: Arc::clone(&slot),
            published: false,
        };

        #[cfg(test)]
        FILE_INDEX_WALKS.set(FILE_INDEX_WALKS.get() + 1);

        let walked_cap = cap.max(min_walk_cap);
        let mut out = Vec::new();
        walk_one_root(root, root, restricted, walked_cap, None, cancel, &mut out);
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return None;
        }
        out.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let entry = Arc::new(RootIndex {
            files: Arc::new(out),
            walked_cap,
            built_at: Instant::now(),
            restricted,
            trigrams: TrigramSlot::new(),
            dirty: Mutex::new(DirtyOverlay::default()),
        });

        {
            let mut cache = file_index_cache().lock().unwrap_or_else(|e| e.into_inner());
            if !cache.contains_key(&key) && cache.len() >= FILE_INDEX_MAX_ROOTS {
                if let Some(oldest) = cache
                    .iter()
                    .min_by_key(|(_, e)| e.built_at)
                    .map(|(k, _)| k.clone())
                {
                    cache.remove(&oldest);
                }
            }
            cache.insert(key, Arc::clone(&entry));
        }

        {
            let mut g = slot.0.lock().unwrap_or_else(|e| e.into_inner());
            *g = Some(Arc::clone(&entry));
            slot.1.notify_all();
            guard.published = true;
        }
        drop(guard);

        return Some(entry);
    }
}

#[allow(clippy::disallowed_methods)]
fn try_cached_root_index(root: &Path, restricted: bool, cap: usize) -> Option<Arc<RootIndex>> {
    let canon = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let key = FileIndexKey {
        raw_root: root.to_path_buf(),
        canon_root: canon,
        restricted,
    };
    let mut cache = file_index_cache().lock().unwrap_or_else(|e| e.into_inner());
    cache.retain(|_, v| v.built_at.elapsed() < FILE_INDEX_TTL);
    cache.get(&key).and_then(|entry| {
        let sufficient = entry.walked_cap >= cap || entry.files.len() < entry.walked_cap;
        sufficient.then(|| Arc::clone(entry))
    })
}

fn collect_root_paths(entry: &RootIndex, cap: usize) -> Vec<String> {
    let dirty = entry.dirty.lock().unwrap_or_else(|e| e.into_inner());
    let mut out = Vec::with_capacity(entry.files.len().min(cap));
    for (idx, (_, full)) in entry.files.iter().enumerate() {
        if out.len() >= cap {
            break;
        }
        if !dirty.removed_docs.contains(&(idx as u32)) {
            out.push(full.clone());
        }
    }
    for full in dirty.added_files.values() {
        if out.len() >= cap {
            break;
        }
        out.push(full.clone());
    }
    out
}

pub(super) fn build_matcher(
    query: &str,
    use_regex: bool,
    case_sensitive: bool,
    whole_word: bool,
) -> Result<Regex> {
    let core = if use_regex {
        query.to_string()
    } else {
        regex::escape(query)
    };
    let pattern = if whole_word {
        let lead_word = use_regex
            || query
                .chars()
                .next()
                .is_some_and(|c| c.is_alphanumeric() || c == '_');
        let tail_word = use_regex
            || query
                .chars()
                .last()
                .is_some_and(|c| c.is_alphanumeric() || c == '_');
        let prefix = if lead_word { r"\b" } else { "" };
        let suffix = if tail_word { r"\b" } else { "" };
        format!("{prefix}(?:{core}){suffix}")
    } else {
        core
    };
    RegexBuilder::new(&pattern)
        .case_insensitive(!case_sensitive)
        .multi_line(true)
        .crlf(true)
        .size_limit(2 * 1024 * 1024)
        .dfa_size_limit(2 * 1024 * 1024)
        .build()
        .map_err(|e| Error::Invalid(format!("invalid search pattern: {e}")))
}

enum CompiledMask {
    Any,
    Ext(String),
    Regex { full_path: bool, re: Regex },
    Never,
}

impl CompiledMask {
    fn compile(mask: &str) -> Self {
        if mask == "*" || mask == "**" || mask == "**/*" {
            return Self::Any;
        }
        if let Some(ext) = mask.strip_prefix("*.") {
            if !ext.contains(['.', '*', '/', '?']) {
                return Self::Ext(ext.to_ascii_lowercase());
            }
        }
        let full_path = mask.contains('/');
        let mut rx = String::from("^");
        let chars: Vec<char> = mask.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            if chars[i] == '*' && i + 1 < chars.len() && chars[i + 1] == '*' {
                // A complete **/ component matches zero or more directories.
                // It must not consume a partial basename (otherconfig.toml).
                if (i == 0 || chars[i - 1] == '/') && chars.get(i + 2) == Some(&'/') {
                    rx.push_str("(?:.*/)?");
                    i += 3;
                } else {
                    rx.push_str(".*");
                    i += 2;
                }
            } else if chars[i] == '*' {
                rx.push_str("[^/]*");
                i += 1;
            } else if chars[i] == '?' {
                rx.push_str("[^/]");
                i += 1;
            } else {
                rx.push_str(&regex::escape(&chars[i].to_string()));
                i += 1;
            }
        }
        rx.push('$');
        match RegexBuilder::new(&rx)
            .case_insensitive(true)
            .size_limit(1 << 20)
            .dfa_size_limit(1 << 20)
            .build()
        {
            Ok(re) => Self::Regex { full_path, re },
            Err(_) => Self::Never,
        }
    }

    fn matches(&self, rel_path: &str) -> bool {
        let base = rel_path.rsplit('/').next().unwrap_or(rel_path);
        match self {
            Self::Any => true,
            Self::Ext(ext) => base
                .rsplit_once('.')
                .is_some_and(|(_, e)| e.eq_ignore_ascii_case(ext)),
            Self::Regex { full_path, re } => {
                let target = if *full_path { rel_path } else { base };
                re.is_match(target)
            }
            Self::Never => false,
        }
    }
}

pub(super) struct CompiledFileGlob {
    positives: Vec<CompiledMask>,
    negatives: Vec<CompiledMask>,
    exclude_dependency_trees: bool,
}

const DEPENDENCY_TREE_SEGMENTS: &[&str] = &[
    "node_modules",
    "target",
    "vendor",
    ".venv",
    "venv",
    "dist",
    "build",
    ".gradle",
    "pods",
    ".next",
    ".nuxt",
    "coverage",
    "__pycache__",
];

pub(super) fn is_dependency_tree_rel_path(rel_path: &str) -> bool {
    rel_path.replace('\\', "/").split('/').any(|seg| {
        let low = seg.to_ascii_lowercase();
        DEPENDENCY_TREE_SEGMENTS.contains(&low.as_str())
    })
}

pub(super) fn masks(glob: &str) -> impl Iterator<Item = &str> {
    glob.split([',', ';'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

impl CompiledFileGlob {
    pub(super) fn compile(file_glob: Option<&str>) -> Self {
        Self::compile_with_dependency_exclusion(file_glob, false)
    }

    pub(super) fn compile_with_dependency_exclusion(
        file_glob: Option<&str>,
        exclude_dependency_trees: bool,
    ) -> Self {
        let Some(glob) = file_glob.map(str::trim).filter(|g| !g.is_empty()) else {
            return Self {
                positives: Vec::new(),
                negatives: Vec::new(),
                exclude_dependency_trees,
            };
        };
        let mut positives = Vec::new();
        let mut negatives = Vec::new();
        for raw_part in masks(glob) {
            if let Some(neg) = raw_part.strip_prefix('!').map(str::trim) {
                if !neg.is_empty() {
                    negatives.push(CompiledMask::compile(neg));
                }
            } else {
                positives.push(CompiledMask::compile(raw_part));
            }
        }
        Self {
            positives,
            negatives,
            exclude_dependency_trees,
        }
    }

    pub(super) fn is_active(&self) -> bool {
        self.exclude_dependency_trees || !self.positives.is_empty() || !self.negatives.is_empty()
    }

    pub(super) fn matches(&self, rel_path: &str) -> bool {
        if self.exclude_dependency_trees && is_dependency_tree_rel_path(rel_path) {
            return false;
        }
        if self.negatives.iter().any(|m| m.matches(rel_path)) {
            return false;
        }
        if self.positives.is_empty() {
            return true;
        }
        self.positives.iter().any(|m| m.matches(rel_path))
    }
}

/// Distinguish generated root/module build output directories (`target/`, `build/`,
/// `dist/`) from tracked source packages like `internal/target/` or `pkg/build/`.
#[allow(clippy::disallowed_methods)]
pub(crate) fn is_generated_build_dir(dir_path: &Path, dir_name: &str, owning_root: &Path) -> bool {
    if dir_path.parent() == Some(owning_root) {
        return matches!(dir_name, "target" | "build" | "dist");
    }
    let Some(parent) = dir_path.parent() else {
        return false;
    };
    match dir_name {
        "target" => {
            dir_path.join("CACHEDIR.TAG").is_file()
                || dir_path.join(".rustc_info.json").is_file()
                || parent.join("Cargo.toml").is_file()
                || parent.join("pom.xml").is_file()
        }
        "build" => [
            "build.gradle",
            "build.gradle.kts",
            "CMakeLists.txt",
            "package.json",
        ]
        .iter()
        .any(|m| parent.join(m).is_file()),
        "dist" => ["package.json", "tsconfig.json", "pyproject.toml"]
            .iter()
            .any(|m| parent.join(m).is_file()),
        _ => false,
    }
}

#[allow(clippy::disallowed_methods)] // runs inside spawn_blocking
pub(super) fn collect_local_files_multi(
    root: &Path,
    additional_roots: &[PathBuf],
    restricted: bool,
    scope_path: Option<&str>,
    cap: usize,
) -> Result<Vec<String>> {
    collect_local_files_multi_cancellable(root, additional_roots, restricted, scope_path, cap, None)
}

#[allow(clippy::disallowed_methods)] // runs inside spawn_blocking
pub(super) fn collect_local_files_multi_cancellable(
    root: &Path,
    additional_roots: &[PathBuf],
    restricted: bool,
    scope_path: Option<&str>,
    cap: usize,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<String>> {
    if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
        return Ok(Vec::new());
    }
    if let Some(sp) = scope_path.map(str::trim).filter(|s| !s.is_empty()) {
        let (canon_scope, matched_root) =
            resolve_local_existing_in_roots(root, additional_roots, !restricted, sp)?;
        if canon_scope.is_file() {
            return Ok(vec![canon_scope.to_string_lossy().into_owned()]);
        }
        let canon_matched = matched_root
            .canonicalize()
            .unwrap_or_else(|_| matched_root.clone());
        if canon_scope == canon_matched {
            let Some(entry) =
                cached_root_index_cancellable(&matched_root, restricted, cap, 15_000, cancel)
            else {
                return Ok(Vec::new());
            };
            return Ok(collect_root_paths(&entry, cap));
        }
        let mut out = Vec::new();
        walk_one_root(
            &canon_scope,
            &matched_root,
            restricted,
            cap,
            None,
            cancel,
            &mut out,
        );
        return Ok(out.into_iter().map(|(_, p)| p).collect());
    }

    if additional_roots.is_empty() {
        let Some(entry) = cached_root_index_cancellable(root, restricted, cap, 15_000, cancel)
        else {
            return Ok(Vec::new());
        };
        return Ok(collect_root_paths(&entry, cap));
    }

    let mut out = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut cold_budget = cap;
    for r in std::iter::once(root).chain(additional_roots.iter().map(PathBuf::as_path)) {
        if out.len() >= cap || cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            break;
        }
        let rem = cap.saturating_sub(out.len());
        let entry = if let Some(warm) = try_cached_root_index(r, restricted, rem) {
            warm
        } else if cold_budget > 0 {
            let Some(built) = cached_root_index_cancellable(r, restricted, cold_budget, 0, cancel)
            else {
                break;
            };
            cold_budget = cold_budget.saturating_sub(built.files.len());
            built
        } else {
            break;
        };
        let dirty = entry.dirty.lock().unwrap_or_else(|e| e.into_inner());
        for (idx, (canon, full)) in entry.files.iter().enumerate() {
            if out.len() >= cap {
                break;
            }
            if dirty.removed_docs.contains(&(idx as u32)) {
                continue;
            }
            if seen.insert(canon.clone()) {
                out.push(full.clone());
            }
        }
        for (canon, full) in &dirty.added_files {
            if out.len() >= cap {
                break;
            }
            if seen.insert(canon.clone()) {
                out.push(full.clone());
            }
        }
    }
    Ok(out)
}

struct BatchFlusher<'a, T> {
    local: Vec<T>,
    shared: &'a Mutex<Vec<T>>,
}

impl<T> Drop for BatchFlusher<'_, T> {
    fn drop(&mut self) {
        if !self.local.is_empty() {
            let mut g = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            g.append(&mut self.local);
        }
    }
}

fn search_worker_threads() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(2, 8)
}

#[allow(clippy::disallowed_methods)]
fn walk_one_root(
    scan_dir: &Path,
    owning_root: &Path,
    restricted: bool,
    cap: usize,
    seen: Option<&mut HashSet<PathBuf>>,
    cancel: Option<&AtomicBool>,
    out: &mut Vec<(PathBuf, String)>,
) {
    let remaining = cap.saturating_sub(out.len());
    if remaining == 0 || cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
        return;
    }
    let root_buf = owning_root.to_path_buf();
    // The walk follows no symlinks, so a non-symlink file's canonical path is
    // the canonical scan dir joined with its relative path: one realpath per
    // root, not one per file.
    let canon_scan = scan_dir
        .canonicalize()
        .unwrap_or_else(|_| scan_dir.to_path_buf());
    let canon_owning = if scan_dir == owning_root {
        canon_scan.clone()
    } else {
        owning_root
            .canonicalize()
            .unwrap_or_else(|_| owning_root.to_path_buf())
    };
    let mut builder = ignore::WalkBuilder::new(scan_dir);
    builder
        .threads(search_worker_threads())
        .hidden(false)
        .git_ignore(true)
        .filter_entry(move |entry| {
            if entry.depth() == 0 {
                return true;
            }
            if !entry.file_type().is_some_and(|ft| ft.is_dir()) {
                return true;
            }
            let name = entry.file_name().to_string_lossy();
            match name.as_ref() {
                ".git" | "node_modules" | ".svelte-kit" | "__pycache__" | ".venv" => false,
                "target" | "build" | "dist" => {
                    !is_generated_build_dir(entry.path(), name.as_ref(), &root_buf)
                }
                _ => true,
            }
        });

    let collected: Mutex<Vec<(PathBuf, String)>> = Mutex::new(Vec::new());
    let count = AtomicUsize::new(0);
    let collected_ref = &collected;
    let count_ref = &count;
    let canon_scan_ref = &canon_scan;
    let canon_owning_ref = &canon_owning;

    builder.build_parallel().run(|| {
        let mut flusher = BatchFlusher {
            local: Vec::with_capacity(64),
            shared: collected_ref,
        };
        Box::new(move |entry_res| {
            if cancel.is_some_and(|c| c.load(Ordering::Relaxed))
                || count_ref.load(Ordering::Relaxed) >= remaining
            {
                return WalkState::Quit;
            }
            let Ok(entry) = entry_res else {
                return WalkState::Continue;
            };
            let Some(ft) = entry.file_type() else {
                return WalkState::Continue;
            };
            if !ft.is_file() {
                return WalkState::Continue;
            }
            let p = entry.path();
            if restricted {
                let canon = if ft.is_symlink() {
                    let Ok(c) = p.canonicalize() else {
                        return WalkState::Continue;
                    };
                    c
                } else {
                    p.strip_prefix(scan_dir)
                        .map_or_else(|_| p.to_path_buf(), |rel| canon_scan_ref.join(rel))
                };
                if (!canon.starts_with(owning_root) && !canon.starts_with(canon_owning_ref))
                    || enforce_non_root_path(&canon).is_err()
                {
                    return WalkState::Continue;
                }
                if count_ref.fetch_add(1, Ordering::Relaxed) >= remaining {
                    return WalkState::Quit;
                }
                let path_str = canon.to_string_lossy().into_owned();
                flusher.local.push((canon, path_str));
            } else {
                if count_ref.fetch_add(1, Ordering::Relaxed) >= remaining {
                    return WalkState::Quit;
                }
                let canon = p
                    .strip_prefix(scan_dir)
                    .map_or_else(|_| p.to_path_buf(), |rel| canon_scan_ref.join(rel));
                flusher
                    .local
                    .push((canon, p.to_string_lossy().into_owned()));
            }
            WalkState::Continue
        })
    });

    let mut raw = collected.into_inner().unwrap_or_else(|e| e.into_inner());
    if let Some(seen_set) = seen {
        out.reserve(raw.len().min(remaining));
        for (canon, full) in raw {
            if out.len() >= cap {
                break;
            }
            if seen_set.insert(canon.clone()) {
                out.push((canon, full));
            }
        }
    } else {
        raw.truncate(remaining);
        if out.is_empty() {
            *out = raw;
        } else {
            out.extend(raw);
        }
    }
}

pub(super) fn display_rel_path(p: &Path, root: &Path, additional_roots: &[PathBuf]) -> String {
    display_rel_path_cow(p, root, additional_roots).into_owned()
}

fn display_rel_path_cow<'a>(
    p: &'a Path,
    root: &Path,
    additional_roots: &[PathBuf],
) -> std::borrow::Cow<'a, str> {
    if let Ok(r) = p.strip_prefix(root) {
        if let Some(s) = r.to_str() {
            if !s.contains('\\') {
                return std::borrow::Cow::Borrowed(s);
            }
            return std::borrow::Cow::Owned(s.replace('\\', "/"));
        }
        return std::borrow::Cow::Owned(r.to_string_lossy().replace('\\', "/"));
    }
    for extra in additional_roots {
        if let Ok(r) = p.strip_prefix(extra) {
            let prefix = extra
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("attached");
            return std::borrow::Cow::Owned(format!(
                "{prefix}/{}",
                r.to_string_lossy().replace('\\', "/")
            ));
        }
    }
    p.to_string_lossy()
}

/// Separate per-kind quotas in `All` mode (target 25 files / 25 symbols / 30 text
/// at limit = 80), scaling proportionally with `limit` so one noisy kind never
/// crowds out another.
fn all_mode_quotas(limit: usize) -> (usize, usize, usize) {
    match limit {
        0 => (0, 0, 0),
        1 => (1, 0, 0),
        2 => (1, 1, 0),
        3 => (1, 1, 1),
        _ => {
            let files_q = ((limit * 25) / 80).max(1).min(limit);
            let symbols_q = ((limit * 25) / 80).max(1).min(limit - files_q);
            let text_q = limit.saturating_sub(files_q + symbols_q);
            (files_q, symbols_q, text_q)
        }
    }
}

/// Fast O(n) check whether `q` is a subsequence of `c`, returning `false`
/// immediately for non-matching candidates before allocating DP buffers.
fn is_subsequence(q: &[char], c: &[char]) -> bool {
    if q.is_empty() || q.len() > c.len() {
        return false;
    }
    let mut qi = 0;
    for &ch in c {
        if ch == q[qi] {
            qi += 1;
            if qi == q.len() {
                return true;
            }
        }
    }
    false
}

fn is_word_boundary(orig: &[char], idx: usize) -> bool {
    if idx == 0 {
        return true;
    }
    let prev = orig[idx - 1];
    let cur = orig[idx];
    matches!(prev, '/' | '\\' | '_' | '-' | '.' | ' ')
        || (prev.is_lowercase() && cur.is_uppercase())
}

#[inline]
fn is_ascii_word_boundary(orig: &[u8], idx: usize) -> bool {
    if idx == 0 {
        return true;
    }
    let prev = orig[idx - 1];
    let cur = orig[idx];
    matches!(prev, b'/' | b'\\' | b'_' | b'-' | b'.' | b' ')
        || (prev.is_ascii_lowercase() && cur.is_ascii_uppercase())
}

#[inline]
fn fuzzy_subsequence_score_ascii(qb: &[u8], cb: &[u8], case_sensitive: bool) -> Option<i32> {
    let q_len = qb.len();
    let c_len = cb.len();
    if q_len == 0 || q_len > c_len {
        return None;
    }
    // Zero-alloc O(n) subsequence pre-check.
    let mut qi = 0usize;
    if case_sensitive {
        for &b in cb {
            if b == qb[qi] {
                qi += 1;
                if qi == q_len {
                    break;
                }
            }
        }
    } else {
        let mut target = qb[0].to_ascii_lowercase();
        for &b in cb {
            if b.to_ascii_lowercase() == target {
                qi += 1;
                if qi == q_len {
                    break;
                }
                target = qb[qi].to_ascii_lowercase();
            }
        }
    }
    if qi < q_len {
        return None;
    }

    if q_len.saturating_mul(c_len) <= 16_384 {
        const NEG_INF: i32 = i32::MIN / 4;
        const STACK_CAP: usize = 256;
        let mut stack_prev = [NEG_INF; STACK_CAP];
        let mut stack_curr = [NEG_INF; STACK_CAP];
        let mut heap_prev: Vec<i32> = Vec::new();
        let mut heap_curr: Vec<i32> = Vec::new();
        let (mut prev_row, mut curr_row): (&mut [i32], &mut [i32]) = if c_len <= STACK_CAP {
            (&mut stack_prev[..c_len], &mut stack_curr[..c_len])
        } else {
            heap_prev.resize(c_len, NEG_INF);
            heap_curr.resize(c_len, NEG_INF);
            (&mut heap_prev[..], &mut heap_curr[..])
        };

        let q0_cmp = if case_sensitive {
            qb[0]
        } else {
            qb[0].to_ascii_lowercase()
        };
        for j in 0..c_len {
            let cj_cmp = if case_sensitive {
                cb[j]
            } else {
                cb[j].to_ascii_lowercase()
            };
            if cj_cmp == q0_cmp {
                let mut bonus = -(j as i32);
                if is_ascii_word_boundary(cb, j) {
                    bonus += 20;
                }
                if cb[j] == qb[0] {
                    bonus += 2;
                }
                prev_row[j] = bonus;
            }
        }

        for &qi_orig in &qb[1..q_len] {
            curr_row.fill(NEG_INF);
            let qi_cmp = if case_sensitive {
                qi_orig
            } else {
                qi_orig.to_ascii_lowercase()
            };
            let mut best_before = NEG_INF;
            for j in 0..c_len {
                if j > 0 && prev_row[j - 1] > best_before {
                    best_before = prev_row[j - 1];
                }
                let cj_cmp = if case_sensitive {
                    cb[j]
                } else {
                    cb[j].to_ascii_lowercase()
                };
                if cj_cmp == qi_cmp && best_before > NEG_INF {
                    let mut bonus = 0;
                    if is_ascii_word_boundary(cb, j) {
                        bonus += 20;
                    }
                    if cb[j] == qi_orig {
                        bonus += 2;
                    }
                    let gap_score = best_before - 1 + bonus;
                    let consec_score = if j > 0 && prev_row[j - 1] > NEG_INF {
                        prev_row[j - 1] + 15 + bonus
                    } else {
                        NEG_INF
                    };
                    curr_row[j] = gap_score.max(consec_score);
                }
            }
            std::mem::swap(&mut prev_row, &mut curr_row);
        }

        let best = prev_row.iter().copied().max().unwrap_or(NEG_INF);
        if best <= NEG_INF / 2 {
            return None;
        }
        return Some(best - (c_len as i32 / 2));
    }

    // Greedy fallback for very long ASCII strings.
    let mut qi = 0usize;
    let mut score = 0i32;
    let mut last_match: Option<usize> = None;
    for (ci, &b) in cb.iter().enumerate() {
        let eq = if case_sensitive {
            b == qb[qi]
        } else {
            b.eq_ignore_ascii_case(&qb[qi])
        };
        if eq {
            if last_match == Some(ci.saturating_sub(1)) {
                score += 15;
            } else if last_match.is_some() {
                score -= 1;
            }
            if is_ascii_word_boundary(cb, ci) {
                score += 20;
            }
            last_match = Some(ci);
            qi += 1;
            if qi == q_len {
                break;
            }
        }
    }
    Some(score - (c_len as i32 / 2))
}

/// Fuzzy subsequence match + alignment score. Rewards consecutive characters,
/// word/CamelCase boundaries (so `ideed` → `IdeEditorArea.svelte` and `wfpage` →
/// `WorkflowPage.svelte`), exact case matches, and shorter candidates.
pub(crate) fn fuzzy_subsequence_score(
    query: &str,
    candidate: &str,
    case_sensitive: bool,
) -> Option<i32> {
    if query.is_empty() || candidate.is_empty() {
        return None;
    }
    if query.is_ascii() && candidate.is_ascii() {
        return fuzzy_subsequence_score_ascii(
            query.as_bytes(),
            candidate.as_bytes(),
            case_sensitive,
        );
    }
    let orig_q: Vec<char> = query.chars().collect();
    let orig_c: Vec<char> = candidate.chars().collect();
    let q: Vec<char> = if case_sensitive {
        orig_q.clone()
    } else {
        orig_q.iter().flat_map(|c| c.to_lowercase()).collect()
    };
    let c: Vec<char> = if case_sensitive {
        orig_c.clone()
    } else {
        orig_c.iter().flat_map(|ch| ch.to_lowercase()).collect()
    };
    if !is_subsequence(&q, &c) {
        return None;
    }

    let q_len = q.len();
    let c_len = c.len();
    // Use O(q * c) DP for typical filenames/identifiers; fall back to greedy for
    // unusually long strings so memory and CPU stay tightly bounded.
    if q_len.saturating_mul(c_len) <= 16_384 && orig_c.len() == c_len && orig_q.len() == q_len {
        const NEG_INF: i32 = i32::MIN / 4;
        let mut prev_row = vec![NEG_INF; c_len];
        let mut curr_row = vec![NEG_INF; c_len];

        for j in 0..c_len {
            if c[j] == q[0] {
                let mut bonus = -(j as i32);
                if is_word_boundary(&orig_c, j) {
                    bonus += 20;
                }
                if orig_c[j] == orig_q[0] {
                    bonus += 2;
                }
                prev_row[j] = bonus;
            }
        }

        for i in 1..q_len {
            curr_row.fill(NEG_INF);
            let mut best_before = NEG_INF;
            for j in 0..c_len {
                if j > 0 && prev_row[j - 1] > best_before {
                    best_before = prev_row[j - 1];
                }
                if c[j] == q[i] && best_before > NEG_INF {
                    let mut bonus = 0;
                    if is_word_boundary(&orig_c, j) {
                        bonus += 20;
                    }
                    if orig_c[j] == orig_q[i] {
                        bonus += 2;
                    }
                    let gap_score = best_before - 1 + bonus;
                    let consec_score = if j > 0 && prev_row[j - 1] > NEG_INF {
                        prev_row[j - 1] + 15 + bonus
                    } else {
                        NEG_INF
                    };
                    curr_row[j] = gap_score.max(consec_score);
                }
            }
            std::mem::swap(&mut prev_row, &mut curr_row);
        }

        let best = prev_row.into_iter().max().unwrap_or(NEG_INF);
        if best <= NEG_INF / 2 {
            return None;
        }
        return Some(best - (c_len as i32 / 2));
    }

    // Greedy fallback for very long strings.
    let mut qi = 0;
    let mut score = 0i32;
    let mut last_match: Option<usize> = None;
    for (ci, &ch) in c.iter().enumerate() {
        if ch == q[qi] {
            if last_match == Some(ci.saturating_sub(1)) {
                score += 15;
            } else if last_match.is_some() {
                score -= 1;
            }
            if ci < orig_c.len() && is_word_boundary(&orig_c, ci) {
                score += 20;
            }
            last_match = Some(ci);
            qi += 1;
            if qi == q.len() {
                break;
            }
        }
    }
    Some(score - (c_len as i32 / 2))
}

/// Rank a file candidate against a plain (non-regex, non-whole-word) query.
/// Tiers are strictly non-overlapping:
/// exact basename > exact stem > prefix basename > substring basename >
/// fuzzy basename > path substring > fuzzy path.
#[cfg(test)]
pub(crate) fn score_file_match(query: &str, rel_path: &str, case_sensitive: bool) -> Option<i32> {
    if query.is_empty() {
        return None;
    }
    if !case_sensitive && query.is_ascii() && rel_path.is_ascii() {
        let mut stack_q = [0u8; 128];
        let qb = query.as_bytes();
        if qb.len() <= stack_q.len() {
            for (dst, &src) in stack_q.iter_mut().zip(qb) {
                *dst = src.to_ascii_lowercase();
            }
            return score_file_match_ascii_ci(query, &stack_q[..qb.len()], rel_path);
        }
        let q_lower = query.to_ascii_lowercase();
        return score_file_match_ascii_ci(query, q_lower.as_bytes(), rel_path);
    }
    let q_lower_owned;
    let q_lower = if case_sensitive {
        query
    } else {
        q_lower_owned = query.to_lowercase();
        q_lower_owned.as_str()
    };
    score_file_match_prelowered(query, q_lower, rel_path, case_sensitive)
}

#[inline]
fn score_file_match_ascii_ci(query: &str, q_lower: &[u8], rel_path: &str) -> Option<i32> {
    let base = rel_path.rsplit('/').next().unwrap_or(rel_path);
    let stem = base.rsplit_once('.').map_or(base, |(s, _)| s);
    let base_b = base.as_bytes();
    let stem_b = stem.as_bytes();
    let q_len = q_lower.len();

    if base_b.len() == q_len && base_b.eq_ignore_ascii_case(q_lower) {
        return Some(600_000);
    }
    if stem_b.len() == q_len && stem_b.eq_ignore_ascii_case(q_lower) {
        return Some(550_000);
    }
    if base_b.len() >= q_len && base_b[..q_len].eq_ignore_ascii_case(q_lower) {
        return Some(500_000 - (base.len() as i32).min(10_000));
    }
    if let Some(pos) = bytes_find_ascii_ci(base_b, q_lower) {
        return Some(400_000 - (pos as i32 * 4).min(10_000) - (base.len() as i32).min(10_000));
    }
    if let Some(fz) = fuzzy_subsequence_score_ascii(query.as_bytes(), base_b, false) {
        return Some(300_000 + fz.clamp(-50_000, 50_000));
    }
    if let Some(pos) = bytes_find_ascii_ci(rel_path.as_bytes(), q_lower) {
        return Some(200_000 - (pos as i32 * 2).min(10_000) - (rel_path.len() as i32).min(10_000));
    }
    fuzzy_subsequence_score_ascii(query.as_bytes(), rel_path.as_bytes(), false)
        .map(|fz| 100_000 + fz.clamp(-50_000, 50_000))
}

fn score_file_match_prelowered(
    query: &str,
    q_lower: &str,
    rel_path: &str,
    case_sensitive: bool,
) -> Option<i32> {
    if query.is_empty() {
        return None;
    }
    if !case_sensitive && query.is_ascii() && rel_path.is_ascii() {
        return score_file_match_ascii_ci(query, q_lower.as_bytes(), rel_path);
    }
    let base = rel_path.rsplit('/').next().unwrap_or(rel_path);
    let stem = base.rsplit_once('.').map_or(base, |(s, _)| s);

    let (base_cmp, stem_cmp, rel_cmp);
    let (q_s, b_s, s_s, r_s) = if case_sensitive {
        (query, base, stem, rel_path)
    } else {
        base_cmp = base.to_lowercase();
        stem_cmp = stem.to_lowercase();
        rel_cmp = rel_path.to_lowercase();
        (
            q_lower,
            base_cmp.as_str(),
            stem_cmp.as_str(),
            rel_cmp.as_str(),
        )
    };

    if b_s == q_s {
        return Some(600_000);
    }
    if s_s == q_s {
        return Some(550_000);
    }
    if b_s.starts_with(q_s) {
        return Some(500_000 - (base.len() as i32).min(10_000));
    }
    if let Some(pos) = b_s.find(q_s) {
        return Some(400_000 - (pos as i32 * 4).min(10_000) - (base.len() as i32).min(10_000));
    }
    if let Some(fz) = fuzzy_subsequence_score(query, base, case_sensitive) {
        return Some(300_000 + fz.clamp(-50_000, 50_000));
    }
    if let Some(pos) = r_s.find(q_s) {
        return Some(200_000 - (pos as i32 * 2).min(10_000) - (rel_path.len() as i32).min(10_000));
    }
    fuzzy_subsequence_score(query, rel_path, case_sensitive)
        .map(|fz| 100_000 + fz.clamp(-50_000, 50_000))
}

/// Rank a symbol name against a plain (non-regex, non-whole-word) query.
/// exact > prefix > substring > fuzzy subsequence.
#[inline]
fn score_symbol_match_ascii_ci(query: &str, q_lower: &[u8], sym_name: &str) -> Option<i32> {
    let sym_b = sym_name.as_bytes();
    let q_len = q_lower.len();
    if sym_b.len() == q_len && sym_b.eq_ignore_ascii_case(q_lower) {
        return Some(600_000);
    }
    if sym_b.len() >= q_len && sym_b[..q_len].eq_ignore_ascii_case(q_lower) {
        return Some(500_000 - (sym_name.len() as i32).min(10_000));
    }
    if let Some(pos) = bytes_find_ascii_ci(sym_b, q_lower) {
        return Some(400_000 - (pos as i32 * 4).min(10_000) - (sym_name.len() as i32).min(10_000));
    }
    fuzzy_subsequence_score_ascii(query.as_bytes(), sym_b, false)
        .map(|fz| 300_000 + fz.clamp(-50_000, 50_000))
}

fn score_symbol_match_prelowered(
    query: &str,
    q_lower: &str,
    sym_name: &str,
    case_sensitive: bool,
) -> Option<i32> {
    if query.is_empty() || sym_name.is_empty() {
        return None;
    }
    if !case_sensitive && query.is_ascii() && sym_name.is_ascii() {
        return score_symbol_match_ascii_ci(query, q_lower.as_bytes(), sym_name);
    }
    let s_cmp;
    let (q_s, s_s) = if case_sensitive {
        (query, sym_name)
    } else {
        s_cmp = sym_name.to_lowercase();
        (q_lower, s_cmp.as_str())
    };
    if s_s == q_s {
        return Some(600_000);
    }
    if s_s.starts_with(q_s) {
        return Some(500_000 - (sym_name.len() as i32).min(10_000));
    }
    if let Some(pos) = s_s.find(q_s) {
        return Some(400_000 - (pos as i32 * 4).min(10_000) - (sym_name.len() as i32).min(10_000));
    }
    fuzzy_subsequence_score(query, sym_name, case_sensitive)
        .map(|fz| 300_000 + fz.clamp(-50_000, 50_000))
}

/// Extract the longest guaranteed mandatory literal byte sequence (ASCII-folded
/// to lowercase) of length `>= 3` from `query` for both plain and regex queries
/// (`I01`, `I05`). Always sound: returns `None` when top-level alternation `|`,
/// extended mode `(?x)`, or non-ASCII case-folding could match without this run.
pub(crate) fn extract_mandatory_literal(
    query: &str,
    use_regex: bool,
    case_sensitive: bool,
) -> Option<Vec<u8>> {
    if query.len() < 3 {
        return None;
    }
    if !use_regex {
        if !case_sensitive && !query.is_ascii() {
            return None;
        }
        return Some(
            query
                .as_bytes()
                .iter()
                .map(|b| b.to_ascii_lowercase())
                .collect(),
        );
    }
    // Extended/ignore-whitespace mode changes literal whitespace semantics.
    if has_regex_extended_flag(query) {
        return None;
    }
    let chars: Vec<char> = query.chars().collect();
    let mut best = String::new();
    let mut cur = String::new();
    let flush = |cur: &mut String, best: &mut String| {
        if cur.len() > best.len() {
            *best = std::mem::take(cur);
        } else {
            cur.clear();
        }
    };

    let mut i = 0usize;
    let mut paren_depth = 0usize;
    let mut in_class = false;
    let is_safe_punct_escape = |c: char| {
        matches!(
            c,
            '.' | '_'
                | '-'
                | '/'
                | ':'
                | '('
                | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | '+'
                | '*'
                | '?'
                | '\\'
                | '^'
                | '$'
                | '|'
                | ' '
        )
    };
    while i < chars.len() {
        let ch = chars[i];
        if in_class {
            if ch == '\\' {
                if i + 1 >= chars.len() || !is_safe_punct_escape(chars[i + 1]) {
                    return None;
                }
                i += 2;
                continue;
            }
            // A nested or POSIX class can contain a closing bracket that
            // belongs to the inner class, not the end of this one.
            if ch == '[' {
                return None;
            }
            if ch == ']' {
                in_class = false;
            }
            i += 1;
            continue;
        }
        if paren_depth > 0 {
            if ch == '\\' {
                if i + 1 >= chars.len() || !is_safe_punct_escape(chars[i + 1]) {
                    return None;
                }
                i += 2;
                continue;
            }
            if ch == '[' {
                // `[]...]` / `[^]...]` treat leading `]` as literal; skip prefilter.
                if chars.get(i + 1) == Some(&']')
                    || (chars.get(i + 1) == Some(&'^') && chars.get(i + 2) == Some(&']'))
                {
                    return None;
                }
                in_class = true;
            } else if ch == '(' {
                paren_depth += 1;
            } else if ch == ')' {
                paren_depth -= 1;
            }
            i += 1;
            continue;
        }

        match ch {
            '|' => return None,
            '(' => {
                flush(&mut cur, &mut best);
                paren_depth = 1;
                i += 1;
            }
            '[' => {
                if chars.get(i + 1) == Some(&']')
                    || (chars.get(i + 1) == Some(&'^') && chars.get(i + 2) == Some(&']'))
                {
                    return None;
                }
                flush(&mut cur, &mut best);
                in_class = true;
                i += 1;
            }
            '^' | '$' | '.' | ')' => {
                flush(&mut cur, &mut best);
                i += 1;
            }
            '?' | '*' => {
                // Preceding literal atom is optional (0 repetitions allowed).
                cur.pop();
                flush(&mut cur, &mut best);
                i += 1;
            }
            '+' => {
                // Preceding literal atom appears >= 1 time, then extra copies may intervene.
                flush(&mut cur, &mut best);
                i += 1;
            }
            '{' => {
                let (min_rep, end_idx) = parse_regex_brace_quantifier(&chars, i);
                if min_rep.unwrap_or(0) == 0 {
                    cur.pop();
                }
                flush(&mut cur, &mut best);
                i = end_idx;
            }
            '\\' => {
                if i + 1 >= chars.len() {
                    return None;
                }
                let next = chars[i + 1];
                if is_safe_punct_escape(next) {
                    cur.push(next);
                } else {
                    // Reject any non-punctuation escape (`\x66`, `\u{..}`, `\d`,
                    // `\w`, `\s`, `\b`, `\p{..}`, `\Q..\E`, etc.) so trailing
                    // escape arguments are never mistaken for mandatory literals.
                    return None;
                }
                i += 2;
            }
            _ => {
                cur.push(ch);
                i += 1;
            }
        }
    }
    if in_class || paren_depth > 0 {
        return None;
    }
    flush(&mut cur, &mut best);
    if best.len() < 3 {
        return None;
    }
    if (!case_sensitive || query.contains("(?")) && !best.is_ascii() {
        return None;
    }
    Some(
        best.as_bytes()
            .iter()
            .map(|b| b.to_ascii_lowercase())
            .collect(),
    )
}

fn has_regex_extended_flag(query: &str) -> bool {
    let bytes = query.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == b'(' && bytes[i + 1] == b'?' {
            let mut j = i + 2;
            while j < bytes.len() && bytes[j] != b':' && bytes[j] != b')' {
                if bytes[j] == b'x' {
                    return true;
                }
                j += 1;
            }
        }
        i += 1;
    }
    false
}

fn parse_regex_brace_quantifier(chars: &[char], start: usize) -> (Option<usize>, usize) {
    let mut j = start + 1;
    let mut num = 0usize;
    let mut saw_digit = false;
    while j < chars.len() && chars[j].is_ascii_digit() {
        saw_digit = true;
        num = num
            .saturating_mul(10)
            .saturating_add((chars[j] as u8 - b'0') as usize);
        j += 1;
    }
    while j < chars.len() && chars[j] != '}' {
        j += 1;
    }
    let end = if j < chars.len() { j + 1 } else { chars.len() };
    (saw_digit.then_some(num), end)
}

// Regex simple case folding maps the Kelvin sign to K and long s to S.
// ASCII byte filtering and trigram postings cannot rule out a match here.
fn has_unicode_ascii_fold(bytes: &[u8]) -> bool {
    !bytes.is_ascii() && std::str::from_utf8(bytes).is_ok_and(|s| s.contains(['K', 'ſ']))
}

enum LiteralBytePrefilter {
    None,
    CaseSensitive(Vec<u8>),
    AsciiCaseInsensitive(Vec<u8>),
}

impl LiteralBytePrefilter {
    fn new(query: &str, use_regex: bool, case_sensitive: bool) -> Self {
        if query.is_empty() {
            return Self::None;
        }
        if use_regex {
            return match extract_mandatory_literal(query, true, case_sensitive) {
                Some(folded) if folded.is_ascii() => Self::AsciiCaseInsensitive(folded),
                _ => Self::None,
            };
        }
        if case_sensitive {
            Self::CaseSensitive(query.as_bytes().to_vec())
        } else if query.is_ascii() {
            Self::AsciiCaseInsensitive(query.as_bytes().to_ascii_lowercase())
        } else {
            Self::None
        }
    }

    fn matches_bytes(&self, haystack: &[u8]) -> bool {
        match self {
            Self::None => true,
            Self::CaseSensitive(needle) => bytes_contains(haystack, needle),
            Self::AsciiCaseInsensitive(needle_lower) => {
                bytes_contains_ascii_ci(haystack, needle_lower) || has_unicode_ascii_fold(haystack)
            }
        }
    }

    fn is_active(&self) -> bool {
        !matches!(self, Self::None)
    }
}

#[inline]
fn bytes_contains(haystack: &[u8], needle: &[u8]) -> bool {
    let Some((&first, rest)) = needle.split_first() else {
        return true;
    };
    if needle.len() > haystack.len() {
        return false;
    }
    let last_start = haystack.len() - needle.len();
    let mut i = 0;
    while i <= last_start {
        let Some(rel) = haystack[i..=last_start].iter().position(|&b| b == first) else {
            return false;
        };
        let pos = i + rel;
        if haystack[pos + 1..pos + needle.len()] == *rest {
            return true;
        }
        i = pos + 1;
    }
    false
}

#[inline]
fn bytes_find_ascii_ci(haystack: &[u8], needle_lower: &[u8]) -> Option<usize> {
    let Some((&first_lo, rest_lo)) = needle_lower.split_first() else {
        return Some(0);
    };
    if needle_lower.len() > haystack.len() {
        return None;
    }
    let first_hi = first_lo.to_ascii_uppercase();
    let last_start = haystack.len() - needle_lower.len();
    let mut i = 0;
    while i <= last_start {
        let found = if first_lo == first_hi {
            haystack[i..=last_start].iter().position(|&b| b == first_lo)
        } else {
            haystack[i..=last_start]
                .iter()
                .position(|&b| b == first_lo || b == first_hi)
        };
        let rel = found?;
        let pos = i + rel;
        if haystack[pos + 1..pos + needle_lower.len()].eq_ignore_ascii_case(rest_lo) {
            return Some(pos);
        }
        i = pos + 1;
    }
    None
}

#[inline]
fn bytes_contains_ascii_ci(haystack: &[u8], needle_lower: &[u8]) -> bool {
    bytes_find_ascii_ci(haystack, needle_lower).is_some()
}

/// Open `path` once, verify size via `fstat` (`f.metadata()`) <= `MAX_SEARCH_FILE_BYTES`,
/// probe the first 4 KiB for binary NULs BEFORE allocating or reading the rest,
/// and enforce `MAX_SEARCH_FILE_BYTES` during the read.
#[allow(clippy::disallowed_methods)]
#[inline]
pub(super) fn read_text_file_into_scratch<'a>(
    path: &Path,
    scratch: &'a mut Vec<u8>,
) -> Option<&'a [u8]> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    if len > MAX_SEARCH_FILE_BYTES {
        return None;
    }
    scratch.clear();
    f.by_ref().take(4096).read_to_end(scratch).ok()?;
    if scratch.contains(&0) {
        return None;
    }
    if scratch.len() == 4096 {
        let want = (len as usize).min(MAX_SEARCH_FILE_BYTES as usize);
        if scratch.capacity() < want {
            scratch.reserve(want - scratch.len());
        }
        let rem = MAX_SEARCH_FILE_BYTES.saturating_sub(scratch.len() as u64);
        f.take(rem + 1).read_to_end(scratch).ok()?;
        if scratch.len() as u64 > MAX_SEARCH_FILE_BYTES || scratch[4096..].contains(&0) {
            return None;
        }
    }
    Some(scratch.as_slice())
}

/// Skip non-code files when scanning for code symbols (`Symbols` / `All` mode).
fn is_non_code_symbol_file(path: &str) -> bool {
    let lower = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    lower.ends_with(".json")
        || lower.ends_with(".lock")
        || lower.ends_with(".svg")
        || lower.ends_with(".md")
        || lower.ends_with(".csv")
        || lower.ends_with(".map")
        || lower.ends_with(".txt")
        || lower.ends_with(".min.js")
}

/// Fast leading-keyword byte check so 90%+ of lines never hit the symbol regexes.
#[inline]
fn line_could_declare_symbol(line: &str, is_shell: bool) -> bool {
    let trimmed = line.trim_start();
    let bytes = trimmed.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    if is_shell && bytes.contains(&b'(') {
        return true;
    }
    fn has_kw(bytes: &[u8], kw: &[u8]) -> bool {
        bytes.len() > kw.len()
            && bytes[..kw.len()] == *kw
            && matches!(bytes[kw.len()], b' ' | b'\t' | b'(')
    }
    match bytes[0] {
        b'f' => {
            has_kw(bytes, b"fn")
                || has_kw(bytes, b"func")
                || has_kw(bytes, b"function")
                || has_kw(bytes, b"final")
        }
        b'p' => {
            has_kw(bytes, b"pub")
                || has_kw(bytes, b"public")
                || has_kw(bytes, b"private")
                || has_kw(bytes, b"protected")
        }
        b'c' => has_kw(bytes, b"class") || has_kw(bytes, b"const"),
        b's' => has_kw(bytes, b"struct") || has_kw(bytes, b"static"),
        b'e' => has_kw(bytes, b"enum") || has_kw(bytes, b"export"),
        b't' => has_kw(bytes, b"trait") || has_kw(bytes, b"type"),
        b'd' => has_kw(bytes, b"def") || has_kw(bytes, b"default"),
        b'a' => has_kw(bytes, b"async") || has_kw(bytes, b"abstract"),
        b'i' => has_kw(bytes, b"interface"),
        b'r' => has_kw(bytes, b"record"),
        _ => false,
    }
}

struct BoundedWorkerLease(usize);

impl BoundedWorkerLease {
    fn acquire(desired: usize) -> Self {
        let max_global = search_worker_threads().saturating_mul(2).max(4);
        let cur = ACTIVE_SEARCH_WORKERS.load(Ordering::Relaxed);
        let avail = max_global.saturating_sub(cur).max(1);
        let granted = desired.min(avail).max(1);
        ACTIVE_SEARCH_WORKERS.fetch_add(granted, Ordering::Relaxed);
        Self(granted)
    }

    fn count(&self) -> usize {
        self.0
    }
}

impl Drop for BoundedWorkerLease {
    fn drop(&mut self) {
        ACTIVE_SEARCH_WORKERS.fetch_sub(self.0, Ordering::Relaxed);
    }
}

enum CandidateFiles {
    /// Zero-clone slice into a cached [`RootIndex`] (supports full-root and
    /// folder-scoped searches without cloning `Vec<PathBuf>`, `I08`).
    SingleRoot {
        index: Arc<RootIndex>,
        range: Range<usize>,
        removed: HashSet<u32>,
        added: Vec<(PathBuf, String)>,
        cap: usize,
    },
    /// Multi-root cached indexes (used for trigram-accelerated text search across
    /// attached folders without falling back to a full flat list).
    MultiRoot {
        roots: Vec<Arc<RootIndex>>,
        cap: usize,
    },
    Owned(Vec<String>),
}

impl CandidateFiles {
    fn total_upper_bound(&self) -> usize {
        match self {
            Self::SingleRoot {
                range, added, cap, ..
            } => (range.len() + added.len()).min(*cap),
            Self::MultiRoot { roots, cap } => roots
                .iter()
                .map(|r| {
                    let dirty = r.dirty.lock().unwrap_or_else(|e| e.into_inner());
                    r.files.len() + dirty.added_files.len()
                })
                .sum::<usize>()
                .min(*cap),
            Self::Owned(v) => v.len(),
        }
    }
}

#[allow(clippy::disallowed_methods)]
fn resolve_local_candidates_cancellable(
    root: &Path,
    additional_roots: &[PathBuf],
    restricted: bool,
    scope_path: Option<&str>,
    cap: usize,
    cancel: &AtomicBool,
) -> Result<CandidateFiles> {
    if cancel.load(Ordering::Relaxed) {
        return Ok(CandidateFiles::Owned(Vec::new()));
    }
    if let Some(sp) = scope_path.map(str::trim).filter(|s| !s.is_empty()) {
        let (canon_scope, matched_root) =
            resolve_local_existing_in_roots(root, additional_roots, !restricted, sp)?;
        if canon_scope.is_file() {
            return Ok(CandidateFiles::Owned(vec![canon_scope
                .to_string_lossy()
                .into_owned()]));
        }
        let canon_matched = matched_root
            .canonicalize()
            .unwrap_or_else(|_| matched_root.clone());
        if canon_scope == canon_matched {
            let Some(index) =
                cached_root_index_cancellable(&matched_root, restricted, cap, 15_000, Some(cancel))
            else {
                return Ok(CandidateFiles::Owned(Vec::new()));
            };
            let (removed, added) = snapshot_dirty_paths(&index, None);
            let range = 0..index.files.len();
            return Ok(CandidateFiles::SingleRoot {
                index,
                range,
                removed,
                added,
                cap,
            });
        }
        if let Some(index) = try_cached_root_index(&matched_root, restricted, cap) {
            let range = index.scope_range(&canon_scope);
            let (removed, added) = snapshot_dirty_paths(&index, Some(&canon_scope));
            return Ok(CandidateFiles::SingleRoot {
                index,
                range,
                removed,
                added,
                cap,
            });
        }
        let mut out = Vec::new();
        walk_one_root(
            &canon_scope,
            &matched_root,
            restricted,
            cap,
            None,
            Some(cancel),
            &mut out,
        );
        return Ok(CandidateFiles::Owned(
            out.into_iter().map(|(_, p)| p).collect(),
        ));
    }

    if additional_roots.is_empty() {
        let Some(index) =
            cached_root_index_cancellable(root, restricted, cap, 15_000, Some(cancel))
        else {
            return Ok(CandidateFiles::Owned(Vec::new()));
        };
        let (removed, added) = snapshot_dirty_paths(&index, None);
        let range = 0..index.files.len();
        return Ok(CandidateFiles::SingleRoot {
            index,
            range,
            removed,
            added,
            cap,
        });
    }

    let mut roots: Vec<Arc<RootIndex>> = Vec::with_capacity(1 + additional_roots.len());
    let mut cold_budget = cap;
    for r in std::iter::once(root).chain(additional_roots.iter().map(PathBuf::as_path)) {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if let Some(warm) = try_cached_root_index(r, restricted, cap) {
            roots.push(warm);
            continue;
        }
        if cold_budget == 0 {
            continue;
        }
        if let Some(built) =
            cached_root_index_cancellable(r, restricted, cold_budget, 0, Some(cancel))
        {
            cold_budget = cold_budget.saturating_sub(built.files.len());
            roots.push(built);
        } else {
            break;
        }
    }
    Ok(CandidateFiles::MultiRoot { roots, cap })
}

fn snapshot_multi_root_dirty(roots: &[Arc<RootIndex>]) -> Vec<DirtySnapshot> {
    let mut snapshots = Vec::with_capacity(roots.len());
    for r in roots {
        snapshots.push(snapshot_dirty_paths(r, None));
    }
    snapshots
}

fn collect_multi_root_paths<'a>(
    roots: &'a [Arc<RootIndex>],
    snapshots: &'a [DirtySnapshot],
    cap: usize,
    cancel: &AtomicBool,
) -> Vec<&'a str> {
    let mut flat: Vec<&'a str> = Vec::with_capacity(cap.min(15_000));
    let mut seen: HashSet<&'a Path> = HashSet::new();
    for (r, (removed, added)) in roots.iter().zip(snapshots.iter()) {
        if flat.len() >= cap || cancel.load(Ordering::Relaxed) {
            break;
        }
        for (idx, (canon, full)) in r.files.iter().enumerate() {
            if flat.len() >= cap {
                break;
            }
            if !removed.contains(&(idx as u32)) && seen.insert(canon.as_path()) {
                flat.push(full.as_str());
            }
        }
        for (canon, full) in added {
            if flat.len() >= cap {
                break;
            }
            if seen.insert(canon.as_path()) {
                flat.push(full.as_str());
            }
        }
    }
    flat
}

type DirtySnapshot = (HashSet<u32>, Vec<(PathBuf, String)>);

fn snapshot_dirty_paths(index: &RootIndex, scope: Option<&Path>) -> DirtySnapshot {
    let dirty = index.dirty.lock().unwrap_or_else(|e| e.into_inner());
    let removed = dirty.removed_docs.clone();
    let added = dirty
        .added_files
        .iter()
        .filter(|(c, _)| scope.is_none_or(|s| c.starts_with(s)))
        .map(|(c, full)| (c.clone(), full.clone()))
        .collect();
    (removed, added)
}

#[allow(clippy::disallowed_methods)]
fn collect_trigram_candidate_paths<'a>(
    index: &'a Arc<RootIndex>,
    range: &Range<usize>,
    removed: &HashSet<u32>,
    added: &'a [(PathBuf, String)],
    folded_literal: &[u8],
) -> Option<Vec<(&'a Path, &'a str)>> {
    let Some(tri) = index.trigrams.try_get() else {
        // Strictly ready-only lookup: warm in the background and return `None`
        // immediately so cold requests run the cancellable parallel scan without
        // blocking on index construction.
        spawn_bg_trigram_warm(Arc::clone(index));
        return None;
    };
    let mut ids = tri.query_candidates(folded_literal)?;

    // Always include unindexed files (1..=2 MiB or past 150 MiB cap) and dirty files
    // reconciled since index build so modified files are never missed (`I01`, `I03`).
    ids.extend_from_slice(&tri.unindexed_docs);
    {
        let dirty = index.dirty.lock().unwrap_or_else(|e| e.into_inner());
        ids.extend(dirty.dirty_docs.iter().copied());
    }

    // For tiny unwatched roots (e.g. unit tests / scratch dirs), verify `(mtime, len)`
    // across indexed docs so even raw external writes without watcher events are caught.
    if index.files.len() <= SMALL_ROOT_STAT_VERIFY_THRESHOLD {
        for idx in range.clone() {
            let doc_id = idx as u32;
            if removed.contains(&doc_id) {
                continue;
            }
            let current_meta = std::fs::metadata(&index.files[idx].1)
                .ok()
                .map(|m| FileMeta {
                    modified: m.modified().ok(),
                    len: m.len(),
                });
            if current_meta != tri.doc_meta[idx] {
                ids.push(doc_id);
            }
        }
    }

    ids.sort_unstable();
    ids.dedup();

    let mut paths: Vec<(&'a Path, &'a str)> = Vec::with_capacity(ids.len() + added.len());
    for doc_id in ids {
        let idx = doc_id as usize;
        if range.contains(&idx) && !removed.contains(&doc_id) {
            paths.push((index.files[idx].0.as_path(), index.files[idx].1.as_str()));
        }
    }
    for (canon, full) in added {
        paths.push((canon.as_path(), full.as_str()));
    }
    Some(paths)
}

/// Scan a slice of candidate file paths (either trigram-narrowed or full fallback),
/// running inline with zero thread overhead for `<= 32` candidates and across
/// bounded cooperative-cancel workers for larger sets (`I01`, `I04`).
#[allow(clippy::disallowed_methods, clippy::too_many_arguments)]
fn scan_text_paths_slice(
    paths: &[&str],
    root: &Path,
    additional_roots: &[PathBuf],
    req: &IdeSearchReq,
    matcher: &Regex,
    prefilter: &LiteralBytePrefilter,
    compiled_glob: &CompiledFileGlob,
    limit: usize,
    cancel: &AtomicBool,
) -> IdeSearchResp {
    let total = paths.len();
    if total == 0 || limit == 0 || cancel.load(Ordering::Relaxed) {
        return IdeSearchResp {
            items: Vec::new(),
            truncated: false,
        };
    }

    let target = limit.saturating_add(1);
    let has_glob = compiled_glob.is_active();

    // Fast inline path for trigram-narrowed candidate sets (`<= 32` files): zero
    // thread-spawn or mutex overhead.
    if total <= 32 {
        let mut scratch: Vec<u8> = Vec::with_capacity(64 * 1024);
        let mut items: Vec<IdeSearchItem> = Vec::with_capacity(target.min(64));
        let mut truncated = false;
        for &full_path in paths {
            if cancel.load(Ordering::Relaxed) || items.len() >= target {
                if items.len() >= target {
                    truncated = true;
                }
                break;
            }
            let p = Path::new(full_path);
            if has_glob {
                let rel = display_rel_path_cow(p, root, additional_roots);
                if !compiled_glob.matches(&rel) {
                    continue;
                }
            }
            let Some(bytes) = read_text_file_into_scratch(p, &mut scratch) else {
                continue;
            };
            if !prefilter.matches_bytes(bytes) {
                continue;
            }
            let Ok(text) = std::str::from_utf8(bytes) else {
                continue;
            };
            if !req.regex && !prefilter.is_active() && !matcher.is_match(text) {
                continue;
            }
            let mut local_trunc = false;
            scan_text_in_file(
                full_path,
                text,
                matcher,
                target,
                &mut items,
                &mut local_trunc,
            );
            if local_trunc || items.len() >= target {
                truncated = true;
                break;
            }
        }
        items.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.line.cmp(&b.line)));
        if items.len() > limit {
            truncated = true;
            items.truncate(limit);
        }
        return IdeSearchResp { items, truncated };
    }

    let shared_items: Mutex<Vec<IdeSearchItem>> = Mutex::new(Vec::with_capacity(target.min(256)));
    let hit_count = AtomicUsize::new(0);
    let truncated_flag = AtomicBool::new(false);
    let next_idx = AtomicUsize::new(0);
    let lease = BoundedWorkerLease::acquire(search_worker_threads().min(total));
    let workers = lease.count();
    const CHUNK_SIZE: usize = 16;

    std::thread::scope(|scope| {
        for _ in 0..workers {
            let shared_items_ref = &shared_items;
            let hit_count_ref = &hit_count;
            let truncated_ref = &truncated_flag;
            let next_idx_ref = &next_idx;
            scope.spawn(move || {
                let mut scratch: Vec<u8> = Vec::with_capacity(64 * 1024);
                let mut local_hits: Vec<IdeSearchItem> = Vec::new();
                loop {
                    if cancel.load(Ordering::Relaxed)
                        || hit_count_ref.load(Ordering::Relaxed) >= target
                    {
                        break;
                    }
                    let start = next_idx_ref.fetch_add(CHUNK_SIZE, Ordering::Relaxed);
                    if start >= total {
                        break;
                    }
                    let end = (start + CHUNK_SIZE).min(total);
                    for &full_path in &paths[start..end] {
                        if cancel.load(Ordering::Relaxed) {
                            return;
                        }
                        let cur_hits = hit_count_ref.load(Ordering::Relaxed);
                        if cur_hits >= target {
                            return;
                        }
                        let p = Path::new(full_path);
                        if has_glob {
                            let rel = display_rel_path_cow(p, root, additional_roots);
                            if !compiled_glob.matches(&rel) {
                                continue;
                            }
                        }
                        let Some(bytes) = read_text_file_into_scratch(p, &mut scratch) else {
                            continue;
                        };
                        if !prefilter.matches_bytes(bytes) {
                            continue;
                        }
                        let Ok(text) = std::str::from_utf8(bytes) else {
                            continue;
                        };
                        if !req.regex && !prefilter.is_active() && !matcher.is_match(text) {
                            continue;
                        }
                        local_hits.clear();
                        let mut local_trunc = false;
                        let budget = target.saturating_sub(cur_hits);
                        if budget == 0 {
                            return;
                        }
                        scan_text_in_file(
                            full_path,
                            text,
                            matcher,
                            budget,
                            &mut local_hits,
                            &mut local_trunc,
                        );
                        if local_hits.is_empty() && !local_trunc {
                            continue;
                        }
                        let mut guard = shared_items_ref.lock().unwrap_or_else(|e| e.into_inner());
                        let space = target.saturating_sub(guard.len());
                        if local_hits.len() > space || local_trunc {
                            truncated_ref.store(true, Ordering::Relaxed);
                        }
                        let take = local_hits.len().min(space);
                        guard.extend(local_hits.drain(..take));
                        let new_len = guard.len();
                        hit_count_ref.store(new_len, Ordering::Relaxed);
                        if new_len >= target {
                            truncated_ref.store(true, Ordering::Relaxed);
                            return;
                        }
                    }
                }
            });
        }
    });
    drop(lease);

    let mut items = shared_items.into_inner().unwrap_or_else(|e| e.into_inner());
    let mut truncated = truncated_flag.load(Ordering::Relaxed) || items.len() > limit;
    items.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.line.cmp(&b.line)));
    if items.len() > limit {
        truncated = true;
        items.truncate(limit);
    }
    IdeSearchResp { items, truncated }
}

/// Text search over warm `cached_root_index` using `TrigramIndex` candidate
/// narrowing (`I01`, `I05`, `I08`) with exact verification and full fallback.
#[allow(clippy::disallowed_methods, clippy::too_many_arguments)]
fn search_local_text_parallel(
    root: &Path,
    additional_roots: &[PathBuf],
    restricted: bool,
    req: &IdeSearchReq,
    matcher: &Regex,
    prefilter: &LiteralBytePrefilter,
    compiled_glob: &CompiledFileGlob,
    limit: usize,
    cancel: &AtomicBool,
) -> Result<IdeSearchResp> {
    if limit == 0 || cancel.load(Ordering::Relaxed) {
        return Ok(IdeSearchResp {
            items: Vec::new(),
            truncated: false,
        });
    }

    let candidates = resolve_local_candidates_cancellable(
        root,
        additional_roots,
        restricted,
        req.scope_path.as_deref(),
        15_000,
        cancel,
    )?;
    if cancel.load(Ordering::Relaxed) || candidates.total_upper_bound() == 0 {
        return Ok(IdeSearchResp {
            items: Vec::new(),
            truncated: false,
        });
    }

    let mandatory_lit = extract_mandatory_literal(&req.query, req.regex, req.case_sensitive);

    if let Some(ref folded_lit) = mandatory_lit {
        match &candidates {
            CandidateFiles::SingleRoot {
                index,
                range,
                removed,
                added,
                ..
            } => {
                if let Some(entries) =
                    collect_trigram_candidate_paths(index, range, removed, added, folded_lit)
                {
                    let paths: Vec<&str> = entries.into_iter().map(|(_, p)| p).collect();
                    return Ok(scan_text_paths_slice(
                        &paths,
                        root,
                        additional_roots,
                        req,
                        matcher,
                        prefilter,
                        compiled_glob,
                        limit,
                        cancel,
                    ));
                }
            }
            CandidateFiles::MultiRoot { roots, .. } => {
                let mut snapshots: Vec<DirtySnapshot> = Vec::with_capacity(roots.len());
                for r in roots {
                    snapshots.push(snapshot_dirty_paths(r, None));
                }
                let mut all_paths: Vec<&str> = Vec::new();
                let mut seen: HashSet<&Path> = HashSet::new();
                let mut ok = true;
                for (r, (removed, added)) in roots.iter().zip(snapshots.iter()) {
                    let range = 0..r.files.len();
                    if let Some(entries) =
                        collect_trigram_candidate_paths(r, &range, removed, added, folded_lit)
                    {
                        for (canon, p) in entries {
                            if seen.insert(canon) {
                                all_paths.push(p);
                            }
                        }
                    } else {
                        ok = false;
                        break;
                    }
                }
                if ok {
                    return Ok(scan_text_paths_slice(
                        &all_paths,
                        root,
                        additional_roots,
                        req,
                        matcher,
                        prefilter,
                        compiled_glob,
                        limit,
                        cancel,
                    ));
                }
            }
            CandidateFiles::Owned(_) => {}
        }
    }

    // Fallback: full parallel scan over all eligible paths (queries < 3 chars,
    // complex regexes without a mandatory literal, non-ASCII case-insensitive, etc.).
    let mut flat: Vec<&str> = Vec::with_capacity(candidates.total_upper_bound());
    match &candidates {
        CandidateFiles::SingleRoot {
            index,
            range,
            removed,
            added,
            cap,
        } => {
            for idx in range.clone() {
                if flat.len() >= *cap {
                    break;
                }
                if !removed.contains(&(idx as u32)) {
                    flat.push(index.files[idx].1.as_str());
                }
            }
            for (_, p) in added {
                if flat.len() >= *cap {
                    break;
                }
                flat.push(p.as_str());
            }
            Ok(scan_text_paths_slice(
                &flat,
                root,
                additional_roots,
                req,
                matcher,
                prefilter,
                compiled_glob,
                limit,
                cancel,
            ))
        }
        CandidateFiles::MultiRoot { roots, cap } => {
            let snapshots = snapshot_multi_root_dirty(roots);
            let borrowed = collect_multi_root_paths(roots, &snapshots, *cap, cancel);
            Ok(scan_text_paths_slice(
                &borrowed,
                root,
                additional_roots,
                req,
                matcher,
                prefilter,
                compiled_glob,
                limit,
                cancel,
            ))
        }
        CandidateFiles::Owned(v) => {
            let borrowed: Vec<&str> = v.iter().map(String::as_str).collect();
            Ok(scan_text_paths_slice(
                &borrowed,
                root,
                additional_roots,
                req,
                matcher,
                prefilter,
                compiled_glob,
                limit,
                cancel,
            ))
        }
    }
}

/// Borrowed min-heap entry for top-K fuzzy filename ranking (`I07`):
/// keeps the worst of the top-K at the heap root so non-winning candidates
/// never allocate `IdeSearchItem` strings.
struct TopKFileCandidate<'a> {
    score: i32,
    rel_len: usize,
    rel: &'a str,
    full_path: &'a str,
}

impl PartialEq for TopKFileCandidate<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.score == other.score && self.rel_len == other.rel_len && self.rel == other.rel
    }
}

impl Eq for TopKFileCandidate<'_> {}

impl Ord for TopKFileCandidate<'_> {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        // Reversed so BinaryHeap (max-heap) pops the WORST candidate first:
        // lower score, longer rel_len, or lexicographically greater rel is worse.
        other
            .score
            .cmp(&self.score)
            .then_with(|| self.rel_len.cmp(&other.rel_len))
            .then_with(|| self.rel.cmp(other.rel))
    }
}

impl PartialOrd for TopKFileCandidate<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods)] // runs inside spawn_blocking
pub(super) fn search_local_sync(
    root: &Path,
    additional_roots: &[PathBuf],
    restricted: bool,
    req: &IdeSearchReq,
    limit: usize,
) -> Result<IdeSearchResp> {
    let cancel = AtomicBool::new(false);
    search_local_sync_cancellable(root, additional_roots, restricted, req, limit, &cancel)
}

#[allow(clippy::disallowed_methods)] // runs inside spawn_blocking
pub(super) fn search_local_sync_cancellable(
    root: &Path,
    additional_roots: &[PathBuf],
    restricted: bool,
    req: &IdeSearchReq,
    limit: usize,
    cancel: &AtomicBool,
) -> Result<IdeSearchResp> {
    let matcher = build_matcher(&req.query, req.regex, req.case_sensitive, req.whole_word)?;
    let prefilter = LiteralBytePrefilter::new(&req.query, req.regex, req.case_sensitive);
    let compiled_glob = CompiledFileGlob::compile_with_dependency_exclusion(
        req.file_glob.as_deref(),
        req.exclude_dependency_trees,
    );

    if matches!(req.mode, IdeSearchMode::Text) {
        return search_local_text_parallel(
            root,
            additional_roots,
            restricted,
            req,
            &matcher,
            &prefilter,
            &compiled_glob,
            limit,
            cancel,
        );
    }

    let candidates = resolve_local_candidates_cancellable(
        root,
        additional_roots,
        restricted,
        req.scope_path.as_deref(),
        15_000,
        cancel,
    )?;
    if cancel.load(Ordering::Relaxed) {
        return Ok(IdeSearchResp {
            items: Vec::new(),
            truncated: false,
        });
    }
    let total_upper = candidates.total_upper_bound();
    let use_fuzzy = !req.regex && !req.whole_word;
    let want_files = matches!(req.mode, IdeSearchMode::Files | IdeSearchMode::All);
    let want_symbols = matches!(req.mode, IdeSearchMode::Symbols | IdeSearchMode::All);
    let want_text = matches!(req.mode, IdeSearchMode::Text | IdeSearchMode::All);
    let q_lower_owned = if !req.case_sensitive && use_fuzzy {
        Some(req.query.to_lowercase())
    } else {
        None
    };
    let q_lower = q_lower_owned.as_deref().unwrap_or(req.query.as_str());

    let (files_quota, symbols_quota, text_quota) = if matches!(req.mode, IdeSearchMode::All) {
        all_mode_quotas(limit)
    } else {
        (
            if want_files { limit } else { 0 },
            if want_symbols { limit } else { 0 },
            if want_text { limit } else { 0 },
        )
    };

    // Pre-filter files by compiled glob once using zero-alloc Cow relative paths.
    let has_glob = compiled_glob.is_active();
    let multi_snapshots: Vec<DirtySnapshot> = match &candidates {
        CandidateFiles::MultiRoot { roots, .. } => snapshot_multi_root_dirty(roots),
        _ => Vec::new(),
    };
    let mut borrowed_eligible: Vec<(&str, std::borrow::Cow<'_, str>)> =
        Vec::with_capacity(total_upper);
    match &candidates {
        CandidateFiles::SingleRoot {
            index,
            range,
            removed,
            added,
            cap,
        } => {
            let mut seen_count = 0usize;
            for idx in range.clone() {
                if seen_count >= *cap {
                    break;
                }
                if removed.contains(&(idx as u32)) {
                    continue;
                }
                seen_count += 1;
                let full = index.files[idx].1.as_str();
                let rel = display_rel_path_cow(Path::new(full), root, additional_roots);
                if !has_glob || compiled_glob.matches(&rel) {
                    borrowed_eligible.push((full, rel));
                }
            }
            for (_, p) in added {
                if seen_count >= *cap {
                    break;
                }
                seen_count += 1;
                let full = p.as_str();
                let rel = display_rel_path_cow(Path::new(full), root, additional_roots);
                if !has_glob || compiled_glob.matches(&rel) {
                    borrowed_eligible.push((full, rel));
                }
            }
        }
        CandidateFiles::MultiRoot { roots, cap } => {
            for full in collect_multi_root_paths(roots, &multi_snapshots, *cap, cancel) {
                let rel = display_rel_path_cow(Path::new(full), root, additional_roots);
                if !has_glob || compiled_glob.matches(&rel) {
                    borrowed_eligible.push((full, rel));
                }
            }
        }
        CandidateFiles::Owned(v) => {
            for p in v {
                let full = p.as_str();
                let rel = display_rel_path_cow(Path::new(full), root, additional_roots);
                if !has_glob || compiled_glob.matches(&rel) {
                    borrowed_eligible.push((full, rel));
                }
            }
        }
    }
    let eligible = borrowed_eligible;

    // Pass 1 (cheap, in-memory): rank borrowed candidates in a top-K min-heap (`I07`)
    // and materialize `IdeSearchItem` strings ONLY for the `<= files_quota` winners.
    let mut file_items: Vec<IdeSearchItem> = Vec::new();
    let mut files_truncated = false;
    if want_files && files_quota > 0 {
        if use_fuzzy {
            let mut heap: BinaryHeap<TopKFileCandidate<'_>> =
                BinaryHeap::with_capacity(files_quota.saturating_add(1));
            for (full_path, rel) in &eligible {
                if let Some(score) =
                    score_file_match_prelowered(&req.query, q_lower, rel, req.case_sensitive)
                {
                    let cand = TopKFileCandidate {
                        score,
                        rel_len: rel.len(),
                        rel: rel.as_ref(),
                        full_path,
                    };
                    if heap.len() < files_quota {
                        heap.push(cand);
                    } else {
                        files_truncated = true;
                        if let Some(worst) = heap.peek() {
                            if cand < *worst {
                                heap.pop();
                                heap.push(cand);
                            }
                        }
                    }
                }
            }
            let mut winners = heap.into_vec();
            winners.sort_unstable_by(|a, b| {
                b.score
                    .cmp(&a.score)
                    .then_with(|| a.rel_len.cmp(&b.rel_len))
                    .then_with(|| a.rel.cmp(b.rel))
            });
            file_items = winners
                .into_iter()
                .map(|w| IdeSearchItem {
                    kind: IdeSearchItemKind::File,
                    path: w.full_path.to_string(),
                    line: None,
                    column: None,
                    preview: w.rel.to_owned(),
                    symbol_kind: None,
                    container: None,
                })
                .collect();
        } else {
            for (full_path, rel) in &eligible {
                if matcher.is_match(rel) {
                    if file_items.len() >= files_quota {
                        files_truncated = true;
                        break;
                    }
                    file_items.push(IdeSearchItem {
                        kind: IdeSearchItemKind::File,
                        path: (*full_path).to_string(),
                        line: None,
                        column: None,
                        preview: rel.as_ref().to_owned(),
                        symbol_kind: None,
                        container: None,
                    });
                }
            }
        }
    }

    // Pass 2: scan file bodies in parallel with independent per-kind quotas for symbols and text.
    let mut symbol_candidates: Vec<(i32, IdeSearchItem)> = Vec::new();
    let mut symbols_truncated = false;
    let symbol_collect_cap = if use_fuzzy {
        symbols_quota.saturating_mul(8).max(200)
    } else {
        symbols_quota
    };

    let mut text_items: Vec<IdeSearchItem> = Vec::new();
    let mut text_truncated = false;

    if ((want_symbols && symbols_quota > 0) || (want_text && text_quota > 0))
        && !eligible.is_empty()
        && !cancel.load(Ordering::Relaxed)
    {
        let next_idx = AtomicUsize::new(0);
        let sym_trunc_flag = AtomicBool::new(false);
        let text_trunc_flag = AtomicBool::new(false);
        let shared_syms: Mutex<Vec<(i32, IdeSearchItem)>> = Mutex::new(Vec::new());
        let shared_text: Mutex<Vec<IdeSearchItem>> = Mutex::new(Vec::new());
        let lease = BoundedWorkerLease::acquire(search_worker_threads().min(eligible.len()));
        let workers = lease.count();

        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    let mut scratch: Vec<u8> = Vec::with_capacity(64 * 1024);
                    let mut file_syms: Vec<(i32, IdeSearchItem)> = Vec::new();
                    let mut file_text: Vec<IdeSearchItem> = Vec::new();
                    loop {
                        if cancel.load(Ordering::Relaxed) {
                            break;
                        }
                        let need_symbols = want_symbols
                            && symbols_quota > 0
                            && !sym_trunc_flag.load(Ordering::Relaxed);
                        let need_text =
                            want_text && text_quota > 0 && !text_trunc_flag.load(Ordering::Relaxed);
                        if !need_symbols && !need_text {
                            break;
                        }
                        let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                        if idx >= eligible.len() {
                            break;
                        }
                        let full_path = eligible[idx].0;
                        let skip_sym_ext = is_non_code_symbol_file(full_path);
                        let do_symbols = need_symbols && !skip_sym_ext;
                        if !do_symbols && !need_text {
                            continue;
                        }
                        let Some(bytes) =
                            read_text_file_into_scratch(Path::new(full_path), &mut scratch)
                        else {
                            continue;
                        };
                        let byte_hit = prefilter.matches_bytes(bytes);
                        if !byte_hit && (!do_symbols || !use_fuzzy) {
                            continue;
                        }
                        let Ok(text) = std::str::from_utf8(bytes) else {
                            continue;
                        };
                        let literal_hit = if prefilter.is_active() {
                            byte_hit && (!req.whole_word || matcher.is_match(text))
                        } else {
                            req.regex || matcher.is_match(text)
                        };
                        if !literal_hit && (!do_symbols || !use_fuzzy) {
                            continue;
                        }

                        if do_symbols {
                            file_syms.clear();
                            let mut file_trunc = false;
                            scan_symbols_in_file(
                                full_path,
                                text,
                                &req.query,
                                q_lower,
                                req.case_sensitive,
                                use_fuzzy,
                                &matcher,
                                symbol_collect_cap,
                                &mut file_syms,
                                &mut file_trunc,
                            );
                            if !file_syms.is_empty() || file_trunc {
                                let mut g = shared_syms.lock().unwrap_or_else(|e| e.into_inner());
                                let space = symbol_collect_cap.saturating_sub(g.len());
                                if file_syms.len() > space || file_trunc {
                                    sym_trunc_flag.store(true, Ordering::Relaxed);
                                }
                                let take = file_syms.len().min(space);
                                g.extend(file_syms.drain(..take));
                            }
                        }
                        if need_text && literal_hit {
                            file_text.clear();
                            let mut file_trunc = false;
                            scan_text_in_file(
                                full_path,
                                text,
                                &matcher,
                                text_quota,
                                &mut file_text,
                                &mut file_trunc,
                            );
                            if !file_text.is_empty() || file_trunc {
                                let mut g = shared_text.lock().unwrap_or_else(|e| e.into_inner());
                                let space = text_quota.saturating_sub(g.len());
                                if file_text.len() > space || file_trunc {
                                    text_trunc_flag.store(true, Ordering::Relaxed);
                                }
                                let take = file_text.len().min(space);
                                g.extend(file_text.drain(..take));
                            }
                        }
                    }
                });
            }
        });
        drop(lease);

        symbol_candidates = shared_syms.into_inner().unwrap_or_else(|e| e.into_inner());
        symbols_truncated = sym_trunc_flag.load(Ordering::Relaxed);
        text_items = shared_text.into_inner().unwrap_or_else(|e| e.into_inner());
        text_truncated = text_trunc_flag.load(Ordering::Relaxed);
        text_items.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.line.cmp(&b.line)));
    }

    if use_fuzzy && !symbol_candidates.is_empty() {
        symbol_candidates.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| a.1.path.cmp(&b.1.path))
                .then_with(|| a.1.line.cmp(&b.1.line))
        });
    }
    if symbol_candidates.len() > symbols_quota {
        symbols_truncated = true;
        symbol_candidates.truncate(symbols_quota);
    }

    let mut items =
        Vec::with_capacity(file_items.len() + symbol_candidates.len() + text_items.len());
    items.extend(file_items);
    items.extend(symbol_candidates.into_iter().map(|(_, item)| item));
    items.extend(text_items);

    Ok(IdeSearchResp {
        items,
        truncated: files_truncated || symbols_truncated || text_truncated,
    })
}

#[allow(clippy::too_many_arguments)]
fn scan_symbols_in_file(
    full_path: &str,
    text: &str,
    query: &str,
    q_lower: &str,
    case_sensitive: bool,
    use_fuzzy: bool,
    matcher: &Regex,
    cap: usize,
    items: &mut Vec<(i32, IdeSearchItem)>,
    truncated: &mut bool,
) {
    static SYM_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"^\s*(?:pub(?:\([^)]*\))?\s+|public\s+|private\s+|protected\s+|export\s+|default\s+|async\s+|static\s+|final\s+|abstract\s+)*(?P<kw>fn|func|function|def|class|struct|enum|trait|interface|type|record|const)\s+(?P<name>[A-Za-z_][A-Za-z0-9_]*)",
        )
        .expect("valid static regex")
    });
    static GO_METHOD_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*func\s*\([^)]+\)\s*(?P<name>[A-Za-z_][A-Za-z0-9_]*)\s*\(")
            .expect("valid static regex")
    });
    static SHELL_FN_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*(?:function\s+)?(?P<name>[A-Za-z_][A-Za-z0-9_-]*)\s*\(\s*\)")
            .expect("valid static regex")
    });

    let sym_re = &*SYM_RE;
    let go_method_re = &*GO_METHOD_RE;
    let is_shell =
        full_path.ends_with(".sh") || full_path.ends_with(".bash") || full_path.ends_with(".zsh");
    let shell_fn_re = &*SHELL_FN_RE;

    for (idx, line) in text.lines().enumerate() {
        if !line_could_declare_symbol(line, is_shell) {
            continue;
        }
        let found: Option<(&str, &str)> = if let Some(cap) = sym_re.captures(line) {
            Some((
                cap.name("kw").map_or("symbol", |m| m.as_str()),
                cap.name("name").map_or("", |m| m.as_str()),
            ))
        } else if let Some(cap) = go_method_re.captures(line) {
            Some(("method", cap.name("name").map_or("", |m| m.as_str())))
        } else if is_shell {
            shell_fn_re
                .captures(line)
                .map(|cap| ("function", cap.name("name").map_or("", |m| m.as_str())))
        } else {
            None
        };

        let Some((kw, sym_name)) = found else {
            continue;
        };
        if sym_name.is_empty() {
            continue;
        }
        let score = if use_fuzzy {
            match score_symbol_match_prelowered(query, q_lower, sym_name, case_sensitive) {
                Some(s) => s,
                None => continue,
            }
        } else if matcher.is_match(sym_name) {
            0
        } else {
            continue;
        };
        if items.len() >= cap {
            *truncated = true;
            return;
        }
        items.push((
            score,
            IdeSearchItem {
                kind: IdeSearchItemKind::Symbol,
                path: full_path.to_string(),
                line: Some((idx + 1) as u32),
                column: Some(1),
                preview: line.trim().chars().take(180).collect(),
                symbol_kind: Some(kw.to_string()),
                container: None,
            },
        ));
    }
}

fn scan_text_in_file(
    full_path: &str,
    text: &str,
    matcher: &Regex,
    limit: usize,
    items: &mut Vec<IdeSearchItem>,
    truncated: &mut bool,
) {
    // Regex anchors and multiline patterns need the whole document, as in
    // Replace. Keep one hit per starting line and show that line in the list.
    let bytes = text.as_bytes();
    let mut search_pos = 0usize;
    let mut line_no = 1u32;
    let mut last_counted_pos = 0usize;
    while search_pos <= text.len() {
        let Some(m) = matcher.find_at(text, search_pos) else {
            break;
        };
        let line_start = bytes[..m.start()]
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |p| p + 1);
        line_no += bytes[last_counted_pos..line_start]
            .iter()
            .filter(|&&b| b == b'\n')
            .count() as u32;
        last_counted_pos = line_start;
        let line_end = bytes[m.start()..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(text.len(), |rel| m.start() + rel);
        if items.len() >= limit {
            *truncated = true;
            return;
        }
        let raw_line = &text[line_start..line_end];
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let match_rel = (m.start() - line_start).min(line.len());
        let col = (line[..match_rel].encode_utf16().count() + 1) as u32;
        items.push(IdeSearchItem {
            kind: IdeSearchItemKind::Text,
            path: full_path.to_string(),
            line: Some(line_no),
            column: Some(col),
            preview: line.trim().chars().take(200).collect(),
            symbol_kind: None,
            container: None,
        });
        if line_end >= text.len() {
            break;
        }
        search_pos = (line_end + 1).max(m.end());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::IdeTargetSpec;

    fn make_req(root: &Path, query: &str, mode: IdeSearchMode, limit: usize) -> IdeSearchReq {
        IdeSearchReq {
            target: IdeTargetSpec::local(root.to_string_lossy().into_owned()),
            query: query.into(),
            mode,
            case_sensitive: false,
            regex: false,
            whole_word: false,
            file_glob: None,
            scope_path: None,
            limit: Some(limit),
            exclude_dependency_trees: false,
        }
    }

    #[test]
    fn text_search_does_not_require_literals_inside_nested_classes() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("sample.txt"), "1").unwrap();
        let mut req = make_req(dir.path(), "[[:digit:]abc]", IdeSearchMode::Text, 10);
        req.regex = true;
        let hits = search_local_sync(dir.path(), &[], false, &req, 10).unwrap();
        assert_eq!(hits.items.len(), 1);
    }

    #[test]
    fn text_search_skips_binary_markers_after_the_first_block() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("file.txt"),
            format!("{}\0needle", "a".repeat(5000)),
        )
        .unwrap();
        let req = make_req(dir.path(), "needle", IdeSearchMode::Text, 10);
        let hits = search_local_sync(dir.path(), &[], false, &req, 10).unwrap();
        assert!(hits.items.is_empty());
    }

    #[test]
    fn text_search_keeps_unicode_case_folds_before_and_after_indexing() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::write(root.join("units.txt"), "Kelvin ſound").unwrap();
        let index = cached_root_index_cancellable(&root, false, 15_000, 15_000, None).unwrap();
        for query in ["kelvin", "sound"] {
            let mut req = make_req(&root, query, IdeSearchMode::Text, 10);
            assert!(LiteralBytePrefilter::new(query, false, false)
                .matches_bytes("Kelvin ſound".as_bytes()));
            index
                .trigrams
                .finish_build(Arc::new(TrigramIndex::build(&index.files)));
            assert_eq!(
                search_local_sync(&root, &[], false, &req, 10)
                    .unwrap()
                    .items
                    .len(),
                1
            );
            req.case_sensitive = true;
            assert!(search_local_sync(&root, &[], false, &req, 10)
                .unwrap()
                .items
                .is_empty());
        }
    }

    #[test]
    fn history_restore_refreshes_an_already_warm_search_index() {
        let dir = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let store = crate::local_history::LocalHistoryStore::new(data.path().to_owned());
        let entry = store
            .record_bytes_sync(
                &root,
                &root.join("note.txt"),
                b"recovered",
                "deleted",
                "Deleted",
                false,
            )
            .unwrap()
            .unwrap();
        for i in 0..=SMALL_ROOT_STAT_VERIFY_THRESHOLD {
            std::fs::write(root.join(format!("{i}.txt")), "other").unwrap();
        }
        let index = cached_root_index_cancellable(&root, false, 15_000, 15_000, None).unwrap();
        index
            .trigrams
            .finish_build(Arc::new(TrigramIndex::build(&index.files)));
        store.restore_entry(&root, &[], true, &entry.id).unwrap();
        let req = make_req(&root, "recovered", IdeSearchMode::Text, 10);
        let hits = search_local_sync(&root, &[], false, &req, 10).unwrap();
        assert_eq!(hits.items.len(), 1);
        assert_eq!(hits.items[0].path, entry.path);
    }

    #[test]
    fn replace_refreshes_an_already_warm_search_index() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for i in 0..=SMALL_ROOT_STAT_VERIFY_THRESHOLD {
            std::fs::write(root.join(format!("{i}.txt")), "before").unwrap();
        }
        let index = cached_root_index_cancellable(&root, false, 15_000, 15_000, None).unwrap();
        index
            .trigrams
            .finish_build(Arc::new(TrigramIndex::build(&index.files)));
        let req = crate::types::IdeReplaceReq {
            query: "before".into(),
            replacement: "after".into(),
            paths: Some(vec!["0.txt".into()]),
            ..Default::default()
        };
        let resp = replace_local_sync(
            &root,
            &[],
            false,
            &req,
            &Regex::new("before").unwrap(),
            None,
        )
        .unwrap();
        assert_eq!(resp.files_changed, 1);
        let hits = search_local_sync(
            &root,
            &[],
            false,
            &make_req(&root, "after", IdeSearchMode::Text, 10),
            10,
        )
        .unwrap();
        assert_eq!(hits.items.len(), 1);
    }

    #[test]
    fn file_mask_wildcards_respect_directory_boundaries() {
        let glob = CompiledFileGlob::compile(Some("**/config.toml"));
        assert!(glob.matches("config.toml"));
        assert!(glob.matches("src/nested/config.toml"));
        assert!(!glob.matches("src/otherconfig.toml"));
        let single = CompiledFileGlob::compile(Some("src/a?b/*.rs"));
        assert!(single.matches("src/axb/file.rs"));
        assert!(!single.matches("src/a/b/file.rs"));
    }

    #[test]
    fn compound_file_masks_include_and_exclude_the_entire_suffix() {
        let tests = CompiledFileGlob::compile(Some("*.test.ts"));
        assert!(tests.matches("src/button.unit.TEST.ts"));
        assert!(!tests.matches("src/button.ts"));
        assert!(!tests.matches("src/buttonXtest.ts"));

        let sources = CompiledFileGlob::compile(Some("*.ts; !*.test.ts"));
        assert!(!sources.matches("button.test.ts"));
        assert!(sources.matches("src/button.ts"));
    }

    #[test]
    fn fuzzy_file_ranking_orders_exact_prefix_fuzzy_basename_before_path_substring() {
        let exact = score_file_match("editor.rs", "src/editor.rs", false).unwrap();
        let prefix = score_file_match("editor", "src/editor_area.rs", false).unwrap();
        let fuzzy_base = score_file_match("edta", "src/EditorArea.rs", false).unwrap();
        let path_sub = score_file_match("edta", "src/edta/readme.md", false).unwrap();
        assert!(exact > prefix);
        assert!(prefix > fuzzy_base);
        assert!(fuzzy_base > path_sub);

        assert!(
            score_file_match("ideed", "ui/src/modules/ide/IdeEditorArea.svelte", false).is_some()
        );
        assert!(score_file_match(
            "wfpage",
            "ui/src/modules/workflows/WorkflowPage.svelte",
            false
        )
        .is_some());
    }

    #[test]
    fn multi_root_text_search_finds_first_added_file() {
        let d1 = tempfile::tempdir().unwrap();
        let d2 = tempfile::tempdir().unwrap();
        let root = d1.path();
        let attached = [d2.path().to_owned()];
        let req = make_req(root, "needle", IdeSearchMode::Text, 10);
        let search = || {
            search_local_sync(root, &attached, false, &req, 10)
                .unwrap()
                .items
        };
        assert!(search().is_empty());
        let file = d2.path().join("added.txt");
        std::fs::write(&file, "needle").unwrap();
        invalidate_file_index_cache(&file);
        assert_eq!(search().len(), 1);
    }

    #[test]
    fn updating_ignore_rules_refreshes_search_and_replacement_candidates() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let file = root.join("note.txt");
        let ignore = root.join(".ignore");
        std::fs::write(&file, "needle").unwrap();
        let req = make_req(root, "needle", IdeSearchMode::Text, 10);
        let search = || search_local_sync(root, &[], false, &req, 10).unwrap().items;
        assert_eq!(search().len(), 1);
        std::fs::write(&ignore, "note.txt\n").unwrap();
        invalidate_file_index_cache(&ignore);
        assert!(search().is_empty());
        // Editing a now-ignored file must not reintroduce it as a new path.
        std::fs::write(&file, "updated needle").unwrap();
        invalidate_file_index_cache(&file);
        assert!(search().is_empty());
        assert!(!collect_local_files_multi(root, &[], false, None, 10)
            .unwrap()
            .iter()
            .any(|p| Path::new(p) == file));
        std::fs::remove_file(&ignore).unwrap();
        invalidate_file_index_cache(&ignore);
        assert_eq!(search().len(), 1);
    }

    #[test]
    fn file_index_cache_reuses_walk_and_respects_invalidation() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("src")).unwrap();
        std::fs::write(
            tmp.path().join("src/IdeEditorArea.svelte"),
            "<script></script>",
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("src/WorkflowPage.svelte"),
            "<script></script>",
        )
        .unwrap();

        invalidate_file_index_cache(tmp.path());
        let before = FILE_INDEX_WALKS.get();

        let r1 = search_local_sync(
            tmp.path(),
            &[],
            false,
            &make_req(tmp.path(), "wfpage", IdeSearchMode::Files, 50),
            50,
        )
        .unwrap();
        assert_eq!(r1.items.len(), 1);
        assert!(r1.items[0].preview.ends_with("WorkflowPage.svelte"));
        let after_first = FILE_INDEX_WALKS.get();
        assert!(after_first > before, "first search must walk the root");

        let r2 = search_local_sync(
            tmp.path(),
            &[],
            false,
            &make_req(tmp.path(), "ideed", IdeSearchMode::Files, 50),
            50,
        )
        .unwrap();
        assert_eq!(r2.items.len(), 1);
        assert!(r2.items[0].preview.ends_with("IdeEditorArea.svelte"));
        assert_eq!(
            FILE_INDEX_WALKS.get(),
            after_first,
            "second search on same root must hit the cached file index"
        );

        std::fs::write(tmp.path().join("src/NewPanel.svelte"), "<div/>").unwrap();
        invalidate_file_index_cache(tmp.path());
        let r3 = search_local_sync(
            tmp.path(),
            &[],
            false,
            &make_req(tmp.path(), "nwpan", IdeSearchMode::Files, 50),
            50,
        )
        .unwrap();
        assert_eq!(r3.items.len(), 1);
        assert!(r3.items[0].preview.ends_with("NewPanel.svelte"));
        assert!(FILE_INDEX_WALKS.get() > after_first);
    }

    #[test]
    fn all_mode_uses_per_kind_quotas_and_runs_filename_pass_first() {
        let tmp = tempfile::tempdir().unwrap();
        // A file with 100 text matches alphabetically before the matching filename & symbol.
        let noisy = (0..100)
            .map(|i| format!("let line_{i} = \"needle\";"))
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(tmp.path().join("aaa_noisy.rs"), noisy).unwrap();
        std::fs::write(
            tmp.path().join("zzz_needle.rs"),
            "pub fn needle_runner() {}\n",
        )
        .unwrap();

        invalidate_file_index_cache(tmp.path());
        let resp = search_local_sync(
            tmp.path(),
            &[],
            false,
            &make_req(tmp.path(), "needle", IdeSearchMode::All, 80),
            80,
        )
        .unwrap();

        let files: Vec<_> = resp
            .items
            .iter()
            .filter(|i| i.kind == IdeSearchItemKind::File)
            .collect();
        let symbols: Vec<_> = resp
            .items
            .iter()
            .filter(|i| i.kind == IdeSearchItemKind::Symbol)
            .collect();
        let texts: Vec<_> = resp
            .items
            .iter()
            .filter(|i| i.kind == IdeSearchItemKind::Text)
            .collect();

        assert!(
            files.iter().any(|i| i.preview.ends_with("zzz_needle.rs")),
            "matching filename must not be dropped by noisy text hits"
        );
        assert!(
            symbols.iter().any(|i| i.preview.contains("needle_runner")),
            "matching symbol must not be dropped by noisy text hits"
        );
        assert_eq!(texts.len(), 30, "text quota at limit=80 should be 30");
        assert!(resp.truncated);
    }

    #[test]
    fn fuzzy_symbol_search_finds_camelcase_subsequence() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("engine.rs"),
            "pub struct OrderEngine {}\npub fn compute_total_amount() -> i32 { 0 }\n",
        )
        .unwrap();

        invalidate_file_index_cache(tmp.path());
        let resp = search_local_sync(
            tmp.path(),
            &[],
            false,
            &make_req(tmp.path(), "ordeng", IdeSearchMode::Symbols, 20),
            20,
        )
        .unwrap();
        assert_eq!(resp.items.len(), 1);
        assert_eq!(resp.items[0].kind, IdeSearchItemKind::Symbol);
        assert!(resp.items[0].preview.contains("OrderEngine"));
    }

    #[test]
    fn trigram_index_literal_and_case_insensitive_search() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("alpha.rs");
        let b = tmp.path().join("beta.rs");
        let c = tmp.path().join("gamma.rs");
        std::fs::write(&a, "pub const POST_DOC_IDLE_GRACE: u64 = 60;\n").unwrap();
        std::fs::write(&b, "fn unrelated_helper() { println!(\"hello\"); }\n").unwrap();
        std::fs::write(&c, "// lowercase post_doc_idle_grace reference\n").unwrap();

        let files = vec![
            (a.canonicalize().unwrap(), a.to_string_lossy().into_owned()),
            (b.canonicalize().unwrap(), b.to_string_lossy().into_owned()),
            (c.canonicalize().unwrap(), c.to_string_lossy().into_owned()),
        ];
        let tri = TrigramIndex::build(&files);
        let hits = tri.query_candidates(b"post_doc_idle_grace").unwrap();
        assert_eq!(hits, vec![0, 2]);
        assert!(tri
            .query_candidates(b"never_present_xyz")
            .unwrap()
            .is_empty());
        assert!(tri.query_candidates(b"ab").is_none());

        invalidate_file_index_cache(tmp.path());
        // Case-insensitive search finds both alpha.rs and gamma.rs.
        let r_ci = search_local_sync(
            tmp.path(),
            &[],
            false,
            &make_req(tmp.path(), "POST_DOC_IDLE_GRACE", IdeSearchMode::Text, 20),
            20,
        )
        .unwrap();
        assert_eq!(r_ci.items.len(), 2);

        // Case-sensitive search narrows via trigram index and verifies exact case.
        let mut req_cs = make_req(tmp.path(), "POST_DOC_IDLE_GRACE", IdeSearchMode::Text, 20);
        req_cs.case_sensitive = true;
        let r_cs = search_local_sync(tmp.path(), &[], false, &req_cs, 20).unwrap();
        assert_eq!(r_cs.items.len(), 1);
        assert!(r_cs.items[0].path.ends_with("alpha.rs"));
    }

    #[test]
    fn trigram_index_verifies_dirty_and_incrementally_reconciled_files() {
        let tmp = tempfile::tempdir().unwrap();
        // Create 80 files (> SMALL_ROOT_STAT_VERIFY_THRESHOLD) to exercise the
        // incremental dirty-overlay reconciliation path without full root walks.
        for i in 0..80 {
            std::fs::write(
                tmp.path().join(format!("file_{i:03}.rs")),
                format!("pub fn func_{i}() {{ let x = {i}; }}\n"),
            )
            .unwrap();
        }
        invalidate_file_index_cache(tmp.path());

        let r0 = search_local_sync(
            tmp.path(),
            &[],
            false,
            &make_req(tmp.path(), "NEW_UNIQUE_TOKEN", IdeSearchMode::Text, 20),
            20,
        )
        .unwrap();
        assert!(r0.items.is_empty());
        let walks_after_warm = FILE_INDEX_WALKS.get();

        // Modify one file and reconcile just that file (no full root walk!).
        let edited = tmp.path().join("file_042.rs");
        std::fs::write(&edited, "pub const NEW_UNIQUE_TOKEN: &str = \"ok\";\n").unwrap();
        invalidate_file_index_cache(&edited);

        let r1 = search_local_sync(
            tmp.path(),
            &[],
            false,
            &make_req(tmp.path(), "NEW_UNIQUE_TOKEN", IdeSearchMode::Text, 20),
            20,
        )
        .unwrap();
        assert_eq!(r1.items.len(), 1);
        assert!(r1.items[0].path.ends_with("file_042.rs"));
        assert_eq!(
            FILE_INDEX_WALKS.get(),
            walks_after_warm,
            "single-file reconciliation must not re-walk the entire root"
        );

        // Creating a brand-new file and reconciling just that path makes it searchable immediately.
        let added = tmp.path().join("file_brand_new.rs");
        std::fs::write(&added, "pub const NEW_UNIQUE_TOKEN: usize = 7;\n").unwrap();
        invalidate_file_index_cache(&added);

        let r2 = search_local_sync(
            tmp.path(),
            &[],
            false,
            &make_req(tmp.path(), "NEW_UNIQUE_TOKEN", IdeSearchMode::Text, 20),
            20,
        )
        .unwrap();
        assert_eq!(r2.items.len(), 2);
        assert_eq!(FILE_INDEX_WALKS.get(), walks_after_warm);

        // Removing the file reconciles cleanly without ghost matches.
        std::fs::remove_file(&added).unwrap();
        invalidate_file_index_cache(&added);
        let r3 = search_local_sync(
            tmp.path(),
            &[],
            false,
            &make_req(tmp.path(), "NEW_UNIQUE_TOKEN", IdeSearchMode::Text, 20),
            20,
        )
        .unwrap();
        assert_eq!(r3.items.len(), 1);
    }

    #[test]
    fn extract_mandatory_literal_handles_regex_safely() {
        assert_eq!(
            extract_mandatory_literal(r"^pub fn handle_request\(", true, false).as_deref(),
            Some(b"pub fn handle_request(".as_slice())
        );
        assert_eq!(extract_mandatory_literal(r"foo|bar", true, false), None);
        assert_eq!(
            extract_mandatory_literal(r"foob?ar", true, false).as_deref(),
            Some(b"foo".as_slice())
        );
        assert_eq!(extract_mandatory_literal(r"(?x)foo bar", true, false), None);
        assert_eq!(
            extract_mandatory_literal(r"a{0,2}hello_world", true, true).as_deref(),
            Some(b"hello_world".as_slice())
        );
        // Backslash escapes like `\x66`, `\u{66}`, `\d`, `\w`, `\s`, `\b`, `\p{..}`
        // must disable literal extraction so regexes never drop valid matches.
        assert_eq!(extract_mandatory_literal(r"\x66oobar", true, false), None);
        assert_eq!(extract_mandatory_literal(r"\u{66}oobar", true, false), None);
        assert_eq!(extract_mandatory_literal(r"\d+foobar", true, false), None);
        assert_eq!(extract_mandatory_literal(r"\bfoobar\b", true, false), None);
        assert_eq!(extract_mandatory_literal(r"\p{Lu}oobar", true, false), None);
    }

    #[test]
    fn regex_hex_escape_search_matches_decoded_literal() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("sample.rs"), "let s = \"foobar\";\n").unwrap();
        invalidate_file_index_cache(tmp.path());

        let mut req = make_req(tmp.path(), r"\x66oobar", IdeSearchMode::Text, 20);
        req.regex = true;
        let resp = search_local_sync(tmp.path(), &[], false, &req, 20).unwrap();
        assert_eq!(
            resp.items.len(),
            1,
            "\\x66oobar regex must match foobar without prefilter false-negative"
        );
        assert!(resp.items[0].preview.contains("foobar"));
    }

    #[test]
    fn trigram_slot_is_ready_only_and_binary_files_do_not_consume_budget() {
        let slot = TrigramSlot::new();
        assert!(slot.try_get().is_none());
        assert!(slot.try_start_build());
        // While Building, try_get returns None immediately without blocking.
        assert!(slot.try_get().is_none());
        assert!(!slot.try_start_build());
        slot.abort_build();
        assert!(slot.try_start_build());

        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp.path().join("blob.bin");
        let txt = tmp.path().join("code.rs");
        let mut bin_bytes = vec![0u8; 8192];
        bin_bytes[0] = 0x7f;
        std::fs::write(&bin, &bin_bytes).unwrap();
        std::fs::write(&txt, "fn searchable_symbol() {}\n").unwrap();
        let files = vec![
            (
                bin.canonicalize().unwrap(),
                bin.to_string_lossy().into_owned(),
            ),
            (
                txt.canonicalize().unwrap(),
                txt.to_string_lossy().into_owned(),
            ),
        ];
        let idx = Arc::new(TrigramIndex::build(&files));
        assert!(
            idx.unindexed_docs.is_empty(),
            "binary file must not be placed in unindexed_docs"
        );
        assert_eq!(idx.query_candidates(b"searchable_symbol").unwrap(), vec![1]);
        slot.finish_build(idx);
        assert!(slot.try_get().is_some());
    }

    #[test]
    fn top_k_filename_ranking_orders_best_winners_and_marks_truncated() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("nested/deep")).unwrap();
        std::fs::write(tmp.path().join("alpha.rs"), "").unwrap();
        std::fs::write(tmp.path().join("alpha_service.rs"), "").unwrap();
        std::fs::write(tmp.path().join("nested/my_alpha_helper.rs"), "").unwrap();
        std::fs::write(tmp.path().join("nested/deep/zzz_a_l_p_h_a.rs"), "").unwrap();
        for i in 0..10 {
            std::fs::write(tmp.path().join(format!("nested/other_alpha_{i}.rs")), "").unwrap();
        }

        invalidate_file_index_cache(tmp.path());
        let resp = search_local_sync(
            tmp.path(),
            &[],
            false,
            &make_req(tmp.path(), "alpha", IdeSearchMode::Files, 3),
            3,
        )
        .unwrap();
        assert_eq!(resp.items.len(), 3);
        assert!(resp.truncated, "more than 3 matches must set truncated");
        assert_eq!(resp.items[0].preview, "alpha.rs");
        assert_eq!(resp.items[1].preview, "alpha_service.rs");
    }

    #[test]
    fn folder_scoped_search_and_cooperative_cancellation() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join("pkg_a")).unwrap();
        std::fs::create_dir_all(root.join("pkg_b")).unwrap();
        std::fs::write(root.join("pkg_a/a.rs"), "const SHARED_MARK = 1;\n").unwrap();
        std::fs::write(root.join("pkg_b/b.rs"), "const SHARED_MARK = 2;\n").unwrap();

        invalidate_file_index_cache(&root);
        // Warm root index first.
        let all = search_local_sync(
            &root,
            &[],
            false,
            &make_req(&root, "SHARED_MARK", IdeSearchMode::Text, 20),
            20,
        )
        .unwrap();
        assert_eq!(all.items.len(), 2);

        // Folder-scoped search slices without re-walking and returns only pkg_a.
        let mut scoped = make_req(&root, "SHARED_MARK", IdeSearchMode::Text, 20);
        scoped.scope_path = Some("pkg_a".into());
        let scoped_resp = search_local_sync(&root, &[], false, &scoped, 20).unwrap();
        assert_eq!(scoped_resp.items.len(), 1);
        assert!(scoped_resp.items[0].path.ends_with("pkg_a/a.rs"));

        // Cooperative cancellation stops search immediately.
        let cancelled = AtomicBool::new(true);
        let cancel_resp = search_local_sync_cancellable(
            &root,
            &[],
            false,
            &make_req(&root, "SHARED_MARK", IdeSearchMode::Text, 20),
            20,
            &cancelled,
        )
        .unwrap();
        assert!(cancel_resp.items.is_empty());
    }

    #[test]
    fn sweep_idle_evicts_expired_root_indexes_and_clears_trigrams() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::write(root.join("hello.rs"), "pub fn needle_sweep() {}\n").unwrap();
        invalidate_file_index_cache(&root);
        let resp = search_local_sync(
            &root,
            &[],
            false,
            &make_req(&root, "needle_sweep", IdeSearchMode::Text, 10),
            10,
        )
        .unwrap();
        assert_eq!(resp.items.len(), 1);
        assert!(file_index_cache()
            .lock()
            .unwrap()
            .keys()
            .any(|k| k.canon_root == root));
        let evicted = sweep_idle_with_ttl(Duration::ZERO);
        assert!(evicted >= 1);
        assert!(!file_index_cache()
            .lock()
            .unwrap()
            .keys()
            .any(|k| k.canon_root == root));
    }
}
