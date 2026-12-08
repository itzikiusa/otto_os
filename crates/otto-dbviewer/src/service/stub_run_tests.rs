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
        if s.contains("information_schema.columns") {
            return Ok(rows(vec![vec![json!("id")]]));
        }
        if s.contains("setval") {
            return Ok(rows(vec![vec![json!(11)]]));
        }
        if s.contains("slow") {
            std::future::pending::<()>().await;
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
    let mut fx = fixture().await;
    let stub = Arc::new(Stub {
        engine,
        ran: std::sync::Mutex::new(Vec::new()),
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

/// C-422: a canceled upload stops at the batch boundary and still records
/// how many rows landed.
#[tokio::test]
async fn canceled_upload_keeps_its_count_in_history() {
    let (fx, stub, conn) = setup(Engine::Mysql, ConnectionKind::Mysql).await;
    let token = tokio_util::sync::CancellationToken::new();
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
