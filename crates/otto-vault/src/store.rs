//! SQLite persistence for the vault index. Every row here is DERIVED from the
//! files on disk and rebuildable by a rescan — the store never holds the only
//! copy of anything.

use chrono::Utc;
use otto_state::DbPool;
use sqlx::Row;

use otto_core::{Error, Result};

use crate::types::*;

fn dberr(op: &'static str) -> impl Fn(sqlx::Error) -> Error {
    move |e| Error::Internal(format!("{op}: {e}"))
}

fn now() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
}

/// A note row as the scanner writes it.
pub struct NoteRow {
    pub path: String,
    pub title: String,
    pub okf_type: Option<String>,
    pub description: Option<String>,
    pub frontmatter_json: String,
    pub tags_json: String,
    pub aliases_json: String,
    pub headings_json: String,
    pub word_count: i64,
    pub size: i64,
    pub mtime_ns: i64,
    pub hash: String,
    pub reserved: bool,
    pub has_frontmatter: bool,
    pub parse_error: bool,
    pub content_index_status: ContentIndexStatus,
}

#[cfg(test)]
type RegistrationPausePair = (
    tokio::sync::oneshot::Sender<()>,
    tokio::sync::oneshot::Receiver<()>,
);

#[derive(Clone)]
pub struct Store {
    pool: DbPool,
    #[cfg(test)]
    pub(crate) all_reads: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    #[cfg(test)]
    pub(crate) link_reads: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// Status aggregate COUNT round-trips — regression counter (F2).
    #[cfg(test)]
    pub(crate) status_count_reads: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// Note-index transactions committed — regression counter (F7).
    #[cfg(test)]
    pub(crate) index_commits: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    #[cfg(test)]
    pub(crate) registration_pause: std::sync::Arc<std::sync::Mutex<Option<RegistrationPausePair>>>,
    #[cfg(test)]
    pub(crate) fts_search_pause: std::sync::Arc<std::sync::Mutex<Option<RegistrationPausePair>>>,
    #[cfg(test)]
    pub(crate) fts_fail_once: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// The status aggregates that need a COUNT over links/tags/files.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StatusCounts {
    pub notes: i64,
    pub links: i64,
    pub unresolved: i64,
    pub tags: i64,
    pub attachments: i64,
}

#[derive(Clone, Copy)]
pub(crate) enum FtsIndexing {
    Enabled,
    Unavailable,
    Retry,
}

impl Store {
    pub fn new(pool: impl Into<DbPool>) -> Self {
        let pool: DbPool = pool.into();
        Self {
            pool,
            #[cfg(test)]
            all_reads: Default::default(),
            #[cfg(test)]
            link_reads: Default::default(),
            #[cfg(test)]
            status_count_reads: Default::default(),
            #[cfg(test)]
            index_commits: Default::default(),
            #[cfg(test)]
            registration_pause: Default::default(),
            #[cfg(test)]
            fts_search_pause: Default::default(),
            #[cfg(test)]
            fts_fail_once: Default::default(),
        }
    }

    pub fn pool(&self) -> &DbPool {
        &self.pool
    }

    // -- vaults -------------------------------------------------------------

    pub async fn create_vault(&self, ws: &str, name: &str, root: &str, okf: bool) -> Result<i64> {
        // Vaults are global — enforce root uniqueness ACROSS workspaces here
        // (the table's UNIQUE(ws_id, root_path) is a pre-global relic; a
        // migration can't retro-tighten it without risking existing rows).
        // BEGIN IMMEDIATE owns the writer before the duplicate lookup, so a
        // second workspace cannot pass the check before this insert commits.
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(dberr("vault.create.begin"))?;
        let dup = sqlx::query("SELECT 1 FROM vaults WHERE root_path = ?")
            .bind(root)
            .fetch_optional(&mut *tx)
            .await
            .map_err(dberr("vault.create.dup"))?;
        if dup.is_some() {
            return Err(Error::Conflict(format!(
                "vault already registered at {root}"
            )));
        }
        #[cfg(test)]
        {
            let pause = self.registration_pause.lock().unwrap().take();
            if let Some((started, resume)) = pause {
                let _ = started.send(());
                let _ = resume.await;
            }
        }
        let r = sqlx::query(
            "INSERT INTO vaults (ws_id, name, root_path, okf, created_at) VALUES (?,?,?,?,?)",
        )
        .bind(ws)
        .bind(name)
        .bind(root)
        .bind(okf as i64)
        .bind(now())
        .execute(&mut *tx)
        .await
        .map_err(|e| match e {
            sqlx::Error::Database(ref d) if d.message().contains("UNIQUE") => {
                Error::Conflict(format!("vault already registered at {root}"))
            }
            other => Error::Internal(format!("vault.create: {other}")),
        })?;
        let id = r.last_insert_rowid();
        tx.commit().await.map_err(dberr("vault.create.commit"))?;
        Ok(id)
    }

    fn vault_from_row(r: &sqlx::sqlite::SqliteRow) -> VaultRec {
        VaultRec {
            id: r.get("id"),
            ws_id: r.get("ws_id"),
            name: r.get("name"),
            root_path: r.get("root_path"),
            okf: r.get::<i64, _>("okf") != 0,
            created_at: r.get("created_at"),
            last_scan_at: r.get("last_scan_at"),
            scan_state: r.get("scan_state"),
            notes: r.try_get("notes").unwrap_or(0),
            links: r.try_get("links").unwrap_or(0),
        }
    }

    const VAULT_COLS: &'static str = "v.id, v.ws_id, v.name, v.root_path, v.okf, v.created_at, \
         v.last_scan_at, v.scan_state, \
         (SELECT COUNT(*) FROM vault_notes n WHERE n.vault_id = v.id) AS notes, \
         (SELECT COUNT(*) FROM vault_links l WHERE l.vault_id = v.id) AS links";

    pub async fn list_vaults(&self) -> Result<Vec<VaultRec>> {
        // GLOBAL list — vaults are a cross-workspace library. Dedup by
        // root_path (lowest id wins) in case pre-global rows registered the
        // same folder from two workspaces.
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {} FROM vaults v \
             WHERE v.id IN (SELECT MIN(id) FROM vaults GROUP BY root_path) \
             ORDER BY v.id",
            Self::VAULT_COLS
        )))
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("vault.list"))?;
        Ok(rows.iter().map(Self::vault_from_row).collect())
    }

    /// Lightweight deduplicated vault id list without correlated `COUNT(*)`
    /// subqueries on `vault_notes` / `vault_links` (for fast ⌘K search).
    pub async fn list_vault_ids(&self) -> Result<Vec<i64>> {
        sqlx::query_scalar("SELECT MIN(id) AS id FROM vaults GROUP BY root_path ORDER BY id")
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("vault.list_ids"))
    }

    pub async fn get_vault_metadata(&self, id: i64) -> Result<VaultRec> {
        let row = sqlx::query("SELECT id, ws_id, name, root_path, okf, created_at, last_scan_at, scan_state FROM vaults WHERE id = ?")
            .bind(id).fetch_optional(&self.pool).await.map_err(dberr("vault.metadata"))?
            .ok_or_else(|| Error::NotFound("vault".into()))?;
        Ok(Self::vault_from_row(&row))
    }

    pub async fn get_vault(&self, id: i64) -> Result<VaultRec> {
        #[cfg(test)]
        self.status_count_reads
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {} FROM vaults v WHERE v.id = ?",
            Self::VAULT_COLS
        )))
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(dberr("vault.get"))?
        .ok_or_else(|| Error::NotFound("vault".into()))?;
        Ok(Self::vault_from_row(&row))
    }

    pub async fn patch_vault(&self, id: i64, name: Option<&str>, okf: Option<bool>) -> Result<()> {
        if let Some(n) = name {
            sqlx::query("UPDATE vaults SET name = ? WHERE id = ?")
                .bind(n)
                .bind(id)
                .execute(&self.pool)
                .await
                .map_err(dberr("vault.patch"))?;
        }
        if let Some(o) = okf {
            sqlx::query("UPDATE vaults SET okf = ? WHERE id = ?")
                .bind(o as i64)
                .bind(id)
                .execute(&self.pool)
                .await
                .map_err(dberr("vault.patch"))?;
        }
        Ok(())
    }

    /// Unregister: removes the vault row + every derived index row in ONE
    /// transaction. Never touches the files on disk.
    pub async fn delete_vault(&self, id: i64) -> Result<()> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(dberr("vault.delete.begin"))?;
        for sql in [
            "DELETE FROM vault_links WHERE vault_id = ?",
            "DELETE FROM vault_tags WHERE vault_id = ?",
            "DELETE FROM vault_files WHERE vault_id = ?",
            "DELETE FROM vault_notes WHERE vault_id = ?",
            "DELETE FROM vaults WHERE id = ?",
        ] {
            sqlx::query(sql)
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(dberr("vault.delete"))?;
        }
        tx.commit().await.map_err(dberr("vault.delete.commit"))?;
        // By rowid through the doc map; absent tables (no FTS5) are fine.
        let _ = self.fts_clear_vault(id).await;
        Ok(())
    }

    pub async fn set_scan_state(&self, id: i64, state: &str, touch_scan_time: bool) -> Result<()> {
        if touch_scan_time {
            sqlx::query("UPDATE vaults SET scan_state = ?, last_scan_at = ? WHERE id = ?")
                .bind(state)
                .bind(now())
                .bind(id)
                .execute(&self.pool)
                .await
                .map_err(dberr("vault.scan_state"))?;
        } else {
            sqlx::query("UPDATE vaults SET scan_state = ? WHERE id = ?")
                .bind(state)
                .bind(id)
                .execute(&self.pool)
                .await
                .map_err(dberr("vault.scan_state"))?;
        }
        Ok(())
    }

    pub async fn status(&self, id: i64) -> Result<VaultStatus> {
        Ok(self.status_with(id, None).await?.0)
    }

    /// Status with the three aggregate COUNTs taken from `cached` when the
    /// caller knows nothing changed (F2); returns the counts it used.
    pub async fn status_with(
        &self,
        id: i64,
        cached: Option<StatusCounts>,
    ) -> Result<(VaultStatus, StatusCounts)> {
        let v = self.get_vault_metadata(id).await?;
        self.status_with_metadata(v, cached).await
    }

    pub async fn status_with_metadata(
        &self,
        v: VaultRec,
        cached: Option<StatusCounts>,
    ) -> Result<(VaultStatus, StatusCounts)> {
        let id = v.id;
        let counts = match cached {
            Some(c) => c,
            None => self.status_counts(id).await?,
        };
        #[cfg(test)]
        if cached.is_none() {
            self.status_count_reads
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        let StatusCounts {
            notes,
            links,
            unresolved,
            tags,
            attachments,
        } = counts;
        Ok((
            VaultStatus {
                generation: None,
                graph_generation: None,
                id,
                scan_state: v.scan_state,
                last_scan_at: v.last_scan_at,
                notes,
                links,
                unresolved,
                tags,
                attachments,
                tracked_recovery: Vec::new(),
                search_index: None,
            },
            counts,
        ))
    }

    async fn status_counts(&self, id: i64) -> Result<StatusCounts> {
        let row = sqlx::query(
            "SELECT \
               (SELECT COUNT(*) FROM vault_notes WHERE vault_id = ?1) AS notes, \
               (SELECT COUNT(*) FROM vault_links WHERE vault_id = ?1) AS links, \
               (SELECT COUNT(*) FROM vault_links WHERE vault_id = ?1 AND dst_path IS NULL) AS unresolved, \
               (SELECT COUNT(DISTINCT tag) FROM vault_tags WHERE vault_id = ?1) AS tags, \
               (SELECT COUNT(*) FROM vault_files WHERE vault_id = ?1) AS attachments",
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("vault.status"))?;
        Ok(StatusCounts {
            notes: row.get("notes"),
            links: row.get("links"),
            unresolved: row.get("unresolved"),
            tags: row.get("tags"),
            attachments: row.get("attachments"),
        })
    }

    /// `(size, mtime_ns)` of the given paths, notes and files alike — the
    /// watcher's targeted "did this really change?" probe (F2).
    pub async fn sigs_for<'a>(
        &self,
        vault: i64,
        paths: impl Iterator<Item = &'a str>,
    ) -> Result<std::collections::HashMap<String, (i64, i64)>> {
        let paths: Vec<&str> = paths.collect();
        let mut out = std::collections::HashMap::new();
        for chunk in paths.chunks(200) {
            let marks = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT path, size, mtime_ns FROM vault_notes WHERE vault_id = ? AND path IN ({marks}) \
                 UNION ALL SELECT path, size, mtime_ns FROM vault_files WHERE vault_id = ? AND path IN ({marks})"
            );
            // Only `?` placeholders are interpolated; paths are bound.
            let mut q = sqlx::query(sqlx::AssertSqlSafe(sql.as_str())).bind(vault);
            for p in chunk {
                q = q.bind(*p);
            }
            q = q.bind(vault);
            for p in chunk {
                q = q.bind(*p);
            }
            for r in q
                .fetch_all(&self.pool)
                .await
                .map_err(dberr("vault.sigs_for"))?
            {
                out.insert(r.get("path"), (r.get("size"), r.get("mtime_ns")));
            }
        }
        Ok(out)
    }

    // -- notes ---------------------------------------------------------------

    /// `(path, size, mtime_ns)` of every indexed note — the incremental-scan diff basis.
    pub async fn note_sigs(&self, vault: i64) -> Result<Vec<(String, i64, i64)>> {
        let rows = sqlx::query("SELECT path, size, mtime_ns FROM vault_notes WHERE vault_id = ?")
            .bind(vault)
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("vault.note_sigs"))?;
        Ok(rows
            .iter()
            .map(|r| (r.get("path"), r.get("size"), r.get("mtime_ns")))
            .collect())
    }

    pub async fn file_sigs(&self, vault: i64) -> Result<Vec<(String, i64, i64)>> {
        let rows = sqlx::query("SELECT path, size, mtime_ns FROM vault_files WHERE vault_id = ?")
            .bind(vault)
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("vault.file_sigs"))?;
        Ok(rows
            .iter()
            .map(|r| (r.get("path"), r.get("size"), r.get("mtime_ns")))
            .collect())
    }

    async fn upsert_note_conn(
        conn: &mut sqlx::SqliteConnection,
        vault: i64,
        n: &NoteRow,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO vault_notes (vault_id, path, title, okf_type, description, \
             frontmatter_json, tags_json, aliases_json, headings_json, word_count, size, \
             mtime_ns, hash, reserved, has_frontmatter, parse_error, content_index_status) \
             VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?) \
             ON CONFLICT(vault_id, path) DO UPDATE SET \
             title=excluded.title, okf_type=excluded.okf_type, description=excluded.description, \
             frontmatter_json=excluded.frontmatter_json, tags_json=excluded.tags_json, \
             aliases_json=excluded.aliases_json, headings_json=excluded.headings_json, \
             word_count=excluded.word_count, size=excluded.size, mtime_ns=excluded.mtime_ns, \
             hash=excluded.hash, reserved=excluded.reserved, \
             has_frontmatter=excluded.has_frontmatter, parse_error=excluded.parse_error, content_index_status=excluded.content_index_status",
        )
        .bind(vault)
        .bind(&n.path)
        .bind(&n.title)
        .bind(&n.okf_type)
        .bind(&n.description)
        .bind(&n.frontmatter_json)
        .bind(&n.tags_json)
        .bind(&n.aliases_json)
        .bind(&n.headings_json)
        .bind(n.word_count)
        .bind(n.size)
        .bind(n.mtime_ns)
        .bind(&n.hash)
        .bind(n.reserved as i64)
        .bind(n.has_frontmatter as i64)
        .bind(n.parse_error as i64)
        .bind(n.content_index_status.as_str())
        .execute(&mut *conn)
        .await
        .map_err(dberr("vault.upsert_note"))?;
        Ok(())
    }

    pub(crate) async fn index_note_delta(
        &self,
        vault: i64,
        note: &crate::prepare::PreparedNote,
        incoming: &[(i64, Option<String>)],
        fts: FtsIndexing,
        rewrite_tags_links: bool,
        before_commit: impl FnOnce(),
    ) -> Result<()> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(dberr("vault.index.begin"))?;
        Self::index_note_conn(&mut tx, vault, note, incoming, fts, rewrite_tags_links).await?;
        // An error before this point rolls back without changing the index.
        // Once commit starts, cancellation can leave SQLite ahead of the cache.
        before_commit();
        tx.commit().await.map_err(dberr("vault.index.commit"))?;
        #[cfg(test)]
        self.index_commits
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    /// Index many scanned notes in ONE transaction (F7: a cold 10k-note scan
    /// commits ~50 times, not 10k). Scan-only: no incoming-link rewrites.
    pub(crate) async fn index_notes(
        &self,
        vault: i64,
        notes: &[crate::prepare::PreparedNote],
        fts: FtsIndexing,
    ) -> Result<()> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(dberr("vault.index.begin"))?;
        for note in notes {
            Self::index_note_conn(&mut tx, vault, note, &[], fts, true).await?;
        }
        tx.commit().await.map_err(dberr("vault.index.commit"))?;
        #[cfg(test)]
        self.index_commits
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    async fn index_note_conn(
        tx: &mut sqlx::SqliteConnection,
        vault: i64,
        note: &crate::prepare::PreparedNote,
        incoming: &[(i64, Option<String>)],
        fts: FtsIndexing,
        rewrite_tags_links: bool,
    ) -> Result<()> {
        Self::upsert_note_conn(tx, vault, &note.row).await?;
        if rewrite_tags_links {
            for sql in [
                "DELETE FROM vault_tags WHERE vault_id=? AND path=?",
                "DELETE FROM vault_links WHERE vault_id=? AND src_path=?",
            ] {
                sqlx::query(sql)
                    .bind(vault)
                    .bind(&note.row.path)
                    .execute(&mut *tx)
                    .await
                    .map_err(dberr("vault.index.clear"))?;
            }
            for chunk in note.tags.chunks(200) {
                let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                    "INSERT INTO vault_tags(vault_id,tag,path) ",
                );
                qb.push_values(chunk, |mut b, tag| {
                    b.push_bind(vault).push_bind(tag).push_bind(&note.row.path);
                });
                qb.build()
                    .execute(&mut *tx)
                    .await
                    .map_err(dberr("vault.index.tags"))?;
            }
            for (chunk_idx, chunk) in note.links.chunks(100).enumerate() {
                let base_pos = chunk_idx * 100;
                let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                    "INSERT INTO vault_links(vault_id,src_path,raw_target,dst_path,kind,anchor,alias,pos) ",
                );
                qb.push_values(chunk.iter().enumerate(), |mut b, (offset, link)| {
                    b.push_bind(vault)
                        .push_bind(&note.row.path)
                        .push_bind(&link.raw_target)
                        .push_bind(&link.dst_path)
                        .push_bind(&link.kind)
                        .push_bind(&link.anchor)
                        .push_bind(&link.alias)
                        .push_bind((base_pos + offset) as i64);
                });
                qb.build()
                    .execute(&mut *tx)
                    .await
                    .map_err(dberr("vault.index.links"))?;
            }
        }
        if !incoming.is_empty() {
            // Group incoming link rewrites by destination path so a rename or
            // create updating hundreds of backlinks executes in 1 batched
            // `UPDATE ... WHERE rowid IN (...)` per distinct destination.
            let mut by_dst: std::collections::HashMap<Option<&str>, Vec<i64>> =
                std::collections::HashMap::new();
            for (rowid, dst) in incoming {
                by_dst.entry(dst.as_deref()).or_default().push(*rowid);
            }
            for (dst, rowids) in by_dst {
                for chunk in rowids.chunks(400) {
                    let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                        "UPDATE vault_links SET dst_path = ",
                    );
                    qb.push_bind(dst)
                        .push(" WHERE vault_id = ")
                        .push_bind(vault)
                        .push(" AND rowid IN (");
                    let mut sep = qb.separated(", ");
                    for rowid in chunk {
                        sep.push_bind(*rowid);
                    }
                    qb.push(")");
                    qb.build()
                        .execute(&mut *tx)
                        .await
                        .map_err(dberr("vault.index.incoming"))?;
                }
            }
        }
        if matches!(fts, FtsIndexing::Enabled) {
            fts_put_conn(tx, vault, &note.row.path, &note.row.title, &note.body)
                .await
                .map_err(dberr("vault.index.fts"))?;
        } else if matches!(fts, FtsIndexing::Retry) {
            // Persist the repair obligation across restart. A fallback-only
            // write must not look unchanged when full text becomes available.
            sqlx::query("UPDATE vault_notes SET mtime_ns=-1 WHERE vault_id=? AND path=?")
                .bind(vault)
                .bind(&note.row.path)
                .execute(&mut *tx)
                .await
                .map_err(dberr("vault.index.fts_pending"))?;
        }
        Ok(())
    }

    pub(crate) async fn update_link_destinations(
        &self,
        vault: i64,
        changed: &[(i64, Option<String>)],
    ) -> Result<()> {
        if changed.is_empty() {
            return Ok(());
        }
        let mut by_dst: std::collections::HashMap<Option<&str>, Vec<i64>> =
            std::collections::HashMap::new();
        for (rowid, dst) in changed {
            by_dst.entry(dst.as_deref()).or_default().push(*rowid);
        }
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(dberr("vault.links.begin"))?;
        for (dst, rowids) in by_dst {
            for chunk in rowids.chunks(IN_CHUNK) {
                let mut qb =
                    sqlx::QueryBuilder::<sqlx::Sqlite>::new("UPDATE vault_links SET dst_path = ");
                qb.push_bind(dst)
                    .push(" WHERE vault_id = ")
                    .push_bind(vault)
                    .push(" AND rowid IN (");
                let mut sep = qb.separated(", ");
                for rowid in chunk {
                    sep.push_bind(*rowid);
                }
                qb.push(")");
                qb.build()
                    .execute(&mut *tx)
                    .await
                    .map_err(dberr("vault.links.resolve"))?;
            }
        }
        tx.commit().await.map_err(dberr("vault.links.commit"))?;
        Ok(())
    }

    /// Delete `paths`' notes with their links, tags and FTS rows in ONE
    /// transaction (a scan's pruned notes, batched).
    pub async fn remove_notes_batch(&self, vault: i64, paths: &[String]) -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let json = serde_json::to_string(paths).map_err(|e| Error::Internal(e.to_string()))?;
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(dberr("vault.remove.begin"))?;
        for sql in [
            "DELETE FROM vault_notes WHERE vault_id = ? AND path IN (SELECT value FROM json_each(?))",
            "DELETE FROM vault_links WHERE vault_id = ? AND src_path IN (SELECT value FROM json_each(?))",
            "DELETE FROM vault_tags WHERE vault_id = ? AND path IN (SELECT value FROM json_each(?))",
        ] {
            sqlx::query(sql)
                .bind(vault)
                .bind(&json)
                .execute(&mut *tx)
                .await
                .map_err(dberr("vault.remove_note"))?;
        }
        let fts: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='vault_fts2_docs' AND type='table')",
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(dberr("vault.remove.fts_check"))?;
        if fts {
            sqlx::query(
                "DELETE FROM vault_fts2 WHERE rowid IN \
                 (SELECT rid FROM vault_fts2_docs WHERE vault_id = ? AND path IN (SELECT value FROM json_each(?)))",
            )
            .bind(vault)
            .bind(&json)
            .execute(&mut *tx)
            .await
            .map_err(dberr("vault.remove.fts"))?;
            sqlx::query(
                "DELETE FROM vault_fts2_docs WHERE vault_id = ? AND path IN (SELECT value FROM json_each(?))",
            )
            .bind(vault)
            .bind(&json)
            .execute(&mut *tx)
            .await
            .map_err(dberr("vault.remove.fts"))?;
            let has_green: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='vault_fts2_b_docs' AND type='table')",
            )
            .fetch_one(&mut *tx)
            .await
            .map_err(dberr("vault.remove.fts_b_check"))?;
            if has_green {
                sqlx::query(
                    "DELETE FROM vault_fts2_b WHERE rowid IN \
                     (SELECT rid FROM vault_fts2_b_docs WHERE vault_id = ? AND path IN (SELECT value FROM json_each(?)))",
                )
                .bind(vault)
                .bind(&json)
                .execute(&mut *tx)
                .await
                .map_err(dberr("vault.remove.fts_b"))?;
                sqlx::query(
                    "DELETE FROM vault_fts2_b_docs WHERE vault_id = ? AND path IN (SELECT value FROM json_each(?))",
                )
                .bind(vault)
                .bind(&json)
                .execute(&mut *tx)
                .await
                .map_err(dberr("vault.remove.fts_b"))?;
            }
        }
        tx.commit().await.map_err(dberr("vault.remove.commit"))?;
        Ok(())
    }

    pub async fn upsert_file(
        &self,
        vault: i64,
        path: &str,
        size: i64,
        mtime_ns: i64,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO vault_files (vault_id, path, size, mtime_ns) VALUES (?,?,?,?) \
             ON CONFLICT(vault_id, path) DO UPDATE SET size=excluded.size, mtime_ns=excluded.mtime_ns",
        )
        .bind(vault)
        .bind(path)
        .bind(size)
        .bind(mtime_ns)
        .execute(&self.pool)
        .await
        .map_err(dberr("vault.upsert_file"))?;
        Ok(())
    }

    /// Upsert many `(path, size, mtime_ns)` file rows in ONE transaction (a
    /// scan's changed non-note files, batched 200 rows per statement).
    pub async fn upsert_files_batch(&self, vault: i64, files: &[(String, i64, i64)]) -> Result<()> {
        if files.is_empty() {
            return Ok(());
        }
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(dberr("vault.upsert_files.begin"))?;
        for chunk in files.chunks(200) {
            let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                "INSERT INTO vault_files (vault_id, path, size, mtime_ns) ",
            );
            qb.push_values(chunk, |mut b, (path, size, mtime_ns)| {
                b.push_bind(vault)
                    .push_bind(path)
                    .push_bind(*size)
                    .push_bind(*mtime_ns);
            });
            qb.push(
                " ON CONFLICT(vault_id, path) DO UPDATE SET \
                 size=excluded.size, mtime_ns=excluded.mtime_ns",
            );
            qb.build()
                .execute(&mut *tx)
                .await
                .map_err(dberr("vault.upsert_file"))?;
        }
        tx.commit()
            .await
            .map_err(dberr("vault.upsert_files.commit"))?;
        Ok(())
    }

    /// Delete `paths`' file rows with one statement.
    pub async fn remove_files_batch(&self, vault: i64, paths: &[String]) -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let json = serde_json::to_string(paths).map_err(|e| Error::Internal(e.to_string()))?;
        sqlx::query(
            "DELETE FROM vault_files WHERE vault_id = ? AND path IN (SELECT value FROM json_each(?))",
        )
        .bind(vault)
        .bind(&json)
        .execute(&self.pool)
        .await
        .map_err(dberr("vault.remove_file"))?;
        Ok(())
    }

    pub async fn note_meta(&self, vault: i64, path: &str) -> Result<NoteMeta> {
        let r = sqlx::query("SELECT * FROM vault_notes WHERE vault_id = ? AND path = ?")
            .bind(vault)
            .bind(path)
            .fetch_optional(&self.pool)
            .await
            .map_err(dberr("vault.note_meta"))?
            .ok_or_else(|| Error::NotFound(format!("note {path}")))?;
        Ok(Self::meta_from_row(&r))
    }

    fn meta_from_row(r: &sqlx::sqlite::SqliteRow) -> NoteMeta {
        let parse = |s: String| serde_json::from_str(&s).unwrap_or(serde_json::Value::Null);
        let strs = |s: String| -> Vec<String> { serde_json::from_str(&s).unwrap_or_default() };
        NoteMeta {
            path: r.get("path"),
            title: r.get("title"),
            okf_type: r.get("okf_type"),
            description: r.get("description"),
            frontmatter: parse(r.get("frontmatter_json")),
            tags: strs(r.get("tags_json")),
            aliases: strs(r.get("aliases_json")),
            headings: serde_json::from_str(&r.get::<String, _>("headings_json"))
                .unwrap_or_default(),
            word_count: r.get("word_count"),
            size: r.get("size"),
            hash: r.get("hash"),
            reserved: r.get::<i64, _>("reserved") != 0,
            has_frontmatter: r.get::<i64, _>("has_frontmatter") != 0,
            parse_error: r.get::<i64, _>("parse_error") != 0,
            content_index_status: if r.get::<String, _>("content_index_status") == "size_limited" {
                ContentIndexStatus::SizeLimited
            } else {
                ContentIndexStatus::Full
            },
        }
    }

    // -- links / tags ---------------------------------------------------------

    pub async fn outgoing(&self, vault: i64, src: &str) -> Result<Vec<OutgoingLink>> {
        let rows = sqlx::query(
            "SELECT raw_target, dst_path, kind, anchor, alias FROM vault_links \
             WHERE vault_id = ? AND src_path = ? ORDER BY pos",
        )
        .bind(vault)
        .bind(src)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("vault.outgoing"))?;
        Ok(rows
            .iter()
            .map(|r| OutgoingLink {
                raw_target: r.get("raw_target"),
                dst_path: r.get("dst_path"),
                kind: r.get("kind"),
                anchor: r.get("anchor"),
                alias: r.get("alias"),
            })
            .collect())
    }

    /// Sources that link TO `path` (backlinks), with the link kind.
    pub async fn backlinks(&self, vault: i64, path: &str) -> Result<Vec<(String, String, String)>> {
        let rows = sqlx::query(
            "SELECT DISTINCT l.src_path, n.title, l.kind FROM vault_links l \
             JOIN vault_notes n ON n.vault_id = l.vault_id AND n.path = l.src_path \
             WHERE l.vault_id = ? AND l.dst_path = ? ORDER BY l.src_path",
        )
        .bind(vault)
        .bind(path)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("vault.backlinks"))?;
        Ok(rows
            .iter()
            .map(|r| (r.get("src_path"), r.get("title"), r.get("kind")))
            .collect())
    }

    /// One page of [`Self::backlinks`] plus each source note's indexed content
    /// hash (the backlink-context cache key) and the total row count. A hub
    /// note in a 10k-note vault has thousands of sources; only `limit` rows
    /// are read and sent (the count is one indexed aggregate).
    pub async fn backlinks_hashed_page(
        &self,
        vault: i64,
        path: &str,
        offset: usize,
        limit: usize,
    ) -> Result<(Vec<(String, String, String, String)>, u64)> {
        let total: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM (SELECT DISTINCT l.src_path, l.kind FROM vault_links l \
             JOIN vault_notes n ON n.vault_id = l.vault_id AND n.path = l.src_path \
             WHERE l.vault_id = ? AND l.dst_path = ?)",
        )
        .bind(vault)
        .bind(path)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("vault.backlinks_count"))?;
        let rows = sqlx::query(
            "SELECT DISTINCT l.src_path, n.title, l.kind, n.hash FROM vault_links l \
             JOIN vault_notes n ON n.vault_id = l.vault_id AND n.path = l.src_path \
             WHERE l.vault_id = ? AND l.dst_path = ? ORDER BY l.src_path, l.kind \
             LIMIT ? OFFSET ?",
        )
        .bind(vault)
        .bind(path)
        .bind(i64::try_from(limit).unwrap_or(i64::MAX))
        .bind(i64::try_from(offset).unwrap_or(i64::MAX))
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("vault.backlinks"))?;
        let rows = rows
            .iter()
            .map(|r| {
                (
                    r.get("src_path"),
                    r.get("title"),
                    r.get("kind"),
                    r.get("hash"),
                )
            })
            .collect();
        Ok((rows, total.max(0) as u64))
    }

    /// Every src_path that has at least one link whose dst is `path`.
    pub async fn linking_sources(&self, vault: i64, path: &str) -> Result<Vec<String>> {
        let rows = sqlx::query(
            "SELECT DISTINCT src_path FROM vault_links WHERE vault_id = ? AND dst_path = ?",
        )
        .bind(vault)
        .bind(path)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("vault.linking_sources"))?;
        Ok(rows.iter().map(|r| r.get("src_path")).collect())
    }

    /// Batched `linking_sources` for folder renames so K moved files don't issue K queries.
    pub async fn linking_sources_batch(&self, vault: i64, paths: &[String]) -> Result<Vec<String>> {
        let mut out = std::collections::HashSet::new();
        for chunk in paths.chunks(400) {
            let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                "SELECT DISTINCT src_path FROM vault_links WHERE vault_id = ",
            );
            qb.push_bind(vault).push(" AND dst_path IN (");
            let mut sep = qb.separated(", ");
            for p in chunk {
                sep.push_bind(p);
            }
            qb.push(")");
            let rows = qb
                .build()
                .fetch_all(&self.pool)
                .await
                .map_err(dberr("vault.linking_sources_batch"))?;
            for r in rows {
                out.insert(r.get::<String, _>("src_path"));
            }
        }
        Ok(out.into_iter().collect())
    }

    /// Link rows whose raw target can capture a newly created note with ASCII
    /// lowercase stem `needle` (F9). Indexed by `idx_vault_links_raw_base_lc`
    /// on the trimmed lower-cased basename (`needle` or `needle.md`, plus
    /// trailing-slash / dot segments normalized by `ResolveIndex`), then
    /// filtered by `instr(lower(raw_target), needle) > 0`.
    pub async fn links_mentioning(
        &self,
        vault: i64,
        needle: &str,
    ) -> Result<Vec<(i64, String, String, Option<String>)>> {
        let needle_md = format!("{needle}.md");
        let rows = sqlx::query(
            "SELECT rowid, src_path, raw_target, dst_path \
             FROM vault_links INDEXED BY idx_vault_links_raw_base_lc \
             WHERE vault_id = ? \
               AND substr(lower(trim(raw_target)), \
                          length(rtrim(lower(trim(raw_target)), \
                                       replace(lower(trim(raw_target)), '/', ''))) + 1) \
                   IN (?, ?, '', '.', '..') \
               AND instr(lower(raw_target), ?) > 0",
        )
        .bind(vault)
        .bind(needle)
        .bind(&needle_md)
        .bind(needle)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("vault.links_mentioning"))?;
        Ok(rows
            .iter()
            .map(|r| {
                (
                    r.get("rowid"),
                    r.get("src_path"),
                    r.get("raw_target"),
                    r.get("dst_path"),
                )
            })
            .collect())
    }

    /// Every link row `(rowid, src, raw, dst)` — the global re-resolve pass.
    pub async fn all_links_full(
        &self,
        vault: i64,
    ) -> Result<Vec<(i64, String, String, Option<String>)>> {
        #[cfg(test)]
        self.link_reads
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let rows = sqlx::query(
            "SELECT rowid, src_path, raw_target, dst_path FROM vault_links WHERE vault_id = ?",
        )
        .bind(vault)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("vault.all_links_full"))?;
        Ok(rows
            .iter()
            .map(|r| {
                (
                    r.get("rowid"),
                    r.get("src_path"),
                    r.get("raw_target"),
                    r.get("dst_path"),
                )
            })
            .collect())
    }

    pub async fn tag_counts(&self, vault: i64) -> Result<Vec<TagCount>> {
        let rows = sqlx::query(
            "SELECT tag, COUNT(*) AS c FROM vault_tags WHERE vault_id = ? \
             GROUP BY tag ORDER BY c DESC, tag",
        )
        .bind(vault)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("vault.tags"))?;
        Ok(rows
            .iter()
            .map(|r| TagCount {
                tag: r.get("tag"),
                count: r.get("c"),
            })
            .collect())
    }

    // -- listing / switcher / graph -------------------------------------------

    /// `(path, title, okf_type, reserved)` of every note (switcher + graph + tree).
    pub async fn all_notes(
        &self,
        vault: i64,
    ) -> Result<Vec<(String, String, Option<String>, bool)>> {
        #[cfg(test)]
        self.all_reads
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let rows = sqlx::query(
            "SELECT path, title, okf_type, reserved FROM vault_notes WHERE vault_id = ? ORDER BY path",
        )
        .bind(vault)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("vault.all_notes"))?;
        Ok(rows
            .iter()
            .map(|r| {
                (
                    r.get("path"),
                    r.get("title"),
                    r.get("okf_type"),
                    r.get::<i64, _>("reserved") != 0,
                )
            })
            .collect())
    }

    pub async fn all_file_paths(&self, vault: i64) -> Result<Vec<String>> {
        #[cfg(test)]
        self.all_reads
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let rows = sqlx::query("SELECT path FROM vault_files WHERE vault_id = ?")
            .bind(vault)
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("vault.all_files"))?;
        Ok(rows.iter().map(|r| r.get("path")).collect())
    }

    /// `(src, dst)` resolved links + optional `(src, raw_target)` ghost links in
    /// ONE covering-index query (`idx_vault_links_graph`), dropping the unused
    /// `kind` column so graph assembly touches a single index scan.
    #[allow(clippy::type_complexity)]
    pub async fn all_graph_links(
        &self,
        vault: i64,
        include_ghosts: bool,
    ) -> Result<(Vec<(String, String)>, Vec<(String, String)>)> {
        if include_ghosts {
            let rows = sqlx::query(
                "SELECT src_path, dst_path, raw_target FROM vault_links WHERE vault_id = ?",
            )
            .bind(vault)
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("vault.all_graph_links"))?;
            let mut edges = Vec::with_capacity(rows.len());
            let mut ghosts = Vec::new();
            for r in &rows {
                let src: String = r.get("src_path");
                let dst: Option<String> = r.get("dst_path");
                if let Some(d) = dst {
                    edges.push((src, d));
                } else {
                    ghosts.push((src, r.get("raw_target")));
                }
            }
            Ok((edges, ghosts))
        } else {
            let rows = sqlx::query(
                "SELECT src_path, dst_path FROM vault_links \
                 WHERE vault_id = ? AND dst_path IS NOT NULL",
            )
            .bind(vault)
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("vault.all_graph_links"))?;
            let edges = rows
                .iter()
                .map(|r| (r.get("src_path"), r.get("dst_path")))
                .collect();
            Ok((edges, Vec::new()))
        }
    }

    /// Unresolved `(src_path, raw_target)` links emitted by any of `paths`.
    pub async fn ghost_links_for_sources(
        &self,
        vault: i64,
        paths: &[String],
    ) -> Result<Vec<(String, String)>> {
        let mut out = Vec::new();
        for chunk in paths.chunks(IN_CHUNK) {
            let sql = format!(
                "SELECT src_path, raw_target FROM vault_links \
                 WHERE vault_id = ? AND src_path IN ({}) AND dst_path IS NULL",
                placeholders(chunk.len())
            );
            let mut q = sqlx::query(sqlx::AssertSqlSafe(sql.as_str())).bind(vault);
            for p in chunk {
                q = q.bind(p);
            }
            for r in q
                .fetch_all(&self.pool)
                .await
                .map_err(dberr("vault.ghost_links_for_sources"))?
            {
                out.push((r.get("src_path"), r.get("raw_target")));
            }
        }
        Ok(out)
    }

    /// Unresolved `(src_path, raw_target)` links whose normalized ghost key
    /// (`lower(trim(raw_target))`) is in `keys`.
    pub async fn ghost_sources_for_keys(
        &self,
        vault: i64,
        keys: &[String],
    ) -> Result<Vec<(String, String)>> {
        let mut out = Vec::new();
        for chunk in keys.chunks(IN_CHUNK) {
            let sql = format!(
                "SELECT src_path, raw_target FROM vault_links \
                 WHERE vault_id = ? AND dst_path IS NULL \
                   AND lower(trim(raw_target)) IN ({})",
                placeholders(chunk.len())
            );
            let mut q = sqlx::query(sqlx::AssertSqlSafe(sql.as_str())).bind(vault);
            for k in chunk {
                q = q.bind(k);
            }
            for r in q
                .fetch_all(&self.pool)
                .await
                .map_err(dberr("vault.ghost_sources_for_keys"))?
            {
                out.push((r.get("src_path"), r.get("raw_target")));
            }
        }
        Ok(out)
    }

    /// `(path, tag)` pairs for every note carrying any of `tags`.
    pub async fn tag_notes_for(
        &self,
        vault: i64,
        tags: &[String],
    ) -> Result<Vec<(String, String)>> {
        let mut out = Vec::new();
        for chunk in tags.chunks(IN_CHUNK) {
            let sql = format!(
                "SELECT path, tag FROM vault_tags WHERE vault_id = ? AND tag IN ({})",
                placeholders(chunk.len())
            );
            let mut q = sqlx::query(sqlx::AssertSqlSafe(sql.as_str())).bind(vault);
            for t in chunk {
                q = q.bind(t);
            }
            for r in q
                .fetch_all(&self.pool)
                .await
                .map_err(dberr("vault.tag_notes_for"))?
            {
                out.push((r.get("path"), r.get("tag")));
            }
        }
        Ok(out)
    }

    /// `(src, dst, kind)` of every RESOLVED link.
    pub async fn all_edges(&self, vault: i64) -> Result<Vec<(String, String, String)>> {
        let rows = sqlx::query(
            "SELECT src_path, dst_path, kind FROM vault_links \
             WHERE vault_id = ? AND dst_path IS NOT NULL",
        )
        .bind(vault)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("vault.all_edges"))?;
        Ok(rows
            .iter()
            .map(|r| (r.get("src_path"), r.get("dst_path"), r.get("kind")))
            .collect())
    }

    /// Unresolved raw targets grouped: `(src, raw_target)`.
    pub async fn all_ghost_edges(&self, vault: i64) -> Result<Vec<(String, String)>> {
        let rows = sqlx::query(
            "SELECT src_path, raw_target FROM vault_links \
             WHERE vault_id = ? AND dst_path IS NULL",
        )
        .bind(vault)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("vault.ghost_edges"))?;
        Ok(rows
            .iter()
            .map(|r| (r.get("src_path"), r.get("raw_target")))
            .collect())
    }

    /// `(path → [tags])` for the graph's tag nodes.
    pub async fn all_note_tags(&self, vault: i64) -> Result<Vec<(String, String)>> {
        let rows = sqlx::query("SELECT path, tag FROM vault_tags WHERE vault_id = ?")
            .bind(vault)
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("vault.note_tags"))?;
        Ok(rows.iter().map(|r| (r.get("path"), r.get("tag"))).collect())
    }

    /// `path → (title, okf_type, reserved)` for the given paths; a path with
    /// no note row maps to `None` (a file or a stale target). Indexed lookups
    /// only, chunked under SQLite's bind-parameter limit.
    pub async fn notes_meta_for(
        &self,
        vault: i64,
        paths: &[String],
    ) -> Result<Vec<(String, Option<(String, Option<String>, bool)>)>> {
        let mut found: std::collections::HashMap<String, (String, Option<String>, bool)> =
            Default::default();
        for chunk in paths.chunks(IN_CHUNK) {
            let sql = format!(
                "SELECT path, title, okf_type, reserved FROM vault_notes \
                 WHERE vault_id = ? AND path IN ({})",
                placeholders(chunk.len())
            );
            let mut q = sqlx::query(sqlx::AssertSqlSafe(sql.as_str())).bind(vault);
            for p in chunk {
                q = q.bind(p);
            }
            for r in q
                .fetch_all(&self.pool)
                .await
                .map_err(dberr("vault.notes_meta_for"))?
            {
                found.insert(
                    r.get("path"),
                    (
                        r.get("title"),
                        r.get("okf_type"),
                        r.get::<i64, _>("reserved") != 0,
                    ),
                );
            }
        }
        Ok(paths.iter().map(|p| (p.clone(), found.remove(p))).collect())
    }

    /// Resolved `(src, dst)` links touching any of `paths` in either
    /// direction — one local-graph BFS hop over `idx_vault_links_graph`/`_dst`.
    pub async fn link_neighbors(
        &self,
        vault: i64,
        paths: &[String],
    ) -> Result<Vec<(String, String)>> {
        let mut out = Vec::new();
        for chunk in paths.chunks(IN_CHUNK) {
            let ph = placeholders(chunk.len());
            let sql = format!(
                "SELECT src_path, dst_path FROM vault_links \
                 WHERE vault_id = ? AND src_path IN ({ph}) AND dst_path IS NOT NULL \
                 UNION ALL \
                 SELECT src_path, dst_path FROM vault_links \
                 WHERE vault_id = ? AND dst_path IN ({ph})"
            );
            let mut q = sqlx::query(sqlx::AssertSqlSafe(sql.as_str())).bind(vault);
            for p in chunk {
                q = q.bind(p);
            }
            q = q.bind(vault);
            for p in chunk {
                q = q.bind(p);
            }
            for r in q
                .fetch_all(&self.pool)
                .await
                .map_err(dberr("vault.link_neighbors"))?
            {
                out.push((r.get("src_path"), r.get("dst_path")));
            }
        }
        Ok(out)
    }

    /// `path → [tags]` for the given notes (indexed by `idx_vault_tags_vault_path_tag`).
    pub async fn note_tags_for(
        &self,
        vault: i64,
        paths: &[String],
    ) -> Result<std::collections::HashMap<String, Vec<String>>> {
        let mut out: std::collections::HashMap<String, Vec<String>> = Default::default();
        for chunk in paths.chunks(IN_CHUNK) {
            let sql = format!(
                "SELECT path, tag FROM vault_tags WHERE vault_id = ? AND path IN ({})",
                placeholders(chunk.len())
            );
            let mut q = sqlx::query(sqlx::AssertSqlSafe(sql.as_str())).bind(vault);
            for p in chunk {
                q = q.bind(p);
            }
            for r in q
                .fetch_all(&self.pool)
                .await
                .map_err(dberr("vault.note_tags_for"))?
            {
                out.entry(r.get("path")).or_default().push(r.get("tag"));
            }
        }
        Ok(out)
    }

    /// Search with the `tag:` / `path:` / `type:` filters applied IN SQL, before
    /// the LIMIT — a filtered match ranked below the first page is still found,
    /// and no whole-table read happens per search. Returns
    /// `(path, title, snippet, score, reserved)`.
    pub(crate) async fn search_filtered(
        &self,
        vault: i64,
        mode: SearchMode<'_>,
        f: &SearchFilters<'_>,
        limit: i64,
    ) -> Result<Vec<(String, String, String, f32, bool)>> {
        self.search_filtered_paged(vault, mode, f, limit, 0).await
    }

    pub(crate) async fn search_filtered_paged(
        &self,
        vault: i64,
        mode: SearchMode<'_>,
        f: &SearchFilters<'_>,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<(String, String, String, f32, bool)>> {
        let path_upper = f.path_prefix.and_then(prefix_upper_bound);
        let mut filter_sql = String::new();
        if f.path_prefix.is_some() {
            if path_upper.is_some() {
                filter_sql.push_str(" AND n.path >= ? AND n.path < ?");
            } else {
                filter_sql.push_str(" AND n.path >= ?");
            }
        }
        if f.okf_type.is_some() {
            filter_sql.push_str(" AND n.okf_type = ? COLLATE NOCASE");
        }
        if f.tag.is_some() {
            // Half-open range `>= '{tag}/' AND < '{tag}0'` ('/' = 0x2F, '0' = 0x30)
            // matches nested tags while keeping the (vault_id, path)/(vault_id, tag) B-tree usable.
            filter_sql.push_str(
                " AND EXISTS (SELECT 1 FROM vault_tags t WHERE t.vault_id = n.vault_id \
                 AND t.path = n.path AND (t.tag = ? OR (t.tag >= ? AND t.tag < ?)))",
            );
        }
        if let Some(status) = f.okf_status {
            if status.is_empty() {
                filter_sql.push_str(
                    " AND lower(COALESCE(json_extract(n.frontmatter_json, '$.status'), '')) = ''",
                );
            } else {
                // Matches `idx_vault_notes_fm_status` partial expression index.
                filter_sql.push_str(
                    " AND json_extract(n.frontmatter_json, '$.status') IS NOT NULL \
                     AND json_extract(n.frontmatter_json, '$.status') != '' \
                     AND lower(json_extract(n.frontmatter_json, '$.status')) = lower(?)",
                );
            }
        }
        if let Some(stale) = f.stale {
            // Deterministic superset predicate matching `idx_vault_notes_stale_flag`.
            const STALE_CANDIDATE_EXPR: &str = "(\
                lower(COALESCE(json_extract(n.frontmatter_json, '$.status'), '')) = 'stale' \
                OR lower(CAST(COALESCE(json_extract(n.frontmatter_json, '$.stale'), '') AS TEXT)) IN ('1', 'true') \
                OR (json_extract(n.frontmatter_json, '$.review_at') IS NOT NULL \
                    AND trim(CAST(json_extract(n.frontmatter_json, '$.review_at') AS TEXT)) != '')\
            )";
            const STALE_EXPR: &str = "(\
                lower(COALESCE(json_extract(n.frontmatter_json, '$.status'), '')) = 'stale' \
                OR lower(CAST(COALESCE(json_extract(n.frontmatter_json, '$.stale'), '') AS TEXT)) IN ('1', 'true') \
                OR (json_extract(n.frontmatter_json, '$.review_at') IS NOT NULL \
                    AND trim(CAST(json_extract(n.frontmatter_json, '$.review_at') AS TEXT)) != '' \
                    AND CAST(json_extract(n.frontmatter_json, '$.review_at') AS TEXT) < date('now'))\
            )";
            if stale {
                filter_sql.push_str(" AND ");
                filter_sql.push_str(STALE_CANDIDATE_EXPR);
                filter_sql.push_str(" AND ");
                filter_sql.push_str(STALE_EXPR);
            } else {
                filter_sql.push_str(" AND NOT ");
                filter_sql.push_str(STALE_EXPR);
            }
        }
        if let Some(orphan) = f.orphan {
            if orphan {
                filter_sql.push_str(
                    " AND NOT EXISTS (SELECT 1 FROM vault_links l WHERE l.vault_id = n.vault_id \
                     AND l.dst_path = n.path AND l.src_path != n.path)",
                );
            } else {
                filter_sql.push_str(
                    " AND EXISTS (SELECT 1 FROM vault_links l WHERE l.vault_id = n.vault_id \
                     AND l.dst_path = n.path AND l.src_path != n.path)",
                );
            }
        }
        let links_to_params = f.links_to.map(|lt| {
            let target_lc = lt.trim_start_matches('/').to_lowercase();
            let stem_lc = target_lc
                .strip_suffix(".md")
                .map(str::to_string)
                .unwrap_or_else(|| target_lc.clone());
            let has_md = stem_lc != target_lc;
            let has_slash = target_lc.contains('/');
            (target_lc, stem_lc, has_md, has_slash)
        });
        if let Some((target_lc, _, has_md, has_slash)) = &links_to_params {
            const DST_BASE_EXPR: &str = "substr(lower(l.dst_path), \
                length(rtrim(lower(l.dst_path), replace(lower(l.dst_path), '/', ''))) + 1)";
            const RAW_BASE_EXPR: &str = "substr(lower(trim(l.raw_target)), \
                length(rtrim(lower(trim(l.raw_target)), replace(lower(trim(l.raw_target)), '/', ''))) + 1)";
            if target_lc.is_empty() {
                // Degenerate `links-to:/`: preserves legacy COALESCE(dst_path, '') = '' semantics.
                filter_sql.push_str(
                    " AND EXISTS (SELECT 1 FROM vault_links l WHERE l.vault_id = n.vault_id \
                     AND l.src_path = n.path AND (\
                        lower(COALESCE(l.dst_path, '')) IN ('', '.md') \
                        OR lower(l.raw_target) = '' \
                        OR lower(COALESCE(l.dst_path, '')) LIKE '%/' \
                        OR lower(COALESCE(l.dst_path, '')) LIKE '%/.md'\
                     ))",
                );
            } else if *has_md {
                if *has_slash {
                    filter_sql.push_str(&format!(
                        " AND n.path IN (\
                            SELECT l.src_path FROM vault_links l INDEXED BY idx_vault_links_dst_base_lc \
                            WHERE l.vault_id = ? AND l.dst_path IS NOT NULL \
                              AND {DST_BASE_EXPR} = ? \
                              AND (lower(l.dst_path) = ? OR lower(l.dst_path) LIKE ? ESCAPE '\\') \
                            UNION ALL \
                            SELECT l.src_path FROM vault_links l INDEXED BY idx_vault_links_raw_base_lc \
                            WHERE l.vault_id = ? \
                              AND {RAW_BASE_EXPR} IN (?, ?) \
                              AND lower(l.raw_target) IN (?, ?)\
                        )"
                    ));
                } else {
                    filter_sql.push_str(&format!(
                        " AND n.path IN (\
                            SELECT l.src_path FROM vault_links l INDEXED BY idx_vault_links_dst_base_lc \
                            WHERE l.vault_id = ? AND l.dst_path IS NOT NULL \
                              AND {DST_BASE_EXPR} = ? \
                            UNION ALL \
                            SELECT l.src_path FROM vault_links l INDEXED BY idx_vault_links_raw_base_lc \
                            WHERE l.vault_id = ? \
                              AND {RAW_BASE_EXPR} IN (?, ?) \
                              AND lower(l.raw_target) IN (?, ?)\
                        )"
                    ));
                }
            } else if *has_slash {
                filter_sql.push_str(&format!(
                    " AND n.path IN (\
                        SELECT l.src_path FROM vault_links l INDEXED BY idx_vault_links_dst_base_lc \
                        WHERE l.vault_id = ? AND l.dst_path IS NOT NULL \
                          AND {DST_BASE_EXPR} IN (?, ?) \
                          AND (lower(l.dst_path) IN (?, ?) \
                               OR lower(l.dst_path) LIKE ? ESCAPE '\\' \
                               OR lower(l.dst_path) LIKE ? ESCAPE '\\') \
                        UNION ALL \
                        SELECT l.src_path FROM vault_links l INDEXED BY idx_vault_links_raw_base_lc \
                        WHERE l.vault_id = ? \
                          AND {RAW_BASE_EXPR} = ? \
                          AND lower(l.raw_target) = ?\
                    )"
                ));
            } else {
                filter_sql.push_str(&format!(
                    " AND n.path IN (\
                        SELECT l.src_path FROM vault_links l INDEXED BY idx_vault_links_dst_base_lc \
                        WHERE l.vault_id = ? AND l.dst_path IS NOT NULL \
                          AND {DST_BASE_EXPR} IN (?, ?) \
                        UNION ALL \
                        SELECT l.src_path FROM vault_links l INDEXED BY idx_vault_links_raw_base_lc \
                        WHERE l.vault_id = ? \
                          AND {RAW_BASE_EXPR} = ? \
                          AND lower(l.raw_target) = ?\
                    )"
                ));
            }
        }
        let run_once = |active_slot: FtsSlot| -> String {
            let fts_tbl = active_slot.fts_table();
            let docs_tbl = active_slot.docs_table();
            match mode {
                // Contentless index: no stored body, so the snippet is computed
                // afterwards for this page only (`search_index::fill_snippets`).
                // CROSS JOIN pins the MATCH as the outer loop (never one MATCH
                // per doc row of the vault). Active slot switches atomically
                // during blue/green rebuilds so active searches are never disrupted.
                SearchMode::Fts(_) => format!(
                    "SELECT n.path AS path, n.title AS title, n.reserved AS reserved, \
                     '' AS snip, bm25({fts_tbl}) AS rank FROM {fts_tbl} \
                     CROSS JOIN {docs_tbl} d ON d.rid = {fts_tbl}.rowid \
                     CROSS JOIN vault_notes n ON n.vault_id = ? AND n.path = d.path \
                     WHERE d.vault_id = ? AND {fts_tbl} MATCH ?{filter_sql} \
                     ORDER BY rank LIMIT ? OFFSET ?"
                ),
                SearchMode::Like(_) => format!(
                    "SELECT n.path AS path, n.title AS title, n.reserved AS reserved, \
                     n.title AS snip, -0.1 AS rank FROM vault_notes n WHERE n.vault_id = ? AND \
                     (n.title LIKE ? ESCAPE '\\' OR n.path LIKE ? ESCAPE '\\' OR n.description LIKE ? ESCAPE '\\')\
                     {filter_sql} ORDER BY n.path LIMIT ? OFFSET ?"
                ),
                SearchMode::FilterOnly => format!(
                    "SELECT n.path AS path, n.title AS title, n.reserved AS reserved, \
                     n.title AS snip, 0.0 AS rank FROM vault_notes n WHERE n.vault_id = ?\
                     {filter_sql} ORDER BY n.path LIMIT ? OFFSET ?"
                ),
            }
        };

        let bind_query = |sql: &str| {
            let mut q = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(vault);
            match mode {
                SearchMode::Fts(expr) => q = q.bind(vault).bind(expr.to_string()),
                SearchMode::Like(needle) => {
                    let pat = format!("%{}%", like_escape(needle));
                    q = q.bind(pat.clone()).bind(pat.clone()).bind(pat);
                }
                SearchMode::FilterOnly => {}
            }
            if let Some(pp) = f.path_prefix {
                q = q.bind(pp.to_string());
                if let Some(ref upper) = path_upper {
                    q = q.bind(upper.clone());
                }
            }
            if let Some(ty) = f.okf_type {
                q = q.bind(ty.to_string());
            }
            if let Some(t) = f.tag {
                q = q
                    .bind(t.to_string())
                    .bind(format!("{t}/"))
                    .bind(format!("{t}0"));
            }
            if let Some(status) = f.okf_status {
                if !status.is_empty() {
                    q = q.bind(status.to_string());
                }
            }
            if let Some((ref target_lc, ref stem_lc, has_md, has_slash)) = links_to_params {
                if !target_lc.is_empty() {
                    let base_of = |s: &str| s.rsplit('/').next().unwrap_or(s).to_string();
                    let raw_base_of =
                        |s: &str| s.trim().rsplit('/').next().unwrap_or("").to_string();
                    let dst_base = base_of(target_lc);
                    if has_md {
                        let target_md = format!("{stem_lc}.md");
                        let raw_stem_base = raw_base_of(stem_lc);
                        let raw_md_base = raw_base_of(&target_md);
                        if has_slash {
                            let pat_target = format!("%/{}", like_escape(target_lc));
                            q = q
                                .bind(vault)
                                .bind(dst_base)
                                .bind(target_lc.clone())
                                .bind(pat_target)
                                .bind(vault)
                                .bind(raw_stem_base)
                                .bind(raw_md_base)
                                .bind(stem_lc.clone())
                                .bind(target_md);
                        } else {
                            q = q
                                .bind(vault)
                                .bind(dst_base)
                                .bind(vault)
                                .bind(raw_stem_base)
                                .bind(raw_md_base)
                                .bind(stem_lc.clone())
                                .bind(target_md);
                        }
                    } else {
                        let dst_base_md = format!("{dst_base}.md");
                        let raw_target_base = raw_base_of(target_lc);
                        if has_slash {
                            let esc = like_escape(target_lc);
                            let pat_target = format!("%/{esc}");
                            let pat_md = format!("%/{esc}.md");
                            let target_md = format!("{target_lc}.md");
                            q = q
                                .bind(vault)
                                .bind(dst_base)
                                .bind(dst_base_md)
                                .bind(target_lc.clone())
                                .bind(target_md)
                                .bind(pat_target)
                                .bind(pat_md)
                                .bind(vault)
                                .bind(raw_target_base)
                                .bind(target_lc.clone());
                        } else {
                            q = q
                                .bind(vault)
                                .bind(dst_base)
                                .bind(dst_base_md)
                                .bind(vault)
                                .bind(raw_target_base)
                                .bind(target_lc.clone());
                        }
                    }
                }
            }
            q.bind(limit).bind(offset)
        };

        // For FTS queries, read the active slot & generation AND execute MATCH
        // inside a single SQLite read transaction (consistent WAL snapshot) and
        // retry on generation change if a swap+cleanup raced before MATCH.
        let rows = if matches!(mode, SearchMode::Fts(_)) {
            let mut attempt = 0u8;
            loop {
                attempt += 1;
                let (slot_before, gen_before) = self.fts_active_slot_and_gen(vault).await;
                #[cfg(test)]
                {
                    let pause = self
                        .fts_search_pause
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .take();
                    if let Some((started, resume)) = pause {
                        let _ = started.send(());
                        let _ = resume.await;
                    }
                }
                let mut tx = self
                    .pool
                    .begin()
                    .await
                    .map_err(dberr("vault.search_filtered.tx"))?;
                let (tx_slot, tx_gen) = fts_active_slot_and_gen_conn(&mut tx, vault).await;
                let use_slot = if tx_slot != slot_before || tx_gen != gen_before {
                    tx_slot
                } else {
                    slot_before
                };
                let sql = run_once(use_slot);
                let got = bind_query(&sql)
                    .fetch_all(&mut *tx)
                    .await
                    .map_err(dberr("vault.search_filtered"))?;
                let _ = tx.commit().await;
                let (slot_after, gen_after) = self.fts_active_slot_and_gen(vault).await;
                if (slot_after != use_slot || gen_after != tx_gen) && attempt < 3 {
                    continue;
                }
                break got;
            }
        } else {
            let sql = run_once(FtsSlot::Blue);
            bind_query(&sql)
                .fetch_all(&self.pool)
                .await
                .map_err(dberr("vault.search_filtered"))?
        };
        Ok(rows
            .iter()
            .map(|r| {
                let rank: f64 = r.get("rank");
                (
                    r.get("path"),
                    r.get("title"),
                    r.get("snip"),
                    -rank as f32,
                    r.get::<i64, _>("reserved") != 0,
                )
            })
            .collect())
    }

    // -- FTS -------------------------------------------------------------------

    /// Create the full-text index if the linked SQLite supports FTS5 (see
    /// `search_index.rs` for the layout): a CONTENTLESS `vault_fts2` (token
    /// index only — the v1 `vault_fts` stored a second full copy of every
    /// body, ~78 MB at 10k notes) plus `vault_fts2_docs`, the
    /// `(vault_id, path) ↔ rowid` map every write and search goes through.
    /// A v1 table still present means this database was indexed (or, after
    /// a rollback, last written) by an older build: v2 rows are untrusted,
    /// so both are dropped and the background backfill rebuilds v2 from the
    /// notes on disk.
    pub async fn ensure_fts(&self) -> bool {
        self.try_ensure_fts().await.unwrap_or(false)
    }

    /// Only an unavailable SQLite module is permanent; busy/I/O/schema
    /// initialization failures must be retried by the engine.
    pub(crate) async fn try_ensure_fts(&self) -> std::result::Result<bool, sqlx::Error> {
        #[cfg(test)]
        if self
            .fts_fail_once
            .swap(false, std::sync::atomic::Ordering::Relaxed)
        {
            return Err(sqlx::Error::PoolTimedOut);
        }
        let created = sqlx::query(
            "CREATE VIRTUAL TABLE IF NOT EXISTS vault_fts2 USING fts5(\
             title, body, content='', contentless_delete=1, \
             tokenize='unicode61 remove_diacritics 2')",
        )
        .execute(&self.pool)
        .await;
        if let Err(e) = created {
            if matches!(&e, sqlx::Error::Database(d) if d.message().contains("no such module: fts5"))
            {
                return Ok(false);
            }
            return Err(e);
        }
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS vault_fts2_docs (rid INTEGER PRIMARY KEY, \
             vault_id INTEGER NOT NULL, path TEXT NOT NULL, UNIQUE (vault_id, path))",
        )
        .execute(&self.pool)
        .await?;
        // Blue/green partner slot for zero-downtime atomic index rebuilds (OT-31.03).
        sqlx::query(
            "CREATE VIRTUAL TABLE IF NOT EXISTS vault_fts2_b USING fts5(\
             title, body, content='', contentless_delete=1, \
             tokenize='unicode61 remove_diacritics 2')",
        )
        .execute(&self.pool)
        .await?;
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS vault_fts2_b_docs (rid INTEGER PRIMARY KEY, \
             vault_id INTEGER NOT NULL, path TEXT NOT NULL, UNIQUE (vault_id, path))",
        )
        .execute(&self.pool)
        .await?;
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS vault_fts2_meta (\
             vault_id INTEGER PRIMARY KEY, \
             active_slot INTEGER NOT NULL DEFAULT 0, \
             active_gen INTEGER NOT NULL DEFAULT 1, \
             active_built_at TEXT NOT NULL, \
             stage_slot INTEGER, \
             stage_gen INTEGER, \
             stage_started_at TEXT)",
        )
        .execute(&self.pool)
        .await?;
        self.retire_legacy_fts().await?;
        Ok(true)
    }

    /// Drop the v1 table (and its rowid map) and empty v2 in one transaction.
    /// Nothing is migrated in place: the index is derived, and the backfill
    /// rebuilds it from the files. Rollback-safe: an older build recreates
    /// its own `vault_fts` and re-indexes every note it finds missing.
    async fn retire_legacy_fts(&self) -> std::result::Result<(), sqlx::Error> {
        let legacy: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='vault_fts' AND type='table')",
        )
        .fetch_one(&self.pool)
        .await?;
        if !legacy {
            return Ok(());
        }
        let mut tx = self.pool.begin().await?;
        let notes: i64 = sqlx::query_scalar("SELECT count(*) FROM vault_notes")
            .fetch_one(&mut *tx)
            .await?;
        sqlx::query("INSERT INTO vault_fts2(vault_fts2) VALUES('delete-all')")
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM vault_fts2_docs")
            .execute(&mut *tx)
            .await?;
        sqlx::query("INSERT INTO vault_fts2_b(vault_fts2_b) VALUES('delete-all')")
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM vault_fts2_b_docs")
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM vault_fts2_meta")
            .execute(&mut *tx)
            .await?;
        sqlx::query("DROP TABLE vault_fts")
            .execute(&mut *tx)
            .await?;
        sqlx::query("DROP TABLE IF EXISTS vault_fts_ids")
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        tracing::info!(
            notes,
            "vault search index: retired the v1 table that stored every body twice; \
             the v2 index is rebuilt from the notes in the background"
        );
        Ok(())
    }

    pub(crate) async fn fts_meta(
        &self,
        vault: i64,
    ) -> std::result::Result<Option<FtsMeta>, sqlx::Error> {
        let row = sqlx::query(
            "SELECT active_slot, active_gen, active_built_at, stage_slot, stage_gen \
             FROM vault_fts2_meta WHERE vault_id = ?",
        )
        .bind(vault)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|r| FtsMeta {
            active_slot: FtsSlot::from_i64(r.get("active_slot")),
            active_gen: r.get("active_gen"),
            active_built_at: r.get("active_built_at"),
            stage_slot: r.get::<Option<i64>, _>("stage_slot").map(FtsSlot::from_i64),
            stage_gen: r.get("stage_gen"),
        }))
    }

    pub(crate) async fn fts_active_slot(&self, vault: i64) -> FtsSlot {
        self.fts_active_slot_and_gen(vault).await.0
    }

    pub(crate) async fn fts_active_slot_and_gen(&self, vault: i64) -> (FtsSlot, i64) {
        sqlx::query("SELECT active_slot, active_gen FROM vault_fts2_meta WHERE vault_id = ?")
            .bind(vault)
            .fetch_optional(&self.pool)
            .await
            .ok()
            .flatten()
            .map(|r| (FtsSlot::from_i64(r.get("active_slot")), r.get("active_gen")))
            .unwrap_or((FtsSlot::Blue, 0))
    }

    /// Record that `slot` is the complete active index for `vault`.
    pub(crate) async fn fts_mark_active_complete(
        &self,
        vault: i64,
        slot: FtsSlot,
    ) -> std::result::Result<FtsMeta, sqlx::Error> {
        let built_at = now();
        sqlx::query(
            "INSERT INTO vault_fts2_meta \
             (vault_id, active_slot, active_gen, active_built_at, stage_slot, stage_gen, stage_started_at) \
             VALUES (?, ?, 1, ?, NULL, NULL, NULL) \
             ON CONFLICT(vault_id) DO UPDATE SET \
             active_slot = excluded.active_slot, \
             active_built_at = excluded.active_built_at, \
             stage_slot = NULL, stage_gen = NULL, stage_started_at = NULL",
        )
        .bind(vault)
        .bind(slot.as_i64())
        .bind(&built_at)
        .execute(&self.pool)
        .await?;
        self.fts_meta(vault).await?.ok_or(sqlx::Error::RowNotFound)
    }

    /// Start a blue/green rebuild into the inactive slot, keeping the active
    /// slot completely intact and serving active searches with its recorded age.
    pub(crate) async fn fts_begin_stage_rebuild(
        &self,
        vault: i64,
    ) -> std::result::Result<(FtsMeta, FtsSlot, i64), sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let existing = sqlx::query(
            "SELECT active_slot, active_gen, active_built_at, stage_gen \
             FROM vault_fts2_meta WHERE vault_id = ?",
        )
        .bind(vault)
        .fetch_optional(&mut *tx)
        .await?;
        let (active_slot, active_gen, active_built_at, prev_stage_gen) = match existing {
            Some(r) => (
                FtsSlot::from_i64(r.get("active_slot")),
                r.get::<i64, _>("active_gen"),
                r.get::<String, _>("active_built_at"),
                r.get::<Option<i64>, _>("stage_gen"),
            ),
            None => {
                let ts = now();
                sqlx::query(
                    "INSERT INTO vault_fts2_meta (vault_id, active_slot, active_gen, active_built_at) \
                     VALUES (?, 0, 1, ?)",
                )
                .bind(vault)
                .bind(&ts)
                .execute(&mut *tx)
                .await?;
                (FtsSlot::Blue, 1, ts, None)
            }
        };
        let stage_slot = active_slot.other();
        let stage_gen = active_gen.max(prev_stage_gen.unwrap_or(0)) + 1;
        let started_at = now();
        fts_clear_slot_conn(&mut tx, stage_slot, vault).await?;
        sqlx::query(
            "UPDATE vault_fts2_meta SET stage_slot = ?, stage_gen = ?, stage_started_at = ? \
             WHERE vault_id = ?",
        )
        .bind(stage_slot.as_i64())
        .bind(stage_gen)
        .bind(&started_at)
        .bind(vault)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        let meta = FtsMeta {
            active_slot,
            active_gen,
            active_built_at,
            stage_slot: Some(stage_slot),
            stage_gen: Some(stage_gen),
        };
        Ok((meta, stage_slot, stage_gen))
    }

    /// Atomically swap the completed staging slot to become the active slot.
    /// Returns the retired slot so the caller can clean it up out-of-band.
    pub(crate) async fn fts_commit_stage_swap(
        &self,
        vault: i64,
        expected_stage_slot: FtsSlot,
        expected_stage_gen: i64,
    ) -> std::result::Result<Option<FtsSlot>, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            "SELECT active_slot, stage_slot, stage_gen FROM vault_fts2_meta WHERE vault_id = ?",
        )
        .bind(vault)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(row) = row else {
            tx.commit().await?;
            return Ok(None);
        };
        let old_active = FtsSlot::from_i64(row.get("active_slot"));
        let cur_stage_slot = row
            .get::<Option<i64>, _>("stage_slot")
            .map(FtsSlot::from_i64);
        let cur_stage_gen: Option<i64> = row.get("stage_gen");
        if cur_stage_slot != Some(expected_stage_slot) || cur_stage_gen != Some(expected_stage_gen)
        {
            tx.commit().await?;
            return Ok(None);
        }
        // Confirm complete staging coverage inside the swap transaction: if any
        // FTS-eligible note is missing from the staging slot (e.g. due to a
        // transient read failure), refuse the swap and keep the complete
        // serving slot active while unreadable notes await retry (OT-31.03).
        let stage_docs = expected_stage_slot.docs_table();
        let missing_sql = format!(
            "SELECT COUNT(*) FROM vault_notes n \
             WHERE n.vault_id = ? AND n.size <= ? \
               AND NOT EXISTS (\
                 SELECT 1 FROM {stage_docs} d \
                 WHERE d.vault_id = n.vault_id AND d.path = n.path\
               )"
        );
        let missing_in_stage: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(missing_sql.as_str()))
            .bind(vault)
            .bind(crate::scan::MAX_FTS_BYTES as i64)
            .fetch_one(&mut *tx)
            .await?;
        if missing_in_stage > 0 {
            tx.commit().await?;
            return Ok(None);
        }
        let built_at = now();
        sqlx::query(
            "UPDATE vault_fts2_meta \
             SET active_slot = ?, active_gen = ?, active_built_at = ?, \
                 stage_slot = NULL, stage_gen = NULL, stage_started_at = NULL \
             WHERE vault_id = ?",
        )
        .bind(expected_stage_slot.as_i64())
        .bind(expected_stage_gen)
        .bind(&built_at)
        .bind(vault)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some(old_active))
    }

    /// Clear only one slot for one vault (used for staging reset or post-swap cleanup).
    pub(crate) async fn fts_clear_slot(
        &self,
        vault: i64,
        slot: FtsSlot,
    ) -> std::result::Result<(), sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        fts_clear_slot_conn(&mut tx, slot, vault).await?;
        tx.commit().await
    }

    pub async fn fts_index(&self, vault: i64, path: &str, title: &str, body: &str) {
        let Ok(mut tx) = self.pool.begin().await else {
            return;
        };
        if fts_put_conn(&mut tx, vault, path, title, body)
            .await
            .is_ok()
        {
            let _ = tx.commit().await;
        }
    }

    pub async fn fts_remove(&self, vault: i64, path: &str) {
        let Ok(mut tx) = self.pool.begin().await else {
            return;
        };
        if fts_del_conn(&mut tx, vault, path).await.is_ok() {
            let _ = tx.commit().await;
        }
    }

    /// Notes for OKF code-change impact tracing: keyset-paginated batch carrying
    /// `path`, `title`, `okf_type`, `frontmatter_json`, and `reserved`.
    pub async fn okf_claim_rows_batch(
        &self,
        vault: i64,
        after_path: &str,
        limit: i64,
    ) -> Result<Vec<OkfClaimRow>> {
        let rows = sqlx::query(
            "SELECT path, title, okf_type, frontmatter_json, reserved \
             FROM vault_notes \
             WHERE vault_id = ? AND path > ? ORDER BY path LIMIT ?",
        )
        .bind(vault)
        .bind(after_path)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("vault.okf_claim_rows_batch"))?;
        Ok(rows
            .iter()
            .map(|r| OkfClaimRow {
                path: r.get("path"),
                title: r.get("title"),
                okf_type: r.get("okf_type"),
                frontmatter_json: r.get("frontmatter_json"),
                reserved: r.get::<i64, _>("reserved") != 0,
            })
            .collect())
    }

    /// Notes for OKF validation: bounded keyset page so large vaults don't
    /// materialize every frontmatter and heading JSON blob in memory at once.
    pub async fn okf_rows_batch(
        &self,
        vault: i64,
        after_path: &str,
        limit: i64,
    ) -> Result<Vec<OkfNoteRow>> {
        let rows = sqlx::query(
            "SELECT path, okf_type, frontmatter_json, headings_json, reserved, \
             has_frontmatter, parse_error FROM vault_notes \
             WHERE vault_id = ? AND path > ? ORDER BY path LIMIT ?",
        )
        .bind(vault)
        .bind(after_path)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("vault.okf_rows_batch"))?;
        Ok(rows
            .iter()
            .map(|r| OkfNoteRow {
                path: r.get("path"),
                okf_type: r.get("okf_type"),
                frontmatter_json: r.get("frontmatter_json"),
                headings_json: r.get("headings_json"),
                reserved: r.get::<i64, _>("reserved") != 0,
                has_frontmatter: r.get::<i64, _>("has_frontmatter") != 0,
                parse_error: r.get::<i64, _>("parse_error") != 0,
            })
            .collect())
    }

    /// Notes for OKF validation: everything the DB knows, one pass.
    #[allow(dead_code)]
    pub async fn okf_rows(&self, vault: i64) -> Result<Vec<OkfNoteRow>> {
        let rows = sqlx::query(
            "SELECT path, okf_type, frontmatter_json, headings_json, reserved, \
             has_frontmatter, parse_error FROM vault_notes WHERE vault_id = ? ORDER BY path",
        )
        .bind(vault)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("vault.okf_rows"))?;
        Ok(rows
            .iter()
            .map(|r| OkfNoteRow {
                path: r.get("path"),
                okf_type: r.get("okf_type"),
                frontmatter_json: r.get("frontmatter_json"),
                headings_json: r.get("headings_json"),
                reserved: r.get::<i64, _>("reserved") != 0,
                has_frontmatter: r.get::<i64, _>("has_frontmatter") != 0,
                parse_error: r.get::<i64, _>("parse_error") != 0,
            })
            .collect())
    }

    /// All non-reserved `(path, title, description)` rows ordered by path for
    /// single-pass O(N+D) `index.md` generation (replaces N+1 `dir_notes`).
    pub async fn all_concept_notes(
        &self,
        vault: i64,
    ) -> Result<Vec<(String, String, Option<String>)>> {
        let rows = sqlx::query(
            "SELECT path, title, description FROM vault_notes \
             WHERE vault_id = ? AND reserved = 0 ORDER BY path",
        )
        .bind(vault)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("vault.all_concept_notes"))?;
        Ok(rows
            .iter()
            .map(|r| (r.get("path"), r.get("title"), r.get("description")))
            .collect())
    }

    /// `(path, title, description)` for index.md generation, one directory.
    pub async fn dir_notes(
        &self,
        vault: i64,
        dir: &str,
    ) -> Result<Vec<(String, String, Option<String>)>> {
        let (pat, depth_from) = if dir.is_empty() {
            ("%".to_string(), 0usize)
        } else {
            (format!("{}/%", like_escape(dir)), dir.len() + 1)
        };
        let rows = sqlx::query(
            "SELECT path, title, description FROM vault_notes \
             WHERE vault_id = ? AND path LIKE ? ESCAPE '\\' AND reserved = 0 ORDER BY path",
        )
        .bind(vault)
        .bind(&pat)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("vault.dir_notes"))?;
        Ok(rows
            .iter()
            .filter(|r| {
                let p: String = r.get("path");
                !p[depth_from..].contains('/')
            })
            .map(|r| (r.get("path"), r.get("title"), r.get("description")))
            .collect())
    }

    /// Ensure the derived note-readership table exists (OT-31.06). Stored as a
    /// self-initializing table so older builds roll back safely.
    async fn ensure_read_stats_table(&self) -> Result<()> {
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS vault_note_reads (\
             id INTEGER PRIMARY KEY AUTOINCREMENT, \
             vault_id INTEGER NOT NULL, \
             path TEXT NOT NULL, \
             read_at TEXT NOT NULL)",
        )
        .execute(&self.pool)
        .await
        .map_err(dberr("vault.reads.table"))?;
        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_vault_note_reads_vp \
             ON vault_note_reads (vault_id, path, read_at)",
        )
        .execute(&self.pool)
        .await
        .map_err(dberr("vault.reads.index"))?;
        Ok(())
    }

    /// Record a readership event for `path` inside `vault` (OT-31.06).
    pub async fn record_note_read(&self, vault: i64, path: &str, at: Option<&str>) -> Result<()> {
        self.ensure_read_stats_table().await?;
        let ts = at.map(str::to_string).unwrap_or_else(now);
        sqlx::query("INSERT INTO vault_note_reads (vault_id, path, read_at) VALUES (?, ?, ?)")
            .bind(vault)
            .bind(path)
            .bind(ts)
            .execute(&self.pool)
            .await
            .map_err(dberr("vault.reads.insert"))?;
        Ok(())
    }

    /// Return `(total_reads, recent_reads, last_read_at)` per note path.
    pub async fn note_read_stats(
        &self,
        vault: i64,
        recent_since: &str,
    ) -> Result<std::collections::HashMap<String, (i64, i64, Option<String>)>> {
        self.ensure_read_stats_table().await?;
        let rows = sqlx::query(
            "SELECT path, \
                    COUNT(*) AS total_reads, \
                    SUM(CASE WHEN read_at >= ? THEN 1 ELSE 0 END) AS recent_reads, \
                    MAX(read_at) AS last_read_at \
             FROM vault_note_reads \
             WHERE vault_id = ? \
             GROUP BY path",
        )
        .bind(recent_since)
        .bind(vault)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("vault.reads.stats"))?;
        let mut out = std::collections::HashMap::with_capacity(rows.len());
        for r in rows {
            out.insert(
                r.get("path"),
                (
                    r.get("total_reads"),
                    r.get::<Option<i64>, _>("recent_reads").unwrap_or(0),
                    r.get("last_read_at"),
                ),
            );
        }
        Ok(out)
    }

    /// Return all notes `(path, title, frontmatter_json, reserved)` in a vault.
    pub async fn all_note_frontmatters(
        &self,
        vault: i64,
    ) -> Result<Vec<(String, String, String, bool)>> {
        let rows = sqlx::query(
            "SELECT path, title, frontmatter_json, reserved \
             FROM vault_notes WHERE vault_id = ? ORDER BY path",
        )
        .bind(vault)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("vault.all_note_frontmatters"))?;
        Ok(rows
            .iter()
            .map(|r| {
                (
                    r.get("path"),
                    r.get("title"),
                    r.get("frontmatter_json"),
                    r.get::<i64, _>("reserved") != 0,
                )
            })
            .collect())
    }

    /// Return all links `(src_path, raw_target, dst_path, kind)` for a vault.
    pub async fn all_links_with_kind(
        &self,
        vault: i64,
    ) -> Result<Vec<(String, String, Option<String>, String)>> {
        let rows = sqlx::query(
            "SELECT src_path, raw_target, dst_path, kind \
             FROM vault_links WHERE vault_id = ? ORDER BY src_path, raw_target",
        )
        .bind(vault)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("vault.all_links_with_kind"))?;
        Ok(rows
            .iter()
            .map(|r| {
                (
                    r.get("src_path"),
                    r.get("raw_target"),
                    r.get("dst_path"),
                    r.get("kind"),
                )
            })
            .collect())
    }

    /// Return non-reserved notes that have zero incoming resolved links (OT-31.06).
    pub async fn orphan_notes(&self, vault: i64) -> Result<Vec<(String, String, String)>> {
        let rows = sqlx::query(
            "SELECT n.path, n.title, n.frontmatter_json \
             FROM vault_notes n \
             WHERE n.vault_id = ? AND n.reserved = 0 \
               AND NOT EXISTS (\
                 SELECT 1 FROM vault_links l \
                 WHERE l.vault_id = n.vault_id AND l.dst_path = n.path AND l.src_path != n.path\
               ) \
             ORDER BY n.path",
        )
        .bind(vault)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("vault.orphan_notes"))?;
        Ok(rows
            .iter()
            .map(|r| (r.get("path"), r.get("title"), r.get("frontmatter_json")))
            .collect())
    }
}

pub struct OkfNoteRow {
    pub path: String,
    pub okf_type: Option<String>,
    pub frontmatter_json: String,
    pub headings_json: String,
    pub reserved: bool,
    pub has_frontmatter: bool,
    pub parse_error: bool,
}

pub struct OkfClaimRow {
    pub path: String,
    pub title: String,
    pub okf_type: Option<String>,
    pub frontmatter_json: String,
    pub reserved: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FtsSlot {
    Blue = 0,
    Green = 1,
}

impl FtsSlot {
    pub(crate) fn from_i64(v: i64) -> Self {
        if v == 1 {
            Self::Green
        } else {
            Self::Blue
        }
    }

    pub(crate) fn as_i64(self) -> i64 {
        match self {
            Self::Blue => 0,
            Self::Green => 1,
        }
    }

    pub(crate) fn other(self) -> Self {
        match self {
            Self::Blue => Self::Green,
            Self::Green => Self::Blue,
        }
    }

    pub(crate) fn fts_table(self) -> &'static str {
        match self {
            Self::Blue => "vault_fts2",
            Self::Green => "vault_fts2_b",
        }
    }

    pub(crate) fn docs_table(self) -> &'static str {
        match self {
            Self::Blue => "vault_fts2_docs",
            Self::Green => "vault_fts2_b_docs",
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct FtsMeta {
    pub active_slot: FtsSlot,
    pub active_gen: i64,
    pub active_built_at: String,
    pub stage_slot: Option<FtsSlot>,
    pub stage_gen: Option<i64>,
}

/// Escape a LIKE pattern for `ESCAPE '\\'` — the one shared helper (backslash
/// first, then `%` and `_`), re-exported so callers here keep their path.
pub use otto_state::like_escape;

async fn fts_slots_for_conn(
    conn: &mut sqlx::SqliteConnection,
    vault: i64,
) -> (FtsSlot, Option<FtsSlot>) {
    let row = sqlx::query("SELECT active_slot, stage_slot FROM vault_fts2_meta WHERE vault_id = ?")
        .bind(vault)
        .fetch_optional(&mut *conn)
        .await
        .ok()
        .flatten();
    match row {
        Some(r) => (
            FtsSlot::from_i64(r.get("active_slot")),
            r.get::<Option<i64>, _>("stage_slot").map(FtsSlot::from_i64),
        ),
        None => (FtsSlot::Blue, None),
    }
}

pub(crate) async fn fts_active_slot_and_gen_conn(
    conn: &mut sqlx::SqliteConnection,
    vault: i64,
) -> (FtsSlot, i64) {
    sqlx::query("SELECT active_slot, active_gen FROM vault_fts2_meta WHERE vault_id = ?")
        .bind(vault)
        .fetch_optional(&mut *conn)
        .await
        .ok()
        .flatten()
        .map(|r| (FtsSlot::from_i64(r.get("active_slot")), r.get("active_gen")))
        .unwrap_or((FtsSlot::Blue, 0))
}

pub(crate) async fn fts_clear_slot_conn(
    conn: &mut sqlx::SqliteConnection,
    slot: FtsSlot,
    vault: i64,
) -> std::result::Result<(), sqlx::Error> {
    let fts_tbl = slot.fts_table();
    let docs_tbl = slot.docs_table();
    let del_fts = format!(
        "DELETE FROM {fts_tbl} WHERE rowid IN (SELECT rid FROM {docs_tbl} WHERE vault_id = ?)"
    );
    let del_docs = format!("DELETE FROM {docs_tbl} WHERE vault_id = ?");
    sqlx::query(sqlx::AssertSqlSafe(del_fts.as_str()))
        .bind(vault)
        .execute(&mut *conn)
        .await?;
    sqlx::query(sqlx::AssertSqlSafe(del_docs.as_str()))
        .bind(vault)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Replace one note's FTS row in an explicit `slot` (`Blue` or `Green`).
pub(crate) async fn fts_put_slot_conn(
    conn: &mut sqlx::SqliteConnection,
    slot: FtsSlot,
    vault: i64,
    path: &str,
    title: &str,
    body: &str,
) -> std::result::Result<(), sqlx::Error> {
    let fts_tbl = slot.fts_table();
    let docs_tbl = slot.docs_table();
    let sel_sql = format!("SELECT rid FROM {docs_tbl} WHERE vault_id = ? AND path = ?");
    let rid: Option<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(sel_sql.as_str()))
        .bind(vault)
        .bind(path)
        .fetch_optional(&mut *conn)
        .await?;
    let rid = match rid {
        Some(rid) => {
            let del_sql = format!("DELETE FROM {fts_tbl} WHERE rowid = ?");
            sqlx::query(sqlx::AssertSqlSafe(del_sql.as_str()))
                .bind(rid)
                .execute(&mut *conn)
                .await?;
            rid
        }
        None => {
            let ins_doc = format!("INSERT INTO {docs_tbl} (vault_id, path) VALUES (?, ?)");
            sqlx::query(sqlx::AssertSqlSafe(ins_doc.as_str()))
                .bind(vault)
                .bind(path)
                .execute(&mut *conn)
                .await?
                .last_insert_rowid()
        }
    };
    let ins_fts = format!("INSERT INTO {fts_tbl} (rowid, title, body) VALUES (?, ?, ?)");
    sqlx::query(sqlx::AssertSqlSafe(ins_fts.as_str()))
        .bind(rid)
        .bind(title)
        .bind(body)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Replace one note's FTS row through the doc map (see
/// [`Store::ensure_fts`]): writes to the vault's active slot and, when a
/// blue/green rebuild is in flight, keeps the staging slot in sync too.
pub(crate) async fn fts_put_conn(
    conn: &mut sqlx::SqliteConnection,
    vault: i64,
    path: &str,
    title: &str,
    body: &str,
) -> std::result::Result<(), sqlx::Error> {
    let (active, stage) = fts_slots_for_conn(conn, vault).await;
    fts_put_slot_conn(conn, active, vault, path, title, body).await?;
    if let Some(stage_slot) = stage.filter(|s| *s != active) {
        let _ = fts_put_slot_conn(conn, stage_slot, vault, path, title, body).await;
    }
    Ok(())
}

async fn fts_del_slot_conn(
    conn: &mut sqlx::SqliteConnection,
    slot: FtsSlot,
    vault: i64,
    path: &str,
) -> std::result::Result<(), sqlx::Error> {
    let fts_tbl = slot.fts_table();
    let docs_tbl = slot.docs_table();
    let sel_sql = format!("SELECT rid FROM {docs_tbl} WHERE vault_id = ? AND path = ?");
    let rid: Option<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(sel_sql.as_str()))
        .bind(vault)
        .bind(path)
        .fetch_optional(&mut *conn)
        .await?;
    if let Some(rid) = rid {
        let del_fts = format!("DELETE FROM {fts_tbl} WHERE rowid = ?");
        let del_doc = format!("DELETE FROM {docs_tbl} WHERE rid = ?");
        sqlx::query(sqlx::AssertSqlSafe(del_fts.as_str()))
            .bind(rid)
            .execute(&mut *conn)
            .await?;
        sqlx::query(sqlx::AssertSqlSafe(del_doc.as_str()))
            .bind(rid)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

/// Drop one note's FTS row by rowid (and its map row) from both slots.
async fn fts_del_conn(
    conn: &mut sqlx::SqliteConnection,
    vault: i64,
    path: &str,
) -> std::result::Result<(), sqlx::Error> {
    let (active, stage) = fts_slots_for_conn(conn, vault).await;
    fts_del_slot_conn(conn, active, vault, path).await?;
    if let Some(stage_slot) = stage.filter(|s| *s != active) {
        let _ = fts_del_slot_conn(conn, stage_slot, vault, path).await;
    }
    Ok(())
}

/// Exclusive upper bound for a UTF-8 prefix range (`col >= prefix AND col < upper`),
/// allowing SQLite B-tree indexes to satisfy prefix filters without `substr(...)`.
fn prefix_upper_bound(prefix: &str) -> Option<String> {
    let mut chars: Vec<char> = prefix.chars().collect();
    while let Some(c) = chars.pop() {
        let next = match c as u32 {
            0xD7FF => char::from_u32(0xE000),
            n if n < 0x10_FFFF => char::from_u32(n + 1),
            _ => None,
        };
        if let Some(next) = next {
            chars.push(next);
            return Some(chars.into_iter().collect());
        }
    }
    None
}

/// Bind parameters per `IN (…)` chunk (SQLite's default limit is 32 766; a
/// small chunk keeps each statement cheap to prepare).
const IN_CHUNK: usize = 400;

/// `?,?,…` for an `IN (…)` list. The dynamic SQL built in this file only ever
/// interpolates these placeholders and fixed clause text (audited for
/// `AssertSqlSafe`); every value is bound.
fn placeholders(n: usize) -> String {
    let mut s = String::with_capacity(n * 2);
    for i in 0..n {
        if i > 0 {
            s.push(',');
        }
        s.push('?');
    }
    s
}

/// How [`Store::search_filtered`] matches text.
#[derive(Clone, Copy, Debug)]
pub(crate) enum SearchMode<'a> {
    /// A sanitized FTS5 MATCH expression (bm25-ranked).
    Fts(&'a str),
    /// LIKE over title/path/description (no FTS5, or FTS found nothing).
    Like(&'a str),
    /// No text: only the filters select notes.
    FilterOnly,
}

/// Structured operators (`tag:`, `path:`, `type:`, `status:`, `stale:`,
/// `orphan:`, `links-to:`) for [`Store::search_filtered`].
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SearchFilters<'a> {
    pub tag: Option<&'a str>,
    pub path_prefix: Option<&'a str>,
    pub okf_type: Option<&'a str>,
    pub okf_status: Option<&'a str>,
    pub stale: Option<bool>,
    pub orphan: Option<bool>,
    pub links_to: Option<&'a str>,
}

#[cfg(test)]
mod fts_map_tests {
    use super::*;

    /// backend-performance-4-02: the batch writers touch exactly the listed
    /// paths of exactly one vault (json_each binds, no per-row autocommit).
    #[tokio::test]
    async fn batched_file_upserts_and_removals() {
        let s = Store::new(otto_state::db::test_pool().await);
        let files: Vec<(String, i64, i64)> =
            (0..3).map(|i| (format!("f{i}.bin"), i, i * 10)).collect();
        s.upsert_files_batch(1, &files).await.unwrap();
        s.upsert_files_batch(2, &files[..1]).await.unwrap();
        s.upsert_files_batch(1, &[("f0.bin".into(), 7, 70)])
            .await
            .unwrap();
        let mut sigs = s.file_sigs(1).await.unwrap();
        sigs.sort();
        assert_eq!(
            sigs[0],
            ("f0.bin".to_string(), 7, 70),
            "conflict updates in place"
        );
        assert_eq!(sigs.len(), 3);
        s.remove_files_batch(1, &["f0.bin".into(), "f2.bin".into(), "it's\"odd".into()])
            .await
            .unwrap();
        assert_eq!(
            s.file_sigs(1).await.unwrap(),
            vec![("f1.bin".to_string(), 1, 10)]
        );
        assert_eq!(
            s.file_sigs(2).await.unwrap().len(),
            1,
            "other vault untouched"
        );
        s.remove_notes_batch(1, &[]).await.unwrap();
    }

    /// Test-only: the paths whose v2 index row matches `match_expr`.
    async fn fts_hits(s: &Store, vault: i64, match_expr: &str) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT d.path FROM vault_fts2 CROSS JOIN vault_fts2_docs d \
             ON d.rid = vault_fts2.rowid WHERE d.vault_id = ? AND vault_fts2 MATCH ? \
             ORDER BY d.path",
        )
        .bind(vault)
        .bind(match_expr)
        .fetch_all(s.pool())
        .await
        .unwrap()
    }

    async fn fts_rows(s: &Store, vault: i64) -> Vec<String> {
        sqlx::query_scalar("SELECT path FROM vault_fts2_docs WHERE vault_id = ? ORDER BY path")
            .bind(vault)
            .fetch_all(s.pool())
            .await
            .unwrap()
    }

    /// r3-01-04: a re-index replaces the note's row in place (no whole-index
    /// scan, no duplicate), removal deletes it, and the lookup is indexed.
    #[tokio::test]
    async fn replace_and_remove_go_through_the_rowid_map() {
        let s = Store::new(otto_state::db::test_pool().await);
        assert!(s.ensure_fts().await);
        s.fts_index(1, "a.md", "A", "alpha first").await;
        s.fts_index(1, "b.md", "B", "beta").await;
        s.fts_index(1, "a.md", "A", "alpha second").await;
        s.fts_index(2, "a.md", "A", "other vault").await;
        assert_eq!(fts_rows(&s, 1).await, vec!["a.md", "b.md"]);
        assert!(
            fts_hits(&s, 1, "\"first\"").await.is_empty(),
            "the old body is gone from the index"
        );
        assert_eq!(fts_hits(&s, 1, "\"second\"").await, vec!["a.md"]);
        s.fts_remove(1, "a.md").await;
        assert_eq!(fts_rows(&s, 1).await.len(), 1);
        assert!(fts_hits(&s, 1, "\"alpha\"").await.is_empty());
        assert_eq!(fts_rows(&s, 2).await.len(), 1, "other vault untouched");

        let plan: Vec<(i64, i64, i64, String)> = sqlx::query_as(
            "EXPLAIN QUERY PLAN SELECT rid FROM vault_fts2_docs WHERE vault_id = 1 AND path = 'a.md'",
        )
        .fetch_all(s.pool())
        .await
        .unwrap();
        assert!(
            plan.iter()
                .any(|(.., d)| d.contains("PRIMARY KEY") || d.contains("INDEX")),
            "indexed lookup, got {plan:?}"
        );
    }

    /// The v2 table stores no body: the size win this layout exists for.
    #[tokio::test]
    async fn v2_index_keeps_no_copy_of_the_body() {
        let s = Store::new(otto_state::db::test_pool().await);
        assert!(s.ensure_fts().await);
        s.fts_index(1, "a.md", "A", "distinctivebodyword").await;
        let content_tables: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM sqlite_master WHERE name = 'vault_fts2_content'",
        )
        .fetch_one(s.pool())
        .await
        .unwrap();
        assert_eq!(content_tables, 0, "contentless: no %_content shadow table");
        let body: Option<String> =
            sqlx::query_scalar("SELECT body FROM vault_fts2 WHERE rowid = 1")
                .fetch_optional(s.pool())
                .await
                .unwrap()
                .flatten();
        assert_eq!(body, None, "a contentless row returns no stored text");
        assert_eq!(
            fts_hits(&s, 1, "\"distinctivebodyword\"").await,
            vec!["a.md"]
        );
    }

    /// A DB indexed by the v1 layout (a `vault_fts` holding every body): the
    /// first probe drops it and its map, empties v2 (it may be stale after a
    /// rollback), and is idempotent on the next start.
    #[tokio::test]
    async fn legacy_table_is_retired_and_v2_starts_empty() {
        let s = Store::new(otto_state::db::test_pool().await);
        assert!(s.ensure_fts().await);
        s.fts_index(7, "stale.md", "S", "written before a rollback")
            .await;
        for sql in [
            "CREATE VIRTUAL TABLE vault_fts USING fts5(\
             vault_id UNINDEXED, path UNINDEXED, title, body, tokenize='unicode61 remove_diacritics 2')",
            "CREATE TABLE vault_fts_ids (vault_id INTEGER NOT NULL, path TEXT NOT NULL, \
             rid INTEGER NOT NULL, PRIMARY KEY (vault_id, path))",
            "INSERT INTO vault_fts (vault_id, path, title, body) VALUES (7, 'n.md', 'N', 'old')",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(sql)).execute(s.pool()).await.unwrap();
        }
        assert!(s.ensure_fts().await);
        let left: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM sqlite_master WHERE name IN ('vault_fts', 'vault_fts_ids')",
        )
        .fetch_one(s.pool())
        .await
        .unwrap();
        assert_eq!(left, 0, "v1 table and map dropped");
        assert!(
            fts_rows(&s, 7).await.is_empty(),
            "untrusted v2 rows cleared"
        );
        assert!(fts_hits(&s, 7, "\"rollback\"").await.is_empty());
        s.fts_index(7, "n.md", "N", "newer").await;
        // Idempotent on the next start: v2 rows survive.
        assert!(s.ensure_fts().await);
        assert_eq!(fts_rows(&s, 7).await, vec!["n.md"]);
        // Unregistering the vault drops its FTS rows through the map.
        s.delete_vault(7).await.unwrap();
        assert!(fts_rows(&s, 7).await.is_empty());
        assert!(fts_hits(&s, 7, "\"newer\"").await.is_empty());
    }

    #[tokio::test]
    async fn perf_guard_vault_queries_zero_full_scan() {
        let s = Store::new(otto_state::db::test_pool().await);
        let dst_base = "substr(lower(l.dst_path), length(rtrim(lower(l.dst_path), replace(lower(l.dst_path), '/', ''))) + 1)";
        let raw_base = "substr(lower(trim(l.raw_target)), length(rtrim(lower(trim(l.raw_target)), replace(lower(trim(l.raw_target)), '/', ''))) + 1)";
        let raw_unqual = "substr(lower(trim(raw_target)), length(rtrim(lower(trim(raw_target)), replace(lower(trim(raw_target)), '/', ''))) + 1)";

        let queries = [
            (
                "links_mentioning",
                format!(
                    "SELECT rowid, src_path, raw_target, dst_path \
                     FROM vault_links INDEXED BY idx_vault_links_raw_base_lc \
                     WHERE vault_id = 1 AND {raw_unqual} IN ('needle', 'needle.md', '', '.', '..') \
                       AND instr(lower(raw_target), 'needle') > 0"
                ),
            ),
            (
                "links_to_exact",
                format!(
                    "SELECT n.path FROM vault_notes n WHERE n.vault_id = 1 AND n.path IN (\
                        SELECT l.src_path FROM vault_links l INDEXED BY idx_vault_links_dst_base_lc \
                        WHERE l.vault_id = 1 AND l.dst_path IS NOT NULL AND {dst_base} = 'target.md' \
                        UNION ALL \
                        SELECT l.src_path FROM vault_links l INDEXED BY idx_vault_links_raw_base_lc \
                        WHERE l.vault_id = 1 AND {raw_base} IN ('target', 'target.md') \
                          AND lower(l.raw_target) IN ('target', 'target.md'))"
                ),
            ),
            (
                "stale_filter",
                "SELECT n.path FROM vault_notes n WHERE n.vault_id = 1 \
                 AND (lower(COALESCE(json_extract(n.frontmatter_json, '$.status'), '')) = 'stale' \
                      OR lower(CAST(COALESCE(json_extract(n.frontmatter_json, '$.stale'), '') AS TEXT)) IN ('1', 'true') \
                      OR (json_extract(n.frontmatter_json, '$.review_at') IS NOT NULL \
                          AND trim(CAST(json_extract(n.frontmatter_json, '$.review_at') AS TEXT)) != ''))"
                    .to_string(),
            ),
            (
                "status_filter",
                "SELECT n.path FROM vault_notes n WHERE n.vault_id = 1 \
                 AND json_extract(n.frontmatter_json, '$.status') IS NOT NULL \
                 AND json_extract(n.frontmatter_json, '$.status') != '' \
                 AND lower(json_extract(n.frontmatter_json, '$.status')) = lower('draft')"
                    .to_string(),
            ),
            (
                "okf_type_filter",
                "SELECT n.path FROM vault_notes n WHERE n.vault_id = 1 AND n.okf_type = 'rfc' COLLATE NOCASE"
                    .to_string(),
            ),
        ];

        for (name, sql) in queries {
            let plan: Vec<(i64, i64, i64, String)> =
                sqlx::query_as(sqlx::AssertSqlSafe(format!("EXPLAIN QUERY PLAN {sql}")))
                    .fetch_all(s.pool())
                    .await
                    .unwrap();
            let joined: Vec<&str> = plan.iter().map(|(.., d)| d.as_str()).collect();
            assert!(
                !joined.iter().any(|d| d.contains("SCAN ")),
                "vault query [{name}] regressed to full SCAN: {joined:?}"
            );
            assert!(
                !joined.iter().any(|d| d.contains("USE TEMP B-TREE")),
                "vault query [{name}] regressed to TEMP B-TREE: {joined:?}"
            );
        }
    }
}
