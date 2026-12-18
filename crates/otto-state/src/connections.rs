//! Connections repository.

use crate::DbPool;
use chrono::Utc;
use otto_core::domain::{Connection, ConnectionKind, Environment};
use otto_core::{new_id, Error, Id, Result};
use sqlx::Row;

use crate::convert::{dberr, fmt, json, ts};

#[derive(Clone)]
pub struct ConnectionsRepo {
    pool: DbPool,
}

pub struct NewConnection {
    pub workspace_id: Option<Id>,
    pub name: String,
    pub kind: ConnectionKind,
    pub params: serde_json::Value,
    pub secret_ref: Option<String>,
    pub first_command: Option<String>,
    pub section_id: Option<Id>,
    /// Deployment environment (dev/staging/prod). Defaults to `Dev`.
    pub environment: Environment,
    /// Lock the profile against writes regardless of environment.
    pub read_only: bool,
    pub created_by: Id,
}

/// Tolerant list mapping: a row with an unrecognized `kind`/`environment`
/// (written by a newer build than the one running) is skipped with a warning
/// instead of failing the whole list — one bad row must not blank the UI.
fn rows_to_connections(rows: &[sqlx::sqlite::SqliteRow]) -> Vec<Connection> {
    rows.iter()
        .filter_map(|r| match row_to_connection(r) {
            Ok(c) => Some(c),
            Err(e) => {
                tracing::warn!(
                    id = %r.get::<String, _>("id"),
                    kind = %r.get::<String, _>("kind"),
                    "skipping unparseable connection row: {e}"
                );
                None
            }
        })
        .collect()
}

fn row_to_connection(r: &sqlx::sqlite::SqliteRow) -> Result<Connection> {
    // `last_opened_at` and `pinned` were added in migration 0050; they may
    // return a `ColumnNotFound` error on a DB that hasn't migrated yet (test-
    // container or older schema). We tolerate that by falling back to the default.
    let last_opened_at = r
        .try_get::<Option<String>, _>("last_opened_at")
        .ok()
        .flatten()
        .and_then(|s| ts(&s).ok());
    let pinned = r.try_get::<i64, _>("pinned").unwrap_or(0) != 0;
    Ok(Connection {
        id: r.get("id"),
        workspace_id: r.get("workspace_id"),
        name: r.get("name"),
        kind: ConnectionKind::parse(&r.get::<String, _>("kind"))
            .ok_or_else(|| Error::Internal("bad connection kind".into()))?,
        params: json(&r.get::<String, _>("params_json"))?,
        secret_ref: r.get("secret_ref"),
        first_command: r.get("first_command"),
        section_id: r.get("section_id"),
        environment: Environment::parse(&r.get::<String, _>("environment"))
            .ok_or_else(|| Error::Internal("bad connection environment".into()))?,
        read_only: r.get::<i64, _>("read_only") != 0,
        created_by: r.get("created_by"),
        created_at: ts(&r.get::<String, _>("created_at"))?,
        last_opened_at,
        pinned,
    })
}

impl ConnectionsRepo {
    /// Shared state pool for resource authorization at the execution boundary.
    pub fn pool(&self) -> DbPool {
        self.pool.clone()
    }

    pub fn new(pool: impl Into<DbPool>) -> Self {
        let pool: DbPool = pool.into();
        Self { pool }
    }

    pub async fn create(&self, c: NewConnection) -> Result<Connection> {
        let id = new_id();
        let now = fmt(Utc::now());
        sqlx::query(
            "INSERT INTO connections (id, workspace_id, name, kind, params_json, secret_ref,
                                      first_command, section_id, environment, read_only,
                                      created_by, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(&c.workspace_id)
        .bind(&c.name)
        .bind(c.kind.as_str())
        .bind(c.params.to_string())
        .bind(&c.secret_ref)
        .bind(&c.first_command)
        .bind(&c.section_id)
        .bind(c.environment.as_str())
        .bind(i64::from(c.read_only))
        .bind(&c.created_by)
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(dberr("create connection"))?;
        self.get(&id).await
    }

    pub async fn get(&self, id: &Id) -> Result<Connection> {
        let r = sqlx::query(
            "SELECT id, workspace_id, name, kind, params_json, secret_ref, first_command, \
                    section_id, environment, read_only, created_by, created_at, last_opened_at, pinned \
             FROM connections WHERE id = ?",
        )
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .map_err(dberr("connection"))?;
        row_to_connection(&r)
    }

    /// Connections visible to a workspace: its own plus global (NULL workspace).
    ///
    /// Ordering: pinned first (pinned DESC), then most-recently-opened (NULL
    /// last), then alphabetical as a tiebreaker — so "never opened" connections
    /// sit below recently-used ones, and pinned ones always float to the top.
    pub async fn list_visible(&self, ws: &Id) -> Result<Vec<Connection>> {
        let rows = sqlx::query(
            "SELECT id, workspace_id, name, kind, params_json, secret_ref, first_command, \
                    section_id, environment, read_only, created_by, created_at, last_opened_at, pinned \
             FROM connections \
             WHERE workspace_id = ? OR workspace_id IS NULL \
             ORDER BY pinned DESC, last_opened_at DESC NULLS LAST, name",
        )
        .bind(ws)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("connections"))?;
        Ok(rows_to_connections(&rows))
    }

    /// All connections ordered by `name, id`, capped at `limit` rows (for batch export).
    pub async fn list_all_ordered(&self, limit: i64) -> Result<Vec<Connection>> {
        let rows = sqlx::query(
            "SELECT id, workspace_id, name, kind, params_json, secret_ref, first_command, \
                    section_id, environment, read_only, created_by, created_at, last_opened_at, pinned \
             FROM connections ORDER BY name, id LIMIT ?",
        )
            .bind(limit)
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("connections"))?;
        Ok(rows_to_connections(&rows))
    }

    /// Record that a connection was opened right now (best-effort; logs errors
    /// at debug so a missing column on a not-yet-migrated DB doesn't break opens).
    pub async fn stamp_opened(&self, id: &Id) {
        let now = fmt(Utc::now());
        if let Err(e) = sqlx::query("UPDATE connections SET last_opened_at = ? WHERE id = ?")
            .bind(&now)
            .bind(id)
            .execute(&self.pool)
            .await
        {
            tracing::debug!(connection_id = %id, error = %e, "connections: stamp_opened failed");
        }
    }

    /// Toggle the `pinned` flag for a connection.
    pub async fn set_pinned(&self, id: &Id, pinned: bool) -> Result<Connection> {
        sqlx::query("UPDATE connections SET pinned = ? WHERE id = ?")
            .bind(i64::from(pinned))
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("pin connection"))?;
        self.get(id).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn update(
        &self,
        id: &Id,
        name: Option<&str>,
        params: Option<&serde_json::Value>,
        secret_ref: Option<Option<&str>>,
        first_command: Option<Option<&str>>,
        section_id: Option<Option<&str>>,
        environment: Option<Environment>,
        read_only: Option<bool>,
    ) -> Result<Connection> {
        // A profile is one logical write: a late FK failure must not leave a
        // new target paired with the old credentials or environment protections.
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(dberr("update connection begin"))?;
        if let Some(v) = name {
            sqlx::query("UPDATE connections SET name = ? WHERE id = ?")
                .bind(v)
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(dberr("update connection"))?;
        }
        if let Some(v) = params {
            sqlx::query("UPDATE connections SET params_json = ? WHERE id = ?")
                .bind(v.to_string())
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(dberr("update connection"))?;
        }
        if let Some(v) = secret_ref {
            sqlx::query("UPDATE connections SET secret_ref = ? WHERE id = ?")
                .bind(v)
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(dberr("update connection"))?;
        }
        if let Some(v) = first_command {
            sqlx::query("UPDATE connections SET first_command = ? WHERE id = ?")
                .bind(v)
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(dberr("update connection"))?;
        }
        if let Some(v) = section_id {
            sqlx::query("UPDATE connections SET section_id = ? WHERE id = ?")
                .bind(v)
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(dberr("update connection"))?;
        }
        if let Some(v) = environment {
            sqlx::query("UPDATE connections SET environment = ? WHERE id = ?")
                .bind(v.as_str())
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(dberr("update connection"))?;
        }
        if let Some(v) = read_only {
            sqlx::query("UPDATE connections SET read_only = ? WHERE id = ?")
                .bind(i64::from(v))
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(dberr("update connection"))?;
        }
        let row = sqlx::query(
            "SELECT id, workspace_id, name, kind, params_json, secret_ref, first_command, \
                    section_id, environment, read_only, created_by, created_at, last_opened_at, pinned \
             FROM connections WHERE id = ?",
        )
            .bind(id)
            .fetch_one(&mut *tx)
            .await
            .map_err(dberr("updated connection"))?;
        let connection = row_to_connection(&row)?;
        tx.commit()
            .await
            .map_err(dberr("update connection commit"))?;
        Ok(connection)
    }

    /// Delete the profile and, in the same transaction, the DB Explorer rows
    /// keyed by it (none has an FK): its dashboard widgets and query history
    /// go, its saved queries are kept as connection-less (`connection_id`
    /// NULL — the routes skip the connection gate for those). Before this a
    /// deleted connection's widgets and saved queries answered 404 to Edit
    /// and Delete for everyone, and its history was never pruned.
    pub async fn delete(&self, id: &Id) -> Result<()> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(dberr("delete connection begin"))?;
        sqlx::query("DELETE FROM db_widgets WHERE connection_id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(dberr("delete connection widgets"))?;
        sqlx::query("DELETE FROM db_query_history WHERE connection_id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(dberr("delete connection history"))?;
        sqlx::query("UPDATE db_saved_queries SET connection_id = NULL WHERE connection_id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(dberr("detach connection saved queries"))?;
        sqlx::query("DELETE FROM connections WHERE id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(dberr("delete connection"))?;
        tx.commit()
            .await
            .map_err(dberr("delete connection commit"))?;
        Ok(())
    }

    /// Like `list_visible` but filtered to connections owned by `caller_id`.
    /// Used when `connections.owner_private = true` for non-root users.
    pub async fn list_visible_for(&self, ws: &Id, caller_id: &Id) -> Result<Vec<Connection>> {
        let rows = sqlx::query(
            "SELECT id, workspace_id, name, kind, params_json, secret_ref, first_command, \
                    section_id, environment, read_only, created_by, created_at, last_opened_at, pinned \
             FROM connections \
             WHERE (workspace_id = ? OR workspace_id IS NULL) AND created_by = ? \
             ORDER BY pinned DESC, last_opened_at DESC NULLS LAST, name",
        )
        .bind(ws)
        .bind(caller_id)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("connections for user"))?;
        Ok(rows_to_connections(&rows))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    async fn seed_user(pool: &DbPool) -> Id {
        seed_named_user(pool, "u").await
    }

    async fn seed_named_user(pool: &DbPool, name: &str) -> Id {
        let user = new_id();
        let now = fmt(Utc::now());
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, display_name, is_root, created_at)
             VALUES (?, ?, ?, ?, 0, ?)",
        )
        .bind(&user)
        .bind(name)
        .bind("x")
        .bind(name)
        .bind(&now)
        .execute(pool)
        .await
        .unwrap();
        user
    }

    async fn seed_ws(pool: &DbPool) -> Id {
        let ws = new_id();
        let now = fmt(Utc::now());
        sqlx::query("INSERT INTO workspaces (id, name, root_path, created_at) VALUES (?, ?, ?, ?)")
            .bind(&ws)
            .bind("ws")
            .bind("/tmp")
            .bind(&now)
            .execute(pool)
            .await
            .unwrap();
        ws
    }

    fn new_conn(user: &Id, environment: Environment, read_only: bool) -> NewConnection {
        new_conn_ws(user, None, environment, read_only)
    }

    fn new_conn_ws(
        user: &Id,
        ws: Option<Id>,
        environment: Environment,
        read_only: bool,
    ) -> NewConnection {
        NewConnection {
            workspace_id: ws,
            name: "c".into(),
            kind: ConnectionKind::Mysql,
            params: serde_json::json!({"host": "h"}),
            secret_ref: None,
            first_command: None,
            section_id: None,
            environment,
            read_only,
            created_by: user.clone(),
        }
    }

    #[tokio::test]
    async fn postgres_kind_round_trips() {
        // Proves migration 0094 widened the connections.kind CHECK: a 'postgres'
        // row inserts and reads back (the CHECK would reject it pre-migration).
        let pool = mem_pool().await;
        let user = seed_user(&pool).await;
        let repo = ConnectionsRepo::new(pool.clone());

        let created = repo
            .create(NewConnection {
                workspace_id: None,
                name: "pg".into(),
                kind: ConnectionKind::Postgres,
                params: serde_json::json!({"host": "127.0.0.1", "port": 15432, "db": "shopdb"}),
                secret_ref: None,
                first_command: None,
                section_id: None,
                environment: Environment::Dev,
                read_only: false,
                created_by: user.clone(),
            })
            .await
            .expect("create postgres connection");
        assert_eq!(created.kind, ConnectionKind::Postgres);

        let fetched = repo.get(&created.id).await.expect("re-fetch");
        assert_eq!(fetched.kind, ConnectionKind::Postgres);
    }

    #[tokio::test]
    async fn list_skips_rows_with_unknown_kind() {
        // Regression for the 2026-07-13 "bad connection kind" outage: a row
        // written by a NEWER build (whose migration widened the kind CHECK and
        // whose enum knows the value) must not brick the whole list on an older
        // build — it is skipped with a warning instead.
        let pool = mem_pool().await;
        let user = seed_user(&pool).await;
        let ws = seed_ws(&pool).await;
        let repo = ConnectionsRepo::new(pool.clone());

        repo.create(new_conn_ws(
            &user,
            Some(ws.clone()),
            Environment::Dev,
            false,
        ))
        .await
        .expect("create good connection");

        // Simulate the newer-build row: bypass this build's CHECK the way a
        // widened live-DB constraint would.
        sqlx::query("PRAGMA ignore_check_constraints = ON")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO connections (id, workspace_id, name, kind, params_json, created_by, created_at)
             VALUES (?, ?, 'future', 'kind_from_the_future', '{}', ?, ?)",
        )
        .bind(new_id())
        .bind(&ws)
        .bind(&user)
        .bind(fmt(Utc::now()))
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("PRAGMA ignore_check_constraints = OFF")
            .execute(&pool)
            .await
            .unwrap();

        let listed = repo.list_visible(&ws).await.expect("list must not fail");
        assert_eq!(listed.len(), 1, "good row survives, unknown row is skipped");
        assert_eq!(listed[0].kind, ConnectionKind::Mysql);

        let listed_for = repo
            .list_visible_for(&ws, &user)
            .await
            .expect("scoped list must not fail");
        assert_eq!(listed_for.len(), 1);
    }

    #[tokio::test]
    async fn environment_and_read_only_round_trip() {
        let pool = mem_pool().await;
        let user = seed_user(&pool).await;
        let repo = ConnectionsRepo::new(pool.clone());

        // Defaults: dev / not read-only.
        let dev = repo
            .create(new_conn(&user, Environment::Dev, false))
            .await
            .unwrap();
        assert_eq!(dev.environment, Environment::Dev);
        assert!(!dev.read_only);
        assert!(!dev.is_write_guarded());

        // Created as prod + read-only.
        let prod = repo
            .create(new_conn(&user, Environment::Prod, true))
            .await
            .unwrap();
        assert_eq!(prod.environment, Environment::Prod);
        assert!(prod.read_only);
        assert!(prod.is_write_guarded());

        // Re-fetch confirms persistence.
        let fetched = repo.get(&prod.id).await.unwrap();
        assert_eq!(fetched.environment, Environment::Prod);
        assert!(fetched.read_only);

        // Update flips the fields independently.
        let updated = repo
            .update(
                &dev.id,
                None,
                None,
                None,
                None,
                None,
                Some(Environment::Staging),
                Some(true),
            )
            .await
            .unwrap();
        assert_eq!(updated.environment, Environment::Staging);
        assert!(updated.read_only);
        assert!(updated.is_write_guarded()); // read-only alone guards it
    }

    // --- list_visible_for (owner-private predicate) --------------------------

    #[tokio::test]
    async fn list_visible_for_excludes_others_connections() {
        let pool = mem_pool().await;
        let user_a = seed_named_user(&pool, "alice").await;
        let user_b = seed_named_user(&pool, "bob").await;
        let ws = seed_ws(&pool).await;
        let repo = ConnectionsRepo::new(pool.clone());

        // A creates a workspace-scoped connection.
        repo.create(new_conn_ws(
            &user_a,
            Some(ws.clone()),
            Environment::Dev,
            false,
        ))
        .await
        .unwrap();

        // B should see no connections when filtered to their own.
        let visible = repo.list_visible_for(&ws, &user_b).await.unwrap();
        assert!(
            visible.is_empty(),
            "user B should not see user A's connection"
        );
    }

    #[tokio::test]
    async fn list_visible_for_shows_own_connections() {
        let pool = mem_pool().await;
        let user_a = seed_named_user(&pool, "alice2").await;
        let user_b = seed_named_user(&pool, "bob2").await;
        let ws = seed_ws(&pool).await;
        let repo = ConnectionsRepo::new(pool.clone());

        repo.create(new_conn_ws(
            &user_a,
            Some(ws.clone()),
            Environment::Dev,
            false,
        ))
        .await
        .unwrap();
        repo.create(new_conn_ws(
            &user_b,
            Some(ws.clone()),
            Environment::Dev,
            false,
        ))
        .await
        .unwrap();

        // A only sees their own.
        let a_visible = repo.list_visible_for(&ws, &user_a).await.unwrap();
        assert_eq!(a_visible.len(), 1);
        assert_eq!(a_visible[0].created_by, user_a);

        // B only sees their own.
        let b_visible = repo.list_visible_for(&ws, &user_b).await.unwrap();
        assert_eq!(b_visible.len(), 1);
        assert_eq!(b_visible[0].created_by, user_b);
    }

    #[tokio::test]
    async fn list_visible_shows_all_setting_off() {
        // list_visible (unfiltered) still returns everything — default-off regression guard.
        let pool = mem_pool().await;
        let user_a = seed_named_user(&pool, "alice3").await;
        let user_b = seed_named_user(&pool, "bob3").await;
        let ws = seed_ws(&pool).await;
        let repo = ConnectionsRepo::new(pool.clone());

        repo.create(new_conn_ws(
            &user_a,
            Some(ws.clone()),
            Environment::Dev,
            false,
        ))
        .await
        .unwrap();
        repo.create(new_conn_ws(
            &user_b,
            Some(ws.clone()),
            Environment::Dev,
            false,
        ))
        .await
        .unwrap();

        let all = repo.list_visible(&ws).await.unwrap();
        assert_eq!(
            all.len(),
            2,
            "list_visible (default path) must return all connections"
        );
    }

    /// data-integrity-4-02: deleting a connection takes its widgets and query
    /// history with it and detaches its saved queries, in one transaction;
    /// another connection's rows are untouched.
    #[tokio::test]
    async fn delete_cascades_db_explorer_rows() {
        let pool = mem_pool().await;
        let user = seed_user(&pool).await;
        let repo = ConnectionsRepo::new(pool.clone());
        let gone = repo
            .create(new_conn(&user, Environment::Dev, false))
            .await
            .unwrap();
        let kept = repo
            .create(new_conn(&user, Environment::Dev, false))
            .await
            .unwrap();
        let now = fmt(Utc::now());
        for c in [&gone.id, &kept.id] {
            sqlx::query(
                "INSERT INTO db_saved_queries (id, workspace_id, connection_id, name, statement,
                                               created_by, created_at)
                 VALUES (?, 'w', ?, 'q', 'SELECT 1', ?, ?)",
            )
            .bind(new_id())
            .bind(c)
            .bind(&user)
            .bind(&now)
            .execute(&pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO db_query_history (id, connection_id, user_id, statement, ok,
                                               duration_ms, row_count, error, created_at)
                 VALUES (?, ?, ?, 'SELECT 1', 1, 0, 0, NULL, ?)",
            )
            .bind(new_id())
            .bind(c)
            .bind(&user)
            .bind(&now)
            .execute(&pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO db_widgets (id, workspace_id, dashboard_id, connection_id, title,
                                         statement, created_by, created_at, updated_at)
                 VALUES (?, 'w', NULL, ?, 't', 'SELECT 1', ?, ?, ?)",
            )
            .bind(new_id())
            .bind(c)
            .bind(&user)
            .bind(&now)
            .bind(&now)
            .execute(&pool)
            .await
            .unwrap();
        }
        repo.delete(&gone.id).await.unwrap();
        let count = |sql: &'static str, c: Id| {
            let pool = pool.clone();
            async move {
                sqlx::query_scalar::<_, i64>(sql)
                    .bind(c)
                    .fetch_one(&pool)
                    .await
                    .unwrap()
            }
        };
        for (table, c, want) in [
            ("w", gone.id.clone(), 0),
            ("w", kept.id.clone(), 1),
            ("h", gone.id.clone(), 0),
            ("h", kept.id.clone(), 1),
            ("s", gone.id.clone(), 0),
            ("s", kept.id.clone(), 1),
        ] {
            let sql = match table {
                "w" => "SELECT COUNT(*) FROM db_widgets WHERE connection_id = ?",
                "h" => "SELECT COUNT(*) FROM db_query_history WHERE connection_id = ?",
                _ => "SELECT COUNT(*) FROM db_saved_queries WHERE connection_id = ?",
            };
            assert_eq!(count(sql, c).await, want, "{sql}");
        }
        let detached: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM db_saved_queries WHERE connection_id IS NULL")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(detached, 1, "the saved query survives, connection-less");
        assert!(repo.get(&gone.id).await.is_err());
    }
}
