// Bounded graph undo/redo stack + pure step duplication helper for the
// workflow editor. Pure TypeScript so unit tests exercise it directly.
import type { WorkflowGraph, WorkflowNode } from '../../../lib/api/types';

export interface PushOptions {
  /** Coalesce consecutive pushes with the same key within `coalesceMs`. */
  coalesceKey?: string;
  coalesceMs?: number;
  now?: number;
}

const cloneGraph = (g: WorkflowGraph): WorkflowGraph => structuredClone(g);

export class GraphHistory {
  private past: WorkflowGraph[] = [];
  private future: WorkflowGraph[] = [];
  private lastKey: string | null = null;
  private lastAt = 0;
  readonly maxSize: number;

  constructor(maxSize = 50) {
    this.maxSize = Math.max(1, maxSize);
  }

  get canUndo(): boolean {
    return this.past.length > 0;
  }

  get canRedo(): boolean {
    return this.future.length > 0;
  }

  get undoDepth(): number {
    return this.past.length;
  }

  get redoDepth(): number {
    return this.future.length;
  }

  /** True when pushing with `opts` will coalesce into the current head entry
   *  (callers can skip snapshotting the graph on rapid typing bursts). */
  wouldCoalesce(opts: PushOptions = {}): boolean {
    const now = opts.now ?? Date.now();
    const ms = opts.coalesceMs ?? 600;
    const key = opts.coalesceKey ?? null;
    return Boolean(key && key === this.lastKey && now - this.lastAt <= ms && this.past.length > 0);
  }

  /** Coalesce without creating a snapshot if possible; otherwise call `makeBefore()`. */
  pushLazy(makeBefore: () => WorkflowGraph, opts: PushOptions = {}): void {
    const now = opts.now ?? Date.now();
    if (this.wouldCoalesce({ ...opts, now })) {
      this.lastAt = now;
      this.future = [];
      return;
    }
    this.push(makeBefore(), { ...opts, now });
  }

  /** Record `before` prior to a graph mutation. Clears the redo stack. */
  push(before: WorkflowGraph, opts: PushOptions = {}): void {
    const now = opts.now ?? Date.now();
    const ms = opts.coalesceMs ?? 600;
    const key = opts.coalesceKey ?? null;
    if (key && key === this.lastKey && now - this.lastAt <= ms && this.past.length > 0) {
      this.lastAt = now;
      this.future = [];
      return;
    }
    this.past.push(cloneGraph(before));
    if (this.past.length > this.maxSize) {
      this.past.splice(0, this.past.length - this.maxSize);
    }
    this.future = [];
    this.lastKey = key;
    this.lastAt = now;
  }

  /** Pop the previous snapshot, pushing `current` onto the redo stack. */
  undo(current: WorkflowGraph): WorkflowGraph | null {
    const prev = this.past.pop();
    if (!prev) return null;
    this.future.push(cloneGraph(current));
    if (this.future.length > this.maxSize) {
      this.future.splice(0, this.future.length - this.maxSize);
    }
    this.lastKey = null;
    this.lastAt = 0;
    return cloneGraph(prev);
  }

  /** Pop the next snapshot, pushing `current` onto the undo stack. */
  redo(current: WorkflowGraph): WorkflowGraph | null {
    const next = this.future.pop();
    if (!next) return null;
    this.past.push(cloneGraph(current));
    if (this.past.length > this.maxSize) {
      this.past.splice(0, this.past.length - this.maxSize);
    }
    this.lastKey = null;
    this.lastAt = 0;
    return cloneGraph(next);
  }

  reset(): void {
    this.past = [];
    this.future = [];
    this.lastKey = null;
    this.lastAt = 0;
  }
}

/** Duplicate a non-trigger step in `graph`, returning the updated graph and new id. */
export function duplicateStepNode(
  graph: WorkflowGraph,
  nodeId: string,
  makeId?: (kind: string, existing: ReadonlySet<string>) => string,
): { graph: WorkflowGraph; newNodeId: string } | null {
  const source = graph.nodes.find((n) => n.id === nodeId);
  if (!source || source.kind === 'manual_trigger') return null;
  const existing = new Set(graph.nodes.map((n) => n.id));
  let newId = makeId
    ? makeId(source.kind, existing)
    : `${source.kind}-${Math.random().toString(36).slice(2, 7)}`;
  while (existing.has(newId)) {
    newId = `${source.kind}-${Math.random().toString(36).slice(2, 7)}`;
  }
  const copy: WorkflowNode = {
    ...structuredClone(source),
    id: newId,
    name: `${source.name || source.kind} copy`,
  };
  return {
    newNodeId: newId,
    graph: {
      nodes: [...graph.nodes, copy],
      edges: [...graph.edges],
    },
  };
}
