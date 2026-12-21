//! otto-usage — embedded ClickHouse usage & metrics store.
//!
//! Otto manages a local `clickhouse server` child for usage and metrics.
//! Setup accepts an existing binary or verifies a GitHub release before
//! activation. The child listens only on loopback.
//!
//! Two tables, both `MergeTree` with a configurable `TTL` (the retention
//! window, default 180 days, adjustable live from the dashboard):
//!   * `usage_events`  — one row per agent turn / tool call / session action,
//!     attributed to a provider, model, session, workspace and day, with token
//!     counts + an (optional) USD cost.
//!   * `system_metrics` — periodic CPU / RAM / load / process samples
//!     (Prometheus-style host telemetry, our own schema).
//!
//! The engine degrades gracefully: if the binary can't be found or the schema
//! can't be created it becomes a no-op recorder that still reports its status,
//! so the rest of the daemon is unaffected.

pub mod activity;
pub mod budget_dedup;
mod budget_rows;
pub mod ccusage;
mod clickhouse;
mod engine;
pub mod history;
mod ingestion;
pub mod limits;
mod metrics;
mod pricing;
mod schema;
pub mod tailer;
pub mod task_budget;
mod types;
pub mod unattended;

/// `workspace_id` assigned to usage recorded from transcripts that don't map to
/// any Otto session (the user's own Claude/codex runs). Recorded for a complete
/// machine-wide picture, but excludable from the dashboard via the "Otto only"
/// view filter (see `UsageEngine::summary(_, otto_only)`).
pub const EXTERNAL_WORKSPACE: &str = "external";

pub use budget_dedup::{BudgetCheckStamp, BudgetDedup, BudgetSignal};
pub use budget_rows::budget_rows;
pub use clickhouse::{ClickHouse, ClickHouseLease};
pub use engine::runtime_turns::{
    runtime_turn_event, transcript_tailed, RuntimeTurnUsage, RUNTIME_TURN_ORIGIN,
    TRANSCRIPT_TAILED_PROVIDERS,
};
pub use engine::{ReportOptions, UsageEngine, UsageScope};
pub use metrics::{Metric, MetricsSampler};
pub use pricing::{estimate_cost, estimate_cost_with_1h, is_priced, price_basis, PRICED_AS_OF};
pub use tailer::{
    codex_model_name, merge_max, parse_claude_line, parse_codex_line, parse_codex_session_meta,
    seen_key_hash, ClaudeLine, CodexCounterStore, CodexMeta, CursorStore, HeldResponse,
    ParsedUsage, ResponseFolder, SeenKeys,
};
pub use types::{
    AttributionDimension, AttributionRow, CcusageCheck, CcusageCheckReq, CcusageDayRow,
    CcusageDiffRow, DailyModelUsage, DailyUsage, FeatureUsage, ForecastReq, ForecastResp,
    MetricPoint, ModelUsage, MonthlyUsage, ProviderUsage, SessionTotals, SessionUsage, TailerState,
    TailerStatus, TokenTotals, UsageConfig, UsageEvent, UsageReport, UsageStatus, UsageSummary,
};

/// Max sessions in a [`UsageReport`].
pub const REPORT_SESSION_LIMIT: u32 = 1000;
