//! Argo CD through the REAL daemon router (auth middleware + feature guard +
//! the governed `POST /mcp/otto-tools/invoke`), an Otto agent session calling
//! `otto_argocd_*` as `ottod mcp-tools` proxies it, against a stand-in Argo CD
//! on loopback that records every request.
//!
//! What it pins:
//! - reads need no approval and take a connection by name;
//! - `argocd_action` files an approval card (naming the PRODUCTION
//!   connection and what is sent) and sends nothing until a person approves;
//!   the approved call then runs AS THE PERSON (the route refuses the
//!   agent's own credential, which stays refused when called directly);
//! - an auto-approve rule narrowed with `args_match` runs only the calls it
//!   names, and the rule view says whether it reaches production;
//! - a token with a write grant gets the same card: only a person or a rule
//!   that covers the call runs it (other writes keep the grant).

use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::http::{Method, Uri};
use axum::response::IntoResponse;
use chrono::Utc;
use otto_rbac::AuthRepo;
use otto_server::ServerCtx;
use otto_state::{NewSession, SessionsRepo};
use serde_json::{json, Value};

type Seen = Arc<Mutex<Vec<(String, String, Value)>>>;

/// A stand-in Argo CD: one application, `shop`; every request recorded.
async fn argo() -> (u16, Seen) {
    let seen: Seen = Arc::default();
    let log = seen.clone();
    let app = axum::Router::new().fallback(move |method: Method, uri: Uri, body: Bytes| {
        let log = log.clone();
        async move {
            let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let path = uri.path().to_string();
            log.lock()
                .unwrap()
                .push((method.to_string(), path.clone(), body));
            let app = json!({"metadata": {"name": "shop"}, "spec": {"project": "team"},
                "status": {"sync": {"status": "Synced"}, "health": {"status": "Healthy"}}});
            let reply = match path.as_str() {
                "/api/v1/applications" => json!({"items": [app]}),
                _ => app,
            };
            ([("content-type", "application/json")], reply.to_string()).into_response()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (port, seen)
}

struct Daemon {
    base: String,
    human: String,
    agent: String,
    sid: String,
    http: reqwest::Client,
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
        let m = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
        let mut req = self
            .http
            .request(m, format!("{}/api/v1{path}", self.base))
            .bearer_auth(token);
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.unwrap();
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn agent_invoke(&self, tool: &str, args: Value) -> Value {
        self.invoke_as(&self.agent, tool, args).await
    }

    async fn invoke_as(&self, token: &str, tool: &str, args: Value) -> Value {
        let (st, env) = self
            .send(
                "POST",
                token,
                "/mcp/otto-tools/invoke",
                Some(json!({"tool": format!("otto.{tool}"), "arguments": args, "wait_seconds": 0})),
            )
            .await;
        assert_eq!(st, 200, "invoke {tool}: {env}");
        env
    }

    async fn connection(&self, name: &str, port: u16, env: &str) -> String {
        let (st, c) = self
            .send(
                "POST",
                &self.human.clone(),
                "/argocd/connections",
                Some(
                    json!({"name": name, "url": format!("http://127.0.0.1:{port}/"),
                    "token": "tok", "environment": env, "allow_private": true}),
                ),
            )
            .await;
        assert_eq!(st, 201, "{c}");
        c["id"].as_str().unwrap().to_string()
    }
}

async fn boot() -> Daemon {
    let tmp = tempfile::tempdir().unwrap();
    let pool = otto_state::db::test_pool().await;
    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, display_name, is_root, created_at) VALUES ('alice', 'alice', 'x', 'Alice', 1, ?)")
        .bind(&now).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO workspaces (id, name, root_path, settings_json, archived, created_at) VALUES ('ws1', 'ws', '/tmp', '{}', 0, ?)")
        .bind(&now).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ('ws1', 'alice', 'admin')")
        .execute(&pool).await.unwrap();
    let session = SessionsRepo::new(pool.clone())
        .create(NewSession {
            workspace_id: "ws1".into(),
            kind: otto_core::domain::SessionKind::Agent,
            provider: "claude".into(),
            title: "Deploy".into(),
            cwd: tmp.path().to_string_lossy().to_string(),
            provider_session_id: None,
            connection_id: None,
            created_by: "alice".into(),
            meta: json!({}),
        })
        .await
        .unwrap();
    let auth = AuthRepo::new(pool.clone());
    let (human, _) = auth
        .issue_api_token(&"alice".to_string(), Some("ui"))
        .await
        .unwrap();
    let (agent, _) = auth
        .issue_session_api_token(&"alice".to_string(), &session.id)
        .await
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let mut ctx = ServerCtx::for_tests(&pool, tmp.path()).await;
    ctx.base_url = base.clone();
    let (api_extras, root_extras) = otto_server::modules::module_routers(&ctx);
    let app = otto_server::build_router(ctx, api_extras, root_extras);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let d = Daemon {
        base,
        human,
        agent,
        sid: session.id.clone(),
        http: reqwest::Client::new(),
        _tmp: tmp,
    };
    // The operator exposes the action (writes are off by default).
    let (st, body) = d
        .send("PATCH", &d.human.clone(), "/mcp/otto-server",
            Some(json!({"enabled": true, "tools": ["argocd_list_apps", "argocd_get_app", "argocd_action", "send_message"]})))
        .await;
    assert_eq!(st, 200, "{body}");
    d
}

fn writes(seen: &Seen) -> Vec<(String, String, Value)> {
    seen.lock()
        .unwrap()
        .iter()
        .filter(|(m, ..)| m != "GET")
        .cloned()
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agents_sync_waits_for_a_person_then_runs_as_that_person() {
    let d = boot().await;
    let (port, seen) = argo().await;
    let id = d.connection("cd-prod", port, "prod").await;

    // Reads: no approval, the connection by name.
    let env = d.agent_invoke("argocd_list_apps", json!({})).await;
    assert_eq!(env["executed"], true, "{env}");
    let env = d
        .agent_invoke(
            "argocd_get_app",
            json!({"connection_id": "cd-prod", "app": "shop"}),
        )
        .await;
    assert_eq!(env["executed"], true, "{env}");
    assert_eq!(env["content"]["health"], "Healthy", "{env}");

    // The action: a card, nothing sent.
    let args = json!({"connection_id": id, "app": "shop", "action": "sync", "prune": true});
    let env = d.agent_invoke("argocd_action", args.clone()).await;
    assert_eq!(env["decision"], "pending_approval", "{env}");
    assert!(writes(&seen).is_empty());
    let (_, pending) = d
        .send(
            "GET",
            &d.human.clone(),
            "/mcp/approvals?status=pending",
            None,
        )
        .await;
    let detail = pending[0]["detail"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(
        detail.starts_with("PRODUCTION · Argo CD connection 'cd-prod'"),
        "{detail}"
    );
    assert!(
        detail.contains("sync on application 'shop'") && detail.contains("PRUNE"),
        "{detail}"
    );

    // The agent's own credential is refused at the route, confirmation or not.
    let (st, _) = d
        .send(
            "POST",
            &d.agent.clone(),
            &format!("/argocd/connections/{id}/apps/shop/sync"),
            Some(json!({"confirm_name": "shop"})),
        )
        .await;
    assert_eq!(st, 403);
    assert!(writes(&seen).is_empty());

    // A person approves; the retried call runs as the person.
    let appr = env["approval_id"].as_str().unwrap();
    let (st, body) = d
        .send(
            "POST",
            &d.human.clone(),
            &format!("/mcp/approvals/{appr}/decide"),
            Some(json!({"approved": true})),
        )
        .await;
    assert_eq!(st, 200, "{body}");
    let env = d.agent_invoke("argocd_action", args).await;
    assert_eq!(env["executed"], true, "{env}");
    assert!(
        env["content"]["message"]
            .as_str()
            .unwrap_or_default()
            .starts_with("sync sent"),
        "{env}"
    );
    assert_eq!(
        writes(&seen),
        vec![(
            "POST".to_string(),
            "/api/v1/applications/shop/sync".to_string(),
            json!({"name": "shop", "prune": true, "dryRun": false})
        )]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_narrowed_rule_auto_approves_only_what_it_names() {
    let d = boot().await;
    let (port, seen) = argo().await;
    let prod = d.connection("cd-prod", port, "prod").await;
    let dev = d.connection("cd-dev", port, "dev").await;
    let human = d.human.clone();

    // Narrowing is checked: a real argument, a value, a per-tool rule.
    for bad in [
        json!({"scope": "global", "target_kind": "tool", "target": "argocd_action", "allow_irreversible": true, "args_match": {"cluster": "x"}}),
        json!({"scope": "global", "target_kind": "tool", "target": "argocd_action", "allow_irreversible": true, "args_match": {"app": " "}}),
        json!({"scope": "global", "target_kind": "category", "target": "Argo CD", "args_match": {"app": "shop"}}),
    ] {
        let (st, body) = d
            .send("POST", &human, "/mcp/auto-approve", Some(bad.clone()))
            .await;
        assert_eq!(st, 400, "{bad}: {body}");
    }

    let (st, rule) = d
        .send("POST", &human, "/mcp/auto-approve", Some(json!({
            "scope": "global", "target_kind": "tool", "target": "argocd_action", "allow_irreversible": true,
            "name": "Agents refresh shop on dev",
            "args_match": {"connection_id": dev, "app": "shop", "action": "refresh"}})))
        .await;
    assert_eq!(st, 201, "{rule}");
    assert_eq!(rule["args_match"]["app"], "shop");
    assert_eq!(rule["includes_production"], false, "{rule}");
    // A second, broader rule for the same tool can exist beside it…
    let (st, broad) = d
        .send("POST", &human, "/mcp/auto-approve", Some(json!({
            "scope": "global", "target_kind": "tool", "target": "argocd_action", "allow_irreversible": true,
            "enabled": false, "args_match": {"app": "shop"}})))
        .await;
    assert_eq!(st, 201, "{broad}");
    // …and says it reaches production (no connection named; one is prod).
    assert_eq!(broad["includes_production"], true, "{broad}");

    let refresh = |conn: &str, app: &str, action: &str| json!({"connection_id": conn, "app": app, "action": action});
    let env = d
        .agent_invoke("argocd_action", refresh(&dev, "shop", "refresh"))
        .await;
    assert_eq!(env["executed"], true, "{env}");
    assert_eq!(
        env["auto_approved_by"]["name"], "Agents refresh shop on dev",
        "{env}"
    );
    // Resolved by name too: the rule matches the resolved id.
    let env = d
        .agent_invoke("argocd_action", refresh("cd-dev", "shop", "refresh"))
        .await;
    assert_eq!(env["executed"], true, "{env}");
    for other in [
        refresh(&prod, "shop", "refresh"),
        refresh(&dev, "billing", "refresh"),
        refresh(&dev, "shop", "sync"),
    ] {
        let env = d.agent_invoke("argocd_action", other.clone()).await;
        assert_eq!(env["decision"], "pending_approval", "{other}: {env}");
    }
    let sent: Vec<String> = writes(&seen)
        .iter()
        .map(|(m, p, _)| format!("{m} {p}"))
        .collect();
    assert!(
        sent.is_empty(),
        "a refresh is a GET; nothing else ran: {sent:?}"
    );
    let refreshes = seen
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, p, _)| p == "/api/v1/applications/shop")
        .count();
    assert_eq!(refreshes, 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_token_with_a_write_grant_still_asks_unless_a_rule_covers_the_call() {
    let d = boot().await;
    let (port, seen) = argo().await;
    let prod = d.connection("cd-prod", port, "prod").await;
    let dev = d.connection("cd-dev", port, "dev").await;
    let human = d.human.clone();
    // Minted without a scope: every enabled tool, writes allowed.
    let (st, minted) = d
        .send(
            "POST",
            &human,
            "/mcp/tokens",
            Some(json!({"label": "automation"})),
        )
        .await;
    assert_eq!(st, 200, "{minted}");
    let token = minted["token"].as_str().unwrap().to_string();
    let action =
        |conn: &str, action: &str| json!({"connection_id": conn, "app": "shop", "action": action});

    // A production sync: a card, nothing sent.
    let env = d
        .invoke_as(&token, "argocd_action", action(&prod, "sync"))
        .await;
    assert_eq!(env["decision"], "pending_approval", "{env}");
    assert!(writes(&seen).is_empty());

    // A rule narrowed to dev runs that call, audited as auto-approved…
    let (st, rule) = d
        .send(
            "POST",
            &human,
            "/mcp/auto-approve",
            Some(json!({
            "scope": "global", "target_kind": "tool", "target": "argocd_action",
            "allow_irreversible": true, "args_match": {"connection_id": dev, "app": "shop"}})),
        )
        .await;
    assert_eq!(st, 201, "{rule}");
    let env = d
        .invoke_as(&token, "argocd_action", action(&dev, "sync"))
        .await;
    assert_eq!(env["executed"], true, "{env}");
    assert_eq!(env["auto_approved_by"]["id"], rule["id"], "{env}");
    assert_eq!(writes(&seen).len(), 1);
    // …and not the one it does not name.
    let env = d
        .invoke_as(&token, "argocd_action", action(&prod, "rollback"))
        .await;
    assert_eq!(env["decision"], "pending_approval", "{env}");
    assert_eq!(writes(&seen).len(), 1);

    let (_, rows) = d
        .send("GET", &human, "/mcp/audit?tool=otto.argocd_action", None)
        .await;
    let mut decisions: Vec<&str> = rows
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["decision"].as_str())
        .collect();
    decisions.sort();
    assert_eq!(
        decisions,
        ["auto_approved", "pending_approval", "pending_approval"],
        "{rows}"
    );

    // Another write keeps the token's grant: it runs, no card.
    let env = d
        .invoke_as(
            &token,
            "send_message",
            json!({"session_id": d.sid, "text": "hi"}),
        )
        .await;
    assert_ne!(env["decision"], "pending_approval", "{env}");
    assert_eq!(env["executed"], true, "{env}");
}
