//! Local flow recovery when a fresh event has invalidated the Usage page cache.
use super::*;

/// Read the selected profile only. The host resolves the profile under the
/// current user's permissions before calling this function. No CLI or network
/// refresh, login discovery, persistence or default login fallback.
pub async fn account_reset(account: ProviderAccount, data_dir: PathBuf) -> Option<DateTime<Utc>> {
    tokio::task::spawn_blocking(move || read(&account, &data_dir))
        .await
        .ok()?
}

fn read(account: &ProviderAccount, data_dir: &Path) -> Option<DateTime<Utc>> {
    otto_core::paths::safe_component(&account.id)?;
    let now = Utc::now();
    // Passing exactly one account and disabling machine logins avoids scanning
    // the other profiles, even when the user is an administrator.
    let rows = build_filtered(
        std::slice::from_ref(account),
        false,
        data_dir,
        &home_dir(),
        &RootsEnv::from_process(),
        &Default::default(),
        &Default::default(),
        &codex::readings(),
        now,
        None,
    );
    let row = rows.first()?;
    if row.status != LimitStatus::Ok || row.account_id.as_ref() != Some(&account.id) {
        return None;
    }
    let snapshot = LimitsResp {
        generated_at: now,
        stale_after_secs: STALE_AFTER_SECS,
        accounts: rows,
        save_pending: false,
    };
    reset_for(&snapshot, &account.provider, Some(&account.id), None).filter(|at| *at > Utc::now())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeDelta;
    use serde_json::json;

    fn profile(provider: &str, id: &str) -> ProviderAccount {
        ProviderAccount {
            id: id.into(),
            provider: provider.into(),
            label: "Work".into(),
            created_at: Utc::now(),
        }
    }

    #[tokio::test]
    async fn passive_claude_event_is_visible_without_opening_usage() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().to_owned();
        let now = Utc::now();
        let reset = (now + TimeDelta::minutes(5)).timestamp();
        let event = json!({"type":"rate_limit_event","rate_limit_info":{
            "status":"rejected","rateLimitType":"five_hour","utilization":1.0,"resetsAt":reset
        }});
        assert!(record_claude_rate_limit(
            Some(&base.join("provider-accounts/selected")),
            &event,
            now
        ));
        assert_eq!(
            account_reset(profile("claude", "other"), base.clone()).await,
            None
        );
        assert_eq!(
            account_reset(profile("codex", "selected"), base.clone()).await,
            None
        );
        assert_eq!(
            account_reset(profile("claude", "selected"), base).await,
            DateTime::from_timestamp(reset, 0)
        );
    }

    #[test]
    fn codex_recovery_ignores_stale_unknown_and_unexhausted_windows() {
        let temp = tempfile::tempdir().unwrap();
        let now = Utc::now();
        let reset = (now + TimeDelta::hours(4)).timestamp();
        for (id, used, ts) in [
            ("selected", 100, now),
            ("unspent", 40, now),
            ("old", 100, now - TimeDelta::seconds(STALE_AFTER_SECS + 5)),
        ] {
            let sessions = temp
                .path()
                .join("provider-accounts")
                .join(id)
                .join("sessions");
            let folder = sessions.join(ts.format("%Y/%m/%d").to_string());
            std::fs::create_dir_all(&folder).unwrap();
            let event = json!({"timestamp":ts.to_rfc3339(),"type":"event_msg","payload":{
                "type":"token_count","info":null,"rate_limits":{"limit_id":"codex",
                "primary":{"used_percent":used,"window_minutes":300,"resets_at":reset}}
            }});
            std::fs::write(folder.join("rollout-fixture.jsonl"), format!("{event}\n")).unwrap();
        }
        for id in ["unspent", "old", "absent", "../selected"] {
            assert_eq!(read(&profile("codex", id), temp.path()), None, "{id}");
        }
        assert_eq!(
            read(&profile("codex", "selected"), temp.path()),
            DateTime::from_timestamp(reset, 0)
        );
    }
}
