use super::*;
use otto_core::api::UnattendedBudget as Config;
use otto_state::SettingsRepo;
use otto_usage::unattended::KEY;

fn plan() -> Config {
    Config {
        login: "codex:account:fixture".into(),
        window: "primary".into(),
        reserve_percent: 40,
        interval_minutes: 30,
        timezone: "Asia/Jerusalem".into(),
        stop_at: "2026-12-15T02:00".into(),
        renew_until: Some("2026-12-15T04:00".into()),
    }
}

#[tokio::test]
async fn opt_in_is_persistent_and_a_deleted_owner_or_invalid_policy_fails_closed() {
    use crate::routes::browser::tests::{mem_pool, seed_workspace, test_ctx};
    let tmp = tempfile::TempDir::new().unwrap();
    let pool = mem_pool().await;
    seed_workspace(&pool, "budget-ws").await;
    let ctx = test_ctx(&pool, tmp.path().to_path_buf()).await;
    let repo = SettingsRepo::new(pool.clone());
    assert!(admit(&ctx).await.is_ok());
    repo.put(
        KEY,
        &serde_json::json!({"owner":"no-such-user", "config":plan()}),
    )
    .await
    .unwrap();
    let second = test_ctx(&pool, tmp.path().to_path_buf()).await;
    assert!(
        super::super::check_budget(&second, "budget-ws", "")
            .await
            .blocked
    );
    assert!(otto_automation::AutomationCtx::admit_unattended(&second)
        .await
        .is_err());
    repo.put(KEY, &serde_json::json!({"invalid":true}))
        .await
        .unwrap();
    assert!(admit(&ctx).await.is_err());
    assert!(serde_json::from_str::<UnattendedUpdate>("{}").is_err());
    repo.delete(KEY).await.unwrap();
    assert!(admit(&second).await.is_ok());
}
