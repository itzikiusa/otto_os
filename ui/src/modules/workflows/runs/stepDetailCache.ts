// Per-run node detail cache + step-switch throttle calculation for StepPane.
// Switching to a different step always fetches immediately (0 ms delay);
// live updates to the SAME running step are throttled to at most once/second.
// Byte- and entry-bounded LRU cache that keeps the currently active step body pinned.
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
  key: string;
  runId: string;
  nodeId: string;
  body: NodeRunState;
  detailVersion?: string | number;
  bytes: number;
}

const TERMINAL_NODE_STATUS = new Set(['success', 'error', 'skipped']);
const DEFAULT_MAX_BYTES = 16 * 1024 * 1024;
const DEFAULT_MAX_ENTRIES = 64;

// Logs are the bulk of a live body (refetched every second): sum their lengths
// instead of re-serializing them; the rest is small and stringified once.
const estimateBytes = (body: NodeRunState): number => {
  let chars = JSON.stringify({ ...body, logs: undefined })?.length ?? 2;
  for (const line of body.logs ?? []) chars += line.length + 3;
  return 2 * chars;
};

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

/** Byte-bounded LRU cache of fetched `NodeRunState` detail bodies with active-body pinning. */
export class StepDetailCache {
  private entries = new Map<string, CacheEntry>();
  private runOrder = new Map<string, Set<string>>();
  private pinnedKey: string | null = null;
  private totalBytes = 0;
  private maxRuns: number;
  private maxBytes: number;
  private maxEntries: number;

  constructor(maxRuns = 8, maxBytes = DEFAULT_MAX_BYTES, maxEntries = DEFAULT_MAX_ENTRIES) {
    this.maxRuns = Math.max(1, maxRuns);
    this.maxBytes = Math.max(1, maxBytes);
    this.maxEntries = Math.max(1, maxEntries);
  }

  private key(runId: string, nodeId: string): string {
    return `${runId}\u0000${nodeId}`;
  }

  get retainedBytes(): number {
    return this.totalBytes;
  }

  get entryCount(): number {
    return this.entries.size;
  }

  /** Pin the currently viewed `(runId, nodeId)` so eviction never drops it while active. */
  pin(runId: string | null, nodeId: string | null): void {
    this.pinnedKey = runId && nodeId ? this.key(runId, nodeId) : null;
    this.evict();
  }

  get(runId: string, id: NodeExecutionIdentity): NodeRunState | null {
    const k = this.key(runId, id.nodeId);
    const entry = this.entries.get(k);
    if (!entry) return null;
    if (!matchesNodeIdentity(entry.body, id)) return null;
    this.touch(k, entry);
    return entry.body;
  }

  /** True when the cached body is already up-to-date and no network fetch is needed
   *  (a finished step whose identity and detail_version still match). */
  isFresh(runId: string, id: NodeExecutionIdentity): boolean {
    const entry = this.entries.get(this.key(runId, id.nodeId));
    if (!entry || !matchesNodeIdentity(entry.body, id)) return false;
    if (!TERMINAL_NODE_STATUS.has(id.status ?? entry.body.status)) return false;
    if (id.detailVersion !== undefined && entry.detailVersion !== id.detailVersion) return false;
    return true;
  }

  set(runId: string, body: NodeRunState, detailVersion?: string | number): void {
    const k = this.key(runId, body.node_id);
    const prev = this.entries.get(k);
    if (prev) {
      this.totalBytes -= prev.bytes;
      this.entries.delete(k);
    }
    const bytes = estimateBytes(body);
    const entry: CacheEntry = {
      key: k,
      runId,
      nodeId: body.node_id,
      body,
      detailVersion,
      bytes,
    };
    this.entries.set(k, entry);
    this.totalBytes += bytes;

    let nodes = this.runOrder.get(runId);
    if (nodes) {
      this.runOrder.delete(runId);
      this.runOrder.set(runId, nodes);
    } else {
      nodes = new Set();
      this.runOrder.set(runId, nodes);
    }
    nodes.add(k);
    this.evict();
  }

  clearRun(runId: string): void {
    const keys = this.runOrder.get(runId);
    if (keys) {
      for (const k of keys) this.removeKey(k);
      this.runOrder.delete(runId);
    }
  }

  clear(): void {
    this.entries.clear();
    this.runOrder.clear();
    this.totalBytes = 0;
  }

  private touch(k: string, entry: CacheEntry): void {
    this.entries.delete(k);
    this.entries.set(k, entry);
    const nodes = this.runOrder.get(entry.runId);
    if (nodes) {
      this.runOrder.delete(entry.runId);
      this.runOrder.set(entry.runId, nodes);
    }
  }

  private removeKey(k: string): void {
    const entry = this.entries.get(k);
    if (!entry) return;
    this.totalBytes -= entry.bytes;
    this.entries.delete(k);
    const nodes = this.runOrder.get(entry.runId);
    if (nodes) {
      nodes.delete(k);
      if (nodes.size === 0) this.runOrder.delete(entry.runId);
    }
  }

  private evict(): void {
    // 1. Cap distinct runs (never dropping a run holding the pinned key).
    for (const [runId, keys] of [...this.runOrder]) {
      if (this.runOrder.size <= this.maxRuns) break;
      if (this.pinnedKey && keys.has(this.pinnedKey)) continue;
      this.clearRun(runId);
    }
    // 2. Cap total entries and total retained bytes (never evicting the active pinned body).
    for (const [k] of this.entries) {
      if (this.entries.size <= this.maxEntries && this.totalBytes <= this.maxBytes) break;
      if (k === this.pinnedKey) continue;
      this.removeKey(k);
    }
  }
}
