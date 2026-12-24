//! Factory over the real router, SQLite and event socket, with a scripted
//! flow agent (no real agent is spawned).
use std::{sync::Arc, time::Duration};

use async_trait::async_trait;
use futures_util::{SinkExt, StreamExt};
use otto_core::domain::{Capability, Feature};
use otto_core::{cancel_signal::CancelSignal, Id, Result};
use otto_flows::{
    executor::{AgentOutput, AgentProgress, FlowTurn},
    types::{FlowRoleAssignment, ThreadFlowRun},
    FlowAgentExecutor, FlowsService,
};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message};

struct AskingAgent;

#[async_trait]
impl FlowAgentExecutor for AskingAgent {
    async fn resolve(&self, _: &str, role: &FlowRoleAssignment) -> Result<FlowRoleAssignment> {
        Ok(role.clone())
    }
    async fn root(&self, _: &ThreadFlowRun) -> Result<Option<Id>> {
        Ok(None)
    }
    async fn execute(
        &self,
        turn: FlowTurn,
        _: mpsc::UnboundedSender<AgentProgress>,
        _: CancelSignal,
    ) -> Result<AgentOutput> {
        let reply = if turn.prompt.contains("answer from HTTP") {
            json!({"summary":"received answer"})
        } else {
            json!({"questions":[{"question":"Which option?"}]})
        };
        Ok(AgentOutput {
            reply: reply.to_string(),
            ..AgentOutput::default()
        })
    }
}

async fn eventually<F, Fut>(what: &str, mut f: F) -> Value
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Option<Value>>,
{
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(v) = f().await {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
}

#[tokio::test]
async fn factory_items_follow_their_run_and_stay_in_their_workspace() {
    let temp = tempfile::tempdir().unwrap();
    let pool = otto_state::open(&temp.path().join("f.db")).await.unwrap();
    let mut ctx = otto_server::ServerCtx::for_tests(&pool, temp.path()).await;
    ctx.flows = FlowsService::with_executor(
        pool.clone(),
        ctx.events.clone(),
        Arc::new(AskingAgent),
        temp.path().join("worktrees"),
    );
    let users = otto_state::UsersRepo::new(pool.clone());
    let owner = users.create("owner", "x", "Owner", true).await.unwrap();
    let outsider = users.create("outsider", "x", "Out", false).await.unwrap();
    otto_state::GrantsRepo::new(pool.clone())
        .set_grants(&outsider.id, &[(Feature::Agents, Capability::Edit)])
        .await
        .unwrap();
    let repo_dir = temp.path().join("app");
    std::fs::create_dir_all(&repo_dir).unwrap();
    // A real repository: the item's run cuts its own branch there.
    for args in [
        &["init", "-q", "-b", "main"][..],
        &[
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "base",
        ][..],
    ] {
        let ok = std::process::Command::new("git")
            .current_dir(&repo_dir)
            .args(args)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }
    let ws = ctx
        .workspaces
        .create("Factory", temp.path().to_str().unwrap(), &owner.id)
        .await
        .unwrap();
    let repo = otto_state::GitStore::new(pool.clone())
        .create_repo(otto_state::NewRepo {
            workspace_id: ws.id.clone(),
            name: "app".into(),
            path: repo_dir.to_string_lossy().into_owned(),
            remote_url: None,
            provider: None,
            git_account_id: None,
        })
        .await
        .unwrap();
    let auth = otto_rbac::AuthRepo::new(pool.clone());
    let bearer = auth.issue(&owner.id).await.unwrap();
    let other = auth.issue(&outsider.id).await.unwrap();

    ctx.flows.spawn_recover_stale_runs();
    let (api, root) = otto_server::modules::module_routers(&ctx);
    let app = otto_server::build_router(ctx, api, root);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut request = format!("ws://{addr}/ws/events")
        .into_client_request()
        .unwrap();
    request.headers_mut().insert(
        "sec-websocket-protocol",
        format!("otto-bearer, {bearer}").parse().unwrap(),
    );
    let (mut socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    socket
        .send(Message::text(
            json!({"type":"subscribe","topics":["factory_item_updated"]}).to_string(),
        ))
        .await
        .unwrap();
    let _ack = tokio::time::timeout(Duration::from_secs(3), socket.next()).await;

    let http = reqwest::Client::new();
    let base = format!("http://{addr}/api/v1");
    let get = |url: String, token: String| {
        let http = http.clone();
        async move { http.get(url).bearer_auth(token).send().await.unwrap() }
    };
    let post = |url: String, body: Value| {
        let (http, bearer) = (http.clone(), bearer.clone());
        async move {
            http.post(url)
                .bearer_auth(bearer)
                .json(&body)
                .send()
                .await
                .unwrap()
        }
    };

    // An account that is not the person's is refused before anything is stored.
    let foreign = json!({"implementer": {"provider": "claude", "account_id": "not-mine"}});
    let refused = post(
        format!("{base}/workspaces/{}/factory/items", ws.id),
        json!({"request":"Add CSV export","repo_id":repo.id,"config":{"roles":foreign}}),
    )
    .await;
    assert_eq!(refused.status(), 400);
    let saved = http
        .put(format!("{base}/workspaces/{}/factory/settings", ws.id))
        .bearer_auth(&bearer)
        .json(&json!({"roles": foreign}))
        .send()
        .await
        .unwrap();
    assert_eq!(saved.status(), 400);

    // Create: 201 with the first key of the workspace.
    let created = post(
        format!("{base}/workspaces/{}/factory/items", ws.id),
        json!({"request":"Add CSV export\nwith headers","repo_id":repo.id,"depth":"quick"}),
    )
    .await;
    assert_eq!(created.status(), 201);
    let created: Value = created.json().await.unwrap();
    let id = created["id"].as_str().unwrap().to_string();
    assert_eq!(created["key"], "F-1");
    assert_eq!(created["title"], "Add CSV export");
    assert_eq!(created["created_by"], owner.id.as_str());
    // It starts at once, by this request or by the queue the boot opens now.
    let mut item = created;
    for _ in 0..100 {
        if item["flow_run_id"].is_string() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        let got = get(format!("{base}/factory/items/{id}"), bearer.clone()).await;
        item = got.json().await.unwrap();
    }
    assert!(item["flow_run_id"].is_string(), "{item}");

    // The event reaches a workspace viewer.
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let msg = socket.next().await.unwrap().unwrap();
            let v: Value = serde_json::from_str(msg.to_text().unwrap_or("{}")).unwrap_or_default();
            if v["type"] == "factory_item_updated" && v["item_id"] == id.as_str() {
                assert!(v["rev"].as_u64().unwrap() >= 1);
                let state = v["state"].as_str().expect("its state");
                assert!(
                    ["queued", "running", "needs_you"].contains(&state),
                    "{state}"
                );
                break;
            }
        }
    })
    .await
    .expect("factory_item_updated over WS");

    // List and isolation.
    let list: Value = get(
        format!("{base}/workspaces/{}/factory/items", ws.id),
        bearer.clone(),
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(list["items"][0]["id"], id.as_str());
    let denied = get(format!("{base}/factory/items/{id}"), other.clone())
        .await
        .status();
    assert!(denied == 403 || denied == 404, "{denied}");
    let denied = get(
        format!("{base}/factory/items/{id}/file?path=a.png"),
        other.clone(),
    )
    .await
    .status();
    assert!(denied == 403 || denied == 404, "{denied}");
    let denied = get(
        format!("{base}/workspaces/{}/factory/items", ws.id),
        other.clone(),
    )
    .await
    .status();
    assert!(denied == 403 || denied == 404, "{denied}");

    // The run's question becomes an open gate.
    let detail = eventually("the question gate", || {
        let url = format!("{base}/factory/items/{id}");
        let bearer = bearer.clone();
        async move {
            let d: Value = get(url, bearer).await.json().await.unwrap();
            let open = d["gates"]
                .as_array()?
                .iter()
                .any(|g| g["status"] == "open" && g["kind"] == "question");
            // (A read may land between the gate and the item's new state.)
            (open && d["state"] == "needs_you").then_some(d)
        }
    })
    .await;
    assert_eq!(detail["state"], "needs_you");
    // The run works on the item's own branch, named after its key.
    assert_eq!(detail["branch"], "factory/F-1", "{detail}");
    let gate = detail["gates"][0]["id"].as_str().unwrap().to_string();
    let url = format!("{base}/factory/items/{id}/gates/{gate}");

    // An agent's credential (here: an agent session's API token, the kind
    // the run's own agents hold) may read the item but not act as the person:
    // resolve, control, directions, the pull request and delete are 403.
    let now = chrono::Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO sessions (id, workspace_id, kind, provider, title, status, cwd, created_by, created_at, last_active_at)
         VALUES ('factory-agent', ?, 'agent', 'claude', 't', 'idle', '/tmp', ?, ?, ?)",
    )
    .bind(&ws.id)
    .bind(&owner.id)
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    let agent = auth
        .issue_session_api_token(&owner.id, &"factory-agent".to_string())
        .await
        .unwrap()
        .0;
    assert_eq!(
        get(format!("{base}/factory/items/{id}"), agent.clone())
            .await
            .status(),
        200
    );
    for (method, path, body) in [
        (
            "POST",
            format!("gates/{gate}"),
            json!({"action":"answer","answer":"from an agent"}),
        ),
        ("POST", "control".into(), json!({"action":"stop"})),
        (
            "POST",
            "directions".into(),
            json!({"message":"do it my way"}),
        ),
        (
            "POST",
            "pull-request".into(),
            json!({"title":"t","body":"","draft":false,"head_guard":"x"}),
        ),
        ("DELETE", String::new(), json!({})),
    ] {
        let url = format!("{base}/factory/items/{id}/{path}");
        let url = url.trim_end_matches('/');
        let res = http
            .request(method.parse().unwrap(), url)
            .bearer_auth(&agent)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 403, "{method} {url}");
    }

    // Two resolves at once: the gate is claimed before its effect, so one
    // answers the question and the other gets 409 (the effect runs once).
    let (a, b) = tokio::join!(
        post(
            url.clone(),
            json!({"action":"answer","answer":"answer from HTTP"})
        ),
        // (The agent goes on with either: a run that failed could be deleted.)
        post(
            url.clone(),
            json!({"action":"answer","answer":"answer from HTTP too"})
        ),
    );
    let mut codes = [a.status().as_u16(), b.status().as_u16()];
    codes.sort_unstable();
    assert_eq!(codes, [200, 409]);
    let again = post(url, json!({"action":"answer","answer":"later"})).await;
    assert_eq!(again.status(), 409);
    let after: Value = get(format!("{base}/factory/items/{id}"), bearer.clone())
        .await
        .json()
        .await
        .unwrap();
    let answered = (after["log"].as_array().unwrap().iter())
        .filter(|l| l["text"].as_str().is_some_and(|t| t.contains("→ ")))
        .count();
    assert_eq!(answered, 1, "{}", after["log"]);

    // Delete only once finished: stop it first (control → the run's Cancel).
    let del = http
        .delete(format!("{base}/factory/items/{id}"))
        .bearer_auth(&bearer)
        .send()
        .await
        .unwrap();
    assert_eq!(del.status(), 409, "an active item is not deleted: {after}");
    let stop = post(
        format!("{base}/factory/items/{id}/control"),
        json!({"action":"stop","reason":"enough"}),
    )
    .await;
    assert_eq!(stop.status(), 200);
    let stopped = eventually("the stop", || {
        let url = format!("{base}/factory/items/{id}");
        let bearer = bearer.clone();
        async move {
            let d: Value = get(url, bearer).await.json().await.unwrap();
            (d["state"] == "stopped").then_some(d)
        }
    })
    .await;
    assert!(stopped["log"]
        .as_array()
        .unwrap()
        .iter()
        .any(|l| l["text"] == "Stopped: enough"));
    assert!(stopped["gates"]
        .as_array()
        .unwrap()
        .iter()
        .all(|g| g["status"] != "open"));
    let del = http
        .delete(format!("{base}/factory/items/{id}"))
        .bearer_auth(&bearer)
        .send()
        .await
        .unwrap();
    assert_eq!(del.status(), 200);
    assert_eq!(
        get(format!("{base}/factory/items/{id}"), bearer.clone())
            .await
            .status(),
        404
    );

    // Control: a queued item stops without a run; delete then works.
    let queued: Value = post(
        format!("{base}/workspaces/{}/factory/items", ws.id),
        json!({"request":"Later","repo_id":repo.id,"start":false}),
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(
        (queued["key"].as_str(), queued["state"].as_str()),
        (Some("F-2"), Some("queued"))
    );
    let qid = queued["id"].as_str().unwrap();
    let pause = post(
        format!("{base}/factory/items/{qid}/control"),
        json!({"action":"pause"}),
    )
    .await;
    assert_eq!(pause.status(), 409);
    let stopped: Value = post(
        format!("{base}/factory/items/{qid}/control"),
        json!({"action":"stop"}),
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(stopped["state"], "stopped");
    let del = http
        .delete(format!("{base}/factory/items/{qid}"))
        .bearer_auth(&bearer)
        .send()
        .await
        .unwrap();
    assert_eq!(del.status(), 200);
    server.abort();
}
