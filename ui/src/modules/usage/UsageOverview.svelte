<script lang="ts">
  // The selected window owns the headline. The calendar month projection
  // and subscription balances each follow their own time range.
  import type { Snippet } from 'svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { formatCount, formatUsd } from '../../lib/metric-format';
  import { pluralNoun } from '../../lib/plural';
  import { usage } from '../../lib/api/usage.svelte';
  import { ws, SCRATCH_WORKSPACE_ID } from '../../lib/stores/workspace.svelte';
  import RemainingLimits from './RemainingLimits.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import WhereItWent from './WhereItWent.svelte';
  import { breakdownTitle, summaryParts, tokenSegs } from './tokenParts';
  import { outageTime } from './usageHealth';
  import { budgetHeadsUp, monthOutlook } from './usageOutlook';

  // Only a successful nonempty summary needs the chart and its keyboard helpers.
  const DailyChart = lazyComponent(() => import('./DailyChart.svelte'));
  const UsageDetailsLazy = lazyComponent(() => import('./UsageDetails.svelte'));

  /** `gate`: what shows instead of the numbers while the usage engine is
   *  loading, failed or not set up (the page's states) — Remaining stays. */
  let { admin, ondiagnostics, gate }: { admin: boolean; ondiagnostics: () => void; gate?: Snippet } = $props();

  let where = $state<WhereItWent | undefined>();
  /** The page's one Export: what "Where it went" shows. */
  export function exportShown(): string | null {
    return where?.exportShown() ?? null;
  }

  const summary = $derived(usage.summary);
  const scope = $derived(summary?.scope === 'own' || !admin ? 'Your sessions only'
    : usage.summaryOttoOnly ? 'Otto sessions only' : 'All sessions');
  const hasUsage = $derived(Boolean(summary && (summary.total_tokens > 0 || summary.total_events > 0 || summary.sessions.length > 0)));
  const outlook = $derived(summary ? monthOutlook(summary.daily, summary.days, new Date()) : null);
  const wsName = (id: string): string => ws.workspaces.find((w) => w.id === id)?.name ?? (id === SCRATCH_WORKSPACE_ID ? (ws.scratch?.name ?? 'Scratch') : id);
  const headsUp = $derived(admin && usage.budgets && !usage.budgets.spend_unavailable ? budgetHeadsUp(usage.budgets.rows, (r) => (r.scope === 'workspace' ? wsName(r.key) : (r.label ?? r.key))) : []);
  const paceText = $derived(summary && summary.days > 0 ? formatUsd(summary.total_cost_usd / summary.days) : '');
</script>

<div class="ov-wrap">
<div class="ov" class:needsSetup={!!gate}>
  <div class="ov-summary">
    {#if gate}
      {@render gate()}
    {:else if usage.summaryError}
      <LoadState what="usage summary" loading={usage.loading} error={usage.summaryError} empty={!summary} onretry={() => void usage.loadAll()} />
    {:else if !summary && usage.loading}
      <LoadState what="usage summary" loading empty rows={4} />
    {/if}

    {#if gate}
      <!-- the gate says it -->
    {:else if summary && !hasUsage}
      <EmptyState
        icon="chart"
        title="No usage in this window"
        body={admin && usage.summaryOttoOnly
          ? 'Choose a longer window or turn off Otto sessions only in More actions.'
          : 'Choose a longer window. New agent activity will appear here.'}
      />
    {:else if summary}
      <section class="spend" aria-label="Spend" data-testid="usage-spend">
        <div class="spend-head">
          <h3>Estimated cost</h3>
          <span class="scope">{scope}</span>
          {#if usage.summaryAt}
            <span class="updated" data-testid="usage-refreshed" title={usage.autoRefresh ? 'Refreshes every minute while visible' : 'Automatic refresh is paused'}>
              {#if usage.loading}
                Refreshing…
              {:else}
                {usage.summaryError ? 'Last updated' : 'Updated'} {outageTime(new Date(usage.summaryAt).toISOString())}{usage.autoRefresh ? '' : ' · Paused'}
              {/if}
            </span>
          {/if}
        </div>
        <p class="headline">Last {summary.days} days ≈ <strong>{formatUsd(summary.total_cost_usd)}</strong> <span>about {paceText} a day</span></p>
        {#if outlook}
          <p class="outlook">This month ≈ {formatUsd(outlook.monthToDate)} <span>· on track for {formatUsd(outlook.projected)}</span></p>
        {/if}
        <p class="sub">
          <span title={breakdownTitle(summaryParts(summary))}>{formatCount(summary.total_tokens)} tokens</span> ·
          {formatCount(summary.session_count)} {pluralNoun(summary.session_count, 'session', 'sessions')} ·
          {formatCount(summary.providers.length)} {pluralNoun(summary.providers.length, 'provider', 'providers')}
        </p>
        <details class="token-detail">
          <summary>Token breakdown</summary>
          <dl>
            {#each tokenSegs(summaryParts(summary)) as segment (segment.label)}
              <div><dt>{segment.label}</dt><dd>{Number.isFinite(segment.v) ? segment.v.toLocaleString() : 'Not reported'}</dd></div>
            {/each}
          </dl>
        </details>
        {#each headsUp as h (h.text)}
          <p class="heads-up" class:over={h.over}><Icon name="warning" size={14} /> {h.text}</p>
        {/each}
      </section>
    {/if}
  </div>
  <aside class="ov-side" aria-label="Plan limits">
    <RemainingLimits />
  </aside>
  <div class="ov-main">
    {#if !gate && summary && hasUsage}
      <div class="daily">
        <LazyMount lazy={DailyChart} what="the daily chart" variant="compact" props={{ daily: summary.daily, days: summary.days }} />
      </div>
      <WhereItWent bind:this={where} {summary} />
    {/if}

    {#if admin}
      <button class="diag" onclick={ondiagnostics} data-testid="usage-diagnostics">
        <Icon name="gauge" size={14} /> Diagnostics — Otto’s own speed, errors and profiling <Icon name="chevronRight" size={12} />
      </button>
    {/if}
  </div>
  {#if !gate}
    <aside class="ov-tools" aria-label="Budgets and diagnostics">
      <LazyMount lazy={UsageDetailsLazy} what="usage details" variant="compact" props={{ admin, floating: false }} />
    </aside>
  {/if}
</div>
</div>

<style>
  /* Keep metrics and limits side by side when both columns have room. */
  .ov-wrap {
    container-type: inline-size;
  }
  .ov {
    display: grid;
    grid-template-columns: minmax(0, var(--read-col));
    justify-content: center;
    gap: var(--sp-8);
    padding-block-end: var(--sp-9);
  }
  .ov > * { min-inline-size: 0; }
  .ov-main, .ov-summary, .spend {
    display: flex;
    flex-direction: column;
    gap: var(--sp-5);
  }
  .ov-main { gap: var(--sp-8); }
  .daily { min-block-size: 220px; }
  .ov-tools :global([data-testid="usage-details"]) { background: var(--surface); border: 1px solid var(--separator); box-shadow: none; }
  /* Plan readings are independent of local history. Keep them reachable
     while setup, loading and error states replace one another below. */
  @container (width < 820px) {
    .needsSetup .ov-side { grid-row: 1; }
  }
  @container (min-width: 820px) {
    .ov {
      grid-template-columns: minmax(0, 1.55fr) minmax(320px, 1fr);
      grid-template-rows: min-content min-content 1fr;
      grid-template-areas: "summary limits" "chart limits" "chart tools";
      max-inline-size: 1200px;
      margin-inline: auto;
      align-items: start;
    }
    .ov-summary { grid-area: summary; }
    .ov-main { grid-area: chart; }
    .ov-side { grid-area: limits; }
    .ov-tools { grid-area: tools; }
    .ov-side, .ov-tools {
      border-inline-start: 1px solid var(--separator);
      padding-inline-start: var(--sp-7);
    }
  }
  .spend { gap: var(--sp-3); container-type: inline-size; }
  .spend-head {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: var(--sp-3);
  }
  .spend-head h3 {
    margin: 0;
    color: var(--text);
    font-size: var(--fs-xl);
    font-weight: 600;
  }
  .updated { margin-inline-start: auto; }
  .scope, .updated, .token-detail {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .token-detail summary {
    inline-size: fit-content;
    cursor: pointer;
    padding-block: var(--sp-2);
    color: var(--accent-text);
  }
  .token-detail dl {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(116px, 1fr));
    gap: var(--sp-4);
    margin-block: var(--sp-3) 0;
    padding-block: var(--sp-4);
    border-block: 1px solid var(--separator);
  }
  .token-detail dd {
    color: var(--text);
    margin: var(--sp-1) 0 0;
    font-size: var(--fs-m);
    font-weight: 500;
    overflow-wrap: anywhere;
  }
  .spend p {
    margin: 0;
  }
  .headline {
    font-size: var(--fs-m);
    font-weight: 500;
    font-variant-numeric: tabular-nums;
  }
  .headline span, .outlook span { display: inline-block; }
  .headline span { font-weight: 400; color: var(--text-dim); }
  @container (max-width: 400px) {
    .spend-head h3 { flex-basis: 100%; }
  }
  .headline strong {
    font-size: var(--fs-2xl);
    font-weight: 600;
    margin-inline-end: var(--sp-2);
  }
  .sub {
    font-size: var(--fs-s);
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
  .heads-up {
    display: flex;
    align-items: center;
    gap: var(--sp-3);
    color: var(--warning);
    font-weight: 600;
  }
  .heads-up.over {
    color: var(--danger);
  }
  .diag {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-3);
    align-self: flex-start;
    min-block-size: 32px;
    padding-inline: var(--sp-4);
    border: 0;
    border-radius: var(--radius-m);
    background: transparent;
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-m);
    cursor: pointer;
  }
  .diag:hover {
    background: var(--hover);
    color: var(--text);
  }
  @media (pointer: coarse) {
    .diag { min-block-size: 44px; }
    .token-detail summary { line-height: 44px; padding-block: 0; }
  }
</style>
