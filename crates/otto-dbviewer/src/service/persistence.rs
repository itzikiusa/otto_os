//! Persistence pass-throughs for saved queries, query history, dashboards,
//! and dashboard widgets.

use otto_core::{Error, Id, Result};
use otto_state::{Dashboard, HistoryEntry, NewSavedQuery, NewWidget, SavedQuery, Widget};
use serde_json::Value;

use super::{ensure_read_only_request, DbViewerService};
use crate::types::{Engine, QueryRequest, QueryResult};

impl DbViewerService {
    /// All saved queries for a workspace — root / ws-Admin view.
    pub async fn list_saved(&self, ws: &Id) -> Result<Vec<SavedQuery>> {
        self.repo.list_saved(ws).await
    }

    /// Saved queries for a workspace scoped to a single user — non-admin view.
    /// Memoizes `authorize(conn, user_id, None, "db_query")` per distinct
    /// `connection_id` so 50 queries on 2 connections authorize twice, not 50×.
    pub async fn list_saved_for_user(&self, ws: &Id, user_id: &Id) -> Result<Vec<SavedQuery>> {
        let queries = self.repo.list_saved_for_user(ws, user_id).await?;
        let mut auth_cache: std::collections::HashMap<Id, bool> = std::collections::HashMap::new();
        let mut visible = Vec::with_capacity(queries.len());
        for query in queries {
            if let Some(conn) = &query.connection_id {
                let allowed = match auth_cache.get(conn) {
                    Some(&ok) => ok,
                    None => {
                        let ok = self
                            .authorize(conn, user_id, None, "db_query")
                            .await
                            .is_ok();
                        auth_cache.insert(conn.clone(), ok);
                        ok
                    }
                };
                if !allowed {
                    continue;
                }
            }
            visible.push(query);
        }
        Ok(visible)
    }

    pub async fn create_saved(&self, q: NewSavedQuery) -> Result<SavedQuery> {
        if let Some(conn) = &q.connection_id {
            self.authorize(conn, &q.created_by, None, "db_query")
                .await?;
        }
        self.repo.create_saved(q).await
    }

    pub async fn get_saved(&self, id: &Id) -> Result<SavedQuery> {
        self.repo.get_saved(id).await
    }

    pub async fn update_saved(
        &self,
        id: &Id,
        name: Option<&str>,
        statement: Option<&str>,
        builder: Option<&serde_json::Value>,
    ) -> Result<SavedQuery> {
        self.repo.update_saved(id, name, statement, builder).await
    }

    pub async fn delete_saved(&self, id: &Id) -> Result<()> {
        self.repo.delete_saved(id).await
    }

    /// All history for a connection — root / ws-Admin view.
    pub async fn list_history(&self, conn_id: &Id, limit: i64) -> Result<Vec<HistoryEntry>> {
        self.history_writer.flush().await;
        self.repo.list_history(conn_id, limit).await
    }

    /// One history row with its full statement, scoped like the list: it must
    /// belong to `conn_id`, and a non-root caller may only read their own rows.
    pub async fn get_history(
        &self,
        conn_id: &Id,
        user_id: &Id,
        entry_id: &Id,
        is_root: bool,
    ) -> Result<HistoryEntry> {
        self.authorize(conn_id, user_id, None, "db_query").await?;
        self.history_writer.flush().await;
        let entry = self.repo.get_history(entry_id).await?;
        let visible =
            &entry.connection_id == conn_id && (is_root || entry.user_id.as_ref() == Some(user_id));
        if !visible {
            return Err(Error::NotFound(format!("history entry {entry_id}")));
        }
        Ok(entry)
    }

    /// Visible connections in a workspace for the given caller.
    pub async fn list_visible_connections(
        &self,
        ws: &Id,
        user_id: &Id,
    ) -> Result<Vec<otto_core::domain::Connection>> {
        self.connections.list_visible_for(ws, user_id).await
    }

    /// History for a connection scoped to a single user — non-admin view.
    pub async fn list_history_for_user(
        &self,
        conn_id: &Id,
        user_id: &Id,
        limit: i64,
    ) -> Result<Vec<HistoryEntry>> {
        self.authorize(conn_id, user_id, None, "db_query").await?;
        self.history_writer.flush().await;
        self.repo
            .list_history_for_user(conn_id, user_id, limit)
            .await
    }

    /// Merged cursor-paginated history across multiple already-authorized
    /// connections in a single SQLite query.
    #[allow(clippy::too_many_arguments)]
    pub async fn list_merged_history(
        &self,
        conn_ids: &[Id],
        user_id: &Id,
        is_root: bool,
        search: Option<&str>,
        before_created_at: Option<&str>,
        before_id: Option<&str>,
        limit: i64,
    ) -> Result<(Vec<HistoryEntry>, bool)> {
        use sqlx::Row as _;
        if conn_ids.is_empty() {
            return Ok((Vec::new(), false));
        }
        self.history_writer.flush().await;
        let limit = limit.clamp(1, 200);
        let placeholders = vec!["?"; conn_ids.len()].join(", ");
        let mut sql = format!(
            "SELECT id, connection_id, ok, duration_ms, row_count, error, user_id, origin, \
             created_at, substr(statement, 1, 16384) AS statement, length(statement) AS statement_len \
             FROM db_query_history WHERE connection_id IN ({placeholders})"
        );
        if !is_root {
            sql.push_str(" AND user_id = ?");
        }
        let search_plain = search
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);
        if search_plain.is_some() {
            sql.push_str(
                " AND (instr(lower(statement), ?) > 0 OR instr(lower(coalesce(error, '')), ?) > 0)",
            );
        }
        let cursor = before_created_at
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .zip(before_id.map(str::trim).filter(|s| !s.is_empty()));
        if cursor.is_some() {
            sql.push_str(" AND (created_at < ? OR (created_at = ? AND id < ?))");
        }
        sql.push_str(" ORDER BY created_at DESC, id DESC LIMIT ?");

        let mut q = sqlx::query(sqlx::AssertSqlSafe(sql));
        for cid in conn_ids {
            q = q.bind(cid);
        }
        if !is_root {
            q = q.bind(user_id);
        }
        if let Some(ref pat) = search_plain {
            q = q.bind(pat).bind(pat);
        }
        if let Some((ts, id)) = cursor {
            q = q.bind(ts).bind(ts).bind(id);
        }
        q = q.bind(limit + 1);

        let rows = q
            .fetch_all(&self.connections.pool())
            .await
            .map_err(|e| Error::Internal(format!("list merged history: {e}")))?;

        let has_more = rows.len() as i64 > limit;
        let take = rows.len().min(limit as usize);
        let mut entries = Vec::with_capacity(take);
        for row in &rows[..take] {
            let created_raw: String = row
                .try_get("created_at")
                .map_err(|e| Error::Internal(format!("history created_at: {e}")))?;
            let created_at = chrono::DateTime::parse_from_rfc3339(&created_raw)
                .map(|dt| dt.with_timezone(&chrono::Utc))
                .or_else(|_| {
                    chrono::NaiveDateTime::parse_from_str(&created_raw, "%Y-%m-%d %H:%M:%S").map(
                        |ndt| {
                            chrono::DateTime::<chrono::Utc>::from_naive_utc_and_offset(
                                ndt,
                                chrono::Utc,
                            )
                        },
                    )
                })
                .map_err(|e| {
                    Error::Internal(format!("parse history created_at '{created_raw}': {e}"))
                })?;
            let stmt: String = row.try_get("statement").unwrap_or_default();
            let full_len: i64 = row.try_get("statement_len").unwrap_or(stmt.len() as i64);
            let statement_len =
                (full_len > otto_state::db_explorer::HISTORY_PREVIEW_CHARS).then_some(full_len);
            entries.push(HistoryEntry {
                id: row
                    .try_get("id")
                    .map_err(|e| Error::Internal(e.to_string()))?,
                connection_id: row
                    .try_get("connection_id")
                    .map_err(|e| Error::Internal(e.to_string()))?,
                statement: stmt,
                ok: row.try_get::<i64, _>("ok").unwrap_or(0) != 0,
                duration_ms: row.try_get("duration_ms").unwrap_or(0),
                row_count: row.try_get("row_count").unwrap_or(0),
                error: row.try_get("error").ok().flatten(),
                user_id: row.try_get("user_id").ok().flatten(),
                origin: row.try_get("origin").ok().flatten(),
                created_at,
                statement_len,
            });
        }
        Ok((entries, has_more))
    }

    /// All dashboards for a workspace — root / ws-Admin view.
    pub async fn list_dashboards(&self, ws: &Id) -> Result<Vec<Dashboard>> {
        self.repo.list_dashboards(ws).await
    }

    /// Dashboards for a workspace scoped to a single user — non-admin view (#L13).
    pub async fn list_dashboards_for_user(&self, ws: &Id, user_id: &Id) -> Result<Vec<Dashboard>> {
        self.repo.list_dashboards_for_user(ws, user_id).await
    }

    pub async fn get_dashboard(&self, id: &Id) -> Result<Dashboard> {
        self.repo.get_dashboard(id).await
    }

    pub async fn create_dashboard(&self, ws: &Id, name: &str, by: &Id) -> Result<Dashboard> {
        self.repo.create_dashboard(ws, name, by).await
    }

    pub async fn update_dashboard(
        &self,
        id: &Id,
        name: Option<&str>,
        layout: Option<&Value>,
        refresh_secs: Option<Option<i64>>,
    ) -> Result<Dashboard> {
        self.repo
            .update_dashboard(id, name, layout, refresh_secs)
            .await
    }

    pub async fn delete_dashboard(&self, id: &Id) -> Result<()> {
        self.repo.delete_dashboard(id).await
    }

    /// All widgets for a workspace — root / ws-Admin view.
    pub async fn list_widgets(&self, ws: &Id) -> Result<Vec<Widget>> {
        self.repo.list_widgets(ws).await
    }

    /// Widgets for a workspace scoped to a single user — non-admin view (#L13).
    /// Memoizes `authorize(conn, user_id, None, "db_query")` per distinct
    /// `connection_id` so N widgets on K connections authorize K times, not N×.
    pub async fn list_widgets_for_user(&self, ws: &Id, user_id: &Id) -> Result<Vec<Widget>> {
        let widgets = self.repo.list_widgets_for_user(ws, user_id).await?;
        let mut auth_cache: std::collections::HashMap<Id, bool> = std::collections::HashMap::new();
        let mut visible = Vec::with_capacity(widgets.len());
        for widget in widgets {
            let allowed = match auth_cache.get(&widget.connection_id) {
                Some(&ok) => ok,
                None => {
                    let ok = self
                        .authorize(&widget.connection_id, user_id, None, "db_query")
                        .await
                        .is_ok();
                    auth_cache.insert(widget.connection_id.clone(), ok);
                    ok
                }
            };
            if allowed {
                visible.push(widget);
            }
        }
        Ok(visible)
    }

    pub async fn get_widget(&self, id: &Id) -> Result<Widget> {
        self.repo.get_widget(id).await
    }

    pub async fn create_widget(&self, w: NewWidget) -> Result<Widget> {
        self.authorize(&w.connection_id, &w.created_by, None, "db_query")
            .await?;
        self.ensure_widget_statement_reads(&w.connection_id, &w.statement)
            .await?;
        if let Some(dash) = w.dashboard_id.as_deref() {
            self.ensure_dashboard_in_workspace(&w.workspace_id, dash)
                .await?;
        }
        self.repo.create_widget(w).await
    }

    /// A widget may only be filed under a dashboard of its OWN workspace — an
    /// unknown or foreign id would leave it invisible on every screen (no FK
    /// guards `db_widgets.dashboard_id`).
    async fn ensure_dashboard_in_workspace(&self, ws: &Id, dashboard_id: &str) -> Result<()> {
        match self.repo.dashboard_workspace(dashboard_id).await? {
            Some(owner) if &owner == ws => Ok(()),
            _ => Err(Error::Invalid(format!(
                "dashboard '{dashboard_id}' does not exist in this workspace"
            ))),
        }
    }

    /// Widgets re-run unattended on every refresh, so only a statement the
    /// read-only classifier accepts may be saved as one (S16-08) — a widget
    /// holding `UPDATE counters …` would otherwise re-execute the write every
    /// `refresh_secs`. [`Self::run_widget`] enforces it again at run time
    /// (with the engine's native read-only mode) for widgets saved earlier.
    async fn ensure_widget_statement_reads(&self, conn_id: &Id, statement: &str) -> Result<()> {
        let conn = self.connections.get(conn_id).await?;
        let Some(engine) = Engine::from_kind(conn.kind) else {
            return Err(Error::Invalid(format!(
                "connection '{}' is not a queryable database (kind {:?})",
                conn.name, conn.kind
            )));
        };
        ensure_widget_statement(engine, statement)
    }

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
        if statement.is_some() || matches!(dashboard_id, Some(Some(_))) {
            let widget = self.repo.get_widget(id).await?;
            if let Some(statement) = statement {
                self.ensure_widget_statement_reads(&widget.connection_id, statement)
                    .await?;
            }
            if let Some(Some(dash)) = dashboard_id {
                self.ensure_dashboard_in_workspace(&widget.workspace_id, dash)
                    .await?;
            }
        }
        self.repo
            .update_widget(id, dashboard_id, title, statement, viz, mapping, options)
            .await
    }

    pub async fn delete_widget(&self, id: &Id) -> Result<()> {
        self.repo.delete_widget(id).await
    }

    /// Run a widget's query for rendering: read-only, and never a history row
    /// (each tile re-runs on the dashboard's cadence), like the IDE watch.
    pub async fn run_widget(&self, id: &Id, user_id: &Id) -> Result<QueryResult> {
        let widget = self.repo.get_widget(id).await?;
        self.ensure_widget_statement_reads(&widget.connection_id, &widget.statement)
            .await?;
        let req = widget_request(widget.statement);
        self.run_with(&widget.connection_id, user_id, &req, true, false)
            .await
    }
}

/// The request a dashboard widget runs with. An unattended re-run must never
/// write (S16-08): `read_only` classifies the statement first and then runs it
/// in the engine's native read-only mode, on ANY connection.
pub(super) fn widget_request(statement: String) -> QueryRequest {
    QueryRequest {
        statement,
        max_rows: Some(5000),
        read_only: true,
        // No query id, so nothing KILLs a tile's query when the dashboard
        // closes: bound it instead.
        timeout_ms: Some(30_000),
        ..Default::default()
    }
}

/// Save-time gate for a widget statement (create / update).
pub(super) fn ensure_widget_statement(engine: Engine, statement: &str) -> Result<()> {
    ensure_read_only_request(engine, statement)
        .map_err(|e| Error::Invalid(format!("widgets must be read-only queries — {e}")))
}
