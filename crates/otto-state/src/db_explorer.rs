//! DB Explorer repository: saved queries, query history, dashboards, widgets.

use crate::DbPool;
use chrono::{DateTime, Utc};
use otto_core::{new_id, Id, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::Row;

use crate::convert::{dberr, fmt, json, ts};

// --- Domain ----------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedQuery {
    pub id: Id,
    pub workspace_id: Id,
    pub connection_id: Option<Id>,
    pub name: String,
    pub statement: String,
    pub created_by: Id,
    pub created_at: DateTime<Utc>,
    /// The visual builder's canvas (opaque to the daemon); None = a text query.
    #[serde(default)]
    pub builder: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: Id,
    pub connection_id: Id,
    pub statement: String,
    pub ok: bool,
    pub duration_ms: i64,
    pub row_count: i64,
    pub error: Option<String>,
    /// Who ran this query. `None` for rows recorded before migration 0042
    /// (legacy single-user data). Non-admin filtered views only show rows
    /// where `user_id` matches the caller; legacy rows are invisible to them.
    pub user_id: Option<Id>,
    pub created_at: DateTime<Utc>,
    /// Full length (chars) of `statement` when a LIST response clipped it to
    /// [`HISTORY_PREVIEW_CHARS`]; absent when `statement` is the whole text.
    /// The full text comes from [`DbExplorerRepo::get_history`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub statement_len: Option<i64>,
    /// What ran it: `agent`, `import`, `export` or `multirun`; absent
    /// for the person's own run in the editor and for rows before 0261.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
}

/// How much of each statement a history LIST returns. An import or a pasted
/// script can store hundreds of KB per row, and the sidebar re-lists up to
/// 1,000 rows after every run — the rows stay intact in the DB (no retention
/// change); only the list payload is a preview.
pub const HISTORY_PREVIEW_CHARS: i64 = 16 * 1024;

/// History rows kept per connection and user; older rows are deleted on insert.
const HISTORY_KEEP: i64 = if cfg!(test) { 10 } else { 5000 };

/// Credential literals that must not reach history: MySQL `IDENTIFIED [WITH
/// plugin] BY '…'` and `SET PASSWORD [FOR u] = '…'`, Postgres `PASSWORD '…'`,
/// Redis `AUTH …` and `CONFIG SET requirepass|masterauth …`. A plain
/// `password` column or `WHERE password = '…'` is left alone.
fn redact_credentials(statement: &str) -> std::borrow::Cow<'_, str> {
    use regex::Regex;
    use std::sync::LazyLock;
    static SQL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?i)(\bIDENTIFIED\s+(?:WITH\s+\S+\s+)?BY\s*|\bSET\s+PASSWORD(?:\s+FOR\s+\S+)?\s*=\s*|\bPASSWORD\s+)(?:'(?:[^'\\]|\\.|'')*'|"(?:[^"\\]|\\.)*")"#,
        )
        .expect("valid regex")
    });
    static REDIS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?im)^([ \t]*(?:AUTH|CONFIG[ \t]+SET[ \t]+(?:requirepass|masterauth))[ \t]+)\S.*$",
        )
        .expect("valid regex")
    });
    let sql = SQL.replace_all(statement, "${1}'***'");
    if !REDIS.is_match(&sql) {
        return sql;
    }
    std::borrow::Cow::Owned(REDIS.replace_all(&sql, "${1}***").into_owned())
}

/// Column list for history LIST queries: the statement is clipped in SQL so the
/// full text never leaves SQLite.
const HISTORY_LIST_COLS: &str = "id, connection_id, ok, duration_ms, row_count, error, user_id, \
     origin, created_at, substr(statement, 1, 16384) AS statement, length(statement) AS statement_len";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Dashboard {
    pub id: Id,
    pub workspace_id: Id,
    pub name: String,
    /// JSON array of `{ widget_id, x, y, w, h }`.
    pub layout: Value,
    pub refresh_secs: Option<i64>,
    pub created_by: Id,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Widget {
    pub id: Id,
    pub workspace_id: Id,
    pub dashboard_id: Option<Id>,
    pub connection_id: Id,
    pub title: String,
    pub statement: String,
    /// "table" | "line" | "bar" | "area" | "pie" | "number".
    pub viz: String,
    /// JSON: `{ x?, y?[], category?, value? }` — which columns drive the chart.
    pub mapping: Value,
    pub options: Value,
    pub created_by: Id,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

// --- Inputs ----------------------------------------------------------------

pub struct NewSavedQuery {
    pub workspace_id: Id,
    pub connection_id: Option<Id>,
    pub name: String,
    pub statement: String,
    pub created_by: Id,
    pub builder: Option<Value>,
}

pub struct NewWidget {
    pub workspace_id: Id,
    pub dashboard_id: Option<Id>,
    pub connection_id: Id,
    pub title: String,
    pub statement: String,
    pub viz: String,
    pub mapping: Value,
    pub options: Value,
    pub created_by: Id,
}

// --- Repo ------------------------------------------------------------------

#[derive(Clone)]
pub struct DbExplorerRepo {
    pool: DbPool,
}

fn row_to_saved(r: &sqlx::sqlite::SqliteRow) -> Result<SavedQuery> {
    Ok(SavedQuery {
        id: r.get("id"),
        workspace_id: r.get("workspace_id"),
        connection_id: r.get("connection_id"),
        name: r.get("name"),
        statement: r.get("statement"),
        created_by: r.get("created_by"),
        created_at: ts(&r.get::<String, _>("created_at"))?,
        builder: r
            .get::<Option<String>, _>("builder_json")
            .and_then(|s| json(&s).ok()),
    })
}

fn row_to_history(r: &sqlx::sqlite::SqliteRow) -> Result<HistoryEntry> {
    Ok(HistoryEntry {
        id: r.get("id"),
        connection_id: r.get("connection_id"),
        statement: r.get("statement"),
        ok: r.get::<i64, _>("ok") != 0,
        duration_ms: r.get("duration_ms"),
        row_count: r.get("row_count"),
        error: r.get("error"),
        user_id: r.get("user_id"),
        origin: r.get("origin"),
        created_at: ts(&r.get::<String, _>("created_at"))?,
        // Only list queries select `statement_len`; set it only when clipped.
        statement_len: r
            .try_get::<i64, _>("statement_len")
            .ok()
            .filter(|n| *n > HISTORY_PREVIEW_CHARS),
    })
}

fn row_to_dashboard(r: &sqlx::sqlite::SqliteRow) -> Result<Dashboard> {
    Ok(Dashboard {
        id: r.get("id"),
        workspace_id: r.get("workspace_id"),
        name: r.get("name"),
        layout: json(&r.get::<String, _>("layout_json"))?,
        refresh_secs: r.get("refresh_secs"),
        created_by: r.get("created_by"),
        created_at: ts(&r.get::<String, _>("created_at"))?,
        updated_at: ts(&r.get::<String, _>("updated_at"))?,
    })
}

fn row_to_widget(r: &sqlx::sqlite::SqliteRow) -> Result<Widget> {
    Ok(Widget {
        id: r.get("id"),
        workspace_id: r.get("workspace_id"),
        dashboard_id: r.get("dashboard_id"),
        connection_id: r.get("connection_id"),
        title: r.get("title"),
        statement: r.get("statement"),
        viz: r.get("viz"),
        mapping: json(&r.get::<String, _>("mapping_json"))?,
        options: json(&r.get::<String, _>("options_json"))?,
        created_by: r.get("created_by"),
        created_at: ts(&r.get::<String, _>("created_at"))?,
        updated_at: ts(&r.get::<String, _>("updated_at"))?,
    })
}

impl DbExplorerRepo {
    pub fn new(pool: impl Into<DbPool>) -> Self {
        let pool: DbPool = pool.into();
        Self { pool }
    }

    // -- Saved queries ------------------------------------------------------

    pub async fn create_saved(&self, q: NewSavedQuery) -> Result<SavedQuery> {
        let id = new_id();
        let now = fmt(Utc::now());
        sqlx::query(
            "INSERT INTO db_saved_queries (id, workspace_id, connection_id, name, statement,
                                           created_by, created_at, builder_json)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(&q.workspace_id)
        .bind(&q.connection_id)
        .bind(&q.name)
        .bind(&q.statement)
        .bind(&q.created_by)
        .bind(&now)
        .bind(q.builder.as_ref().map(Value::to_string))
        .execute(&self.pool)
        .await
        .map_err(dberr("create saved query"))?;
        self.get_saved(&id).await
    }

    pub async fn get_saved(&self, id: &Id) -> Result<SavedQuery> {
        let row = sqlx::query(
            "SELECT id, workspace_id, connection_id, name, statement, created_by, created_at, builder_json \
             FROM db_saved_queries WHERE id = ?",
        )
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .map_err(dberr("get saved query"))?;
        row_to_saved(&row)
    }

    /// Update a saved query's name, statement and/or builder doc in place.
    /// `None` fields are left unchanged (COALESCE keeps the stored value), so a
    /// rename and a statement update can be sent independently. A kept doc
    /// that no longer matches the statement is ignored by the UI. Returns the
    /// updated row.
    pub async fn update_saved(
        &self,
        id: &Id,
        name: Option<&str>,
        statement: Option<&str>,
        builder: Option<&Value>,
    ) -> Result<SavedQuery> {
        sqlx::query(
            "UPDATE db_saved_queries
                SET name = COALESCE(?, name),
                    statement = COALESCE(?, statement),
                    builder_json = COALESCE(?, builder_json)
              WHERE id = ?",
        )
        .bind(name)
        .bind(statement)
        .bind(builder.map(Value::to_string))
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("update saved query"))?;
        self.get_saved(id).await
    }

    pub async fn delete_saved(&self, id: &Id) -> Result<()> {
        sqlx::query("DELETE FROM db_saved_queries WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("delete saved query"))?;
        Ok(())
    }

    // -- History ------------------------------------------------------------

    /// Insert a history row. `user_id` is the caller who executed the statement;
    /// it is recorded since migration 0042 and used to scope per-user history views.
    #[allow(clippy::too_many_arguments)]
    pub async fn add_history(
        &self,
        connection_id: &Id,
        user_id: &Id,
        statement: &str,
        ok: bool,
        duration_ms: i64,
        row_count: i64,
        error: Option<&str>,
        origin: Option<&str>,
    ) -> Result<()> {
        let id = new_id();
        let now = fmt(Utc::now());
        sqlx::query(
            "INSERT INTO db_query_history (id, connection_id, user_id, statement, ok, duration_ms,
                                           row_count, error, origin, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(connection_id)
        .bind(user_id)
        .bind(redact_credentials(statement).as_ref())
        .bind(i64::from(ok))
        .bind(duration_ms)
        .bind(row_count)
        .bind(error)
        .bind(origin)
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(dberr("add history"))?;
        // Retention (C-092): keep the newest HISTORY_KEEP rows per connection
        // and user (the 0154 index serves the scan).
        sqlx::query(
            "DELETE FROM db_query_history WHERE id IN (
                SELECT id FROM db_query_history WHERE connection_id = ? AND user_id = ?
                ORDER BY created_at DESC, rowid DESC LIMIT -1 OFFSET ?)",
        )
        .bind(connection_id)
        .bind(user_id)
        .bind(HISTORY_KEEP)
        .execute(&self.pool)
        .await
        .map_err(dberr("prune history"))?;
        Ok(())
    }

    /// Return all history for a connection, unfiltered. For root / workspace-Admin use.
    pub async fn list_history(&self, connection_id: &Id, limit: i64) -> Result<Vec<HistoryEntry>> {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {HISTORY_LIST_COLS} FROM db_query_history WHERE connection_id = ?
             ORDER BY created_at DESC LIMIT ?"
        )))
        .bind(connection_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("list history"))?;
        rows.iter().map(row_to_history).collect()
    }

    /// Return history for a connection scoped to a single user. Used for
    /// non-root callers: only shows rows where `user_id = caller_id`.
    ///
    /// Legacy rows with `user_id = NULL` (pre-0041) are excluded — they predate
    /// multi-user and cannot be attributed to any specific user.
    pub async fn list_history_for_user(
        &self,
        connection_id: &Id,
        user_id: &Id,
        limit: i64,
    ) -> Result<Vec<HistoryEntry>> {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {HISTORY_LIST_COLS} FROM db_query_history WHERE connection_id = ? AND user_id = ?
             ORDER BY created_at DESC LIMIT ?"
        )))
        .bind(connection_id)
        .bind(user_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("list history for user"))?;
        rows.iter().map(row_to_history).collect()
    }

    /// One history row with its FULL statement (the list returns previews).
    pub async fn get_history(&self, id: &Id) -> Result<HistoryEntry> {
        let row = sqlx::query(
            "SELECT id, connection_id, statement, ok, duration_ms, row_count, error, user_id, origin, created_at \
             FROM db_query_history WHERE id = ?",
        )
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(dberr("get history"))?
            .ok_or_else(|| otto_core::Error::NotFound(format!("history entry {id}")))?;
        row_to_history(&row)
    }

    /// Return all saved queries for a workspace, unfiltered. For root / workspace-Admin use.
    pub async fn list_saved(&self, ws: &Id) -> Result<Vec<SavedQuery>> {
        let rows = sqlx::query(
            "SELECT id, workspace_id, connection_id, name, statement, created_by, created_at, builder_json \
             FROM db_saved_queries WHERE workspace_id = ? ORDER BY created_at DESC",
        )
        .bind(ws)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("list saved queries"))?;
        rows.iter().map(row_to_saved).collect()
    }

    /// Return saved queries for a workspace scoped to a single user. Used for
    /// non-root callers: only shows rows where `created_by = caller_id`.
    pub async fn list_saved_for_user(&self, ws: &Id, user_id: &Id) -> Result<Vec<SavedQuery>> {
        let rows = sqlx::query(
            "SELECT id, workspace_id, connection_id, name, statement, created_by, created_at, builder_json \
             FROM db_saved_queries WHERE workspace_id = ? AND created_by = ?
             ORDER BY created_at DESC",
        )
        .bind(ws)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("list saved queries for user"))?;
        rows.iter().map(row_to_saved).collect()
    }

    // -- Dashboards ---------------------------------------------------------

    /// All dashboards for a workspace — root / ws-Admin view.
    pub async fn list_dashboards(&self, ws: &Id) -> Result<Vec<Dashboard>> {
        let rows = sqlx::query(
            "SELECT id, workspace_id, name, layout_json, refresh_secs, created_by, created_at, updated_at \
             FROM db_dashboards WHERE workspace_id = ? ORDER BY name",
        )
            .bind(ws)
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("list dashboards"))?;
        rows.iter().map(row_to_dashboard).collect()
    }

    /// Dashboards for a workspace scoped to a single user — non-admin view (#L13).
    pub async fn list_dashboards_for_user(&self, ws: &Id, user_id: &Id) -> Result<Vec<Dashboard>> {
        let rows = sqlx::query(
            "SELECT id, workspace_id, name, layout_json, refresh_secs, created_by, created_at, updated_at \
             FROM db_dashboards WHERE workspace_id = ? AND created_by = ? ORDER BY name",
        )
        .bind(ws)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("list dashboards for user"))?;
        rows.iter().map(row_to_dashboard).collect()
    }

    pub async fn get_dashboard(&self, id: &Id) -> Result<Dashboard> {
        let row = sqlx::query(
            "SELECT id, workspace_id, name, layout_json, refresh_secs, created_by, created_at, updated_at \
             FROM db_dashboards WHERE id = ?",
        )
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .map_err(dberr("get dashboard"))?;
        row_to_dashboard(&row)
    }

    pub async fn create_dashboard(
        &self,
        ws: &Id,
        name: &str,
        created_by: &Id,
    ) -> Result<Dashboard> {
        let id = new_id();
        let now = fmt(Utc::now());
        sqlx::query(
            "INSERT INTO db_dashboards (id, workspace_id, name, layout_json, refresh_secs,
                                        created_by, created_at, updated_at)
             VALUES (?, ?, ?, '[]', NULL, ?, ?, ?)",
        )
        .bind(&id)
        .bind(ws)
        .bind(name)
        .bind(created_by)
        .bind(&now)
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(dberr("create dashboard"))?;
        self.get_dashboard(&id).await
    }

    /// Patch a dashboard. Omitted fields keep the value the row has AT WRITE
    /// TIME (`COALESCE` / `CASE` in the one UPDATE), so two PATCHes touching
    /// different fields — a layout save racing a rename — never undo each other.
    pub async fn update_dashboard(
        &self,
        id: &Id,
        name: Option<&str>,
        layout: Option<&Value>,
        refresh_secs: Option<Option<i64>>,
    ) -> Result<Dashboard> {
        let layout_json = layout.map(Value::to_string);
        let now = fmt(Utc::now());
        sqlx::query(
            "UPDATE db_dashboards SET name = COALESCE(?, name),
                                      layout_json = COALESCE(?, layout_json),
                                      refresh_secs = CASE WHEN ? THEN ? ELSE refresh_secs END,
                                      updated_at = ?
             WHERE id = ?",
        )
        .bind(name)
        .bind(&layout_json)
        .bind(refresh_secs.is_some())
        .bind(refresh_secs.flatten())
        .bind(&now)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("update dashboard"))?;
        // An unknown id surfaces as the read's not-found.
        self.get_dashboard(id).await
    }

    /// Delete a dashboard AND its widgets in one transaction — the UI promises
    /// "… and its widgets", and `db_widgets.dashboard_id` has no FK to cascade,
    /// so leaving them would strand rows no screen can show or delete.
    pub async fn delete_dashboard(&self, id: &Id) -> Result<()> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(dberr("delete dashboard tx"))?;
        sqlx::query("DELETE FROM db_widgets WHERE dashboard_id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(dberr("delete dashboard widgets"))?;
        sqlx::query("DELETE FROM db_dashboards WHERE id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(dberr("delete dashboard"))?;
        tx.commit()
            .await
            .map_err(dberr("delete dashboard commit"))?;
        Ok(())
    }

    /// The workspace a dashboard belongs to, `None` when it doesn't exist —
    /// the widget routes refuse a `dashboard_id` outside the widget's
    /// workspace.
    pub async fn dashboard_workspace(&self, id: &str) -> Result<Option<Id>> {
        sqlx::query_scalar::<_, String>("SELECT workspace_id FROM db_dashboards WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(dberr("dashboard workspace"))
    }

    // -- Widgets ------------------------------------------------------------

    /// All widgets for a workspace — root / ws-Admin view.
    pub async fn list_widgets(&self, ws: &Id) -> Result<Vec<Widget>> {
        let rows = sqlx::query(
            "SELECT id, workspace_id, dashboard_id, connection_id, title, statement, viz, \
                    mapping_json, options_json, created_by, created_at, updated_at \
             FROM db_widgets WHERE workspace_id = ? ORDER BY created_at",
        )
        .bind(ws)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("list widgets"))?;
        rows.iter().map(row_to_widget).collect()
    }

    /// Widgets for a workspace scoped to a single user — non-admin view (#L13).
    pub async fn list_widgets_for_user(&self, ws: &Id, user_id: &Id) -> Result<Vec<Widget>> {
        let rows = sqlx::query(
            "SELECT id, workspace_id, dashboard_id, connection_id, title, statement, viz, \
                    mapping_json, options_json, created_by, created_at, updated_at \
             FROM db_widgets WHERE workspace_id = ? AND created_by = ? ORDER BY created_at",
        )
        .bind(ws)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("list widgets for user"))?;
        rows.iter().map(row_to_widget).collect()
    }

    pub async fn get_widget(&self, id: &Id) -> Result<Widget> {
        let row = sqlx::query(
            "SELECT id, workspace_id, dashboard_id, connection_id, title, statement, viz, \
                    mapping_json, options_json, created_by, created_at, updated_at \
             FROM db_widgets WHERE id = ?",
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("get widget"))?;
        row_to_widget(&row)
    }

    pub async fn create_widget(&self, w: NewWidget) -> Result<Widget> {
        let id = new_id();
        let now = fmt(Utc::now());
        sqlx::query(
            "INSERT INTO db_widgets (id, workspace_id, dashboard_id, connection_id, title,
                                     statement, viz, mapping_json, options_json, created_by,
                                     created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(&w.workspace_id)
        .bind(&w.dashboard_id)
        .bind(&w.connection_id)
        .bind(&w.title)
        .bind(&w.statement)
        .bind(&w.viz)
        .bind(w.mapping.to_string())
        .bind(w.options.to_string())
        .bind(&w.created_by)
        .bind(&now)
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(dberr("create widget"))?;
        self.get_widget(&id).await
    }

    /// Patch a widget with one UPDATE: omitted fields keep the row's value at
    /// write time (`COALESCE`), and the tri-state `dashboard_id` (omit / move /
    /// unfile) is a `CASE`, so a title edit racing a move keeps both.
    #[allow(clippy::too_many_arguments)]
    pub async fn update_widget(
        &self,
        id: &Id,
        dashboard_id: Option<Option<&str>>,
        title: Option<&str>,
        statement: Option<&str>,
        viz: Option<&str>,
        mapping: Option<&Value>,
        options: Option<&Value>,
    ) -> Result<Widget> {
        let mapping_json = mapping.map(Value::to_string);
        let options_json = options.map(Value::to_string);
        let now = fmt(Utc::now());
        sqlx::query(
            "UPDATE db_widgets SET dashboard_id = CASE WHEN ? THEN ? ELSE dashboard_id END,
                                   title = COALESCE(?, title),
                                   statement = COALESCE(?, statement),
                                   viz = COALESCE(?, viz),
                                   mapping_json = COALESCE(?, mapping_json),
                                   options_json = COALESCE(?, options_json),
                                   updated_at = ?
             WHERE id = ?",
        )
        .bind(dashboard_id.is_some())
        .bind(dashboard_id.flatten())
        .bind(title)
        .bind(statement)
        .bind(viz)
        .bind(&mapping_json)
        .bind(&options_json)
        .bind(&now)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("update widget"))?;
        self.get_widget(id).await
    }

    pub async fn delete_widget(&self, id: &Id) -> Result<()> {
        sqlx::query("DELETE FROM db_widgets WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("delete widget"))?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Tests — Task 3.6: owner-scope DB history + saved queries (#L11–#L13)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DbPool;

    /// Spin up an in-memory SQLite pool with all migrations applied.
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

    /// Seed a user row and return their id.
    async fn seed_user(pool: &DbPool, username: &str, is_root: bool) -> Id {
        let id = otto_core::new_id();
        let now = crate::convert::fmt(Utc::now());
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, display_name, is_root, disabled, created_at)
             VALUES (?, ?, ?, ?, ?, 0, ?)",
        )
        .bind(&id)
        .bind(username)
        .bind("hash")
        .bind(username)
        .bind(is_root as i64)
        .bind(&now)
        .execute(pool)
        .await
        .unwrap();
        id
    }

    /// Seed a workspace and return its id.
    async fn seed_workspace(pool: &DbPool) -> Id {
        let ws_id = otto_core::new_id();
        let now = crate::convert::fmt(Utc::now());
        sqlx::query("INSERT INTO workspaces (id, name, root_path, created_at) VALUES (?, ?, ?, ?)")
            .bind(&ws_id)
            .bind("test-ws")
            .bind("/tmp/test-ws")
            .bind(&now)
            .execute(pool)
            .await
            .unwrap();
        ws_id
    }

    /// Seed a connection and return its id. Needed so add_history can reference it.
    async fn seed_connection(pool: &DbPool, ws_id: &Id, created_by: &Id) -> Id {
        let conn_id = otto_core::new_id();
        let now = crate::convert::fmt(Utc::now());
        sqlx::query(
            "INSERT INTO connections (id, workspace_id, name, kind, params_json, created_by, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&conn_id)
        .bind(ws_id)
        .bind("test-conn")
        .bind("mysql")
        .bind("{}")
        .bind(created_by)
        .bind(&now)
        .execute(pool)
        .await
        .unwrap();
        conn_id
    }

    // ── Dashboards & widgets ────────────────────────────────────────────────

    /// Deleting a dashboard removes its widgets in the same transaction, and a
    /// partial PATCH keeps the other fields as they are at write time.
    #[tokio::test]
    async fn dashboard_delete_takes_its_widgets_and_patches_are_partial() {
        let pool = mem_pool().await;
        let repo = DbExplorerRepo::new(pool.clone());
        let user = seed_user(&pool, "alice", false).await;
        let ws_id = seed_workspace(&pool).await;
        let conn_id = seed_connection(&pool, &ws_id, &user).await;
        let dash = repo.create_dashboard(&ws_id, "ops", &user).await.unwrap();
        let other = repo.create_dashboard(&ws_id, "keep", &user).await.unwrap();
        let widget = |dashboard_id: Option<Id>| NewWidget {
            workspace_id: ws_id.clone(),
            dashboard_id,
            connection_id: conn_id.clone(),
            title: "w".into(),
            statement: "SELECT 1".into(),
            viz: "table".into(),
            mapping: serde_json::json!({}),
            options: serde_json::json!({}),
            created_by: user.clone(),
        };
        let filed = repo
            .create_widget(widget(Some(dash.id.clone())))
            .await
            .unwrap();
        let kept = repo
            .create_widget(widget(Some(other.id.clone())))
            .await
            .unwrap();
        assert_eq!(
            repo.dashboard_workspace(&dash.id).await.unwrap().as_deref(),
            Some(ws_id.as_str())
        );
        assert_eq!(repo.dashboard_workspace("nope").await.unwrap(), None);

        // Two PATCHes on different fields both land.
        repo.update_dashboard(&other.id, None, None, Some(Some(30)))
            .await
            .unwrap();
        let d = repo
            .update_dashboard(&other.id, Some("renamed"), None, None)
            .await
            .unwrap();
        assert_eq!((d.name.as_str(), d.refresh_secs), ("renamed", Some(30)));
        let d = repo
            .update_dashboard(&other.id, None, None, Some(None))
            .await
            .unwrap();
        assert_eq!((d.name.as_str(), d.refresh_secs), ("renamed", None));
        repo.update_widget(&kept.id, None, Some("t2"), None, None, None, None)
            .await
            .unwrap();
        let w = repo
            .update_widget(&kept.id, Some(None), None, None, None, None, None)
            .await
            .unwrap();
        assert_eq!((w.title.as_str(), w.dashboard_id.as_deref()), ("t2", None));
        assert!(repo
            .update_dashboard(&"missing".to_string(), Some("x"), None, None)
            .await
            .is_err());

        repo.delete_dashboard(&dash.id).await.unwrap();
        let left: Vec<Id> = repo
            .list_widgets(&ws_id)
            .await
            .unwrap()
            .into_iter()
            .map(|w| w.id)
            .collect();
        assert_eq!(
            left,
            vec![kept.id.clone()],
            "the deleted dashboard's widget {} must go",
            filed.id
        );
    }

    // ── History isolation (#L11) ─────────────────────────────────────────────

    /// User A runs a query → user B's per-user history list does NOT include it.
    #[tokio::test]
    async fn history_user_a_invisible_to_user_b() {
        let pool = mem_pool().await;
        let repo = DbExplorerRepo::new(pool.clone());

        let user_a = seed_user(&pool, "alice", false).await;
        let user_b = seed_user(&pool, "bob", false).await;
        let ws_id = seed_workspace(&pool).await;
        let conn_id = seed_connection(&pool, &ws_id, &user_a).await;

        // A records a query.
        repo.add_history(&conn_id, &user_a, "SELECT 1", true, 10, 1, None, None)
            .await
            .unwrap();

        // B's per-user list is empty.
        let b_history = repo
            .list_history_for_user(&conn_id, &user_b, 100)
            .await
            .unwrap();
        assert!(
            b_history.is_empty(),
            "user B must not see user A's history; got {:?}",
            b_history.iter().map(|h| &h.statement).collect::<Vec<_>>()
        );
    }

    /// User B's own query appears in B's per-user history.
    #[tokio::test]
    async fn history_user_b_sees_own_rows() {
        let pool = mem_pool().await;
        let repo = DbExplorerRepo::new(pool.clone());

        let user_a = seed_user(&pool, "alice", false).await;
        let user_b = seed_user(&pool, "bob", false).await;
        let ws_id = seed_workspace(&pool).await;
        let conn_id = seed_connection(&pool, &ws_id, &user_a).await;

        repo.add_history(&conn_id, &user_a, "SELECT 1", true, 5, 1, None, None)
            .await
            .unwrap();
        repo.add_history(&conn_id, &user_b, "SELECT 2", true, 5, 1, None, None)
            .await
            .unwrap();

        let b_history = repo
            .list_history_for_user(&conn_id, &user_b, 100)
            .await
            .unwrap();
        assert_eq!(b_history.len(), 1, "B sees exactly their own entry");
        assert_eq!(b_history[0].statement, "SELECT 2");
    }

    /// The unfiltered `list_history` (root/admin view) sees all rows.
    #[tokio::test]
    async fn history_unfiltered_sees_all() {
        let pool = mem_pool().await;
        let repo = DbExplorerRepo::new(pool.clone());

        let user_a = seed_user(&pool, "alice", false).await;
        let user_b = seed_user(&pool, "bob", false).await;
        let ws_id = seed_workspace(&pool).await;
        let conn_id = seed_connection(&pool, &ws_id, &user_a).await;

        repo.add_history(&conn_id, &user_a, "SELECT 1", true, 5, 1, None, None)
            .await
            .unwrap();
        repo.add_history(&conn_id, &user_b, "SELECT 2", true, 5, 1, None, None)
            .await
            .unwrap();

        let all = repo.list_history(&conn_id, 100).await.unwrap();
        assert_eq!(all.len(), 2, "unfiltered view must return both entries");
    }

    #[test]
    fn credentials_are_redacted_before_history() {
        for (input, want) in [
            (
                "CREATE USER 'bob'@'%' IDENTIFIED BY 's3cr''et'",
                "CREATE USER 'bob'@'%' IDENTIFIED BY '***'",
            ),
            (
                "ALTER USER bob IDENTIFIED WITH caching_sha2_password BY \"pw\"",
                "ALTER USER bob IDENTIFIED WITH caching_sha2_password BY '***'",
            ),
            (
                "SET PASSWORD FOR 'bob'@'%' = 'pw'",
                "SET PASSWORD FOR 'bob'@'%' = '***'",
            ),
            (
                "ALTER ROLE bob WITH ENCRYPTED PASSWORD 'pw' VALID UNTIL 'infinity'",
                "ALTER ROLE bob WITH ENCRYPTED PASSWORD '***' VALID UNTIL 'infinity'",
            ),
            ("AUTH default hunter2", "AUTH ***"),
            ("GET k\nauth hunter2\nGET j", "GET k\nauth ***\nGET j"),
            (
                "CONFIG SET requirepass hunter2",
                "CONFIG SET requirepass ***",
            ),
            (
                "SELECT password FROM users WHERE password = 'x'",
                "SELECT password FROM users WHERE password = 'x'",
            ),
            ("CONFIG SET maxmemory 1gb", "CONFIG SET maxmemory 1gb"),
        ] {
            assert_eq!(redact_credentials(input), want, "{input}");
        }
    }

    /// C-092: history keeps the newest HISTORY_KEEP rows per connection and user.
    #[tokio::test]
    async fn history_keeps_the_newest_rows() {
        let pool = mem_pool().await;
        let repo = DbExplorerRepo::new(pool.clone());
        let user = seed_user(&pool, "alice", false).await;
        let ws_id = seed_workspace(&pool).await;
        let conn_id = seed_connection(&pool, &ws_id, &user).await;
        for i in 0..HISTORY_KEEP + 10 {
            repo.add_history(
                &conn_id,
                &user,
                &format!("SELECT {i}"),
                true,
                1,
                1,
                None,
                None,
            )
            .await
            .unwrap();
        }
        let all = repo.list_history(&conn_id, 100).await.unwrap();
        assert_eq!(all.len() as i64, HISTORY_KEEP);
        assert_eq!(all[0].statement, format!("SELECT {}", HISTORY_KEEP + 9));
    }

    /// `user_id` is stored in the row and visible via `list_history`.
    #[tokio::test]
    async fn history_user_id_is_recorded() {
        let pool = mem_pool().await;
        let repo = DbExplorerRepo::new(pool.clone());

        let user_a = seed_user(&pool, "alice", false).await;
        let ws_id = seed_workspace(&pool).await;
        let conn_id = seed_connection(&pool, &ws_id, &user_a).await;

        repo.add_history(&conn_id, &user_a, "SELECT 42", true, 7, 1, None, None)
            .await
            .unwrap();
        repo.add_history(
            &conn_id,
            &user_a,
            "AUTH hunter2",
            true,
            1,
            0,
            None,
            Some("agent"),
        )
        .await
        .unwrap();
        // A row an older build wrote (no origin column in its INSERT).
        sqlx::query(
            "INSERT INTO db_query_history (id, connection_id, user_id, statement, ok, duration_ms,
                                           row_count, created_at)
             VALUES ('old', ?, ?, 'SELECT 0', 1, 1, 1, '2026-01-01T00:00:00Z')",
        )
        .bind(&conn_id)
        .bind(&user_a)
        .execute(&pool)
        .await
        .unwrap();

        let mut all = repo.list_history(&conn_id, 100).await.unwrap();
        assert!(
            all.iter()
                .any(|e| e.statement == "AUTH ***" && e.origin.as_deref() == Some("agent")),
            "a credential never reaches the history row; the origin is kept"
        );
        assert!(all.iter().any(|e| e.id == "old" && e.origin.is_none()));
        all.retain(|e| e.statement == "SELECT 42");
        assert_eq!(all.len(), 1);
        assert_eq!(
            all[0].user_id.as_deref(),
            Some(user_a.as_str()),
            "user_id must be stored in the history row"
        );
    }

    /// The LIST clips a huge statement to a preview (with its full length);
    /// the row itself is untouched and `get_history` returns the whole text.
    #[tokio::test]
    async fn history_list_previews_big_statements_and_get_returns_full_text() {
        let pool = mem_pool().await;
        let repo = DbExplorerRepo::new(pool.clone());
        let user_a = seed_user(&pool, "alice", false).await;
        let ws_id = seed_workspace(&pool).await;
        let conn_id = seed_connection(&pool, &ws_id, &user_a).await;

        let big = format!("INSERT INTO t VALUES {}", "(1),".repeat(20_000));
        repo.add_history(&conn_id, &user_a, &big, true, 7, 1, None, None)
            .await
            .unwrap();
        repo.add_history(&conn_id, &user_a, "SELECT 1", true, 7, 1, None, None)
            .await
            .unwrap();

        for list in [
            repo.list_history(&conn_id, 100).await.unwrap(),
            repo.list_history_for_user(&conn_id, &user_a, 100)
                .await
                .unwrap(),
        ] {
            let small = list.iter().find(|e| e.statement == "SELECT 1").unwrap();
            assert_eq!(small.statement_len, None, "an unclipped row has no length");
            let clipped = list.iter().find(|e| e.statement != "SELECT 1").unwrap();
            assert_eq!(clipped.statement.len() as i64, HISTORY_PREVIEW_CHARS);
            assert!(big.starts_with(&clipped.statement));
            assert_eq!(clipped.statement_len, Some(big.len() as i64));
            let full = repo.get_history(&clipped.id).await.unwrap();
            assert_eq!(full.statement, big);
            assert_eq!(full.statement_len, None);
        }
        assert!(repo.get_history(&"missing".to_string()).await.is_err());
    }

    /// C-489: the builder doc round-trips; a row the preceding build wrote
    /// (no builder_json in its INSERT) reads as a text query; a statement-only
    /// update keeps the doc (the UI ignores it once its sql differs).
    #[tokio::test]
    async fn saved_query_builder_doc_round_trips_and_old_rows_read_as_text() {
        let pool = mem_pool().await;
        let repo = DbExplorerRepo::new(pool.clone());
        let user = seed_user(&pool, "alice", false).await;
        let ws_id = seed_workspace(&pool).await;
        let doc = serde_json::json!({ "v": 1, "sql": "SELECT 1", "tables": [{ "x": 40 }] });
        let saved = repo
            .create_saved(NewSavedQuery {
                workspace_id: ws_id.clone(),
                connection_id: None,
                name: "visual".into(),
                statement: "SELECT 1".into(),
                created_by: user.clone(),
                builder: Some(doc.clone()),
            })
            .await
            .unwrap();
        assert_eq!(
            repo.get_saved(&saved.id).await.unwrap().builder,
            Some(doc.clone())
        );
        let kept = repo
            .update_saved(&saved.id, None, Some("SELECT 2"), None)
            .await
            .unwrap();
        assert_eq!(kept.builder, Some(doc));
        let doc2 = serde_json::json!({ "v": 1, "sql": "SELECT 3" });
        let next = repo
            .update_saved(&saved.id, None, Some("SELECT 3"), Some(&doc2))
            .await
            .unwrap();
        assert_eq!(next.builder, Some(doc2));

        // The preceding build's INSERT, verbatim.
        sqlx::query(
            "INSERT INTO db_saved_queries (id, workspace_id, connection_id, name, statement,
                                           created_by, created_at)
             VALUES ('old', ?, NULL, 'old', 'SELECT 9', ?, ?)",
        )
        .bind(&ws_id)
        .bind(&user)
        .bind(fmt(Utc::now()))
        .execute(&pool)
        .await
        .unwrap();
        let old = repo.get_saved(&"old".to_string()).await.unwrap();
        assert_eq!(old.builder, None);
        assert!(serde_json::to_value(&old).unwrap()["builder"].is_null());
    }

    // ── Saved-query isolation (#L12) ─────────────────────────────────────────

    /// A's saved query is invisible to B's per-user list.
    #[tokio::test]
    async fn saved_queries_user_a_invisible_to_user_b() {
        let pool = mem_pool().await;
        let repo = DbExplorerRepo::new(pool.clone());

        let user_a = seed_user(&pool, "alice", false).await;
        let user_b = seed_user(&pool, "bob", false).await;
        let ws_id = seed_workspace(&pool).await;

        // A creates a saved query.
        repo.create_saved(NewSavedQuery {
            workspace_id: ws_id.clone(),
            connection_id: None,
            name: "A query".into(),
            statement: "SELECT * FROM a".into(),
            created_by: user_a.clone(),
            builder: None,
        })
        .await
        .unwrap();

        let b_saved = repo.list_saved_for_user(&ws_id, &user_b).await.unwrap();
        assert!(
            b_saved.is_empty(),
            "user B must not see user A's saved queries"
        );
    }

    /// `update_saved` patches name and statement independently (COALESCE keeps
    /// the untouched field).
    #[tokio::test]
    async fn update_saved_patches_name_and_statement_independently() {
        let pool = mem_pool().await;
        let repo = DbExplorerRepo::new(pool.clone());
        let user = seed_user(&pool, "alice", false).await;
        let ws_id = seed_workspace(&pool).await;

        let saved = repo
            .create_saved(NewSavedQuery {
                workspace_id: ws_id.clone(),
                connection_id: None,
                name: "orig".into(),
                statement: "SELECT 1".into(),
                created_by: user.clone(),
                builder: None,
            })
            .await
            .unwrap();

        // Rename only — statement unchanged.
        let renamed = repo
            .update_saved(&saved.id, Some("renamed"), None, None)
            .await
            .unwrap();
        assert_eq!(renamed.name, "renamed");
        assert_eq!(renamed.statement, "SELECT 1");

        // Update statement only — name unchanged.
        let restmt = repo
            .update_saved(&saved.id, None, Some("SELECT 2"), None)
            .await
            .unwrap();
        assert_eq!(restmt.name, "renamed");
        assert_eq!(restmt.statement, "SELECT 2");

        // Both at once.
        let both = repo
            .update_saved(&saved.id, Some("final"), Some("SELECT 3"), None)
            .await
            .unwrap();
        assert_eq!(both.name, "final");
        assert_eq!(both.statement, "SELECT 3");
    }

    /// B's saved query appears in B's per-user list.
    #[tokio::test]
    async fn saved_queries_user_b_sees_own() {
        let pool = mem_pool().await;
        let repo = DbExplorerRepo::new(pool.clone());

        let user_a = seed_user(&pool, "alice", false).await;
        let user_b = seed_user(&pool, "bob", false).await;
        let ws_id = seed_workspace(&pool).await;

        repo.create_saved(NewSavedQuery {
            workspace_id: ws_id.clone(),
            connection_id: None,
            name: "A query".into(),
            statement: "SELECT * FROM a".into(),
            created_by: user_a.clone(),
            builder: None,
        })
        .await
        .unwrap();
        repo.create_saved(NewSavedQuery {
            workspace_id: ws_id.clone(),
            connection_id: None,
            name: "B query".into(),
            statement: "SELECT * FROM b".into(),
            created_by: user_b.clone(),
            builder: None,
        })
        .await
        .unwrap();

        let b_saved = repo.list_saved_for_user(&ws_id, &user_b).await.unwrap();
        assert_eq!(b_saved.len(), 1);
        assert_eq!(b_saved[0].name, "B query");
    }

    /// Unfiltered `list_saved` (root/admin view) sees all rows.
    #[tokio::test]
    async fn saved_queries_unfiltered_sees_all() {
        let pool = mem_pool().await;
        let repo = DbExplorerRepo::new(pool.clone());

        let user_a = seed_user(&pool, "alice", false).await;
        let user_b = seed_user(&pool, "bob", false).await;
        let ws_id = seed_workspace(&pool).await;

        for (name, by) in [("A query", &user_a), ("B query", &user_b)] {
            repo.create_saved(NewSavedQuery {
                workspace_id: ws_id.clone(),
                connection_id: None,
                name: name.into(),
                statement: "SELECT 1".into(),
                created_by: by.clone(),
                builder: None,
            })
            .await
            .unwrap();
        }

        let all = repo.list_saved(&ws_id).await.unwrap();
        assert_eq!(all.len(), 2, "unfiltered list must return both entries");
    }
}
