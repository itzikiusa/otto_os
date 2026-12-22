<script lang="ts">
  // Flow runs started before Factory had them (from Threads): a fold under
  // the queue. The work filter covers them too: a match opens the fold on it.
  import * as factoryApi from '../../lib/api/factory';
  import type { FactoryEarlierRun } from '../../lib/api/types';
  import InboxFold from '../../lib/components/InboxFold.svelte';
  import InboxRow from '../../lib/components/InboxRow.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import RelTime from '../../lib/components/RelTime.svelte';
  import { latestOnly } from '../../lib/latest';
  import { loadErrorText } from '../../lib/loadError';
  import { matchesWords } from './factoryModel';
  import { runMeta } from './flows/flowModel';

  interface Props {
    workspaceId: string;
    /** The work filter's words. */
    q?: string;
    /** How many runs `q` finds (all of them without one). */
    found?: number;
    onopen: (runId: string) => void;
  }
  let { workspaceId, q = '', found = $bindable(0), onopen }: Props = $props();
  const FEW = 20;
  let runs = $state.raw<FactoryEarlierRun[] | null>(null);
  let error = $state<string | null>(null);
  /** The person's own fold; null = folded, or open while the filter finds some. */
  let folded = $state<boolean | null>(null);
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
  const matches = $derived((runs ?? []).filter((r) => matchesWords(`${r.title} ${r.flow_name} ${runMeta(r.status).label}`, q)));
  const shown = $derived(all ? matches : matches.slice(0, FEW));
  const open = $derived(folded === null ? !!q.trim() : !folded);
  $effect(() => {
    found = matches.length;
  });
  // Another search is a new question: it opens on its matches again.
  $effect(() => {
    void q;
    folded = null;
  });
</script>

{#if matches.length || (error && !q.trim())}
  <div class="er" data-testid="factory-earlier">
    <InboxFold label="Earlier flow runs" count={matches.length} expanded={open} ontoggle={() => (folded = open)} testid="factory-earlier-fold">
      {#if open}
        <LoadState what="the earlier runs" variant="compact" {error} empty={!runs?.length} onretry={() => void load(workspaceId)}>
          {#each shown as r (r.run_id)}
            {@const m = runMeta(r.status)}
            <InboxRow title={r.title} project={r.flow_name} word={m.label} tone={m.tone === 'danger' ? 'danger' : m.tone === 'warning' ? 'warning' : m.tone === 'success' ? 'success' : ''} onPage testid="run-row-{r.run_id}" onclick={() => onopen(r.run_id)}>
              {#snippet line3()}<span>Started <RelTime iso={r.created_at} /></span>{/snippet}
            </InboxRow>
          {/each}
          {#if !all && matches.length > FEW}<button type="button" class="btn small ghost er-more" onclick={() => (all = true)}>Show all {matches.length}</button>{/if}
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
