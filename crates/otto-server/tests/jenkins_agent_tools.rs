//! The governed Jenkins agent tools (ci-redesign §10) at the real daemon
//! router, as an Otto agent session calls them: a controller named by name,
//! a dry run that sends nothing, a build that waits for a person's approval
//! and then runs AS the person, an operator rule narrowed to one controller
//! and job (and the "includes production" flag it shows), and the console's
//! own build route refusing the agent's credential. The controller is a
//! stand-in on loopback that records every request line.

use std::sync::{Arc, Mutex};

use chrono::Utc;
use otto_rbac::AuthRepo;
use otto_server::ServerCtx;
use otto_state::{NewSession, SessionsRepo};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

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
                let (status, extra, body) = if line.starts_with("GET /job/team/job/")
                    && line.contains("api/json?tree=property")
                {
                    let defs = json!({"property": [{"parameterDefinitions": [
                        {"name": "REGION", "type": "ChoiceParameterDefinition", "description": "",
                         "defaultParameterValue": {"value": "eu"}, "choices": ["eu", "us"]},
                        {"name": "SMOKE", "type": "BooleanParameterDefinition", "description": "",
                         "defaultParameterValue": {"value": true}}]}]});
                    ("200 OK", String::new(), defs.to_string())
                } else if line.starts_with("POST /job/team/job/")
                    && line.contains("/buildWithParameters")
                {
                    (
                        "201 Created",
                        format!("Location: http://127.0.0.1:{port}/queue/item/42/\r\n"),
                        String::new(),
                    )
                } else {
                    ("404 Not Found", String::new(), String::new())
                };
                let reply = format!(
                    "HTTP/1.1 {status}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(reply.as_bytes()).await;
            });
        }
    });
    (port, seen)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_builds_are_gated_run_as_the_person_and_narrowed_rules_apply() {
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
            title: "Ship team/app".into(),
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
    let call = |method: &str, token: &str, path: &str, body: Option<Value>| {
        let mut r = http
            .request(
                reqwest::Method::from_bytes(method.as_bytes()).unwrap(),
                format!("{base}/api/v1{path}"),
            )
            .bearer_auth(token);
        if let Some(b) = body {
            r = r.json(&b);
        }
        async move {
            let r = r.send().await.unwrap();
            let st = r.status().as_u16();
            (st, r.json::<Value>().await.unwrap_or(Value::Null))
        }
    };
    let invoke = |args: Value| {
        call(
            "POST",
            &agent,
            "/mcp/otto-tools/invoke",
            Some(json!({"tool": "otto.jenkins_build", "arguments": args})),
        )
    };

    let (port, seen) = controller().await;
    let (st, c) = call("POST", &person, "/jenkins/controllers", Some(json!({
        "name": "ci", "url": format!("http://127.0.0.1:{port}/"), "username": "otto", "token": "t", "allow_private": true})))
        .await;
    assert_eq!(st, 201, "{c}");
    let id = c["id"].as_str().unwrap().to_string();
    let (st, body) = call("PATCH", &person, "/mcp/otto-server",
        Some(json!({"enabled": true, "tools": ["jenkins_build", "jenkins_build_action", "jenkins_get_job"]})))
        .await;
    assert_eq!(st, 200, "{body}");
    let posts = || {
        seen.lock()
            .unwrap()
            .iter()
            .filter(|l| l.starts_with("POST"))
            .cloned()
            .collect::<Vec<_>>()
    };

    // A dry run, the controller by NAME: checked and shown, nothing sent, no card.
    let (st, env) = invoke(json!({"controller_id": "ci", "job": "team/app",
        "parameters": {"REGION": "us"}, "dry_run": true}))
    .await;
    assert_eq!(st, 200, "{env}");
    assert_eq!(env["executed"], true, "{env}");
    let plan = &env["content"];
    assert_eq!(plan["dry_run"], true, "{plan}");
    assert_eq!(plan["job"], "team/app");
    assert_eq!(plan["production"], false);
    assert_eq!(plan["as_user"], "otto");
    assert_eq!(plan["parameters"], json!({"REGION": "us"}));
    // A value the job does not offer: refused in the dry run too.
    let (_, env) = invoke(json!({"controller_id": "ci", "job": "team/app",
        "parameters": {"REGION": "mars"}, "dry_run": true}))
    .await;
    assert!(
        env["content"]["error"]
            .as_str()
            .unwrap_or_default()
            .contains("must be one of"),
        "{env}"
    );
    assert!(posts().is_empty(), "{:?}", posts());

    // The real build: a card that names the controller, the values and the Jenkins user.
    let args = json!({"controller_id": "ci", "job": "team/app", "parameters": {"REGION": "us"}});
    let (_, env) = invoke(args.clone()).await;
    assert_eq!(env["decision"], "pending_approval", "{env}");
    let (_, cards) = call("GET", &person, "/mcp/approvals?status=pending", None).await;
    let card = cards
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["tool"] == "otto.jenkins_build")
        .unwrap()
        .clone();
    assert_eq!(
        card["detail"],
        "Jenkins 'ci': Start a build of team/app with REGION=us — sent as Jenkins user 'otto'",
        "{card}"
    );
    assert!(posts().is_empty());
    // The person approves; the retry runs as the person (the route took it).
    let (st, body) = call(
        "POST",
        &person,
        &format!(
            "/mcp/approvals/{}/decide",
            env["approval_id"].as_str().unwrap()
        ),
        Some(json!({"approved": true})),
    )
    .await;
    assert_eq!(st, 200, "{body}");
    let (_, env) = invoke(args).await;
    assert_eq!(env["executed"], true, "{env}");
    assert_eq!(env["content"]["queue_id"], 42, "{env}");
    assert_eq!(posts().len(), 1, "{:?}", posts());
    assert!(posts()[0].starts_with("POST /job/team/job/app/buildWithParameters"));

    // The console's own route refuses the agent's credential outright.
    let (st, _) = call(
        "POST",
        &agent,
        &format!("/jenkins/controllers/{id}/agent/build"),
        Some(json!({"job": "team/app", "confirm_name": "team/app"})),
    )
    .await;
    assert_eq!(st, 403);
    assert_eq!(posts().len(), 1);

    // An operator rule narrowed to this controller and job: auto-approved
    // there, and only there. It can reach no production target.
    let rule = |args_match: Value| {
        call(
            "POST",
            &person,
            "/mcp/auto-approve",
            Some(json!({"scope": "global", "target_kind": "tool",
            "target": "otto.jenkins_build", "allow_irreversible": true, "args_match": args_match})),
        )
    };
    let (st, narrow) = rule(json!({"controller_id": id, "job": "team/app"})).await;
    assert_eq!(st, 201, "{narrow}");
    assert_eq!(narrow["includes_production"], false, "{narrow}");
    let (_, env) =
        invoke(json!({"controller_id": "ci", "job": "team/app", "parameters": {"REGION": "eu"}}))
            .await;
    assert_eq!(env["executed"], true, "{env}");
    assert_eq!(env["auto_approved_by"]["id"], narrow["id"], "{env}");
    assert_eq!(posts().len(), 2);
    let (_, env) = invoke(json!({"controller_id": "ci", "job": "team/lib"})).await;
    assert_eq!(env["decision"], "pending_approval", "{env}");
    assert_eq!(posts().len(), 2);
    // A job matching the production pattern, or no narrowing at all: "includes production".
    let (st, prod) = rule(json!({"controller_id": id, "job": "team/prod-deploy"})).await;
    assert_eq!(st, 201, "{prod}");
    assert_eq!(prod["includes_production"], true);
    let (st, wide) = rule(json!(null)).await;
    assert_eq!(st, 201, "{wide}");
    assert_eq!(wide["includes_production"], true);
    // A category rule never reaches these irreversible actions.
    let (st, _) = call(
        "POST",
        &person,
        "/mcp/auto-approve",
        Some(json!({"scope": "global",
        "target_kind": "category", "target": "Jenkins", "args_match": {"job": "team/app"}})),
    )
    .await;
    assert_eq!(st, 400);

    // Every call left an audit row.
    let (_, rows) = call("GET", &person, "/mcp/audit?tool=otto.jenkins_build", None).await;
    assert!(rows.as_array().unwrap().len() >= 6, "{rows}");

    // A token with a write grant gets the same cards; the narrowed rule still
    // runs what it names, and a dry run stays a read.
    let (st, _) = call(
        "DELETE",
        &person,
        &format!("/mcp/auto-approve/{}", wide["id"].as_str().unwrap()),
        None,
    )
    .await;
    assert!(st < 300, "{st}");
    let (st, minted) = call(
        "POST",
        &person,
        "/mcp/tokens",
        Some(json!({"label": "automation", "scope": {"allow_writes": true}})),
    )
    .await;
    assert_eq!(st, 200, "{minted}");
    let token = minted["token"].as_str().unwrap().to_string();
    let as_token = |tool: &str, args: Value| {
        call(
            "POST",
            &token,
            "/mcp/otto-tools/invoke",
            Some(json!({"tool": format!("otto.{tool}"), "arguments": args, "wait_seconds": 0})),
        )
    };
    let (_, env) = as_token(
        "jenkins_build",
        json!({"controller_id": "ci", "job": "team/lib"}),
    )
    .await;
    assert_eq!(env["decision"], "pending_approval", "{env}");
    let (_, env) = as_token("jenkins_build_action",
        json!({"controller_id": "ci", "job": "team/app", "number": 7, "action": "input_proceed", "input_id": "Deploy"}))
    .await;
    assert_eq!(env["decision"], "pending_approval", "{env}");
    let (_, env) = as_token(
        "jenkins_build",
        json!({"controller_id": "ci", "job": "team/lib", "dry_run": true}),
    )
    .await;
    assert_eq!(env["executed"], true, "{env}");
    assert_eq!(posts().len(), 2);
    let (_, env) = as_token(
        "jenkins_build",
        json!({"controller_id": "ci", "job": "team/app"}),
    )
    .await;
    assert_eq!(env["executed"], true, "{env}");
    assert_eq!(env["auto_approved_by"]["id"], narrow["id"], "{env}");
    assert_eq!(posts().len(), 3);
}
