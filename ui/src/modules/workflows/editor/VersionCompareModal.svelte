<script lang="ts">
  // Modal diff comparing a historical workflow version against the current draft.
  import DiffView from '../../../lib/components/DiffView.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import { api } from '../../../lib/api/client';
  import { loadErrorText } from '../../../lib/loadError';
  import type { Workflow, WorkflowGraph, WorkflowVersion } from '../../../lib/api/types';
  import { behaviorChanges, formatWorkflowText } from './versionCompare';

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
  const changes = $derived(target ? behaviorChanges(target, {
    graph: currentGraph, instructions: currentInstructions, on_restart: currentOnRestart,
  }) : []);
  let json = $state(false);
  const oldText = $derived(target ? formatWorkflowText(target.graph, target.instructions ?? '', target.on_restart ?? 'resume') : '');
  const newText = $derived(formatWorkflowText(currentGraph, currentInstructions, currentOnRestart ?? 'resume'));
</script>

<Modal title={theirs ? `Compare saved v${theirs.version ?? version} with your unsaved draft` : `Compare version ${version} with current (v${currentVersion})`} width={920} {onclose}>
  <LoadState what="version {version}" variant="compact" loading={!target && !error} {error} empty={!target} onretry={() => retry++}>
    <details class="vc-changes" open>
      <summary>Behavior changes ({changes.length})</summary>
      {#if changes.length}
        <ul>{#each changes as change}<li>{change}</li>{/each}</ul>
      {:else}
        <p>No step settings or paths changed.</p>
      {/if}
    </details>
    <label class="vc-toggle"><input type="checkbox" bind:checked={json} /> Show graph JSON</label>
    <div class="vc-legend">
      <span>{theirs ? `Theirs (v${theirs.version ?? version})` : `Version ${version}`}</span>
      <span>{theirs ? 'Your unsaved draft' : `Current (v${currentVersion})`}</span>
    </div>
    <div class="vc-diff">
      <DiffView before={json ? JSON.stringify(target?.graph, null, 2) : oldText}
        after={json ? JSON.stringify(currentGraph, null, 2) : newText} mode="split" />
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
  .vc-changes { font-size: var(--fs-s); overflow-wrap: anywhere; }
  .vc-changes summary { cursor: pointer; font-weight: 600; }
  .vc-changes ul { padding-inline-start: var(--sp-5); max-block-size: 22dvh; overflow: auto; }
  .vc-changes li { margin-block-end: var(--sp-1); }
  .vc-toggle { display: flex; align-items: center; gap: var(--sp-1); font-size: var(--fs-s); margin-block: var(--sp-2); }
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
