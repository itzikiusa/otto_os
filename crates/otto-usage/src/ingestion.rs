//! Transactional source checkpoints and replayable usage outbox.
//!
//! SQLite FULL synchronous commits on sqlx's dedicated worker thread precede
//! source advancement and ClickHouse visibility. Never delete/recreate a corrupt
//! journal: a failure must stop ingestion, preserving evidence for recovery.

use futures_util::TryStreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::SqlitePool;
use std::ops::Bound;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct DurableEvent {
    pub event_id: String,
    #[serde(flatten)]
    pub event: crate::UsageEvent,
}

/// Borrowed view of [`DurableEvent`] for zero-clone pre-transaction JSON
/// serialization in [`IngestionJournal::commit`].
#[derive(Serialize)]
struct DurableEventRef<'a> {
    event_id: &'a str,
    #[serde(flatten)]
    event: &'a crate::UsageEvent,
}

/// Undelivered rows the outbox holds before it refuses new source batches
/// (the tailer then stops reading until delivery drains it).
pub(crate) const OUTBOX_MAX: u64 = 100_000;

/// Multi-row SQLite statement chunk size (2 binds/row → 100 binds/stmt, well
/// below SQLite's variable limit while cutting per-row round-trips ~50×).
const BATCH_ROWS: usize = 50;

/// Paths retain the old journal encoding, so previous builds read these rows.
#[derive(Default)]
pub(crate) struct CheckpointEdits {
    pub entries: Vec<(Vec<String>, Option<Value>)>,
    pub native_sources_removed: Vec<String>,
    pub ensure_native_totals: bool,
}

pub(crate) struct IngestionJournal {
    pool: SqlitePool,
    // Small top-level parts are still diffed here. Native records use
    // indexed reads and dirty-key writes against checkpoint_parts.
    parts: tokio::sync::Mutex<std::collections::BTreeMap<String, String>>,
}

impl IngestionJournal {
    pub async fn open(path: &Path) -> Result<Self, sqlx::Error> {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Full);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .test_before_acquire(false)
            .connect_with(options)
            .await?;
        // Additive schema in its own DB. Check physical integrity before
        // accepting source state. A temporary mapping avoids copying the
        // whole journal through SQLite's page cache during this linear scan.
        // Release it before normal reads so those cannot build up mapped RSS.
        sqlx::query("CREATE TABLE IF NOT EXISTS checkpoint_parts (path TEXT PRIMARY KEY, payload TEXT NOT NULL)")
            .execute(&pool).await?;
        sqlx::query("CREATE TABLE IF NOT EXISTS outbox (sequence INTEGER PRIMARY KEY AUTOINCREMENT, event_id TEXT NOT NULL UNIQUE, payload TEXT NOT NULL)")
            .execute(&pool).await?;
        let check: String = {
            let mut conn = pool.acquire().await?;
            sqlx::query("PRAGMA mmap_size = 268435456")
                .execute(&mut *conn)
                .await?;
            let check = sqlx::query_scalar("PRAGMA quick_check")
                .fetch_one(&mut *conn)
                .await?;
            sqlx::query("PRAGMA mmap_size = 0")
                .execute(&mut *conn)
                .await?;
            check
        };
        if check != "ok" {
            return Err(sqlx::Error::Protocol(format!(
                "usage journal integrity: {check}"
            )));
        }
        let rows: Vec<(String, String)> =
            sqlx::query_as("SELECT path,payload FROM checkpoint_parts WHERE path < ? OR path >= ?")
                .bind(top_prefix("native"))
                .bind(format!("{}~", top_prefix("native")))
                .fetch_all(&pool)
                .await?;
        Ok(Self {
            pool,
            parts: tokio::sync::Mutex::new(rows.into_iter().collect()),
        })
    }

    pub async fn checkpoint(&self) -> Result<Option<Value>, sqlx::Error> {
        self.read_checkpoint(false).await
    }

    pub async fn tailer_checkpoint(&self) -> Result<Option<Value>, sqlx::Error> {
        self.read_checkpoint(true).await
    }

    async fn read_checkpoint(&self, skip_ledger: bool) -> Result<Option<Value>, sqlx::Error> {
        let pool = self.pool.clone();
        let runtime = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            runtime.block_on(async move {
                let mut root = None;
                // Ordered range scans skip both ledger subtrees, including
                // leaves written by releases that flattened each field.
                let query = if skip_ledger {
                    let aliases = path_prefix(&["native", "aliases"]);
                    let totals = path_prefix(&["native", "totals"]);
                    let after_aliases = format!("{aliases}~");
                    let after_totals = format!("{totals}~");
                    sqlx::query_as::<_, (String, String)>(
                        "SELECT path,payload FROM checkpoint_parts WHERE path < ?
                         UNION ALL
                         SELECT path,payload FROM checkpoint_parts WHERE path >= ? AND path < ?
                         UNION ALL
                         SELECT path,payload FROM checkpoint_parts WHERE path >= ?
                         ORDER BY path",
                    )
                    .bind(aliases)
                    .bind(after_aliases)
                    .bind(totals)
                    .bind(after_totals)
                } else {
                    sqlx::query_as("SELECT path,payload FROM checkpoint_parts ORDER BY path")
                };
                let mut rows = query.fetch(&pool);
                while let Some((path, payload)) = rows.try_next().await? {
                    inflate_row(
                        root.get_or_insert_with(|| serde_json::json!({})),
                        &path,
                        &payload,
                    )?;
                }
                Ok(root)
            })
        })
        .await
        .map_err(|e| sqlx::Error::Protocol(format!("checkpoint reader: {e}")))?
    }

    pub async fn native_record<T: serde::de::DeserializeOwned>(
        &self,
        kind: &str,
        key: &str,
    ) -> Result<Option<T>, sqlx::Error> {
        let prefix = path_prefix(&["native", kind, key]);
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT path,payload FROM checkpoint_parts WHERE path >= ? AND path < ? ORDER BY path",
        )
        .bind(&prefix)
        .bind(format!("{prefix}~"))
        .fetch_all(&self.pool)
        .await?;
        let mut record = None;
        for (path, payload) in rows {
            let path: Vec<String> = decode(&path)?;
            let value = decode(&payload)?;
            insert_value(
                record.get_or_insert(Value::Null),
                path.into_iter().skip(3),
                value,
            );
        }
        record
            .map(|value| {
                serde_json::from_value(value).map_err(|e| sqlx::Error::Decode(Box::new(e)))
            })
            .transpose()
    }

    /// `checkpoint` carries only the top-level parts that may have changed;
    /// stored rows under any other top-level key stay as they are. Rebuilding
    /// and diffing the whole state (~400k rows on a real journal) on every
    /// commit held ~650 MB resident and cost ~350 ms a pass.
    #[cfg(test)]
    pub async fn commit(
        &self,
        checkpoint: Value,
        events: &[crate::UsageEvent],
    ) -> Result<(), sqlx::Error> {
        self.commit_with_edits(checkpoint, CheckpointEdits::default(), events)
            .await
    }

    pub async fn commit_with_edits(
        &self,
        mut checkpoint: Value,
        edits: CheckpointEdits,
        events: &[crate::UsageEvent],
    ) -> Result<(), sqlx::Error> {
        // Pre-serialize outbox payloads before locking `parts` or opening the
        // SQLite write transaction so writer-lock hold time stays minimal.
        let mut serialized_events: Vec<(String, String)> = Vec::with_capacity(events.len());
        for event in events {
            let event_id = otto_core::new_id();
            let row = DurableEventRef {
                event_id: &event_id,
                event,
            };
            let payload =
                serde_json::to_string(&row).map_err(|e| sqlx::Error::Encode(Box::new(e)))?;
            serialized_events.push((event_id, payload));
        }
        // Only changed leaves/chunks hit disk. Flattening a bounded checkpoint
        // runs on a blocking pool, not on a Tokio worker; idle scans skip commit.
        let CheckpointEdits {
            entries,
            native_sources_removed,
            ensure_native_totals,
        } = edits;
        let (tops, next, deletes, native_rows) = tokio::task::spawn_blocking(move || {
            let mut deletes = Vec::new();
            let mut native_rows = std::collections::BTreeMap::new();
            if let Some(native) = checkpoint.as_object_mut().and_then(|m| m.remove("native")) {
                deletes.push(top_prefix("native"));
                native_rows = flatten(&serde_json::json!({"native": native}));
            }
            for (path, value) in entries {
                let mut key = serde_json::to_string(&path).expect("string path");
                // An exact deletion clears an empty map marker before its
                // first child arrives. A subtree deletion also clears old
                // releases' individual fields under an updated record.
                if path.len() > 2 {
                    key.pop();
                    deletes.push(key.clone());
                    key.push(']');
                }
                if let Some(value) = value {
                    native_rows.insert(key, value.to_string());
                } else if path.len() <= 2 {
                    deletes.push(key);
                }
            }
            let tops: Vec<String> = checkpoint
                .as_object()
                .map(|m| m.keys().map(|k| top_prefix(k)).collect())
                .unwrap_or_default();
            let next = if tops.is_empty() {
                Default::default()
            } else {
                flatten(&checkpoint)
            };
            (tops, next, deletes, native_rows)
        })
        .await
        .map_err(|e| sqlx::Error::Protocol(format!("checkpoint worker: {e}")))?;
        let mut previous = self.parts.lock().await;
        // Stored rows of the parts being rewritten that the new state lacks.
        let stale: Vec<String> = tops
            .iter()
            .flat_map(|top| {
                previous
                    .range::<str, _>((Bound::Included(top.as_str()), Bound::Unbounded))
                    .map(|(key, _)| key)
                    .take_while(|key| key.starts_with(top.as_str()))
                    .filter(|key| !next.contains_key(*key))
                    .cloned()
            })
            .collect();
        let changed: Vec<(&str, &str)> = next
            .iter()
            .filter(|(key, value)| previous.get(*key) != Some(*value))
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        if stale.is_empty()
            && changed.is_empty()
            && deletes.is_empty()
            && native_rows.is_empty()
            && native_sources_removed.is_empty()
            && !ensure_native_totals
            && serialized_events.is_empty()
        {
            return Ok(());
        }
        let mut tx = self.pool.begin().await?;
        if !serialized_events.is_empty() {
            let pending: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox")
                .fetch_one(&mut *tx)
                .await?;
            // Backpressure keeps disk bounded; never drop accepted spend. Caller
            // retains this source batch and retries without reading further bytes.
            if pending.saturating_add(serialized_events.len() as i64) > OUTBOX_MAX as i64 {
                return Err(sqlx::Error::Protocol(
                    "usage outbox full; source checkpoint retained".into(),
                ));
            }
        }
        for chunk in stale.chunks(BATCH_ROWS) {
            let mut qb: sqlx::QueryBuilder<sqlx::Sqlite> =
                sqlx::QueryBuilder::new("DELETE FROM checkpoint_parts WHERE path IN (");
            let mut sep = qb.separated(", ");
            for key in chunk {
                sep.push_bind(key);
            }
            qb.push(")");
            qb.build().execute(&mut *tx).await?;
        }
        for chunk in deletes.chunks(BATCH_ROWS) {
            let mut qb = sqlx::QueryBuilder::new("DELETE FROM checkpoint_parts WHERE ");
            let mut clauses = qb.separated(" OR ");
            for prefix in chunk {
                clauses
                    .push("(path >= ")
                    .push_bind_unseparated(prefix)
                    .push_unseparated(" AND path < ")
                    .push_bind_unseparated(format!("{prefix}~"))
                    .push_unseparated(")");
            }
            qb.build().execute(&mut *tx).await?;
        }
        for source in native_sources_removed {
            // The trailing colon separates the source from its record id.
            // Increment it to get an exclusive upper bound, including ids
            // containing non-ASCII bytes. All aliases in a conversation are
            // built with the same source prefix by the transcript parser.
            debug_assert!(source.ends_with(':'));
            for part in ["totals", "aliases"] {
                let mut start = path_prefix(&["native", part, &source]);
                start.truncate(start.len() - 1);
                let mut end = start.clone();
                end.pop();
                end.push(';');
                sqlx::query("DELETE FROM checkpoint_parts WHERE path >= ? AND path < ?")
                    .bind(start)
                    .bind(end)
                    .execute(&mut *tx)
                    .await?;
            }
        }
        let native_rows: Vec<_> = native_rows
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        for chunk in [&changed[..], &native_rows[..]]
            .into_iter()
            .flat_map(|rows| rows.chunks(BATCH_ROWS))
        {
            let mut qb: sqlx::QueryBuilder<sqlx::Sqlite> =
                sqlx::QueryBuilder::new("INSERT INTO checkpoint_parts(path, payload) ");
            qb.push_values(chunk, |mut b, (key, value)| {
                b.push_bind(*key).push_bind(*value);
            });
            qb.push(" ON CONFLICT(path) DO UPDATE SET payload = excluded.payload");
            qb.build().execute(&mut *tx).await?;
        }
        if ensure_native_totals {
            // Builds through v0.7.6 require a totals object even when empty.
            let totals = path_prefix(&["native", "totals"]);
            sqlx::query(
                "INSERT OR IGNORE INTO checkpoint_parts(path,payload)
                 SELECT ?, '{}' WHERE NOT EXISTS (
                     SELECT 1 FROM checkpoint_parts WHERE path >= ? AND path < ?
                 )",
            )
            .bind(format!("{totals}]"))
            .bind(&totals)
            .bind(format!("{totals}~"))
            .execute(&mut *tx)
            .await?;
        }
        for chunk in serialized_events.chunks(BATCH_ROWS) {
            let mut qb: sqlx::QueryBuilder<sqlx::Sqlite> =
                sqlx::QueryBuilder::new("INSERT INTO outbox(event_id, payload) ");
            qb.push_values(chunk, |mut b, (event_id, payload)| {
                b.push_bind(event_id).push_bind(payload);
            });
            qb.build().execute(&mut *tx).await?;
        }
        tx.commit().await?;
        for key in &stale {
            previous.remove(key);
        }
        previous.extend(next);
        Ok(())
    }

    /// Queue one event under a caller-chosen, deterministic id, with no source
    /// checkpoint (the runtime's settled turns: the turn IS the checkpoint).
    /// A second call with the same id while the first is undelivered is a
    /// no-op; one after delivery re-sends the same id, which the
    /// `ReplacingMergeTree` FINAL read counts once. Returns whether a row was
    /// added.
    pub async fn enqueue_once(&self, row: &DurableEvent) -> Result<bool, sqlx::Error> {
        let payload = serde_json::to_string(row).map_err(|e| sqlx::Error::Encode(Box::new(e)))?;
        let mut tx = self.pool.begin().await?;
        let pending: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox")
            .fetch_one(&mut *tx)
            .await?;
        if pending >= OUTBOX_MAX as i64 {
            return Err(sqlx::Error::Protocol("usage outbox full".into()));
        }
        let done = sqlx::query("INSERT OR IGNORE INTO outbox(event_id,payload) VALUES(?,?)")
            .bind(&row.event_id)
            .bind(payload)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(done.rows_affected() == 1)
    }

    pub async fn pending_count(&self) -> Result<u64, sqlx::Error> {
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox")
            .fetch_one(&self.pool)
            .await?;
        Ok(n as u64)
    }

    /// Read up to `limit` queued JSON rows in sequence order as a single
    /// newline-delimited payload ready for ClickHouse `JSONEachRow` without
    /// round-tripping through `serde_json` decode + re-encode. Returns
    /// `(max_sequence, row_count, ndjson)` or `None` when empty.
    pub async fn pending_raw(
        &self,
        limit: u32,
    ) -> Result<Option<(i64, usize, String)>, sqlx::Error> {
        let rows: Vec<(i64, String)> =
            sqlx::query_as("SELECT sequence, payload FROM outbox ORDER BY sequence LIMIT ?")
                .bind(limit)
                .fetch_all(&self.pool)
                .await?;
        let Some((max_seq, _)) = rows.last() else {
            return Ok(None);
        };
        let max_seq = *max_seq;
        let count = rows.len();
        let cap: usize = rows.iter().map(|(_, p)| p.len() + 1).sum();
        let mut ndjson = String::with_capacity(cap);
        for (i, (_, payload)) in rows.into_iter().enumerate() {
            if i > 0 {
                ndjson.push('\n');
            }
            ndjson.push_str(&payload);
        }
        Ok(Some((max_seq, count, ndjson)))
    }

    /// Delete every outbox row up to and including `max_sequence` in a single
    /// primary-key range delete (matching `pending_raw`'s `ORDER BY sequence`).
    pub async fn ack_upto(&self, max_sequence: i64) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM outbox WHERE sequence <= ?")
            .bind(max_sequence)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) async fn close(self) {
        self.pool.close().await;
    }

    #[cfg(test)]
    pub async fn pending(&self, limit: u32) -> Result<Vec<DurableEvent>, sqlx::Error> {
        let rows: Vec<String> =
            sqlx::query_scalar("SELECT payload FROM outbox ORDER BY sequence LIMIT ?")
                .bind(limit)
                .fetch_all(&self.pool)
                .await?;
        rows.into_iter()
            .map(|s| serde_json::from_str(&s).map_err(|e| sqlx::Error::Decode(Box::new(e))))
            .collect()
    }

    #[cfg(test)]
    pub async fn ack(&self, rows: &[DurableEvent]) -> Result<(), sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        for row in rows {
            sqlx::query("DELETE FROM outbox WHERE event_id=?")
                .bind(&row.event_id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await
    }
}

/// The stored-path prefix of every row under top-level key `key`: `["key"`
/// (an encoded JSON string ends at its closing quote, so no other key's rows
/// share it).
fn top_prefix(key: &str) -> String {
    path_prefix(&[key])
}

fn path_prefix(keys: &[&str]) -> String {
    let mut path = serde_json::to_string(keys).expect("string path");
    path.pop();
    path
}

// Maps become independent checkpoint rows; arrays/scalars remain leaves.
// JSON-encoded path arrays are unambiguous even for paths containing slashes.
fn flatten(value: &Value) -> std::collections::BTreeMap<String, String> {
    fn visit(
        value: &Value,
        path: &mut Vec<String>,
        out: &mut std::collections::BTreeMap<String, String>,
    ) {
        if let Value::Object(map) = value {
            if !map.is_empty() {
                for (key, value) in map {
                    path.push(key.clone());
                    visit(value, path, out);
                    path.pop();
                }
                return;
            }
        }
        out.insert(
            serde_json::to_string(path).expect("string path"),
            value.to_string(),
        );
    }
    let mut out = Default::default();
    visit(value, &mut Vec::new(), &mut out);
    out
}

fn inflate_row(root: &mut Value, path: &str, payload: &str) -> Result<(), sqlx::Error> {
    let path: Vec<String> = decode(path)?;
    insert_value(root, path, decode(payload)?);
    Ok(())
}

fn decode<T: serde::de::DeserializeOwned>(json: &str) -> Result<T, sqlx::Error> {
    serde_json::from_str(json).map_err(|e| sqlx::Error::Decode(Box::new(e)))
}

fn insert_value(root: &mut Value, path: impl IntoIterator<Item = String>, value: Value) {
    let mut cursor = root;
    for key in path {
        if !cursor.is_object() {
            *cursor = serde_json::json!({});
        }
        cursor = cursor
            .as_object_mut()
            .expect("object")
            .entry(key)
            .or_insert(Value::Null);
    }
    *cursor = value;
}

#[cfg(test)]
fn inflate(parts: &std::collections::BTreeMap<String, String>) -> Result<Value, sqlx::Error> {
    let mut root = serde_json::json!({});
    for (path, payload) in parts {
        inflate_row(&mut root, path, payload)?;
    }
    Ok(root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn checkpoint_parts_roundtrip_paths_chunks_and_empty_containers() {
        let state = json!({"cursors":{"/tmp/a~b/\"c":123},"seen":{"chunks":{"0":["a","b"],"1":["c"]}},"held":{},"order":[]});
        assert_eq!(inflate(&flatten(&state)).unwrap(), state);
        let mut changed = state.clone();
        changed["seen"]["chunks"]["1"] = json!(["c", "d"]);
        let old = flatten(&state);
        let new = flatten(&changed);
        assert_eq!(
            new.iter()
                .filter(|(key, value)| old.get(*key) != Some(*value))
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn checkpoint_removes_obsolete_parts_and_rejects_malformed_payload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.sqlite3");
        let journal = IngestionJournal::open(&path).await.unwrap();
        journal
            .commit(json!({"old":{"key":1},"kept":[1],"other":{"a":1}}), &[])
            .await
            .unwrap();
        // A part left out of a commit keeps its stored rows.
        journal
            .commit(json!({"old":{"new":2},"kept":[2]}), &[])
            .await
            .unwrap();
        journal.pool.close().await;
        let recovered = IngestionJournal::open(&path).await.unwrap();
        assert_eq!(
            recovered.checkpoint().await.unwrap(),
            Some(json!({"old":{"new":2},"kept":[2],"other":{"a":1}}))
        );
        sqlx::query("UPDATE checkpoint_parts SET payload='invalid JSON'")
            .execute(&recovered.pool)
            .await
            .unwrap();
        recovered.pool.close().await;
        let corrupt = IngestionJournal::open(&path).await.unwrap();
        assert!(corrupt.checkpoint().await.is_err());
    }

    fn event() -> crate::UsageEvent {
        crate::UsageEvent {
            ts: Some("2026-10-18T01:00:00Z".into()),
            input_tokens: 1000,
            session_id: "session".into(),
            workspace_id: "workspace".into(),
            provider: "codex".into(),
            kind: "completion".into(),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn checkpoint_and_original_ids_survive_every_delivery_crash_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.sqlite3");
        let journal = IngestionJournal::open(&path).await.unwrap();
        assert!(journal.checkpoint().await.unwrap().is_none());
        journal
            .commit(json!({"offset": 123}), &[event()])
            .await
            .unwrap();
        let before = journal.pending(100).await.unwrap();
        assert_eq!(before.len(), 1);
        journal.pool.close().await;
        // Crash after journal commit / before INSERT: source progress and its
        // owed event are recovered together. Crash after INSERT / before ack:
        // replay carries the EXACT same ID (CH FINAL test covers count-once).
        let recovered = IngestionJournal::open(&path).await.unwrap();
        assert_eq!(
            recovered.checkpoint().await.unwrap(),
            Some(json!({"offset": 123}))
        );
        let replay = recovered.pending(100).await.unwrap();
        assert_eq!(before[0].event_id, replay[0].event_id);
        assert_eq!(replay[0].event.input_tokens, 1000);
        recovered.ack(&replay).await.unwrap();
        recovered.pool.close().await;
        let recovered = IngestionJournal::open(&path).await.unwrap();
        assert!(recovered.pending(100).await.unwrap().is_empty());
        assert_eq!(
            recovered.checkpoint().await.unwrap(),
            Some(json!({"offset": 123}))
        );
    }

    #[tokio::test]
    async fn keyed_usage_enqueue_is_idempotent_and_leaves_the_checkpoint_alone() {
        let dir = tempfile::tempdir().unwrap();
        let journal = IngestionJournal::open(&dir.path().join("journal.sqlite3"))
            .await
            .unwrap();
        journal.commit(json!({"offset": 7}), &[]).await.unwrap();
        let row = DurableEvent {
            event_id: "runtime-turn:s:t".into(),
            event: event(),
        };
        assert!(journal.enqueue_once(&row).await.unwrap());
        assert!(!journal.enqueue_once(&row).await.unwrap());
        let pending = journal.pending(100).await.unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].event_id, "runtime-turn:s:t");
        assert_eq!(
            journal.checkpoint().await.unwrap(),
            Some(json!({"offset": 7}))
        );
    }

    #[tokio::test]
    async fn failed_outbox_write_cannot_advance_checkpoint() {
        let dir = tempfile::tempdir().unwrap();
        let journal = IngestionJournal::open(&dir.path().join("journal.sqlite3"))
            .await
            .unwrap();
        journal.commit(json!({"offset": 0}), &[]).await.unwrap();
        sqlx::query("CREATE TRIGGER fail_outbox BEFORE INSERT ON outbox BEGIN SELECT RAISE(ABORT, 'simulated disk full'); END")
            .execute(&journal.pool).await.unwrap();
        assert!(journal
            .commit(json!({"offset": 123}), &[event()])
            .await
            .is_err());
        assert_eq!(
            journal.checkpoint().await.unwrap(),
            Some(json!({"offset": 0}))
        );
        assert!(journal.pending(100).await.unwrap().is_empty());
    }

    async fn stored_rows(journal: &IngestionJournal) -> std::collections::BTreeMap<String, String> {
        sqlx::query_as::<_, (String, String)>("SELECT path,payload FROM checkpoint_parts")
            .fetch_all(&journal.pool)
            .await
            .unwrap()
            .into_iter()
            .collect()
    }

    /// Golden check against the old full-state path: committing only the
    /// top-level parts that changed leaves EXACTLY the rows the old code wrote
    /// (`flatten` of the whole state), so a previous build reads the file
    /// unchanged. Covers removals, a part emptied to `{}` and refilled,
    /// key prefixes that share leading characters, and a failed commit.
    #[tokio::test]
    async fn partial_commits_store_exactly_the_rows_of_a_full_commit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.sqlite3");
        let journal = IngestionJournal::open(&path).await.unwrap();
        let states = [
            json!({"version":1,"cursors":{"/a":1,"/b":2},"cursors2":{"x":1},"native":{"totals":{"k":{"usage":{"input":1},"seq":1}},"aliases":{"a":"k"}},"held":{}}),
            json!({"version":1,"cursors":{"/a":5},"cursors2":{"x":1},"native":{"totals":{"k":{"usage":{"input":1},"seq":1}},"aliases":{"a":"k"}},"held":{"/a":{"id":"r"}}}),
            json!({"version":1,"cursors":{"/a":5},"cursors2":{"x":1},"native":{"totals":{},"aliases":{}},"held":{}}),
            json!({"version":1,"cursors":{},"cursors2":{"x":2},"native":{"totals":{"j":{"usage":{"input":3},"seq":2}},"aliases":{"b":"j"}},"held":{}}),
            json!({"version":1,"cursors":{"/c":9},"cursors2":{"x":2},"native":{"totals":{"j":{"usage":{"input":4},"seq":3}},"aliases":{"b":"j"}},"held":{}}),
        ];
        let mut stored = json!({});
        for (i, state) in states.iter().enumerate() {
            // What the tailer sends: `version` plus every part that changed.
            let mut partial = serde_json::Map::new();
            for (key, value) in state.as_object().unwrap() {
                if key == "version" || stored.get(key) != Some(value) {
                    partial.insert(key.clone(), value.clone());
                }
            }
            if i == 3 {
                // Crash boundary: the transaction aborts, nothing moves.
                sqlx::query("CREATE TRIGGER fail_outbox BEFORE INSERT ON outbox BEGIN SELECT RAISE(ABORT, 'simulated disk full'); END")
                    .execute(&journal.pool).await.unwrap();
                assert!(journal
                    .commit(Value::Object(partial.clone()), &[event()])
                    .await
                    .is_err());
                assert_eq!(stored_rows(&journal).await, flatten(&stored));
                sqlx::query("DROP TRIGGER fail_outbox")
                    .execute(&journal.pool)
                    .await
                    .unwrap();
            }
            journal.commit(Value::Object(partial), &[]).await.unwrap();
            stored = state.clone();
            assert_eq!(stored_rows(&journal).await, flatten(state), "step {i}");
            assert_eq!(journal.checkpoint().await.unwrap().as_ref(), Some(state));
        }
        journal.pool.close().await;
        let reopened = IngestionJournal::open(&path).await.unwrap();
        assert_eq!(reopened.checkpoint().await.unwrap().as_ref(), states.last());
        assert!(reopened.pending(10).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn native_edits_replace_legacy_subtrees_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.sqlite3");
        let journal = IngestionJournal::open(&path).await.unwrap();
        let old = json!({"version":1,"native":{"totals":{"key":{"usage":{"output":1}},"key-long":{"usage":{"output":7}}},"aliases":{}}});
        journal.commit(old.clone(), &[]).await.unwrap();
        assert_eq!(
            journal.tailer_checkpoint().await.unwrap(),
            Some(json!({"version": 1}))
        );
        assert_eq!(
            journal
                .native_record::<Value>("totals", "key")
                .await
                .unwrap(),
            Some(json!({"usage":{"output":1}}))
        );
        let edits = || CheckpointEdits {
            entries: vec![
                (
                    vec!["native".into(), "totals".into(), "key".into()],
                    Some(json!({"usage":{"output":2},"seq":1})),
                ),
                (vec!["native".into(), "aliases".into()], None),
                (
                    vec!["native".into(), "aliases".into(), "a".into()],
                    Some(json!("key")),
                ),
            ],
            ..Default::default()
        };
        sqlx::query("CREATE TRIGGER fail_outbox BEFORE INSERT ON outbox BEGIN SELECT RAISE(ABORT, 'simulated disk full'); END")
            .execute(&journal.pool).await.unwrap();
        assert!(journal
            .commit_with_edits(json!({"version":1}), edits(), &[event()])
            .await
            .is_err());
        assert_eq!(journal.checkpoint().await.unwrap(), Some(old));
        sqlx::query("DROP TRIGGER fail_outbox")
            .execute(&journal.pool)
            .await
            .unwrap();
        journal
            .commit_with_edits(json!({"version":1}), edits(), &[event()])
            .await
            .unwrap();
        journal.pool.close().await;
        let journal = IngestionJournal::open(&path).await.unwrap();
        let expected = json!({"version":1,"native":{"totals":{"key":{"usage":{"output":2},"seq":1},"key-long":{"usage":{"output":7}}},"aliases":{"a":"key"}}});
        assert_eq!(journal.checkpoint().await.unwrap(), Some(expected.clone()));
        assert_eq!(
            journal
                .native_record::<String>("aliases", "a")
                .await
                .unwrap()
                .as_deref(),
            Some("key")
        );
        assert_eq!(
            journal
                .native_record::<Value>("totals", "key")
                .await
                .unwrap(),
            Some(json!({"usage":{"output":2},"seq":1}))
        );
        // The previous reader still reconstructs the same state from these rows.
        assert_eq!(inflate(&stored_rows(&journal).await).unwrap(), expected);
        assert_eq!(journal.pending(10).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn corrupt_journal_is_an_error_never_an_empty_reset() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.sqlite3");
        std::fs::write(&path, b"not a SQLite database").unwrap();
        assert!(IngestionJournal::open(&path).await.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"not a SQLite database");
    }

    #[tokio::test]
    async fn batched_commit_handles_multi_chunk_checkpoints_and_outbox_events() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.sqlite3");
        let journal = IngestionJournal::open(&path).await.unwrap();

        // 130 checkpoint keys + 125 events => spans 3 BATCH_ROWS (50) chunks each.
        let mut cursors = serde_json::Map::new();
        for i in 0..130usize {
            cursors.insert(format!("/path/{i:03}"), json!(i));
        }
        let events: Vec<crate::UsageEvent> = (0..125u64)
            .map(|i| {
                let mut e = event();
                e.input_tokens = i + 1;
                e
            })
            .collect();
        journal
            .commit(json!({"cursors": cursors}), &events)
            .await
            .unwrap();
        assert_eq!(journal.pending_count().await.unwrap(), 125);
        let pending = journal.pending(200).await.unwrap();
        assert_eq!(pending.len(), 125);
        assert_eq!(pending[0].event.input_tokens, 1);
        assert_eq!(pending[124].event.input_tokens, 125);

        // Shrink to 60 keys (removes 70 stale keys across 2 DELETE chunks) and update 60 keys.
        let mut shrunk = serde_json::Map::new();
        for i in 0..60usize {
            shrunk.insert(format!("/path/{i:03}"), json!(i + 1000));
        }
        journal
            .commit(json!({"cursors": shrunk.clone()}), &[])
            .await
            .unwrap();
        journal.pool.close().await;

        let reopened = IngestionJournal::open(&path).await.unwrap();
        assert_eq!(
            reopened.checkpoint().await.unwrap(),
            Some(json!({"cursors": shrunk}))
        );
        assert_eq!(reopened.pending_count().await.unwrap(), 125);
    }
}
