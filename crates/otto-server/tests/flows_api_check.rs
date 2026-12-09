//! A flow's api check writes to the API client: it needs that feature's Edit.

use chrono::Utc;
use otto_core::domain::{Capability, Feature};
use otto_core::Error;
use otto_flows::FlowsCtx;
use otto_server::ServerCtx;
use otto_state::{ApiClientRepo, GrantsRepo, UsersRepo};
use serde_json::json;

#[tokio::test]
async fn an_api_check_needs_api_client_edit() {
    let dir = tempfile::tempdir().unwrap();
    let pool = otto_server::test_support::mem_pool().await;
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, display_name, is_root, created_at)
         VALUES ('agent-user', 'agent-user', 'x', 'A', 0, ?)",
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO workspaces (id, name, root_path, settings_json, archived, created_at)
         VALUES ('ws', 'ws', ?, '{}', 0, ?)",
    )
    .bind(dir.path().to_string_lossy().into_owned())
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    let user = UsersRepo::new(pool.clone())
        .get(&"agent-user".to_string())
        .await
        .unwrap();
    GrantsRepo::new(pool.clone())
        .set_grants(&user.id, &[(Feature::Agents, Capability::Edit)])
        .await
        .unwrap();
    let ctx = ServerCtx::for_tests(&pool, dir.path().join("data")).await;
    let health = json!({"name": "health", "url": "{{base_url}}/health",
        "assertions": [{"kind": "status", "op": "eq", "value": 200}]});
    let requests = vec![serde_json::from_value(health).unwrap()];
    let ws = "ws".to_string();
    let refused = FlowsCtx::run_api_check(
        &ctx,
        &user,
        &ws,
        &"flow-1".to_string(),
        "Flow · t",
        "1. t",
        None,
        &requests,
        "http://127.0.0.1:1",
    )
    .await;
    assert!(matches!(refused, Err(Error::Forbidden(_))), "{refused:?}");
    let collections = ApiClientRepo::new(pool.clone()).list_collections(&ws).await;
    assert!(collections.unwrap().is_empty(), "nothing was written");
}
