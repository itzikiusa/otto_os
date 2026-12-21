use super::*;
use crate::engine::runs::tests::ctx;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[test]
fn omitted_dataset_runs_once_and_explicit_empty_is_refused() {
    let blank: StartApiAutomationRunReq = serde_json::from_value(json!({})).unwrap();
    assert_eq!(blank.dataset.len(), 1);
    assert!(validate_run(&blank, 1).is_ok());
    let empty = serde_json::from_value(json!({"dataset":[]})).unwrap();
    assert!(validate_run(&empty, 1).unwrap_err().contains("empty"));
}

fn request(method: &str, url: &str) -> NewApiRequest {
    NewApiRequest {
        workspace_id: "w".into(),
        collection_id: None,
        id: None,
        name: method.into(),
        method: method.into(),
        url: url.into(),
        headers: json!([]),
        query: json!([]),
        body_mode: "none".into(),
        body: String::new(),
        auth: json!({"type":"none"}),
        ssh_connection_id: None,
        extras: None,
        position: 0,
    }
}

// Only the isolated in-memory test workspace opts into this loopback server.
async fn fixture(api: &ApiClientRepo) -> (String, Arc<StdMutex<Vec<String>>>) {
    sqlx::query("INSERT INTO workspaces (id,name,root_path,settings_json,archived,created_at) VALUES ('w','test','/fixture',?,0,?)")
        .bind(json!({"api_client":{"allow_local":true}}).to_string())
        .bind(chrono::Utc::now().to_rfc3339()).execute(api.pool()).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let hits = Arc::new(StdMutex::new(Vec::new()));
    let seen = hits.clone();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut buf = [0u8; 4096];
            let n = socket.read(&mut buf).await.unwrap();
            let text = String::from_utf8_lossy(&buf[..n]);
            let url = text
                .split_whitespace()
                .nth(1)
                .unwrap_or_default()
                .to_string();
            let first_failure = {
                let mut log = seen.lock().unwrap();
                let first_failure = url == "/verify/222" && !log.contains(&url);
                log.push(url.clone());
                first_failure
            };
            let body = match url.as_str() {
                "/create/one" => r#"{"id":111,"token":"private-token"}"#,
                "/create/two" => r#"{"id":222}"#,
                _ => r#"{"id":999}"#,
            };
            let status = if first_failure { "500 Error" } else { "200 OK" };
            let reply = format!("HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",body.len());
            let _ = socket.write_all(reply.as_bytes()).await;
        }
    });
    (base, hits)
}

async fn execute(
    ctx: &Arc<dyn ApiClientCtx>,
    automation: &ApiAutomation,
    options: StartApiAutomationRunReq,
) -> EngineResult<ApiAutomationRun> {
    let (run, task) = start_run(
        ctx.clone(),
        automation.clone(),
        options,
        &"person".into(),
        false,
        None,
    )
    .await?;
    task.await;
    ApiRunsRepo(ctx.repo().pool().clone())
        .get(&run.workspace_id, &run.id)
        .await
        .map_err(db_error)
}

#[tokio::test]
async fn resume_only_row_two_and_refuse_changed_or_reused_checkpoint() {
    let ctx = ctx().await;
    let api = ctx.repo();
    let (base, hits) = fixture(&api).await;
    let mut envs = vec![];
    for (name, url) in [
        ("unused", "http://127.0.0.1:1"),
        ("selected", base.as_str()),
    ] {
        envs.push(
            api.create_environment(otto_state::NewApiEnvironment {
                workspace_id: "w".into(),
                name: name.into(),
                variables: json!({"base":url}),
                secret_keys: vec![],
            })
            .await
            .unwrap(),
        );
    }
    let issue = api
        .create_request(request("POST", "{{base}}/create/{{label}}"))
        .await
        .unwrap();
    let verify = api
        .create_request(request("GET", "{{base}}/verify/{{item}}"))
        .await
        .unwrap();
    let automation = api
        .create_automation(NewApiAutomation {
            name: "verify".into(),
            workspace_id: "w".into(),
            steps: json!([
                {"request_id":issue.id,"extract":[{"path":"$.id","var":"item"}]},
                {"request_id":verify.id,"assertions":[{"kind":"status","op":"eq","value":200}],
                 "extract":[{"path":"$.id","var":"item"}],"timeout_ms":13000}
            ]),
        })
        .await
        .unwrap();
    let mut options: StartApiAutomationRunReq = serde_json::from_value(json!({
        "environment_id":envs[1].id,"dataset":[{"label":"one"},{"label":"two"}]
    }))
    .unwrap();
    let run = execute(&ctx, &automation, options.clone()).await.unwrap();
    assert_eq!(run.status, "failed", "{:?}", run.report.steps);
    assert_eq!(run.result_rows, vec![0, 0, 1, 1]);
    assert_eq!(run.report.steps[3].status, Some(500));
    assert_eq!(run.snapshot[1]["timeout_ms"], 13000);
    options.resume_result_id = Some(run.result_ids[3].clone());
    let mut wrong_env = options.clone();
    wrong_env.environment_id = Some(envs[0].id.clone());
    assert!(execute(&ctx, &automation, wrong_env).await.is_err());
    let mut wrong_row = options.clone();
    wrong_row.dataset.reverse();
    assert!(execute(&ctx, &automation, wrong_row).await.is_err());
    let retry = execute(&ctx, &automation, options.clone()).await.unwrap();
    assert_eq!(retry.status, "passed");
    assert_eq!(retry.result_rows, vec![1]);
    assert!(execute(&ctx, &automation, options.clone()).await.is_err());
    assert_eq!(
        *hits.lock().unwrap(),
        [
            "/create/one",
            "/verify/111",
            "/create/two",
            "/verify/222",
            "/verify/222"
        ]
    );
    // A fresh failed checkpoint must be refused when a saved definition changes.
    hits.lock().unwrap().clear();
    options.resume_result_id = None;
    let fresh = execute(&ctx, &automation, options.clone()).await.unwrap();
    options.resume_result_id = Some(fresh.result_ids[3].clone());
    api.update_request(&verify.id, request("GET", "{{base}}/different/{{item}}"))
        .await
        .unwrap();
    assert!(execute(&ctx, &automation, options).await.is_err());
    assert_eq!(hits.lock().unwrap().len(), 4);
}

#[tokio::test]
async fn order_preflight_and_protected_lineage_never_send_the_cross_origin_step() {
    let ctx = ctx().await;
    let repo = ctx.repo();
    let (base, hits) = fixture(&repo).await;
    let other = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let other_url = format!("http://{}/", other.local_addr().unwrap());
    let issue = repo
        .create_request(request("GET", &format!("{base}/create/one")))
        .await
        .unwrap();
    let mut next = request("GET", &other_url);
    next.headers = json!([{"key":"X-Auth","value":"{{token}}"}]);
    let verify = repo.create_request(next).await.unwrap();
    let mut automation = repo.create_automation(NewApiAutomation {
        name:"verify".into(),workspace_id:"w".into(),
        steps:json!([
            {"request_id":verify.id,"timeout_ms":2000},
            {"request_id":issue.id,"extract":[{"path":"$.token","var":"token","protected":true}],
            "assertions":[{"kind":"json_path","path":"$.token","op":"exists"}]}
        ]),
    }).await.unwrap();
    let err = execute(&ctx, &automation, StartApiAutomationRunReq::default())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("{{token}}"));
    assert!(hits.lock().unwrap().is_empty());
    automation.steps.as_array_mut().unwrap().reverse();
    let run = execute(&ctx, &automation, StartApiAutomationRunReq::default())
        .await
        .unwrap();
    assert_eq!(run.status, "failed");
    assert_eq!(run.report.steps.len(), 2);
    assert!(run.report.steps[1]
        .error
        .as_ref()
        .unwrap()
        .contains("{{token}}"));
    assert!(!serde_json::to_string(&run)
        .unwrap()
        .contains("private-token"));
    assert_eq!(*hits.lock().unwrap(), ["/create/one"]);
    assert!(
        tokio::time::timeout(Duration::from_millis(20), other.accept())
            .await
            .is_err()
    );
}
