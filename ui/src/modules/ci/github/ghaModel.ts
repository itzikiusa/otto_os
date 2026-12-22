import { getCollator } from '../../../lib/intlCache.ts';
// GitHub Actions on the CI/CD page: the pure parts (no runes; unit tests in
// unit/ciGhaModel.test.ts) — status words, the jobs graph's columns, the
// pane's groups (Waiting for approval, Pinned, Recent, All: repositories →
// workflows), the landing rules and the run page's facts.
import type { StatusInfo } from '../../../lib/status';
import type { GhaConclusion, GhaGraphNode, GhaJob, GhaPin, GhaRunSummary, GhaStatus, GhaStatusResp, GhaWorkflow } from '../../../lib/api/types';
import type { GhaSel } from './ghaViewState';

/** The workflow lists on screen: rarely (rate limited), and never more than about 10 minutes apart while GitHub fails. */
export const WORKFLOWS_POLL = { ms: 5 * 60_000, immediate: false, maxBackoff: 2 };

/** A run's, job's, node's or step's state in words and a tone (colour never alone). */
export function ghaStatus(s: { status: GhaStatus | string; conclusion?: GhaConclusion }): StatusInfo {
  if (s.status === 'waiting') return { key: 'waiting', label: 'Waiting for approval', tone: 'warning' };
  if (s.status === 'in_progress') return { key: 'running', label: 'Running', tone: 'info', live: true };
  if (s.status !== 'completed') return { key: 'queued', label: 'Queued', tone: 'neutral' };
  switch (s.conclusion) {
    case 'success':
      return { key: 'succeeded', label: 'Succeeded', tone: 'success' };
    case 'failure':
    case 'startup_failure':
      return { key: 'failed', label: 'Failed', tone: 'danger' };
    case 'timed_out':
      return { key: 'failed', label: 'Timed out', tone: 'danger' };
    case 'cancelled':
      return { key: 'cancelled', label: 'Canceled', tone: 'neutral' };
    case 'skipped':
      return { key: 'skipped', label: 'Skipped', tone: 'neutral' };
    case 'action_required':
      return { key: 'waiting', label: 'Action required', tone: 'warning' };
    default:
      return { key: 'neutral', label: s.conclusion === 'stale' ? 'Stale' : 'Neutral', tone: 'neutral' };
  }
}

/** The pane row's glyph (StatusGlyph). */
export type Glyph = 'success' | 'failed' | 'needs' | 'approval' | 'running' | 'queued' | 'idle';
const ANNOTATION_LEVEL = {
  failure: { icon: 'x', tone: 'danger', word: 'Error' },
  warning: { icon: 'warning', tone: 'warning', word: 'Warning' },
  notice: { icon: 'info', tone: 'info', word: 'Notice' },
} as const;
/** How a check-run annotation level renders. GitHub types `annotation_level`
 *  as `string | null` and the daemon passes it through, so an empty, null or
 *  future level renders as a notice instead of throwing mid-`{#each}` and
 *  blanking the Problems tab (SK-06). */
export function annotationLevel(level: string | null | undefined): (typeof ANNOTATION_LEVEL)[keyof typeof ANNOTATION_LEVEL] {
  return Object.hasOwn(ANNOTATION_LEVEL, level ?? '') ? ANNOTATION_LEVEL[level as keyof typeof ANNOTATION_LEVEL] : ANNOTATION_LEVEL.notice;
}

export function ghaGlyph(s: { status: GhaStatus | string; conclusion?: GhaConclusion }): Glyph {
  const k = ghaStatus(s).key;
  return k === 'succeeded' ? 'success' : k === 'failed' ? 'failed' : k === 'waiting' ? 'approval' : k === 'running' ? 'running' : k === 'queued' ? 'queued' : 'idle';
}

export const isLive = (s: { status: GhaStatus | string }): boolean => s.status !== 'completed';
export const wfKey = (repo: string, workflow: number): string => `${repo}#${workflow}`;

/** Columns of the jobs graph: a node sits one column after the last of its
 *  needs (a need the file does not declare is ignored, a cycle cut). */
export function graphColumns(nodes: readonly GhaGraphNode[]): GhaGraphNode[][] {
  const byKey = new Map(nodes.map((n) => [n.key, n]));
  const level = new Map<string, number>();
  const visiting = new Set<string>();
  const depth = (n: GhaGraphNode): number => {
    const known = level.get(n.key);
    if (known !== undefined) return known;
    if (visiting.has(n.key)) return 0;
    visiting.add(n.key);
    let d = 0;
    for (const k of n.needs) {
      const m = byKey.get(k);
      if (m) d = Math.max(d, depth(m) + 1);
    }
    visiting.delete(n.key);
    level.set(n.key, d);
    return d;
  };
  const cols: GhaGraphNode[][] = [];
  for (const n of nodes) (cols[depth(n)] ??= []).push(n);
  return cols.filter(Boolean);
}

/** The job whose log the run page shows first: the first failed, else the first running, else the first. */
export function landingJob(jobs: readonly GhaJob[]): GhaJob | undefined {
  return jobs.find((j) => ghaStatus(j).key === 'failed') ?? jobs.find((j) => j.status === 'in_progress') ?? jobs[0];
}

const GHA_COLLATOR = getCollator();

/** Where the console opens: the kept selection; on a cold start the first
 *  run waiting for approval, then the first pinned workflow, then the newest run. */
export function landing(kept: GhaSel | null, status: GhaStatusResp | null, pins: readonly GhaPin[]): GhaSel | null {
  if (kept) return kept;
  const repos = status?.repos ?? [];
  const sel = (r: GhaRunSummary): GhaSel => ({ repo: r.repo, workflow: r.workflow_id, run: r.id, attempt: null, job: null });
  for (let i = 0; i < repos.length; i++) {
    if (repos[i].waiting.length > 0) return sel(repos[i].waiting[0]);
  }
  if (pins[0]) return { repo: pins[0].repo, workflow: pins[0].workflow_id, run: null, attempt: null, job: null };
  let newest: GhaRunSummary | null = null;
  for (let i = 0; i < repos.length; i++) {
    const r = repos[i];
    for (let j = 0; j < r.running.length; j++) {
      const c = r.running[j];
      if (!newest || GHA_COLLATOR.compare(c.created_at, newest.created_at) > 0) newest = c;
    }
    for (let j = 0; j < r.recent.length; j++) {
      const c = r.recent[j];
      if (!newest || GHA_COLLATOR.compare(c.created_at, newest.created_at) > 0) newest = c;
    }
  }
  return newest ? sel(newest) : null;
}

export type GroupId = 'waiting' | 'pinned' | 'recent' | 'all';
export type PaneRow =
  | { kind: 'group'; key: string; id: GroupId; label: string; count: number; open: boolean }
  | { kind: 'run'; key: string; run: GhaRunSummary }
  | { kind: 'repo'; key: string; repo: string; open: boolean; count: number | null; error?: string }
  | { kind: 'wf'; key: string; repo: string; id: number; name: string; last?: GhaRunSummary; pinned: boolean; nested: boolean }
  | { kind: 'note'; key: string; text: string; repo: string; error: boolean };

/** A repository's workflows as the pane holds them. */
export type WorkflowsState = readonly GhaWorkflow[] | { error: string } | 'loading';

export interface PaneInput {
  repos: readonly string[];
  status: GhaStatusResp | null;
  workflows: ReadonlyMap<string, WorkflowsState>;
  pins: readonly GhaPin[];
  recent: readonly { repo: string; workflow: number }[];
  q: string;
  /** Folded groups. */
  folded: ReadonlySet<string>;
  /** Repositories opened in the All group (a filter opens them all). */
  openRepos: ReadonlySet<string>;
}

/** The pane's rows, in order: Waiting for approval (runs), Pinned and Recent
 *  (workflows), All (repositories → workflows). The filter matches names,
 *  paths, repositories, titles and branches. */
export function paneRows(i: PaneInput): PaneRow[] {
  const q = i.q.trim().toLowerCase();
  const hit = (...s: (string | undefined)[]) => !q || s.some((x) => x?.toLowerCase().includes(q));
  const repos = i.status?.repos ?? [];
  const workflows = new Map<string, GhaWorkflow>();
  const last = new Map<string, GhaRunSummary>();
  for (const r of repos.flatMap((x) => [...x.waiting, ...x.running, ...x.recent])) {
    const k = wfKey(r.repo, r.workflow_id);
    const was = last.get(k);
    if (!was || was.created_at < r.created_at) last.set(k, r);
  }
  for (const [repo, st] of i.workflows) if (Array.isArray(st)) for (const w of st as GhaWorkflow[]) workflows.set(wfKey(repo, w.id), w);
  const pinned = new Set(i.pins.map((p) => wfKey(p.repo, p.workflow_id)));
  const wf = (g: GroupId, repo: string, id: number, nested = false): PaneRow[] => {
    const k = wfKey(repo, id);
    const workflow = workflows.get(k);
    const run = last.get(k);
    const name = workflow?.name ?? run?.name ?? `Workflow ${id}`;
    if (!hit(name, repo, workflow?.path, run?.display_title, run?.head_branch)) return [];
    return [{ kind: 'wf', key: `${g}:${k}`, repo, id, name, last: run, pinned: pinned.has(k), nested }];
  };

  const out: PaneRow[] = [];
  const group = (id: GroupId, label: string, items: PaneRow[], count = items.length) => {
    if (!items.length) return;
    const open = !i.folded.has(id);
    out.push({ kind: 'group', key: `g:${id}`, id, label, count, open });
    if (open) out.push(...items);
  };
  group('waiting', 'Waiting for approval', repos.flatMap((r) => r.waiting).filter((r) => hit(r.display_title, r.name, r.repo, r.head_branch)).map((run) => ({ kind: 'run' as const, key: `run:${run.repo}#${run.id}`, run })));
  group('pinned', 'Pinned', i.pins.flatMap((p) => wf('pinned', p.repo, p.workflow_id)));
  group('recent', 'Recent', i.recent.filter((r) => !pinned.has(wfKey(r.repo, r.workflow))).flatMap((r) => wf('recent', r.repo, r.workflow)));

  const all: PaneRow[] = [];
  for (const repo of i.repos) {
    const st = i.workflows.get(repo);
    const list = Array.isArray(st) ? (st as GhaWorkflow[]).flatMap((w) => wf('all', repo, w.id, true)) : [];
    if (q && !list.length && !hit(repo)) continue;
    const open = i.openRepos.has(repo) || !!q;
    all.push({ kind: 'repo', key: `repo:${repo}`, repo, open, count: Array.isArray(st) ? st.length : null, error: repos.find((r) => r.repo === repo)?.error });
    if (!open) continue;
    if (Array.isArray(st)) all.push(...(list.length ? list : [{ kind: 'note' as const, key: `note:${repo}`, text: 'No workflows in this repository.', repo, error: false }]));
    else all.push({ kind: 'note', key: `note:${repo}`, text: st && st !== 'loading' ? (st as { error: string }).error : 'Loading workflows…', repo, error: !!st && st !== 'loading' });
  }
  group('all', 'All workflows', all, i.repos.length);
  return out;
}

/** An environment name holds one of the connection's production words (`prod_pattern`, comma-separated, any case). */
export function isProdName(env: string, pattern: string): boolean {
  const e = env.toLowerCase();
  return !!e && pattern.split(',').map((w) => w.trim().toLowerCase()).some((w) => w && e.includes(w));
}

/** "main @ 1a2b3c4d" */
export const refText = (r: Pick<GhaRunSummary, 'head_branch' | 'head_sha'>): string => [r.head_branch, r.head_sha.slice(0, 8)].filter(Boolean).join(' @ ');

/** A run's duration: GitHub's once it ended, else counted from its start. */
export function runMs(r: Pick<GhaRunSummary, 'duration_ms' | 'run_started_at' | 'created_at'>, now: number): number {
  if (r.duration_ms !== undefined) return r.duration_ms;
  const start = Date.parse(r.run_started_at ?? r.created_at);
  return Number.isFinite(start) ? Math.max(0, now - start) : 0;
}

/** A job's or step's duration (counted from its start while it runs). */
export function partMs(p: { duration_ms?: number; started_at?: string; status: string }, now: number): number | null {
  if (p.duration_ms !== undefined) return p.duration_ms;
  if (!p.started_at || p.status !== 'in_progress') return null;
  const start = Date.parse(p.started_at);
  return Number.isFinite(start) ? Math.max(0, now - start) : null;
}

/** The workflow's run on github.com (also its attempt). */
export const runUrl = (r: Pick<GhaRunSummary, 'html_url'>, attempt?: number | null): string => (attempt ? `${r.html_url}/attempts/${attempt}` : r.html_url);
