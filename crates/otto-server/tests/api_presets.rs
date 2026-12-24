//! Presets of the API client made and used by an agent, end to end through the
//! REAL daemon router and the governed tools: the login that signs a token goes
//! on a whole collection and every request leaves with a valid token; without a
//! key it stops and says who has to do what; the key an agent passes is in no
//! audit row, approval card, activity row or answer; and what a member may not
//! reach stays out of reach.

use std::sync::{Arc, Mutex};

use base64::Engine as _;
use chrono::Utc;
use otto_core::domain::{Capability, Feature};
use otto_rbac::AuthRepo;
use otto_state::{DbPool, NewSession, SessionsRepo};
use serde_json::{json, Value};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

struct Daemon {
    base: String,
    http: reqwest::Client,
    pool: DbPool,
    alice: String,
    /// The credential of bob's agent session in `wb`; bob is an editor there
    /// and nothing in `wa`.
    agent: String,
    /// bob himself.
    bob: String,
    _tmp: tempfile::TempDir,
}

const KEY: &str = "invented-shared-key-7c1e";

impl Daemon {
    async fn send(
        &self,
        method: &str,
        token: &str,
        path: &str,
        body: Option<Value>,
    ) -> (u16, Value) {
        let m = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
        let url = format!("{}/api/v1{path}", self.base);
        let mut req = self.http.request(m, url).bearer_auth(token);
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.unwrap();
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn ok(&self, method: &str, token: &str, path: &str, body: Value) -> Value {
        let body = (method != "GET").then_some(body);
        let (st, out) = self.send(method, token, path, body).await;
        assert!((200..300).contains(&st), "{method} {path}: {st} {out}");
        out
    }

    /// One governed call of the agent; its whole answer.
    async fn invoke(&self, tool: &str, args: Value) -> Value {
        let call = json!({"tool": format!("otto.{tool}"), "arguments": args});
        self.ok("POST", &self.agent, "/mcp/otto-tools/invoke", call)
            .await
    }

    /// A governed call that a person approves; the sentence they read, and what
    /// the call then answers.
    async fn approved(&self, tool: &str, args: Value) -> (String, Value) {
        let asked = self.invoke(tool, args.clone()).await;
        assert_eq!(asked["decision"], "pending_approval", "{asked}");
        let cards = self
            .ok(
                "GET",
                &self.alice,
                "/mcp/approvals?status=pending",
                Value::Null,
            )
            .await;
        let card = cards[0].clone();
        assert!(!card.to_string().contains(KEY), "{card}");
        let id = card["id"].as_str().unwrap();
        let path = format!("/mcp/approvals/{id}/decide");
        self.ok("POST", &self.alice, &path, json!({"approved": true}))
            .await;
        let done = self.invoke(tool, args).await;
        assert_eq!(done["executed"], true, "{done}");
        assert!(!done.to_string().contains(KEY), "{done}");
        (card["detail"].as_str().unwrap().to_string(), done)
    }
}

async fn user(pool: &DbPool, id: &str, root: bool) -> String {
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, display_name, is_root, created_at)
         VALUES (?, ?, 'x', ?, ?, ?)",
    )
    .bind(id)
    .bind(id)
    .bind(id)
    .bind(root as i64)
    .bind(Utc::now().to_rfc3339())
    .execute(pool)
    .await
    .unwrap();
    let grants = [
        (Feature::ApiClient, Capability::Admin),
        (Feature::Mcp, Capability::Edit),
        (Feature::Agents, Capability::Edit),
    ];
    otto_state::GrantsRepo::new(pool.clone())
        .set_grants(id, &grants)
        .await
        .unwrap();
    let auth = AuthRepo::new(pool.clone());
    auth.issue_api_token(&id.to_string(), Some("ui"))
        .await
        .unwrap()
        .0
}

async fn boot() -> Daemon {
    let tmp = tempfile::tempdir().unwrap();
    let opts = SqliteConnectOptions::new()
        .filename(tmp.path().join("otto.db"))
        .create_if_missing(true)
        .foreign_keys(true)
        .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
        .busy_timeout(std::time::Duration::from_secs(30));
    let pool = SqlitePoolOptions::new()
        .max_connections(4)
        .connect_with(opts)
        .await
        .unwrap();
    otto_state::migrator().run(&pool).await.unwrap();
    let pool: DbPool = pool.into();
    for ws in ["wa", "wb"] {
        sqlx::query(
            "INSERT INTO workspaces (id, name, root_path, settings_json, archived, created_at)
             VALUES (?, ?, '/tmp', '{\"api_client\":{\"allow_local\":true}}', 0, ?)",
        )
        .bind(ws)
        .bind(ws)
        .bind(Utc::now().to_rfc3339())
        .execute(&pool)
        .await
        .unwrap();
    }
    let alice = user(&pool, "alice", true).await;
    let bob = user(&pool, "bob", false).await;
    sqlx::query("INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ('wb', 'bob', 'editor')")
        .execute(&pool)
        .await
        .unwrap();
    let session = SessionsRepo::new(pool.clone())
        .create(NewSession {
            workspace_id: "wb".into(),
            kind: otto_core::domain::SessionKind::Agent,
            provider: "claude".into(),
            title: "Presets".into(),
            cwd: tmp.path().to_string_lossy().to_string(),
            provider_session_id: None,
            connection_id: None,
            created_by: "bob".into(),
            meta: json!({}),
        })
        .await
        .unwrap();
    let (agent, _) = AuthRepo::new(pool.clone())
        .issue_session_api_token(&"bob".to_string(), &session.id)
        .await
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let mut ctx = otto_server::ServerCtx::for_tests(&pool, tmp.path()).await;
    ctx.base_url = base.clone();
    let (api_extras, root_extras) = otto_server::modules::module_routers(&ctx);
    let app = otto_server::build_router(ctx, api_extras, root_extras);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let d = Daemon {
        base,
        http: reqwest::Client::new(),
        pool,
        alice,
        agent,
        bob,
        _tmp: tmp,
    };
    let on = json!({"enabled": true, "tools": ["api_list_presets", "api_get_request"]});
    d.ok("PATCH", &d.alice, "/mcp/otto-server", on).await;
    d
}

/// Answers every request and keeps its `x-internal-token`.
async fn upstream() -> (String, Arc<Mutex<Vec<Option<String>>>>) {
    let seen: Arc<Mutex<Vec<Option<String>>>> = Arc::default();
    let log = seen.clone();
    let app = axum::Router::new().fallback(move |headers: axum::http::HeaderMap| {
        let token = headers
            .get("x-internal-token")
            .map(|v| v.to_str().unwrap().to_string());
        log.lock().unwrap().push(token);
        async { "fine" }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, seen)
}

/// Collection "Orders" of bob's with a folder, a request in each. Returns the
/// ids of the collection and of the requests.
async fn orders(d: &Daemon, upstream: &str) -> (String, Vec<String>) {
    let base = "/workspaces/wb/api-client";
    let id = |v: &Value| v["id"].as_str().unwrap().to_string();
    let path = format!("{base}/collections");
    let top = id(&d.ok("POST", &d.bob, &path, json!({"name": "Orders"})).await);
    let inner = json!({"name": "Admin", "parent_id": top});
    let folder = id(&d.ok("POST", &d.bob, &path, inner).await);
    let mut requests = Vec::new();
    for (name, place) in [("List", &top), ("Close", &folder)] {
        let body = json!({"name": name, "method": "GET", "url": format!("{upstream}/{name}"),
            "collection_id": place});
        let path = format!("{base}/requests");
        requests.push(id(&d.ok("POST", &d.bob, &path, body).await));
    }
    (top, requests)
}

fn jwt(key: &str) -> Value {
    json!({"auth": {"type": "jwt", "algorithm": "HS256", "signing_key": key,
        "key_encoding": "text", "subject": "orders-agent", "expires_in_minutes": 5,
        "claims": "", "header": "x-internal-token", "prefix": ""}})
}

/// `token` was signed with [`KEY`] and is still valid.
fn assert_signed(token: &str) {
    let payload = token.split('.').nth(1).unwrap();
    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .unwrap();
    let payload = String::from_utf8(payload).unwrap();
    assert_eq!(
        otto_apiclient::jwt::sign("HS256", KEY, "text", &payload).unwrap(),
        token
    );
    let claims: Value = serde_json::from_str(&payload).unwrap();
    assert_eq!(claims["sub"], "orders-agent");
    let left = claims["exp"].as_i64().unwrap() - Utc::now().timestamp();
    assert!((200..=300).contains(&left), "{left}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_makes_the_login_and_puts_it_on_a_whole_collection() {
    let d = boot().await;
    let (url, seen) = upstream().await;
    let (_, requests) = orders(&d, &url).await;
    // The person's key, under a name only.
    let env = json!({"name": "dev", "variables": {}, "secret_keys": ["JWT_KEY"],
        "secret_values": {"JWT_KEY": KEY}});
    let env = d
        .ok(
            "POST",
            &d.bob,
            "/workspaces/wb/api-client/environments",
            env,
        )
        .await;

    let args = json!({"workspace_id": "wb", "kind": "auth", "name": "Internal JWT",
        "data": jwt("{{JWT_KEY}}")});
    let (card, made) = d.approved("api_save_preset", args).await;
    assert_eq!(
        card,
        "Save preset 'Internal JWT' (signed token, header x-internal-token)"
    );
    let made = &made["content"];
    assert_eq!(
        (&made["needs_key"], &made["by_agent"]),
        (&json!(false), &json!(true)),
        "{made}"
    );

    // By name, on the collection and its folder.
    let args = json!({"workspace_id": "wb", "preset": "Internal JWT", "collection_id": "Orders"});
    let (card, used) = d.approved("api_use_preset", args).await;
    assert_eq!(card, "Use preset 'Internal JWT' on 2 requests in 'Orders'");
    assert_eq!(
        used["content"]["changed"].as_array().unwrap().len(),
        2,
        "{used}"
    );
    assert_eq!(used["content"]["skipped"], json!([]));

    // The build before presets refuses to send by this marker.
    let path = format!("/workspaces/wb/api-client/requests/{}", requests[1]);
    let stored = d.ok("GET", &d.bob, &path, Value::Null).await;
    let marker = format!("otto.api.saved.{}", made["id"].as_str().unwrap());
    assert_eq!(
        stored["auth"]["saved"],
        json!({"$secret": marker}),
        "{stored}"
    );
    let args = json!({"workspace_id": "wb", "request_id": requests[1]});
    let read = d.invoke("api_get_request", args).await;
    let presets = json!([{"id": made["id"], "kind": "auth", "name": "Internal JWT"}]);
    assert_eq!(read["content"]["presets"], presets, "{read}");

    // The person sends first and so lets the key go to that host; the agent after.
    for (at, id) in requests.iter().enumerate() {
        let path = format!("/workspaces/wb/api-client/requests/{id}/execute");
        let body = json!({"environment_id": env["id"], "confirm_new_host": true});
        let out = d.ok("POST", &d.bob, &path, body).await;
        assert!(!out.to_string().contains(KEY), "{out}");
        let args = json!({"workspace_id": "wb", "request_id": id, "environment_id": env["id"]});
        let (_, sent) = d.approved("api_execute", args).await;
        assert_eq!(sent["content"]["response"]["status"], 200, "{sent}");
        let tokens: Vec<String> = seen.lock().unwrap().iter().flatten().cloned().collect();
        assert_eq!(tokens.len(), 2 * (at + 1));
        for token in &tokens {
            assert_signed(token);
            assert!(!sent.to_string().contains(token.as_str()), "{sent}");
        }
    }

    // A change says how far it reaches.
    let args = json!({"workspace_id": "wb", "preset": "Internal JWT",
        "data": {"auth": {"subject": "orders-agent-2"}}});
    let (card, changed) = d.approved("api_save_preset", args).await;
    assert_eq!(
        card,
        "Change preset 'Internal JWT' (signed token, header x-internal-token). It changes what 2 requests send"
    );
    assert_eq!(changed["content"]["used_by"], 2, "{changed}");
    let args = json!({"workspace_id": "wb", "preset": "Internal JWT"});
    let one = d.invoke("api_list_presets", args).await;
    let auth = &one["content"]["data"]["auth"];
    assert_eq!(
        (&auth["subject"], &auth["signing_key"]),
        (&json!("orders-agent-2"), &json!("{{JWT_KEY}}")),
        "{one}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_login_without_its_key_stops_and_a_passed_key_is_shown_nowhere() {
    let d = boot().await;
    let (url, seen) = upstream().await;
    let (_, requests) = orders(&d, &url).await;
    let args =
        json!({"workspace_id": "wb", "kind": "auth", "name": "Internal JWT", "data": jwt("")});
    let (_, made) = d.approved("api_save_preset", args).await;
    assert_eq!(made["content"]["needs_key"], true, "{made}");
    let note = made["content"]["note"].as_str().unwrap();
    assert!(
        note.contains("Ask the person to enter it on the API page"),
        "{note}"
    );
    let args =
        json!({"workspace_id": "wb", "preset": made["content"]["id"], "request_ids": requests});
    d.approved("api_use_preset", args).await;
    let args = json!({"workspace_id": "wb", "request_id": requests[0]});
    let (_, sent) = d.approved("api_execute", args).await;
    let said = sent.to_string();
    assert!(
        said.contains("The preset “Internal JWT” needs a key."),
        "{said}"
    );
    assert!(said.contains("ask a person"), "{said}");
    assert!(seen.lock().unwrap().is_empty());

    // The agent gives the key itself: kept in the Keychain, shown nowhere.
    let args = json!({"workspace_id": "wb", "preset": "Internal JWT",
        "data": {"auth": {"signing_key": KEY}}});
    let (_, changed) = d.approved("api_save_preset", args.clone()).await;
    assert_eq!(changed["content"]["needs_key"], false, "{changed}");
    let dry = json!({"tool": "otto.api_save_preset", "arguments": args, "dry_run": true});
    let dry = d.ok("POST", &d.agent, "/mcp/otto-tools/invoke", dry).await;
    assert!(!dry.to_string().contains(KEY), "{dry}");
    let row = json!({"tool": "otto_api_save_preset", "arguments": args, "ok": true});
    d.ok("POST", &d.agent, "/mcp/tool-calls", row).await;
    let one = d
        .invoke(
            "api_list_presets",
            json!({"workspace_id": "wb", "preset": "Internal JWT"}),
        )
        .await;
    assert!(!one.to_string().contains(KEY), "{one}");
    assert!(
        one["content"]["data"]["auth"].get("signing_key").is_none(),
        "{one}"
    );
    // It adds no host for it: not sent for the agent, to any host.
    let args = json!({"workspace_id": "wb", "request_id": requests[0], "confirm_new_host": true});
    let (_, sent) = d.approved("api_execute", args).await;
    assert!(sent.to_string().contains("new_host"), "{sent}");
    assert!(seen.lock().unwrap().is_empty());

    // Nothing the daemon stored holds the key.
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE '%fts%'",
    )
    .fetch_all(&d.pool)
    .await
    .unwrap();
    for table in tables {
        let columns: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT name FROM pragma_table_info('{table}')"
        )))
        .fetch_all(&d.pool)
        .await
        .unwrap();
        for column in columns {
            let found: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT count(*) FROM \"{table}\" WHERE instr(CAST(\"{column}\" AS TEXT), ?) > 0"
            )))
            .bind(KEY)
            .fetch_one(&d.pool)
            .await
            .unwrap();
            assert_eq!(found, 0, "{table}.{column} holds the key");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_preset_out_of_reach_is_refused_and_links_are_kept() {
    let d = boot().await;
    let (url, _) = upstream().await;
    let (_, requests) = orders(&d, &url).await;
    let headers = |name: &str| {
        json!({"kind": "headers", "name": name,
            "data": {"headers": [{"key": "x-team", "value": name, "enabled": true}]}})
    };
    let path = "/workspaces/wa/api-client/saved-parts";
    let foreign = d.ok("POST", &d.alice, path, headers("Theirs")).await;
    let path = "/workspaces/wb/api-client/saved-parts";
    d.ok("POST", &d.bob, path, headers("Ours")).await;

    // A program of an agent waits for a person's yes, and the answer says so.
    let args = json!({"workspace_id": "wb", "kind": "script", "name": "Sign", "lang": "go",
        "data": {"code": "package main\nfunc main() {}\n"}});
    let (_, script) = d.approved("api_save_preset", args).await;
    let script = &script["content"];
    assert_eq!(script["program"]["state"], "needs_approval", "{script}");
    let note = script["note"].as_str().unwrap();
    assert!(
        note.contains("Ask the person") && note.contains("choose Run script"),
        "{note}"
    );
    let id = script["id"].as_str().unwrap();
    let path = format!("/workspaces/wb/api-client/saved-parts/{id}");
    assert_eq!(d.send("DELETE", &d.agent, &path, None).await.0, 403);
    d.ok("DELETE", &d.bob, &path, Value::Null).await;

    // Not listed, not by id, not by name, not on a save.
    let listed = d
        .invoke("api_list_presets", json!({"workspace_id": "wb"}))
        .await;
    let names: Vec<&Value> = listed["content"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| &p["name"])
        .collect();
    assert_eq!(names, [&json!("Ours")], "{listed}");
    for preset in [foreign["id"].clone(), json!("Theirs")] {
        let args = json!({"workspace_id": "wb", "preset": preset, "request_ids": requests});
        let out = d.invoke("api_use_preset", args).await;
        assert_ne!(out["executed"], true, "{out}");
        assert_ne!(out["decision"], "pending_approval", "{out}");
    }
    let base = json!({"workspace_id": "wb", "request_id": requests[0], "name": "List",
        "method": "GET", "url": format!("{url}/List")});
    let with = |more: Value| {
        let mut args = base.clone();
        args.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        args
    };
    let (_, out) = d
        .approved(
            "api_upsert_request",
            with(json!({"presets": [foreign["id"]]})),
        )
        .await;
    assert_eq!(out["is_error"], true, "{out}");

    let (card, out) = d
        .approved("api_upsert_request", with(json!({"presets": ["Ours"]})))
        .await;
    assert!(card.contains("with the presets Ours"), "{card}");
    assert_eq!(out["content"]["presets"][0]["name"], "Ours", "{out}");
    // Extras that don't name presets take none away.
    let more = json!({"extras": {"v": 1, "docs_md": "Lists them"}});
    let (_, out) = d.approved("api_upsert_request", with(more)).await;
    assert_eq!(out["content"]["presets"][0]["name"], "Ours", "{out}");
    let (_, out) = d
        .approved("api_upsert_request", with(json!({"presets": []})))
        .await;
    assert_eq!(out["content"]["presets"], json!([]), "{out}");
}
