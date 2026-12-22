//! `resource_changed` (ws.md § `resource_changed`): every client sees a write
//! made by any other client without reloading.
//!
//! Guards (source-level, like `route_inventory` / `policy_coverage`):
//! - every mutating route the daemon registers either emits `resource_changed`
//!   (a route of `otto_sessions::live_resources::RESOURCE_RULES`) or is
//!   classified in [`NOT_A_LIST_WRITE`] with the reason it needs no cue — a new
//!   route family fails here until someone decides;
//! - no rule names a route that does not exist (or has no write method);
//! - the kinds match `LIVE_RESOURCE_KINDS` in `ui/src/lib/api/types/events.ts` and
//!   are documented in ws.md (`ui/unit/resourceSync.test.ts` then fails on a
//!   kind no UI code subscribes to).
//!
//! Delivery (the real router + `/ws/events`): a write by one user reaches a
//! viewer of the workspace, not a user outside it; a workspace-less write
//! reaches everyone without an id; a per-user one only the actor; a failed
//! write sends nothing.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use axum::http::Method;
use futures_util::{SinkExt, StreamExt};
use otto_core::domain::WorkspaceRole;
use otto_sessions::live_resources::{rules_for, RESOURCE_RULES};
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message};

use super::route_inventory::{registered_routes, repo_root};

/// Has a specific event of its own (named) — leave it.
const OWN: &str = "own event";
/// A run, test, preview, send or remote side effect — no Otto list changes.
const ACTION: &str = "action";
/// Per-window, per-device or external live state with its own stream/poll.
const LIVE: &str = "live state";
/// Public, agent-only or ingest endpoint (outside the protected router).
const PUBLIC: &str = "public/agent";
/// A listed resource NOT converted yet: other clients stay stale until a
/// reload/refocus. Every entry here is a known gap — convert it by adding a
/// rule + a UI `syncResource`, then delete the line.
const GAP: &str = "UNCONVERTED";

/// Route-prefix classification for writes that do not emit
/// `resource_changed`. `{}` matches any param; first match wins; a route a
/// rule covers never consults this table.
const NOT_A_LIST_WRITE: &[(&str, &str)] = &[
    // Connection library: `connections_changed` (live_events.rs); the rest
    // are live connection actions (db/sftp/ssh/test/open).
    ("/connections", OWN),
    ("/connection-sections", OWN),
    ("/workspaces/{}/connections", OWN),
    ("/workspaces/{}/connection-sections", OWN),
    ("/state/connections", ACTION),
    // Specific events.
    ("/aws", OWN),             // aws_account_updated + console actions
    ("/k8s/discover", ACTION), // previews an unsaved kubeconfig's contexts
    ("/k8s", OWN),             // k8s_cluster_updated (+ console actions)
    ("/personal-agents", OWN), // personal_agent_changed
    ("/workspaces/{}/personal-agents", OWN),
    ("/agent-rooms/{}/messages", OWN),  // agent_room_message
    ("/workspaces/{}/api-client", OWN), // api_client_changed + execute
    ("/api-client", ACTION),
    ("/design/projects", GAP),
    ("/design/3d/providers", GAP),
    ("/design", OWN),  // design_artifact_updated / design_link_updated / jobs
    ("/product", OWN), // product_changed
    ("/workspaces/{}/product", OWN),
    ("/sessions", OWN), // session_* events
    ("/workspaces/{}/sessions", OWN),
    ("/runtime-sessions", OWN), // agent_runtime_event
    ("/workspaces/{}/runtime-sessions", OWN),
    ("/workspaces/{}/agents", OWN),
    ("/workspaces/{}/transcript", OWN),
    ("/admin/sessions", OWN),
    ("/app/kill-sessions", OWN),
    ("/factory", OWN), // factory_item_updated (+ the pull request it opens)
    ("/workspaces/{}/factory", OWN),
    ("/thread-flows", OWN), // thread_flow_updated (+ heavy-lock, checks)
    ("/workspaces/{}/thread-flows", OWN),
    ("/workflow-runs", OWN), // workflow_run_updated
    ("/workflows/{}/run", ACTION),
    ("/workflows/{}/validate", ACTION),
    ("/workflows/{}/optimize", ACTION),
    ("/workflows/{}/triggers/preview", ACTION),
    ("/workflows/{}/webhook", PUBLIC),
    ("/workspaces/{}/workflows/generate", ACTION),
    ("/reviews", OWN),           // review_changed
    ("/findings", OWN),          // finding_updated
    ("/skill-evaluations", OWN), // skill_eval_updated
    ("/workspaces/{}/skill-evaluations", OWN),
    ("/skill-reviews", OWN), // skill_review_updated
    ("/workspaces/{}/skill-reviews", OWN),
    ("/notifications", OWN), // notifications_changed
    ("/access/{}/{}/preview", ACTION),
    ("/access", OWN), // resource_access_changed (groups and presets too)
    ("/users/{}/grants", OWN),
    ("/users/{}/plugin-grants", OWN),
    ("/mcp/approvals", OWN), // mcp_approval_changed
    ("/improvement", OWN),   // improvement_*
    ("/self-improvement", GAP),
    ("/workspaces/{}/self-improvement/run", OWN),
    ("/workspaces/{}/self-improvement", GAP),
    ("/browser", OWN), // browser_tab_updated / browser_live_session_updated
    ("/workspaces/{}/browser", OWN),
    ("/repos", OWN), // repo_status_changed (git operations on a repo)
    // `resource_changed` (repo) from the handler, only for a new row.
    ("/workspaces/{}/repos/detect", OWN),
    ("/vault/docs-agents", OWN), // run progress (liveQuery)
    ("/workspaces/{}/vault/vaults/{}/docs-agents", OWN),
    ("/workspaces/{}/vault/vaults/{}/search", ACTION),
    ("/workspaces/{}/vault/vaults/{}/okf/validate", ACTION),
    ("/workspaces/{}/vault/vaults/{}", GAP), // notes/files inside a vault
    // Actions and remote side effects.
    ("/brokers", ACTION),      // Kafka topics/groups/produce/consume/test
    ("/jenkins", ACTION),      // builds, input, replay, lint, logs, test
    ("/argocd", ACTION),       // sync, rollback, refresh, test
    ("/gha", ACTION),          // dispatch/re-run/cancel, downloads, test
    ("/git/accounts", ACTION), // …/test
    ("/issue", ACTION),        // Jira/Confluence writes (remote)
    ("/mcp/otto-server/search", ACTION),
    ("/mcp", ACTION),             // invoke, oauth start, evaluate
    ("/scheduled-tasks", ACTION), // preview / run / cancel (run events)
    ("/plugin-admin/preview", ACTION),
    ("/plugin-host", ACTION),
    ("/plugins", ACTION),
    ("/db-assist", ACTION),
    ("/db", ACTION), // multi-run, widget run
    ("/database-changes", GAP),
    ("/canvas/assist", ACTION),
    ("/canvas/scenes/{}/assist", OWN), // canvas_updated
    ("/canvas", GAP),                  // design_source_changed has no scene-list consumer
    ("/workspaces/{}/canvas", GAP),
    ("/workspaces/{}/memory/recall", ACTION),
    ("/workspaces/{}/memory/search", ACTION),
    ("/golden-tasks/{}/run", ACTION),
    ("/golden-tasks", GAP),
    ("/workspaces/{}/golden-tasks", GAP),
    ("/eval-matrices", ACTION),
    ("/workspaces/{}/eval-matrices", ACTION),
    ("/workspaces/{}/integrations/{}/test", ACTION),
    ("/workspaces/{}/integrations/slack", ACTION),
    ("/integrations/slack/me/{}/test", ACTION),
    ("/workspaces/{}/context/preview", ACTION),
    ("/workspaces/{}/context/materialize", ACTION),
    ("/workspaces/{}/projects", GAP),
    ("/projects", GAP),
    ("/workspaces/{}/security-targets", GAP),
    ("/security-targets/{}/confirm", ACTION),
    ("/security-targets/{}/resolve", ACTION),
    ("/security-targets", GAP),
    ("/security-profiles/{}/test", ACTION),
    ("/security-profiles", GAP),
    ("/rooms", ACTION),    // …/invites
    ("/room-recaps", OWN), // the room's own socket
    ("/room-recap-settings", GAP),
    ("/room-settings", GAP),
    ("/room-join", PUBLIC),
    ("/room-paste", PUBLIC),
    ("/room-prompt", PUBLIC),
    ("/phone/pair", PUBLIC),
    ("/phone/pairings", ACTION), // a new phone is announced by its poll
    // Capture, upload, copy: no page lists snips.
    ("/snips", ACTION),
    ("/repo-rules", GAP),
    ("/scratches", LIVE),
    ("/ide", LIVE), // per-window IDE state (ide_fs_changed, LSP, DAP…)
    ("/workspaces/{}/lsp", ACTION),
    ("/simulators", LIVE), // device state, own streams
    ("/containers", LIVE), // Docker state lives in the engine
    ("/state", ACTION),    // archive / git export / restore
    ("/telemetry/config", GAP),
    ("/telemetry", ACTION),
    ("/usage/budgets", GAP),
    ("/usage/config", GAP),
    ("/usage/limits", GAP),
    ("/usage", ACTION),
    ("/insights", ACTION), // run (its start and end are announced by otto-insights)
    ("/admin", ACTION),    // impersonate, secrets, storage clean (announces itself)
    ("/auth/provider-accounts/{}/login", ACTION),
    ("/auth", ACTION),              // login / logout
    ("/workspaces/{}/mcp", ACTION), // context-packet, session-attach
    ("/workspaces/{}/broadcast", ACTION),
    ("/workspaces/{}/relay", ACTION),
    ("/workspaces/{}/orchestrate", ACTION),
    ("/workspaces/{}/providers", ACTION),
    ("/providers", ACTION),
    ("/secret-requests", OWN), // secret_request_updated
    ("/ui", OWN),              // agent UI control frames
    ("/share", PUBLIC),
    ("/onboarding", PUBLIC),
    ("/webhooks", PUBLIC),
    ("/ingest", PUBLIC),
    ("/edge", PUBLIC),
    ("/client", ACTION), // client error reports
    ("/upload", ACTION),
    ("/fs", ACTION),
    ("/api/v1/mcp", PUBLIC), // ottod's remote MCP endpoint
];

fn seg_match(pattern: &str, path: &str) -> bool {
    let mut p = pattern.split('/');
    let mut r = path.split('/');
    loop {
        match (p.next(), r.next()) {
            (None, _) => return true,
            (Some(a), Some(b)) if a == b || (a == "{}" && b.starts_with('{')) => {}
            _ => return false,
        }
    }
}

fn classified(path: &str) -> Option<&'static str> {
    NOT_A_LIST_WRITE
        .iter()
        .find(|(p, _)| seg_match(p, path))
        .map(|(_, why)| *why)
}

fn mutating(routes: &BTreeMap<(String, String), String>) -> BTreeSet<(String, String)> {
    routes
        .keys()
        .filter(|(m, _)| matches!(m.as_str(), "POST" | "PUT" | "PATCH" | "DELETE"))
        .cloned()
        .collect()
}

#[test]
fn every_mutating_route_emits_or_is_classified() {
    let routes = registered_routes(&repo_root());
    let writes = mutating(&routes);
    assert!(
        writes.len() > 500,
        "only {} writes — scan broke",
        writes.len()
    );
    let mut missing = Vec::new();
    for (m, p) in &writes {
        let method = Method::from_bytes(m.as_bytes()).unwrap();
        if rules_for(&method, p).next().is_some() || classified(p).is_some() {
            continue;
        }
        missing.push(format!("{m} {p}"));
    }
    assert!(
        missing.is_empty(),
        "mutating routes with no `resource_changed` rule and no classification. If the \
         route changes something a list shows, add it to RESOURCE_RULES \
         (crates/otto-sessions/src/live_resources.rs) and subscribe the list in the UI \
         (`syncResource`); otherwise classify it in NOT_A_LIST_WRITE:\n  {}",
        missing.join("\n  ")
    );
}

#[test]
fn every_rule_route_is_a_registered_write() {
    let routes = registered_routes(&repo_root());
    let writes = mutating(&routes);
    let mut dead = Vec::new();
    for rule in RESOURCE_RULES {
        for r in rule.routes {
            if !writes.iter().any(|(_, p)| p == r) {
                dead.push(format!("{}: {r}", rule.kind));
            }
        }
    }
    assert!(
        dead.is_empty(),
        "rules naming no registered write route:\n  {}",
        dead.join("\n  ")
    );
}

#[test]
fn kinds_match_the_ui_list_and_the_contract() {
    let root = repo_root();
    let ts = std::fs::read_to_string(root.join("ui/src/lib/api/types/events.ts")).unwrap();
    let block = ts
        .split("export const LIVE_RESOURCE_KINDS = [")
        .nth(1)
        .and_then(|s| s.split("] as const").next())
        .expect("LIVE_RESOURCE_KINDS in ui/src/lib/api/types/events.ts");
    let ui: BTreeSet<String> = block
        .split(',')
        .map(|s| s.trim().trim_matches('\'').to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let rust: BTreeSet<String> = RESOURCE_RULES.iter().map(|r| r.kind.to_string()).collect();
    assert_eq!(
        rust.len(),
        RESOURCE_RULES.len(),
        "duplicate kind in RESOURCE_RULES"
    );
    assert_eq!(rust, ui, "RESOURCE_RULES kinds vs LIVE_RESOURCE_KINDS (TS)");
    let ws_md = std::fs::read_to_string(root.join("docs/contracts/ws.md")).unwrap();
    let undocumented: Vec<_> = rust
        .iter()
        .filter(|k| !ws_md.contains(&format!("`{k}`")))
        .collect();
    assert!(
        undocumented.is_empty(),
        "kinds missing from ws.md: {undocumented:?}"
    );
}

// ---- delivery through the real router and `/ws/events` -------------------

pub(super) type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

pub(super) async fn subscribe(addr: std::net::SocketAddr, bearer: &str) -> Socket {
    let mut req = format!("ws://{addr}/ws/events")
        .into_client_request()
        .unwrap();
    req.headers_mut().insert(
        "sec-websocket-protocol",
        format!("otto-bearer, {bearer}").parse().unwrap(),
    );
    let (mut socket, _) = tokio_tungstenite::connect_async(req).await.unwrap();
    socket
        .send(Message::text(
            json!({"type":"subscribe","topics":["resource_changed"]}).to_string(),
        ))
        .await
        .unwrap();
    // The `subscribe_ack`.
    let ack = tokio::time::timeout(Duration::from_secs(3), socket.next())
        .await
        .expect("subscribe ack")
        .unwrap()
        .unwrap();
    assert!(ack.to_text().unwrap().contains("resource_changed"));
    socket
}

/// The `resource_changed` frames a socket receives within `wait`.
pub(super) async fn drain(socket: &mut Socket, wait: Duration) -> Vec<Value> {
    let mut out = Vec::new();
    while let Ok(Some(Ok(msg))) = tokio::time::timeout(wait, socket.next()).await {
        if let Ok(v) = serde_json::from_str::<Value>(msg.to_text().unwrap_or("")) {
            if v["type"] == "resource_changed" {
                out.push(v);
            }
        }
    }
    out
}

#[tokio::test]
async fn writes_reach_other_clients_with_access_only() {
    let temp = tempfile::tempdir().unwrap();
    let pool = otto_state::open(&temp.path().join("otto.db"))
        .await
        .unwrap();
    let ctx = otto_server::ServerCtx::for_tests(&pool, temp.path()).await;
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
    let dir = temp.path().to_str().unwrap();
    let ws = ctx
        .workspaces
        .create("Shared", dir, &root.id)
        .await
        .unwrap();
    let other = ctx
        .workspaces
        .create("Private", dir, &root.id)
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

    let tell_owner = otto_rooms::RoomsCtx::owner_cue(&ctx);
    let (api, extra) = otto_server::modules::module_routers(&ctx);
    let app = otto_server::build_router(ctx, api, extra);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let mut member_ws = subscribe(addr, &member_tok).await;
    let mut outsider_ws = subscribe(addr, &outsider_tok).await;
    let mut root_ws = subscribe(addr, &root_tok).await;

    let http = reqwest::Client::new();
    let base = format!("http://{addr}/api/v1");
    let create_dashboard = |wid: &str| {
        http.post(format!("{base}/workspaces/{wid}/db/dashboards"))
            .bearer_auth(&root_tok)
            .header("x-otto-origin", "win-1")
            .json(&json!({"name": "Ops"}))
            .send()
    };
    // A workspace-scoped write in the shared workspace, then one in the
    // private workspace.
    let shared = create_dashboard(&ws.id).await.unwrap();
    assert!(shared.status().is_success(), "create: {}", shared.status());
    let private = create_dashboard(&other.id).await.unwrap();
    assert!(private.status().is_success());
    // A workspace-less write (every client, no id) and a per-user one.
    let user = http
        .post(format!("{base}/users"))
        .bearer_auth(&root_tok)
        .json(&json!({"username": "newcomer", "password": "correct-horse-battery-staple"}))
        .send()
        .await
        .unwrap();
    assert!(user.status().is_success(), "user: {}", user.status());
    let token = http
        .post(format!("{base}/auth/tokens"))
        .bearer_auth(&root_tok)
        .json(&json!({"label": "ci"}))
        .send()
        .await
        .unwrap();
    assert!(token.status().is_success(), "token: {}", token.status());
    // A room of the member's that the daemon itself changed.
    tell_owner(&member.id, "room");
    // A failed write (a member may not create here → not 2xx) sends nothing.
    let failed = http
        .post(format!("{base}/workspaces/{}/db/dashboards", ws.id))
        .bearer_auth(&member_tok)
        .json(&json!({"name": "Nope"}))
        .send()
        .await
        .unwrap();
    assert!(
        !failed.status().is_success(),
        "viewer write: {}",
        failed.status()
    );

    let wait = Duration::from_millis(600);
    let member_got = drain(&mut member_ws, wait).await;
    let outsider_got = drain(&mut outsider_ws, wait).await;
    let root_got = drain(&mut root_ws, wait).await;

    let kinds = |v: &[Value]| -> Vec<String> {
        v.iter()
            .map(|e| {
                let ws = e["workspace_id"].as_str().unwrap_or("-");
                format!("{}@{ws}", e["kind"].as_str().unwrap())
            })
            .collect()
    };
    // The member sees the shared workspace's change (with id + origin) and
    // the global user cue — not the private workspace's, not root's token —
    // and is the only one told about their room (root is not).
    assert_eq!(
        kinds(&member_got),
        vec![
            format!("db_dashboard@{}", ws.id),
            "user@-".to_string(),
            "room@-".to_string(),
        ],
        "{member_got:?}"
    );
    let shared_ev = &member_got[0];
    assert_eq!(shared_ev["op"], "created");
    assert_eq!(shared_ev["origin"], "win-1");
    assert!(shared_ev.get("user_id").is_none());
    let user_ev = &member_got[1];
    assert!(
        user_ev.get("id").is_none(),
        "a global cue carries no id: {user_ev}"
    );
    // The outsider sees only the global cue.
    assert_eq!(
        kinds(&outsider_got),
        vec!["user@-".to_string()],
        "{outsider_got:?}"
    );
    // Root sees both workspaces, the user and its own token change.
    assert_eq!(
        kinds(&root_got),
        vec![
            format!("db_dashboard@{}", ws.id),
            format!("db_dashboard@{}", other.id),
            "user@-".to_string(),
            "api_token@-".to_string(),
        ],
        "{root_got:?}"
    );
    assert_eq!(root_got[3]["user_id"], root.id.as_str());
    server.abort();
}

/// The Settings pages: a workspace's own settings reach its members, a
/// person's own settings reach that person alone, a daemon-wide one is a bare
/// cue, and a refused write says nothing.
#[tokio::test]
async fn settings_writes_reach_the_right_people() {
    let temp = tempfile::tempdir().unwrap();
    let pool = otto_state::open(&temp.path().join("otto.db"))
        .await
        .unwrap();
    let ctx = otto_server::ServerCtx::for_tests(&pool, temp.path()).await;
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
    let app = otto_server::build_router(ctx, api, extra);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let mut root_ws = subscribe(addr, &root_tok).await;
    let mut member_ws = subscribe(addr, &member_tok).await;
    let mut outsider_ws = subscribe(addr, &outsider_tok).await;

    let http = reqwest::Client::new();
    let base = format!("http://{addr}/api/v1");
    let send = |method: Method, path: String, tok: String, body: Value| {
        let req = http
            .request(method, format!("{base}{path}"))
            .bearer_auth(tok)
            .json(&body);
        async move { req.send().await.unwrap() }
    };
    for (method, path, body) in [
        (
            Method::PUT,
            format!("/workspaces/{}/context", ws.id),
            json!({ "context_version": 0, "goal_md": "Use British spelling." }),
        ),
        (
            Method::POST,
            format!("/workspaces/{}/memories", ws.id),
            json!({ "scope": "workspace", "kind": "fact", "title": "t", "body": "b", "source_kind": "manual" }),
        ),
        (
            Method::PUT,
            "/admin/storage/logs/retention".to_string(),
            json!({ "days": 30 }),
        ),
        (
            Method::POST,
            "/auth/provider-accounts".to_string(),
            json!({ "provider": "claude", "label": "Work" }),
        ),
    ] {
        let r = send(method, path.clone(), root_tok.clone(), body).await;
        let status = r.status();
        assert!(status.is_success(), "{path}: {status} {:?}", r.text().await);
    }
    // Refused: a viewer may not edit the workspace's context.
    let refused = send(
        Method::PUT,
        format!("/workspaces/{}/context", ws.id),
        member_tok.clone(),
        json!({ "context_version": 0, "goal_md": "no" }),
    )
    .await;
    assert!(!refused.status().is_success(), "{}", refused.status());

    let wait = Duration::from_millis(600);
    let kinds = |v: Vec<Value>| -> Vec<String> {
        v.iter()
            .map(|e| {
                let ws = e["workspace_id"].as_str().unwrap_or("-");
                format!("{}@{ws}", e["kind"].as_str().unwrap())
            })
            .collect()
    };
    let context = format!("workspace_context@{}", ws.id);
    let memory = format!("memory@{}", ws.id);
    assert_eq!(
        kinds(drain(&mut member_ws, wait).await),
        [context.as_str(), memory.as_str(), "storage@-"]
    );
    assert_eq!(kinds(drain(&mut outsider_ws, wait).await), ["storage@-"]);
    assert_eq!(
        kinds(drain(&mut root_ws, wait).await),
        [
            context.as_str(),
            memory.as_str(),
            "storage@-",
            "provider_account@-"
        ]
    );
    server.abort();
}
