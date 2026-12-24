//! Router-level tests of the database HTTP handlers (C-730): requests go
//! through `http::api_router` over a real socket to a service whose Postgres
//! driver is a stub, so the handler logic itself runs — NDJSON export
//! progress, the no-clobber answer, finishing the file after the client went
//! away, and the query-status lifecycle — not only the policy snapshot.

use super::*;
use otto_core::auth::{AuthUser, BoxFuture, RoleChecker};
use otto_core::domain::{ConnectionKind, Environment, User, WorkspaceRole};
use serde_json::json;

struct NoSecrets;
impl SecretStore for NoSecrets {
    fn put(&self, _: &str, _: &str) -> Result<()> {
        Ok(())
    }
    fn get(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn delete(&self, _: &str) -> Result<()> {
        Ok(())
    }
}

/// Answers runs at once (a statement naming `slow` takes 1 s); an export to a path takes `EXPORT_MS` and then writes
/// `id\n1\n`, so a test can act while it is still running. Keeps the timeout of
/// its last run. A tracked statement naming `hang` never answers, one naming
/// `down` finds no server, and one naming `lost` hangs on a connection that is
/// gone the first time.
#[derive(Default)]
struct Stub {
    timeout: std::sync::Mutex<Option<u64>>,
    runs: std::sync::atomic::AtomicUsize,
    probes: std::sync::atomic::AtomicUsize,
    cancelled: std::sync::Mutex<Vec<String>>,
}
const EXPORT_MS: u64 = 1500;

#[async_trait::async_trait]
impl Driver for Stub {
    fn engine(&self) -> Engine {
        Engine::Postgres
    }
    fn capabilities(&self) -> Capabilities {
        crate::drivers::postgres::PostgresDriver::default().capabilities()
    }
    async fn test(&self, _: &ResolvedConfig) -> Result<TestResult> {
        unreachable!()
    }
    async fn schema_root(&self, _: &ResolvedConfig) -> Result<Vec<SchemaNode>> {
        unreachable!()
    }
    async fn schema_graph_bulk(
        &self,
        _: &ResolvedConfig,
        schema: &str,
        _: usize,
    ) -> Result<Option<crate::types::SchemaGraph>> {
        Ok(Some(crate::types::SchemaGraph {
            schema: schema.into(),
            tables: vec![crate::types::GraphTable {
                id: format!("db:{schema}/table:orders"),
                schema: schema.into(),
                name: "orders".into(),
                kind: crate::types::NodeKind::Table,
                columns: vec![],
            }],
            edges: vec![],
            relationships: true,
            truncated: false,
        }))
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
        unreachable!()
    }
    async fn run(&self, _: &ResolvedConfig, req: &QueryRequest) -> Result<QueryResult> {
        *self.timeout.lock().unwrap() = req.timeout_ms;
        if req.statement.contains("slow") {
            tokio::time::sleep(Duration::from_millis(1000)).await;
        }
        let mut result = QueryResult::empty();
        if req.statement.contains("customers") {
            result.columns = vec![crate::types::Column::typed("name", "text")];
            result.rows = vec![vec![json!("Dana Example")]];
            result.stats.row_count = 1;
        }
        Ok(result)
    }
    async fn run_tracked(
        &self,
        cfg: &ResolvedConfig,
        req: &QueryRequest,
        token: &CancelToken,
    ) -> Result<QueryResult> {
        let run = self.runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        token.set(crate::types::QueryHandle::PostgresBackendPid(7));
        let named = |word: &str| req.statement.contains(word);
        if named("hang") || (named("lost") && run == 0) {
            std::future::pending::<()>().await;
        }
        if named("down") {
            return Err(crate::types::upstream(
                "error communicating with database: Connection refused",
            ));
        }
        self.run(cfg, req).await
    }
    async fn cancel(&self, _: &ResolvedConfig, handle: &crate::types::QueryHandle) -> Result<()> {
        self.cancelled.lock().unwrap().push(format!("{handle:?}"));
        Ok(())
    }
    async fn probe(
        &self,
        _: &ResolvedConfig,
        _: &crate::types::QueryHandle,
    ) -> Option<crate::driver::Probe> {
        let asked = self
            .probes
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Some(crate::driver::Probe {
            server: "a".into(),
            running: asked == 0,
        })
    }
    async fn completion(
        &self,
        _: &ResolvedConfig,
        _: &CompletionContext,
    ) -> Result<CompletionResponse> {
        unreachable!()
    }
    async fn export_to_path(
        &self,
        _: &ResolvedConfig,
        _: &str,
        _: Option<&str>,
        _: crate::export::ExportFormat,
        _: Option<usize>,
        dest: &std::path::Path,
    ) -> Result<crate::export::ExportCounts> {
        tokio::time::sleep(Duration::from_millis(EXPORT_MS)).await;
        tokio::fs::write(dest, "id\n1\n").await.unwrap();
        Ok(crate::export::ExportCounts { rows: 1, bytes: 5 })
    }
}

struct AllowAll;
impl RoleChecker for AllowAll {
    fn check<'a>(&'a self, _: &'a User, _: &'a Id, _: WorkspaceRole) -> BoxFuture<'a, Result<()>> {
        Box::pin(async { Ok(()) })
    }
}

struct Ctx {
    db: Arc<DbViewerService>,
    roles: Arc<dyn RoleChecker>,
    /// The caller is a fact collector.
    bounded: bool,
    told: std::sync::Mutex<Vec<crate::http::McpDbEvent>>,
}
impl crate::http::DbViewerCtx for Ctx {
    fn db(&self) -> &Arc<DbViewerService> {
        &self.db
    }
    fn roles(&self) -> &Arc<dyn RoleChecker> {
        &self.roles
    }
    fn bounded_reads<'a>(
        &'a self,
        _: Option<&'a otto_core::auth::AuthContext>,
    ) -> BoxFuture<'a, Result<bool>> {
        Box::pin(async { Ok(self.bounded) })
    }
    fn on_mcp_activity<'a>(
        &'a self,
        _: Option<&'a otto_core::auth::AuthContext>,
        _: &'a otto_core::domain::Connection,
        ev: crate::http::McpDbEvent,
    ) -> BoxFuture<'a, ()> {
        self.told.lock().unwrap().push(ev);
        Box::pin(async {})
    }
}

/// Serves the router on a loopback port as a root user (global connection,
/// Legacy policy) and returns the base URL of the connection's routes.
async fn serve() -> String {
    serve_to(false).await.0
}

async fn serve_to(bounded: bool) -> (String, Arc<Ctx>, Arc<Stub>) {
    serve_as(bounded, false).await
}

/// `agent`: the caller is an agent's session, not a person.
async fn serve_as(bounded: bool, agent: bool) -> (String, Arc<Ctx>, Arc<Stub>) {
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    otto_state::migrator().run(&pool).await.unwrap();
    let user = otto_state::UsersRepo::new(pool.clone())
        .create("http", "", "Http", true)
        .await
        .unwrap();
    let conns = ConnectionsRepo::new(pool.clone());
    let conn = conns
        .create(otto_state::NewConnection {
            workspace_id: None,
            name: "pg".into(),
            kind: ConnectionKind::Postgres,
            params: json!({"host":"127.0.0.1","port":1}),
            secret_ref: None,
            first_command: None,
            section_id: None,
            environment: Environment::Dev,
            read_only: false,
            created_by: user.id.clone(),
        })
        .await
        .unwrap();
    sqlx::query("DELETE FROM resource_access_policies WHERE resource_id = ?")
        .bind(&conn.id)
        .execute(&pool)
        .await
        .unwrap();
    let mut service = DbViewerService::new(conns, Arc::new(NoSecrets), DbExplorerRepo::new(pool));
    let stub = Arc::new(Stub::default());
    service
        .registry
        .set_for_test(Engine::Postgres, stub.clone());
    let ctx = Arc::new(Ctx {
        db: Arc::new(service),
        roles: Arc::new(AllowAll),
        bounded,
        told: Default::default(),
    });
    let mut app = crate::http::api_router(ctx.clone());
    if agent {
        app = app.layer(axum::Extension(otto_core::auth::AuthContext {
            managed_session_id: Some("s1".into()),
            ..otto_core::auth::AuthContext::automation(&user, "test")
        }));
    }
    let app = app.layer(axum::Extension(AuthUser(user)));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let base = format!("http://{addr}/connections/{}/db", conn.id);
    (base, ctx, stub)
}

fn lines(body: &str) -> Vec<Value> {
    body.lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[tokio::test]
async fn export_to_path_streams_progress_then_done() {
    let base = serve().await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("out.csv");
    let body = reqwest::Client::new()
        .post(format!("{base}/export-to-path"))
        .json(&json!({"statement": "SELECT 1", "format": "csv", "local_path": dest}))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let lines = lines(&body);
    let (done, progress) = lines.split_last().unwrap();
    assert!(
        !progress.is_empty() && progress.iter().all(|l| l["bytes"].is_u64()),
        "{body}"
    );
    assert_eq!(done["done"], json!(true), "{body}");
    assert_eq!(done["rows"], json!(1));
    assert_eq!(done["local_path"], json!(dest.to_string_lossy()));
    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "id\n1\n");
}

#[tokio::test]
async fn export_to_path_without_overwrite_keeps_an_existing_file() {
    let base = serve().await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("out.csv");
    std::fs::write(&dest, "mine").unwrap();
    let body = reqwest::Client::new()
        .post(format!("{base}/export-to-path"))
        .json(&json!({"statement": "SELECT 1", "format": "csv", "local_path": dest, "overwrite": false}))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let lines = lines(&body);
    assert_eq!(lines.len(), 1, "{body}");
    assert!(
        lines[0]["error"]
            .as_str()
            .unwrap()
            .starts_with("file_exists:"),
        "{body}"
    );
    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "mine");
}

#[tokio::test]
async fn export_to_path_finishes_the_file_after_the_client_goes_away() {
    let base = serve().await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("out.csv");
    let response = reqwest::Client::new()
        .post(format!("{base}/export-to-path"))
        .json(&json!({"statement": "SELECT 1", "format": "csv", "local_path": dest}))
        .send()
        .await
        .unwrap();
    drop(response); // the browser tab closed before the export finished
    for _ in 0..50 {
        if std::fs::read_to_string(&dest).is_ok_and(|s| s == "id\n1\n") {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the export was abandoned when the client disconnected");
}

/// C-612: the whole schema in one call; an unknown connection is a 404.
#[tokio::test]
async fn schema_context_returns_markdown_for_one_connection() {
    let base = serve().await;
    let body: Value = reqwest::get(format!("{base}/schema-context?node=db:public"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        body["markdown"].as_str().unwrap().contains("orders"),
        "{body}"
    );
    let root = base.split("/connections/").next().unwrap();
    let gone = reqwest::get(format!("{root}/connections/nope/db/schema-context"))
        .await
        .unwrap();
    assert_eq!(gone.status(), reqwest::StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn query_status_follows_a_run_the_client_left() {
    let base = serve().await;
    let client = reqwest::Client::new();
    // The tab navigates away 100 ms into a 1 s run: the run goes on and
    // its outcome is parked for the client to collect.
    let left = client
        .post(format!("{base}/query"))
        .timeout(Duration::from_millis(100))
        .json(&json!({"statement": "SELECT slow", "query_id": "q1"}))
        .send()
        .await;
    assert!(left.is_err());
    let status = |id: &'static str| {
        let client = client.clone();
        let url = format!("{base}/query-status");
        async move {
            client
                .post(url)
                .json(&json!({ "query_id": id }))
                .send()
                .await
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        }
    };
    let running = status("q1").await;
    assert_eq!(running["status"], json!("running"), "{running}");
    let mut done = running;
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        done = status("q1").await;
        if done["status"] != json!("running") {
            break;
        }
    }
    assert_eq!(done["status"], json!("done"), "{done}");
    let unknown = status("nope").await;
    assert_eq!(unknown["status"], json!("unknown"), "{unknown}");
}

/// A fact collector's queries are checked where every path to them ends, and
/// what they return is not shown to whoever watches the database.
#[tokio::test]
async fn a_collectors_query_is_checked_and_not_shown() {
    let others = json!({"statement": "SELECT query FROM pg_stat_activity"});
    let every = json!({"statement": "SELECT name FROM customers"});
    for bounded in [true, false] {
        let (base, ctx, stub) = serve_to(bounded).await;
        let ask = |body: &Value| {
            let request = reqwest::Client::new().post(format!("{base}/mcp-query"));
            request.json(body).send()
        };
        let answer = ask(&others).await.unwrap();
        assert_eq!(answer.status() == 403, bounded);
        let said = answer.text().await.unwrap();
        assert_eq!(said.contains("fact collector"), bounded, "{said}");

        let answer: Value = ask(&every).await.unwrap().json().await.unwrap();
        assert_eq!(answer["rows"][0][0], "Dana Example", "{answer}");
        // No limit, for any agent.
        assert_eq!(*stub.timeout.lock().unwrap(), Some(0));
        let told = ctx.told.lock().unwrap();
        let end = told.last().unwrap();
        assert_eq!((end.status, end.row_count), ("finished", Some(1)));
        assert_eq!(end.rows_preview.is_empty(), bounded);
    }
}

fn ask(base: &str, statement: &str) -> reqwest::RequestBuilder {
    let request = reqwest::Client::new().post(format!("{base}/mcp-query"));
    request.json(&json!({"statement": statement}))
}

/// Also one that an agent gave a limit of its own: Otto keeps that limit, so
/// after the call is gone nobody would.
#[tokio::test]
async fn an_agents_query_with_a_limit_is_ended_on_the_server_too() {
    for (agent, ended) in [(true, 2), (false, 0)] {
        let (base, _, stub) = serve_as(false, agent).await;
        let request = reqwest::Client::new().post(format!("{base}/query"));
        let body = json!({"statement": "SELECT hang", "timeout_ms": 600_000});
        let call = tokio::spawn(request.json(&body).send());
        while stub.runs.load(std::sync::atomic::Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        call.abort();
        tokio::time::sleep(Duration::from_millis(2_000)).await;
        assert_eq!(
            stub.cancelled.lock().unwrap().len(),
            ended,
            "agent: {agent}"
        );
    }
}

/// The agent was stopped, or its call was: the query ends on the server too.
#[tokio::test]
async fn a_query_nobody_waits_for_is_ended_on_the_server() {
    let (base, ctx, stub) = serve_to(false).await;
    let call = tokio::spawn(ask(&base, "SELECT hang").send());
    while stub.runs.load(std::sync::atomic::Ordering::SeqCst) == 0 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(stub.cancelled.lock().unwrap().is_empty());
    call.abort();
    for _ in 0..300 {
        if !stub.cancelled.lock().unwrap().is_empty() && ctx.told.lock().unwrap().len() > 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(stub.cancelled.lock().unwrap()[0], "PostgresBackendPid(7)");
    let told = ctx.told.lock().unwrap();
    assert!(told
        .last()
        .unwrap()
        .error
        .as_ref()
        .unwrap()
        .contains("stopped"));
    assert_eq!(stub.runs.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_lost_connection_is_opened_again() {
    let (base, _, stub) = serve_to(true).await;
    // The server knows nothing of the query any more, and no answer came.
    let answer: Value = (ask(&base, "SELECT lost FROM customers")
        .send()
        .await
        .unwrap())
    .json()
    .await
    .unwrap();
    assert_eq!(answer["rows"][0][0], "Dana Example", "{answer}");
    assert_eq!(stub.runs.load(std::sync::atomic::Ordering::SeqCst), 2);

    let (base, _, stub) = serve_to(true).await;
    let answer = ask(&base, "SELECT down").send().await.unwrap();
    assert!(!answer.status().is_success());
    let said = answer.text().await.unwrap();
    assert!(said.contains("could not connect"), "{said}");
    assert_eq!(stub.runs.load(std::sync::atomic::Ordering::SeqCst), 4);
}
