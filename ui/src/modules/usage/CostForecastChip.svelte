<script lang="ts">
  // Pre-launch cost-forecast chip (B1): small inline widget that calls
  // POST /usage/forecast and shows a projected cost estimate before a run.
  // Usage: <CostForecastChip feature="review" provider="claude" />
  //        <CostForecastChip feature="agent" provider="claude" estTokens={4000} />
  import { untrack } from 'svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { api } from '../../lib/api/client';
  import type { ForecastReq, ForecastResp } from './types';
  import { formatUsd } from '../../lib/metric-format';

  interface Props {
    /** Otto feature label ("review" | "product" | "agent" | "channel" | …). */
    feature: string;
    /** Provider name ("claude" | "codex" | "shell" | …). */
    provider: string;
    /**
     * Optional explicit token estimate — when supplied the forecast is priced
     * directly rather than from historical averages.
     */
    estTokens?: number;
    /** The words before the amount (default "· next run ≈", after a figure). */
    lead?: string;
  }

  let { feature, provider, estTokens, lead = '· next run ≈' }: Props = $props();

  let resp = $state.raw<ForecastResp | null>(null);
  let loading = $state(true);
  const unavailable = $derived(!loading && !(resp && resp.projected_cost_usd > 0));

  // Request token: a newer load supersedes any in-flight one, so a slow
  // response for stale inputs can never overwrite the current forecast.
  let seq = 0;

  async function load(f: string, p: string, est: number | undefined): Promise<void> {
    const mine = ++seq;
    loading = true;
    try {
      const req: ForecastReq = { feature: f, provider: p };
      if (est && est > 0) req.est_tokens = est;
      const r = await api.post<ForecastResp>('/usage/forecast', req);
      if (mine === seq) resp = r;
    } catch {
      if (mine === seq) resp = null;
    } finally {
      if (mine === seq) loading = false;
    }
  }

  // Reload whenever inputs change. Only the three props are dependencies:
  // `load` reads and writes `loading`/`resp`, so it runs untracked — a
  // tracked `loading` re-ran this effect on every `finally`, which fired
  // POST /usage/forecast back-to-back for as long as the chip was mounted.
  $effect(() => {
    const f = feature;
    const p = provider;
    const est = estTokens;
    untrack(() => void load(f, p, est));
  });

</script>

<LoadState
  what="next run estimate"
  variant="compact"
  errorTitle="Couldn’t estimate the next run"
  error={unavailable ? resp?.basis || 'Try again in a moment.' : null}
  empty={unavailable}
  onretry={() => void load(feature, provider, estTokens)}
>
  {#if loading}
    <span class="forecast">Estimating next run…</span>
  {:else if resp}
    <details class="forecast">
      <summary>{lead} {formatUsd(resp.projected_cost_usd)} · How it’s estimated</summary>
      {resp.basis}
    </details>
  {/if}
</LoadState>

<style>
  .forecast {
    font-size: var(--fs-s);
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
    overflow-wrap: anywhere;
    line-height: 1.5;
  }
  summary { cursor: pointer; color: var(--accent-text); }
</style>
