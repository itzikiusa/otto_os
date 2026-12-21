// Provider & isolated profile diagnostics — native login failure attribution,
// adapter CLI executable reporting, native profile vs workspace setting
// overrides, stable aliases across renames, and fallback billing boundary flags
// (OT-04.18, OT-04.19, OT-04.20, OT-04.21, OT-04.25).
import { accountIsolationKey } from './providerSwitchHandoff.ts';

// ---------------------------------------------------------------------------
// OT-04.18 — Link native login failures to the correct isolated profile
// ---------------------------------------------------------------------------

export type LoginFailureCategory =
  | 'expired_token'
  | 'keyring_locked'
  | 'enterprise_routing_conflict'
  | 'cli_missing'
  | 'browser_callback_timeout'
  | 'network_error'
  | 'unknown';

export interface NativeLoginFailureRecord {
  failureId: string;
  provider: string;
  accountId: string;
  accountLabel: string;
  profileHomeDir: string;
  envVarName: string;
  cliExecutable: string;
  exitCode?: number;
  sanitizedError: string;
  category: LoginFailureCategory;
  occurredAtMs: number;
  remediation: string;
}

function classifyLoginStderr(stderr: string): LoginFailureCategory {
  const lower = stderr.toLowerCase();
  if (lower.includes('enoent') || lower.includes('command not found') || lower.includes('no such file')) {
    return 'cli_missing';
  }
  if (lower.includes('keyring') || lower.includes('keychain') || lower.includes('secitem')) {
    return 'keyring_locked';
  }
  if (
    lower.includes('base_url') ||
    lower.includes('enterprise') ||
    lower.includes('bedrock') ||
    lower.includes('vertex')
  ) {
    return 'enterprise_routing_conflict';
  }
  if (lower.includes('timeout') || lower.includes('timed out')) return 'browser_callback_timeout';
  if (
    lower.includes('expired') ||
    lower.includes('revoked') ||
    lower.includes('unauthorized') ||
    lower.includes('invalid_grant')
  ) {
    return 'expired_token';
  }
  if (lower.includes('dns') || lower.includes('connection refused') || lower.includes('network')) {
    return 'network_error';
  }
  return 'unknown';
}

function redactSecrets(raw: string): string {
  return raw
    .split(/\s+/)
    .filter(Boolean)
    .map((word) => {
      const lower = word.toLowerCase();
      if (
        lower.startsWith('sk-') ||
        lower.startsWith('ghp_') ||
        lower.startsWith('xoxb-') ||
        lower.includes('token=') ||
        lower.includes('secret=')
      ) {
        return '[REDACTED]';
      }
      return word;
    })
    .join(' ');
}

export function attributeNativeLoginFailure(input: {
  failureId: string;
  provider: string;
  accountId: string;
  accountLabel: string;
  profileHomeDir: string;
  cliExecutable: string;
  exitCode?: number;
  rawStderr: string;
  occurredAtMs: number;
}): NativeLoginFailureRecord {
  const p = input.provider.trim().toLowerCase();
  const envVarName =
    p === 'claude' ? 'CLAUDE_CONFIG_DIR' : p === 'codex' ? 'CODEX_HOME' : 'OTTO_PROVIDER_HOME';
  const category = classifyLoginStderr(input.rawStderr);
  const sanitizedError = redactSecrets(input.rawStderr);

  let remediation: string;
  switch (category) {
    case 'expired_token':
      remediation = `Re-run Sign in for profile '${input.accountLabel}' (${envVarName}=${input.profileHomeDir}). Sibling profiles stay signed in.`;
      break;
    case 'keyring_locked':
      remediation = `Unlock the macOS Keychain for profile '${input.accountLabel}' (${envVarName}=${input.profileHomeDir}) and retry Check sign-in.`;
      break;
    case 'enterprise_routing_conflict':
      remediation = `Clear custom API base URL or enterprise routing env vars for profile '${input.accountLabel}'.`;
      break;
    case 'cli_missing':
      remediation = `Install or configure CLI executable '${input.cliExecutable}' for provider '${input.provider}'.`;
      break;
    case 'browser_callback_timeout':
      remediation = `Browser login timed out for profile '${input.accountLabel}'. Re-open Sign in to complete login.`;
      break;
    case 'network_error':
      remediation = `Check network connectivity and retry Sign in for profile '${input.accountLabel}'.`;
      break;
    default:
      remediation = `Inspect native login output for profile '${input.accountLabel}' (${envVarName}=${input.profileHomeDir}) and retry Sign in.`;
      break;
  }

  return {
    failureId: input.failureId,
    provider: input.provider,
    accountId: input.accountId,
    accountLabel: input.accountLabel,
    profileHomeDir: input.profileHomeDir,
    envVarName,
    cliExecutable: input.cliExecutable,
    exitCode: input.exitCode,
    sanitizedError,
    category,
    occurredAtMs: input.occurredAtMs,
    remediation,
  };
}

// ---------------------------------------------------------------------------
// OT-04.19 — Report the CLI executable actually selected by each adapter
// ---------------------------------------------------------------------------

export interface AdapterExecutableReport {
  provider: string;
  adapterId: string;
  accountId?: string;
  requestedProgram: string;
  resolvedPath?: string;
  resolutionSource: 'explicit_absolute_path' | 'path_lookup' | 'missing';
  available: boolean;
  error?: string;
}

export interface AdapterExecutableSummary {
  availableAdapters: AdapterExecutableReport[];
  unavailableAdapters: AdapterExecutableReport[];
  byKey: Record<string, AdapterExecutableReport>;
}

export function summarizeAdapterExecutables(
  reports: readonly AdapterExecutableReport[],
): AdapterExecutableSummary {
  const availableAdapters: AdapterExecutableReport[] = [];
  const unavailableAdapters: AdapterExecutableReport[] = [];
  const byKey: Record<string, AdapterExecutableReport> = {};

  for (const r of reports) {
    byKey[accountIsolationKey(r.provider, r.accountId)] = r;
    if (r.available && r.resolvedPath) availableAdapters.push(r);
    else unavailableAdapters.push(r);
  }
  return { availableAdapters, unavailableAdapters, byKey };
}

// ---------------------------------------------------------------------------
// OT-04.20 — Show which native profile settings override workspace defaults
// ---------------------------------------------------------------------------

export interface ProfileSettingOverride {
  key: string;
  workspaceDefault?: string;
  nativeProfileValue?: string;
  effectiveValue: string;
  overriddenByProfile: boolean;
  sourceFile: string;
  explanation: string;
}

export interface ProfileOverrideReport {
  workspaceId: string;
  provider: string;
  accountId: string;
  accountLabel: string;
  profileHome: string;
  overrideCount: number;
  entries: ProfileSettingOverride[];
}

export function diffNativeProfileOverrides(input: {
  workspaceId: string;
  provider: string;
  accountId: string;
  accountLabel: string;
  profileHome: string;
  sourceFile: string;
  workspaceDefaults: Record<string, string>;
  nativeProfileSettings: Record<string, string>;
}): ProfileOverrideReport {
  const keys = Array.from(
    new Set([...Object.keys(input.workspaceDefaults), ...Object.keys(input.nativeProfileSettings)]),
  ).sort();
  const entries: ProfileSettingOverride[] = [];
  let overrideCount = 0;

  for (const key of keys) {
    const ws = input.workspaceDefaults[key];
    const native = input.nativeProfileSettings[key];
    if (ws !== undefined && native !== undefined && ws !== native) {
      overrideCount++;
      entries.push({
        key,
        workspaceDefault: ws,
        nativeProfileValue: native,
        effectiveValue: native,
        overriddenByProfile: true,
        sourceFile: input.sourceFile,
        explanation: `Native profile '${input.accountLabel}' overrides workspace default '${ws}' with '${native}' (from ${input.sourceFile}).`,
      });
    } else if (ws === undefined && native !== undefined) {
      overrideCount++;
      entries.push({
        key,
        nativeProfileValue: native,
        effectiveValue: native,
        overriddenByProfile: true,
        sourceFile: input.sourceFile,
        explanation: `Native profile '${input.accountLabel}' sets '${key}=${native}' with no workspace default (from ${input.sourceFile}).`,
      });
    } else {
      const effectiveValue = native ?? ws ?? '';
      entries.push({
        key,
        workspaceDefault: ws,
        nativeProfileValue: native,
        effectiveValue,
        overriddenByProfile: false,
        sourceFile: input.sourceFile,
        explanation:
          native !== undefined
            ? `Native profile '${input.accountLabel}' matches workspace default '${effectiveValue}'.`
            : `Inherited from workspace '${input.workspaceId}' default '${effectiveValue}'.`,
      });
    }
  }

  return {
    workspaceId: input.workspaceId,
    provider: input.provider,
    accountId: input.accountId,
    accountLabel: input.accountLabel,
    profileHome: input.profileHome,
    overrideCount,
    entries,
  };
}

// ---------------------------------------------------------------------------
// OT-04.21 — Keep provider aliases stable when display names change
// ---------------------------------------------------------------------------

export interface ProviderAccountAliasRecord {
  accountId: string;
  provider: string;
  stableAlias: string;
  displayName: string;
  previousDisplayNames: string[];
  updatedAtMs: number;
}

export type AliasRenameOutcome =
  | {
      ok: true;
      records: ProviderAccountAliasRecord[];
      accountId: string;
      stableAlias: string;
      previousDisplayName: string;
      newDisplayName: string;
      aliasUnchanged: true;
    }
  | { ok: false; error: string };

export function renameAccountDisplayName(
  records: readonly ProviderAccountAliasRecord[],
  accountId: string,
  newDisplayName: string,
  nowMs: number,
): AliasRenameOutcome {
  const trimmed = newDisplayName.trim();
  if (!trimmed || [...trimmed].length > 80) {
    return { ok: false, error: 'Display name must be between 1 and 80 characters.' };
  }
  const existing = records.find((r) => r.accountId === accountId);
  if (!existing) {
    return { ok: false, error: `Account '${accountId}' was not found.` };
  }
  const dup = records.some(
    (r) =>
      r.accountId !== accountId &&
      r.provider === existing.provider &&
      r.displayName.toLowerCase() === trimmed.toLowerCase(),
  );
  if (dup) {
    return {
      ok: false,
      error: `Another '${existing.provider}' account already uses display name '${trimmed}'.`,
    };
  }

  const nextRecords = records.map((r) =>
    r.accountId === accountId
      ? {
          ...r,
          displayName: trimmed,
          previousDisplayNames:
            r.displayName !== trimmed
              ? [...r.previousDisplayNames, r.displayName]
              : [...r.previousDisplayNames],
          updatedAtMs: r.displayName !== trimmed ? nowMs : r.updatedAtMs,
        }
      : { ...r },
  );

  return {
    ok: true,
    records: nextRecords,
    accountId: existing.accountId,
    stableAlias: existing.stableAlias,
    previousDisplayName: existing.displayName,
    newDisplayName: trimmed,
    aliasUnchanged: true,
  };
}

export function resolveAccountByAlias(
  records: readonly ProviderAccountAliasRecord[],
  stableAlias: string,
): ProviderAccountAliasRecord | undefined {
  const key = stableAlias.trim();
  return records.find((r) => r.stableAlias === key);
}

// ---------------------------------------------------------------------------
// OT-04.25 — Flag when a fallback would move work to a different billing arrangement
// ---------------------------------------------------------------------------

export type BillingArrangement =
  | { kind: 'subscription'; planName: string }
  | { kind: 'api_pay_per_token'; billingOrg: string }
  | { kind: 'enterprise_contract'; tenant: string }
  | { kind: 'local_free' }
  | { kind: 'unknown' };

export interface FallbackBillingProfile {
  provider: string;
  accountId?: string;
  label: string;
  billing: BillingArrangement;
  available: boolean;
}

export interface FallbackBillingFlag {
  primaryLabel: string;
  fallbackLabel: string;
  crossesBillingBoundary: boolean;
  severity: 'same_billing' | 'notice' | 'requires_confirmation';
  fallbackAvailable: boolean;
  fromBilling: BillingArrangement;
  toBilling: BillingArrangement;
  explanation: string;
}

function billingKey(b: BillingArrangement): string {
  switch (b.kind) {
    case 'subscription':
      return `subscription:${b.planName}`;
    case 'api_pay_per_token':
      return `api:${b.billingOrg}`;
    case 'enterprise_contract':
      return `enterprise:${b.tenant}`;
    case 'local_free':
      return 'local_free';
    case 'unknown':
      return 'unknown';
  }
}

export function describeBillingArrangement(b: BillingArrangement): string {
  switch (b.kind) {
    case 'subscription':
      return `Subscription (${b.planName})`;
    case 'api_pay_per_token':
      return `API pay-per-token (${b.billingOrg})`;
    case 'enterprise_contract':
      return `Enterprise contract (${b.tenant})`;
    case 'local_free':
      return 'Local / zero-cost';
    case 'unknown':
      return 'Unknown billing arrangement';
  }
}

export function evaluateFallbackBilling(
  primary: FallbackBillingProfile,
  fallback: FallbackBillingProfile,
): FallbackBillingFlag {
  const crosses = billingKey(primary.billing) !== billingKey(fallback.billing);
  if (!fallback.available) {
    return {
      primaryLabel: primary.label,
      fallbackLabel: fallback.label,
      crossesBillingBoundary: crosses,
      severity: 'requires_confirmation',
      fallbackAvailable: false,
      fromBilling: primary.billing,
      toBilling: fallback.billing,
      explanation: `Fallback target '${fallback.label}' is unavailable; work stays on '${primary.label}'.`,
    };
  }
  if (!crosses) {
    return {
      primaryLabel: primary.label,
      fallbackLabel: fallback.label,
      crossesBillingBoundary: false,
      severity: 'same_billing',
      fallbackAvailable: true,
      fromBilling: primary.billing,
      toBilling: fallback.billing,
      explanation: `Fallback to '${fallback.label}' stays on the same billing arrangement (${describeBillingArrangement(fallback.billing)}).`,
    };
  }
  const requiresConfirm =
    fallback.billing.kind === 'api_pay_per_token' ||
    primary.billing.kind === 'enterprise_contract' ||
    fallback.billing.kind === 'enterprise_contract' ||
    fallback.billing.kind === 'unknown';

  return {
    primaryLabel: primary.label,
    fallbackLabel: fallback.label,
    crossesBillingBoundary: true,
    severity: requiresConfirm ? 'requires_confirmation' : 'notice',
    fallbackAvailable: true,
    fromBilling: primary.billing,
    toBilling: fallback.billing,
    explanation: `Fallback from '${primary.label}' (${describeBillingArrangement(primary.billing)}) to '${fallback.label}' (${describeBillingArrangement(fallback.billing)}) changes billing arrangement; confirm before moving work.`,
  };
}
