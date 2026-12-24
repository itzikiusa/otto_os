//! End-to-end tests for the MySQL driver against a live server.
//!
//! Requires a MySQL seeded as described in the seed reference (docker MySQL on
//! 127.0.0.1:13306, user otto / ottopw, database `shopdb`). Each test is
//! `#[ignore]` by default and additionally guarded by `OTTO_DBV_E2E`. Run with:
//!   OTTO_DBV_E2E=1 cargo test -p otto-dbviewer --test mysql_e2e -- --ignored --nocapture

use otto_dbviewer::driver::Driver;
use otto_dbviewer::drivers::mysql::MysqlDriver;
use otto_dbviewer::types::{
    CancelToken, CompletionContext, CompletionKind, Engine, NodePath, QueryHandle, QueryRequest,
    ResolvedConfig, TlsConfig,
};
use serde_json::json;

fn cfg() -> ResolvedConfig {
    ResolvedConfig {
        lifecycle: None,
        engine: Engine::Mysql,
        host: "127.0.0.1".into(),
        port: 13306,
        user: Some("otto".into()),
        password: Some("ottopw".into()),
        database: Some("shopdb".into()),
        tls: TlsConfig::default(),
        params: json!({}),
    }
}

/// MariaDB runs this suite nightly (C-713); a test of MySQL-only syntax skips it.
async fn mariadb() -> bool {
    MysqlDriver::default()
        .run(&cfg(), &query("SELECT VERSION()"))
        .await
        .is_ok_and(|r| r.rows[0][0].as_str().unwrap_or("").contains("MariaDB"))
}

fn query(stmt: &str) -> QueryRequest {
    QueryRequest {
        statement: stmt.into(),
        max_rows: None,
        ..Default::default()
    }
}

/// `test()` connects and reports the server version.
#[tokio::test]
#[ignore]
async fn mysql_connect() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }

    let d = MysqlDriver::default();
    let test = d.test(&cfg()).await.expect("test() should not error");
    assert!(
        test.ok,
        "test().ok should be true; message: {}",
        test.message
    );
    assert!(
        test.server_version.is_some(),
        "server_version should be Some"
    );
    eprintln!("server_version = {:?}", test.server_version);
}

/// schema_root → shopdb, expand to the Tables folder → orders, expand orders
/// → columns include customer_id.
#[tokio::test]
#[ignore]
async fn mysql_schema_tree() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }

    let d = MysqlDriver::default();
    let cfg = cfg();

    // schema_root contains shopdb.
    let roots = d.schema_root(&cfg).await.expect("schema_root");
    assert!(
        roots.iter().any(|n| n.label == "shopdb"),
        "schema_root should contain 'shopdb'; got: {:?}",
        roots.iter().map(|n| &n.label).collect::<Vec<_>>()
    );

    // expand shopdb -> folder:tables.
    let shopdb = NodePath::parse("db:shopdb");
    let folders = d
        .schema_children(&cfg, &shopdb, None)
        .await
        .expect("schema_children(db)");
    let tables_folder = folders
        .iter()
        .find(|n| n.id.ends_with("folder:tables"))
        .expect("a 'Tables' folder");

    // expand folder:tables -> contains table 'orders'.
    let tables_path = NodePath::parse(&tables_folder.id);
    let tables = d
        .schema_children(&cfg, &tables_path, None)
        .await
        .expect("schema_children(folder:tables)");
    assert!(
        tables.iter().any(|n| n.label == "orders"),
        "tables folder should contain 'orders'; got: {:?}",
        tables.iter().map(|n| &n.label).collect::<Vec<_>>()
    );

    // expand db:shopdb/table:orders -> columns include customer_id.
    let orders_path = NodePath::parse("db:shopdb/table:orders");
    let columns = d
        .schema_children(&cfg, &orders_path, None)
        .await
        .expect("schema_children(table:orders)");
    assert!(
        columns.iter().any(|n| n.label == "customer_id"),
        "orders columns should include 'customer_id'; got: {:?}",
        columns.iter().map(|n| &n.label).collect::<Vec<_>>()
    );
}

/// object_detail of orders: customer_id column, primary key id, FK → customers.
#[tokio::test]
#[ignore]
async fn mysql_object_detail() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }

    let d = MysqlDriver::default();
    let cfg = cfg();

    let orders_path = NodePath::parse("db:shopdb/table:orders");
    let detail = d
        .object_detail(&cfg, &orders_path)
        .await
        .expect("object_detail(orders)");
    assert!(
        detail.columns.iter().any(|c| c.name == "customer_id"),
        "orders should have a 'customer_id' column; got: {:?}",
        detail.columns.iter().map(|c| &c.name).collect::<Vec<_>>()
    );
    assert!(
        detail.primary_key.iter().any(|c| c == "id"),
        "orders primary_key should contain 'id'; got: {:?}",
        detail.primary_key
    );
    assert!(
        detail
            .foreign_keys
            .iter()
            .any(|fk| fk.ref_table == "customers"),
        "orders should have a foreign_key referencing 'customers'; got: {:?}",
        detail
            .foreign_keys
            .iter()
            .map(|fk| (&fk.name, &fk.ref_table))
            .collect::<Vec<_>>()
    );
    // The row estimate decodes on MySQL and MariaDB alike (C-713).
    let counted = d
        .object_detail_with_opts(&cfg, &orders_path, true)
        .await
        .expect("object_detail with the row estimate");
    assert!(counted.row_count.is_some(), "no row estimate");
}

/// run a SELECT against customers; first row email is ada@example.com.
#[tokio::test]
#[ignore]
async fn mysql_run_select() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }

    let d = MysqlDriver::default();
    let cfg = cfg();

    let res = d
        .run(&cfg, &query("SELECT id, email FROM customers ORDER BY id"))
        .await
        .expect("run(SELECT)");
    assert!(
        res.rows.len() >= 4,
        "expected >= 4 rows; got {}",
        res.rows.len()
    );
    let email_idx = res
        .columns
        .iter()
        .position(|c| c.name == "email")
        .expect("email column index");
    assert_eq!(
        res.rows[0][email_idx].as_str(),
        Some("ada@example.com"),
        "first row email should be ada@example.com; got: {:?}",
        res.rows[0][email_idx]
    );
}

/// A true multi-statement batch (`SELECT 1; SELECT 2`) returns TWO results: the
/// first on top, the second in `more_results`, each carrying its statement
/// preview. Proves §2.2 end-to-end against the live server.
#[tokio::test]
#[ignore]
async fn mysql_run_multi_statement_batch() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }

    let d = MysqlDriver::default();
    let res = d
        .run(&cfg(), &query("SELECT 1 AS a; SELECT 2 AS b"))
        .await
        .expect("run(batch)");
    // First statement on top.
    assert_eq!(res.rows[0][0].as_i64(), Some(1), "first result = SELECT 1");
    assert_eq!(res.statement.as_deref(), Some("SELECT 1 AS a"));
    // Second statement in more_results.
    assert_eq!(res.more_results.len(), 1, "one trailing result");
    assert_eq!(res.more_results[0].rows[0][0].as_i64(), Some(2));
    assert_eq!(
        res.more_results[0].statement.as_deref(),
        Some("SELECT 2 AS b")
    );
    // A single statement doesn't gain the batch fields.
    let one = d
        .run(&cfg(), &query("SELECT 1 AS a"))
        .await
        .expect("run(single)");
    assert!(one.more_results.is_empty() && one.statement.is_none());
}

/// A batch that fails mid-way returns the completed results plus a terminal
/// `errored` entry (a 200 with partial results, not an error).
#[tokio::test]
#[ignore]
async fn mysql_batch_partial_on_error() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }

    let d = MysqlDriver::default();
    let res = d
        .run(
            &cfg(),
            &query("SELECT 1 AS a; SELECT * FROM no_such_table_xyz; SELECT 3"),
        )
        .await
        .expect("batch returns Ok with a partial result, not Err");
    // First statement succeeded (top-level); the failure is the terminal entry.
    assert_eq!(res.rows[0][0].as_i64(), Some(1));
    assert_eq!(
        res.more_results.len(),
        1,
        "stopped at the failing statement"
    );
    let failed = &res.more_results[0];
    assert!(failed.errored, "second entry flagged errored");
    assert!(
        !failed.message.as_deref().unwrap_or("").is_empty(),
        "carries the engine error"
    );
}

/// The governed (access-enforced, read-only transaction) path keeps the same
/// partial-batch contract: completed results + an `errored` terminal entry.
#[tokio::test]
#[ignore]
async fn mysql_governed_batch_partial_on_error() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }

    let mut c = cfg();
    c.params = json!({ "__read_only_execution": true });
    let d = MysqlDriver::default();
    let res = d
        .run(
            &c,
            &query("SELECT 1 AS a; SELECT * FROM no_such_table_xyz; SELECT 3"),
        )
        .await
        .expect("governed batch returns Ok with a partial result, not Err");
    assert_eq!(res.rows[0][0].as_i64(), Some(1));
    assert_eq!(
        res.more_results.len(),
        1,
        "stopped at the failing statement"
    );
    assert!(res.more_results[0].errored, "second entry flagged errored");
    // A single failing statement is still the request's error.
    assert!(d
        .run(&c, &query("SELECT * FROM no_such_table_xyz"))
        .await
        .is_err());
}

/// After `FROM`, completion offers the tables (orders, customers) ranked above
/// keywords.
#[tokio::test]
#[ignore]
async fn mysql_completion() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }

    let d = MysqlDriver::default();
    let cfg = cfg();

    let ctx = CompletionContext {
        database: Some("shopdb".into()),
        prefix: "SELECT * FROM ".into(),
        suffix: String::new(),
        node: None,
    };
    let comp = d.completion(&cfg, &ctx).await.expect("completion");
    let orders = comp
        .items
        .iter()
        .find(|i| i.kind == CompletionKind::Table && i.label == "orders")
        .expect("completion should include a Table 'orders'");
    let kw = comp
        .items
        .iter()
        .find(|i| i.kind == CompletionKind::Keyword)
        .expect("completion should still include keywords");
    assert!(
        orders.score.unwrap_or(0) > kw.score.unwrap_or(0),
        "tables must rank above keywords right after FROM"
    );
}

/// In a `WHERE`, columns of the in-scope table come back index-first:
/// id (PK) > email (UNIQUE) > country (INDEX) > full_name (plain).
#[tokio::test]
#[ignore]
async fn mysql_completion_where_index_first() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    let d = MysqlDriver::default();
    let cfg = cfg();
    let ctx = CompletionContext {
        database: Some("shopdb".into()),
        prefix: "SELECT * FROM customers WHERE ".into(),
        suffix: String::new(),
        node: None,
    };
    let comp = d.completion(&cfg, &ctx).await.expect("completion");
    let score = |label: &str| {
        comp.items
            .iter()
            .find(|i| i.kind == CompletionKind::Column && i.label == label)
            .unwrap_or_else(|| panic!("missing column {label}: {:?}", comp.items))
            .score
            .unwrap_or(0)
    };
    assert!(score("id") > score("email"), "PK before UNIQUE");
    assert!(score("email") > score("country"), "UNIQUE before INDEX");
    assert!(score("country") > score("full_name"), "INDEX before plain");
}

/// A qualified `c.` only offers that alias's table columns, not the joined one.
#[tokio::test]
#[ignore]
async fn mysql_completion_qualified() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    let d = MysqlDriver::default();
    let cfg = cfg();
    let ctx = CompletionContext {
        database: Some("shopdb".into()),
        prefix: "SELECT * FROM orders o JOIN customers c ON o.id = c.id WHERE c.".into(),
        suffix: String::new(),
        node: None,
    };
    let comp = d.completion(&cfg, &ctx).await.expect("completion");
    let cols: Vec<&str> = comp
        .items
        .iter()
        .filter(|i| i.kind == CompletionKind::Column)
        .map(|i| i.label.as_str())
        .collect();
    assert!(
        cols.contains(&"email"),
        "customers.email expected: {cols:?}"
    );
    assert!(
        !cols.contains(&"total_cents"),
        "must not leak orders columns through c.: {cols:?}"
    );
}

/// TIMESTAMP columns decode to their `YYYY-MM-DD HH:MM:SS` text, not base64
/// gibberish. sqlx's `NaiveDateTime` is only `compatible()` with DATETIME —
/// TIMESTAMP needs a `DateTime<Utc>` attempt or the cell falls through to the
/// raw-bytes fallback and renders the binary wire payload base64'd
/// (`B+oHBwYQOQA=`-style). Uses a TEMPORARY table inside one batch so the
/// column is a true TIMESTAMP (literals/NOW() come back as DATETIME).
#[tokio::test]
#[ignore]
async fn mysql_timestamp_column_decodes_as_text() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }

    let d = MysqlDriver::default();
    let res = d
        .run(
            &cfg(),
            &query(
                "CREATE TEMPORARY TABLE ts_probe (\
                     ts TIMESTAMP NULL, dt DATETIME NULL, \
                     ts3 TIMESTAMP(3) NULL, dt6 DATETIME(6) NULL); \
                 INSERT INTO ts_probe VALUES \
                     ('2026-07-06 16:57:00', '2026-07-06 16:57:00', \
                      '2026-07-06 16:57:00.123', '2026-07-06 16:57:00.123456'), \
                     (NULL, NULL, NULL, NULL); \
                 SELECT ts, dt, ts3, dt6 FROM ts_probe ORDER BY ts IS NULL",
            ),
        )
        .await
        .expect("run(timestamp batch)");
    let select = res
        .more_results
        .last()
        .expect("SELECT result should be the last batch entry");
    assert_eq!(
        select.rows[0][0].as_str(),
        Some("2026-07-06 16:57:00"),
        "TIMESTAMP cell should decode to its text form; got: {:?}",
        select.rows[0][0]
    );
    assert_eq!(
        select.rows[0][1].as_str(),
        Some("2026-07-06 16:57:00"),
        "DATETIME cell should decode to its text form; got: {:?}",
        select.rows[0][1]
    );
    // Fractional-seconds precision (fsp 1..=6 — MySQL tops out at microseconds)
    // must survive: chrono's Display renders the trimmed `%.f` part.
    assert_eq!(
        select.rows[0][2].as_str(),
        Some("2026-07-06 16:57:00.123"),
        "TIMESTAMP(3) keeps milliseconds; got: {:?}",
        select.rows[0][2]
    );
    assert_eq!(
        select.rows[0][3].as_str(),
        Some("2026-07-06 16:57:00.123456"),
        "DATETIME(6) keeps microseconds; got: {:?}",
        select.rows[0][3]
    );
    assert!(
        select.rows[1].iter().all(|c| c.is_null()),
        "NULL temporals stay null; got: {:?}",
        select.rows[1]
    );
}

/// The session time zone is applied on connect: a `+03:00` profile yields
/// `@@session.time_zone == +03:00`, and the default (no param) yields `+00:00`.
#[tokio::test]
#[ignore]
async fn mysql_timezone() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }

    let d = MysqlDriver::default();

    // Explicit +03:00 → SET time_zone = '+03:00'.
    let mut tz_cfg = cfg();
    tz_cfg.params = json!({ "timezone": "+03:00" });
    let res = d
        .run(&tz_cfg, &query("SELECT @@session.time_zone"))
        .await
        .expect("run(SELECT @@session.time_zone) with +03:00");
    assert_eq!(res.rows.len(), 1, "should be a single row");
    assert_eq!(
        res.rows[0][0].as_str(),
        Some("+03:00"),
        "session time_zone should be +03:00; got: {:?}",
        res.rows[0][0]
    );

    // No timezone param → defaults to UTC (+00:00).
    let res = d
        .run(&cfg(), &query("SELECT @@session.time_zone"))
        .await
        .expect("run(SELECT @@session.time_zone) default");
    assert_eq!(res.rows.len(), 1, "should be a single row");
    assert_eq!(
        res.rows[0][0].as_str(),
        Some("+00:00"),
        "default session time_zone should be +00:00; got: {:?}",
        res.rows[0][0]
    );
}

/// shopdb exposes a `Triggers` folder → `trg_orders_clamp_total`; its object
/// detail carries the event/timing/table (in `extra`) + the SHOW CREATE DDL.
#[tokio::test]
#[ignore]
async fn mysql_triggers_browse() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    let d = MysqlDriver::default();
    let cfg = cfg();

    // shopdb → folders include "Triggers".
    let shopdb = NodePath::parse("db:shopdb");
    let folders = d
        .schema_children(&cfg, &shopdb, None)
        .await
        .expect("db folders");
    assert!(
        folders.iter().any(|n| n.label == "Triggers"),
        "shopdb should expose a Triggers folder; got: {:?}",
        folders.iter().map(|n| &n.label).collect::<Vec<_>>()
    );

    // Triggers folder → the seeded trigger.
    let trig_folder = NodePath::parse("db:shopdb/folder:triggers");
    let trigs = d
        .schema_children(&cfg, &trig_folder, None)
        .await
        .expect("triggers");
    let trg = trigs
        .iter()
        .find(|n| n.label == "trg_orders_clamp_total")
        .expect("trg_orders_clamp_total present");

    // object_detail → DDL + extra.{table,event,timing}.
    let detail = d
        .object_detail(&cfg, &NodePath::parse(&trg.id))
        .await
        .expect("trigger detail");
    let ddl = detail.ddl.unwrap_or_default().to_uppercase();
    assert!(
        ddl.contains("TRIGGER"),
        "trigger DDL should mention TRIGGER; got: {ddl}"
    );
    assert_eq!(
        detail.extra.get("table").and_then(|v| v.as_str()),
        Some("orders")
    );
    assert_eq!(
        detail.extra.get("event").and_then(|v| v.as_str()),
        Some("INSERT")
    );
}

/// EXPLAIN FORMAT=JSON on a full-scan SELECT yields a plan whose table node is
/// flagged as a full table scan.
#[tokio::test]
#[ignore]
async fn mysql_query_plan_flags_full_scan() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    let d = MysqlDriver::default();
    // No index on `status` → a filtered scan of orders.
    let plan = d
        .query_plan(
            &cfg(),
            "SELECT * FROM orders WHERE total_cents > 0",
            Some("shopdb"),
        )
        .await
        .expect("query_plan");
    assert_eq!(plan.engine, "mysql");
    // The orders access node should be present with an object name.
    let has_table = plan
        .root
        .children
        .iter()
        .any(|c| c.object.as_deref() == Some("orders"));
    assert!(
        has_table,
        "plan should reference the orders table; root: {:?}",
        plan.root
    );
    // A full scan (access_type ALL) is warned.
    let full_scan = plan
        .root
        .children
        .iter()
        .any(|c| c.warnings.iter().any(|w| w.contains("full table scan")));
    assert!(
        full_scan,
        "expected a full-table-scan warning; root: {:?}",
        plan.root
    );
}

/// SH-02: text that merely LOOKS like JSON stays the string it is — only the
/// native JSON type is parsed. (sqlx's JSON type accepts every text column, so
/// the old per-cell cascade returned `'null'` as NULL, `'123'` as a number, and
/// a 30-digit id as a lossy float.)
#[tokio::test]
#[ignore]
async fn mysql_text_that_looks_like_json_stays_text() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    if mariadb().await {
        return;
    }
    let d = MysqlDriver::default();
    let cfg = cfg();
    let stmt = "SELECT v, CAST(v AS JSON) AS j FROM (\
        SELECT CAST('null' AS CHAR) AS v UNION ALL SELECT '123' UNION ALL SELECT 'true' \
        UNION ALL SELECT '[1,2]' UNION ALL SELECT '{\"a\":1}' UNION ALL SELECT '1e5' \
        UNION ALL SELECT '123456789012345678901234567890') t";
    let res = d.run(&cfg, &query(stmt)).await.expect("run");
    let texts: Vec<_> = res.rows.iter().map(|r| r[0].clone()).collect();
    assert_eq!(
        texts,
        vec![
            json!("null"),
            json!("123"),
            json!("true"),
            json!("[1,2]"),
            json!("{\"a\":1}"),
            json!("1e5"),
            json!("123456789012345678901234567890"),
        ]
    );
    // The native JSON column still decodes to JSON values.
    assert_eq!(res.rows[0][1], json!(null));
    assert_eq!(res.rows[1][1], json!(123));
    assert_eq!(res.rows[3][1], json!([1, 2]));
}

/// SH-06: a read the auto-LIMIT can't touch (UNION) stops pulling at the cap
/// instead of draining the whole server result, and the pool stays usable.
#[tokio::test]
#[ignore]
async fn mysql_uncapped_read_stops_at_the_row_cap() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    let d = MysqlDriver::default();
    let cfg = cfg();
    // A cross join of the catalog: far more rows than the cap, and the UNION
    // keeps the auto-LIMIT injector away.
    let stmt = "SELECT 1 AS n UNION ALL SELECT a.ORDINAL_POSITION \
        FROM information_schema.columns a CROSS JOIN information_schema.columns b";
    let req = QueryRequest {
        statement: stmt.into(),
        max_rows: Some(100),
        ..Default::default()
    };
    let started = std::time::Instant::now();
    let res = d.run(&cfg, &req).await.expect("run");
    assert_eq!(res.rows.len(), 100);
    assert!(res.truncated);
    eprintln!("capped UNION in {:?}", started.elapsed());
    // The next query on the pool is unaffected by the abandoned result.
    let next = d.run(&cfg, &query("SELECT 7")).await.expect("next run");
    assert_eq!(next.rows[0][0], json!(7));
}

/// DB2-01: an auto-limited read that hits the row cap keeps its pooled
/// session. Back-to-back Runs are racy to compare (sqlx returns a released
/// session on a spawned task after a ping, so an immediate acquire can open a
/// second connection — see `postgres_truncated_read_keeps_its_session`): each
/// read's own connection id comes from its cancel token, with a settle between
/// Runs, and the session must still be connected afterwards.
#[tokio::test]
#[ignore]
async fn mysql_truncated_read_keeps_its_session() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }

    let d = MysqlDriver::default();
    let cfg = cfg();
    let mut ids = std::collections::BTreeSet::new();
    for _ in 0..5 {
        let token = CancelToken::new();
        let res = d
            .run_tracked(
                &cfg,
                &QueryRequest {
                    statement: "SELECT id FROM customers".into(),
                    max_rows: Some(1),
                    ..Default::default()
                },
                &token,
            )
            .await
            .expect("truncated read");
        assert!(res.truncated, "max_rows 1 over a multi-row table truncates");
        assert_eq!(res.auto_limited, Some(1));
        match token.handle() {
            Some(QueryHandle::MysqlConnId(id)) => ids.insert(id),
            other => panic!("the read must record its connection id; got {other:?}"),
        };
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
    assert_eq!(
        ids.len(),
        1,
        "a truncated, server-bounded read must not close its pooled session \
         (each Run reused the previous connection); ids seen: {ids:?}"
    );
    let id = *ids.first().unwrap();
    let alive = d
        .run(
            &cfg,
            &query(&format!(
                "SELECT COUNT(*) AS c FROM information_schema.PROCESSLIST WHERE ID = {id}"
            )),
        )
        .await
        .expect("processlist");
    let alive_n = alive.rows[0][0]
        .as_i64()
        .or_else(|| alive.rows[0][0].as_str().and_then(|s| s.parse().ok()));
    assert_eq!(
        alive_n,
        Some(1),
        "connection {id} must still be open; got {:?}",
        alive.rows[0][0]
    );
}

/// The observable counter establishes SERVER-side bounding, not merely a
/// truncated display. The backend id also pins same-session batch execution.
#[tokio::test]
#[ignore = "requires an isolated SQL fixture (OTTO_DBV_E2E)"]
async fn mysql_batch_bounds_select_on_the_same_session() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    let d = MysqlDriver::default();
    let result = d.run(&cfg(), &QueryRequest {
        statement: "SET @otto_seen=0; SELECT @otto_seen:=@otto_seen+1 AS n, CONNECTION_ID() AS backend FROM information_schema.columns; SELECT @otto_seen AS seen, CONNECTION_ID() AS backend".into(),
        max_rows: Some(2),
        ..Default::default()
    }).await.unwrap();
    assert_eq!(result.more_results.len(), 2);
    let preview = &result.more_results[0];
    let after = &result.more_results[1];
    assert_eq!(preview.rows.len(), 2);
    assert!(preview.truncated);
    assert_eq!(after.rows[0][0].to_string().trim_matches('"'), "3");
    assert_eq!(preview.rows[0][1], after.rows[0][1]);
}

#[tokio::test]
#[ignore = "requires an isolated SQL fixture (OTTO_DBV_E2E)"]
async fn mysql_batch_preserves_explicit_limit_forms() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    let driver = MysqlDriver::default();
    for clause in ["LIMIT\n2"] {
        let result = driver.run(&cfg(), &QueryRequest {
            statement: format!("SELECT CONNECTION_ID() AS backend FROM information_schema.columns {clause}; SELECT CONNECTION_ID() AS backend"),
            max_rows: Some(2), ..Default::default()
        }).await.unwrap();
        assert!(!result.rows.is_empty(), "{clause}");
        assert_eq!(result.more_results.len(), 1, "{clause}");
        assert_eq!(
            result.rows[0][0], result.more_results[0].rows[0][0],
            "{clause}"
        );
    }
}

/// Native commands must use COM_QUERY and shape rows from EXECUTE/admin commands.
#[tokio::test]
#[ignore = "requires an isolated SQL fixture (OTTO_DBV_E2E)"]
async fn mysql_native_commands_and_dynamic_result_rows() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    let driver = MysqlDriver::default();
    let result = driver.run(&cfg(), &query(
        "USE shopdb; PREPARE otto_parity FROM 'SELECT 42 AS answer'; EXECUTE otto_parity; DEALLOCATE PREPARE otto_parity; SELECT DATABASE()"
    )).await.unwrap();
    assert_eq!(result.more_results.len(), 4, "{result:?}");
    assert_eq!(result.more_results[1].rows, vec![vec![json!(42)]]);
    assert_eq!(result.more_results[1].columns[0].name, "answer");
    assert_eq!(result.more_results[3].rows[0][0], json!("shopdb"));
}

/// CTE DML must retain its acknowledgement, despite its WITH prefix.
#[tokio::test]
#[ignore = "requires an isolated SQL fixture (OTTO_DBV_E2E)"]
async fn mysql_cte_write_affected_rows() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    if mariadb().await {
        return;
    }
    let driver = MysqlDriver::default();
    let result = driver.run(&cfg(), &query(
        "CREATE TEMPORARY TABLE otto_cte_parity (id INT); INSERT INTO otto_cte_parity VALUES (1), (2); WITH ids AS (SELECT 1 AS id) UPDATE otto_cte_parity t JOIN ids ON ids.id=t.id SET t.id=3; SELECT id FROM otto_cte_parity ORDER BY id"
    )).await.unwrap();
    assert_eq!(result.more_results[1].rows_affected, Some(1), "{result:?}");
    assert_eq!(
        result.more_results[2].rows,
        vec![vec![json!(2)], vec![json!(3)]]
    );
}

#[tokio::test]
#[ignore = "requires an isolated SQL fixture (OTTO_DBV_E2E)"]
async fn mysql_time_duration_and_precise_values() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    let driver = MysqlDriver::default();
    let result = driver.run(&cfg(), &query(
        "SELECT CAST('-125:30:15.123456' AS TIME(6)), CAST('838:59:59' AS TIME), CAST('18446744073709551615' AS UNSIGNED), CAST('12345678901234567890.123456' AS DECIMAL(30,6)), CAST(NULL AS TIME), X'00FF', CAST('-01:02:03' AS TIME)"
    )).await.unwrap();
    assert_eq!(
        result.rows[0],
        vec![
            json!("-125:30:15.123456"),
            json!("838:59:59"),
            json!("18446744073709551615"),
            json!("12345678901234567890.123456"),
            json!(null),
            json!("AP8="),
            json!("-01:02:03")
        ]
    );
}

/// Provision via a separate raw connection so the CALL reader is tested
/// independently from client-script DELIMITER support. The unique routine is
/// removed even when the assertion later fails.
#[tokio::test]
#[ignore = "requires an isolated SQL fixture (OTTO_DBV_E2E)"]
async fn mysql_call_keeps_each_result_boundary() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    use sqlx::Connection as _;
    let mut conn = sqlx::MySqlConnection::connect("mysql://otto:ottopw@127.0.0.1:13306/shopdb")
        .await
        .unwrap();
    let name = format!(
        "otto_parity_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE PROCEDURE `{name}`() BEGIN SELECT 1 AS a UNION ALL SELECT 2; SELECT 'second' AS b, 3 AS c; END"
    ))).execute(&mut conn).await.unwrap();
    let driver = MysqlDriver::default();
    let response = driver
        .run(
            &cfg(),
            &QueryRequest {
                statement: format!("CALL `{name}`(); SELECT 'after' AS d"),
                max_rows: Some(1),
                ..Default::default()
            },
        )
        .await;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP PROCEDURE `{name}`")))
        .execute(&mut conn)
        .await
        .unwrap();
    let result = response.unwrap();
    assert_eq!(result.rows, vec![vec![json!(1)]]);
    assert!(result.truncated);
    assert_eq!(result.more_results.len(), 3, "{result:?}");
    assert_eq!(result.more_results[0].columns[0].name, "b");
    assert_eq!(
        result.more_results[0].rows,
        vec![vec![json!("second"), json!(3)]]
    );
    assert_eq!(result.more_results[1].rows_affected, Some(0));
    assert_eq!(result.more_results[2].rows, vec![vec![json!("after")]]);
}

#[tokio::test]
#[ignore = "requires an isolated SQL fixture (OTTO_DBV_E2E)"]
async fn mysql_empty_select_keeps_columns() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    let result = MysqlDriver::default()
        .run(
            &cfg(),
            &query("SELECT 42 AS answer, 'text' AS label WHERE FALSE"),
        )
        .await
        .unwrap();
    assert!(result.rows.is_empty());
    assert_eq!(
        result
            .columns
            .iter()
            .map(|col| col.name.as_str())
            .collect::<Vec<_>>(),
        vec!["answer", "label"]
    );
}

#[tokio::test]
#[ignore = "requires an isolated SQL fixture (OTTO_DBV_E2E)"]
async fn mysql_timeout_covers_lowercase_commands_and_batches() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    let driver = MysqlDriver::default();
    for sql in [
        "select sleep(10)",
        "DO SLEEP(10)",
        "SELECT 1; DO SLEEP(10); SELECT 2",
    ] {
        let started = std::time::Instant::now();
        let outcome = driver
            .run(
                &cfg(),
                &QueryRequest {
                    statement: sql.into(),
                    timeout_ms: Some(100),
                    ..Default::default()
                },
            )
            .await;
        // A script keeps what already ran (C-086): SELECT 1, then the timed-out
        // statement, and nothing after it.
        let error = match outcome {
            Err(error) => error.to_string(),
            Ok(result) => {
                assert!(sql.contains(';'), "{sql}: a single statement must fail");
                assert_eq!(result.rows[0][0], json!(1), "{sql}");
                let last = result.more_results.last().expect("the timed-out entry");
                assert!(last.errored, "{sql}");
                assert!(
                    last.rows.is_empty() || last.rows[0][0] != json!(2),
                    "{sql}: SELECT 2 ran"
                );
                last.message.clone().unwrap_or_default()
            }
        };
        assert!(error.contains("timed out"), "{sql}: {error}");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "{sql}"
        );
        // The statement must be killed on the server, not only dropped by the
        // client: a closed session also answers the SELECT 7 below (C-720).
        let probe = query(
            "SELECT COUNT(*) FROM information_schema.processlist \
             WHERE info LIKE '%SLEEP(10)%' AND id <> CONNECTION_ID()",
        );
        let mut left = json!(null);
        for _ in 0..20 {
            left = driver.run(&cfg(), &probe).await.unwrap().rows[0][0].clone();
            if left == json!(0) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert_eq!(left, json!(0), "{sql} still runs on the server");
        assert_eq!(
            driver.run(&cfg(), &query("SELECT 7")).await.unwrap().rows[0][0],
            json!(7)
        );
    }
}

/// C-102: with continue_on_error a batch runs past a failed statement.
#[tokio::test]
#[ignore]
async fn mysql_continue_on_error_runs_past_a_failed_statement() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    let mut req = query("SELECT 1 AS a; SELECT * FROM otto_no_such_table_c102; SELECT 3 AS c");
    req.continue_on_error = true;
    let r = MysqlDriver::default().run(&cfg(), &req).await.unwrap();
    assert_eq!(r.more_results.len(), 2, "{r:?}");
    assert!(r.more_results[0].errored);
    assert_eq!(r.more_results[1].rows[0][0], json!(3));
    req.continue_on_error = false;
    let stopped = MysqlDriver::default().run(&cfg(), &req).await.unwrap();
    assert_eq!(stopped.more_results.len(), 1, "the default still stops");
}

/// C-269: the capabilities probe reads `@@SESSION.sql_mode` as text.
#[tokio::test]
#[ignore = "requires an isolated SQL fixture (OTTO_DBV_E2E)"]
async fn mysql_session_sql_mode_reads_as_text() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    let r = MysqlDriver::default()
        .run(&cfg(), &query("SELECT @@SESSION.sql_mode"))
        .await
        .unwrap();
    let mode = r.rows[0][0].as_str().expect("sql_mode is a string");
    assert!(
        !otto_dbviewer::drivers::mysql::sql_mode_has_no_backslash_escapes(mode),
        "{mode}"
    );
}

/// C-086: after a timed-out migration the user can tell what was applied.
#[tokio::test]
#[ignore = "requires an isolated SQL fixture (OTTO_DBV_E2E)"]
async fn mysql_timed_out_script_reports_the_statements_that_ran() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    let driver = MysqlDriver::default();
    let cleanup = query("DROP TABLE IF EXISTS otto_c086_t1, otto_c086_t2");
    driver.run(&cfg(), &cleanup).await.unwrap();
    let result = driver
        .run(
            &cfg(),
            &QueryRequest {
                statement: "CREATE TABLE otto_c086_t1(id INT); SELECT SLEEP(5); CREATE TABLE otto_c086_t2(id INT)".into(),
                timeout_ms: Some(500),
                ..Default::default()
            },
        )
        .await
        .expect("a batch result, not a bare timeout error");
    assert!(!result.errored, "CREATE TABLE t1 ran");
    let interrupted = result.more_results.last().expect("the timed-out entry");
    assert!(interrupted.errored);
    assert!(
        interrupted
            .message
            .as_deref()
            .unwrap_or("")
            .contains("timed out"),
        "{interrupted:?}"
    );
    let probe = query(
        "SELECT COUNT(*) FROM information_schema.tables \
         WHERE table_schema = DATABASE() AND table_name IN ('otto_c086_t1', 'otto_c086_t2')",
    );
    assert_eq!(
        driver.run(&cfg(), &probe).await.unwrap().rows[0][0],
        json!(1)
    );
    driver.run(&cfg(), &cleanup).await.unwrap();
}

#[tokio::test]
#[ignore = "requires an isolated SQL fixture (OTTO_DBV_E2E)"]
async fn mysql_delimiter_routine_script_executes_as_native_batch() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    let name = format!(
        "otto_script_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let driver = MysqlDriver::default();
    let result = driver.run(&cfg(), &query(&format!(
        "DELIMITER $$\nCREATE PROCEDURE `{name}`() BEGIN SELECT 11 AS first_result; SELECT 22 AS second_value; END$$\nDELIMITER ;\nCALL `{name}`();"
    ))).await;
    // Clean this test's own uniquely named routine even if CALL failed.
    driver
        .run(
            &cfg(),
            &query(&format!("DROP PROCEDURE IF EXISTS `{name}`")),
        )
        .await
        .unwrap();
    let result = result.unwrap();
    assert_eq!(result.more_results.len(), 3, "{result:?}");
    assert_eq!(result.more_results[0].rows, vec![vec![json!(11)]]);
    assert_eq!(result.more_results[1].rows, vec![vec![json!(22)]]);
    assert_eq!(result.more_results[2].rows_affected, Some(0));
}

#[derive(Clone, Default)]
struct ExportBuffer(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
impl std::io::Write for ExportBuffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
#[ignore = "requires an isolated SQL fixture (OTTO_DBV_E2E)"]
async fn mysql_streaming_export_preserves_empty_schema_and_native_values() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    use otto_dbviewer::export::ExportFormat;
    let driver = MysqlDriver::default();
    for (sql, limit, expected) in [
        ("SELECT 1 AS answer WHERE FALSE", None, "answer\n"),
        ("SELECT 1 AS answer", Some(0), "answer\n"),
        (
            "SELECT CAST('-125:30:15.123456' AS TIME(6)) AS duration",
            None,
            "duration\n-125:30:15.123456\n",
        ),
    ] {
        let buffer = ExportBuffer::default();
        driver
            .export_to_writer(
                &cfg(),
                sql,
                None,
                ExportFormat::CsvWithNames,
                limit,
                otto_dbviewer::export::ExportWriter::Direct(Box::new(buffer.clone())),
            )
            .await
            .unwrap();
        assert_eq!(
            String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap(),
            expected
        );
    }
    let error = driver
        .export_to_writer(
            &cfg(),
            "SELECT 1; SELECT 2",
            None,
            ExportFormat::Csv,
            None,
            otto_dbviewer::export::ExportWriter::Direct(Box::new(ExportBuffer::default())),
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("one row-returning statement"));
}

/// Streaming exports must carry a 2 MiB cell whole (the interactive grid clips
/// at `MAX_CELL_CHARS`; an export that did the same reported success on
/// truncated data).
#[tokio::test]
#[ignore = "requires an isolated SQL fixture (OTTO_DBV_E2E)"]
async fn mysql_streaming_export_does_not_truncate_2_mib_cells() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    use otto_dbviewer::export::ExportFormat;
    let driver = MysqlDriver::default();
    let buffer = ExportBuffer::default();
    driver
        .export_to_writer(
            &cfg(),
            "SELECT REPEAT('a', 2097152) AS big_text, REPEAT(UNHEX('AB'), 2097152) AS big_blob",
            None,
            ExportFormat::CsvWithNames,
            None,
            otto_dbviewer::export::ExportWriter::Direct(Box::new(buffer.clone())),
        )
        .await
        .unwrap();
    let out = String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap();
    let body = out.lines().nth(1).expect("CSV data row");
    let (text, blob) = body.split_once(',').expect("two CSV columns");
    assert_eq!(text, "a".repeat(2_097_152));
    use base64::Engine as _;
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(blob)
            .unwrap(),
        vec![0xab; 2_097_152],
    );
}

#[tokio::test]
#[ignore = "requires an isolated SQL fixture (OTTO_DBV_E2E)"]
async fn mysql_batch_transaction_rolls_back_and_session_variables_do_not_leak() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    let driver = MysqlDriver::default();
    let result = driver.run(&cfg(), &query(
        "CREATE TEMPORARY TABLE otto_tx_parity (id INT) ENGINE=InnoDB; SET @otto_parity=99; START TRANSACTION; INSERT INTO otto_tx_parity VALUES (7); ROLLBACK; SELECT COUNT(*) AS count, @otto_parity AS variable FROM otto_tx_parity"
    )).await.unwrap();
    assert_eq!(
        result.more_results.last().unwrap().rows[0],
        vec![json!(0), json!(99)]
    );
    let later = driver
        .run(&cfg(), &query("SELECT @otto_parity"))
        .await
        .unwrap();
    assert_eq!(later.rows[0][0], json!(null));
}

#[tokio::test]
#[ignore = "requires an isolated SQL fixture (OTTO_DBV_E2E)"]
async fn mysql_governed_read_retires_nontransactional_session_state() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    let driver = MysqlDriver::default();
    let mut cfg = cfg();
    cfg.params = json!({"__read_only_execution": true});
    let result = driver
        .run(&cfg, &query("SELECT @otto_governed_parity:=99"))
        .await
        .unwrap();
    assert_eq!(result.rows[0][0], json!(99));
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let later = driver
        .run(&cfg, &query("SELECT @otto_governed_parity"))
        .await
        .unwrap();
    assert_eq!(later.rows[0][0], json!(null));
}

#[tokio::test]
#[ignore = "requires an isolated SQL fixture (OTTO_DBV_E2E)"]
async fn mysql_call_preserves_empty_result_metadata_and_ack() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    let name = format!(
        "otto_empty_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let driver = MysqlDriver::default();
    let response = driver.run(&cfg(), &query(&format!(
        "DELIMITER $$\nCREATE PROCEDURE `{name}`() BEGIN SELECT 1 AS empty_first WHERE FALSE; SELECT 'x' AS empty_second, 2 AS other WHERE FALSE; SELECT 3 AS last_result; END$$\nDELIMITER ;\nCALL `{name}`();"
    ))).await;
    driver
        .run(
            &cfg(),
            &query(&format!("DROP PROCEDURE IF EXISTS `{name}`")),
        )
        .await
        .unwrap();
    let result = response.unwrap();
    assert_eq!(result.more_results.len(), 4, "{result:?}");
    let first = &result.more_results[0];
    assert!(first.rows.is_empty());
    assert_eq!(first.columns[0].name, "empty_first");
    assert_eq!(
        first.rows_affected, None,
        "empty SELECT is not a command acknowledgement"
    );
    let second = &result.more_results[1];
    assert!(second.rows.is_empty());
    assert_eq!(
        second
            .columns
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        vec!["empty_second", "other"]
    );
    assert_eq!(second.rows_affected, None);
    assert_eq!(result.more_results[2].rows, vec![vec![json!(3)]]);
    assert!(result.more_results[3].columns.is_empty());
    assert_eq!(
        result.more_results[3].rows_affected,
        Some(0),
        "CALL acknowledgement stays distinct"
    );
}

#[tokio::test]
#[ignore = "requires isolated MySQL fixture (OTTO_DBV_E2E)"]
async fn mysql_batch_uses_current_mode_after_set_and_execute() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    let driver = MysqlDriver::default();
    for change in [
        "SET SESSION sql_mode='NO_BACKSLASH_ESCAPES'",
        "PREPARE mode_stmt FROM 'SET SESSION sql_mode=\"NO_BACKSLASH_ESCAPES\"'; EXECUTE mode_stmt",
    ] {
        let sql = format!(
            r"{change}; SELECT 'ends\' AS value; SET SESSION sql_mode=''; SELECT 'normal\\' AS value; SELECT 77 AS last_result"
        );
        let result = driver.run(&cfg(), &query(&sql)).await.unwrap();
        let rows: Vec<_> = result
            .more_results
            .iter()
            .filter(|r| !r.rows.is_empty())
            .map(|r| r.rows.clone())
            .collect();
        assert_eq!(
            rows,
            vec![
                vec![vec![json!("ends\\")]],
                vec![vec![json!("normal\\")]],
                vec![vec![json!(77)]]
            ],
            "{result:?}"
        );
        assert!(!result.more_results.iter().any(|r| r.errored), "{result:?}");
    }
}

#[tokio::test]
#[ignore = "requires isolated MySQL fixture (OTTO_DBV_E2E)"]
async fn mysql_native_boundaries_survive_ansi_quotes_chunk() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    let driver = MysqlDriver::default();
    let result = driver.run(&cfg(), &query(r#"SET SESSION sql_mode='ANSI_QUOTES'; SELECT 1 AS "ends\"; SELECT 'second' AS last_result;"#)).await.unwrap();
    assert_eq!(result.more_results.len(), 2, "{result:?}");
    assert_eq!(result.more_results[0].columns[0].name, "ends\\");
    assert_eq!(result.more_results[0].rows, vec![vec![json!(1)]]);
    assert_eq!(result.more_results[1].columns[0].name, "last_result");
    assert_eq!(result.more_results[1].rows, vec![vec![json!("second")]]);
}

/// SHOW output, information_schema and `->>` come back as VARBINARY with a
/// text collation: they decode as text; a real binary value stays base64.
#[tokio::test]
#[ignore]
async fn mysql_text_collated_varbinary_decodes_as_text() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    if mariadb().await {
        return;
    }
    let d = MysqlDriver::default();
    let cfg = cfg();
    let res = d
        .run(&cfg, &query("SHOW VARIABLES LIKE 'version_comment'"))
        .await
        .expect("run");
    assert_eq!(res.rows[0][0], json!("version_comment"));
    let res = d
        .run(
            &cfg,
            &query(
                "SELECT j ->> '$.a' AS t, CAST('hi' AS BINARY) AS b \
                 FROM (SELECT JSON_OBJECT('a', 'x') AS j) s",
            ),
        )
        .await
        .expect("run");
    assert_eq!(res.rows[0][0], json!("x"));
    assert_eq!(res.rows[0][1], json!("aGk="));
    let binary: Vec<_> = res.columns.iter().map(|c| c.binary).collect();
    assert_eq!(binary, vec![false, true]);
}

/// A relay to `upstream` that counts the client's `COM_PING` packets.
async fn ping_counting_proxy(
    upstream: u16,
) -> (u16, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let writes = std::sync::Arc::new(AtomicUsize::new(0));
    let seen = writes.clone();
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let seen = seen.clone();
            tokio::spawn(async move {
                let server = tokio::net::TcpStream::connect(("127.0.0.1", upstream))
                    .await
                    .unwrap();
                let (mut cr, mut cw) = client.into_split();
                let (mut sr, mut sw) = server.into_split();
                let up = async move {
                    let mut buf = vec![0u8; 64 * 1024];
                    while let Ok(n) = cr.read(&mut buf).await {
                        if n == 0 || sw.write_all(&buf[..n]).await.is_err() {
                            break;
                        }
                        // 1-byte payload, sequence 0, command 0x0e.
                        if buf[..n].windows(5).any(|p| p == [1, 0, 0, 0, 0x0e]) {
                            seen.fetch_add(1, Ordering::SeqCst);
                        }
                    }
                };
                let down = async move {
                    let _ = tokio::io::copy(&mut sr, &mut cw).await;
                };
                tokio::join!(up, down);
            });
        }
    });
    (port, writes)
}

/// A pooled connection used moments ago goes straight to work: no `COM_PING`
/// round trip in front of every keep-alive `test()` and every query. (sqlx
/// still pings once on release, in the background after the answer, so a
/// warm op sends at most that one.)
#[tokio::test]
#[ignore]
async fn mysql_warm_pool_skips_the_acquire_ping() {
    use std::sync::atomic::Ordering;
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    let upstream = std::env::var("OTTO_MYSQL_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(13306);
    let (port, pings) = ping_counting_proxy(upstream).await;
    let cfg = ResolvedConfig { port, ..cfg() };
    let d = MysqlDriver::default();
    for _ in 0..8 {
        assert!(d.test(&cfg).await.unwrap().ok); // open + settle the pool
    }
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let before = pings.load(Ordering::SeqCst);
    for _ in 0..5 {
        assert!(d.test(&cfg).await.unwrap().ok);
        d.schema_root(&cfg).await.unwrap();
    }
    let pings = pings.load(Ordering::SeqCst) - before;
    assert!(
        pings <= 10,
        "10 warm ops sent {pings} pings: one goes in front of each"
    );
}

/// A relay to `upstream`; `drop_all()` closes every connection it carries
/// (what a proxy, load balancer or bounced tunnel does to an idle socket).
async fn dropping_proxy(upstream: u16) -> (u16, impl Fn()) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let relays = std::sync::Arc::new(std::sync::Mutex::new(
        Vec::<tokio::task::JoinHandle<()>>::new(),
    ));
    let held = relays.clone();
    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            held.lock().unwrap().push(tokio::spawn(async move {
                let mut server = tokio::net::TcpStream::connect(("127.0.0.1", upstream))
                    .await
                    .unwrap();
                let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
            }));
        }
    });
    let drop_all = move || {
        relays
            .lock()
            .unwrap()
            .drain(..)
            .for_each(|relay| relay.abort())
    };
    (port, drop_all)
}

/// What the service's dead-session handling relies on, against real sockets:
/// a pooled session a proxy dropped moments ago fails with sqlx's I/O text
/// (`error communicating with database`, what `service::dead_session`
/// matches), and once the pool is dropped (`detach`) the reads answer again.
#[tokio::test]
#[ignore]
async fn mysql_dropped_sessions_fail_as_io_and_a_fresh_pool_answers() {
    use otto_dbviewer::driver::Driver as _;
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    let upstream = std::env::var("OTTO_MYSQL_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(13306);
    let (port, drop_all) = dropping_proxy(upstream).await;
    let cfg = ResolvedConfig { port, ..cfg() };
    let d = MysqlDriver::default();
    let path = NodePath::parse("db:shopdb/table:orders");
    d.object_detail(&cfg, &path).await.unwrap(); // several pooled sessions
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    drop_all();
    let test = d.test(&cfg).await.unwrap();
    assert!(!test.ok, "a dead session is handed out unpinged");
    assert!(
        test.message.contains("error communicating with database"),
        "{}",
        test.message
    );
    drop(d.detach(&cfg.cache_key()));
    for _ in 0..3 {
        assert!(d.test(&cfg).await.unwrap().ok);
        d.schema_root(&cfg).await.unwrap();
        d.object_detail(&cfg, &path).await.unwrap();
    }
}

/// A qualified search (`db.name`) filters by both parts (C-315).
#[tokio::test]
#[ignore]
async fn mysql_search_accepts_qualified_names() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    let req = otto_dbviewer::types::ObjectSearchReq {
        q: "shopdb.customer".into(),
        scope: "all".into(),
        ..Default::default()
    };
    let res = MysqlDriver::default()
        .search_objects(&cfg(), &req)
        .await
        .expect("search");
    assert!(!res.hits.is_empty());
    assert!(res
        .hits
        .iter()
        .all(|h| h.schema == "shopdb" && h.name.contains("customer")));
    let miss = otto_dbviewer::types::ObjectSearchReq {
        q: "nosuchdb.customer".into(),
        scope: "all".into(),
        ..Default::default()
    };
    let res = MysqlDriver::default()
        .search_objects(&cfg(), &miss)
        .await
        .expect("search");
    assert!(res.hits.is_empty());
}

/// Search results come by relevance: names that start with the term, the
/// shortest first, so an exact match leads and survives the cap (C-316).
#[tokio::test]
#[ignore]
async fn mysql_search_ranks_by_relevance() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    let d = MysqlDriver::default();
    let names = ["xc316", "c316_archive", "c316s", "c316"];
    for n in names {
        d.run(&cfg(), &query(&format!("DROP TABLE IF EXISTS {n}")))
            .await
            .unwrap();
        d.run(&cfg(), &query(&format!("CREATE TABLE {n} (id INT)")))
            .await
            .unwrap();
    }
    let req = otto_dbviewer::types::ObjectSearchReq {
        q: "c316".into(),
        schema: Some("shopdb".into()),
        scope: "schema".into(),
        limit: 3,
        ..Default::default()
    };
    let res = d.search_objects(&cfg(), &req).await.expect("search");
    let hits: Vec<&str> = res.hits.iter().map(|h| h.name.as_str()).collect();
    for n in names {
        d.run(&cfg(), &query(&format!("DROP TABLE IF EXISTS {n}")))
            .await
            .unwrap();
    }
    assert_eq!(hits, ["c316", "c316s", "c316_archive"]);
}

/// Import literals survive the server's escaping rules: the INSERT the import
/// builds reads back byte for byte (C-715).
#[tokio::test]
#[ignore]
async fn mysql_import_literals_read_back_exactly() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    let d = MysqlDriver::default();
    let values = ["a\\b", "it's", "\\n", "\\'", "tab\there", "100%_"];
    d.run(&cfg(), &query("DROP TABLE IF EXISTS c715"))
        .await
        .unwrap();
    d.run(&cfg(), &query("CREATE TABLE c715 (id INT, v TEXT)"))
        .await
        .unwrap();
    let rows: Vec<Vec<serde_json::Value>> = values
        .iter()
        .enumerate()
        .map(|(i, v)| vec![json!(i), json!(v)])
        .collect();
    let cols = ["id".to_string(), "v".to_string()];
    for stmt in otto_dbviewer::import::build_insert_statements(
        "c715",
        &cols,
        &rows,
        500,
        otto_dbviewer::import::SqlFlavor::Mysql,
    ) {
        d.run(&cfg(), &query(&stmt)).await.unwrap();
    }
    let res = d
        .run(&cfg(), &query("SELECT v FROM c715 ORDER BY id"))
        .await
        .unwrap();
    d.run(&cfg(), &query("DROP TABLE IF EXISTS c715"))
        .await
        .unwrap();
    let got: Vec<&str> = res.rows.iter().map(|r| r[0].as_str().unwrap()).collect();
    assert_eq!(got, values);
}

/// Type zoo (C-714): every cell Otto renders equals what the server prints
/// for the value cast to text, except the listed deliberate differences (floats
/// in exponent form as Postgres prints them, zero fractions of a DATETIME(6)
/// dropped, binary as base64, JSON parsed).
#[tokio::test]
#[ignore]
async fn mysql_type_zoo_matches_server_text() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    let exprs = [
        "CAST(1 AS SIGNED)",
        "18446744073709551615",
        "CAST(18446744073709551615 AS UNSIGNED)",
        "12345678901234567890.123456789",
        "CAST(1.5 AS FLOAT)",
        "CAST(1e300 AS DOUBLE)",
        "TRUE",
        "CAST('x' AS CHAR(3))",
        "'abc'",
        "DATE '2026-12-09'",
        "TIME '838:59:59'",
        "TIME '-01:02:03.5'",
        "TIMESTAMP '2026-12-09 01:02:03.456'",
        "CAST('2026-12-09 01:02:03' AS DATETIME(6))",
        "YEAR(DATE '2026-12-09')",
        "b'101'",
        "CAST('{\"a\": 1}' AS JSON)",
        "CAST(12.5 AS DECIMAL(10,3))",
        "NULL",
    ];
    // Deliberate differences: (expression, what Otto shows).
    let allowed: &[(&str, &str)] = &[
        ("CAST(1e300 AS DOUBLE)", "1e+300"),
        (
            "CAST('2026-12-09 01:02:03' AS DATETIME(6))",
            "2026-12-09 01:02:03",
        ),
        ("b'101'", "BQ=="),
        ("CAST('{\"a\": 1}' AS JSON)", "{\"a\":1}"),
    ];
    let d = MysqlDriver::default();
    let maria = mariadb().await;
    let mut diffs = Vec::new();
    for e in exprs {
        if maria && e.contains("AS JSON") {
            continue;
        }
        let res = d
            .run(
                &cfg(),
                &query(&format!("SELECT {e} AS v, CAST({e} AS CHAR) AS t")),
            )
            .await
            .unwrap_or_else(|err| panic!("{e}: {err}"));
        let shown = match &res.rows[0][0] {
            serde_json::Value::String(s) => s.clone(),
            serde_json::Value::Null => "NULL".into(),
            other => other.to_string(),
        };
        let printed = res.rows[0][1].as_str().unwrap_or("NULL");
        let expected = allowed
            .iter()
            .find(|(a, _)| *a == e)
            .map_or(printed, |(_, v)| *v);
        if shown != expected {
            diffs.push(format!("{e}: otto={shown:?} server={printed:?}"));
        }
    }
    assert!(diffs.is_empty(), "{}", diffs.join("\n"));
}

/// How many statements naming `mark` run on the server.
async fn running(mark: &str) -> i64 {
    let sql = format!(
        "SELECT COUNT(*) FROM information_schema.processlist \
         WHERE info LIKE '%{mark}%' AND id <> CONNECTION_ID()"
    );
    let result = MysqlDriver::default().run(&cfg(), &query(&sql)).await;
    result.unwrap().rows[0][0].as_i64().unwrap()
}

async fn until_running(mark: &str, count: i64) {
    for _ in 0..100 {
        if running(mark).await == count {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("{mark}: not {count} on the server");
}

/// Longer than every limit an agent's query once had (5, 15, 20 and 30 s), and
/// Otto asks the server about it meanwhile.
#[tokio::test]
#[ignore = "requires an isolated SQL fixture (OTTO_DBV_E2E)"]
async fn mysql_an_agents_long_query_is_answered() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    let driver = MysqlDriver::default();
    let table = "DROP TABLE IF EXISTS otto_long; CREATE TABLE otto_long(id INT); \
                 INSERT INTO otto_long VALUES (7)";
    driver.run(&cfg(), &query(table)).await.unwrap();
    let held = tokio::spawn(async move {
        let hold = "LOCK TABLES otto_long WRITE; SELECT SLEEP(70); UNLOCK TABLES";
        driver.run(&cfg(), &query(hold)).await.unwrap();
        driver
    });
    until_running("SLEEP(70)", 1).await;
    let (service, conn, user) = crate::mcp_query::mysql_service(cfg().port).await;
    let started = std::time::Instant::now();
    let long = query("SELECT id FROM shopdb.otto_long");
    let answer = service.run_read_only(&conn, &user, &long).await.unwrap();
    assert_eq!(answer.rows, [[json!(7)]]);
    assert!(started.elapsed().as_secs() >= 65);
    let driver = held.await.unwrap();
    let gone = query("DROP TABLE otto_long");
    driver.run(&cfg(), &gone).await.unwrap();
}

/// The agent was stopped: its query ends on the server, and one that was still
/// connecting never starts.
#[tokio::test]
#[ignore = "requires an isolated SQL fixture (OTTO_DBV_E2E)"]
async fn mysql_a_query_nobody_waits_for_ends_on_the_server() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    let (service, conn, user) = crate::mcp_query::mysql_service(cfg().port).await;
    let table = "DROP TABLE IF EXISTS otto_rows; CREATE TABLE otto_rows(id INT); \
                 INSERT INTO otto_rows WITH RECURSIVE n AS (SELECT 1 AS id UNION ALL \
                 SELECT id + 1 FROM n WHERE id < 1000) SELECT id FROM n";
    let driver = MysqlDriver::default();
    driver.run(&cfg(), &query(table)).await.unwrap();
    // Hours of work.
    let endless = |mark: &str| {
        let rows = "shopdb.otto_rows";
        query(&format!(
            "SELECT COUNT(*), '{mark}' FROM {rows} a, {rows} b, {rows} c, {rows} d \
             WHERE a.id + b.id + c.id + d.id <> 5"
        ))
    };
    let left = endless("given_up");
    let call = tokio::spawn(async move { service.run_read_only(&conn, &user, &left).await });
    until_running("given_up", 1).await;
    call.abort();
    until_running("given_up", 0).await;

    // A write that is given up is rolled back, and one that is not takes as
    // long as it needs.
    let (service, conn, user) = crate::mcp_query::mysql_service(cfg().port).await;
    let write = |secs: u32| QueryRequest {
        timeout_ms: Some(0),
        ..query(&format!(
            "UPDATE shopdb.otto_rows SET id = -1 WHERE id < 3 AND SLEEP({secs}) = 0"
        ))
    };
    let left = write(600);
    let service = std::sync::Arc::new(service);
    let (its, itc, itu) = (service.clone(), conn.clone(), user.clone());
    let call = tokio::spawn(async move { its.run(&itc, &itu, &left).await });
    until_running("SLEEP(600)", 1).await;
    call.abort();
    until_running("SLEEP(600)", 0).await;
    let count = query("SELECT COUNT(*) FROM shopdb.otto_rows WHERE id = -1");
    let rows = driver.run(&cfg(), &count).await.unwrap().rows;
    assert_eq!(rows, [[json!(0)]]);
    service.run(&conn, &user, &write(38)).await.unwrap();
    let rows = driver.run(&cfg(), &count).await.unwrap().rows;
    assert_eq!(rows, [[json!(2)]], "76 seconds, longer than the old 60");

    // A server that takes three seconds to answer a connection.
    let slow = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = slow.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        loop {
            let (mut near, _) = slow.accept().await.unwrap();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                let far = tokio::net::TcpStream::connect(("127.0.0.1", cfg().port)).await;
                let _ = tokio::io::copy_bidirectional(&mut near, &mut far.unwrap()).await;
            });
        }
    });
    let (service, conn, user) = crate::mcp_query::mysql_service(port).await;
    let late = endless("too_late");
    let call = tokio::spawn(async move { service.run_read_only(&conn, &user, &late).await });
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    call.abort();
    for _ in 0..12 {
        assert_eq!(running("too_late").await, 0);
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
    server.abort();
    let gone = query("DROP TABLE otto_rows");
    driver.run(&cfg(), &gone).await.unwrap();
}
