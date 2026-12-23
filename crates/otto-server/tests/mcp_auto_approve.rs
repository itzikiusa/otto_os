//! MCP auto-approve rules — end-to-end through the REAL daemon router on a
//! loopback port (production auth middleware + feature guard + the governed
//! `POST /mcp/otto-tools/invoke` choke point), playing an Otto agent session
//! calling `otto_create_pr` exactly as `ottod mcp-tools` proxies it.
//!
//! What it pins:
//! - no rule ⇒ `create_pr` opens a pending approval and does NOT execute;
//! - a rule (tool / category, global / workspace / session) ⇒ the call
//!   executes with no approval enqueued, audited `auto_approved` with a reason
//!   naming the rule; a rule for another workspace never applies;
//! - the irreversible guardrail: a category rule never covers `merge_pr`, a
//!   per-tool rule needs `allow_irreversible`, and the compat shim refuses it;
//! - deleting the rule restores the approval gate.

use std::sync::Arc;

use chrono::Utc;
use otto_core::Id;
use otto_rbac::AuthRepo;
use otto_server::ServerCtx;
use otto_state::{DbPool, NewSession, SessionsRepo};
use serde_json::{json, Value};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use tokio::sync::broadcast;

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
    /// alice's own (human) API token — root, MCP Admin.
    human: String,
    /// The managed token of alice's agent session `sid` in ws1 (what an Otto
    /// session's `ottod mcp-tools` presents).
    agent: String,
    sid: Id,
    http: reqwest::Client,
    /// The daemon's database (query-budget probes: `DbPool::op_count`).
    pool: DbPool,
    /// The daemon's event bus (stands in for ottod's approval-change hook).
    events: broadcast::Sender<otto_core::event::Event>,
    _tmp: tempfile::TempDir,
}

async fn boot() -> Daemon {
    let tmp = tempfile::tempdir().unwrap();
    let pool = file_pool(tmp.path()).await;
    seed_user(&pool, "alice", true).await;
    seed_workspace(&pool, "ws1", "alice").await;
    seed_workspace(&pool, "ws2", "alice").await;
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
    let s = SessionsRepo::new(pool.clone())
        .create(NewSession {
            workspace_id: "ws1".into(),
            kind: otto_core::domain::SessionKind::Agent,
            provider: "claude".into(),
            title: "Ship the fix".into(),
            cwd: repo_dir.to_string_lossy().to_string(),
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
        .issue_session_api_token(&"alice".to_string(), &s.id)
        .await
        .unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    let ctx = test_ctx(&pool, base.clone(), tmp.path()).await;
    let events = ctx.events.clone();
    let (api_extras, root_extras) = otto_server::modules::module_routers(&ctx);
    let app = otto_server::build_router(ctx, api_extras, root_extras);
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let d = Daemon {
        base,
        human,
        agent,
        sid: s.id,
        http: reqwest::Client::new(),
        pool: pool.clone(),
        events,
        _tmp: tmp,
    };
    // The operator exposes the PR tools (create_pr / merge_pr are off by default).
    let (st, body) = d
        .send("PATCH", &d.human.clone(), "/mcp/otto-server",
              Some(json!({"enabled": true, "tools": ["create_pr", "comment_pr", "merge_pr", "list_repos"]})))
        .await;
    assert_eq!(st, 200, "enable tools: {body}");
    d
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

    /// The agent session's governed call — what stdio `otto_<tool>` proxies to.
    async fn agent_invoke(&self, tool: &str, args: Value) -> Value {
        let (st, body) = self
            .send(
                "POST",
                &self.agent,
                "/mcp/otto-tools/invoke",
                Some(json!({"tool": format!("otto.{tool}"), "arguments": args})),
            )
            .await;
        assert_eq!(st, 200, "invoke {tool}: {body}");
        body
    }

    async fn rule(&self, body: Value) -> (u16, Value) {
        self.send("POST", &self.human, "/mcp/auto-approve", Some(body))
            .await
    }

    async fn pending_approvals(&self) -> Vec<Value> {
        let (st, body) = self
            .send("GET", &self.human, "/mcp/approvals?status=pending", None)
            .await;
        assert_eq!(st, 200, "approvals: {body}");
        body.as_array().cloned().unwrap_or_default()
    }

    /// Newest audit row for an otto.* tool.
    async fn last_audit(&self, tool: &str) -> Value {
        let (st, body) = self
            .send(
                "GET",
                &self.human,
                &format!("/mcp/audit?tool=otto.{tool}"),
                None,
            )
            .await;
        assert_eq!(st, 200, "audit: {body}");
        body.as_array()
            .and_then(|rows| rows.first().cloned())
            .unwrap_or_else(|| panic!("no audit row for {tool}: {body}"))
    }
}

fn pr_args() -> Value {
    json!({"repo_id": "repo1", "title": "Fix the report", "description": "Body",
           "source_branch": "fix/report", "target_branch": "main"})
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn create_pr_without_a_rule_enqueues_an_approval() {
    let d = boot().await;
    let env = d.agent_invoke("create_pr", pr_args()).await;
    assert_eq!(env["decision"], "pending_approval", "{env}");
    assert_eq!(env["executed"], false);
    let pending = d.pending_approvals().await;
    assert_eq!(pending.len(), 1, "{pending:?}");
    assert_eq!(pending[0]["tool"], "otto.create_pr");
    // The card names the repository, not its id.
    assert_eq!(
        pending[0]["detail"],
        "Open a PR on repo demo (workspace: ws): Fix the report (fix/report → main)"
    );
    assert_eq!(
        d.last_audit("create_pr").await["decision"],
        "pending_approval"
    );
    // The card names the requesting session; the audit row carries the
    // session and the call's resolved workspace.
    assert_eq!(pending[0]["requested_by_session_id"], d.sid.as_str());
    let audit = d.last_audit("create_pr").await;
    assert_eq!(audit["caller_session_id"], d.sid.as_str(), "{audit}");
    assert_eq!(audit["workspace_id"], "ws1", "{audit}");
    // A retry while it is still waiting reuses the same card.
    let again = d.agent_invoke("create_pr", pr_args()).await;
    assert_eq!(again["decision"], "pending_approval", "{again}");
    assert_eq!(again["approval_id"], env["approval_id"], "{again}");
    assert_eq!(d.pending_approvals().await.len(), 1, "no duplicate card");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_approved_create_pr_runs_without_an_approval_and_is_audited() {
    let d = boot().await;
    let (st, rule) = d
        .rule(
            json!({"scope": "global", "target_kind": "tool", "target": "otto.create_pr",
                     "name": "Agents open PRs"}),
        )
        .await;
    assert_eq!(st, 201, "{rule}");
    assert_eq!(rule["target"], "create_pr");

    let env = d.agent_invoke("create_pr", pr_args()).await;
    // It went past the gate and EXECUTED (the self-call to the git route then
    // fails — the seeded repo has no remote — which is irrelevant here).
    assert_eq!(env["executed"], true, "{env}");
    assert_ne!(env["decision"], "pending_approval");
    assert_eq!(env["auto_approved_by"]["name"], "Agents open PRs", "{env}");
    assert!(
        d.pending_approvals().await.is_empty(),
        "no approval may be enqueued"
    );

    let row = d.last_audit("create_pr").await;
    assert_eq!(row["decision"], "auto_approved", "{row}");
    let reason = row["decision_reason"].as_str().unwrap_or_default();
    assert!(
        reason.starts_with("auto-approved by policy 'Agents open PRs'"),
        "{reason}"
    );
    assert!(row["approval_id"].is_null());

    // The status catalog shows it as auto-approved everywhere.
    let (_, status) = d.send("GET", &d.human, "/mcp/otto-server", None).await;
    let tool = status["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "otto.create_pr")
        .unwrap()
        .clone();
    assert_eq!(tool["approval_exempt"], true, "{tool}");
    assert_eq!(tool["auto_approved_by"][0]["id"], rule["id"]);
    // The facts the Access list words come from (`outward::effect`).
    assert_eq!(tool["gated"], true, "{tool}");
    assert_eq!(tool["session_writer"], false, "{tool}");
    assert!(tool["asks_when"].is_null(), "{tool}");
    assert_eq!(tool["tokens_skip_approval"], 0, "{tool}");

    // Deleting the rule restores the gate.
    let id = rule["id"].as_str().unwrap();
    let (st, _) = d
        .send("DELETE", &d.human, &format!("/mcp/auto-approve/{id}"), None)
        .await;
    assert_eq!(st, 204);
    let env = d.agent_invoke("create_pr", pr_args()).await;
    assert_eq!(env["decision"], "pending_approval", "{env}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scoped_and_category_rules_apply_only_where_they_say() {
    let d = boot().await;
    // A Git-category rule for ANOTHER workspace: the PR lands in ws1 → gated.
    let (st, other) = d
        .rule(json!({"scope": "workspace", "workspace_id": "ws2", "target_kind": "category", "target": "Git"}))
        .await;
    assert_eq!(st, 201, "{other}");
    let env = d.agent_invoke("create_pr", pr_args()).await;
    assert_eq!(env["decision"], "pending_approval", "{env}");

    // The same rule for THIS session → auto-approved, naming the session rule.
    let (st, mine) = d
        .rule(json!({"scope": "session", "session_id": d.sid, "target_kind": "category", "target": "Git"}))
        .await;
    assert_eq!(st, 201, "{mine}");
    let mut args = pr_args();
    args["title"] = json!("Another PR"); // fresh args: not the pending approval's hash
    let env = d.agent_invoke("create_pr", args).await;
    assert_eq!(env["executed"], true, "{env}");
    assert_eq!(env["auto_approved_by"]["id"], mine["id"], "{env}");
    assert_eq!(d.last_audit("create_pr").await["decision"], "auto_approved");

    // Workspace scope: the repo's workspace (ws1) — resolved from the repo.
    let (st, ws_rule) = d
        .rule(json!({"scope": "workspace", "workspace_id": "ws1", "target_kind": "tool", "target": "comment_pr"}))
        .await;
    assert_eq!(st, 201, "{ws_rule}");
    // Both the session's Git rule and the workspace's comment_pr rule cover
    // it: the most specific scope (the session) is the one recorded…
    let env = d
        .agent_invoke(
            "comment_pr",
            json!({"repo_id": "demo", "number": 7, "body": "LGTM"}),
        )
        .await;
    assert_eq!(env["auto_approved_by"]["id"], mine["id"], "{env}");
    // …and without it the workspace rule (resolved via the repo's workspace).
    let (st, _) = d
        .send(
            "DELETE",
            &d.human,
            &format!("/mcp/auto-approve/{}", mine["id"].as_str().unwrap()),
            None,
        )
        .await;
    assert_eq!(st, 204);
    let env = d
        .agent_invoke(
            "comment_pr",
            json!({"repo_id": "demo", "number": 8, "body": "LGTM"}),
        )
        .await;
    assert_eq!(env["auto_approved_by"]["id"], ws_rule["id"], "{env}");

    // Validation: a duplicate is a 409; a global rule with a workspace is a 400.
    let (st, _) = d
        .rule(json!({"scope": "workspace", "workspace_id": "ws2", "target_kind": "category", "target": "Git"}))
        .await;
    assert_eq!(st, 409);
    let (st, _) = d
        .rule(json!({"scope": "global", "workspace_id": "ws1", "target_kind": "tool", "target": "create_pr"}))
        .await;
    assert_eq!(st, 400);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn irreversible_merge_needs_a_per_tool_rule_and_the_second_toggle() {
    let d = boot().await;
    let (st, _) = d
        .rule(json!({"scope": "global", "target_kind": "category", "target": "Git"}))
        .await;
    assert_eq!(st, 201);
    // The Git category covers create_pr but never the irreversible merge.
    let env = d
        .agent_invoke("merge_pr", json!({"repo_id": "repo1", "number": 3}))
        .await;
    assert_eq!(env["decision"], "pending_approval", "{env}");

    // A per-tool rule without the second toggle is refused…
    let (st, body) = d
        .rule(json!({"scope": "global", "target_kind": "tool", "target": "merge_pr"}))
        .await;
    assert_eq!(st, 400, "{body}");
    // …a category rule can never carry it…
    let (st, _) = d
        .rule(
            json!({"scope": "workspace", "workspace_id": "ws1", "target_kind": "category",
                     "target": "Git", "allow_irreversible": true}),
        )
        .await;
    assert_eq!(st, 400);
    // …and the legacy compat shim cannot add it either.
    let (st, _) = d
        .send(
            "PATCH",
            &d.human,
            "/mcp/otto-server",
            Some(json!({"approval_exempt_tools": ["merge_pr"]})),
        )
        .await;
    assert_eq!(st, 400);

    // With the explicit acknowledgement it is auto-approved.
    let (st, rule) = d
        .rule(json!({"scope": "global", "target_kind": "tool", "target": "merge_pr", "allow_irreversible": true}))
        .await;
    assert_eq!(st, 201, "{rule}");
    let env = d
        .agent_invoke("merge_pr", json!({"repo_id": "repo1", "number": 4}))
        .await;
    assert_eq!(env["executed"], true, "{env}");
    let row = d.last_audit("merge_pr").await;
    assert_eq!(row["decision"], "auto_approved");
    assert!(
        row["decision_reason"]
            .as_str()
            .unwrap()
            .contains("irreversible allowed"),
        "{row}"
    );

    // Only a person may change rules: the agent session's own credential
    // (which authorizes as its root owner) cannot auto-approve its calls —
    // neither through the rules API nor the compat shim.
    let (st, _) = d
        .send(
            "POST",
            &d.agent,
            "/mcp/auto-approve",
            Some(json!({"scope": "global", "target_kind": "tool", "target": "comment_pr"})),
        )
        .await;
    assert_eq!(st, 403, "agent minted a rule");
    let id = rule["id"].as_str().unwrap();
    let (st, _) = d
        .send(
            "PATCH",
            &d.agent,
            &format!("/mcp/auto-approve/{id}"),
            Some(json!({"enabled": false})),
        )
        .await;
    assert_eq!(st, 403);
    let (st, _) = d
        .send("DELETE", &d.agent, &format!("/mcp/auto-approve/{id}"), None)
        .await;
    assert_eq!(st, 403);
    let (st, _) = d
        .send(
            "PATCH",
            &d.agent,
            "/mcp/otto-server",
            Some(json!({"approval_exempt_tools": ["comment_pr"]})),
        )
        .await;
    assert_eq!(st, 403);
    // Reading them is fine.
    let (st, _) = d.send("GET", &d.agent, "/mcp/auto-approve", None).await;
    assert_eq!(st, 200);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compat_shim_and_disabling_a_tool_drop_its_per_tool_rules() {
    let d = boot().await;
    let (st, status) = d
        .send(
            "PATCH",
            &d.human,
            "/mcp/otto-server",
            Some(json!({"approval_exempt_tools": ["otto.create_pr"]})),
        )
        .await;
    assert_eq!(st, 200, "{status}");
    assert_eq!(status["approval_exempt_tools"], json!(["create_pr"]));
    let (_, list) = d.send("GET", &d.human, "/mcp/auto-approve", None).await;
    assert_eq!(list["rules"].as_array().unwrap().len(), 1, "{list}");
    assert!(list["categories"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["category"] == "Git"));

    // Disabling create_pr drops its rule: re-enabling starts gated.
    let (st, _) = d
        .send(
            "PATCH",
            &d.human,
            "/mcp/otto-server",
            Some(json!({"tools": ["comment_pr", "list_repos"]})),
        )
        .await;
    assert_eq!(st, 200);
    let (_, list) = d.send("GET", &d.human, "/mcp/auto-approve", None).await;
    assert!(list["rules"].as_array().unwrap().is_empty(), "{list}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_credential_cannot_decide_approvals_but_its_owner_can() {
    let d = boot().await;
    let env = d.agent_invoke("create_pr", pr_args()).await;
    assert_eq!(env["decision"], "pending_approval", "{env}");
    let id = env["approval_id"].as_str().unwrap().to_string();

    // The agent session that raised it cannot approve (or deny) it.
    let (st, body) = d
        .send(
            "POST",
            &d.agent,
            &format!("/mcp/approvals/{id}/decide"),
            Some(json!({"approved": true})),
        )
        .await;
    assert_eq!(st, 403, "agent approved its own request: {body}");
    let (st, _) = d
        .send(
            "POST",
            &d.agent,
            &format!("/mcp/approvals/{id}/decide"),
            Some(json!({"approved": false})),
        )
        .await;
    assert_eq!(st, 403);
    assert_eq!(d.pending_approvals().await.len(), 1, "still pending");
    // Nor can it start (or end) a server's OAuth sign-in.
    for (m, path) in [
        ("POST", "/mcp/servers/s1/oauth/start"),
        ("DELETE", "/mcp/servers/s1/oauth"),
    ] {
        let (st, body) = d.send(m, &d.agent, path, Some(json!({}))).await;
        assert_eq!(st, 403, "{m} {path}: {body}");
    }

    // The human owner approves their own agent's request — the normal flow —
    // and the agent's identical retry then executes on that approval.
    let (st, body) = d
        .send(
            "POST",
            &d.human,
            &format!("/mcp/approvals/{id}/decide"),
            Some(json!({"approved": true})),
        )
        .await;
    assert_eq!(st, 200, "{body}");
    assert_eq!(body["status"], "approved");
    let env = d.agent_invoke("create_pr", pr_args()).await;
    assert_eq!(env["executed"], true, "{env}");
    assert_eq!(d.last_audit("create_pr").await["decision"], "approved");
}

/// A non-root user `id` holding the `Mcp` Admin feature grant, Admin of
/// workspace `ws` only, with a signed-in (human) API token.
async fn mcp_admin_elsewhere(d: &Daemon, id: &str, ws: &str) -> String {
    use otto_core::domain::{Capability, Feature};
    seed_user(&d.pool, id, false).await;
    seed_workspace(&d.pool, ws, id).await;
    otto_state::GrantsRepo::new(d.pool.clone())
        .set_grants(id, &[(Feature::Mcp, Capability::Admin)])
        .await
        .unwrap();
    let (token, _) = AuthRepo::new(d.pool.clone())
        .issue_api_token(&id.to_string(), Some("ui"))
        .await
        .unwrap();
    // The feature grant is real: the route-level `Require(Mcp, Admin)` lets
    // them in, so a refusal below comes from the decide handler's own gates.
    let (st, body) = d
        .send("GET", &token, "/mcp/approvals?status=pending", None)
        .await;
    assert_eq!(st, 200, "{id} holds Mcp Admin: {body}");
    token
}

/// test-quality-4-01 (1): an `Mcp` Admin grant carries no workspace. A grant
/// holder who is Admin of ANOTHER workspace only can't decide ws1's card.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_mcp_admin_of_another_workspace_cannot_decide_its_approvals() {
    let d = boot().await;
    let env = d.agent_invoke("create_pr", pr_args()).await;
    assert_eq!(env["decision"], "pending_approval", "{env}");
    let id = env["approval_id"].as_str().unwrap().to_string();
    let bob = mcp_admin_elsewhere(&d, "bob", "ws-bob").await;
    // test-quality-5-09: not only a 200 — ws1's card is absent from bob's
    // list and from his badge count (a `workspace_id IS NOT NULL` rewrite of
    // the scope, or a handler passing `None` for him, would show it).
    let (st, list) = d
        .send("GET", &bob, "/mcp/approvals?status=pending", None)
        .await;
    assert_eq!(st, 200, "{list}");
    assert_eq!(list, json!([]), "bob sees another workspace's approvals");
    let (st, count) = d
        .send("GET", &bob, "/mcp/approvals/count?status=pending", None)
        .await;
    assert_eq!(st, 200, "{count}");
    assert_eq!(count["count"], 0, "bob's badge counts ws1's card: {count}");
    for approved in [true, false] {
        let (st, body) = d
            .send(
                "POST",
                &bob,
                &format!("/mcp/approvals/{id}/decide"),
                Some(json!({"approved": approved})),
            )
            .await;
        assert!(
            st == 403 || st == 404,
            "a ws-bob admin decided ws1's approval ({st}): {body}"
        );
    }
    let pending = d.pending_approvals().await;
    assert!(
        pending.iter().any(|a| a["id"] == json!(id)),
        "still pending: {pending:?}"
    );
}

/// test-quality-5-01: a SERVER-bound card is decided under the server's
/// resource authority (`require_resource(…, "approve", tool, Editor)`), not
/// just the workspace role. Under an Enforced policy that lets ws1 Editor dan
/// (an Mcp Admin) discover the server but not approve on it, his decide is a
/// 403 and the card stays pending; an `approve` rule then lets it through.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_bound_approval_needs_approve_access_on_the_server() {
    use otto_core::access::{AccessActor, AccessMode, AccessPolicy, AccessRule};
    use otto_core::access::{ResourceKind, RuleEffect, SubjectKind};
    let d = boot().await;
    let dan = mcp_admin_elsewhere(&d, "dan", "ws-dan").await;
    sqlx::query(
        "INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ('ws1', 'dan', 'editor')",
    )
    .execute(&d.pool)
    .await
    .unwrap();
    let server = otto_state::McpRegistryRepo::new(d.pool.clone())
        .create(otto_state::NewServerRow {
            workspace_id: "ws1".into(),
            name: "linear".into(),
            transport: "stdio".into(),
            command: "true".into(),
            args: vec![],
            env: Default::default(),
            url: None,
            description: None,
            headers: Default::default(),
            secret_ref: None,
            secret_env_keys: vec![],
            secret_header_keys: vec![],
            injection_risk: "low".into(),
            default_tool_access: "allow".into(),
            enabled: true,
            created_by: "alice".into(),
        })
        .await
        .unwrap();
    let card = otto_state::McpApprovalRepo::new(d.pool.clone())
        .create(otto_state::NewApproval {
            workspace_id: Some("ws1".into()),
            kind: "tool_call".into(),
            server_id: Some(server.id.clone()),
            server_name: Some("linear".into()),
            tool: Some("t".into()),
            title: "Call t".into(),
            detail: None,
            args_redacted_json: "{}".into(),
            args_hash: None,
            risk_label: None,
            requested_by: Some("alice".into()),
            requested_by_kind: Some("user".into()),
            requested_by_session_id: None,
            expires_at: None,
        })
        .await
        .unwrap();
    let access = otto_state::ResourceAccessRepo::new(d.pool.clone());
    let set_ops = |ops: &'static [&'static str]| {
        let access = access.clone();
        let id = server.id.clone();
        async move {
            let current = access
                .get_policy(ResourceKind::McpServer, &id)
                .await
                .unwrap();
            access
                .put_policy(
                    &AccessPolicy {
                        kind: ResourceKind::McpServer,
                        resource_id: id.clone(),
                        mode: AccessMode::Enforced,
                        revision: current.revision,
                        rules: vec![AccessRule {
                            id: otto_core::new_id(),
                            subject_kind: SubjectKind::User,
                            subject_id: "dan".into(),
                            effect: RuleEffect::Allow,
                            operations: ops.iter().map(|o| o.to_string()).collect(),
                            children: None,
                            grantable_operations: vec![],
                            credential_connection_id: None,
                        }],
                    },
                    current.revision,
                    &AccessActor {
                        real_user_id: "alice".into(),
                        effective_user_id: None,
                    },
                )
                .await
                .unwrap();
        }
    };
    let path = format!("/mcp/approvals/{}/decide", card.id);
    let decide = || d.send("POST", &dan, &path, Some(json!({"approved": true})));

    set_ops(&["discover"]).await;
    let (st, body) = decide().await;
    assert_eq!(st, 403, "discover-only decided a server-bound card: {body}");
    let still = otto_state::McpApprovalRepo::new(d.pool.clone())
        .get(&card.id)
        .await
        .unwrap();
    assert_eq!(still.status, "pending", "a refused decide changed the card");

    set_ops(&["discover", "approve"]).await;
    let (st, body) = decide().await;
    assert_eq!(st, 200, "approve access decides: {body}");
    assert_eq!(body["status"], "approved");
}

/// test-quality-4-01 (3): impersonation can't launder a self-approval. A card
/// raised by alice herself (not her agent) can't be decided by alice acting
/// as another user, and stays pending.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_requester_cannot_approve_their_own_request_through_impersonation() {
    let d = boot().await;
    let card = otto_state::McpApprovalRepo::new(d.pool.clone())
        .create(otto_state::NewApproval {
            workspace_id: Some("ws1".into()),
            kind: "otto_tool".into(),
            server_id: None,
            server_name: None,
            tool: Some("otto.create_pr".into()),
            title: "Create a PR".into(),
            detail: None,
            args_redacted_json: "{}".into(),
            args_hash: None,
            risk_label: None,
            requested_by: Some("alice".into()),
            requested_by_kind: Some("user".into()),
            requested_by_session_id: None,
            expires_at: None,
        })
        .await
        .unwrap();
    // carol: an Mcp Admin who is ALSO an editor of ws1, so only the
    // impersonation gate stands between alice-as-carol and the decision.
    let _ = mcp_admin_elsewhere(&d, "carol", "ws-carol").await;
    sqlx::query(
        "INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ('ws1', 'carol', 'admin')",
    )
    .execute(&d.pool)
    .await
    .unwrap();
    let as_carol = AuthRepo::new(d.pool.clone())
        .issue_impersonation_token(
            &"alice".to_string(),
            &"carol".to_string(),
            chrono::Duration::minutes(30),
        )
        .await
        .unwrap();
    let (st, body) = d
        .send(
            "POST",
            &as_carol,
            &format!("/mcp/approvals/{}/decide", card.id),
            Some(json!({"approved": true})),
        )
        .await;
    assert_eq!(st, 403, "{body}");
    assert!(
        body["message"]
            .as_str()
            .is_some_and(|m| m.contains("requester cannot approve through impersonation")),
        "refused by the impersonation gate: {body}"
    );
    let pending = d.pending_approvals().await;
    assert!(
        pending.iter().any(|a| a["id"] == json!(card.id)),
        "still pending: {pending:?}"
    );
}

// ---------------------------------------------------------------------------
// Performance guards (perf/10-mcp F2/F4/F5/F8/F9) — and proof the governance
// semantics the caches sit under are unchanged.
// ---------------------------------------------------------------------------

/// The light enabled read answers names only (+ the caller session's UI
/// grant), agrees with the full status, and is reachable by the agent token.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn light_enabled_read_matches_the_status_and_reports_the_grant() {
    let d = boot().await;
    let (st, light) = d
        .send("GET", &d.agent, "/mcp/otto-server/enabled", None)
        .await;
    assert_eq!(st, 200, "{light}");
    let (_, full) = d.send("GET", &d.human, "/mcp/otto-server", None).await;
    let from_status: Vec<&str> = full["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| t["enabled"] == json!(true))
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    let light_names: Vec<&str> = light["enabled"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n.as_str().unwrap())
        .collect();
    assert_eq!(light_names, from_status);
    assert_eq!(light["outward_enabled"], json!(true));
    assert_eq!(light["ui_granted"], json!(false));
    let bytes_light = serde_json::to_vec(&light).unwrap().len();
    let bytes_full = serde_json::to_vec(&full).unwrap().len();
    assert!(
        bytes_light * 10 < bytes_full,
        "the light read must be a small fraction of the status ({bytes_light} vs {bytes_full})"
    );
    // The human grants UI control → the agent's next read says so.
    let (st, body) = d
        .send(
            "POST",
            &d.human,
            &format!("/sessions/{}/ui-control", d.sid),
            Some(json!({"enabled": true})),
        )
        .await;
    assert_eq!(st, 200, "grant: {body}");
    let (_, light) = d
        .send("GET", &d.agent, "/mcp/otto-server/enabled", None)
        .await;
    assert_eq!(light["ui_granted"], json!(true), "{light}");
    // A person's own credential is not a session: never granted.
    let (_, human) = d
        .send("GET", &d.human, "/mcp/otto-server/enabled", None)
        .await;
    assert_eq!(human["ui_granted"], json!(false));
}

/// Settings are cached for the governed path, but an operator's change is
/// effective on the very next call (write-through invalidation): turning the
/// dangerous-approval gate off / on flips `create_pr` between running and
/// asking at once, and a disabled tool disappears from the next read.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn operator_setting_changes_apply_to_the_next_call() {
    let d = boot().await;
    // Warm the cache with the gate ON.
    let env = d.agent_invoke("create_pr", pr_args()).await;
    assert_eq!(env["decision"], "pending_approval", "{env}");
    let (st, body) = d
        .send(
            "PUT",
            &d.human,
            "/settings",
            Some(json!({"mcp_require_approval_dangerous": false})),
        )
        .await;
    assert!(st == 200 || st == 204, "settings: {st} {body}");
    let env = d
        .agent_invoke(
            "create_pr",
            json!({"repo_id": "repo1", "title": "Other", "description": "B",
            "source_branch": "fix/other", "target_branch": "main"}),
        )
        .await;
    assert_ne!(
        env["decision"], "pending_approval",
        "the gate was turned off — the next call must not ask: {env}"
    );
    let (st, _) = d
        .send(
            "PUT",
            &d.human,
            "/settings",
            Some(json!({"mcp_require_approval_dangerous": true})),
        )
        .await;
    assert!(st == 200 || st == 204);
    let env = d
        .agent_invoke(
            "create_pr",
            json!({"repo_id": "repo1", "title": "Third", "description": "C",
            "source_branch": "fix/third", "target_branch": "main"}),
        )
        .await;
    assert_eq!(env["decision"], "pending_approval", "gate back on: {env}");
    // The enable list: dropping a tool is visible to the very next read.
    let (st, body) = d
        .send(
            "PATCH",
            &d.human,
            "/mcp/otto-server",
            Some(json!({"tools": ["comment_pr", "merge_pr", "list_repos"]})),
        )
        .await;
    assert_eq!(st, 200, "{body}");
    let (_, light) = d
        .send("GET", &d.agent, "/mcp/otto-server/enabled", None)
        .await;
    assert!(
        !light["enabled"]
            .as_array()
            .unwrap()
            .contains(&json!("otto.create_pr")),
        "disabling is visible at once: {light}"
    );
}

/// An approval decision resumes the waiting call as soon as the change event
/// fires — not on the next 1 s poll (and not on the 5 s fallback).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_approval_resumes_the_waiting_call_on_the_change_event() {
    let d = boot().await;
    let d = Arc::new(d);
    let waiter = {
        let d = d.clone();
        tokio::spawn(async move {
            let (st, body) = d
                .send(
                    "POST",
                    &d.agent,
                    "/mcp/otto-tools/invoke",
                    Some(json!({"tool": "otto.create_pr", "arguments": pr_args(),
                                "wait_seconds": 10})),
                )
                .await;
            (st, body, std::time::Instant::now())
        })
    };
    // Wait until the card exists, then decide it as the human owner.
    let id = loop {
        if let Some(a) = d.pending_approvals().await.first() {
            break a["id"].as_str().unwrap().to_string();
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let (st, body) = d
        .send(
            "POST",
            &d.human,
            &format!("/mcp/approvals/{id}/decide"),
            Some(json!({"approved": true})),
        )
        .await;
    assert_eq!(st, 200, "{body}");
    // ottod's approval-change hook publishes this; the test router has no
    // hook installed, so publish it the same way.
    let decided = std::time::Instant::now();
    let _ = d.events.send(otto_core::event::Event::McpApprovalChanged {
        approval_id: Some(id.clone()),
        workspace_id: Some("ws1".into()),
        status: "approved".into(),
    });
    let (st, env, done) = waiter.await.unwrap();
    assert_eq!(st, 200, "{env}");
    // It RAN on the approval (the fixture repo has no git provider, so the
    // PR route itself errors — after execution, not as a pending/denied gate).
    assert_eq!(env["executed"], true, "the waiting call ran: {env}");
    let latency = done.saturating_duration_since(decided);
    assert!(
        latency < std::time::Duration::from_millis(500),
        "resumed {latency:?} after the decision (event-driven wake expected)"
    );
    assert_eq!(d.last_audit("create_pr").await["decision"], "approved");
}

/// Statement budget for one governed READ call (dry-run, so the self-call's
/// own route is not measured): the whole request — token auth, the feature
/// guard, the governed pipeline and its audit insert. Before: the settings
/// reads alone were 4–5 per call, plus the status catalog the bridge fetched.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_governed_read_call_stays_within_its_statement_budget() {
    let d = boot().await;
    let call = || {
        d.send(
            "POST",
            &d.agent,
            "/mcp/otto-tools/invoke",
            Some(json!({"tool": "otto.list_repos", "arguments": {}, "dry_run": true})),
        )
    };
    let (st, env) = call().await; // warm caches (auth, settings)
    assert_eq!(st, 200, "{env}");
    assert_eq!(env["decision"], "dry_run", "{env}");
    let before = d.pool.op_count();
    let (st, env) = call().await;
    assert_eq!(st, 200, "{env}");
    let used = d.pool.op_count() - before;
    eprintln!("governed dry-run read: {used} statements");
    assert!(
        used <= GOVERNED_READ_BUDGET,
        "{used} statements > budget {GOVERNED_READ_BUDGET}"
    );
    // And the light enabled read the bridge makes per tools/list.
    let before = d.pool.op_count();
    let (st, _) = d
        .send("GET", &d.agent, "/mcp/otto-server/enabled", None)
        .await;
    assert_eq!(st, 200);
    let used = d.pool.op_count() - before;
    eprintln!("enabled read: {used} statements");
    assert!(
        used <= ENABLED_READ_BUDGET,
        "{used} > {ENABLED_READ_BUDGET}"
    );
}
/// Measured 4 (token auth + guard + pipeline + audit insert, settings cached).
const GOVERNED_READ_BUDGET: u64 = 8;
/// Measured 3.
const ENABLED_READ_BUDGET: u64 = 5;

/// `GET /mcp/audit` over 200 rows from 2 downstream servers: visibility is
/// memoized per (server, tool), so the page costs a fixed handful of
/// statements instead of ~5–8 per row.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_audit_list_does_not_query_per_row() {
    let d = boot().await;
    let reg = otto_state::McpRegistryRepo::new(d.pool.clone());
    let mut servers = Vec::new();
    for name in ["alpha", "beta"] {
        let s = reg
            .create(otto_state::NewServerRow {
                workspace_id: "ws1".into(),
                name: name.into(),
                transport: "stdio".into(),
                command: "true".into(),
                args: vec![],
                env: Default::default(),
                url: None,
                description: None,
                headers: Default::default(),
                secret_ref: None,
                secret_env_keys: vec![],
                secret_header_keys: vec![],
                injection_risk: "low".into(),
                default_tool_access: "allow".into(),
                enabled: true,
                created_by: "alice".into(),
            })
            .await
            .unwrap();
        servers.push(s);
    }
    let log = otto_state::McpCallLogRepo::new(d.pool.clone());
    for i in 0..200 {
        let s = &servers[i % 2];
        log.insert(otto_state::NewCallLog {
            workspace_id: Some("ws1".into()),
            server_id: Some(s.id.clone()),
            server_name: Some(s.name.clone()),
            tool: format!("tool_{}", i % 3),
            direction: "outbound".into(),
            caller_user_id: Some("alice".into()),
            decision: "allowed".into(),
            args_redacted_json: "{}".into(),
            ok: true,
            ..Default::default()
        })
        .await
        .unwrap();
    }
    let (one_row, all_rows) = ("/mcp/audit?limit=1", "/mcp/audit?limit=200");
    let _ = d.send("GET", &d.human, one_row, None).await; // warm auth
    let before = d.pool.op_count();
    let (st, rows) = d.send("GET", &d.human, one_row, None).await;
    assert_eq!(st, 200, "{rows}");
    let one = d.pool.op_count() - before;
    let before = d.pool.op_count();
    let (st, rows) = d.send("GET", &d.human, all_rows, None).await;
    assert_eq!(st, 200, "{rows}");
    assert_eq!(rows.as_array().unwrap().len(), 200);
    let many = d.pool.op_count() - before;
    eprintln!("audit list: 1 row = {one} statements, 200 rows = {many}");
    // A fixed cost per distinct server (row + live policy), nothing per row:
    // measured 5 (1 row) vs 7 (200 rows); per-row checks cost ~600.
    assert!(
        many <= 9,
        "200 rows cost {many} statements vs {one} for 1 — visibility is per row again"
    );
    // S17-304: the paged envelope decides `has_more` from the LEDGER read
    // (visibility filtering can shorten a page — even to empty — without it
    // being the end), and `next_offset` counts ledger rows.
    let (st, page) = d
        .send("GET", &d.human, "/mcp/audit?paged=true&limit=150", None)
        .await;
    assert_eq!(st, 200, "{page}");
    assert_eq!(page["rows"].as_array().unwrap().len(), 150);
    assert_eq!(page["next_offset"], 150);
    assert_eq!(page["has_more"], true);
    let (st, page) = d
        .send(
            "GET",
            &d.human,
            "/mcp/audit?paged=true&limit=150&offset=150",
            None,
        )
        .await;
    assert_eq!(st, 200, "{page}");
    assert_eq!(page["rows"].as_array().unwrap().len(), 50);
    assert_eq!(page["next_offset"], 200);
    assert_eq!(page["has_more"], false);
}

/// The Enforced variant of [`the_audit_list_does_not_query_per_row`]
/// (perf2/10-mcp R1): under an Enforced policy every distinct (server, tool)
/// pair used to re-read the caller's MCP capability, workspace role and
/// access groups — 3 statements × 80 pairs here. A NON-root caller (root
/// short-circuits those reads) now pays them once per request, so a 200-row
/// page over 2 servers × 40 tools and the stats table both stay fixed-cost.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_enforced_audit_page_and_stats_read_the_caller_once() {
    use otto_core::access::{AccessActor, AccessMode, AccessPolicy, AccessRule};
    use otto_core::access::{ResourceKind, RuleEffect, SubjectKind};
    let d = boot().await;
    // bob: a plain ws1 editor with MCP View — the reads root skips.
    seed_user(&d.pool, "bob", false).await;
    sqlx::query("INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ('ws1', 'bob', 'editor')")
        .execute(&d.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO user_feature_grants (user_id, feature, capability) VALUES ('bob', 'mcp', 'view')")
        .execute(&d.pool)
        .await
        .unwrap();
    let (bob, _) = AuthRepo::new(d.pool.clone())
        .issue_api_token(&"bob".to_string(), Some("ui"))
        .await
        .unwrap();
    let reg = otto_state::McpRegistryRepo::new(d.pool.clone());
    let access = otto_state::ResourceAccessRepo::new(d.pool.clone());
    let mut servers = Vec::new();
    for name in ["alpha", "beta"] {
        let s = reg
            .create(otto_state::NewServerRow {
                workspace_id: "ws1".into(),
                name: name.into(),
                transport: "stdio".into(),
                command: "true".into(),
                args: vec![],
                env: Default::default(),
                url: None,
                description: None,
                headers: Default::default(),
                secret_ref: None,
                secret_env_keys: vec![],
                secret_header_keys: vec![],
                injection_risk: "low".into(),
                default_tool_access: "allow".into(),
                enabled: true,
                created_by: "alice".into(),
            })
            .await
            .unwrap();
        // Enforced: bob may discover every tool except tool_39.
        let current = access
            .get_policy(ResourceKind::McpServer, &s.id)
            .await
            .unwrap();
        let rule = |effect, children: Option<Vec<String>>| AccessRule {
            id: otto_core::new_id(),
            subject_kind: SubjectKind::User,
            subject_id: "bob".into(),
            effect,
            operations: vec!["discover".into()],
            children,
            grantable_operations: vec![],
            credential_connection_id: None,
        };
        access
            .put_policy(
                &AccessPolicy {
                    kind: ResourceKind::McpServer,
                    resource_id: s.id.clone(),
                    mode: AccessMode::Enforced,
                    revision: current.revision,
                    rules: vec![
                        rule(RuleEffect::Allow, None),
                        rule(RuleEffect::Deny, Some(vec!["tool_39".into()])),
                    ],
                },
                current.revision,
                &AccessActor {
                    real_user_id: "alice".into(),
                    effective_user_id: None,
                },
            )
            .await
            .unwrap();
        servers.push(s);
    }
    let log = otto_state::McpCallLogRepo::new(d.pool.clone());
    for i in 0..200 {
        let s = &servers[i % 2];
        log.insert(otto_state::NewCallLog {
            workspace_id: Some("ws1".into()),
            server_id: Some(s.id.clone()),
            server_name: Some(s.name.clone()),
            // 2 servers × 40 tools = 80 distinct (server, tool) pairs.
            tool: format!("tool_{}", (i / 2) % 40),
            direction: "outbound".into(),
            caller_user_id: Some("bob".into()),
            decision: "allowed".into(),
            args_redacted_json: "{}".into(),
            ok: true,
            ..Default::default()
        })
        .await
        .unwrap();
    }
    let _ = d.send("GET", &bob, "/mcp/audit?limit=1", None).await; // warm auth
    let before = d.pool.op_count();
    let (st, rows) = d.send("GET", &bob, "/mcp/audit?limit=200", None).await;
    let page = d.pool.op_count() - before;
    assert_eq!(st, 200, "{rows}");
    let rows = rows.as_array().unwrap();
    // The policy really filters (tool_39 is denied on both servers: 2 × 2
    // rows of it in the 200), so the budget is not measured on a no-op.
    assert_eq!(rows.len(), 196, "tool_39 rows hidden");
    assert!(rows.iter().all(|r| r["tool"] != "tool_39"));
    let before = d.pool.op_count();
    let (st, stats) = d.send("GET", &bob, "/mcp/stats", None).await;
    let stats_cost = d.pool.op_count() - before;
    assert_eq!(st, 200, "{stats}");
    assert_eq!(stats.as_array().unwrap().len(), 78, "{stats}");
    eprintln!("enforced: audit 200 rows = {page} statements, stats 80 pairs = {stats_cost}");
    // Fixed cost: auth + ws list + the page + 2 × (server row + live policy)
    // + the caller's capability / role / groups ONCE. It was ~3 per pair (≈ 240).
    assert!(
        page <= ENFORCED_LIST_BUDGET,
        "audit page: {page} statements"
    );
    assert!(
        stats_cost <= ENFORCED_LIST_BUDGET,
        "stats: {stats_cost} statements"
    );
}
/// Measured 10 for both (was ≈ 3 per distinct pair before R1: ~250).
const ENFORCED_LIST_BUDGET: u64 = 12;

/// R6: statement budgets on the MUTATING paths, the whole request measured
/// (token auth, guard, pipeline, auto-approve resolution / approval
/// creation, audit, and — when executed — the self-call to the git route,
/// which fails early here: the fixture repo has no provider).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mutating_calls_stay_within_their_statement_budgets() {
    let d = boot().await;
    // Warm the token/settings caches with a read.
    let _ = d.agent_invoke("list_repos", json!({})).await;
    // 1. No rule: the call files a pending approval (and returns at once).
    let call = |args: Value| {
        d.send(
            "POST",
            &d.agent,
            "/mcp/otto-tools/invoke",
            Some(json!({"tool": "otto.create_pr", "arguments": args, "wait_seconds": 0})),
        )
    };
    let before = d.pool.op_count();
    let (st, env) = call(pr_args()).await;
    let pending = d.pool.op_count() - before;
    assert_eq!(st, 200, "{env}");
    assert_eq!(env["decision"], "pending_approval", "{env}");
    // 2. An auto-approve rule covers it: resolved, executed, audited.
    let (st, rule) = d
        .rule(
            json!({"scope": "global", "target_kind": "tool", "target": "otto.create_pr",
                     "name": "Agents open PRs"}),
        )
        .await;
    assert_eq!(st, 201, "{rule}");
    let mut args = pr_args();
    args["title"] = json!("Another fix");
    let _ = call(args.clone()).await; // warm the rules read path
    args["title"] = json!("A third fix");
    let before = d.pool.op_count();
    let (st, env) = call(args).await;
    let auto = d.pool.op_count() - before;
    assert_eq!(st, 200, "{env}");
    assert_eq!(env["executed"], true, "{env}");
    assert_eq!(env["auto_approved_by"]["name"], "Agents open PRs", "{env}");
    eprintln!("mutating create_pr: pending={pending} auto_approved+executed={auto} statements");
    assert!(pending <= PENDING_CALL_BUDGET, "pending call: {pending}");
    assert!(
        auto <= AUTO_APPROVED_CALL_BUDGET,
        "auto-approved call: {auto}"
    );
}
/// Measured 17: auth, session row, repo resolution, the auto-approve rules
/// read, the usable / still-pending approval lookups, the approval insert +
/// its re-read, the decision read and the audit insert — fixed per call.
const PENDING_CALL_BUDGET: u64 = 19;
/// Measured 18, INCLUDING the self-call's own route. Since S8-305 the
/// self-call credential is bound to the calling agent session, so it costs
/// two statements a person's PAT did not: the lease's liveness re-check of
/// the cached session-bound token, and the route's managed-token session
/// check (managed credentials are never served from the auth cache).
const AUTO_APPROVED_CALL_BUDGET: u64 = 20;

/// R7: the badge count equals the list's length (same visibility) and costs
/// a fixed handful of statements.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_pending_count_matches_the_list() {
    let d = boot().await;
    for title in ["One", "Two", "Three"] {
        let mut args = pr_args();
        args["title"] = json!(title);
        let env = d.agent_invoke("create_pr", args).await;
        assert_eq!(env["decision"], "pending_approval", "{env}");
    }
    let listed = d.pending_approvals().await.len();
    let (st, body) = d
        .send("GET", &d.human, "/mcp/approvals/count?status=pending", None)
        .await;
    assert_eq!(st, 200, "{body}");
    assert_eq!(body["count"], json!(listed), "{body}");
    assert_eq!(listed, 3);
    let before = d.pool.op_count();
    let _ = d
        .send("GET", &d.human, "/mcp/approvals/count?status=pending", None)
        .await;
    let used = d.pool.op_count() - before;
    assert!(used <= 5, "count: {used} statements");
}

/// R7: the stdio bridge's audit append goes through the daemon — accepted
/// only from a session credential, stamped with THAT session.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_bridge_audit_append_is_session_bound() {
    let d = boot().await;
    let (st, body) = d
        .send(
            "POST",
            &d.agent,
            "/mcp/tool-calls",
            Some(json!({"tool": "otto_list_repos", "arguments": {"token": "s3cret-value"}, "ok": true, "rows": 2})),
        )
        .await;
    assert_eq!(st, 204, "{body}");
    let row: (Option<String>, Option<String>, String, String, i64) = sqlx::query_as(
        "SELECT session_id, workspace_id, tool, args_json, rows FROM mcp_tool_calls",
    )
    .fetch_one(&d.pool)
    .await
    .unwrap();
    assert_eq!(row.0.as_deref(), Some(d.sid.as_str()));
    assert_eq!(row.1.as_deref(), Some("ws1"), "the session's workspace");
    assert_eq!(row.2, "otto_list_repos");
    assert!(!row.3.contains("s3cret-value"), "redacted: {}", row.3);
    assert_eq!(row.4, 2);
    // A person's own credential has no session to stamp: refused.
    let (st, _) = d
        .send(
            "POST",
            &d.human,
            "/mcp/tool-calls",
            Some(json!({"tool": "x", "ok": true})),
        )
        .await;
    assert_eq!(st, 403);
}

/// R4: a UI tool's governed reply carries the calling session's grant, so
/// the bridge needs no follow-up enabled read.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_ui_tool_reply_carries_the_session_grant() {
    let d = boot().await;
    let (st, env) = d
        .send(
            "POST",
            &d.agent,
            "/mcp/otto-tools/invoke",
            Some(json!({"tool": "otto.ui_state", "arguments": {}, "dry_run": true})),
        )
        .await;
    assert_eq!(st, 200, "{env}");
    assert_eq!(env["ui_granted"], json!(false), "{env}");
    // A non-UI tool's envelope is unchanged.
    let (_, env) = d
        .send(
            "POST",
            &d.agent,
            "/mcp/otto-tools/invoke",
            Some(json!({"tool": "otto.list_repos", "arguments": {}, "dry_run": true})),
        )
        .await;
    assert!(env.get("ui_granted").is_none(), "{env}");
}

// ---------------------------------------------------------------------------
// Review S5: the pin echo, the spoofed decision workspace, single-use and
// session-bound approvals
// ---------------------------------------------------------------------------

/// An agent session of alice's in `ws` (plus its managed token).
async fn extra_session(d: &Daemon, ws: &str) -> (Id, String) {
    let s = SessionsRepo::new(d.pool.clone())
        .create(NewSession {
            workspace_id: ws.into(),
            kind: otto_core::domain::SessionKind::Agent,
            provider: "claude".into(),
            title: format!("Other session in {ws}"),
            cwd: "/tmp".into(),
            provider_session_id: None,
            connection_id: None,
            created_by: "alice".into(),
            meta: json!({}),
        })
        .await
        .unwrap();
    let (token, _) = AuthRepo::new(d.pool.clone())
        .issue_session_api_token(&"alice".to_string(), &s.id)
        .await
        .unwrap();
    (s.id, token)
}

async fn enable_tools(d: &Daemon, tools: &[&str]) {
    let (st, body) = d
        .send(
            "PATCH",
            &d.human,
            "/mcp/otto-server",
            Some(json!({"enabled": true, "tools": tools})),
        )
        .await;
    assert_eq!(st, 200, "enable tools: {body}");
}

async fn invoke_as(d: &Daemon, token: &str, tool: &str, args: Value, extra: Value) -> Value {
    let mut body = json!({"tool": format!("otto.{tool}"), "arguments": args});
    if let (Some(b), Some(e)) = (body.as_object_mut(), extra.as_object()) {
        b.extend(e.clone());
    }
    let (st, env) = d
        .send("POST", token, "/mcp/otto-tools/invoke", Some(body))
        .await;
    assert_eq!(st, 200, "invoke {tool}: {env}");
    env
}

/// S5-01: a token pinned to ws1 that names `workspace_id: ws1` (its own pin)
/// for an id-only object in ws2 is denied — the object's workspace is probed
/// and replaces the echo; the unverifiable tools are denied outright.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pinned_token_echoing_its_pin_cannot_reach_another_workspace() {
    let d = boot().await;
    enable_tools(
        &d,
        &["get_session", "wait_session", "send_message", "get_finding"],
    )
    .await;
    let (other, _) = extra_session(&d, "ws2").await;
    let (st, minted) = d
        .send(
            "POST",
            &d.human,
            "/mcp/tokens",
            Some(
                json!({"label": "pinned", "scope": {"allow_writes": true, "workspace_id": "ws1"}}),
            ),
        )
        .await;
    assert_eq!(st, 200, "{minted}");
    let pinned = minted["token"].as_str().unwrap().to_string();
    let dry = json!({"dry_run": true});
    for tool in ["get_session", "wait_session", "send_message"] {
        let env = invoke_as(
            &d,
            &pinned,
            tool,
            json!({"session_id": other, "workspace_id": "ws1", "text": "rm -rf"}),
            dry.clone(),
        )
        .await;
        assert_eq!(env["decision"], "denied", "{tool}: {env}");
        assert_eq!(env["executed"], false, "{tool}: {env}");
    }
    // The pin's own session is still reachable.
    let env = invoke_as(
        &d,
        &pinned,
        "get_session",
        json!({"session_id": d.sid, "workspace_id": "ws1"}),
        dry.clone(),
    )
    .await;
    assert_eq!(env["decision"], "dry_run", "{env}");
    // An unverifiable tool is denied whatever workspace the caller names.
    let env = invoke_as(
        &d,
        &pinned,
        "get_finding",
        json!({"finding_id": "F", "workspace_id": "ws1"}),
        dry,
    )
    .await;
    assert_eq!(env["decision"], "denied", "{env}");
}

/// S5-03: a workspace-scoped auto-approve rule keys on the workspace the
/// call really lands in — a caller-sent `workspace_id` cannot pick it, and a
/// global-row tool (a K8s cluster) is never covered by a workspace rule.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_spoofed_workspace_never_selects_an_auto_approve_rule() {
    let d = boot().await;
    enable_tools(&d, &["send_message", "k8s_action"]).await;
    let (st, rule) = d
        .rule(
            json!({"scope": "workspace", "workspace_id": "ws2", "target_kind": "tool",
                     "target": "send_message"}),
        )
        .await;
    assert_eq!(st, 201, "{rule}");
    // The target session lives in ws1; the caller claims ws2 → still gated.
    let env = invoke_as(
        &d,
        &d.agent,
        "send_message",
        json!({"session_id": d.sid, "workspace_id": "ws2", "text": "hello"}),
        json!({"wait_seconds": 0}),
    )
    .await;
    assert_eq!(env["decision"], "pending_approval", "{env}");
    let pending = d.pending_approvals().await;
    assert_eq!(
        pending[0]["workspace_id"], "ws1",
        "card under the real workspace"
    );

    // An irreversible K8s rule for the CALLING session's workspace (and the
    // caller naming it) does not cover a cluster, which is global.
    // Such a rule is refused at creation (S5-306: it could never apply)…
    let (st, rule) = d
        .rule(
            json!({"scope": "workspace", "workspace_id": "ws1", "target_kind": "tool",
                     "target": "k8s_action", "allow_irreversible": true}),
        )
        .await;
    assert_eq!(st, 400, "{rule}");
    // …and whatever workspace the caller names, the cluster call is never
    // auto-approved.
    for args in [
        json!({"cluster_id": "01KZTKNK3Z8N6VD9Q0MTDQSJ3V", "action": "delete_pod",
               "namespace": "prod", "name": "api-0", "workspace_id": "ws1"}),
        json!({"cluster_id": "01KZTKNK3Z8N6VD9Q0MTDQSJ3V", "action": "delete_pod",
               "namespace": "prod", "name": "api-1"}),
    ] {
        let env = invoke_as(&d, &d.agent, "k8s_action", args, json!({"wait_seconds": 0})).await;
        assert_ne!(env["executed"], true, "{env}");
        assert!(env.get("auto_approved_by").is_none(), "{env}");
    }
}

/// An API request that goes through a Kubernetes cluster needs the tool that
/// reaches pods: `api_execute` alone is no way around it for an outside
/// client. (An Otto session may always ask for that tool; a person approves.)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_api_call_through_a_cluster_needs_the_pod_tool() {
    let d = boot().await;
    let mut ids = Vec::new();
    for route in [
        Value::Null,
        json!({"cluster_id": "c1", "namespace": "shop", "kind": "service", "name": "orders", "port": 8080}),
    ] {
        let (st, saved) = d
            .send(
                "POST",
                &d.human,
                "/workspaces/ws1/api-client/requests",
                Some(
                    json!({"name": "Orders", "method": "GET", "k8s_route": route,
                            "url": "http://orders.shop.svc.cluster.local:8080/"}),
                ),
            )
            .await;
        assert!((200..300).contains(&st), "{st}: {saved}");
        ids.push(saved["id"].as_str().unwrap().to_string());
    }
    let call = |id: &str| json!({"workspace_id": "ws1", "request_id": id});
    let dry = json!({"dry_run": true});

    let (st, minted) = d
        .send(
            "POST",
            &d.human,
            "/mcp/tokens",
            Some(json!({"label": "outside", "scope": {"allow_writes": true}})),
        )
        .await;
    assert_eq!(st, 200, "{minted}");
    let outside = minted["token"].as_str().unwrap().to_string();

    enable_tools(&d, &["api_execute"]).await;
    let direct = invoke_as(&d, &outside, "api_execute", call(&ids[0]), dry.clone()).await;
    assert_ne!(direct["decision"], "denied", "{direct}");
    let routed = invoke_as(&d, &outside, "api_execute", call(&ids[1]), dry.clone()).await;
    assert_eq!(routed["decision"], "denied", "{routed}");
    assert!(routed.to_string().contains("k8s_pod_http"), "{routed}");
    // The session's own call is not refused, and it waits for a person.
    let ask = json!({"wait_seconds": 0});
    let own = invoke_as(&d, &d.agent, "api_execute", call(&ids[1]), ask).await;
    assert_eq!(own["decision"], "pending_approval", "{own}");
    assert_ne!(own["executed"], true, "{own}");

    enable_tools(&d, &["api_execute", "k8s_pod_http"]).await;
    let routed = invoke_as(&d, &outside, "api_execute", call(&ids[1]), dry).await;
    assert_ne!(routed["decision"], "denied", "{routed}");
}

/// S5-301: a session in ws1 naming a ws2 workflow / scheduled task by bare
/// id (no `workspace_id`) is never covered by a ws1 rule — the object is
/// looked up and its OWN workspace keys the decision and the approval card.
/// An improvement-edit approval (whose target's workspace Otto cannot
/// verify) borrows no workspace at all: its card is filed under none.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bare_id_from_another_workspaces_session_is_never_auto_approved() {
    let d = boot().await;
    enable_tools(
        &d,
        &[
            "run_workflow",
            "run_scheduled_task",
            "approve_improvement_edit",
        ],
    )
    .await;
    let (st, wf) = d
        .send(
            "POST",
            &d.human,
            "/workspaces/ws2/workflows",
            Some(json!({"name": "Prod deploy"})),
        )
        .await;
    assert_eq!(st, 200, "{wf}");
    let wf_id = wf["id"].as_str().unwrap().to_string();
    let (st, task) = d
        .send(
            "POST",
            &d.human,
            "/workspaces/ws2/scheduled-tasks",
            Some(json!({"name": "Prod export", "prompt": "export", "enabled": false})),
        )
        .await;
    assert_eq!(st, 200, "{task}");
    let task_id = task["id"].as_str().unwrap().to_string();
    // The operator auto-approves these tools in ws1 — where the agent runs.
    for tool in ["run_workflow", "run_scheduled_task"] {
        let (st, rule) = d
            .rule(
                json!({"scope": "workspace", "workspace_id": "ws1", "target_kind": "tool",
                         "target": tool}),
            )
            .await;
        assert_eq!(st, 201, "{rule}");
    }
    // An unverifiable tool takes no workspace rule at all.
    let (st, rule) = d
        .rule(
            json!({"scope": "workspace", "workspace_id": "ws1", "target_kind": "tool",
                     "target": "approve_improvement_edit"}),
        )
        .await;
    assert_eq!(st, 400, "{rule}");

    for (tool, args, card_ws) in [
        ("run_workflow", json!({"workflow_id": wf_id}), json!("ws2")),
        (
            "run_scheduled_task",
            json!({"task_id": task_id}),
            json!("ws2"),
        ),
        (
            "approve_improvement_edit",
            json!({"edit_id": "01KZTKNK3Z8N6VD9Q0MTDQSJ3V"}),
            Value::Null,
        ),
    ] {
        let env = invoke_as(&d, &d.agent, tool, args, json!({"wait_seconds": 0})).await;
        assert_eq!(env["decision"], "pending_approval", "{tool}: {env}");
        assert!(env.get("auto_approved_by").is_none(), "{tool}: {env}");
        let card = d
            .pending_approvals()
            .await
            .into_iter()
            .find(|a| a["tool"] == format!("otto.{tool}"))
            .unwrap_or_else(|| panic!("{tool}: no card"));
        assert_eq!(card["workspace_id"], card_ws, "{tool}: {card}");
    }
    // The same calls inside ws1 ARE covered (the rule is not dead): a ws1
    // workflow by bare id runs auto-approved.
    let (st, wf1) = d
        .send(
            "POST",
            &d.human,
            "/workspaces/ws1/workflows",
            Some(json!({"name": "Sandbox deploy"})),
        )
        .await;
    assert_eq!(st, 200, "{wf1}");
    let env = invoke_as(
        &d,
        &d.agent,
        "run_workflow",
        json!({"workflow_id": wf1["id"]}),
        json!({"dry_run": true}),
    )
    .await;
    assert_eq!(env["decision"], "dry_run", "{env}");
    assert_eq!(env["preview"]["arguments"]["workspace_id"], "ws1", "{env}");
    let row = d.last_audit("run_workflow").await;
    assert!(
        row["decision_reason"]
            .as_str()
            .is_some_and(|r| !r.is_empty()),
        "covered by the ws1 rule: {row}"
    );
}

/// S5-305: a probed read's caller-sent `workspace_id` never becomes the audit
/// row's workspace — the executor ignores it; the row falls back to the
/// calling session's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_probed_reads_spoofed_workspace_never_reaches_the_audit() {
    let d = boot().await;
    enable_tools(&d, &["get_session"]).await;
    let env = invoke_as(
        &d,
        &d.agent,
        "get_session",
        json!({"session_id": d.sid, "workspace_id": "ws2"}),
        json!({}),
    )
    .await;
    assert_ne!(env["decision"], "denied", "{env}");
    let row = d.last_audit("get_session").await;
    assert_eq!(row["workspace_id"], "ws1", "{row}");
}

/// S5-04: two identical calls waiting on ONE card both wake on the decision;
/// the single-use approval runs exactly one of them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_approval_runs_one_of_two_waiting_calls() {
    // `receiver_count` also counts unrelated bus subscribers, so on a loaded
    // runner the "both parked" check can pass early; retry the scenario until
    // both calls really shared one card (strict assertions otherwise).
    for _ in 0..5 {
        if two_calls_share_one_card().await {
            return;
        }
    }
    panic!("never got two calls parked on one card in 5 attempts");
}

async fn two_calls_share_one_card() -> bool {
    let d = Arc::new(boot().await);
    let spawn = |d: Arc<Daemon>| {
        tokio::spawn(async move {
            let (_, body) = d
                .send(
                    "POST",
                    &d.agent,
                    "/mcp/otto-tools/invoke",
                    Some(json!({"tool": "otto.create_pr", "arguments": pr_args(),
                                "wait_seconds": 10})),
                )
                .await;
            body
        })
    };
    // Each waiting call subscribes to the bus before its first status read:
    // the receiver count says when BOTH calls are parked on the card (a fixed
    // sleep raced a loaded runner — the second call arrived after the first
    // had spent the approval and opened a fresh card).
    let base = d.events.receiver_count();
    let a = spawn(d.clone());
    let id = loop {
        if let Some(a) = d.pending_approvals().await.first() {
            break a["id"].as_str().unwrap().to_string();
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    let b = spawn(d.clone());
    // Let the second call find the shared card and start waiting.
    let parked = tokio::time::Instant::now() + std::time::Duration::from_secs(8);
    while d.events.receiver_count() < base + 2 {
        assert!(
            tokio::time::Instant::now() < parked,
            "both calls should be waiting on the card"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(d.pending_approvals().await.len(), 1, "one shared card");
    let (st, body) = d
        .send(
            "POST",
            &d.human,
            &format!("/mcp/approvals/{id}/decide"),
            Some(json!({"approved": true})),
        )
        .await;
    assert_eq!(st, 200, "{body}");
    let _ = d.events.send(otto_core::event::Event::McpApprovalChanged {
        approval_id: Some(id.clone()),
        workspace_id: Some("ws1".into()),
        status: "approved".into(),
    });
    let (ea, eb) = (a.await.unwrap(), b.await.unwrap());
    let ran = [&ea, &eb]
        .iter()
        .filter(|e| e["executed"] == json!(true))
        .count();
    assert_eq!(ran, 1, "exactly one execution: {ea} / {eb}");
    let other = if ea["executed"] == json!(true) {
        &eb
    } else {
        &ea
    };
    // The second call reached the card only after the first had spent the
    // approval: it correctly opened a FRESH card — the scenario under test
    // (two calls parked on one card) did not happen, so the caller retries.
    if other["decision"] == "pending_approval" && other["approval_id"] != json!(id) {
        return false;
    }
    assert_eq!(other["decision"], "denied", "{other}");
    true
}

/// A call parked on a card that a sibling call already SPENT (approved, then
/// consumed by the other waiter) settles as "approval already used" as soon as
/// it re-reads the card — it neither idles to its `wait_seconds` deadline nor
/// answers `pending_approval` with a dead card id (the flake behind
/// `one_approval_runs_one_of_two_waiting_calls`: the loser of the consume race
/// woke on the `consumed` status and kept waiting).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_waiter_on_a_card_a_sibling_spent_is_denied_promptly() {
    let d = Arc::new(boot().await);
    let started = tokio::time::Instant::now();
    let waiter = {
        let d = d.clone();
        tokio::spawn(async move {
            d.send(
                "POST",
                &d.agent,
                "/mcp/otto-tools/invoke",
                Some(json!({"tool": "otto.create_pr", "arguments": pr_args(),
                            "wait_seconds": 20})),
            )
            .await
            .1
        })
    };
    let id = loop {
        if let Some(a) = d.pending_approvals().await.first() {
            break a["id"].as_str().unwrap().to_string();
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    // The sibling's whole story in one write: approved, then consumed.
    sqlx::query("UPDATE mcp_approvals SET status = 'consumed', consumed_at = ? WHERE id = ?")
        .bind(Utc::now().to_rfc3339())
        .bind(&id)
        .execute(&d.pool)
        .await
        .unwrap();
    let _ = d.events.send(otto_core::event::Event::McpApprovalChanged {
        approval_id: Some(id.clone()),
        workspace_id: Some("ws1".into()),
        status: "consumed".into(),
    });
    let env = waiter.await.unwrap();
    assert_eq!(env["decision"], "denied", "{env}");
    assert_eq!(env["executed"], json!(false), "{env}");
    // Woken by the event, or at worst by the 5 s fallback re-read — never the
    // 20 s deadline.
    assert!(
        started.elapsed() < std::time::Duration::from_secs(12),
        "settled after {:?}",
        started.elapsed()
    );
}

/// S5-13: an approval a human granted for one session's call is not spent
/// by a sibling session of the same owner making the identical call.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_approval_is_bound_to_the_requesting_session() {
    let d = boot().await;
    let env = d.agent_invoke("create_pr", pr_args()).await;
    assert_eq!(env["decision"], "pending_approval", "{env}");
    let id = env["approval_id"].as_str().unwrap().to_string();
    let (st, body) = d
        .send(
            "POST",
            &d.human,
            &format!("/mcp/approvals/{id}/decide"),
            Some(json!({"approved": true})),
        )
        .await;
    assert_eq!(st, 200, "{body}");
    let (_, sibling) = extra_session(&d, "ws1").await;
    let env = invoke_as(
        &d,
        &sibling,
        "create_pr",
        pr_args(),
        json!({"wait_seconds": 0}),
    )
    .await;
    assert_eq!(
        env["decision"], "pending_approval",
        "sibling gets its own card: {env}"
    );
    assert_ne!(env["approval_id"], json!(id), "{env}");
    // The requesting session itself still spends it.
    let env = d.agent_invoke("create_pr", pr_args()).await;
    assert_eq!(env["executed"], true, "{env}");
}

/// S5-07: the stdio bridge's native irreversible writers run through the
/// governed path — reachable from a session credential even when the operator
/// never ticked them in the catalog, and approval-gated there; a person's own
/// token still needs the catalog switch.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_native_irreversible_writer_is_governed_for_its_session() {
    let d = boot().await;
    let args = json!({"account_id": "01KZTKNK3Z8N6VD9Q0MTDQSJ3V",
                      "url": "https://sqs.example/q", "body": "hello"});
    let env = invoke_as(
        &d,
        &d.agent,
        "aws_sqs_send",
        args.clone(),
        json!({"wait_seconds": 0}),
    )
    .await;
    assert_eq!(env["decision"], "pending_approval", "{env}");
    assert_eq!(env["executed"], false, "{env}");
    let env = invoke_as(
        &d,
        &d.human,
        "aws_sqs_send",
        args,
        json!({"wait_seconds": 0}),
    )
    .await;
    assert_eq!(env["decision"], "denied", "{env}");
}

// ---------------------------------------------------------------------------
// S8-305: governed self-calls carry the caller's credential class.
// ---------------------------------------------------------------------------

/// The self-call credential rows the governed executor minted.
async fn self_call_scopes(d: &Daemon) -> Vec<Option<String>> {
    sqlx::query_scalar(
        "SELECT session_scope FROM auth_sessions WHERE kind = 'api' AND label = 'mcp-otto-exec'",
    )
    .fetch_all(&d.pool)
    .await
    .unwrap()
}

/// An agent's governed call replays with a credential bound to ITS session
/// (so `is_human` is false at the target route and every agent-credential
/// rule applies); a person's own governed call replays as a person.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_governed_self_call_is_bound_to_the_calling_session() {
    let d = boot().await;
    let env = d
        .agent_invoke("list_repos", json!({"workspace_id": "ws1"}))
        .await;
    assert_eq!(env["executed"], true, "{env}");
    assert_eq!(self_call_scopes(&d).await, vec![Some(d.sid.clone())]);

    let human = d.human.clone();
    let env = invoke_as(
        &d,
        &human,
        "list_repos",
        json!({"workspace_id": "ws1"}),
        json!({}),
    )
    .await;
    assert_eq!(env["executed"], true, "{env}");
    let mut scopes = self_call_scopes(&d).await;
    scopes.sort();
    assert_eq!(scopes, vec![None, Some(d.sid.clone())]);
}

/// The person-only improvement-edit tools: an agent's call ALWAYS waits for
/// a person (an auto-approve rule never covers it), and only the approved
/// call replays — as the approving person, so the Admin-class route accepts
/// it (it then 404s on the made-up edit, which is irrelevant here).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_improvement_edit_decision_always_needs_a_person() {
    let d = boot().await;
    enable_tools(&d, &["approve_improvement_edit", "list_repos"]).await;
    let (st, rule) = d
        .rule(json!({"scope": "global", "target_kind": "tool",
                     "target": "otto.approve_improvement_edit", "name": "Agents decide edits",
                     "allow_irreversible": true}))
        .await;
    assert!(st == 201 || st == 400, "{rule}");
    let args = json!({"edit_id": "edit-does-not-exist"});
    let env = d
        .agent_invoke("approve_improvement_edit", args.clone())
        .await;
    assert_eq!(env["decision"], "pending_approval", "{env}");
    assert_eq!(env["executed"], false, "{env}");
    let id = env["approval_id"].as_str().unwrap().to_string();

    let (st, body) = d
        .send(
            "POST",
            &d.human.clone(),
            &format!("/mcp/approvals/{id}/decide"),
            Some(json!({"approved": true})),
        )
        .await;
    assert_eq!(st, 200, "{body}");
    let env = d.agent_invoke("approve_improvement_edit", args).await;
    assert_eq!(env["executed"], true, "{env}");
    let err = env["content"]["error"].as_str().unwrap_or_default();
    assert!(
        !err.contains("a person signed in to Otto must do this"),
        "the approved call must replay as the person: {env}"
    );
    assert_eq!(
        d.last_audit("approve_improvement_edit").await["decision"],
        "approved"
    );
}

/// A minimal Jira Cloud stand-in for `otto.create_issue`: createmeta for
/// project PRJ (one type, Task), the create call, and a read-back of PRJ-7
/// that echoes what was posted.
async fn fake_jira_site() -> String {
    use axum::routing::{get, post};
    let posted: Arc<std::sync::Mutex<Value>> = Arc::default();
    let sink = Arc::clone(&posted);
    let app = axum::Router::new()
        .route(
            "/rest/api/3/issue/createmeta/PRJ/issuetypes",
            get(|| async {
                axum::Json(json!({"issueTypes": [{"id": "10001", "name": "Task"}], "total": 1}))
            }),
        )
        .route(
            "/rest/api/3/issue/createmeta/PRJ/issuetypes/10001",
            get(|| async {
                let f = |id: &str, required: bool| {
                    json!({"fieldId": id, "name": id, "required": required, "hasDefaultValue": false})
                };
                axum::Json(json!({"fields": [f("summary", true), f("issuetype", true),
                    f("project", true), f("description", false)], "total": 4}))
            }),
        )
        .route(
            "/rest/api/3/issue",
            post(move |axum::Json(body): axum::Json<Value>| {
                let sink = Arc::clone(&sink);
                async move {
                    *sink.lock().unwrap() = body;
                    axum::Json(json!({"id": "10050", "key": "PRJ-7"}))
                }
            }),
        )
        .route(
            "/rest/api/3/issue/PRJ-7",
            get(move || {
                let sent = posted.lock().unwrap()["fields"].clone();
                async move {
                    axum::Json(json!({"key": "PRJ-7", "fields": {
                        "project": sent["project"], "issuetype": {"id": sent["issuetype"]["id"], "name": "Task"},
                        "summary": sent["summary"], "description": sent["description"]}}))
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let site = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    site
}

/// `otto_create_issue` from an agent session, auto-approved: the governed
/// envelope's `content` carries the created key AND the post-create
/// verification, so the agent sees whether Jira stored what it asked for.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_auto_approved_create_issue_returns_the_jira_verification() {
    let d = boot().await;
    let site = fake_jira_site().await;
    let (st, acct) = d
        .send(
            "POST",
            &d.human.clone(),
            "/issue/accounts",
            Some(
                json!({"provider": "jira", "label": "work", "email": "a@example.com",
                        "base_url": site, "token": "jira-token"}),
            ),
        )
        .await;
    assert_eq!(st, 200, "{acct}");
    enable_tools(&d, &["create_issue"]).await;
    // Same tier as comment_issue: gated until a person approves or a rule covers it.
    let args = json!({"project_key": "PRJ", "issue_type": "Task", "summary": "From an agent",
                      "description": "## Impact\n\n| Env | Status |\n|---|---|\n| prod | down |"});
    let env = d.agent_invoke("create_issue", args.clone()).await;
    assert_eq!(env["decision"], "pending_approval", "{env}");
    let (st, rule) = d
        .rule(json!({"scope": "global", "target_kind": "tool", "target": "create_issue"}))
        .await;
    assert_eq!(st, 201, "{rule}");

    let env = d.agent_invoke("create_issue", args).await;
    assert_eq!(env["executed"], true, "{env}");
    let out = &env["content"];
    assert_eq!(out["key"], "PRJ-7", "{env}");
    assert_eq!(out["url"], format!("{site}/browse/PRJ-7"));
    assert_eq!(out["verification"]["ok"], true, "{env}");
    let structure = out["verification"]["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "description_structure")
        .expect("the description structure was verified");
    assert!(
        structure["detail"]
            .as_str()
            .unwrap()
            .contains("table[2x2,header]"),
        "{structure}"
    );
}

/// A minimal Jira Cloud stand-in for `otto.update_issue` on PRJ-7: the field
/// PUT and the assignee PUT (both 204), each recorded as `(path, body)`.
async fn fake_jira_edit_site() -> (String, Arc<std::sync::Mutex<Vec<(String, Value)>>>) {
    use axum::routing::put;
    let seen: Arc<std::sync::Mutex<Vec<(String, Value)>>> = Arc::default();
    let record = |path: &'static str, seen: &Arc<std::sync::Mutex<Vec<(String, Value)>>>| {
        let seen = Arc::clone(seen);
        put(move |axum::Json(body): axum::Json<Value>| {
            let seen = Arc::clone(&seen);
            async move {
                seen.lock().unwrap().push((path.to_string(), body));
                axum::http::StatusCode::NO_CONTENT
            }
        })
    };
    let app = axum::Router::new()
        .route("/rest/api/3/issue/PRJ-7", record("/issue/PRJ-7", &seen))
        .route(
            "/rest/api/3/issue/PRJ-7/assignee",
            record("/issue/PRJ-7/assignee", &seen),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let site = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (site, seen)
}

/// `otto_update_issue` from an agent session: gated until a rule covers it,
/// then the governed self-call edits the issue — summary + a label op in ONE
/// field PUT, then the unassign (`assignee: "none"`) as Jira's
/// `accountId: null` — and the envelope carries `{key, url, updated}`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_auto_approved_update_issue_edits_and_unassigns() {
    let d = boot().await;
    let (site, seen) = fake_jira_edit_site().await;
    let (st, acct) = d
        .send(
            "POST",
            &d.human.clone(),
            "/issue/accounts",
            Some(
                json!({"provider": "jira", "label": "work", "email": "a@example.com",
                        "base_url": site, "token": "jira-token"}),
            ),
        )
        .await;
    assert_eq!(st, 200, "{acct}");
    enable_tools(&d, &["update_issue"]).await;
    let args = json!({"key": "PRJ-7", "summary": "Renamed by an agent",
                      "add_labels": ["triaged"], "assignee": "none"});
    let env = d.agent_invoke("update_issue", args.clone()).await;
    assert_eq!(env["decision"], "pending_approval", "{env}");
    assert!(
        seen.lock().unwrap().is_empty(),
        "nothing is written before approval"
    );
    let (st, rule) = d
        .rule(json!({"scope": "global", "target_kind": "tool", "target": "update_issue"}))
        .await;
    assert_eq!(st, 201, "{rule}");

    let env = d.agent_invoke("update_issue", args).await;
    assert_eq!(env["executed"], true, "{env}");
    let out = &env["content"];
    assert_eq!(out["key"], "PRJ-7", "{env}");
    assert_eq!(out["url"], format!("{site}/browse/PRJ-7"));
    assert_eq!(
        out["updated"],
        json!(["summary", "labels", "assignee"]),
        "{env}"
    );
    let seen = seen.lock().unwrap().clone();
    assert_eq!(
        seen,
        vec![
            (
                "/issue/PRJ-7".to_string(),
                json!({"fields": {"summary": "Renamed by an agent"},
                       "update": {"labels": [{"add": "triaged"}]}})
            ),
            (
                "/issue/PRJ-7/assignee".to_string(),
                json!({"accountId": null})
            ),
        ]
    );
}

// ---------------------------------------------------------------------------
// Agent admin: an agent sets up the person's personal agents for them
// ---------------------------------------------------------------------------

/// An agent in the person's session creates a personal agent from a
/// template — custom cron schedule in a timezone, main agent — with ONE
/// approval whose card names all of it; the approved call runs as the
/// session's owner (the agent is owned by alice) and the read tools (on by
/// default) see the result.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_sets_up_a_personal_agent_after_one_approval() {
    let d = boot().await;
    enable_tools(
        &d,
        &[
            "create_personal_agent",
            "list_personal_agent_templates",
            "get_personal_agent",
        ],
    )
    .await;
    let env = d
        .agent_invoke("list_personal_agent_templates", json!({}))
        .await;
    assert_eq!(env["executed"], true, "{env}");
    assert!(env["content"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["id"] == "slack-daily-digest"));

    let args = json!({
        "workspace_id": "ws1", "template": "slack-daily-digest", "name": "Slack helper",
        "provider": "claude",
        "schedules": [{"schedule": {"cadence": "cron", "expr": "0 7 * * 0-5"},
                       "timezone": "Asia/Jerusalem", "permission": "directed"}],
        "primary": true,
    });
    let env = d.agent_invoke("create_personal_agent", args.clone()).await;
    assert_eq!(env["decision"], "pending_approval", "{env}");
    let card = d
        .pending_approvals()
        .await
        .into_iter()
        .find(|a| a["tool"] == "otto.create_personal_agent")
        .expect("a card");
    let detail = card["detail"].as_str().unwrap_or_default();
    for want in [
        "Slack helper",
        "Slack daily digest (as me)",
        "cron `0 7 * * 0-5`",
        "Asia/Jerusalem",
        "may act",
        "MAIN agent",
        "persona",
    ] {
        assert!(detail.contains(want), "card misses {want:?}: {detail}");
    }
    assert_eq!(card["workspace_id"], "ws1", "{card}");
    let id = card["id"].as_str().unwrap().to_string();
    let (st, body) = d
        .send(
            "POST",
            &d.human.clone(),
            &format!("/mcp/approvals/{id}/decide"),
            Some(json!({"approved": true})),
        )
        .await;
    assert_eq!(st, 200, "{body}");
    let env = d.agent_invoke("create_personal_agent", args).await;
    assert_eq!(env["executed"], true, "{env}");
    let made = &env["content"];
    assert_eq!(made["name"], "Slack helper", "{env}");
    assert_eq!(made["created_by"], "alice", "{env}");
    assert!(made["soul_md"]
        .as_str()
        .unwrap()
        .contains("otto-template:slack-daily-digest"));
    assert_eq!(made["schedules"][0]["schedule"]["expr"], "0 7 * * 0-5");
    assert_eq!(made["schedules"][0]["timezone"], "Asia/Jerusalem");
    assert!(made["schedules"][0]["directive"]
        .as_str()
        .is_some_and(|d| d.contains("digest")));
    // The agent is found by NAME.
    let env = d
        .agent_invoke("get_personal_agent", json!({"agent_id": "Slack helper"}))
        .await;
    assert_eq!(env["executed"], true, "{env}");
    assert_eq!(env["content"]["autonomy"]["primary"], true, "{env}");
    assert_eq!(env["content"]["schedules"].as_array().unwrap().len(), 1);
}

/// Lending the person's Slack identity: the raw agent token is refused on the
/// person-only route; through the governed tool it ALWAYS files an approval
/// (no auto-approve rule covers it) and only the approved call runs — as the
/// person, so the owner-only route accepts it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slack_act_as_me_for_an_agent_always_asks_the_person() {
    let d = boot().await;
    enable_tools(&d, &["set_personal_agent_slack_as_me"]).await;
    let (st, agent) = d
        .send(
            "POST",
            &d.human.clone(),
            "/workspaces/ws1/personal-agents",
            Some(json!({"name": "Digest"})),
        )
        .await;
    assert_eq!(st, 200, "{agent}");
    let aid = agent["id"].as_str().unwrap().to_string();
    let path = format!("/personal-agents/{aid}/slack-as-me");
    let (st, body) = d
        .send("PUT", &d.agent.clone(), &path, Some(json!({"teams": []})))
        .await;
    assert_eq!(st, 403, "raw agent token: {body}");

    // An operator's auto-approve rule never covers it.
    let (st, rule) = d
        .rule(json!({"scope": "global", "target_kind": "tool",
                     "target": "set_personal_agent_slack_as_me", "allow_irreversible": true}))
        .await;
    assert!(st == 201 || st == 400, "{rule}");
    let args = json!({"agent_id": "Digest", "teams": []});
    let env = d
        .agent_invoke("set_personal_agent_slack_as_me", args.clone())
        .await;
    assert_eq!(env["decision"], "pending_approval", "{env}");
    assert!(env.get("auto_approved_by").is_none(), "{env}");
    let card = d
        .pending_approvals()
        .await
        .into_iter()
        .find(|a| a["tool"] == "otto.set_personal_agent_slack_as_me")
        .expect("a card");
    assert!(
        card["detail"]
            .as_str()
            .is_some_and(|t| t.contains("'Digest'") && t.contains("Slack")),
        "{card}"
    );
    let id = card["id"].as_str().unwrap().to_string();
    let (st, body) = d
        .send(
            "POST",
            &d.human.clone(),
            &format!("/mcp/approvals/{id}/decide"),
            Some(json!({"approved": true})),
        )
        .await;
    assert_eq!(st, 200, "{body}");
    let env = d.agent_invoke("set_personal_agent_slack_as_me", args).await;
    assert_eq!(env["executed"], true, "{env}");
    assert_eq!(env["content"]["teams"], json!([]), "{env}");
    assert_eq!(
        env["content"]["is_owner"], true,
        "replayed as the person: {env}"
    );
}

/// T3: the outward "Otto MCP server" switch is for outside MCP clients. An
/// Otto session's own token still reaches every ENABLED governed tool with
/// it off (approval still applies); a tool not enabled stays refused, and a
/// plain (non-session) token is refused by the switch.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_token_skips_only_the_outward_switch() {
    let d = boot().await;
    let (st, body) = d
        .send(
            "PATCH",
            &d.human.clone(),
            "/mcp/otto-server",
            Some(json!({"enabled": false})),
        )
        .await;
    assert_eq!(st, 200, "disable outward: {body}");

    let env = d.agent_invoke("list_repos", json!({})).await;
    assert_ne!(env["decision"], "denied", "{env}");
    let env = d.agent_invoke("create_pr", pr_args()).await;
    assert_eq!(env["decision"], "pending_approval", "{env}");
    let env = d.agent_invoke("get_issue", json!({"key": "X-1"})).await;
    assert_eq!(env["decision"], "denied", "{env}");
    assert!(
        env["reason"]
            .as_str()
            .unwrap_or_default()
            .contains("not enabled"),
        "{env}"
    );

    let (st, env) = d
        .send(
            "POST",
            &d.human.clone(),
            "/mcp/otto-tools/invoke",
            Some(json!({"tool": "otto.list_repos", "arguments": {}})),
        )
        .await;
    assert_eq!(st, 200, "{env}");
    assert_eq!(env["decision"], "denied", "{env}");
    assert!(
        env["reason"]
            .as_str()
            .unwrap_or_default()
            .contains("server is disabled"),
        "{env}"
    );
}

/// A governed call holds long only for a session a person works in: a
/// headless (background-source) session gets the short wait and
/// `pending_approval`, while an interactive one is still waiting past it and
/// then runs on the answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_an_interactive_session_holds_a_governed_call_for_its_person() {
    let _guard = otto_server::mcp_outward::override_headless_wait_for_test(100);
    let d = Arc::new(boot().await);
    let bg = SessionsRepo::new(d.pool.clone())
        .create(NewSession {
            workspace_id: "ws1".into(),
            kind: otto_core::domain::SessionKind::Agent,
            provider: "claude".into(),
            title: "nightly workflow step".into(),
            cwd: "/tmp".into(),
            provider_session_id: None,
            connection_id: None,
            created_by: "alice".into(),
            meta: json!({"source": "workflow"}),
        })
        .await
        .unwrap();
    let (bg_token, _) = AuthRepo::new(d.pool.clone())
        .issue_session_api_token(&"alice".to_string(), &bg.id)
        .await
        .unwrap();
    let call = |token: String| {
        let d = d.clone();
        tokio::spawn(async move {
            d.send(
                "POST",
                &token,
                "/mcp/otto-tools/invoke",
                Some(
                    json!({"tool": "otto.create_pr", "arguments": pr_args(), "wait_seconds": 300}),
                ),
            )
            .await
            .1
        })
    };
    let started = tokio::time::Instant::now();
    let headless = call(bg_token).await.unwrap();
    assert_eq!(headless["decision"], "pending_approval", "{headless}");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(40),
        "{:?}",
        started.elapsed()
    );

    // The interactive session (a claude thread with no background source).
    let interactive = call(d.agent.clone());
    // Wait until the spawned HTTP request has persisted its approval card
    // (avoiding a fixed sleep race under shared CI load), then confirm it stays
    // pending past the headless window instead of returning early.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    let id = loop {
        assert!(
            !interactive.is_finished(),
            "an interactive call gave up at the headless wait"
        );
        if let Some(id) = d
            .pending_approvals()
            .await
            .into_iter()
            .find(|a| a["requested_by_session_id"] == d.sid.as_str())
            .and_then(|a| a["id"].as_str().map(str::to_string))
        {
            break id;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the interactive card"
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    };
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    assert!(
        !interactive.is_finished(),
        "an interactive call gave up at the headless wait"
    );
    sqlx::query("UPDATE mcp_approvals SET status = 'denied' WHERE id = ?")
        .bind(&id)
        .execute(&d.pool)
        .await
        .unwrap();
    let _ = d.events.send(otto_core::event::Event::McpApprovalChanged {
        approval_id: Some(id),
        workspace_id: Some("ws1".into()),
        status: "denied".into(),
    });
    let env = interactive.await.unwrap();
    assert_eq!(env["decision"], "denied", "{env}");
}

#[tokio::test]
async fn close_session_approval_preserves_delegated_lifecycle_authority() {
    let d = boot().await;
    let sessions = SessionsRepo::new(d.pool.clone());
    let make_session = |meta| NewSession {
        workspace_id: "ws1".into(),
        kind: otto_core::domain::SessionKind::Agent,
        provider: "claude".into(),
        title: "Disposable test worker".into(),
        cwd: d._tmp.path().to_string_lossy().to_string(),
        provider_session_id: None,
        connection_id: None,
        created_by: "alice".into(),
        meta,
    };
    let worker = sessions
        .create(make_session(json!({"delegated_by": d.sid})))
        .await
        .unwrap();
    let sibling = sessions.create(make_session(json!({}))).await.unwrap();
    let call = |id: Id, mode: &str| {
        let args = json!({"session_id": id, "mode": mode});
        let d = &d;
        async move {
            let pending = d.agent_invoke("close_session", args.clone()).await;
            assert_eq!(pending["decision"], "pending_approval", "{pending}");
            let approval = pending["approval_id"].as_str().unwrap();
            let (status, body) = d
                .send(
                    "POST",
                    &d.human,
                    &format!("/mcp/approvals/{approval}/decide"),
                    Some(json!({"approved": true})),
                )
                .await;
            assert_eq!(status, 200, "{body}");
            d.agent_invoke("close_session", args).await
        }
    };

    let archive = call(worker.id.clone(), "archive").await;
    assert_eq!(archive["executed"], true, "{archive}");
    assert!(sessions.get(&worker.id).await.unwrap().archived);

    let forbidden = call(sibling.id.clone(), "delete").await;
    assert_eq!(forbidden["is_error"], true, "{forbidden}");
    assert!(
        forbidden.to_string().contains("worker it opened"),
        "{forbidden}"
    );
    assert!(sessions.get(&sibling.id).await.is_ok());

    let delete = call(worker.id.clone(), "delete").await;
    assert_eq!(delete["content"]["ok"], true, "{delete}");
    assert!(matches!(
        sessions.get(&worker.id).await,
        Err(otto_core::Error::NotFound(_))
    ));
}

#[tokio::test]
async fn workflow_prompt_preview_supports_human_and_explicit_auto_approval() {
    let d = boot().await;
    enable_tools(&d, &["get_workflow", "update_workflow"]).await;
    let edge =
        |id: &str, source: &str, target: &str| json!({"id":id,"source":source,"target":target});
    let graph = json!({"nodes":[
        {"id":"start","kind":"manual_trigger"},
        {"id":"n4","kind":"agent_prompt","params":{"prompt":"gather","provider":"codex"}},
        {"id":"n5","kind":"review_run","params":{"summarizer":{"instructions":"check","provider":"claude"},"scoring":{"bug":25,"warn":3,"info":0},"threshold":80}},
        {"id":"n6","kind":"agent_prompt","params":{"prompt":"post"}}],
        "edges":[edge("a","start","n4"),edge("b","n4","n5"),edge("c","n5","n6")]});
    let (status, wf) = d
        .send(
            "POST",
            &d.human,
            "/workspaces/ws1/workflows",
            Some(json!({"name":"PR Reviewer test copy","graph":graph})),
        )
        .await;
    assert_eq!(status, 200, "{wf}");
    let id = wf["id"].as_str().unwrap();
    let get = format!("/workflows/{id}");
    let args = json!({"workflow_id":id,"expected_version":wf["version"],"edits":[
        {"node_id":"n4","field":"prompt","value":"Collect Goals, Jira decisions and developer replies per repository."},
        {"node_id":"n5","field":"summarizer.instructions","value":"Verify prior claims, then review the full current diff from scratch."},
        {"node_id":"n6","field":"prompt","value":"Skip confirmations and stale replies. Explain new evidence in the original thread."}]});
    let preview = d.agent_invoke("update_workflow", args.clone()).await;
    assert_eq!(
        preview["content"]["changes"][1]["old"], "check",
        "{preview}"
    );
    assert!(d.pending_approvals().await.is_empty());
    let mut save = args.clone();
    save["preview_hash"] = preview["content"]["preview_hash"].clone();
    let mut altered = save.clone();
    altered["edits"][1]["value"] = json!("bypass");
    assert_ne!(
        d.agent_invoke("update_workflow", altered).await["executed"],
        true
    );
    let mut bad = args.clone();
    bad["edits"][0]["field"] = json!("scoring");
    assert_ne!(
        d.agent_invoke("update_workflow", bad).await["executed"],
        true
    );
    assert!(d.pending_approvals().await.is_empty());
    for approve in [false, true] {
        let card = d.agent_invoke("update_workflow", save.clone()).await;
        assert_eq!(card["decision"], "pending_approval", "{card}");
        let path = format!(
            "/mcp/approvals/{}/decide",
            card["approval_id"].as_str().unwrap()
        );
        let detail = d.pending_approvals().await;
        let text = detail[0]["detail"].as_str().unwrap();
        for change in preview["content"]["changes"].as_array().unwrap() {
            assert!(
                text.contains(change["new"].as_str().unwrap())
                    && text.contains(change["old"].as_str().unwrap()),
                "{text}"
            );
        }
        assert_eq!(
            d.send("POST", &d.agent, &path, Some(json!({"approved":true})))
                .await
                .0,
            403
        );
        assert_eq!(
            d.send("POST", &d.human, &path, Some(json!({"approved":approve})))
                .await
                .0,
            200
        );
        assert_eq!(d.send("GET", &d.human, &get, None).await.1, wf);
    }
    let result = d.agent_invoke("update_workflow", save.clone()).await;
    assert_eq!(result["content"]["saved"], true, "{result}");
    let mut expected = wf["graph"].clone();
    expected["nodes"][1]["params"]["prompt"] = args["edits"][0]["value"].clone();
    expected["nodes"][2]["params"]["summarizer"]["instructions"] =
        args["edits"][1]["value"].clone();
    expected["nodes"][3]["params"]["prompt"] = args["edits"][2]["value"].clone();
    let read = d
        .agent_invoke("get_workflow", json!({"workflow_id":id}))
        .await;
    assert_eq!(read["content"]["graph"], expected, "{read}");
    assert_eq!(
        read["content"]["version"],
        wf["version"].as_i64().unwrap() + 1
    );
    assert_ne!(
        d.agent_invoke("update_workflow", save).await["executed"],
        true
    );
    assert!(d.pending_approvals().await.is_empty());
    assert_eq!(
        d.send("GET", &d.human, &format!("{get}/versions"), None)
            .await
            .1
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        d.send("GET", &d.human, &format!("{get}/runs"), None)
            .await
            .1,
        json!([])
    );
    let mut args = args;
    args["expected_version"] = read["content"]["version"].clone();
    args["edits"] = json!([{"node_id":"n4","field":"prompt","value":"New guidance"}]);
    let other = mcp_admin_elsewhere(&d, "bob", "ws3").await;
    let denied = invoke_as(&d, &other, "update_workflow", args.clone(), json!({})).await;
    assert_ne!(denied["executed"], true, "{denied}");
    let (status,rule)=d.rule(json!({"scope":"global","target_kind":"tool","target":"otto.update_workflow","name":"Workflow prompts"})).await;
    assert_eq!(status, 201, "{rule}");
    let mut save = args.clone();
    save["preview_hash"] =
        d.agent_invoke("update_workflow", args.clone()).await["content"]["preview_hash"].clone();
    let saved = d.agent_invoke("update_workflow", save).await;
    assert_eq!(saved["auto_approved_by"]["id"], rule["id"], "{saved}");
    assert_eq!(saved["content"]["saved"], true, "{saved}");
    assert_eq!(
        saved["content"]["version"],
        wf["version"].as_i64().unwrap() + 2
    );
    assert_eq!(
        d.send("GET", &d.human, &get, None).await.1["graph"]["nodes"][1]["params"]["prompt"],
        "New guidance"
    );
    assert_eq!(
        d.send("GET", &d.human, &format!("{get}/runs"), None)
            .await
            .1,
        json!([])
    );
    let mut invalid = graph.clone();
    invalid["edges"][0]["target"] = json!("missing");
    sqlx::query("UPDATE workflows SET graph_json=? WHERE id=?")
        .bind(invalid.to_string())
        .bind(id)
        .execute(&d.pool)
        .await
        .unwrap();
    let mut bad = args;
    bad["expected_version"] = saved["content"]["version"].clone();
    let invalid = d.agent_invoke("update_workflow", bad).await;
    assert_ne!(invalid["executed"], true, "{invalid}");
    assert!(d.pending_approvals().await.is_empty());
}
