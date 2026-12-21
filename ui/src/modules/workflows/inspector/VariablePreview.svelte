<script lang="ts">
  import type { WorkflowGraph, WorkflowNode } from '../../../lib/api/types';
  import { preview, type RequestMeta } from './variables';

  let { graph, node, saved, onsource }: {
    graph: WorkflowGraph;
    node: WorkflowNode;
    saved?: RequestMeta;
    onsource?: (id: string) => void;
  } = $props();
  let samples = $state<Record<string, string>>({});
  const value = $derived(preview(graph, node, {}, {}, saved, samples));
</script>

{#if value.sources.length}
  <details class="vp" open>
    <summary>{node.kind === 'api_run' ? 'Path preview' : 'Prompt preview'}</summary>
    <pre dir="auto">{value.text}</pre>
    {#each value.sources as source (source.path)}
      <div class="vp-row">
        {#if source.id && onsource}
          <button type="button" class="btn small ghost" onclick={() => onsource?.(source.id!)} title="Open source step">{source.name}</button>
        {:else}
          <strong>{source.name}</strong>
        {/if}
        <code dir="ltr">{source.path}</code>
      </div>
      <input type="text" dir="auto" aria-label={'Sample for ' + source.path} value={samples[source.path] ?? ''}
        placeholder={source.state === 'pending' ? 'Supplied by this step at run time' : 'Try a sample value'}
        oninput={(e) => {
          if (e.currentTarget.value) samples[source.path] = e.currentTarget.value;
          else delete samples[source.path];
        }} />
    {/each}
    <p class="node-hint">Samples stay in this preview. Missing values stop the step.</p>
    {#if value.issue}<p class="vp-warning">{value.issue}</p>{/if}
  </details>
{/if}

<style>
  .vp { min-inline-size: 0; font-size: var(--fs-s); }
  .vp-row { display: flex; gap: var(--sp-2); align-items: center; flex-wrap: wrap; margin-block: var(--sp-2); }
  .vp-row > * { white-space: normal; overflow-wrap: anywhere; }
  .vp input { inline-size: 100%; min-inline-size: 0; }
  .vp pre { font-size: var(--fs-s); background: var(--surface-2); border-radius: var(--radius-s); padding: var(--sp-3);
    max-block-size: 24vh; overflow: auto; white-space: pre-wrap; overflow-wrap: anywhere; }
  .vp-warning { color: var(--warning); margin: 0; overflow-wrap: anywhere; }
</style>
