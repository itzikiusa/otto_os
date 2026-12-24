//! Service tests over a real (in-memory) state DB and a stub driver: every
//! statement goes through `DbViewerService::run_with`, so these exercise the
//! import's failing-row probe, row counts, Postgres sequences, cancel, and
//! which runs land in history.

use super::multirun::tests::{fixture, Fx};
use super::*;
use crate::import::ImportFormat;
use crate::types::{Capabilities, CompletionResponse, ObjectDetail, SchemaNode};
use otto_core::domain::{ConnectionKind, Environment};
use serde_json::json;

/// Fails an INSERT that carries `'x'` (a multi-row one with the engine's
/// message, a `BEGIN; …` probe with an errored entry at that row); parks one
/// that carries `slow`; answers the Postgres sequence probes.
struct Stub {
    engine: Engine,
    ran: std::sync::Mutex<Vec<String>>,
    sql_mode: &'static str,
}

fn rows(data: Vec<Vec<Value>>) -> QueryResult {
    QueryResult {
        columns: vec![crate::types::Column::new("v")],
        rows: data,
        ..QueryResult::empty()
    }
}

fn affected(n: u64) -> QueryResult {
    QueryResult {
        rows_affected: Some(n),
        ..QueryResult::empty()
    }
}

#[async_trait::async_trait]
impl Driver for Stub {
    fn engine(&self) -> Engine {
        self.engine
    }
    fn capabilities(&self) -> Capabilities {
        unreachable!()
    }
    async fn test(&self, _: &ResolvedConfig) -> Result<TestResult> {
        unreachable!()
    }
    async fn schema_root(&self, _: &ResolvedConfig) -> Result<Vec<SchemaNode>> {
        unreachable!()
    }
    async fn schema_children(
        &self,
        _: &ResolvedConfig,
        _: &NodePath,
        _: Option<&str>,
    ) -> Result<Vec<SchemaNode>> {
        unreachable!()
    }
    async fn object_detail(&self, _: &ResolvedConfig, _: &NodePath) -> Result<ObjectDetail> {
        self.ran.lock().unwrap().push("object_detail".into());
        Ok(ObjectDetail {
            name: "orders".into(),
            kind: crate::types::NodeKind::Table,
            columns: vec![],
            primary_key: vec![],
            indexes: vec![],
            foreign_keys: vec![],
            ddl: None,
            row_count: None,
            extra: Value::Null,
        })
    }
    async fn run(&self, _: &ResolvedConfig, req: &QueryRequest) -> Result<QueryResult> {
        let s = req.statement.clone();
        if s.contains("system.") {
            return Ok(rows(vec![]));
        }
        self.ran.lock().unwrap().push(s.clone());
        if s.starts_with("BEGIN;") {
            let mut results = vec![QueryResult::empty()];
            for stmt in s.split(";\n").skip(1) {
                if stmt.contains("'x'") {
                    results.push(crate::types::errored_batch_entry(
                        crate::types::statement_preview(stmt),
                        "Incorrect integer value: 'x' for column 'v'",
                    ));
                    break;
                }
                results.push(affected(1));
            }
            return Ok(crate::types::fold_batch_results(results));
        }
        if s.starts_with("SHOW TABLE STATUS") {
            return Ok(QueryResult {
                columns: vec![
                    crate::types::Column::new("Name"),
                    crate::types::Column::new("Engine"),
                ],
                rows: vec![vec![json!("t"), json!("InnoDB")]],
                ..QueryResult::empty()
            });
        }
        if s.contains("big_cells") {
            return Ok(QueryResult {
                columns: vec![
                    crate::types::Column::new("a"),
                    crate::types::Column::new("b"),
                ],
                rows: vec![
                    vec![json!("é".repeat(100_000)), json!("twenty chars exactly")],
                    vec![json!({"k": "v".repeat(600)}), json!({"k": 1})],
                ],
                ..QueryResult::empty()
            });
        }
        if s.contains("@@SESSION.sql_mode") {
            return Ok(rows(vec![vec![json!(self.sql_mode), json!(1_048_576)]]));
        }
        // Table `g`: `total` is generated, Postgres `id` is GENERATED ALWAYS.
        if s.contains("to_regclass('\"g\"')") {
            return Ok(rows(vec![
                vec![json!("id"), json!(false), json!(true)],
                vec![json!("total"), json!(true), json!(false)],
            ]));
        }
        if s.contains("table_name = 'g'") {
            return Ok(rows(vec![
                vec![json!("id"), json!(0), json!(0)],
                vec![json!("total"), json!(1), json!(0)],
            ]));
        }
        if s.contains("information_schema.columns") {
            return Ok(rows(vec![vec![json!("id")]]));
        }
        if s.contains("setval") {
            return Ok(rows(vec![vec![json!(11)]]));
        }
        if s.contains("slow") {
            std::future::pending::<()>().await;
        }
        if s.contains("lost") {
            return Err(Error::Upstream(
                "error communicating with database: broken pipe".into(),
            ));
        }
        if s.contains("'x'") {
            return Err(Error::Upstream(
                "Incorrect integer value: 'x' for column 'v'".into(),
            ));
        }
        let n = s.matches("), (").count() as u64 + 1;
        Ok(match self.engine {
            Engine::Clickhouse => QueryResult::empty(),
            _ => affected(n),
        })
    }
    async fn run_tracked(
        &self,
        cfg: &ResolvedConfig,
        req: &QueryRequest,
        token: &CancelToken,
    ) -> Result<QueryResult> {
        token.set(QueryHandle::MysqlConnId(1));
        self.run(cfg, req).await
    }
    async fn cancel(&self, _: &ResolvedConfig, _: &QueryHandle) -> Result<()> {
        self.ran.lock().unwrap().push("cancel".into());
        Ok(())
    }
    async fn completion(
        &self,
        _: &ResolvedConfig,
        _: &CompletionContext,
    ) -> Result<CompletionResponse> {
        unreachable!()
    }
}

/// `id,v` CSV with `n` data rows; row `special` (1-based) gets `value`.
fn csv(n: usize, special: Option<(usize, &str)>) -> Vec<u8> {
    let mut out = String::from("id,v\n");
    for i in 1..=n {
        let v = match special {
            Some((row, value)) if row == i => value,
            _ => "a",
        };
        out.push_str(&format!("{i},{v}\n"));
    }
    out.into_bytes()
}

async fn setup(engine: Engine, kind: ConnectionKind) -> (Fx, Arc<Stub>, Id) {
    setup_mode(engine, kind, "").await
}

async fn setup_mode(
    engine: Engine,
    kind: ConnectionKind,
    sql_mode: &'static str,
) -> (Fx, Arc<Stub>, Id) {
    let mut fx = fixture().await;
    let stub = Arc::new(Stub {
        engine,
        ran: std::sync::Mutex::new(Vec::new()),
        sql_mode,
    });
    fx.svc.registry.set_for_test(engine, stub.clone());
    let conn = fx.conn("db", kind, Environment::Dev).await;
    (fx, stub, conn)
}

/// C-407: a failed batch names the file row (header counted) and the rows of
/// earlier batches stay counted; the probe runs in a rolled-back transaction.
#[tokio::test]
async fn failed_batch_names_the_failing_file_row() {
    let (fx, stub, conn) = setup(Engine::Mysql, ConnectionKind::Mysql).await;
    let err = fx
        .svc
        .import_bytes(
            &conn,
            &fx.user,
            Engine::Mysql,
            csv(1200, Some((777, "x"))),
            ImportFormat::Csv,
            "t",
            None,
            500,
            false,
            &Default::default(),
            None,
            None,
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("file row 778: Incorrect integer value"),
        "{err}"
    );
    let probe = stub
        .ran
        .lock()
        .unwrap()
        .iter()
        .find(|s| s.starts_with("BEGIN;"))
        .cloned()
        .unwrap();
    assert!(probe.ends_with("ROLLBACK;"));
    let history = fx.svc.list_history(&conn, 10).await.unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].statement, "import 500 row(s) in 1 batch(es) → t");
}

/// C-424: ClickHouse reports no affected count, so the batch length counts.
#[tokio::test]
async fn clickhouse_import_counts_rows_without_an_affected_count() {
    let (fx, stub, conn) = setup(Engine::Clickhouse, ConnectionKind::Clickhouse).await;
    let counts = fx
        .svc
        .import_bytes(
            &conn,
            &fx.user,
            Engine::Clickhouse,
            csv(3, None),
            ImportFormat::Csv,
            "t",
            None,
            2,
            false,
            &Default::default(),
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!((counts.rows, counts.batches), (3, 2));
    assert!(!stub
        .ran
        .lock()
        .unwrap()
        .iter()
        .any(|s| s.contains("setval")));
}

/// C-408: a Postgres import moves the serial column's sequence past the ids.
#[tokio::test]
async fn postgres_import_moves_serial_sequences_past_imported_ids() {
    let (fx, stub, conn) = setup(Engine::Postgres, ConnectionKind::Postgres).await;
    fx.svc
        .import_bytes(
            &conn,
            &fx.user,
            Engine::Postgres,
            csv(10, None),
            ImportFormat::Csv,
            "t",
            None,
            500,
            false,
            &Default::default(),
            None,
            None,
        )
        .await
        .unwrap();
    let ran = stub.ran.lock().unwrap().clone();
    assert!(
        ran.iter().any(|s| s.contains("column_name IN ('id', 'v')")),
        "{ran:?}"
    );
    assert!(ran.contains(&"SELECT setval(pg_get_serial_sequence('\"t\"', 'id'), GREATEST(COALESCE(MAX(\"id\")::bigint, 0), 1), MAX(\"id\") IS NOT NULL) FROM \"t\"".to_string()), "{ran:?}");
    let history = fx.svc.list_history(&conn, 10).await.unwrap();
    assert_eq!(
        history[0].statement,
        "import 10 row(s) in 1 batch(es) → t; id sequence now at 11"
    );
}

#[tokio::test]
async fn cancel_stops_a_stalled_import_body_before_the_first_batch() {
    let (fx, stub, conn) = setup(Engine::Mysql, ConnectionKind::Mysql).await;
    let token = tokio_util::sync::CancellationToken::new();
    let signal = token.clone();
    let body = futures_util::stream::poll_fn(move |_| {
        signal.cancel();
        std::task::Poll::Pending
    });
    let opts = crate::import::ImportOptions::default();
    let upload = fx.svc.import_upload(
        &conn,
        &fx.user,
        ImportFormat::Csv,
        "t",
        None,
        500,
        false,
        &opts,
        None,
        body,
        Some(token),
    );
    let res = tokio::time::timeout(Duration::from_secs(5), upload)
        .await
        .expect("stalled upload stopped");
    assert!(res.unwrap_err().to_string().contains("canceled"));
    assert!(stub.ran.lock().unwrap().is_empty());
}

/// C-422: a canceled upload stops at the batch boundary and still records
/// how many rows landed.
#[tokio::test]
async fn canceled_upload_keeps_its_count_in_history() {
    let (fx, stub, conn) = setup(Engine::Mysql, ConnectionKind::Mysql).await;
    let token = tokio_util::sync::CancellationToken::new();
    let opts = crate::import::ImportOptions::default();
    let body = futures_util::stream::iter([Ok::<_, std::io::Error>(bytes::Bytes::from(csv(
        1000,
        Some((501, "slow")),
    )))]);
    let upload = fx.svc.import_upload(
        &conn,
        &fx.user,
        ImportFormat::Csv,
        "t",
        None,
        500,
        false,
        &opts,
        None,
        body,
        Some(token.clone()),
    );
    let cancel = async {
        while !stub.ran.lock().unwrap().iter().any(|s| s.contains("slow")) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        token.cancel();
    };
    let (res, ()) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(upload, cancel)
    })
    .await
    .expect("the upload honours its cancel token");
    assert!(res.unwrap_err().to_string().contains("canceled"));
    let history = fx.svc.list_history(&conn, 10).await.unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].statement, "import 500 row(s) in 1 batch(es) → t");
    assert!(history[0]
        .error
        .as_deref()
        .unwrap_or("")
        .contains("canceled"));
}

/// Import `body` as CSV into `table` with `opts`, reporting progress.
async fn import_with(
    fx: &Fx,
    conn: &Id,
    engine: Engine,
    body: &[u8],
    table: &str,
    opts: crate::import::ImportOptions,
) -> (Result<ImportCounts>, Vec<(u64, u64)>) {
    let seen = std::sync::Mutex::new(Vec::new());
    let report = |c: &ImportCounts| seen.lock().unwrap().push((c.rows, c.batches));
    let res = fx
        .svc
        .import_bytes(
            conn,
            &fx.user,
            engine,
            body.to_vec(),
            ImportFormat::Csv,
            table,
            None,
            2,
            false,
            &opts,
            Some(&report),
            None,
        )
        .await;
    (res, seen.into_inner().unwrap())
}

fn inserts(stub: &Stub) -> Vec<String> {
    stub.ran
        .lock()
        .unwrap()
        .iter()
        .filter(|s| s.starts_with("INSERT"))
        .cloned()
        .collect()
}

/// C-404: under NO_BACKSLASH_ESCAPES a backslash is written once.
#[tokio::test]
async fn mysql_import_follows_no_backslash_escapes() {
    for (mode, expect) in [
        ("STRICT_TRANS_TABLES,NO_BACKSLASH_ESCAPES", "'a\\b'"),
        ("STRICT_TRANS_TABLES", "'a\\\\b'"),
    ] {
        let (fx, stub, conn) = setup_mode(Engine::Mysql, ConnectionKind::Mysql, mode).await;
        let (res, _) = import_with(
            &fx,
            &conn,
            Engine::Mysql,
            b"id,v\n1,a\\b\n",
            "t",
            Default::default(),
        )
        .await;
        res.unwrap();
        let ins = inserts(&stub);
        assert!(
            ins[0].ends_with(&format!("VALUES ('1', {expect})")),
            "{mode}: {ins:?}"
        );
    }
}

/// C-406: a batch closes before it passes 90 % of max_allowed_packet (1 MiB
/// here), and a row that alone is larger fails with its row number.
#[tokio::test]
async fn mysql_import_batches_stay_under_max_allowed_packet() {
    let (fx, stub, conn) = setup(Engine::Mysql, ConnectionKind::Mysql).await;
    let wide = "w".repeat(600_000);
    let body = format!("id,v\n1,{wide}\n2,{wide}\n3,{wide}\n");
    let (res, _) = import_with(
        &fx,
        &conn,
        Engine::Mysql,
        body.as_bytes(),
        "t",
        Default::default(),
    )
    .await;
    assert_eq!(res.unwrap().rows, 3);
    let ins = inserts(&stub);
    assert_eq!(ins.len(), 3, "one row per statement");
    assert!(ins.iter().all(|s| s.len() <= 1_048_576 / 10 * 9));

    let huge = "h".repeat(1_000_000);
    let body = format!("id,v\n1,a\n2,{huge}\n");
    let (res, _) = import_with(
        &fx,
        &conn,
        Engine::Mysql,
        body.as_bytes(),
        "t",
        Default::default(),
    )
    .await;
    let err = res.unwrap_err().to_string();
    assert!(
        err.contains("file row 3 is larger than the server's max_allowed_packet"),
        "{err}"
    );
}

/// C-414: progress after each batch, with the running totals.
#[tokio::test]
async fn import_reports_progress_per_batch() {
    let (fx, _stub, conn) = setup(Engine::Mysql, ConnectionKind::Mysql).await;
    let (res, seen) = import_with(
        &fx,
        &conn,
        Engine::Mysql,
        &csv(3, None),
        "t",
        Default::default(),
    )
    .await;
    assert_eq!(res.unwrap().rows, 3);
    assert_eq!(seen, vec![(2, 1), (3, 2)]);
}

/// C-412 + C-416: a mapping renames and skips file columns; Skip writes the
/// engine's no-op on duplicate keys, and is refused where it cannot apply.
#[tokio::test]
async fn import_maps_columns_and_skips_existing_rows() {
    let (fx, stub, conn) = setup(Engine::Mysql, ConnectionKind::Mysql).await;
    let opts = crate::import::ImportOptions {
        columns: Some(vec![Some("id".into()), None, Some("name".into())]),
        on_conflict: crate::import::OnConflict::Skip,
    };
    let (res, _) = import_with(
        &fx,
        &conn,
        Engine::Mysql,
        b"ID,junk,Full\n1,x,Ada\n",
        "t",
        opts,
    )
    .await;
    res.unwrap();
    assert_eq!(
        inserts(&stub),
        vec!["INSERT INTO `t` (`id`, `name`) VALUES ('1', 'Ada') ON DUPLICATE KEY UPDATE `id` = `id`"]
    );
    let (fx, _stub, conn) = setup(Engine::Clickhouse, ConnectionKind::Clickhouse).await;
    let opts = crate::import::ImportOptions {
        on_conflict: crate::import::OnConflict::Skip,
        ..Default::default()
    };
    let (res, _) = import_with(&fx, &conn, Engine::Clickhouse, &csv(1, None), "t", opts).await;
    assert!(res
        .unwrap_err()
        .to_string()
        .contains("MySQL and PostgreSQL only"));
}

/// C-428: generated columns are left out and named; a GENERATED ALWAYS
/// identity column gets OVERRIDING SYSTEM VALUE on Postgres.
#[tokio::test]
async fn import_leaves_out_generated_columns() {
    let (fx, stub, conn) = setup(Engine::Postgres, ConnectionKind::Postgres).await;
    let (res, _) = import_with(
        &fx,
        &conn,
        Engine::Postgres,
        b"id,total,v\n1,9,a\n",
        "g",
        Default::default(),
    )
    .await;
    assert_eq!(res.unwrap().skipped_columns, vec!["total"]);
    assert_eq!(
        inserts(&stub),
        vec!["INSERT INTO \"g\" (\"id\", \"v\") OVERRIDING SYSTEM VALUE VALUES ('1', 'a')"]
    );
    let history = fx.svc.list_history(&conn, 10).await.unwrap();
    assert!(
        history[0]
            .statement
            .contains("skipped generated column(s) total"),
        "{}",
        history[0].statement
    );
    let (fx, stub, conn) = setup(Engine::Mysql, ConnectionKind::Mysql).await;
    let (res, _) = import_with(
        &fx,
        &conn,
        Engine::Mysql,
        b"id,total\n1,9\n",
        "g",
        Default::default(),
    )
    .await;
    res.unwrap();
    assert_eq!(inserts(&stub), vec!["INSERT INTO `g` (`id`) VALUES ('1')"]);
}

/// C-405: the preview parses the file's start and lists the target columns.
#[tokio::test]
async fn import_preview_reads_rows_and_target_columns() {
    let (fx, stub, conn) = setup(Engine::Postgres, ConnectionKind::Postgres).await;
    let p = fx
        .svc
        .import_preview(
            &conn,
            &fx.user,
            ImportFormat::Csv,
            "g",
            None,
            b"id;v\n1;a\n",
        )
        .await
        .unwrap();
    assert_eq!(p.columns, vec!["id;v"]);
    assert_eq!(p.rows, vec![vec![json!("1;a")]]);
    let names: Vec<_> = p
        .target_columns
        .iter()
        .map(|c| (c.name.as_str(), c.generated))
        .collect();
    assert_eq!(names, vec![("id", false), ("total", true)]);
    assert!(inserts(&stub).is_empty(), "a preview writes nothing");
}

/// C-207: a widget refresh writes no history row.
#[tokio::test]
async fn widget_refreshes_write_no_history() {
    let (fx, _stub, conn) = setup(Engine::Mysql, ConnectionKind::Mysql).await;
    let ws = otto_core::new_id();
    sqlx::query("INSERT INTO workspaces (id, name, root_path, created_at) VALUES (?, 'w', '/tmp/w', '2026-01-01T00:00:00Z')")
        .bind(&ws)
        .execute(&fx.pool)
        .await
        .unwrap();
    let widget = fx
        .svc
        .repo
        .create_widget(otto_state::NewWidget {
            workspace_id: ws,
            dashboard_id: None,
            connection_id: conn.clone(),
            title: "n".into(),
            statement: "SELECT 1".into(),
            viz: "table".into(),
            mapping: json!({}),
            options: json!({}),
            created_by: fx.user.clone(),
        })
        .await
        .unwrap();
    for _ in 0..2 {
        fx.svc.run_widget(&widget.id, &fx.user).await.unwrap();
    }
    assert!(fx.svc.list_history(&conn, 10).await.unwrap().is_empty());
}

/// C-608: an agent's read clips each long cell and says how long it was.
#[tokio::test]
async fn agent_reads_clip_long_cells() {
    let (fx, _stub, conn) = setup(Engine::Mysql, ConnectionKind::Mysql).await;
    let req = QueryRequest {
        statement: "SELECT * FROM big_cells".into(),
        ..QueryRequest::default()
    };
    let res = fx.svc.run_read_only(&conn, &fx.user, &req).await.unwrap();
    let text = res.rows[0][0].as_str().unwrap();
    assert_eq!(
        text,
        format!("{}… [100000 chars total]", "é".repeat(MCP_CELL_CHARS))
    );
    assert_eq!(res.rows[0][1], json!("twenty chars exactly"));
    assert!(res.rows[1][0]
        .as_str()
        .unwrap()
        .ends_with("… [608 chars total]"));
    assert_eq!(res.rows[1][1], json!({"k": 1}));
    // C-096: the agent's run is marked in history.
    let history = fx.svc.list_history(&conn, 10).await.unwrap();
    assert_eq!(history[0].origin.as_deref(), Some("agent"));
}

/// C-090: the restart warning counts a running query.
#[tokio::test]
async fn restart_impact_counts_running_queries() {
    let (fx, stub, conn) = setup(Engine::Mysql, ConnectionKind::Mysql).await;
    let count = |kind: &str| {
        fx.svc
            .restart_impact()
            .into_iter()
            .find(|i| i.kind == kind)
            .map(|i| i.count)
    };
    assert_eq!(count("db_queries"), Some(0));
    assert_eq!(count("db_multi_runs"), Some(0));
    let req = QueryRequest {
        statement: "SELECT slow".into(),
        query_id: Some("q1".into()),
        ..QueryRequest::default()
    };
    let run = fx.svc.run(&conn, &fx.user, &req);
    let check = async {
        while !stub.ran.lock().unwrap().iter().any(|s| s.contains("slow")) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(count("db_queries"), Some(1));
    };
    tokio::select! {
        _ = run => panic!("the parked run finished"),
        () = check => {}
    }
}

/// C-324: DDL run outside the editor (here: an agent-style run) drops the
/// cached object detail; a plain read does not.
#[tokio::test]
async fn ddl_runs_drop_cached_metadata() {
    let (fx, stub, conn) = setup(Engine::Mysql, ConnectionKind::Mysql).await;
    let path = "db:shop/table:orders";
    let detail_reads = || {
        stub.ran
            .lock()
            .unwrap()
            .iter()
            .filter(|s| *s == "object_detail")
            .count()
    };
    let run = |sql: &str| QueryRequest {
        statement: sql.into(),
        ..QueryRequest::default()
    };
    fx.svc
        .object_detail(&conn, &fx.user, path, false)
        .await
        .unwrap();
    fx.svc.run(&conn, &fx.user, &run("SELECT 1")).await.unwrap();
    fx.svc
        .object_detail(&conn, &fx.user, path, false)
        .await
        .unwrap();
    assert_eq!(detail_reads(), 1, "a read keeps the cache");
    fx.svc
        .run(
            &conn,
            &fx.user,
            &run("SELECT 1; ALTER TABLE orders ADD c INT"),
        )
        .await
        .unwrap();
    fx.svc
        .object_detail(&conn, &fx.user, path, false)
        .await
        .unwrap();
    assert_eq!(detail_reads(), 2, "DDL drops the cache");
}

/// A reviewed database change and a statement run by hand tell open pages the
/// same thing, once each; a plain read says nothing about the schema.
#[tokio::test]
async fn a_reviewed_change_sends_the_same_schema_change_as_a_run() {
    use otto_state::database_changes::{
        ChangeInput, ChangeTarget, DatabaseChangesRepo, TargetSnapshot,
    };
    let (fx, stub, conn) = setup(Engine::Mysql, ConnectionKind::Mysql).await;
    let told = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = told.clone();
    fx.svc.on_change(move |change| {
        if let DbChange::Schema { .. } = change {
            sink.lock().unwrap().push(change);
        }
    });
    let expected = DbChange::Schema {
        connection_id: conn.clone(),
        workspace_id: None,
    };
    let run = |sql: &str| QueryRequest {
        statement: sql.into(),
        ..QueryRequest::default()
    };
    fx.svc.run(&conn, &fx.user, &run("SELECT 1")).await.unwrap();
    assert!(told.lock().unwrap().is_empty());
    fx.svc
        .run(&conn, &fx.user, &run("CREATE TABLE shop.by_hand (id INT)"))
        .await
        .unwrap();
    assert_eq!(
        told.lock().unwrap().drain(..).collect::<Vec<_>>(),
        std::slice::from_ref(&expected)
    );

    let author = otto_state::UsersRepo::new(fx.pool.clone())
        .create("author", "", "Author", false)
        .await
        .unwrap()
        .id;
    let target = ChangeTarget {
        connection_id: conn.clone(),
        node: "shop".into(),
    };
    let policy = otto_state::resource_access::ResourceAccessRepo::new(fx.pool.clone())
        .get_policy(otto_core::access::ResourceKind::Connection, &conn)
        .await
        .unwrap();
    let snapshots = vec![TargetSnapshot {
        target: target.clone(),
        environment: "dev".into(),
        policy_revision: policy.revision,
        connection_fingerprint: fx
            .svc
            .change_target_fingerprint(&conn, &fx.user, Some("shop"))
            .await
            .unwrap(),
    }];
    let repo = DatabaseChangesRepo::new(fx.pool.clone());
    let script = "CREATE TABLE shop.reviewed (id INT)";
    let input = ChangeInput {
        title: "Add a table".into(),
        description: String::new(),
        script: script.into(),
        targets: vec![target],
    };
    let change = repo.create(&input, &author, &author).await.unwrap();
    let change = repo
        .validate(&change, &fx.user, &snapshots, &author, &author)
        .await
        .unwrap();
    let change = repo
        .transition(&change, "awaiting_review", &author, &author, "")
        .await
        .unwrap();
    let change = repo
        .transition(&change, "approved", &fx.user, &fx.user, "ok")
        .await
        .unwrap();
    let attempts = repo
        .claim(&change, &snapshots, &fx.user, &fx.user)
        .await
        .unwrap();
    repo.start_attempt(&attempts[0].id).await.unwrap();
    fx.svc
        .execute_approved_change(&change.id, &attempts[0].id, &fx.user)
        .await
        .unwrap();
    assert!(stub.ran.lock().unwrap().iter().any(|s| s == script));
    assert_eq!(*told.lock().unwrap(), [expected]);
}

/// A write of an agent has no limit. Once nobody waits for it, it ends on the
/// server; when its answer is lost it is never sent again.
#[tokio::test]
async fn an_agents_write_ends_with_its_caller_and_is_never_repeated() {
    let (fx, stub, conn) = setup(Engine::Mysql, ConnectionKind::Mysql).await;
    let req = |statement: &str, limit: Option<u64>| QueryRequest {
        timeout_ms: limit,
        ..serde_json::from_value(json!({"statement": statement})).unwrap()
    };
    let slow = "UPDATE t SET v = 'slow'";
    for (limit, cancelled) in [(None, 0), (Some(0), 2)] {
        stub.ran.lock().unwrap().clear();
        let (svc, conn, user) = (fx.svc.clone(), conn.clone(), fx.user.clone());
        let req = req(slow, limit);
        let call = tokio::spawn(async move { svc.run(&conn, &user, &req).await });
        while !stub.ran.lock().unwrap().iter().any(|s| s == slow) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        call.abort();
        tokio::time::sleep(Duration::from_millis(1_500)).await;
        let ran = stub.ran.lock().unwrap().clone();
        let cancels = ran.iter().filter(|s| *s == "cancel").count();
        assert_eq!(cancels, cancelled, "{limit:?}");
    }

    stub.ran.lock().unwrap().clear();
    let lost = req("UPDATE t SET v = 'lost'", Some(0));
    let error = fx.svc.run(&conn, &fx.user, &lost).await.unwrap_err();
    assert!(
        error.to_string().contains("nobody knows whether"),
        "{error}"
    );
    let ran = stub.ran.lock().unwrap().clone();
    assert_eq!(ran.iter().filter(|s| s.contains("lost")).count(), 1);
}
