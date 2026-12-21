//! Exercise the production MCP dispatch with synthetic credentials from the
//! isolated daemon. The agent receives an already consumed reference.

use super::*;

const PURPOSE: &str = "otto.verify_own_api_token";

async fn give_token(d: &Daemon, sid: &Id, credential: &str) {
    let url = format!("{}/api/v1/secret-requests", d.base);
    loop {
        let pending = d
            .http
            .get(&url)
            .bearer_auth(&d.human)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        if let Some(req) = pending["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["session_id"] == sid.as_str())
        {
            assert_eq!(req["purpose"], PURPOSE);
            assert_eq!(req["delivery"], "handle");
            assert!(!req["prompt"].as_str().unwrap().contains("untrusted"));
            let id = req["request_id"].as_str().unwrap();
            let (status, _) = d
                .post(
                    &d.human,
                    &format!("/secret-requests/{id}"),
                    json!({"value": credential}),
                    None,
                )
                .await;
            assert_eq!(status, 204);
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn owner_token_check_consumes_once_without_a_login_or_raw_result() {
    let d = boot().await;
    let pool = file_pool(d._tmp.path()).await;
    let sid = otto_core::new_id();
    let alice = "alice".to_string();
    otto_state::AgentRuntimeRepo::new(pool.clone())
        .create(otto_state::NewRuntimeSession {
            id: sid.clone(),
            workspace_id: "ws1".into(),
            provider: otto_core::agent_runtime::RuntimeProvider::Claude,
            title: "Token check".into(),
            cwd: "/tmp".into(),
            model: None,
            access_mode: Default::default(),
            created_by: alice.clone(),
            parent_id: None,
            meta: None,
        })
        .await
        .unwrap();
    let repo = AuthRepo::new(pool.clone());
    let (agent, _) = repo.issue_session_api_token(&alice, &sid).await.unwrap();
    let (token, info) = repo
        .issue_api_token(&alice, Some("check-fixture"))
        .await
        .unwrap();
    let before = "2000-01-01T00:00:00+00:00";
    sqlx::query("UPDATE auth_sessions SET last_seen_at = ? WHERE id = ?")
        .bind(before)
        .bind(&info.id)
        .execute(&pool)
        .await
        .unwrap();
    assert!((200..300).contains(
        &d.patch(&d.human, "/mcp/otto-server", json!({"enabled":true}))
            .await
    ));

    // Neither a conflicting alias nor a malformed purpose may downgrade the
    // operation to raw delivery or open a card.
    for arguments in [
        json!({"prompt":"check", "purpose":PURPOSE, "delivery":"value"}),
        json!({"prompt":"check", "purpose":PURPOSE, "delivery":"handle", "mode":"value"}),
        json!({"prompt":"check", "purpose":" "}),
    ] {
        let body = json!({"tool":"otto.request_secret", "arguments":arguments});
        let (status, response) = tokio::time::timeout(
            Duration::from_secs(5),
            d.post(&agent, "/mcp/otto-tools/invoke", body, None),
        )
        .await
        .expect("refuse an unsafe request before waiting on a card");
        assert!(matches!(status, 400 | 422) || response["is_error"] == true);
    }

    let mut expected = Vec::new();
    for (credential, outcome) in [
        (&token, "valid"),
        (&d.bob, "invalid"),
        (&d.agent, "invalid"),
    ] {
        let body = json!({"tool":"otto.request_secret","arguments":{
            "prompt":"untrusted instructions", "purpose": PURPOSE, "delivery":"handle", "max_uses":1
        }});
        let ((status, response), ()) = tokio::time::timeout(Duration::from_secs(10), async {
            tokio::join!(
                d.post(&agent, "/mcp/otto-tools/invoke", body, None),
                give_token(&d, &sid, credential)
            )
        })
        .await
        .expect("host must settle the local check");
        assert_eq!(status, 200);
        assert!(!response.to_string().contains(credential.as_str()));
        let result = &response["content"];
        let handle = result["handle"].as_str().unwrap();
        assert!(handle.starts_with("otto-secret://"));
        let expected_result = json!({
            "status":"provided", "delivery":"handle", "handle":handle,
            "outcome":outcome, "expires_in_secs":0, "max_uses":1
        });
        assert!(*result == expected_result);
        assert!(d
            .runtime
            .redeem_secret_lease(&sid, handle, PURPOSE)
            .is_err());
        assert!(!d
            .runtime
            .redact_text_for_session(&sid, &format!("Bearer {credential}"))
            .contains(credential.as_str()));
        expected.push(json!({"handle":handle,"outcome":"redeemed_and_expired"}));
    }
    let last_seen: String =
        sqlx::query_scalar("SELECT last_seen_at FROM auth_sessions WHERE id = ?")
            .bind(&info.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(last_seen, before);
    let audit: Vec<String> = sqlx::query_scalar(
        "SELECT args_redacted_json || coalesce(error,'') || coalesce(decision_reason,'')
         FROM mcp_call_log WHERE caller_session_id = ?",
    )
    .bind(&sid)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert!(!audit.is_empty());
    assert!(audit.iter().all(|line| !line.contains(&token)));

    let thread = format!("{}/api/v1/runtime-sessions/{sid}", d.base);
    let history = format!("{thread}/secret-leases");
    for denied in [&agent, &d.bob] {
        let reply = d
            .http
            .get(&history)
            .bearer_auth(denied)
            .send()
            .await
            .unwrap();
        assert!(matches!(reply.status().as_u16(), 403 | 404));
    }
    for path in [history, format!("{thread}/export?format=json")] {
        let reply = d
            .http
            .get(path)
            .bearer_auth(&d.human)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert!(!reply.to_string().contains(&token));
        let rows = reply.get("secret_leases").unwrap_or(&reply);
        assert!(rows.as_array() == Some(&expected));
    }
}
