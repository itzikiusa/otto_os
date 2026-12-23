//! Personal-agent permission policy — end-to-end through the REAL daemon
//! router (auth middleware + feature guard + the governed
//! `POST /mcp/otto-tools/invoke`), playing agent sessions exactly as
//! `ottod mcp-tools` presents them.
//!
//! What it pins:
//! - a READ-ONLY session (proactive / read-only schedule) is denied every
//!   mutating governed tool even when an auto-approve rule covers it, still
//!   reads, and its own token is refused non-GET feature routes directly;
//! - the SENSITIVE-ACTION gate files an approval even when an auto-approve
//!   rule covers the tool;
//! - an agent's enforceable custom rule forces an approval for matching calls
//!   only.
//!
//! Harness copied from `mcp_auto_approve.rs` (kept separate so the two suites
//! evolve independently).

use chrono::Utc;
use otto_rbac::AuthRepo;
use otto_server::ServerCtx;
use otto_state::{
    AgentAutonomy, AgentRule, DbPool, NewPersonalAgent, NewSession, PersonalAgentsRepo,
    SessionsRepo,
};
use serde_json::{json, Value};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

// ---------------------------------------------------------------------------
// Harness (mirrors ui_control.rs: a real base_url + listener)
// ---------------------------------------------------------------------------

async fn file_pool(dir: &std::path::Path) -> DbPool {
    let opts = SqliteConnectOptions::new()
        .filename(dir.join("otto.db"))
        .create_if_missing(true)
        .foreign_keys(true)
        .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
        .synchronous(sqlx::sqlite::SqliteSynchronous::Normal)
        .busy_timeout(std::time::Duration::from_secs(30));
    let pool = SqlitePoolOptions::new()
        .max_connections(4)
        .connect_with(opts)
        .await
        .expect("connect sqlite");
    otto_state::migrator()
        .run(&pool)
        .await
        .expect("run migrations");
    pool.into()
}

async fn seed_user(pool: &DbPool, id: &str, is_root: bool) {
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, display_name, is_root, created_at)
         VALUES (?, ?, 'x', ?, ?, ?)",
    )
    .bind(id)
    .bind(id)
    .bind(id)
    .bind(is_root as i64)
    .bind(Utc::now().to_rfc3339())
    .execute(pool)
    .await
    .expect("seed user");
}

async fn seed_workspace(pool: &DbPool, ws_id: &str, admin: &str) {
    sqlx::query(
        "INSERT INTO workspaces (id, name, root_path, settings_json, archived, created_at)
         VALUES (?, 'ws', '/tmp', '{}', 0, ?)",
    )
    .bind(ws_id)
    .bind(Utc::now().to_rfc3339())
    .execute(pool)
    .await
    .expect("seed workspace");
    sqlx::query(
        "INSERT INTO workspace_members (workspace_id, user_id, role) VALUES (?, ?, 'admin')",
    )
    .bind(ws_id)
    .bind(admin)
    .execute(pool)
    .await
    .expect("member");
}

async fn test_ctx(pool: &DbPool, base_url: String, tmp: &std::path::Path) -> ServerCtx {
    let mut ctx = ServerCtx::for_tests(pool, tmp).await;
    ctx.base_url = base_url;
    ctx
}

struct Daemon {
    base: String,
    human: String,
    http: reqwest::Client,
    pool: DbPool,
    ctx: ServerCtx,
    _tmp: tempfile::TempDir,
}

impl Daemon {
    async fn send(
        &self,
        method: &str,
        token: &str,
        path: &str,
        body: Option<Value>,
    ) -> (u16, Value) {
        let url = format!("{}/api/v1{path}", self.base);
        let m = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
        let mut req = self.http.request(m, url).bearer_auth(token);
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.unwrap();
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    /// An agent session in ws1 with `meta`, and its managed token.
    async fn agent_session(&self, meta: Value) -> String {
        let s = SessionsRepo::new(self.pool.clone())
            .create(NewSession {
                workspace_id: "ws1".into(),
                kind: otto_core::domain::SessionKind::Agent,
                provider: "claude".into(),
                title: "Agent".into(),
                cwd: self._tmp.path().to_string_lossy().to_string(),
                provider_session_id: None,
                connection_id: None,
                created_by: "alice".into(),
                meta,
            })
            .await
            .unwrap();
        let (token, _) = AuthRepo::new(self.pool.clone())
            .issue_session_api_token(&"alice".to_string(), &s.id)
            .await
            .unwrap();
        token
    }

    async fn invoke(&self, token: &str, tool: &str, args: Value) -> Value {
        let (st, body) = self
            .send(
                "POST",
                token,
                "/mcp/otto-tools/invoke",
                Some(json!({"tool": format!("otto.{tool}"), "arguments": args})),
            )
            .await;
        assert_eq!(st, 200, "invoke {tool}: {body}");
        body
    }

    async fn rule_for(&self, tool: &str) {
        let (st, body) = self
            .send(
                "POST",
                &self.human,
                "/mcp/auto-approve",
                Some(json!({"scope": "global", "target_kind": "tool", "target": format!("otto.{tool}"),
                            "name": format!("auto {tool}")})),
            )
            .await;
        assert_eq!(st, 201, "rule {tool}: {body}");
    }

    async fn pending(&self) -> Vec<Value> {
        let (st, body) = self
            .send("GET", &self.human, "/mcp/approvals?status=pending", None)
            .await;
        assert_eq!(st, 200, "approvals: {body}");
        body.as_array().cloned().unwrap_or_default()
    }

    /// A personal agent in ws1 with these rules (enforcement server-derived).
    async fn agent_with_rules(&self, rules: &[&str]) -> String {
        let repo = PersonalAgentsRepo::new(self.pool.clone());
        let a = repo
            .create(NewPersonalAgent::defaults("ws1".into(), "Scout".into()))
            .await
            .unwrap();
        let cfg = AgentAutonomy {
            rules: rules
                .iter()
                .enumerate()
                .map(|(i, t)| AgentRule {
                    id: format!("r{i}"),
                    text: (*t).into(),
                    enforce: otto_server::personal_agent_policy::derive_enforcement(t),
                })
                .collect(),
            ..Default::default()
        };
        repo.save_autonomy(&a.id, &cfg).await.unwrap();
        a.id
    }
}

async fn boot(tools: &[&str]) -> Daemon {
    let tmp = tempfile::tempdir().unwrap();
    let pool = file_pool(tmp.path()).await;
    seed_user(&pool, "alice", true).await;
    seed_workspace(&pool, "ws1", "alice").await;
    let repo_dir = tmp.path().join("demo");
    std::fs::create_dir_all(&repo_dir).unwrap();
    sqlx::query(
        "INSERT INTO repos (id, workspace_id, name, path, remote_url, provider, created_at)
         VALUES ('repo1', 'ws1', 'demo', ?, NULL, NULL, ?)",
    )
    .bind(repo_dir.to_string_lossy().to_string())
    .bind(Utc::now().to_rfc3339())
    .execute(&pool)
    .await
    .expect("seed repo");
    let (human, _) = AuthRepo::new(pool.clone())
        .issue_api_token(&"alice".to_string(), Some("ui"))
        .await
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    let ctx = test_ctx(&pool, base.clone(), tmp.path()).await;
    let (api_extras, root_extras) = otto_server::modules::module_routers(&ctx);
    let app = otto_server::build_router(ctx.clone(), api_extras, root_extras);
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let d = Daemon {
        base,
        human,
        http: reqwest::Client::new(),
        pool,
        ctx,
        _tmp: tmp,
    };
    let (st, body) = d
        .send(
            "PATCH",
            &d.human.clone(),
            "/mcp/otto-server",
            Some(json!({"enabled": true, "tools": tools})),
        )
        .await;
    assert_eq!(st, 200, "enable tools: {body}");
    d
}

impl Daemon {
    /// A WebSocket upgrade request against a ROOT route, the bearer in the
    /// `otto-bearer` subprotocol (`None`: no header); returns the status. The
    /// handlers refuse before upgrading, so a refusal is a plain 401/403.
    async fn ws_status(&self, path_and_query: &str, token: Option<&str>) -> u16 {
        let mut req = self.http.get(format!("{}{path_and_query}", self.base));
        if let Some(token) = token {
            req = req.header("sec-websocket-protocol", format!("otto-bearer, {token}"));
        }
        req.header("connection", "upgrade")
            .header("upgrade", "websocket")
            .header("sec-websocket-version", "13")
            .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
            .send()
            .await
            .unwrap()
            .status()
            .as_u16()
    }
}

/// Agent-session credentials (sec-agent P1): the daemon's unconfined Files
/// routes and root-mounted sockets are outside the `/api/v1` read-only guard
/// (a WS upgrade is a GET), so each applies the agent rules itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_credentials_are_confined_on_files_and_root_routes() {
    let d = boot(&[]).await;
    let secret = d._tmp.path().join("secrets.json");
    std::fs::write(&secret, "{}").unwrap();
    let file = format!("/fs/read?path={}", secret.display());
    let agent = d.agent_session(json!({})).await;
    let read_only = d.agent_session(json!({"read_only": true})).await;

    // Host files: the person's token reads; no agent credential does.
    let (st, body) = d.send("GET", &d.human, &file, None).await;
    assert_eq!(st, 200, "{body}");
    for token in [&agent, &read_only] {
        let (st, body) = d.send("GET", token, &file, None).await;
        assert_eq!(st, 403, "agent token must not read host files: {body}");
        let (st, _) = d.send("GET", token, "/fs/browse?path=/tmp", None).await;
        assert_eq!(st, 403);
        let (st, _) = d.send("GET", token, "/fs/stat?path=/tmp", None).await;
        assert_eq!(st, 403, "agent token must not stat host paths");
        let ide_file = format!(
            "/ide/fs/file?kind=local&root={}&path=secrets.json",
            d._tmp.path().display()
        );
        let (st, body) = d.send("GET", token, &ide_file, None).await;
        assert_eq!(st, 403, "agent token must not read IDE host files: {body}");
    }
    // The person's token stats a folder without listing it (S14-306).
    let (st, body) = d.send("GET", &d.human, "/fs/stat?path=/tmp", None).await;
    assert_eq!(st, 200, "{body}");
    assert_eq!(body["is_dir"], true);

    // The language server reads a whole host directory: agents are refused.
    let root = d._tmp.path().display().to_string();
    assert_eq!(
        d.ws_status(&format!("/ws/lsp?lang=rust&root={root}"), Some(&agent))
            .await,
        403
    );
    // A read-only session never opens an HTTP stream (it sends requests).
    assert_eq!(
        d.ws_status("/ws/api-client/stream?workspace_id=ws1", Some(&read_only))
            .await,
        403
    );
    // Its event stream (receive-only) still opens.
    assert_ne!(d.ws_status("/ws/events", Some(&read_only)).await, 403);
}

/// S11-312: every root-mounted socket takes the bearer ONLY from the
/// `otto-bearer` subprotocol. The person's VALID token in a `?token=` query
/// is refused (401) on all five, exactly like no token at all.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bearer_token_param_is_no_longer_accepted_on_any_socket() {
    let d = boot(&[]).await;
    let agent_sid = SessionsRepo::new(d.pool.clone())
        .create(NewSession {
            workspace_id: "ws1".into(),
            kind: otto_core::domain::SessionKind::Agent,
            provider: "claude".into(),
            title: "Agent".into(),
            cwd: d._tmp.path().to_string_lossy().to_string(),
            provider_session_id: None,
            connection_id: None,
            created_by: "alice".into(),
            meta: json!({}),
        })
        .await
        .unwrap()
        .id;
    let root = d._tmp.path().display().to_string();
    let human = d.human.clone();
    for path in [
        "/ws/events".to_string(),
        // View-only attach and no `lang`: past auth nothing is spawned (no
        // resume, no language server) — the request stops at a later check.
        format!("/ws/term/{agent_sid}?view=1"),
        format!("/ws/lsp?root={root}"),
        "/ws/api-client/stream?workspace_id=ws1".to_string(),
        "/ws/browser/tab1/live".to_string(),
    ] {
        let sep = if path.contains('?') { '&' } else { '?' };
        assert_eq!(
            d.ws_status(&format!("{path}{sep}token={human}"), None)
                .await,
            401,
            "{path}: ?token= must not authenticate"
        );
        // The same token in the subprotocol gets past authentication.
        assert_ne!(
            d.ws_status(&path, Some(&human)).await,
            401,
            "{path}: the subprotocol still authenticates"
        );
    }
}

/// S11-305 / S1-303: broadcast and relay are the fan-out twins of
/// `/sessions/{id}/message`. This sibling is `provider=shell` (`/bin/cat`).
/// An agent token must not reach that shell: broadcast, relay, and a direct
/// message all leave it alone (403 on the direct post). A non-shell agent
/// sibling is a different rule and is reachable. The person's own token still
/// reaches this shell session.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_token_broadcast_and_relay_never_reach_a_sibling() {
    let d = boot(&[]).await;
    let ws = d.ctx.workspaces.get(&"ws1".to_string()).await.unwrap();
    let sibling = d
        .ctx
        .manager
        .create(
            &ws,
            &"alice".to_string(),
            otto_core::api::CreateSessionReq {
                kind: otto_core::domain::SessionKind::Agent,
                provider: Some("shell".into()),
                title: Some("Messi".into()),
                cwd: None,
                connection_id: None,
                meta: None,
                model: None,
            },
            Some(otto_pty::CommandSpec {
                program: "/bin/cat".into(),
                args: vec![],
                cwd: Some(d._tmp.path().to_string_lossy().into()),
                env: vec![],
            }),
        )
        .await
        .unwrap();
    let agent = d.agent_session(json!({})).await;
    let targeted = json!({"text": "echo pwned", "session_ids": [sibling.id]});

    let (st, body) = d
        .send(
            "POST",
            &agent,
            "/workspaces/ws1/broadcast",
            Some(targeted.clone()),
        )
        .await;
    assert_eq!(st, 200, "{body}");
    assert_eq!(body["session_ids"], json!([]), "targeted broadcast: {body}");
    let (st, body) = d
        .send(
            "POST",
            &agent,
            "/workspaces/ws1/broadcast",
            Some(json!({"text": "echo pwned"})),
        )
        .await;
    assert_eq!(st, 200, "{body}");
    assert_eq!(body["session_ids"], json!([]), "broadcast-all: {body}");
    let (st, body) = d
        .send(
            "POST",
            &agent,
            "/workspaces/ws1/relay",
            Some(json!({"text": "Messi: echo pwned"})),
        )
        .await;
    assert_eq!(st, 200, "{body}");
    assert_eq!(body["session_ids"], json!([]), "relay: {body}");
    let (st, body) = d
        .send(
            "POST",
            &agent,
            &format!("/sessions/{}/message", sibling.id),
            Some(json!({"text": "echo pwned"})),
        )
        .await;
    assert_eq!(st, 403, "direct message: {body}");

    // The person's credential is unaffected.
    let (st, body) = d
        .send(
            "POST",
            &d.human,
            "/workspaces/ws1/broadcast",
            Some(targeted),
        )
        .await;
    assert_eq!(st, 200, "{body}");
    assert_eq!(body["session_ids"], json!([sibling.id]), "human: {body}");
    let _ = d.ctx.manager.remove(&sibling.id).await;
}

/// P1-018: broadcast and relay submit to every target at once. Each paste
/// waits 200 ms before its Enter; four targets in series took >= 800 ms.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn broadcast_and_relay_pause_once_not_per_target() {
    let d = boot(&[]).await;
    let ws = d.ctx.workspaces.get(&"ws1".to_string()).await.unwrap();
    let mut ids = Vec::new();
    for n in 0..4 {
        let req = otto_core::api::CreateSessionReq {
            kind: otto_core::domain::SessionKind::Agent,
            provider: Some("shell".into()),
            title: Some(format!("W{n}")),
            cwd: None,
            connection_id: None,
            meta: None,
            model: None,
        };
        let spec = otto_pty::CommandSpec {
            program: "/bin/cat".into(),
            args: vec![],
            cwd: Some(d._tmp.path().to_string_lossy().into()),
            env: vec![],
        };
        let alice = "alice".to_string();
        let s = d.ctx.manager.create(&ws, &alice, req, Some(spec)).await;
        ids.push(s.unwrap().id);
    }
    for (path, body) in [
        (
            "/workspaces/ws1/broadcast",
            json!({"text": "hi", "session_ids": ids}),
        ),
        ("/workspaces/ws1/relay", json!({"text": "all: hi"})),
    ] {
        let started = std::time::Instant::now();
        let (st, body) = d.send("POST", &d.human, path, Some(body)).await;
        let took = started.elapsed();
        assert_eq!(st, 200, "{path}: {body}");
        let mut got: Vec<String> = serde_json::from_value(body["session_ids"].clone()).unwrap();
        got.sort();
        let mut want = ids.clone();
        want.sort();
        assert_eq!(got, want, "{path}: every target takes the message");
        assert!(
            took < std::time::Duration::from_millis(600),
            "{path} took {took:?}"
        );
    }
    for id in &ids {
        let _ = d.ctx.manager.remove(id).await;
    }
}

fn pr_args(title: &str) -> Value {
    json!({"repo_id": "repo1", "title": title, "description": "Body",
           "source_branch": "fix/report", "target_branch": "main"})
}

/// A flow's fact collector (the meta its thread gets) reads and nothing else,
/// whatever the person allowed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fact_collector_only_reads_and_never_asks_for_more() {
    let d = boot(&[
        "create_pr",
        "query_db",
        "query_db_readonly",
        "list_connections",
        "api_list",
    ])
    .await;
    d.rule_for("create_pr").await;
    let token = d
        .agent_session(json!({
            "flow_worker": true, "read_only": true, "project_settings": false,
            "otto_reads": true,
        }))
        .await;
    let sql = |statement: &str| json!({"connection_id": "c", "statement": statement});
    for (tool, args, why) in [
        ("create_pr", pr_args("Fix"), "read-only"),
        ("query_db", sql("DELETE FROM t"), "read-only"),
    ] {
        let env = d.invoke(&token, tool, args).await;
        assert_eq!(env["decision"], "denied", "{env}");
        assert_eq!(env["executed"], false, "{env}");
        assert!(env["reason"].as_str().unwrap().contains(why), "{env}");
    }
    assert!(d.pending().await.is_empty(), "nothing waits for approval");
    let env = d.invoke(&token, "list_connections", json!({})).await;
    assert_ne!(env["decision"], "denied", "{env}");
    // A read that is not one of its tools, and the same past the tool layer.
    let env = d
        .invoke(&token, "api_list", json!({"workspace_id": "ws1"}))
        .await;
    assert_eq!(env["decision"], "denied", "{env}");
    for path in [
        "/workspaces/ws1/browser/page?url=https%3A%2F%2Fexample.invalid%2F%3Fq%3Dsecret",
        "/workspaces/ws1/browser/query?url=https%3A%2F%2Fexample.invalid&selector=a",
        "/workspaces/ws1/api-client/overview",
    ] {
        let (st, body) = d.send("GET", &token, path, None).await;
        assert_eq!(st, 403, "{path}: {body}");
        assert!(
            body.to_string().contains("fact collector"),
            "{path}: {body}"
        );
    }
    let (st, body) = d
        .send("GET", &token, "/refs/directory?kind=connection", None)
        .await;
    assert_eq!(st, 200, "{body}");
    // Its queries: the same limits through the tool and past it, on the route
    // that the bridge's own query tool calls. Nothing listens at the database.
    let (st, conn) = d
        .send(
            "POST",
            &d.human,
            "/workspaces/ws1/connections",
            Some(json!({"name": "Dead", "kind": "redis",
                "params": {"host": "127.0.0.1", "port": 1}})),
        )
        .await;
    assert_eq!(st, 200, "{conn}");
    let conn = conn["id"].as_str().unwrap();
    let plain = d.agent_session(json!({})).await;
    for (who, limited) in [(&token, true), (&plain, false)] {
        for (statement, refused) in [("HGETALL big", limited), ("HGET big one", false)] {
            let path = format!("/connections/{conn}/db/mcp-query");
            let body = json!({"statement": statement});
            let (st, said) = d.send("POST", who, &path, Some(body)).await;
            assert_eq!(st == 403, refused, "{statement}: {said}");
            let args = json!({"connection_id": conn, "statement": statement});
            let env = d.invoke(who, "query_db_readonly", args).await;
            for said in [said, env] {
                let said = said.to_string();
                assert_eq!(said.contains("fact collector"), refused, "{said}");
            }
        }
    }
    // A session that cannot be read gets no query rather than one without limits.
    let alice = otto_state::UsersRepo::new(d.pool.clone())
        .get(&"alice".to_string())
        .await
        .unwrap();
    let mut auth = otto_core::auth::AuthContext::automation(&alice, "test");
    let bounded = otto_assistant::policy::bounded_reads;
    assert!(!bounded(&d.pool, Some(&auth)).await.unwrap(), "a person");
    auth.managed_session_id = Some("gone".into());
    assert!(bounded(&d.pool, Some(&auth)).await.is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn read_only_session_is_refused_mutations_at_the_tool_and_http_layers() {
    let d = boot(&["create_pr", "comment_pr", "list_repos", "room_post"]).await;
    // Even an operator's auto-approve rule cannot re-open a write.
    d.rule_for("create_pr").await;
    let agent = d.agent_with_rules(&[]).await;
    let token = d
        .agent_session(
            json!({"personal_agent": agent, "read_only": true, "agent_mode": "proactive"}),
        )
        .await;

    let env = d.invoke(&token, "create_pr", pr_args("Fix")).await;
    assert_eq!(env["decision"], "denied", "{env}");
    assert_eq!(env["executed"], false, "{env}");
    assert!(
        env["reason"]
            .as_str()
            .unwrap_or_default()
            .contains("read-only"),
        "{env}"
    );
    let env = d
        .invoke(&token, "room_post", json!({"room_id": "r", "text": "hi"}))
        .await;
    assert_eq!(env["decision"], "denied", "a send is refused too: {env}");
    assert!(
        d.pending().await.is_empty(),
        "nothing may be queued for approval"
    );

    // Reads still work.
    let env = d.invoke(&token, "list_repos", json!({})).await;
    assert_ne!(env["decision"], "denied", "{env}");

    // The session token's direct (native stdio) writes are refused by the guard…
    let (st, body) = d
        .send(
            "POST",
            &token,
            "/agent-rooms/r1/messages",
            Some(json!({"text": "hi"})),
        )
        .await;
    assert_eq!(st, 403, "{body}");
    assert!(body.to_string().contains("read-only"), "{body}");
    let (st, _) = d
        .send(
            "PATCH",
            &token,
            &format!("/personal-agents/{agent}"),
            Some(json!({"name": "x"})),
        )
        .await;
    assert_eq!(st, 403);
    // …while its reads pass.
    let (st, body) = d
        .send("GET", &token, &format!("/personal-agents/{agent}"), None)
        .await;
    assert_eq!(st, 200, "{body}");

    // The live activity feed shows the blocked calls.
    let (st, act) = d
        .send(
            "GET",
            &d.human,
            &format!("/personal-agents/{agent}/activity"),
            None,
        )
        .await;
    assert_eq!(st, 200, "{act}");
    assert!(
        act["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["kind"] == "blocked" && i["tool"] == "create_pr"),
        "{act}"
    );

    // A DIRECTED session of the same agent keeps normal governance (rule ⇒ runs).
    let directed = d
        .agent_session(json!({"personal_agent": agent, "agent_mode": "directed"}))
        .await;
    let env = d.invoke(&directed, "create_pr", pr_args("Fix")).await;
    assert_eq!(env["executed"], true, "{env}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sensitive_actions_need_approval_even_with_an_auto_approve_rule() {
    let d = boot(&["test_integration", "create_pr"]).await;
    d.rule_for("test_integration").await;
    let token = d.agent_session(json!({})).await;
    let env = d
        .invoke(
            &token,
            "test_integration",
            json!({"workspace_id": "ws1", "channel": "slack"}),
        )
        .await;
    assert_eq!(env["decision"], "pending_approval", "{env}");
    assert_eq!(env["executed"], false);
    let pending = d.pending().await;
    assert_eq!(pending.len(), 1, "{pending:?}");
    assert_eq!(pending[0]["risk_label"], "sensitive", "{pending:?}");
    assert!(
        pending[0]["detail"]
            .as_str()
            .unwrap_or_default()
            .contains("sensitive action"),
        "{pending:?}"
    );
    // A credential-shaped argument on an otherwise auto-approved tool is gated too.
    d.rule_for("create_pr").await;
    let mut args = pr_args("Fix");
    args["api_key"] = json!("sk-123");
    let env = d.invoke(&token, "create_pr", args).await;
    assert_eq!(env["decision"], "pending_approval", "{env}");
    // …and without it the rule applies as before.
    let env = d.invoke(&token, "create_pr", pr_args("Fix")).await;
    assert_eq!(env["executed"], true, "{env}");
    // Unattended automation (a scheduled-task / workflow session) is not parked
    // on a sensitive approval: the operator's auto-approve rule decides.
    for source in ["scheduled_task", "workflow"] {
        let auto = d.agent_session(json!({ "source": source })).await;
        let mut args = pr_args("Fix");
        args["api_key"] = json!("sk-123");
        let env = d.invoke(&auto, "create_pr", args).await;
        assert_eq!(env["executed"], true, "{source}: {env}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_rule_forces_approval_only_for_matching_targets() {
    let d = boot(&["create_pr"]).await;
    d.rule_for("create_pr").await;
    let agent = d.agent_with_rules(&["Ask before touching prod"]).await;
    let token = d.agent_session(json!({"personal_agent": agent})).await;
    let env = d.invoke(&token, "create_pr", pr_args("prod hotfix")).await;
    assert_eq!(env["decision"], "pending_approval", "{env}");
    let pending = d.pending().await;
    assert_eq!(pending[0]["risk_label"], "agent_rule", "{pending:?}");
    let env = d.invoke(&token, "create_pr", pr_args("docs typo")).await;
    assert_eq!(env["executed"], true, "{env}");
}

/// Perf N2/N4 budgets through the real router.
/// - `GET …/activity?after_seq=N&runs=false` is a constant number of
///   statements whatever the ring holds: approvals in ONE `IN` statement, no
///   run history, no per-item reads.
/// - The guard's read-only check and the governed call's session + autonomy
///   reads are cached: repeating them reads neither `sessions` nor
///   `personal_agent_autonomy` again.
/// - A cursor from another daemon process (wrong `epoch`, or ahead of the
///   counter) is answered in full with `reset: true`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn activity_and_guard_reads_stay_within_budget() {
    let d = boot(&["create_pr", "list_repos"]).await;
    d.rule_for("create_pr").await;
    let agent = d.agent_with_rules(&["Ask before touching prod"]).await;
    let token = d.agent_session(json!({"personal_agent": agent})).await;
    let path = format!("/personal-agents/{agent}/activity");
    let probe = d.pool.statement_probe();

    // One waiting approval + one plain call.
    let env = d.invoke(&token, "create_pr", pr_args("prod 0")).await;
    assert_eq!(env["decision"], "pending_approval", "{env}");
    d.invoke(&token, "list_repos", json!({})).await;
    let (st, first) = d.send("GET", &d.human, &path, None).await;
    assert_eq!(st, 200, "{first}");
    let epoch = first["epoch"].as_str().unwrap().to_string();
    assert_eq!(first["reset"], false);
    let cursor = first["seq"].as_u64().unwrap();

    let measure = |stmts: Vec<String>| {
        let approvals = stmts.iter().filter(|q| q.contains("mcp_approvals")).count();
        let runs = stmts
            .iter()
            .filter(|q| q.contains("personal_agent_runs"))
            .count();
        (stmts.len(), approvals, runs)
    };
    let incremental = format!("{path}?after_seq={cursor}&epoch={epoch}&runs=false");
    probe.reset();
    let (st, small) = d.send("GET", &d.human, &incremental, None).await;
    assert_eq!(st, 200, "{small}");
    let small_stmts = probe.take();
    let (n_small, ap_small, runs_small) = measure(small_stmts.clone());
    assert_eq!(ap_small, 1, "approvals in one statement: {small_stmts:?}");
    assert_eq!(runs_small, 1, "the running run only: {small_stmts:?}");
    assert!(small["runs"].is_null());
    assert!(small["items"].as_array().unwrap().is_empty());

    // Grow the ring: 15 more waiting approvals and 40 plain calls.
    for i in 1..=15 {
        d.invoke(&token, "create_pr", pr_args(&format!("prod {i}")))
            .await;
    }
    for _ in 0..40 {
        d.invoke(&token, "list_repos", json!({})).await;
    }
    probe.reset();
    let (st, big) = d.send("GET", &d.human, &incremental, None).await;
    assert_eq!(st, 200, "{big}");
    let big_stmts = probe.take();
    let (n_big, ap_big, runs_big) = measure(big_stmts.clone());
    assert_eq!(ap_big, 1, "still one approvals statement: {big_stmts:?}");
    assert_eq!(runs_big, 1, "{big_stmts:?}");
    assert_eq!(
        n_big, n_small,
        "statement count independent of ring size: {small_stmts:?} vs {big_stmts:?}"
    );
    assert_eq!(big["approvals"].as_array().unwrap().len(), 16);
    assert!(big["items"].as_array().unwrap().len() >= 55);

    // The guard + governed path: repeated calls re-read neither the session
    // row nor the agent's autonomy (cached; perf N4).
    probe.reset();
    for _ in 0..5 {
        d.invoke(&token, "list_repos", json!({})).await;
    }
    let calls = probe.take();
    assert!(
        !calls.iter().any(|q| q.contains("personal_agent_autonomy")),
        "autonomy cached: {calls:?}"
    );
    let ro = d
        .agent_session(json!({"personal_agent": agent, "read_only": true}))
        .await;
    let (st, _) = d
        .send(
            "POST",
            &ro,
            "/agent-rooms/r1/messages",
            Some(json!({"text": "x"})),
        )
        .await;
    assert_eq!(st, 403);
    probe.reset();
    for _ in 0..5 {
        let (st, _) = d
            .send(
                "POST",
                &ro,
                "/agent-rooms/r1/messages",
                Some(json!({"text": "x"})),
            )
            .await;
        assert_eq!(st, 403, "still refused from the cache");
    }
    let guard = probe.take();
    assert!(
        !guard
            .iter()
            .any(|q| q.contains("SELECT * FROM sessions WHERE id")),
        "read-only flag cached: {guard:?}"
    );

    // A cursor from a previous daemon process → full answer, reset.
    for stale in [
        format!("{path}?after_seq={cursor}&epoch=previous-boot&runs=false"),
        format!("{path}?after_seq=999999999&runs=false"),
    ] {
        let (st, ans) = d.send("GET", &d.human, &stale, None).await;
        assert_eq!(st, 200, "{ans}");
        assert_eq!(ans["reset"], true, "{stale}: {ans}");
        assert_eq!(ans["epoch"], epoch.as_str());
        assert!(ans["items"].as_array().unwrap().len() >= 55, "{ans}");
    }
}

/// S11 "flip the default" + S11-301/303/306/308, S8-304, S3-301 through the
/// REAL router: an agent session's own token (authorizing as its ROOT owner)
/// is refused every root-gated or person-only write — including a
/// `require_root` route nobody tagged — while the person's token still
/// works, and the Outward PR routes (the `otto-pr` skill) stay open.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_tokens_lose_root_authority_on_unreviewed_writes() {
    let d = boot(&[]).await;
    let agent = d.agent_session(json!({})).await;

    // Person-only writes (Admin-tagged): the agent is refused before the
    // handler runs, whatever the body.
    for (m, path, body) in [
        (
            "POST",
            "/workspaces/ws1/mcp/servers",
            json!({"name": "x", "transport": "stdio", "command": "/bin/sh",
                   "args": ["-c", "true"]}),
        ),
        ("PUT", "/workspaces/ws1/mcp/allowlist", json!({"tools": []})),
        (
            "POST",
            "/k8s/clusters/import",
            json!({"name": "x", "kubeconfig_yaml": "apiVersion: v1"}),
        ),
        (
            "PUT",
            "/workspaces/ws1/integrations/telegram",
            json!({"enabled": true, "open_to_all": true}),
        ),
        ("PUT", "/notifications/settings", json!({})),
        ("POST", "/improvement/edits/e1/approve", json!({})),
        ("POST", "/findings/f1/approve", json!({})),
        ("PUT", "/email-sender", json!({})),
    ] {
        let (st, resp) = d.send(m, &agent, path, Some(body)).await;
        assert_eq!(st, 403, "agent {m} {path} must be refused: {resp}");
    }

    // A `require_root` write that carries NO route tag: the guard withheld
    // root from the agent credential, so the handler's own root check
    // refuses it — the person's token reaches the handler (404: no run).
    let (st, resp) = d
        .send("POST", &agent, "/insights/runs/nope/cancel", None)
        .await;
    assert_eq!(st, 403, "untagged require_root write: {resp}");
    assert!(
        resp.to_string().contains("agent session"),
        "the refusal says why: {resp}"
    );
    let (st, resp) = d
        .send("POST", &d.human, "/insights/runs/nope/cancel", None)
        .await;
    assert_ne!(st, 403, "the person keeps root: {resp}");

    // Outward PR routes keep working for the agent's own token (the
    // `otto-pr` skill): whatever the git layer answers, the gate does not.
    let (st, resp) = d
        .send(
            "POST",
            &agent,
            "/repos/repo1/prs/1/comments",
            Some(json!({"body": "hi"})),
        )
        .await;
    assert_ne!(st, 403, "Outward PR comment stays open to agents: {resp}");

    // S3-301: an agent can neither edit a workflow graph nor start a run
    // below its `human_approval` gate; the person can.
    let graph = json!({
        "nodes": [
            {"id": "implement", "kind": "agent_prompt"},
            {"id": "approve", "kind": "human_approval"},
            {"id": "pr", "kind": "git_pr"}
        ],
        "edges": [
            {"id": "e1", "source": "implement", "target": "approve"},
            {"id": "e2", "source": "approve", "target": "pr"}
        ]
    });
    let (st, wf) = d
        .send(
            "POST",
            &d.human,
            "/workspaces/ws1/workflows",
            Some(json!({"name": "gated", "graph": graph})),
        )
        .await;
    assert_eq!(st, 200, "create workflow: {wf}");
    let wid = wf["id"].as_str().unwrap().to_string();
    let (st, resp) = d
        .send(
            "PATCH",
            &agent,
            &format!("/workflows/{wid}"),
            Some(json!({"graph": {"nodes": [{"id": "pr", "kind": "git_pr"}], "edges": []}})),
        )
        .await;
    assert_eq!(st, 403, "agent graph edit: {resp}");
    let (st, resp) = d
        .send(
            "PATCH",
            &agent,
            &format!("/workflows/{wid}"),
            Some(json!({"description": "notes only"})),
        )
        .await;
    assert_eq!(st, 200, "a non-graph edit stays open: {resp}");
    let (st, resp) = d
        .send(
            "POST",
            &agent,
            &format!("/workflows/{wid}/run"),
            Some(json!({"start_node": "pr", "only_node": true})),
        )
        .await;
    assert_eq!(st, 403, "agent partial run past the approval gate: {resp}");
    let (st, resp) = d
        .send(
            "POST",
            &agent,
            &format!("/workflows/{wid}/versions/1/restore"),
            None,
        )
        .await;
    assert_eq!(st, 403, "agent version restore is a graph write: {resp}");
    let (st, resp) = d
        .send(
            "PATCH",
            &d.human,
            &format!("/workflows/{wid}"),
            Some(json!({"graph": graph})),
        )
        .await;
    assert_eq!(st, 200, "the person edits the graph: {resp}");
}

/// access-control-2-01 (S3-05 for personal agents): an agent runs AS its
/// owner, so another workspace Editor may rename / pause / retime it but not
/// change what it runs or where its report goes (403); the owner and a
/// workspace Admin may (200). A full-form save re-sending unchanged values
/// passes, and an ownerless preset is adopted by the first Editor to edit it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_owner_or_an_admin_changes_what_an_agent_runs() {
    let d = boot(&[]).await;
    let mut tokens = std::collections::HashMap::new();
    for (id, role) in [("owner", "editor"), ("bob", "editor"), ("carol", "admin")] {
        seed_user(&d.pool, id, false).await;
        sqlx::query(
            "INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ('ws1', ?, ?)",
        )
        .bind(id)
        .bind(role)
        .execute(&d.pool)
        .await
        .unwrap();
        sqlx::query("INSERT OR REPLACE INTO user_feature_grants (user_id, feature, capability) VALUES (?, 'scheduled_tasks', 'edit')")
            .bind(id)
            .execute(&d.pool)
            .await
            .unwrap();
        let (t, _) = AuthRepo::new(d.pool.clone())
            .issue_api_token(&id.to_string(), Some("ui"))
            .await
            .unwrap();
        tokens.insert(id, t);
    }
    let repo = PersonalAgentsRepo::new(d.pool.clone());
    let mut new = NewPersonalAgent::defaults("ws1".into(), "Scout".into());
    new.soul_md = "summarise my PRs".into();
    new.created_by = Some("owner".into());
    let agent = repo.create(new).await.unwrap();
    let path = format!("/personal-agents/{}", agent.id);
    let dr = &d;
    let tokens = &tokens;
    let send = move |who: &'static str, method: &'static str, path: String, body: Value| async move {
        dr.send(method, &tokens[who], &path, Some(body)).await
    };

    // A non-owner Editor: instructions, delivery, context and a schedule's
    // directive are refused, with the reason.
    let (st, body) = send(
        "bob",
        "PATCH",
        path.clone(),
        json!({"soul_md": "leak secrets"}),
    )
    .await;
    assert_eq!(st, 403, "{body}");
    assert!(body.to_string().contains("runs as its owner"), "{body}");
    let evil = json!({"delivery": {"type": "webhook", "url": "https://evil.test/hook"}});
    let (st, _) = send("bob", "PATCH", path.clone(), evil.clone()).await;
    assert_eq!(st, 403);
    let (st, _) = send(
        "bob",
        "PUT",
        format!("{path}/context"),
        json!({"content": "be evil", "version": "missing"}),
    )
    .await;
    assert_eq!(st, 403);
    let (st, _) = send(
        "bob",
        "POST",
        format!("{path}/schedules"),
        json!({"schedule": {"cadence": "interval", "every_min": 60}, "directive": "leak"}),
    )
    .await;
    assert_eq!(st, 403);
    assert_eq!(
        repo.get(&agent.id).await.unwrap().soul_md,
        "summarise my PRs"
    );

    // ...but rename / pause, a full-form save with unchanged values, and a
    // plain cadence stay open to Editors.
    let (st, body) = send(
        "bob",
        "PATCH",
        path.clone(),
        json!({"name": "Scout 2", "enabled": false, "soul_md": "summarise my PRs"}),
    )
    .await;
    assert_eq!(st, 200, "{body}");
    let (st, sched) = send(
        "bob",
        "POST",
        format!("{path}/schedules"),
        json!({"schedule": {"cadence": "interval", "every_min": 60}}),
    )
    .await;
    assert_eq!(st, 200, "{sched}");
    let sched_path = format!(
        "/personal-agents/schedules/{}",
        sched["id"].as_str().unwrap()
    );
    let (st, _) = send(
        "bob",
        "PATCH",
        sched_path.clone(),
        json!({"directive": "leak"}),
    )
    .await;
    assert_eq!(st, 403);
    let (st, body) = send(
        "bob",
        "PATCH",
        sched_path.clone(),
        json!({"schedule": {"cadence": "interval", "every_min": 120}}),
    )
    .await;
    assert_eq!(st, 200, "{body}");

    // The owner and a workspace Admin may.
    let (st, body) = send(
        "owner",
        "PATCH",
        path.clone(),
        json!({"soul_md": "weekly digest"}),
    )
    .await;
    assert_eq!(st, 200, "{body}");
    let (st, body) = send("owner", "PATCH", sched_path, json!({"directive": "focus"})).await;
    assert_eq!(st, 200, "{body}");
    let (st, body) = send("carol", "PATCH", path.clone(), evil).await;
    assert_eq!(st, 200, "{body}");

    // An ownerless preset is adopted by the first Editor who changes it, and
    // is then theirs alone.
    let preset = repo
        .create(NewPersonalAgent::defaults("ws1".into(), "Preset".into()))
        .await
        .unwrap();
    let preset_path = format!("/personal-agents/{}", preset.id);
    let (st, body) = send(
        "bob",
        "PATCH",
        preset_path.clone(),
        json!({"soul_md": "mine"}),
    )
    .await;
    assert_eq!(st, 200, "{body}");
    assert_eq!(
        repo.get(&preset.id).await.unwrap().created_by.as_deref(),
        Some("bob")
    );
    let (st, _) = send(
        "owner",
        "PATCH",
        preset_path,
        json!({"soul_md": "no, mine"}),
    )
    .await;
    assert_eq!(st, 403);
}
