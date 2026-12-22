<script lang="ts">
  // Flow runs started before Factory had them (from Threads): a fold under
  // the queue, read when it opens.
  import * as factoryApi from '../../lib/api/factory';
  import type { FactoryEarlierRun } from '../../lib/api/types';
  import InboxFold from '../../lib/components/InboxFold.svelte';
  import InboxRow from '../../lib/components/InboxRow.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import RelTime from '../../lib/components/RelTime.svelte';
  import { latestOnly } from '../../lib/latest';
  import { loadErrorText } from '../../lib/loadError';
  import { runMeta } from './flows/flowModel';

  let { workspaceId, onopen }: { workspaceId: string; onopen: (runId: string) => void } = $props();
  const FEW = 20;
  let runs = $state.raw<FactoryEarlierRun[] | null>(null);
  let error = $state<string | null>(null);
  let open = $state(false);
  let all = $state(false);
  const loads = latestOnly();
  $effect(() => {
    void load(workspaceId);
    return () => loads.cancel();
  });
  async function load(wid: string): Promise<void> {
    const t = loads.begin();
    error = null;
    try {
      const r = await factoryApi.listEarlierRuns(wid, t.signal);
      if (t.current) runs = r.runs;
    } catch (e) {
      if (t.current) error = loadErrorText(e);
    }
  }
  const shown = $derived(all ? (runs ?? []) : (runs ?? []).slice(0, FEW));
</script>

{#if runs?.length || error}
  <div class="er" data-testid="factory-earlier">
    <InboxFold label="Earlier flow runs" count={runs?.length} expanded={open} ontoggle={() => (open = !open)} testid="factory-earlier-fold">
      {#if open}
        <LoadState what="the earlier runs" variant="compact" {error} empty={!runs?.length} onretry={() => void load(workspaceId)}>
          {#each shown as r (r.run_id)}
            {@const m = runMeta(r.status)}
            <InboxRow title={r.title} project={r.flow_name} word={m.label} tone={m.tone === 'danger' ? 'danger' : m.tone === 'warning' ? 'warning' : m.tone === 'success' ? 'success' : ''} onPage testid="run-row-{r.run_id}" onclick={() => onopen(r.run_id)}>
              {#snippet line3()}<span>Started <RelTime iso={r.created_at} /></span>{/snippet}
            </InboxRow>
          {/each}
          {#if !all && runs && runs.length > FEW}<button type="button" class="btn small ghost er-more" onclick={() => (all = true)}>Show all {runs.length}</button>{/if}
        </LoadState>
      {/if}
    </InboxFold>
  </div>
{/if}

<style>
  .er {
    padding-block-end: var(--sp-8);
  }
  .er-more {
    margin: var(--sp-3) var(--sp-5);
  }
</style>
