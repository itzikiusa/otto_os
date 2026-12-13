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
  const q = filter.q.trim().toLowerCase();
  if (!q) return true;
  const terms = q.split(/\s+/).filter(Boolean);
  const fields: (string | null | undefined)[] = [
    run.id,
    run.workflowName,
    runTitle(run),
    runContext(run),
    headline(run),
    run.branch,
    run.repo,
    run.pr,
    run.message,
    run.currentStep,
    run.error,
    run.origin?.user_name,
    run.origin?.channel_name,
    run.origin?.name,
    run.overview?.headline,
    run.overview?.failed_step?.name,
    run.overview?.failed_step?.error,
    run.overview?.subject?.repo,
    run.overview?.subject?.branch,
    run.overview?.subject?.ticket?.key,
    run.overview?.subject?.ticket?.title,
    run.overview?.subject?.pr?.title,
    ...(run.overview?.now?.node_names ?? []),
  ];
  const haystack = fields.filter((f): f is string => typeof f === 'string' && f.length > 0).map((f) => f.toLowerCase());
  return terms.every((term) => haystack.some((h) => h.includes(term)));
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
