//! Scoped history for the root budget view. The external ID table binds
//! workspace IDs as data, including when there are many configured caps.
use super::{since, ws_filter, UsageEngine, PRICE_BASES_SQL};
use otto_core::{
    api::{BudgetSpendDay, UsageBudgetStatus},
    Result,
};
use std::collections::HashMap;

fn history_sql(days: u32) -> String {
    format!(
        "SELECT workspace_id, toString(event_date) AS day,
                {PRICE_BASES_SQL} AS price_bases,
                round(sum(cost_usd), 6) AS cost_usd
         FROM usage_rollup_daily
         WHERE event_date BETWEEN today() - {} AND today()
           {} AND workspace_id IN (SELECT id FROM owned_sessions)
         GROUP BY workspace_id, event_date ORDER BY event_date",
        since(days),
        ws_filter(true),
    )
}

impl UsageEngine {
    /// Enrich foreground reads only. A history outage never discards the cap
    /// verdict. Clients can still show the measured window average.
    pub async fn budget_view(
        &self,
        pool: &otto_state::DbPool,
        mut status: UsageBudgetStatus,
    ) -> UsageBudgetStatus {
        if status.spend_unavailable || status.rows.is_empty() {
            return status;
        }
        let ids: Vec<_> = status
            .rows
            .iter()
            .filter(|r| r.scope == "workspace")
            .map(|r| r.key.clone())
            .collect();
        let mut history = self
            .workspace_budget_history(status.window_days, &ids)
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "workspace budget history unavailable");
                HashMap::new()
            });
        let checkpoint = if status.config.enforce {
            crate::BudgetDedup::load(pool).await.ok()
        } else {
            None
        };
        for row in &mut status.rows {
            if row.scope == "workspace" {
                row.daily = history.remove(&row.key).unwrap_or_default();
            }
            row.historical_crossing = checkpoint
                .as_ref()
                .is_some_and(|state| state.historical_crossing(row, status.window_days));
        }
        status
    }

    /// One bounded rollup query for all configured workspace caps. Do not
    /// infer zeroes for dates with no source rows.
    async fn workspace_budget_history(
        &self,
        days: u32,
        ids: &[String],
    ) -> Result<HashMap<String, Vec<BudgetSpendDay>>> {
        let mut out = HashMap::<String, Vec<BudgetSpendDay>>::new();
        if ids.is_empty() {
            return Ok(out);
        }
        let Some(ch) = self.ch() else {
            return Ok(out);
        };
        let _guard = self.ensure_rollup_fresh(&ch).await?;
        let points = ch
            .query_scoped::<BudgetSpendDay>(&history_sql(days), Some(ids))
            .await?;
        for point in points {
            out.entry(point.workspace_id.clone())
                .or_default()
                .push(point);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_window_is_scoped_and_sparse() {
        let sql = history_sql(30);
        assert!(sql.contains("today() - 29 AND today()"));
        assert!(sql.contains("workspace_id IN (SELECT id FROM owned_sessions)"));
        assert!(sql.contains("workspace_id != 'external'"));
        assert!(sql.contains("GROUP BY workspace_id, event_date"));
        assert!(!sql.contains("WITH FILL"));
    }
}
