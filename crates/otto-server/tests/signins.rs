//! Sign-ins through the REAL daemon router (docs/features/sign-ins.md): they
//! belong to one person. An agent gets nothing at all, another administrator
//! finds nothing, a phone answers a sign-in and changes none, and no answer
//! carries a password or a cookie. No identity provider is contacted.

use otto_rbac::AuthRepo;
use otto_state::{ApiClientRepo, NewApiEnvironment};
use reqwest::Method as M;
use serde_json::{json, Value};

use super::phone_pairing::{boot, Daemon, Via};

const PASSWORD: &str = "correct horse battery";

async fn a_signin(d: &Daemon) -> String {
    let body = json!({
        "domain": "login.example.net", "username": "alice@example.net", "password": PASSWORD,
    });
    let path = "/workspaces/ws1/browser/credentials";
    let (s, credential) = d
        .send(Via::Mac, M::POST, path, Some(&d.human), Some(body))
        .await;
    assert!(s < 300, "{s} {credential}");
    let body = json!({
        "name": "Staging", "url": "https://staging.example.com/",
        "credential_id": credential["id"], "hosts": ["login.example.net"],
    });
    let (s, signin) = d
        .send(Via::Mac, M::POST, "/signins", Some(&d.human), Some(body))
        .await;
    assert_eq!(s, 200, "{signin}");
    assert_eq!(signin["state"], "signed_out");
    signin["id"].as_str().unwrap().to_string()
}

fn routes(id: &str) -> Vec<(M, String, Option<Value>)> {
    vec![
        (M::GET, "/signins".into(), None),
        (M::GET, format!("/signins/{id}"), None),
        (
            M::PATCH,
            format!("/signins/{id}"),
            Some(json!({"name": "x"})),
        ),
        (M::POST, format!("/signins/{id}/start"), Some(json!({}))),
        (M::POST, format!("/signins/{id}/cancel"), None),
        (
            M::POST,
            format!("/signins/{id}/code"),
            Some(json!({"code": "123456"})),
        ),
        (M::POST, format!("/signins/{id}/sign-out"), None),
        (M::GET, "/signins/bindings/jenkins/c1".into(), None),
        (
            M::PUT,
            "/signins/bindings/jenkins/c1".into(),
            Some(json!({"signin_id": id})),
        ),
        (M::DELETE, "/signins/bindings/jenkins/c1".into(), None),
        (M::DELETE, format!("/signins/{id}"), None),
    ]
}

#[tokio::test]
async fn an_agent_gets_no_sign_in_route() {
    let d = boot().await;
    let id = a_signin(&d).await;
    for (m, path, body) in routes(&id) {
        let (s, v) = d
            .send(Via::Mac, m.clone(), &path, Some(&d.agent), body)
            .await;
        assert_eq!(s, 403, "{m} {path}: {v}");
    }
    // The page of a sign-in is no browser tab an agent could look at.
    let live = format!("/browser/tabs/signin-{id}/live");
    for (m, token) in [(M::POST, &d.agent), (M::GET, &d.agent), (M::POST, &d.human)] {
        let (s, v) = d.send(Via::Mac, m.clone(), &live, Some(token), None).await;
        assert!(s >= 400, "{m} {live}: {s} {v}");
    }
    let (_, left) = d
        .send(Via::Mac, M::GET, "/signins", Some(&d.human), None)
        .await;
    assert_eq!(left.as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn another_administrator_finds_no_sign_in() {
    let d = boot().await;
    let id = a_signin(&d).await;
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, display_name, is_root, created_at)
         VALUES ('bob', 'bob', 'x', 'Bob', 1, '2026-01-01T00:00:00Z')",
    )
    .execute(&d.pool)
    .await
    .unwrap();
    let (bob, _) = AuthRepo::new(d.pool.clone())
        .issue_api_token(&"bob".to_string(), Some("ui"))
        .await
        .unwrap();
    let (s, list) = d.send(Via::Mac, M::GET, "/signins", Some(&bob), None).await;
    assert_eq!((s, list), (200, json!([])));
    for (m, path, body) in routes(&id) {
        if path == "/signins" || path.contains("/bindings/") {
            continue;
        }
        let (s, v) = d.send(Via::Mac, m.clone(), &path, Some(&bob), body).await;
        assert_eq!(s, 404, "{m} {path}: {v}");
    }
}

#[tokio::test]
async fn a_phone_sees_and_cancels_but_changes_nothing() {
    let d = boot().await;
    let id = a_signin(&d).await;
    let (phone, _) = d.paired_phone().await;
    for (m, path, body) in routes(&id) {
        // A start would open the browser; the policy test covers it.
        if path.ends_with("/start") || path.ends_with("/code") {
            continue;
        }
        let allowed = path.ends_with("/cancel") || (m == M::GET && !path.contains("/bindings/"));
        let (s, v) = d
            .send(Via::Tailnet, m.clone(), &path, Some(&phone), body)
            .await;
        assert_eq!(s == 200, allowed, "{m} {path}: {s} {v}");
        assert!(allowed || s == 403, "{m} {path}: {s} {v}");
    }
}

#[tokio::test]
async fn an_environment_points_at_a_sign_in_and_nothing_secret_comes_back() {
    let d = boot().await;
    let id = a_signin(&d).await;
    let env = ApiClientRepo::new(d.pool.clone())
        .create_environment(NewApiEnvironment {
            workspace_id: "ws1".into(),
            name: "Staging".into(),
            variables: json!({}),
            secret_keys: vec![],
            k8s_route: None,
        })
        .await
        .unwrap();
    let path = format!("/signins/bindings/api_env/{}", env.id);
    let human = Some(d.human.as_str());
    let (s, none) = d.send(Via::Mac, M::GET, &path, human, None).await;
    assert_eq!((s, none), (200, Value::Null));
    let body = Some(json!({"signin_id": id}));
    let (s, bound) = d.send(Via::Mac, M::PUT, &path, human, body).await;
    assert_eq!(s, 200, "{bound}");
    assert_eq!(bound["yours"], true);
    assert_eq!(bound["signin_name"], "Staging");
    let (_, view) = d
        .send(Via::Mac, M::GET, &format!("/signins/{id}"), human, None)
        .await;
    assert_eq!(view["used_by"][0]["kind"], "api_env");
    assert!(!view.to_string().contains(PASSWORD));
    let audit: Vec<(String,)> = sqlx::query_as("SELECT COALESCE(detail, '') FROM audit_log")
        .fetch_all(&d.pool)
        .await
        .unwrap();
    assert!(!audit.iter().any(|(t,)| t.contains(PASSWORD)));

    let (s, _) = d.send(Via::Mac, M::DELETE, &path, human, None).await;
    assert_eq!(s, 204);
    let (_, none) = d.send(Via::Mac, M::GET, &path, human, None).await;
    assert_eq!(none, Value::Null);
}

#[tokio::test]
async fn only_exact_hosts_and_https_are_taken() {
    let d = boot().await;
    let id = a_signin(&d).await;
    let path = format!("/signins/{id}");
    for body in [
        json!({"hosts": ["*.example.net"]}),
        json!({"hosts": ["https://login.example.net/x"]}),
        json!({"hosts": ["team.cloudflareaccess.com"]}),
        json!({"hosts": []}),
        json!({"url": "http://staging.example.com/"}),
    ] {
        let (s, v) = d
            .send(
                Via::Mac,
                M::PATCH,
                &path,
                Some(&d.human),
                Some(body.clone()),
            )
            .await;
        assert_eq!(s, 400, "{body}: {v}");
    }
}
