//! Changes the daemon makes itself (no single HTTP write stands for them)
//! reach open pages: a governed call's audit row, a server's health, a query's
//! history row, a schema change, a connection test. And the reads a page that
//! lost its socket catches up from. Real router and `/ws/events`; databases
//! are a closed local port, so every statement fails fast — the history row and
//! the schema cue are sent for a failed statement too (it may have run in part).

use std::time::Duration;

use otto_core::domain::{Capability, Feature, User, WorkspaceRole};
use otto_core::event::Event;
use otto_server::ServerCtx;
use serde_json::{json, Value};

use super::live_resources::{drain, drain_of, subscribe, subscribe_to, Socket};

struct Daemon {
    _temp: tempfile::TempDir,
    ctx: ServerCtx,
    base: String,
    addr: std::net::SocketAddr,
    http: reqwest::Client,
    root: User,
    member: User,
    root_tok: String,
    member_tok: String,
    outsider_tok: String,
    ws: String,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Daemon {
    /// Root, a Viewer of the workspace and a user outside it.
    async fn start() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let pool = otto_state::open(&temp.path().join("otto.db"))
            .await
            .unwrap();
        let ctx = ServerCtx::for_tests(&pool, temp.path()).await;
        let users = otto_state::UsersRepo::new(pool.clone());
        let root = users.create("root", "unused", "Root", true).await.unwrap();
        let member = users
            .create("member", "unused", "Member", false)
            .await
            .unwrap();
        let outsider = users
            .create("outsider", "unused", "Outsider", false)
            .await
            .unwrap();
        let ws = ctx
            .workspaces
            .create("Shared", temp.path().to_str().unwrap(), &root.id)
            .await
            .unwrap();
        ctx.workspaces
            .set_member(&ws.id, &member.id, WorkspaceRole::Viewer)
            .await
            .unwrap();
        let auth = otto_rbac::AuthRepo::new(pool.clone());
        let root_tok = auth.issue(&root.id).await.unwrap();
        let member_tok = auth.issue(&member.id).await.unwrap();
        let outsider_tok = auth.issue(&outsider.id).await.unwrap();
        let (api, extra) = otto_server::modules::module_routers(&ctx);
        let app = otto_server::build_router(ctx.clone(), api, extra);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            _temp: temp,
            ctx,
            base: format!("http://{addr}/api/v1"),
            addr,
            http: reqwest::Client::new(),
            root,
            member,
            root_tok,
            member_tok,
            outsider_tok,
            ws: ws.id,
            server,
        }
    }

    async fn call(&self, tok: &str, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let mut req = self
            .http
            .request(method.parse().unwrap(), format!("{}{path}", self.base))
            .bearer_auth(tok);
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.unwrap();
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn root(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        self.call(&self.root_tok, method, path, body).await
    }

    /// Let the member's feature check pass, so a read reaches its handler.
    async fn grant_member(&self, feature: Feature) {
        otto_state::GrantsRepo::new(self.ctx.pool.clone())
            .set_grants(&self.member.id, &[(feature, Capability::View)])
            .await
            .unwrap();
    }

    /// A MySQL profile pointing at a local port nothing listens on.
    async fn dead_mysql(&self) -> String {
        let (status, conn) = self
            .root(
                "POST",
                &format!("/workspaces/{}/connections", self.ws),
                Some(json!({"name": "Dead", "kind": "mysql",
                    "params": {"host": "127.0.0.1", "port": 1, "user": "nobody", "database": "d"}})),
            )
            .await;
        assert_eq!(status, 200, "{conn}");
        conn["id"].as_str().unwrap().to_string()
    }

    async fn sockets(&self) -> (Socket, Socket, Socket) {
        (
            subscribe(self.addr, &self.root_tok).await,
            subscribe(self.addr, &self.member_tok).await,
            subscribe(self.addr, &self.outsider_tok).await,
        )
    }
}

/// `kind@workspace#id` per frame (`-` when absent) seen within ~1 s of quiet.
async fn seen(socket: &mut Socket) -> Vec<String> {
    drain(socket, Duration::from_millis(1100))
        .await
        .iter()
        .map(|e| {
            format!(
                "{}@{}#{}",
                e["kind"].as_str().unwrap(),
                e["workspace_id"].as_str().unwrap_or("-"),
                e["id"].as_str().unwrap_or("-"),
            )
        })
        .collect()
}

fn audit_row() -> otto_state::NewCallLog {
    otto_state::NewCallLog {
        workspace_id: None,
        server_id: None,
        server_name: Some("Otto".into()),
        tool: "otto_whoami".into(),
        direction: "outward".into(),
        caller_user_id: None,
        caller_kind: Some("agent".into()),
        args_redacted_json: "{}".into(),
        decision: "allowed".into(),
        decision_reason: None,
        risk_label: None,
        injection_risk: None,
        dry_run: false,
        ok: false,
        error: None,
        latency_ms: None,
        bytes: None,
        rows: None,
        approval_id: None,
        caller_session_id: None,
    }
}

#[tokio::test]
async fn a_governed_call_sends_one_id_less_audit_cue() {
    let d = Daemon::start().await;
    let (mut root, _member, mut outsider) = d.sockets().await;
    let log = d.ctx.mcp.call_log();
    // One call: its row before it runs, then its outcome.
    let id = log.insert(audit_row()).await.unwrap();
    log.finalize(&id, true, None, Some(3), Some(10), None)
        .await
        .unwrap();
    assert_eq!(seen(&mut root).await, ["mcp_audit@-#-"]);
    assert_eq!(seen(&mut outsider).await, ["mcp_audit@-#-"]);
}

#[tokio::test]
async fn a_health_flip_sends_one_server_cue_and_an_unchanged_probe_none() {
    let d = Daemon::start().await;
    let (status, server) = d
        .root(
            "POST",
            &format!("/workspaces/{}/mcp/servers", d.ws),
            Some(json!({"name": "probe", "transport": "stdio", "command": "/usr/bin/false"})),
        )
        .await;
    assert_eq!(status, 200, "{server}");
    let id = server["id"].as_str().unwrap().to_string();
    let (mut root, _member, _outsider) = d.sockets().await;
    let reg = d.ctx.mcp.registry();
    reg.set_health(&id, "unhealthy", Some(5), Some("refused"))
        .await
        .unwrap();
    assert_eq!(seen(&mut root).await, ["mcp_server@-#-"]);
    reg.set_health(&id, "unhealthy", Some(9), Some("refused"))
        .await
        .unwrap();
    assert!(seen(&mut root).await.is_empty(), "same status and error");
}

#[tokio::test]
async fn ottos_own_server_settings_reach_other_windows() {
    let d = Daemon::start().await;
    let (mut root, mut member, mut outsider) = d.sockets().await;
    let (status, body) = d
        .root(
            "PATCH",
            &format!("/workspaces/{}/mcp/session-attach", d.ws),
            Some(json!({"enabled": false})),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let (status, body) = d
        .root("PATCH", "/mcp/otto-server", Some(json!({"enabled": false})))
        .await;
    assert_eq!(status, 200, "{body}");
    let scoped = format!("mcp_otto_server@{}#-", d.ws);
    assert_eq!(
        seen(&mut root).await,
        [scoped.as_str(), "mcp_otto_server@-#-"]
    );
    assert_eq!(
        seen(&mut member).await,
        [scoped.as_str(), "mcp_otto_server@-#-"]
    );
    assert_eq!(seen(&mut outsider).await, ["mcp_otto_server@-#-"]);
}

#[tokio::test]
async fn a_query_sends_a_history_cue_and_ddl_a_schema_cue_to_its_workspace() {
    let d = Daemon::start().await;
    // What the app makes is shared by every workspace; older rows belong to one.
    let shared = d.dead_mysql().await;
    let conn = otto_state::ConnectionsRepo::new(d.ctx.pool.clone())
        .create(otto_state::NewConnection {
            workspace_id: Some(d.ws.clone()),
            name: "Dead".into(),
            kind: otto_core::domain::ConnectionKind::Mysql,
            params: json!({"host": "127.0.0.1", "port": 1, "user": "nobody", "database": "d"}),
            secret_ref: None,
            first_command: None,
            section_id: None,
            environment: otto_core::domain::Environment::Dev,
            read_only: false,
            created_by: d.root.id.clone(),
        })
        .await
        .unwrap()
        .id;
    let (mut root, mut member, mut outsider) = d.sockets().await;
    let run = |conn: &str, sql: &str| {
        let req = otto_dbviewer::QueryRequest {
            statement: sql.to_string(),
            ..Default::default()
        };
        let (db, conn, user) = (
            d.ctx.db_explorer.clone(),
            conn.to_string(),
            d.root.id.clone(),
        );
        async move { db.run(&conn, &user, &req).await }
    };
    let _ = run(&conn, "SELECT 1").await;
    assert_eq!(seen(&mut root).await, ["db_history@-#-"]);
    // The cue comes after the row: the read it causes has it.
    let (_, rows) = d
        .root("GET", &format!("/connections/{conn}/db/history"), None)
        .await;
    assert_eq!(rows.as_array().unwrap().len(), 1, "{rows}");
    assert_eq!(seen(&mut member).await, ["db_history@-#-"]);

    let _ = run(&conn, "CREATE TABLE live_t (id int)").await;
    let schema = format!("db_schema@{}#{conn}", d.ws);
    for socket in [&mut root, &mut member] {
        let mut got = seen(socket).await;
        got.sort();
        assert_eq!(got, ["db_history@-#-", schema.as_str()]);
    }
    let outsider_got = seen(&mut outsider).await;
    assert!(
        outsider_got.iter().all(|k| k == "db_history@-#-"),
        "{outsider_got:?}"
    );

    // Everyone may have a shared connection open: the cue names nothing.
    let _ = run(&shared, "DROP TABLE live_t").await;
    let mut got = seen(&mut outsider).await;
    got.sort();
    assert_eq!(got, ["db_history@-#-", "db_schema@-#-"]);
}

#[tokio::test]
async fn a_connection_test_is_shared_with_the_testers_other_windows_only() {
    let d = Daemon::start().await;
    d.grant_member(Feature::Connections).await;
    let conn = d.dead_mysql().await;
    let (mut root, mut member, _outsider) = d.sockets().await;
    let (status, res) = d
        .root("POST", &format!("/connections/{conn}/db/test"), None)
        .await;
    assert_eq!((status, &res["ok"]), (200, &json!(false)), "{res}");
    assert_eq!(
        seen(&mut root).await,
        [format!("connection_check@-#{conn}")]
    );
    assert!(seen(&mut member).await.is_empty(), "someone else's test");

    let (_, mine) = d.root("GET", "/connections/checks", None).await;
    assert_eq!(mine[0]["connection_id"], conn.as_str());
    assert_eq!(mine[0]["ok"], false);
    assert_eq!(mine[0]["message"], res["message"]);
    let (status, theirs) = d
        .call(&d.member_tok, "GET", "/connections/checks", None)
        .await;
    assert_eq!((status, theirs), (200, json!([])));

    // An edited profile was never tested.
    let (status, body) = d
        .root(
            "PATCH",
            &format!("/connections/{conn}"),
            Some(json!({"name": "Dead", "kind": "mysql",
                "params": {"host": "127.0.0.1", "port": 2, "user": "nobody", "database": "d"}})),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let (_, mine) = d.root("GET", "/connections/checks", None).await;
    assert_eq!(mine, json!([]));
}

#[tokio::test]
async fn opening_a_connection_outside_a_terminal_stamps_it_for_everyone() {
    let d = Daemon::start().await;
    let conn = d.dead_mysql().await;
    let mut bus = d.ctx.events.subscribe();
    let (status, _) = d
        .root("POST", &format!("/connections/{conn}/opened"), None)
        .await;
    assert_eq!(status, 204);
    let mut changed = 0;
    while let Ok(ev) = bus.try_recv() {
        changed += usize::from(matches!(ev, Event::ConnectionsChanged {}));
    }
    assert_eq!(changed, 1);
    let (_, rows) = d
        .root("GET", &format!("/workspaces/{}/connections", d.ws), None)
        .await;
    assert!(rows[0]["last_opened_at"].is_string(), "{rows}");
    let (status, _) = d
        .call(
            &d.outsider_tok,
            "POST",
            &format!("/connections/{conn}/opened"),
            None,
        )
        .await;
    assert!(status == 403 || status == 404, "{status}");
}

#[tokio::test]
async fn a_page_that_missed_the_finish_can_read_the_activity() {
    let d = Daemon::start().await;
    d.grant_member(Feature::Database).await;
    let conn = d.dead_mysql().await;
    // A connection without access rules (from before they existed): what the
    // member may see is then decided by the activity's workspace alone.
    sqlx::query(
        "DELETE FROM resource_access_policies WHERE resource_kind='connection' AND resource_id=?",
    )
    .bind(&conn)
    .execute(&d.ctx.pool)
    .await
    .unwrap();
    let activity = |id: &str, ws: &str, status: &str| Event::DbMcpActivity {
        workspace_id: ws.into(),
        connection_id: conn.clone(),
        session_id: None,
        session_title: None,
        activity_id: id.into(),
        tool: "otto_db_query".into(),
        sql: Some("SELECT 1".into()),
        node: None,
        status: status.into(),
        row_count: Some(1),
        duration_ms: Some(20),
        columns: vec![],
        rows_preview: vec![],
        error: None,
        ts: "2026-12-22T00:00:00Z".into(),
    };
    let db = &d.ctx.db_explorer;
    db.note_activity(activity("a1", &d.ws, "started"));
    db.note_activity(activity("a1", &d.ws, "finished"));
    db.note_activity(activity("a2", "another-workspace", "finished"));
    let path = format!("/connections/{conn}/db/mcp-activity");
    let (status, got) = d.call(&d.member_tok, "GET", &path, None).await;
    // Same audience as the event: not the other workspace's activity.
    assert_eq!(status, 200, "{got}");
    assert_eq!(got.as_array().unwrap().len(), 1, "{got}");
    assert_eq!(got[0]["activity_id"], "a1");
    let (status, got) = d.root("GET", &path, None).await;
    assert_eq!(status, 200);
    assert_eq!(got.as_array().unwrap().len(), 2, "{got}");
    assert_eq!(got[0]["type"], "db_mcp_activity");
    assert_eq!(got[0]["activity_id"], "a1");
    assert_eq!(got[0]["status"], "finished");
    let (status, _) = d.call(&d.outsider_tok, "GET", &path, None).await;
    assert!(status == 403 || status == 404, "{status}");
}

/// What an agent reads in a database is for who may open that database's page.
#[tokio::test]
async fn an_agents_queries_are_told_only_with_the_database_grant() {
    let event = |workspace_id: &str, session: Option<&str>| Event::DbMcpActivity {
        workspace_id: workspace_id.into(),
        connection_id: "c".into(),
        session_id: session.map(Into::into),
        session_title: None,
        activity_id: "a".into(),
        tool: "otto_db_query".into(),
        sql: Some("SELECT name FROM customers".into()),
        node: None,
        status: "finished".into(),
        row_count: Some(1),
        duration_ms: Some(20),
        columns: vec!["name".into()],
        rows_preview: vec![vec![json!("Dana Example")]],
        error: None,
        ts: "2026-12-22T00:00:00Z".into(),
    };
    for (feature, sees) in [(Feature::Agents, false), (Feature::Database, true)] {
        let d = Daemon::start().await;
        d.grant_member(feature).await;
        let topic = "db_mcp_activity";
        let mut root = subscribe_to(d.addr, &d.root_tok, topic).await;
        let mut member = subscribe_to(d.addr, &d.member_tok, topic).await;
        d.ctx.events.send(event(&d.ws, None)).unwrap();
        let quiet = Duration::from_millis(1100);
        assert_eq!(drain_of(&mut root, quiet, topic).await.len(), 1);
        let told = drain_of(&mut member, quiet, topic).await;
        assert_eq!(!told.is_empty(), sees, "{feature:?}: {told:?}");
        // Without a workspace, a session is its own person's.
        let scratch = otto_core::domain::SCRATCH_WORKSPACE_ID;
        d.ctx.workspaces.ensure_scratch("/").await.unwrap();
        for (id, owner) in [("mine", &d.member.id), ("theirs", &d.root.id)] {
            sqlx::query("INSERT INTO sessions (id, workspace_id, created_by, kind, provider, title, status, cwd, created_at, last_active_at) VALUES (?, ?, ?, 'agent', 'claude', 't', 'running', '/', '2026-12-22T00:00:00Z', '2026-12-22T00:00:00Z')")
                .bind(id)
                .bind(scratch)
                .bind(owner)
                .execute(&d.ctx.pool)
                .await
                .unwrap();
        }
        for (session, own) in [(Some("mine"), true), (Some("theirs"), false), (None, false)] {
            d.ctx.events.send(event(scratch, session)).unwrap();
            let told = drain_of(&mut member, quiet, topic).await;
            assert_eq!(!told.is_empty(), sees && own, "{feature:?} {session:?}");
        }
    }
}

#[tokio::test]
async fn the_assistants_current_answer_is_its_owners_only() {
    let d = Daemon::start().await;
    let conn = d.dead_mysql().await;
    let dir = d.ctx.data_dir.join("db_assist").join("a1");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("ANSWER.sql"), "SELECT 2\n").unwrap();
    std::fs::write(dir.join("NOTE.txt"), "Second try\n").unwrap();
    d.ctx.db_assist.lock().unwrap().insert(
        "a1".into(),
        otto_server::db_assist::DbAssistEntry {
            dir,
            key: "k".into(),
            session_id: "s1".into(),
            connection_id: conn.clone(),
            workspace_id: d.ws.clone(),
            provider: "claude".into(),
            user_id: d.root.id.clone(),
            node: None,
            poll: None,
        },
    );
    let path = format!("/connections/{conn}/db/assist/a1");
    let (status, got) = d.root("GET", &path, None).await;
    assert_eq!(status, 200, "{got}");
    assert_eq!(got["sql"], "SELECT 2");
    assert_eq!(got["note"], "Second try");
    let (status, _) = d.call(&d.member_tok, "GET", &path, None).await;
    assert!(status == 403 || status == 404, "{status}");
    let (status, _) = d
        .root("GET", &format!("/connections/{conn}/db/assist/gone"), None)
        .await;
    assert_eq!(status, 404);
}
