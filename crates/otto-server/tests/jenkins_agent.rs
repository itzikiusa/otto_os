//! Decision 8 at the real daemon router (auth middleware + feature guard +
//! the Jenkins routes): an agent session's own credential may read a failed
//! build's diagnosis — the same bounded, redacted text the person sees — but
//! is refused Replay before anything reaches the controller. The controller
//! is a stand-in on loopback that records every request.

use std::sync::{Arc, Mutex};

use chrono::Utc;
use otto_rbac::AuthRepo;
use otto_server::ServerCtx;
use otto_state::{NewSession, SessionsRepo};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const GH: &str = "ghp_1234567890abcdef1234567890abcdef1234";

/// A controller that answers a failed build's reads and records each request line.
async fn controller() -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let log = log.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 64 * 1024];
                let mut n = 0;
                while !String::from_utf8_lossy(&buf[..n]).contains("\r\n\r\n") {
                    match s.read(&mut buf[n..]).await {
                        Ok(0) | Err(_) => return,
                        Ok(k) => n += k,
                    }
                }
                let line = String::from_utf8_lossy(&buf[..n])
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .to_string();
                log.lock().unwrap().push(line.clone());
                let body = if line.starts_with("GET /job/team/job/app/7/api/json") {
                    json!({"number": 7, "result": "FAILURE", "building": false, "timestamp": 1, "duration": 2,
                        "displayName": "#7", "actions": [{"_class": "hudson.model.ParametersAction", "parameters": [
                            {"_class": "hudson.model.StringParameterValue", "name": "GREETING", "value": GH}]}]})
                    .to_string()
                } else if line.starts_with("GET /job/team/job/app/7/stages/tree") {
                    json!({"data": {"stages": [{"id": "9", "name": "Unit", "state": "FAILED", "children": []}]}}).to_string()
                } else if line.starts_with("GET /job/team/job/app/7/stages/log") {
                    format!("+ curl -H 'Authorization: token {GH}'\nnpm test failed\n")
                } else {
                    String::new()
                };
                let status = if body.is_empty() {
                    "404 Not Found"
                } else {
                    "200 OK"
                };
                let reply = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(reply.as_bytes()).await;
            });
        }
    });
    (port, seen)
}

#[tokio::test]
async fn an_agent_session_reads_the_redacted_diagnosis_but_cannot_replay() {
    let tmp = tempfile::tempdir().unwrap();
    let pool = otto_state::db::test_pool().await;
    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, display_name, is_root, created_at) VALUES ('alice', 'alice', 'x', 'Alice', 1, ?)")
        .bind(&now).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO workspaces (id, name, root_path, settings_json, archived, created_at) VALUES ('ws1', 'ws', '/tmp', '{}', 0, ?)")
        .bind(&now).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ('ws1', 'alice', 'admin')")
        .execute(&pool).await.unwrap();
    let auth = AuthRepo::new(pool.clone());
    let (person, _) = auth
        .issue_api_token(&"alice".to_string(), Some("ui"))
        .await
        .unwrap();
    let session = SessionsRepo::new(pool.clone())
        .create(NewSession {
            workspace_id: "ws1".into(),
            kind: otto_core::domain::SessionKind::Agent,
            provider: "claude".into(),
            title: "Diagnose team/app #7".into(),
            cwd: tmp.path().to_string_lossy().to_string(),
            provider_session_id: None,
            connection_id: None,
            created_by: "alice".into(),
            meta: json!({}),
        })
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
    let http = reqwest::Client::new();
    let call = |method: reqwest::Method, token: &str, path: &str, body: Option<Value>| {
        let mut r = http
            .request(method, format!("{base}/api/v1{path}"))
            .bearer_auth(token);
        if let Some(b) = body {
            r = r.json(&b);
        }
        r.send()
    };

    let (port, seen) = controller().await;
    let r = call(reqwest::Method::POST, &person, "/jenkins/controllers", Some(json!({
        "name": "ci", "url": format!("http://127.0.0.1:{port}/"), "username": "otto", "token": "t", "allow_private": true})))
        .await
        .unwrap();
    assert_eq!(r.status(), 201, "{}", r.text().await.unwrap());
    let id = r.json::<Value>().await.unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Replay: refused for the agent's credential, with the right confirmation, before any request.
    let r = call(reqwest::Method::POST, &agent, &format!("/jenkins/controllers/{id}/replay"), Some(json!({
        "job": "team/app", "number": 7, "script": "pipeline { agent any }", "confirm_name": "team/app"})))
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    assert!(
        seen.lock().unwrap().is_empty(),
        "{:?}",
        seen.lock().unwrap()
    );

    // Diagnose: the agent reads the same redacted context; only reads reach Jenkins.
    let r = call(
        reqwest::Method::GET,
        &agent,
        &format!("/jenkins/controllers/{id}/diagnose?job=team/app&number=7"),
        None,
    )
    .await
    .unwrap();
    assert_eq!(r.status(), 200);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["failing_stage"], "Unit", "{v}");
    assert!(!v.to_string().contains(GH), "{v}");
    let seen = seen.lock().unwrap().clone();
    assert!(
        !seen.is_empty() && seen.iter().all(|l| l.starts_with("GET ")),
        "{seen:?}"
    );
}
