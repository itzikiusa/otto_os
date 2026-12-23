//! The dates a dashboard read covers: the last N days, or one calendar day of
//! them (`?day=`, a day picked in the Usage chart). Split out of `engine.rs`.

use std::sync::Arc;

use chrono::NaiveDate;
use otto_core::Result;

use crate::types::{AttributionDimension, AttributionRow, SessionTotals, UsageSummary};

use super::{
    grouped_sql, has_usage, round6, since, summary_rollups, top_sessions, ws_filter, DayModelRow,
    UsageEngine, UsageScope, SESSION_LIMIT,
};

/// Query of the window reads (`/usage/summary`, `/usage/by-kind`).
#[derive(Debug, Default, serde::Deserialize)]
pub struct UsageWindow {
    /// Days of history to roll up (default 30).
    pub days: Option<u32>,
    /// When true (default), exclude externally-recorded (non-Otto) sessions.
    pub otto_only: Option<bool>,
    /// One local calendar day instead of the window (summary only).
    pub day: Option<NaiveDate>,
}

impl UsageWindow {
    pub fn days(&self) -> u32 {
        self.days.unwrap_or(30).clamp(1, 3650)
    }
}

/// The `event_date` condition. `on` is a parsed date, so its text is only
/// ever `YYYY-MM-DD`.
fn dates(days: u32, on: Option<NaiveDate>) -> String {
    match on {
        Some(day) => format!("event_date = toDate('{}')", day.format("%Y-%m-%d")),
        None => format!("event_date >= today() - {}", since(days)),
    }
}

/// WHERE body of a summary read: its dates, then who is counted.
pub(super) fn cond(
    days: u32,
    on: Option<NaiveDate>,
    otto_only: bool,
    scope: UsageScope<'_>,
) -> String {
    let dates = dates(days, on);
    format!("{dates} {} {}", ws_filter(otto_only), scope.filter())
}

/// Every session's totals under `cond`.
pub(super) fn sessions_sql(cond: &str) -> String {
    format!(
        "SELECT session_id,
                any(workspace_id) AS workspace_id,
                any(provider) AS provider,
                argMax(model, events) AS model,
                sum(events) AS events,
                sum(input_tokens) AS input_tokens,
                sum(output_tokens) AS output_tokens,
                sum(cache_read_tokens) AS cache_read_tokens,
                sum(cache_write_tokens) AS cache_write_tokens,
                sum(input_tokens + output_tokens + cache_read_tokens + cache_write_tokens) AS total_tokens,
                round(sum(cost_usd), 6) AS cost_usd,
                toString(max(last_ts)) AS last_active
         FROM usage_rollup_daily
         WHERE {cond}
         GROUP BY session_id"
    )
}

/// The summary both scans add up to. `by_kind` and the unmetered count need
/// SQLite session metadata, so the server fills them in.
pub(super) fn assemble(
    days: u32,
    scope: UsageScope<'_>,
    totals: &[SessionTotals],
    grouped: Vec<DayModelRow>,
) -> UsageSummary {
    let session_count = totals
        .iter()
        .filter(|t| has_usage(t.total_tokens, t.cost_usd))
        .count() as u64;
    let (providers, daily, models, daily_models) = summary_rollups(grouped);
    UsageSummary {
        days,
        total_events: providers.iter().map(|p| p.events).sum(),
        total_input_tokens: providers.iter().map(|p| p.input_tokens).sum(),
        total_output_tokens: providers.iter().map(|p| p.output_tokens).sum(),
        total_cache_read_tokens: providers.iter().map(|p| p.cache_read_tokens).sum(),
        total_cache_write_tokens: providers.iter().map(|p| p.cache_write_tokens).sum(),
        total_tokens: providers.iter().map(|p| p.total_tokens).sum(),
        total_cost_usd: round6(providers.iter().map(|p| p.cost_usd).sum()),
        providers,
        daily,
        sessions: top_sessions(totals, SESSION_LIMIT as usize),
        session_count,
        unmetered_session_count: 0,
        by_kind: Vec::new(),
        models,
        daily_models,
        scope: scope.label().to_string(),
    }
}

impl UsageEngine {
    /// [`Self::summary_with_totals`] for the window, or for the one day `on`.
    /// A day is read when somebody clicks it, so it is not memoised.
    pub async fn summary_in(
        &self,
        days: u32,
        on: Option<NaiveDate>,
        otto_only: bool,
        scope: UsageScope<'_>,
    ) -> Result<(UsageSummary, Arc<Vec<SessionTotals>>)> {
        if on.is_none() {
            return self.summary_with_totals(days, otto_only, scope).await;
        }
        let Some(ch) = self.dashboard_read().await? else {
            return Ok((assemble(1, scope, &[], Vec::new()), Arc::new(Vec::new())));
        };
        let cond = cond(days, on, otto_only, scope);
        let (q_sessions, q_grouped) = (sessions_sql(&cond), grouped_sql(&cond));
        let _rollup_guard = self.ensure_rollup_fresh(&ch).await?;
        let (totals, grouped) = tokio::try_join!(
            ch.query_scoped::<SessionTotals>(&q_sessions, scope.external_ids()),
            ch.query_scoped::<DayModelRow>(&q_grouped, scope.external_ids())
        )?;
        let summary = assemble(1, scope, &totals, grouped);
        Ok((summary, Arc::new(totals)))
    }

    /// Match an Otto-only summary when attributing work items, over the same
    /// window or day.
    pub async fn attribution_scoped(
        &self,
        dim: &AttributionDimension,
        days: u32,
        on: Option<NaiveDate>,
        otto_only: bool,
    ) -> Result<Vec<AttributionRow>> {
        let workspace = ws_filter(otto_only);
        // The column is a safe identifier: every arm of the dimension enum is
        // a string literal.
        let col = dim.column();
        let dates = dates(days, on);
        // Note: alias `cost_usd` would shadow the column name and trigger
        // NOT_AN_AGGREGATE in ClickHouse's strict alias-resolution mode.
        // Use a distinct alias `cost` and rename client-side via the
        // `AttributionRow.cost_usd` field mapping.
        self.rows(&format!(
            "SELECT {col} AS key,
                    round(sum(cost_usd), 6) AS cost,
                    sum(input_tokens + output_tokens + cache_read_tokens + cache_write_tokens) AS tokens,
                    uniqExact(session_id) AS sessions
             FROM usage_accounted
             WHERE {dates} {workspace}
               AND {col} != ''
             GROUP BY {col}
             ORDER BY cost DESC, tokens DESC"
        ))
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picked_day_replaces_the_window_and_keeps_who_is_counted() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 14);
        let own = ["s1".to_string()];
        assert_eq!(dates(30, None), "event_date >= today() - 29");
        assert_eq!(dates(30, day), "event_date = toDate('2026-12-14')");
        let sql = cond(30, day, true, UsageScope::Sessions(&own));
        assert!(sql.starts_with("event_date = toDate('2026-12-14') AND workspace_id != "));
        assert!(sql.contains("AND session_id IN ('s1')"));
        assert!(!sql.contains("today()"));
    }

    #[test]
    fn a_window_query_defaults_and_clamps() {
        assert_eq!(UsageWindow::default().days(), 30);
        let wide = UsageWindow {
            days: Some(9000),
            ..Default::default()
        };
        assert_eq!(wide.days(), 3650);
    }

    #[test]
    fn an_empty_day_is_a_summary_of_nothing() {
        let summary = assemble(1, UsageScope::All, &[], Vec::new());
        assert_eq!((summary.days, summary.total_tokens), (1, 0));
        assert!(summary.providers.is_empty() && summary.sessions.is_empty());
        assert_eq!(summary.scope, "all");
    }
}
