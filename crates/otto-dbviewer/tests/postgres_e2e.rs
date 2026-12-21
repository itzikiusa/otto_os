//! End-to-end tests for the PostgreSQL driver against a live server.
//!
//! Requires the dev Postgres (docker `postgres:17` on 127.0.0.1:15432, user
//! otto / pass ottopw, database `shopdb` seeded from
//! dev/dbviewer/seed/postgres/01_schema.sql). Each test is `#[ignore]` by default
//! and additionally guarded by `OTTO_DBV_E2E`. Run with:
//!   OTTO_DBV_E2E=1 cargo test -p otto-dbviewer --test postgres_e2e -- --ignored --nocapture

#[path = "postgres_e2e/workspace.rs"]
mod workspace;
use otto_dbviewer::driver::Driver;
use otto_dbviewer::drivers::postgres::PostgresDriver;
use otto_dbviewer::types::{
    CancelToken, CompletionContext, CompletionKind, Engine, NodePath, QueryHandle, QueryRequest,
    ResolvedConfig, TlsConfig,
};
use serde_json::json;
use std::{sync::Arc, time::Duration};

fn cfg() -> ResolvedConfig {
    ResolvedConfig {
        lifecycle: None,
        engine: Engine::Postgres,
        host: "127.0.0.1".into(),
        port: 15432,
        user: Some("otto".into()),
        password: Some("ottopw".into()),
        database: Some("shopdb".into()),
        tls: TlsConfig::default(),
        params: json!({}),
    }
}

fn query(stmt: &str) -> QueryRequest {
    QueryRequest {
        statement: stmt.into(),
        max_rows: None,
        ..Default::default()
    }
}

fn gated() -> bool {
    std::env::var("OTTO_DBV_E2E").is_err()
}

#[tokio::test]
#[ignore]
async fn postgres_connect() {
    if gated() {
        return;
    }
    let d = PostgresDriver::default();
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

/// schema_root → the database's schemas (public present); expand public → the
/// Tables folder → orders; expand orders → columns include customer_id.
#[tokio::test]
#[ignore]
async fn postgres_schema_tree() {
    if gated() {
        return;
    }
    let d = PostgresDriver::default();
    let cfg = cfg();

    let roots = d.schema_root(&cfg).await.expect("schema_root");
    assert!(
        roots.iter().any(|n| n.label == "public"),
        "schema_root should contain 'public'; got: {:?}",
        roots.iter().map(|n| &n.label).collect::<Vec<_>>()
    );
    // public first (public before reporting).
    assert_eq!(roots.first().map(|n| n.label.as_str()), Some("public"));

    let public = NodePath::parse("db:public");
    let folders = d
        .schema_children(&cfg, &public, None)
        .await
        .expect("schema_children(db:public)");
    let tables_folder = folders
        .iter()
        .find(|n| n.label == "Tables")
        .expect("a Tables folder");
    // Functions folder shown because the seed has customer_order_count.
    assert!(
        folders.iter().any(|n| n.label == "Functions"),
        "expected a Functions folder; got: {:?}",
        folders.iter().map(|n| &n.label).collect::<Vec<_>>()
    );

    let tables = d
        .schema_children(&cfg, &NodePath::parse(&tables_folder.id), None)
        .await
        .expect("schema_children(folder:tables)");
    assert!(
        tables.iter().any(|n| n.label == "orders"),
        "Tables should include 'orders'; got: {:?}",
        tables.iter().map(|n| &n.label).collect::<Vec<_>>()
    );

    let orders_path = NodePath::parse("db:public/table:orders");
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

/// C-102: with continue_on_error a batch runs past a failed statement.
#[tokio::test]
#[ignore]
async fn postgres_continue_on_error_runs_past_a_failed_statement() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    let mut req = query("SELECT 1 AS a; SELECT * FROM otto_no_such_table_c102; SELECT 3 AS c");
    req.continue_on_error = true;
    let r = PostgresDriver::default().run(&cfg(), &req).await.unwrap();
    assert_eq!(r.more_results.len(), 2, "{r:?}");
    assert!(r.more_results[0].errored);
    assert_eq!(r.more_results[1].rows[0][0], json!(3));
    req.continue_on_error = false;
    let stopped = PostgresDriver::default().run(&cfg(), &req).await.unwrap();
    assert_eq!(stopped.more_results.len(), 1, "the default still stops");
}

/// C-275: identity and generated columns name themselves in `extra`.
#[tokio::test]
#[ignore]
async fn postgres_identity_and_generated_columns_carry_extra() {
    if gated() {
        return;
    }
    let d = PostgresDriver::default();
    d.run(&cfg(), &query("DROP TABLE IF EXISTS otto_c275; CREATE TABLE otto_c275(id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY, n int, twice int GENERATED ALWAYS AS (n * 2) STORED)"))
        .await
        .unwrap();
    let detail = d
        .object_detail(&cfg(), &NodePath::parse("db:public/table:otto_c275"))
        .await
        .expect("object_detail(otto_c275)");
    let extra = |name: &str| {
        detail
            .columns
            .iter()
            .find(|c| c.name == name)
            .and_then(|c| c.extra.clone())
    };
    assert_eq!(extra("id").as_deref(), Some("IDENTITY ALWAYS"));
    assert_eq!(extra("n"), None);
    assert_eq!(extra("twice").as_deref(), Some("STORED GENERATED"));
    d.run(&cfg(), &query("DROP TABLE otto_c275")).await.unwrap();
}

/// object_detail of orders: customer_id column, PK id, FK → customers, and a DDL
/// synthesized from the catalog (contains the FK constraint text).
#[tokio::test]
#[ignore]
async fn postgres_object_detail() {
    if gated() {
        return;
    }
    let d = PostgresDriver::default();
    let detail = d
        .object_detail(&cfg(), &NodePath::parse("db:public/table:orders"))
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
        "orders should have an FK referencing 'customers'; got: {:?}",
        detail
            .foreign_keys
            .iter()
            .map(|fk| (&fk.name, &fk.ref_table))
            .collect::<Vec<_>>()
    );
    let ddl = detail.ddl.expect("orders DDL");
    assert!(
        ddl.contains("CREATE TABLE") && ddl.contains("customer_id"),
        "DDL should be a synthesized CREATE TABLE; got: {ddl}"
    );
}

/// run a SELECT against customers; first row email is ada@example.com.
#[tokio::test]
#[ignore]
async fn postgres_run_select() {
    if gated() {
        return;
    }
    let d = PostgresDriver::default();
    let res = d
        .run(
            &cfg(),
            &query("SELECT id, email FROM customers ORDER BY id"),
        )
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

/// A true multi-statement batch returns TWO results (first on top, second in
/// more_results), each with its statement preview.
#[tokio::test]
#[ignore]
async fn postgres_run_multi_statement_batch() {
    if gated() {
        return;
    }
    let d = PostgresDriver::default();
    let res = d
        .run(&cfg(), &query("SELECT 1 AS a; SELECT 2 AS b"))
        .await
        .expect("run(batch)");
    assert_eq!(res.rows[0][0].as_i64(), Some(1), "first result = SELECT 1");
    assert_eq!(res.statement.as_deref(), Some("SELECT 1 AS a"));
    assert_eq!(res.more_results.len(), 1, "one trailing result");
    assert_eq!(res.more_results[0].rows[0][0].as_i64(), Some(2));
    assert_eq!(
        res.more_results[0].statement.as_deref(),
        Some("SELECT 2 AS b")
    );
}

/// After `FROM`, completion offers the tables ranked above keywords; in a WHERE
/// the in-scope table's columns come back index-first (PK > UNIQUE > INDEX > plain).
#[tokio::test]
#[ignore]
async fn postgres_completion_index_first() {
    if gated() {
        return;
    }
    let d = PostgresDriver::default();
    let cfg = cfg();

    let from_ctx = CompletionContext {
        database: Some("public".into()),
        prefix: "SELECT * FROM ".into(),
        suffix: String::new(),
        node: None,
    };
    let comp = d
        .completion(&cfg, &from_ctx)
        .await
        .expect("completion(FROM)");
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

    let where_ctx = CompletionContext {
        database: Some("public".into()),
        prefix: "SELECT * FROM customers WHERE ".into(),
        suffix: String::new(),
        node: None,
    };
    let comp = d
        .completion(&cfg, &where_ctx)
        .await
        .expect("completion(WHERE)");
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

/// EXPLAIN (FORMAT JSON) returns a plan row (smoke test for the plan path).
#[tokio::test]
#[ignore]
async fn postgres_explain_format_json() {
    if gated() {
        return;
    }
    let d = PostgresDriver::default();
    let res = d
        .run(
            &cfg(),
            &query("EXPLAIN (FORMAT JSON) SELECT * FROM customers"),
        )
        .await
        .expect("run(EXPLAIN FORMAT JSON)");
    assert!(!res.rows.is_empty(), "EXPLAIN should return a plan row");
}

/// The session time zone is applied on connect via `SET TIME ZONE`.
#[tokio::test]
#[ignore]
async fn postgres_timezone() {
    if gated() {
        return;
    }
    let d = PostgresDriver::default();
    let mut tz_cfg = cfg();
    tz_cfg.params = json!({ "timezone": "America/New_York" });
    let res = d
        .run(&tz_cfg, &query("SELECT current_setting('TimeZone')"))
        .await
        .expect("run(current_setting TimeZone)");
    assert_eq!(
        res.rows[0][0].as_str(),
        Some("America/New_York"),
        "session TimeZone should be America/New_York; got: {:?}",
        res.rows[0][0]
    );
}

/// A running query can be cancelled server-side via `pg_cancel_backend(pid)` on a
/// separate connection: a `SELECT pg_sleep(5)` is cancelled once its backend pid
/// is captured, and returns an error promptly (well under the 5s sleep).
#[tokio::test]
#[ignore]
async fn postgres_cancel() {
    if gated() {
        return;
    }
    let d = Arc::new(PostgresDriver::default());
    let token = CancelToken::new();

    let run_d = d.clone();
    let run_token = token.clone();
    let run = tokio::spawn(async move {
        run_d
            .run_tracked(&cfg(), &query("SELECT pg_sleep(5)"), &run_token)
            .await
    });

    // Wait for the backend pid to be captured (it's set right after acquire).
    let mut handle = None;
    for _ in 0..60 {
        if let Some(h) = token.handle() {
            handle = Some(h);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let handle = handle.expect("backend pid should be captured");
    d.cancel(&cfg(), &handle)
        .await
        .expect("cancel should be Ok");

    let res = tokio::time::timeout(Duration::from_secs(4), run)
        .await
        .expect("run finished well before the 5s sleep")
        .expect("join");
    assert!(res.is_err(), "a cancelled query should return an error");
}

/// EXPLAIN (FORMAT JSON) on a full-scan SELECT yields a plan whose tree carries
/// a sequential-scan warning.
#[tokio::test]
#[ignore]
async fn postgres_query_plan_flags_seq_scan() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    fn has_seq_scan_warning(n: &otto_dbviewer::types::PlanNode) -> bool {
        n.warnings.iter().any(|w| w.contains("sequential scan"))
            || n.children.iter().any(has_seq_scan_warning)
    }
    let d = PostgresDriver::default();
    let plan = d
        .query_plan(&cfg(), "SELECT * FROM customers", Some("public"))
        .await
        .expect("query_plan");
    assert_eq!(plan.engine, "postgres");
    assert!(
        has_seq_scan_warning(&plan.root),
        "expected a Seq Scan warning; root: {:?}",
        plan.root
    );
}

/// SQL import path for Postgres: build **double-quoted** batched INSERTs from a
/// parsed CSV and run them, then verify the row count and drop the scratch table.
#[tokio::test]
#[ignore]
async fn postgres_import_inserts_rows() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    let d = PostgresDriver::default();
    let cfg = cfg();
    d.run(&cfg, &query("DROP TABLE IF EXISTS e2e_import_scratch"))
        .await
        .ok();
    d.run(
        &cfg,
        &query("CREATE TABLE e2e_import_scratch (id INT, name TEXT)"),
    )
    .await
    .expect("create scratch table");

    let parsed = otto_dbviewer::parse_rows(
        otto_dbviewer::ImportFormat::Csv,
        b"id,name\n1,Ada\n2,Grace\n3,Linus\n",
    )
    .expect("parse csv");
    let stmts = otto_dbviewer::build_insert_statements(
        "e2e_import_scratch",
        &parsed.columns,
        &parsed.rows,
        2,
        otto_dbviewer::SqlFlavor::Postgres,
    );
    assert_eq!(stmts.len(), 2, "3 rows, batch 2 → 2 INSERT statements");
    for s in &stmts {
        d.run(&cfg, &query(s)).await.expect("insert batch");
    }

    let res = d
        .run(&cfg, &query("SELECT COUNT(*) AS c FROM e2e_import_scratch"))
        .await
        .expect("count");
    let count = res.rows[0][0]
        .as_i64()
        .or_else(|| res.rows[0][0].as_str().and_then(|s| s.parse().ok()));
    assert_eq!(count, Some(3), "3 rows imported; got {:?}", res.rows[0][0]);

    d.run(&cfg, &query("DROP TABLE e2e_import_scratch"))
        .await
        .ok();
}

/// DB2-01: an auto-limited read that hits the row cap keeps its pooled
/// session — the next Run reuses the SAME backend instead of reconnecting.
///
/// sqlx returns a released session to the pool on a SPAWNED task, after a
/// ping round trip. A Run fired the instant the previous one returned can
/// find the idle queue empty and open a second connection, so comparing the
/// pid of back-to-back Runs is racy (it failed CI even though nothing was
/// closed). Each truncated read's own backend pid is read from its cancel
/// token instead, with a settle between Runs (a user's next page is never
/// sub-millisecond): a kept session is reused, and stays alive server-side.
#[tokio::test]
#[ignore]
async fn postgres_truncated_read_keeps_its_session() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }

    let d = PostgresDriver::default();
    let cfg = cfg();
    let mut pids = std::collections::BTreeSet::new();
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
            Some(QueryHandle::PostgresBackendPid(pid)) => pids.insert(pid),
            other => panic!("the read must record its backend pid; got {other:?}"),
        };
        // Let the released session finish its return (or, if it were closed,
        // its close) before the next Run acquires.
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    assert_eq!(
        pids.len(),
        1,
        "a truncated, server-bounded read must not close its pooled session \
         (each Run reused the previous backend); backends seen: {pids:?}"
    );
    let pid = *pids.first().unwrap();
    let alive = d
        .run(
            &cfg,
            &query(&format!(
                "SELECT COUNT(*) AS c FROM pg_stat_activity WHERE pid = {pid}"
            )),
        )
        .await
        .expect("pg_stat_activity");
    let alive_n = alive.rows[0][0]
        .as_i64()
        .or_else(|| alive.rows[0][0].as_str().and_then(|s| s.parse().ok()));
    assert_eq!(
        alive_n,
        Some(1),
        "backend {pid} must still be connected; got {:?}",
        alive.rows[0][0]
    );
}

/// The observable counter establishes SERVER-side bounding, not merely a
/// truncated display. The backend id also pins same-session batch execution.
#[tokio::test]
#[ignore = "requires an isolated SQL fixture (OTTO_DBV_E2E)"]
async fn postgres_batch_bounds_select_on_the_same_session() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    let d = PostgresDriver::default();
    let result = d.run(&cfg(), &QueryRequest {
        statement: "CREATE TEMP SEQUENCE otto_preview_seen; SELECT nextval('otto_preview_seen') AS n, pg_backend_pid() AS backend FROM generate_series(1,10000); SELECT currval('otto_preview_seen') AS seen, pg_backend_pid() AS backend".into(),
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
async fn postgres_batch_preserves_explicit_limit_forms() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    let driver = PostgresDriver::default();
    for clause in [
        "LIMIT ALL",
        "LIMIT (2)",
        "LIMIT\n2",
        "FETCH FIRST 2 ROWS ONLY",
    ] {
        let result = driver.run(&cfg(), &QueryRequest {
            statement: format!("SELECT pg_backend_pid() AS backend FROM generate_series(1,10) {clause}; SELECT pg_backend_pid() AS backend"),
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

/// Processes panel: the listing runs in read-only execution (as the panel's
/// `read_only: true` request does), shows another session's running statement
/// with its pid, and `pg_cancel_backend(pid)` stops it.
#[tokio::test]
#[ignore]
async fn postgres_process_list_and_cancel() {
    if gated() {
        return;
    }
    use otto_dbviewer::service::process_list::POSTGRES_ACTIVITY;
    let d = Arc::new(PostgresDriver::default());
    let marker = format!("otto_process_list_{}", std::process::id());
    let sleeper = format!("SELECT pg_sleep(5), '{marker}'");
    let run_d = d.clone();
    let run_sql = sleeper.clone();
    let run = tokio::spawn(async move { run_d.run(&cfg(), &query(&run_sql)).await });

    let mut ro = cfg();
    ro.params = json!({ "__read_only_execution": true });
    let mut pid = None;
    for _ in 0..60 {
        let res = d
            .run(&ro, &query(POSTGRES_ACTIVITY))
            .await
            .expect("listing");
        let names: Vec<&str> = res.columns.iter().map(|c| c.name.as_str()).collect();
        let (p, q) = (
            names.iter().position(|n| *n == "pid").expect("pid column"),
            names
                .iter()
                .position(|n| *n == "query")
                .expect("query column"),
        );
        for col in ["usename", "state", "wait_event", "seconds", "client_addr"] {
            assert!(names.contains(&col), "{col} in {names:?}");
        }
        pid = res
            .rows
            .iter()
            .find(|r| r[q].as_str().is_some_and(|s| s.contains(&marker)))
            .and_then(|r| r[p].as_i64());
        if pid.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let pid = pid.expect("the sleeping session is listed");
    let res = d
        .run(&cfg(), &query(&format!("SELECT pg_cancel_backend({pid})")))
        .await
        .expect("cancel");
    assert_eq!(res.rows[0][0], json!(true));
    let slept = tokio::time::timeout(Duration::from_secs(4), run)
        .await
        .expect("cancelled well before the 5s sleep")
        .expect("join");
    assert!(slept.is_err(), "a cancelled statement returns an error");
}

/// NUMERIC keeps its scale and NaN; floats keep NaN/Infinity; BIT is bits.
#[tokio::test]
#[ignore]
async fn postgres_numeric_float_and_bit_render_as_postgres_prints_them() {
    if gated() {
        return;
    }
    let d = PostgresDriver::default();
    let res = d
        .run(
            &cfg(),
            &query(
                "SELECT 1.10::numeric(5,2), 1e-7::numeric, 'NaN'::numeric, \
                 'NaN'::float8, '-Infinity'::float8, B'10101'",
            ),
        )
        .await
        .expect("run");
    assert_eq!(
        res.rows[0],
        vec![
            json!("1.10"),
            json!("0.0000001"),
            json!("NaN"),
            json!("NaN"),
            json!("-Infinity"),
            json!("10101"),
        ]
    );
}

#[derive(Clone, Default)]
struct BigExportBuffer(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
impl std::io::Write for BigExportBuffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Streaming exports must carry a 2 MiB cell whole (the interactive grid clips
/// at `MAX_CELL_CHARS`; an export that did the same reported success on
/// truncated data).
#[tokio::test]
#[ignore = "requires an isolated SQL fixture (OTTO_DBV_E2E)"]
async fn postgres_streaming_export_does_not_truncate_2_mib_cells() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    use otto_dbviewer::export::ExportFormat;
    let driver = PostgresDriver::default();
    let buffer = BigExportBuffer::default();
    driver
        .export_to_writer(
            &cfg(),
            "SELECT repeat('a', 2097152) AS big_text, decode(repeat('ab', 2097152), 'hex') AS big_blob",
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

/// Every type reads as the server prints it (C-028) — 'infinity' timestamps
/// no longer panic the decoder (C-024) — and timestamptz follows the session
/// zone; bytea stays base64, numbers and booleans keep their JSON type.
#[tokio::test]
#[ignore]
async fn postgres_types_render_as_the_server_prints_them() {
    if gated() {
        return;
    }
    let d = PostgresDriver::default();
    let res = d
        .run(
            &cfg(),
            &query(
                "SELECT 'infinity'::timestamptz, '-infinity'::timestamp, 'infinity'::date, \
                 16384::oid, 'pg_class'::regclass, int4range(1,5), ARRAY[1.5,2.25]::numeric[], \
                 '12:00+02'::timetz, point(1,2), decode('abcd','hex'), 7::int8, true",
            ),
        )
        .await
        .expect("run");
    assert_eq!(
        res.rows[0],
        vec![
            json!("infinity"),
            json!("-infinity"),
            json!("infinity"),
            json!("16384"),
            json!("pg_class"),
            json!("[1,5)"),
            json!("{1.5,2.25}"),
            json!("12:00:00+02"),
            json!("(1,2)"),
            json!("q80="),
            json!(7),
            json!(true),
        ]
    );
    let mut ny = cfg();
    ny.params = json!({ "timezone": "America/New_York" });
    let res = d
        .run(&ny, &query("SELECT '2024-01-15 12:00:00+00'::timestamptz"))
        .await
        .expect("run");
    assert_eq!(res.rows[0][0], json!("2024-01-15 07:00:00-05"));
}

/// RETURNING / parenthesised SELECT rows come back with the affected count
/// instead of only "N row(s) affected" (C-027).
#[tokio::test]
#[ignore]
async fn postgres_returning_rows_reach_the_grid() {
    if gated() {
        return;
    }
    let d = PostgresDriver::default();
    let res = d
        .run(
            &cfg(),
            &query(
                "CREATE TEMP TABLE otto_ret (id int, name text); \
                 INSERT INTO otto_ret VALUES (1, 'a') RETURNING id, name",
            ),
        )
        .await
        .expect("run");
    let ins = &res.more_results[0];
    assert_eq!(ins.columns.len(), 2);
    assert_eq!(ins.rows, vec![vec![json!(1), json!("a")]]);
    assert_eq!(ins.rows_affected, Some(1));
    let res = d
        .run(&cfg(), &query("(SELECT 1) UNION (SELECT 2) ORDER BY 1"))
        .await
        .expect("run");
    assert_eq!(res.rows, vec![vec![json!(1)], vec![json!(2)]]);
}

/// A schema-scoped tab still resolves objects in `public` (C-026).
#[tokio::test]
#[ignore]
async fn postgres_schema_scope_keeps_public_on_the_path() {
    if gated() {
        return;
    }
    let d = PostgresDriver::default();
    let scoped = |stmt: &str| QueryRequest {
        node: Some("db:reporting".into()),
        ..query(stmt)
    };
    let res = d
        .run(&cfg(), &scoped("SHOW search_path"))
        .await
        .expect("run");
    let path = res.rows[0][0].as_str().unwrap().to_string();
    assert!(
        path.starts_with("reporting") || path.starts_with("\"reporting\""),
        "{path}"
    );
    assert!(path.contains("public"), "{path}");
    d.run(&cfg(), &scoped("SELECT count(*) FROM customers"))
        .await
        .expect("a public table resolves from a schema-scoped tab");
}

/// A run that fails on its tab timeout leaves no statement_timeout on the
/// pooled session for the next export (C-097).
#[tokio::test]
#[ignore]
async fn postgres_failed_timed_run_clears_its_timeout() {
    if gated() {
        return;
    }
    let d = PostgresDriver::default();
    let timed = QueryRequest {
        timeout_ms: Some(200),
        ..query("SELECT pg_sleep(2)")
    };
    assert!(d.run(&cfg(), &timed).await.is_err());
    tokio::time::sleep(Duration::from_millis(100)).await;
    d.export_to_writer(
        &cfg(),
        "SELECT pg_sleep(0.6)",
        None,
        otto_dbviewer::export::ExportFormat::CsvWithNames,
        None,
        otto_dbviewer::export::ExportWriter::Direct(Box::new(std::io::sink())),
    )
    .await
    .expect("the export runs without the earlier tab timeout");
}

/// A lone write honours the tab timeout; a schema change is never cut by it
/// (C-091).
#[tokio::test]
#[ignore]
async fn postgres_tab_timeout_bounds_writes_not_schema_changes() {
    if gated() {
        return;
    }
    let d = PostgresDriver::default();
    let timed = |s: &str| QueryRequest {
        timeout_ms: Some(300),
        ..query(s)
    };
    let started = std::time::Instant::now();
    let err = d
        .run(&cfg(), &timed("DO $$ BEGIN PERFORM pg_sleep(5); END $$"))
        .await
        .expect_err("the write is cut at the tab timeout");
    assert!(started.elapsed() < Duration::from_secs(2), "{err}");
    assert!(err.to_string().contains("statement timeout"), "{err}");
    d.run(&cfg(), &query("DROP TABLE IF EXISTS c091_slow_ddl"))
        .await
        .unwrap();
    d.run(
        &cfg(),
        &timed("CREATE TABLE c091_slow_ddl AS SELECT 1 AS s FROM pg_sleep(1)"),
    )
    .await
    .expect("a schema change runs past the tab timeout");
    d.run(&cfg(), &query("DROP TABLE c091_slow_ddl"))
        .await
        .unwrap();
}

/// A qualified search (`schema.name`) filters by both parts and searches
/// past a schema scope that names another schema (C-315).
#[tokio::test]
#[ignore]
async fn postgres_search_accepts_qualified_names() {
    if gated() {
        return;
    }
    let req = otto_dbviewer::types::ObjectSearchReq {
        q: "reporting.daily".into(),
        schema: Some("public".into()),
        scope: "schema".into(),
        ..Default::default()
    };
    let res = PostgresDriver::default()
        .search_objects(&cfg(), &req)
        .await
        .expect("search");
    let hits: Vec<_> = res
        .hits
        .iter()
        .map(|h| (h.schema.as_str(), h.name.as_str()))
        .collect();
    assert_eq!(hits, vec![("reporting", "daily_sales")]);
}

/// Search results come by relevance: names that start with the term, the
/// shortest first, so an exact match leads and survives the cap (C-316).
#[tokio::test]
#[ignore]
async fn postgres_search_ranks_by_relevance() {
    if gated() {
        return;
    }
    let d = PostgresDriver::default();
    let names = ["xc316", "c316_archive", "c316s", "c316"];
    for n in names {
        d.run(&cfg(), &query(&format!("DROP TABLE IF EXISTS {n}")))
            .await
            .unwrap();
        d.run(&cfg(), &query(&format!("CREATE TABLE {n} (id int)")))
            .await
            .unwrap();
    }
    let req = otto_dbviewer::types::ObjectSearchReq {
        q: "c316".into(),
        schema: Some("public".into()),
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

/// Type zoo (C-714): every cell Otto renders equals what the server prints
/// for the value cast to text, except the listed deliberate differences (char padding, which a text cast trims; JSON parsed; bytea as base64).
#[tokio::test]
#[ignore]
async fn postgres_type_zoo_matches_server_text() {
    if gated() {
        return;
    }
    let exprs = [
        "1::smallint",
        "2147483647::int",
        "9223372036854775807::bigint",
        "12345678901234567890.123456789::numeric",
        "1.5::real",
        "1e300::float8",
        "'NaN'::float8",
        "true",
        "'x'::char(3)",
        "'abc'::varchar",
        "'t'::text",
        "'2026-12-09'::date",
        "'23:59:58.5'::time",
        "'12:00+02'::timetz",
        "'2026-12-09 01:02:03.456'::timestamp",
        "'2026-12-09 01:02:03+00'::timestamptz",
        "'1 year 2 mons 3 days 04:05:06'::interval",
        "'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11'::uuid",
        "'{\"a\": 1}'::json",
        "'{\"a\": 1}'::jsonb",
        "'192.168.0.1/24'::inet",
        "'10.0.0.0/8'::cidr",
        "'08:00:2b:01:02:03'::macaddr",
        "B'101'::bit(3)",
        "B'1'::varbit",
        "12.34::money",
        "ARRAY[1,2,3]",
        "ARRAY['a','b']",
        "'[1,5)'::int4range",
        "'(1,2)'::point",
        "'a fat cat'::tsvector",
        "'\\xdeadbeef'::bytea",
        "NULL::int",
    ];
    // Deliberate differences: (expression, what Otto shows).
    let allowed: &[(&str, &str)] = &[
        ("'x'::char(3)", "x  "),
        ("'{\"a\": 1}'::json", "{\"a\":1}"),
        ("'{\"a\": 1}'::jsonb", "{\"a\":1}"),
        ("'\\xdeadbeef'::bytea", "3q2+7w=="),
    ];
    let d = PostgresDriver::default();
    let mut diffs = Vec::new();
    for e in exprs {
        let res = d
            .run(
                &cfg(),
                &query(&format!("SELECT ({e}) AS v, ({e})::text AS t")),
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
