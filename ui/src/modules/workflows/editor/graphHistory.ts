// Byte- and depth-bounded graph undo/redo stack + pure step duplication helper
// for the workflow editor. Stores compact structural patches for historical
// steps rather than cloning full graphs on every edit.
import type { WorkflowEdge, WorkflowGraph, WorkflowNode } from '../../../lib/api/types';

export interface PushOptions {
  /** Coalesce consecutive pushes with the same key within `coalesceMs`. */
  coalesceKey?: string;
  coalesceMs?: number;
  now?: number;
}

interface GraphPatch {
  upsertNodes: WorkflowNode[];
  removedNodeIds: string[];
  nodeOrder?: string[];
  upsertEdges: WorkflowEdge[];
  removedEdgeIds: string[];
  edgeOrder?: string[];
}

type HistoryEntry =
  | { kind: 'full'; graph: WorkflowGraph; bytes: number }
  | { kind: 'patch'; patch: GraphPatch; bytes: number };

const DEFAULT_MAX_BYTES = 16 * 1024 * 1024;
const cloneGraph = (g: WorkflowGraph): WorkflowGraph => structuredClone(g);
const estimateBytes = (v: unknown): number => 2 * (JSON.stringify(v)?.length ?? 2);

function nodeEqual(a: WorkflowNode, b: WorkflowNode): boolean {
  if (
    a.id !== b.id ||
    a.kind !== b.kind ||
    a.name !== b.name ||
    a.x !== b.x ||
    a.y !== b.y
  ) {
    return false;
  }
  if (a.retry !== b.retry && JSON.stringify(a.retry ?? null) !== JSON.stringify(b.retry ?? null)) {
    return false;
  }
  if (a.params === b.params) return true;
  return JSON.stringify(a.params ?? null) === JSON.stringify(b.params ?? null);
}

function edgeEqual(a: WorkflowEdge, b: WorkflowEdge): boolean {
  return (
    a.id === b.id &&
    a.source === b.source &&
    a.target === b.target &&
    (a.condition ?? null) === (b.condition ?? null)
  );
}

function diffGraph(from: WorkflowGraph, to: WorkflowGraph): GraphPatch {
  const fromNodes = new Map(from.nodes.map((n) => [n.id, n]));
  const toNodeIds = new Set<string>();
  const upsertNodes: WorkflowNode[] = [];
  for (const n of to.nodes) {
    toNodeIds.add(n.id);
    const prev = fromNodes.get(n.id);
    if (!prev || !nodeEqual(prev, n)) upsertNodes.push(structuredClone(n));
  }
  const removedNodeIds: string[] = [];
  for (const n of from.nodes) {
    if (!toNodeIds.has(n.id)) removedNodeIds.push(n.id);
  }
  const nodeOrderChanged =
    from.nodes.length !== to.nodes.length ||
    from.nodes.some((n, i) => to.nodes[i]?.id !== n.id);

  const fromEdges = new Map(from.edges.map((e) => [e.id, e]));
  const toEdgeIds = new Set<string>();
  const upsertEdges: WorkflowEdge[] = [];
  for (const e of to.edges) {
    toEdgeIds.add(e.id);
    const prev = fromEdges.get(e.id);
    if (!prev || !edgeEqual(prev, e)) upsertEdges.push(structuredClone(e));
  }
  const removedEdgeIds: string[] = [];
  for (const e of from.edges) {
    if (!toEdgeIds.has(e.id)) removedEdgeIds.push(e.id);
  }
  const edgeOrderChanged =
    from.edges.length !== to.edges.length ||
    from.edges.some((e, i) => to.edges[i]?.id !== e.id);

  return {
    upsertNodes,
    removedNodeIds,
    ...(nodeOrderChanged ? { nodeOrder: to.nodes.map((n) => n.id) } : {}),
    upsertEdges,
    removedEdgeIds,
    ...(edgeOrderChanged ? { edgeOrder: to.edges.map((e) => e.id) } : {}),
  };
}

function applyGraphPatch(base: WorkflowGraph, patch: GraphPatch): WorkflowGraph {
  const nodeMap = new Map<string, WorkflowNode>();
  for (const n of base.nodes) nodeMap.set(n.id, structuredClone(n));
  for (const id of patch.removedNodeIds) nodeMap.delete(id);
  for (const n of patch.upsertNodes) nodeMap.set(n.id, structuredClone(n));
  const nodes = patch.nodeOrder
    ? patch.nodeOrder.map((id) => nodeMap.get(id)).filter((n): n is WorkflowNode => !!n)
    : [...nodeMap.values()];

  const edgeMap = new Map<string, WorkflowEdge>();
  for (const e of base.edges) edgeMap.set(e.id, structuredClone(e));
  for (const id of patch.removedEdgeIds) edgeMap.delete(id);
  for (const e of patch.upsertEdges) edgeMap.set(e.id, structuredClone(e));
  const edges = patch.edgeOrder
    ? patch.edgeOrder.map((id) => edgeMap.get(id)).filter((e): e is WorkflowEdge => !!e)
    : [...edgeMap.values()];

  return { nodes, edges };
}

export class GraphHistory {
  private past: HistoryEntry[] = [];
  private future: HistoryEntry[] = [];
  private pastBytes = 0;
  private futureBytes = 0;
  private lastKey: string | null = null;
  private lastAt = 0;
  readonly maxSize: number;
  readonly maxBytes: number;

  constructor(maxSize = 50, maxBytes = DEFAULT_MAX_BYTES) {
    this.maxSize = Math.max(1, maxSize);
    this.maxBytes = Math.max(1, maxBytes);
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

  get retainedBytes(): number {
    return this.pastBytes + this.futureBytes;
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
      this.clearFuture();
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
      this.clearFuture();
      return;
    }
    // Compact the previous full head snapshot into an inverse patch relative to `before`.
    const prevIdx = this.past.length - 1;
    const prev = prevIdx >= 0 ? this.past[prevIdx] : null;
    if (prev && prev.kind === 'full') {
      const patch = diffGraph(before, prev.graph);
      const bytes = estimateBytes(patch);
      this.pastBytes += bytes - prev.bytes;
      this.past[prevIdx] = { kind: 'patch', patch, bytes };
    }
    const cloned = cloneGraph(before);
    const bytes = estimateBytes(cloned);
    this.past.push({ kind: 'full', graph: cloned, bytes });
    this.pastBytes += bytes;
    this.clearFuture();
    this.trim();
    this.lastKey = key;
    this.lastAt = now;
  }

  /** Pop the previous snapshot/patch, pushing a forward patch onto the redo stack. */
  undo(current: WorkflowGraph): WorkflowGraph | null {
    const top = this.past.pop();
    if (!top) return null;
    this.pastBytes -= top.bytes;
    const prev = top.kind === 'full' ? cloneGraph(top.graph) : applyGraphPatch(current, top.patch);
    const fwdPatch = diffGraph(prev, current);
    const fwdBytes = estimateBytes(fwdPatch);
    this.future.push({ kind: 'patch', patch: fwdPatch, bytes: fwdBytes });
    this.futureBytes += fwdBytes;
    this.trim();
    this.lastKey = null;
    this.lastAt = 0;
    return prev;
  }

  /** Pop the next patch/snapshot, pushing an inverse patch onto the undo stack. */
  redo(current: WorkflowGraph): WorkflowGraph | null {
    const top = this.future.pop();
    if (!top) return null;
    this.futureBytes -= top.bytes;
    const next = top.kind === 'full' ? cloneGraph(top.graph) : applyGraphPatch(current, top.patch);
    const invPatch = diffGraph(next, current);
    const invBytes = estimateBytes(invPatch);
    this.past.push({ kind: 'patch', patch: invPatch, bytes: invBytes });
    this.pastBytes += invBytes;
    this.trim();
    this.lastKey = null;
    this.lastAt = 0;
    return next;
  }

  reset(): void {
    this.past = [];
    this.future = [];
    this.pastBytes = 0;
    this.futureBytes = 0;
    this.lastKey = null;
    this.lastAt = 0;
  }

  private clearFuture(): void {
    this.future = [];
    this.futureBytes = 0;
  }

  private trim(): void {
    while (this.past.length > this.maxSize) {
      const dropped = this.past.shift()!;
      this.pastBytes -= dropped.bytes;
    }
    while (this.future.length > this.maxSize) {
      const dropped = this.future.shift()!;
      this.futureBytes -= dropped.bytes;
    }
    while (this.retainedBytes > this.maxBytes && (this.past.length > 0 || this.future.length > 0)) {
      if (this.past.length > 1 || (this.past.length === 1 && this.future.length === 0)) {
        const dropped = this.past.shift()!;
        this.pastBytes -= dropped.bytes;
      } else if (this.future.length > 0) {
        const dropped = this.future.shift()!;
        this.futureBytes -= dropped.bytes;
      }
    }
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
