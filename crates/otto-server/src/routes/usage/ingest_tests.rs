use super::{ingest, ingest_event, ServerCtx};
use axum::{body::Body, http::Request, routing::post, Router};
use otto_core::domain::SessionKind;
use otto_state::{NewSession, SessionsRepo, UsersRepo};
use serde_json::json;
use tower::ServiceExt;

#[tokio::test]
async fn post_usage_keeps_recorded_zero_and_scopes_billing_to_the_verified_session() {
    let tmp = tempfile::tempdir().unwrap();
    let pool = crate::test_support::mem_pool().await;
    let ctx = ServerCtx::for_tests(&pool, tmp.path().join("data")).await;
    let owner = UsersRepo::new(pool.clone())
        .create("owner", "unused", "Owner", true)
        .await
        .unwrap();
    let cwd = tmp.path().to_str().unwrap();
    let workspace = ctx.workspaces.create("A", cwd, &owner.id).await.unwrap();
    let sessions = SessionsRepo::new(pool);
    let create = |name: &str| NewSession {
        workspace_id: workspace.id.clone(),
        kind: SessionKind::Agent,
        provider: "claude".into(),
        title: name.into(),
        cwd: cwd.into(),
        provider_session_id: None,
        connection_id: None,
        created_by: owner.id.clone(),
        meta: json!({}),
    };
    let work = sessions.create(create("work")).await.unwrap();
    let home = sessions.create(create("home")).await.unwrap();
    let work_token = ctx.manager.mint_ingest_token(&work.id);
    let home_token = ctx.manager.mint_ingest_token(&home.id);
    let app = Router::new()
        .route("/ingest/usage", post(ingest))
        .with_state(ctx.clone());
    let send = |sid: &str, token: &str, body: &serde_json::Value| {
        app.clone().oneshot(
            Request::post("/ingest/usage")
                .header("content-type", "application/json")
                .header("x-otto-session", sid)
                .header("x-otto-token", token)
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
    };
    let api = json!({
        "model": "claude-sonnet-4", "input_tokens": 1000, "cost_usd": 0.0,
        "billing_mode": "api", "account_id": "  work  ",
        "workspace_id": "untrusted", "session_id": home.id, "provider": "untrusted"
    });
    // Invalid hooks also get 204. A disabled test engine still updates its
    // freshness clock on record, so this distinguishes a refusal from a write.
    assert_eq!(
        send(&work.id, &home_token, &api).await.unwrap().status(),
        204
    );
    assert!(!ctx.usage.sampler_wanted(0));
    assert_eq!(
        send(&work.id, &work_token, &api).await.unwrap().status(),
        204
    );
    assert!(ctx.usage.sampler_wanted(0));

    // Check the event handed to the writer without starting ClickHouse.
    let event = ingest_event(work.clone(), serde_json::from_value(api).unwrap());
    assert_eq!(event.session_id, work.id);
    assert_eq!(event.workspace_id, workspace.id);
    assert_eq!(event.provider, "claude");
    assert_eq!(event.billing_mode, "api");
    assert_eq!(event.account_id, "work");
    assert_eq!(event.cost_usd, 0.0);
    assert_eq!(event.price_basis, "recorded");
    assert!(event.priced_as_of.is_empty());

    let subscription = json!({
        "model":"claude-sonnet-4", "billing_mode":"subscription", "account_id":"home",
        "cache_write_tokens": 50, "cache_write_1h_tokens": 80
    });
    assert_eq!(
        send(&home.id, &home_token, &subscription)
            .await
            .unwrap()
            .status(),
        204
    );
    let event = ingest_event(home.clone(), serde_json::from_value(subscription).unwrap());
    assert_eq!(event.session_id, home.id);
    assert_eq!(event.billing_mode, "subscription");
    assert_eq!(event.account_id, "home");
    assert_eq!(event.cache_write_1h_tokens, 50);
    assert_eq!(event.price_basis, "estimated");
    assert_eq!(event.priced_as_of, otto_usage::PRICED_AS_OF);
    assert_eq!(
        event.cost_usd,
        otto_usage::estimate_cost_with_1h("claude-sonnet-4", 0, 0, 0, 50, 50)
    );

    let other = json!({"billing_mode":"unsupported", "account_id": "é".repeat(130)});
    assert_eq!(
        send(&home.id, &home_token, &other).await.unwrap().status(),
        204
    );
    let event = ingest_event(home, serde_json::from_value(other).unwrap());
    assert!(event.billing_mode.is_empty());
    assert_eq!(event.account_id, "é".repeat(128));
    assert_eq!(event.price_basis, "unknown");
}
