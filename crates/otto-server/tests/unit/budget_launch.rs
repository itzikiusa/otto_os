//! The real boot adapters. Only the analytics read is supplied locally.
//! This workspace has spent $2 of $20. Its chosen provider has spent
//! $11 of $10 across two workspaces. No process should launch.
use super::*;
use crate::modules::review::review_threads;
use crate::routes::browser::tests::{mem_pool, seed_workspace, test_ctx};
use otto_agent_run::step::StepTurn;
use otto_core::agent_runtime::{CreateRuntimeSessionReq, RuntimeProvider};
use otto_core::api::{CreateSessionReq, ProviderBudget, TaskBudget};
use otto_core::cancel_signal::CancelSignal;
use otto_core::domain::SessionKind;
use serde_json::json;

tokio::task_local! {
    pub(super) static TOTALS: Vec<otto_usage::SessionTotals>;
}

fn turn(source: &str) -> StepTurn {
    StepTurn {
        user_id: "fixture".into(),
        workspace_id: "harbor".into(),
        provider: "codex".into(),
        model: Some("gpt-5".into()),
        effort: None,
        cwd: "/tmp".into(),
        title: "Budget test".into(),
        meta: json!({"source": source}),
        prompt: "hello".into(),
        images: vec![],
        files: vec![],
        continue_thread: None,
        handoff: None,
        access_mode: None,
        read_only: true,
        timeout: None,
        no_progress: None,
    }
}

#[tokio::test]
async fn provider_over_workspace_under_blocks_goals_manual_review_and_retry() {
    let row = |ws, cost| {
        serde_json::from_value(json!({
            "workspace_id": ws, "provider": "codex", "session_id": ws,
            "events": 1, "total_tokens": 1, "cost_usd": cost
        }))
        .unwrap()
    };
    TOTALS
        .scope(vec![row("harbor", 2.), row("other", 9.)], launch_matrix())
        .await;
}

async fn launch_matrix() {
    let tmp = tempfile::tempdir().unwrap();
    let pool = mem_pool().await;
    seed_workspace(&pool, "harbor").await;
    let ctx = test_ctx(&pool, tmp.path().to_owned()).await;
    let ws = ctx.workspaces.get(&"harbor".into()).await.unwrap();
    let gate = BudgetGate::new(&ctx);
    let mut cfg = UsageBudgetConfig {
        enforce: true,
        block_on_exceed: true,
        workspaces: vec![otto_core::api::WorkspaceBudget {
            workspace_id: ws.id.clone(),
            monthly_usd: 20.,
        }],
        providers: vec![ProviderBudget {
            provider: "codex".into(),
            monthly_usd: 10.,
        }],
        ..Default::default()
    };
    gate.save_config(&cfg).await.unwrap();
    let user = "fixture".to_string();
    let owner = otto_state::UsersRepo::new(pool.clone())
        .create("fixture", "unused", "Fixture", true)
        .await
        .unwrap();
    let spec = serde_json::from_value(json!({
        "title": "Test", "goal": "Write the report", "work": {"kind": "research"},
        "criteria": [], "worker": {"provider":"codex"}
    }))
    .unwrap();
    let goal = otto_workflows::goal::goal_workflow(&spec, None);
    let err = crate::goals::start_built(&ctx, &owner, &ws.id, goal, None)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("provider budget exceeded"),
        "{err}"
    );
    let pty = CreateSessionReq {
        kind: SessionKind::Agent,
        provider: Some("codex".into()),
        model: None,
        cwd: None,
        title: None,
        connection_id: None,
        meta: Some(json!({"workspace_id": "spoofed", "provider": "claude"})),
    };
    let spec = otto_pty::CommandSpec {
        program: "/nonexistent/budget-fixture".into(),
        args: vec![],
        cwd: None,
        env: vec![],
    };
    let err = ctx
        .manager
        .create(&ws, &user, pty, Some(spec))
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains(
            "provider budget exceeded: $11.00 spent of $10.00 cap over 30d (harbor · codex)"
        ),
        "{err}"
    );
    let req = CreateRuntimeSessionReq {
        provider: Some(RuntimeProvider::Codex),
        cwd: None,
        model: None,
        title: None,
        title_auto: false,
        meta: None,
        access_mode: None,
    };
    let err = ctx
        .agent_runtime
        .create(&user, &ws.id, req)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains(
            "provider budget exceeded: $11.00 spent of $10.00 cap over 30d (harbor · codex)"
        ),
        "{err}"
    );

    let mut review = otto_review::engine::default_review_config("claude");
    review.runner = Some("threads".into());
    let threads = review_threads(&ctx, Some(&review)).await.unwrap();
    for source in ["workflow", "review", "review", "review_summarizer"] {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let err = threads
            .runner
            .run(turn(source), tx, CancelSignal::new())
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains(
                "provider budget exceeded: $11.00 spent of $10.00 cap over 30d (harbor · codex)"
            ),
            "{err}"
        );
    }
    let check = spend_check(pool, ctx.usage.clone());
    check(&ws.id, "claude").await.unwrap();
    cfg.block_on_exceed = false;
    gate.save_config(&cfg).await.unwrap();
    check(&ws.id, "codex").await.unwrap();
}

#[tokio::test]
async fn flow_and_review_workers_share_reservations_by_run_before_launch() {
    let tmp = tempfile::tempdir().unwrap();
    let pool = mem_pool().await;
    seed_workspace(&pool, "harbor").await;
    let ctx = test_ctx(&pool, tmp.path().to_owned()).await;
    let cap = TaskBudget {
        cap_usd: 1.,
        reserve_usd: 1.,
    };
    BudgetGate::new(&ctx)
        .save_config(&UsageBudgetConfig {
            enforce: true,
            block_on_exceed: true,
            task: Some(cap),
            ..Default::default()
        })
        .await
        .unwrap();
    let mut review = otto_review::engine::default_review_config("claude");
    review.runner = Some("threads".into());
    let threads = review_threads(&ctx, Some(&review)).await.unwrap();
    for (source, id) in [("review", "goal-a"), ("thread_flow", "flow-b")] {
        let _held = otto_usage::task_budget::Reservation::acquire(
            &pool,
            cap,
            "harbor",
            id,
            Some("sonnet"),
            None,
        )
        .await
        .unwrap();
        let mut worker = turn(source);
        worker.meta["run_id"] = json!(id);
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let err = threads
            .runner
            .run(worker, tx, CancelSignal::new())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("Paid or reserved $1.00"), "{err}");
    }
}
