//! GitHub Actions through the REAL daemon router (auth middleware + feature
//! guard + the governed `POST /mcp/otto-tools/invoke`): an agent session's
//! `otto.gha_action` files an approval card naming the connection and what
//! runs, and reaches nothing until a person approves; the agent's own
//! credential is refused at the route; the approved call then runs AS THE
//! PERSON. No GitHub is contacted: the person's git account has no token in
//! the Keychain, so the approved call stops at "no token" — a person's error,
//! not the agent refusal.

use chrono::Utc;
use otto_rbac::AuthRepo;
use otto_server::ServerCtx;
use otto_state::{NewSession, SessionsRepo};
use serde_json::{json, Value};

struct Daemon {
    base: String,
    human: String,
    agent: String,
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
        let (st, env) = self
            .send(
                "POST",
                &self.agent,
                "/mcp/otto-tools/invoke",
                Some(json!({"tool": format!("otto.{tool}"), "arguments": args, "wait_seconds": 0})),
            )
            .await;
        assert_eq!(st, 200, "invoke {tool}: {env}");
        env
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
    // Alice's github.com account; its token is NOT in the Keychain.
    sqlx::query("INSERT INTO git_accounts (id, user_id, provider, label, username, token_ref, created_at) VALUES ('acc1', 'alice', 'github', 'work', 'dev1', 'gha-governed-missing', ?)")
        .bind(&now).execute(&pool).await.unwrap();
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
        http: reqwest::Client::new(),
        _tmp: tmp,
    };
    let (st, body) = d
        .send(
            "PATCH",
            &d.human,
            "/mcp/otto-server",
            Some(json!({"enabled": true, "tools": ["gha_list_runs", "gha_get_run", "gha_action"]})),
        )
        .await;
    assert_eq!(st, 200, "{body}");
    d
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agents_rerun_waits_for_a_person_then_runs_as_that_person() {
    let d = boot().await;
    let (st, c) = d
        .send(
            "POST",
            &d.human,
            "/gha/connections",
            Some(json!({"account_id": "acc1", "name": "work", "repos": ["acme/shop"]})),
        )
        .await;
    assert_eq!(st, 201, "{c}");
    let id = c["id"].as_str().unwrap().to_string();
    // A connection write is a person's.
    let (st, _) = d
        .send(
            "POST",
            &d.agent,
            "/gha/connections",
            Some(json!({"account_id": "acc1", "repos": ["acme/shop"]})),
        )
        .await;
    assert_eq!(st, 403);

    // The connections list is a read: no card.
    let env = d.agent_invoke("gha_list_runs", json!({})).await;
    assert_eq!(env["executed"], true, "{env}");
    assert_eq!(env["content"][0]["name"], "work", "{env}");

    // The action: a card naming the connection and what runs.
    let args = json!({"connection_id": "work", "repo": "acme/shop", "action": "rerun_failed",
        "workflow": "CI", "run_id": 42, "debug": true});
    let env = d.agent_invoke("gha_action", args.clone()).await;
    assert_eq!(env["decision"], "pending_approval", "{env}");
    let (_, pending) = d
        .send("GET", &d.human, "/mcp/approvals?status=pending", None)
        .await;
    let detail = pending[0]["detail"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(
        detail.contains("GitHub Actions connection 'work'"),
        "{detail}"
    );
    assert!(
        detail.contains("rerun failed 'CI' run 42") && detail.contains("debug logging"),
        "{detail}"
    );

    // The agent's own credential is refused at the route.
    let (st, body) = d
        .send(
            "POST",
            &d.agent,
            &format!("/gha/connections/{id}/action"),
            Some(
                json!({"repo": "acme/shop", "action": "rerun", "run_id": 42, "confirm_name": "CI"}),
            ),
        )
        .await;
    assert_eq!(st, 403, "{body}");

    // A person approves; the retried call runs as the person (and stops at
    // the missing token — no GitHub here).
    let appr = env["approval_id"].as_str().unwrap();
    let (st, body) = d
        .send(
            "POST",
            &d.human,
            &format!("/mcp/approvals/{appr}/decide"),
            Some(json!({"approved": true})),
        )
        .await;
    assert_eq!(st, 200, "{body}");
    let env = d.agent_invoke("gha_action", args).await;
    let text = env.to_string();
    assert!(
        text.contains("no token in the Keychain"),
        "ran as the person: {env}"
    );
    assert!(!text.contains("agent"), "not the agent refusal: {env}");
}
