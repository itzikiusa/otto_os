import type { SecurityCheck, SecurityScanSummary } from '../../../lib/api/types';
import { reportSeriesKey } from './securityReportActions.ts';

const areas: Record<SecurityCheck, string> = {
  vulnerability: 'Dependencies (SCA)',
  sast: 'Source code (SAST)',
  dast: 'Running app (DAST)',
  edge: 'Edge / CDN',
  secret: 'Secrets',
  misconfiguration: 'Configuration',
  license: 'Licenses',
};

/** The settings in the overview are for the next run. Only describe what
 * this report actually contains, including reviewed and hidden findings. */
export function reportedAreas(findings: readonly { check: SecurityCheck }[]) {
  const counts = new Map<SecurityCheck, number>();
  for (const { check } of findings) counts.set(check, (counts.get(check) ?? 0) + 1);
  return Object.entries(areas).map(([key, label]) => ({
    label, count: counts.get(key as SecurityCheck) ?? 0,
  }));
}

/** History is newest first. Keep the selected report as the end point even
 * when it's older than the chart window or no longer in the overview. */
export function reportHistory(completed: readonly SecurityScanSummary[], selected: SecurityScanSummary, truncated: boolean) {
  const rows: SecurityScanSummary[] = [];
  const key = reportSeriesKey(selected);
  if (truncated || !key) {
    const reason = truncated || selected.truncated ? 'The selected report was truncated.'
      : selected.skipped?.length ? 'One or more scanners were skipped or failed.'
      : 'The selected report lacks a repository list or scanner names.';
    return { rows, reason, omitted: 0 };
  }

  const index = completed.findIndex(scan => scan.id === selected.id);
  if (index < 0) return { rows, reason: 'The selected report is outside recent history.', omitted: 0 };

  rows.push(selected);
  let omitted = 0;
  for (let i = index + 1; i < completed.length && rows.length < 8; i++) {
    if (reportSeriesKey(completed[i]) === key) rows.push(completed[i]);
    else omitted++;
  }
  const reason = rows.length > 1 ? '' : omitted
    ? 'Earlier reports have different or incomplete scope.'
    : 'This is the earliest report in recent history.';
  return { rows, reason, omitted };
}
