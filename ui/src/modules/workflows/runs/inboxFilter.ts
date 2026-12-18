// Pure filtering and pagination-preserving merge helpers for RunsInbox.
import { headline, runContext, runTitle, type InboxRun } from './runWords.ts';

export type RunStatusFilter = 'all' | 'failed' | 'running' | 'succeeded' | 'canceled';

/** One visit to a run and back, held only by the surrounding Workflows page. */
export interface RunQueuePosition {
  workspaceId: string;
  focusId: string;
  scrollTop: number;
  recent: InboxRun[];
  recentKey: string;
  next: string | null;
  loadedMore: boolean;
}

export interface InboxFilterState {
  q: string;
  onlyFailed?: boolean;
  statusFilter?: RunStatusFilter;
  workflowFilter: string | null;
}

let lastRawQ = '';
let lastTerms: string[] = [];
function queryTerms(raw: string): string[] {
  if (raw === lastRawQ) return lastTerms;
  lastRawQ = raw;
  const q = raw.trim().toLowerCase();
  lastTerms = q ? q.split(/\s+/).filter(Boolean) : [];
  return lastTerms;
}

const runHayCache = new WeakMap<InboxRun, { stamp: string; overview: InboxRun['overview']; hay: string }>();
function runHaystack(run: InboxRun): string {
  const stamp = `${run.state}\0${run.status}\0${run.currentStep ?? ''}\0${run.error ?? ''}\0${run.overview?.headline ?? ''}\0${run.overview?.failed_step?.error ?? ''}`;
  const cached = runHayCache.get(run);
  if (cached && cached.stamp === stamp && cached.overview === run.overview) return cached.hay;
  const parts: string[] = [];
  const push = (v: string | null | undefined): void => {
    if (typeof v === 'string' && v.length > 0) parts.push(v);
  };
  push(run.id);
  push(run.workflowName);
  push(runTitle(run));
  push(runContext(run));
  push(headline(run));
  push(run.branch);
  push(run.repo);
  push(run.pr);
  push(run.message);
  push(run.currentStep);
  push(run.error);
  push(run.origin?.user_name);
  push(run.origin?.channel_name);
  push(run.origin?.name);
  push(run.overview?.headline);
  push(run.overview?.failed_step?.name);
  push(run.overview?.failed_step?.error);
  push(run.overview?.subject?.repo);
  push(run.overview?.subject?.branch);
  push(run.overview?.subject?.ticket?.key);
  push(run.overview?.subject?.ticket?.title);
  push(run.overview?.subject?.pr?.title);
  if (run.overview?.now?.node_names) {
    for (const n of run.overview.now.node_names) push(n);
  }
  const hay = parts.join('\n').toLowerCase();
  runHayCache.set(run, { stamp, overview: run.overview, hay });
  return hay;
}

/** Apply workflow, status, and free-text query filters to any InboxRun
 *  (both live active runs and finished recent runs). */
export function matchesRunFilter(run: InboxRun, filter: InboxFilterState): boolean {
  if (filter.workflowFilter && run.workflowId !== filter.workflowFilter) return false;
  const st = filter.statusFilter ?? (filter.onlyFailed ? 'failed' : 'all');
  if (st === 'failed' && run.state !== 'failed' && run.status !== 'error') return false;
  if (st === 'succeeded' && run.state !== 'succeeded' && run.status !== 'success') return false;
  if (st === 'canceled' && run.state !== 'canceled' && run.status !== 'canceled') return false;
  if (st === 'running' && !['running', 'waiting', 'queued', 'needs_you', 'paused', 'blocked', 'exhausted'].includes(run.state)) {
    return false;
  }
  const terms = queryTerms(filter.q);
  if (terms.length === 0) return true;
  const hay = runHaystack(run);
  return terms.every((term) => hay.includes(term));
}

/** Merge a newly fetched first page into existing paginated `recent` runs:
 *  - When `preserveTail` is false (filter changed or manual reload), replaces `recent`.
 *  - When `preserveTail` is true (background WS/poll refresh while user loaded extra
 *    pages via "Show more"), replaces the rows page 1 now covers (up to the last
 *    existing row it still holds — a row before it that page 1 lacks was pruned,
 *    retried or no longer matches) and keeps the older rows after it. */
export function mergeRecentPage(
  existing: readonly InboxRun[],
  incoming: readonly InboxRun[],
  preserveTail: boolean,
): InboxRun[] {
  if (!preserveTail || existing.length === 0) return [...incoming];
  const incomingIds = new Set(incoming.map((r) => r.id));
  let last = -1;
  existing.forEach((r, i) => { if (incomingIds.has(r.id)) last = i; });
  const tail = existing.slice(last + 1).filter((r) => !incomingIds.has(r.id));
  return [...incoming, ...tail];
}
