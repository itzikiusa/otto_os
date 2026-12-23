//! Persistence for the structured agent runtime (migrations 0197–0201): runtime
//! session rows and the entity projection (the latest JSON state of every
//! provider session / thread, turn, turn item, runtime request and plan —
//! the T3 Code projection model). The live event ring lives in memory
//! (`otto-agent-protocol`); this is what survives a daemon restart.

mod drafts;

use chrono::{DateTime, Utc};
use otto_core::agent_runtime::{
    error_class, ProviderTurn, RuntimeAccessMode, RuntimeCapabilities, RuntimeProvider,
    RuntimeSession, RuntimeSessionStatus, TurnItem, TurnItemKind, TurnOutcome,
};
use otto_core::{Error, Id, Result};
use sqlx::Row;

use crate::convert::{dberr, fmt, ts};
use crate::DbPool;

#[derive(Clone)]
pub struct AgentRuntimeRepo {
    pool: DbPool,
}

pub struct NewRuntimeSession {
    pub id: Id,
    pub workspace_id: Id,
    pub provider: RuntimeProvider,
    pub title: String,
    pub cwd: String,
    pub model: Option<String>,
    pub access_mode: RuntimeAccessMode,
    pub created_by: Id,
    /// The linked group's root thread (see `RuntimeSession::parent_id`).
    pub parent_id: Option<Id>,
    /// Server-owned meta (see `RuntimeSession::meta`).
    pub meta: Option<serde_json::Value>,
}

/// A stored session plus the sequence floor a restarted runtime resumes above.
#[derive(Debug, Clone)]
pub struct RuntimeSessionRecord {
    /// `status` is `closed` or `dormant` (the live status is the runtime's).
    pub session: RuntimeSession,
    pub closed: bool,
    pub seq_reserved: u64,
}

/// One projected entity: `kind` is the runtime's entity kind tag
/// (`provider_session`, `turn`, `turn_item`, …), `payload` its JSON.
#[derive(Debug, Clone, PartialEq)]
pub struct RuntimeEntityRow {
    pub kind: String,
    pub entity_id: String,
    pub sequence: u64,
    pub payload: serde_json::Value,
}

/// Unparsed entity row fetched directly from SQLite so callers can deserialize
/// directly into typed structs on a blocking worker without an intermediate
/// `serde_json::Value` allocation tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawRuntimeEntityRow {
    pub kind: String,
    pub entity_id: String,
    pub sequence: u64,
    pub payload_json: String,
}

/// Column list (a macro so the queries stay `&'static str`, as sqlx requires).
/// The last two read the latest `turn` entity (by sequence: one turn runs at a
/// time, so the last one written is the latest) and its `<turn>:error` item —
/// `RuntimeSession::last_turn_status` / `last_error_class` of a cold thread.
/// Leaves out engine threads (`ENGINE_THREAD_SOURCES`): a person's lists never
/// show a workflow step's or a review's threads, so they cannot push the
/// person's own out of the window. Uses the exact literal predicate of the
/// partial index `idx_agent_runtime_sessions_user_active` (migration 0247) so
/// SQLite's planner proves the partial index applies (bound `?` parameters
/// disable partial-index matching).
macro_rules! not_engine {
    () => {
        "AND (meta IS NULL \
         OR NOT json_valid(meta) \
         OR json_extract(meta, '$.source') IS NULL \
         OR json_extract(meta, '$.source') NOT IN ('workflow', 'review', 'review_summarizer'))"
    };
}

macro_rules! session_cols {
    () => {
        "id, workspace_id, provider, title, cwd, model, native_thread_id, closed, \
         created_by, created_at, last_active_at, last_seq, seq_reserved, access_mode, parent_id, ui_control, meta, \
         title_auto, effort, last_turn_status, last_error_class"
    };
}

pub mod paging;

fn parse_turn_outcome(s: &str) -> Option<TurnOutcome> {
    match s {
        "completed" => Some(TurnOutcome::Completed),
        "failed" => Some(TurnOutcome::Failed),
        "interrupted" => Some(TurnOutcome::Interrupted),
        _ => None,
    }
}

fn turn_outcome_str(outcome: TurnOutcome) -> &'static str {
    match outcome {
        TurnOutcome::Completed => "completed",
        TurnOutcome::Failed => "failed",
        TurnOutcome::Interrupted => "interrupted",
    }
}

fn entity_touches_outcome(kind: &str, entity_id: &str) -> bool {
    kind == "turn" || (kind == "turn_item" && entity_id.ends_with(":error"))
}

/// Recompute and store `last_turn_status` / `last_error_class` (plus the
/// derived turn timing keys in `meta`) on `agent_runtime_sessions` from the
/// latest persisted `turn` entity and its `<turn>:error` item. Runs inside the
/// entity-upsert transaction whenever a turn or error item is written, so
/// session list/get reads never pay per-row correlated subqueries.
async fn sync_session_outcome(tx: &mut sqlx::SqliteConnection, session_id: &Id) -> Result<()> {
    let latest: Option<(String, String)> = sqlx::query_as(
        "SELECT entity_id, payload_json FROM agent_runtime_entities \
         WHERE session_id = ? AND kind = 'turn' \
         ORDER BY sequence DESC LIMIT 1",
    )
    .bind(session_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(dberr("sync runtime session outcome"))?;

    let Some((turn_entity_id, turn_json)) = latest else {
        return Ok(());
    };
    let Ok(turn) = serde_json::from_str::<ProviderTurn>(&turn_json) else {
        return Ok(());
    };
    let status = TurnOutcome::of(turn.status);
    let status_str = status.map(turn_outcome_str);
    let err_class: Option<&'static str> = if status == Some(TurnOutcome::Failed) {
        let err_id = format!("{turn_entity_id}:error");
        let err_json: Option<String> = sqlx::query_scalar(
            "SELECT payload_json FROM agent_runtime_entities \
             WHERE session_id = ? AND kind = 'turn_item' AND entity_id = ?",
        )
        .bind(session_id)
        .bind(&err_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(dberr("sync runtime session error"))?;
        err_json
            .and_then(|j| serde_json::from_str::<TurnItem>(&j).ok())
            .and_then(|item| match item.kind {
                TurnItemKind::Error { failure } => Some(error_class(&failure)),
                _ => None,
            })
    } else {
        None
    };

    let ended_at = status.and(turn.completed_at).map(|t| t.to_rfc3339());
    let started_at = turn.started_at.map(|t| t.to_rfc3339());
    if started_at.is_some() || ended_at.is_some() {
        let meta_patch = serde_json::json!({
            "last_turn_started_at": started_at,
            "last_turn_ended_at": ended_at,
        })
        .to_string();
        sqlx::query(
            "UPDATE agent_runtime_sessions \
             SET last_turn_status = ?, last_error_class = ?, \
                 meta = json_patch(COALESCE(meta, '{}'), ?) \
             WHERE id = ?",
        )
        .bind(status_str)
        .bind(err_class)
        .bind(&meta_patch)
        .bind(session_id)
        .execute(&mut *tx)
        .await
        .map_err(dberr("update runtime session outcome"))?;
    } else {
        sqlx::query(
            "UPDATE agent_runtime_sessions \
             SET last_turn_status = ?, last_error_class = ? \
             WHERE id = ?",
        )
        .bind(status_str)
        .bind(err_class)
        .bind(session_id)
        .execute(&mut *tx)
        .await
        .map_err(dberr("update runtime session outcome"))?;
    }
    Ok(())
}

fn u(v: i64) -> u64 {
    v.max(0) as u64
}

fn i(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

fn row_to_session(r: &sqlx::sqlite::SqliteRow) -> Result<RuntimeSessionRecord> {
    let provider: String = r.get("provider");
    let provider = RuntimeProvider::parse(&provider)
        .ok_or_else(|| Error::Internal(format!("bad runtime provider '{provider}'")))?;
    let closed = r.get::<i64, _>("closed") != 0;
    let last_turn_status = r
        .get::<Option<String>, _>("last_turn_status")
        .as_deref()
        .and_then(parse_turn_outcome);
    let last_error_class = match last_turn_status {
        Some(TurnOutcome::Failed) => r.get::<Option<String>, _>("last_error_class"),
        _ => None,
    };
    let session = RuntimeSession {
        id: r.get("id"),
        workspace_id: r.get("workspace_id"),
        provider,
        title: r.get("title"),
        cwd: r.get("cwd"),
        model: r.get("model"),
        effort: r.get("effort"),
        native_thread_id: r.get("native_thread_id"),
        status: if closed {
            RuntimeSessionStatus::Closed
        } else {
            RuntimeSessionStatus::Dormant
        },
        access_mode: RuntimeAccessMode::parse(&r.get::<String, _>("access_mode"))
            .unwrap_or_default(),
        created_by: r.get("created_by"),
        created_at: ts(&r.get::<String, _>("created_at"))?,
        last_active_at: ts(&r.get::<String, _>("last_active_at"))?,
        last_sequence: u(r.get("last_seq")),
        parent_id: r.get("parent_id"),
        ui_control: r
            .get::<Option<String>, _>("ui_control")
            .and_then(|j| serde_json::from_str(&j).ok()),
        background_tasks: Vec::new(),
        capabilities: RuntimeCapabilities::for_provider(provider),
        title_auto: r.get::<i64, _>("title_auto") != 0,
        meta: r
            .get::<Option<String>, _>("meta")
            .and_then(|j| serde_json::from_str(&j).ok()),
        last_turn_status,
        last_error_class,
    };
    Ok(RuntimeSessionRecord {
        session,
        closed,
        seq_reserved: u(r.get("seq_reserved")),
    })
}

/// The rows a list can show. One a build can't read (a provider added by a
/// newer build, or one since removed) is skipped and logged, never failing the
/// whole list.
fn listable(rows: &[sqlx::sqlite::SqliteRow]) -> Vec<RuntimeSessionRecord> {
    rows.iter()
        .filter_map(|r| {
            row_to_session(r)
                .inspect_err(|e| {
                    let id = r.try_get::<String, _>("id").unwrap_or_default();
                    tracing::warn!(%id, "skipping runtime session row: {e}")
                })
                .ok()
        })
        .collect()
}

fn linked_limit_error() -> Error {
    Error::Conflict(
        "This group reached its linked thread limit. Close a linked thread or raise the limit in Settings → Threads".into(),
    )
}

impl AgentRuntimeRepo {
    pub fn new(pool: DbPool) -> Self {
        Self { pool }
    }

    pub async fn create(&self, new: NewRuntimeSession) -> Result<RuntimeSessionRecord> {
        self.create_with_linked_limit(new, None).await
    }

    /// The earlier capacity check gives immediate feedback. Enforce the
    /// same limit in the INSERT itself, so simultaneous requests for the
    /// last linked slot cannot both take it. The root has no parent.
    pub async fn create_with_linked_limit(
        &self,
        new: NewRuntimeSession,
        limit: Option<usize>,
    ) -> Result<RuntimeSessionRecord> {
        let now = fmt(Utc::now());
        let inserted = sqlx::query(
            "INSERT INTO agent_runtime_sessions (id, workspace_id, provider, title, cwd, model, \
             access_mode, created_by, created_at, last_active_at, parent_id, meta) \
             SELECT ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ? \
             WHERE ? IS NULL OR (SELECT COUNT(*) FROM agent_runtime_sessions \
             WHERE parent_id = ? AND closed = 0) < ?",
        )
        .bind(&new.id)
        .bind(&new.workspace_id)
        .bind(new.provider.as_str())
        .bind(&new.title)
        .bind(&new.cwd)
        .bind(&new.model)
        .bind(new.access_mode.as_str())
        .bind(&new.created_by)
        .bind(&now)
        .bind(&now)
        .bind(&new.parent_id)
        .bind(new.meta.as_ref().map(|m| m.to_string()))
        .bind(limit.map(|n| n as i64))
        .bind(&new.parent_id)
        .bind(limit.map(|n| n as i64))
        .execute(&self.pool)
        .await
        .map_err(dberr("create runtime session"))?;
        if inserted.rows_affected() == 0 {
            return Err(linked_limit_error());
        }
        let now_ts = ts(&now)?;
        Ok(RuntimeSessionRecord {
            session: RuntimeSession {
                id: new.id,
                workspace_id: new.workspace_id,
                provider: new.provider,
                title: new.title,
                cwd: new.cwd,
                model: new.model,
                effort: None,
                native_thread_id: None,
                status: RuntimeSessionStatus::Dormant,
                access_mode: new.access_mode,
                created_by: new.created_by,
                created_at: now_ts,
                last_active_at: now_ts,
                last_sequence: 0,
                parent_id: new.parent_id,
                ui_control: None,
                background_tasks: Vec::new(),
                capabilities: RuntimeCapabilities::for_provider(new.provider),
                title_auto: false,
                meta: new.meta,
                last_turn_status: None,
                last_error_class: None,
            },
            closed: false,
            seq_reserved: 0,
        })
    }

    pub async fn get(&self, id: &Id) -> Result<RuntimeSessionRecord> {
        let row = sqlx::query(concat!(
            "SELECT ",
            session_cols!(),
            " FROM agent_runtime_sessions WHERE id = ?"
        ))
        .bind(id)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("runtime session not found"))?;
        row_to_session(&row)
    }

    /// Sessions of `workspace_id`, newest activity first; `owner` narrows to
    /// one creator (non-admin callers).
    pub async fn list(
        &self,
        workspace_id: &Id,
        owner: Option<&Id>,
    ) -> Result<Vec<RuntimeSessionRecord>> {
        let rows = match owner {
            Some(owner) => {
                sqlx::query(concat!(
                    "SELECT ",
                    session_cols!(),
                    " FROM agent_runtime_sessions WHERE workspace_id = ? \
                     AND created_by = ? ",
                    not_engine!(),
                    " ORDER BY last_active_at DESC LIMIT 500"
                ))
                .bind(workspace_id)
                .bind(owner)
                .fetch_all(&self.pool)
                .await
            }
            None => {
                sqlx::query(concat!(
                    "SELECT ",
                    session_cols!(),
                    " FROM agent_runtime_sessions WHERE workspace_id = ? ",
                    not_engine!(),
                    " ORDER BY last_active_at DESC LIMIT 500"
                ))
                .bind(workspace_id)
                .fetch_all(&self.pool)
                .await
            }
        }
        .map_err(dberr("list runtime sessions"))?;
        Ok(listable(&rows))
    }

    /// Sessions of every workspace, newest activity first; `owner` narrows to
    /// one creator. The cross-workspace Threads list (`GET /runtime-sessions`):
    /// the caller drops the rows of workspaces it may not view.
    pub async fn list_all(&self, owner: Option<&Id>) -> Result<Vec<RuntimeSessionRecord>> {
        let rows = match owner {
            Some(owner) => {
                sqlx::query(concat!(
                    "SELECT ",
                    session_cols!(),
                    " FROM agent_runtime_sessions WHERE created_by = ? ",
                    not_engine!(),
                    " ORDER BY last_active_at DESC LIMIT 500"
                ))
                .bind(owner)
                .fetch_all(&self.pool)
                .await
            }
            None => {
                sqlx::query(concat!(
                    "SELECT ",
                    session_cols!(),
                    " FROM agent_runtime_sessions WHERE 1=1 ",
                    not_engine!(),
                    " ORDER BY last_active_at DESC LIMIT 500"
                ))
                .fetch_all(&self.pool)
                .await
            }
        }
        .map_err(dberr("list runtime sessions"))?;
        Ok(listable(&rows))
    }

    /// Sessions of every workspace in `workspace_ids`, newest activity first;
    /// `owner` narrows to one creator. Pushes workspace membership filtering
    /// into SQL before `LIMIT 500` so non-viewable workspaces never crowd out
    /// viewable rows.
    pub async fn list_all_in_workspaces(
        &self,
        owner: Option<&Id>,
        workspace_ids: &[Id],
    ) -> Result<Vec<RuntimeSessionRecord>> {
        if workspace_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(concat!(
            "SELECT ",
            session_cols!(),
            " FROM agent_runtime_sessions WHERE workspace_id IN ("
        ));
        let mut sep = qb.separated(", ");
        for ws in workspace_ids {
            sep.push_bind(ws);
        }
        qb.push(")");
        if let Some(owner) = owner {
            qb.push(" AND created_by = ");
            qb.push_bind(owner);
        }
        qb.push(concat!(
            " ",
            not_engine!(),
            " ORDER BY last_active_at DESC LIMIT 500"
        ));
        let rows = qb
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("list runtime sessions"))?;
        Ok(listable(&rows))
    }

    /// A linked group: its root and every thread opened under it, closed ones
    /// included, newest activity first — no window (the person's own list
    /// stops at 500 rows and leaves engine threads out).
    pub async fn list_linked(&self, root: &Id) -> Result<Vec<RuntimeSessionRecord>> {
        let rows = sqlx::query(concat!(
            "SELECT ",
            session_cols!(),
            " FROM agent_runtime_sessions WHERE id = ? OR parent_id = ? \
             ORDER BY last_active_at DESC"
        ))
        .bind(root)
        .bind(root)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("list linked runtime sessions"))?;
        Ok(listable(&rows))
    }

    /// Closed threads whose `meta.retain_until` (RFC 3339) is before `now`,
    /// at most `limit`: the retention sweep deletes them.
    /// Predicate matches `idx_agent_runtime_sessions_retain_due` (migration 0248).
    pub async fn retained_due(&self, now: DateTime<Utc>, limit: u32) -> Result<Vec<Id>> {
        let rows = sqlx::query(
            "SELECT id FROM agent_runtime_sessions WHERE closed = 1 \
             AND json_valid(meta) \
             AND json_extract(meta, '$.retain_until') IS NOT NULL \
             AND (CASE WHEN json_valid(meta) THEN json_extract(meta, '$.retain_until') END) < ? \
             LIMIT ?",
        )
        .bind(now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("retained runtime sessions"))?;
        Ok(rows.iter().map(|r| r.get::<String, _>("id")).collect())
    }

    /// [`Self::list`] narrowed to the threads whose `meta.source` and/or
    /// `meta.origin.id` equal the given values (an embedded page finding its
    /// thread again) — closed ones included, newest activity first. With a
    /// `source` the `json_extract(meta, '$.source')` index (migration
    /// `agent_runtime_source_index`) picks the rows; an `origin_id` alone is
    /// decided within the workspace / owner rows. Neither = [`Self::list`].
    pub async fn list_filtered(
        &self,
        workspace_id: &Id,
        owner: Option<&Id>,
        source: Option<&str>,
        origin_id: Option<&str>,
    ) -> Result<Vec<RuntimeSessionRecord>> {
        if source.is_none() && origin_id.is_none() {
            return self.list(workspace_id, owner).await;
        }
        // Use explicit equality predicates (never `(? IS NULL OR col = ?)`) so
        // SQLite's planner can seek indexed `workspace_id`, `created_by`, and
        // `json_extract(meta, '$.source')` keys directly.
        let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(concat!(
            "SELECT ",
            session_cols!(),
            " FROM agent_runtime_sessions WHERE workspace_id = "
        ));
        qb.push_bind(workspace_id);
        if let Some(source) = source {
            qb.push(" AND json_extract(meta, '$.source') = ");
            qb.push_bind(source);
        }
        if let Some(owner) = owner {
            qb.push(" AND created_by = ");
            qb.push_bind(owner);
        }
        if let Some(origin_id) = origin_id {
            qb.push(" AND json_extract(meta, '$.origin.id') = ");
            qb.push_bind(origin_id);
        }
        qb.push(" ORDER BY last_active_at DESC LIMIT 500");
        let rows = qb
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("list runtime sessions"))?;
        Ok(listable(&rows))
    }

    /// Up to `limit` OPEN sessions whose `meta.source` is one of `sources`
    /// and whose last persisted activity is before `idle_before`, in id
    /// order after `after_id` (keyset paging) — the embedded-thread
    /// auto-close sweep's candidates. The runtime re-checks each one live.
    pub async fn idle_open_ids_with_source(
        &self,
        sources: &[&str],
        idle_before: DateTime<Utc>,
        after_id: &str,
        limit: u32,
    ) -> Result<Vec<Id>> {
        if sources.is_empty() {
            return Ok(Vec::new());
        }
        // Only `?` placeholders are spliced in; every value is bound.
        let sql = format!(
            "SELECT id FROM agent_runtime_sessions WHERE json_extract(meta, '$.source') IN ({}) \
             AND closed = 0 AND last_active_at < ? AND id > ? ORDER BY id LIMIT ?",
            vec!["?"; sources.len()].join(", ")
        );
        let mut q = sqlx::query_scalar(sqlx::AssertSqlSafe(sql));
        for s in sources {
            q = q.bind(*s);
        }
        q.bind(fmt(idle_before))
            .bind(after_id)
            .bind(i64::from(limit))
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("list idle runtime sessions"))
    }

    /// Every session that has an entity a previous life left open — boot
    /// recovery's work list. One on a provider this build doesn't have can't
    /// be loaded, so it is left out instead of stopping the recovery.
    pub async fn session_ids(&self) -> Result<Vec<Id>> {
        let rows: Vec<(Id, String)> =
            sqlx::query_as("SELECT id, provider FROM agent_runtime_sessions WHERE closed = 0")
                .fetch_all(&self.pool)
                .await
                .map_err(dberr("list runtime session ids"))?;
        Ok(rows
            .into_iter()
            .filter(|(_, provider)| RuntimeProvider::parse(provider).is_some())
            .map(|(id, _)| id)
            .collect())
    }

    /// The open sessions with an armed resume, without hydrating their history.
    pub async fn armed_resume_ids(&self) -> Result<Vec<Id>> {
        sqlx::query_scalar(
            "SELECT id FROM agent_runtime_sessions WHERE closed = 0 AND \
             CASE WHEN json_valid(meta) THEN json_type(meta, '$.resume_at') = 'text' ELSE 0 END",
        )
        .fetch_all(self.pool.reader())
        .await
        .map_err(dberr("list armed runtime resumes"))
    }

    pub async fn set_native_thread_id(&self, id: &Id, native: &str) -> Result<()> {
        sqlx::query("UPDATE agent_runtime_sessions SET native_thread_id = ? WHERE id = ?")
            .bind(native)
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("set native thread id"))?;
        // The usage tailer attributes a CLI transcript by this id: refresh its
        // cached list now, or a new thread's first lines are billed "external".
        crate::sessions::bump_attribution_generation();
        Ok(())
    }

    /// `auto`: the title is still Otto's placeholder (the agent's own name
    /// for the conversation may replace it); a person's rename is not.
    pub async fn set_title(&self, id: &Id, title: &str, auto: bool) -> Result<()> {
        sqlx::query("UPDATE agent_runtime_sessions SET title = ?, title_auto = ? WHERE id = ?")
            .bind(title)
            .bind(auto)
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("rename runtime session"))?;
        Ok(())
    }

    /// A provider or account switch: the provider, the custom provider slug
    /// (`meta.provider_slug`), and the subscription account (`meta.account_id`,
    /// `None` clears it for the default login).
    pub async fn set_provider(
        &self,
        id: &Id,
        provider: RuntimeProvider,
        slug: Option<&str>,
        account_id: Option<&str>,
    ) -> Result<()> {
        sqlx::query(
            "UPDATE agent_runtime_sessions SET provider = ?, \
             meta = json_patch(COALESCE(meta, '{}'), ?) WHERE id = ?",
        )
        .bind(provider.as_str())
        .bind(serde_json::json!({ "provider_slug": slug, "account_id": account_id }).to_string())
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("set runtime session provider"))?;
        Ok(())
    }

    /// Merge `patch` into the session's `meta` (RFC 7396: a `null` value
    /// removes its key). Callers pass only the client-owned thread keys.
    pub async fn patch_meta(&self, id: &Id, patch: &serde_json::Value) -> Result<()> {
        sqlx::query("UPDATE agent_runtime_sessions SET meta = json_patch(COALESCE(meta, '{}'), ?) WHERE id = ?")
            .bind(patch.to_string())
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("patch runtime session meta"))?;
        Ok(())
    }

    pub async fn set_model(&self, id: &Id, model: &str) -> Result<()> {
        sqlx::query("UPDATE agent_runtime_sessions SET model = ? WHERE id = ?")
            .bind(model)
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("set runtime session model"))?;
        Ok(())
    }

    /// `None` = no pinned model: the next spawn runs the provider's default
    /// ("Default model"; `set_model` cannot store NULL).
    pub async fn clear_model(&self, id: &Id) -> Result<()> {
        sqlx::query("UPDATE agent_runtime_sessions SET model = NULL WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("clear runtime session model"))?;
        Ok(())
    }

    /// The reasoning effort every respawn re-applies (`None` = the provider's).
    pub async fn set_effort(&self, id: &Id, effort: Option<&str>) -> Result<()> {
        sqlx::query("UPDATE agent_runtime_sessions SET effort = ? WHERE id = ?")
            .bind(effort)
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("set runtime session effort"))?;
        Ok(())
    }

    pub async fn set_access_mode(&self, id: &Id, mode: RuntimeAccessMode) -> Result<()> {
        sqlx::query("UPDATE agent_runtime_sessions SET access_mode = ? WHERE id = ?")
            .bind(mode.as_str())
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("set runtime session access mode"))?;
        Ok(())
    }

    /// Store the agent-UI-control grant record (see `RuntimeSession::ui_control`).
    pub async fn set_ui_control(&self, id: &Id, record: &serde_json::Value) -> Result<()> {
        let res = sqlx::query("UPDATE agent_runtime_sessions SET ui_control = ? WHERE id = ?")
            .bind(record.to_string())
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("set runtime session ui control"))?;
        if res.rows_affected() == 0 {
            return Err(Error::NotFound(format!("runtime session {id}")));
        }
        Ok(())
    }

    pub async fn set_closed(&self, id: &Id) -> Result<()> {
        sqlx::query(
            "UPDATE agent_runtime_sessions SET closed = 1, meta = CASE \
             WHEN json_valid(meta) THEN CASE WHEN json_type(meta, '$.resume_at') IS NOT NULL \
             THEN NULLIF(json_remove(meta, '$.resume_at'), '{}') ELSE meta END \
             ELSE meta END WHERE id = ?",
        )
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("close runtime session"))?;
        Ok(())
    }

    /// A retained worker or previously closed council seat must win the
    /// same race as a newly created peer for the group's last free place.
    pub async fn reopen_linked(&self, id: &Id, parent: &Id, limit: usize) -> Result<()> {
        let res = sqlx::query(
            "UPDATE agent_runtime_sessions SET closed = 0 WHERE id = ? AND parent_id = ? \
             AND (closed = 0 OR (SELECT COUNT(*) FROM agent_runtime_sessions \
             WHERE parent_id = ? AND closed = 0) < ?)",
        )
        .bind(id)
        .bind(parent)
        .bind(parent)
        .bind(limit as i64)
        .execute(&self.pool)
        .await
        .map_err(dberr("reopen linked runtime session"))?;
        if res.rows_affected() == 0 {
            return Err(linked_limit_error());
        }
        Ok(())
    }

    /// Reopen a closed session (it takes prompts again).
    pub async fn set_open(&self, id: &Id) -> Result<()> {
        let res = sqlx::query("UPDATE agent_runtime_sessions SET closed = 0 WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("reopen runtime session"))?;
        if res.rows_affected() == 0 {
            return Err(Error::NotFound(format!("runtime session {id}")));
        }
        Ok(())
    }

    /// Clear the provider's resume key (a resume it refused: the next spawn
    /// starts a fresh provider thread).
    pub async fn clear_native_thread_id(&self, id: &Id) -> Result<()> {
        sqlx::query("UPDATE agent_runtime_sessions SET native_thread_id = NULL WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("clear runtime native thread id"))?;
        Ok(())
    }

    /// Remove a session row (its entities cascade) — a create whose first
    /// spawn was refused, or a person's Delete.
    pub async fn delete(&self, id: &Id) -> Result<()> {
        sqlx::query("DELETE FROM agent_runtime_sessions WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("delete runtime session"))?;
        Ok(())
    }

    /// Raise the sequence floor a restarted runtime resumes above (never lowers it).
    pub async fn reserve_seq(&self, id: &Id, upto: u64) -> Result<()> {
        sqlx::query(
            "UPDATE agent_runtime_sessions SET seq_reserved = MAX(seq_reserved, ?) WHERE id = ?",
        )
        .bind(i(upto))
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("reserve runtime seq"))?;
        Ok(())
    }

    /// Upsert entities and advance the session's `last_seq` in one write.
    /// Serializes JSON payloads before acquiring the SQLite write transaction.
    pub async fn upsert_entities(&self, session_id: &Id, rows: &[RuntimeEntityRow]) -> Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let raw: Vec<RawRuntimeEntityRow> = rows
            .iter()
            .map(|r| RawRuntimeEntityRow {
                kind: r.kind.clone(),
                entity_id: r.entity_id.clone(),
                sequence: r.sequence,
                payload_json: r.payload.to_string(),
            })
            .collect();
        self.upsert_raw_entities(session_id, &raw).await
    }

    /// Upsert pre-serialized entities and advance the session's `last_seq` in
    /// one write using bounded multi-row INSERT batches (no JSON conversion
    /// while holding the SQLite write transaction).
    pub async fn upsert_raw_entities(
        &self,
        session_id: &Id,
        rows: &[RawRuntimeEntityRow],
    ) -> Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        const BATCH_ROWS: usize = 64;
        let now = fmt(Utc::now());
        let mut max = 0u64;
        let mut touches_outcome = false;
        for r in rows {
            max = max.max(r.sequence);
            touches_outcome |= entity_touches_outcome(&r.kind, &r.entity_id);
        }
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(dberr("upsert raw entities"))?;
        // A provider-session-only update also carries pins, titles and read
        // receipts. Those must not move an old thread to the top on refresh.
        // Compare tasks before overwriting the projection so both starting
        // and finishing background work still count as activity.
        let activity = match rows {
            [row] if row.kind == "provider_session" => {
                sqlx::query_scalar::<_, bool>(
                    "SELECT COALESCE((SELECT CASE WHEN json_valid(payload_json) \
                       THEN json_extract(payload_json,'$.background_tasks') END \
                       FROM agent_runtime_entities WHERE session_id=? AND kind='provider_session' AND entity_id=?),'[]') \
                       <> COALESCE(json_extract(?,'$.background_tasks'),'[]')",
                )
                .bind(session_id)
                .bind(&row.entity_id)
                .bind(&row.payload_json)
                .fetch_one(&mut *tx)
                .await
                .map_err(dberr("compare background work"))?
            }
            _ => true,
        };
        for chunk in rows.chunks(BATCH_ROWS) {
            let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                "INSERT INTO agent_runtime_entities \
                 (session_id, kind, entity_id, sequence, payload_json) ",
            );
            qb.push_values(chunk, |mut b, r| {
                b.push_bind(session_id)
                    .push_bind(&r.kind)
                    .push_bind(&r.entity_id)
                    .push_bind(i(r.sequence))
                    .push_bind(&r.payload_json);
            });
            qb.push(
                " ON CONFLICT (session_id, kind, entity_id) \
                  DO UPDATE SET sequence = excluded.sequence, \
                  payload_json = excluded.payload_json \
                  WHERE excluded.sequence >= agent_runtime_entities.sequence",
            );
            qb.build()
                .execute(&mut *tx)
                .await
                .map_err(dberr("upsert raw entity"))?;
        }
        sqlx::query(
            "UPDATE agent_runtime_sessions SET last_seq = MAX(last_seq, ?), \
             seq_reserved = MAX(seq_reserved, ?), last_active_at = COALESCE(?, last_active_at) WHERE id = ?",
        )
        .bind(i(max))
        .bind(i(max))
        .bind(activity.then_some(&now))
        .bind(session_id)
        .execute(&mut *tx)
        .await
        .map_err(dberr("upsert raw entities"))?;
        if touches_outcome {
            sync_session_outcome(&mut tx, session_id).await?;
        }
        tx.commit().await.map_err(dberr("upsert raw entities"))?;
        Ok(())
    }

    /// Fetch only open/pending/streaming/queued entity rows needed for boot
    /// recovery across `session_ids`, avoiding loading settled history rows.
    pub async fn open_entities_for_recovery(
        &self,
        session_ids: &[Id],
    ) -> Result<Vec<(Id, RawRuntimeEntityRow)>> {
        if session_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::with_capacity(session_ids.len());
        for chunk in session_ids.chunks(500) {
            let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                "SELECT session_id, kind, entity_id, sequence, payload_json \
                 FROM agent_runtime_entities WHERE session_id IN (",
            );
            let mut sep = qb.separated(", ");
            for sid in chunk {
                sep.push_bind(sid);
            }
            qb.push(
                ") AND ( \
                 (kind = 'turn' AND json_extract(payload_json, '$.status') IN ('pending', 'running')) \
                 OR (kind = 'turn_item' AND ( \
                     json_extract(payload_json, '$.status') IN ('idle', 'pending', 'running', 'waiting') \
                     OR json_extract(payload_json, '$.streaming') = 1 \
                 )) \
                 OR (kind = 'runtime_request' AND json_extract(payload_json, '$.status') = 'pending') \
                 OR (kind = 'provider_session' AND ( \
                     json_extract(payload_json, '$.status') != 'stopped' \
                     OR COALESCE(json_array_length(json_extract(payload_json, '$.background_tasks')), 0) > 0 \
                 )) \
                 OR kind = 'queue' \
                 ) ORDER BY session_id ASC, sequence ASC",
            );
            let rows = qb
                .build()
                .fetch_all(&self.pool)
                .await
                .map_err(dberr("open entities for recovery"))?;
            for r in rows {
                let sid: Id = r.get("session_id");
                out.push((
                    sid,
                    RawRuntimeEntityRow {
                        kind: r.get("kind"),
                        entity_id: r.get("entity_id"),
                        sequence: u(r.get("sequence")),
                        payload_json: r.get("payload_json"),
                    },
                ));
            }
        }
        Ok(out)
    }

    /// Read one entity by its primary key without fetching sibling payloads.
    pub async fn entity_payload(
        &self,
        session_id: &Id,
        kind: &str,
        entity_id: &Id,
    ) -> Result<Option<String>> {
        sqlx::query_scalar(
            "SELECT payload_json FROM agent_runtime_entities \
             WHERE session_id = ? AND kind = ? AND entity_id = ?",
        )
        .bind(session_id)
        .bind(kind)
        .bind(entity_id)
        .fetch_optional(self.pool.reader())
        .await
        .map_err(dberr("get runtime entity"))
    }

    /// Every entity of a session as raw JSON text, oldest update first.
    pub async fn raw_entities(&self, session_id: &Id) -> Result<Vec<RawRuntimeEntityRow>> {
        let rows = sqlx::query(
            "SELECT kind, entity_id, sequence, payload_json FROM agent_runtime_entities \
             WHERE session_id = ? ORDER BY sequence ASC",
        )
        .bind(session_id)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("list runtime entities"))?;
        Ok(rows
            .into_iter()
            .map(|r| RawRuntimeEntityRow {
                kind: r.get("kind"),
                entity_id: r.get("entity_id"),
                sequence: u(r.get("sequence")),
                payload_json: r.get("payload_json"),
            })
            .collect())
    }

    /// Every entity of a session, oldest update first.
    pub async fn entities(&self, session_id: &Id) -> Result<Vec<RuntimeEntityRow>> {
        let rows = sqlx::query(
            "SELECT kind, entity_id, sequence, payload_json FROM agent_runtime_entities \
             WHERE session_id = ? ORDER BY sequence ASC",
        )
        .bind(session_id)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("list runtime entities"))?;
        rows.iter()
            .map(|r| {
                Ok(RuntimeEntityRow {
                    kind: r.get("kind"),
                    entity_id: r.get("entity_id"),
                    sequence: u(r.get("sequence")),
                    payload: serde_json::from_str(&r.get::<String, _>("payload_json"))
                        .map_err(|e| Error::Internal(format!("bad runtime entity: {e}")))?,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use otto_core::agent_runtime::ENGINE_THREAD_SOURCES;
    use serde_json::json;

    async fn mem_pool() -> DbPool {
        let opts = sqlx::sqlite::SqliteConnectOptions::new()
            .in_memory(true)
            .foreign_keys(true);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap();
        crate::migrator().run(&pool).await.unwrap();
        pool.into()
    }

    async fn seed(pool: &DbPool) {
        let now = fmt(Utc::now());
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, display_name, is_root, created_at) \
             VALUES ('u1', 'u', 'x', 'U', 0, ?)",
        )
        .bind(&now)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO workspaces (id, name, root_path, created_at) VALUES ('w1', 'W', '/tmp', ?)",
        )
        .bind(&now)
        .execute(pool)
        .await
        .unwrap();
    }

    fn row(kind: &str, id: &str, seq: u64, v: serde_json::Value) -> RuntimeEntityRow {
        RuntimeEntityRow {
            kind: kind.into(),
            entity_id: id.into(),
            sequence: seq,
            payload: v,
        }
    }

    #[tokio::test]
    async fn entities_upsert_newest_wins_and_advance_the_floor() {
        let pool = mem_pool().await;
        seed(&pool).await;
        let repo = AgentRuntimeRepo::new(pool);
        let rec = repo
            .create(NewRuntimeSession {
                id: "r1".into(),
                workspace_id: "w1".into(),
                provider: RuntimeProvider::Muse,
                title: "t".into(),
                cwd: "/tmp".into(),
                model: None,
                access_mode: RuntimeAccessMode::AutoAcceptEdits,
                parent_id: None,
                meta: Some(serde_json::json!({"personal_agent": "a1"})),
                created_by: "u1".into(),
            })
            .await
            .unwrap();
        assert_eq!(rec.session.status, RuntimeSessionStatus::Dormant);
        assert_eq!(rec.session.access_mode, RuntimeAccessMode::AutoAcceptEdits);
        assert_eq!(
            rec.session.meta,
            Some(serde_json::json!({"personal_agent": "a1"}))
        );
        let id: Id = "r1".into();
        repo.set_access_mode(&id, RuntimeAccessMode::FullAccess)
            .await
            .unwrap();
        assert_eq!(
            repo.get(&id).await.unwrap().session.access_mode,
            RuntimeAccessMode::FullAccess
        );
        repo.upsert_entities(&id, &[row("turn", "t1", 2, json!({"v":1}))])
            .await
            .unwrap();
        repo.upsert_entities(
            &id,
            &[
                row("turn", "t1", 5, json!({"v":2})),
                row("turn_item", "i1", 4, json!({"x":1})),
            ],
        )
        .await
        .unwrap();
        // An older write never overwrites a newer state.
        repo.upsert_entities(&id, &[row("turn", "t1", 3, json!({"v":0}))])
            .await
            .unwrap();
        let got = repo.entities(&id).await.unwrap();
        assert_eq!(
            got,
            vec![
                row("turn_item", "i1", 4, json!({"x":1})),
                row("turn", "t1", 5, json!({"v":2})),
            ]
        );
        let rec = repo.get(&id).await.unwrap();
        assert_eq!((rec.session.last_sequence, rec.seq_reserved), (5, 5));
        repo.reserve_seq(&id, 100).await.unwrap();
        repo.reserve_seq(&id, 50).await.unwrap();
        assert_eq!(repo.get(&id).await.unwrap().seq_reserved, 100);
        repo.set_native_thread_id(&id, "acp-1").await.unwrap();
        assert_eq!(
            repo.get(&id)
                .await
                .unwrap()
                .session
                .native_thread_id
                .as_deref(),
            Some("acp-1")
        );
        assert_eq!(repo.session_ids().await.unwrap(), vec![id.clone()]);
        repo.set_closed(&id).await.unwrap();
        assert!(repo.session_ids().await.unwrap().is_empty());
        assert_eq!(
            repo.list(&"w1".into(), Some(&"u1".into()))
                .await
                .unwrap()
                .len(),
            1
        );
        repo.delete(&id).await.unwrap();
        assert!(repo.entities(&id).await.unwrap().is_empty());
    }

    async fn new_session(repo: &AgentRuntimeRepo, id: &str, owner: &str, meta: serde_json::Value) {
        repo.create(NewRuntimeSession {
            id: id.into(),
            workspace_id: "w1".into(),
            provider: RuntimeProvider::Claude,
            title: id.into(),
            cwd: "/tmp".into(),
            model: None,
            access_mode: RuntimeAccessMode::ApprovalRequired,
            parent_id: None,
            meta: (!meta.is_null()).then_some(meta),
            created_by: owner.into(),
        })
        .await
        .unwrap();
    }

    async fn set_active(pool: &DbPool, id: &str, at: DateTime<Utc>) {
        sqlx::query("UPDATE agent_runtime_sessions SET last_active_at = ? WHERE id = ?")
            .bind(fmt(at))
            .bind(id)
            .execute(pool)
            .await
            .unwrap();
    }

    fn ids(recs: &[RuntimeSessionRecord]) -> Vec<&str> {
        recs.iter().map(|r| r.session.id.as_str()).collect()
    }

    #[tokio::test]
    async fn read_receipts_preserve_activity_but_task_changes_advance_it() {
        let pool = mem_pool().await;
        seed(&pool).await;
        let repo = AgentRuntimeRepo::new(pool.clone());
        let id = "older".to_owned();
        new_session(&repo, &id, "u1", json!(null)).await;
        let old = Utc::now() - chrono::TimeDelta::days(3);
        let seen = json!({"thread":{"thread_seen_at":"2026-12-12T12:00:00Z"}});
        let task = json!({"background_tasks":[{"id":"task"}]});
        for (seq, payload, active) in [
            (1, seen.clone(), false),
            (2, task.clone(), true),
            (3, task, false),
            (4, seen, true),
        ] {
            set_active(&pool, &id, old).await;
            let old = repo.get(&id).await.unwrap().session.last_active_at;
            repo.upsert_entities(&id, &[row("provider_session", "session", seq, payload)])
                .await
                .unwrap();
            let updated = repo.get(&id).await.unwrap().session;
            assert_eq!(updated.last_sequence, seq);
            assert_eq!(updated.last_active_at > old, active);
        }
    }

    #[tokio::test]
    async fn browse_threads_respects_scopes_tied_cursors_and_literal_search() {
        let pool = mem_pool().await;
        seed(&pool).await;
        let repo = AgentRuntimeRepo::new(pool.clone());
        let at = Utc::now();
        for id in ["A_1", "A_2", "A%3"] {
            new_session(&repo, id, "u1", json!(null)).await;
            set_active(&pool, id, at).await;
        }
        new_session(&repo, "engine", "u1", json!({"source":"workflow"})).await;
        let allowed = ["w1".to_string()];
        let user = "u1".to_string();
        let scope = Some((&user, &allowed[..]));
        // A new conversation's tail still needs the complete metadata.
        assert!(repo
            .history_window(&"A_1".into(), None, 41)
            .await
            .unwrap()
            .is_none());
        let rows = repo.browse_threads(scope, "", None).await.unwrap();
        let ids = rows.iter().map(|r| r.id.as_str()).collect::<Vec<_>>();
        assert_eq!(ids, ["A_2", "A_1", "A%3"]);
        let cursor = (&*rows[0].last_active_at, &*rows[0].id);
        let after = repo
            .browse_threads(scope, "a_", Some(cursor))
            .await
            .unwrap();
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].id, "A_1");
        assert_eq!(repo.browse_threads(None, "%", None).await.unwrap().len(), 1);
        for (owner, ws) in [("u2", "w1"), ("u1", "w2")] {
            let user = owner.to_string();
            let allowed = [ws.to_string()];
            let scope = Some((&user, &allowed[..]));
            assert!(repo
                .browse_threads(scope, "", None)
                .await
                .unwrap()
                .is_empty());
        }
    }

    /// Engine threads never reach a person's lists, so 50 fresh step threads
    /// cannot push the person's own out of the newest-500 window; a source
    /// filter still finds them, and a linked group is read by its root with
    /// no window at all.
    #[tokio::test]
    async fn engine_threads_stay_out_of_the_lists_and_groups_have_no_window() {
        let pool = mem_pool().await;
        seed(&pool).await;
        let repo = AgentRuntimeRepo::new(pool.clone());
        let old = Utc::now() - chrono::TimeDelta::days(3);
        new_session(&repo, "root", "u1", serde_json::Value::Null).await;
        set_active(&pool, "root", old).await;
        for (n, closed) in [("kid1", false), ("kid2", true)] {
            repo.create(NewRuntimeSession {
                id: n.into(),
                workspace_id: "w1".into(),
                provider: RuntimeProvider::Codex,
                title: n.into(),
                cwd: "/tmp".into(),
                model: None,
                access_mode: RuntimeAccessMode::ApprovalRequired,
                parent_id: Some("root".into()),
                meta: None,
                created_by: "u1".into(),
            })
            .await
            .unwrap();
            set_active(&pool, n, old).await;
            if closed {
                repo.set_closed(&n.into()).await.unwrap();
            }
        }
        for i in 0..600 {
            new_session(&repo, &format!("p{i:03}"), "u1", serde_json::Value::Null).await;
        }
        for (i, source) in ENGINE_THREAD_SOURCES.iter().cycle().take(50).enumerate() {
            new_session(
                &repo,
                &format!("e{i:02}"),
                "u1",
                json!({ "source": source }),
            )
            .await;
        }
        let w = "w1".to_string();
        for listed in [
            repo.list(&w, None).await.unwrap(),
            repo.list_all(Some(&"u1".to_string())).await.unwrap(),
        ] {
            assert_eq!(listed.len(), 500);
            assert!(listed.iter().all(|r| r.session.id.starts_with('p')));
        }
        let wf = repo
            .list_filtered(&w, None, Some("workflow"), None)
            .await
            .unwrap();
        assert_eq!(wf.len(), 17);
        let mut group = ids(&repo.list_linked(&"root".into()).await.unwrap())
            .into_iter()
            .map(str::to_string)
            .collect::<Vec<_>>();
        group.sort();
        assert_eq!(
            group,
            ["kid1", "kid2", "root"],
            "closed and old members included"
        );
    }

    /// The retention sweep's query: closed rows past `meta.retain_until` only.
    #[tokio::test]
    async fn retained_due_lists_closed_rows_past_their_date() {
        let pool = mem_pool().await;
        seed(&pool).await;
        let repo = AgentRuntimeRepo::new(pool.clone());
        let now = Utc::now();
        let at =
            |d: chrono::TimeDelta| (now + d).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        new_session(
            &repo,
            "past",
            "u1",
            json!({"retain_until": at(-chrono::TimeDelta::minutes(1))}),
        )
        .await;
        new_session(
            &repo,
            "open",
            "u1",
            json!({"retain_until": at(-chrono::TimeDelta::minutes(1))}),
        )
        .await;
        new_session(
            &repo,
            "future",
            "u1",
            json!({"retain_until": at(chrono::TimeDelta::hours(1))}),
        )
        .await;
        new_session(&repo, "plain", "u1", serde_json::Value::Null).await;
        for id in ["past", "future", "plain"] {
            repo.set_closed(&id.into()).await.unwrap();
        }
        assert_eq!(repo.retained_due(now, 200).await.unwrap(), ["past"]);
        assert!(repo.retained_due(now, 0).await.unwrap().is_empty());
    }

    /// The embedded page's lookup: by `meta.source` and/or `meta.origin.id`,
    /// owner-scoped like the plain list, closed rows included, newest first.
    #[tokio::test]
    async fn list_filtered_matches_source_and_origin_within_the_owner() {
        let pool = mem_pool().await;
        seed(&pool).await;
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, display_name, is_root, created_at) \
             VALUES ('u2', 'v', 'x', 'V', 0, ?)",
        )
        .bind(fmt(Utc::now()))
        .execute(&pool)
        .await
        .unwrap();
        let repo = AgentRuntimeRepo::new(pool.clone());
        let pr = |id: &str| json!({"source": "pr-agent", "origin": {"kind": "pr", "id": id}});
        new_session(&repo, "a", "u1", pr("repo#1")).await;
        new_session(&repo, "b", "u1", pr("repo#1")).await;
        new_session(&repo, "c", "u1", pr("repo#2")).await;
        new_session(&repo, "d", "u1", json!({"source": "connection-diagnose"})).await;
        new_session(&repo, "e", "u1", serde_json::Value::Null).await;
        new_session(&repo, "f", "u2", pr("repo#1")).await;
        let now = Utc::now();
        set_active(&pool, "a", now - chrono::TimeDelta::hours(2)).await;
        set_active(&pool, "b", now - chrono::TimeDelta::hours(1)).await;
        repo.set_closed(&"b".into()).await.unwrap();
        let (w, u1) = ("w1".to_string(), "u1".to_string());

        let got = repo
            .list_filtered(&w, Some(&u1), Some("pr-agent"), Some("repo#1"))
            .await
            .unwrap();
        assert_eq!(ids(&got), ["b", "a"], "newest first, closed kept");
        assert!(got[0].closed);
        let got = repo
            .list_filtered(&w, Some(&u1), Some("pr-agent"), None)
            .await
            .unwrap();
        assert_eq!(got.len(), 3);
        let got = repo
            .list_filtered(&w, Some(&u1), None, Some("repo#2"))
            .await
            .unwrap();
        assert_eq!(ids(&got), ["c"]);
        // An admin (no owner) sees the other user's thread too.
        let got = repo
            .list_filtered(&w, None, Some("pr-agent"), Some("repo#1"))
            .await
            .unwrap();
        assert_eq!(got.len(), 3);
        assert!(repo
            .list_filtered(&w, Some(&u1), Some("connection-diagnose"), Some("repo#1"))
            .await
            .unwrap()
            .is_empty());
        // No filter = the plain list (all six for the admin view).
        assert_eq!(
            repo.list_filtered(&w, None, None, None)
                .await
                .unwrap()
                .len(),
            6
        );
    }

    /// A row from a newer build (a provider this build can't parse) is left
    /// out of every list instead of failing it.
    #[tokio::test]
    async fn lists_skip_a_row_with_an_unknown_provider() {
        let pool = mem_pool().await;
        seed(&pool).await;
        let repo = AgentRuntimeRepo::new(pool.clone());
        new_session(&repo, "a", "u1", json!({"source": "pr-agent"})).await;
        new_session(&repo, "b", "u1", json!({"source": "pr-agent"})).await;
        sqlx::query("UPDATE agent_runtime_sessions SET provider = 'future' WHERE id = 'b'")
            .execute(&pool)
            .await
            .unwrap();
        let w = "w1".to_string();
        assert_eq!(ids(&repo.list(&w, None).await.unwrap()), ["a"]);
        assert_eq!(ids(&repo.list_all(None).await.unwrap()), ["a"]);
        let got = repo
            .list_filtered(&w, None, Some("pr-agent"), None)
            .await
            .unwrap();
        assert_eq!(ids(&got), ["a"]);
    }

    /// Gemini was a provider once. A thread stored with it is left out of the
    /// lists and of boot recovery's work list; every other thread stays.
    #[tokio::test]
    async fn a_stored_gemini_thread_hides_no_other_thread() {
        let pool = mem_pool().await;
        seed(&pool).await;
        let repo = AgentRuntimeRepo::new(pool.clone());
        new_session(&repo, "a", "u1", json!(null)).await;
        new_session(&repo, "b", "u1", json!(null)).await;
        sqlx::query("UPDATE agent_runtime_sessions SET provider = 'gemini' WHERE id = 'b'")
            .execute(&pool)
            .await
            .unwrap();
        let (w, u) = ("w1".to_string(), "u1".to_string());
        assert_eq!(ids(&repo.list(&w, Some(&u)).await.unwrap()), ["a"]);
        assert_eq!(ids(&repo.list_all(Some(&u)).await.unwrap()), ["a"]);
        let member = repo.list_all_in_workspaces(None, &[w]).await.unwrap();
        assert_eq!(ids(&member), ["a"]);
        assert_eq!(repo.session_ids().await.unwrap(), ["a"]);
    }

    /// The auto-close sweep's candidates: open, a listed source, idle before
    /// the cutoff, keyset-paged by id.
    #[tokio::test]
    async fn idle_open_ids_with_source_pages_only_idle_open_embedded_rows() {
        let pool = mem_pool().await;
        seed(&pool).await;
        let repo = AgentRuntimeRepo::new(pool.clone());
        let now = Utc::now();
        let old = now - chrono::TimeDelta::hours(13);
        for (id, meta) in [
            ("s1", json!({"source": "pr-agent"})),
            ("s2", json!({"source": "connection-diagnose"})),
            ("s3", json!({"source": "pr-agent"})),
            ("s4", json!({"source": "personal_agent"})),
            ("s5", serde_json::Value::Null),
            ("s6", json!({"source": "pr-agent"})),
        ] {
            new_session(&repo, id, "u1", meta).await;
            set_active(&pool, id, old).await;
        }
        repo.set_closed(&"s3".into()).await.unwrap();
        set_active(&pool, "s6", now).await;
        let cutoff = now - chrono::TimeDelta::hours(12);
        let sources = ["pr-agent", "connection-diagnose"];
        let all = repo
            .idle_open_ids_with_source(&sources, cutoff, "", 100)
            .await
            .unwrap();
        assert_eq!(all, ["s1", "s2"]);
        let page = repo
            .idle_open_ids_with_source(&sources, cutoff, "", 1)
            .await
            .unwrap();
        assert_eq!(page, ["s1"]);
        let next = repo
            .idle_open_ids_with_source(&sources, cutoff, "s1", 1)
            .await
            .unwrap();
        assert_eq!(next, ["s2"]);
        assert!(repo
            .idle_open_ids_with_source(&[], cutoff, "", 100)
            .await
            .unwrap()
            .is_empty());
    }

    /// Session list reads denormalized `last_turn_status`/`last_error_class`
    /// directly and seeks `idx_agent_runtime_sessions_ws_active` (migration
    /// 0247) with zero temp B-tree sorts and zero entity subqueries.
    #[tokio::test]
    async fn the_latest_turn_columns_seek_an_index() {
        let pool = mem_pool().await;
        let plan: Vec<String> = sqlx::query(concat!(
            "EXPLAIN QUERY PLAN SELECT ",
            session_cols!(),
            " FROM agent_runtime_sessions WHERE workspace_id = 'w' \
             ORDER BY last_active_at DESC LIMIT 500"
        ))
        .fetch_all(&pool)
        .await
        .unwrap()
        .iter()
        .map(|r| r.get::<String, _>("detail"))
        .collect();
        let sorts = plan.iter().filter(|d| d.contains("TEMP B-TREE")).count();
        assert_eq!(sorts, 0, "{plan:?}");
        assert!(
            plan.iter()
                .any(|d| d.contains("idx_agent_runtime_sessions_ws_active")),
            "{plan:?}"
        );
    }

    /// Cross-workspace `list_all` uses the partial index
    /// `idx_agent_runtime_sessions_user_active` (migration 0247) without a temp
    /// B-tree sort, and `retained_due` seeks `idx_agent_runtime_sessions_retain_due`
    /// (migration 0248). Also guards that `not_engine!()` stays in sync with
    /// `ENGINE_THREAD_SOURCES`.
    #[tokio::test]
    async fn partial_indexes_are_used_by_list_all_and_retained_due() {
        assert_eq!(
            otto_core::agent_runtime::ENGINE_THREAD_SOURCES,
            ["workflow", "review", "review_summarizer"]
        );
        let pool = mem_pool().await;
        let plan: Vec<String> = sqlx::query(concat!(
            "EXPLAIN QUERY PLAN SELECT ",
            session_cols!(),
            " FROM agent_runtime_sessions WHERE 1=1 ",
            not_engine!(),
            " ORDER BY last_active_at DESC LIMIT 500"
        ))
        .fetch_all(&pool)
        .await
        .unwrap()
        .iter()
        .map(|r| r.get::<String, _>("detail"))
        .collect();
        let sorts = plan.iter().filter(|d| d.contains("TEMP B-TREE")).count();
        assert_eq!(sorts, 0, "{plan:?}");
        assert!(
            plan.iter()
                .any(|d| d.contains("idx_agent_runtime_sessions_user_active")),
            "{plan:?}"
        );

        let retain_plan: Vec<String> = sqlx::query(
            "EXPLAIN QUERY PLAN SELECT id FROM agent_runtime_sessions WHERE closed = 1 \
             AND json_valid(meta) \
             AND json_extract(meta, '$.retain_until') IS NOT NULL \
             AND (CASE WHEN json_valid(meta) THEN json_extract(meta, '$.retain_until') END) < '2030-01-01T00:00:00Z' \
             LIMIT 100",
        )
        .fetch_all(&pool)
        .await
        .unwrap()
        .iter()
        .map(|r| r.get::<String, _>("detail"))
        .collect();
        assert!(
            retain_plan
                .iter()
                .any(|d| d.contains("idx_agent_runtime_sessions_retain_due")),
            "{retain_plan:?}"
        );
    }

    /// "Default model" must store NULL (the next spawn runs the provider's
    /// default), and the effort is session state every respawn re-applies.
    #[tokio::test]
    async fn model_clears_to_null_and_effort_round_trips() {
        let pool = mem_pool().await;
        seed(&pool).await;
        let repo = AgentRuntimeRepo::new(pool);
        new_session(&repo, "m1", "u1", serde_json::Value::Null).await;
        let id: Id = "m1".into();
        assert_eq!(repo.get(&id).await.unwrap().session.effort, None);
        repo.set_model(&id, "opus").await.unwrap();
        repo.set_effort(&id, Some("high")).await.unwrap();
        let s = repo.get(&id).await.unwrap().session;
        assert_eq!(s.model.as_deref(), Some("opus"));
        assert_eq!(s.effort.as_deref(), Some("high"));
        repo.clear_model(&id).await.unwrap();
        repo.set_effort(&id, None).await.unwrap();
        let s = repo.get(&id).await.unwrap().session;
        assert_eq!(s.model, None);
        assert_eq!(s.effort, None);
    }
}
