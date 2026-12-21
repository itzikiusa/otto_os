// Run evidence comes from pinned definitions and recorded step bodies. Never
// infer a checkout from a branch name or charge an attempt by multiplying it.
import type { NodeRunState, TurnTokenUsage, WorkflowCheckpoint, WorkflowCheckpointPage, WorkflowDetail, WorkflowGraph, WorkflowRun, WorkflowRunQueue } from '../../../lib/api/types';
import { turnTokens } from '../../../lib/turnUsage.ts';
import { topoOrder } from './stepOrder.ts';

export function retryScope(graph: WorkflowGraph, start: string) {
  const order = topoOrder(graph);
  const affected = new Set([start]);
  const next = new Map<string, string[]>();
  for (const edge of graph.edges) {
    const list = next.get(edge.source) ?? [];
    list.push(edge.target);
    next.set(edge.source, list);
  }
  for (const id of affected) for (const target of next.get(id) ?? []) affected.add(target);
  return { retry: order.filter(id => affected.has(id)), keep: order.filter(id => !affected.has(id)) };
}

/** Maximum sum of measured step durations along one executed dependency path.
 * Parallel siblings contribute only their longest branch. */
export function dependencyPath(graph: WorkflowGraph, nodes: readonly NodeRunState[]) {
  const measured = new Map(nodes.map(n => [n.node_id, n]));
  const parents = new Map<string, string[]>();
  for (const e of graph.edges) {
    const list = parents.get(e.target) ?? [];
    list.push(e.source);
    parents.set(e.target, list);
  }
  const end = new Map<string, number>();
  const previous = new Map<string, string>();
  let last = '';
  for (const id of topoOrder(graph)) {
    const n = measured.get(id);
    if (!n || !['success', 'error'].includes(n.status) || n.duration_ms == null) continue;
    let before = 0;
    for (const parent of parents.get(id) ?? []) {
      if (!end.has(parent) || end.get(parent)! < before) continue;
      const source = measured.get(parent)!;
      if (source.logs?.some(line => line.startsWith(`edge → ${id} not taken (`) || line.startsWith(`Inconclusive · response body incomplete. Held edge to ${id} (`))) continue;
      before = end.get(parent)!;
      previous.set(id, parent);
    }
    end.set(id, before + n.duration_ms);
    if (!last || end.get(id)! > end.get(last)!) last = id;
  }
  const path: string[] = [];
  for (let id: string | undefined = last; id; id = previous.get(id)) path.push(id);
  return { ids: path.reverse(), ms: end.get(last) ?? 0 };
}

function equal(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  if (!a || !b || typeof a !== 'object' || typeof b !== 'object' || Array.isArray(a) !== Array.isArray(b)) return false;
  const keys = Object.keys(a);
  return keys.length === Object.keys(b).length && keys.every(k =>
    Object.hasOwn(b, k) && equal((a as Record<string, unknown>)[k], (b as Record<string, unknown>)[k]));
}

export function identicalResults(nodes: readonly NodeRunState[]): boolean {
  const first = nodes[0];
  return nodes.length > 1 && first.output != null && nodes.every(n =>
    n.status === 'success' && !n.error && !n.deliverables?.length && !n.children?.length
    && !n.attention && !n.thread && (n.attempts ?? 1) === 1
    && n.brief === first.brief && equal(n.output, first.output));
}

export function divergentStep(graph: WorkflowGraph, current: WorkflowRun, other: WorkflowRun) {
  const a = new Map(current.nodes.map(n => [n.node_id, n]));
  const b = new Map(other.nodes.map(n => [n.node_id, n]));
  for (const id of new Set([...topoOrder(graph), ...a.keys(), ...b.keys()])) {
    const left = a.get(id), right = b.get(id);
    if (!left && !right) continue;
    const reason = !left || !right ? 'Step missing'
      : left.status !== right.status ? 'Different outcomes'
      : (left.attempts ?? 1) !== (right.attempts ?? 1) ? 'Different attempt counts'
      : (left.error ?? '') !== (right.error ?? '') || left.error_class !== right.error_class ? 'Different errors'
      : !equal(left.output, right.output) ? 'Different output'
      : !equal(left.deliverables ?? [], right.deliverables ?? []) ? 'Different deliveries' : null;
    if (reason) return { id, reason, left, right };
  }
  return null;
}

// Empty Rust defaults on review and retry threads carry no measurement.
// A reported zero price or a partial packet is still evidence.
function measured(u: TurnTokenUsage | undefined): u is TurnTokenUsage {
  return !!u && (u.cost_usd != null || !!u.unreported || !!u.input_tokens || !!u.output_tokens
    || !!u.reasoning_tokens || !!u.cached_input_tokens || !!u.cache_write_tokens);
}

export function usageRows(nodes: readonly NodeRunState[]) {
  const seen = new Set<string>();
  return nodes.flatMap(n => {
    const usage: TurnTokenUsage[] = [];
    const t = n.thread;
    let turns = 0;
    let tokens = 0;
    // Separate ordinals are distinct even when a step continues a thread.
    if (t && measured(t.usage)) {
      const key = JSON.stringify([t.thread_id, t.start_ordinal]);
      if (!seen.has(key)) {
        seen.add(key);
        turns += t.turns;
        usage.push(t.usage);
        tokens += turnTokens(t.usage, t.provider) ?? 0;
      }
    }
    let children = 0;
    for (const c of n.children ?? []) {
      // A loop exposes the active thread again as a labelled child.
      const key = JSON.stringify([c.thread_id ?? [n.node_id, c.id], null]);
      if (!measured(c.usage) || (t && measured(t.usage) && c.thread_id === t.thread_id) || seen.has(key)) continue;
      seen.add(key);
      if (c.turns == null) children++;
      else turns += c.turns;
      usage.push(c.usage);
      tokens += turnTokens(c.usage, c.provider) ?? 0;
    }
    if (!usage.length) return [];
    const prices = usage.flatMap(u => u.cost_usd == null ? [] : [u.cost_usd]);
    return [{
      id: n.node_id, status: n.status, attempts: n.attempts ?? 1, turns, children,
      tokens,
      incomplete: usage.some(u => u.unreported || u.input_tokens == null || u.output_tokens == null),
      unpriced: usage.length - prices.length,
      cost: prices.length ? prices.reduce((a, b) => a + b, 0) : null,
    }];
  });
}

export function retryTimings(nodes: readonly NodeRunState[]) {
  return nodes.flatMap(n => (n.phases ?? []).flatMap(p => {
    const match = /^attempt (\d+) of (\d+) in (\d+)ms, (\d+)ms active time left/.exec(p.note ?? '');
    return match ? [{ id: n.node_id, attempt: +match[1], max: +match[2], delay: +match[3], remaining: +match[4] }] : [];
  }));
}

export function queueForecast(queue: WorkflowRunQueue, id: string, typical?: number) {
  const row = queue.queued.find(q => q.run_id === id);
  if (!row) return null;
  const long = row.lane === 'long';
  const cap = long ? queue.max_long_runs : queue.max_parallel_runs;
  const busy = long ? queue.busy_long_runs : queue.busy_parallel_runs;
  const ahead = row.position - 1;
  // Free places absorb queued jobs first. Assume occupied slots release at
  // a steady rate of cap jobs per typical run, never promise a start time.
  const releases = cap && busy != null ? Math.max(0, ahead + 1 - (cap - busy)) : null;
  const wait = releases === 0 ? 0 : releases && cap && typical ? Math.round(typical * releases / cap) : null;
  return { long, cap, busy, ahead, wait };
}

type Row = Record<string, unknown>;
const object = (v: unknown): Row => v && typeof v === 'object' ? v as Row : {};
export function checkouts(graph: WorkflowGraph, run: WorkflowRun) {
  const kinds = new Map(graph.nodes.map(n => [n.id, n.kind]));
  return [...run.nodes.filter(n => kinds.get(n.node_id) === 'git_checkout'),
    ...(run.checkpoints ?? []).filter(c => c.kind === 'git_checkout')].flatMap(n => {
    const rows = object(n.output).rows;
    return Array.isArray(rows) ? rows.flatMap(v => {
      const { repo, head, merge_base } = object(v);
      return typeof repo === 'string' && typeof head === 'string' && /^[a-f0-9]{40,64}$/i.test(head)
        ? [{ node_id: n.node_id, repo, head, merge_base: typeof merge_base === 'string' && /^[a-f0-9]{40,64}$/i.test(merge_base) ? merge_base : null }] : [];
    }) : [];
  });
}

// Full run reads include only the first checkpoint summaries. Fetch just
// checkout bodies for exports, verifying each page against the same generation.
export async function checkoutRevisions(
  graph: WorkflowGraph,
  run: WorkflowRun,
  page: (id: string, cursor?: string) => Promise<WorkflowCheckpointPage>,
  detail: (id: string, node: string) => Promise<WorkflowDetail<WorkflowCheckpoint>>,
) {
  if (!graph.nodes.some(n => n.kind === 'loop') || !run.checkpoints?.length) return checkouts(graph, run);
  const checkpoints: WorkflowCheckpoint[] = [];
  const changed = 'The run changed during export. Try again when it finishes.';
  let generation = run.checkpoint_generation;
  let revision = run.checkpoint_rev;
  let cursor: string | undefined;
  do {
    const batch = await page(run.id, cursor);
    generation ??= batch.generation;
    revision ??= batch.checkpoint_rev;
    if (generation !== batch.generation || revision !== batch.checkpoint_rev) throw new Error(changed);
    for (const entry of batch.items) {
      if (entry.kind !== 'git_checkout' || entry.has_output === false) continue;
      if (entry.output != null) checkpoints.push(entry);
      else {
        const value = await detail(run.id, entry.node_id);
        if (entry.detail_version && entry.detail_version !== value.detail_version) throw new Error(changed);
        checkpoints.push(value.body);
      }
    }
    cursor = batch.next_cursor ?? undefined;
  } while (cursor);
  return checkouts(graph, { ...run, checkpoints });
}

export function scriptSources(graph: WorkflowGraph, run: WorkflowRun) {
  const started = new Set(run.nodes.filter(n => n.started_at || n.status === 'success' || n.status === 'error').map(n => n.node_id));
  const executed = new Set((run.checkpoints ?? []).filter(c => c.kind === 'script' && ['success','running','error'].includes(c.status))
    .map(c => JSON.stringify([c.loop_id, c.step_index])));
  return graph.nodes.flatMap(n => {
    if (!started.has(n.id)) return [];
    const params = object(n.params);
    const commands = n.kind === 'script' ? [params.command] : n.kind === 'loop' && Array.isArray(params.steps)
      ? params.steps.map((s, i) => executed.has(JSON.stringify([n.id, i])) && object(s).kind === 'script' ? object(object(s).params).command : null) : [];
    return commands.flatMap((command, index) => typeof command === 'string'
      ? [{ id: n.id, command: command.trim(), inner: n.kind === 'loop' ? index + 1 : null }] : []);
  });
}

// Mirror the daemon's allowlist. Never prefill undeclared incoming data,
// destinations, secrets, or values protected by a previous approval.
type Literal = string | number | boolean;
const reservedField = /^(?:_|run_id$|workspace_id$|repo_id$|worktree(?:_path)?$|working_directory$|approved(?:_by)?$|constructor$|prototype$|channel$|chat$|thread$|url$|provider$|request_id$|connection_id$|command$|target_branch$|source_branch$)|password|token|secret|auth|cookie|key|credential|signature/i;

export function editableTransformFields(graph: WorkflowGraph, id: string, output: unknown): Record<string, Literal> {
  const params = graph.nodes.find(n => n.id === id && n.kind === 'transform')?.params;
  const original = (params as { json?: unknown } | undefined)?.json;
  if (!original || typeof original !== 'object' || Array.isArray(original) || !output || typeof output !== 'object') return {};
  const before = new Set([id]);
  for (const node of before) {
    for (const e of graph.edges) if (e.target === node) before.add(e.source);
  }
  if (graph.nodes.some(n => before.has(n.id) && n.kind === 'human_approval')) return {};
  return Object.fromEntries(Object.entries(output).filter(([key,value]) =>
    Object.hasOwn(original, key) && !reservedField.test(key) && !Array.from(key).some(c => c.charCodeAt(0) < 32)
    && ['string', 'number', 'boolean'].includes(typeof value)
    && typeof value === typeof (original as Record<string, unknown>)[key]));
}
