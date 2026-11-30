//! Per-route upstream budgets (integrations-3-01): a route that blocks by
//! design must not be cut off by the bridge's default [`CALL_TIMEOUT`].

use super::*;

#[test]
fn wait_session_budget_covers_the_daemon_wait_plus_margin() {
    let s = |v: Value| wait_session_budget(&v).as_secs();
    // The daemon waits 20 s by default and at most 25 s.
    assert_eq!(s(json!({})), 25);
    assert_eq!(s(json!({"timeout_secs": 25})), 30);
    assert_eq!(s(json!({"timeout_secs": 600})), 30);
    assert_eq!(s(json!({"timeout_secs": 0})), 6);
    assert_eq!(s(json!({"timeout_secs": "14"})), 19);
    assert!(wait_session_budget(&json!({})) > CALL_TIMEOUT);
    let call = read_route("otto_wait_session", &json!({"session_id": "s"}), Some("ws")).unwrap();
    assert_eq!(call.budget, Duration::from_secs(25));
}

/// `otto_wait_session` passes a per-route budget above `CALL_TIMEOUT` (25 s >
/// 20 s) so a daemon wait past 20 s is not cut off by the default bridge timer.
#[tokio::test]
async fn default_wait_session_returns_a_body_that_arrives_after_21s() {
    let app = axum::Router::new().fallback(
        |axum::extract::OriginalUri(uri): axum::extract::OriginalUri| async move {
            if uri.path().ends_with("/refs/resolve") {
                return axum::Json(json!({"id": "s"}));
            }
            axum::Json(json!({"id": "s", "status": "working", "reached": false}))
        },
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut ctx = test_ctx();
    ctx.base = format!("http://{addr}");
    let out = run_tool(&ctx, "otto_wait_session", &json!({"session_id": "s"})).await;
    server.abort();
    let (body, _) = out.expect("the daemon answer is returned, not a timeout");
    assert_eq!(body["reached"], json!(false));
    let used = ctx.last_budget.lock().unwrap().expect("budget recorded");
    assert!(
        used > Duration::from_secs(21),
        "wait_session must exceed CALL_TIMEOUT (20s), got {used:?}"
    );
}

/// integrations-4-01: a downstream gateway call (`mcp__<server>__<tool>`) uses
/// `GATEWAY_CALL_TIMEOUT` (> 21 s), not the default 20 s `CALL_TIMEOUT`.
#[tokio::test]
async fn gateway_call_returns_an_envelope_that_arrives_after_21s() {
    assert!(otto_mcp::client::GATEWAY_CALL_TIMEOUT > Duration::from_secs(21));
    let app = axum::Router::new().fallback(
        |axum::extract::OriginalUri(uri): axum::extract::OriginalUri| async move {
            if uri.path().ends_with("/mcp/gateway/tools") {
                return axum::Json(json!({"tools": [
                    {"name": "mcp__jira__create", "server_id": "srv", "tool": "create"}
                ]}));
            }
            axum::Json(json!({"decision": "allowed", "executed": true,
                              "content": {"key": "OT-1"}}))
        },
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut ctx = test_ctx();
    ctx.base = format!("http://{addr}");
    let out = gateway_call(&ctx, "mcp__jira__create", &json!({"summary": "x"})).await;
    server.abort();
    let (envelope, is_error) = out.expect("the daemon answer is returned, not a timeout");
    assert!(!is_error);
    assert_eq!(envelope["executed"], json!(true));
    assert_eq!(envelope["content"]["key"], json!("OT-1"));
    let used = ctx.last_budget.lock().unwrap().expect("budget recorded");
    assert!(
        used >= otto_mcp::client::GATEWAY_CALL_TIMEOUT,
        "gateway_call must use GATEWAY_CALL_TIMEOUT, got {used:?}"
    );
}

/// integrations-4-03: the client-side cap the spawner hands codex covers the
/// gateway budget too (it lives in otto-mcp, which otto-core can't see).
#[test]
fn the_client_tool_timeout_covers_the_gateway_budget() {
    assert!(
        Duration::from_secs(otto_core::mcp_budgets::CLIENT_TOOL_TIMEOUT_SECS)
            > otto_mcp::client::GATEWAY_CALL_TIMEOUT
    );
}
