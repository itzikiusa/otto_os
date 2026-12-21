//! Exercise both start-deadline checks in the live run driver. The shared
//! fixture lock serializes tests that reserve the daemon's entire run gate.
use super::*;

async fn triggered(name: &str, input: &Value) -> Fx {
    let mut alternate = edge("start", "alternate");
    alternate.condition = Some(r#"run.input.trigger == "manual""#.into());
    let graph = WorkflowGraph {
        nodes: vec![
            node("start", "manual_trigger", json!({})),
            node("write", "log", json!({})),
            node("alternate", "log", json!({})),
        ],
        edges: vec![edge("start", "write"), alternate],
    };
    let fx = fixture(name, graph, true).await;
    sqlx::query("UPDATE workflow_runs SET input_json=? WHERE id=?")
        .bind(input.to_string())
        .bind(&fx.run_id)
        .execute(&fx.ctx.pool)
        .await
        .unwrap();
    fx
}

async fn drive_trigger(fx: &Fx, scope: RunScope, prior: Option<Vec<NodeRunState>>) -> WorkflowRun {
    let run = fx.repo.get_run(&fx.run_id).await.unwrap();
    spawn_run(
        fx.ctx.clone(),
        fx.ws.clone(),
        fx.wf.clone(),
        fx.run_id.clone(),
        run.input,
        scope,
        prior,
    );
    tokio::time::timeout(Duration::from_secs(10), fx.settled())
        .await
        .unwrap()
}

#[tokio::test]
async fn trigger_deadline_expires_behind_the_gate_and_before_step_one() {
    let _guard = RUN_GATE_FIXTURE.lock().await;
    for queued in [true, false] {
        let held = if queued {
            Some(
                otto_workflows::run_queue::run_gate()
                    .acquire_many(max_parallel_runs() as u32)
                    .await
                    .unwrap(),
            )
        } else {
            None
        };
        let input = if queued {
            json!({"trigger":"schedule", "trigger_deadline":chrono::Utc::now().timestamp()+2})
        } else {
            json!({"trigger":"event", "event_kind":"insight_ready", "trigger_deadline":1})
        };
        let fx = triggered("expired-trigger", &input).await;
        let run = drive_trigger(&fx, RunScope::default(), None).await;
        assert_eq!(run.status, RunStatus::Error);
        assert_eq!(run.error.as_deref(), Some(TRIGGER_EXPIRED));
        assert!(run.finished_at.is_some());
        assert!(run.nodes.is_empty());
        assert!(fx.repo.checkpoints(&fx.run_id).await.unwrap().is_empty());
        assert_eq!(
            fx.repo.fail_pending_run(&fx.run_id, "late").await.unwrap(),
            None
        );
        drop(held);
    }
}

#[tokio::test]
async fn trigger_deadline_spares_a_started_run_and_explicit_retry() {
    let _guard = RUN_GATE_FIXTURE.lock().await;
    let fx = triggered(
        "resumed-trigger",
        &json!({"trigger":"schedule", "trigger_deadline":1}),
    )
    .await;
    let mut prior = otto_workflows::run_state::RunState::new(&fx.wf.graph).states;
    prior[0].status = NodeStatus::Success;
    prior[0].output = Some(json!({"receipt":"already executed"}));
    fx.repo
        .update_run_progress(&fx.run_id, &prior)
        .await
        .unwrap();
    let resumed = drive_trigger(
        &fx,
        RunScope {
            continue_unfinished: true,
            ..Default::default()
        },
        Some(prior),
    )
    .await;
    assert_eq!(resumed.status, RunStatus::Success, "{:?}", resumed.error);
    assert_eq!(
        state(&resumed, "start").output.as_ref().unwrap()["receipt"],
        "already executed"
    );
    assert_eq!(state(&resumed, "write").status, NodeStatus::Success);
    assert_eq!(state(&resumed, "alternate").status, NodeStatus::Skipped);

    let scope = RunScope {
        start_node: Some("write".into()),
        ..Default::default()
    };
    fx.repo
        .prepare_retry(&fx.run_id, &["write".into()], true, &scope)
        .await
        .unwrap();
    let retried = drive_trigger(&fx, scope, Some(resumed.nodes)).await;
    assert_eq!(retried.status, RunStatus::Success, "{:?}", retried.error);
    assert_eq!(state(&retried, "write").status, NodeStatus::Success);
    assert_eq!(state(&retried, "alternate").status, NodeStatus::Skipped);
    assert_eq!(
        state(&retried, "start").output.as_ref().unwrap()["receipt"],
        "already executed"
    );
}
