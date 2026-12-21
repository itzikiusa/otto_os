import { getDateTimeFormat, getNumberFormat } from '../../lib/intlCache.ts';
import type { UnattendedBudget, UnattendedWindow } from '../../lib/api/types/usage';

export function initialBudget(now = new Date()): UnattendedBudget {
  const next = new Date(now);
  next.setHours(2, 0, 0, 0);
  if (next <= now) next.setDate(next.getDate() + 1);
  const local = new Date(next.getTime() - next.getTimezoneOffset() * 60_000);
  return {
    login: '', window: '', reserve_percent: 40, interval_minutes: 30,
    timezone: Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC',
    stop_at: local.toISOString().slice(0, 16), renew_until: null,
  };
}

export function selectedWindow(c: UnattendedBudget, rows: UnattendedWindow[]) {
  const matches = rows.filter(r => r.login === c.login && r.window === c.window);
  return matches.length === 1 ? matches[0] : undefined;
}

const BUDGET_TZ_FMT_CACHE = new Map<string, Intl.DateTimeFormat | null>();
const BUDGET_TZ_CACHE_CAP = 32;
const BUDGET_PCT_FMT = getNumberFormat(undefined, { maximumFractionDigits: 3 });

function cachedBudgetTzFmt(timezone: string | undefined): Intl.DateTimeFormat | null {
  const key = timezone === undefined ? '\0default' : timezone;
  if (BUDGET_TZ_FMT_CACHE.has(key)) return BUDGET_TZ_FMT_CACHE.get(key) ?? null;
  let fmt: Intl.DateTimeFormat | null = null;
  try {
    fmt = getDateTimeFormat(undefined, {
      year: 'numeric',
      month: 'numeric',
      day: 'numeric',
      hour: 'numeric',
      minute: '2-digit',
      second: '2-digit',
      timeZone: timezone,
      timeZoneName: 'short',
    });
  } catch {
    fmt = null;
  }
  if (BUDGET_TZ_FMT_CACHE.size >= BUDGET_TZ_CACHE_CAP) {
    const oldest = BUDGET_TZ_FMT_CACHE.keys().next().value;
    if (oldest !== undefined) BUDGET_TZ_FMT_CACHE.delete(oldest);
  }
  BUDGET_TZ_FMT_CACHE.set(key, fmt);
  return fmt;
}

export function budgetProblem(c: UnattendedBudget, rows: UnattendedWindow[]): string {
  if (!selectedWindow(c, rows)) return 'Choose a subscription window.';
  if (!Number.isInteger(c.reserve_percent) || c.reserve_percent < 1 || c.reserve_percent > 99) return 'Choose a whole percentage from 1 to 99.';
  if (![15, 30].includes(c.interval_minutes)) return 'Choose 15 or 30 minutes.';
  if (!c.timezone || !cachedBudgetTzFmt(c.timezone)) {
    return 'Enter an IANA time zone such as Asia/Jerusalem.';
  }
  if (!c.stop_at) return 'Choose a stop time.';
  if (c.renew_until !== null && c.renew_until <= c.stop_at) return 'Choose a final stop after the first check.';
  return '';
}

export function budgetTime(timestamp: string, timezone?: string): string {
  const date = new Date(timestamp);
  if (Number.isNaN(date.getTime())) return 'Invalid Date';
  const fmt = cachedBudgetTzFmt(timezone);
  // A partial zone name entered while editing must never break the preview.
  return fmt ? fmt.format(date) : date.toUTCString();
}

export function readingText(row: UnattendedWindow | undefined, timezone?: string): string {
  if (!row || row.left_percent == null || !row.observed_at) return 'No reading available';
  const value = BUDGET_PCT_FMT.format(row.left_percent);
  return `${value}% left · ${budgetTime(row.observed_at, timezone)}${row.current ? '' : ' · Historical'}`;
}

/** Mirror the daemon's conservative projection at the last check. A single
 * snapshot is enough to enforce the reserve, never to claim a future rate. */
export function reserveOutlook(c: UnattendedBudget, rows: UnattendedWindow[], checkedAt: string): string {
  const row = selectedWindow(c, rows);
  const at = Date.parse(row?.observed_at ?? '');
  const reset = Date.parse(row?.resets_at ?? '');
  const now = Date.parse(checkedAt);
  const interval = c.interval_minutes * 60_000;
  if (!row?.current || row.left_percent == null || !Number.isFinite(now - at)
    || at > now || now - at >= interval || reset <= now) {
    return 'Hold new starts until a fresh reading arrives for this window.';
  }
  if (row.left_percent <= c.reserve_percent) return 'This window has reached its reserve.';
  if (!row.pace || !Number.isFinite(reset)) return 'Pace unavailable. Only the measured reserve can be checked.';
  const end = Math.min(now + interval, reset);
  const projected = row.left_percent - row.pace.fast * (end - at) / 3_600_000;
  const margin = projected - c.reserve_percent;
  const horizon = end === reset ? 'by reset' : `in ${c.interval_minutes} min`;
  const outcome = margin > 0
    ? `${BUDGET_PCT_FMT.format(margin)} points above reserve`
    : 'reserve at risk';
  return `At up to ${BUDGET_PCT_FMT.format(row.pace.fast)} points/h across ${row.pace.samples} readings, estimate ${BUDGET_PCT_FMT.format(Math.max(0, projected))}% left ${horizon} · ${outcome}.`;
}
