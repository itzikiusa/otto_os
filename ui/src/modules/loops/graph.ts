import type { AcceptanceCriterion, GoalGraphNode, GoalLoopGraph } from '../../lib/api/types';

export function initialGraph(criteria: AcceptanceCriterion[], goal: string): GoalLoopGraph {
  return { nodes: [{ id: 'task-1', title: 'Work toward the goal', instructions: goal.trim() || 'Implement the goal and verify the associated acceptance criteria.', depends_on: [], criterion_ids: criteria.map(criterion => criterion.id) }] };
}

/** Keep task edits across a mode toggle without resurrecting deleted criteria.
 * Unassigned tasks stay visibly invalid for the user to reconnect deliberately. */
export function restoreGraph(graph: GoalLoopGraph, criteria: AcceptanceCriterion[]): GoalLoopGraph {
  const ids = new Set(criteria.map(criterion => criterion.id));
  return { nodes: graph.nodes.map(node => ({ ...node, criterion_ids: node.criterion_ids.filter(id => ids.has(id)) })) };
}

/** Presentation layers follow dependency edges; execution itself stays serial. */
export function graphLayers(graph: GoalLoopGraph): GoalGraphNode[][] {
  const byId = new Map<string, GoalGraphNode>();
  const orderIdx = new Map<string, number>();
  const inDeg = new Map<string, number>();
  const outAdj = new Map<string, string[]>();
  for (let i = 0; i < graph.nodes.length; i++) {
    const n = graph.nodes[i];
    byId.set(n.id, n);
    orderIdx.set(n.id, i);
    inDeg.set(n.id, 0);
  }
  for (let i = 0; i < graph.nodes.length; i++) {
    const n = graph.nodes[i];
    let deg = 0;
    for (let j = 0; j < n.depends_on.length; j++) {
      const dep = n.depends_on[j];
      deg++;
      if (byId.has(dep)) {
        let outs = outAdj.get(dep);
        if (!outs) { outs = []; outAdj.set(dep, outs); }
        outs.push(n.id);
      }
    }
    inDeg.set(n.id, deg);
  }
  let ready: GoalGraphNode[] = [];
  for (let i = 0; i < graph.nodes.length; i++) {
    if ((inDeg.get(graph.nodes[i].id) ?? 0) === 0) ready.push(graph.nodes[i]);
  }
  const layers: GoalGraphNode[][] = [];
  while (ready.length) {
    layers.push(ready);
    const next: GoalGraphNode[] = [];
    for (let i = 0; i < ready.length; i++) {
      const outs = outAdj.get(ready[i].id);
      if (!outs) continue;
      for (let j = 0; j < outs.length; j++) {
        const to = outs[j];
        const d = (inDeg.get(to) ?? 0) - 1;
        inDeg.set(to, d);
        if (d === 0) next.push(byId.get(to)!);
      }
    }
    if (next.length > 1) next.sort((a, b) => (orderIdx.get(a.id) ?? 0) - (orderIdx.get(b.id) ?? 0));
    ready = next;
  }
  return layers;
}

/** Mirror the server's editing constraints for immediate, actionable feedback. */
export function graphError(graph: GoalLoopGraph | null | undefined, criteria: AcceptanceCriterion[]): string | null {
  if (!graph) return null;
  if (graph.nodes.length < 1 || graph.nodes.length > 16) return 'Use between 1 and 16 graph nodes.';
  const ids = new Set(graph.nodes.map(node => node.id));
  const criterionIds = new Set<string>();
  const humanCriteria = new Set<string>();
  for (let i = 0; i < criteria.length; i++) {
    const c = criteria[i];
    criterionIds.add(c.id);
    if (c.verify_kind === 'human') humanCriteria.add(c.id);
  }
  if (ids.size !== graph.nodes.length) return 'Each graph node needs a unique ID.';
  const dependedOn = new Set<string>();
  for (let i = 0; i < graph.nodes.length; i++) {
    const deps = graph.nodes[i].depends_on;
    for (let j = 0; j < deps.length; j++) dependedOn.add(deps[j]);
  }
  const assigned = new Set<string>();
  for (const node of graph.nodes) {
    const label = node.title.trim() || 'Untitled node';
    if (!node.id.trim() || !node.title.trim() || !node.instructions.trim()) return `${label}: add a title and instructions.`;
    if (!node.criterion_ids.length) return `${label}: associate at least one acceptance criterion.`;
    const seenCrit = new Set<string>();
    let hasHuman = false;
    for (let i = 0; i < node.criterion_ids.length; i++) {
      const cid = node.criterion_ids[i];
      if (!criterionIds.has(cid)) return `${label}: a linked criterion was removed. Choose an existing criterion.`;
      if (seenCrit.has(cid)) return `${label}: each criterion can be linked only once.`;
      seenCrit.add(cid);
      assigned.add(cid);
      if (humanCriteria.has(cid)) hasHuman = true;
    }
    const seenDeps = new Set<string>();
    for (let i = 0; i < node.depends_on.length; i++) {
      const dep = node.depends_on[i];
      if (!ids.has(dep)) return `${label}: a dependency no longer exists. Choose an existing node.`;
      if (seenDeps.has(dep)) return `${label}: each dependency can be linked only once.`;
      seenDeps.add(dep);
      if (dep === node.id) return `${label}: a node cannot depend on itself.`;
    }
    if (hasHuman && dependedOn.has(node.id)) return `${label}: move human acceptance to a final task. Later work invalidates human approvals.`;
  }
  const missing = criteria.find(criterion => !assigned.has(criterion.id));
  if (missing) return `Assign “${missing.text || missing.id}” to a graph node.`;
  if (graphLayers(graph).reduce((sum, layer) => sum + layer.length, 0) !== graph.nodes.length) return 'Dependencies form a cycle. Remove a dependency so every node can become ready.';
  return null;
}

export function removeGraphNode(graph: GoalLoopGraph, id: string): GoalLoopGraph {
  return { nodes: graph.nodes.filter(node => node.id !== id).map(node => ({
    ...node, depends_on: node.depends_on.filter(dependency => dependency !== id),
  })) };
}

export function newGraphNode(graph: GoalLoopGraph, criteria: AcceptanceCriterion[]): GoalGraphNode {
  let n = graph.nodes.length + 1;
  while (graph.nodes.some(node => node.id === `task-${n}`)) n++;
  return {
    id: `task-${n}`, title: `Task ${n}`, instructions: '', depends_on: [],
    criterion_ids: criteria.length ? [criteria[0].id] : [],
  };
}
