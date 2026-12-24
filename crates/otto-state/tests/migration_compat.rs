//! Migration additivity lint (S10-306).
//!
//! `db::open` sets `set_ignore_missing(true)` so a rolled-back daemon boots on
//! the schema a NEWER build already migrated. That is only safe while every
//! migration leaves the schema readable and writable by the build before it:
//! a dropped/renamed table or column, or a new NOT NULL column without a
//! DEFAULT on an existing table, lets the old binary boot fine and then fail
//! its INSERTs at runtime — worse than the loud boot failure it replaced.
//!
//! The check is semantic, not textual: every migration is applied in order to
//! an in-memory database and the schema before/after each one above
//! [`BASELINE`] is diffed. The table-rebuild pattern (create `t_new` → copy →
//! drop `t` → rename) passes as long as the rebuilt `t` keeps every column and
//! adds none the old build could not satisfy. Narrowing a CHECK constraint is
//! not detectable this way — keep CHECK changes widening-only (AGENTS.md).

use std::collections::BTreeMap;

use sqlx::sqlite::SqlitePoolOptions;
use sqlx::{Connection, SqliteConnection, SqlitePool};

/// Every migration up to and including this version predates the lint (some
/// rebuild tables, e.g. 0094/0095/0103/0134) and is grandfathered.
const BASELINE: i64 = 176;

#[derive(Debug, Clone, PartialEq)]
struct Column {
    not_null: bool,
    has_default: bool,
    pk: bool,
}

/// table → column → shape.
type Schema = BTreeMap<String, BTreeMap<String, Column>>;

async fn schema(conn: &mut SqliteConnection) -> Schema {
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'table' \
         AND name NOT LIKE 'sqlite_%' AND name NOT LIKE '_sqlx_%'",
    )
    .fetch_all(&mut *conn)
    .await
    .unwrap();
    let mut out = Schema::new();
    for t in tables {
        let rows: Vec<(String, i64, Option<String>, i64)> =
            sqlx::query_as("SELECT name, \"notnull\", dflt_value, pk FROM pragma_table_info(?)")
                .bind(&t)
                .fetch_all(&mut *conn)
                .await
                .unwrap();
        let cols = rows
            .into_iter()
            .map(|(name, nn, dflt, pk)| {
                (
                    name,
                    Column {
                        not_null: nn != 0,
                        has_default: dflt.is_some(),
                        pk: pk != 0,
                    },
                )
            })
            .collect();
        out.insert(t, cols);
    }
    out
}

/// What `after` breaks for a binary built against `before`.
fn compat_violations(before: &Schema, after: &Schema) -> Vec<String> {
    let mut out = Vec::new();
    for (table, old_cols) in before {
        let Some(new_cols) = after.get(table) else {
            out.push(format!("table `{table}` dropped or renamed"));
            continue;
        };
        for (col, old) in old_cols {
            match new_cols.get(col) {
                None => out.push(format!("column `{table}.{col}` dropped or renamed")),
                Some(new) if new.not_null && !old.not_null && !new.has_default && !new.pk => out
                    .push(format!(
                        "column `{table}.{col}` became NOT NULL without a DEFAULT"
                    )),
                Some(_) => {}
            }
        }
        for (col, new) in new_cols {
            if !old_cols.contains_key(col) && new.not_null && !new.has_default && !new.pk {
                out.push(format!(
                    "new column `{table}.{col}` is NOT NULL without a DEFAULT — \
                     the previous build's INSERTs would fail"
                ));
            }
        }
    }
    out
}

async fn memory() -> SqlitePool {
    SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap()
}

/// Run one migration the way sqlx does (in a transaction unless `no_tx`).
async fn apply(conn: &mut SqliteConnection, sql: &str, no_tx: bool) {
    if no_tx {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
            .execute(&mut *conn)
            .await
            .unwrap();
    } else {
        let mut tx = conn.begin().await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
}

#[tokio::test]
async fn migrations_after_the_baseline_stay_compatible_with_the_previous_build() {
    let pool = memory().await;
    let mut conn = pool.acquire().await.unwrap();
    let migrator = otto_state::migrator();
    let mut failures = Vec::new();
    for m in migrator
        .iter()
        .filter(|m| !m.migration_type.is_down_migration())
    {
        let before = if m.version > BASELINE {
            Some(schema(&mut conn).await)
        } else {
            None
        };
        apply(&mut conn, m.sql.as_str(), m.no_tx).await;
        if let Some(before) = before {
            let after = schema(&mut conn).await;
            for v in compat_violations(&before, &after) {
                failures.push(format!("{:04}_{}: {v}", m.version, m.description));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "migrations must stay readable + writable by the previous build \
         (a rollback boots it on this schema — see AGENTS.md):\n{}",
        failures.join("\n")
    );
}

/// The lint itself catches what it claims to (and passes the rebuild idiom).
#[tokio::test]
async fn lint_flags_breaking_changes_and_passes_additive_ones() {
    async fn diff(setup: &str, migration: &str) -> Vec<String> {
        let pool = memory().await;
        let mut conn = pool.acquire().await.unwrap();
        apply(&mut conn, setup, false).await;
        let before = schema(&mut conn).await;
        apply(&mut conn, migration, false).await;
        compat_violations(&before, &schema(&mut conn).await)
    }
    let base = "CREATE TABLE t (id TEXT PRIMARY KEY, name TEXT NOT NULL, note TEXT);";
    // Additive: a nullable / defaulted column, a new table, an index.
    assert!(diff(
        base,
        "ALTER TABLE t ADD COLUMN extra TEXT; \
         ALTER TABLE t ADD COLUMN flag INTEGER NOT NULL DEFAULT 0; \
         CREATE TABLE u (id INTEGER PRIMARY KEY, v TEXT NOT NULL); \
         CREATE INDEX idx_t_name ON t(name);"
    )
    .await
    .is_empty());
    // The rebuild idiom that keeps every column passes.
    assert!(diff(
        base,
        "CREATE TABLE t_new (id TEXT PRIMARY KEY, name TEXT NOT NULL, note TEXT, \
         kind TEXT NOT NULL DEFAULT 'a' CHECK (kind IN ('a','b'))); \
         INSERT INTO t_new (id, name, note) SELECT id, name, note FROM t; \
         DROP TABLE t; ALTER TABLE t_new RENAME TO t;"
    )
    .await
    .is_empty());
    // Breaking: drop / rename a column, rename a table, NOT NULL w/o default.
    let v = diff(base, "ALTER TABLE t DROP COLUMN note;").await;
    assert!(v.iter().any(|v| v.contains("t.note")), "{v:?}");
    let v = diff(base, "ALTER TABLE t RENAME COLUMN note TO memo;").await;
    assert!(v.iter().any(|v| v.contains("t.note")), "{v:?}");
    let v = diff(base, "ALTER TABLE t RENAME TO t2;").await;
    assert!(v.iter().any(|v| v.contains("table `t`")), "{v:?}");
    let v = diff(
        base,
        "CREATE TABLE t_new (id TEXT PRIMARY KEY, name TEXT NOT NULL, note TEXT NOT NULL, \
         owner TEXT NOT NULL); \
         INSERT INTO t_new SELECT id, name, coalesce(note,''), '' FROM t; \
         DROP TABLE t; ALTER TABLE t_new RENAME TO t;",
    )
    .await;
    assert!(v.iter().any(|v| v.contains("t.owner")), "{v:?}");
    assert!(v.iter().any(|v| v.contains("t.note")), "{v:?}");
}

/// A schema diff alone cannot catch a pooled connection keeping column metadata
/// from before ALTER TABLE. Exercise both writers before any unrelated SQL can
/// bring their schema caches up to date.
#[tokio::test]
async fn first_scheduled_edit_after_upgrade_sees_new_columns_on_every_writer() {
    use otto_state::{ScheduledTaskPatch, ScheduledTasksRepo};
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("upgrade.db");
    let mut old = SqliteConnection::connect_with(
        &sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true),
    )
    .await
    .unwrap();
    let migrations = otto_state::migrator()
        .iter()
        .filter(|m| m.version <= 288)
        .cloned()
        .collect();
    sqlx::migrate::Migrator::with_migrations(migrations)
        .run(&mut old)
        .await
        .unwrap();
    sqlx::query("INSERT INTO workspaces(id,name,root_path,created_at) VALUES ('w','Sample','/sample','2026-01-01T00:00:00Z')")
        .execute(&mut old).await.unwrap();
    sqlx::query(
        "INSERT INTO scheduled_tasks(id,workspace_id,name,provider,enabled,created_at,updated_at)
        VALUES ('t','w','Before','shell',0,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')",
    )
    .execute(&mut old)
    .await
    .unwrap();
    old.close().await.unwrap();

    let pool = otto_state::open(&path).await.unwrap();
    let tasks = ScheduledTasksRepo::new(pool.clone());
    let before = tasks.get("t").await.unwrap();
    assert!(!before.keep_background_jobs);
    // Force an edit through the second writer, then use the one held back.
    let mut first = pool.writer().acquire().await.unwrap();
    let edited = tasks
        .update(
            "t",
            ScheduledTaskPatch {
                keep_background_jobs: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(edited.keep_background_jobs);
    let row = sqlx::query("SELECT * FROM scheduled_tasks WHERE id='t'")
        .fetch_one(&mut *first)
        .await
        .unwrap();
    assert!(sqlx::Row::get::<bool, _>(&row, "keep_background_jobs"));
    drop(first);
    let after = tasks.get("t").await.unwrap();
    assert!(after.keep_background_jobs);
    assert!(!after.enabled);
    assert_eq!(after.name, before.name);
    pool.close().await;
}

/// A request that uses presets, on the schema with their table: the previous
/// build reads and saves it with its own columns, sees the links and the guard
/// beside its login (by which it refuses to send), and loses neither.
#[tokio::test]
async fn the_previous_build_reads_and_keeps_a_request_that_uses_presets() {
    use otto_state::{ApiClientRepo, NewApiRequest};
    use serde_json::{json, Value};
    let tmp = tempfile::tempdir().unwrap();
    let pool = otto_state::open(&tmp.path().join("otto.db")).await.unwrap();
    sqlx::query("INSERT INTO workspaces(id,name,root_path,created_at) VALUES ('w','Sample','/sample','2026-01-01T00:00:00Z')")
        .execute(&pool).await.unwrap();
    let repo = ApiClientRepo::new(pool.clone());
    let auth = json!({"type": "none", "saved": {"$secret": "otto.api.saved.p1"}});
    let extras = json!({"v": 1, "saved": {"auth": "p1", "headers": ["p2"], "pre": ["p3"]},
        "scripts": {"pre": "x = 1", "pre_lang": "python"}});
    let made = repo
        .create_request(NewApiRequest {
            id: None,
            workspace_id: "w".into(),
            collection_id: None,
            name: "Orders".into(),
            method: "GET".into(),
            url: "https://orders.example/".into(),
            headers: json!([]),
            query: json!([]),
            body_mode: "none".into(),
            body: String::new(),
            auth: auth.clone(),
            ssh_connection_id: None,
            k8s_route: None,
            extras: Some(extras.clone()),
            position: 0,
        })
        .await
        .unwrap();
    // The columns that build names, and its UPDATE.
    const READ: &str = "SELECT id, workspace_id, collection_id, name, method, url, headers_json, \
        query_json, body_mode, body, auth_json, ssh_connection_id, k8s_route_json, extras_json, \
        position, created_at, updated_at FROM api_requests WHERE id = ?";
    let row = sqlx::query(READ)
        .bind(&made.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    let text = |name: &str| sqlx::Row::get::<String, _>(&row, name);
    let (read_auth, read_extras) = (text("auth_json"), text("extras_json"));
    assert_eq!(serde_json::from_str::<Value>(&read_auth).unwrap(), auth);
    assert_eq!(serde_json::from_str::<Value>(&read_extras).unwrap(), extras);
    sqlx::query(
        "UPDATE api_requests SET name = 'Renamed', auth_json = ?, extras_json = ? WHERE id = ?",
    )
    .bind(read_auth)
    .bind(read_extras)
    .bind(&made.id)
    .execute(&pool)
    .await
    .unwrap();
    let after = repo.get_request(&made.id).await.unwrap();
    assert_eq!((after.auth, after.extras), (auth, Some(extras)));
    assert_eq!(after.name, "Renamed");
    pool.close().await;
}
