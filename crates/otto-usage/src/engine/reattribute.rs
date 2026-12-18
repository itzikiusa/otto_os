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

impl UsageEngine {
    /// If ClickHouse currently holds any `workspace_id = 'external'` rows for
    /// `raw_session_id`, re-attribute them to `workspace_id` across both
    /// `usage_events` and `usage_events_durable`, mark the affected dates dirty
    /// in `usage_rollup_daily`, and bump `usage_gen` so cached summaries refresh.
    ///
    /// Fast no-op when ClickHouse is disabled/parked, when `workspace_id` is
    /// empty or `external`, or when no external rows exist for `raw_session_id`.
    pub(crate) async fn reattribute_external_workspace(
        &self,
        raw_session_id: &str,
        workspace_id: &str,
    ) -> usize {
        if raw_session_id.is_empty()
            || workspace_id.is_empty()
            || workspace_id == crate::EXTERNAL_WORKSPACE
        {
            return 0;
        }
        let Some(ch) = self.ch() else {
            return 0;
        };
        // Avoid waking a parked ClickHouse server for speculative checks; if it
        // is already running, re-attribute right away.
        if ch.is_parked() {
            return 0;
        }
        let sid_esc = ch_string(raw_session_id);
        let ws_esc = ch_string(workspace_id);
        let ext_esc = ch_string(crate::EXTERNAL_WORKSPACE);
        let check_sql = format!(
            "SELECT DISTINCT toString(event_date) AS d FROM usage_accounted \
             WHERE workspace_id = '{ext_esc}' AND session_id = '{sid_esc}'"
        );
        let Ok(Some(rows)) = ch.query_rows_background(&check_sql, false).await else {
            return 0;
        };
        let dates: Vec<String> = rows
            .iter()
            .filter_map(|r| r.get("d").and_then(|v| v.as_str()).map(str::to_string))
            .filter(|d| is_valid_ymd(d))
            .collect();
        if dates.is_empty() {
            return 0;
        }
        let updated_days = dates.len();
        let upd_legacy = format!(
            "ALTER TABLE usage_events UPDATE workspace_id = '{ws_esc}' \
             WHERE workspace_id = '{ext_esc}' AND session_id = '{sid_esc}' \
             SETTINGS mutations_sync = 1"
        );
        let upd_durable = format!(
            "ALTER TABLE usage_events_durable UPDATE workspace_id = '{ws_esc}' \
             WHERE workspace_id = '{ext_esc}' AND session_id = '{sid_esc}' \
             SETTINGS mutations_sync = 1"
        );
        let _ = ch.exec(&upd_legacy).await;
        let _ = ch.exec(&upd_durable).await;
        mark_dates_dirty(&self.dirty_rollup_dates, dates);
        self.usage_gen.fetch_add(1, Ordering::AcqRel);
        self.totals_cache.lock().await.clear();
        if let Ok(mut sc) = self.summary_cache.lock() {
            sc.clear();
        }
        updated_days
    }
}
