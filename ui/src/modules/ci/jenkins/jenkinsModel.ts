// Pure helpers of the Jenkins console (no Svelte, no I/O): the job tree's
// visible rows, the build the page opens on, the stage the log lands on,
// status words, exact rebuild correlation, popover clamping, and the capped
// log buffer (design jenkins-devops.md §3, §6).
import type { JenkinsBuildSummary, JenkinsJob, JenkinsStage } from '../../../lib/api/types';
import type { StatusInfo } from '../../../lib/status';
import { jobLabel } from '../../../lib/jenkins/replayModel.ts';

export { jobLabel };

/** Lines the log pane keeps: the visible window plus 2,000 (design §6). */
export const LOG_KEEP = 2_000 + 120;
/** Maximum characters retained for a single log line before truncating. */
export const LOG_MAX_LINE_BYTES = 16 * 1024;
/** Maximum total characters retained across the entire log buffer. */
export const LOG_MAX_TOTAL_BYTES = 1024 * 1024;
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

/** The capped log buffer: complete lines (at most `keep` lines and bounded
 *  total/per-line byte budgets) + the unfinished tail of the last chunk. */
export interface LogBuf {
  lines: string[];
  partial: string;
  dropped: number;
  bytes: number;
  omittedBytes: number;
  partialTruncated: boolean;
}

export function emptyLog(): LogBuf {
  return { lines: [], partial: '', dropped: 0, bytes: 0, omittedBytes: 0, partialTruncated: false };
}

function capLine(line: string, maxLineBytes: number, buf: LogBuf): { text: string; truncated: boolean } {
  if (line.length <= maxLineBytes) return { text: line, truncated: false };
  const omitted = line.length - maxLineBytes;
  buf.omittedBytes += omitted;
  return { text: line.slice(0, maxLineBytes) + LINE_TRUNC_MARKER, truncated: true };
}

function evictBudget(buf: LogBuf, keep: number, maxTotalBytes: number): void {
  const over = buf.lines.length - keep;
  if (over > 0) {
    for (let i = 0; i < over; i++) buf.bytes -= buf.lines[i].length;
    buf.lines.splice(0, over);
    buf.dropped += over;
  }
  if (buf.bytes > maxTotalBytes && buf.lines.length > 0) {
    let drop = 0;
    while (drop < buf.lines.length && buf.bytes > maxTotalBytes) {
      buf.bytes -= buf.lines[drop].length;
      drop++;
    }
    if (drop > 0) {
      buf.lines.splice(0, drop);
      buf.dropped += drop;
    }
  }
  if (buf.bytes < 0) buf.bytes = 0;
}

/** Append a chunk IN PLACE (`lines` is mutated: bump a version to redraw).
 *  Enforces line count, per-line length, and total retained size budgets so a
 *  producer that omits newlines cannot grow the buffer without bound. */
export function appendLog(
  buf: LogBuf,
  text: string,
  keep = LOG_KEEP,
  maxLineBytes = LOG_MAX_LINE_BYTES,
  maxTotalBytes = LOG_MAX_TOTAL_BYTES,
): void {
  if (!text) return;
  let pos = 0;

  // If the current partial line already hit its per-line cap, discard any
  // continuation bytes until the next newline without allocating/growing.
  if (buf.partialTruncated) {
    const nl = text.indexOf('\n');
    if (nl < 0) {
      buf.omittedBytes += text.length;
      return;
    }
    buf.omittedBytes += nl;
    buf.lines.push(buf.partial);
    // `buf.partial` length is already accounted for in `buf.bytes`.
    buf.partial = '';
    buf.partialTruncated = false;
    pos = nl + 1;
    if (pos >= text.length) {
      evictBudget(buf, keep, maxTotalBytes);
      return;
    }
  }

  // Handle the first segment joining onto `buf.partial`.
  const firstNl = text.indexOf('\n', pos);
  if (firstNl < 0) {
    const tail = text.slice(pos);
    const room = maxLineBytes - buf.partial.length;
    if (tail.length <= room) {
      buf.partial += tail;
      buf.bytes += tail.length;
    } else {
      const take = Math.max(0, room);
      const omitted = tail.length - take;
      const added = tail.slice(0, take) + LINE_TRUNC_MARKER;
      buf.partial += added;
      buf.bytes += added.length;
      buf.omittedBytes += omitted;
      buf.partialTruncated = true;
    }
    evictBudget(buf, keep, maxTotalBytes);
    return;
  }

  // Complete the in-progress partial line.
  const firstPart = text.slice(pos, firstNl);
  buf.bytes -= buf.partial.length;
  const completed = capLine(buf.partial + firstPart, maxLineBytes, buf);
  buf.partial = '';
  buf.partialTruncated = false;
  buf.lines.push(completed.text);
  buf.bytes += completed.text.length;
  pos = firstNl + 1;

  // Process remaining lines in `text` without creating a giant intermediate string.
  while (pos < text.length) {
    const nl = text.indexOf('\n', pos);
    if (nl < 0) {
      const rem = text.slice(pos);
      const capped = capLine(rem, maxLineBytes, buf);
      buf.partial = capped.text;
      buf.bytes += capped.text.length;
      buf.partialTruncated = capped.truncated;
      break;
    }
    const seg = text.slice(pos, nl);
    const capped = capLine(seg, maxLineBytes, buf);
    buf.lines.push(capped.text);
    buf.bytes += capped.text.length;
    pos = nl + 1;
  }

  evictBudget(buf, keep, maxTotalBytes);
}

/** Every line to draw: the complete ones and the unfinished last line. */
export function logRows(buf: LogBuf): string[] {
  return buf.partial ? [...buf.lines, buf.partial] : buf.lines;
}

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
  return `${stageAccessiblePath(ancestors, name)}: ${statusLabel}, ${duration}`;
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
