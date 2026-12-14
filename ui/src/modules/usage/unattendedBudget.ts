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

export function budgetProblem(c: UnattendedBudget, rows: UnattendedWindow[]): string {
  if (!selectedWindow(c, rows)) return 'Choose a subscription window.';
  if (!Number.isInteger(c.reserve_percent) || c.reserve_percent < 1 || c.reserve_percent > 99) return 'Choose a whole percentage from 1 to 99.';
  if (![15, 30].includes(c.interval_minutes)) return 'Choose 15 or 30 minutes.';
  try {
    Intl.DateTimeFormat('en', { timeZone: c.timezone });
  } catch {
    return 'Enter an IANA time zone such as Asia/Jerusalem.';
  }
  if (!c.stop_at) return 'Choose a stop time.';
  if (c.renew_until !== null && c.renew_until <= c.stop_at) return 'Choose a final stop after the first check.';
  return '';
}

export function budgetTime(timestamp: string, timezone?: string): string {
  const date = new Date(timestamp);
  try {
    return date.toLocaleString(undefined, { timeZone: timezone, timeZoneName: 'short' });
  } catch {
    // A partial zone name entered while editing must never break the preview.
    return date.toUTCString();
  }
}

export function readingText(row: UnattendedWindow | undefined, timezone?: string): string {
  if (!row || row.left_percent == null || !row.observed_at) return 'No reading available';
  const value = row.left_percent.toLocaleString(undefined, { maximumFractionDigits: 3 });
  return `${value}% left · ${budgetTime(row.observed_at, timezone)}${row.current ? '' : ' · Historical'}`;
}
