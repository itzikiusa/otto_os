//! Exercise the real sampler, event bus, settings and GET/PUT handlers.
//! Supply session totals at the ClickHouse boundary only.
use super::{budget_launch::TOTALS, BudgetGate, UsageBudgetConfig};
use crate::auth::CurrentUser;
use crate::monitor::check_budgets;
use crate::routes::browser::tests::{mem_pool, seed_workspace, test_ctx};
use crate::routes::usage::{budgets, put_budgets};
use axum::{extract::State, Json};
use otto_core::{api::WorkspaceBudget, event::Event};
use otto_usage::{BudgetDedup, SessionTotals};

#[tokio::test]
async fn budget_handlers_retain_history_while_the_sampler_rearms_only_on_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let pool = mem_pool().await;
    seed_workspace(&pool, "harbor").await;
    let ctx = test_ctx(&pool, dir.path().to_owned()).await;
    let root = otto_state::UsersRepo::new(pool.clone())
        .create("budget-owner", "unused", "Owner", true)
        .await
        .unwrap();
    let config = UsageBudgetConfig {
        enforce: true,
        block_on_exceed: true,
        workspaces: vec![WorkspaceBudget {
            workspace_id: "harbor".into(),
            monthly_usd: 100.,
        }],
        ..Default::default()
    };
    BudgetGate::new(&ctx).save_config(&config).await.unwrap();
    let mut receiver = ctx.events.subscribe();
    // Each pass reloads the checkpoint as a fresh daemon would. A late $10
    // update must stay silent while the next real $11 crossing fires once.
    for (total, today, historical, signal) in [
        (95., 0., false, None),
        (105., 0., true, None),
        (105., 0., true, None),
        (90., 0., false, None),
        (101., 11., false, Some("exceeded")),
        (101., 11., false, None),
        (89., 0., false, Some("recovered")),
    ] {
        let readings = vec![
            SessionTotals {
                workspace_id: "harbor".into(),
                cost_usd: total,
                today_cost_usd: Some(today),
                ..Default::default()
            },
            SessionTotals {
                workspace_id: "other".into(),
                cost_usd: 1000.,
                today_cost_usd: None,
                ..Default::default()
            },
        ];
        TOTALS
            .scope(readings, async {
                let mut sampler = BudgetDedup::load(&pool).await.unwrap();
                check_budgets(&ctx, &mut sampler).await.unwrap();
                check_budgets(&ctx, &mut sampler).await.unwrap();
                let put = put_budgets(
                    State(ctx.clone()),
                    CurrentUser(root.clone()),
                    Json(config.clone()),
                )
                .await
                .unwrap();
                let get = budgets(State(ctx.clone()), CurrentUser(root.clone()))
                    .await
                    .unwrap();
                for Json(status) in [put, get] {
                    let wire = serde_json::to_value(status).unwrap();
                    assert_eq!(wire["rows"].as_array().unwrap().len(), 1);
                    let row = &wire["rows"][0];
                    assert_eq!(row["key"], "harbor");
                    assert_eq!(row["today_usd"], today);
                    assert_eq!(row["spent_usd"], total);
                    assert_eq!(row["exceeded"], total >= 100.);
                    assert_eq!(row["historical_crossing"], historical);
                }
            })
            .await;
        let mut directions = Vec::new();
        while let Ok(event) = receiver.try_recv() {
            if let Event::BudgetExceeded {
                workspace_id,
                direction,
                ..
            } = event
            {
                assert_eq!(workspace_id, "harbor");
                directions.push(direction);
            }
        }
        assert_eq!(directions, signal.into_iter().collect::<Vec<_>>());
    }
}
