//! Match a flow's selected login against Usage's owner-scoped reset times.
use std::path::{Path, PathBuf};
use std::sync::Arc;

use otto_core::{domain::User, provider_accounts::ProviderAccount};
use otto_sessions::SessionManager;
use otto_state::{provider_accounts::ProviderAccountsRepo, DbPool, UsersRepo};
use otto_usage::limits;
use serde_json::Value;

pub(super) fn lookup(
    pool: DbPool,
    manager: Arc<SessionManager>,
    data_dir: PathBuf,
) -> otto_flows::UsageResetsLookup {
    Arc::new(move |provider, meta| {
        let (pool, manager, data_dir) = (pool.clone(), manager.clone(), data_dir.clone());
        Box::pin(async move {
            let revision = manager.providers().revision();
            let family = manager.cli_family(provider.trim());
            let (user, profile) = login(&pool, &family, &meta).await?;
            // A passive event invalidates the page cache. Read only the
            // selected profile if there is no fresh row. Never refresh every
            // login or consult a machine default for a named profile.
            let mut snapshot = limits::cached_response(&user.id, user.is_root, &data_dir, revision);
            let account = profile.as_ref().map(|p| p.id.as_str());
            if let Some(rows) = &mut snapshot {
                rows.accounts.retain(|row| {
                    row.provider == family
                        && row.account_id.as_deref() == account
                        && row.status == limits::LimitStatus::Ok
                });
            }
            let Some(snapshot) = snapshot.filter(|s| !s.accounts.is_empty()) else {
                return limits::recovery::account_reset(profile?, data_dir).await;
            };
            let claude_dir = if use_claude_dir(&family, account) {
                // Alias / wrapper discovery can read files. Usage keys abbreviate
                // the home prefix, e.g. "claude:~/.claude-work".
                tokio::task::spawn_blocking(move || {
                    let home = otto_transcript::roots::home_dir();
                    config_key(
                        &home,
                        manager.claude_config_dir_for(provider.trim()),
                        std::env::var("CLAUDE_CONFIG_DIR").ok().as_deref(),
                    )
                })
                .await
                .ok()?
            } else {
                None
            };
            limits::reset_for(&snapshot, &family, account, claude_dir.as_deref())
                .filter(|reset| *reset > chrono::Utc::now())
        })
    })
}

/// Re-read permissions at the time of the limit, including after a restart.
/// A missing or foreign profile must never fall back to a machine login.
async fn login(
    pool: &DbPool,
    family: &str,
    meta: &Value,
) -> Option<(User, Option<ProviderAccount>)> {
    let id = meta.get("user_id")?.as_str()?.to_owned();
    let user = UsersRepo::new(pool.clone()).get(&id).await.ok()?;
    if user.disabled {
        return None;
    }
    match meta.get("account_id") {
        None if user.is_root => Some((user, None)),
        None => None,
        Some(value) => {
            let account = ProviderAccountsRepo::new(pool.clone())
                .get(&id, &value.as_str()?.to_owned())
                .await
                .ok()?;
            (account.provider == family).then_some((user, Some(account)))
        }
    }
}

// reset_for treats a directory as a Claude key even if the requested
// provider is Codex. Named accounts always have their own login key.
fn use_claude_dir(family: &str, account: Option<&str>) -> bool {
    family == "claude" && account.is_none()
}

fn config_key(home: &Path, configured: Option<PathBuf>, inherited: Option<&str>) -> Option<String> {
    let dir = configured
        .or_else(|| otto_transcript::claude_config::expand_home_path(inherited?, home))?;
    Some(match dir.strip_prefix(home) {
        Ok(relative) => format!("~/{}", relative.display()),
        Err(_) => dir.display().to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, TimeDelta, Utc};
    use limits::{AccountLimits, LimitStatus, LimitsResp, WindowLimit};
    use serde_json::json;

    #[test]
    fn provider_directory_overrides_inherited_login_and_uses_usage_keys() {
        assert!(!use_claude_dir("codex", None));
        assert!(!use_claude_dir("claude", Some("selected")));
        assert!(use_claude_dir("claude", None));
        let home = Path::new("/fixture");
        assert_eq!(
            config_key(
                home,
                Some(home.join(".claude-work")),
                Some("~/.claude-personal")
            )
            .as_deref(),
            Some("~/.claude-work")
        );
        assert_eq!(
            config_key(home, None, Some("$HOME/.claude-work")).as_deref(),
            Some("~/.claude-work")
        );
        assert_eq!(config_key(home, None, Some("  ")), None);
        assert_eq!(
            config_key(home, None, Some("/other/home")).as_deref(),
            Some("/other/home")
        );
    }

    #[tokio::test]
    async fn only_an_enabled_owner_can_select_the_named_provider_login() {
        let tmp = tempfile::tempdir().unwrap();
        let pool = otto_state::open(&tmp.path().join("state.db"))
            .await
            .unwrap();
        let users = UsersRepo::new(pool.clone());
        let root = users.create("owner", "x", "Owner", true).await.unwrap();
        let member = users.create("member", "x", "Member", false).await.unwrap();
        let account = ProviderAccountsRepo::new(pool.clone())
            .create(&member.id, "codex", "Work")
            .await
            .unwrap();
        let selected = json!({"user_id": member.id, "account_id": account.id});
        let (_, id) = login(&pool, "codex", &selected).await.unwrap();
        assert_eq!(id.as_ref().map(|a| &a.id), Some(&account.id));
        assert!(login(&pool, "claude", &selected).await.is_none());
        for meta in [
            json!({}),
            json!({"user_id": "missing"}),
            json!({"user_id": member.id, "is_root": true}),
            json!({"user_id": root.id, "account_id": account.id}),
            json!({"user_id": root.id, "account_id": null}),
        ] {
            assert!(login(&pool, "codex", &meta).await.is_none());
        }
        let (_, id) = login(&pool, "codex", &json!({"user_id": root.id}))
            .await
            .unwrap();
        assert!(id.is_none());
        users
            .update(&member.id, None, None, Some(true))
            .await
            .unwrap();
        assert!(login(&pool, "codex", &selected).await.is_none());
    }

    fn exhausted(provider: &str, id: &str, reset: DateTime<Utc>) -> AccountLimits {
        AccountLimits {
            key: format!("{provider}:account:{id}"),
            provider: provider.into(),
            account_id: Some(id.into()),
            label: id.into(),
            source: "account".into(),
            status: LimitStatus::Ok,
            reason: None,
            plan: None,
            taken_at: Some(Utc::now()),
            windows: vec![WindowLimit {
                id: "primary".into(),
                name: "5-hour".into(),
                window_minutes: Some(300),
                used_percent: Some(100.0),
                left_percent: Some(0.0),
                resets_at: Some(reset),
                reset_since_snapshot: false,
                active: true,
                observed_at: None,
                severity: None,
                pace: None,
            }],
            credits: None,
            limit_reached: None,
            check: None,
        }
    }

    #[tokio::test]
    async fn recovery_uses_only_the_selected_cached_login_and_holds_on_a_miss() {
        let dir = tempfile::tempdir().unwrap();
        let pool = crate::test_support::mem_pool().await;
        let user = UsersRepo::new(pool.clone())
            .create("root", "x", "Owner", true)
            .await
            .unwrap();
        let accounts = ProviderAccountsRepo::new(pool.clone());
        let codex = accounts.create(&user.id, "codex", "Work").await.unwrap();
        let other = accounts.create(&user.id, "claude", "Other").await.unwrap();
        let chosen = accounts.create(&user.id, "claude", "Work").await.unwrap();
        let missing = accounts
            .create(&user.id, "claude", "Missing")
            .await
            .unwrap();
        let manager = Arc::new(SessionManager::new(
            otto_state::SessionsRepo::new(pool.clone()),
            tokio::sync::broadcast::channel(8).0,
            otto_sessions::ProviderRegistry::new(None),
        ));
        let resets = lookup(pool.clone(), manager.clone(), dir.path().into());
        let meta = |id: &str| json!({"user_id": user.id, "account_id": id});
        assert_eq!(resets("claude".into(), meta(&chosen.id)).await, None);

        let now = Utc::now();
        let at = now + TimeDelta::minutes(3);
        let snapshot = LimitsResp {
            accounts: vec![
                exhausted("codex", &codex.id, now + TimeDelta::minutes(8)),
                exhausted("claude", &other.id, now + TimeDelta::minutes(6)),
                exhausted("claude", &chosen.id, at),
            ],
            generated_at: now,
            stale_after_secs: limits::STALE_AFTER_SECS,
            save_pending: false,
        };
        limits::store_cached_response(
            &user.id,
            user.is_root,
            dir.path(),
            manager.providers().revision(),
            limits::write_generation(),
            &snapshot,
        );
        assert_eq!(resets("claude".into(), meta(&chosen.id)).await, Some(at));
        assert_eq!(resets("claude".into(), meta(&missing.id)).await, None);
        assert_eq!(resets("claude".into(), meta(&codex.id)).await, None);
        let fresh = (now + TimeDelta::minutes(7)).timestamp();
        let event = json!({"type":"rate_limit_event","rate_limit_info":{
            "status":"rejected","rateLimitType":"five_hour","utilization":1.0,"resetsAt":fresh
        }});
        let chosen_home = dir.path().join("provider-accounts").join(&chosen.id);
        assert!(limits::record_claude_rate_limit(
            Some(&chosen_home),
            &event,
            now
        ));
        assert_eq!(
            resets("claude".into(), meta(&chosen.id)).await,
            DateTime::from_timestamp(fresh, 0)
        );
        assert_eq!(resets("claude".into(), meta(&other.id)).await, None);
        let different_data_dir = lookup(pool, manager, dir.path().join("other"));
        assert_eq!(
            different_data_dir("claude".into(), meta(&chosen.id)).await,
            None
        );
    }
}
