<script lang="ts">
  // The selected window owns the headline. The calendar month projection
  // and subscription balances each follow their own time range.
  import { onMount, type Snippet } from 'svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { formatCount, formatUsd } from '../../lib/metric-format';
  import { pluralNoun } from '../../lib/plural';
  import { usage } from '../../lib/api/usage.svelte';
  import { usageUi } from './usageUiState.svelte';
  import { ws, SCRATCH_WORKSPACE_ID } from '../../lib/stores/workspace.svelte';
  import { limits } from '../../lib/stores/usageLimits.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import type WhereItWent from './WhereItWent.svelte';
  import { breakdownTitle, summaryParts, tokenSegs } from './tokenParts';
  import { scrollFocus } from './scrollFocus';
  import { outageTime } from './usageHealth';
  import { budgetHeadsUp, monthOutlook } from './usageOutlook';

  // Only a successful nonempty summary needs the chart and its keyboard helpers.
  // Start the provider read immediately, in parallel with the renderer.
  onMount(() => limits.mount());
  const RemainingLimits = lazyComponent(() => import('./RemainingLimits.svelte'));
  const Breakdown = lazyComponent(() => import('./WhereItWent.svelte'));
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

  export function exportLabel(): string {
    return where?.exportLabel() ?? '';
  }
  export function exportReady(): boolean {
    return where?.exportReady() ?? false;
  }

  const summary = $derived(usage.summary);
  const canChangeScope = $derived(admin && summary?.scope !== 'own');

  function changeScope(select: HTMLSelectElement): void {
    // The native select changes immediately. Keep the displayed scope with
    // the displayed totals until the new request succeeds, including on error.
    const ottoOnly = select.value === 'otto';
    select.value = usage.summaryOttoOnly ? 'otto' : 'all';
    void usage.setOttoOnly(ottoOnly);
  }
  const hasUsage = $derived(Boolean(summary && (summary.total_tokens > 0 || summary.total_events > 0 || summary.sessions.length > 0)));
  const unmetered = $derived(summary?.unmetered_session_count ?? 0);
  const cost = $derived(usageUi.chartMetric === 'cost');
  const parts = $derived(summary ? tokenSegs(summaryParts(summary)) : []);
  const sessions = $derived(summary?.session_count ?? summary?.sessions?.length ?? 0);
  const activeDays = $derived(summary?.daily.filter(d => d.total_tokens > 0 || d.cost_usd > 0).length ?? 0);
  const outlook = $derived(summary ? monthOutlook(summary.daily, summary.days, new Date()) : null);
  const wsName = (id: string): string => ws.workspaces.find((w) => w.id === id)?.name ?? (id === SCRATCH_WORKSPACE_ID ? (ws.scratch?.name ?? 'Scratch') : id);
  const headsUp = $derived(admin && usage.budgets && !usage.budgetsError && !usage.budgets.spend_unavailable ? budgetHeadsUp(usage.budgets.rows, (r) => (r.scope === 'workspace' ? wsName(r.key) : (r.label ?? r.key))) : []);
  const paceText = $derived(summary && summary.days > 0 ? formatUsd(summary.total_cost_usd / summary.days) : '');
</script>

{#snippet scopeLine(days: number)}
  <div class="scope">
    {#if canChangeScope}
      <select class="input" aria-label="Session scope" title="Select All sessions on this Mac to include provider activity that Otto could not match to a session."
        value={usage.summaryOttoOnly ? 'otto' : 'all'} disabled={usage.loading}
        onchange={e => changeScope(e.currentTarget)}>
        <option value="otto">Otto sessions only</option>
        <option value="all">All sessions on this Mac</option>
      </select>
    {:else}
      Your sessions only
    {/if}
    <span>Last {days} days</span>
  </div>
{/snippet}

<div class="ov-wrap">
<div class="ov">
  <div class="ov-summary">
    {#if gate}
      {@render gate()}
    {:else if usage.summaryError && !summary}
      <LoadState what="usage summary" loading={usage.loading} error={usage.summaryError} empty={!summary} onretry={() => void usage.loadAll()} />
    {:else if !summary && usage.loading}
      <LoadState what="usage summary" loading empty rows={4} />
    {/if}

    {#if gate}
      <!-- the gate says it -->
    {:else if summary && !hasUsage && !unmetered}
      <EmptyState
        icon="chart"
        title="No usage in this window"
        body={canChangeScope && usage.summaryOttoOnly
          ? 'Include activity that Otto could not match to a session, or choose a longer window.'
          : 'Choose a longer window. New agent activity will appear here.'}
        actionLabel={canChangeScope && usage.summaryOttoOnly ? 'Show all sessions on this Mac' : undefined}
        onaction={() => { if (canChangeScope && !usage.loading) void usage.setOttoOnly(false); }}
      />
    {:else if summary}
      <section class="spend" aria-label="Activity overview" data-testid="usage-spend">
        <div class="spend-head">
          <h3>{!hasUsage ? 'Session activity' : cost ? 'Estimated cost' : 'Token usage'}</h3>
          {#if usage.summaryAt}
            <span class="updated" data-testid="usage-refreshed" title={usage.autoRefresh ? 'Refreshes every minute while visible' : 'Automatic refresh is paused'}>
              {usage.summaryError ? 'Last updated' : 'Updated'} {outageTime(new Date(usage.summaryAt).toISOString())}{usage.autoRefresh ? '' : ' · Paused'}
            </span>
          {/if}
        </div>
        {#if hasUsage}
        <div class="headline">
          <div>
            {@render scopeLine(summary.days)}
            <strong title={summary.total_tokens.toLocaleString() + ' tokens'}>{cost ? '≈ ' + formatUsd(summary.total_cost_usd) : formatCount(summary.total_tokens)}</strong>
            <span>{cost ? 'estimated' : 'tokens'}</span>
          </div>
          <div class="activity">
            <span>{formatCount(sessions)} {unmetered ? 'measured ' : ''}{pluralNoun(sessions, 'session', 'sessions')}</span>
            <span>{activeDays} active {pluralNoun(activeDays, 'day', 'days')}</span>
            <span>{cost ? paceText : formatCount(summary.total_tokens / Math.max(summary.days, 1))} per day</span>
          </div>
        </div>
        {#if cost}
          <p class="sub">Estimated at API rates. Subscription charges may differ.</p>
          {#if outlook}
            <p class="outlook">This month ≈ {formatUsd(outlook.monthToDate)} <span>· on track for {formatUsd(outlook.projected)}</span></p>
          {/if}
        {:else}
          <div class="composition" title={breakdownTitle(summaryParts(summary))} aria-hidden="true">
            {#each parts as segment (segment.label)}
              <span style:background={segment.color} style:inline-size={segment.pct + '%'}></span>
            {/each}
          </div>
          <div class="distribution">
            {#each parts as segment (segment.label)}
              <span><i style:background={segment.color}></i>{segment.label} <b>{segment.pct > 0 && segment.pct < 1 ? '<1' : Math.round(segment.pct)}%</b></span>
            {/each}
          </div>
        {/if}
        <div class="quick">
          <details class="token-detail">
            <summary>Token breakdown</summary>
            <dl>
              {#each parts as segment (segment.label)}
                <div><dt>{segment.label}</dt><dd>{Number.isFinite(segment.v) ? segment.v.toLocaleString() : 'Not reported'}</dd></div>
              {/each}
            </dl>
          </details>
          <button class="jump" disabled={!where} onclick={() => where?.jump()}>Jump to breakdown <Icon name="chevronDown" size={12} /></button>
        </div>
        {:else}
          {@render scopeLine(summary.days)}
          <p class="sub">Otto recorded activity, but no provider reported token counts in this window.</p>
        {/if}
        {#if unmetered}
          <button class="jump coverage" disabled={!where} onclick={() => where?.openHistory({ coverage: 'unmetered' })}>
            {formatCount(unmetered)} {pluralNoun(unmetered, 'session', 'sessions')} without token data
            <Icon name="chevronDown" size={12} />
          </button>
        {/if}
        {#each headsUp as h (h.text)}
          <p class="heads-up" class:over={h.over}><Icon name="warning" size={14} /> {h.text}</p>
        {/each}
      </section>
    {/if}
  </div>
  <aside class="ov-side" aria-label="Plan limits" use:scrollFocus>
    <div><LazyMount lazy={RemainingLimits} what="plan limits" variant="compact" /></div>
  </aside>
  <div class="ov-main">
    {#if !gate && summary && (hasUsage || unmetered)}
      {#if hasUsage}
        <div class="daily">
          <LazyMount lazy={DailyChart} what="the daily chart" variant="compact" props={{ daily: summary.daily, days: summary.days }} />
        </div>
      {/if}
      {#if Breakdown.component}
        <Breakdown.component bind:this={where} {summary} />
      {:else}
        <LoadState what="the usage breakdown" variant="compact" empty loading={!Breakdown.error} error={Breakdown.error} onretry={() => Breakdown.retry()} />
      {/if}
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
    gap: var(--sp-6);
    padding-block-end: var(--sp-9);
  }
  .ov > * { min-inline-size: 0; }
  .ov-main, .ov-summary, .spend {
    display: flex;
    flex-direction: column;
    gap: var(--sp-5);
  }
  .jump {
    display: none;
    align-items: center;
    align-self: flex-start;
    gap: var(--sp-2);
    min-block-size: 36px;
    background: transparent;
    border: 0;
    padding: 0;
    cursor: pointer;
    color: var(--accent-text);
    font-size: var(--fs-s);
    font-weight: 500;
  }
  @media (max-width: 1024px) { .jump { display: inline-flex; min-block-size: 44px; } }
  .jump.coverage { display: inline-flex; }
  .ov-main { gap: var(--sp-7); }
  /* Reserve the spend panel while status and summary arrive in either order. */
  .ov-summary { min-block-size: 212px; }
  @container (width < 520px) {
    .ov-summary { min-block-size: 280px; }
  }
  .daily { min-block-size: 290px; }
  .ov-tools :global([data-testid="usage-details"]) { background: var(--surface); border: 1px solid var(--separator); box-shadow: none; }
  /* A slow plan check must never push the active chart or model selector
     down the page. Keep the same reading area for one or many accounts. */
  @container (width < 820px) {
    .ov-side {
      block-size: clamp(220px, 36svh, 360px);
      overflow-y: auto;
      scrollbar-gutter: stable;
      border-block: 1px solid var(--separator);
      padding-block: var(--sp-4);
    }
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
  .scope { display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-3); }
  .scope select { inline-size: auto; max-inline-size: 100%; font-size: var(--fs-s); }
  .spend { gap: var(--sp-3); container-type: inline-size; }
  .spend-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-3);
  }

  .spend-head h3 { font-size: var(--fs-xl); margin: 0; font-weight: 600; }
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
    display: flex;
    flex-wrap: wrap;
    gap: var(--sp-3) var(--sp-8);
    justify-content: space-between;
    align-items: center;
    font-size: var(--fs-m);
    font-variant-numeric: tabular-nums;
  }
  .headline strong { font-size: calc(var(--fs-2xl) * 1.25); font-weight: 600; }
  .headline .scope { margin-block-end: var(--sp-1); }
  .headline span { color: var(--text-dim); }
  .activity { display: grid; gap: var(--sp-1); font-size: var(--fs-s); text-align: end; }
  .quick { display: flex; align-items: center; justify-content: space-between; gap: var(--sp-2); flex-wrap: wrap; }
  .composition { display: flex; block-size: 9px; overflow: hidden; border-radius: var(--radius-s); }
  .distribution { display: flex; flex-wrap: wrap; justify-content: space-between; gap: var(--sp-2) var(--sp-4); font-size: var(--fs-s); }
  .distribution span { display: inline-flex; align-items: center; gap: var(--sp-2); color: var(--text-dim); }
  .distribution i { inline-size: 9px; block-size: 9px; border-radius: 2px; }
  .distribution b { font-weight: 500; color: var(--text); }
  @container (max-width: 500px) {
    .distribution { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); }
    .distribution b { margin-inline-start: auto; }
    .activity { display: flex; flex-wrap: wrap; gap: var(--sp-2) var(--sp-4); }
    .headline { gap: var(--sp-2); }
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
