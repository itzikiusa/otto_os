//! Reaching a running step from the run page, over HTTP on the REAL thread
//! runner (the in-memory scripted agents of `wf_restart::Rig`): a live
//! steer into the step's running turn (recorded on the step, `can_steer`
//! on the overview, 409 once it settled, refused outside the workspace),
//! and a step's question answered by its attention id (a repeat is
//! recognised by `request_id`, a different answer is 409).

use std::time::{Duration, Instant};

use otto_core::workflows::{NodeStatus, RunStatus, WorkflowGraph, WorkflowRun};
use otto_core::Id;
use otto_rbac::AuthRepo;
use otto_server::ServerCtx;
use otto_state::WorkflowsRepo;
use serde_json::{json, Value};

use crate::wf_restart::{create, node, settled, Rig};

struct Http {
    base: String,
    http: reqwest::Client,
    root: String,
    stranger: String,
}

async fn serve(ctx: &ServerCtx) -> Http {
    let now = "2026-01-01T00:00:00Z";
    sqlx::query("INSERT INTO users (id, username, password_hash, display_name, is_root, created_at) VALUES ('eve', 'eve', 'x', 'Eve', 0, ?)")
        .bind(now).execute(&ctx.pool).await.unwrap();
    let auth = AuthRepo::new(ctx.pool.clone());
    let root = auth
        .issue_api_token(&"root".to_string(), Some("ui"))
        .await
        .unwrap()
        .0;
    let stranger = auth
        .issue_api_token(&"eve".to_string(), Some("ui"))
        .await
        .unwrap()
        .0;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let mut c = ctx.clone();
    c.base_url = base.clone();
    let (api, extras) = otto_server::modules::module_routers(&c);
    let app = otto_server::build_router(c, api, extras);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Http {
        base,
        http: reqwest::Client::new(),
        root,
        stranger,
    }
}

impl Http {
    async fn post(&self, token: &str, path: &str, body: Value) -> (u16, Value) {
        let resp = self
            .http
            .post(format!("{}/api/v1{path}", self.base))
            .json(&body)
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        (
            status,
            serde_json::from_str(&text).unwrap_or(Value::String(text)),
        )
    }
}

fn agent(id: &str, verbs: &[&str]) -> Value {
    let script: Vec<String> = verbs.iter().map(|v| format!("OTTO_FAKE: {v}")).collect();
    let prompt = format!("Step {id}.\n{}", script.join("\n"));
    json!({"id": id, "kind": "agent_prompt", "name": format!("Step {id}"),
           "params": {"provider": "claude", "prompt": prompt}})
}

fn graph(step: Value) -> WorkflowGraph {
    let edge =
        |from: &str, to: &str| json!({"id": format!("{from}-{to}"), "source": from, "target": to});
    serde_json::from_value(json!({
        "nodes": [{"id": "n1", "kind": "manual_trigger", "name": "Start"}, step],
        "edges": [edge("n1", "a")],
    }))
    .unwrap()
}

async fn start(ctx: &ServerCtx, g: &WorkflowGraph) -> Id {
    let (wf, run_id) = create(ctx, g).await;
    let ws = ctx.workspaces.get(&"ws-restart".into()).await.unwrap();
    tokio::spawn(otto_server::workflow_engine::run_workflow(
        ctx.clone(),
        ws,
        wf,
        run_id.clone(),
        json!({}),
        Default::default(),
        None,
    ));
    run_id
}

async fn until(
    ctx: &ServerCtx,
    run_id: &Id,
    what: &str,
    ok: impl Fn(&WorkflowRun) -> bool,
) -> WorkflowRun {
    let repo = WorkflowsRepo::new(ctx.pool.clone());
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let run = repo.get_run(run_id).await.unwrap();
        if ok(&run) {
            return run;
        }
        assert!(Instant::now() < deadline, "{what}: {:#?}", run.nodes);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_running_step_takes_a_live_steer_and_records_it() {
    let rig = Rig::new().await;
    let ctx = rig.life(None).await;
    let http = serve(&ctx).await;
    let g = graph(agent(
        "a",
        &["sleep 2500", "write $HANDOFF done", "reply done"],
    ));
    let run_id = start(&ctx, &g).await;
    let path = format!("/workflow-runs/{run_id}/nodes/a/steer");
    let run = until(&ctx, &run_id, "a never became steerable", |r| {
        r.overview
            .as_ref()
            .is_some_and(|o| o.can_steer.iter().any(|n| n == "a"))
    })
    .await;
    assert_eq!(node(&run, "a").status, NodeStatus::Running);
    // Another workspace's person is refused; an empty message is invalid.
    let (s, _) = http
        .post(&http.stranger, &path, json!({"message": "hi"}))
        .await;
    assert!(s == 403 || s == 404, "stranger: {s}");
    let (s, _) = http.post(&http.root, &path, json!({"message": "  "})).await;
    assert_eq!(s, 400);
    // A step that is not running is 409.
    let (s, _) = http
        .post(
            &http.root,
            &format!("/workflow-runs/{run_id}/nodes/n1/steer"),
            json!({"message": "x"}),
        )
        .await;
    assert_eq!(s, 409);
    // Into the running turn (the fake sleeps; it answers a steer mid-turn).
    let (s, body) = http
        .post(&http.root, &path, json!({"message": "focus on auth"}))
        .await;
    assert_eq!(s, 200, "{body}");
    let delivered = body["delivered"].as_str().unwrap().to_string();
    assert!(delivered == "now" || delivered == "queued", "{body}");
    let run = settled(&ctx, &run_id, false).await;
    assert_eq!(run.status, RunStatus::Success, "{:#?}", run.nodes);
    let log = &node(&run, "a").human_log;
    let e = log
        .iter()
        .find(|e| e.kind == "steer")
        .expect("the steer is on the step");
    assert_eq!(e.text, "focus on auth");
    assert_eq!(e.by, "Root");
    assert_eq!(e.delivered.as_deref(), Some(delivered.as_str()));
    assert!(run.overview.as_ref().is_none_or(|o| o.can_steer.is_empty()));
    // Settled: 409.
    let (s, _) = http
        .post(&http.root, &path, json!({"message": "late"}))
        .await;
    assert_eq!(s, 409);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_question_is_answered_by_attention_id_once() {
    let rig = Rig::new().await;
    let ctx = rig.life(None).await;
    let http = serve(&ctx).await;
    let g = graph(agent(
        "a",
        &["ask Which branch?", "write $HANDOFF asked", "reply asked"],
    ));
    let run_id = start(&ctx, &g).await;
    let run = until(&ctx, &run_id, "a never asked", |r| {
        r.nodes.iter().any(|n| {
            n.node_id == "a" && n.attention.as_ref().is_some_and(|a| a.request_id.is_some())
        })
    })
    .await;
    let att = node(&run, "a").attention.clone().unwrap();
    let rid = att.request_id.unwrap();
    let path = format!("/workflow-runs/{run_id}/attention/{rid}/answer");
    let (s, _) = http
        .post(&http.stranger, &path, json!({"answer": "main"}))
        .await;
    assert!(s == 403 || s == 404, "stranger: {s}");
    let unknown = format!("/workflow-runs/{run_id}/attention/nope/answer");
    assert_eq!(
        http.post(&http.root, &unknown, json!({"answer": "main"}))
            .await
            .0,
        404
    );
    let (s, body) = http
        .post(&http.root, &path, json!({"answer": "main"}))
        .await;
    assert_eq!(s, 200, "{body}");
    assert_eq!(body["already"], false);
    // A repeat is recognised; another answer is a conflict.
    let (s, body) = http
        .post(&http.root, &path, json!({"answer": "main"}))
        .await;
    assert_eq!((s, body["already"].clone()), (200, json!(true)), "{body}");
    assert_eq!(
        http.post(&http.root, &path, json!({"answer": "dev"}))
            .await
            .0,
        409
    );
    let run = settled(&ctx, &run_id, false).await;
    assert_eq!(run.status, RunStatus::Success, "{:#?}", run.nodes);
    let e = node(&run, "a")
        .human_log
        .iter()
        .find(|e| e.kind == "answer")
        .cloned()
        .expect("the answer is on the step");
    assert_eq!(e.request_id.as_deref(), Some(rid.as_str()));
    assert!(e.text.ends_with("main"), "{}", e.text);
    // After the step settled, the record still recognises the repeat.
    let (s, body) = http
        .post(&http.root, &path, json!({"answer": "main"}))
        .await;
    assert_eq!((s, body["already"].clone()), (200, json!(true)), "{body}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn typical_times_are_medians_of_recent_successful_runs() {
    let rig = Rig::new().await;
    let ctx = rig.life(None).await;
    let (wf, _) = create(&ctx, &graph(agent("a", &["reply x"]))).await;
    let repo = WorkflowsRepo::new(ctx.pool.clone());
    let t0 = chrono::Utc::now() - chrono::Duration::hours(1);
    for (i, (run_s, a_ms, status)) in [
        (60, 1000, "success"),
        (120, 3000, "success"),
        (90, 2000, "success"),
        (999, 9000, "error"),
    ]
    .into_iter()
    .enumerate()
    {
        let run = repo
            .create_run(&wf.id, &"ws-restart".into(), &json!({}), None)
            .await
            .unwrap();
        let start = t0 + chrono::Duration::minutes(i as i64 * 5);
        let nodes = json!([{"node_id": "a", "status": "success", "duration_ms": a_ms}]);
        sqlx::query("UPDATE workflow_runs SET status = ?, started_at = ?, finished_at = ?, nodes_json = ? WHERE id = ?")
            .bind(status)
            .bind(start.to_rfc3339())
            .bind((start + chrono::Duration::seconds(run_s)).to_rfc3339())
            .bind(nodes.to_string())
            .bind(&run.id)
            .execute(&ctx.pool)
            .await
            .unwrap();
    }
    let t = otto_state::workflow_typical::typical(&ctx.pool, &wf.id, 20)
        .await
        .unwrap();
    assert_eq!(t.run_ms, Some(90_000));
    assert_eq!(t.steps.get("a"), Some(&2000));
    let mut ov = otto_core::workflows::RunOverview::default();
    otto_workflows::reach::fill_typical(&ctx.pool, &wf.id, &mut ov).await;
    assert_eq!(
        (ov.typical_ms, ov.steps_typical_ms.get("a")),
        (Some(90_000), Some(&2000))
    );
}
