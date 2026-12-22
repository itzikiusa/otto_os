import type { NodeTypeSpec, WorkflowEdge, WorkflowGraph, WorkflowNode, WorkflowVersionSummary } from '../../../lib/api/types';
import { nextEdgeId } from '../canvasGeometry';
import { newStepParams } from '../inspector/util';
import { autoLayout } from './autoLayout';
import { continueClashes, missingSkills, stepProvider } from './stepRules';

/** The inspector's workflow panels. */
export const PANELS = [
  { id: 'triggers', label: 'Triggers' },
  { id: 'instructions', label: 'Instructions' },
  { id: 'versions', label: 'Versions' },
] as const;
export type Panel = (typeof PANELS)[number]['id'];

/** The newest page on top of the versions already listed (older pages stay). */
export function mergeNewestVersions(page: WorkflowVersionSummary[], have: WorkflowVersionSummary[]): WorkflowVersionSummary[] {
  const fresh = new Set(page.map((v) => v.id));
  return [...page, ...have.filter((v) => !fresh.has(v.id))];
}

export interface LocalBlocker {
  text: string;
  nodeId: string | null;
}

export function computeLocalBlockers(
  target: WorkflowGraph,
  defaultProvider: string,
  getSkillNames: (provider: string) => Set<string> | null,
  rawDrafts: Record<string, { error: string }> = {},
): LocalBlocker[] {
  const out: LocalBlocker[] = continueClashes(target).map((text) => ({ text, nodeId: null }));
  for (const n of target.nodes) {
    const skills = Array.isArray((n.params as { skills?: unknown } | null)?.skills)
      ? ((n.params as { skills: string[] }).skills)
      : [];
    if (!skills.length) continue;
    const p = stepProvider(n, defaultProvider);
    const known = getSkillNames(p);
    for (const s of missingSkills(skills, known)) {
      out.push({ text: `${n.name || n.id}: ${s} isn’t installed for ${p}.`, nodeId: n.id });
    }
  }
  for (const [nodeId, draft] of Object.entries(rawDrafts)) {
    const node = target.nodes.find((n) => n.id === nodeId);
    if (node) out.unshift({ text: `${node.name || node.id}: invalid JSON (${draft.error})`, nodeId });
  }
  return out;
}

export function insertStepOnEdgeGraph(
  graph: WorkflowGraph,
  edgeId: string,
  t: NodeTypeSpec,
): { graph: WorkflowGraph; newNodeId: string } | null {
  const edge = graph.edges.find((e) => e.id === edgeId);
  if (!edge) return null;
  const id = `${t.kind}-${Math.random().toString(36).slice(2, 7)}`;
  const rest = graph.edges.filter((e) => e.id !== edgeId);
  const e1: WorkflowEdge = {
    id: nextEdgeId(rest, edge.source, id),
    source: edge.source,
    target: id,
    ...(edge.condition ? { condition: edge.condition } : {}),
  };
  const e2: WorkflowEdge = {
    id: nextEdgeId([...rest, e1], id, edge.target),
    source: id,
    target: edge.target,
  };
  return {
    newNodeId: id,
    graph: {
      nodes: [...graph.nodes, { id, kind: t.kind, name: t.label, x: 0, y: 0, params: newStepParams(t.kind) }],
      edges: [...rest, e1, e2],
    },
  };
}

export function pasteNodeIntoGraph(
  graph: WorkflowGraph,
  copiedNode: WorkflowNode,
  selectedId: string | null,
  wireAfterFn: (
    edges: readonly WorkflowEdge[],
    after: string | null,
    id: string,
    makeId: (s: string, t: string) => string,
  ) => WorkflowEdge[],
): { graph: WorkflowGraph; newNodeId: string } {
  const existing = new Set(graph.nodes.map((n) => n.id));
  let id = `${copiedNode.kind}-${Math.random().toString(36).slice(2, 7)}`;
  while (existing.has(id)) id = `${copiedNode.kind}-${Math.random().toString(36).slice(2, 7)}`;
  const after = selectedId ?? autoLayout(graph).layers.at(-1)?.at(-1) ?? null;
  const clone: WorkflowNode = {
    ...structuredClone(copiedNode),
    id,
    name: `${copiedNode.name || copiedNode.kind} copy`,
  };
  const edges: { id: string }[] = [...graph.edges];
  const nextEdges = wireAfterFn(graph.edges, after, id, (s, tg) => {
    const eid = nextEdgeId(edges, s, tg);
    edges.push({ id: eid });
    return eid;
  });
  return {
    newNodeId: id,
    graph: {
      nodes: [...graph.nodes, clone],
      edges: nextEdges,
    },
  };
}
