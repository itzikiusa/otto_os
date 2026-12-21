//! Late re-attribution of previously-`external` usage rows in ClickHouse.
//!
//! When an Otto session's `provider_session_id` (or a child/nested agent link
//! in `session_usage_links`) is discovered after the usage tailer already
//! emitted earlier turns under `workspace_id = 'external'`, this module updates
//! those `external` rows to the resolved Otto `workspace_id` and marks the
//! affected `event_date`s dirty so `usage_rollup_daily` refreshes cleanly.
//!
//! `workspace_id` is NOT part of the `ORDER BY` key of `usage_events` or
//! `usage_events_durable`, so ClickHouse `ALTER TABLE ... UPDATE` applies
//! cleanly without rebuilding the sort key.

use std::sync::atomic::Ordering;

use super::{ch_string, is_valid_ymd, mark_dates_dirty, UsageEngine};
use crate::UsageEvent;

/// Keep event_id, session_id, day, amounts and provenance immutable. Never
/// copy the whole UsageEvent (a relink has no cost or counter information).
fn identity_columns(target: &UsageEvent) -> impl Iterator<Item = (&'static str, &str)> {
    [
        ("workspace_id", target.workspace_id.as_str()),
        ("repo_id", target.repo_id.as_str()),
        ("branch", target.branch.as_str()),
        ("pr_number", target.pr_number.as_str()),
        ("story_id", target.story_id.as_str()),
        ("swarm_task_id", target.swarm_task_id.as_str()),
        ("workflow_id", target.workflow_id.as_str()),
        ("channel", target.channel.as_str()),
        ("review_id", target.review_id.as_str()),
        ("origin", target.origin.as_str()),
        ("account_id", target.account_id.as_str()),
    ]
    .into_iter()
    .filter(|(_, value)| !value.is_empty())
}

impl UsageEngine {
    /// If ClickHouse currently holds any `workspace_id = 'external'` rows for
    /// `raw_session_id`, re-attribute them to `workspace_id` across both
    /// `usage_events` and `usage_events_durable`, mark the affected dates dirty
    /// in `usage_rollup_daily`, and bump `usage_gen` so cached summaries refresh.
    ///
    /// Returns `None` when ClickHouse is disabled or parked (caller should retry
    /// later rather than permanently caching the session as checked), or
    /// `Some(updated_days)` once checked.
    pub(crate) async fn reattribute_external_workspace(
        &self,
        raw_session_id: &str,
        target: &UsageEvent,
    ) -> Option<usize> {
        let workspace_id = target.workspace_id.as_str();
        if raw_session_id.is_empty()
            || workspace_id.is_empty()
            || workspace_id == crate::EXTERNAL_WORKSPACE
        {
            return Some(0);
        }
        // Serialize with dispatch so no old payload can land after the
        // mutation. The journal still accepts links during storage outages.
        let delivery = self.ingestion_delivery.lock().await;
        if let Some(journal) = self.ingestion.get() {
            let patch: serde_json::Map<_, _> = identity_columns(target)
                .map(|(k, v)| (k.to_owned(), serde_json::Value::from(v)))
                .collect();
            if let Err(e) = journal
                .relink(
                    raw_session_id,
                    &target.provider,
                    &target.account_id,
                    &serde_json::Value::Object(patch),
                )
                .await
            {
                tracing::warn!("usage relink journal unavailable: {e}");
                return None;
            }
        }
        drop(delivery);
        let ch = self.ch()?;
        // Avoid waking a parked ClickHouse server for speculative checks; if it
        // is already running, re-attribute right away.
        if ch.is_parked() {
            return None;
        }
        let sid_esc = ch_string(raw_session_id);
        let updates = identity_columns(target)
            .map(|(key, value)| format!("{key} = '{}'", ch_string(value)))
            .collect::<Vec<_>>()
            .join(", ");
        let provider = ch_string(&target.provider);
        let account = ch_string(&target.account_id);
        let ext_esc = ch_string(crate::EXTERNAL_WORKSPACE);
        let predicate = format!("workspace_id = '{ext_esc}' AND session_id = '{sid_esc}' AND provider = '{provider}' AND account_id IN ('', '{account}')");
        // Query raw tables directly without `usage_accounted` (`FINAL` + `SELECT *`),
        // reading only the `event_date` column.
        let check_sql = format!(
            "SELECT DISTINCT toString(event_date) AS d FROM (\
             SELECT event_date FROM usage_events WHERE {predicate} \
             UNION ALL \
             SELECT event_date FROM usage_events_durable WHERE {predicate}\
             )"
        );
        let rows = match ch.query_rows_background(&check_sql, false).await {
            Ok(Some(rows)) => rows,
            Ok(None) => return None,
            Err(_) => return None,
        };
        let dates: Vec<String> = rows
            .iter()
            .filter_map(|r| r.get("d").and_then(|v| v.as_str()).map(str::to_string))
            .filter(|d| is_valid_ymd(d))
            .collect();
        if dates.is_empty() {
            return Some(0);
        }
        let updated_days = dates.len();
        let upd_legacy = format!(
            "ALTER TABLE usage_events UPDATE {updates} \
             WHERE {predicate} \
             SETTINGS mutations_sync = 1"
        );
        let upd_durable = format!(
            "ALTER TABLE usage_events_durable UPDATE {updates} \
             WHERE {predicate} \
             SETTINGS mutations_sync = 1"
        );
        if !run_reattribute_updates(
            raw_session_id,
            workspace_id,
            ch.exec(&upd_legacy),
            ch.exec(&upd_durable),
        )
        .await
        {
            return None;
        }
        mark_dates_dirty(&self.dirty_rollup_dates, dates);
        self.usage_gen.fetch_add(1, Ordering::AcqRel);
        self.totals_cache.lock().await.clear();
        if let Ok(mut sc) = self.summary_cache.lock() {
            sc.clear();
        }
        Some(updated_days)
    }
}

/// Execute both ClickHouse `ALTER TABLE ... UPDATE` mutations and return `false`
/// if either fails so the caller leaves the session uncached and retries later.
async fn run_reattribute_updates<F1, F2, E>(
    raw_session_id: &str,
    workspace_id: &str,
    legacy: F1,
    durable: F2,
) -> bool
where
    F1: std::future::Future<Output = std::result::Result<(), E>>,
    F2: std::future::Future<Output = std::result::Result<(), E>>,
    E: std::fmt::Display,
{
    if let Err(e) = legacy.await {
        tracing::warn!(
            session_id = raw_session_id,
            workspace_id,
            "usage reattribute: usage_events update failed (will retry): {e}"
        );
        return false;
    }
    if let Err(e) = durable.await {
        tracing::warn!(
            session_id = raw_session_id,
            workspace_id,
            "usage reattribute: usage_events_durable update failed (will retry): {e}"
        );
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn transient_update_error_returns_false_then_retry_succeeds() {
        let first = run_reattribute_updates(
            "s1",
            "ws1",
            async { Err::<(), &str>("transient ch timeout") },
            async { Ok::<(), &str>(()) },
        )
        .await;
        assert!(!first, "legacy table failure must signal retry");

        let second = run_reattribute_updates("s1", "ws1", async { Ok::<(), &str>(()) }, async {
            Err::<(), &str>("durable table failure")
        })
        .await;
        assert!(!second, "durable table failure must signal retry");

        let ok = run_reattribute_updates("s1", "ws1", async { Ok::<(), &str>(()) }, async {
            Ok::<(), &str>(())
        })
        .await;
        assert!(ok, "both updates succeeding returns true");
    }
}
