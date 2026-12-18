import { getDateTimeFormat } from './intlCache.ts';
import type { InsightsConfig, InsightsScheduleRow } from './api/types';

export const REPORTS = [
  { key: 'daily', label: 'Daily', hint: 'Covers the previous day.' },
  { key: 'weekly', label: 'Weekly', hint: 'Covers the previous Monday through Sunday.' },
  { key: 'monthly', label: 'Monthly', hint: 'Covers the previous calendar month.' },
] as const;

const UTC_DATE_FMT = getDateTimeFormat(undefined, { timeZone: 'UTC', dateStyle: 'medium' });

// Report dates identify days on the daemon. Only the instant when a new
// report becomes eligible should move into the viewer's time zone.
function range(row: InsightsScheduleRow): string {
  const startMs = Date.parse(row.start);
  const endMs = Date.parse(row.end);
  if (!Number.isFinite(startMs) || !Number.isFinite(endMs) || Math.abs(startMs) > 8.64e15 || Math.abs(endMs) > 8.64e15) {
    return row.start === row.end ? row.start : `${row.start} – ${row.end}`;
  }
  const start = UTC_DATE_FMT.format(new Date(startMs));
  return row.start === row.end ? start : `${start} – ${UTC_DATE_FMT.format(new Date(endMs))}`;
}

function formatInZone(ms: number, zone: string): string | null {
  if (!Number.isFinite(ms) || Math.abs(ms) > 8.64e15) return null;
  try {
    return getDateTimeFormat(undefined, {
      timeZone: zone || 'UTC',
      dateStyle: 'medium',
      timeStyle: 'short',
    }).format(ms);
  } catch {
    return getDateTimeFormat(undefined, {
      timeZone: 'UTC',
      dateStyle: 'medium',
      timeStyle: 'short',
    }).format(ms);
  }
}

export function schedulePreview(cfg: InsightsConfig | null, zone = Intl.DateTimeFormat().resolvedOptions().timeZone) {
  const due: string[] = [];
  const running: string[] = [];
  const paused: string[] = [];
  const unknown: string[] = [];
  let earliest = Infinity;
  const labels: string[] = [];
  for (const { key, label } of REPORTS) {
    if (!cfg?.[key]) continue;
    const row = cfg.schedule_preview?.find(r => r.cadence === key);
    if (!row || !['complete', 'due', 'running', 'paused', 'no_activity'].includes(row.state)
      || !Number.isFinite(Date.parse(row.start)) || !Number.isFinite(Date.parse(row.end))) {
      unknown.push(label);
      continue;
    }
    const period = `${label} · ${range(row)}`;
    if (row.state === 'due') due.push(period);
    if (row.state === 'running') running.push(period);
    if (row.state === 'paused') paused.push(period);
    const at = Date.parse(row.next_at ?? '');
    if (!Number.isFinite(at) || Math.abs(at) > 8.64e15) {
      unknown.push(label);
      continue;
    }
    if (at < earliest) { earliest = at; labels.length = 0; }
    if (at === earliest) labels.push(label);
  }
  const next = labels.length && !unknown.length ? formatInZone(earliest, zone) : null;
  return { due, running, paused, unknown, labels, next, earliest, zone };
}
