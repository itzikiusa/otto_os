<script lang="ts">
  import { api } from '../../../lib/api/client';
  import type { WorkflowGraph } from '../../../lib/api/types';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { defaultAgentProvider } from '../../../lib/providers';
  import { formatUsd } from '../../../lib/metric-format';
  import { chargedSteps, projectedIncrease } from './goalEvidence';
  type ForecastResp = { projected_cost_usd: number; basis: string };
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  let { graph, extra }: { graph?: WorkflowGraph; extra:number } = $props();
  const providers = $derived(graph ? chargedSteps(graph, defaultAgentProvider()) : []);
  const requested = $derived([...new Set(providers)]);
  let estimates = $state.raw<Record<string,ForecastResp>>({});
  let error = $state('');
  let loading = $state(false);
  let attempt = $state(0);
  const cost = $derived(projectedIncrease(providers, Object.fromEntries(
    Object.entries(estimates).map(([p,e]) => [p,e.projected_cost_usd])),extra));
  $effect(() => {
    void attempt;
    const batch = requested;
    if (!auth.isRoot || !batch.length) return;
    let stale = false;
    loading = true;
    error = '';
    estimates = {};
    void Promise.all(batch.map(async (provider) => {
      const estimate = await api.post<ForecastResp>('/usage/forecast',{feature:'workflow',provider});
      return [provider,estimate] as const;
    })).then((rows) => {
      if (!stale) estimates = Object.fromEntries(rows);
    }).catch((e) => { if (!stale) error = loadErrorText(e); })
      .finally(() => { if (!stale) loading = false; });
    return () => { stale = true; };
  });
</script>

{#if extra <= 0}
  <p>Extra active time alone has no fixed price.</p>
{:else if loading || error}
  <LoadState what="additional cost estimate" variant="compact" {loading} {error} empty onretry={() => attempt++} />
{:else if cost !== null && auth.isRoot}
  <details>
    <summary>Estimated extra cost · {formatUsd(cost)}</summary>
    <p>Assumes {extra} full additional {extra === 1 ? 'iteration' : 'iterations'} and one historical workflow session per agent step. Excludes retries and optional final review. Actual charges vary.</p>
    {#each requested as p (p)}
      <p>{p} · {formatUsd(estimates[p].projected_cost_usd)} per session · {estimates[p].basis}</p>
    {/each}
  </details>
{:else}
  <p>{!auth.isRoot ? 'Cost forecasts require root access.' : 'No matching provider usage to estimate the additional cost.'}</p>
{/if}

<style>
  p, details { color: var(--text-dim); font-size: var(--fs-s); overflow-wrap: anywhere; }
  summary { color: var(--accent-text); cursor: pointer; }
</style>
