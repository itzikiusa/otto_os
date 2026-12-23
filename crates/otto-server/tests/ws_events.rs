//! The real Thread Flows router, SQLite commits and event socket.
use std::{path::Path, sync::Arc, time::Duration};

use async_trait::async_trait;
use futures_util::{SinkExt, StreamExt};
use otto_core::domain::{Capability, Feature, WorkspaceRole};
use otto_core::{cancel_signal::CancelSignal, Id, Result};
use otto_flows::{
    executor::{AgentOutput, AgentProgress, FlowTurn},
    types::{FlowRoleAssignment, FlowRunSnapshot, RunStatus, ThreadFlowRun},
    FlowAgentExecutor, FlowsService,
};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message};

struct ClarifyingAgent;

#[async_trait]
impl FlowAgentExecutor for ClarifyingAgent {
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

#[tokio::test]
async fn thread_flow_http_commit_is_delivered_live_and_can_resume() {
    let temp = tempfile::tempdir().unwrap();
    let pool = otto_state::open(&temp.path().join("flows.db"))
        .await
        .unwrap();
    let mut ctx = otto_server::ServerCtx::for_tests(&pool, temp.path()).await;
    ctx.flows = FlowsService::with_executor(
        pool.clone(),
        ctx.events.clone(),
        Arc::new(ClarifyingAgent),
        temp.path().join("worktrees"),
    );
    let user = otto_state::UsersRepo::new(pool.clone())
        .create("flow-owner", "unused", "Owner", true)
        .await
        .unwrap();
    let ws = ctx
        .workspaces
        .create("Flow", temp.path().to_str().unwrap(), &user.id)
        .await
        .unwrap();
    let auth = otto_rbac::AuthRepo::new(pool.clone());
    let bearer = auth.issue(&user.id).await.unwrap();
    let viewer = otto_state::UsersRepo::new(pool.clone())
        .create("flow-viewer", "unused", "Viewer", false)
        .await
        .unwrap();
    // An Agents Edit grant by itself cannot direct this workspace's run.
    otto_state::GrantsRepo::new(pool.clone())
        .set_grants(&viewer.id, &[(Feature::Agents, Capability::Edit)])
        .await
        .unwrap();
    ctx.workspaces
        .set_member(&ws.id, &viewer.id, WorkspaceRole::Viewer)
        .await
        .unwrap();
    let viewer_token = auth.issue(&viewer.id).await.unwrap();
    otto_state::AgentRuntimeRepo::new(pool.clone())
        .create(otto_state::NewRuntimeSession {
            id: "flow-worker".into(),
            workspace_id: ws.id.clone(),
            provider: otto_core::agent_runtime::RuntimeProvider::Claude,
            title: "Flow worker".into(),
            cwd: temp.path().to_string_lossy().into_owned(),
            model: None,
            access_mode: Default::default(),
            created_by: user.id.clone(),
            parent_id: None,
            meta: None,
        })
        .await
        .unwrap();
    let (agent_token, _) = auth
        .issue_session_api_token(&user.id, &"flow-worker".into())
        .await
        .unwrap();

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
            json!({"type":"subscribe","topics":["thread_flow_updated"]}).to_string(),
        ))
        .await
        .unwrap();
    let subscribed = tokio::time::timeout(Duration::from_secs(3), socket.next())
        .await
        .expect("subscription acknowledgement")
        .unwrap()
        .unwrap();
    assert!(subscribed
        .to_text()
        .unwrap()
        .contains("thread_flow_updated"));

    let http = reqwest::Client::new();
    let base = format!("http://{addr}/api/v1");
    let start = |cwd: &Path| {
        http.post(format!("{base}/workspaces/{}/thread-flows/start", ws.id))
        .bearer_auth(&bearer)
        .json(&json!({
            "preset_id":"feature-implementation", "cwd":cwd, "prompt":"Ask for the option",
            "config_override":{"min_free_disk_gb":0,"max_ram_percent":100,
                "steps":[{"key":"plan","kind":"plan","title":"Plan","enabled":true,"budget_secs":30,"skippable":true,
                    "delegate_to_ai":false,"multi_model":false,"description":""}]},
        }))
    };
    let outside = tempfile::tempdir().unwrap();
    assert_eq!(start(outside.path()).send().await.unwrap().status(), 403);

    let snapshot: FlowRunSnapshot = start(temp.path())
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let id = &snapshot.run.id;
    let question = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let msg = socket.next().await.unwrap().unwrap();
            let payload: Value = serde_json::from_str(msg.to_text().unwrap()).unwrap();
            if payload["kind"] == "question" && payload["run_id"] == id.as_str() {
                break payload["payload"]["id"].as_str().unwrap().to_owned();
            }
        }
    })
    .await
    .expect("question arrives over WS without polling");
    let stored: String =
        sqlx::query_scalar("SELECT status FROM thread_flow_questions WHERE id = ?")
            .bind(&question)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(stored, "open");
    let direct = |token: &str| {
        http.post(format!("{base}/thread-flows/{id}/directions"))
            .bearer_auth(token)
            .json(&json!({"message":"Check the local example first."}))
    };
    for denied in [&viewer_token, &agent_token] {
        assert_eq!(direct(denied).send().await.unwrap().status(), 403);
    }
    let guided: FlowRunSnapshot = direct(&bearer)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(guided.run.directions.len(), 1);
    assert_eq!(guided.run.directions[0].by, user.id);
    assert!(guided.questions[0].answer.is_none());
    http.post(format!(
        "{base}/thread-flows/{id}/questions/{question}/answer"
    ))
    .bearer_auth(&bearer)
    .json(&json!({"answer":"answer from HTTP"}))
    .send()
    .await
    .unwrap()
    .error_for_status()
    .unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let msg = socket.next().await.unwrap().unwrap();
            let payload: Value = serde_json::from_str(msg.to_text().unwrap()).unwrap();
            if payload["kind"] == "run"
                && payload["run_id"] == id.as_str()
                && payload["payload"]["status"] == "completed"
            {
                break;
            }
        }
    })
    .await
    .expect("answer immediately drives completion over WS");
    let end: FlowRunSnapshot = http
        .get(format!("{base}/thread-flows/{id}"))
        .bearer_auth(&bearer)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(end.run.status, RunStatus::Completed);
    assert_eq!(end.run.directions.len(), 1);
    assert_eq!(direct(&bearer).send().await.unwrap().status(), 409);
    assert_eq!(
        end.steps[0].output_summary.as_deref(),
        Some("received answer")
    );
    server.abort();
}

#[tokio::test]
async fn thread_flow_runtime_new_and_reuse_have_the_expected_native_threads() {
    use otto_agent_protocol::{scripted, AgentRuntime, RuntimeConfig, SessionManagerHost};
    use otto_flows::{types::StartThreadFlowReq, RuntimeFlowExecutor};

    let temp = tempfile::tempdir().unwrap();
    let pool = otto_state::open(&temp.path().join("flows.db"))
        .await
        .unwrap();
    let ctx = otto_server::ServerCtx::for_tests(&pool, temp.path()).await;
    let user = otto_state::UsersRepo::new(pool.clone())
        .create("runtime-flow", "unused", "Runtime", true)
        .await
        .unwrap();
    let ws = ctx
        .workspaces
        .create("Runtime flow", temp.path().to_str().unwrap(), &user.id)
        .await
        .unwrap();

    let host = SessionManagerHost {
        manager: ctx.manager.clone(),
        workspaces: ctx.workspaces.clone(),
        publish: Box::new(|_| {}),
        notices: otto_agent_protocol::attention::AttentionNotices::new(
            otto_state::NotificationsRepo::new(pool.clone()),
            Arc::new(|_| {}),
        ),
    };
    let runtime = AgentRuntime::new(
        otto_state::AgentRuntimeRepo::new(pool.clone()),
        Arc::new(host),
        scripted::drivers(),
        RuntimeConfig {
            attachments_dir: temp.path().join("attachments"),
            transport: Some(scripted::transport(vec![(
                "OTTO_FAKE_STATE_DIR".into(),
                temp.path()
                    .join("native-state")
                    .to_string_lossy()
                    .into_owned(),
            )])),
            ..RuntimeConfig::default()
        },
    );
    let svc = FlowsService::with_executor(
        pool.clone(),
        ctx.events.clone(),
        Arc::new(RuntimeFlowExecutor::new(
            runtime.clone(),
            ctx.manager.clone(),
            pool,
            ctx.events.clone(),
        )),
        temp.path().join("flow-worktrees"),
    );
    let roles: std::collections::HashMap<_, _> = [
        "planner",
        "plan_reviewer",
        "implementer",
        "task_reviewer",
        "lens_reviewer",
        "skeptic",
        "fixer",
        "summarizer",
    ]
    .into_iter()
    .map(|role| (role, json!({"provider":"claude"})))
    .collect();
    for mode in ["new", "reuse"] {
        // Said with each step: a thread that goes on is not sent the request again.
        let step = |key| {
            json!({"key":key,"title":key,"kind":"plan","enabled":true,
            "skippable":true,"delegate_to_ai":false,"multi_model":false,"budget_secs":20,
            "description":"OTTO_FAKE: reply {\"summary\":\"settled by runtime\"}"})
        };
        let mut events = ctx.events.subscribe();
        let run = svc.start(ws.id.clone(), user.id.clone(), StartThreadFlowReq {
            cwd: ws.root_path.clone(),
            preset_id: "/feat".into(),
            root_session_id: None, title: Some("Runtime flow".into()), skills: vec![],
            prompt: "Exercise the real runtime".into(),
            external_links: vec![], instructions: String::new(),
            config_override: Some(json!({
                "roles":roles,"session_mode":mode,"min_free_disk_gb":0,"max_ram_percent":100,
                "steps":[step("first"),step("second")],
            })),
            attachments: Vec::new(),
         branch: None, base: None, }).await.unwrap();
        let id = &run.run.id;
        let completed = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let otto_core::event::Event::ThreadFlowUpdated {
                    run_id,
                    kind,
                    payload,
                    ..
                } = events.recv().await.unwrap()
                else {
                    continue;
                };
                if run_id == *id && kind == "run" {
                    assert_ne!(payload["status"], "failed", "{payload}");
                    if payload["status"] == "completed" {
                        break;
                    }
                }
            }
        })
        .await;
        let snapshot = svc.snapshot(id).await.unwrap();
        assert!(
            completed.is_ok(),
            "{mode} timed out with {:?}, {:?}, {:?}",
            snapshot.run.status,
            snapshot.run.error_message,
            snapshot.agents
        );
        assert!(snapshot
            .steps
            .iter()
            .all(|s| s.output_summary.as_deref() == Some("settled by runtime")));
        let one = snapshot.agents[0].session_id.as_ref().unwrap();
        let two = snapshot.agents[1].session_id.as_ref().unwrap();
        assert_eq!(one == two, mode == "reuse");
        assert_eq!(
            runtime.turn_ordinal(two).await.unwrap(),
            if mode == "reuse" { 2 } else { 1 }
        );
        assert_eq!(
            runtime.get(two).await.unwrap().parent_id,
            run.run.root_session_id
        );
        assert!(!runtime.has_process(two).await.unwrap());
        assert!(!runtime
            .has_process(run.run.root_session_id.as_ref().unwrap())
            .await
            .unwrap());
    }
}
