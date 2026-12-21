//! Usage budgets (spend caps, opt-in enforcement).
//!
//! Split out of `api.rs` by area (re-exported from there, so every path is
//! still `otto_core::api::*`). Mirrored by `ui/src/lib/api/types/core.ts`.
use super::*;

// ---------------------------------------------------------------------------
// Usage budgets (spend caps, opt-in enforcement)
// ---------------------------------------------------------------------------

/// The selected subscription window is the reference for the whole daemon.
/// Times are local YYYY-MM-DDTHH:MM values in the IANA zone.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnattendedBudget {
    pub login: String,
    pub window: String,
    pub reserve_percent: u8,
    pub interval_minutes: u16,
    pub timezone: String,
    pub stop_at: String,
    pub renew_until: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum UnattendedUpdate {
    Enable { config: UnattendedBudget },
    Disable,
}

/// Percentage points per hour over two observed intervals of a single quota window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuotaPace {
    pub since: chrono::DateTime<chrono::Utc>,
    pub samples: u32,
    pub points_per_hour: f64,
    pub slow: f64,
    pub fast: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnattendedWindow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pace: Option<QuotaPace>,
    pub login: String,
    pub window: String,
    pub label: String,
    pub left_percent: Option<f64>,
    pub observed_at: Option<chrono::DateTime<chrono::Utc>>,
    pub resets_at: Option<chrono::DateTime<chrono::Utc>>,
    pub current: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnattendedStatus {
    pub config: Option<UnattendedBudget>,
    pub windows: Vec<UnattendedWindow>,
    pub checked_at: chrono::DateTime<chrono::Utc>,
    pub paused_reason: Option<String>,
    pub valid_until: Option<chrono::DateTime<chrono::Utc>>,
}

/// Per-workspace spend cap (USD over the budget window).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkspaceBudget {
    pub workspace_id: Id,
    /// Cap in USD for the window. `0` (or absent) = no cap for this workspace.
    pub monthly_usd: f64,
}

/// Per-provider spend cap (USD over the budget window).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProviderBudget {
    pub provider: String,
    pub monthly_usd: f64,
}

/// Optional cap for a single run, including parallel workers and retries.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct TaskBudget {
    pub cap_usd: f64,
    pub reserve_usd: f64,
}

/// The full usage-budget configuration, persisted under the `usage_budgets`
/// settings key. Enforcement is **opt-in**: `enforce` defaults to `false`, so a
/// budget never blocks or even warns until a root user turns it on.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UsageBudgetConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<TaskBudget>,
    /// Master opt-in flag. When `false`, budgets are purely informational and
    /// the daemon's budget check is a no-op.
    #[serde(default)]
    pub enforce: bool,
    /// When `true` (and `enforce` is on) an exceeded budget is a hard block;
    /// when `false` it only warns prominently. Default `false` (warn-only).
    #[serde(default)]
    pub block_on_exceed: bool,
    /// Window the caps apply to, in days (approximates a calendar month).
    /// Default 30, clamped 1..=3650 at the route.
    #[serde(default)]
    pub window_days: u32,
    #[serde(default)]
    pub workspaces: Vec<WorkspaceBudget>,
    #[serde(default)]
    pub providers: Vec<ProviderBudget>,
}

/// An observed Otto day for one configured workspace. Missing dates have
/// unknown coverage. A recorded zero is a valid observation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BudgetSpendDay {
    /// Activity-only rows carry no price basis and cannot establish zero spend.
    #[serde(default)]
    pub price_bases: Vec<String>,
    pub workspace_id: String,
    pub day: String,
    pub cost_usd: f64,
}

/// One budget vs. its current spend, as surfaced in the Usage UI.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BudgetStatusRow {
    /// "workspace" or "provider".
    pub scope: String,
    /// The workspace id or provider name.
    pub key: String,
    /// Human label (workspace name, or the provider name) when resolvable.
    #[serde(default)]
    pub label: Option<String>,
    pub limit_usd: f64,
    pub spent_usd: f64,
    /// Spend whose event date is today (daemon local time), if measured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub today_usd: Option<f64>,
    /// Foreground budget reads only. Never sourced from the session leaderboard.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub daily: Vec<BudgetSpendDay>,
    /// The standing crossing was caused by newly observed historical spend.
    #[serde(default)]
    pub historical_crossing: bool,
    /// `spent / limit` (0 when no limit).
    pub used_fraction: f64,
    /// True once spend crosses the warn threshold (80% of the cap).
    pub warning: bool,
    /// True once spend meets/exceeds the cap.
    pub exceeded: bool,
}

/// `GET /api/v1/usage/budgets` response: the config plus its live status rows.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UsageBudgetStatus {
    pub config: UsageBudgetConfig,
    /// Window actually used to compute spend (after clamping/defaults).
    pub window_days: u32,
    pub rows: Vec<BudgetStatusRow>,
    /// Last day of the rolling window on the daemon.
    #[serde(default)]
    pub as_of: String,
    /// True when the usage engine couldn't report spend for the window: every
    /// row's `spent_usd` is then 0 by default, not a measurement — clients show
    /// "Spend unavailable" instead of "$0.00" (error-handling-5-07).
    #[serde(default)]
    pub spend_unavailable: bool,
}

/// `PATCH /api/v1/mcp-servers/{id}` — partial update; absent fields are kept.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateMcpServerReq {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Option<Vec<String>>,
    #[serde(default)]
    pub env: Option<std::collections::BTreeMap<String, String>>,
    /// WRITE-ONLY: when present, replaces the server's secret env set (values
    /// to the Keychain, key names to the row). `None` keeps existing secrets.
    #[serde(default)]
    pub secret_env: Option<std::collections::BTreeMap<String, String>>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

/// `POST /api/v1/connections/{id}/test`
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TestConnectionResp {
    pub ok: bool,
    pub latency_ms: Option<u64>,
    pub message: String,
    /// True when the built command unavoidably exposes the secret in argv
    /// (clickhouse-client) — UI shows a warning banner.
    pub warn_argv: bool,
    /// Set when the SSH private key file used by this connection has insecure
    /// (group/other-readable) permissions — OpenSSH may refuse it. Carries a
    /// human-readable message including the exact `chmod 600 <path>` fix. This
    /// warning is independent of whether the test itself succeeded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warn_key_perms: Option<String>,
    /// What to change when `ok` is false and the failure is a recognised one
    /// (auth rejected, host key changed, DNS, refused, timed out, …) — e.g.
    /// "Check the VPN, firewall / security group …". Absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

/// Body of `POST /connections/unsaved/test` — probe an SSH profile's form
/// values before they are saved (nothing is persisted).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestUnsavedConnectionReq {
    /// Authorizes the caller (workspace Editor); the probe itself is global.
    pub workspace_id: Id,
    /// Only `ssh` — database kinds use `/connections/unsaved/db/test`.
    pub kind: ConnectionKind,
    #[serde(default)]
    pub params: serde_json::Value,
}

/// Connection responses use the domain type (secret_ref is opaque).
pub type ConnectionResp = Connection;
