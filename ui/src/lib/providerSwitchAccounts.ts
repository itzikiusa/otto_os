// Provider & account governance — switcher quota comparison using last
// successful readings, workspace account pinning, independent sign-in vs
// model catalog health probes, affected job identification, job migration &
// account retirement, isolated native login failure attribution, adapter CLI
// executable reporting, native profile vs workspace setting overrides, stable
// aliases across renames, and fallback billing boundary flags
// (OT-04.06, OT-04.07, OT-04.15..04.21, OT-04.25).
import { plural } from './plural.ts';
import { accountIsolationKey } from './providerSwitchHandoff.ts';

// ---------------------------------------------------------------------------
// OT-04.06 — Compare account quotas in the switcher using last successful readings
// ---------------------------------------------------------------------------

export type QuotaFreshness = 'fresh' | 'stale' | 'provider_unavailable' | 'never_read';

export interface AccountQuotaSnapshot {
  provider: string;
  accountId?: string;
  label: string;
  providerAvailable: boolean;
  remainingPct?: number;
  usedUnits?: number;
  limitUnits?: number;
  resetsAtMs?: number;
  lastSuccessfulAtMs?: number;
  lastProbeAttemptedAtMs?: number;
  lastProbeError?: string;
}

export interface AccountQuotaComparisonRow {
  isolationKey: string;
  provider: string;
  accountId?: string;
  label: string;
  freshness: QuotaFreshness;
  remainingPct?: number;
  lastSuccessfulAtMs?: number;
  lastProbeError?: string;
  readingSummary: string;
}

export function recordQuotaProbe(
  snapshot: AccountQuotaSnapshot,
  nowMs: number,
  result:
    | { ok: true; remainingPct: number; usedUnits: number; limitUnits: number; resetsAtMs?: number }
    | { ok: false; error: string },
): AccountQuotaSnapshot {
  if (result.ok) {
    return {
      ...snapshot,
      remainingPct: Math.max(0, Math.min(100, Math.round(result.remainingPct))),
      usedUnits: result.usedUnits,
      limitUnits: result.limitUnits,
      resetsAtMs: result.resetsAtMs,
      lastSuccessfulAtMs: nowMs,
      lastProbeAttemptedAtMs: nowMs,
      lastProbeError: undefined,
    };
  }
  // Keep last successful reading intact on transient error.
  return {
    ...snapshot,
    lastProbeAttemptedAtMs: nowMs,
    lastProbeError: result.error,
  };
}

export function compareAccountQuotas(
  accounts: readonly AccountQuotaSnapshot[],
  nowMs: number,
  staleAfterMs = 5 * 60 * 1000,
): AccountQuotaComparisonRow[] {
  const tierOf = (f: QuotaFreshness): number =>
    f === 'fresh' ? 0 : f === 'stale' ? 1 : f === 'never_read' ? 2 : 3;

  const rows: AccountQuotaComparisonRow[] = accounts.map((acct) => {
    let freshness: QuotaFreshness;
    if (!acct.providerAvailable) {
      freshness = 'provider_unavailable';
    } else if (acct.lastSuccessfulAtMs !== undefined) {
      const age = Math.max(0, nowMs - acct.lastSuccessfulAtMs);
      freshness = acct.lastProbeError || age > Math.max(0, staleAfterMs) ? 'stale' : 'fresh';
    } else {
      freshness = 'never_read';
    }

    let readingSummary: string;
    if (freshness === 'provider_unavailable') {
      readingSummary =
        acct.remainingPct !== undefined
          ? `Unavailable (last successful reading: ${acct.remainingPct}% remaining)`
          : 'Provider unavailable (no prior reading)';
    } else if (acct.remainingPct === undefined) {
      readingSummary = 'No quota reading yet';
    } else if (freshness === 'stale') {
      readingSummary = `${acct.remainingPct}% remaining (last successful reading; refresh stale)`;
    } else {
      readingSummary = `${acct.remainingPct}% remaining`;
    }

    return {
      isolationKey: accountIsolationKey(acct.provider, acct.accountId),
      provider: acct.provider,
      accountId: acct.accountId,
      label: acct.label,
      freshness,
      remainingPct: acct.remainingPct,
      lastSuccessfulAtMs: acct.lastSuccessfulAtMs,
      lastProbeError: acct.lastProbeError,
      readingSummary,
    };
  });

  return rows.sort((a, b) => {
    const aAvail = a.freshness !== 'provider_unavailable' ? 1 : 0;
    const bAvail = b.freshness !== 'provider_unavailable' ? 1 : 0;
    if (bAvail !== aAvail) return bAvail - aAvail;
    const pctDiff = (b.remainingPct ?? -1) - (a.remainingPct ?? -1);
    if (pctDiff !== 0) return pctDiff;
    const tierDiff = tierOf(a.freshness) - tierOf(b.freshness);
    if (tierDiff !== 0) return tierDiff;
    return a.isolationKey.localeCompare(b.isolationKey);
  });
}

// ---------------------------------------------------------------------------
// OT-04.07 — Pin an approved set of accounts to a workspace
// ---------------------------------------------------------------------------

export interface WorkspaceAccountPinPolicy {
  workspaceId: string;
  approvedAccountIds: string[];
  allowDefaultCli: boolean;
  enforceStrict: boolean;
}

export type AccountPinVerdict =
  | 'approved'
  | 'unapproved_blocked'
  | 'unapproved_warning'
  | 'provider_unavailable';

export interface WorkspaceAccountDecision {
  workspaceId: string;
  provider: string;
  accountId?: string;
  label: string;
  verdict: AccountPinVerdict;
  selectable: boolean;
  reason: string;
}

export function evaluateWorkspaceAccountPin(
  policy: WorkspaceAccountPinPolicy,
  provider: string,
  accountId: string | undefined,
  label: string,
  providerAvailable: boolean,
): WorkspaceAccountDecision {
  const id = accountId?.trim() || undefined;
  if (!providerAvailable) {
    return {
      workspaceId: policy.workspaceId,
      provider,
      accountId: id,
      label,
      verdict: 'provider_unavailable',
      selectable: false,
      reason: `Provider '${provider}' is unavailable for workspace '${policy.workspaceId}'.`,
    };
  }
  const hasPins = policy.approvedAccountIds.length > 0;
  const approved = !hasPins
    ? true
    : id
      ? policy.approvedAccountIds.some((allowed) => allowed.trim() === id)
      : policy.allowDefaultCli;

  if (approved) {
    return {
      workspaceId: policy.workspaceId,
      provider,
      accountId: id,
      label,
      verdict: 'approved',
      selectable: true,
      reason: hasPins
        ? `Account '${label}' is pinned as approved for workspace '${policy.workspaceId}'.`
        : `No account pin restriction on workspace '${policy.workspaceId}'.`,
    };
  }
  if (policy.enforceStrict) {
    return {
      workspaceId: policy.workspaceId,
      provider,
      accountId: id,
      label,
      verdict: 'unapproved_blocked',
      selectable: false,
      reason: `Account '${label}' is not in the approved account set pinned to workspace '${policy.workspaceId}'.`,
    };
  }
  return {
    workspaceId: policy.workspaceId,
    provider,
    accountId: id,
    label,
    verdict: 'unapproved_warning',
    selectable: true,
    reason: `Account '${label}' is outside the recommended account set for workspace '${policy.workspaceId}'.`,
  };
}

// ---------------------------------------------------------------------------
// OT-04.15 — Test sign-in separately from model catalog availability
// ---------------------------------------------------------------------------

export type SignInProbeStatus = 'unchecked' | 'signed_in' | 'signed_out' | 'auth_error' | 'provider_unavailable';
export type CatalogProbeStatus =
  | 'available'
  | 'cached_stale'
  | 'empty'
  | 'fetch_error'
  | 'provider_unavailable';

export type AccountHealthComposite =
  | 'healthy'
  | 'unchecked_catalog_cached'
  | 'unchecked'
  | 'signed_in_catalog_unavailable'
  | 'signed_out_catalog_cached'
  | 'signed_out'
  | 'provider_unavailable';

export interface SignInProbeResult {
  status: SignInProbeStatus;
  checkedAtMs: number;
  profileHome?: string;
  detail: string;
}

export interface CatalogProbeResult {
  status: CatalogProbeStatus;
  checkedAtMs: number;
  models: string[];
  detail: string;
}

export interface AccountHealthProbeReport {
  provider: string;
  accountId?: string;
  label: string;
  signIn: SignInProbeResult;
  catalog: CatalogProbeResult;
  composite: AccountHealthComposite;
  canLaunchWithCachedModels: boolean;
  summary: string;
}

export function evaluateAccountHealthProbes(
  provider: string,
  accountId: string | undefined,
  label: string,
  signIn: SignInProbeResult,
  catalog: CatalogProbeResult,
): AccountHealthProbeReport {
  let composite: AccountHealthComposite;
  if (signIn.status === 'provider_unavailable' || catalog.status === 'provider_unavailable') {
    composite = 'provider_unavailable';
  } else if (signIn.status === 'signed_in') {
    composite = catalog.status === 'available' ? 'healthy' : 'signed_in_catalog_unavailable';
  } else if (signIn.status === 'unchecked') {
    composite = catalog.models.length > 0 ? 'unchecked_catalog_cached' : 'unchecked';
  } else if (catalog.models.length > 0) {
    composite = 'signed_out_catalog_cached';
  } else {
    composite = 'signed_out';
  }

  const canLaunchWithCachedModels =
    signIn.status === 'signed_in' &&
    (catalog.status === 'available' || catalog.status === 'cached_stale');

  let summary: string;
  switch (composite) {
    case 'healthy':
      summary = `${label} (${provider}): signed in; model catalog available (${plural(catalog.models.length, 'model')}).`;
      break;
    case 'unchecked_catalog_cached':
      summary = `${label} (${provider}): sign-in not checked yet; ${plural(catalog.models.length, 'cached model')} available.`;
      break;
    case 'unchecked':
      summary = `${label} (${provider}): sign-in not checked yet (${catalog.detail}).`;
      break;
    case 'signed_in_catalog_unavailable':
      summary = `${label} (${provider}): sign-in verified, while model catalog check reported '${catalog.detail}'. Retry catalog refresh without re-signing in.`;
      break;
    case 'signed_out_catalog_cached':
      summary = `${label} (${provider}): sign-in required (${signIn.detail}); ${plural(catalog.models.length, 'cached model')} visible for reference.`;
      break;
    case 'signed_out':
      summary = `${label} (${provider}): not signed in (${signIn.detail}).`;
      break;
    case 'provider_unavailable':
      summary = `${label} (${provider}): provider CLI unavailable (${signIn.detail}).`;
      break;
  }

  return {
    provider,
    accountId,
    label,
    signIn,
    catalog,
    composite,
    canLaunchWithCachedModels,
    summary,
  };
}

export function buildLiveAccountHealthReport(input: {
  provider: string;
  accountId?: string;
  label: string;
  cliAvailable: boolean;
  cliMessage: string;
  signedIn: boolean | null;
  catalogModels: readonly string[];
  catalogFailed: boolean;
  catalogStale?: boolean;
  nowMs?: number;
}): AccountHealthProbeReport {
  const now = input.nowMs ?? Date.now();
  const signIn: SignInProbeResult = !input.cliAvailable
    ? {
        status: 'provider_unavailable',
        checkedAtMs: now,
        detail: input.cliMessage || 'CLI not installed',
      }
    : input.signedIn === true
      ? {
          status: 'signed_in',
          checkedAtMs: now,
          detail: 'Sign-in verified',
        }
      : input.signedIn === false
        ? {
            status: 'signed_out',
            checkedAtMs: now,
            detail: 'Sign-in required',
          }
        : {
            status: 'unchecked',
            checkedAtMs: now,
            detail: 'Not checked yet',
          };

  const catalog: CatalogProbeResult = !input.cliAvailable
    ? {
        status: 'provider_unavailable',
        checkedAtMs: now,
        models: [...input.catalogModels],
        detail: input.cliMessage || 'CLI not installed',
      }
    : input.catalogFailed
      ? {
          status: 'fetch_error',
          checkedAtMs: now,
          models: [...input.catalogModels],
          detail: 'Account catalog refresh failed',
        }
      : input.catalogModels.length === 0
        ? {
            status: 'empty',
            checkedAtMs: now,
            models: [],
            detail: 'No cached models yet',
          }
        : input.catalogStale
          ? {
              status: 'cached_stale',
              checkedAtMs: now,
              models: [...input.catalogModels],
              detail: `${plural(input.catalogModels.length, 'cached model')} (stale)`,
            }
          : {
              status: 'available',
              checkedAtMs: now,
              models: [...input.catalogModels],
              detail: `${plural(input.catalogModels.length, 'model')} available`,
            };

  return evaluateAccountHealthProbes(
    input.provider,
    input.accountId,
    input.label,
    signIn,
    catalog,
  );
}

// ---------------------------------------------------------------------------
// OT-04.16 & OT-04.17 — Affected queued jobs, migration & account retirement
// ---------------------------------------------------------------------------

export type JobKind = 'scheduled_task' | 'queued_prompt' | 'goal_loop' | 'background_run';

export interface AccountBoundJob {
  jobId: string;
  title: string;
  kind: JobKind;
  provider: string;
  accountId: string;
  accountAlias?: string;
  workspaceId: string;
  nextRunAtMs?: number;
  migratedFromAccountId?: string;
}

export type ProfileChangeAction =
  | { action: 'rename'; newDisplayName: string }
  | { action: 'retire' };

export interface AffectedJobEntry {
  jobId: string;
  title: string;
  kind: JobKind;
  workspaceId: string;
  severity: 'display_label_updated_alias_stable' | 'requires_migration_before_retire';
  explanation: string;
}

export interface ProfileChangeImpactReport {
  provider: string;
  accountId: string;
  stableAlias: string;
  action: ProfileChangeAction;
  affectedJobs: AffectedJobEntry[];
  unaffectedJobCount: number;
  blocksImmediateRetirement: boolean;
}

export function identifyAffectedJobsForProfileChange(
  jobs: readonly AccountBoundJob[],
  provider: string,
  accountId: string,
  stableAlias: string,
  action: ProfileChangeAction,
): ProfileChangeImpactReport {
  const affectedJobs: AffectedJobEntry[] = [];
  let unaffectedJobCount = 0;

  for (const job of jobs) {
    const matches =
      job.provider === provider &&
      (job.accountId === accountId || job.accountAlias === stableAlias);
    if (!matches) {
      unaffectedJobCount++;
      continue;
    }
    if (action.action === 'rename') {
      affectedJobs.push({
        jobId: job.jobId,
        title: job.title,
        kind: job.kind,
        workspaceId: job.workspaceId,
        severity: 'display_label_updated_alias_stable',
        explanation: `Job '${job.title}' stays bound via stable alias '${stableAlias}' (display name updates to '${action.newDisplayName}').`,
      });
    } else {
      affectedJobs.push({
        jobId: job.jobId,
        title: job.title,
        kind: job.kind,
        workspaceId: job.workspaceId,
        severity: 'requires_migration_before_retire',
        explanation: `Job '${job.title}' must be migrated to an active isolated account before '${accountId}' can be retired.`,
      });
    }
  }

  return {
    provider,
    accountId,
    stableAlias,
    action,
    affectedJobs,
    unaffectedJobCount,
    blocksImmediateRetirement: action.action === 'retire' && affectedJobs.length > 0,
  };
}

export interface AccountProfileEntry {
  accountId: string;
  provider: string;
  stableAlias: string;
  displayName: string;
  available: boolean;
  status: 'active' | 'retired';
  retiredAtMs?: number;
  migratedToAccountId?: string;
}

export interface JobMigrationRecord {
  jobId: string;
  fromAccountId: string;
  toAccountId: string;
  toAlias: string;
}

export type AccountRetirementResult =
  | {
      ok: true;
      profiles: AccountProfileEntry[];
      jobs: AccountBoundJob[];
      migratedJobs: JobMigrationRecord[];
      retiredAccountId: string;
      migratedToAccountId?: string;
      retiredAtMs: number;
      historyPreserved: true;
    }
  | {
      ok: false;
      code:
        | 'account_not_found'
        | 'already_retired'
        | 'pending_jobs_require_migration'
        | 'target_same_as_source'
        | 'target_not_found'
        | 'target_retired'
        | 'target_unavailable';
      message: string;
      pendingJobIds?: string[];
    };

export function migrateJobsAndRetireAccount(
  profiles: readonly AccountProfileEntry[],
  jobs: readonly AccountBoundJob[],
  retiringAccountId: string,
  migrationTargetId: string | undefined,
  nowMs: number,
): AccountRetirementResult {
  const src = profiles.find((p) => p.accountId === retiringAccountId);
  if (!src) {
    return {
      ok: false,
      code: 'account_not_found',
      message: `Account '${retiringAccountId}' was not found.`,
    };
  }
  if (src.status === 'retired') {
    return {
      ok: false,
      code: 'already_retired',
      message: `Account '${retiringAccountId}' is already retired.`,
    };
  }

  const pendingJobs = jobs.filter(
    (j) =>
      j.provider === src.provider &&
      (j.accountId === retiringAccountId || j.accountAlias === src.stableAlias),
  );

  let target: AccountProfileEntry | undefined;
  if (pendingJobs.length > 0) {
    const targetId = migrationTargetId?.trim();
    if (!targetId) {
      return {
        ok: false,
        code: 'pending_jobs_require_migration',
        message: `Migrate ${plural(pendingJobs.length, 'scheduled job')} before retiring '${src.displayName}'.`,
        pendingJobIds: pendingJobs.map((j) => j.jobId),
      };
    }
    if (targetId === retiringAccountId) {
      return {
        ok: false,
        code: 'target_same_as_source',
        message: 'Choose a different isolated account to receive migrated jobs.',
      };
    }
    target = profiles.find((p) => p.accountId === targetId);
    if (!target) {
      return {
        ok: false,
        code: 'target_not_found',
        message: `Migration target '${targetId}' was not found.`,
      };
    }
    if (target.status === 'retired') {
      return {
        ok: false,
        code: 'target_retired',
        message: `Migration target '${target.displayName}' is already retired.`,
      };
    }
    if (!target.available) {
      return {
        ok: false,
        code: 'target_unavailable',
        message: `Migration target '${target.displayName}' on '${target.provider}' is currently unavailable.`,
      };
    }
  }

  const migratedJobs: JobMigrationRecord[] = [];
  const pendingIds = new Set(pendingJobs.map((j) => j.jobId));
  const nextJobs = jobs.map((j) => {
    if (!pendingIds.has(j.jobId) || !target) return { ...j };
    migratedJobs.push({
      jobId: j.jobId,
      fromAccountId: retiringAccountId,
      toAccountId: target.accountId,
      toAlias: target.stableAlias,
    });
    return {
      ...j,
      provider: target.provider,
      accountId: target.accountId,
      accountAlias: target.stableAlias,
      migratedFromAccountId: retiringAccountId,
    };
  });

  const nextProfiles: AccountProfileEntry[] = profiles.map((p) =>
    p.accountId === retiringAccountId
      ? {
          ...p,
          status: 'retired',
          retiredAtMs: nowMs,
          migratedToAccountId: target?.accountId,
        }
      : { ...p },
  );

  return {
    ok: true,
    profiles: nextProfiles,
    jobs: nextJobs,
    migratedJobs,
    retiredAccountId: retiringAccountId,
    migratedToAccountId: target?.accountId,
    retiredAtMs: nowMs,
    historyPreserved: true,
  };
}

export * from './providerSwitchProfiles.ts';
