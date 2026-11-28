// Pure helpers of the Jenkins console (no Svelte, no I/O): the job tree's
// visible rows, the build the page opens on, the stage the log lands on,
// status words, and the capped log buffer (design jenkins-devops.md §3, §6).
import type { JenkinsBuildSummary, JenkinsJob, JenkinsStage } from '../../../lib/api/types';
import type { StatusInfo } from '../../../lib/status';
import { jobLabel } from '../../../lib/jenkins/replayModel.ts';

export { jobLabel };

/** Lines the log pane keeps: the visible window plus 2,000 (design §6). */
export const LOG_KEEP = 2_000 + 120;

export const isContainer = (j: JenkinsJob): boolean => j.kind === 'folder' || j.kind === 'multibranch' || j.kind === 'org_folder';

/** A build's status as one word with a tone (never colour alone). */
export function buildStatus(b: Pick<JenkinsBuildSummary, 'result' | 'building'> | null | undefined): StatusInfo {
  if (!b) return { key: 'none', label: 'Not built', tone: 'neutral' };
  if (b.building) return { key: 'running', label: 'Running', tone: 'info', live: true };
  switch (b.result) {
    case 'SUCCESS':
      return { key: 'succeeded', label: 'Succeeded', tone: 'success' };
    case 'FAILURE':
      return { key: 'failed', label: 'Failed', tone: 'danger' };
    case 'UNSTABLE':
      return { key: 'unstable', label: 'Unstable', tone: 'warning' };
    case 'ABORTED':
      return { key: 'aborted', label: 'Aborted', tone: 'neutral' };
    default:
      return { key: 'not_built', label: 'Not built', tone: 'neutral' };
  }
}

/** A stage's status word (Graph View's lower-case vocabulary). */
export function stageStatus(s: string): StatusInfo {
  switch (s) {
    case 'success':
      return { key: 'succeeded', label: 'Succeeded', tone: 'success' };
    case 'failed':
    case 'failure':
      return { key: 'failed', label: 'Failed', tone: 'danger' };
    case 'unstable':
      return { key: 'unstable', label: 'Unstable', tone: 'warning' };
    case 'running':
    case 'in_progress':
      return { key: 'running', label: 'Running', tone: 'info', live: true };
    case 'paused':
      return { key: 'waiting', label: 'Waiting', tone: 'warning' };
    case 'aborted':
      return { key: 'aborted', label: 'Aborted', tone: 'neutral' };
    case 'queued':
      return { key: 'queued', label: 'Queued', tone: 'neutral' };
    default:
      return { key: 'skipped', label: s === 'not_built' || s === 'skipped' ? 'Skipped' : s || 'Unknown', tone: 'neutral' };
  }
}

export interface TreeRow {
  job: JenkinsJob;
  depth: number;
}

/** The rows the tree shows: expanded containers' children, or — while a
 *  filter is typed — every match with its ancestors (expanded). */
export function visibleRows(tree: readonly JenkinsJob[], open: ReadonlySet<string>, filter: string): TreeRow[] {
  const q = filter.trim().toLowerCase();
  const out: TreeRow[] = [];
  const matches = (j: JenkinsJob): boolean =>
    jobLabel(j.full_name).toLowerCase().includes(q) || (j.children ?? []).some(matches);
  const walk = (nodes: readonly JenkinsJob[], depth: number): void => {
    for (const j of nodes) {
      if (q && !matches(j)) continue;
      out.push({ job: j, depth });
      if (j.children && (q || open.has(j.full_name))) walk(j.children, depth + 1);
    }
  };
  walk(tree, 0);
  return out;
}

function* jobsOf(tree: readonly JenkinsJob[]): Generator<JenkinsJob> {
  for (const j of tree) {
    if (!isContainer(j)) yield j;
    if (j.children) yield* jobsOf(j.children);
  }
}

/** A re-read tree keeps the children loaded since (expanded folders deeper
 *  than the read): a node the new read left without children takes the old
 *  node's. */
export function keepLoaded(next: JenkinsJob[], prev: readonly JenkinsJob[]): JenkinsJob[] {
  const old = new Map(prev.map((j) => [j.full_name, j]));
  for (const j of next) {
    const o = old.get(j.full_name);
    if (!o?.children) continue;
    j.children = j.children ? keepLoaded(j.children, o.children) : o.children;
  }
  return next;
}

export function findJob(tree: readonly JenkinsJob[], full: string): JenkinsJob | null {
  for (const j of tree) {
    if (j.full_name === full) return j;
    const hit = j.children ? findJob(j.children, full) : null;
    if (hit) return hit;
  }
  return null;
}

/** The job the page opens on (design §3): the most recent failed or running
 *  build of the controller, else the remembered job, else the newest build
 *  of any job, else the first job. */
export function openingJob(tree: readonly JenkinsJob[], remembered: string | null): string | null {
  const all = [...jobsOf(tree)];
  const newest = (list: JenkinsJob[]) =>
    list.reduce<JenkinsJob | null>((best, j) => (!best || (j.last_build?.timestamp ?? 0) > (best.last_build?.timestamp ?? 0) ? j : best), null);
  const hot = newest(all.filter((j) => j.last_build && (j.last_build.building || j.last_build.result === 'FAILURE')));
  if (hot) return hot.full_name;
  if (remembered && all.some((j) => j.full_name === remembered)) return remembered;
  return (newest(all.filter((j) => j.last_build)) ?? all[0])?.full_name ?? null;
}

/** The stage the log lands on: the first failed (or unstable) leaf — a
 *  failing parallel branch rather than its parent — else the running one. */
export function landingStage(stages: readonly JenkinsStage[]): JenkinsStage | null {
  const find = (list: readonly JenkinsStage[], want: (s: string) => boolean): JenkinsStage | null => {
    for (const s of list) {
      if (!want(s.status)) continue;
      return find(s.children, want) ?? s;
    }
    return null;
  };
  return find(stages, (s) => s === 'failed' || s === 'failure') ?? find(stages, (s) => s === 'unstable') ?? find(stages, (s) => s === 'running');
}

// Every escape sequence a console carries: CSI (colours, cursor), OSC
// (titles, OSC 8 links; ended by BEL or ESC \) and the two-byte ones
// (charset selects, keypad modes).
// eslint-disable-next-line no-control-regex
const ESCAPES = /\u001b(?:\[[0-?]*[ -/]*[@-~]|\][^\u0007\u001b]*(?:\u0007|\u001b\\)?|[()][0-9A-Za-z]|[=>78ABDEHMNOZc])/g;

/** A console line without its escape sequences. */
export const stripAnsi = (line: string): string => line.replace(ESCAPES, '');

/** "1 h 3 min", "2 min 5 s", "12 s", "0.4 s". */
export function durationText(ms: number): string {
  if (ms < 1000) return `${(Math.max(0, ms) / 1000).toFixed(1)} s`;
  const s = Math.round(ms / 1000);
  if (s < 60) return `${s} s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m} min ${s % 60} s`;
  return `${Math.floor(m / 60)} h ${m % 60} min`;
}

/** The parent multibranch / folder of `full` ("" at the root). */
export const parentOf = (full: string): string => full.slice(0, Math.max(0, full.lastIndexOf('/')));

/** The capped log buffer: complete lines (at most `keep`) + the unfinished
 *  tail of the last chunk, and how many older lines were let go. */
export interface LogBuf {
  lines: string[];
  partial: string;
  dropped: number;
}

export function emptyLog(): LogBuf {
  return { lines: [], partial: '', dropped: 0 };
}

/** Append a chunk IN PLACE (`lines` is mutated: bump a version to redraw). */
export function appendLog(buf: LogBuf, text: string, keep = LOG_KEEP): void {
  if (!text) return;
  const parts = (buf.partial + text).split('\n');
  buf.partial = parts.pop() ?? '';
  buf.lines.push(...parts);
  const over = buf.lines.length - keep;
  if (over > 0) {
    buf.lines.splice(0, over);
    buf.dropped += over;
  }
}

/** Every line to draw: the complete ones and the unfinished last line. */
export function logRows(buf: LogBuf): string[] {
  return buf.partial ? [...buf.lines, buf.partial] : buf.lines;
}
