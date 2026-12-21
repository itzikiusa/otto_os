// Entirely local. Never dispatch nodes or evaluate user text as JavaScript.
// Unknown results (including unsupported expressions) hold dependent paths.
import type { WorkflowGraph, WorkflowNode, WorkflowRun } from '../../../lib/api/types';
import { safeJsonParseResult } from '../../../lib/safeJson.ts';
import { graphSideEffects, type NodeSideEffect } from '../sideEffects.ts';
import { topoOrder } from './stepOrder.ts';

type Fields = Record<string, unknown>;
const unknown = Symbol('unknown');
const hidden = '[replace]';
const object = (v: unknown): v is Fields => !!v && typeof v === 'object' && !Array.isArray(v);
const truthy = (v: unknown) => v && typeof v === 'object' ? Object.keys(v).length > 0 : Boolean(v);
const passThrough = new Set(['manual_trigger', 'delay', 'log']);
const omitKey = (k: string) => !/^[a-z][a-z0-9_]{0,31}$/i.test(k) || /token|secret|pass(word|wd)|auth|session|cookie|header|key|password|credential|chat|thread|channel|webhook|^result_|body|log|attachment|url|email|phone|constructor|prototype/i.test(k);
const transparent = new Set(['condition', 'check', 'log', 'delay']);

// Match otto-workflows/http.rs. An opaque consumer can see every field,
// including a partial reply nested under a fan-in source.
function containsPartial(value: unknown): boolean {
  const queue = [value];
  while (queue.length) {
    const item = queue.pop();
    if (object(item) && typeof item.status === 'number' && Object.hasOwn(item, 'body')
        && (item.truncated === true || item.too_large === true)) return true;
    if (object(item) || Array.isArray(item)) for (const v of Object.values(item)) queue.push(v);
  }
  return false;
}

export function needsFixture(node: WorkflowNode): boolean {
  return !passThrough.has(node.kind) && node.kind !== 'transform' && node.kind !== 'condition';
}

export interface Scenario {
  input: unknown;
  outputs: Fields;
}

/** Keep historical observations separate from the editable inputs. Attempts
 * count executions of a step, never proof of remote delivery. */
export function observedSteps(graph: WorkflowGraph, run: Pick<WorkflowRun, 'nodes'>): Map<string, string> {
  const result = new Map<string, string>();
  const ids = new Set(graph.nodes.map(n => n.id));
  for (const n of run.nodes) {
    if (!ids.has(n.node_id)) continue;
    const attempts = n.attempts && n.attempts > 0 ? ` · ${n.attempts} ${n.attempts === 1 ? 'attempt' : 'attempts'}` : '';
    result.set(n.node_id, 'Recorded run · ' + n.status + attempts);
  }
  return result;
}

/** Rebuild a small fixture from scratch. Keep only structural keys, boolean
 * switches, status codes and known verdicts. Never copy arbitrary string
 * values, identifiers, routing, credentials, attachments, logs or messages. */
export function sampleFrom(graph: WorkflowGraph, run: Pick<WorkflowRun, 'input' | 'nodes'>): Scenario {
  let budget = 600;
  function sample(value: unknown, key = '', depth = 0): unknown {
    if (depth > 6 || --budget < 0) return hidden;
    if (typeof value === 'boolean' || value === null) return value;
    if (typeof value === 'number' && key === 'status' && Number.isInteger(value) && value >= 100 && value <= 599) return value;
    if (typeof value === 'string' && key === 'verdict' && ['achieved', 'blocked', 'continue'].includes(value)) return value;
    if (Array.isArray(value)) return value.slice(0, 5).map(v => sample(v, '', depth + 1));
    if (!object(value)) return hidden;
    const fields: Fields = Object.create(null);
    for (const k of Object.keys(value)) {
      if (budget <= 0) return hidden;
      if (k === 'body') {
        // Retain envelope shape through the editable JSON round trip. A
        // redacted body is unknown even on a complete successful response.
        fields.body = hidden;
        continue;
      }
      if (omitKey(k)) continue;
      fields[k] = sample(value[k], k, depth + 1);
    }
    return fields;
  }
  const input = sample(run.input);
  const nodes = new Map(run.nodes.map(n => [n.node_id, n]));
  const outputs = Object.fromEntries(graph.nodes.filter(needsFixture).map(n => {
    const captured = nodes.get(n.id);
    return [n.id, captured?.status === 'success' && captured.output !== undefined ? sample(captured.output) : hidden];
  }));
  return { input, outputs };
}

function read(root: unknown, path: string): unknown {
  let v = root;
  for (const k of path.split('.')) {
    if (v === hidden || v === unknown) return unknown;
    if (k === 'body' && object(v) && typeof v.status === 'number' && (v.truncated || v.too_large)) return unknown;
    if (!object(v)) return null;
    if (!Object.hasOwn(v, k)) return omitKey(k) ? unknown : null;
    v = v[k];
  }
  return v === hidden || containsPartial(v) ? unknown : v;
}

// Cover the editor's presets and typed literal comparisons. Defer custom
// expressions we cannot reproduce exactly instead of guessing a branch.
function evaluate(expr: string, ctx: unknown): unknown {
  const text = expr.trim();
  if (text === 'output.verdict == "continue" || output.verdict == "blocked"') {
    const verdict = read(ctx, 'output.verdict');
    return verdict === unknown ? unknown : verdict === 'continue' || verdict === 'blocked';
  }
  if (text === 'true' || text === 'false') return text === 'true';
  const match = /^(!?)(len\(run\.repos\)|[A-Za-z_]\w*(?:\.[A-Za-z_]\w*)*)(?:\s*(==|!=|<=|>=|<|>|\s+contains\s+)\s*(true|false|null|-?\d+(?:\.\d+)?|"(?:[^"\\]|\\.)*"))?$/.exec(text);
  if (!match || (match[1] && match[3])) return unknown;
  const [, negate, path, op, raw] = match;
  const len = path === 'len(run.repos)';
  const field = read(ctx, len ? 'run.repos' : path);
  const left = len ? (Array.isArray(field) ? field.length : unknown) : field;
  if (left === unknown || left === hidden) return unknown;
  if (!op) return negate ? !truthy(left) : left;
  const literal = safeJsonParseResult<string | number | boolean | null>(raw);
  if (!literal.ok) return unknown;
  const right = literal.value;
  if (op === '==' || op === '!=') return op === '==' ? left === right : left !== right;
  if (op.trim() === 'contains') {
    if (Array.isArray(left)) return left.includes(hidden) ? unknown : left.includes(right);
    if (typeof left === 'string') return right !== null && left.includes(String(right));
    return object(left) && typeof right === 'string' && Object.hasOwn(left, right);
  }
  if ((typeof left !== 'number' && typeof left !== 'string') || typeof left !== typeof right
      || (typeof right !== 'number' && typeof right !== 'string')) return unknown;
  return op === '<' ? left < right : op === '>' ? left > right : op === '<=' ? left <= right : left >= right;
}

type Outcome = 'selected' | 'skipped' | 'unresolved';
interface Step {
  name: string;
  id: string;
  outcome: Outcome;
  effects: NodeSideEffect[];
  edges: { target: string; condition: string; outcome: Outcome }[];
  reason: string;
}

export function rehearse(graph: WorkflowGraph, from: string, scenario: Scenario): Step[] {
  const nodes = new Map(graph.nodes.map(n => [n.id, n]));
  const active = new Map<string, Outcome>();
  const outputs = new Map<string, unknown>();
  const steps: Step[] = [];
  const scope = new Set<string>([from]);
  const run = { input: scenario.input, repos: unknown, prs: unknown };
  const sources = new Map<string, WorkflowGraph['edges']>();
  const targets = new Map<string, WorkflowGraph['edges']>();
  for (const e of graph.edges) {
    if (!sources.has(e.target)) sources.set(e.target, []);
    if (!targets.has(e.source)) targets.set(e.source, []);
    sources.get(e.target)!.push(e);
    targets.get(e.source)!.push(e);
  }
  for (const id of topoOrder(graph)) {
    if (from && !scope.has(id)) continue;
    const n = nodes.get(id)!;
    const incoming = (sources.get(id) ?? []).filter(e => !from || scope.has(e.source));
    const outgoing = targets.get(id) ?? [];
    for (const e of outgoing) scope.add(e.target);
    const selected = incoming.filter(e => active.get(e.id) === 'selected');
    let outcome: Outcome = incoming.some(e => !active.has(e.id) || active.get(e.id) === 'unresolved') ? 'unresolved'
      : incoming.length && !selected.length ? 'skipped' : 'selected';
    const row: Step = { name: n.name || id, id, outcome, effects: [], edges: [], reason: '' };
    steps.push(row);
    const input = selected.length === 0 ? scenario.input : selected.length === 1
      ? outputs.get(selected[0].source) : Object.fromEntries(selected.map(e => [e.source, outputs.get(e.source)]));
    let output: unknown = unknown;
    if (outcome === 'selected' && !transparent.has(n.kind) && containsPartial(input)) {
      row.outcome = outcome = 'unresolved';
      row.reason = 'The API reply is incomplete. Supply a complete reply before this step.';
    }
    if (outcome === 'selected') {
      const p = object(n.params) ? n.params : {};
      const base = object(input) ? input : { input };
      row.effects = graphSideEffects({ nodes: [n], edges: [] });
      if (passThrough.has(n.kind)) output = input;
      else if (n.kind === 'transform' && input !== unknown) output = { ...base, ...(object(p.json) ? p.json : {}) };
      else if (n.kind === 'condition') {
        const ctx = object(input) ? { run, ...input } : input;
        const value = evaluate(typeof p.expr === 'string' ? p.expr : 'true', ctx);
        if (value !== unknown) output = { ...base, result: truthy(value), value };
        else row.reason = 'Needs a value or an expression supported in rehearsal.';
      } else if (n.kind === 'human_approval') {
        row.reason = 'Stops for a fresh decision. Rehearsal cannot grant approval.';
      } else {
        const fixture = Object.hasOwn(scenario.outputs, id) ? scenario.outputs[id] : hidden;
        if (fixture !== hidden) output = fixture;
        if (outgoing.length) row.reason = output === unknown
          ? `No reply supplied. Set outputs.${id} to test a branch that reads this step.` : 'Uses the simulated output.';
      }
      outputs.set(id, output);
    }
    for (const e of outgoing) {
      const value = e.condition ? evaluate(e.condition, { output, input, node: { id, name: n.name, kind: n.kind }, run }) : true;
      const next = outcome !== 'selected' ? outcome : value === unknown || n.kind === 'human_approval'
        || (n.kind === 'condition' && output === unknown) ? 'unresolved' : truthy(value) ? 'selected' : 'skipped';
      active.set(e.id, next);
      row.edges.push({ target: nodes.get(e.target)?.name || e.target, condition: e.condition || '', outcome: next });
    }
  }
  return steps;
}
