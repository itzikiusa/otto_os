//! Memory layer repository — items + chunks, vectors, and the link graph.
//!
//! Persistence DTOs live here (otto-state cannot depend on otto-memory); the
//! `otto-memory` crate re-exports them. Keyword search uses LIKE (always
//! available, instant at single-user scale); vectors are stored as little-endian
//! f32 BLOBs and searched in-process by the caller's `VectorIndex`.

use crate::DbPool;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::Row;

use otto_core::{new_id, Error, Result};

use crate::convert::{dberr, dberr_unique, fmt};

/// How long a soft-forget's undo token stays valid (from `forgotten_at`).
pub const UNDO_FORGET_WINDOW_SECS: i64 = 30 * 24 * 3600;

// ---------------------------------------------------------------------------
// DTOs
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Workspace,
    Story,
    Entity,
}

impl Scope {
    pub fn as_str(&self) -> &'static str {
        match self {
            Scope::Workspace => "workspace",
            Scope::Story => "story",
            Scope::Entity => "entity",
        }
    }
    pub fn parse(s: &str) -> Scope {
        match s {
            "story" => Scope::Story,
            "entity" => Scope::Entity,
            _ => Scope::Workspace,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MemoryRef {
    pub kind: String,
    #[serde(rename = "ref")]
    pub reference: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Memory {
    pub id: String,
    pub workspace_id: String,
    pub collection: String,
    pub record_type: String,
    pub scope: Scope,
    pub story_id: Option<String>,
    pub kind: String,
    pub title: String,
    pub body: String,
    pub entities: Vec<String>,
    pub tags: Vec<String>,
    pub source_kind: String,
    pub source_ref: Option<String>,
    pub refs: Vec<MemoryRef>,
    pub confidence: f32,
    pub salience: f32,
    pub content_hash: String,
    pub active: bool,
    pub superseded_by: Option<String>,
    pub version: i64,
    pub created_by: String,
    pub created_at: String,
    pub updated_at: String,
    pub last_accessed_at: Option<String>,
    pub access_count: i64,
    pub expires_at: Option<String>,
    /// `shared` (all workspace members) or `private` (creator-only).
    pub visibility: String,
    // -- lifecycle governance (0056_memory_lifecycle.sql) --
    /// Lifecycle state: `suggested` | `accepted` | `stale` | `contradicted`.
    pub state: String,
    /// JSON provenance record — op + source ids (merge/split/import).
    pub provenance_json: Option<String>,
    /// Unix epoch seconds; set when the memory is soft-deleted. `None` = live.
    pub forgotten_at: Option<i64>,
    /// Random token required to undo a forget. Cleared after undo or permanent
    /// delete. NEVER serialized: it is handed out only by `forget` — in every
    /// list/get JSON it would let any Viewer read the secret (S7-307).
    #[serde(default, skip_serializing)]
    pub undo_token: Option<String>,
}

/// A governed-import batch: one AGENTS.md / CLAUDE.md / .cursorrules import.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GovernedImport {
    pub id: String,
    pub workspace_id: String,
    pub kind: String,
    pub label: String,
    pub memory_ids: Vec<String>,
    pub imported_by: String,
    pub imported_at: String,
    pub reverted_at: Option<String>,
}

fn default_collection() -> String {
    "product".into()
}
fn default_record_type() -> String {
    "item".into()
}
fn default_visibility() -> String {
    "shared".into()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NewMemory {
    #[serde(default = "default_collection")]
    pub collection: String,
    #[serde(default = "default_record_type")]
    pub record_type: String,
    pub scope: Scope,
    #[serde(default)]
    pub story_id: Option<String>,
    pub kind: String,
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub entities: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub source_kind: String,
    #[serde(default)]
    pub source_ref: Option<String>,
    #[serde(default)]
    pub refs: Vec<MemoryRef>,
    #[serde(default)]
    pub confidence: Option<f32>,
    #[serde(default)]
    pub salience: Option<f32>,
    /// `shared` (default — all workspace members) or `private` (creator-only).
    #[serde(default = "default_visibility")]
    pub visibility: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MemoryPatch {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub entities: Option<Vec<String>>,
    #[serde(default)]
    pub confidence: Option<f32>,
    #[serde(default)]
    pub salience: Option<f32>,
    #[serde(default)]
    pub active: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MemoryLink {
    pub src_id: String,
    pub dst_id: String,
    pub rel: String,
    pub weight: f32,
    #[serde(default)]
    pub certainty: Option<String>,
}

#[derive(Default)]
pub struct ListFilter {
    pub collection: Option<String>,
    pub kind: Option<String>,
    pub story_id: Option<String>,
    pub tag: Option<String>,
    pub include_inactive: bool,
    pub limit: i64,
    /// When set, restrict to memories visible to this user id (shared, or their
    /// own private). `None` sees everything (internal/system callers).
    pub viewer: Option<String>,
}

#[derive(Default, Clone)]
pub struct SearchFilter {
    pub collection: Option<String>,
    pub story_id: Option<String>,
    pub include_inactive: bool,
    pub limit: i64,
    /// Restrict to these `kind`s (empty = any). Applied in SQL, BEFORE the
    /// LIMIT — filtering after it let a section come back empty even though
    /// matching memories existed.
    pub kinds: Vec<String>,
    /// Hide OTHER users' private memories (`shared` rows, or this user's
    /// own). `None` sees everything.
    pub viewer: Option<String>,
}

impl SearchFilter {
    /// SQL for the `kinds`/`viewer` predicates (`col` = column prefix, e.g.
    /// `"m."`), bound by [`Self::bind_extra`] in the same order.
    fn extra_sql(&self, col: &str) -> String {
        let mut sql = String::new();
        if !self.kinds.is_empty() {
            let marks = vec!["?"; self.kinds.len()].join(",");
            sql.push_str(&format!(" AND {col}kind IN ({marks})"));
        }
        if self.viewer.is_some() {
            sql.push_str(&format!(
                " AND ({col}visibility = 'shared' OR {col}created_by = ?)"
            ));
        }
        sql
    }

    fn bind_extra<'q>(
        &'q self,
        mut q: sqlx::query::Query<'q, sqlx::Sqlite, sqlx::sqlite::SqliteArguments>,
    ) -> sqlx::query::Query<'q, sqlx::Sqlite, sqlx::sqlite::SqliteArguments> {
        for k in &self.kinds {
            q = q.bind(k);
        }
        if let Some(v) = &self.viewer {
            q = q.bind(v);
        }
        q
    }
}

// ---------------------------------------------------------------------------
// Conversion helpers
// ---------------------------------------------------------------------------

fn vec_str(s: &str) -> Vec<String> {
    serde_json::from_str(s).unwrap_or_default()
}
fn vec_refs(s: &str) -> Vec<MemoryRef> {
    serde_json::from_str(s).unwrap_or_default()
}
fn jstr<T: Serialize>(v: &T) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "[]".into())
}

const MEMORY_COLS: &str = "id, workspace_id, collection, record_type, scope, story_id, kind, \
    title, body, entities_json, tags_json, source_kind, source_ref, refs_json, confidence, \
    salience, content_hash, active, superseded_by, version, created_by, created_at, updated_at, \
    last_accessed_at, access_count, expires_at, visibility, state, provenance_json, forgotten_at, \
    undo_token";

const GOVERNED_IMPORT_COLS: &str = "id, workspace_id, kind, label, memory_ids_json, imported_by, \
    imported_at, reverted_at";

fn sanitize_score(v: f32, default: f32) -> f32 {
    if v.is_finite() {
        v
    } else {
        default
    }
}

fn contains_ascii_ci(haystack: &str, needle_lower: &str) -> bool {
    let n = needle_lower.as_bytes();
    let h = haystack.as_bytes();
    if n.is_empty() {
        return true;
    }
    if n.len() > h.len() {
        return false;
    }
    h.windows(n.len()).any(|w| {
        w.iter()
            .zip(n.iter())
            .all(|(a, b)| a.to_ascii_lowercase() == *b)
    })
}

fn memory_contains_term(title: &str, body: &str, term_lower: &str) -> bool {
    if term_lower.is_ascii() {
        contains_ascii_ci(title, term_lower) || contains_ascii_ci(body, term_lower)
    } else {
        title.to_lowercase().contains(term_lower) || body.to_lowercase().contains(term_lower)
    }
}

fn row_to_memory(r: &sqlx::sqlite::SqliteRow) -> Result<Memory> {
    Ok(Memory {
        id: r.get("id"),
        workspace_id: r.get("workspace_id"),
        collection: r.get("collection"),
        record_type: r.get("record_type"),
        scope: Scope::parse(&r.get::<String, _>("scope")),
        story_id: r.get("story_id"),
        kind: r.get("kind"),
        title: r.get("title"),
        body: r.get("body"),
        entities: vec_str(&r.get::<String, _>("entities_json")),
        tags: vec_str(&r.get::<String, _>("tags_json")),
        source_kind: r.get("source_kind"),
        source_ref: r.get("source_ref"),
        refs: vec_refs(&r.get::<String, _>("refs_json")),
        confidence: sanitize_score(r.get::<f64, _>("confidence") as f32, 0.7),
        salience: sanitize_score(r.get::<f64, _>("salience") as f32, 0.5),
        content_hash: r.get("content_hash"),
        active: r.get::<i64, _>("active") != 0,
        superseded_by: r.get("superseded_by"),
        version: r.get("version"),
        created_by: r.get("created_by"),
        created_at: r.get("created_at"),
        updated_at: r.get("updated_at"),
        last_accessed_at: r.get("last_accessed_at"),
        access_count: r.get("access_count"),
        expires_at: r.get("expires_at"),
        visibility: r.get("visibility"),
        // lifecycle governance — columns added in 0056_memory_lifecycle.sql; may
        // be absent in older rows (SQLite returns the DEFAULT in that case).
        state: r.try_get("state").unwrap_or_else(|_| "accepted".into()),
        provenance_json: r.try_get("provenance_json").unwrap_or(None),
        forgotten_at: r.try_get("forgotten_at").unwrap_or(None),
        undo_token: r.try_get("undo_token").unwrap_or(None),
    })
}

// ---------------------------------------------------------------------------
// Repo
// ---------------------------------------------------------------------------

/// What [`MemoriesRepo::save_one`] did with an item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveOutcome {
    /// A new row was inserted.
    Created,
    /// An inactive (forgotten / merged / superseded) duplicate was revived.
    Reactivated,
    /// A live duplicate already existed; it is returned unchanged.
    Existing,
}

impl SaveOutcome {
    /// True when the save produced a row that was not live before (created or
    /// reactivated) — what callers mean by "imported".
    pub fn is_new(self) -> bool {
        !matches!(self, SaveOutcome::Existing)
    }
}

/// The dedup unique index (`idx_memories_dedup`) covers inactive rows too; a
/// write that collides with it is a caller-facing 409, not a 500.
const DUPLICATE_MEMORY: &str =
    "a memory with the same content already exists in this collection and scope";

fn validate_visibility(visibility: &str) -> Result<()> {
    if !matches!(visibility, "" | "shared" | "private") {
        return Err(Error::Invalid(
            "visibility must be shared or private".into(),
        ));
    }
    Ok(())
}

async fn insert_conn_with_hash(
    conn: &mut sqlx::SqliteConnection,
    id: &str,
    ws: &str,
    by: &str,
    nm: &NewMemory,
    hash: &str,
) -> Result<Memory> {
    validate_visibility(&nm.visibility)?;
    let now = fmt(Utc::now());
    let confidence = sanitize_score(nm.confidence.unwrap_or(0.7), 0.7);
    let salience = sanitize_score(nm.salience.unwrap_or(0.5), 0.5);
    let visibility = if nm.visibility.is_empty() {
        "shared"
    } else {
        nm.visibility.as_str()
    };
    sqlx::query(
        "INSERT INTO memories (id,workspace_id,collection,record_type,scope,story_id,kind,title,body,\
         entities_json,tags_json,source_kind,source_ref,refs_json,confidence,salience,visibility,content_hash,\
         active,version,created_by,created_at,updated_at,access_count) \
         VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,1,1,?,?,?,0)",
    )
    .bind(id)
    .bind(ws)
    .bind(&nm.collection)
    .bind(&nm.record_type)
    .bind(nm.scope.as_str())
    .bind(&nm.story_id)
    .bind(&nm.kind)
    .bind(&nm.title)
    .bind(&nm.body)
    .bind(jstr(&nm.entities))
    .bind(jstr(&nm.tags))
    .bind(&nm.source_kind)
    .bind(&nm.source_ref)
    .bind(jstr(&nm.refs))
    .bind(confidence as f64)
    .bind(salience as f64)
    .bind(visibility)
    .bind(hash)
    .bind(by)
    .bind(&now)
    .bind(&now)
    .execute(&mut *conn)
    .await
    .map_err(dberr_unique("memory.create", DUPLICATE_MEMORY))?;
    Ok(Memory {
        id: id.to_string(),
        workspace_id: ws.to_string(),
        collection: nm.collection.clone(),
        record_type: nm.record_type.clone(),
        scope: nm.scope,
        story_id: nm.story_id.clone(),
        kind: nm.kind.clone(),
        title: nm.title.clone(),
        body: nm.body.clone(),
        entities: nm.entities.clone(),
        tags: nm.tags.clone(),
        source_kind: nm.source_kind.clone(),
        source_ref: nm.source_ref.clone(),
        refs: nm.refs.clone(),
        confidence,
        salience,
        content_hash: hash.to_string(),
        active: true,
        superseded_by: None,
        version: 1,
        created_by: by.to_string(),
        created_at: now.clone(),
        updated_at: now,
        last_accessed_at: None,
        access_count: 0,
        expires_at: None,
        visibility: visibility.to_string(),
        state: "accepted".to_string(),
        provenance_json: None,
        forgotten_at: None,
        undo_token: None,
    })
}

async fn insert_conn(
    conn: &mut sqlx::SqliteConnection,
    id: &str,
    ws: &str,
    by: &str,
    nm: &NewMemory,
) -> Result<Memory> {
    let hash = MemoriesRepo::content_hash(&nm.body);
    insert_conn_with_hash(conn, id, ws, by, nm, &hash).await
}

async fn get_conn(conn: &mut sqlx::SqliteConnection, ws: &str, id: &str) -> Result<Memory> {
    let sql = format!("SELECT {MEMORY_COLS} FROM memories WHERE id = ? AND workspace_id = ?");
    let r = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .bind(ws)
        .fetch_one(&mut *conn)
        .await
        .map_err(dberr("memory"))?;
    row_to_memory(&r)
}

#[derive(Clone)]
pub struct MemoriesRepo {
    pool: DbPool,
}

impl MemoriesRepo {
    pub fn new(pool: impl Into<DbPool>) -> Self {
        let pool: DbPool = pool.into();
        Self { pool }
    }

    /// Raw pool access — for callers that need to run statements not yet exposed
    /// on the repo (e.g. the governance service updating provenance_json).
    pub fn pool(&self) -> &DbPool {
        &self.pool
    }

    /// Normalized SHA-256 of the body — for exact-duplicate detection.
    pub fn content_hash(body: &str) -> String {
        let norm = body
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        let mut h = Sha256::new();
        h.update(norm.as_bytes());
        hex::encode(h.finalize())
    }

    /// Insert one memory row (no dedup lookup, no FTS). A row whose content
    /// matches an existing one (active or not — the dedup index covers both)
    /// is a 409 Conflict, not a 500; [`Self::save_one`] is the dedup-aware path.
    pub async fn create(&self, ws: &str, by: &str, nm: NewMemory) -> Result<Memory> {
        let mut tx = self.pool.begin().await.map_err(dberr("memory.create"))?;
        let id = new_id();
        let m = insert_conn(&mut tx, &id, ws, by, &nm).await?;
        fts_state_mark_dirty_conn(&mut tx).await;
        tx.commit().await.map_err(dberr("memory.create"))?;
        Ok(m)
    }

    /// Save one memory atomically, deduplicating by normalized content hash
    /// within its collection/scope/story — ONE `BEGIN IMMEDIATE` transaction
    /// covering the lookup, the row write and (when `fts`) its FTS row + rowid
    /// map entry, so the index can't silently drift from the table:
    ///
    /// - a live duplicate is returned unchanged ([`SaveOutcome::Existing`]);
    /// - a forgotten / merged / superseded duplicate is REACTIVATED (the
    ///   dedup unique index covers inactive rows, so a plain INSERT 500'd and
    ///   left a batch import half-applied) — [`SaveOutcome::Reactivated`];
    /// - otherwise a new row is inserted ([`SaveOutcome::Created`]).
    ///
    /// The FTS write runs under a savepoint: if it fails the memory still
    /// commits and the next [`Self::ensure_fts`] reconcile repairs the index.
    pub async fn save_one(
        &self,
        ws: &str,
        by: &str,
        nm: NewMemory,
        fts: bool,
    ) -> Result<(Memory, SaveOutcome)> {
        validate_visibility(&nm.visibility)?;
        let hash = Self::content_hash(&nm.body);
        let mut tx = self.pool.begin().await.map_err(dberr("memory.save"))?;
        let found: Option<(String, i64, String, String)> = sqlx::query_as(
            "SELECT id, active, visibility, created_by FROM memories WHERE workspace_id = ? AND collection = ? AND scope = ? \
             AND IFNULL(story_id,'') = IFNULL(?,'') AND content_hash = ?",
        )
        .bind(ws)
        .bind(&nm.collection)
        .bind(nm.scope.as_str())
        .bind(&nm.story_id)
        .bind(&hash)
        .fetch_optional(&mut *tx)
        .await
        .map_err(dberr("memory.save.find"))?;
        let requested_visibility = if nm.visibility.is_empty() {
            "shared"
        } else {
            &nm.visibility
        };
        if let Some((_, _, visibility, creator)) = &found {
            // Dedup is not permission to disclose or reactivate another user's
            // private row, nor to silently change the requested sharing scope.
            if visibility != requested_visibility || (visibility == "private" && creator != by) {
                return Err(Error::Conflict(DUPLICATE_MEMORY.into()));
            }
        }
        let (m, outcome) = match found {
            Some((id, active, _, _)) if active != 0 => {
                let m = get_conn(&mut tx, ws, &id).await?;
                tx.rollback().await.map_err(dberr("memory.save"))?;
                return Ok((m, SaveOutcome::Existing));
            }
            Some((id, _, _, _)) => {
                sqlx::query(
                    "UPDATE memories SET active=1, superseded_by=NULL, forgotten_at=NULL, \
                     undo_token=NULL, state='accepted', version=version+1, updated_at=? \
                     WHERE id=? AND workspace_id=?",
                )
                .bind(fmt(Utc::now()))
                .bind(&id)
                .bind(ws)
                .execute(&mut *tx)
                .await
                .map_err(dberr("memory.save.reactivate"))?;
                let m = get_conn(&mut tx, ws, &id).await?;
                (m, SaveOutcome::Reactivated)
            }
            None => {
                let id = new_id();
                let m = insert_conn_with_hash(&mut tx, &id, ws, by, &nm, &hash).await?;
                (m, SaveOutcome::Created)
            }
        };
        if fts && fts_put_guarded(&mut tx, &m.id, &m.workspace_id, &m.title, &m.body).await {
            fts_state_advance_if_clean_conn(&mut tx).await;
        } else {
            fts_state_mark_dirty_conn(&mut tx).await;
        }
        tx.commit().await.map_err(dberr("memory.save"))?;
        Ok((m, outcome))
    }

    /// Save a batch of memories atomically in ONE `BEGIN IMMEDIATE` transaction
    /// (dedup + visibility check + insert/reactivate + optional FTS upsert for
    /// every item). Avoids N separate write-lock roundtrips during bulk/graph
    /// imports.
    pub async fn save_batch(
        &self,
        ws: &str,
        by: &str,
        items: Vec<NewMemory>,
        fts: bool,
    ) -> Result<Vec<(Memory, SaveOutcome)>> {
        if items.is_empty() {
            return Ok(Vec::new());
        }
        if items.len() == 1 {
            if let Some(nm) = items.into_iter().next() {
                return Ok(vec![self.save_one(ws, by, nm, fts).await?]);
            }
            return Ok(Vec::new());
        }
        for nm in &items {
            validate_visibility(&nm.visibility)?;
        }
        let hashes: Vec<String> = items
            .iter()
            .map(|nm| Self::content_hash(&nm.body))
            .collect();
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(dberr("memory.save_batch"))?;
        // Pre-fetch all existing rows matching any content_hash in this batch
        // in chunked IN (...) queries instead of N per-item dedup SELECTs.
        type DedupKey = (String, String, String, String);
        type DedupRow = (String, i64, String, String);
        let mut existing: std::collections::HashMap<DedupKey, DedupRow> =
            std::collections::HashMap::new();
        let mut uniq_hashes: Vec<&str> = Vec::with_capacity(hashes.len());
        let mut seen_hashes: std::collections::HashSet<&str> =
            std::collections::HashSet::with_capacity(hashes.len());
        for h in &hashes {
            if seen_hashes.insert(h.as_str()) {
                uniq_hashes.push(h.as_str());
            }
        }
        for chunk in uniq_hashes.chunks(500) {
            let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                "SELECT id, active, visibility, created_by, collection, scope, IFNULL(story_id,'') AS story_k, content_hash \
                 FROM memories WHERE workspace_id = ",
            );
            qb.push_bind(ws);
            qb.push(" AND content_hash IN (");
            let mut sep = qb.separated(", ");
            for h in chunk {
                sep.push_bind(*h);
            }
            qb.push(")");
            let rows = qb
                .build()
                .fetch_all(&mut *tx)
                .await
                .map_err(dberr("memory.save_batch.find"))?;
            for r in &rows {
                let key = (
                    r.get::<String, _>("collection"),
                    r.get::<String, _>("scope"),
                    r.get::<String, _>("story_k"),
                    r.get::<String, _>("content_hash"),
                );
                existing.insert(
                    key,
                    (
                        r.get::<String, _>("id"),
                        r.get::<i64, _>("active"),
                        r.get::<String, _>("visibility"),
                        r.get::<String, _>("created_by"),
                    ),
                );
            }
        }
        let mut out = Vec::with_capacity(items.len());
        let mut wrote = false;
        let mut fts_ok = fts;
        for (nm, hash) in items.into_iter().zip(hashes.iter()) {
            let dedup_key = (
                nm.collection.clone(),
                nm.scope.as_str().to_string(),
                nm.story_id.clone().unwrap_or_default(),
                hash.clone(),
            );
            let found = existing.get(&dedup_key).cloned();
            let requested_visibility = if nm.visibility.is_empty() {
                "shared"
            } else {
                &nm.visibility
            };
            if let Some((_, _, visibility, creator)) = &found {
                if visibility != requested_visibility || (visibility == "private" && creator != by)
                {
                    return Err(Error::Conflict(DUPLICATE_MEMORY.into()));
                }
            }
            let (m, outcome) = match found {
                Some((id, active, _, _)) if active != 0 => {
                    let m = get_conn(&mut tx, ws, &id).await?;
                    out.push((m, SaveOutcome::Existing));
                    continue;
                }
                Some((id, _, vis, creator)) => {
                    sqlx::query(
                        "UPDATE memories SET active=1, superseded_by=NULL, forgotten_at=NULL, \
                         undo_token=NULL, state='accepted', version=version+1, updated_at=? \
                         WHERE id=? AND workspace_id=?",
                    )
                    .bind(fmt(Utc::now()))
                    .bind(&id)
                    .bind(ws)
                    .execute(&mut *tx)
                    .await
                    .map_err(dberr("memory.save_batch.reactivate"))?;
                    wrote = true;
                    existing.insert(dedup_key, (id.clone(), 1, vis, creator));
                    let m = get_conn(&mut tx, ws, &id).await?;
                    (m, SaveOutcome::Reactivated)
                }
                None => {
                    let id = new_id();
                    let m = insert_conn_with_hash(&mut tx, &id, ws, by, &nm, hash).await?;
                    wrote = true;
                    existing.insert(
                        dedup_key,
                        (m.id.clone(), 1, m.visibility.clone(), by.to_string()),
                    );
                    (m, SaveOutcome::Created)
                }
            };
            if fts && !fts_put_guarded(&mut tx, &m.id, &m.workspace_id, &m.title, &m.body).await {
                fts_ok = false;
            }
            out.push((m, outcome));
        }
        if wrote {
            if fts_ok {
                fts_state_advance_if_clean_conn(&mut tx).await;
            } else {
                fts_state_mark_dirty_conn(&mut tx).await;
            }
            tx.commit().await.map_err(dberr("memory.save_batch"))?;
        } else {
            tx.rollback().await.map_err(dberr("memory.save_batch"))?;
        }
        Ok(out)
    }

    pub async fn get(&self, ws: &str, id: &str) -> Result<Memory> {
        let sql = format!("SELECT {MEMORY_COLS} FROM memories WHERE id = ? AND workspace_id = ?");
        let r = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .bind(ws)
            .fetch_one(&self.pool)
            .await
            .map_err(dberr("memory"))?;
        row_to_memory(&r)
    }

    /// Fetch multiple memories by id in chunked `IN (...)` queries.
    pub async fn get_many(&self, ws: &str, ids: &[String]) -> Result<Vec<Memory>> {
        self.get_many_visible(ws, ids, None).await
    }

    /// Fetch multiple memories visible to `viewer` in chunked `IN (...)`
    /// queries (single roundtrip for up to 500 ids) instead of N point queries.
    pub async fn get_many_visible(
        &self,
        ws: &str,
        ids: &[String],
        viewer: Option<&str>,
    ) -> Result<Vec<Memory>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(500) {
            let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new("SELECT ");
            qb.push(MEMORY_COLS);
            qb.push(" FROM memories WHERE workspace_id = ");
            qb.push_bind(ws);
            qb.push(" AND id IN (");
            let mut sep = qb.separated(", ");
            for id in chunk {
                sep.push_bind(id);
            }
            qb.push(")");
            if let Some(v) = viewer {
                qb.push(" AND (visibility = 'shared' OR created_by = ");
                qb.push_bind(v);
                qb.push(")");
            }
            let rows = qb
                .build()
                .fetch_all(&self.pool)
                .await
                .map_err(dberr("memory.get_many_visible"))?;
            for r in &rows {
                out.push(row_to_memory(r)?);
            }
        }
        Ok(out)
    }

    pub async fn list(&self, ws: &str, f: &ListFilter) -> Result<Vec<Memory>> {
        let mut sql = format!("SELECT {MEMORY_COLS} FROM memories WHERE workspace_id = ?");
        if !f.include_inactive {
            sql.push_str(" AND active = 1");
        }
        if f.collection.is_some() {
            sql.push_str(" AND collection = ?");
        }
        if f.kind.is_some() {
            sql.push_str(" AND kind = ?");
        }
        if f.story_id.is_some() {
            sql.push_str(" AND story_id = ?");
        }
        if f.tag.is_some() {
            sql.push_str(" AND EXISTS (SELECT 1 FROM json_each(tags_json) WHERE value = ?)");
        }
        if f.viewer.is_some() {
            sql.push_str(" AND (visibility = 'shared' OR created_by = ?)");
        }
        sql.push_str(" ORDER BY updated_at DESC LIMIT ?");
        let mut q = sqlx::query(sqlx::AssertSqlSafe(sql.as_str())).bind(ws);
        if let Some(c) = &f.collection {
            q = q.bind(c);
        }
        if let Some(k) = &f.kind {
            q = q.bind(k);
        }
        if let Some(s) = &f.story_id {
            q = q.bind(s);
        }
        if let Some(t) = &f.tag {
            q = q.bind(t);
        }
        if let Some(v) = &f.viewer {
            q = q.bind(v);
        }
        let lim = if f.limit > 0 {
            f.limit.clamp(1, 1000)
        } else {
            100
        };
        q = q.bind(lim);
        let rows = q
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("memory.list"))?;
        rows.iter().map(row_to_memory).collect()
    }

    /// Keyword search: prefilter rows that contain any query term (SQL LIKE), then
    /// rank by matched-term count. Returns (memory, score) best-first.
    pub async fn search_keyword(
        &self,
        ws: &str,
        query: &str,
        f: &SearchFilter,
    ) -> Result<Vec<(Memory, f32)>> {
        let terms: Vec<String> = query
            .to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|s| s.len() >= 2)
            .map(|s| s.to_string())
            .collect();
        let mut sql = format!("SELECT {MEMORY_COLS} FROM memories WHERE workspace_id = ?");
        if !f.include_inactive {
            sql.push_str(" AND active = 1");
        }
        if f.collection.is_some() {
            sql.push_str(" AND collection = ?");
        }
        if f.story_id.is_some() {
            sql.push_str(" AND story_id = ?");
        }
        sql.push_str(&f.extra_sql(""));
        if !terms.is_empty() {
            sql.push_str(" AND (");
            for (i, _) in terms.iter().enumerate() {
                if i > 0 {
                    sql.push_str(" OR ");
                }
                sql.push_str("lower(title || ' ' || body) LIKE ?");
            }
            sql.push(')');
        }
        let lim = if f.limit > 0 {
            usize::try_from(f.limit).unwrap_or(1000).clamp(1, 1000)
        } else {
            50
        };
        if terms.is_empty() {
            // No terms: every row scores 0 — return the newest `lim`, not an
            // arbitrary 2 000-row slice decoded only to be truncated.
            sql.push_str(&format!(" ORDER BY updated_at DESC LIMIT {lim}"));
        } else {
            // Candidates for the term-hit ranking below; bounded relative to
            // the page (was a flat 2 000 rows / ~3 MB decoded per miss).
            sql.push_str(&format!(
                " ORDER BY updated_at DESC LIMIT {}",
                lim.saturating_mul(10).clamp(100, 1000)
            ));
        }
        let mut q = sqlx::query(sqlx::AssertSqlSafe(sql.as_str())).bind(ws);
        if let Some(c) = &f.collection {
            q = q.bind(c);
        }
        if let Some(s) = &f.story_id {
            q = q.bind(s);
        }
        q = f.bind_extra(q);
        for t in &terms {
            q = q.bind(format!("%{t}%"));
        }
        let rows = q
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("memory.search_keyword"))?;
        let mut scored: Vec<(Memory, f32)> = rows
            .iter()
            .filter_map(|r| row_to_memory(r).ok())
            .map(|m| {
                let hits = if terms.is_empty() {
                    0
                } else {
                    terms
                        .iter()
                        .filter(|t| memory_contains_term(&m.title, &m.body, t.as_str()))
                        .count()
                };
                (m, hits as f32)
            })
            .collect();
        scored.sort_by(|a, b| {
            b.1.total_cmp(&a.1)
                .then_with(|| b.0.updated_at.cmp(&a.0.updated_at))
                .then_with(|| a.0.id.cmp(&b.0.id))
        });
        scored.truncate(lim);
        Ok(scored)
    }

    pub async fn find_by_hash(
        &self,
        ws: &str,
        collection: &str,
        scope: Scope,
        story: Option<&str>,
        hash: &str,
    ) -> Result<Option<Memory>> {
        let sql = format!(
            "SELECT {MEMORY_COLS} FROM memories WHERE workspace_id = ? AND collection = ? AND scope = ? \
             AND IFNULL(story_id,'') = IFNULL(?,'') AND content_hash = ? AND active = 1"
        );
        let r = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(ws)
            .bind(collection)
            .bind(scope.as_str())
            .bind(story)
            .bind(hash)
            .fetch_optional(&self.pool)
            .await
            .map_err(dberr("memory.find_by_hash"))?;
        match r {
            Some(row) => Ok(Some(row_to_memory(&row)?)),
            None => Ok(None),
        }
    }

    pub async fn update(&self, ws: &str, id: &str, p: MemoryPatch) -> Result<Memory> {
        self.update_indexed(ws, id, p, false).await
    }

    /// [`Self::update`] in one `BEGIN IMMEDIATE` transaction that also
    /// refreshes the memory's FTS row when `fts` (see [`Self::save_one`]). An
    /// edit that makes the body collide with another memory of the same
    /// collection/scope (live or not) is a 409 Conflict.
    pub async fn update_indexed(
        &self,
        ws: &str,
        id: &str,
        p: MemoryPatch,
        fts: bool,
    ) -> Result<Memory> {
        let mut tx = self.pool.begin().await.map_err(dberr("memory.update"))?;
        let cur = get_conn(&mut tx, ws, id).await?;
        let title = p.title.unwrap_or(cur.title);
        let body = p.body.unwrap_or(cur.body);
        let tags = p.tags.unwrap_or(cur.tags);
        let entities = p.entities.unwrap_or(cur.entities);
        let confidence = sanitize_score(p.confidence.unwrap_or(cur.confidence), cur.confidence);
        let salience = sanitize_score(p.salience.unwrap_or(cur.salience), cur.salience);
        let active = p.active.unwrap_or(cur.active);
        let hash = Self::content_hash(&body);
        let now = fmt(Utc::now());
        sqlx::query(
            "UPDATE memories SET title=?, body=?, tags_json=?, entities_json=?, confidence=?, \
             salience=?, active=?, content_hash=?, version=version+1, updated_at=? \
             WHERE id=? AND workspace_id=?",
        )
        .bind(&title)
        .bind(&body)
        .bind(jstr(&tags))
        .bind(jstr(&entities))
        .bind(confidence as f64)
        .bind(salience as f64)
        .bind(active as i64)
        .bind(&hash)
        .bind(&now)
        .bind(id)
        .bind(ws)
        .execute(&mut *tx)
        .await
        .map_err(dberr_unique("memory.update", DUPLICATE_MEMORY))?;
        let m = get_conn(&mut tx, ws, id).await?;
        if fts && fts_put_guarded(&mut tx, &m.id, &m.workspace_id, &m.title, &m.body).await {
            fts_state_advance_if_clean_conn(&mut tx).await;
        } else {
            fts_state_mark_dirty_conn(&mut tx).await;
        }
        tx.commit().await.map_err(dberr("memory.update"))?;
        Ok(m)
    }

    pub async fn forget(&self, ws: &str, id: &str) -> Result<()> {
        let now = fmt(Utc::now());
        sqlx::query("UPDATE memories SET active=0, updated_at=? WHERE id=? AND workspace_id=?")
            .bind(&now)
            .bind(id)
            .bind(ws)
            .execute(&self.pool)
            .await
            .map_err(dberr("memory.forget"))?;
        Ok(())
    }

    pub async fn supersede(&self, ws: &str, old: &str, new: &str) -> Result<()> {
        let now = fmt(Utc::now());
        sqlx::query(
            "UPDATE memories SET active=0, superseded_by=?, updated_at=? WHERE id=? AND workspace_id=?",
        )
        .bind(new)
        .bind(&now)
        .bind(old)
        .bind(ws)
        .execute(&self.pool)
        .await
        .map_err(dberr("memory.supersede"))?;
        Ok(())
    }

    /// Count a recall of each hit. ONE statement for the whole hit list (it
    /// used to be one autocommit UPDATE per hit — a `recall_brief` took the
    /// write lock up to ~48 times). An id listed twice counts once.
    pub async fn bump_access(&self, ws: &str, ids: &[String]) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let ids_json = serde_json::to_string(ids)
            .map_err(|e| Error::Internal(format!("memory.bump_access: {e}")))?;
        sqlx::query(
            "UPDATE memories SET access_count=access_count+1, last_accessed_at=? \
             WHERE workspace_id=? AND id IN (SELECT value FROM json_each(?))",
        )
        .bind(fmt(Utc::now()))
        .bind(ws)
        .bind(ids_json)
        .execute(&self.pool)
        .await
        .map_err(dberr("memory.bump_access"))?;
        Ok(())
    }

    // -- links / graph --

    pub async fn link(
        &self,
        src: &str,
        dst: &str,
        rel: &str,
        weight: f32,
        certainty: Option<&str>,
    ) -> Result<()> {
        let now = fmt(Utc::now());
        let weight = sanitize_score(weight, 1.0);
        sqlx::query(
            "INSERT OR REPLACE INTO memory_links(src_id,dst_id,rel,weight,certainty,created_at) \
             VALUES(?,?,?,?,?,?)",
        )
        .bind(src)
        .bind(dst)
        .bind(rel)
        .bind(weight as f64)
        .bind(certainty)
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(dberr("memory.link"))?;
        Ok(())
    }

    /// Upsert a batch of memory links in ONE write transaction.
    pub async fn link_batch(&self, links: &[MemoryLink]) -> Result<()> {
        if links.is_empty() {
            return Ok(());
        }
        let now = fmt(Utc::now());
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(dberr("memory.link_batch"))?;
        // 6 binds per row -> 150 rows = 900 binds (under SQLite's 999 limit).
        for chunk in links.chunks(150) {
            let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                "INSERT OR REPLACE INTO memory_links(src_id,dst_id,rel,weight,certainty,created_at) ",
            );
            qb.push_values(chunk, |mut b, l| {
                b.push_bind(&l.src_id)
                    .push_bind(&l.dst_id)
                    .push_bind(&l.rel)
                    .push_bind(sanitize_score(l.weight, 1.0) as f64)
                    .push_bind(&l.certainty)
                    .push_bind(&now);
            });
            qb.build()
                .execute(&mut *tx)
                .await
                .map_err(dberr("memory.link_batch"))?;
        }
        tx.commit().await.map_err(dberr("memory.link_batch"))?;
        Ok(())
    }

    pub async fn links_of(&self, ws: &str, id: &str) -> Result<Vec<MemoryLink>> {
        let rows = sqlx::query(
            "SELECT l.src_id, l.dst_id, l.rel, l.weight, l.certainty FROM memory_links l \
             JOIN memories m ON m.id = l.src_id \
             WHERE (l.src_id = ? OR l.dst_id = ?) AND m.workspace_id = ?",
        )
        .bind(id)
        .bind(id)
        .bind(ws)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("memory.links_of"))?;
        Ok(rows.iter().map(row_to_link).collect())
    }

    /// Filter visibility before the node cap so private rows cannot hide shared rows.
    pub async fn graph_nodes_visible(
        &self,
        ws: &str,
        collection: Option<&str>,
        viewer: Option<&str>,
    ) -> Result<Vec<(String, String, String, String)>> {
        let mut sql = String::from(
            "SELECT id, title, kind, collection FROM memories WHERE workspace_id = ? AND active = 1",
        );
        if viewer.is_some() {
            sql.push_str(" AND (visibility = 'shared' OR created_by = ?)");
        }
        if collection.is_some() {
            sql.push_str(" AND collection = ?");
        }
        sql.push_str(" LIMIT 5000");
        let mut q = sqlx::query(sqlx::AssertSqlSafe(sql.as_str())).bind(ws);
        if let Some(viewer) = viewer {
            q = q.bind(viewer);
        }
        if let Some(c) = collection {
            q = q.bind(c);
        }
        let rows = q
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("memory.graph_nodes"))?;
        Ok(rows
            .iter()
            .map(|r| {
                (
                    r.get::<String, _>("id"),
                    r.get::<String, _>("title"),
                    r.get::<String, _>("kind"),
                    r.get::<String, _>("collection"),
                )
            })
            .collect())
    }

    /// Edges are visible only when both endpoints belong to the workspace and
    /// are visible to the viewer. `None` is reserved for root/internal callers.
    pub async fn links_visible(
        &self,
        ws: &str,
        id: Option<&str>,
        viewer: Option<&str>,
    ) -> Result<Vec<MemoryLink>> {
        let rows = if let Some(id) = id {
            // Split into UNION so SQLite uses PK(src_id, ...) on the first leg
            // and idx_memory_links_dst(dst_id) on the second instead of a scan.
            sqlx::query(
                "SELECT l.src_id, l.dst_id, l.rel, l.weight, l.certainty FROM memory_links l
                 JOIN memories s ON s.id=l.src_id JOIN memories d ON d.id=l.dst_id
                 WHERE l.src_id=?2 AND s.workspace_id=?1 AND d.workspace_id=?1
                 AND (?3 IS NULL OR ((s.visibility='shared' OR s.created_by=?3)
                                    AND (d.visibility='shared' OR d.created_by=?3)))
                 UNION
                 SELECT l.src_id, l.dst_id, l.rel, l.weight, l.certainty FROM memory_links l
                 JOIN memories s ON s.id=l.src_id JOIN memories d ON d.id=l.dst_id
                 WHERE l.dst_id=?2 AND s.workspace_id=?1 AND d.workspace_id=?1
                 AND (?3 IS NULL OR ((s.visibility='shared' OR s.created_by=?3)
                                    AND (d.visibility='shared' OR d.created_by=?3)))",
            )
            .bind(ws)
            .bind(id)
            .bind(viewer)
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("memory.links_visible"))?
        } else {
            sqlx::query(
                "SELECT l.src_id, l.dst_id, l.rel, l.weight, l.certainty FROM memory_links l
                 JOIN memories s ON s.id=l.src_id JOIN memories d ON d.id=l.dst_id
                 WHERE s.workspace_id=?1 AND d.workspace_id=?1
                 AND (?2 IS NULL OR ((s.visibility='shared' OR s.created_by=?2)
                                    AND (d.visibility='shared' OR d.created_by=?2)))",
            )
            .bind(ws)
            .bind(viewer)
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("memory.links_visible"))?
        };
        Ok(rows.iter().map(row_to_link).collect())
    }

    // -- governance (0056_memory_lifecycle.sql) ---------------------------------

    /// Transition a memory's lifecycle state. Valid transitions are enforced by
    /// the service layer; the repo blindly writes the requested state.
    pub async fn set_state(&self, ws: &str, id: &str, state: &str) -> Result<Memory> {
        let now = fmt(Utc::now());
        sqlx::query("UPDATE memories SET state=?, updated_at=? WHERE id=? AND workspace_id=?")
            .bind(state)
            .bind(&now)
            .bind(id)
            .bind(ws)
            .execute(&self.pool)
            .await
            .map_err(dberr("memory.set_state"))?;
        self.get(ws, id).await
    }

    /// An unguessable single-use undo token: SHA-256 over three ULIDs (each
    /// carrying 80 bits from the thread CSPRNG — 240 random bits in all). It
    /// used to hash only (id, ws, epoch, nanos), which an observer of the
    /// forget could reconstruct (S7-06).
    fn mint_undo_token() -> String {
        use sha2::{Digest, Sha256};
        let seed = format!("{}{}{}", new_id(), new_id(), new_id());
        hex::encode(Sha256::digest(seed.as_bytes()))
    }

    /// Soft-delete a memory: set `active=0`, `forgotten_at`, and mint an opaque
    /// `undo_token`. The state and `active` flag it had are kept in
    /// `prev_state` (0190) and `prev_active` (0192) for the undo — only on the
    /// FIRST forget, so re-forgetting a forgotten row never records its interim
    /// `stale`/inactive. Returns the token so the caller can hand it to the
    /// client.
    pub async fn soft_forget(&self, ws: &str, id: &str) -> Result<String> {
        // Verify the row exists in this workspace first (returns NotFound if absent).
        let _ = self.get(ws, id).await?;
        let now = fmt(Utc::now());
        let epoch = Utc::now().timestamp();
        let token = Self::mint_undo_token();
        sqlx::query(
            "UPDATE memories SET active=0, \
             prev_state = CASE WHEN forgotten_at IS NULL THEN state ELSE prev_state END, \
             prev_active = CASE WHEN forgotten_at IS NULL THEN active ELSE prev_active END, \
             forgotten_at=?, undo_token=?, state='stale', updated_at=? \
             WHERE id=? AND workspace_id=?",
        )
        .bind(epoch)
        .bind(&token)
        .bind(&now)
        .bind(id)
        .bind(ws)
        .execute(&self.pool)
        .await
        .map_err(dberr("memory.soft_forget"))?;
        Ok(token)
    }

    /// Undo a soft-delete: clear `forgotten_at` and `undo_token` and restore the
    /// state the memory had before the forget (`prev_state`; `accepted` for a
    /// row forgotten by an older build). A pending `suggested` memory therefore
    /// stays pending (its review item is still open), and a `contradicted` one
    /// stays inactive — undo must not reverse a merge/supersede decision.
    /// Returns the restored memory.
    pub async fn undo_forget(&self, ws: &str, undo_token: &str) -> Result<Memory> {
        self.undo_forget_scoped(ws, None, undo_token).await
    }

    /// [`Self::undo_forget`] pinned to memory `id` when given: the
    /// `/memory/{mid}/forget/undo` route restores ONLY `mid`, never whatever
    /// row the token names (S7-307).
    pub async fn undo_forget_scoped(
        &self,
        ws: &str,
        id: Option<&str>,
        undo_token: &str,
    ) -> Result<Memory> {
        // One guarded write: the token, the forget and the window are checked
        // IN the UPDATE, so a second (double-click / chip + toast) undo with
        // the same token matches nothing instead of re-running the restore on
        // a row whose `prev_state` the first undo already consumed (that read
        // as `accepted` and promoted a pending memory past review), and an
        // undo racing a re-forget never clears the new forget's token.
        // Tokens expire with the undo window (measured from `forgotten_at`).
        // `active` comes back as it was (`prev_active`, 0192); rows forgotten
        // by an older build derive it from the restored state.
        let oldest = Utc::now().timestamp() - UNDO_FORGET_WINDOW_SECS;
        let now = fmt(Utc::now());
        let row = sqlx::query(
            "UPDATE memories SET \
             active = COALESCE(prev_active, COALESCE(prev_state, 'accepted') <> 'contradicted'), \
             state = COALESCE(prev_state, 'accepted'), prev_state = NULL, prev_active = NULL, \
             forgotten_at=NULL, undo_token=NULL, updated_at=? \
             WHERE undo_token=? AND workspace_id=? AND forgotten_at IS NOT NULL \
             AND forgotten_at >= ? AND (? IS NULL OR id = ?) RETURNING id",
        )
        .bind(&now)
        .bind(undo_token)
        .bind(ws)
        .bind(oldest)
        .bind(id)
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(dberr("memory.undo_forget"))?
        .ok_or_else(|| Error::NotFound("undo token not found, expired or already used".into()))?;
        let id: String = row.get("id");
        self.get(ws, &id).await
    }

    /// Record merge provenance on a memory (the merged row). Also marks every
    /// OTHER source memory `contradicted` + sets its `superseded_by`. A source
    /// that IS the merged row (the merged text deduplicated onto it) keeps its
    /// active state — deactivating it would make the merged knowledge vanish
    /// (S7-02). One write transaction: provenance and sources move together.
    pub async fn record_merge(
        &self,
        ws: &str,
        merged_id: &str,
        source_ids: &[String],
        provenance_json: &str,
    ) -> Result<()> {
        let now = fmt(Utc::now());
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(dberr("memory.record_merge"))?;
        sqlx::query(
            "UPDATE memories SET provenance_json=?, updated_at=? WHERE id=? AND workspace_id=?",
        )
        .bind(provenance_json)
        .bind(&now)
        .bind(merged_id)
        .bind(ws)
        .execute(&mut *tx)
        .await
        .map_err(dberr("memory.record_merge.provenance"))?;
        let to_supersede: Vec<&str> = source_ids
            .iter()
            .map(String::as_str)
            .filter(|s| *s != merged_id)
            .collect();
        for chunk in to_supersede.chunks(500) {
            let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                "UPDATE memories SET active=0, state='contradicted', superseded_by=",
            );
            qb.push_bind(merged_id);
            qb.push(", updated_at=");
            qb.push_bind(&now);
            qb.push(" WHERE workspace_id=");
            qb.push_bind(ws);
            qb.push(" AND id IN (");
            let mut sep = qb.separated(", ");
            for src in chunk {
                sep.push_bind(*src);
            }
            qb.push(")");
            qb.build()
                .execute(&mut *tx)
                .await
                .map_err(dberr("memory.record_merge.source"))?;
        }
        tx.commit().await.map_err(dberr("memory.record_merge"))
    }

    /// Record split provenance on a set of child memories and mark the parent
    /// `contradicted` + point it at the first child (as `superseded_by`). The
    /// parent never supersedes itself: a child id equal to the parent is
    /// refused (S7-02). One write transaction.
    pub async fn record_split(
        &self,
        ws: &str,
        parent_id: &str,
        child_ids: &[String],
        provenance_json: &str,
    ) -> Result<()> {
        if child_ids.is_empty() || child_ids.iter().any(|c| c == parent_id) {
            return Err(Error::Invalid(
                "a split part may not equal the parent memory".into(),
            ));
        }
        let now = fmt(Utc::now());
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(dberr("memory.record_split"))?;
        for chunk in child_ids.chunks(500) {
            let mut qb =
                sqlx::QueryBuilder::<sqlx::Sqlite>::new("UPDATE memories SET provenance_json=");
            qb.push_bind(provenance_json);
            qb.push(", updated_at=");
            qb.push_bind(&now);
            qb.push(" WHERE workspace_id=");
            qb.push_bind(ws);
            qb.push(" AND id IN (");
            let mut sep = qb.separated(", ");
            for child in chunk {
                sep.push_bind(child);
            }
            qb.push(")");
            qb.build()
                .execute(&mut *tx)
                .await
                .map_err(dberr("memory.record_split.child"))?;
        }
        sqlx::query(
            "UPDATE memories SET active=0, state='contradicted', superseded_by=?, \
             updated_at=? WHERE id=? AND workspace_id=?",
        )
        .bind(&child_ids[0])
        .bind(&now)
        .bind(parent_id)
        .bind(ws)
        .execute(&mut *tx)
        .await
        .map_err(dberr("memory.record_split.parent"))?;
        tx.commit().await.map_err(dberr("memory.record_split"))
    }

    // -- governed import ---------------------------------------------------------

    /// Persist a governed-import record (after the memories themselves are created).
    pub async fn create_governed_import(
        &self,
        ws: &str,
        kind: &str,
        label: &str,
        memory_ids: &[String],
        by: &str,
    ) -> Result<GovernedImport> {
        let id = new_id();
        let now = fmt(Utc::now());
        let ids_json = jstr(&memory_ids);
        sqlx::query(
            "INSERT INTO governed_imports \
             (id,workspace_id,kind,label,memory_ids_json,imported_by,imported_at) \
             VALUES (?,?,?,?,?,?,?)",
        )
        .bind(&id)
        .bind(ws)
        .bind(kind)
        .bind(label)
        .bind(&ids_json)
        .bind(by)
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(dberr("governed_import.create"))?;
        Ok(GovernedImport {
            id,
            workspace_id: ws.into(),
            kind: kind.into(),
            label: label.into(),
            memory_ids: memory_ids.to_vec(),
            imported_by: by.into(),
            imported_at: now,
            reverted_at: None,
        })
    }

    /// List governed imports for a workspace (most recent first).
    pub async fn list_governed_imports(&self, ws: &str) -> Result<Vec<GovernedImport>> {
        let sql = format!(
            "SELECT {GOVERNED_IMPORT_COLS} FROM governed_imports WHERE workspace_id=? ORDER BY imported_at DESC"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(ws)
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("governed_import.list"))?;
        rows.iter().map(row_to_governed_import).collect()
    }
}

fn row_to_link(r: &sqlx::sqlite::SqliteRow) -> MemoryLink {
    MemoryLink {
        src_id: r.get("src_id"),
        dst_id: r.get("dst_id"),
        rel: r.get("rel"),
        weight: sanitize_score(r.get::<f64, _>("weight") as f32, 1.0),
        certainty: r.get("certainty"),
    }
}

fn row_to_governed_import(r: &sqlx::sqlite::SqliteRow) -> Result<GovernedImport> {
    let ids_json: String = r.get("memory_ids_json");
    let memory_ids: Vec<String> = serde_json::from_str(&ids_json).unwrap_or_default();
    Ok(GovernedImport {
        id: r.get("id"),
        workspace_id: r.get("workspace_id"),
        kind: r.get("kind"),
        label: r.get("label"),
        memory_ids,
        imported_by: r.get("imported_by"),
        imported_at: r.get("imported_at"),
        reverted_at: r.get("reverted_at"),
    })
}

// ---------------------------------------------------------------------------
// FTS5 keyword index (Vault v2). A standalone, app-maintained FTS5 table —
// `memories_fts(mid, ws, title, body)`. Created at runtime (not in a migration)
// so a SQLite build without FTS5 degrades to the existing LIKE search instead of
// aborting migrations. Callers check `ensure_fts()` once and fall back to
// `search_keyword` when it returns `false`.
// ---------------------------------------------------------------------------

/// Tokenize free text into a safe FTS5 MATCH expression: each ≥2-char alnum term
/// is quoted (so `:`/`-`/`*`/`(` can't be a MATCH syntax error) and OR-joined,
/// matching `search_keyword`'s any-term semantics. `None` when there are no terms.
fn fts_match_query(query: &str) -> Option<String> {
    let terms: Vec<String> = query
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| s.len() >= 2)
        .map(|s| format!("\"{s}\""))
        .collect();
    if terms.is_empty() {
        None
    } else {
        Some(terms.join(" OR "))
    }
}

/// Upsert one memory's FTS row through the `mid → rowid` map on `conn`
/// (an open transaction).
async fn fts_put_conn(
    conn: &mut sqlx::SqliteConnection,
    mid: &str,
    ws: &str,
    title: &str,
    body: &str,
) -> std::result::Result<(), sqlx::Error> {
    let rid: Option<i64> = sqlx::query_scalar("SELECT rid FROM memories_fts_ids WHERE mid = ?")
        .bind(mid)
        .fetch_optional(&mut *conn)
        .await?;
    if let Some(rid) = rid {
        let n = sqlx::query("UPDATE memories_fts SET ws = ?, title = ?, body = ? WHERE rowid = ?")
            .bind(ws)
            .bind(title)
            .bind(body)
            .bind(rid)
            .execute(&mut *conn)
            .await?
            .rows_affected();
        if n > 0 {
            return Ok(());
        }
    }
    let ins = sqlx::query("INSERT INTO memories_fts (mid, ws, title, body) VALUES (?,?,?,?)")
        .bind(mid)
        .bind(ws)
        .bind(title)
        .bind(body)
        .execute(&mut *conn)
        .await?;
    sqlx::query("INSERT OR REPLACE INTO memories_fts_ids (mid, rid) VALUES (?, ?)")
        .bind(mid)
        .bind(ins.last_insert_rowid())
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Delete one memory's FTS row + map entry on `conn` (an open transaction).
async fn fts_del_conn(
    conn: &mut sqlx::SqliteConnection,
    mid: &str,
) -> std::result::Result<(), sqlx::Error> {
    let rid: Option<i64> = sqlx::query_scalar("SELECT rid FROM memories_fts_ids WHERE mid = ?")
        .bind(mid)
        .fetch_optional(&mut *conn)
        .await?;
    if let Some(rid) = rid {
        sqlx::query("DELETE FROM memories_fts WHERE rowid = ?")
            .bind(rid)
            .execute(&mut *conn)
            .await?;
        sqlx::query("DELETE FROM memories_fts_ids WHERE mid = ?")
            .bind(mid)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

/// [`fts_put_conn`] under a SAVEPOINT inside the caller's write transaction:
/// the index write commits WITH the memory row, and an index failure rolls
/// back only itself (the memory still saves; [`MemoriesRepo::reconcile_fts`]
/// repairs the gap on the next start) instead of failing the user's save.
/// Returns `true` when the FTS write succeeded.
async fn fts_put_guarded(
    conn: &mut sqlx::SqliteConnection,
    mid: &str,
    ws: &str,
    title: &str,
    body: &str,
) -> bool {
    if sqlx::query("SAVEPOINT memory_fts")
        .execute(&mut *conn)
        .await
        .is_err()
    {
        return false;
    }
    let ok = match fts_put_conn(conn, mid, ws, title, body).await {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!(memory = mid, error = %e, "memory FTS write failed; reconciled on next start");
            if let Err(re) = sqlx::query("ROLLBACK TO memory_fts")
                .execute(&mut *conn)
                .await
            {
                tracing::warn!(memory = mid, error = %re, "memory FTS savepoint rollback failed");
            }
            false
        }
    };
    if let Err(e) = sqlx::query("RELEASE memory_fts").execute(&mut *conn).await {
        tracing::warn!(memory = mid, error = %e, "memory FTS savepoint release failed");
    }
    ok
}

/// Stamp the lightweight persistent FTS sync marker clean (`dirty = 0`) with
/// the current `memories` row count and `MAX(updated_at)`.
async fn fts_state_write_clean_conn(
    conn: &mut sqlx::SqliteConnection,
) -> std::result::Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO memories_fts_state (id, dirty, row_count, max_updated_at)
         VALUES (
             1,
             0,
             (SELECT COUNT(*) FROM memories),
             (SELECT IFNULL(MAX(updated_at), '') FROM memories)
         )
         ON CONFLICT(id) DO UPDATE SET
             dirty = 0,
             row_count = excluded.row_count,
             max_updated_at = excluded.max_updated_at",
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Advance `(row_count, max_updated_at)` in `memories_fts_state` when the
/// index is already marked clean (`dirty = 0`). Leaves `dirty = 1` intact if
/// a prior unindexed write or failed savepoint still needs reconciliation.
async fn fts_state_advance_if_clean_conn(conn: &mut sqlx::SqliteConnection) {
    if let Err(e) = sqlx::query(
        "UPDATE memories_fts_state
         SET row_count = (SELECT COUNT(*) FROM memories),
             max_updated_at = (SELECT IFNULL(MAX(updated_at), '') FROM memories)
         WHERE id = 1 AND dirty = 0",
    )
    .execute(&mut *conn)
    .await
    {
        tracing::debug!(error = %e, "memories_fts_state advance skipped");
    }
}

/// Mark the persistent FTS sync state dirty so the next startup warmup falls
/// back to full corpus reconciliation.
async fn fts_state_mark_dirty_conn(conn: &mut sqlx::SqliteConnection) {
    if let Err(e) = sqlx::query("UPDATE memories_fts_state SET dirty = 1 WHERE id = 1")
        .execute(&mut *conn)
        .await
    {
        tracing::warn!(error = %e, "memories_fts_state mark dirty failed");
    }
}

impl MemoriesRepo {
    /// Create the FTS5 index if this SQLite build supports it, returning whether
    /// FTS5 is available. Idempotent; backfills any not-yet-indexed memories on
    /// first creation. A build without FTS5 returns `Ok(false)` (→ LIKE fallback)
    /// rather than erroring.
    pub async fn ensure_fts(&self) -> Result<bool> {
        let created = sqlx::query(
            "CREATE VIRTUAL TABLE IF NOT EXISTS memories_fts USING fts5(\
             mid UNINDEXED, ws UNINDEXED, title, body, tokenize='porter unicode61')",
        )
        .execute(&self.pool)
        .await;
        if let Err(e) = created {
            // Only a build WITHOUT FTS5 is a permanent "no" (→ LIKE fallback).
            // Anything else (SQLITE_BUSY past the busy timeout while boot
            // tasks hold the writer, an IO hiccup) is transient: an `Err` the
            // caller retries, never a cached "unavailable" (S7-308).
            if e.to_string().contains("no such module") {
                return Ok(false);
            }
            return Err(dberr("memory.ensure_fts")(e));
        }
        // Without the map every index write would fail: transient, retried.
        self.ensure_fts_map()
            .await
            .map_err(dberr("memory.ensure_fts_map"))?;
        // Once per daemon: fast-path clean restarts using the persistent sync
        // marker (Codex #9), falling back to full corpus reconciliation only
        // when counts/updated_at/dirty state disagree. A failed repair leaves
        // FTS usable.
        match self.reconcile_fts_if_needed().await {
            Ok(0) => {}
            Ok(n) => tracing::info!(repaired = n, "memory FTS index reconciled"),
            Err(e) => tracing::warn!(error = %e, "memory FTS reconcile failed"),
        }
        Ok(true)
    }

    /// The `mid → FTS rowid` map every index write goes through (perf
    /// r3-01-04): `mid` is an UNINDEXED FTS column, so `DELETE … WHERE mid = ?`
    /// scanned the whole index on every memory upsert (~10 ms at 5k memories,
    /// holding the writer). Derived data, created at runtime like the index.
    ///
    /// Also maintains the single-row `memories_fts_state` marker so clean
    /// restarts skip joining and comparing every memory body against FTS5
    /// (Codex #9).
    ///
    /// Backfill ONCE: an empty index is bulk-filled from `memories` (a full
    /// O(n) INSERT…SELECT; the old per-row `WHERE NOT EXISTS` was O(n²)); an
    /// index built before the map existed gets its map in one scan, keeping the
    /// newest row per memory and dropping duplicates.
    async fn ensure_fts_map(&self) -> std::result::Result<(), sqlx::Error> {
        let ready: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='memories_fts_ids' AND type='table') \
             AND EXISTS(SELECT 1 FROM sqlite_master WHERE name='idx_memories_fts_ids_rid' AND type='index') \
             AND EXISTS(SELECT 1 FROM sqlite_master WHERE name='memories_fts_state' AND type='table')",
        )
        .fetch_one(&self.pool)
        .await?;
        if ready {
            return Ok(());
        }
        let mut tx = self.pool.begin().await?;
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='memories_fts_ids' AND type='table')",
        )
        .fetch_one(&mut *tx)
        .await?;
        let mut backfilled_clean = false;
        if !exists {
            sqlx::query(
                "CREATE TABLE memories_fts_ids (mid TEXT PRIMARY KEY, rid INTEGER NOT NULL)",
            )
            .execute(&mut *tx)
            .await?;
            let empty: bool = sqlx::query_scalar("SELECT NOT EXISTS(SELECT 1 FROM memories_fts)")
                .fetch_one(&mut *tx)
                .await?;
            if empty {
                sqlx::query(
                    "INSERT INTO memories_fts (mid, ws, title, body) \
                     SELECT id, workspace_id, title, body FROM memories",
                )
                .execute(&mut *tx)
                .await?;
                backfilled_clean = true;
            }
            sqlx::query(
                "INSERT OR REPLACE INTO memories_fts_ids (mid, rid) \
                 SELECT mid, rowid FROM memories_fts ORDER BY rowid",
            )
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "DELETE FROM memories_fts WHERE rowid NOT IN (SELECT rid FROM memories_fts_ids)",
            )
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query("CREATE INDEX IF NOT EXISTS idx_memories_fts_ids_rid ON memories_fts_ids(rid)")
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS memories_fts_state (
                 id INTEGER PRIMARY KEY CHECK (id = 1),
                 dirty INTEGER NOT NULL DEFAULT 1,
                 row_count INTEGER NOT NULL DEFAULT 0,
                 max_updated_at TEXT NOT NULL DEFAULT ''
             )",
        )
        .execute(&mut *tx)
        .await?;
        if backfilled_clean {
            fts_state_write_clean_conn(&mut tx).await?;
        }
        tx.commit().await
    }

    /// Lightweight read-only clean-restart check (Codex #9): true when the
    /// persistent `memories_fts_state` marker is clean (`dirty = 0`) and agrees
    /// with the current `memories`, `memories_fts_ids`, and `memories_fts` row
    /// counts plus `MAX(memories.updated_at)` — avoiding an O(corpus) join and
    /// body comparison on every clean daemon boot.
    pub async fn is_fts_clean_fast(&self) -> std::result::Result<bool, sqlx::Error> {
        let clean: Option<i64> = sqlx::query_scalar(
            "SELECT CASE
                 WHEN s.dirty = 0
                      AND s.row_count = (SELECT COUNT(*) FROM memories)
                      AND s.row_count = (SELECT COUNT(*) FROM memories_fts_ids)
                      AND s.row_count = (SELECT COUNT(*) FROM memories_fts)
                      AND s.max_updated_at = (SELECT IFNULL(MAX(updated_at), '') FROM memories)
                 THEN 1
                 ELSE 0
             END
             FROM memories_fts_state s
             WHERE s.id = 1",
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(clean == Some(1))
    }

    /// Startup FTS warmup check: skips full corpus body comparison when the
    /// persistent sync marker proves a clean restart, otherwise runs
    /// [`Self::reconcile_fts`].
    async fn reconcile_fts_if_needed(&self) -> std::result::Result<u64, sqlx::Error> {
        if self.is_fts_clean_fast().await? {
            return Ok(0);
        }
        self.reconcile_fts().await
    }

    /// Upsert a memory's text into the FTS index: an UPDATE by rowid through
    /// the map when indexed, else INSERT + map row — one transaction (it used
    /// to be two autocommit writes around a whole-index scan). Silent no-op
    /// when FTS5 is unavailable. Saves/updates index inside their own
    /// transaction ([`Self::save_one`]); this is for out-of-band callers.
    pub async fn fts_index(&self, mid: &str, ws: &str, title: &str, body: &str) -> Result<()> {
        let put = async {
            let mut tx = self.pool.begin().await?;
            fts_put_conn(&mut tx, mid, ws, title, body).await?;
            fts_state_mark_dirty_conn(&mut tx).await;
            tx.commit().await
        };
        let _: std::result::Result<(), sqlx::Error> = put.await;
        Ok(())
    }

    /// Remove a memory from the FTS index (by rowid through the map; the old
    /// scan only when the map was never built on this DB).
    pub async fn fts_remove(&self, mid: &str) -> Result<()> {
        let del = async {
            let mut tx = self.pool.begin().await?;
            fts_del_conn(&mut tx, mid).await?;
            fts_state_mark_dirty_conn(&mut tx).await;
            tx.commit().await
        };
        let res: std::result::Result<(), sqlx::Error> = del.await;
        if res.is_err() {
            let _ = sqlx::query("DELETE FROM memories_fts WHERE mid = ?")
                .bind(mid)
                .execute(&self.pool)
                .await;
            let _ = sqlx::query("UPDATE memories_fts_state SET dirty = 1 WHERE id = 1")
                .execute(&self.pool)
                .await;
        }
        Ok(())
    }

    /// Repair drift between `memories` and the FTS index (+ its rowid map),
    /// in ONE `BEGIN IMMEDIATE` transaction. The index mirrors EVERY memory
    /// row (search filters `active` itself), so this:
    ///
    /// 1. drops map rows pointing at a vanished FTS row, and FTS/map rows of
    ///    memories that no longer exist (hard deletes, workspace cascades);
    /// 2. indexes every memory missing from the map (a crash or a failed FTS
    ///    write left it unindexed — search would silently never find it);
    /// 3. rewrites FTS rows whose text no longer matches the memory.
    ///
    /// Always runs the full corpus drift check (used as the explicit repair
    /// path and as the fallback when [`Self::is_fts_clean_fast`] disagrees),
    /// and stamps `memories_fts_state` clean afterwards. Returns how many rows
    /// were repaired.
    pub async fn reconcile_fts(&self) -> std::result::Result<u64, sqlx::Error> {
        // Fast read-only drift probe on the reader pool first: when the FTS
        // index is already in sync, avoid taking `BEGIN IMMEDIATE` for repair
        // writes (only stamping `memories_fts_state` once if not yet marked clean).
        let has_drift: bool = sqlx::query_scalar(
            "SELECT
                EXISTS(SELECT 1 FROM memories_fts_ids WHERE rid NOT IN (SELECT rowid FROM memories_fts))
                OR EXISTS(SELECT 1 FROM memories_fts_ids WHERE mid NOT IN (SELECT id FROM memories))
                OR EXISTS(SELECT 1 FROM memories_fts WHERE rowid NOT IN (SELECT rid FROM memories_fts_ids))
                OR EXISTS(SELECT 1 FROM memories WHERE id NOT IN (SELECT mid FROM memories_fts_ids))
                OR EXISTS(
                    SELECT 1 FROM memories m
                    JOIN memories_fts_ids i ON i.mid = m.id
                    JOIN memories_fts f ON f.rowid = i.rid
                    WHERE f.ws IS NOT m.workspace_id OR f.title IS NOT m.title OR f.body IS NOT m.body
                )",
        )
        .fetch_one(&self.pool)
        .await?;
        if !has_drift {
            if !self.is_fts_clean_fast().await.unwrap_or(false) {
                let mut tx = self.pool.begin().await?;
                fts_state_write_clean_conn(&mut tx).await?;
                tx.commit().await?;
            }
            return Ok(0);
        }
        let mut tx = self.pool.begin().await?;
        let mut fixed = 0;
        fixed += sqlx::query(
            "DELETE FROM memories_fts_ids WHERE rid NOT IN (SELECT rowid FROM memories_fts)",
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        fixed += sqlx::query(
            "DELETE FROM memories_fts WHERE rowid IN (SELECT rid FROM memories_fts_ids \
             WHERE mid NOT IN (SELECT id FROM memories))",
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        sqlx::query("DELETE FROM memories_fts_ids WHERE mid NOT IN (SELECT id FROM memories)")
            .execute(&mut *tx)
            .await?;
        // Unmapped FTS rows are unreachable through the map (a pre-map crash
        // remnant): drop them so a re-index can't leave a ghost duplicate.
        fixed += sqlx::query(
            "DELETE FROM memories_fts WHERE rowid NOT IN (SELECT rid FROM memories_fts_ids)",
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        // FTS5 hands out rowid = max+1, so everything above the current max
        // was inserted by the backfill below.
        let max: i64 = sqlx::query_scalar("SELECT IFNULL(MAX(rowid), 0) FROM memories_fts")
            .fetch_one(&mut *tx)
            .await?;
        let missing = sqlx::query(
            "INSERT INTO memories_fts (mid, ws, title, body) \
             SELECT id, workspace_id, title, body FROM memories \
             WHERE id NOT IN (SELECT mid FROM memories_fts_ids)",
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if missing > 0 {
            sqlx::query(
                "INSERT OR REPLACE INTO memories_fts_ids (mid, rid) \
                 SELECT mid, rowid FROM memories_fts WHERE rowid > ?",
            )
            .bind(max)
            .execute(&mut *tx)
            .await?;
        }
        fixed += missing;
        let stale: Vec<(i64, String, String, String)> = sqlx::query_as(
            "SELECT i.rid, m.workspace_id, m.title, m.body FROM memories m \
             JOIN memories_fts_ids i ON i.mid = m.id JOIN memories_fts f ON f.rowid = i.rid \
             WHERE f.ws IS NOT m.workspace_id OR f.title IS NOT m.title OR f.body IS NOT m.body",
        )
        .fetch_all(&mut *tx)
        .await?;
        for (rid, ws, title, body) in &stale {
            sqlx::query("UPDATE memories_fts SET ws = ?, title = ?, body = ? WHERE rowid = ?")
                .bind(ws)
                .bind(title)
                .bind(body)
                .bind(rid)
                .execute(&mut *tx)
                .await?;
        }
        fixed += stale.len() as u64;
        fts_state_write_clean_conn(&mut tx).await?;
        tx.commit().await?;
        Ok(fixed)
    }

    /// FTS5 keyword search ranked by bm25 (lower = better). Mirrors
    /// `search_keyword`'s filters. Returns (memory, score) best-first; an empty
    /// query yields no matches.
    pub async fn search_fts(
        &self,
        ws: &str,
        query: &str,
        f: &SearchFilter,
    ) -> Result<Vec<(Memory, f32)>> {
        let Some(mq) = fts_match_query(query) else {
            return Ok(vec![]);
        };
        const MEMORY_M_COLS: &str = "m.id, m.workspace_id, m.collection, m.record_type, m.scope, \
            m.story_id, m.kind, m.title, m.body, m.entities_json, m.tags_json, m.source_kind, \
            m.source_ref, m.refs_json, m.confidence, m.salience, m.content_hash, m.active, \
            m.superseded_by, m.version, m.created_by, m.created_at, m.updated_at, \
            m.last_accessed_at, m.access_count, m.expires_at, m.visibility, m.state, \
            m.provenance_json, m.forgotten_at, m.undo_token";
        let mut sql = format!(
            "SELECT {MEMORY_M_COLS}, bm25(memories_fts) AS rank FROM memories_fts \
             CROSS JOIN memories m ON m.id = memories_fts.mid \
             WHERE memories_fts MATCH ? AND memories_fts.ws = ?"
        );
        if !f.include_inactive {
            sql.push_str(" AND m.active = 1");
        }
        if f.collection.is_some() {
            sql.push_str(" AND m.collection = ?");
        }
        if f.story_id.is_some() {
            sql.push_str(" AND m.story_id = ?");
        }
        sql.push_str(&f.extra_sql("m."));
        sql.push_str(" ORDER BY rank ASC LIMIT ?");
        let mut q = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(&mq)
            .bind(ws);
        if let Some(c) = &f.collection {
            q = q.bind(c);
        }
        if let Some(s) = &f.story_id {
            q = q.bind(s);
        }
        q = f.bind_extra(q);
        let lim = if f.limit > 0 {
            f.limit.clamp(1, 1000)
        } else {
            50
        };
        q = q.bind(lim);
        let rows = q
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("memory.search_fts"))?;
        let n = rows.len();
        Ok(rows
            .iter()
            .enumerate()
            .filter_map(|(i, r)| row_to_memory(r).ok().map(|m| (m, (n - i) as f32)))
            .collect())
    }
}

#[cfg(test)]
mod fts_map_tests {
    use super::*;

    async fn rows(r: &MemoriesRepo) -> Vec<(String, String)> {
        sqlx::query_as("SELECT mid, body FROM memories_fts ORDER BY mid")
            .fetch_all(&r.pool)
            .await
            .unwrap()
    }

    /// S7-308: a transient failure (here: the pool is gone) is an `Err` the
    /// service retries, not `Ok(false)` — that cached "FTS unavailable" for
    /// the daemon's lifetime and silently degraded every search to LIKE.
    #[tokio::test]
    async fn transient_fts_failure_is_an_error_not_unavailable() {
        let pool = crate::db::test_pool().await;
        let r = MemoriesRepo::new(pool.clone());
        pool.close().await;
        assert!(r.ensure_fts().await.is_err());
    }

    /// r3-01-04: an upsert replaces the memory's FTS row in place through the
    /// indexed `mid → rowid` map (no whole-index scan), removal deletes it.
    #[tokio::test]
    async fn upsert_and_remove_go_through_the_rowid_map() {
        let r = MemoriesRepo::new(crate::db::test_pool().await);
        assert!(r.ensure_fts().await.unwrap());
        r.fts_index("m1", "ws", "T", "first").await.unwrap();
        r.fts_index("m2", "ws", "T", "other").await.unwrap();
        r.fts_index("m1", "ws", "T", "second").await.unwrap();
        assert_eq!(
            rows(&r).await,
            vec![
                ("m1".to_string(), "second".to_string()),
                ("m2".to_string(), "other".to_string())
            ]
        );
        r.fts_remove("m1").await.unwrap();
        assert_eq!(
            rows(&r).await,
            vec![("m2".to_string(), "other".to_string())]
        );
        let plan: Vec<(i64, i64, i64, String)> =
            sqlx::query_as("EXPLAIN QUERY PLAN SELECT rid FROM memories_fts_ids WHERE mid = 'm2'")
                .fetch_all(&r.pool)
                .await
                .unwrap();
        assert!(
            plan.iter()
                .any(|(.., d)| d.contains("INDEX") || d.contains("PRIMARY KEY")),
            "indexed lookup, got {plan:?}"
        );
    }

    /// An index built before the map: `ensure_fts_map` builds the map once
    /// and keeps only the newest row per memory. (Driven directly: the
    /// `ensure_fts` reconcile that follows would also prune these rows, since
    /// no `memories` row `m` exists — asserted last.)
    #[tokio::test]
    async fn legacy_index_gets_its_map_built_and_deduplicated() {
        let r = MemoriesRepo::new(crate::db::test_pool().await);
        sqlx::query(
            "CREATE VIRTUAL TABLE memories_fts USING fts5(\
             mid UNINDEXED, ws UNINDEXED, title, body, tokenize='porter unicode61')",
        )
        .execute(&r.pool)
        .await
        .unwrap();
        for body in ["old", "new"] {
            sqlx::query(
                "INSERT INTO memories_fts (mid, ws, title, body) VALUES ('m', 'ws', 'T', ?)",
            )
            .bind(body)
            .execute(&r.pool)
            .await
            .unwrap();
        }
        r.ensure_fts_map().await.unwrap();
        assert_eq!(rows(&r).await, vec![("m".to_string(), "new".to_string())]);
        r.fts_index("m", "ws", "T", "newer").await.unwrap();
        assert_eq!(rows(&r).await, vec![("m".to_string(), "newer".to_string())]);
        // The index mirrors `memories`: a row for a memory that no longer
        // exists is an orphan the startup reconcile removes (map row too).
        assert!(r.ensure_fts().await.unwrap());
        assert_eq!(rows(&r).await, vec![]);
        let mapped: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM memories_fts_ids")
            .fetch_one(&r.pool)
            .await
            .unwrap();
        assert_eq!(mapped, 0);
    }

    #[tokio::test]
    async fn clean_restart_fast_path_skips_body_scan_and_falls_back_on_drift_or_repair() {
        let pool = crate::db::test_pool().await;
        sqlx::query(
            "INSERT OR IGNORE INTO workspaces (id, name, root_path, created_at) \
             VALUES ('ws', 'ws', '/tmp/ws', '2026-01-01T00:00:00Z')",
        )
        .execute(&pool)
        .await
        .unwrap();
        let r = MemoriesRepo::new(pool.clone());
        assert!(r.ensure_fts().await.unwrap());
        assert!(r.is_fts_clean_fast().await.unwrap());

        let mk = |title: &str, body: &str| NewMemory {
            collection: "product".into(),
            record_type: "item".into(),
            scope: Scope::Workspace,
            story_id: None,
            kind: "fact".into(),
            title: title.into(),
            body: body.into(),
            entities: vec![],
            tags: vec![],
            source_kind: "manual".into(),
            source_ref: None,
            refs: vec![],
            confidence: None,
            salience: None,
            visibility: "shared".into(),
        };

        // Indexed writes keep the persistent clean marker synchronized.
        let (m1, _) = r
            .save_one("ws", "u", mk("Alpha", "first indexed body"), true)
            .await
            .unwrap();
        let batch = r
            .save_batch(
                "ws",
                "u",
                vec![mk("Beta", "second body"), mk("Gamma", "third body")],
                true,
            )
            .await
            .unwrap();
        r.update_indexed(
            "ws",
            &m1.id,
            MemoryPatch {
                body: Some("updated indexed body".into()),
                ..Default::default()
            },
            true,
        )
        .await
        .unwrap();
        assert!(
            r.is_fts_clean_fast().await.unwrap(),
            "clean restart marker must remain valid after indexed save/batch/update"
        );

        // Simulated clean restart: `ensure_fts()` succeeds via the fast path.
        assert!(r.ensure_fts().await.unwrap());
        assert!(r.is_fts_clean_fast().await.unwrap());

        // An unindexed write invalidates the marker; next `ensure_fts()` falls
        // back to full reconciliation and repairs the missing row.
        let unindexed = r
            .create("ws", "u", mk("Delta", "unindexed drift body"))
            .await
            .unwrap();
        assert!(!r.is_fts_clean_fast().await.unwrap());
        assert!(r.ensure_fts().await.unwrap());
        assert!(r.is_fts_clean_fast().await.unwrap());
        assert!(rows(&r)
            .await
            .iter()
            .any(|(id, body)| id == &unindexed.id && body == "unindexed drift body"));

        // Explicit `reconcile_fts()` always repairs even covert direct-SQL body
        // corruption that left row count and `updated_at` untouched.
        let target_id = &batch[0].0.id;
        sqlx::query("UPDATE memories SET body = 'covertly modified' WHERE id = ?")
            .bind(target_id)
            .execute(&pool)
            .await
            .unwrap();
        assert!(r.is_fts_clean_fast().await.unwrap());
        let fixed = r.reconcile_fts().await.unwrap();
        assert_eq!(fixed, 1);
        assert!(rows(&r)
            .await
            .iter()
            .any(|(id, body)| id == target_id && body == "covertly modified"));
    }
}

#[cfg(test)]
mod forget_undo_tests {
    use super::*;

    async fn seed(r: &MemoriesRepo, id: &str, state: &str, active: bool) {
        sqlx::query(
            "INSERT OR IGNORE INTO workspaces (id, name, root_path, created_at) \
             VALUES ('ws', 'ws', '/tmp/ws', '2026-01-01T00:00:00Z')",
        )
        .execute(&r.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO memories (id, workspace_id, scope, kind, title, body, source_kind, \
             content_hash, created_by, created_at, updated_at, state, active) \
             VALUES (?, 'ws', 'workspace', 'fact', 'T', ?, 'manual', ?, 'u', \
             '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', ?, ?)",
        )
        .bind(id)
        .bind(format!("body {id}"))
        .bind(format!("hash {id}"))
        .bind(state)
        .bind(active)
        .execute(&r.pool)
        .await
        .unwrap();
    }

    /// data-integrity-3-01: undo restores the state the memory had, so a
    /// pending memory never skips review and a superseded one stays retired.
    #[tokio::test]
    async fn undo_restores_the_pre_forget_state() {
        let r = MemoriesRepo::new(crate::db::test_pool().await);
        for (id, state, active) in [
            ("pending", "suggested", true),
            ("merged", "contradicted", false),
            ("plain", "accepted", true),
            // backend-correctness-4-01: deactivated (DELETE / PATCH active=false)
            // but still accepted — undo must not put it back into recall.
            ("off", "accepted", false),
        ] {
            seed(&r, id, state, active).await;
            let token = r.soft_forget("ws", id).await.unwrap();
            // A second forget must not overwrite the remembered state with `stale`.
            let token = if id == "plain" {
                r.soft_forget("ws", id).await.unwrap()
            } else {
                token
            };
            let m = r.get("ws", id).await.unwrap();
            assert_eq!((m.state.as_str(), m.active), ("stale", false));
            let back = r.undo_forget("ws", &token).await.unwrap();
            assert_eq!((back.state.as_str(), back.active), (state, active), "{id}");
        }
    }

    /// data-integrity-4-01: the token is re-checked in the write, so a second
    /// undo with the same token fails and cannot turn the restored pending
    /// memory into an `accepted` one.
    #[tokio::test]
    async fn a_second_undo_with_the_same_token_fails_and_keeps_the_state() {
        let r = MemoriesRepo::new(crate::db::test_pool().await);
        seed(&r, "pending", "suggested", true).await;
        let token = r.soft_forget("ws", "pending").await.unwrap();
        let back = r.undo_forget("ws", &token).await.unwrap();
        assert_eq!((back.state.as_str(), back.active), ("suggested", true));
        let again = r.undo_forget("ws", &token).await;
        assert!(matches!(again, Err(Error::NotFound(_))), "{again:?}");
        let m = r.get("ws", "pending").await.unwrap();
        assert_eq!((m.state.as_str(), m.active), ("suggested", true));
        // A scoped undo naming another memory never restores this one.
        let token = r.soft_forget("ws", "pending").await.unwrap();
        let wrong = r.undo_forget_scoped("ws", Some("other"), &token).await;
        assert!(matches!(wrong, Err(Error::NotFound(_))), "{wrong:?}");
        assert_eq!(r.get("ws", "pending").await.unwrap().state, "stale");
    }

    #[tokio::test]
    async fn perf_guard_save_and_link_batch_bounded_sql_statements() {
        let pool = crate::db::test_pool().await;
        sqlx::query(
            "INSERT OR IGNORE INTO workspaces (id, name, root_path, created_at) \
             VALUES ('ws', 'ws', '/tmp/ws', '2026-01-01T00:00:00Z')",
        )
        .execute(&pool)
        .await
        .unwrap();
        let repo = MemoriesRepo::new(pool.clone());
        let items: Vec<NewMemory> = (0..100)
            .map(|i| NewMemory {
                collection: "product".into(),
                record_type: "item".into(),
                scope: Scope::Workspace,
                story_id: None,
                kind: "decision".into(),
                title: format!("Title {i}"),
                body: format!("Unique memory body number {i}"),
                entities: vec![],
                tags: vec![],
                source_kind: "manual".into(),
                source_ref: None,
                refs: vec![],
                confidence: Some(0.8),
                salience: Some(0.6),
                visibility: "shared".into(),
            })
            .collect();
        let started = std::time::Instant::now();
        let saved = repo
            .save_batch("ws", "u1", items.clone(), false)
            .await
            .unwrap();
        assert_eq!(saved.len(), 100);
        assert!(saved.iter().all(|(_, o)| *o == SaveOutcome::Created));

        // Second save_batch of identical items must deduplicate to Existing.
        let deduped = repo.save_batch("ws", "u1", items, false).await.unwrap();
        assert_eq!(deduped.len(), 100);
        assert!(deduped.iter().all(|(_, o)| *o == SaveOutcome::Existing));

        let links: Vec<MemoryLink> = (0..99)
            .map(|i| MemoryLink {
                src_id: saved[i].0.id.clone(),
                dst_id: saved[i + 1].0.id.clone(),
                rel: "related".into(),
                weight: 1.0,
                certainty: None,
            })
            .collect();
        repo.link_batch(&links).await.unwrap();

        let merge_sources: Vec<String> = saved[1..10].iter().map(|(m, _)| m.id.clone()).collect();
        repo.record_merge("ws", &saved[0].0.id, &merge_sources, r#"{"op":"merge"}"#)
            .await
            .unwrap();
        let child_ids: Vec<String> = saved[11..20].iter().map(|(m, _)| m.id.clone()).collect();
        repo.record_split("ws", &saved[10].0.id, &child_ids, r#"{"op":"split"}"#)
            .await
            .unwrap();
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "batched memory ops took {:?}",
            started.elapsed()
        );
    }

    #[tokio::test]
    async fn search_keyword_uses_deterministic_total_order_on_score_ties() {
        let pool = crate::db::test_pool().await;
        sqlx::query(
            "INSERT OR IGNORE INTO workspaces (id, name, root_path, created_at) \
             VALUES ('ws', 'ws', '/tmp/ws', '2026-01-01T00:00:00Z')",
        )
        .execute(&pool)
        .await
        .unwrap();
        let repo = MemoriesRepo::new(pool);
        for i in 0..2 {
            repo.save_one(
                "ws",
                "u1",
                NewMemory {
                    collection: "general".into(),
                    record_type: "item".into(),
                    scope: Scope::Workspace,
                    story_id: None,
                    kind: "decision".into(),
                    title: "alpha tie".into(),
                    body: format!("same alpha content {i}"),
                    entities: vec![],
                    tags: vec![],
                    source_kind: "manual".into(),
                    source_ref: None,
                    refs: vec![],
                    confidence: Some(0.8),
                    salience: Some(0.5),
                    visibility: "shared".into(),
                },
                false,
            )
            .await
            .unwrap();
        }
        let first = repo
            .search_keyword("ws", "alpha", &SearchFilter::default())
            .await
            .unwrap();
        let second = repo
            .search_keyword("ws", "alpha", &SearchFilter::default())
            .await
            .unwrap();
        let ids1: Vec<&str> = first.iter().map(|(m, _)| m.id.as_str()).collect();
        let ids2: Vec<&str> = second.iter().map(|(m, _)| m.id.as_str()).collect();
        assert_eq!(ids1.len(), 2);
        assert_eq!(ids1, ids2);
    }

    #[tokio::test]
    async fn extreme_limits_are_clamped_without_overflow() {
        let pool = crate::db::test_pool().await;
        sqlx::query(
            "INSERT OR IGNORE INTO workspaces (id, name, root_path, created_at) \
             VALUES ('ws', 'ws', '/tmp/ws', '2026-01-01T00:00:00Z')",
        )
        .execute(&pool)
        .await
        .unwrap();
        let repo = MemoriesRepo::new(pool);
        repo.save_one(
            "ws",
            "u1",
            NewMemory {
                collection: "general".into(),
                record_type: "item".into(),
                scope: Scope::Workspace,
                story_id: None,
                kind: "decision".into(),
                title: "bounded".into(),
                body: "bounded body".into(),
                entities: vec![],
                tags: vec![],
                source_kind: "manual".into(),
                source_ref: None,
                refs: vec![],
                confidence: Some(0.8),
                salience: Some(0.5),
                visibility: "shared".into(),
            },
            false,
        )
        .await
        .unwrap();

        let listed = repo
            .list(
                "ws",
                &ListFilter {
                    limit: i64::MAX,
                    ..ListFilter::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(listed.len(), 1);

        let found = repo
            .search_keyword(
                "ws",
                "bounded",
                &SearchFilter {
                    limit: i64::MAX,
                    ..SearchFilter::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(found.len(), 1);
    }

    #[tokio::test]
    async fn non_finite_scores_and_weights_are_sanitized_to_finite_defaults() {
        let pool = crate::db::test_pool().await;
        sqlx::query(
            "INSERT OR IGNORE INTO workspaces (id, name, root_path, created_at) \
             VALUES ('ws', 'ws', '/tmp/ws', '2026-01-01T00:00:00Z')",
        )
        .execute(&pool)
        .await
        .unwrap();
        let repo = MemoriesRepo::new(pool);

        let (m, _) = repo
            .save_one(
                "ws",
                "u",
                NewMemory {
                    collection: "general".into(),
                    record_type: "note".into(),
                    scope: Scope::Workspace,
                    story_id: None,
                    kind: "fact".into(),
                    title: "Non-finite guard".into(),
                    body: "Stores finite confidence and salience".into(),
                    entities: vec![],
                    tags: vec![],
                    source_kind: "manual".into(),
                    source_ref: None,
                    refs: vec![],
                    confidence: Some(f32::NAN),
                    salience: Some(f32::INFINITY),
                    visibility: "shared".into(),
                },
                false,
            )
            .await
            .unwrap();
        assert!(m.confidence.is_finite());
        assert!(m.salience.is_finite());

        let updated = repo
            .update(
                "ws",
                &m.id,
                MemoryPatch {
                    confidence: Some(f32::NEG_INFINITY),
                    salience: Some(f32::NAN),
                    ..MemoryPatch::default()
                },
            )
            .await
            .unwrap();
        assert!(updated.confidence.is_finite());
        assert!(updated.salience.is_finite());

        repo.link(&m.id, &m.id, "relates", f32::NAN, None)
            .await
            .unwrap();
        let links = repo.links_of("ws", &m.id).await.unwrap();
        assert_eq!(links.len(), 1);
        assert!(links[0].weight.is_finite());
    }
}
