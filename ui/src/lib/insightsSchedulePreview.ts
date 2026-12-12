import type { InsightsConfig, InsightsScheduleRow } from './api/types';

export const REPORTS = [
  { key: 'daily', label: 'Daily', hint: 'Covers the previous day.' },
  { key: 'weekly', label: 'Weekly', hint: 'Covers the previous Monday through Sunday.' },
  { key: 'monthly', label: 'Monthly', hint: 'Covers the previous calendar month.' },
] as const;

// Report dates identify days on the daemon. Only the instant when a new
// report becomes eligible should move into the viewer's time zone.
function range(row: InsightsScheduleRow): string {
  const date = new Intl.DateTimeFormat(undefined, { timeZone: 'UTC', dateStyle: 'medium' });
  const start = date.format(new Date(row.start));
  return row.start === row.end ? start : `${start} – ${date.format(new Date(row.end))}`;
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
    if (!Number.isFinite(at)) {
      unknown.push(label);
      continue;
    }
    if (at < earliest) { earliest = at; labels.length = 0; }
    if (at === earliest) labels.push(label);
  }
  const next = labels.length && !unknown.length ? new Intl.DateTimeFormat(undefined, {
    timeZone: zone, dateStyle: 'medium', timeStyle: 'short',
  }).format(earliest) : null;
  return { due, running, paused, unknown, labels, next, earliest, zone };
}
