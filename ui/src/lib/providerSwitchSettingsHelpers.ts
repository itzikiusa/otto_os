// Pure & API helpers extracted from Settings › AgentAccounts.svelte so
// AgentAccounts stays well under 800 LOC and every governance wire call is
// directly unit-testable (OT-04.06, OT-04.16, OT-04.17, OT-04.18, OT-04.21, OT-04.25).

import {
  compareAccountQuotas,
  evaluateWorkspaceAccountPin,
  recordQuotaProbe,
  type AccountBoundJob,
  type AccountQuotaSnapshot,
  type WorkspaceAccountPinPolicy,
} from './providerSwitchAccounts.ts';
import { accountIsolationKey } from './providerSwitchHandoff.ts';
import type { BillingArrangement } from './providerSwitchProfiles.ts';

export type ApiGetFn = <T>(path: string) => Promise<T>;
export type ApiPostFn = <T>(path: string, body?: unknown) => Promise<T>;

export interface ServerQuotaRow {
  provider: string;
  account_id?: string | null;
  label: string;
  freshness: string;
  remaining_pct?: number | null;
  used_units?: number | null;
  limit_units?: number | null;
  resets_at_ms?: number | null;
  last_successful_at_ms?: number | null;
  last_probe_error?: string | null;
}

/** Hydrate a server quota comparison row into an `AccountQuotaSnapshot`,
 *  ALWAYS retaining `remaining_pct` / `last_successful_at_ms` even when
 *  `last_probe_error` is also present (never discarding last success on reload;
 *  OT-04.06). */
export function hydrateQuotaSnapshotFromServer(
  prev: AccountQuotaSnapshot | undefined,
  row: ServerQuotaRow,
  nowMs: number = Date.now(),
): AccountQuotaSnapshot {
  let snap: AccountQuotaSnapshot = prev
    ? {
        ...prev,
        label: row.label || prev.label,
        providerAvailable: row.freshness !== 'provider_unavailable',
      }
    : {
        provider: row.provider,
        accountId: row.account_id ?? undefined,
        label: row.label,
        providerAvailable: row.freshness !== 'provider_unavailable',
      };

  if (typeof row.remaining_pct === 'number') {
    snap = recordQuotaProbe(snap, row.last_successful_at_ms ?? nowMs, {
      ok: true,
      remainingPct: row.remaining_pct,
      usedUnits: typeof row.used_units === 'number' ? row.used_units : 100 - row.remaining_pct,
      limitUnits: typeof row.limit_units === 'number' ? row.limit_units : 100,
      resetsAtMs: row.resets_at_ms ?? undefined,
    });
  }
  if (row.last_probe_error) {
    snap = recordQuotaProbe(snap, nowMs, {
      ok: false,
      error: row.last_probe_error,
    });
  }
  return snap;
}

export interface AccountSwitchMenuEntry {
  id: string;
  kind: 'default' | 'account' | 'custom';
  label: string;
  checked: boolean;
  disabled: boolean;
  quotaBadge?: string;
  policyReason?: string;
}

/** Build switch-menu entries for `RuntimeAccountChip` combining workspace pin
 *  policy enforcement (OT-04.07) with retained quota readings, freshness, and
 *  unavailable status (OT-04.06). Disallowed accounts are disabled BEFORE arming. */
export function buildAccountSwitchMenuEntries(params: {
  parent: string;
  accounts: readonly { id: string; label: string }[];
  customAccounts: readonly { slug: string; available: boolean }[];
  effectiveProvider: string;
  effectiveAccountId: string;
  pinPolicy: WorkspaceAccountPinPolicy | null;
  quotaSnapshots: Readonly<Record<string, AccountQuotaSnapshot>>;
  nowMs?: number;
  staleAfterMs?: number;
  parentAvailable?: boolean;
}): AccountSwitchMenuEntry[] {
  const nowMs = params.nowMs ?? Date.now();
  const staleAfterMs = params.staleAfterMs ?? 5 * 60 * 1000;
  const parentAvail = params.parentAvailable !== false;
  const isCustom = params.effectiveProvider !== params.parent;
  const compared = compareAccountQuotas(Object.values(params.quotaSnapshots), nowMs, staleAfterMs);
  const quotaByKey = new Map(compared.map((r) => [r.isolationKey, r]));

  const formatQuota = (provider: string, accountId: string | undefined, avail: boolean): string | undefined => {
    if (!avail) return 'Unavailable';
    const row = quotaByKey.get(accountIsolationKey(provider, accountId));
    if (!row) return undefined;
    if (row.freshness === 'provider_unavailable') return 'Unavailable';
    if (row.remainingPct !== undefined) {
      if (row.freshness === 'fresh') return `${row.remainingPct}% left · fresh`;
      if (row.lastProbeError) return `${row.remainingPct}% left · stale (probe error)`;
      return `${row.remainingPct}% left · stale`;
    }
    if (row.lastProbeError) return 'Probe unavailable';
    return undefined;
  };

  const evaluatePin = (provider: string, accountId: string | undefined, label: string, avail: boolean) => {
    if (!params.pinPolicy) return { selectable: avail, reason: avail ? undefined : 'Provider unavailable' };
    const decision = evaluateWorkspaceAccountPin(params.pinPolicy, provider, accountId, label, avail);
    return { selectable: decision.selectable, reason: decision.selectable ? undefined : decision.reason };
  };

  const entries: AccountSwitchMenuEntry[] = [];
  const defPin = evaluatePin(params.parent, undefined, 'Default login', parentAvail);
  const defQuota = formatQuota(params.parent, undefined, parentAvail);
  const defSuffix = !defPin.selectable ? ' — Restricted by workspace policy' : defQuota ? ` · ${defQuota}` : '';
  entries.push({
    id: '',
    kind: 'default',
    label: `Default login${defSuffix}`,
    checked: !isCustom && params.effectiveAccountId === '',
    disabled: !defPin.selectable,
    quotaBadge: defQuota,
    policyReason: defPin.reason,
  });

  for (const a of params.accounts) {
    const pin = evaluatePin(params.parent, a.id, a.label, parentAvail);
    const quota = formatQuota(params.parent, a.id, parentAvail);
    const suffix = !pin.selectable ? ' — Restricted by workspace policy' : quota ? ` · ${quota}` : '';
    entries.push({
      id: a.id,
      kind: 'account',
      label: `${a.label}${suffix}`,
      checked: !isCustom && params.effectiveAccountId === a.id,
      disabled: !pin.selectable,
      quotaBadge: quota,
      policyReason: pin.reason,
    });
  }

  for (const c of params.customAccounts) {
    const pin = evaluatePin(c.slug, undefined, c.slug, c.available);
    const quota = formatQuota(c.slug, undefined, c.available);
    const suffix = !c.available
      ? ' · Unavailable'
      : !pin.selectable
        ? ' — Restricted by workspace policy'
        : quota
          ? ` · ${quota}`
          : '';
    entries.push({
      id: c.slug,
      kind: 'custom',
      label: `${c.slug}${suffix}`,
      checked: params.effectiveProvider === c.slug,
      disabled: !c.available || !pin.selectable,
      quotaBadge: quota,
      policyReason: pin.reason,
    });
  }

  return entries;
}

/** Fetch `/runtime-sessions/accounts/quotas` and merge into `current` while
 *  preserving every account's last successful reading across probe errors (OT-04.06). */
export async function fetchRetainedAccountQuotas(
  current: Readonly<Record<string, AccountQuotaSnapshot>>,
  fetcher: ApiGetFn,
): Promise<Record<string, AccountQuotaSnapshot>> {
  const rows = await fetcher<ServerQuotaRow[]>('/runtime-sessions/accounts/quotas');
  if (!Array.isArray(rows)) return { ...current };
  const next: Record<string, AccountQuotaSnapshot> = { ...current };
  for (const r of rows) {
    const key = accountIsolationKey(r.provider, r.account_id ?? undefined);
    next[key] = hydrateQuotaSnapshotFromServer(next[key], r);
  }
  return next;
}

export interface ServerImpactReport {
  provider: string;
  account_id: string;
  stable_alias: string;
  affected_jobs: Array<{
    job_id: string;
    title: string;
    kind: 'scheduled_task' | 'queued_prompt' | 'goal_loop' | 'background_run' | 'background_agent' | 'workflow_step';
    provider?: string;
    account_id?: string;
    account_alias?: string;
    workspace_id: string;
    next_run_at_ms?: number;
  }>;
  unaffected_job_count: number;
}

/** Request account impact using the exact internally tagged `ProfileChangeAction`
 *  contract (`{ action: 'retire' }` or `{ action: 'rename', new_display_name }`)
 *  and preserve report-level provider & account identity on every job (OT-04.16). */
export async function fetchAccountChangeImpact(
  provider: string,
  accountId: string,
  action: { action: 'retire' } | { action: 'rename'; new_display_name: string } = { action: 'retire' },
  poster: ApiPostFn,
): Promise<{ jobs: AccountBoundJob[]; unaffectedCount: number }> {
  const report = await poster<ServerImpactReport>(
    `/runtime-sessions/accounts/${encodeURIComponent(accountId)}/impact`,
    { provider, action },
  );
  const jobs: AccountBoundJob[] = (report?.affected_jobs ?? []).map((j) => ({
    jobId: j.job_id,
    title: j.title,
    kind: j.kind === 'scheduled_task' || j.kind === 'queued_prompt' || j.kind === 'goal_loop' ? j.kind : 'background_run',
    provider: j.provider || report.provider || provider,
    accountId: j.account_id || report.account_id || accountId,
    accountAlias: j.account_alias || report.stable_alias,
    workspaceId: j.workspace_id,
    nextRunAtMs: j.next_run_at_ms,
  }));
  return { jobs, unaffectedCount: report?.unaffected_job_count ?? 0 };
}

/** Commit an account display-name rename on the server BEFORE reporting success
 *  (OT-04.21). Throws on server failure so callers surface the error cleanly. */
export async function commitAccountRename(
  accountId: string,
  displayName: string,
  poster: ApiPostFn,
): Promise<{ account_id: string; stable_alias: string; old_display_name: string; new_display_name: string }> {
  const trimmed = displayName.trim();
  if (!trimmed) throw new Error('Enter a non-empty display name.');
  return poster(`/runtime-sessions/accounts/${encodeURIComponent(accountId)}/rename`, {
    display_name: trimmed,
  });
}

/** Commit account migration & retirement on the server BEFORE reporting success,
 *  including when no replacement target is specified (OT-04.17). */
export async function commitAccountRetirement(
  accountId: string,
  targetAccountId: string | null,
  poster: ApiPostFn,
): Promise<{ retiring_account_id: string; target_account_id?: string | null; migrated_jobs: Array<{ job_id: string }> }> {
  const cleanTarget = targetAccountId?.trim() || null;
  return poster(`/runtime-sessions/accounts/${encodeURIComponent(accountId)}/retire`, {
    target_account_id: cleanTarget,
  });
}

/** Resolve billing arrangement independently per `(provider, accountId)` without
 *  forcing same-provider fallback accounts onto the primary account's billing (OT-04.25). */
export function resolveAccountBillingArrangement(params: {
  provider: string;
  accountId?: string;
  label: string;
  billingByKey: Readonly<Record<string, BillingArrangement>>;
  primaryProvider: string;
  providerLabel: string;
}): BillingArrangement {
  const key = accountIsolationKey(params.provider, params.accountId);
  if (params.billingByKey[key]) return params.billingByKey[key];
  const lbl = params.label.toLowerCase();
  if (lbl.includes('api') || lbl.includes('key') || lbl.includes('pay')) {
    return { kind: 'api_pay_per_token', billingOrg: `${params.label} API` };
  }
  if (lbl.includes('enterprise') || lbl.includes('org') || lbl.includes('work')) {
    return { kind: 'enterprise_contract', tenant: params.label };
  }
  if (!params.accountId && params.provider !== params.primaryProvider) {
    return { kind: 'api_pay_per_token', billingOrg: `${params.providerLabel} API` };
  }
  return { kind: 'subscription', planName: `${params.label} subscription` };
}
