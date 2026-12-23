//! End-to-end test of the MCP Control Plane governance pipeline against a REAL
//! mock stdio MCP server (a small `sh` script that speaks JSON-RPC 2.0). This
//! exercises the outbound client + discovery + risk-labeling + per-tool
//! permission + allowlist + policy + approval gate + dry-run + audit + stats —
//! i.e. control-plane requirements 2,3,4,5,7,8,9,10,11,12 in one flow, with no
//! external dependency.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use otto_core::secrets::{delete_async, get_async, put_async, SecretStore};
use otto_core::{new_id, Result};
use otto_mcp::{InvokeCtx, InvokeOutcome, McpService};
use otto_state::{
    DbPool, McpAllowlistRepo, NewAllowlistEntry, NewPolicy, NewServerRow, SettingsRepo,
};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

/// Trivial in-memory secret store (the pipeline only resolves secrets for servers
/// that declare them; this test uses none, but the service still needs a store).
#[derive(Default)]
struct MemSecrets(Mutex<HashMap<String, String>>);
impl SecretStore for MemSecrets {
    fn put(&self, key: &str, value: &str) -> Result<()> {
        self.0.lock().unwrap().insert(key.into(), value.into());
        Ok(())
    }
    fn get(&self, key: &str) -> Result<Option<String>> {
        Ok(self.0.lock().unwrap().get(key).cloned())
    }
    fn delete(&self, key: &str) -> Result<()> {
        self.0.lock().unwrap().remove(key);
        Ok(())
    }
}

async fn pool() -> DbPool {
    let opts = SqliteConnectOptions::new()
        .in_memory(true)
        .foreign_keys(true);
    let p = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await
        .unwrap();
    otto_state::migrator().run(&p).await.unwrap();
    p.into()
}

async fn seed_ws(pool: &DbPool) -> (String, String) {
    let user = new_id();
    let ws = new_id();
    let now = chrono::Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, display_name, is_root, created_at) VALUES (?, 'u', 'x', 'U', 0, ?)")
        .bind(&user).bind(&now).execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO workspaces (id, name, root_path, created_at) VALUES (?, 'w', '/tmp', ?)",
    )
    .bind(&ws)
    .bind(&now)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO user_feature_grants (user_id,feature,capability) VALUES (?, 'mcp', 'edit')",
    )
    .bind(&user)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO workspace_members (workspace_id,user_id,role) VALUES (?, ?, 'editor')",
    )
    .bind(&ws)
    .bind(&user)
    .execute(pool)
    .await
    .unwrap();
    (ws, user)
}

/// A mock MCP server: a read tool and a `delete_thing` (dangerous-by-name) tool.
// Replies echo the request id: a pooled session numbers its requests (SE-14).
// `$MOCK_SPAWNS` (optional) gets one line per server start.
const MOCK_SERVER: &str = r#"
[ -n "$MOCK_SPAWNS" ] && echo x >> "$MOCK_SPAWNS"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | grep -o '"id":[0-9]*' | head -n 1 | cut -d: -f2)
  case "$line" in
    *'"initialize"'*) printf '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2024-11-05","capabilities":{},"serverInfo":{"name":"mock","version":"1"}}}\n' ;;
    *'"tools/list"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"list_items","description":"list items","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true}},{"name":"delete_thing","description":"delete a thing","inputSchema":{"type":"object"}}]}}\n' "$id" ;;
    *'"tools/call"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"done"}],"isError":false}}\n' "$id" ;;
    *'"notifications/initialized"'*) : ;;
  esac
done
"#;

async fn register_mock(
    svc: &McpService,
    pool: &DbPool,
    ws: &str,
    user: &str,
) -> otto_state::McpServerDetail {
    let server = svc
        .registry()
        .create(NewServerRow {
            workspace_id: ws.into(),
            name: "mock".into(),
            transport: "stdio".into(),
            command: "sh".into(),
            args: vec!["-c".into(), MOCK_SERVER.into()],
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
            created_by: user.into(),
        })
        .await
        .unwrap();
    let repo = otto_state::ResourceAccessRepo::new(pool.clone());
    let old = repo
        .get_policy(otto_core::access::ResourceKind::McpServer, &server.id)
        .await
        .unwrap();
    let mut legacy = old.clone();
    legacy.mode = otto_core::access::AccessMode::Legacy;
    repo.put_policy(
        &legacy,
        old.revision,
        &otto_core::access::AccessActor {
            real_user_id: user.into(),
            effective_user_id: None,
        },
    )
    .await
    .unwrap();
    server
}

fn ctx(ws: &str, dry_run: bool) -> InvokeCtx {
    InvokeCtx {
        workspace_id: Some(ws.into()),
        dry_run,
        caller_user_id: Some("u".into()),
        caller_kind: "ui".into(),
        direction: "outbound".into(),
        caller_session_id: None,
    }
}

#[tokio::test]
async fn discover_labels_risk_and_health_probes() {
    let pool = pool().await;
    let (ws, user) = seed_ws(&pool).await;
    let svc = McpService::new(pool.clone(), Arc::new(MemSecrets::default()));
    let server = register_mock(&svc, &pool, &ws, &user).await;

    // Discovery (req 3) + risk labeling (req 7).
    let tools = svc.discover(&server.id).await.unwrap();
    assert_eq!(tools.len(), 2);
    let del = tools.iter().find(|t| t.name == "delete_thing").unwrap();
    assert_eq!(del.risk_label, "dangerous");
    assert!(
        del.require_approval,
        "dangerous tools default to require_approval"
    );
    let list = tools.iter().find(|t| t.name == "list_items").unwrap();
    assert_eq!(list.risk_label, "read");

    // Health (req 2): the mock answers initialize → healthy with a latency.
    let probed = svc.health_check(&server.id).await.unwrap();
    assert_eq!(probed.health_status, "healthy");
    assert!(probed.health_latency_ms.is_some());
}

#[tokio::test]
async fn full_governance_flow() {
    let pool = pool().await;
    let (ws, user) = seed_ws(&pool).await;
    let svc = McpService::new(pool.clone(), Arc::new(MemSecrets::default()));
    let server = register_mock(&svc, &pool, &ws, &user).await;
    svc.discover(&server.id).await.unwrap();

    // 1. A read tool runs straight through (req 12 stats source is populated).
    let out = svc
        .invoke(
            &server.id,
            "list_items",
            &serde_json::json!({}),
            &ctx(&ws, false),
        )
        .await
        .unwrap();
    assert!(matches!(
        out,
        InvokeOutcome::Executed {
            is_error: false,
            ..
        }
    ));

    // 2. The dangerous tool is approval-gated (req 9): first call → pending.
    let args = serde_json::json!({"id": 7});
    let out = svc
        .invoke(&server.id, "delete_thing", &args, &ctx(&ws, false))
        .await
        .unwrap();
    let approval_id = match out {
        InvokeOutcome::Pending { approval_id, .. } => approval_id,
        other => panic!("expected pending approval, got {other:?}"),
    };

    // Approve it (a different principal), then the SAME args execute.
    svc.approvals()
        .decide(&approval_id, true, "approver", None)
        .await
        .unwrap();
    let out = svc
        .invoke(&server.id, "delete_thing", &args, &ctx(&ws, false))
        .await
        .unwrap();
    assert!(
        matches!(
            out,
            InvokeOutcome::Executed {
                is_error: false,
                ..
            }
        ),
        "approved call should execute"
    );

    // 3. Single-use (req 9 / F2): the approval is consumed — a replay re-gates.
    let out = svc
        .invoke(&server.id, "delete_thing", &args, &ctx(&ws, false))
        .await
        .unwrap();
    assert!(
        matches!(out, InvokeOutcome::Pending { .. }),
        "consumed approval must not be reusable"
    );

    // 4. Dry-run (req 10): pure preview, never executes, regardless of risk.
    let out = svc
        .invoke(&server.id, "delete_thing", &args, &ctx(&ws, true))
        .await
        .unwrap();
    match out {
        InvokeOutcome::DryRun { preview } => {
            assert_eq!(preview["executed"], serde_json::json!(false))
        }
        other => panic!("expected dry-run, got {other:?}"),
    }

    // 5. Per-tool permission (req 4): disabling list_items denies it.
    let lt = svc
        .tools()
        .get_by_name(&server.id, "list_items")
        .await
        .unwrap();
    svc.tools()
        .patch(&lt.id, Some(false), None, None, None)
        .await
        .unwrap();
    let out = svc
        .invoke(
            &server.id,
            "list_items",
            &serde_json::json!({}),
            &ctx(&ws, false),
        )
        .await
        .unwrap();
    assert!(
        matches!(out, InvokeOutcome::Denied { .. }),
        "disabled tool must be denied"
    );

    // 6. Audit (req 8): every terminal path wrote a row; deny + pending are present.
    let log = svc
        .call_log()
        .list(&otto_state::CallLogQuery {
            limit: 100,
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(
        log.len() >= 6,
        "expected an audit row per terminal decision, got {}",
        log.len()
    );
    assert!(log.iter().any(|r| r.decision == "denied"));
    assert!(log.iter().any(|r| r.decision == "pending_approval"));
    assert!(log.iter().any(|r| r.decision == "approved"));
    assert!(log.iter().any(|r| r.decision == "dry_run"));

    // Stats (req 12) aggregate the executed calls.
    let stats = svc.call_log().stats(None, None).await.unwrap();
    assert!(stats.iter().any(|s| s.tool == "list_items" && s.calls >= 1));
}

#[tokio::test]
async fn allowlist_and_policy_deny() {
    let pool = pool().await;
    let (ws, user) = seed_ws(&pool).await;
    let svc = McpService::new(pool.clone(), Arc::new(MemSecrets::default()));
    let server = register_mock(&svc, &pool, &ws, &user).await;
    svc.discover(&server.id).await.unwrap();

    // Per-workspace allowlist (req 5): deny list_items in this workspace.
    McpAllowlistRepo::new(pool.clone())
        .replace_for_ws(
            &ws,
            &[NewAllowlistEntry {
                server_id: server.id.clone(),
                tool_name: Some("list_items".into()),
                mode: "deny".into(),
            }],
            &user,
        )
        .await
        .unwrap();
    let out = svc
        .invoke(
            &server.id,
            "list_items",
            &serde_json::json!({}),
            &ctx(&ws, false),
        )
        .await
        .unwrap();
    assert!(
        matches!(out, InvokeOutcome::Denied { .. }),
        "allowlist deny must block"
    );

    // Policy-as-code (req 11): a global deny rule on injection-high tools etc.
    // Here: deny anything on this server by name via a most-restrictive rule.
    SettingsRepo::new(pool.clone())
        .put("mcp_require_approval_dangerous", &serde_json::json!(false))
        .await
        .unwrap();
    svc.policies()
        .create(NewPolicy {
            workspace_id: None,
            name: "block-deletes".into(),
            enabled: true,
            priority: 10,
            match_json: serde_json::json!({ "tool_glob": "delete_*" }),
            effect: "deny".into(),
            reason: Some("no deletes via MCP".into()),
            created_by: user.clone(),
        })
        .await
        .unwrap();
    let out = svc
        .invoke(
            &server.id,
            "delete_thing",
            &serde_json::json!({}),
            &ctx(&ws, false),
        )
        .await
        .unwrap();
    match out {
        InvokeOutcome::Denied { reason } => assert!(reason.contains("policy"), "got: {reason}"),
        other => panic!("expected policy deny, got {other:?}"),
    }
}

/// What the server's page states per tool (CP8 with a workspace) is what a
/// gateway call then meets.
#[tokio::test]
async fn the_stated_effect_is_what_the_call_meets() {
    let pool = pool().await;
    let (ws, uid) = seed_ws(&pool).await;
    let svc = McpService::new(pool.clone(), Arc::new(MemSecrets::default()));
    let server = register_mock(&svc, &pool, &ws, &uid).await;
    svc.discover(&server.id).await.unwrap();
    let user = otto_state::UsersRepo::new(pool.clone())
        .get(&uid)
        .await
        .unwrap();
    let mut caller = ctx(&ws, false);
    caller.caller_kind = "gateway".into();
    caller.caller_user_id = Some(uid.clone());

    // The default, a policy that wants a preview first, then a workspace deny.
    for (step, expected) in [
        (
            "default",
            [("list_items", "runs"), ("delete_thing", "asks")],
        ),
        (
            "policy",
            [("list_items", "previews"), ("delete_thing", "previews")],
        ),
        (
            "allowlist",
            [("list_items", "refused"), ("delete_thing", "refused")],
        ),
    ] {
        match step {
            "policy" => {
                svc.policies()
                    .create(NewPolicy {
                        workspace_id: Some(ws.clone()),
                        name: "Preview first".into(),
                        enabled: true,
                        priority: 1,
                        match_json: serde_json::json!({}),
                        effect: "require_dry_run".into(),
                        reason: None,
                        created_by: uid.clone(),
                    })
                    .await
                    .unwrap();
            }
            "allowlist" => {
                svc.allowlist()
                    .replace_for_ws(
                        &ws,
                        &[NewAllowlistEntry {
                            server_id: server.id.clone(),
                            tool_name: None,
                            mode: "deny".into(),
                        }],
                        &uid,
                    )
                    .await
                    .unwrap();
            }
            _ => {}
        }
        let policy = otto_state::ResourceAccessRepo::new(pool.clone())
            .get_live_policy(otto_core::access::ResourceKind::McpServer, &server.id)
            .await
            .unwrap();
        let tools = svc.visible_tools(&server, &user).await.unwrap();
        let rows = svc
            .tool_effects(&mut Default::default(), &policy, &server, &user, tools, &ws)
            .await
            .unwrap();
        for (tool, effect) in expected {
            let row = rows.iter().find(|r| r.tool.name == tool).unwrap();
            let stated = row.when_called.as_ref().unwrap();
            assert_eq!(stated.effect, effect, "{step}: {tool}");
            let met = svc
                .invoke(
                    &server.id,
                    tool,
                    &serde_json::json!({ "step": step }),
                    &caller,
                )
                .await
                .unwrap();
            let met = match met {
                InvokeOutcome::Executed { .. } => "runs",
                InvokeOutcome::Pending { .. } => "asks",
                InvokeOutcome::DryRun { .. } => "previews",
                InvokeOutcome::Denied { .. } => "refused",
            };
            assert_eq!(met, effect, "{step}: {tool}");
        }
    }
}

#[tokio::test]
async fn resource_denial_blocks_even_readonly_tool_and_dry_run() {
    use otto_core::access::{
        AccessActor, AccessMode, AccessPolicy, AccessRule, ResourceKind, RuleEffect, SubjectKind,
    };
    use otto_state::resource_access::ResourceAccessRepo;
    let pool = pool().await;
    let (ws, uid) = seed_ws(&pool).await;
    let svc = McpService::new(pool.clone(), Arc::new(MemSecrets::default()));
    let server = register_mock(&svc, &pool, &ws, &uid).await;
    svc.discover(&server.id).await.unwrap();
    let repo = ResourceAccessRepo::new(pool.clone());
    let old = repo
        .get_policy(ResourceKind::McpServer, &server.id)
        .await
        .unwrap();
    let policy = AccessPolicy {
        kind: ResourceKind::McpServer,
        resource_id: server.id.clone(),
        mode: AccessMode::Enforced,
        revision: old.revision,
        rules: vec![AccessRule {
            id: "navigation-only".into(),
            subject_kind: SubjectKind::User,
            subject_id: uid.clone(),
            effect: RuleEffect::Allow,
            operations: vec!["discover".into()],
            children: None,
            grantable_operations: vec![],
            credential_connection_id: None,
        }],
    };
    repo.put_policy(
        &policy,
        old.revision,
        &AccessActor {
            real_user_id: uid.clone(),
            effective_user_id: None,
        },
    )
    .await
    .unwrap();
    for dry_run in [false, true] {
        let mut context = ctx(&ws, dry_run);
        context.caller_user_id = Some(uid.clone());
        let out = svc
            .invoke(&server.id, "list_items", &serde_json::json!({}), &context)
            .await
            .unwrap();
        assert!(
            matches!(out, InvokeOutcome::Denied { .. }),
            "navigation access must not authorize invocation: {out:?}"
        );
    }
}

#[derive(Clone)]
struct HttpCtx {
    service: Arc<McpService>,
    pool: DbPool,
    secrets: Arc<dyn SecretStore>,
    roles: Arc<dyn otto_core::auth::RoleChecker>,
}
impl otto_mcp::McpCtx for HttpCtx {
    fn mcp(&self) -> &Arc<McpService> {
        &self.service
    }
    fn mcp_pool(&self) -> &DbPool {
        &self.pool
    }
    fn mcp_secrets(&self) -> &Arc<dyn SecretStore> {
        &self.secrets
    }
    fn roles(&self) -> &Arc<dyn otto_core::auth::RoleChecker> {
        &self.roles
    }
}
#[tokio::test]
async fn http_filters_servers_tools_configuration_and_guessed_actions() {
    use otto_core::access::*;
    use tower::ServiceExt;
    let pool = pool().await;
    let (ws, uid) = seed_ws(&pool).await;
    let secrets: Arc<dyn SecretStore> = Arc::new(MemSecrets::default());
    let svc = Arc::new(McpService::new(pool.clone(), secrets.clone()));
    let visible = register_mock(&svc, &pool, &ws, &uid).await;
    svc.discover(&visible.id).await.unwrap();
    sqlx::query("UPDATE mcp_servers SET name='visible' WHERE id=?")
        .bind(&visible.id)
        .execute(&pool)
        .await
        .unwrap();
    let hidden = register_mock(&svc, &pool, &ws, &uid).await;
    let repo = otto_state::ResourceAccessRepo::new(pool.clone());
    for id in [&visible.id, &hidden.id] {
        let mut p = repo.get_policy(ResourceKind::McpServer, id).await.unwrap();
        p.mode = AccessMode::Enforced;
        if id == &visible.id {
            p.rules.push(AccessRule {
                id: "reader".into(),
                subject_kind: SubjectKind::User,
                subject_id: uid.clone(),
                effect: RuleEffect::Allow,
                operations: vec!["discover".into(), "invoke".into()],
                children: Some(vec!["list_items".into()]),
                grantable_operations: vec![],
                credential_connection_id: None,
            });
        }
        repo.put_policy(
            &p,
            p.revision,
            &AccessActor {
                real_user_id: uid.clone(),
                effective_user_id: None,
            },
        )
        .await
        .unwrap();
    }
    sqlx::query("UPDATE mcp_servers SET managed=0 WHERE id=?")
        .bind(&visible.id)
        .execute(&pool)
        .await
        .unwrap();
    let mut invoke_ctx = ctx(&ws, false);
    invoke_ctx.caller_user_id = Some(uid.clone());
    assert!(matches!(svc.invoke(&visible.id,"list_items",&serde_json::json!({}),&invoke_ctx).await.unwrap(),InvokeOutcome::Executed {..}),"an enforced raw registration must use the gateway even if its legacy managed flag is false");
    let user = otto_state::UsersRepo::new(pool.clone())
        .get(&uid)
        .await
        .unwrap();
    let ctx = HttpCtx {
        service: svc,
        pool: pool.clone(),
        secrets,
        roles: Arc::new(otto_rbac::RbacRoleChecker::new(pool)),
    };
    let app =
        otto_mcp::api_router(Arc::new(ctx)).layer(axum::Extension(otto_core::auth::AuthUser(user)));
    for (method, path, expected) in [
        ("GET", format!("/workspaces/{ws}/mcp/servers"), 200),
        ("GET", format!("/mcp/servers/{}", visible.id), 200),
        ("GET", format!("/mcp/servers/{}", hidden.id), 404),
        (
            "POST",
            format!("/mcp/servers/{}/tools/delete_thing/invoke", visible.id),
            404,
        ),
        ("DELETE", format!("/mcp/servers/{}", visible.id), 403),
    ] {
        let response = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .method(method)
                    .uri(&path)
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from("{} "))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), expected, "{method} {path}");
        let data = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let value: serde_json::Value = serde_json::from_slice(&data).unwrap();
        if expected == 200 && path.ends_with("/servers") {
            assert_eq!(value.as_array().unwrap().len(), 1);
            assert_eq!(value[0]["command"], "");
        }
        if expected == 200 && path.ends_with(&visible.id) {
            assert_eq!(value["tools"].as_array().unwrap().len(), 1);
            assert_eq!(value["tools"][0]["name"], "list_items");
            assert_eq!(value["server"]["command"], "");
        }
    }
}

#[tokio::test]
async fn delegated_configure_cannot_attach_or_repoint_native_mcp_credentials() {
    use otto_core::access::*;
    use tower::ServiceExt;
    let pool = pool().await;
    let (ws, uid) = seed_ws(&pool).await;
    let secrets: Arc<dyn SecretStore> = Arc::new(MemSecrets::default());
    let svc = Arc::new(McpService::new(pool.clone(), secrets.clone()));
    let server = register_mock(&svc, &pool, &ws, &uid).await;
    let repo = otto_state::ResourceAccessRepo::new(pool.clone());
    let mut p = repo
        .get_policy(ResourceKind::McpServer, &server.id)
        .await
        .unwrap();
    p.mode = AccessMode::Enforced;
    p.rules = vec![AccessRule {
        id: "configure".into(),
        subject_kind: SubjectKind::User,
        subject_id: uid.clone(),
        effect: RuleEffect::Allow,
        operations: vec!["discover".into(), "configure".into()],
        children: None,
        grantable_operations: vec![],
        credential_connection_id: None,
    }];
    repo.put_policy(
        &p,
        p.revision,
        &AccessActor {
            real_user_id: uid.clone(),
            effective_user_id: None,
        },
    )
    .await
    .unwrap();
    let user = otto_state::UsersRepo::new(pool.clone())
        .get(&uid)
        .await
        .unwrap();
    let ctx = HttpCtx {
        service: svc,
        pool: pool.clone(),
        secrets,
        roles: Arc::new(otto_rbac::RbacRoleChecker::new(pool)),
    };
    let app =
        otto_mcp::api_router(Arc::new(ctx)).layer(axum::Extension(otto_core::auth::AuthUser(user)));
    for (body, expected) in [
        (serde_json::json!({"command":"hidden-command"}), 403),
        (serde_json::json!({"env":{"AWS_PROFILE":"hidden"}}), 403),
        (serde_json::json!({"url":"https://example.com/hidden"}), 403),
        (
            serde_json::json!({"secret_env":{"TOKEN":"replacement"}}),
            403,
        ),
        (serde_json::json!({"description":"cosmetic change"}), 200),
    ] {
        let response = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .method("PATCH")
                    .uri(format!("/mcp/servers/{}", server.id))
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), expected, "{body}");
    }
    let response=app.oneshot(axum::http::Request::builder().method("POST").uri(format!("/workspaces/{ws}/mcp/servers")).header("content-type","application/json").body(axum::body::Body::from(serde_json::json!({"name":"alias","transport":"stdio","command":"hidden-command"}).to_string())).unwrap()).await.unwrap();
    assert_eq!(response.status().as_u16(), 403);
}

// SE-14: governed calls reuse one pooled client (one server process) per
// server; a config edit retires it.
#[tokio::test]
async fn governed_calls_reuse_one_pooled_client() {
    let pool = pool().await;
    let (ws, user) = seed_ws(&pool).await;
    let svc = McpService::new(pool.clone(), Arc::new(MemSecrets::default()));
    let server = register_mock(&svc, &pool, &ws, &user).await;
    let dir = tempfile::tempdir().unwrap();
    let spawns = dir.path().join("spawns");
    let mut env = std::collections::BTreeMap::new();
    env.insert("MOCK_SPAWNS".to_string(), spawns.display().to_string());
    svc.registry()
        .update(
            &server.id,
            None,
            None,
            None,
            None,
            Some(&env),
            None,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
    svc.discover(&server.id).await.unwrap();
    for _ in 0..4 {
        let out = svc
            .invoke(
                &server.id,
                "list_items",
                &serde_json::json!({}),
                &ctx(&ws, false),
            )
            .await
            .unwrap();
        assert!(matches!(
            out,
            InvokeOutcome::Executed {
                is_error: false,
                ..
            }
        ));
    }
    assert_eq!(svc.pooled_clients(), 1);
    let starts = std::fs::read_to_string(&spawns).unwrap().lines().count();
    assert_eq!(starts, 1, "discover + 4 invokes share one server process");

    svc.evict_client(&server.id);
    assert_eq!(svc.pooled_clients(), 0);
}

/// r3-08-05: the background sweep never spawns a stdio server nothing uses;
/// once a governed op used it, the sweep checks it over the parked session.
#[tokio::test]
async fn sweep_is_lazy_for_unused_stdio_servers() {
    let pool = pool().await;
    let (ws, user) = seed_ws(&pool).await;
    let svc = McpService::new(pool.clone(), Arc::new(MemSecrets::default()));
    let server = register_mock(&svc, &pool, &ws, &user).await;
    assert!(server.managed, "the sweep only covers managed servers");

    svc.health_sweep().await;
    let after = svc.registry().get(&server.id).await.unwrap();
    assert_eq!(after.health_status, "unknown", "unused: not probed");
    assert!(after.health_checked_at.is_none());

    // Used (discovery checks out the pooled client and parks a session) →
    // the next sweep checks it over that live session.
    svc.discover(&server.id).await.unwrap();
    assert_eq!(svc.pooled_clients(), 1);
    svc.health_sweep().await;
    let after = svc.registry().get(&server.id).await.unwrap();
    assert_eq!(after.health_status, "healthy");
    assert!(after.health_latency_ms.is_some());
}

#[tokio::test]
async fn missing_or_invalid_saved_credentials_never_start_a_transport() {
    let pool = pool().await;
    let (ws, user) = seed_ws(&pool).await;
    let secrets: Arc<dyn SecretStore> = Arc::new(MemSecrets::default());
    let svc = McpService::new(pool.clone(), secrets.clone());
    let server = register_mock(&svc, &pool, &ws, &user).await;
    let key = McpService::secret_ref(&server.id);
    svc.registry()
        .set_secret_meta(&server.id, Some(&key), &["API_KEY".into()], &[])
        .await
        .unwrap();
    for blob in [
        None,
        Some("not json"),
        Some(r#"{"env":{},"headers":{}}"#),
        Some(r#"{"env":{"API_KEY":42},"headers":{}}"#),
    ] {
        if let Some(blob) = blob {
            put_async(&secrets, &key, blob).await.unwrap();
        } else {
            delete_async(&secrets, &key).await.unwrap();
        }
        assert!(
            svc.discover(&server.id).await.is_err(),
            "invalid saved credential {blob:?} must not fall back to an uncredentialed transport"
        );
        assert_eq!(svc.pooled_clients(), 0);
    }
    put_async(
        &secrets,
        &key,
        r#"{"env":{"API_KEY":"fixture-value"},"headers":{}}"#,
    )
    .await
    .unwrap();
    assert_eq!(svc.discover(&server.id).await.unwrap().len(), 2);
}

#[tokio::test]
async fn patching_secret_env_preserves_omitted_secret_headers() {
    use tower::ServiceExt;
    let pool = pool().await;
    let (ws, uid) = seed_ws(&pool).await;
    sqlx::query("UPDATE users SET is_root=1 WHERE id=?")
        .bind(&uid)
        .execute(&pool)
        .await
        .unwrap();
    let secrets: Arc<dyn SecretStore> = Arc::new(MemSecrets::default());
    let svc = Arc::new(McpService::new(pool.clone(), secrets.clone()));
    let server = register_mock(&svc, &pool, &ws, &uid).await;
    let key = McpService::secret_ref(&server.id);
    put_async(
        &secrets,
        &key,
        r#"{"env":{"OLD":"old"},"headers":{"Authorization":"fixture-token"}}"#,
    )
    .await
    .unwrap();
    svc.registry()
        .set_secret_meta(
            &server.id,
            Some(&key),
            &["OLD".into()],
            &["Authorization".into()],
        )
        .await
        .unwrap();
    let user = otto_state::UsersRepo::new(pool.clone())
        .get(&uid)
        .await
        .unwrap();
    let context = HttpCtx {
        service: svc.clone(),
        pool: pool.clone(),
        secrets: secrets.clone(),
        roles: Arc::new(otto_rbac::RbacRoleChecker::new(pool)),
    };
    let app = otto_mcp::api_router(Arc::new(context))
        .layer(axum::Extension(otto_core::auth::AuthUser(user)));
    // Secret maps merge per key (EC-01): a set adds or rotates its own keys
    // and keeps the rest; only an explicit removal deletes a stored key.
    for (patch, env) in [
        (
            serde_json::json!({"secret_env":{"NEW":"new"}}),
            serde_json::json!({"NEW":"new", "OLD":"old"}),
        ),
        (
            serde_json::json!({"secret_env":{}}),
            serde_json::json!({"NEW":"new", "OLD":"old"}),
        ),
        (
            serde_json::json!({"remove_secret_env":["OLD"]}),
            serde_json::json!({"NEW":"new"}),
        ),
    ] {
        let response = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .method("PATCH")
                    .uri(format!("/mcp/servers/{}", server.id))
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(patch.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        let saved: serde_json::Value =
            serde_json::from_str(&get_async(&secrets, &key).await.unwrap().unwrap()).unwrap();
        assert_eq!(
            saved["headers"]["Authorization"], "fixture-token",
            "an omitted map must survive a partial credential update"
        );
        assert_eq!(
            saved["env"], env,
            "a secret patch changes only the keys it names"
        );
        assert_eq!(
            svc.registry()
                .get(&server.id)
                .await
                .unwrap()
                .secret_header_keys,
            vec!["Authorization"]
        );
    }
}

struct HeldCredentials {
    reading: tokio::sync::Notify,
    released: Mutex<bool>,
    wake: std::sync::Condvar,
}
impl SecretStore for HeldCredentials {
    fn put(&self, _: &str, _: &str) -> Result<()> {
        Ok(())
    }
    fn delete(&self, _: &str) -> Result<()> {
        Ok(())
    }
    fn get(&self, _: &str) -> Result<Option<String>> {
        self.reading.notify_one();
        let (released, _) = self
            .wake
            .wait_timeout_while(
                self.released.lock().unwrap(),
                std::time::Duration::from_secs(5),
                |v| !*v,
            )
            .unwrap();
        if !*released {
            return Err(otto_core::Error::Internal(
                "fixture credential wait expired".into(),
            ));
        }
        Ok(Some(
            r#"{"env":{"API_KEY":"fixture-value"},"headers":{}}"#.into(),
        ))
    }
}

#[tokio::test]
async fn governance_changes_while_credentials_are_loading_prevent_execution() {
    for change in [
        "server",
        "tool",
        "allowlist",
        "policy",
        "approval",
        "configuration",
    ] {
        let pool = pool().await;
        let (ws, user) = seed_ws(&pool).await;
        let secrets = Arc::new(HeldCredentials {
            reading: tokio::sync::Notify::new(),
            released: Mutex::new(false),
            wake: std::sync::Condvar::new(),
        });
        let svc = Arc::new(McpService::new(pool.clone(), secrets.clone()));
        let server = register_mock(&svc, &pool, &ws, &user).await;
        svc.discover(&server.id).await.unwrap();
        svc.evict_client(&server.id);
        let key = McpService::secret_ref(&server.id);
        svc.registry()
            .set_secret_meta(&server.id, Some(&key), &["API_KEY".into()], &[])
            .await
            .unwrap();
        let mut context = ctx(&ws, false);
        context.caller_user_id = Some(user.clone());
        let running = {
            let svc = svc.clone();
            let id = server.id.clone();
            tokio::spawn(async move {
                svc.invoke(&id, "list_items", &serde_json::json!({}), &context)
                    .await
            })
        };
        tokio::time::timeout(
            std::time::Duration::from_secs(3),
            secrets.reading.notified(),
        )
        .await
        .unwrap();
        match change {
            "server" => {
                sqlx::query("UPDATE mcp_servers SET enabled=0 WHERE id=?")
                    .bind(&server.id)
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            "configuration" => {
                sqlx::query("UPDATE mcp_servers SET command='unused-fixture-command' WHERE id=?")
                    .bind(&server.id)
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            "tool" | "approval" => {
                sqlx::query(if change == "tool" {
            "UPDATE mcp_tools SET enabled=0 WHERE server_id=? AND name='list_items'"
        } else {
            "UPDATE mcp_tools SET require_approval=1 WHERE server_id=? AND name='list_items'"
        }).bind(&server.id).execute(&pool).await.unwrap();
            }
            "allowlist" => {
                svc.allowlist()
                    .replace_for_ws(
                        &ws,
                        &[NewAllowlistEntry {
                            server_id: server.id.clone(),
                            tool_name: Some("list_items".into()),
                            mode: "deny".into(),
                        }],
                        &user,
                    )
                    .await
                    .unwrap();
            }
            "policy" => {
                svc.policies()
                    .create(NewPolicy {
                        workspace_id: Some(ws.clone()),
                        name: "Revoked while queued".into(),
                        reason: None,
                        created_by: user.clone(),
                        enabled: true,
                        priority: 1,
                        match_json: serde_json::json!({}),
                        effect: "deny".into(),
                    })
                    .await
                    .unwrap();
            }
            _ => unreachable!(),
        }
        *secrets.released.lock().unwrap() = true;
        secrets.wake.notify_all();
        let outcome = running.await.unwrap().unwrap();
        assert!(
            matches!(outcome, InvokeOutcome::Denied { .. }),
            "{change} revocation must not execute the queued call: {outcome:?}"
        );
    }
}
