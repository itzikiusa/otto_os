import type { AttributionQuery, AttributionRow } from './types.ts';
import type { UsageStatus } from '../../lib/api/types/usage.ts';

export interface EventTrace {
  recorded: string;
  session_id: string;
  workspace_id: string;
  provider: string;
  account_id: string;
  model: string;
  kind: string;
  cost_usd: number;
  price_basis?: string;
  priced_as_of?: string;
  tokens: number;
  record_id: string;
  retry?: { run_id: string; node: string; attempt: number };
}
export interface TracePage { events: EventTrace[]; more: boolean }
export interface Observation {
  session_id: string;
  account_id: string | null;
  provider: string;
  surface: 'terminal' | 'thread';
  started?: string;
  ended: string;
  state: 'missing_final' | 'no_counts' | 'zero' | 'pending' | 'measured';
  known_tokens: number | null;
  account_totals?: Record<string, number>;
  turn_id: string | null;
}
export interface ImportGap {
  session_id: string;
  provider: string;
  account_id: string;
  observed: string;
  start: number;
  end: number;
}
export interface Coverage {
  observations: Observation[];
  truncated: boolean;
  imports?: { ranges: ImportGap[]; truncated: boolean };
}

export function groupTotals(rows: AttributionRow[]) {
  let cost = 0, tokens = 0, assigned = 0, unassigned = 0;
  for (const r of rows) {
    cost += r.cost_usd;
    tokens += r.tokens;
    if (r.key) assigned += r.tokens;
    else unassigned += r.tokens;
  }
  return { cost, tokens, assigned, unassigned };
}

export function detailPath(query: AttributionQuery, key: string | null, offset = 0) {
  const params = new URLSearchParams({
    by: query.by, days: String(query.days), otto_only: String(query.otto_only),
    detail: key === null ? 'coverage' : 'events',
  });
  if (key !== null) {
    params.set('key', key);
    params.set('offset', String(offset));
  }
  return '/usage/attribution?' + params;
}

export function accountScope(o: Pick<Observation, 'provider' | 'account_id'>) {
  return JSON.stringify([o.provider, o.account_id || null]);
}
export function importCoverage(result: Coverage, scope: string) {
  const ranges = (result.imports?.ranges ?? []).filter(r => !scope || accountScope(r) === scope);
  return { ranges, tokens: ranges.reduce((sum, r) => sum + (r.end - r.start), 0) };
}
export function coverageAccounts(result: Coverage | null) {
  const names = new Map<string, string>();
  for (const row of [...(result?.observations ?? []), ...(result?.imports?.ranges ?? [])]) {
    const logins = 'account_totals' in row && row.account_totals
      ? Object.keys(row.account_totals) : [row.account_id];
    for (const login of logins) {
      names.set(accountScope({ provider: row.provider, account_id: login }),
        row.provider + ' · ' + (login || 'Login unknown'));
    }
  }
  return names;
}

export function inspectCoverage(result: Coverage, scope: string) {
  const rows = !scope ? result.observations : result.observations.flatMap(o => {
    if (!o.account_totals) return accountScope(o) === scope ? [o] : [];
    // A final turn without a login cannot identify which account closed a
    // multi-login session. Only assign the measured subtotal in that view.
    const login = Object.keys(o.account_totals).find(id =>
      accountScope({ provider: o.provider, account_id: id }) === scope);
    return login === undefined ? [] : [{ ...o, account_id: login,
      known_tokens: o.account_totals[login], state: 'measured' as const }];
  });
  const gaps = rows.filter(o => o.state !== 'measured' && o.state !== 'zero');
  const zero = rows.filter(o => o.state === 'zero').length;
  // A zero final packet confirms the last turn only. Keep any earlier
  // measurements for this account, and avoid counting a missing packet as 0.
  const known = rows.reduce<number | null>((sum, row) => row.known_tokens == null
    ? sum : (sum ?? 0) + row.known_tokens, null);
  return { checked: rows.length, zero, gaps, known };
}

export function scanState(scan: NonNullable<UsageStatus['scan']>, now: number) {
  // A full scan is due every ten minutes even on an idle machine.
  if (scan.failed) return 'Scan failed';
  if (!scan.last_full) return 'Waiting for the first full scan';
  if (now - scan.last_full > 660) return 'Full scan overdue';
  if (scan.pending_seconds != null) return 'Delivery pending';
  if (scan.awaiting_owner || scan.held) return 'Waiting for transcript updates';
  return 'Transcripts checked';
}
