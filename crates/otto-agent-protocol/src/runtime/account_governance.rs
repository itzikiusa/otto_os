//! Account governance, quota comparison, workspace pinning, independent health
//! probes, profile job migration/retirement, isolated login failure attribution,
//! adapter executable reporting, native profile setting diffs, stable aliases,
//! and fallback billing checks (OT-04.06, OT-04.07, OT-04.15..04.21, OT-04.25).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use otto_core::agent_runtime::RuntimeProvider;
use serde::{Deserialize, Serialize};

use crate::driver::{DriverFactory, LaunchContext};

// ---------------------------------------------------------------------------
// OT-04.06 — Compare account quotas in the switcher using last successful readings
// ---------------------------------------------------------------------------

/// Freshness state of an account's last successful quota reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaFreshness {
    Fresh,
    Stale,
    ProviderUnavailable,
    NeverRead,
}

/// Last known quota reading for one isolated account.
///
/// Transient probe errors NEVER wipe `last_successful_*` values; instead they
/// update `last_probe_error` and `last_probe_attempted_at_ms` so the switcher
/// can compare accounts using their last successful readings while clearly
/// flagging staleness.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountQuotaSnapshot {
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub label: String,
    pub provider_available: bool,
    /// Remaining quota percentage in `0..=100` from the last successful probe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_pct: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_units: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_units: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_successful_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_probe_attempted_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_probe_error: Option<String>,
}

impl AccountQuotaSnapshot {
    pub fn isolation_key(&self) -> String {
        match self.account_id.as_deref() {
            Some(id) if !id.trim().is_empty() => format!("{}::{}", self.provider, id.trim()),
            _ => format!("{}::default", self.provider),
        }
    }
}

/// Update `snapshot` after a quota probe attempt without ever erasing its last
/// successful reading on error (OT-04.06).
pub fn record_quota_probe(
    snapshot: &mut AccountQuotaSnapshot,
    now_ms: i64,
    result: Result<(u8, u64, u64, Option<i64>), String>,
) {
    snapshot.last_probe_attempted_at_ms = Some(now_ms);
    match result {
        Ok((remaining_pct, used_units, limit_units, resets_at_ms)) => {
            snapshot.remaining_pct = Some(remaining_pct.min(100));
            snapshot.used_units = Some(used_units);
            snapshot.limit_units = Some(limit_units);
            snapshot.resets_at_ms = resets_at_ms;
            snapshot.last_successful_at_ms = Some(now_ms);
            snapshot.last_probe_error = None;
        }
        Err(err) => {
            // Preserve `remaining_pct`, `used_units`, `limit_units`, and
            // `last_successful_at_ms` from the previous successful probe.
            snapshot.last_probe_error = Some(err);
        }
    }
}

/// Ranked switcher row comparing accounts by their last successful quota reading.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountQuotaComparisonRow {
    pub isolation_key: String,
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub label: String,
    pub freshness: QuotaFreshness,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_pct: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_successful_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_probe_error: Option<String>,
    pub reading_summary: String,
}

/// Compare configured accounts in the switcher using each account's last
/// successful quota reading (OT-04.06).
///
/// Ordering:
/// 1. Available accounts with a reading (highest `remaining_pct` first, fresh
///    before stale on tie).
/// 2. Available accounts with no reading yet.
/// 3. Unavailable providers (preserving last successful reading if present).
pub fn compare_account_quotas(
    accounts: &[AccountQuotaSnapshot],
    now_ms: i64,
    stale_after_ms: i64,
) -> Vec<AccountQuotaComparisonRow> {
    let mut rows: Vec<(u8, AccountQuotaComparisonRow)> = accounts
        .iter()
        .map(|acct| {
            let freshness = if !acct.provider_available {
                QuotaFreshness::ProviderUnavailable
            } else if let Some(ts) = acct.last_successful_at_ms {
                let age = now_ms.saturating_sub(ts);
                if acct.last_probe_error.is_some() || age > stale_after_ms.max(0) {
                    QuotaFreshness::Stale
                } else {
                    QuotaFreshness::Fresh
                }
            } else {
                QuotaFreshness::NeverRead
            };

            let tier = match freshness {
                QuotaFreshness::Fresh => 0,
                QuotaFreshness::Stale => 1,
                QuotaFreshness::NeverRead => 2,
                QuotaFreshness::ProviderUnavailable => 3,
            };

            let reading_summary = match (freshness, acct.remaining_pct) {
                (QuotaFreshness::Fresh, Some(pct)) => format!("{pct}% remaining"),
                (QuotaFreshness::Stale, Some(pct)) => {
                    format!("{pct}% remaining (last successful reading; refresh stale)")
                }
                (QuotaFreshness::ProviderUnavailable, Some(pct)) => {
                    format!("Unavailable (last successful reading: {pct}% remaining)")
                }
                (QuotaFreshness::ProviderUnavailable, None) => {
                    "Provider unavailable (no prior reading)".into()
                }
                (_, None) => "No quota reading yet".into(),
                (QuotaFreshness::NeverRead, Some(pct)) => format!("{pct}% remaining"),
            };

            (
                tier,
                AccountQuotaComparisonRow {
                    isolation_key: acct.isolation_key(),
                    provider: acct.provider.clone(),
                    account_id: acct.account_id.clone(),
                    label: acct.label.clone(),
                    freshness,
                    remaining_pct: acct.remaining_pct,
                    last_successful_at_ms: acct.last_successful_at_ms,
                    last_probe_error: acct.last_probe_error.clone(),
                    reading_summary,
                },
            )
        })
        .collect();

    rows.sort_by(|(t_a, a), (t_b, b)| {
        let a_avail = a.freshness != QuotaFreshness::ProviderUnavailable;
        let b_avail = b.freshness != QuotaFreshness::ProviderUnavailable;
        b_avail
            .cmp(&a_avail)
            .then_with(|| {
                b.remaining_pct
                    .unwrap_or(0)
                    .cmp(&a.remaining_pct.unwrap_or(0))
            })
            .then_with(|| t_a.cmp(t_b))
            .then_with(|| a.isolation_key.cmp(&b.isolation_key))
    });

    rows.into_iter().map(|(_, r)| r).collect()
}

// ---------------------------------------------------------------------------
// OT-04.07 — Pin an approved set of accounts to a workspace
// ---------------------------------------------------------------------------

/// Policy pinning an approved set of isolated accounts to a workspace (OT-04.07).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceAccountPinPolicy {
    pub workspace_id: String,
    /// Approved account IDs (empty = no restriction pinned).
    #[serde(default)]
    pub approved_account_ids: Vec<String>,
    /// Whether the default CLI login (account_id = None) is also approved.
    #[serde(default)]
    pub allow_default_cli: bool,
    /// When true, selecting an unapproved account is blocked rather than merely warned.
    #[serde(default = "default_true")]
    pub enforce_strict: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountPinVerdict {
    Approved,
    UnapprovedBlocked,
    UnapprovedWarning,
    ProviderUnavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceAccountDecision {
    pub workspace_id: String,
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub label: String,
    pub verdict: AccountPinVerdict,
    pub selectable: bool,
    pub reason: String,
}

/// Evaluate whether an account is permitted under a workspace's pinned account
/// policy (OT-04.07).
pub fn evaluate_workspace_account_pin(
    policy: &WorkspaceAccountPinPolicy,
    provider: &str,
    account_id: Option<&str>,
    label: &str,
    provider_available: bool,
) -> WorkspaceAccountDecision {
    let trimmed_id = account_id.map(str::trim).filter(|s| !s.is_empty());
    if !provider_available {
        return WorkspaceAccountDecision {
            workspace_id: policy.workspace_id.clone(),
            provider: provider.to_string(),
            account_id: trimmed_id.map(str::to_string),
            label: label.to_string(),
            verdict: AccountPinVerdict::ProviderUnavailable,
            selectable: false,
            reason: format!(
                "Provider '{provider}' is unavailable for workspace '{}'.",
                policy.workspace_id
            ),
        };
    }

    let has_pins = !policy.approved_account_ids.is_empty();
    let approved = if !has_pins {
        true
    } else {
        match trimmed_id {
            Some(id) => policy
                .approved_account_ids
                .iter()
                .any(|allowed| allowed.trim() == id),
            None => policy.allow_default_cli,
        }
    };

    if approved {
        WorkspaceAccountDecision {
            workspace_id: policy.workspace_id.clone(),
            provider: provider.to_string(),
            account_id: trimmed_id.map(str::to_string),
            label: label.to_string(),
            verdict: AccountPinVerdict::Approved,
            selectable: true,
            reason: if has_pins {
                format!(
                    "Account '{label}' is pinned as approved for workspace '{}'.",
                    policy.workspace_id
                )
            } else {
                format!(
                    "No account pin restriction on workspace '{}'.",
                    policy.workspace_id
                )
            },
        }
    } else if policy.enforce_strict {
        WorkspaceAccountDecision {
            workspace_id: policy.workspace_id.clone(),
            provider: provider.to_string(),
            account_id: trimmed_id.map(str::to_string),
            label: label.to_string(),
            verdict: AccountPinVerdict::UnapprovedBlocked,
            selectable: false,
            reason: format!(
                "Account '{label}' is not in the approved account set pinned to workspace '{}'.",
                policy.workspace_id
            ),
        }
    } else {
        WorkspaceAccountDecision {
            workspace_id: policy.workspace_id.clone(),
            provider: provider.to_string(),
            account_id: trimmed_id.map(str::to_string),
            label: label.to_string(),
            verdict: AccountPinVerdict::UnapprovedWarning,
            selectable: true,
            reason: format!(
                "Account '{label}' is outside the workspace '{}' recommended account set.",
                policy.workspace_id
            ),
        }
    }
}

// ---------------------------------------------------------------------------
// OT-04.15 — Test sign-in separately from model catalog availability
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignInProbeStatus {
    SignedIn,
    SignedOut,
    AuthError,
    ProviderUnavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignInProbeResult {
    pub status: SignInProbeStatus,
    pub checked_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_home: Option<String>,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CatalogProbeStatus {
    Available,
    CachedStale,
    Empty,
    FetchError,
    ProviderUnavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogProbeResult {
    pub status: CatalogProbeStatus,
    pub checked_at_ms: i64,
    pub model_count: usize,
    #[serde(default)]
    pub models: Vec<String>,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountHealthComposite {
    Healthy,
    SignedInCatalogUnavailable,
    SignedOutCatalogCached,
    SignedOut,
    ProviderUnavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountProbeReport {
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub label: String,
    pub sign_in: SignInProbeResult,
    pub catalog: CatalogProbeResult,
    pub composite: AccountHealthComposite,
    pub can_launch_with_cached_models: bool,
    pub summary: String,
}

/// Evaluate sign-in status and model catalog availability as two independent
/// probes so an auth failure is never conflated with a catalog fetch failure
/// (OT-04.15).
pub fn evaluate_account_health_probes(
    provider: &str,
    account_id: Option<&str>,
    label: &str,
    sign_in: SignInProbeResult,
    catalog: CatalogProbeResult,
) -> AccountProbeReport {
    let composite = if sign_in.status == SignInProbeStatus::ProviderUnavailable
        || catalog.status == CatalogProbeStatus::ProviderUnavailable
    {
        AccountHealthComposite::ProviderUnavailable
    } else if sign_in.status == SignInProbeStatus::SignedIn {
        match catalog.status {
            CatalogProbeStatus::Available => AccountHealthComposite::Healthy,
            CatalogProbeStatus::CachedStale
            | CatalogProbeStatus::Empty
            | CatalogProbeStatus::FetchError => AccountHealthComposite::SignedInCatalogUnavailable,
            CatalogProbeStatus::ProviderUnavailable => AccountHealthComposite::ProviderUnavailable,
        }
    } else if catalog.model_count > 0 {
        AccountHealthComposite::SignedOutCatalogCached
    } else {
        AccountHealthComposite::SignedOut
    };

    let can_launch_with_cached_models = sign_in.status == SignInProbeStatus::SignedIn
        && matches!(
            catalog.status,
            CatalogProbeStatus::Available | CatalogProbeStatus::CachedStale
        );

    let summary = match composite {
        AccountHealthComposite::Healthy => format!(
            "{label} ({provider}): signed in; model catalog available ({} model(s)).",
            catalog.model_count
        ),
        AccountHealthComposite::SignedInCatalogUnavailable => format!(
            "{label} ({provider}): sign-in verified, but model catalog check failed ({}). Retry catalog refresh without re-signing in.",
            catalog.detail
        ),
        AccountHealthComposite::SignedOutCatalogCached => format!(
            "{label} ({provider}): sign-in required ({}); {} cached model(s) stay visible for reference.",
            sign_in.detail, catalog.model_count
        ),
        AccountHealthComposite::SignedOut => {
            format!("{label} ({provider}): not signed in ({}).", sign_in.detail)
        }
        AccountHealthComposite::ProviderUnavailable => format!(
            "{label} ({provider}): provider CLI unavailable ({}).",
            sign_in.detail
        ),
    };

    AccountProbeReport {
        provider: provider.to_string(),
        account_id: account_id.map(str::to_string),
        label: label.to_string(),
        sign_in,
        catalog,
        composite,
        can_launch_with_cached_models,
        summary,
    }
}

// ---------------------------------------------------------------------------
// OT-04.16 & OT-04.17 — Identify affected queued jobs & migrate before retiring
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobKind {
    ScheduledTask,
    QueuedPrompt,
    GoalLoop,
    BackgroundRun,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountBoundJob {
    pub job_id: String,
    pub title: String,
    pub kind: JobKind,
    pub provider: String,
    pub account_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_alias: Option<String>,
    pub workspace_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_run_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub migrated_from_account_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ProfileChangeAction {
    Rename { new_display_name: String },
    Retire,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobImpactSeverity {
    DisplayLabelUpdatedAliasStable,
    RequiresMigrationBeforeRetire,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AffectedJobEntry {
    pub job_id: String,
    pub title: String,
    pub kind: JobKind,
    pub provider: String,
    pub account_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_alias: Option<String>,
    pub workspace_id: String,
    pub severity: JobImpactSeverity,
    pub explanation: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileChangeImpactReport {
    pub provider: String,
    pub account_id: String,
    pub stable_alias: String,
    pub action: ProfileChangeAction,
    pub affected_jobs: Vec<AffectedJobEntry>,
    pub unaffected_job_count: usize,
    pub blocks_immediate_retirement: bool,
}

/// Identify all queued/scheduled jobs referencing `account_id` or `stable_alias`
/// that would be affected by renaming or retiring the profile (OT-04.16).
pub fn identify_affected_jobs(
    jobs: &[AccountBoundJob],
    provider: &str,
    account_id: &str,
    stable_alias: &str,
    action: ProfileChangeAction,
) -> ProfileChangeImpactReport {
    let mut affected = Vec::new();
    let mut unaffected = 0usize;

    for job in jobs {
        let matches_account = job.provider == provider
            && (job.account_id == account_id || job.account_alias.as_deref() == Some(stable_alias));
        if !matches_account {
            unaffected += 1;
            continue;
        }
        let (severity, explanation) = match &action {
            ProfileChangeAction::Rename { new_display_name } => (
                JobImpactSeverity::DisplayLabelUpdatedAliasStable,
                format!(
                    "Job '{}' stays bound via stable alias '{stable_alias}' (display name updates to '{new_display_name}').",
                    job.title
                ),
            ),
            ProfileChangeAction::Retire => (
                JobImpactSeverity::RequiresMigrationBeforeRetire,
                format!(
                    "Job '{}' must be migrated to an active isolated account before '{account_id}' can be retired.",
                    job.title
                ),
            ),
        };
        affected.push(AffectedJobEntry {
            job_id: job.job_id.clone(),
            title: job.title.clone(),
            kind: job.kind,
            provider: job.provider.clone(),
            account_id: job.account_id.clone(),
            account_alias: job.account_alias.clone(),
            workspace_id: job.workspace_id.clone(),
            severity,
            explanation,
        });
    }

    let blocks_immediate_retirement =
        matches!(action, ProfileChangeAction::Retire) && !affected.is_empty();

    ProfileChangeImpactReport {
        provider: provider.to_string(),
        account_id: account_id.to_string(),
        stable_alias: stable_alias.to_string(),
        action,
        affected_jobs: affected,
        unaffected_job_count: unaffected,
        blocks_immediate_retirement,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountLifecycleStatus {
    Active,
    Retired,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountProfileEntry {
    pub account_id: String,
    pub provider: String,
    pub stable_alias: String,
    pub display_name: String,
    pub available: bool,
    pub status: AccountLifecycleStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retired_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub migrated_to_account_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobMigrationRecord {
    pub job_id: String,
    pub from_account_id: String,
    pub to_account_id: String,
    pub to_alias: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountRetirementReceipt {
    pub retired_account_id: String,
    pub provider: String,
    pub migrated_to_account_id: Option<String>,
    pub migrated_jobs: Vec<JobMigrationRecord>,
    pub retired_at_ms: i64,
    pub history_preserved: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "error", rename_all = "snake_case")]
pub enum AccountRetirementError {
    AccountNotFound {
        account_id: String,
    },
    AlreadyRetired {
        account_id: String,
    },
    TargetAccountNotFound {
        target_account_id: String,
    },
    TargetAccountUnavailable {
        target_account_id: String,
        reason: String,
    },
    TargetAccountRetired {
        target_account_id: String,
    },
    TargetSameAsSource {
        account_id: String,
    },
    PendingJobsRequireMigration {
        pending_job_ids: Vec<String>,
    },
}

/// Migrate all scheduled/queued jobs from `retiring_account_id` to
/// `migration_target_id` (required whenever any active job references the
/// retiring account) and then retire the source account (OT-04.17).
///
/// Historical sessions remain untouched and attributed to the retired account.
pub fn migrate_jobs_and_retire_account(
    profiles: &mut [AccountProfileEntry],
    jobs: &mut [AccountBoundJob],
    retiring_account_id: &str,
    migration_target_id: Option<&str>,
    now_ms: i64,
) -> Result<AccountRetirementReceipt, AccountRetirementError> {
    let source_idx = profiles
        .iter()
        .position(|p| p.account_id == retiring_account_id)
        .ok_or_else(|| AccountRetirementError::AccountNotFound {
            account_id: retiring_account_id.to_string(),
        })?;
    if profiles[source_idx].status == AccountLifecycleStatus::Retired {
        return Err(AccountRetirementError::AlreadyRetired {
            account_id: retiring_account_id.to_string(),
        });
    }
    let source_provider = profiles[source_idx].provider.clone();
    let source_alias = profiles[source_idx].stable_alias.clone();

    let pending_indices: Vec<usize> = jobs
        .iter()
        .enumerate()
        .filter(|(_, j)| {
            j.provider == source_provider
                && (j.account_id == retiring_account_id
                    || j.account_alias.as_deref() == Some(source_alias.as_str()))
        })
        .map(|(i, _)| i)
        .collect();

    let mut migrated_jobs = Vec::new();
    let mut resolved_target_id: Option<String> = None;

    if !pending_indices.is_empty() {
        let Some(target_id) = migration_target_id.map(str::trim).filter(|s| !s.is_empty()) else {
            return Err(AccountRetirementError::PendingJobsRequireMigration {
                pending_job_ids: pending_indices
                    .iter()
                    .map(|&i| jobs[i].job_id.clone())
                    .collect(),
            });
        };
        if target_id == retiring_account_id {
            return Err(AccountRetirementError::TargetSameAsSource {
                account_id: retiring_account_id.to_string(),
            });
        }
        let target = profiles
            .iter()
            .find(|p| p.account_id == target_id)
            .ok_or_else(|| AccountRetirementError::TargetAccountNotFound {
                target_account_id: target_id.to_string(),
            })?;
        if target.status == AccountLifecycleStatus::Retired {
            return Err(AccountRetirementError::TargetAccountRetired {
                target_account_id: target_id.to_string(),
            });
        }
        if !target.available {
            return Err(AccountRetirementError::TargetAccountUnavailable {
                target_account_id: target_id.to_string(),
                reason: format!(
                    "Target account '{}' on provider '{}' is currently unavailable.",
                    target.display_name, target.provider
                ),
            });
        }
        let target_provider = target.provider.clone();
        let target_alias = target.stable_alias.clone();
        let target_id_owned = target.account_id.clone();

        for idx in pending_indices {
            let job = &mut jobs[idx];
            job.migrated_from_account_id = Some(retiring_account_id.to_string());
            job.provider = target_provider.clone();
            job.account_id = target_id_owned.clone();
            job.account_alias = Some(target_alias.clone());
            migrated_jobs.push(JobMigrationRecord {
                job_id: job.job_id.clone(),
                from_account_id: retiring_account_id.to_string(),
                to_account_id: target_id_owned.clone(),
                to_alias: target_alias.clone(),
            });
        }
        resolved_target_id = Some(target_id_owned);
    }

    profiles[source_idx].status = AccountLifecycleStatus::Retired;
    profiles[source_idx].retired_at_ms = Some(now_ms);
    profiles[source_idx].migrated_to_account_id = resolved_target_id.clone();

    Ok(AccountRetirementReceipt {
        retired_account_id: retiring_account_id.to_string(),
        provider: source_provider,
        migrated_to_account_id: resolved_target_id,
        migrated_jobs,
        retired_at_ms: now_ms,
        history_preserved: true,
    })
}

// ---------------------------------------------------------------------------
// OT-04.18 — Link native login failures to the correct isolated profile
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoginFailureCategory {
    ExpiredToken,
    KeyringLocked,
    EnterpriseRoutingConflict,
    CliMissing,
    BrowserCallbackTimeout,
    NetworkError,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeLoginFailureRecord {
    pub failure_id: String,
    pub provider: String,
    pub account_id: String,
    pub account_label: String,
    pub profile_home_dir: String,
    pub env_var_name: String,
    pub cli_executable: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    pub sanitized_error: String,
    pub category: LoginFailureCategory,
    pub occurred_at_ms: i64,
    pub remediation: String,
}

fn classify_login_stderr(stderr: &str) -> LoginFailureCategory {
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("enoent")
        || lower.contains("command not found")
        || lower.contains("no such file")
    {
        LoginFailureCategory::CliMissing
    } else if lower.contains("keyring") || lower.contains("keychain") || lower.contains("secitem") {
        LoginFailureCategory::KeyringLocked
    } else if lower.contains("base_url")
        || lower.contains("enterprise")
        || lower.contains("bedrock")
        || lower.contains("vertex")
    {
        LoginFailureCategory::EnterpriseRoutingConflict
    } else if lower.contains("timeout") || lower.contains("timed out") {
        LoginFailureCategory::BrowserCallbackTimeout
    } else if lower.contains("expired")
        || lower.contains("revoked")
        || lower.contains("unauthorized")
        || lower.contains("invalid_grant")
    {
        LoginFailureCategory::ExpiredToken
    } else if lower.contains("dns")
        || lower.contains("connection refused")
        || lower.contains("network")
    {
        LoginFailureCategory::NetworkError
    } else {
        LoginFailureCategory::Unknown
    }
}

fn redact_sensitive_tokens(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for (idx, word) in raw.split_whitespace().enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        let lower = word.to_ascii_lowercase();
        if lower.starts_with("sk-")
            || lower.starts_with("ghp_")
            || lower.starts_with("xoxb-")
            || lower.starts_with("bearer=")
            || lower.contains("token=")
            || lower.contains("secret=")
        {
            out.push_str("[REDACTED]");
        } else {
            out.push_str(word);
        }
    }
    out
}

/// Bind a native CLI login failure to the exact isolated profile that executed
/// it, redacting any secret material and leaving sibling profiles unaffected
/// (OT-04.18).
#[allow(clippy::too_many_arguments)]
pub fn attribute_native_login_failure(
    failure_id: impl Into<String>,
    provider: &str,
    account_id: &str,
    account_label: &str,
    profile_home_dir: &str,
    cli_executable: &str,
    exit_code: Option<i32>,
    raw_stderr: &str,
    occurred_at_ms: i64,
) -> NativeLoginFailureRecord {
    let env_var_name = match provider.trim().to_ascii_lowercase().as_str() {
        "claude" => "CLAUDE_CONFIG_DIR",
        "codex" => "CODEX_HOME",
        _ => "OTTO_PROVIDER_HOME",
    }
    .to_string();

    let category = classify_login_stderr(raw_stderr);
    let sanitized_error = redact_sensitive_tokens(raw_stderr);
    let remediation = match category {
        LoginFailureCategory::ExpiredToken => format!(
            "Re-run native Sign in for profile '{account_label}' ({env_var_name}={profile_home_dir}). Other profiles are unaffected."
        ),
        LoginFailureCategory::KeyringLocked => format!(
            "Unlock the macOS Keychain for profile '{account_label}' ({env_var_name}={profile_home_dir}) and retry Check sign-in."
        ),
        LoginFailureCategory::EnterpriseRoutingConflict => format!(
            "Clear custom API base URL / enterprise routing env vars before signing in to isolated profile '{account_label}'."
        ),
        LoginFailureCategory::CliMissing => format!(
            "Install or configure CLI executable '{cli_executable}' for provider '{provider}'."
        ),
        LoginFailureCategory::BrowserCallbackTimeout => format!(
            "Browser login timed out for profile '{account_label}'. Re-open Sign in and complete the callback."
        ),
        LoginFailureCategory::NetworkError => format!(
            "Check network connectivity and retry login for profile '{account_label}'."
        ),
        LoginFailureCategory::Unknown => format!(
            "Inspect native login output for profile '{account_label}' ({env_var_name}={profile_home_dir}) and retry Sign in."
        ),
    };

    NativeLoginFailureRecord {
        failure_id: failure_id.into(),
        provider: provider.to_string(),
        account_id: account_id.to_string(),
        account_label: account_label.to_string(),
        profile_home_dir: profile_home_dir.to_string(),
        env_var_name,
        cli_executable: cli_executable.to_string(),
        exit_code,
        sanitized_error,
        category,
        occurred_at_ms,
        remediation,
    }
}

// ---------------------------------------------------------------------------
// OT-04.19 — Report the CLI executable actually selected by each adapter
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutableResolutionSource {
    ExplicitAbsolutePath,
    PathLookup,
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdapterExecutableReport {
    pub provider: String,
    pub adapter_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub requested_program: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_path: Option<String>,
    pub resolution_source: ExecutableResolutionSource,
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn find_in_search_paths(program: &str, search_paths: &[PathBuf]) -> Option<PathBuf> {
    let p = Path::new(program);
    if p.is_absolute() || program.contains(std::path::MAIN_SEPARATOR) {
        return p.is_file().then(|| p.to_path_buf());
    }
    for dir in search_paths {
        let candidate = dir.join(program);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Inspect the actual CLI executable selected by spawn preparation — preferring
/// any configured custom command override over the driver's default program —
/// and resolve its concrete path on `search_paths` (OT-04.19).
pub fn report_configured_adapter_executable(
    drivers: &dyn DriverFactory,
    provider: RuntimeProvider,
    adapter_id: Option<&str>,
    account_id: Option<&str>,
    configured_program: Option<&str>,
    search_paths: &[PathBuf],
) -> AdapterExecutableReport {
    let id = adapter_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| provider.as_str())
        .to_string();

    let requested =
        if let Some(custom) = configured_program.map(str::trim).filter(|s| !s.is_empty()) {
            custom.to_string()
        } else {
            let Some(driver) = drivers.create(provider) else {
                return AdapterExecutableReport {
                    provider: provider.as_str().to_string(),
                    adapter_id: id,
                    account_id: account_id.map(str::to_string),
                    requested_program: String::new(),
                    resolved_path: None,
                    resolution_source: ExecutableResolutionSource::Missing,
                    available: false,
                    error: Some(format!(
                        "No structured driver registered for provider '{}'.",
                        provider.as_str()
                    )),
                };
            };
            let ctx = LaunchContext {
                session_id: "executable-probe".into(),
                cwd: ".".into(),
                model: None,
                resume: None,
                sandboxed: false,
                access_mode: otto_core::agent_runtime::RuntimeAccessMode::ApprovalRequired,
                mcp_servers: Vec::new(),
            };
            driver.launch(&ctx).program
        };

    let p = Path::new(&requested);
    if p.is_absolute() || requested.contains(std::path::MAIN_SEPARATOR) {
        if p.is_file() {
            return AdapterExecutableReport {
                provider: provider.as_str().to_string(),
                adapter_id: id,
                account_id: account_id.map(str::to_string),
                requested_program: requested.clone(),
                resolved_path: Some(requested),
                resolution_source: ExecutableResolutionSource::ExplicitAbsolutePath,
                available: true,
                error: None,
            };
        }
        return AdapterExecutableReport {
            provider: provider.as_str().to_string(),
            adapter_id: id,
            account_id: account_id.map(str::to_string),
            requested_program: requested.clone(),
            resolved_path: None,
            resolution_source: ExecutableResolutionSource::Missing,
            available: false,
            error: Some(format!(
                "Configured CLI executable '{requested}' does not exist."
            )),
        };
    }

    if let Some(found) = find_in_search_paths(&requested, search_paths) {
        AdapterExecutableReport {
            provider: provider.as_str().to_string(),
            adapter_id: id,
            account_id: account_id.map(str::to_string),
            requested_program: requested,
            resolved_path: Some(found.display().to_string()),
            resolution_source: ExecutableResolutionSource::PathLookup,
            available: true,
            error: None,
        }
    } else {
        AdapterExecutableReport {
            provider: provider.as_str().to_string(),
            adapter_id: id,
            account_id: account_id.map(str::to_string),
            requested_program: requested.clone(),
            resolved_path: None,
            resolution_source: ExecutableResolutionSource::Missing,
            available: false,
            error: Some(format!(
                "CLI executable '{requested}' was not found in configured search paths."
            )),
        }
    }
}

/// Inspect the [`crate::driver::LaunchSpec::program`] produced by a driver
/// factory and resolve the actual CLI executable path on `search_paths`
/// (OT-04.19).
pub fn report_adapter_executable(
    drivers: &dyn DriverFactory,
    provider: RuntimeProvider,
    adapter_id: Option<&str>,
    account_id: Option<&str>,
    search_paths: &[PathBuf],
) -> AdapterExecutableReport {
    report_configured_adapter_executable(
        drivers,
        provider,
        adapter_id,
        account_id,
        None,
        search_paths,
    )
}

/// Report the selected CLI executable for every built-in provider adapter
/// (OT-04.19).
pub fn report_all_adapter_executables(
    drivers: &dyn DriverFactory,
    search_paths: &[PathBuf],
) -> Vec<AdapterExecutableReport> {
    RuntimeProvider::ALL
        .iter()
        .map(|&p| report_adapter_executable(drivers, p, None, None, search_paths))
        .collect()
}

// ---------------------------------------------------------------------------
// OT-04.20 — Show which native profile settings override workspace defaults
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileSettingOverride {
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_default: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_profile_value: Option<String>,
    pub effective_value: String,
    pub overridden_by_profile: bool,
    pub source_file: String,
    pub explanation: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileOverrideReport {
    pub workspace_id: String,
    pub provider: String,
    pub account_id: String,
    pub account_label: String,
    pub profile_home: String,
    pub override_count: usize,
    pub entries: Vec<ProfileSettingOverride>,
}

/// Compare workspace defaults against an isolated native profile's settings
/// (`CLAUDE_CONFIG_DIR` / `CODEX_HOME`) and surface every setting overridden
/// by the native profile (OT-04.20).
pub fn diff_native_profile_overrides(
    workspace_id: &str,
    provider: &str,
    account_id: &str,
    account_label: &str,
    workspace_defaults: &BTreeMap<String, String>,
    profile: &ProfileNonSecretSettings,
) -> ProfileOverrideReport {
    let ProfileNonSecretSettings {
        profile_home,
        source_file,
        values: native_profile_settings,
    } = profile;
    let mut keys: BTreeSet<&String> = BTreeSet::new();
    keys.extend(workspace_defaults.keys());
    keys.extend(native_profile_settings.keys());

    let mut entries = Vec::with_capacity(keys.len());
    let mut override_count = 0usize;

    for key in keys {
        let ws = workspace_defaults.get(key).cloned();
        let native = native_profile_settings.get(key).cloned();
        let (effective_value, overridden_by_profile, explanation) = match (&ws, &native) {
            (Some(w), Some(n)) if w != n => {
                override_count += 1;
                (
                    n.clone(),
                    true,
                    format!(
                        "Native profile '{account_label}' overrides workspace default '{w}' with '{n}' (from {source_file})."
                    ),
                )
            }
            (Some(w), Some(_)) => (
                w.clone(),
                false,
                format!("Native profile '{account_label}' matches workspace default '{w}'."),
            ),
            (None, Some(n)) => {
                override_count += 1;
                (
                    n.clone(),
                    true,
                    format!(
                        "Native profile '{account_label}' sets '{key}={n}' with no workspace default (from {source_file})."
                    ),
                )
            }
            (Some(w), None) => (
                w.clone(),
                false,
                format!("Inherited from workspace '{workspace_id}' default '{w}'."),
            ),
            (None, None) => unreachable!(),
        };

        entries.push(ProfileSettingOverride {
            key: key.clone(),
            workspace_default: ws,
            native_profile_value: native,
            effective_value,
            overridden_by_profile,
            source_file: source_file.to_string(),
            explanation,
        });
    }

    ProfileOverrideReport {
        workspace_id: workspace_id.to_string(),
        provider: provider.to_string(),
        account_id: account_id.to_string(),
        account_label: account_label.to_string(),
        profile_home: profile_home.to_string(),
        override_count,
        entries,
    }
}

// ---------------------------------------------------------------------------
// OT-04.21 — Keep provider aliases stable when display names change
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderAccountAliasRecord {
    pub account_id: String,
    pub provider: String,
    /// Immutable slug used by scripts, workflows, workspace pins, and jobs.
    pub stable_alias: String,
    pub display_name: String,
    #[serde(default)]
    pub previous_display_names: Vec<String>,
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AliasRenameResult {
    pub account_id: String,
    pub stable_alias: String,
    pub previous_display_name: String,
    pub new_display_name: String,
    pub alias_unchanged: bool,
}

/// Rename a provider account's human-facing display name while guaranteeing
/// `stable_alias` and `account_id` stay strictly invariant (OT-04.21).
pub fn rename_account_display_name(
    records: &mut [ProviderAccountAliasRecord],
    account_id: &str,
    new_display_name: &str,
    now_ms: i64,
) -> Result<AliasRenameResult, String> {
    let trimmed = new_display_name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 80 {
        return Err("Display name must be between 1 and 80 characters.".into());
    }
    let idx = records
        .iter()
        .position(|r| r.account_id == account_id)
        .ok_or_else(|| format!("Account '{account_id}' not found."))?;
    let provider = records[idx].provider.clone();
    let duplicate = records.iter().enumerate().any(|(i, r)| {
        i != idx && r.provider == provider && r.display_name.eq_ignore_ascii_case(trimmed)
    });
    if duplicate {
        return Err(format!(
            "Another '{provider}' account already uses display name '{trimmed}'."
        ));
    }

    let rec = &mut records[idx];
    let old_name = rec.display_name.clone();
    let alias_before = rec.stable_alias.clone();
    if old_name != trimmed {
        rec.previous_display_names.push(old_name.clone());
        rec.display_name = trimmed.to_string();
        rec.updated_at_ms = now_ms;
    }

    Ok(AliasRenameResult {
        account_id: rec.account_id.clone(),
        stable_alias: rec.stable_alias.clone(),
        previous_display_name: old_name,
        new_display_name: rec.display_name.clone(),
        alias_unchanged: rec.stable_alias == alias_before,
    })
}

/// Resolve an account by its immutable `stable_alias` (even after any number of
/// display-name changes) (OT-04.21).
pub fn resolve_account_by_alias<'a>(
    records: &'a [ProviderAccountAliasRecord],
    stable_alias: &str,
) -> Option<&'a ProviderAccountAliasRecord> {
    let key = stable_alias.trim();
    records.iter().find(|r| r.stable_alias == key)
}

// ---------------------------------------------------------------------------
// OT-04.25 — Flag when a fallback would move work to a different billing arrangement
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BillingArrangement {
    Subscription { plan_name: String },
    ApiPayPerToken { billing_org: String },
    EnterpriseContract { tenant: String },
    LocalFree,
    Unknown,
}

impl BillingArrangement {
    pub fn describe(&self) -> String {
        match self {
            Self::Subscription { plan_name } => format!("Subscription ({plan_name})"),
            Self::ApiPayPerToken { billing_org } => format!("API pay-per-token ({billing_org})"),
            Self::EnterpriseContract { tenant } => format!("Enterprise contract ({tenant})"),
            Self::LocalFree => "Local / zero-cost".into(),
            Self::Unknown => "Unknown billing arrangement".into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BillingBoundarySeverity {
    SameBilling,
    Notice,
    RequiresConfirmation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FallbackBillingProfile {
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub label: String,
    pub billing: BillingArrangement,
    pub available: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FallbackBillingFlag {
    pub primary_label: String,
    pub fallback_label: String,
    pub crosses_billing_boundary: bool,
    pub severity: BillingBoundarySeverity,
    pub fallback_available: bool,
    pub from_billing: BillingArrangement,
    pub to_billing: BillingArrangement,
    pub explanation: String,
}

/// Evaluate whether falling back from `primary` to `fallback` crosses a billing
/// arrangement boundary (e.g. flat subscription → API pay-per-token, or
/// personal → enterprise contract) (OT-04.25).
pub fn evaluate_fallback_billing(
    primary: &FallbackBillingProfile,
    fallback: &FallbackBillingProfile,
) -> FallbackBillingFlag {
    if !fallback.available {
        return FallbackBillingFlag {
            primary_label: primary.label.clone(),
            fallback_label: fallback.label.clone(),
            crosses_billing_boundary: primary.billing != fallback.billing,
            severity: BillingBoundarySeverity::RequiresConfirmation,
            fallback_available: false,
            from_billing: primary.billing.clone(),
            to_billing: fallback.billing.clone(),
            explanation: format!(
                "Fallback target '{}' is currently unavailable; cannot fail over from '{}'.",
                fallback.label, primary.label
            ),
        };
    }

    if primary.billing == fallback.billing {
        return FallbackBillingFlag {
            primary_label: primary.label.clone(),
            fallback_label: fallback.label.clone(),
            crosses_billing_boundary: false,
            severity: BillingBoundarySeverity::SameBilling,
            fallback_available: true,
            from_billing: primary.billing.clone(),
            to_billing: fallback.billing.clone(),
            explanation: format!(
                "Fallback to '{}' stays on the same billing arrangement ({}).",
                fallback.label,
                fallback.billing.describe()
            ),
        };
    }

    let severity = match (&primary.billing, &fallback.billing) {
        (_, BillingArrangement::ApiPayPerToken { .. })
        | (BillingArrangement::EnterpriseContract { .. }, _)
        | (_, BillingArrangement::EnterpriseContract { .. })
        | (_, BillingArrangement::Unknown) => BillingBoundarySeverity::RequiresConfirmation,
        _ => BillingBoundarySeverity::Notice,
    };

    let explanation = format!(
        "Fallback from '{}' ({}) to '{}' ({}) changes billing arrangement; confirm before moving work.",
        primary.label,
        primary.billing.describe(),
        fallback.label,
        fallback.billing.describe()
    );

    FallbackBillingFlag {
        primary_label: primary.label.clone(),
        fallback_label: fallback.label.clone(),
        crosses_billing_boundary: true,
        severity,
        fallback_available: true,
        from_billing: primary.billing.clone(),
        to_billing: fallback.billing.clone(),
        explanation,
    }
}

// ---------------------------------------------------------------------------
// Durable runtime account governance store (OT-04.06..04.25)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfiguredAdapterEntry {
    pub adapter_id: String,
    pub provider: RuntimeProvider,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configured_program: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProfileNonSecretSettings {
    pub profile_home: String,
    pub source_file: String,
    pub values: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AccountGovernanceState {
    #[serde(default)]
    pub quotas: BTreeMap<String, AccountQuotaSnapshot>,
    #[serde(default)]
    pub workspace_pins: BTreeMap<String, WorkspaceAccountPinPolicy>,
    #[serde(default)]
    pub profiles: Vec<AccountProfileEntry>,
    #[serde(default)]
    pub jobs: Vec<AccountBoundJob>,
    #[serde(default)]
    pub retirement_receipts: Vec<AccountRetirementReceipt>,
    #[serde(default)]
    pub login_failures: BTreeMap<String, NativeLoginFailureRecord>,
    #[serde(default)]
    pub configured_adapters: BTreeMap<String, ConfiguredAdapterEntry>,
    #[serde(default)]
    pub workspace_defaults: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(default)]
    pub profile_settings: BTreeMap<String, ProfileNonSecretSettings>,
    #[serde(default)]
    pub aliases: Vec<ProviderAccountAliasRecord>,
    #[serde(default)]
    pub latency_samples: Vec<super::provider_negotiation::FirstUsefulResponseSample>,
    #[serde(default)]
    pub billing_arrangements: BTreeMap<String, BillingArrangement>,
    /// Per-account configured MCP servers keyed by `isolation_key(provider, account_id)` (OT-04.14).
    #[serde(default)]
    pub account_mcp_servers: BTreeMap<String, Vec<String>>,
}

fn is_secret_setting_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower.contains("secret")
        || lower.contains("token")
        || lower.contains("password")
        || lower.contains("api_key")
        || lower.contains("apikey")
        || lower.contains("credential")
        || lower.contains("auth_header")
        || lower.contains("private_key")
}

fn sanitize_non_secret_map(raw: BTreeMap<String, String>) -> BTreeMap<String, String> {
    raw.into_iter()
        .filter(|(k, _)| !is_secret_setting_key(k))
        .collect()
}

pub fn isolation_key(provider: &str, account_id: Option<&str>) -> String {
    match account_id {
        Some(id) if !id.trim().is_empty() => format!("{}::{}", provider.trim(), id.trim()),
        _ => format!("{}::default", provider.trim()),
    }
}

/// Durable thread-safe store owned by [`super::AgentRuntime`] that backs
/// workspace account pins, quota snapshots, profile aliases, retirement +
/// job migration, login failure diagnostics, adapter command overrides,
/// non-secret settings diffs, latency samples, and billing arrangements.
pub struct AccountGovernanceStore {
    path: Option<PathBuf>,
    state: std::sync::RwLock<AccountGovernanceState>,
}

impl AccountGovernanceStore {
    pub fn open(path: Option<PathBuf>) -> Self {
        let loaded = path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|raw| serde_json::from_str::<AccountGovernanceState>(&raw).ok())
            .unwrap_or_default();
        Self {
            path,
            state: std::sync::RwLock::new(loaded),
        }
    }

    pub fn in_memory() -> Self {
        Self::open(None)
    }

    fn persist_locked(&self, state: &AccountGovernanceState) {
        let Some(ref path) = self.path else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(state) {
            let tmp = path.with_extension("json.tmp");
            if std::fs::write(&tmp, json).is_ok() {
                let _ = std::fs::rename(&tmp, path);
            }
        }
    }

    pub fn snapshot(&self) -> AccountGovernanceState {
        self.state.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    // --- OT-04.06: Quotas ---
    pub fn record_quota_probe(
        &self,
        provider: &str,
        account_id: Option<&str>,
        label: &str,
        provider_available: bool,
        now_ms: i64,
        result: Result<(u8, u64, u64, Option<i64>), String>,
    ) -> AccountQuotaSnapshot {
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        let key = isolation_key(provider, account_id);
        let entry = st
            .quotas
            .entry(key)
            .or_insert_with(|| AccountQuotaSnapshot {
                provider: provider.to_string(),
                account_id: account_id.map(str::to_string),
                label: label.to_string(),
                provider_available,
                remaining_pct: None,
                used_units: None,
                limit_units: None,
                resets_at_ms: None,
                last_successful_at_ms: None,
                last_probe_attempted_at_ms: None,
                last_probe_error: None,
            });
        entry.provider_available = provider_available;
        if !label.trim().is_empty() {
            entry.label = label.to_string();
        }
        record_quota_probe(entry, now_ms, result);
        let out = entry.clone();
        self.persist_locked(&st);
        out
    }

    pub fn compare_quotas(
        &self,
        now_ms: i64,
        stale_after_ms: i64,
    ) -> Vec<AccountQuotaComparisonRow> {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let all: Vec<AccountQuotaSnapshot> = st.quotas.values().cloned().collect();
        compare_account_quotas(&all, now_ms, stale_after_ms)
    }

    // --- OT-04.07: Workspace pins ---
    pub fn set_workspace_pin_policy(&self, policy: WorkspaceAccountPinPolicy) {
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        st.workspace_pins
            .insert(policy.workspace_id.clone(), policy);
        self.persist_locked(&st);
    }

    pub fn workspace_pin_policy(&self, workspace_id: &str) -> Option<WorkspaceAccountPinPolicy> {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        st.workspace_pins.get(workspace_id).cloned()
    }

    pub fn check_workspace_account_admission(
        &self,
        workspace_id: &str,
        provider: &str,
        account_id: Option<&str>,
        provider_available: bool,
    ) -> Option<WorkspaceAccountDecision> {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let policy = st.workspace_pins.get(workspace_id)?;
        let label = self.label_for_locked(&st, provider, account_id);
        Some(evaluate_workspace_account_pin(
            policy,
            provider,
            account_id,
            &label,
            provider_available,
        ))
    }

    // --- OT-04.16, OT-04.17, OT-04.21: Profiles, jobs, aliases, retirement ---
    pub fn upsert_profile(&self, profile: AccountProfileEntry) {
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = st
            .profiles
            .iter_mut()
            .find(|p| p.account_id == profile.account_id)
        {
            *existing = profile.clone();
        } else {
            st.profiles.push(profile.clone());
        }
        if !st
            .aliases
            .iter()
            .any(|a| a.account_id == profile.account_id)
        {
            st.aliases.push(ProviderAccountAliasRecord {
                account_id: profile.account_id.clone(),
                provider: profile.provider.clone(),
                stable_alias: profile.stable_alias.clone(),
                display_name: profile.display_name.clone(),
                previous_display_names: Vec::new(),
                updated_at_ms: chrono::Utc::now().timestamp_millis(),
            });
        }
        self.persist_locked(&st);
    }

    pub fn register_job(&self, job: AccountBoundJob) {
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = st.jobs.iter_mut().find(|j| j.job_id == job.job_id) {
            *existing = job;
        } else {
            st.jobs.push(job);
        }
        self.persist_locked(&st);
    }

    pub fn jobs(&self) -> Vec<AccountBoundJob> {
        self.state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .jobs
            .clone()
    }

    pub fn identify_impact(
        &self,
        provider: &str,
        account_id: &str,
        extra_jobs: &[AccountBoundJob],
        action: ProfileChangeAction,
    ) -> ProfileChangeImpactReport {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let stable_alias = st
            .aliases
            .iter()
            .find(|a| a.account_id == account_id)
            .map(|a| a.stable_alias.clone())
            .or_else(|| {
                st.profiles
                    .iter()
                    .find(|p| p.account_id == account_id)
                    .map(|p| p.stable_alias.clone())
            })
            .unwrap_or_else(|| account_id.to_string());
        let mut combined = st.jobs.clone();
        for job in extra_jobs {
            if !combined
                .iter()
                .any(|existing| existing.job_id == job.job_id)
            {
                combined.push(job.clone());
            }
        }
        identify_affected_jobs(&combined, provider, account_id, &stable_alias, action)
    }

    pub fn migrate_and_retire(
        &self,
        retiring_account_id: &str,
        target_account_id: &str,
        now_ms: i64,
    ) -> Result<AccountRetirementReceipt, AccountRetirementError> {
        let target = (!target_account_id.trim().is_empty()).then_some(target_account_id.trim());
        self.migrate_and_retire_opt(retiring_account_id, target, now_ms)
    }

    /// Migrate bound jobs (when `target_account_id` is provided) and retire
    /// `retiring_account_id` (allowing `None` when no active jobs require migration,
    /// OT-04.17).
    pub fn migrate_and_retire_opt(
        &self,
        retiring_account_id: &str,
        target_account_id: Option<&str>,
        now_ms: i64,
    ) -> Result<AccountRetirementReceipt, AccountRetirementError> {
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        let AccountGovernanceState {
            profiles,
            jobs,
            retirement_receipts,
            ..
        } = &mut *st;
        let receipt = migrate_jobs_and_retire_account(
            profiles,
            jobs,
            retiring_account_id,
            target_account_id,
            now_ms,
        )?;
        retirement_receipts.push(receipt.clone());
        self.persist_locked(&st);
        Ok(receipt)
    }

    /// Configure the MCP servers available to a specific `(provider, account_id)`
    /// for child-agent tool availability comparison (OT-04.14).
    pub fn set_account_mcp_servers(
        &self,
        provider: &str,
        account_id: Option<&str>,
        servers: Vec<String>,
    ) {
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        st.account_mcp_servers
            .insert(isolation_key(provider, account_id), servers);
        self.persist_locked(&st);
    }

    /// Read explicitly configured MCP servers for `(provider, account_id)` (OT-04.14).
    pub fn account_mcp_servers(
        &self,
        provider: &str,
        account_id: Option<&str>,
    ) -> Option<Vec<String>> {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        st.account_mcp_servers
            .get(&isolation_key(provider, account_id))
            .cloned()
    }

    pub fn rename_display_name(
        &self,
        account_id: &str,
        new_display_name: &str,
        now_ms: i64,
    ) -> Result<AliasRenameResult, String> {
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        let result =
            rename_account_display_name(&mut st.aliases, account_id, new_display_name, now_ms)?;
        if let Some(p) = st.profiles.iter_mut().find(|p| p.account_id == account_id) {
            p.display_name = result.new_display_name.clone();
        }
        self.persist_locked(&st);
        Ok(result)
    }

    pub fn resolve_alias(&self, stable_alias: &str) -> Option<ProviderAccountAliasRecord> {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        resolve_account_by_alias(&st.aliases, stable_alias).cloned()
    }

    pub fn account_labels_map(&self) -> std::collections::HashMap<String, String> {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let mut out = std::collections::HashMap::new();
        for p in &st.profiles {
            out.insert(p.account_id.clone(), p.display_name.clone());
        }
        for a in &st.aliases {
            out.insert(a.account_id.clone(), a.display_name.clone());
        }
        out
    }

    fn label_for_locked(
        &self,
        st: &AccountGovernanceState,
        provider: &str,
        account_id: Option<&str>,
    ) -> String {
        if let Some(id) = account_id.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(a) = st.aliases.iter().find(|a| a.account_id == id) {
                return a.display_name.clone();
            }
            if let Some(p) = st.profiles.iter().find(|p| p.account_id == id) {
                return p.display_name.clone();
            }
            return id.to_string();
        }
        format!("{provider} (Default)")
    }

    pub fn label_for(&self, provider: &str, account_id: Option<&str>) -> String {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        self.label_for_locked(&st, provider, account_id)
    }

    // --- OT-04.18: Login failure attribution ---
    #[allow(clippy::too_many_arguments)]
    pub fn record_login_failure(
        &self,
        failure_id: &str,
        provider: &str,
        account_id: &str,
        account_label: Option<&str>,
        profile_home_dir: &str,
        cli_executable: &str,
        exit_code: Option<i32>,
        raw_stderr: &str,
        occurred_at_ms: i64,
    ) -> NativeLoginFailureRecord {
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        let label = account_label
            .map(str::to_string)
            .unwrap_or_else(|| self.label_for_locked(&st, provider, Some(account_id)));
        let record = attribute_native_login_failure(
            failure_id,
            provider,
            account_id,
            &label,
            profile_home_dir,
            cli_executable,
            exit_code,
            raw_stderr,
            occurred_at_ms,
        );
        st.login_failures
            .insert(isolation_key(provider, Some(account_id)), record.clone());
        self.persist_locked(&st);
        record
    }

    pub fn login_failure_for(
        &self,
        provider: &str,
        account_id: &str,
    ) -> Option<NativeLoginFailureRecord> {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        st.login_failures
            .get(&isolation_key(provider, Some(account_id)))
            .cloned()
    }

    pub fn clear_login_failure(&self, provider: &str, account_id: &str) {
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        if st
            .login_failures
            .remove(&isolation_key(provider, Some(account_id)))
            .is_some()
        {
            self.persist_locked(&st);
        }
    }

    // --- OT-04.19: Custom adapter command registration ---
    pub fn register_adapter_command(&self, entry: ConfiguredAdapterEntry) {
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        let key = format!(
            "{}::{}",
            entry.adapter_id,
            entry.account_id.as_deref().unwrap_or("default")
        );
        st.configured_adapters.insert(key, entry);
        self.persist_locked(&st);
    }

    pub fn configured_adapters(&self) -> Vec<ConfiguredAdapterEntry> {
        self.state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .configured_adapters
            .values()
            .cloned()
            .collect()
    }

    // --- OT-04.20: Non-secret workspace defaults vs native profile overrides ---
    pub fn set_workspace_defaults(&self, workspace_id: &str, defaults: BTreeMap<String, String>) {
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        st.workspace_defaults
            .insert(workspace_id.to_string(), sanitize_non_secret_map(defaults));
        self.persist_locked(&st);
    }

    pub fn set_profile_settings(
        &self,
        provider: &str,
        account_id: &str,
        profile_home: &str,
        source_file: &str,
        values: BTreeMap<String, String>,
    ) {
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        st.profile_settings.insert(
            isolation_key(provider, Some(account_id)),
            ProfileNonSecretSettings {
                profile_home: profile_home.to_string(),
                source_file: source_file.to_string(),
                values: sanitize_non_secret_map(values),
            },
        );
        self.persist_locked(&st);
    }

    pub fn profile_override_diff(
        &self,
        workspace_id: &str,
        provider: &str,
        account_id: &str,
    ) -> ProfileOverrideReport {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let ws_defaults = st
            .workspace_defaults
            .get(workspace_id)
            .cloned()
            .unwrap_or_default();
        let mut prof = st
            .profile_settings
            .get(&isolation_key(provider, Some(account_id)))
            .cloned()
            .unwrap_or_default();
        let label = self.label_for_locked(&st, provider, Some(account_id));
        if prof.source_file.is_empty() {
            prof.source_file = format!("{}/config", prof.profile_home);
        }
        diff_native_profile_overrides(
            workspace_id,
            provider,
            account_id,
            &label,
            &ws_defaults,
            &prof,
        )
    }

    // --- OT-04.23: Time-to-first-useful-response samples ---
    pub fn record_latency_sample(
        &self,
        sample: super::provider_negotiation::FirstUsefulResponseSample,
    ) {
        const MAX_SAMPLES: usize = 2048;
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        st.latency_samples.push(sample);
        if st.latency_samples.len() > MAX_SAMPLES {
            let drain = st.latency_samples.len() - MAX_SAMPLES;
            st.latency_samples.drain(0..drain);
        }
        self.persist_locked(&st);
    }

    pub fn compare_latency(
        &self,
        configured: &[super::provider_negotiation::ConfiguredProviderSlot],
    ) -> Vec<super::provider_negotiation::ProviderLatencySummary> {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        super::provider_negotiation::compare_time_to_first_useful_response(
            configured,
            &st.latency_samples,
        )
    }

    // --- OT-04.25: Billing arrangement resolution ---
    pub fn set_billing_arrangement(
        &self,
        provider: &str,
        account_id: Option<&str>,
        billing: BillingArrangement,
    ) {
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        st.billing_arrangements
            .insert(isolation_key(provider, account_id), billing);
        self.persist_locked(&st);
    }

    pub fn billing_profile_for(
        &self,
        provider: &str,
        account_id: Option<&str>,
        available: bool,
    ) -> FallbackBillingProfile {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let key = isolation_key(provider, account_id);
        let billing = st
            .billing_arrangements
            .get(&key)
            .cloned()
            .unwrap_or_else(|| {
                if account_id.is_some_and(|a| !a.trim().is_empty()) {
                    BillingArrangement::Subscription {
                        plan_name: format!("{provider} subscription"),
                    }
                } else {
                    match provider.trim().to_ascii_lowercase().as_str() {
                        "claude" | "codex" => BillingArrangement::Subscription {
                            plan_name: format!("{provider} default login"),
                        },
                        "pi" | "opencode" => BillingArrangement::ApiPayPerToken {
                            billing_org: format!("{provider} api"),
                        },
                        _ => BillingArrangement::Unknown,
                    }
                }
            });
        let label = self.label_for_locked(&st, provider, account_id);
        FallbackBillingProfile {
            provider: provider.to_string(),
            account_id: account_id.map(str::to_string),
            label,
            billing,
            available,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ot_04_06_quota_comparison_preserves_last_successful_readings_across_errors() {
        let mut work = AccountQuotaSnapshot {
            provider: "claude".into(),
            account_id: Some("acct-work".into()),
            label: "Work".into(),
            provider_available: true,
            remaining_pct: None,
            used_units: None,
            limit_units: None,
            resets_at_ms: None,
            last_successful_at_ms: None,
            last_probe_attempted_at_ms: None,
            last_probe_error: None,
        };
        let mut personal = AccountQuotaSnapshot {
            provider: "claude".into(),
            account_id: Some("acct-personal".into()),
            label: "Personal".into(),
            provider_available: true,
            remaining_pct: None,
            used_units: None,
            limit_units: None,
            resets_at_ms: None,
            last_successful_at_ms: None,
            last_probe_attempted_at_ms: None,
            last_probe_error: None,
        };
        let unavail = AccountQuotaSnapshot {
            provider: "grok".into(),
            account_id: None,
            label: "Grok CLI".into(),
            provider_available: false,
            remaining_pct: Some(90),
            used_units: Some(10),
            limit_units: Some(100),
            resets_at_ms: None,
            last_successful_at_ms: Some(1_000),
            last_probe_attempted_at_ms: Some(2_000),
            last_probe_error: Some("binary missing".into()),
        };

        record_quota_probe(&mut work, 10_000, Ok((35, 65, 100, Some(20_000))));
        record_quota_probe(&mut personal, 10_000, Ok((82, 18, 100, Some(20_000))));
        // Transient refresh error on Personal must keep 82% reading!
        record_quota_probe(&mut personal, 12_000, Err("rate limited".into()));

        let compared = compare_account_quotas(&[work, personal, unavail], 12_500, 60_000);
        assert_eq!(compared[0].account_id.as_deref(), Some("acct-personal"));
        assert_eq!(compared[0].remaining_pct, Some(82));
        assert_eq!(compared[0].freshness, QuotaFreshness::Stale);
        assert_eq!(compared[1].account_id.as_deref(), Some("acct-work"));
        assert_eq!(compared[1].remaining_pct, Some(35));
        assert_eq!(compared[1].freshness, QuotaFreshness::Fresh);
        assert_eq!(compared[2].provider, "grok");
        assert_eq!(compared[2].freshness, QuotaFreshness::ProviderUnavailable);
        assert_eq!(compared[2].remaining_pct, Some(90));
    }

    #[test]
    fn ot_04_07_workspace_pinning_approves_pinned_and_blocks_unpinned_or_unavailable() {
        let policy = WorkspaceAccountPinPolicy {
            workspace_id: "ws-prod".into(),
            approved_account_ids: vec!["acct-work".into()],
            allow_default_cli: false,
            enforce_strict: true,
        };
        let work =
            evaluate_workspace_account_pin(&policy, "claude", Some("acct-work"), "Work", true);
        let personal = evaluate_workspace_account_pin(
            &policy,
            "claude",
            Some("acct-personal"),
            "Personal",
            true,
        );
        let grok = evaluate_workspace_account_pin(&policy, "grok", None, "Grok", false);

        assert_eq!(work.verdict, AccountPinVerdict::Approved);
        assert!(work.selectable);
        assert_eq!(personal.verdict, AccountPinVerdict::UnapprovedBlocked);
        assert!(!personal.selectable);
        assert_eq!(grok.verdict, AccountPinVerdict::ProviderUnavailable);
        assert!(!grok.selectable);
    }

    #[test]
    fn ot_04_15_sign_in_and_catalog_probes_are_independent() {
        let work_report = evaluate_account_health_probes(
            "codex",
            Some("acct-work"),
            "Work",
            SignInProbeResult {
                status: SignInProbeStatus::SignedIn,
                checked_at_ms: 1000,
                profile_home: Some("/profiles/work".into()),
                detail: "valid session".into(),
            },
            CatalogProbeResult {
                status: CatalogProbeStatus::FetchError,
                checked_at_ms: 1005,
                model_count: 0,
                models: vec![],
                detail: "catalog endpoint 503".into(),
            },
        );
        assert_eq!(
            work_report.composite,
            AccountHealthComposite::SignedInCatalogUnavailable
        );
        assert!(!work_report.can_launch_with_cached_models);

        let personal_report = evaluate_account_health_probes(
            "codex",
            Some("acct-personal"),
            "Personal",
            SignInProbeResult {
                status: SignInProbeStatus::SignedOut,
                checked_at_ms: 1000,
                profile_home: Some("/profiles/personal".into()),
                detail: "token expired".into(),
            },
            CatalogProbeResult {
                status: CatalogProbeStatus::CachedStale,
                checked_at_ms: 1005,
                model_count: 2,
                models: vec!["gpt-5-codex".into(), "gpt-4o".into()],
                detail: "cached 2 models".into(),
            },
        );
        assert_eq!(
            personal_report.composite,
            AccountHealthComposite::SignedOutCatalogCached
        );
    }

    #[test]
    fn ot_04_16_and_04_17_affected_jobs_migration_and_retirement() {
        let mut profiles = vec![
            AccountProfileEntry {
                account_id: "acct-work".into(),
                provider: "claude".into(),
                stable_alias: "claude-work".into(),
                display_name: "Work".into(),
                available: true,
                status: AccountLifecycleStatus::Active,
                retired_at_ms: None,
                migrated_to_account_id: None,
            },
            AccountProfileEntry {
                account_id: "acct-personal".into(),
                provider: "claude".into(),
                stable_alias: "claude-personal".into(),
                display_name: "Personal".into(),
                available: true,
                status: AccountLifecycleStatus::Active,
                retired_at_ms: None,
                migrated_to_account_id: None,
            },
            AccountProfileEntry {
                account_id: "acct-grok".into(),
                provider: "grok".into(),
                stable_alias: "grok-main".into(),
                display_name: "Grok".into(),
                available: false,
                status: AccountLifecycleStatus::Active,
                retired_at_ms: None,
                migrated_to_account_id: None,
            },
        ];
        let mut jobs = vec![
            AccountBoundJob {
                job_id: "job-1".into(),
                title: "Nightly PR audit".into(),
                kind: JobKind::ScheduledTask,
                provider: "claude".into(),
                account_id: "acct-work".into(),
                account_alias: Some("claude-work".into()),
                workspace_id: "ws-1".into(),
                next_run_at_ms: Some(50_000),
                migrated_from_account_id: None,
            },
            AccountBoundJob {
                job_id: "job-2".into(),
                title: "Personal digest".into(),
                kind: JobKind::ScheduledTask,
                provider: "claude".into(),
                account_id: "acct-personal".into(),
                account_alias: Some("claude-personal".into()),
                workspace_id: "ws-1".into(),
                next_run_at_ms: Some(60_000),
                migrated_from_account_id: None,
            },
        ];

        let impact = identify_affected_jobs(
            &jobs,
            "claude",
            "acct-work",
            "claude-work",
            ProfileChangeAction::Retire,
        );
        assert_eq!(impact.affected_jobs.len(), 1);
        assert_eq!(impact.unaffected_job_count, 1);
        assert!(impact.blocks_immediate_retirement);

        // Retiring without a migration target is refused.
        let err = migrate_jobs_and_retire_account(&mut profiles, &mut jobs, "acct-work", None, 99)
            .unwrap_err();
        assert_eq!(
            err,
            AccountRetirementError::PendingJobsRequireMigration {
                pending_job_ids: vec!["job-1".into()]
            }
        );

        // Retiring into an unavailable provider is refused.
        let unavail_err = migrate_jobs_and_retire_account(
            &mut profiles,
            &mut jobs,
            "acct-work",
            Some("acct-grok"),
            99,
        )
        .unwrap_err();
        assert!(matches!(
            unavail_err,
            AccountRetirementError::TargetAccountUnavailable { .. }
        ));

        // Migrating to active isolated account succeeds and preserves job-2 untouched.
        let receipt = migrate_jobs_and_retire_account(
            &mut profiles,
            &mut jobs,
            "acct-work",
            Some("acct-personal"),
            100,
        )
        .unwrap();
        assert_eq!(receipt.migrated_jobs.len(), 1);
        assert_eq!(jobs[0].account_id, "acct-personal");
        assert_eq!(
            jobs[0].migrated_from_account_id.as_deref(),
            Some("acct-work")
        );
        assert_eq!(jobs[1].migrated_from_account_id, None);
        assert_eq!(profiles[0].status, AccountLifecycleStatus::Retired);
        assert!(receipt.history_preserved);
    }

    #[test]
    fn ot_04_18_19_20_21_25_login_attribution_cli_report_overrides_aliases_and_billing() {
        // OT-04.18
        let failure = attribute_native_login_failure(
            "fail-1",
            "claude",
            "acct-work",
            "Work",
            "/data/profiles/claude-work",
            "/usr/local/bin/claude",
            Some(1),
            "Unauthorized: token expired sk-ant-secret12345",
            2_000,
        );
        assert_eq!(failure.account_id, "acct-work");
        assert_eq!(failure.env_var_name, "CLAUDE_CONFIG_DIR");
        assert_eq!(failure.category, LoginFailureCategory::ExpiredToken);
        assert!(!failure.sanitized_error.contains("sk-ant-secret12345"));
        assert!(failure.sanitized_error.contains("[REDACTED]"));

        // OT-04.19
        let drivers = crate::default_drivers();
        let reports = report_all_adapter_executables(drivers.as_ref(), &[]);
        assert_eq!(reports.len(), RuntimeProvider::ALL.len());
        let claude_rep = reports.iter().find(|r| r.provider == "claude").unwrap();
        assert_eq!(claude_rep.requested_program, "claude");
        assert!(!claude_rep.available); // empty search_paths -> missing

        // OT-04.20
        let mut ws_defaults = BTreeMap::new();
        ws_defaults.insert("model".into(), "claude-sonnet-4".into());
        ws_defaults.insert("effort".into(), "medium".into());
        let mut work_native = BTreeMap::new();
        work_native.insert("model".into(), "claude-opus-4".into());
        work_native.insert("effort".into(), "medium".into());
        let diff = diff_native_profile_overrides(
            "ws-1",
            "claude",
            "acct-work",
            "Work",
            &ws_defaults,
            &ProfileNonSecretSettings {
                profile_home: "/data/profiles/claude-work".into(),
                source_file: "settings.json".into(),
                values: work_native,
            },
        );
        assert_eq!(diff.override_count, 1);
        assert!(diff.entries.iter().any(|e| e.key == "model"
            && e.overridden_by_profile
            && e.effective_value == "claude-opus-4"));

        // OT-04.21
        let mut aliases = vec![
            ProviderAccountAliasRecord {
                account_id: "acct-work".into(),
                provider: "claude".into(),
                stable_alias: "claude-work".into(),
                display_name: "Work".into(),
                previous_display_names: vec![],
                updated_at_ms: 100,
            },
            ProviderAccountAliasRecord {
                account_id: "acct-personal".into(),
                provider: "claude".into(),
                stable_alias: "claude-personal".into(),
                display_name: "Personal".into(),
                previous_display_names: vec![],
                updated_at_ms: 100,
            },
        ];
        let renamed =
            rename_account_display_name(&mut aliases, "acct-work", "Work Enterprise", 200).unwrap();
        assert!(renamed.alias_unchanged);
        assert_eq!(renamed.stable_alias, "claude-work");
        assert_eq!(
            resolve_account_by_alias(&aliases, "claude-work")
                .unwrap()
                .display_name,
            "Work Enterprise"
        );

        // OT-04.25
        let sub = FallbackBillingProfile {
            provider: "claude".into(),
            account_id: Some("acct-work".into()),
            label: "Work Sub".into(),
            billing: BillingArrangement::Subscription {
                plan_name: "Claude Max".into(),
            },
            available: true,
        };
        let api = FallbackBillingProfile {
            provider: "codex".into(),
            account_id: Some("acct-api".into()),
            label: "API Key".into(),
            billing: BillingArrangement::ApiPayPerToken {
                billing_org: "acme-eng".into(),
            },
            available: true,
        };
        let flag = evaluate_fallback_billing(&sub, &api);
        assert!(flag.crosses_billing_boundary);
        assert_eq!(flag.severity, BillingBoundarySeverity::RequiresConfirmation);
    }
}
