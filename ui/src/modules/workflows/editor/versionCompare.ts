// Textual workflow diff formatter for VersionCompareModal and conflict comparison.
// Includes instructions, node parameters, per-node retry policy (attempts/delay/factor),
// and connections so retry-only version differences are clearly visible.
import type { WorkflowGraph, WorkflowNode } from '../../../lib/api/types';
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
