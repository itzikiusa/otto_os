// Read-only run diagnostics. Never evaluate a historical expression against
// today's run files or infer a branch match from a successful join.
import type { NodeRunState, WorkflowEdge, WorkflowGraph, WorkflowRun } from '../../../lib/api/types';
import { nodeSideEffect } from '../sideEffects.ts';
import { branchSide } from '../editor/canvasViewport.ts';
import { topoOrder } from './stepOrder.ts';

type Decision = { state: 'Matched' | 'Skipped' | 'Held' | 'Unknown'; reason: string };
type Origin = { id: string | null; path: string; before: 'missing' | 'present' | 'input' | 'unknown'; count: number };

function decision(edge: WorkflowEdge, node?: NodeRunState): Decision {
  if (!node || node.status !== 'success') return { state: 'Unknown', reason: 'The source step did not complete successfully.' };
  const prefix = `edge → ${edge.target} not taken (${edge.condition})`;
  const out = node.output as Record<string, unknown> | null;
  const side = branchSide('condition', edge.condition ?? '');
  const binary = side && typeof out?.result === 'boolean';
  const fact = binary ? `output.result is ${out?.result}` : '';
  const lines = node.logs ?? [];
  for (let i = lines.length - 1; i >= 0; i--) {
    const line = lines[i];
    if (line === `edge → ${edge.target} matched [${edge.id}]`) return { state: 'Matched', reason: 'Condition evaluated true.' };
    if (line === `Inconclusive · response body incomplete. Held edge to ${edge.target} (${edge.condition})`) {
      return { state: 'Held', reason: 'The response body was incomplete.' };
    }
    if (line === prefix || line.startsWith(prefix + ' · ')) {
      return { state: 'Skipped', reason: line.slice(prefix.length + 3) || fact || 'The condition did not pass. This run has no further detail.' };
    }
    if (line === `edge → ${edge.target} not taken (approval denied)`) return { state: 'Skipped', reason: 'Approval was denied.' };
    if (line === `edge → ${edge.target} not taken (missing approval decision)`) return { state: 'Skipped', reason: 'Approval was missing.' };
  }
  if (!edge.condition) return { state: 'Matched', reason: 'Unconditional connection.' };
  if (binary) return { state: out?.result === (side === 'yes') ? 'Matched' : 'Skipped', reason: fact };
  if (/^\s*output\.approved\s*==\s*false\s*$/.test(edge.condition) && out?.approved === false) {
    return { state: 'Matched', reason: 'Approval was denied.' };
  }
  return { state: 'Unknown', reason: 'No decision recorded for this connection.' };
}

function fieldPath(parent: string, key: string, array: boolean): string {
  if (array) return `${parent}[${key}]`;
  return /^[A-Za-z_]\w*$/.test(key) ? `${parent}.${key}` : `${parent}[${JSON.stringify(key)}]`;
}

export function runEvidence(run: Pick<WorkflowRun, 'nodes' | 'input'>, graph: WorkflowGraph) {
  const states = new Map(run.nodes.map(n => [n.node_id, n]));
  const steps = new Map(graph.nodes.map(n => [n.id, n]));
  const branches: (WorkflowEdge & Decision)[] = [];
  const parents = new Map<string, string[]>();
  const uncertain = new Set<string>();
  for (const edge of graph.edges) {
    const node = states.get(edge.source);
    const result = decision(edge, node);
    if (edge.condition || result.state === 'Skipped') branches.push({ ...edge, ...result });
    if (result.state === 'Unknown' && node?.status === 'success') uncertain.add(edge.target);
    if (result.state !== 'Matched') continue;
    const incoming = parents.get(edge.target) ?? [];
    incoming.push(edge.source);
    parents.set(edge.target, incoming);
  }

  // Only exact field paths that remain null carry an origin forward. Separate
  // branches can introduce the same path independently. A join's input is keyed
  // by source ID, matching graph::assemble_input. Never store raw field values.
  const nulls: Origin[] = [];
  const byStep = new Map<string | null, Map<string, Origin>>();
  const effects: { id: string; kind: string; attempts: number; badge: string }[] = [];
  let retries = 0;
  let examined = 0;
  let limited = false;
  function scan(id: string | null, value: unknown, sources: string[]) {
    const found = new Map<string, Origin>();
    byStep.set(id, found);
    const source = sources[0] ?? null;
    const prior = source === null ? run.input : states.get(source)?.output;
    function visit(item: unknown, path: string, previous: unknown, parent: string | null, priorPath: string, depth: number) {
      if (++examined > 100_000 || nulls.length >= 4_096 || depth > 64 || path.length > 1024) { limited = true; return; }
      if (item === null) {
        const known = id !== null && !uncertain.has(id);
        const origin = known && previous === null ? byStep.get(parent)?.get(priorPath) : undefined;
        if (origin) {
          origin.count++;
          found.set(path, origin);
        } else {
          const before = id === null ? 'input' : !known || previous === null ? 'unknown' : previous === undefined ? 'missing' : 'present';
          const record: Origin = { id, path, before, count: 1 };
          nulls.push(record);
          found.set(path, record);
        }
      } else if (typeof item === 'object') {
        for (const key of Object.keys(item)) {
          if (examined > 100_000 || nulls.length >= 4_096) { limited = true; break; }
          const child = (item as Record<string, unknown>)[key];
          const next = fieldPath(path, key, Array.isArray(item));
          if (!depth && sources.length > 1) {
            visit(child, next, sources.includes(key) ? states.get(key)?.output : undefined, key, '$', depth + 1);
          } else {
            const old = previous && typeof previous === 'object' && Object.hasOwn(previous, key)
              ? (previous as Record<string, unknown>)[key] : undefined;
            visit(child, next, old, parent, fieldPath(priorPath, key, Array.isArray(previous)), depth + 1);
          }
        }
      }
    }
    visit(value, '$', sources.length > 1 ? {} : prior, source, '$', 0);
  }
  scan(null, run.input, []);
  for (const id of topoOrder(graph)) {
    const node = states.get(id);
    const step = steps.get(id);
    if (!step || !node || !['success', 'error'].includes(node.status)) continue;
    const attempts = node.attempts ?? 1;
    retries += Math.max(0, attempts - 1);
    const effect = nodeSideEffect(step);
    if (effect) effects.push({ id, kind: step.kind, attempts, badge: effect.badge });
    if (node.status === 'success' || node.output != null) scan(id, node.output, parents.get(id) ?? []);
  }
  return { branches, nulls, retries, effects, limited };
}
