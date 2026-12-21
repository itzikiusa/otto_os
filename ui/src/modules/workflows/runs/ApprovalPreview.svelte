<script lang="ts">
  import type { WorkflowGraph } from '../../../lib/api/types';
  import type { ApprovalRequest } from '../approvalPolicy';
  import StepDataView from './StepDataView.svelte';

  let { graph, id, request, prompt, content, output }: {
    graph: WorkflowGraph | null;
    id: string;
    request: ApprovalRequest;
    prompt?: string | null;
    content: string;
    output: unknown;
  } = $props();

  // Show only the frozen run definition. More complex expressions can
  // depend on the operator’s note, so label them as conditional.
  const choices = $derived.by(() => {
    if (!graph) return null;
    const names = new Map(graph.nodes.map(n => [n.id, n.name || n.kind]));
    const accept: string[] = [], deny: string[] = [];
    for (const edge of graph.edges) {
      if (edge.source !== id) continue;
      const label = names.get(edge.target) ?? edge.target;
      const condition = edge.condition?.trim();
      if (condition && /^output\.approved\s*==\s*false$/.test(condition)) deny.push(label);
      else if (!condition || /^output\.approved\s*==\s*true$/.test(condition)) accept.push(label);
      else accept.push(`${label} (conditional)`);
    }
    return { accept, deny };
  });
</script>

<div class="approval-preview">
  <h4 dir="auto">{prompt || 'Review this request'}</h4>
  {#if content}<pre dir="auto">{content}</pre>{/if}
  <dl>
    <dt>Approve</dt>
    <dd dir="auto">{choices ? choices.accept.join(' · ') || 'Complete this step' : 'Continue the run'}</dd>
    <dt>Deny</dt>
    <dd dir="auto">{request.route_rejection ? choices?.deny.join(' · ') || 'Follow the denial branch' : 'Stop the run'}</dd>
  </dl>
  {#if output != null}
    <details>
      <summary>Request details</summary>
      <StepDataView value={output} label="Preview output" />
    </details>
  {/if}
</div>

<style>
  .approval-preview { display: grid; gap: var(--sp-5); min-inline-size: 0; overflow-wrap: anywhere; }
  h4, dl, dd, pre { margin: 0; }
  h4 { font-size: var(--fs-m); font-weight: 600; }
  dl { display: grid; grid-template-columns: auto minmax(0, 1fr); gap: var(--sp-3) var(--sp-5); }
  dt, summary { color: var(--text-dim); }
  summary { cursor: pointer; padding-block: var(--sp-2); }
  pre { white-space: pre-wrap; font-size: var(--fs-s); }
</style>
