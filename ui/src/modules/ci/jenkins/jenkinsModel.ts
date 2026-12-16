// Pure helpers of the Jenkins console (no Svelte, no I/O): the job tree's
// visible rows, the build the page opens on, the stage the log lands on,
// status words, exact rebuild correlation and popover clamping (design
// jenkins-devops.md §3, §6).
import type { JenkinsBuildDetail, JenkinsBuildSummary, JenkinsJob, JenkinsStage } from '../../../lib/api/types';
import type { StatusInfo } from '../../../lib/status';
import { jobLabel } from '../../../lib/jenkins/replayModel.ts';

export { jobLabel };

const LINE_TRUNC_MARKER = ' … [line truncated]';

export interface PagedJenkinsJob extends JenkinsJob {
  children?: PagedJenkinsJob[];
  children_has_more?: boolean;
  children_next_offset?: number;
}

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
  job: PagedJenkinsJob;
  depth: number;
}

/** The rows the tree shows: expanded containers' children, or — while a
 *  filter is typed — every match with its ancestors (expanded), computed in a
 *  single O(N) bottom-up pass without rechecking descendants per ancestor. */
export function visibleRows(tree: readonly PagedJenkinsJob[], open: ReadonlySet<string>, filter: string): TreeRow[] {
  const q = filter.trim().toLowerCase();
  const out: TreeRow[] = [];
  if (!q) {
    const walk = (nodes: readonly PagedJenkinsJob[], depth: number): void => {
      for (const j of nodes) {
        out.push({ job: j, depth });
        if (j.children && open.has(j.full_name)) walk(j.children, depth + 1);
      }
    };
    walk(tree, 0);
    return out;
  }
  const collect = (nodes: readonly PagedJenkinsJob[], depth: number): boolean => {
    let any = false;
    for (const j of nodes) {
      const selfMatch = jobLabel(j.full_name).toLowerCase().includes(q);
      const start = out.length;
      out.push({ job: j, depth });
      const childMatch = j.children ? collect(j.children, depth + 1) : false;
      if (selfMatch || childMatch) {
        any = true;
      } else {
        out.length = start;
      }
    }
    return any;
  };
  collect(tree, 0);
  return out;
}

function* jobsOf(tree: readonly PagedJenkinsJob[]): Generator<PagedJenkinsJob> {
  for (const j of tree) {
    if (!isContainer(j)) yield j;
    if (j.children) yield* jobsOf(j.children);
  }
}

/** A re-read tree keeps the children loaded since (expanded folders deeper
 *  than the read, and extra pages loaded past 500): a node the new read left
 *  without children takes the old node's. */
export function keepLoaded(next: PagedJenkinsJob[], prev: readonly PagedJenkinsJob[]): PagedJenkinsJob[] {
  const old = new Map(prev.map((j) => [j.full_name, j]));
  for (const j of next) {
    const o = old.get(j.full_name);
    if (!o?.children) continue;
    if (!j.children) {
      j.children = o.children;
      j.children_has_more = o.children_has_more;
      j.children_next_offset = o.children_next_offset;
    } else {
      const merged = keepLoaded(j.children, o.children);
      // Preserve any extra paginated children loaded past the first page.
      if (j.children_has_more && o.children.length > merged.length) {
        const seen = new Set(merged.map((c) => c.full_name));
        for (const extra of o.children) {
          if (!seen.has(extra.full_name)) {
            merged.push(extra);
            seen.add(extra.full_name);
          }
        }
        // An exhausted old cursor is revived at the loaded count (see the root).
        j.children_next_offset = o.children_next_offset ?? merged.length;
      }
      j.children = merged;
    }
  }
  return next;
}

export function findJob(tree: readonly PagedJenkinsJob[], full: string): PagedJenkinsJob | null {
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

/** The job the page opens on when it has no saved place (DESIGN §6 landing
 *  rule): the first job waiting for input, else the first pinned one, else
 *  `openingJob`. With the `hot` setting, `openingJob` straight away. */
export function landingJob(
  tree: readonly JenkinsJob[],
  waiting: readonly string[],
  pinned: readonly string[],
  remembered: string | null,
  mode: 'place' | 'hot',
): string | null {
  return (mode === 'place' ? (waiting[0] ?? pinned[0]) : undefined) ?? openingJob(tree, remembered);
}

/** A matrix branch can pause while its ancestors still run. Track every paused
 *  node for input refreshes and only count top-level stages preceding the first
 *  pause. A wait known solely from controller status has no stage boundary. */
export function stagePauses(stages: readonly JenkinsStage[]) {
  const ids: string[] = [];
  function visit(stage: JenkinsStage) {
    if (stage.status === 'paused') ids.push(stage.id);
    stage.children.forEach(visit);
  }
  let boundary: number | undefined;
  for (const [index, stage] of stages.entries()) {
    visit(stage);
    if (ids.length) boundary ??= index;
  }
  return { ids, before: stages.slice(0, boundary ?? 0) };
}

/** Re-read Environments when a deploy stage ends, including inside a matrix cell. */
export function endedDeployCount(stages: readonly JenkinsStage[]): number {
  let count = 0;
  for (const stage of stages) {
    if (/deploy/i.test(stage.name) && /^(success|failed|failure|unstable|aborted)$/.test(stage.status)) count++;
    if (stage.children.length) count += endedDeployCount(stage.children);
  }
  return count;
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

export interface CauseEntry {
  short_description: string;
  class?: string;
  original_number?: number;
}

const REBUILD_CAUSE_RE = /\b(?:replayed|rebuilt|rebuild of)\s+#(\d+)(?!\d)/i;

/** True when a build's causes match a Rebuild or Replay of exact `sourceNumber`
 *  (never matching a prefix like `#123` for `#12`). */
export function isRebuildCauseFor(
  causes: readonly (string | CauseEntry)[],
  sourceNumber: number,
  kind: 'any' | 'replay' | 'rebuild' = 'any',
): boolean {
  for (const c of causes) {
    if (typeof c !== 'string') {
      if (c.original_number !== undefined) {
        if (c.original_number !== sourceNumber) continue;
        if (kind === 'any') return true;
        const desc = c.short_description.toLowerCase();
        if (kind === 'replay' && desc.includes('replayed')) return true;
        if (kind === 'rebuild' && (desc.includes('rebuilt') || desc.includes('rebuild'))) return true;
        if (!desc) return true;
      }
      const m = REBUILD_CAUSE_RE.exec(c.short_description);
      if (m && Number(m[1]) === sourceNumber) {
        const word = m[0].toLowerCase();
        if (kind === 'any') return true;
        if (kind === 'replay' && word.startsWith('replayed')) return true;
        if (kind === 'rebuild' && word.startsWith('rebuil')) return true;
      }
      continue;
    }
    const m = REBUILD_CAUSE_RE.exec(c);
    if (m && Number(m[1]) === sourceNumber) {
      const word = m[0].toLowerCase();
      if (kind === 'any') return true;
      if (kind === 'replay' && word.startsWith('replayed')) return true;
      if (kind === 'rebuild' && word.startsWith('rebuil')) return true;
    }
  }
  return false;
}

/** Full stage path including ancestors (e.g. `Matrix › OS=linux › Build`). */
export function stageAccessiblePath(ancestors: readonly string[], name: string): string {
  return ancestors.length > 0 ? `${ancestors.join(' › ')} › ${name}` : name;
}

/** Accessible name for a stage graph control including its branch ancestry. */
export function stageAccessibleLabel(
  ancestors: readonly string[],
  name: string,
  statusLabel: string,
  duration: string,
): string {
  return `${stageAccessiblePath(ancestors, name)} ${duration} · ${statusLabel}`;
}

/** Tooltip text for a stage graph control including its branch ancestry. */
export function stageTooltip(
  ancestors: readonly string[],
  name: string,
  statusLabel: string,
  duration: string,
): string {
  return `${stageAccessiblePath(ancestors, name)} · ${statusLabel} · ${duration}`;
}

export interface PopoverRect {
  left: number;
  top: number;
  bottom: number;
}

export interface PopoverPlacement {
  x: number;
  y: number;
  maxH: number;
}

/** Compute viewport-clamped fixed coordinates and max-height for a popover
 *  anchored to `anchor` so neither the header nor close button can escape. */
export function computePopoverPlacement(
  anchor: PopoverRect,
  viewport: { width: number; height: number },
  measuredHeight: number,
  maxWidth = 340,
  margin = 8,
): PopoverPlacement {
  const vw = Math.max(200, viewport.width);
  const vh = Math.max(160, viewport.height);
  const w = Math.min(maxWidth, vw - margin * 2);
  const maxH = Math.max(120, Math.min(480, vh - margin * 2));
  const h = Math.min(measuredHeight > 0 ? measuredHeight : maxH, maxH);
  const x = Math.max(margin, Math.min(anchor.left, vw - w - margin));
  const above = anchor.top - h - 6;
  const preferred = above >= margin ? above : anchor.bottom + 6;
  const y = Math.max(margin, Math.min(preferred, vh - h - margin));
  return { x: Math.round(x), y: Math.round(y), maxH: Math.round(maxH) };
}

/** Group only when the repository and full commit are unambiguous. Older
 * controllers may supply only a short revision or a checkout number. */
export function checkoutGroups(changes: JenkinsBuildDetail['changes']) {
  const groups = new Map<string, JenkinsBuildDetail['changes']>();
  changes.forEach((c, index) => {
    const key = c.repository_group != null && /^(?:[a-f0-9]{40}|[a-f0-9]{64})$/i.test(c.commit)
      ? `${c.repository_group}/${c.commit.toLowerCase()}`
      : `item/${index}`;
    const group = groups.get(key);
    if (group) group.push(c);
    else groups.set(key, [c]);
  });
  return [...groups.values()];
}

/** Matrix cells often share their final stage name. Use node ids for the
 * link and include all ancestors when identifying the source in the UI. */
export function stageLocations(stages: readonly JenkinsStage[]) {
  const index = new Map<string, { stage: JenkinsStage; path: string; depth: number }>();
  function visit(nodes: readonly JenkinsStage[], parents: string[]) {
    for (const stage of nodes) {
      if (stage.id) index.set(stage.id, { stage, path: stageAccessiblePath(parents, stage.name), depth: parents.length });
      visit(stage.children, [...parents, stage.name]);
    }
  }
  visit(stages, []);
  return index;
}
