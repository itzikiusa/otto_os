//! The usage-budget service (architecture-3-03): the persisted opt-in spend
//! caps, spend-vs-cap status over the budget window, and the admission check
//! every gated surface consults (goal loops, reviews, swarm turns, product
//! runs, the workflow `budget_gate` node). It used to live in the
//! `routes/usage.rs` handler file behind `*_pub` shims, so the Mission Control
//! card and the budget sampler in `monitor.rs` imported a route module to
//! reach it. The HTTP faces (`GET`/`PUT /usage/budgets`) stay in
//! `routes/usage.rs`; every gate caller imports `crate::budget` directly.

pub(crate) mod runner;
pub(crate) mod unattended;

use otto_core::api::{UsageBudgetConfig, UsageBudgetStatus};
use otto_state::SettingsRepo;
use otto_usage::budget_rows;

use crate::state::ServerCtx;

/// `settings` key the usage-budget config is persisted under.
pub(crate) const BUDGETS_KEY: &str = "usage_budgets";

/// The budget service bound to one daemon context. Cheap to build per call.
pub struct BudgetGate<'a> {
    ctx: &'a ServerCtx,
}

impl<'a> BudgetGate<'a> {
    pub fn new(ctx: &'a ServerCtx) -> Self {
        Self { ctx }
    }

    /// The persisted config, `None` when none was ever saved. A settings read
    /// error or a stored value that no longer parses is an ERROR, never "no
    /// budgets" (error-handling-5-07): the page would show an empty editable
    /// form whose save overwrites the real caps, and admission would fail open.
    pub async fn read_config(&self) -> otto_core::Result<Option<UsageBudgetConfig>> {
        read_config(&self.ctx.pool).await
    }

    /// Best-effort [`Self::read_config`] for read-only summaries (Mission
    /// Control's budget card): an unreadable config shows no rows (logged).
    pub async fn stored_config(&self) -> Option<UsageBudgetConfig> {
        self.read_config().await.unwrap_or_else(|error| {
            tracing::warn!(%error, "usage budgets unreadable");
            None
        })
    }

    /// The persisted config (defaults: enforcement off), or the read error.
    pub async fn try_config(&self) -> otto_core::Result<UsageBudgetConfig> {
        Ok(self.read_config().await?.unwrap_or_default())
    }

    /// Best-effort [`Self::try_config`] for read-only callers. The sampler,
    /// budgets route and admission use `try_config` so a read error never
    /// looks like enforcement was disabled.
    pub async fn config(&self) -> UsageBudgetConfig {
        self.try_config().await.unwrap_or_else(|error| {
            tracing::warn!(%error, "usage budgets unreadable, returning defaults");
            UsageBudgetConfig::default()
        })
    }

    /// Replace the persisted config.
    pub async fn save_config(&self, cfg: &UsageBudgetConfig) -> otto_core::Result<()> {
        if let Some(task) = cfg.task {
            otto_usage::task_budget::validate(task)?;
        }
        let value = serde_json::to_value(cfg)
            .map_err(|e| otto_core::Error::Internal(format!("serialize budgets: {e}")))?;
        SettingsRepo::new(self.ctx.pool.clone())
            .put(BUDGETS_KEY, &value)
            .await
    }

    /// Spend vs cap for every configured budget — a FOREGROUND read (the
    /// budgets route, Mission Control's budget card): it may wake ClickHouse.
    pub async fn status(&self, cfg: UsageBudgetConfig) -> UsageBudgetStatus {
        budget_status(self.ctx, cfg).await
    }

    /// [`Self::status`] for BACKGROUND checks (the budget sampler): never
    /// resets ClickHouse's idle clock nor wakes a parked server; `None` when
    /// there is no spend to judge yet.
    pub async fn status_background(&self, cfg: UsageBudgetConfig) -> Option<UsageBudgetStatus> {
        budget_status_background(self.ctx, cfg).await
    }

    /// The admission verdict for a `(workspace, provider)` — see [`check_budget`].
    pub async fn check(&self, workspace_id: &str, provider: &str) -> BudgetVerdict {
        check_with(self.ctx, workspace_id, provider).await
    }
}

/// [`budget_status`] for BACKGROUND checks — the budget sampler in
/// `monitor.rs` and [`check_budget`] (S9-303). Reads spend without resetting
/// ClickHouse's idle clock and without waking a parked server (it serves the
/// last spend it saw); `None` when there is no spend to judge yet.
async fn budget_status_background(
    ctx: &ServerCtx,
    mut cfg: UsageBudgetConfig,
) -> Option<UsageBudgetStatus> {
    let window_days = budget_window(&cfg);
    cfg.window_days = window_days;
    #[cfg(test)]
    if let Ok(rows) = budget_launch::TOTALS.try_with(Clone::clone) {
        return Some(fold_budget_status(ctx, cfg, &rows).await);
    }
    let totals = ctx
        .usage
        .session_totals_background(window_days, true)
        .await?;
    Some(fold_budget_status(ctx, cfg, &totals).await)
}

/// The configured budget window in days (0 = the 30-day default).
pub(crate) fn budget_window(cfg: &UsageBudgetConfig) -> u32 {
    if cfg.window_days == 0 {
        30
    } else {
        cfg.window_days.clamp(1, 3650)
    }
}

/// Compute spend vs. cap for every configured budget over the window. On an
/// engine error the caps still render, with `spend_unavailable` set so the UI
/// says "Spend unavailable" rather than a measured $0 (error-handling-5-07).
async fn budget_status(ctx: &ServerCtx, mut cfg: UsageBudgetConfig) -> UsageBudgetStatus {
    let window_days = budget_window(&cfg);
    cfg.window_days = window_days;
    #[cfg(test)]
    if let Ok(rows) = budget_launch::TOTALS.try_with(Clone::clone) {
        return fold_budget_status(ctx, cfg, &rows).await;
    }
    match ctx.usage.session_totals(window_days, true).await {
        Ok(totals) => fold_budget_status(ctx, cfg, &totals).await,
        Err(error) => {
            tracing::warn!(%error, "budget status: spend unavailable");
            let mut status = fold_budget_status(ctx, cfg, &[]).await;
            status.spend_unavailable = true;
            for row in &mut status.rows {
                row.today_usd = None;
            }
            status
        }
    }
}

/// Fold per-session totals into spend-vs-cap rows (`cfg.window_days` already
/// normalised), labelling each workspace row with the workspace's name.
async fn fold_budget_status(
    ctx: &ServerCtx,
    cfg: UsageBudgetConfig,
    totals: &[otto_usage::SessionTotals],
) -> UsageBudgetStatus {
    let window_days = cfg.window_days;
    let mut rows = budget_rows(&cfg, totals);
    let ids: Vec<_> = cfg
        .workspaces
        .iter()
        .map(|b| b.workspace_id.clone())
        .collect();
    let names = ctx.workspaces.names_by_ids(&ids).await.unwrap_or_default();
    for row in rows.iter_mut().filter(|r| r.scope == "workspace") {
        row.label = names.get(&row.key).cloned();
    }
    UsageBudgetStatus {
        config: cfg,
        window_days,
        rows,
        spend_unavailable: false,
        as_of: chrono::Local::now().date_naive().to_string(),
    }
}

/// Outcome of a daemon-side budget consultation for a workspace + provider.
#[derive(Debug, Clone, Default)]
pub struct BudgetVerdict {
    /// True when enforcement is on AND `block_on_exceed` AND a relevant cap is
    /// exceeded or its spend cannot be read. Callers that gate work check this.
    pub blocked: bool,
    /// True when enforcement is on and a relevant cap is exceeded (whether or not
    /// blocking is enabled). Callers can use this to warn prominently.
    pub exceeded: bool,
    /// Human-readable reason when exceeded/blocked (which cap, spend vs limit).
    pub reason: Option<String>,
}

/// Daemon-consultable budget check for a `(workspace, provider)`. Returns a
/// no-op verdict when enforcement is off (the default), so callers can wire this
/// in safely without changing behaviour until a root user opts in. An unreadable
/// relevant cap blocks only when blocking enforcement is explicitly enabled;
/// unknown spend is never reported as a measured exceedance.
pub async fn check_budget(ctx: &ServerCtx, workspace_id: &str, provider: &str) -> BudgetVerdict {
    BudgetGate::new(ctx).check(workspace_id, provider).await
}

async fn read_config(pool: &otto_state::DbPool) -> otto_core::Result<Option<UsageBudgetConfig>> {
    let raw = SettingsRepo::new(pool.clone()).get(BUDGETS_KEY).await?;
    raw.map(serde_json::from_value)
        .transpose()
        .map_err(|e| otto_core::Error::Internal(format!("stored usage budgets don't parse: {e}")))
}

async fn check_with(ctx: &ServerCtx, workspace_id: &str, provider: &str) -> BudgetVerdict {
    if let Err(error) = unattended::admit(ctx).await {
        return BudgetVerdict {
            blocked: true,
            exceeded: false,
            reason: Some(error.to_string()),
        };
    }
    let cfg = match BudgetGate::new(ctx).try_config().await {
        Ok(cfg) => cfg,
        Err(error) => {
            tracing::warn!(%error, workspace_id, provider, "budget config unavailable");
            return config_unavailable_verdict();
        }
    };
    spend_verdict(&ctx.usage, cfg, workspace_id, provider.trim()).await
}

/// Reuse one gate for terminal agents and structured sessions without
/// retaining the server context (it owns both session managers).
pub(crate) fn spend_check(
    pool: otto_state::DbPool,
    usage: std::sync::Arc<otto_usage::UsageEngine>,
) -> std::sync::Arc<otto_sessions::manager::SpendCheck> {
    std::sync::Arc::new(move |ws, provider| {
        let (pool, usage) = (pool.clone(), usage.clone());
        let (ws, provider) = (ws.to_owned(), provider.to_owned());
        Box::pin(async move { admit_spend(&pool, &usage, &ws, &provider).await.map(drop) })
    })
}

/// Spend-only check. Interactive sessions must not inherit an unattended
/// stop time. Return the same policy snapshot for atomic task reservations.
pub(crate) async fn admit_spend(
    pool: &otto_state::DbPool,
    usage: &otto_usage::UsageEngine,
    workspace: &str,
    provider: &str,
) -> otto_core::Result<Option<otto_core::api::TaskBudget>> {
    let cfg = read_config(pool).await?.unwrap_or_default();
    let task = if cfg.enforce && cfg.block_on_exceed {
        cfg.task
    } else {
        None
    };
    let verdict = spend_verdict(usage, cfg, workspace, provider.trim()).await;
    if let Some(reason) = verdict.reason {
        if verdict.blocked {
            return Err(otto_core::Error::Invalid(reason));
        }
        tracing::warn!(workspace, provider, %reason, "budget warning");
    }
    Ok(task)
}

async fn spend_verdict(
    usage: &otto_usage::UsageEngine,
    cfg: UsageBudgetConfig,
    workspace_id: &str,
    provider: &str,
) -> BudgetVerdict {
    if !cfg.enforce {
        return BudgetVerdict::default();
    }
    let relevant_cap = cfg
        .workspaces
        .iter()
        .any(|cap| cap.workspace_id == workspace_id && cap.monthly_usd > 0.0)
        || cfg
            .providers
            .iter()
            .any(|cap| cap.provider == provider && cap.monthly_usd > 0.0);
    if !relevant_cap {
        return BudgetVerdict::default();
    }
    let mut cfg = cfg;
    cfg.window_days = budget_window(&cfg);
    // Admission must include accepted pending spend and retain read/flush errors.
    // The strict accessor preserves background idle semantics without treating a
    // failed flush or an unavailable engine as a successful zero-spend reading.
    #[cfg(test)]
    if let Ok(verdict) =
        budget_launch::TOTALS.try_with(|rows| verdict_from(&cfg, rows, workspace_id, provider))
    {
        return verdict;
    }
    let totals = match usage.session_totals_for_budget(cfg.window_days, true).await {
        Ok(totals) => totals,
        Err(error) => {
            tracing::warn!(%error, workspace_id, provider, "budget spend unavailable");
            return BudgetVerdict {
                blocked: cfg.block_on_exceed,
                exceeded: false,
                reason: Some(format!("Budget spend unavailable for {workspace_id} · {provider}. Retry after usage accounting recovers.")),
            };
        }
    };
    verdict_from(&cfg, &totals, workspace_id, provider)
}

/// The admission verdict for a `(workspace, provider)` given the window's
/// measured spend — pure, so every gate decision is unit-tested. Enforcement
/// off never blocks; only a cap on THIS workspace or THIS provider counts; a
/// cap is exceeded at 100% of it (exactly at the cap included) and blocks
/// only with `block_on_exceed`.
pub(crate) fn verdict_from(
    cfg: &UsageBudgetConfig,
    totals: &[otto_usage::SessionTotals],
    workspace_id: &str,
    provider: &str,
) -> BudgetVerdict {
    if !cfg.enforce {
        return BudgetVerdict::default();
    }
    let window_days = budget_window(cfg);
    for row in budget_rows(cfg, totals) {
        let relevant = (row.scope == "workspace" && row.key == workspace_id)
            || (row.scope == "provider" && row.key == provider);
        if relevant && row.exceeded {
            let reason = format!(
                "{} budget exceeded: ${:.2} spent of ${:.2} cap over {}d ({workspace_id} · {provider})",
                row.scope, row.spent_usd, row.limit_usd, window_days
            );
            return BudgetVerdict {
                blocked: cfg.block_on_exceed,
                exceeded: true,
                reason: Some(reason),
            };
        }
    }
    BudgetVerdict::default()
}

/// The verdict when the stored budget config can't be read or parsed.
fn config_unavailable_verdict() -> BudgetVerdict {
    BudgetVerdict {
        blocked: true,
        exceeded: false,
        reason: Some(
            "Budget settings unavailable; fix or re-save them under Usage → Budgets and retry"
                .into(),
        ),
    }
}

#[cfg(test)]
mod budget_admission_tests {
    use super::*;
    use otto_core::api::{ProviderBudget, WorkspaceBudget};
    use otto_state::SettingsRepo;

    /// An unavailable engine must not become a successful zero-spend reading.
    /// Exercise the real settings lookup and admission function, without a
    /// ClickHouse installation or any access to the user's accounting data.
    #[tokio::test]
    async fn unavailable_spend_respects_only_explicit_relevant_blocking_caps() {
        use crate::routes::browser::tests::{mem_pool, seed_workspace, test_ctx};
        let tmp = tempfile::TempDir::new().unwrap();
        let pool = mem_pool().await;
        seed_workspace(&pool, "budget-ws").await;
        let ctx = test_ctx(&pool, tmp.path().to_path_buf()).await;
        let settings = SettingsRepo::new(pool);
        let mut cfg = UsageBudgetConfig {
            enforce: true,
            block_on_exceed: true,
            workspaces: vec![WorkspaceBudget {
                workspace_id: "budget-ws".into(),
                monthly_usd: 10.0,
            }],
            ..Default::default()
        };
        settings
            .put(BUDGETS_KEY, &serde_json::to_value(&cfg).unwrap())
            .await
            .unwrap();
        let verdict = check_budget(&ctx, "budget-ws", "codex").await;
        assert!(
            verdict.blocked,
            "unreadable spend cannot satisfy an explicit blocking cap"
        );
        assert!(
            !verdict.exceeded,
            "unknown spend is not proof that the cap was exceeded"
        );
        assert!(verdict.reason.as_deref().unwrap().contains("unavailable"));
        assert!(!check_budget(&ctx, "other-ws", "codex").await.blocked);

        cfg.block_on_exceed = false;
        settings
            .put(BUDGETS_KEY, &serde_json::to_value(&cfg).unwrap())
            .await
            .unwrap();
        assert!(!check_budget(&ctx, "budget-ws", "codex").await.blocked);
        cfg.block_on_exceed = true;
        cfg.enforce = false;
        settings
            .put(BUDGETS_KEY, &serde_json::to_value(&cfg).unwrap())
            .await
            .unwrap();
        assert!(!check_budget(&ctx, "budget-ws", "codex").await.blocked);

        cfg.enforce = true;
        cfg.workspaces[0].monthly_usd = 0.0;
        settings
            .put(BUDGETS_KEY, &serde_json::to_value(&cfg).unwrap())
            .await
            .unwrap();
        assert!(!check_budget(&ctx, "budget-ws", "codex").await.blocked);
        cfg.providers.push(ProviderBudget {
            provider: "codex".into(),
            monthly_usd: 10.0,
        });
        settings
            .put(BUDGETS_KEY, &serde_json::to_value(&cfg).unwrap())
            .await
            .unwrap();
        assert!(check_budget(&ctx, "other-ws", "codex").await.blocked);
        assert!(!check_budget(&ctx, "other-ws", "grok").await.blocked);
    }

    fn spend(ws: &str, provider: &str, usd: f64) -> otto_usage::SessionTotals {
        serde_json::from_value(serde_json::json!({
            "session_id": format!("{ws}-{provider}"), "workspace_id": ws, "provider": provider,
            "events": 1, "total_tokens": 1, "cost_usd": usd,
        }))
        .unwrap()
    }

    fn ws_cap(ws: &str, usd: f64, block: bool) -> UsageBudgetConfig {
        UsageBudgetConfig {
            enforce: true,
            block_on_exceed: block,
            workspaces: vec![WorkspaceBudget {
                workspace_id: ws.into(),
                monthly_usd: usd,
            }],
            ..Default::default()
        }
    }

    /// test-quality-6-03: the measured path. Spend exactly at the cap is
    /// exceeded, and blocks iff `block_on_exceed`.
    #[test]
    fn spend_exactly_at_the_cap_is_exceeded_and_blocks_only_when_asked() {
        let totals = [spend("a", "codex", 6.0), spend("a", "grok", 4.0)];
        let v = verdict_from(&ws_cap("a", 10.0, true), &totals, "a", "codex");
        assert!(v.exceeded && v.blocked);
        assert_eq!(
            v.reason.as_deref(),
            Some("workspace budget exceeded: $10.00 spent of $10.00 cap over 30d (a · codex)")
        );
        let warn_only = verdict_from(&ws_cap("a", 10.0, false), &totals, "a", "codex");
        assert!(warn_only.exceeded && !warn_only.blocked);
        let under = verdict_from(&ws_cap("a", 10.01, true), &totals, "a", "codex");
        assert!(!under.exceeded && !under.blocked);
    }

    #[test]
    fn the_warning_line_is_eighty_percent() {
        let cfg = ws_cap("a", 100.0, true);
        let at = |usd: f64| budget_rows(&cfg, &[spend("a", "codex", usd)])[0].clone();
        assert!(!at(79.0).warning);
        assert!(at(80.0).warning && !at(80.0).exceeded);
    }

    #[test]
    fn another_workspaces_overspend_leaves_this_one_unblocked() {
        let mut cfg = ws_cap("a", 10.0, true);
        cfg.workspaces.push(WorkspaceBudget {
            workspace_id: "b".into(),
            monthly_usd: 10.0,
        });
        let totals = [spend("a", "codex", 50.0), spend("b", "codex", 1.0)];
        assert!(verdict_from(&cfg, &totals, "a", "codex").blocked);
        let b = verdict_from(&cfg, &totals, "b", "codex");
        assert!(!b.blocked && !b.exceeded);
    }

    #[test]
    fn a_provider_cap_blocks_that_provider_only() {
        let mut cfg = UsageBudgetConfig {
            enforce: true,
            block_on_exceed: true,
            workspaces: vec![WorkspaceBudget {
                workspace_id: "a".into(),
                monthly_usd: 10.,
            }],
            providers: vec![ProviderBudget {
                provider: "codex".into(),
                monthly_usd: 5.0,
            }],
            ..Default::default()
        };
        // Spend lands across workspaces: the provider cap sums all of it.
        let totals = [spend("a", "codex", 3.0), spend("b", "codex", 2.0)];
        let codex = verdict_from(&cfg, &totals, "a", "codex");
        assert!(codex.blocked);
        assert!(codex
            .reason
            .unwrap()
            .starts_with("provider budget exceeded"));
        assert!(!verdict_from(&cfg, &totals, "a", "grok").blocked);
        cfg.block_on_exceed = false;
        let warn = verdict_from(&cfg, &totals, "a", "codex");
        assert!(warn.exceeded && !warn.blocked);
        assert!(warn.reason.unwrap().contains("a · codex"));
    }

    #[test]
    fn enforcement_off_never_blocks() {
        let mut cfg = ws_cap("a", 1.0, true);
        cfg.enforce = false;
        let v = verdict_from(&cfg, &[spend("a", "codex", 999.0)], "a", "codex");
        assert!(!v.blocked && !v.exceeded && v.reason.is_none());
    }

    /// error-handling-5-07: a stored config that no longer parses is an
    /// error for the budgets route (`try_config`) and a fail-closed verdict
    /// for admission — never "no budgets" (enforcement off, admit).
    #[tokio::test]
    async fn an_unparsable_config_is_an_error_and_admission_fails_closed() {
        use crate::routes::browser::tests::{mem_pool, seed_workspace, test_ctx};
        let tmp = tempfile::TempDir::new().unwrap();
        let pool = mem_pool().await;
        seed_workspace(&pool, "budget-ws").await;
        let ctx = test_ctx(&pool, tmp.path().to_path_buf()).await;
        let gate = BudgetGate::new(&ctx);
        assert!(gate.read_config().await.unwrap().is_none(), "never saved");
        assert!(!check_budget(&ctx, "budget-ws", "codex").await.blocked);
        SettingsRepo::new(pool)
            .put(BUDGETS_KEY, &serde_json::json!({"enforce": "yes please"}))
            .await
            .unwrap();
        assert!(gate.try_config().await.is_err());
        let verdict = check_budget(&ctx, "budget-ws", "codex").await;
        assert!(verdict.blocked && !verdict.exceeded);
        assert!(verdict
            .reason
            .unwrap()
            .contains("Budget settings unavailable"));
    }

    #[tokio::test]
    async fn perf_guard_fold_budget_status_batches_workspace_lookups() {
        use crate::routes::browser::tests::{mem_pool, seed_workspace, test_ctx};
        let tmp = tempfile::TempDir::new().unwrap();
        let pool = mem_pool().await;
        let mut cfg = UsageBudgetConfig::default();
        for i in 0..10 {
            let wid = format!("bws-{i}");
            seed_workspace(&pool, &wid).await;
            cfg.workspaces.push(WorkspaceBudget {
                workspace_id: wid,
                monthly_usd: 50.0,
            });
        }
        let ctx = test_ctx(&pool, tmp.path().to_path_buf()).await;
        let probe = pool.statement_probe();
        probe.reset();
        let status = fold_budget_status(&ctx, cfg, &[]).await;
        let ws_queries = probe
            .take()
            .into_iter()
            .filter(|sql| sql.contains("FROM workspaces"))
            .count();
        assert_eq!(
            ws_queries, 1,
            "10 workspace budget rows must resolve names in 1 SQL query"
        );
        assert_eq!(status.rows.len(), 10);
        assert!(status.rows.iter().all(|r| r.label.is_some()));
    }
}

#[cfg(test)]
#[path = "../../tests/unit/budget_launch.rs"]
mod budget_launch;

#[cfg(test)]
#[path = "../../tests/unit/budget_sampler.rs"]
mod budget_sampler;
