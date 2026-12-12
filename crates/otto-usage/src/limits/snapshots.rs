//! Retain one last good allowance per login across a failed probe or restart.
//! Only hydrate rows the caller can still see. A restored reading is always
//! historical, even if recent, and cannot make a previously reset window live.
use super::{AccountLimits, LimitCredits, LimitStatus, WindowLimit};
use chrono::{DateTime, SecondsFormat, Utc};
use otto_state::DbPool;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

#[derive(Serialize, Deserialize)]
struct Snapshot {
    // Distinguish changes to one Claude window while taken_at stays at
    // the oldest window. This timestamp is never shown as reading time.
    captured_at: String,
    windows: Vec<WindowLimit>,
    plan: Option<String>,
    credits: Option<LimitCredits>,
}

pub(super) async fn reconcile(
    pool: &DbPool,
    user: &str,
    codex: &Path,
    home: &Path,
    rows: &mut [AccountLimits],
    now: DateTime<Utc>,
) -> sqlx::Result<()> {
    let saved: HashMap<_, _> = sqlx::query_as::<_, (String, String, String, String)>(
        "SELECT login, home, taken_at, snapshot FROM usage_plan_snapshots WHERE user_id = ?",
    )
    .bind(user)
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(|(key, root, at, data)| (key, (root, at, data)))
    .collect();
    let mut writes = Vec::new();
    for row in rows {
        // Claude checks must be forgotten on opt-out. Never persist results
        // from the optional check or restore data over a running check.
        if row
            .check
            .as_ref()
            .is_some_and(|c| c.enabled || c.checking || c.checked_at.is_some())
        {
            continue;
        }
        let root = if row.account_id.is_some() {
            ""
        } else if row.provider == "codex" {
            codex.to_str().unwrap_or_default()
        } else {
            home.to_str().unwrap_or_default()
        };
        let previous = saved
            .get(&row.key)
            .filter(|(dir, _, _)| dir == root)
            .and_then(|(_, stamp, data)| stamp.parse::<DateTime<Utc>>().ok().map(|at| (at, data)));
        if let Some((at, data)) = previous {
            if row.taken_at == Some(at)
                && (row.provider != "claude"
                    || serde_json::from_str::<Snapshot>(data)
                        .is_ok_and(|saved| saved.windows == row.windows && saved.plan == row.plan))
            {
                continue;
            }
            if row.taken_at.is_none_or(|t| t < at) && at <= now {
                // A more recent refused turn has no percentage of its
                // own and must not be obscured by an older successful turn.
                if row.limit_reached.as_deref() == Some(super::LIMIT_HIT) {
                    continue;
                }
                if let Ok(snapshot) = serde_json::from_str::<Snapshot>(data) {
                    restore(row, snapshot, at, now);
                    continue;
                }
            }
        }
        let Some(at) = row.taken_at.filter(|t| *t <= now) else {
            continue;
        };
        if row.status == LimitStatus::Unknown
            || !row.windows.iter().any(|w| w.left_percent.is_some())
        {
            continue;
        }
        let snapshot = Snapshot {
            captured_at: now.to_rfc3339_opts(SecondsFormat::Nanos, true),
            windows: row.windows.clone(),
            plan: row.plan.clone(),
            credits: row.credits.clone(),
        };
        writes.push(serde_json::json!({
            "key": row.key, "account": row.account_id, "home": root,
            "at": at.to_rfc3339_opts(SecondsFormat::Nanos, true), "snapshot": snapshot
        }));
    }
    if !writes.is_empty() {
        // One statement, even with many accounts. Late concurrent responses
        // cannot replace a newer timestamp, even on a different client.
        sqlx::query(
            "INSERT INTO usage_plan_snapshots(user_id, login, account_id, home, taken_at, snapshot)
             SELECT ?, value ->> 'key', value ->> 'account', value ->> 'home',
                       value ->> 'at', value -> 'snapshot'
             FROM json_each(?) WHERE true
             ON CONFLICT(user_id, login) DO UPDATE SET home=excluded.home,
                 taken_at=excluded.taken_at, snapshot=excluded.snapshot
             WHERE excluded.home <> usage_plan_snapshots.home
                OR excluded.taken_at > usage_plan_snapshots.taken_at
                OR (excluded.taken_at = usage_plan_snapshots.taken_at AND
                    excluded.snapshot ->> 'captured_at' > usage_plan_snapshots.snapshot ->> 'captured_at')",
        )
        .bind(user)
        .bind(serde_json::Value::Array(writes).to_string())
        .execute(pool)
        .await?;
    }
    Ok(())
}

fn restore(row: &mut AccountLimits, snapshot: Snapshot, at: DateTime<Utc>, now: DateTime<Utc>) {
    row.status = LimitStatus::Stale;
    row.reason = Some("No newer reading. Showing the last saved allowance for this login.".into());
    row.taken_at = Some(at);
    row.windows = snapshot.windows;
    for w in &mut row.windows {
        if w.resets_at.is_some_and(|t| t <= now) {
            w.used_percent = None;
            w.left_percent = None;
            w.reset_since_snapshot = true;
        }
    }
    row.plan = snapshot.plan;
    row.credits = snapshot.credits;
    row.limit_reached = None;
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeDelta;

    #[tokio::test]
    async fn latest_saved_allowance_survives_restart_without_borrowing_another_login() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("state.db");
        let pool = otto_state::open(&db).await.unwrap();
        let now = Utc::now();
        for user in ["alice", "bob"] {
            sqlx::query("INSERT INTO users (id, username, password_hash, display_name, is_root, created_at) VALUES (?, ?, 'x', 'Test', 0, ?)")
                .bind(user).bind(user).bind(now.to_rfc3339()).execute(&pool).await.unwrap();
        }
        let cold = || {
            super::super::unknown_row(
                "codex:default".into(),
                "codex",
                None,
                "Default".into(),
                "default",
                "offline",
            )
        };
        let mut fresh = cold();
        fresh.status = LimitStatus::Ok;
        fresh.taken_at = Some(now);
        fresh.windows = vec![WindowLimit {
            id: "primary".into(),
            name: "5-hour".into(),
            window_minutes: Some(300),
            used_percent: Some(70.),
            left_percent: Some(30.),
            resets_at: Some(now + TimeDelta::hours(1)),
            reset_since_snapshot: false,
            active: true,
            severity: None,
        }];
        let home = dir.path();
        reconcile(&pool, "alice", home, home, &mut [fresh.clone()], now)
            .await
            .unwrap();
        drop(pool);
        let pool = otto_state::open(&db).await.unwrap();
        let mut old = fresh.clone();
        old.taken_at = Some(now - TimeDelta::hours(2));
        old.windows[0].left_percent = Some(90.);
        let mut rows = [old];
        reconcile(&pool, "alice", home, home, &mut rows, now)
            .await
            .unwrap();
        assert_eq!(rows[0].windows[0].left_percent, Some(30.));
        assert_eq!(rows[0].status, LimitStatus::Stale);
        assert_eq!(rows[0].taken_at, Some(now));
        for (user, root) in [("bob", home), ("alice", Path::new("other"))] {
            let mut empty = [cold()];
            reconcile(&pool, user, root, home, &mut empty, now)
                .await
                .unwrap();
            assert!(empty[0].windows.is_empty());
        }
        let mut empty = [cold()];
        reconcile(
            &pool,
            "alice",
            home,
            home,
            &mut empty,
            now + TimeDelta::hours(2),
        )
        .await
        .unwrap();
        assert!(empty[0].windows[0].reset_since_snapshot);
        assert_eq!(empty[0].windows[0].left_percent, None);

        // Claude's taken_at stays put when only one of two windows updates.
        let mut passive = fresh;
        passive.provider = "claude".into();
        passive.key = "claude:default".into();
        let mut weekly = passive.windows[0].clone();
        weekly.id = "weekly".into();
        passive.windows.push(weekly);
        reconcile(
            &pool,
            "alice",
            home,
            home,
            std::slice::from_mut(&mut passive),
            now,
        )
        .await
        .unwrap();
        passive.windows[1].left_percent = Some(17.);
        passive.windows[1].used_percent = Some(83.);
        reconcile(
            &pool,
            "alice",
            home,
            home,
            std::slice::from_mut(&mut passive),
            now + TimeDelta::seconds(1),
        )
        .await
        .unwrap();
        passive.windows.clear();
        passive.taken_at = None;
        reconcile(
            &pool,
            "alice",
            home,
            home,
            std::slice::from_mut(&mut passive),
            now + TimeDelta::seconds(2),
        )
        .await
        .unwrap();
        assert_eq!(passive.windows[1].left_percent, Some(17.));
        assert_eq!(passive.status, LimitStatus::Stale);

        // An optional Claude check can neither persist its data nor expose it
        // after the owner opts out. Only earlier passive data survives.
        let mut checked = passive.clone();
        checked.status = LimitStatus::Ok;
        checked.taken_at = Some(now + TimeDelta::seconds(3));
        checked.windows[1].left_percent = Some(2.);
        checked.plan = Some("private-plan".into());
        checked.check = Some(super::super::ClaudeCheck {
            enabled: true,
            checking: false,
            checked_at: checked.taken_at,
            error: None,
        });
        reconcile(
            &pool,
            "alice",
            home,
            home,
            &mut [checked],
            now + TimeDelta::seconds(4),
        )
        .await
        .unwrap();
        let stored: String = sqlx::query_scalar(
            "SELECT snapshot FROM usage_plan_snapshots WHERE user_id='alice' AND login='claude:default'"
        ).fetch_one(&pool).await.unwrap();
        let saved: Snapshot = serde_json::from_str(&stored).unwrap();
        assert_eq!(saved.windows[1].left_percent, Some(17.));
        assert_eq!(saved.plan, None);
    }
}
