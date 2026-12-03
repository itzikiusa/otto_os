<script lang="ts">
  // Modal diff comparing a historical workflow version against the current draft.
  import DiffView from '../../../lib/components/DiffView.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import { api } from '../../../lib/api/client';
  import { loadErrorText } from '../../../lib/loadError';
  import type { WorkflowGraph, WorkflowVersion } from '../../../lib/api/types';

  interface Props {
    workflowId: string;
    version: number;
    currentVersion: number;
    currentGraph: WorkflowGraph;
    currentInstructions: string;
    onrestore: (v: number) => void;
    onclose: () => void;
  }
  let { workflowId, version, currentVersion, currentGraph, currentInstructions, onrestore, onclose }: Props = $props();

  let loaded = $state<WorkflowVersion | null>(null);
  let error = $state<string | null>(null);
  let retry = $state(0);

  function formatWorkflowText(g: WorkflowGraph, instr: string): string {
    const lines: string[] = [];
    if (instr.trim()) {
      lines.push('# Instructions', instr.trim(), '');
    }
    lines.push(`# Steps (${g.nodes.length})`);
    for (const n of g.nodes) {
      lines.push(`- [${n.id}] ${n.name || n.kind} (${n.kind})`);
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

  $effect(() => {
    const id = workflowId;
    const v = version;
    void retry;
    loaded = null;
    error = null;
    api
      .get<WorkflowVersion>(`/workflows/${encodeURIComponent(id)}/versions/${v}`)
      .then((res) => (loaded = res))
      .catch((e) => (error = loadErrorText(e)));
  });

  const oldText = $derived(loaded ? formatWorkflowText(loaded.graph, (loaded as WorkflowVersion & { instructions?: string }).instructions ?? '') : '');
  const newText = $derived(formatWorkflowText(currentGraph, currentInstructions));
</script>

<Modal title="Compare version {version} with current (v{currentVersion})" width={920} {onclose}>
  <LoadState what="version {version}" variant="compact" loading={!loaded && !error} {error} empty={!loaded} onretry={() => retry++}>
    <div class="vc-legend">
      <span>Version {version}</span>
      <span>Current (v{currentVersion})</span>
    </div>
    <div class="vc-diff">
      <DiffView before={oldText} after={newText} mode="split" />
    </div>
  </LoadState>
  {#snippet footer()}
    <button type="button" class="btn" onclick={onclose}>Close</button>
    <button type="button" class="btn primary" onclick={() => { onclose(); onrestore(version); }}>Restore version {version}…</button>
  {/snippet}
</Modal>

<style>
  .vc-legend {
    display: flex;
    justify-content: space-between;
    margin-block-end: var(--sp-2);
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
  }
  .vc-diff {
    max-block-size: 65dvh;
    overflow: auto;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
  }
</style>
