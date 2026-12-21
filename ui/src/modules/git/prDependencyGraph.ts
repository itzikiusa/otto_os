// OT-14.03: Track dependent PRs across repositories with explicit landing
// prerequisites, topological landing-order computation, cycle detection, and
// live re-evaluation when a prerequisite PR is merged, closed, or superseded.
import { safeJsonParseObject } from '../../lib/safeJson.ts';
import { lsGet, lsSet } from '../../lib/storage.ts';

export const PR_DEPENDENCY_STORAGE_KEY = 'otto_pr_dependency_graph_v1';

export type PrDependencyState = 'open' | 'merged' | 'closed' | 'superseded';

export interface PrRef {
  repoId: string;
  repoLabel?: string;
  prNumber: number;
}

export interface PrDependencyNode extends PrRef {
  title?: string;
  url?: string | null;
  state: PrDependencyState;
  /** Replacement PR when `state === 'superseded'`. */
  supersededBy?: PrRef | null;
  updatedAt?: string;
}

export interface PrDependencyEdge {
  /** PR that must wait before merging (e.g. consumer change). */
  dependent: PrRef;
  /** PR that must land first (e.g. API change). */
  prerequisite: PrRef;
  /** Optional explanation (e.g. "Consumes /v2/billing response shape"). */
  reason?: string;
  createdAt?: string;
}

export interface PrDependencyGraph {
  nodes: Record<string, PrDependencyNode>;
  edges: PrDependencyEdge[];
}

export type PrerequisiteEvaluationStatus =
  | 'satisfied'
  | 'waiting_open'
  | 'blocked_closed'
  | 'blocked_superseded'
  | 'cycle';

export interface EvaluatedPrerequisite {
  edge: PrDependencyEdge;
  node: PrDependencyNode;
  status: PrerequisiteEvaluationStatus;
  /** True when `node.state === 'superseded'` and an active replacement can be re-pointed. */
  needsRepoint: boolean;
  /** Resolved terminal replacement PR along a superseding chain (if any). */
  replacement: PrDependencyNode | null;
  /** Human-readable status explanation. */
  message: string;
}

export interface LandingStep {
  order: number;
  key: string;
  node: PrDependencyNode;
  isTarget: boolean;
  /** Replacement PR if this step was superseded. */
  supersededBy: PrDependencyNode | null;
}

export interface LandingPlan {
  targetKey: string;
  target: PrDependencyNode;
  /** Required landing sequence: prerequisites first, target PR last. */
  landingOrder: LandingStep[];
  /** Direct prerequisites of the target PR with evaluated readiness. */
  directPrerequisites: EvaluatedPrerequisite[];
  /** All transitive prerequisites (including indirect cross-repo hops). */
  allPrerequisites: EvaluatedPrerequisite[];
  /** Any PRs in the graph that depend on this target PR (downstream consumers). */
  dependents: PrDependencyNode[];
  hasCycle: boolean;
  cycleKeys: string[];
  /** Aggregate readiness for merging the target PR. */
  status: 'ready' | 'blocked' | 'cycle';
  /** Actionable blocking reasons suitable for PrMergeModal. */
  blockingReasons: string[];
  /** Direct prerequisites that were superseded and offer a 1-click re-point action. */
  supersededActions: { oldPrerequisite: PrRef; replacement: PrRef; replacementState: PrDependencyState }[];
}

const VALID_STATES = new Set<PrDependencyState>(['open', 'merged', 'closed', 'superseded']);

/** Canonical cross-repository node key (`repoId#prNumber`). */
export function prNodeKey(ref: Pick<PrRef, 'repoId' | 'prNumber'>): string {
  return `${ref.repoId.trim()}#${ref.prNumber}`;
}

export function formatPrRef(ref: Pick<PrRef, 'repoId' | 'repoLabel' | 'prNumber'>): string {
  const label = (ref.repoLabel ?? '').trim() || ref.repoId.trim();
  return `${label} #${ref.prNumber}`;
}

export function emptyDependencyGraph(): PrDependencyGraph {
  return { nodes: {}, edges: [] };
}

function normalizeRef(raw: unknown): PrRef | null {
  if (!raw || typeof raw !== 'object') return null;
  const o = raw as Record<string, unknown>;
  const repoId = typeof o.repoId === 'string' ? o.repoId.trim() : '';
  const prNumber = typeof o.prNumber === 'number' && Number.isInteger(o.prNumber) && o.prNumber > 0 ? o.prNumber : 0;
  if (!repoId || prNumber <= 0) return null;
  const repoLabel = typeof o.repoLabel === 'string' && o.repoLabel.trim() ? o.repoLabel.trim() : undefined;
  return { repoId, ...(repoLabel ? { repoLabel } : {}), prNumber };
}

function normalizeNode(raw: unknown): PrDependencyNode | null {
  const ref = normalizeRef(raw);
  if (!ref) return null;
  const o = raw as Record<string, unknown>;
  const state: PrDependencyState =
    typeof o.state === 'string' && VALID_STATES.has(o.state as PrDependencyState)
      ? (o.state as PrDependencyState)
      : 'open';
  const supersededBy = state === 'superseded' ? normalizeRef(o.supersededBy) : null;
  const title = typeof o.title === 'string' && o.title.trim() ? o.title.trim() : undefined;
  const url = typeof o.url === 'string' && o.url.trim() ? o.url.trim() : null;
  const updatedAt = typeof o.updatedAt === 'string' ? o.updatedAt : undefined;
  return {
    ...ref,
    ...(title ? { title } : {}),
    ...(url ? { url } : {}),
    state,
    ...(supersededBy ? { supersededBy } : {}),
    ...(updatedAt ? { updatedAt } : {}),
  };
}

/** Map Otto's provider PR state (`open | merged | declined`) to dependency graph state. */
export function mapProviderPrState(state: string | null | undefined): PrDependencyState {
  if (state === 'merged') return 'merged';
  if (state === 'declined' || state === 'closed') return 'closed';
  return 'open';
}

const listeners = new Set<() => void>();

/** Subscribe to persisted graph updates across components (sidebar <-> merge modal). */
export function subscribeDependencyGraph(fn: () => void): () => void {
  listeners.add(fn);
  return () => {
    listeners.delete(fn);
  };
}

function notifyGraphChanged(): void {
  for (const fn of listeners) fn();
}

/** Load and validate the cross-repo PR dependency graph using `safeJsonParseObject`. */
export function loadDependencyGraph(storageKey = PR_DEPENDENCY_STORAGE_KEY): PrDependencyGraph {
  const raw = lsGet(storageKey);
  const parsed = safeJsonParseObject<{ nodes?: unknown; edges?: unknown } | null>(raw, null);
  if (!parsed) return emptyDependencyGraph();

  const nodes: Record<string, PrDependencyNode> = {};
  if (parsed.nodes && typeof parsed.nodes === 'object' && !Array.isArray(parsed.nodes)) {
    for (const val of Object.values(parsed.nodes as Record<string, unknown>)) {
      const n = normalizeNode(val);
      if (n) nodes[prNodeKey(n)] = n;
    }
  }

  const edges: PrDependencyEdge[] = [];
  const edgeKeys = new Set<string>();
  if (Array.isArray(parsed.edges)) {
    for (const e of parsed.edges) {
      if (!e || typeof e !== 'object') continue;
      const obj = e as Record<string, unknown>;
      const dependent = normalizeRef(obj.dependent);
      const prerequisite = normalizeRef(obj.prerequisite);
      if (!dependent || !prerequisite) continue;
      const dk = prNodeKey(dependent);
      const pk = prNodeKey(prerequisite);
      if (dk === pk) continue;
      const ek = `${dk}->${pk}`;
      if (edgeKeys.has(ek)) continue;
      edgeKeys.add(ek);
      const reason = typeof obj.reason === 'string' && obj.reason.trim() ? obj.reason.trim() : undefined;
      const createdAt = typeof obj.createdAt === 'string' ? obj.createdAt : undefined;
      edges.push({
        dependent,
        prerequisite,
        ...(reason ? { reason } : {}),
        ...(createdAt ? { createdAt } : {}),
      });
      if (!nodes[dk]) nodes[dk] = { ...dependent, state: 'open' };
      if (!nodes[pk]) nodes[pk] = { ...prerequisite, state: 'open' };
    }
  }

  return { nodes, edges };
}

export function saveDependencyGraph(
  graph: PrDependencyGraph,
  storageKey = PR_DEPENDENCY_STORAGE_KEY,
): void {
  lsSet(storageKey, JSON.stringify(graph));
  notifyGraphChanged();
}

/** Strictly parse a positive PR integer from a text or numeric form binding. */
export function parsePositivePrNumber(raw: string | number | null | undefined): number | null {
  if (raw === null || raw === undefined) return null;
  if (typeof raw === 'number') {
    return Number.isInteger(raw) && raw > 0 ? raw : null;
  }
  const s = String(raw).trim();
  if (!/^[1-9]\d*$/.test(s)) return null;
  const n = Number(s);
  return Number.isSafeInteger(n) && n > 0 ? n : null;
}

function ensureNode(
  nodes: Record<string, PrDependencyNode>,
  ref: PrRef,
  defaults?: Partial<PrDependencyNode>,
  opts?: { preserveExistingState?: boolean },
): Record<string, PrDependencyNode> {
  const key = prNodeKey(ref);
  const prev = nodes[key];
  const preserve = opts?.preserveExistingState === true && prev !== undefined;
  const state: PrDependencyState = preserve
    ? prev.state
    : (defaults?.state ?? prev?.state ?? 'open');
  const supersededBy = preserve
    ? prev.supersededBy
    : (defaults?.supersededBy !== undefined ? defaults.supersededBy : prev?.supersededBy);
  const next: PrDependencyNode = {
    repoId: ref.repoId.trim(),
    prNumber: ref.prNumber,
    repoLabel: ref.repoLabel ?? prev?.repoLabel ?? defaults?.repoLabel,
    title: defaults?.title ?? prev?.title,
    url: defaults?.url !== undefined ? defaults.url : prev?.url,
    state,
    supersededBy,
    updatedAt: defaults?.updatedAt ?? prev?.updatedAt,
  };
  return { ...nodes, [key]: next };
}

/** Link `dependent` as requiring `prerequisite` to land first. */
export function linkPrerequisite(
  graph: PrDependencyGraph,
  dependent: PrRef,
  prerequisite: PrRef,
  opts?: {
    reason?: string;
    dependentMeta?: Partial<PrDependencyNode>;
    prerequisiteMeta?: Partial<PrDependencyNode>;
  },
): { graph: PrDependencyGraph; added: boolean; selfLoop: boolean } {
  const dk = prNodeKey(dependent);
  const pk = prNodeKey(prerequisite);
  if (dk === pk) return { graph, added: false, selfLoop: true };

  let nodes = ensureNode(graph.nodes, dependent, opts?.dependentMeta, { preserveExistingState: true });
  // Preserve existing prerequisite node state & supersession when linking an
  // additional consumer to an already-tracked (e.g. merged or superseded) PR.
  nodes = ensureNode(nodes, prerequisite, opts?.prerequisiteMeta, { preserveExistingState: true });

  const exists = graph.edges.some(
    (e) => prNodeKey(e.dependent) === dk && prNodeKey(e.prerequisite) === pk,
  );
  if (exists) {
    const edges = opts?.reason !== undefined
      ? graph.edges.map((e) =>
          prNodeKey(e.dependent) === dk && prNodeKey(e.prerequisite) === pk
            ? { ...e, reason: opts.reason?.trim() || undefined }
            : e,
        )
      : graph.edges;
    return { graph: { nodes, edges }, added: false, selfLoop: false };
  }

  const edge: PrDependencyEdge = {
    dependent: { repoId: dependent.repoId.trim(), prNumber: dependent.prNumber, ...(dependent.repoLabel ? { repoLabel: dependent.repoLabel } : {}) },
    prerequisite: { repoId: prerequisite.repoId.trim(), prNumber: prerequisite.prNumber, ...(prerequisite.repoLabel ? { repoLabel: prerequisite.repoLabel } : {}) },
    ...(opts?.reason?.trim() ? { reason: opts.reason.trim() } : {}),
    createdAt: new Date().toISOString(),
  };

  return {
    graph: { nodes, edges: [...graph.edges, edge] },
    added: true,
    selfLoop: false,
  };
}

/** Remove an explicit prerequisite edge between `dependent` and `prerequisite`. */
export function unlinkPrerequisite(
  graph: PrDependencyGraph,
  dependent: PrRef,
  prerequisite: PrRef,
): PrDependencyGraph {
  const dk = prNodeKey(dependent);
  const pk = prNodeKey(prerequisite);
  const edges = graph.edges.filter(
    (e) => !(prNodeKey(e.dependent) === dk && prNodeKey(e.prerequisite) === pk),
  );
  return { nodes: { ...graph.nodes }, edges };
}

/**
 * Update a PR node's state (e.g. `merged`, `closed`, or `superseded` with `supersededBy`).
 * When `state === 'superseded'` and `supersededBy` is provided, ensures the replacement PR
 * node is also tracked in the graph so landing order and re-point actions work immediately.
 */
export function updatePrNodeState(
  graph: PrDependencyGraph,
  ref: PrRef,
  patch: Partial<Pick<PrDependencyNode, 'state' | 'title' | 'url' | 'repoLabel' | 'supersededBy'>>,
  replacementMeta?: Partial<PrDependencyNode>,
): PrDependencyGraph {
  const key = prNodeKey(ref);
  const prev = graph.nodes[key];
  const nextState = patch.state ?? prev?.state ?? 'open';
  const nextSupersededBy =
    nextState === 'superseded'
      ? patch.supersededBy !== undefined
        ? patch.supersededBy
        : prev?.supersededBy ?? null
      : null;

  let nodes = ensureNode(graph.nodes, ref, {
    ...patch,
    state: nextState,
    supersededBy: nextSupersededBy,
    updatedAt: new Date().toISOString(),
  });

  if (nextSupersededBy) {
    nodes = ensureNode(nodes, nextSupersededBy, replacementMeta);
  }

  return { nodes, edges: [...graph.edges] };
}

/**
 * Refresh a tracked PR node from ordinary provider metadata (e.g. when opening
 * that PR in Otto). Forges have no native `superseded` state — a superseded PR
 * is typically reported as `closed` or `declined` (or still `open`) — so
 * explicit supersession (`state === 'superseded'` + `supersededBy`) is preserved
 * across provider refreshes unless the original PR itself was actually `merged`.
 */
export function syncProviderPrState(
  graph: PrDependencyGraph,
  ref: PrRef,
  meta: {
    providerState: string | null | undefined;
    title?: string;
    url?: string;
    repoLabel?: string;
  },
): { graph: PrDependencyGraph; changed: boolean } {
  const key = prNodeKey(ref);
  const cur = graph.nodes[key];
  if (!cur) return { graph, changed: false };

  const mapped = mapProviderPrState(meta.providerState);
  const preserveSuperseded = cur.state === 'superseded' && cur.supersededBy != null && mapped !== 'merged';
  const nextState: PrDependencyState = preserveSuperseded ? 'superseded' : mapped;
  const nextTitle = meta.title !== undefined ? meta.title : cur.title;
  const nextUrl = meta.url !== undefined ? meta.url : cur.url;
  const nextRepoLabel = meta.repoLabel !== undefined ? meta.repoLabel : cur.repoLabel;

  const changed =
    cur.state !== nextState ||
    cur.title !== nextTitle ||
    cur.url !== nextUrl ||
    cur.repoLabel !== nextRepoLabel;
  if (!changed) return { graph, changed: false };

  const next = updatePrNodeState(graph, ref, {
    state: nextState,
    ...(preserveSuperseded ? { supersededBy: cur.supersededBy } : {}),
    title: nextTitle,
    url: nextUrl,
    repoLabel: nextRepoLabel,
  });
  return { graph: next, changed: true };
}

/** Follow a `supersededBy` chain to the latest active replacement PR (guarding against cycles). */
export function resolveSupersedingPr(
  graph: PrDependencyGraph,
  ref: PrRef,
): PrDependencyNode | null {
  const visited = new Set<string>([prNodeKey(ref)]);
  let cur: PrDependencyNode | undefined = graph.nodes[prNodeKey(ref)];
  let latest: PrDependencyNode | null = null;
  while (cur && cur.state === 'superseded' && cur.supersededBy) {
    const nextKey = prNodeKey(cur.supersededBy);
    if (visited.has(nextKey)) break;
    visited.add(nextKey);
    const nextNode: PrDependencyNode = graph.nodes[nextKey] ?? {
      ...cur.supersededBy,
      state: 'open',
    };
    latest = nextNode;
    cur = nextNode;
  }
  return latest;
}

/**
 * One-click action: re-point a dependent PR's prerequisite from a superseded PR
 * to its resolved superseding replacement PR.
 */
export function repointSupersededPrerequisite(
  graph: PrDependencyGraph,
  dependent: PrRef,
  oldPrerequisite: PrRef,
): { graph: PrDependencyGraph; repointedTo: PrDependencyNode | null } {
  const replacement = resolveSupersedingPr(graph, oldPrerequisite);
  if (!replacement) return { graph, repointedTo: null };
  const dk = prNodeKey(dependent);
  const ok = prNodeKey(oldPrerequisite);
  const rk = prNodeKey(replacement);
  if (dk === rk) return { graph, repointedTo: null };

  const existingEdge = graph.edges.find(
    (e) => prNodeKey(e.dependent) === dk && prNodeKey(e.prerequisite) === ok,
  );
  const withoutOld = unlinkPrerequisite(graph, dependent, oldPrerequisite);
  const linked = linkPrerequisite(withoutOld, dependent, replacement, {
    reason: existingEdge?.reason,
    prerequisiteMeta: replacement,
  });
  return { graph: linked.graph, repointedTo: replacement };
}

function evaluateEdge(
  graph: PrDependencyGraph,
  edge: PrDependencyEdge,
  inCycle: boolean,
): EvaluatedPrerequisite {
  const key = prNodeKey(edge.prerequisite);
  const node: PrDependencyNode = graph.nodes[key] ?? { ...edge.prerequisite, state: 'open' };
  const label = formatPrRef(node);

  if (inCycle) {
    return {
      edge,
      node,
      status: 'cycle',
      needsRepoint: false,
      replacement: null,
      message: `Circular dependency involving ${label}`,
    };
  }

  if (node.state === 'merged') {
    return {
      edge,
      node,
      status: 'satisfied',
      needsRepoint: false,
      replacement: null,
      message: `${label} is merged`,
    };
  }

  if (node.state === 'superseded') {
    const replacement = resolveSupersedingPr(graph, node);
    if (replacement) {
      const repLabel = formatPrRef(replacement);
      const repHint =
        replacement.state === 'merged'
          ? `${repLabel} is merged — re-point prerequisite to confirm landing order`
          : replacement.state === 'closed'
            ? `${repLabel} was closed without merging`
            : `re-point prerequisite and wait for ${repLabel} to merge`;
      return {
        edge,
        node,
        status: 'blocked_superseded',
        needsRepoint: true,
        replacement,
        message: `${label} was superseded by ${repLabel} (${repHint})`,
      };
    }
    return {
      edge,
      node,
      status: 'blocked_superseded',
      needsRepoint: false,
      replacement: null,
      message: `${label} was superseded with no replacement PR linked`,
    };
  }

  if (node.state === 'closed') {
    return {
      edge,
      node,
      status: 'blocked_closed',
      needsRepoint: false,
      replacement: null,
      message: `${label} was closed without merging`,
    };
  }

  return {
    edge,
    node,
    status: 'waiting_open',
    needsRepoint: false,
    replacement: null,
    message: `Waiting for ${label} to merge first`,
  };
}

/**
 * Compute the topological landing order, detect cycles, and evaluate live
 * prerequisite readiness for `target` across all linked repositories.
 */
export function evaluateLandingPlan(graph: PrDependencyGraph, target: PrRef): LandingPlan {
  const targetKey = prNodeKey(target);
  const targetNode: PrDependencyNode = graph.nodes[targetKey] ?? { ...target, state: 'open' };

  // Build adjacency: dependentKey -> outgoing edges (its prerequisites)
  const prereqsOf = new Map<string, PrDependencyEdge[]>();
  const dependentsOfTarget: PrDependencyNode[] = [];
  for (const e of graph.edges) {
    const dk = prNodeKey(e.dependent);
    const pk = prNodeKey(e.prerequisite);
    (prereqsOf.get(dk) ?? prereqsOf.set(dk, []).get(dk)!).push(e);
    if (pk === targetKey) {
      dependentsOfTarget.push(graph.nodes[dk] ?? { ...e.dependent, state: 'open' });
    }
  }

  // DFS from target along prerequisite edges to compute post-order topological
  // sequence (prerequisites BEFORE dependents) and detect any cycles.
  const color = new Map<string, 0 | 1 | 2>(); // 0=unvisited, 1=visiting, 2=done
  const postOrder: string[] = [];
  const cycleSet = new Set<string>();
  const reachableEdges: PrDependencyEdge[] = [];
  const visitedEdgeKeys = new Set<string>();

  function dfs(nodeKey: string, stack: string[]): void {
    color.set(nodeKey, 1);
    const edges = [...(prereqsOf.get(nodeKey) ?? [])].sort((a, b) =>
      prNodeKey(a.prerequisite).localeCompare(prNodeKey(b.prerequisite)),
    );
    for (const edge of edges) {
      const pk = prNodeKey(edge.prerequisite);
      const ek = `${nodeKey}->${pk}`;
      if (!visitedEdgeKeys.has(ek)) {
        visitedEdgeKeys.add(ek);
        reachableEdges.push(edge);
      }
      const c = color.get(pk) ?? 0;
      if (c === 1) {
        // Cycle detected: mark all nodes on the cycle slice
        const startIdx = stack.indexOf(pk);
        if (startIdx >= 0) {
          for (let i = startIdx; i < stack.length; i++) cycleSet.add(stack[i]);
        }
        cycleSet.add(pk);
        cycleSet.add(nodeKey);
        continue;
      }
      if (c === 0) {
        stack.push(pk);
        dfs(pk, stack);
        stack.pop();
      }
    }
    color.set(nodeKey, 2);
    postOrder.push(nodeKey);
  }

  dfs(targetKey, [targetKey]);

  const hasCycle = cycleSet.size > 0;
  const cycleKeys = [...cycleSet].sort();

  const landingOrder: LandingStep[] = postOrder.map((key, idx) => {
    const node =
      graph.nodes[key] ??
      (key === targetKey
        ? targetNode
        : (() => {
            const [repoId, numStr] = key.split('#');
            return { repoId, prNumber: Number(numStr) || 0, state: 'open' as PrDependencyState };
          })());
    return {
      order: idx + 1,
      key,
      node,
      isTarget: key === targetKey,
      supersededBy: node.state === 'superseded' ? resolveSupersedingPr(graph, node) : null,
    };
  });

  const allPrerequisites = reachableEdges.map((edge) =>
    evaluateEdge(graph, edge, cycleSet.has(prNodeKey(edge.prerequisite)) && cycleSet.has(prNodeKey(edge.dependent))),
  );
  const directPrerequisites = allPrerequisites.filter((ev) => prNodeKey(ev.edge.dependent) === targetKey);

  const blockingReasons: string[] = [];
  const seenReasons = new Set<string>();
  const addReason = (r: string) => {
    if (!seenReasons.has(r)) {
      seenReasons.add(r);
      blockingReasons.push(r);
    }
  };

  if (hasCycle) {
    addReason(`Circular PR dependency detected (${cycleKeys.join(' ↔ ')})`);
  }
  for (const ev of allPrerequisites) {
    if (ev.status !== 'satisfied') {
      addReason(ev.message);
    }
  }

  const supersededActions = directPrerequisites
    .filter((ev) => ev.needsRepoint && ev.replacement !== null)
    .map((ev) => ({
      oldPrerequisite: ev.edge.prerequisite,
      replacement: {
        repoId: ev.replacement!.repoId,
        repoLabel: ev.replacement!.repoLabel,
        prNumber: ev.replacement!.prNumber,
      },
      replacementState: ev.replacement!.state,
    }));

  const status: LandingPlan['status'] = hasCycle
    ? 'cycle'
    : blockingReasons.length > 0
      ? 'blocked'
      : 'ready';

  return {
    targetKey,
    target: targetNode,
    landingOrder,
    directPrerequisites,
    allPrerequisites,
    dependents: dependentsOfTarget.sort((a, b) => prNodeKey(a).localeCompare(prNodeKey(b))),
    hasCycle,
    cycleKeys,
    status,
    blockingReasons,
    supersededActions,
  };
}
