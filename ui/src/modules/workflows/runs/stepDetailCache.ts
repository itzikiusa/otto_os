// Per-run node detail cache + step-switch throttle calculation for StepPane.
// Switching to a different step always fetches immediately (0 ms delay);
// live updates to the SAME running step are throttled to at most once/second.
import type { NodeRunState } from '../../../lib/api/types';

export interface NodeExecutionIdentity {
  nodeId: string;
  attempts: number;
  startedAt: string | null;
  threadId: string | null;
  detailVersion?: string | number;
  status?: string;
}

interface CacheEntry {
  body: NodeRunState;
  detailVersion?: string | number;
}

const TERMINAL_NODE_STATUS = new Set(['success', 'error', 'skipped']);

/** Delay before fetching a step detail body: 0 ms on step switch, throttled only
 *  when refetching the SAME node on live ticks. */
export function detailFetchDelayMs(
  lastFetchedNodeId: string | null,
  nextNodeId: string,
  lastFetchAt: number,
  nowMs: number,
  throttleMs = 1000,
): number {
  if (lastFetchedNodeId !== nextNodeId) return 0;
  return Math.max(0, lastFetchAt + throttleMs - nowMs);
}

export function nodeIdentity(node: NodeRunState | null | undefined): NodeExecutionIdentity | null {
  if (!node) return null;
  return {
    nodeId: node.node_id,
    attempts: node.attempts ?? 0,
    startedAt: node.started_at ?? null,
    threadId: node.thread?.thread_id ?? null,
    detailVersion: node.detail_version,
    status: node.status,
  };
}

/** Whether a cached `NodeRunState` body matches the current node execution identity. */
export function matchesNodeIdentity(body: NodeRunState, id: NodeExecutionIdentity): boolean {
  if (body.node_id !== id.nodeId) return false;
  if ((body.attempts ?? 0) !== id.attempts) return false;
  if ((body.started_at ?? null) !== id.startedAt) return false;
  if (body.thread?.thread_id && id.threadId && body.thread.thread_id !== id.threadId) return false;
  return true;
}

/** Per-run cache of fetched `NodeRunState` detail bodies. */
export class StepDetailCache {
  private byRun = new Map<string, Map<string, CacheEntry>>();
  private maxRuns: number;

  constructor(maxRuns = 8) {
    this.maxRuns = Math.max(1, maxRuns);
  }

  get(runId: string, id: NodeExecutionIdentity): NodeRunState | null {
    const entry = this.byRun.get(runId)?.get(id.nodeId);
    if (!entry) return null;
    return matchesNodeIdentity(entry.body, id) ? entry.body : null;
  }

  /** True when the cached body is already up-to-date and no network fetch is needed
   *  (a finished step whose identity and detail_version still match). */
  isFresh(runId: string, id: NodeExecutionIdentity): boolean {
    const entry = this.byRun.get(runId)?.get(id.nodeId);
    if (!entry || !matchesNodeIdentity(entry.body, id)) return false;
    if (!TERMINAL_NODE_STATUS.has(id.status ?? entry.body.status)) return false;
    if (id.detailVersion !== undefined && entry.detailVersion !== id.detailVersion) return false;
    return true;
  }

  set(runId: string, body: NodeRunState, detailVersion?: string | number): void {
    let runMap = this.byRun.get(runId);
    if (!runMap) {
      if (this.byRun.size >= this.maxRuns) {
        const oldest = this.byRun.keys().next().value;
        if (oldest !== undefined) this.byRun.delete(oldest);
      }
      runMap = new Map();
      this.byRun.set(runId, runMap);
    }
    runMap.set(body.node_id, { body, detailVersion });
  }

  clearRun(runId: string): void {
    this.byRun.delete(runId);
  }

  clear(): void {
    this.byRun.clear();
  }
}
