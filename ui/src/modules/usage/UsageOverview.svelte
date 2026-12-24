<script lang="ts">
  // The Usage page's one column, in the order people ask: what is left, how
  // much was used, on which day, and where it went. The chart and the table
  // share the window, the metric, the cache switch and the provider colours;
  // a day picked in the chart narrows the table to it.
  import { onMount, untrack, type Snippet } from 'svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { usage } from '../../lib/api/usage.svelte';
  import { limits } from '../../lib/stores/usageLimits.svelte';
  import UsageTotals from './UsageTotals.svelte';
  import type WhereItWent from './WhereItWent.svelte';
  import { holdScroll } from './holdScroll';
  import { providerColors } from './providerColors';
  import { usageDay } from './usageDay.svelte';
  import { usageUi } from './usageUiState.svelte';
  import { calendarDaily, dayOfWindow } from './usageView';

  // Only a successful nonempty summary needs the chart and its keyboard helpers.
  // Start the provider read immediately, in parallel with the renderer.
  onMount(() => limits.mount());
  const WhatsLeft = lazyComponent(() => import('./WhatsLeft.svelte'));
  const Breakdown = lazyComponent(() => import('./WhereItWent.svelte'));
  const DailyChart = lazyComponent(() => import('./DailyChart.svelte'));

  /** `gate`: what shows instead of the numbers while the usage engine is
   *  loading, failed or not set up (the page's states) — What’s left stays. */
  let { admin, canChangeScope, gate }: { admin: boolean; canChangeScope: boolean; gate?: Snippet } = $props();

  let where = $state<WhereItWent | undefined>();
  /** The page's Export: what "Where it went" shows. */
  export function exportShown(): ReturnType<WhereItWent['exportShown']> {
    return where?.exportShown() ?? null;
  }
  export function exportLabel(): string {
    return where?.exportLabel() ?? '';
  }
  export function exportReady(): boolean {
    return where?.exportReady() ?? false;
  }

  const summary = $derived(usage.summary);
  const hasUsage = $derived(Boolean(summary && (summary.total_tokens > 0 || summary.total_events > 0 || summary.sessions.length > 0)));
  const unmetered = $derived(summary?.unmetered_session_count ?? 0);
  // From the whole window, so narrowing to a day never recolours a provider.
  const colors = $derived(providerColors([...(summary?.providers ?? []), ...(summary?.daily_models ?? [])].map((p) => p.provider)));

  const calendar = $derived(summary ? calendarDaily(summary.daily, summary.days) : []);
  // A day outside the window on screen (7 days after 30) is no day at all.
  const day = $derived(calendar.some((d) => d.day === usageUi.selectedDailyKey) ? usageUi.selectedDailyKey : '');
  $effect(() => {
    if (summary && usageUi.selectedDailyKey && !day) usageUi.selectedDailyKey = '';
  });
  const dayKey = $derived(day ? `days=${summary?.days}&otto_only=${usage.summaryOttoOnly}&day=${day}` : '');
  let dayTry = $state(0);
  // Read again with every accepted summary; the last answer stays meanwhile.
  $effect(() => {
    void [usage.summaryRevision, dayTry];
    const query = dayKey;
    if (!query) return;
    const controller = new AbortController();
    untrack(() => void usageDay.load(query, controller.signal));
    return () => controller.abort();
  });
  const dayAnswer = $derived(dayKey ? usageDay.summary(dayKey) : null);
  const shown = $derived(summary && day ? (dayAnswer ?? dayOfWindow(summary, day)) : summary);
</script>

<div class="ov">
  <!-- From the first placeholder on: the list may also load after the table. -->
  <div class="ov-left" use:holdScroll>
    <LazyMount lazy={WhatsLeft} what="what’s left" variant="compact" props={{ admin }} />
    <button class="jump" disabled={!where} onclick={() => where?.jump()}>Jump to breakdown <Icon name="chevronDown" size={12} /></button>
  </div>

  {#if gate}
    {@render gate()}
  {:else if usage.summaryError && !summary}
    <LoadState what="usage summary" loading={usage.loading} error={usage.summaryError} empty={!summary} onretry={() => void usage.loadAll()} />
  {:else if !summary}
    {#if usage.loading}<LoadState what="usage summary" loading empty rows={4} />{/if}
  {:else if !hasUsage && !unmetered}
    <EmptyState
      icon="chart"
      title="No usage in this window"
      body={canChangeScope && usage.summaryOttoOnly
        ? 'Include activity that Otto could not match to a session, or choose a longer window.'
        : 'Choose a longer window. New agent activity will appear here.'}
      actionLabel={canChangeScope && usage.summaryOttoOnly ? 'Show all sessions on this Mac' : undefined}
      onaction={() => { if (canChangeScope && !usage.loading) void usage.setOttoOnly(false); }}
    />
  {:else}
    <section class="spend" aria-label="Activity overview" data-testid="usage-spend">
      <UsageTotals {summary} {hasUsage} onhistory={where ? (unmeteredOnly) => {
        usageUi.selectedDailyKey = '';
        where?.openHistory(unmeteredOnly ? { coverage: 'unmetered' } : {});
      } : undefined} />
      {#if hasUsage}
        <div class="daily">
          <LazyMount lazy={DailyChart} what="the daily chart" variant="compact" props={{ daily: summary.daily, models: summary.daily_models, days: summary.days, colors }} />
        </div>
      {/if}
    </section>
    {#if Breakdown.component && shown}
      <Breakdown.component bind:this={where} summary={shown} {day} {calendar} windowDays={summary.days} {colors}
        dayPending={!!day && !dayAnswer} dayError={dayKey ? usageDay.error(dayKey) : ''} onretryday={() => dayTry++} />
    {:else}
      <LoadState what="the usage breakdown" variant="compact" empty loading={!Breakdown.error} error={Breakdown.error} onretry={() => Breakdown.retry()} />
    {/if}
  {/if}
</div>

<style>
  .ov {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--sp-8);
    padding-block-end: var(--sp-9);
    container-type: inline-size;
  }
  .ov > :global(*) { min-inline-size: 0; }
  .ov-left { position: relative; }
  .spend { display: grid; gap: var(--sp-4); }
  .daily { min-block-size: 232px; min-inline-size: 0; }
  .jump {
    display: none;
    position: absolute;
    inset-block-start: 0;
    inset-inline-end: 0;
    align-items: center;
    gap: var(--sp-2);
    background: transparent;
    border: 0;
    padding: 0;
    cursor: pointer;
    color: var(--accent-text);
    font-size: var(--fs-s);
  }
  @media (max-width: 1024px) { .jump { display: inline-flex; } }
  /* The touch target grows around the words; the heading keeps its line. */
  @media (pointer: coarse) { .jump { min-block-size: 44px; margin-block-start: -12px; } }
</style>
