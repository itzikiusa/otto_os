//! Shared admission, monitoring and dashboard calculations.
use otto_core::api::{BudgetStatusRow, UsageBudgetConfig};

const BUDGET_WARN_FRACTION: f64 = 0.8;

/// Spend vs cap for every configured (non-zero) cap: workspace rows first,
/// then provider rows, in config order. The host adds workspace labels.
pub fn budget_rows(
    cfg: &UsageBudgetConfig,
    totals: &[crate::SessionTotals],
) -> Vec<BudgetStatusRow> {
    // One pass over per-session totals folds spend into both buckets.
    let mut by_ws = std::collections::HashMap::<&str, BudgetSpend>::new();
    let mut by_provider = std::collections::HashMap::<&str, BudgetSpend>::new();
    for t in totals {
        by_ws.entry(&t.workspace_id).or_default().add(t);
        by_provider.entry(&t.provider).or_default().add(t);
    }

    let mut rows = Vec::with_capacity(cfg.workspaces.len() + cfg.providers.len());
    for b in &cfg.workspaces {
        if b.monthly_usd <= 0.0 {
            continue;
        }
        let spent = by_ws
            .get(b.workspace_id.as_str())
            .copied()
            .unwrap_or_default();
        rows.push(make_row(
            "workspace",
            &b.workspace_id,
            None,
            b.monthly_usd,
            spent,
        ));
    }
    for b in &cfg.providers {
        if b.monthly_usd <= 0.0 {
            continue;
        }
        let spent = by_provider
            .get(b.provider.as_str())
            .copied()
            .unwrap_or_default();
        rows.push(make_row(
            "provider",
            &b.provider,
            Some(b.provider.clone()),
            b.monthly_usd,
            spent,
        ));
    }
    rows
}

#[derive(Clone, Copy, Default)]
struct BudgetSpend {
    window: f64,
    today: Option<f64>,
}

impl BudgetSpend {
    fn add(&mut self, t: &crate::SessionTotals) {
        self.window += t.cost_usd;
        if let Some(amount) = t.today_cost_usd {
            *self.today.get_or_insert(0.0) += amount;
        }
    }
}

fn make_row(
    scope: &str,
    key: &str,
    label: Option<String>,
    limit: f64,
    spend: BudgetSpend,
) -> BudgetStatusRow {
    let spent = spend.window;
    let used = if limit > 0.0 { spent / limit } else { 0.0 };
    BudgetStatusRow {
        scope: scope.to_string(),
        key: key.to_string(),
        label,
        limit_usd: limit,
        spent_usd: spent,
        today_usd: spend.today,
        daily: Vec::new(),
        historical_crossing: false,
        used_fraction: used,
        warning: used >= BUDGET_WARN_FRACTION,
        exceeded: used >= 1.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use otto_core::api::WorkspaceBudget;

    #[test]
    fn absent_days_stay_distinct_from_zero_and_caps_stay_scoped() {
        let cfg = UsageBudgetConfig {
            workspaces: ["a", "b"]
                .map(|id| WorkspaceBudget {
                    workspace_id: id.into(),
                    monthly_usd: 100.0,
                })
                .into(),
            ..Default::default()
        };
        let rows = budget_rows(
            &cfg,
            &[
                crate::SessionTotals {
                    workspace_id: "a".into(),
                    cost_usd: 99.6,
                    today_cost_usd: Some(0.0),
                    ..Default::default()
                },
                crate::SessionTotals {
                    workspace_id: "b".into(),
                    cost_usd: 100.0,
                    today_cost_usd: None,
                    ..Default::default()
                },
            ],
        );
        assert_eq!(rows[0].today_usd, Some(0.0));
        assert!(!rows[0].exceeded);
        assert!(rows[0].warning);
        assert_eq!(rows[1].today_usd, None);
        assert!(rows[1].exceeded);
    }
}
