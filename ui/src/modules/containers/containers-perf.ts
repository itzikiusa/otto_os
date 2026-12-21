// Pure performance, retention, and scope helpers for Otto's Containers module:
// pre-indexed container search, virtual list flattening, full-stack scope
// counters, client-side table pagination, log line/byte budgets, linear-time
// KMP log overlap matching, and image pull progress state transitions.

import type {
  ContainerLogLine,
  EngineEvents,
  ContainerSummary,
  ImageSummary,
  PullStreamEvent,
  VolumeSummary,
} from '../../lib/api/types/containers';

export type { PullStreamEvent };
import {
  composeProjectOf,
  composeServiceOf,
  formatPortsSummary,
  type ContainerGroup,
  type ContainerStateFilter,
} from './containers-util.ts';

export type ResourceUsageState = 'in_use' | 'unused' | 'unknown';

export const RESOURCE_PAGE_SIZE = 50;
export const MAX_LOG_LINE_CHARS = 16_384;
export const MAX_RETAINED_LOG_BYTES = 2 * 1024 * 1024;
export const MAX_RETAINED_LOG_LINES = 5000;

export interface IndexedContainer {
  container: ContainerSummary;
  stateBucket: 'running' | 'paused' | 'stopped';
  searchText: string;
  project: string | null;
  service: string | null;
  portsSummary: string;
}

export interface StackCounts {
  running: number;
  total: number;
}

export type ContainerListRow =
  | {
      kind: 'group';
      key: string;
      group: ContainerGroup;
      fullRunning: number;
      fullTotal: number;
      isFiltered: boolean;
    }
  | {
      kind: 'container';
      key: string;
      container: ContainerSummary;
      portsSummary: string;
      service: string | null;
    };

export interface ImagePullLayer {
  downloadBytes?: number;
  status: string;
  progress?: string;
  current?: number;
  total?: number;
}

export interface ImagePullJob {
  reference: string;
  status: 'running' | 'done' | 'error' | 'canceled';
  summary: string;
  layers: Record<string, ImagePullLayer>;
  digest: string | null;
  error: string | null;
  events: string[];
}

/** Pre-index searchable fields, state buckets, compose metadata, and formatted
 *  ports once per inventory update so typing never re-scans raw objects. */
export function indexContainers(containers: readonly ContainerSummary[]): IndexedContainer[] {
  return containers.map((c) => {
    const st = c.state.toLowerCase();
    const stateBucket =
      st === 'running' || st === 'restarting' ? 'running' : st === 'paused' ? 'paused' : 'stopped';
    const project = composeProjectOf(c);
    const service = composeServiceOf(c);
    const portTokens = c.ports
      .map((p) => (p.public_port != null ? `${p.public_port} ${p.private_port}` : `${p.private_port}`))
      .join(' ');
    const searchText = `${c.name}\0${c.short_id}\0${c.id}\0${c.image}\0${project ?? ''}\0${service ?? ''}\0${portTokens}`.toLowerCase();
    return {
      container: c,
      stateBucket,
      searchText,
      project,
      service,
      portsSummary: formatPortsSummary(c.ports),
    };
  });
}

/** Filter pre-indexed containers by query and state bucket. */
export function filterIndexedContainers(
  indexed: readonly IndexedContainer[],
  query: string,
  stateFilter: ContainerStateFilter = 'all',
): IndexedContainer[] {
  const q = query.trim().toLowerCase();
  if (stateFilter === 'all' && !q) return indexed.slice();
  return indexed.filter((item) => {
    if (stateFilter !== 'all' && item.stateBucket !== stateFilter) return false;
    if (!q) return true;
    return item.searchText.includes(q);
  });
}

/** Compute unfiltered per-Compose-project running/total counts so stack actions
 *  and confirmations always reflect the true full-stack scope under filters. */
export function computeStackStats(containers: readonly ContainerSummary[]): Map<string, StackCounts> {
  const stats = new Map<string, StackCounts>();
  for (const c of containers) {
    const project = composeProjectOf(c);
    if (!project) continue;
    let cur = stats.get(project);
    if (!cur) {
      cur = { running: 0, total: 0 };
      stats.set(project, cur);
    }
    cur.total += 1;
    if (c.state.toLowerCase() === 'running') cur.running += 1;
  }
  return stats;
}

/** Flatten grouped stacks + open container rows for virtualized rendering. */
export function flattenContainerGroups(
  groups: readonly ContainerGroup[],
  collapsed: Readonly<Record<string, boolean>>,
  fullStackStats: ReadonlyMap<string, StackCounts>,
  indexById?: ReadonlyMap<string, IndexedContainer>,
): ContainerListRow[] {
  const rows: ContainerListRow[] = [];
  for (const group of groups) {
    const full = group.project ? fullStackStats.get(group.project) : undefined;
    const fullRunning = full ? full.running : group.runningCount;
    const fullTotal = full ? full.total : group.totalCount;
    rows.push({
      kind: 'group',
      key: `hdr:${group.key}`,
      group,
      fullRunning,
      fullTotal,
      isFiltered: full !== undefined && group.totalCount !== full.total,
    });
    if (!collapsed[group.key]) {
      for (const c of group.containers) {
        const idx = indexById?.get(c.id);
        rows.push({
          kind: 'container',
          key: `row:${c.id}`,
          container: c,
          portsSummary: idx ? idx.portsSummary : formatPortsSummary(c.ports),
          service: idx ? idx.service : composeServiceOf(c),
        });
      }
    }
  }
  return rows;
}

/** Stable client-side pagination slice for large resource tables. */
export function paginateItems<T>(
  items: readonly T[],
  requestedPage: number,
  pageSize = RESOURCE_PAGE_SIZE,
): { items: T[]; page: number; pageCount: number; start: number; end: number; total: number } {
  const total = items.length;
  const size = Math.max(1, pageSize);
  const pageCount = Math.max(1, Math.ceil(total / size));
  const page = Math.min(Math.max(1, requestedPage), pageCount);
  const startIdx = (page - 1) * size;
  const endIdx = Math.min(total, startIdx + size);
  return {
    items: items.slice(startIdx, endIdx),
    page,
    pageCount,
    start: total === 0 ? 0 : startIdx + 1,
    end: endIdx,
    total,
  };
}

/** Clamp a single log line's character length to keep retained memory bounded. */
export function clampLogLineText(
  text: string,
  maxChars = MAX_LOG_LINE_CHARS,
): { text: string; clamped: boolean } {
  if (text.length <= maxChars) return { text, clamped: false };
  return { text: `${text.slice(0, maxChars)}… [truncated]`, clamped: true };
}

/** Approximate UTF-16 byte footprint of a retained log entry. */
export function estimateLogLineBytes(
  line: Pick<ContainerLogLine, 'stream' | 'timestamp' | 'text'>,
): number {
  return (line.text.length + (line.timestamp?.length ?? 0) + line.stream.length) * 2 + 64;
}

/** Enforce both retained-line and retained-byte budgets on a log buffer,
 *  evicting oldest lines from the front while always keeping the newest line. */
export function enforceLogRetentionBudget<
  T extends Pick<ContainerLogLine, 'stream' | 'timestamp' | 'text'>,
>(
  lines: readonly T[],
  maxLines = MAX_RETAINED_LOG_LINES,
  maxBytes = MAX_RETAINED_LOG_BYTES,
): { lines: T[]; trimmedByBytes: boolean; trimmedByLines: boolean } {
  let start = 0;
  let trimmedByLines = false;
  if (lines.length > maxLines) {
    start = lines.length - maxLines;
    trimmedByLines = true;
  }
  let totalBytes = 0;
  let trimmedByBytes = false;
  let keepFrom = lines.length;
  for (let i = lines.length - 1; i >= start; i--) {
    const cost = estimateLogLineBytes(lines[i]);
    if (keepFrom < lines.length && totalBytes + cost > maxBytes) {
      trimmedByBytes = true;
      break;
    }
    totalBytes += cost;
    keepFrom = i;
  }
  if (keepFrom === 0) return { lines: lines.slice(), trimmedByBytes, trimmedByLines };
  return { lines: lines.slice(keepFrom), trimmedByBytes, trimmedByLines };
}

function logLineKey(l: Pick<ContainerLogLine, 'stream' | 'timestamp' | 'text'>): string {
  return `${l.timestamp ?? ''}\0${l.stream}\0${clampLogLineText(l.text).text}`;
}

/** Linear-time O(N + M) KMP longest suffix-of-`existing` / prefix-of-`incoming`
 *  overlap matcher over canonical log line identities. */
export function findLongestOverlapLinear(
  existing: readonly ContainerLogLine[],
  incoming: readonly ContainerLogLine[],
): number {
  const cap = Math.min(existing.length, incoming.length);
  if (cap === 0) return 0;
  const pat = new Array<string>(cap);
  for (let i = 0; i < cap; i++) pat[i] = logLineKey(incoming[i]);

  const lps = new Int32Array(cap);
  for (let i = 1, k = 0; i < cap; i++) {
    while (k > 0 && pat[i] !== pat[k]) k = lps[k - 1];
    if (pat[i] === pat[k]) k += 1;
    lps[i] = k;
  }

  const offset = existing.length - cap;
  let matched = 0;
  for (let i = 0; i < cap; i++) {
    const key = logLineKey(existing[offset + i]);
    while (matched > 0 && key !== pat[matched]) matched = lps[matched - 1];
    if (key === pat[matched]) matched += 1;
  }
  return matched;
}

/** Classify an image's container usage state, distinguishing unknown usage. */
export function imageUsageState(img: ImageSummary): ResourceUsageState {
  if (img.in_use) return 'in_use';
  if (img.usage_unknown) return 'unknown';
  return 'unused';
}

/** Classify a volume's container usage state, distinguishing unreported/unknown usage. */
export function volumeUsageState(v: VolumeSummary): ResourceUsageState {
  if (v.in_use) return 'in_use';
  if (v.usage_unknown || v.ref_count === -1) return 'unknown';
  return 'unused';
}

/** Apply one NDJSON pull progress event immutably to the active `ImagePullJob`. */
export function applyPullStreamEvent(job: ImagePullJob, ev: PullStreamEvent): ImagePullJob {
  const layers = { ...job.layers };
  if (ev.id) {
    layers[ev.id] = {
      status: ev.status,
      progress: ev.progress ?? undefined,
      current: ev.current ?? undefined,
      total: ev.total ?? undefined,
      downloadBytes: ev.status === 'Downloading' && ev.total != null ? ev.total : layers[ev.id]?.downloadBytes,
    };
  }
  const summary = ev.id ? `${ev.id}: ${ev.status}` : ev.status || job.summary;
  const events = ev.status
    ? [...job.events.slice(-29), ev.id ? `${ev.id} ${ev.status}` : ev.status]
    : job.events;
  const digest = ev.digest ?? job.digest;
  if (ev.phase === 'done') {
    return { ...job, status: 'done', summary: ev.status || 'Image pulled', layers, digest, error: null, events };
  }
  if (ev.phase === 'error') {
    return {
      ...job,
      status: 'error',
      summary: ev.status || 'Pull failed',
      layers,
      digest,
      error: ev.error || ev.status || 'Image pull failed',
      events,
    };
  }
  return { ...job, summary, layers, digest, events };
}

export interface ConfirmPromptSpec {
  body: string;
  title: string;
  confirmLabel: string;
  danger: boolean;
}

/** Build the confirmation dialog copy for disruptive container actions (stop, restart, kill, remove). */
export function containerActionConfirm(
  c: Pick<ContainerSummary, 'name' | 'state'>,
  action: 'start' | 'stop' | 'restart' | 'pause' | 'unpause' | 'kill' | 'remove',
  ctxLabel: string,
): ConfirmPromptSpec | null {
  const isRunning = c.state.toLowerCase() === 'running';
  if (action === 'remove') {
    return {
      body: isRunning
        ? `Force remove running container “${c.name}” on ${ctxLabel}? The container will be stopped immediately and its writable layer deleted.`
        : `Remove container “${c.name}” from ${ctxLabel}? Its writable filesystem layer will be deleted.`,
      title: 'Remove container',
      confirmLabel: isRunning ? 'Force remove container' : 'Remove container',
      danger: true,
    };
  }
  if (action === 'kill') {
    return {
      body: `Force-kill container “${c.name}” on ${ctxLabel} with SIGKILL? In-flight work inside the container will terminate immediately.`,
      title: 'Kill container',
      confirmLabel: 'Kill container',
      danger: true,
    };
  }
  if (action === 'stop') {
    return {
      body: `Stop container “${c.name}” on ${ctxLabel}? Active connections and in-flight work inside it will be interrupted.`,
      title: 'Stop container',
      confirmLabel: 'Stop container',
      danger: true,
    };
  }
  if (action === 'restart') {
    return {
      body: `Restart container “${c.name}” on ${ctxLabel}? Active connections and in-flight work inside it will be briefly interrupted.`,
      title: 'Restart container',
      confirmLabel: 'Restart container',
      danger: true,
    };
  }
  return null;
}

/** Build the confirmation dialog copy for disruptive Compose stack actions using full-stack counts. */
export function stackActionConfirm(
  project: string,
  action: 'start' | 'stop' | 'restart',
  ctxLabel: string,
  full: StackCounts | undefined,
): ConfirmPromptSpec | null {
  const scopeDesc = full
    ? `${full.total} ${full.total === 1 ? 'container' : 'containers'} (${full.running} running)`
    : 'all containers';
  if (action === 'stop') {
    return {
      body: `Stop ${scopeDesc} in Compose stack “${project}” on ${ctxLabel}? Running workloads in this stack will be interrupted.`,
      title: 'Stop Compose stack',
      confirmLabel: 'Stop stack',
      danger: true,
    };
  }
  if (action === 'restart') {
    return {
      body: `Restart ${scopeDesc} in Compose stack “${project}” on ${ctxLabel}? Active connections across the stack will be briefly interrupted.`,
      title: 'Restart Compose stack',
      confirmLabel: 'Restart stack',
      danger: true,
    };
  }
  return null;
}

/** Build the confirmation dialog copy for stopping/restarting the embedded Kiri runtime. */
export function runtimeActionConfirm(
  action: 'stop' | 'restart',
  isKiriActive: boolean,
  runningCount: number | null,
  ctxLabel: string,
): ConfirmPromptSpec | null {
  const countText = runningCount != null ? `${runningCount} running Kiri ${runningCount === 1 ? 'container' : 'containers'}` : '';
  if (action === 'stop') {
    const body = isKiriActive
      ? runningCount && runningCount > 0
        ? `Stop the embedded Kiri runtime? ${countText} will be stopped.`
        : 'Stop the embedded Kiri runtime? You can start it again at any time from Containers.'
      : `Stop the embedded Kiri runtime? Any containers currently running inside Kiri will be stopped (${ctxLabel} is currently active and won’t be affected).`;
    return { body, title: 'Stop Kiri runtime', confirmLabel: 'Stop Kiri runtime', danger: true };
  }
  if (!isKiriActive || (runningCount !== null && runningCount > 0)) {
    const body = isKiriActive
      ? `Restart the embedded Kiri runtime? ${countText} will be interrupted during restart.`
      : `Restart the embedded Kiri runtime? Any containers currently running inside Kiri will be interrupted (${ctxLabel} is currently active and won’t be affected).`;
    return { body, title: 'Restart Kiri runtime', confirmLabel: 'Restart Kiri runtime', danger: true };
  }
  return null;
}



export function shouldRefresh(events: EngineEvents | null, lastRefreshMs: number, nowMs: number): boolean {
  return !events || events.missed || events.changed.length > 0 || nowMs - lastRefreshMs >= 30_000;
}
