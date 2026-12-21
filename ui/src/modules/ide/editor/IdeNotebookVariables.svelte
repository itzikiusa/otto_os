<script lang="ts">
  import type { IdeNotebookVariable } from '../../../lib/api/types';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import DetailPane from '../../../lib/components/side/DetailPane.svelte';

  let { variables, open, onclose }: {
    variables: IdeNotebookVariable[];
    open: boolean;
    onclose: () => void;
  } = $props();
</script>

<!-- The notebook's Detail pane (design.md §3): inline beside the cells, a
     right sheet when there is no room, full width on a phone. -->
<DetailPane module="ide" pane="notebookVars" title="Kernel variables" {open} {onclose} testid="ide-nb-vars-pane">
    {#if variables.length === 0}
      <EmptyState headingLevel={3} icon="code" title="No variables yet" body="Run a cell to inspect live Python variables, DataFrame shapes and tensor sizes." />
    {:else}
      <div class="nb-vars-list">
        {#each variables as v (v.name)}
          <div class="nb-var-row">
            <div class="nb-var-top">
              <code class="nb-var-name">{v.name}</code>
              <span class="nb-var-type">{v.var_type}{v.shape ? ` (${v.shape})` : ''}</span>
            </div>
            <code class="nb-var-prev">{v.preview}</code>
          </div>
        {/each}
      </div>
    {/if}
</DetailPane>

<style>
  .nb-vars-list { flex: 1; overflow-y: auto; padding: 8px; display: flex; flex-direction: column; gap: 6px; }
  .nb-var-row {
    padding: 6px 8px; border-radius: var(--radius-s); border: 1px solid var(--border); background: var(--surface);
    display: flex; flex-direction: column; gap: 4px;
  }
  .nb-var-top { display: flex; align-items: baseline; justify-content: space-between; gap: 6px; }
  .nb-var-name { font-family: var(--font-mono); font-size: var(--fs-xs); font-weight: 600; color: var(--accent-text); }
  .nb-var-type { font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--text-dim); }
  .nb-var-prev { font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--text); word-break: break-all; }
</style>
