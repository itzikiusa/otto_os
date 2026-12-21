// Textual workflow diff formatter for VersionCompareModal and conflict comparison.
// Includes instructions, node parameters, per-node retry policy (attempts/delay/factor),
// and connections so retry-only version differences are clearly visible.
import type { WorkflowGraph, WorkflowNode } from '../../../lib/api/types';
import { describeBound, graphSideEffects } from '../sideEffects.ts';
import { effectiveRetry } from '../retryPolicy.ts';
import { fmtStepMs } from '../runProgress.ts';

function formatRetryLine(n: WorkflowNode): string | null {
  const params = n.params && typeof n.params === 'object' ? (n.params as Record<string, unknown>) : null;
  const policy = n.retry ?? (params?.retry && typeof params.retry === 'object' ? (params.retry as WorkflowNode['retry']) : null);
  if (!policy) return null;
  const attempts = policy.max_attempts;
  const wait = fmtStepMs(policy.backoff_ms) || '0ms';
  return `retry: ${attempts} extra ${attempts === 1 ? 'attempt' : 'attempts'}, wait ${wait}, factor ${policy.factor}×`;
}

export function formatWorkflowText(g: WorkflowGraph, instr: string, onRestart?: string): string {
  const lines: string[] = [];
  // Restoring a version also restores its restart policy, so a change in it shows.
  if (onRestart) lines.push(`# After a restart: ${onRestart === 'fail' ? 'fail the run' : 'resume the run'}`, '');
  if (instr.trim()) {
    lines.push('# Instructions', instr.trim(), '');
  }
  lines.push(`# Steps (${g.nodes.length})`);
  for (const n of g.nodes) {
    lines.push(`- [${n.id}] ${n.name || n.kind} (${n.kind})`);
    const retryLine = formatRetryLine(n);
    if (retryLine) lines.push(`    ${retryLine}`);
    const params = n.params && Object.keys(n.params).length ? JSON.stringify(n.params, null, 2) : '';
    if (params) {
      for (const pl of params.split('\n')) lines.push(`    ${pl}`);
    }
  }
  lines.push('', `# Connections (${g.edges.length})`);
  for (const e of g.edges) {
    lines.push(`- ${e.source} -> ${e.target}${e.condition ? ` [when: ${e.condition}]` : ''}`);
  }
  return lines.join('\n') + '\n';
}

type Definition = { graph: WorkflowGraph; instructions?: string; on_restart?: string };

function stepChanges(before: WorkflowNode, after: WorkflowNode): string[] {
  const changes: string[] = [];
  if (before.kind !== after.kind) changes.push(`type changed from ${before.kind} to ${after.kind}`);
  const prev = effectiveRetry(before), next = effectiveRetry(after);
  if (prev.max_attempts !== next.max_attempts) changes.push(`retries ${prev.max_attempts} → ${next.max_attempts}`);
  if (prev.backoff_ms !== next.backoff_ms || prev.factor !== next.factor) changes.push('retry timing changed');
  const a = (before.params ?? {}) as Record<string, unknown>;
  const b = (after.params ?? {}) as Record<string, unknown>;
  const changed = [...new Set([...Object.keys(a), ...Object.keys(b)])].filter(k =>
    k !== 'retry' && JSON.stringify(a[k]) !== JSON.stringify(b[k]));
  if (changed.includes('dry_run') && after.kind === 'product_publish')
    changes.push(b.dry_run === false ? 'now publishes live' : 'now previews only');
  if (changed.includes('allow_write') && after.kind === 'db_execute')
    changes.push(b.allow_write ? 'now allows unattended writes' : 'unattended writes revoked');
  if (changed.length) changes.push('changed ' + changed.map(k => k.replaceAll('_', ' ')).join(', '));
  return changes;
}

function calls(graph: WorkflowGraph): Map<string, string> {
  const result = new Map<string, string>();
  for (const effect of graphSideEffects(graph)) {
    const summary = effect.summary + (effect.bound ? ' · ' + describeBound(effect.bound, effect.kind) : '');
    result.set(effect.nodeId, [result.get(effect.nodeId), summary].filter(Boolean).join(' / '));
  }
  return result;
}

/** Ignore canvas positions. A moved connection is a removed path and a new
 * one. Keep retries and the resulting operation limits visible together. */
export function behaviorChanges(before: Definition, after: Definition): string[] {
  const changes: string[] = [];
  if ((before.instructions ?? '') !== (after.instructions ?? '')) changes.push('Standing instructions changed');
  if ((before.on_restart ?? 'resume') !== (after.on_restart ?? 'resume'))
    changes.push(after.on_restart === 'fail' ? 'Interrupted runs now fail on restart' : 'Interrupted runs now resume on restart');
  const old = new Map(before.graph.nodes.map(n => [n.id, n]));
  const current = new Map(after.graph.nodes.map(n => [n.id, n]));
  const previousCalls = calls(before.graph), currentCalls = calls(after.graph);
  for (const id of new Set([...old.keys(), ...current.keys()])) {
    const a = old.get(id), b = current.get(id);
    const label = b?.name || a?.name || id;
    if (!a || !b) changes.push(`${b ? 'Added' : 'Removed'} step “${label}”`);
    else {
      const fields = stepChanges(a, b);
      if (fields.length) changes.push(`${label} · ${fields.join(' · ')}`);
    }
    if (previousCalls.get(id) !== currentCalls.get(id))
      changes.push(`${label} · ${previousCalls.get(id) ?? 'No external operation'} → ${currentCalls.get(id) ?? 'No external operation'}`);
  }
  const paths = (g: WorkflowGraph) => new Map(g.edges.map(e =>
    [JSON.stringify([e.source, e.target, e.condition || '']), e]));
  const a = paths(before.graph), b = paths(after.graph);
  for (const [key, edge] of new Map([...a, ...b])) {
    if (a.has(key) && b.has(key)) continue;
    const sources = b.has(key) ? current : old;
    const name = (id: string) => sources.get(id)?.name || id;
    changes.push(`${b.has(key) ? 'Added' : 'Removed'} path · ${name(edge.source)} → ${name(edge.target)} · ${edge.condition || 'always'}`);
  }
  return changes;
}
