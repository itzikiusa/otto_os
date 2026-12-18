<script lang="ts">
  // Modal diff comparing a historical workflow version against the current draft.
  import DiffView from '../../../lib/components/DiffView.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import { api } from '../../../lib/api/client';
  import { loadErrorText } from '../../../lib/loadError';
  import type { Workflow, WorkflowGraph, WorkflowVersion } from '../../../lib/api/types';
  import { formatWorkflowText } from './versionCompare';

  interface Props {
    workflowId: string;
    version: number;
    currentVersion: number;
    currentGraph: WorkflowGraph;
    currentInstructions: string;
    currentOnRestart?: string;
    /** Optional already-loaded workflow snapshot (used for save-conflict comparison). */
    theirs?: Workflow | null;
    onrestore?: (v: number) => void;
    onclose: () => void;
  }
  let { workflowId, version, currentVersion, currentGraph, currentInstructions, currentOnRestart, theirs = null, onrestore, onclose }: Props = $props();

  let loaded = $state.raw<WorkflowVersion | null>(null);
  let error = $state<string | null>(null);
  let retry = $state(0);

  $effect(() => {
    if (theirs) {
      loaded = null;
      error = null;
      return;
    }
    const id = workflowId;
    const v = version;
    void retry;
    loaded = null;
    error = null;
    const ac = new AbortController();
    api
      .get<WorkflowVersion>(`/workflows/${encodeURIComponent(id)}/versions/${v}`, ac.signal)
      .then((res) => { if (!ac.signal.aborted) loaded = res; })
      .catch((e) => { if (!ac.signal.aborted) error = loadErrorText(e); });
    return () => ac.abort();
  });

  const target = $derived(theirs ?? loaded);
  const oldText = $derived(target ? formatWorkflowText(target.graph, target.instructions ?? '', target.on_restart ?? 'resume') : '');
  const newText = $derived(formatWorkflowText(currentGraph, currentInstructions, currentOnRestart ?? 'resume'));
</script>

<Modal title={theirs ? `Compare saved v${theirs.version ?? version} with your unsaved draft` : `Compare version ${version} with current (v${currentVersion})`} width={920} {onclose}>
  <LoadState what="version {version}" variant="compact" loading={!target && !error} {error} empty={!target} onretry={() => retry++}>
    <div class="vc-legend">
      <span>{theirs ? `Theirs (v${theirs.version ?? version})` : `Version ${version}`}</span>
      <span>{theirs ? 'Your unsaved draft' : `Current (v${currentVersion})`}</span>
    </div>
    <div class="vc-diff">
      <DiffView before={oldText} after={newText} mode="split" />
    </div>
  </LoadState>
  {#snippet footer()}
    <button type="button" class="btn" onclick={onclose}>Close</button>
    {#if onrestore && !theirs}
      <button type="button" class="btn primary" onclick={() => { onclose(); onrestore(version); }}>Restore version {version}…</button>
    {/if}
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
