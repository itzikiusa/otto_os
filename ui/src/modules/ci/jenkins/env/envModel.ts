import { getDateTimeFormat } from '../../../../lib/intlCache.ts';
// Pure helpers of the Environments tab (DESIGN §9).
import type { JenkinsAnsweredInput, JenkinsEnvRow, JenkinsEnvSourceRef } from '../../../../lib/api/types';
import type { BadgeTone } from '../../../../lib/status';

export const shortSha = (sha?: string | null): string => (sha ?? '').slice(0, 7);

/** The environments whose version was built from `ref`'s commit. */
export function runningIn(ref: JenkinsEnvSourceRef, rows: readonly JenkinsEnvRow[]): string[] {
  const c = ref.commit.toLowerCase();
  return rows.filter((r) => r.source_commit && c.startsWith(r.source_commit)).map((r) => r.name);
}

const ENV_FULL_FMT = getDateTimeFormat(undefined, { year: 'numeric', month: 'numeric', day: 'numeric', hour: 'numeric', minute: '2-digit', second: '2-digit' });
function fmtEnvTime(v: string | number): string {
  if (typeof v === 'number' && !Number.isFinite(v)) return '';
  const d = new Date(v);
  return Number.isNaN(d.getTime()) ? String(v) : ENV_FULL_FMT.format(d);
}

/** Whose change a row deploys: the source commit's author, else the deploy
 *  commit's (the tooltip says which, with commit, subject and date). */
export function changeBy(r: JenkinsEnvRow): { name: string; title: string } | null {
  const [c, what] = r.source ? [r.source, 'Source commit'] : [r.changed ?? r.commit, 'Deploy commit'];
  if (!c) return null;
  return { name: c.author, title: `${what} ${shortSha(c.sha)} · ${c.subject}\n${c.author} · ${fmtEnvTime(c.date)}` };
}

/** Who approved the build a row deploys, from that build's answered steps:
 *  the last approval whose stage or message names the environment (every
 *  word of its name), else the last one at or before the row's change, else
 *  (no change time) every approver. None for a row deployed before any. */
export function approvalFor(
  env: string,
  changed: string | undefined,
  steps: readonly JenkinsAnsweredInput[],
): { by: string; title: string } | null {
  const ok = steps.filter((s) => s.outcome === 'approved');
  const words = env.toLowerCase().split(/[^a-z0-9]+/).filter(Boolean);
  const names = (s: JenkinsAnsweredInput) => {
    const text = new Set(`${s.stage} ${s.message ?? ''}`.toLowerCase().split(/[^a-z0-9]+/));
    return words.length > 0 && words.every((w) => text.has(w));
  };
  const when = (s: JenkinsAnsweredInput) => fmtEnvTime(s.at_ms);
  const named = ok.filter(names).at(-1);
  if (named) return { by: named.by, title: `Approved by ${named.by} in “${named.stage}” · ${when(named)}` };
  if (changed) {
    const changedMs = Date.parse(changed);
    const before = ok.filter((s) => s.at_ms <= changedMs).at(-1);
    return before ? { by: before.by, title: `Approved the build (the last approval before this change) · ${before.stage} · ${when(before)}` } : null;
  }
  const all = [...new Set(ok.map((s) => s.by))];
  return all.length ? { by: all.join(', '), title: `Approved the build: ${all.join(', ')}` } : null;
}

/** "name contains" words of a filter, lower-cased (comma-separated). */
export const filterWords = (filter: string): string[] =>
  filter
    .split(',')
    .map((w) => w.trim().toLowerCase())
    .filter(Boolean);

/** Branch and path as one location label: `branch`, or `branch · path`. */
export const locationText = (r: { branch: string; path: string }): string => (r.path ? `${r.branch} · ${r.path}` : r.branch);

/** A diff line's kind, for colouring the compare card. */
export function diffLineKind(line: string): 'add' | 'del' | 'meta' | 'ctx' {
  if (line.startsWith('+++') || line.startsWith('---') || line.startsWith('diff ') || line.startsWith('index ') || line.startsWith('@@')) return 'meta';
  if (line.startsWith('+')) return 'add';
  if (line.startsWith('-')) return 'del';
  return 'ctx';
}

/** What an Argo CD provider may report for a row's `argocd_app` (the "Live" column). */
export interface EnvLiveState {
  label: string;
  tone: BadgeTone;
}
export type EnvLiveProvider = (row: JenkinsEnvRow) => EnvLiveState | null | undefined;

export function deploymentNotes(rows: readonly JenkinsEnvRow[]) {
  const out: string[] = [];
  const branches = new Map<string, JenkinsEnvRow[]>();
  for (const row of rows) {
    branches.set(row.branch, [...(branches.get(row.branch) ?? []), row]);
    if (row.version_note) out.push(row.name + ' · ' + row.version_note + (row.version ? ' · using commit subject' : ''));
    if (row.error && !row.commit) out.push(row.name + ' · refresh failed');
  }
  for (const [branch, group] of branches) {
    if (group.length < 2) continue;
    const same = new Set(group.map(r => r.version_path)).size < group.length;
    out.push(group.map(r => r.name).join(', ') + ' share branch ' + branch + (same ? ' · check duplicate version paths' : ' · distinct version paths'));
  }
  return out;
}

export function promotion(from: JenkinsEnvRow, to: JenkinsEnvRow) {
  if (!from.version || from.version !== to.version || !from.introduced || !to.introduced) return '';
  const ms = Date.parse(to.introduced.date) - Date.parse(from.introduced.date);
  if (!Number.isFinite(ms) || ms < 0) return '';
  const minutes = Math.round(ms / 60000);
  return from.name + ' → ' + to.name + ' · ' + Math.floor(minutes / 60) + 'h ' + minutes % 60 + 'm between Git promotions';
}

export function byIssue<T extends {subject:string}>(commits: readonly T[]) {
  const groups = new Map<string, T[]>();
  for (const c of commits) {
    const keys = new Set(c.subject.match(/\b[A-Z][A-Z0-9_]+-\d+\b/g) ?? ['No issue key']);
    for (const key of keys) {
      const group = groups.get(key) ?? [];
      group.push(c);
      groups.set(key, group);
    }
  }
  return [...groups];
}
