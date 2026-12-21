<script lang="ts">
  // "Where it went": ONE table with a switch — Provider · Model · Feature ·
  // Session · Work item — biggest cost first. Each view renders (and fetches)
  // only while it is open: the next-run forecast under Feature and the
  // work-item attribution are requests of their own, never made on page open.
  // `exportShown()` is the page's one Export: a CSV of exactly this view.
  import { focusSection } from './scrollFocus';
  import { tick } from 'svelte';
  import { usage, type UsageSummary, type UsageHistoryRow } from '../../lib/api/usage.svelte';
  import { exportCsv } from '../../lib/components/exporters';
  import { formatCount } from '../../lib/metric-format';
  import { pluralNoun } from '../../lib/plural';
  import { auth } from '../../lib/stores/auth.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import CostRow from './CostRow.svelte';
  import { unmeasuredTerminalNote, usageProviderLabel } from './providerCoverage';
  import { breakdownTitle, featureLabel } from './tokenParts';
  import { DIM_LABELS, type AttributionDim, type AttributionRow } from './types';
  import { costRows } from './usageOutlook';
  import { usageUi, defaultSessionFilters, type SessionFilters, type WhereView } from './usageUiState.svelte';

  let { summary }: { summary: UsageSummary } = $props();

  // Views other than Provider and Feature load on first open (first paint).
  const ModelBreakdown = lazyComponent(() => import('./ModelBreakdown.svelte'));
  const SessionsTable = lazyComponent(() => import('./SessionsTable.svelte'));
  const AttributionDrilldown = lazyComponent(() => import('./AttributionDrilldown.svelte'));
  const CostForecastChip = lazyComponent(() => import('./CostForecastChip.svelte'));

  const admin = $derived(auth.isRoot);
  const ALL_VIEWS: { id: WhereView; label: string; adminOnly?: boolean }[] = [
    { id: 'provider', label: 'Provider' },
    { id: 'model', label: 'Model' },
    { id: 'feature', label: 'Feature' },
    { id: 'session', label: 'Session' },
    { id: 'work', label: 'Work item', adminOnly: true },
  ];
  const views = $derived(admin ? ALL_VIEWS : ALL_VIEWS.filter((v) => !v.adminOnly));
  const historyOnly = $derived(!summary.session_count && !summary.total_events && !summary.total_tokens && !!summary.unmetered_session_count);
  const activeWhere = $derived<WhereView>(historyOnly ? 'session' : !admin && usageUi.where === 'work' ? 'provider' : usageUi.where);
  $effect(() => {
    if (!admin && usageUi.where === 'work') {
      usageUi.where = 'provider';
    }
  });

  const providerRows = $derived(costRows(summary.providers, (p) => p.provider, (p) => usageProviderLabel(p.provider), usageUi.chartMetric));
  const featureRows = $derived(costRows(summary.by_kind, (f) => f.feature, (f) => featureLabel(f.feature), usageUi.chartMetric));
  const modelProviders = $derived([...new Set((summary.models ?? []).map((m) => m.provider))].sort());
  function selectedModelProvider(): string {
    return (summary.models ?? []).some(m => m.provider === usageUi.modelProvider) ? usageUi.modelProvider : 'all';
  }
  const activeModelProvider = $derived(selectedModelProvider());
  let modelQuery = $state('');
  const needle = $derived(modelQuery.trim().toLocaleLowerCase());
  const modelMatch = (m: { model: string }) => (m.model || 'unknown').toLocaleLowerCase().includes(needle);
  const matchingModels = $derived(needle ? (summary.models ?? []).filter(modelMatch) : summary.models ?? []);
  const matchingDaily = $derived(needle ? (summary.daily_models ?? []).filter(modelMatch) : summary.daily_models ?? []);
  const installed = $derived.by(() => {
    const set = new Set<string>(summary.providers.map((p) => p.provider));
    for (const t of auth.meta?.providers ?? []) set.add(t);
    return [...set].filter(Boolean);
  });

  let sessionRows = $state.raw<UsageHistoryRow[]>([]);
  let partialHistory = $state(false);
  let filters = $state(defaultSessionFilters());
  export function openHistory(selection: Partial<SessionFilters> = {}): void {
    filters = { ...defaultSessionFilters(), ...selection };
    usageUi.where = 'session';
    // The history action removes the source row. Keep keyboard users at
    // the active group, even while its table is loading.
    void tick().then(() => { if (section?.isConnected) jump(); });
  }
  let attrRows = $state.raw<AttributionRow[]>([]);
  let attrDim = $state<AttributionDim>('origin');

  let section: HTMLElement;
  export function jump(): void {
    focusSection(section, section.querySelector('button[aria-pressed="true"]'));
  }
  export function exportLabel(): string {
    if (activeWhere === 'model') return ['Model', activeModelProvider === 'all' ? '' : usageProviderLabel(activeModelProvider),
      needle ? 'filtered' : ''].filter(Boolean).join(' · ');
    if (activeWhere === 'session') return [
      partialHistory ? 'Session · loaded only' : 'Session', filters.feature === 'all' ? '' : featureLabel(filters.feature),
      filters.account || (filters.provider ? usageProviderLabel(filters.provider) : ''),
      filters.coverage === 'all' ? '' : filters.coverage === 'unmetered' ? 'No token data' : 'Measured',
      filters.query ? 'filtered' : '',
    ].filter(Boolean).join(' · ');
    if (activeWhere === 'work') return `Work item · ${DIM_LABELS[attrDim]}`;
    return views.find(v => v.id === activeWhere)?.label ?? '';
  }
  export function exportReady(): boolean {
    switch (activeWhere) {
      case 'work': return !!attrRows.length;
      case 'model': return matchingModels.some(m => activeModelProvider === 'all' || activeModelProvider === m.provider);
      case 'session': return !!sessionRows.length;
      case 'feature': return !!summary.by_kind.length;
      default: return !!summary.providers.length;
    }
  }
  $effect(() => {
    if (activeWhere !== 'work') attrRows = [];
    if (activeWhere !== 'session') sessionRows = [];
  });

  /** Capture the shown period and filename before the person chooses a location.
   *  A null result means there is nothing to export. */
  export function exportShown(): { file: string; saved: Promise<boolean> } | null {
    const where = typeof admin === 'boolean' && !admin && usageUi.where === 'work' ? 'provider' : usageUi.where;
    switch (typeof historyOnly !== 'undefined' && historyOnly ? 'session' : where) {
      case 'provider':
        if (!summary.providers.length) return null;
        return { file: usage.exportName('usage-providers'), saved: usage.exportProvidersCsv() };
      case 'model': {
        const selectedProvider = selectedModelProvider();
        if (!matchingModels.length) return null;
        if (selectedProvider === 'all' && !needle) {
          return { file: usage.exportName('usage-models'), saved: usage.exportModelsCsv() };
        }
        const filtered = matchingModels.filter((m) => selectedProvider === 'all' || m.provider === selectedProvider);
        if (!filtered.length) return null;
        const slug = selectedProvider.replace(/[^a-z0-9_-]+/gi, '-').replace(/^-+|-+$/g, '') || 'provider';
        const file = usage.exportName(`usage-models-${slug}${needle ? '-filtered' : ''}`);
        const saved = exportCsv(
          filtered.map((m) => ({
            provider: m.provider,
            model: m.model,
            events: m.events,
            input_tokens: m.input_tokens,
            output_tokens: m.output_tokens,
            cache_read_tokens: m.cache_read_tokens,
            cache_write_tokens: m.cache_write_tokens,
            total_tokens: m.total_tokens,
            cost_usd: m.cost_usd,
            pricing_json: JSON.stringify(m.pricing ?? []),
            rate_cards_json: JSON.stringify(m.rate_cards ?? []),
          })),
          file,
        );
        return { file, saved };
      }
      case 'feature':
        if (!summary.by_kind.length) return null;
        return { file: usage.exportName('usage-features'), saved: usage.exportFeaturesCsv() };
      case 'session': {
        if (!sessionRows.length) return null;
        const parts = [filters.feature === 'all' ? '' : filters.feature, filters.provider,
          filters.coverage === 'all' ? '' : filters.coverage, filters.query || filters.account ? 'filtered' : ''];
        const suffix = parts.filter(Boolean).map(part => '-' + part.replace(/[^a-z0-9_-]+/gi, '-')).join('');
        const file = usage.exportName('usage-sessions' + suffix);
        return { file, saved: usage.exportSessionsCsv(sessionRows, file) };
      }
      case 'work': {
        if (!attrRows.length) return null;
        const file = usage.exportName(`attribution-${attrDim}`);
        const saved = exportCsv(attrRows.map((r) => ({ [DIM_LABELS[attrDim]]: r.key || 'Unassigned', cost_usd: r.cost_usd, price_bases: r.price_bases?.join(' | ') || 'unknown', tokens: r.tokens, sessions: r.sessions })), file);
        return { file, saved };
      }
    }
  }
</script>

<section bind:this={section} class="where" class:models={activeWhere === 'model'} aria-labelledby="usage-where-title" data-testid="usage-where">
  <div class="where-head">
    <h3 id="usage-where-title">{historyOnly ? 'Session history' : 'Where it went'}</h3>
    {#if !historyOnly}
    <div class="segmented switch" role="group" aria-label="Where it went by">
      {#each views as v (v.id)}
        <button aria-pressed={activeWhere === v.id} data-testid="usage-where-{v.id}" onclick={() => (usageUi.where = v.id)}>{v.label}</button>
      {/each}
    </div>
    {/if}
  </div>

  {#if activeWhere === 'provider'}
    {#each providerRows as r (r.key)}
      <CostRow label={r.label} tokens={r.item.total_tokens} cost={r.item.cost_usd} bases={r.item.price_bases} share={r.percent} title={breakdownTitle(r.item)} action={() => openHistory({ provider: r.item.provider })} sub="{usageUi.chartMetric === 'cost' ? (r.item.price_bases?.join(' + ') || 'unknown') + ' · ' : ''}{formatCount(r.item.events)} {pluralNoun(r.item.events, 'event', 'events')}" />
    {:else}
      <EmptyState variant="panel" icon="chart" title="No provider usage in this window" body="Providers appear here as agents run." headingLevel={4} />
    {/each}
    {#if unmeasuredTerminalNote(installed)}<p class="dim small note" data-testid="usage-unmeasured-note">{unmeasuredTerminalNote(installed)}</p>{/if}
  {:else if activeWhere === 'model'}
    <LazyMount lazy={ModelBreakdown} what="the models" variant="compact" props={{ models: matchingModels, dailyModels: matchingDaily, providers: modelProviders, days: summary.days,
      provider: activeModelProvider, query: modelQuery, onquery: (q: string) => (modelQuery = q), onprovider: (p: string) => (usageUi.modelProvider = p) }} />
  {:else if activeWhere === 'feature'}
    <p class="dim small">Select a feature to see its session history.</p>
    {#each featureRows as r (r.key)}
      <CostRow label={r.label} tokens={r.item.total_tokens} cost={r.item.cost_usd} bases={r.item.price_bases} share={r.percent} title={breakdownTitle(r.item)} action={() => openHistory({ feature: r.item.feature })}
        sub="{usageUi.chartMetric === 'cost' ? (r.item.price_bases?.join(' + ') || 'unknown') + ' · ' : ''}{formatCount(r.item.sessions)} {pluralNoun(r.item.sessions, 'session', 'sessions')}{['deleted','unmatched'].includes(r.item.feature) ? ' · No matching session record' : ''}" />
    {:else}
      <EmptyState variant="panel" icon="chart" title="No feature usage in this window" body="Usage by feature appears here as work runs." headingLevel={4} />
    {/each}
    {#if admin && usageUi.chartMetric === 'cost' && summary.providers.length > 0}
      <div class="note"><LazyMount lazy={CostForecastChip} what="cost forecast" quiet props={{ feature: 'agent', provider: summary.providers[0].provider, lead: `Next agent run on ${usageProviderLabel(summary.providers[0].provider)} ≈` }} /></div>
    {/if}
  {:else if activeWhere === 'session'}
    <LazyMount lazy={SessionsTable} what="the sessions" variant="compact" props={{ summary, filters,
      onfilter: (change: Partial<SessionFilters>) => { filters = { ...filters, ...change }; },
      onrows: (rows: UsageHistoryRow[], partial: boolean) => { sessionRows = rows; partialHistory = partial; },
    }} />
  {:else if admin}
    <LazyMount lazy={AttributionDrilldown} what="the work items" variant="compact" props={{ days: summary.days, onrows: (rows: AttributionRow[], dim: AttributionDim) => { attrRows = rows; attrDim = dim; } }} />
  {/if}
</section>

<style>
  /* Hold the viewport while the lazy model chart replaces the previous rows. */
  .where.models { min-block-size: min(440px, 60svh); }
  .where {
    container-type: inline-size;
    display: flex;
    flex-direction: column;
    min-inline-size: 0;
  }
  .where-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: var(--sp-4) var(--sp-5);
    margin-block-end: var(--sp-4);
  }
  h3 {
    margin: 0;
    font-size: var(--fs-l);
    font-weight: 600;
  }
  .switch {
    block-size: auto;
    max-inline-size: 100%;
    flex-wrap: wrap;
  }
  .dim {
    color: var(--text-dim);
  }
  .small {
    margin: 0;
    font-size: var(--fs-s);
    line-height: 1.5;
  }
  .note {
    margin-block-start: var(--sp-4);
  }
  @media (pointer: coarse) {
    .switch > button {
      min-block-size: 44px;
    }
  }
</style>
