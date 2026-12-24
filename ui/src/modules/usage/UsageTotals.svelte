<script module lang="ts">
  import { getNumberFormat } from '../../lib/intlCache';
  const OV_INT_FMT = getNumberFormat();
</script>

<script lang="ts">
  // The window's total, over its chart: tokens first, or the estimate when the
  // person asks for cost, which always says it is one. The line under it holds
  // the averages; the token types open from there. What only shows after a
  // click loads when the page is idle, so it is there in the same frame.
  import { onMount } from 'svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import Switch from '../../lib/components/Switch.svelte';
  import { lazyComponent, whenIdle } from '../../lib/lazy-component.svelte';
  import { formatCount, formatUsd } from '../../lib/metric-format';
  import { pluralNoun } from '../../lib/plural';
  import { usage, type UsageSummary } from '../../lib/api/usage.svelte';
  import { shortDay } from './shortDay';
  import { usageUi } from './usageUiState.svelte';

  let { summary, hasUsage, onhistory }: {
    summary: UsageSummary; hasUsage: boolean;
    /** Open the session list, optionally only the sessions without token data. */
    onhistory?: (unmeteredOnly: boolean) => void;
  } = $props();

  const TokenBreakdown = lazyComponent(() => import('./TokenBreakdown.svelte'));
  const CostOutlook = lazyComponent(() => import('./CostOutlook.svelte'));
  onMount(() => whenIdle(() => {
    TokenBreakdown.prefetch();
    CostOutlook.prefetch();
  }, 2000, 'read'));
  let detail = $state(false);

  const cost = $derived(usageUi.chartMetric === 'cost');
  const unmetered = $derived(summary.unmetered_session_count ?? 0);
  const sessions = $derived(summary.session_count ?? summary.sessions?.length ?? 0);
  const total = $derived(usageUi.amount({
    total_tokens: summary.total_tokens, cache_read_tokens: summary.total_cache_read_tokens, cost_usd: summary.total_cost_usd,
  }));
  const text = (v: number): string => (cost ? formatUsd(v) : formatCount(v));
  const activeDays = $derived(summary.daily.filter((d) => d.total_tokens > 0 || d.cost_usd > 0).length);
  const peak = $derived(summary.daily.reduce<UsageSummary['daily'][number] | null>((top, d) =>
    (usageUi.amount(d) > (top ? usageUi.amount(top) : 0) ? d : top), null));
</script>

<div class="totals">
  <div class="head">
    {#if hasUsage}
      <h2 title={OV_INT_FMT.format(summary.total_tokens) + ' tokens'}><strong>{cost ? '≈ ' : ''}{text(total)}</strong> {cost ? 'estimated' : 'tokens'} in {summary.days} days</h2>
      {#if !cost}
        <div class="cache" title="Cache reads are context an agent sends again and again. They cost less and dominate long sessions.">
          <span aria-hidden="true">Include cache reads</span>
          <Switch checked={usageUi.cacheReads} onchange={(on) => (usageUi.cacheReads = on)} label="Include cache reads" />
        </div>
      {/if}
    {:else}
      <h2>Session activity</h2>
    {/if}
  </div>

  {#if hasUsage}
    <p class="facts">
      <span>{text(total / Math.max(summary.days, 1))} per day</span>
      <span>{activeDays} active {pluralNoun(activeDays, 'day', 'days')}</span>
      {#if peak}
        <button class="fact" title="Show the busiest day" onclick={() => (usageUi.selectedDailyKey = peak.day)}>Peak · {shortDay(peak.day)} · {text(usageUi.amount(peak))}</button>
      {/if}
      <button class="fact" disabled={!onhistory} onclick={() => onhistory?.(false)}>
        {formatCount(sessions)} {unmetered ? 'measured ' : ''}{pluralNoun(sessions, 'session', 'sessions')}
      </button>
    </p>
    {#if cost}
      <p class="facts">API estimate{usage.status?.priced_as_of ? ' at ' + usage.status.priced_as_of + ' rates' : ''}. Subscription charges may differ. Some models use fallback pricing or report tokens only.</p>
      <LazyMount lazy={CostOutlook} what="this month’s estimate" quiet props={{ summary }} />
    {/if}
    <details class="token-detail" bind:open={detail}>
      <summary>Token breakdown</summary>
      {#if detail}<LazyMount lazy={TokenBreakdown} what="the token breakdown" variant="compact" props={{ summary }} />{/if}
    </details>
  {:else}
    <p class="facts">Otto recorded activity, but no provider reported token counts in this window.</p>
  {/if}
  {#if unmetered}
    <button class="fact coverage" disabled={!onhistory} onclick={() => onhistory?.(true)}>
      {formatCount(unmetered)} {pluralNoun(unmetered, 'session', 'sessions')} without token data
      <Icon name="chevronDown" size={12} />
    </button>
  {/if}
</div>

<style>
  .totals { display: grid; gap: var(--sp-2); min-inline-size: 0; }
  .head { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: var(--sp-2) var(--sp-5); }
  h2 { margin: 0; font-size: var(--fs-l); font-weight: 600; }
  h2 strong { font-weight: 600; }
  .cache { display: inline-flex; align-items: center; gap: var(--sp-3); font-size: var(--fs-m); }
  .facts { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-1) var(--sp-5); margin: 0; font-size: var(--fs-s); color: var(--text-dim); }
  .fact {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-2);
    justify-self: start;
    border: 0;
    padding: 0;
    background: transparent;
    color: var(--accent-text);
    font: inherit;
    font-size: var(--fs-s);
    cursor: pointer;
  }
  .fact:hover:not(:disabled) { text-decoration: underline; }
  .fact:disabled { color: var(--text-dim); cursor: default; }
  .fact:focus-visible { outline: 2px solid var(--accent-text); outline-offset: 2px; }
  .token-detail { font-size: var(--fs-s); color: var(--text-dim); }
  .token-detail summary { inline-size: fit-content; cursor: pointer; color: var(--accent-text); }
  @media (pointer: coarse) {
    .fact { min-block-size: 44px; }
    .token-detail summary { line-height: 44px; }
    .cache { min-block-size: 44px; }
  }
</style>
