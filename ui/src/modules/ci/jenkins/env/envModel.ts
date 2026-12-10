// Pure helpers of the Environments tab (DESIGN §9).
import type { JenkinsEnvRow, JenkinsEnvSourceRef } from '../../../../lib/api/types';
import type { BadgeTone } from '../../../../lib/status';

export const shortSha = (sha?: string | null): string => (sha ?? '').slice(0, 7);

/** The environments whose version was built from `ref`'s commit. */
export function runningIn(ref: JenkinsEnvSourceRef, rows: readonly JenkinsEnvRow[]): string[] {
  const c = ref.commit.toLowerCase();
  return rows.filter((r) => r.source_commit && c.startsWith(r.source_commit)).map((r) => r.name);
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
