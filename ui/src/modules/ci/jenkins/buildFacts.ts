// Pure helpers over cached build facts (docs/contracts/api.md "Jenkins: pins,
// build facts, history and search"): the version a build shows, the build
// picker's rows and words, the History strip's numbers. No Svelte, no I/O.
import type { JenkinsBuildFacts, JenkinsBuildSummary } from '../../../lib/api/types';
import { buildStatus, durationText } from './jenkinsModel.ts';

/** The build's version: the daemon's (read with the connection's pattern),
 *  else its display name when that says more than Jenkins' default "#n". */
export function versionText(b: { number: number; display_name?: string; version?: string } | null | undefined): string {
  if (!b) return '';
  if (b.version) return b.version;
  const name = (b.display_name ?? '').trim();
  return !name || name === `#${b.number}` ? '' : name;
}

export type PickFilter = 'all' | 'failure' | 'success';

/** The build picker's builds: the newest `max` of the filter. A failure
 *  includes Unstable (it did not pass). */
export function pickerBuilds(rows: readonly JenkinsBuildFacts[], filter: PickFilter, max = 15): JenkinsBuildFacts[] {
  const keep = (r: JenkinsBuildFacts) =>
    filter === 'all' || (filter === 'success' ? r.result === 'SUCCESS' : r.result === 'FAILURE' || r.result === 'UNSTABLE');
  return rows.filter((r) => !r.building || filter === 'all').filter(keep).slice(0, max);
}

/** "#334 · 1.02.03 · Failed" — what a picker row and a search hit say first. */
export function buildLabel(b: JenkinsBuildFacts | (JenkinsBuildSummary & { display_name?: string; version?: string })): string {
  return [`#${b.number}`, versionText(b), buildStatus(b).label].filter(Boolean).join(' · ');
}

/** "someone · 4 h ago · 2 min 5 s": who, when (`when` formats the time), how long. */
export function buildHint(b: JenkinsBuildFacts, when: (ms: number) => string): string {
  return [b.started_by, when(b.timestamp), b.building ? '' : durationText(b.duration_ms)].filter(Boolean).join(' · ');
}

/** Duration bars of the History strip: heights 0–1 against the longest. */
export function durationBars(durations: readonly { number: number; result?: string; duration_ms: number }[]): { number: number; result?: string; h: number }[] {
  const max = Math.max(1, ...durations.map((d) => d.duration_ms));
  return durations.map((d) => ({ number: d.number, result: d.result, h: Math.max(0.04, d.duration_ms / max) }));
}

/** "81 %" of a 0–1 rate. */
export const percent = (rate: number | undefined): string => (rate === undefined ? '—' : `${Math.round(rate * 100)} %`);
