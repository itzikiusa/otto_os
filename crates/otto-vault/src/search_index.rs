//! The vault's full-text index, v2: tokens only, no second copy of the body.
//!
//! Layout (created at runtime by [`Store::ensure_fts`], derived like every
//! vault table, inside the main state database `otto.db`):
//!
//! - `vault_fts2` — a CONTENTLESS FTS5 table (`content=''`,
//!   `contentless_delete=1`): the inverted index plus per-row token counts
//!   (bm25 needs them), never the text. The v1 `vault_fts` stored every note
//!   body a second time (~78 MB of bodies at 10k notes).
//! - `vault_fts2_docs (rid, vault_id, path)` — which note each row is.
//!
//! Snippets are produced at query time for the returned page only: the
//! page's files are read (same 4 MiB body rule as indexing) into a scratch
//! in-memory FTS5 table with the same tokenizer, and FTS5's own `snippet()`
//! runs there — the snippet algorithm reads only the row and the query, so
//! the result is identical to `snippet()` over a stored body.
//!
//! Upgrade / rebuild: nothing is migrated in place. A v1 table is dropped on
//! the first probe and every note missing from v2 is filled by a background
//! backfill — bounded batches of [`BACKFILL_BATCH`] notes per transaction,
//! yielding between batches, logged with counts, resumable (the work list is
//! "notes without a row", so a restart picks up where it stopped). Search
//! keeps answering from what is indexed so far and says so
//! ([`SearchIndexStatus`] on the search page and the vault status).
//!
//! Space: dropping v1 puts its pages on `otto.db`'s freelist. This module
//! never VACUUMs the shared database; the daemon's hourly
//! `incremental_vacuum` (otto-state `maintenance.rs`) returns them to the OS
//! once the file is in incremental mode. Within the vault index, the merge
//! pass ([`Store::fts_merge`]) compacts segments and drops delete tombstones.

use std::collections::{BinaryHeap, HashMap, HashSet};
use std::os::unix::fs::MetadataExt;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use otto_core::{Error, Result};
use sqlx::Connection;

use crate::engine::{fuzzy_score, VaultEngine};
use crate::scan::MAX_FTS_BYTES;
use crate::store::{fts_clear_slot_conn, fts_put_slot_conn, FtsMeta, FtsSlot, Store};
use crate::types::{SearchHit, SearchIndexStatus, SwitchHit};

/// Notes per backfill query batch (metadata only).
pub(crate) const BACKFILL_BATCH: i64 = 100;
/// Byte ceiling per backfill read+write transaction so large notes don't buffer ~400 MiB.
const BACKFILL_BATCH_BYTES: usize = 8 * 1024 * 1024;
/// A backfill that wrote at least this many rows ends with a merge pass.
const MERGE_AFTER_ROWS: i64 = 500;
/// Pages per `('merge', -N)` step (negative: every segment is eligible) and
/// the step cap of one pass, so a pass never holds the writer for long.
const MERGE_PAGES: i64 = 256;
const MERGE_MAX_STEPS: usize = 400;
/// Bounded cache for FTS5 snippets keyed by `(root, path, expr)` and validated
/// against `(mtime_ns, size)` so repeated searches skip reopening & tokenizing.
const SNIPPET_CACHE_CAP: usize = 512;
const SNIPPET_CACHE_MAX_BYTES: usize = 2 * 1024 * 1024;
/// Only materialize disk snippets for the leading visible page rows so a
/// 200-row query does not open and tokenize 200 note bodies synchronously.
const SNIPPET_MAX_ROWS: usize = 50;
/// Read + tokenize snippet misses in small byte-bounded batches (~8 MiB) so
/// concurrent cold searches never buffer ~200 MiB waiting on the scratch DB.
const SNIPPET_BATCH_BYTES: usize = 8 * 1024 * 1024;
const SNIPPET_BATCH_MAX_DOCS: usize = 8;
/// Parallel in-memory SQLite FTS5 scratch connections for snippet extraction,
/// removing the single-connection mutex bottleneck under concurrent searches.
const SNIPPET_POOL_SIZE: usize = 4;

type FileRev = (i64, u64);
type SnippetCacheKey = (String, String, String);
type SwitcherCacheKey = (i64, usize, usize);
type SwitcherCacheEntry = (SwitcherCacheKey, i64, Arc<Vec<SwitchCand>>);

/// Bounded pool of independent in-memory SQLite FTS5 scratch connections so
/// concurrent searches generate snippets in parallel without lock contention.
struct SnippetPool {
    permits: Arc<tokio::sync::Semaphore>,
    idle: Mutex<Vec<sqlx::SqliteConnection>>,
}

impl Default for SnippetPool {
    fn default() -> Self {
        Self {
            permits: Arc::new(tokio::sync::Semaphore::new(SNIPPET_POOL_SIZE)),
            idle: Mutex::default(),
        }
    }
}

impl SnippetPool {
    async fn open_scratch() -> std::result::Result<sqlx::SqliteConnection, sqlx::Error> {
        let mut c = sqlx::SqliteConnection::connect("sqlite::memory:").await?;
        sqlx::query(
            "CREATE VIRTUAL TABLE s USING fts5(title, body, \
             tokenize='unicode61 remove_diacritics 2')",
        )
        .execute(&mut c)
        .await?;
        Ok(c)
    }

    async fn snippets(
        &self,
        expr: &str,
        docs: &[(&str, &str)],
    ) -> std::result::Result<Vec<Option<String>>, sqlx::Error> {
        let _permit = self
            .permits
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| sqlx::Error::PoolClosed)?;
        let maybe_conn = self.idle.lock().unwrap_or_else(|e| e.into_inner()).pop();
        let mut conn = match maybe_conn {
            Some(c) => c,
            None => Self::open_scratch().await?,
        };
        let res = async {
            let mut tx = conn.begin().await?;
            for (i, (title, body)) in docs.iter().enumerate() {
                sqlx::query("INSERT INTO s (rowid, title, body) VALUES (?, ?, ?)")
                    .bind(i as i64)
                    .bind(*title)
                    .bind(*body)
                    .execute(&mut *tx)
                    .await?;
            }
            let rows: Vec<(i64, String)> = sqlx::query_as(
                "SELECT rowid, snippet(s, 1, '\u{2039}', '\u{203a}', '…', 14) FROM s WHERE s MATCH ?",
            )
            .bind(expr)
            .fetch_all(&mut *tx)
            .await?;
            // The page is scratch: rolling back leaves the table empty.
            tx.rollback().await?;
            Ok::<_, sqlx::Error>(rows)
        }
        .await;
        match res {
            Ok(rows) => {
                let mut idle = self.idle.lock().unwrap_or_else(|e| e.into_inner());
                if idle.len() < SNIPPET_POOL_SIZE {
                    idle.push(conn);
                }
                let mut out = vec![None; docs.len()];
                for (rid, snip) in rows {
                    if let Some(slot) = usize::try_from(rid).ok().and_then(|i| out.get_mut(i)) {
                        *slot = Some(snip);
                    }
                }
                Ok(out)
            }
            Err(e) => {
                // Drop unhealthy scratch connection rather than returning it.
                drop(conn);
                Err(e)
            }
        }
    }
}

pub(crate) struct SwitchStrings {
    pub path: String,
    pub title: String,
    pub aliases: Vec<String>,
    pub search_lc: Vec<String>,
}

/// Compact, lock-free snapshot of one note's switcher metadata so fuzzy
/// matching runs off-lock on a blocking worker without pinning the index lock.
pub(crate) struct SwitchCand {
    pub strings: Arc<SwitchStrings>,
    pub mtime_ns: i64,
}

/// Engine-side state of the full-text index.
pub(crate) struct SearchIndexes {
    /// Vaults this process found complete (nothing missing): no further
    /// counting per read.
    verified: Mutex<HashSet<i64>>,
    /// Running backfills → live progress.
    running: Mutex<HashMap<i64, Arc<Progress>>>,
    /// Vaults whose rows were cleared by a rebuild while a backfill was
    /// already running: that task makes another full pass before it ends
    /// (its path cursor may be past notes the clear just emptied). Read and
    /// written only under the `running` lock, so no request is lost.
    rerun: Mutex<HashSet<i64>>,
    /// Bound concurrent FTS backfills across vaults so RAM and writer lock stay bounded.
    backfill_permits: Arc<tokio::sync::Semaphore>,
    /// Parallel scratch pool of private in-memory SQLite FTS5 connections
    /// (no state DB writer contention, no single-connection serialization).
    snip: SnippetPool,
    /// Revision-validated snippet cache `(root, path, expr) -> (rev, snippet)`.
    pub(crate) snippet_cache: Mutex<HashMap<SnippetCacheKey, (FileRev, String)>>,
    /// Per-vault immutable snapshot of switcher note candidates, keyed by
    /// `(graph_gen, index_ptr, record_count)` so body-only edits reuse strings.
    switcher_cache: Mutex<HashMap<i64, SwitcherCacheEntry>>,
    /// Tests that drive the backfill by hand turn the read-path kick off.
    #[cfg(test)]
    pub(crate) no_auto_backfill: std::sync::atomic::AtomicBool,
    /// Test-only: runs inside a rebuild between un-marking the vault and
    /// starting the staging rebuild (where a finishing backfill can re-mark it).
    #[cfg(test)]
    rebuild_race: Mutex<Option<RebuildRaceHook>>,
    /// Test-only: interrupt a staging rebuild after N committed batches,
    /// simulating a mid-rebuild crash/cancellation before atomic cutover.
    #[cfg(test)]
    pub(crate) interrupt_after_batches: std::sync::atomic::AtomicI64,
}

impl Default for SearchIndexes {
    fn default() -> Self {
        Self {
            verified: Mutex::default(),
            running: Mutex::default(),
            rerun: Mutex::default(),
            backfill_permits: Arc::new(tokio::sync::Semaphore::new(2)),
            snip: SnippetPool::default(),
            snippet_cache: Mutex::default(),
            switcher_cache: Mutex::default(),
            #[cfg(test)]
            no_auto_backfill: std::sync::atomic::AtomicBool::default(),
            #[cfg(test)]
            rebuild_race: Mutex::default(),
            #[cfg(test)]
            interrupt_after_batches: std::sync::atomic::AtomicI64::new(0),
        }
    }
}

#[cfg(test)]
type RebuildRaceHook = Box<dyn FnOnce(&SearchIndexes, i64) + Send>;

#[derive(Default)]
pub(crate) struct Progress {
    indexed: AtomicI64,
    total: AtomicI64,
}

/// What one backfill pass did.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BackfillReport {
    /// Rows written.
    pub filled: i64,
    /// Notes whose file could not be read (left to the scanner).
    pub skipped: i64,
    /// Transactions committed.
    pub batches: i64,
}

fn dberr(op: &'static str) -> impl Fn(sqlx::Error) -> Error {
    move |e| Error::Internal(format!("{op}: {e}"))
}

fn rev_from_meta(meta: &std::fs::Metadata) -> FileRev {
    (
        meta.mtime()
            .saturating_mul(1_000_000_000)
            .saturating_add(meta.mtime_nsec()),
        meta.len(),
    )
}

fn stat_file_rev(root: &str, rel: &str) -> Option<FileRev> {
    let meta = std::fs::symlink_metadata(std::path::Path::new(root).join(rel)).ok()?;
    meta.is_file().then(|| rev_from_meta(&meta))
}

/// The body + `(mtime_ns, len)` revision as indexing sees it (`prepare.rs`).
fn read_body_with_rev(root: &str, rel: &str) -> Option<(FileRev, String)> {
    use std::io::Read;
    let path = std::path::Path::new(root).join(rel);
    let fd = rustix::fs::open(
        &path,
        rustix::fs::OFlags::RDONLY
            | rustix::fs::OFlags::NOFOLLOW
            | rustix::fs::OFlags::NONBLOCK
            | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )
    .ok()?;
    let file = std::fs::File::from(fd);
    let meta = file.metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    let rev = rev_from_meta(&meta);
    let cap = (meta.len().min(MAX_FTS_BYTES) as usize).saturating_add(1);
    let mut bytes = Vec::with_capacity(cap);
    file.take(MAX_FTS_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_FTS_BYTES {
        return Some((rev, String::new()));
    }
    let body = match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
    };
    Some((rev, body))
}

/// The body exactly as indexing sees it (`prepare.rs`): the whole file as
/// lossy UTF-8, or empty when it is over [`MAX_FTS_BYTES`]. `None` when the
/// file cannot be opened (gone, a symlink, unreadable).
pub(crate) fn read_body(root: &str, rel: &str) -> Option<String> {
    read_body_with_rev(root, rel).map(|(_, body)| body)
}

impl SearchIndexes {
    pub(crate) fn evict_switcher(&self, vault_id: i64) {
        self.switcher_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&vault_id);
    }

    pub(crate) fn switcher_snapshot(
        &self,
        vault_id: i64,
        gen: i64,
        graph_gen: i64,
        ix: &crate::index::VaultIndexes,
    ) -> Arc<Vec<SwitchCand>> {
        let key = (graph_gen, ix as *const _ as usize, ix.records.len());
        {
            let mut cache = self
                .switcher_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some((cached_key, cached_gen, snap)) = cache.get(&vault_id) {
                if *cached_key == key {
                    if *cached_gen == gen {
                        return Arc::clone(snap);
                    }
                    // Body-only edit: reuse all immutable strings via Arc, refresh mtime_ns only.
                    let updated: Vec<SwitchCand> = snap
                        .iter()
                        .map(|c| SwitchCand {
                            strings: Arc::clone(&c.strings),
                            mtime_ns: ix
                                .records
                                .get(&c.strings.path)
                                .map_or(c.mtime_ns, |r| r.mtime_ns),
                        })
                        .collect();
                    let next = Arc::new(updated);
                    cache.insert(vault_id, (key, gen, Arc::clone(&next)));
                    return next;
                }
            }
        }
        let cands: Vec<SwitchCand> = ix
            .records
            .values()
            .filter(|r| r.kind == "note" && !r.reserved)
            .map(|r| SwitchCand {
                strings: Arc::new(SwitchStrings {
                    path: r.path.clone(),
                    title: r.title.clone().unwrap_or_default(),
                    aliases: r.aliases.clone(),
                    search_lc: r.search_lc.clone(),
                }),
                mtime_ns: r.mtime_ns,
            })
            .collect();
        let snap = Arc::new(cands);
        self.switcher_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(vault_id, (key, gen, Arc::clone(&snap)));
        snap
    }

    /// Score top-50 switcher candidates off-lock on a blocking worker.
    pub(crate) fn score_switcher(cands: &[SwitchCand], q: &str) -> Vec<SwitchHit> {
        const LIMIT: usize = 50;
        let ql = q.trim().to_lowercase();
        if ql.is_empty() {
            struct RecentItem<'a>(&'a SwitchCand);
            impl Eq for RecentItem<'_> {}
            impl PartialEq for RecentItem<'_> {
                fn eq(&self, other: &Self) -> bool {
                    self.0.mtime_ns == other.0.mtime_ns
                        && self.0.strings.path == other.0.strings.path
                }
            }
            impl Ord for RecentItem<'_> {
                fn cmp(&self, other: &Self) -> std::cmp::Ordering {
                    other
                        .0
                        .mtime_ns
                        .cmp(&self.0.mtime_ns)
                        .then_with(|| self.0.strings.path.cmp(&other.0.strings.path))
                }
            }
            impl PartialOrd for RecentItem<'_> {
                fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
                    Some(self.cmp(other))
                }
            }
            let mut heap = BinaryHeap::with_capacity(LIMIT + 1);
            for c in cands {
                let item = RecentItem(c);
                if heap.len() < LIMIT {
                    heap.push(item);
                } else if heap.peek().is_some_and(|worst| item < *worst) {
                    heap.pop();
                    heap.push(item);
                }
            }
            return heap
                .into_sorted_vec()
                .into_iter()
                .map(|RecentItem(c)| SwitchHit {
                    path: c.strings.path.clone(),
                    title: c.strings.title.clone(),
                    alias: None,
                    score: 0.0,
                })
                .collect();
        }
        struct ScoredItem<'a> {
            score: f32,
            cand_idx: usize,
            cand: &'a SwitchCand,
        }
        impl Eq for ScoredItem<'_> {}
        impl PartialEq for ScoredItem<'_> {
            fn eq(&self, other: &Self) -> bool {
                self.score.to_bits() == other.score.to_bits()
                    && self.cand.strings.path == other.cand.strings.path
            }
        }
        impl Ord for ScoredItem<'_> {
            fn cmp(&self, other: &Self) -> std::cmp::Ordering {
                other
                    .score
                    .total_cmp(&self.score)
                    .then_with(|| self.cand.strings.path.cmp(&other.cand.strings.path))
            }
        }
        impl PartialOrd for ScoredItem<'_> {
            fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
                Some(self.cmp(other))
            }
        }
        let mut heap = BinaryHeap::with_capacity(LIMIT + 1);
        for c in cands {
            let mut best: Option<(f32, usize)> = None;
            for (i, cand_lc) in c.strings.search_lc.iter().enumerate() {
                if let Some(s) = fuzzy_score(&ql, cand_lc) {
                    if best.is_none_or(|(b, _)| s > b) {
                        best = Some((s, i));
                    }
                }
            }
            if let Some((score, cand_idx)) = best {
                let item = ScoredItem {
                    score,
                    cand_idx,
                    cand: c,
                };
                if heap.len() < LIMIT {
                    heap.push(item);
                } else if heap.peek().is_some_and(|worst| item < *worst) {
                    heap.pop();
                    heap.push(item);
                }
            }
        }
        heap.into_sorted_vec()
            .into_iter()
            .map(|item| SwitchHit {
                path: item.cand.strings.path.clone(),
                title: item.cand.strings.title.clone(),
                alias: item
                    .cand_idx
                    .checked_sub(2)
                    .and_then(|k| item.cand.strings.aliases.get(k))
                    .cloned(),
                score: item.score,
            })
            .collect()
    }

    /// FTS5 `snippet()` for each `(title, body)` against `expr`, computed in
    /// the parallel scratch pool (same tokenizer and arguments as the v1 query).
    /// `None` for a row the expression no longer matches (file changed).
    async fn snippets(
        &self,
        expr: &str,
        docs: &[(&str, &str)],
    ) -> std::result::Result<Vec<Option<String>>, sqlx::Error> {
        self.snip.snippets(expr, docs).await
    }
}

fn age_secs_from_rfc3339(ts: &str) -> Option<i64> {
    let dt = chrono::DateTime::parse_from_rfc3339(ts).ok()?;
    let secs = (chrono::Utc::now() - dt.with_timezone(&chrono::Utc)).num_seconds();
    Some(secs.max(0))
}

impl Store {
    /// `(indexed, total)` notes of one vault in an explicit FTS slot.
    pub(crate) async fn fts_counts_in(
        &self,
        vault: i64,
        slot: FtsSlot,
    ) -> std::result::Result<(i64, i64), sqlx::Error> {
        let docs_tbl = slot.docs_table();
        let sql = format!(
            "SELECT (SELECT count(*) FROM {docs_tbl} WHERE vault_id = ?), \
                    (SELECT count(*) FROM vault_notes WHERE vault_id = ?)"
        );
        sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(vault)
            .bind(vault)
            .fetch_one(self.pool())
            .await
    }

    /// `(indexed, total)` notes of one vault in its active serving slot.
    pub(crate) async fn fts_counts(
        &self,
        vault: i64,
    ) -> std::result::Result<(i64, i64), sqlx::Error> {
        let slot = self.fts_active_slot(vault).await;
        self.fts_counts_in(vault, slot).await
    }

    /// The next `limit` notes (by path, after `after`) with no row in `slot`.
    async fn fts_missing_batch_in(
        &self,
        vault: i64,
        slot: FtsSlot,
        after: &str,
        limit: i64,
    ) -> std::result::Result<Vec<(String, String)>, sqlx::Error> {
        let docs_tbl = slot.docs_table();
        let sql = format!(
            "SELECT n.path, n.title FROM vault_notes n WHERE n.vault_id = ? AND n.path > ? \
             AND NOT EXISTS (SELECT 1 FROM {docs_tbl} d \
                             WHERE d.vault_id = n.vault_id AND d.path = n.path) \
             ORDER BY n.path LIMIT ?"
        );
        sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(vault)
            .bind(after)
            .bind(limit)
            .fetch_all(self.pool())
            .await
    }

    /// The next `limit` notes (by path, after `after`) with no index row in the active slot.
    #[cfg(test)]
    async fn fts_missing_batch(
        &self,
        vault: i64,
        after: &str,
        limit: i64,
    ) -> std::result::Result<Vec<(String, String)>, sqlx::Error> {
        let slot = self.fts_active_slot(vault).await;
        self.fts_missing_batch_in(vault, slot, after, limit).await
    }

    /// Insert rows into `slot` for notes that STILL have none in `slot`, in
    /// one transaction.
    async fn fts_fill_in(
        &self,
        vault: i64,
        slot: FtsSlot,
        docs: &[(String, String, String)],
    ) -> std::result::Result<i64, sqlx::Error> {
        if docs.is_empty() {
            return Ok(0);
        }
        let docs_tbl = slot.docs_table();
        let mut tx = self.pool().begin().await?;
        let paths: Vec<&str> = docs.iter().map(|(p, _, _)| p.as_str()).collect();
        let json = serde_json::to_string(&paths).unwrap_or_else(|_| "[]".into());
        // Prefetch all eligible (still-present, not-yet-indexed) paths in ONE
        // query per batch instead of 2 EXISTS subqueries per note.
        let sel_sql = format!(
            "SELECT n.path FROM vault_notes n \
             WHERE n.vault_id = ? AND n.path IN (SELECT value FROM json_each(?)) \
             AND NOT EXISTS (SELECT 1 FROM {docs_tbl} d \
                             WHERE d.vault_id = n.vault_id AND d.path = n.path)"
        );
        let mut eligible: HashSet<String> =
            sqlx::query_scalar(sqlx::AssertSqlSafe(sel_sql.as_str()))
                .bind(vault)
                .bind(&json)
                .fetch_all(&mut *tx)
                .await?
                .into_iter()
                .collect();
        let mut filled = 0;
        for (path, title, body) in docs {
            if !eligible.remove(path) {
                continue;
            }
            fts_put_slot_conn(&mut tx, slot, vault, path, title, body).await?;
            filled += 1;
        }
        tx.commit().await?;
        Ok(filled)
    }

    /// Insert rows into the active slot (used by backfill tests).
    #[cfg(test)]
    async fn fts_fill(
        &self,
        vault: i64,
        docs: &[(String, String, String)],
    ) -> std::result::Result<i64, sqlx::Error> {
        let slot = self.fts_active_slot(vault).await;
        self.fts_fill_in(vault, slot, docs).await
    }

    /// Hand unreadable notes to the scanner: a changed signature makes the
    /// next scan re-prepare (or prune) them.
    async fn fts_mark_rescan(
        &self,
        vault: i64,
        paths: &[String],
    ) -> std::result::Result<(), sqlx::Error> {
        if paths.is_empty() {
            return Ok(());
        }
        let json = serde_json::to_string(paths).unwrap_or_else(|_| "[]".into());
        sqlx::query(
            "UPDATE vault_notes SET mtime_ns = -1 WHERE vault_id = ? \
             AND path IN (SELECT value FROM json_each(?))",
        )
        .bind(vault)
        .bind(json)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// Drop one vault's index rows across BOTH blue/green slots and clear its
    /// slot metadata (unregister, cold upgrade reset).
    pub(crate) async fn fts_clear_vault(&self, vault: i64) -> std::result::Result<(), sqlx::Error> {
        let mut tx = self.pool().begin().await?;
        fts_clear_slot_conn(&mut tx, FtsSlot::Blue, vault).await?;
        let has_green: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='vault_fts2_b_docs' AND type='table')",
        )
        .fetch_one(&mut *tx)
        .await?;
        if has_green {
            fts_clear_slot_conn(&mut tx, FtsSlot::Green, vault).await?;
        }
        let has_meta: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='vault_fts2_meta' AND type='table')",
        )
        .fetch_one(&mut *tx)
        .await?;
        if has_meta {
            sqlx::query("DELETE FROM vault_fts2_meta WHERE vault_id = ?")
                .bind(vault)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await
    }

    /// Incremental segment merge on one FTS5 slot (`'merge'`, every segment
    /// eligible) in bounded steps that each hold the writer briefly.
    pub(crate) async fn fts_merge_slot(
        &self,
        slot: FtsSlot,
    ) -> std::result::Result<usize, sqlx::Error> {
        let fts_tbl = slot.fts_table();
        let merge_sql = format!("INSERT INTO {fts_tbl} ({fts_tbl}, rank) VALUES ('merge', ?)");
        for step in 1..=MERGE_MAX_STEPS {
            let mut conn = self.pool().acquire().await?;
            let before: i64 = sqlx::query_scalar("SELECT total_changes()")
                .fetch_one(&mut *conn)
                .await?;
            sqlx::query(sqlx::AssertSqlSafe(merge_sql.as_str()))
                .bind(-MERGE_PAGES)
                .execute(&mut *conn)
                .await?;
            let after: i64 = sqlx::query_scalar("SELECT total_changes()")
                .fetch_one(&mut *conn)
                .await?;
            drop(conn);
            if after - before < 2 {
                return Ok(step);
            }
            tokio::task::yield_now().await;
        }
        Ok(MERGE_MAX_STEPS)
    }

    /// Incremental segment merge on the blue/green active table(s).
    pub(crate) async fn fts_merge(&self) -> std::result::Result<usize, sqlx::Error> {
        let a = self.fts_merge_slot(FtsSlot::Blue).await?;
        let has_green: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='vault_fts2_b' AND type='table')",
        )
        .fetch_one(self.pool())
        .await
        .unwrap_or(false);
        let b = if has_green {
            self.fts_merge_slot(FtsSlot::Green).await?
        } else {
            0
        };
        Ok(a + b)
    }
}

fn enrich_status_with_meta(
    mut status: SearchIndexStatus,
    meta: Option<&FtsMeta>,
    serving_prev: bool,
) -> SearchIndexStatus {
    if let Some(m) = meta {
        status.active_index_at = Some(m.active_built_at.clone());
        status.active_index_age_secs = age_secs_from_rfc3339(&m.active_built_at);
        status.generation = Some(m.active_gen);
    }
    if serving_prev {
        status.serving_previous_complete = Some(true);
    }
    status
}

impl VaultEngine {
    /// `None` when the index is complete and no staging rebuild is active
    /// (or FTS5 is unavailable — search then uses title/path matching).
    pub(crate) async fn search_index_status(&self, id: i64) -> Option<SearchIndexStatus> {
        let meta = self.store().fts_meta(id).await.ok().flatten();
        let stage_slot = meta.as_ref().and_then(|m| m.stage_slot);
        let running = self
            .search_index
            .running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .cloned();
        if let Some(p) = running {
            let (indexed, total) = (
                p.indexed.load(Ordering::Relaxed),
                p.total.load(Ordering::Relaxed),
            );
            if indexed < total || stage_slot.is_some() {
                let (idx, tot) = if total > 0 {
                    (indexed, total)
                } else if let Some(slot) = stage_slot {
                    self.store().fts_counts_in(id, slot).await.unwrap_or((0, 0))
                } else {
                    (indexed, total)
                };
                if idx < tot || stage_slot.is_some() {
                    return Some(enrich_status_with_meta(
                        SearchIndexStatus {
                            state: "rebuilding".into(),
                            indexed: idx,
                            total: tot,
                            serving_previous_complete: None,
                            active_index_at: None,
                            active_index_age_secs: None,
                            generation: None,
                        },
                        meta.as_ref(),
                        stage_slot.is_some(),
                    ));
                }
            }
            // Counts not loaded yet, or nothing was missing (the common
            // verification pass): decide from the tables, never flash 0/0.
        }
        if let Some(slot) = stage_slot {
            let (indexed, total) = self.store().fts_counts_in(id, slot).await.ok()?;
            return Some(enrich_status_with_meta(
                SearchIndexStatus {
                    state: "pending".into(),
                    indexed,
                    total,
                    serving_previous_complete: None,
                    active_index_at: None,
                    active_index_age_secs: None,
                    generation: None,
                },
                meta.as_ref(),
                true,
            ));
        }
        if !self.fts_known_ready()
            || self
                .search_index
                .verified
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&id)
        {
            return None;
        }
        let (indexed, total) = self.store().fts_counts(id).await.ok()?;
        if indexed >= total {
            return None;
        }
        Some(enrich_status_with_meta(
            SearchIndexStatus {
                state: "pending".into(),
                indexed,
                total,
                serving_previous_complete: None,
                active_index_at: None,
                active_index_age_secs: None,
                generation: None,
            },
            meta.as_ref(),
            false,
        ))
    }

    /// Fire-and-forget backfill of the notes missing from the index (one
    /// per vault at a time; a no-op once this process found it complete).
    pub fn kick_search_backfill(self: &Arc<Self>, id: i64) {
        #[cfg(test)]
        if self.search_index.no_auto_backfill.load(Ordering::Relaxed) {
            return;
        }
        if !self.fts_known_ready()
            || self
                .search_index
                .verified
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&id)
        {
            return;
        }
        let progress = {
            let mut running = self
                .search_index
                .running
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if running.contains_key(&id) {
                return;
            }
            let p = Arc::new(Progress::default());
            running.insert(id, p.clone());
            p
        };
        let eng = self.clone();
        tokio::spawn(async move {
            loop {
                let res = eng.backfill_with(id, &progress).await;
                {
                    // Decide under the `running` lock: a rebuild that lands
                    // after this check finds no task and starts its own.
                    let mut running = eng
                        .search_index
                        .running
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    if eng
                        .search_index
                        .rerun
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&id)
                    {
                        progress.indexed.store(0, Ordering::Relaxed);
                        progress.total.store(0, Ordering::Relaxed);
                        continue;
                    }
                    if res.is_ok() {
                        eng.search_index
                            .verified
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(id);
                    }
                    running.remove(&id);
                }
                if let Err(e) = res {
                    tracing::warn!(vault = id, error = %e, "vault search index: backfill failed; retried on the next read");
                }
                break;
            }
        });
    }

    /// Run the backfill (or pending staging rebuild) inline (tests only).
    #[cfg(test)]
    pub(crate) async fn run_search_backfill(&self, id: i64) -> Result<BackfillReport> {
        let progress = Progress::default();
        let report = self.backfill_with(id, &progress).await?;
        let still_staging = self
            .store()
            .fts_meta(id)
            .await
            .ok()
            .flatten()
            .is_some_and(|m| m.stage_slot.is_some());
        if !still_staging {
            self.search_index.verified.lock().unwrap().insert(id);
        }
        Ok(report)
    }

    async fn backfill_with(&self, id: i64, progress: &Progress) -> Result<BackfillReport> {
        let mut report = BackfillReport::default();
        if !self.fts_ready().await {
            return Ok(report);
        }
        let v = self.store().get_vault(id).await?;
        let meta = self
            .store()
            .fts_meta(id)
            .await
            .map_err(dberr("vault.search_index.meta"))?;
        let stage_target = meta.as_ref().and_then(|m| m.stage_slot.zip(m.stage_gen));
        let target_slot = stage_target
            .map(|(slot, _)| slot)
            .unwrap_or_else(|| meta.as_ref().map_or(FtsSlot::Blue, |m| m.active_slot));

        let (indexed, total) = self
            .store()
            .fts_counts_in(id, target_slot)
            .await
            .map_err(dberr("vault.search_index.count"))?;
        progress.indexed.store(indexed, Ordering::Relaxed);
        progress.total.store(total, Ordering::Relaxed);
        if indexed >= total && stage_target.is_none() {
            if meta.is_none() {
                let _ = self.store().fts_mark_active_complete(id, target_slot).await;
            }
            return Ok(report);
        }
        tracing::info!(
            vault = id,
            indexed,
            total,
            staging = stage_target.is_some(),
            "vault search index: backfilling notes missing from the full-text index"
        );
        let _permit = self
            .search_index
            .backfill_permits
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| Error::Internal("vault search backfill closed".into()))?;
        let started = std::time::Instant::now();
        let mut after = String::new();
        #[cfg(test)]
        let mut interrupted = false;
        loop {
            let batch = self
                .store()
                .fts_missing_batch_in(id, target_slot, &after, BACKFILL_BATCH)
                .await
                .map_err(dberr("vault.search_index.batch"))?;
            let Some((last, _)) = batch.last() else {
                break;
            };
            after = last.clone();
            let mut offset = 0usize;
            while offset < batch.len() {
                let root = v.root_path.clone();
                let slice: Vec<(String, String)> = batch[offset..].to_vec();
                let (docs, unreadable, consumed) = tokio::task::spawn_blocking(move || {
                    let mut docs = Vec::new();
                    let mut unreadable = Vec::new();
                    let mut bytes = 0usize;
                    let mut consumed = 0usize;
                    for (path, title) in slice {
                        let body = read_body(&root, &path);
                        consumed += 1;
                        match body {
                            Some(b) => {
                                bytes += b.len();
                                docs.push((path, title, b));
                            }
                            None => unreadable.push(path),
                        }
                        if bytes >= BACKFILL_BATCH_BYTES {
                            break;
                        }
                    }
                    (docs, unreadable, consumed)
                })
                .await
                .map_err(|e| Error::Internal(format!("vault search index read: {e}")))?;
                offset += consumed;
                let filled = self
                    .store()
                    .fts_fill_in(id, target_slot, &docs)
                    .await
                    .map_err(dberr("vault.search_index.fill"))?;
                self.store()
                    .fts_mark_rescan(id, &unreadable)
                    .await
                    .map_err(dberr("vault.search_index.mark"))?;
                report.filled += filled;
                report.skipped += unreadable.len() as i64;
                report.batches += 1;
                progress.indexed.fetch_add(filled, Ordering::Relaxed);
                tokio::task::yield_now().await;

                #[cfg(test)]
                {
                    let cap = self
                        .search_index
                        .interrupt_after_batches
                        .load(Ordering::Relaxed);
                    if cap > 0 && report.batches >= cap {
                        interrupted = true;
                        break;
                    }
                }
            }
            #[cfg(test)]
            if interrupted {
                break;
            }
        }
        #[cfg(test)]
        if interrupted {
            // Interrupted mid-rebuild: DO NOT swap the staging slot! Keep the
            // previous complete active slot serving undisturbed with its age.
            return Err(Error::Conflict(
                "vault search index rebuild interrupted before atomic swap".into(),
            ));
        }

        // Atomic blue/green swap once the staging slot is completely built!
        if let Some((stage_slot, stage_gen)) = stage_target {
            if report.skipped > 0 {
                tracing::warn!(
                    vault = id,
                    skipped = report.skipped,
                    generation = stage_gen,
                    "vault search index: retaining complete active slot while unreadable notes await retry"
                );
            } else if let Some(old_slot) = self
                .store()
                .fts_commit_stage_swap(id, stage_slot, stage_gen)
                .await
                .map_err(dberr("vault.search_index.swap"))?
            {
                if old_slot != stage_slot {
                    let _ = self.store().fts_clear_slot(id, old_slot).await;
                }
                tracing::info!(
                    vault = id,
                    generation = stage_gen,
                    "vault search index: atomically swapped rebuilt FTS slot"
                );
            }
        } else {
            let _ = self.store().fts_mark_active_complete(id, target_slot).await;
        }

        let merge_steps = if report.filled >= MERGE_AFTER_ROWS {
            self.store()
                .fts_merge_slot(target_slot)
                .await
                .map_err(dberr("vault.search_index.merge"))?
        } else {
            0
        };
        tracing::info!(
            vault = id,
            filled = report.filled,
            skipped = report.skipped,
            batches = report.batches,
            merge_steps,
            elapsed_ms = started.elapsed().as_millis() as u64,
            "vault search index: backfill finished"
        );
        Ok(report)
    }

    /// `POST …/search-index` `{"action":"rebuild"}`: rebuild this vault's FTS
    /// index into the inactive blue/green slot without interrupting active
    /// searches, then swap atomically on completion. `{"action":"optimize"}`
    /// runs the bounded merge pass.
    pub async fn search_index_action(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        action: &str,
    ) -> Result<SearchIndexStatus> {
        self.get_scoped(ws, id).await?;
        if !self.fts_ready().await {
            return Err(Error::Conflict(
                "Full-text search is unavailable here; search matches titles and paths only".into(),
            ));
        }
        match action {
            "rebuild" => {
                self.search_index
                    .verified
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&id);
                #[cfg(test)]
                {
                    let hook = self
                        .search_index
                        .rebuild_race
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .take();
                    if let Some(hook) = hook {
                        hook(&self.search_index, id);
                    }
                }
                // Blue/green zero-downtime rebuild: if the active slot already
                // has indexed notes, keep it intact and serving while rebuilding
                // into the inactive staging slot; otherwise backfill in place.
                let (active_indexed, _total) = self
                    .store()
                    .fts_counts(id)
                    .await
                    .map_err(dberr("vault.search_index.count"))?;
                if active_indexed > 0 {
                    self.store()
                        .fts_begin_stage_rebuild(id)
                        .await
                        .map_err(dberr("vault.search_index.stage"))?;
                    tracing::info!(
                        vault = id,
                        active_indexed,
                        "vault search index: blue/green staging rebuild requested (previous index kept active)"
                    );
                } else {
                    self.store()
                        .fts_clear_vault(id)
                        .await
                        .map_err(dberr("vault.search_index.clear"))?;
                    tracing::info!(vault = id, "vault search index: cold rebuild requested");
                }
                let queued = {
                    let running = self
                        .search_index
                        .running
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    // A backfill that finished between the un-mark above and
                    // starting the stage rebuild marked the vault complete
                    // again: un-mark it under `running` so the kick runs.
                    self.search_index
                        .verified
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&id);
                    let busy = running.contains_key(&id);
                    if busy {
                        self.search_index
                            .rerun
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(id);
                    }
                    busy
                };
                if !queued {
                    self.kick_search_backfill(id);
                }
            }
            "optimize" => {
                let steps = self
                    .store()
                    .fts_merge()
                    .await
                    .map_err(dberr("vault.search_index.merge"))?;
                tracing::info!(vault = id, steps, "vault search index: optimized");
            }
            other => {
                return Err(Error::Invalid(format!(
                    "unknown search index action {other:?} (rebuild | optimize)"
                )))
            }
        }
        let (indexed, total) = self
            .store()
            .fts_counts(id)
            .await
            .map_err(dberr("vault.search_index.count"))?;
        let meta = self.store().fts_meta(id).await.ok().flatten();
        Ok(self.search_index_status(id).await.unwrap_or_else(|| {
            enrich_status_with_meta(
                SearchIndexStatus {
                    state: "ready".into(),
                    indexed,
                    total,
                    serving_previous_complete: None,
                    active_index_at: None,
                    active_index_age_secs: None,
                    generation: None,
                },
                meta.as_ref(),
                false,
            )
        }))
    }

    /// Snippets for one page of FTS hits, from the note files (capped to the
    /// leading visible rows and cached by `(root, path, expr)` + `(mtime_ns, len)`).
    /// Misses are read and tokenized in byte-bounded batches so concurrent searches
    /// do not buffer hundreds of MiB waiting on the scratch connection.
    pub(crate) async fn fill_snippets(&self, root: &str, expr: &str, hits: &mut [SearchHit]) {
        let count = hits.len().min(SNIPPET_MAX_ROWS);
        if count == 0 {
            return;
        }
        let cached_entries: Vec<(String, Option<(FileRev, String)>)> = {
            let cache = self
                .search_index
                .snippet_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            hits[..count]
                .iter()
                .map(|h| {
                    let hit = cache
                        .get(&(root.to_string(), h.path.clone(), expr.to_string()))
                        .cloned();
                    (h.path.clone(), hit)
                })
                .collect()
        };
        let root_owned = root.to_string();
        let Ok(checked) = tokio::task::spawn_blocking(move || {
            cached_entries
                .into_iter()
                .map(|(path, cached)| {
                    if let Some((cached_rev, snip)) = cached {
                        if stat_file_rev(&root_owned, &path) == Some(cached_rev) {
                            return Some(snip);
                        }
                    }
                    None
                })
                .collect::<Vec<_>>()
        })
        .await
        else {
            return;
        };
        let mut misses: Vec<(usize, String)> = Vec::new();
        for (i, hit_snip) in checked.into_iter().enumerate() {
            match hit_snip {
                Some(snip) => hits[i].snippet = snip,
                None => misses.push((i, hits[i].path.clone())),
            }
        }
        let mut offset = 0usize;
        while offset < misses.len() {
            let root_owned = root.to_string();
            let batch_paths: Vec<(usize, String)> =
                misses[offset..(offset + SNIPPET_BATCH_MAX_DOCS).min(misses.len())].to_vec();
            let Ok(chunk) = tokio::task::spawn_blocking(move || {
                let mut out = Vec::new();
                let mut bytes = 0usize;
                for (idx, path) in batch_paths {
                    let (rev, body) = match read_body_with_rev(&root_owned, &path) {
                        Some((rev, body)) => (Some(rev), body),
                        None => (None, String::new()),
                    };
                    bytes += body.len();
                    out.push((idx, rev, body));
                    if bytes >= SNIPPET_BATCH_BYTES {
                        break;
                    }
                }
                out
            })
            .await
            else {
                return;
            };
            if chunk.is_empty() {
                break;
            }
            offset += chunk.len();
            let docs: Vec<(&str, &str)> = chunk
                .iter()
                .map(|(idx, _, body)| (hits[*idx].title.as_str(), body.as_str()))
                .collect();
            match self.search_index.snippets(expr, &docs).await {
                Ok(snips) => {
                    let mut cache = self
                        .search_index
                        .snippet_cache
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    let total_bytes: usize = cache.values().map(|(_, s)| s.len() + 64).sum();
                    if cache.len().saturating_add(snips.len()) > SNIPPET_CACHE_CAP
                        || total_bytes > SNIPPET_CACHE_MAX_BYTES
                    {
                        let drop_keys: Vec<_> = cache
                            .keys()
                            .take((cache.len() / 2).max(1))
                            .cloned()
                            .collect();
                        for k in drop_keys {
                            cache.remove(&k);
                        }
                    }
                    for ((idx, rev, _), snip) in chunk.into_iter().zip(snips) {
                        let s = snip.unwrap_or_default();
                        hits[idx].snippet = s.clone();
                        if let Some(rev) = rev {
                            cache.insert(
                                (root.to_string(), hits[idx].path.clone(), expr.to_string()),
                                (rev, s),
                            );
                        }
                    }
                }
                Err(e) => tracing::warn!(error = %e, "vault search snippets failed"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::SearchReq;

    const NOTES: &[(&str, &str)] = &[
        (
            "deploy.md",
            "---\ntype: Runbook\ntitle: Deploy\n---\n# Deploy\nRoll the deployment with care. \
             Kafka consumers drain first, then the deployment proceeds region by region.",
        ),
        (
            "kafka/consumers.md",
            "# Consumers\nEvery consumer group commits offsets. A slow consumer delays the \
             deployment of downstream services. Café résumé naïve.",
        ),
        (
            "notes/long.md",
            "# Long\nalpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi \
             omicron pi rho sigma tau upsilon phi chi psi omega deployment alpha beta gamma",
        ),
        ("title-only.md", "# Deployment\nnothing else here"),
        ("unrelated.md", "# Other\nnothing to see"),
    ];

    async fn fixture() -> (Arc<VaultEngine>, tempfile::TempDir, i64) {
        let e = Arc::new(VaultEngine::new(otto_state::db::test_pool().await));
        let dir = tempfile::tempdir().unwrap();
        for (path, body) in NOTES {
            let abs = dir.path().join(path);
            std::fs::create_dir_all(abs.parent().unwrap()).unwrap();
            std::fs::write(abs, body).unwrap();
        }
        let id = e
            .store()
            .create_vault("ws", "Search", dir.path().to_str().unwrap(), true)
            .await
            .unwrap();
        e.scan(id).await.unwrap();
        (e, dir, id)
    }

    fn req(q: &str) -> SearchReq {
        SearchReq {
            query: q.into(),
            ..Default::default()
        }
    }

    /// The v1 layout and query, verbatim, over the same notes: the
    /// reference the v2 results must equal.
    async fn v1_reference(
        e: &VaultEngine,
        id: i64,
        root: &std::path::Path,
        expr: &str,
    ) -> Vec<(String, String, f32)> {
        let mut c = sqlx::SqliteConnection::connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::query(
            "CREATE VIRTUAL TABLE vault_fts USING fts5(\
             vault_id UNINDEXED, path UNINDEXED, title, body, tokenize='unicode61 remove_diacritics 2')",
        )
        .execute(&mut c)
        .await
        .unwrap();
        for (path, _) in NOTES {
            let title = e.store().note_meta(id, path).await.unwrap().title;
            let body = read_body(root.to_str().unwrap(), path).unwrap();
            sqlx::query("INSERT INTO vault_fts (vault_id, path, title, body) VALUES (?,?,?,?)")
                .bind(id)
                .bind(*path)
                .bind(title)
                .bind(body)
                .execute(&mut c)
                .await
                .unwrap();
        }
        let rows: Vec<(String, String, f64)> = sqlx::query_as(
            "SELECT path, snippet(vault_fts, 3, '\u{2039}', '\u{203a}', '…', 14) AS snip, \
             bm25(vault_fts) AS rank FROM vault_fts \
             WHERE vault_fts.vault_id = ? AND vault_fts MATCH ? ORDER BY rank LIMIT 50",
        )
        .bind(id)
        .bind(expr)
        .fetch_all(&mut c)
        .await
        .unwrap();
        rows.into_iter()
            .map(|(p, s, r)| (p, s, -r as f32))
            .collect()
    }

    /// Results, order, snippets and scores equal the v1 index on a fixture
    /// vault — including diacritics, frontmatter and a title-only match.
    #[tokio::test]
    async fn search_results_and_snippets_equal_the_v1_index() {
        let (e, dir, id) = fixture().await;
        for q in [
            "deployment",
            "kafka consumer",
            "cafe",
            "resume",
            "omega",
            "deploy",
        ] {
            let expr = crate::engine::fts_expr(q);
            let want = v1_reference(&e, id, dir.path(), &expr).await;
            let page = e.search_page("ws", id, &req(q)).await.unwrap();
            assert!(page.index.is_none(), "{q}: complete index");
            let got: Vec<(String, String, f32)> = page
                .hits
                .iter()
                .map(|h| (h.path.clone(), h.snippet.clone(), h.score))
                .collect();
            assert!(!want.is_empty(), "{q}: the fixture must match something");
            assert_eq!(got.len(), want.len(), "{q}: {got:?} vs {want:?}");
            for ((gp, gs, gr), (wp, ws, wr)) in got.iter().zip(&want) {
                assert_eq!(gp, wp, "{q}: order");
                assert_eq!(gs, ws, "{q}: snippet of {gp}");
                assert!((gr - wr).abs() < 1e-4, "{q}: score of {gp}: {gr} vs {wr}");
            }
        }
    }

    /// The rebuild is bounded (≤ BACKFILL_BATCH notes per transaction),
    /// resumable (a second pass only fills what is still missing) and
    /// reports a partial index as partial until it completes.
    #[tokio::test]
    async fn rebuild_is_bounded_resumable_and_reports_partial() {
        let e = Arc::new(VaultEngine::new(otto_state::db::test_pool().await));
        let dir = tempfile::tempdir().unwrap();
        let n = BACKFILL_BATCH as usize * 2 + 7;
        for i in 0..n {
            std::fs::write(
                dir.path().join(format!("n{i:04}.md")),
                format!("# N{i}\nneedle{i} sharedword"),
            )
            .unwrap();
        }
        let id = e
            .store()
            .create_vault("ws", "Big", dir.path().to_str().unwrap(), true)
            .await
            .unwrap();
        e.scan(id).await.unwrap();
        e.search_index
            .no_auto_backfill
            .store(true, Ordering::Relaxed);
        // Lose the index (an upgrade from v1 starts here).
        e.store().fts_clear_vault(id).await.unwrap();
        let page = e.search_page("ws", id, &req("sharedword")).await.unwrap();
        let idx = page
            .index
            .expect("an empty index is reported, never silent");
        assert_eq!((idx.indexed, idx.total), (0, n as i64));
        assert_eq!(idx.state, "pending");
        // Simulate a stop after the first batch: fill exactly one batch.
        let batch = e
            .store()
            .fts_missing_batch(id, "", BACKFILL_BATCH)
            .await
            .unwrap();
        assert_eq!(batch.len(), BACKFILL_BATCH as usize, "bounded batch");
        let root = dir.path().to_str().unwrap().to_string();
        let docs: Vec<_> = batch
            .into_iter()
            .map(|(p, t)| {
                let b = read_body(&root, &p).unwrap();
                (p, t, b)
            })
            .collect();
        assert_eq!(e.store().fts_fill(id, &docs).await.unwrap(), BACKFILL_BATCH);
        let page = e.search_page("ws", id, &req("sharedword")).await.unwrap();
        let idx = page.index.expect("still partial");
        assert_eq!(idx.indexed, BACKFILL_BATCH);
        assert_eq!(page.hits.len(), 50, "answers from the indexed part");
        // A restarted engine resumes: only the remainder is written.
        let restarted = Arc::new(VaultEngine::new(e.store().pool().clone()));
        let report = restarted.run_search_backfill(id).await.unwrap();
        assert_eq!(report.filled, n as i64 - BACKFILL_BATCH);
        assert_eq!(report.batches, 2, "≤ BACKFILL_BATCH notes per transaction");
        let page = restarted
            .search_page("ws", id, &req(&format!("needle{}", n - 1)))
            .await
            .unwrap();
        assert!(page.index.is_none(), "complete");
        assert_eq!(page.hits.len(), 1);
        // Nothing left: a further pass writes nothing.
        assert_eq!(restarted.run_search_backfill(id).await.unwrap().filled, 0);
    }

    /// The explicit rebuild drops the vault's rows and rebuilds them in the
    /// background; optimize merges segments; unknown actions are refused.
    #[tokio::test]
    async fn explicit_rebuild_and_optimize() {
        let (e, _dir, id) = fixture().await;
        let st = e.search_index_action("ws", id, "rebuild").await.unwrap();
        assert!(st.indexed <= st.total);
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while e.search_index_status(id).await.is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("rebuild finishes");
        // Every note is back: a term from each body finds it.
        for (q, path) in [
            ("offsets", "kafka/consumers.md"),
            ("region", "deploy.md"),
            ("omicron", "notes/long.md"),
        ] {
            let hits = e.search("ws", id, &req(q)).await.unwrap();
            assert!(hits.iter().any(|h| h.path == path), "{q}: {hits:?}");
        }
        let st = e.search_index_action("ws", id, "optimize").await.unwrap();
        assert_eq!(st.state, "ready");
        assert_eq!(st.indexed, NOTES.len() as i64);
        assert!(matches!(
            e.search_index_action("ws", id, "drop").await,
            Err(Error::Invalid(_))
        ));
    }

    /// A rebuild requested while a backfill is already running queues a rerun
    /// and opens a fresh staging slot while preserving the active complete
    /// index so active searches are never disrupted (OT-31.03).
    #[tokio::test]
    async fn rebuild_during_a_running_backfill_is_queued_not_dropped() {
        let (e, _dir, id) = fixture().await;
        e.search_index
            .running
            .lock()
            .unwrap()
            .insert(id, Arc::new(Progress::default()));
        let status = e.search_index_action("ws", id, "rebuild").await.unwrap();
        assert!(e.search_index.rerun.lock().unwrap().contains(&id));
        assert_eq!(
            e.store().fts_counts(id).await.unwrap(),
            (NOTES.len() as i64, NOTES.len() as i64),
            "active slot stays complete and serving while staging slot rebuilds"
        );
        assert_eq!(status.serving_previous_complete, Some(true));
        let meta = e.store().fts_meta(id).await.unwrap().unwrap();
        let stage_slot = meta.stage_slot.expect("staging slot opened");
        assert_eq!(
            e.store().fts_counts_in(id, stage_slot).await.unwrap(),
            (0, NOTES.len() as i64),
            "staging slot cleared for fresh pass"
        );
    }

    /// A backfill that finishes (marking the vault complete) after a rebuild
    /// un-marked the vault but before it started the staging rebuild must not
    /// turn the rebuild into a no-op: the staging slot completes and swaps in.
    #[tokio::test]
    async fn rebuild_racing_a_finishing_backfill_still_refills() {
        let (e, _dir, id) = fixture().await;
        loop {
            let busy = e.search_index.running.lock().unwrap().contains_key(&id);
            if !busy {
                break;
            }
            tokio::task::yield_now().await;
        }
        *e.search_index.rebuild_race.lock().unwrap() =
            Some(Box::new(|ix: &SearchIndexes, id: i64| {
                ix.verified.lock().unwrap().insert(id);
            }));
        e.search_index_action("ws", id, "rebuild").await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while e.search_index_status(id).await.is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the staged rebuild completes and atomically swaps");
        let meta = e.store().fts_meta(id).await.unwrap().unwrap();
        assert!(meta.active_gen >= 2, "generation bumped on atomic swap");
        assert_eq!(
            e.store().fts_counts(id).await.unwrap(),
            (NOTES.len() as i64, NOTES.len() as i64)
        );
    }

    /// OT-31.03: interrupting a rebuild halfway keeps the previous complete
    /// index available (with its age) until atomic replacement completes.
    #[tokio::test]
    async fn interrupted_rebuild_preserves_previous_complete_index_until_atomic_swap() {
        let e = Arc::new(VaultEngine::new(otto_state::db::test_pool().await));
        let dir = tempfile::tempdir().unwrap();
        let n = BACKFILL_BATCH as usize + 15;
        for i in 0..n {
            std::fs::write(
                dir.path().join(format!("doc_{i:04}.md")),
                format!("# Doc {i}\noldtoken{i} sharedterm"),
            )
            .unwrap();
        }
        let id = e
            .store()
            .create_vault("ws", "BlueGreen", dir.path().to_str().unwrap(), true)
            .await
            .unwrap();
        e.scan(id).await.unwrap();
        // Ensure active index is complete and recorded with generation 1.
        e.run_search_backfill(id).await.unwrap();
        let initial_meta = e.store().fts_meta(id).await.unwrap().unwrap();
        assert_eq!(initial_meta.active_slot, FtsSlot::Blue);
        assert_eq!(initial_meta.active_gen, 1);

        // Update one file on disk without re-indexing yet so the rebuilt index
        // will pick up `newreplacementtoken` only AFTER atomic cutover.
        std::fs::write(
            dir.path().join("doc_0000.md"),
            "# Doc 0\nnewreplacementtoken sharedterm",
        )
        .unwrap();

        // Disable auto background task so we drive the halfway interruption deterministically.
        e.search_index
            .no_auto_backfill
            .store(true, Ordering::Relaxed);
        let st = e.search_index_action("ws", id, "rebuild").await.unwrap();
        assert_eq!(st.serving_previous_complete, Some(true));
        assert!(st.active_index_at.is_some());
        assert!(st.active_index_age_secs.is_some());

        // Interrupt halfway (after 1 batch out of 2).
        e.search_index
            .interrupt_after_batches
            .store(1, Ordering::Relaxed);
        let err = e.run_search_backfill(id).await.unwrap_err();
        assert!(matches!(err, Error::Conflict(_)));

        // Active searches MUST STILL serve the previous complete index (all `oldtoken*`),
        // NOT the incomplete staging slot, and report the previous index's age!
        let mid_status = e
            .search_index_status(id)
            .await
            .expect("rebuild still pending after interruption");
        assert_eq!(mid_status.serving_previous_complete, Some(true));
        assert_eq!(
            mid_status.active_index_at.as_deref(),
            Some(initial_meta.active_built_at.as_str())
        );
        assert!(mid_status.active_index_age_secs.is_some());
        assert_eq!(mid_status.indexed, BACKFILL_BATCH);
        assert_eq!(mid_status.total, n as i64);

        let page_old = e.search_page("ws", id, &req("oldtoken0")).await.unwrap();
        assert_eq!(
            page_old.hits.len(),
            1,
            "previous complete index still serves"
        );
        assert_eq!(page_old.hits[0].path, "doc_0000.md");
        assert_eq!(
            page_old
                .index
                .as_ref()
                .and_then(|i| i.serving_previous_complete),
            Some(true)
        );
        let page_last = e
            .search_page("ws", id, &req(&format!("oldtoken{}", n - 1)))
            .await
            .unwrap();
        assert_eq!(
            page_last.hits.len(),
            1,
            "tail notes beyond halfway point remain searchable from previous complete index"
        );

        // Resume and finish: staging slot finishes remaining notes and atomically swaps!
        e.search_index
            .interrupt_after_batches
            .store(0, Ordering::Relaxed);
        let report = e.run_search_backfill(id).await.unwrap();
        assert_eq!(report.filled, n as i64 - BACKFILL_BATCH);

        assert!(
            e.search_index_status(id).await.is_none(),
            "rebuilt index is complete after atomic swap"
        );
        let swapped_meta = e.store().fts_meta(id).await.unwrap().unwrap();
        assert_eq!(swapped_meta.active_slot, FtsSlot::Green);
        assert_eq!(swapped_meta.active_gen, 2);
        assert!(swapped_meta.stage_slot.is_none());

        // New token is now searchable; old stale token is gone; retired Blue slot cleaned up.
        let page_new = e
            .search_page("ws", id, &req("newreplacementtoken"))
            .await
            .unwrap();
        assert_eq!(page_new.hits.len(), 1);
        assert_eq!(page_new.hits[0].path, "doc_0000.md");
        let retired = e.store().fts_counts_in(id, FtsSlot::Blue).await.unwrap();
        assert_eq!(retired.0, 0, "retired slot cleaned up after atomic cutover");
    }

    /// OT-31.03: concurrent snippet requests execute across the pooled scratch
    /// connections without serializing on a single Mutex<Option<Connection>>.
    #[tokio::test]
    async fn concurrent_snippet_requests_use_parallel_pool() {
        let (e, _dir, id) = fixture().await;
        let queries = [
            "deployment",
            "kafka",
            "omega",
            "consumer",
            "region",
            "deploy",
        ];
        let mut futs = Vec::new();
        for q in queries {
            let eng = e.clone();
            futs.push(tokio::spawn(async move {
                eng.search_page("ws", id, &req(q)).await.unwrap()
            }));
        }
        for f in futs {
            let page = f.await.unwrap();
            assert!(!page.hits.is_empty());
        }
    }

    /// A note whose file vanished before the backfill read it is left to
    /// the scanner (marked for rescan), not indexed empty.
    #[tokio::test]
    async fn unreadable_notes_are_handed_to_the_scanner() {
        let (e, dir, id) = fixture().await;
        e.search_index
            .no_auto_backfill
            .store(true, Ordering::Relaxed);
        e.store().fts_clear_vault(id).await.unwrap();
        std::fs::remove_file(dir.path().join("unrelated.md")).unwrap();
        let report = e.run_search_backfill(id).await.unwrap();
        assert_eq!(report.skipped, 1);
        assert_eq!(report.filled, NOTES.len() as i64 - 1);
        let sig: i64 =
            sqlx::query_scalar("SELECT mtime_ns FROM vault_notes WHERE vault_id = ? AND path = ?")
                .bind(id)
                .bind("unrelated.md")
                .fetch_one(e.store().pool())
                .await
                .unwrap();
        assert_eq!(sig, -1);
    }

    /// G13: repeated searches hit the revision-keyed snippet cache and
    /// invalidate automatically when the note file changes on disk.
    #[tokio::test]
    async fn snippet_cache_hits_and_invalidates_on_edit() {
        let (e, dir, id) = fixture().await;
        let p1 = e.search_page("ws", id, &req("deployment")).await.unwrap();
        assert!(!p1.hits.is_empty());
        assert!(
            !e.search_index.snippet_cache.lock().unwrap().is_empty(),
            "first search populates snippet cache"
        );
        // Second identical search serves cached snippets with identical output.
        let p2 = e.search_page("ws", id, &req("deployment")).await.unwrap();
        assert_eq!(
            p1.hits.iter().map(|h| &h.snippet).collect::<Vec<_>>(),
            p2.hits.iter().map(|h| &h.snippet).collect::<Vec<_>>()
        );
        // Modifying the file changes its (mtime, len) revision and refreshes the snippet.
        std::fs::write(
            dir.path().join("deploy.md"),
            "# Deploy\nBrand new deployment paragraph after edit with different length.",
        )
        .unwrap();
        let p3 = e.search_page("ws", id, &req("deployment")).await.unwrap();
        let deploy_hit = p3.hits.iter().find(|h| h.path == "deploy.md").unwrap();
        assert!(
            deploy_hit.snippet.contains("Brand new"),
            "edited file must bust cached snippet: {:?}",
            deploy_hit.snippet
        );
    }

    #[tokio::test]
    async fn search_index_recovers_after_poisoned_locks() {
        let (e, _dir, id) = fixture().await;
        let poison = e.clone();
        let _ = std::thread::spawn(move || {
            let _a = poison.search_index.running.lock().unwrap();
            let _b = poison.search_index.verified.lock().unwrap();
            let _c = poison.search_index.snippet_cache.lock().unwrap();
            let _d = poison.search_index.switcher_cache.lock().unwrap();
            panic!("intentional poison");
        })
        .join();
        e.search_index.evict_switcher(id);
        let _ = e.search_index_status(id).await;
        let page = e.search_page("ws", id, &req("deployment")).await.unwrap();
        assert!(!page.hits.is_empty());
    }

    /// OT-31.03 regression 1: a body-only FTS reader paused after reading the
    /// Blue slot MUST still return body-only results after Green cutover AND
    /// Blue cleanup finish (single-transaction slot read + generation retry).
    #[tokio::test]
    async fn body_only_search_spanning_blue_green_swap_and_cleanup_returns_results() {
        let (e, dir, id) = fixture().await;
        e.search_index
            .no_auto_backfill
            .store(true, Ordering::Relaxed);
        // Write a body-only token not present in path/title/description.
        std::fs::write(
            dir.path().join("deploy.md"),
            "# Deploy\nUnique body-only phrase: zephyrcutovertoken.\n",
        )
        .unwrap();
        e.scan(id).await.unwrap();
        e.run_search_backfill(id).await.unwrap();

        // Arm the search pause hook right after slot selection.
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (resume_tx, resume_rx) = tokio::sync::oneshot::channel();
        *e.store().fts_search_pause.lock().unwrap() = Some((started_tx, resume_rx));

        let reader_eng = e.clone();
        let reader = tokio::spawn(async move {
            reader_eng
                .search_page("ws", id, &req("zephyrcutovertoken"))
                .await
                .unwrap()
        });

        // Wait until the reader has read the Blue slot and paused before MATCH.
        started_rx.await.unwrap();

        // Now complete a full Blue -> Green rebuild + atomic swap + Blue cleanup!
        let _ = e.search_index_action("ws", id, "rebuild").await.unwrap();
        let _ = e.run_search_backfill(id).await.unwrap();
        let meta = e.store().fts_meta(id).await.unwrap().unwrap();
        assert_eq!(meta.active_slot, FtsSlot::Green);
        assert_eq!(
            e.store().fts_counts_in(id, FtsSlot::Blue).await.unwrap().0,
            0,
            "old Blue slot has already been cleaned up"
        );

        // Resume the paused reader: it MUST still find the body-only token!
        let _ = resume_tx.send(());
        let page = reader.await.unwrap();
        assert_eq!(page.hits.len(), 1);
        assert_eq!(page.hits[0].path, "deploy.md");
    }

    /// OT-31.03 regression 2: a transient unreadable note during a staged
    /// rebuild MUST NOT swap an incomplete staging slot over the complete
    /// serving slot.
    #[tokio::test]
    async fn unreadable_note_during_staged_rebuild_retains_complete_active_slot() {
        let (e, dir, id) = fixture().await;
        e.search_index
            .no_auto_backfill
            .store(true, Ordering::Relaxed);
        let _ = e.run_search_backfill(id).await.unwrap();
        let initial_meta = e.store().fts_meta(id).await.unwrap().unwrap();
        assert_eq!(initial_meta.active_slot, FtsSlot::Blue);

        // Start a staged rebuild into Green, then make one note temporarily unreadable.
        let _ = e.search_index_action("ws", id, "rebuild").await.unwrap();
        let removed_bytes = std::fs::read(dir.path().join("notes/long.md")).unwrap();
        std::fs::remove_file(dir.path().join("notes/long.md")).unwrap();

        let report = e.run_search_backfill(id).await.unwrap();
        assert_eq!(report.skipped, 1);

        // The complete Blue slot MUST remain active (no premature swap to incomplete Green).
        let after_meta = e.store().fts_meta(id).await.unwrap().unwrap();
        assert_eq!(after_meta.active_slot, FtsSlot::Blue);
        assert_eq!(after_meta.stage_slot, Some(FtsSlot::Green));

        // Even calling `fts_commit_stage_swap` directly refuses an incomplete stage!
        let forced = e
            .store()
            .fts_commit_stage_swap(id, FtsSlot::Green, after_meta.stage_gen.unwrap())
            .await
            .unwrap();
        assert!(forced.is_none(), "swap must refuse incomplete staging slot");

        // The temporarily unreadable note itself remains searchable from the complete Blue slot!
        let hit = e.search_page("ws", id, &req("omega")).await.unwrap();
        assert_eq!(hit.hits.len(), 1);
        assert_eq!(hit.hits[0].path, "notes/long.md");

        // Restore file, rescan, finish backfill -> now swap succeeds cleanly.
        std::fs::write(dir.path().join("notes/long.md"), removed_bytes).unwrap();
        e.scan(id).await.unwrap();
        let _ = e.run_search_backfill(id).await.unwrap();
        let final_meta = e.store().fts_meta(id).await.unwrap().unwrap();
        assert_eq!(final_meta.active_slot, FtsSlot::Green);
        assert!(final_meta.stage_slot.is_none());
    }
}
