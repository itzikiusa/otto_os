<script lang="ts">
  // "Where it went": ONE table with a switch — Provider · Model · Feature ·
  // Session · Work item — biggest first, for the window or for the day picked
  // in the chart. Each view renders (and fetches) only while it is open: the
  // next-run forecast under Feature and the work-item attribution are requests
  // of their own, never made on page open. `exportShown()` saves exactly this
  // view as CSV; its button sits on the table.
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import type { DailyUsage } from '../../lib/api/usage.svelte';
  import DayStrip from './DayStrip.svelte';
  import { focusSection } from './scrollFocus';
  import { tick } from 'svelte';
  import { usage, type UsageSummary, type UsageHistoryRow } from '../../lib/api/usage.svelte';
  import { formatCount } from '../../lib/metric-format';
  import { pluralNoun } from '../../lib/plural';
  import { auth } from '../../lib/stores/auth.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import CostRow from './CostRow.svelte';
  import QuietSelect from './QuietSelect.svelte';
  import { usageProviderLabel } from './providerCoverage';
  import { featureLabel } from './featureLabel';
  import { breakdownTitle, shortDay } from './tokenParts';
  import { DIM_LABELS, type AttributionDim, type AttributionRow } from './types';
  import { costRows } from './usageOutlook';
  import { usageUi, defaultSessionFilters, type SessionFilters, type WhereView } from './usageUiState.svelte';

  let { summary, day = '', calendar = [], windowDays, colors, dayPending = false, dayError = '', onretryday }: {
    /** What the table shows: the window's summary, or the picked day's. */
    summary: UsageSummary;
    day?: string; calendar?: DailyUsage[]; windowDays: number; colors: Map<string, string>;
    /** The day's features and sessions are still being read, or failed. */
    dayPending?: boolean; dayError?: string; onretryday?: () => void;
  } = $props();

  // Views other than Provider and Feature load on first open (first paint).
  const ModelBreakdown = lazyComponent(() => import('./ModelBreakdown.svelte'));
  const SessionsTable = lazyComponent(() => import('./SessionsTable.svelte'));
  const AttributionDrilldown = lazyComponent(() => import('./AttributionDrilldown.svelte'));
  const CostForecastChip = lazyComponent(() => import('./CostForecastChip.svelte'));

  /** Rows that are not providers: one quiet colour, never a provider's. */
  const ROW_COLOR = 'var(--accent-solid)';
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

  const providerRows = $derived(costRows(summary.providers, (p) => p.provider, (p) => usageProviderLabel(p.provider), (p) => usageUi.amount(p)));
  const featureRows = $derived(costRows(summary.by_kind, (f) => f.feature, (f) => featureLabel(f.feature), (f) => usageUi.amount(f)));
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

  /** A file name says the day it covers instead of the window's length. */
  function exportName(group: string): string {
    return day ? usage.exportName(group, 'csv', day) : usage.exportName(group);
  }
  /** The export button: name exactly what the file will hold. */
  const exportTitle = $derived(`Export this table (${[exportLabel(), day ? shortDay(day) : `last ${windowDays} days`].join(', ')}) as CSV`);
  async function exportTable(): Promise<void> {
    const result = exportShown();
    if (!result) toasts.info('Nothing to export in this view yet');
    else if (await result.saved) toasts.success(`Exported ${day ? shortDay(day) : `${windowDays}d`} as CSV`, result.file);
  }

  /** Capture the shown period and filename before the person chooses a location.
   *  A null result means there is nothing to export. */
  export function exportShown(): { file: string; saved: Promise<boolean> } | null {
    const where = typeof admin === 'boolean' && !admin && usageUi.where === 'work' ? 'provider' : usageUi.where;
    switch (typeof historyOnly !== 'undefined' && historyOnly ? 'session' : where) {
      case 'provider':
        if (!summary.providers.length) return null;
        return { file: exportName('usage-providers'), saved: usage.exportProvidersCsv(summary, exportName('usage-providers')) };
      case 'model': {
        const selectedProvider = selectedModelProvider();
        if (!matchingModels.length) return null;
        if (selectedProvider === 'all' && !needle) {
          return { file: exportName('usage-models'), saved: usage.exportModelsCsv(summary, exportName('usage-models')) };
        }
        const filtered = matchingModels.filter((m) => selectedProvider === 'all' || m.provider === selectedProvider);
        if (!filtered.length) return null;
        const slug = selectedProvider.replace(/[^a-z0-9_-]+/gi, '-').replace(/^-+|-+$/g, '') || 'provider';
        const file = exportName(`usage-models-${slug}${needle ? '-filtered' : ''}`);
        const saved = usage.exportRows(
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
          })),
          file,
        );
        return { file, saved };
      }
      case 'feature':
        if (!summary.by_kind.length) return null;
        return { file: exportName('usage-features'), saved: usage.exportFeaturesCsv(summary, exportName('usage-features')) };
      case 'session': {
        if (!sessionRows.length) return null;
        const parts = [filters.feature === 'all' ? '' : filters.feature, filters.provider,
          filters.coverage === 'all' ? '' : filters.coverage, filters.query || filters.account ? 'filtered' : ''];
        const suffix = parts.filter(Boolean).map(part => '-' + part.replace(/[^a-z0-9_-]+/gi, '-')).join('');
        const file = exportName('usage-sessions' + suffix);
        return { file, saved: usage.exportSessionsCsv(sessionRows, file) };
      }
      case 'work': {
        if (!attrRows.length) return null;
        const file = exportName(`attribution-${attrDim}`);
        const saved = usage.exportRows(attrRows.map((r) => ({ [DIM_LABELS[attrDim]]: r.key, cost_usd: r.cost_usd, tokens: r.tokens, sessions: r.sessions })), file);
        return { file, saved };
      }
    }
  }
</script>

<section bind:this={section} class="where" class:models={activeWhere === 'model'} aria-labelledby="usage-where-title" data-testid="usage-where">
  <div class="where-head">
    <h2 id="usage-where-title">{historyOnly ? 'Session history' : day ? `Where it went on ${shortDay(day)}` : 'Where it went'}</h2>
    {#if calendar.length > 1 && !historyOnly}
      <QuietSelect label="Chart day" title="The days this table covers" value={day} onchange={(select) => (usageUi.selectedDailyKey = select.value)}>
        <option value="">All {windowDays} days</option>
        {#each [...calendar].reverse() as d (d.day)}<option value={d.day}>{d.day}</option>{/each}
      </QuietSelect>
    {/if}
    <div class="tools">
      {#if !historyOnly}
        <div class="segmented switch" role="group" aria-label="Where it went by">
          {#each views as v (v.id)}
            <button aria-pressed={activeWhere === v.id} data-testid="usage-where-{v.id}" onclick={() => (usageUi.where = v.id)}>{v.label}</button>
          {/each}
        </div>
      {/if}
      <button class="icon-btn" disabled={!exportReady() || (activeWhere === 'work' && usage.loading)} title={exportTitle} aria-label="Export this table" data-testid="usage-export" onclick={() => void exportTable()}><Icon name="download" size={14} /></button>
    </div>
  </div>
  {#if day}<DayStrip {calendar} days={windowDays} />{/if}

  {#if activeWhere === 'provider'}
    {#each providerRows as r (r.key)}
      <CostRow label={r.label} item={r.item} share={r.percent} color={colors.get(r.key)} title={breakdownTitle(r.item)} action={() => openHistory({ provider: r.item.provider })}
        hint={r.item.events ? `${formatCount(r.item.events)} ${pluralNoun(r.item.events, 'event', 'events')}` : ''} />
    {:else}
      <EmptyState variant="panel" icon="chart" title={day ? 'No provider usage on this day' : 'No provider usage in this window'} body="Providers appear here as agents run." headingLevel={3} />
    {/each}
  {:else if activeWhere === 'model'}
    <LazyMount lazy={ModelBreakdown} what="the models" variant="compact" props={{ models: matchingModels, dailyModels: day ? [] : matchingDaily, providers: modelProviders, days: summary.days, colors,
      provider: activeModelProvider, query: modelQuery, onquery: (q: string) => (modelQuery = q), onprovider: (p: string) => (usageUi.modelProvider = p) }} />
  {:else if day && dayPending && activeWhere !== 'work'}
    <LoadState what={`usage on ${shortDay(day)}`} variant="compact" empty loading={!dayError} error={dayError} onretry={onretryday} />
  {:else if activeWhere === 'feature'}
    {#each featureRows as r (r.key)}
      <CostRow label={r.label} item={r.item} share={r.percent} color={ROW_COLOR} title={breakdownTitle(r.item)} action={() => openHistory({ feature: r.item.feature })}
        sub={['deleted', 'unmatched'].includes(r.item.feature) ? 'No matching session record' : ''}
        hint="{formatCount(r.item.sessions)} {pluralNoun(r.item.sessions, 'session', 'sessions')}" />
    {:else}
      <EmptyState variant="panel" icon="chart" title={day ? 'No feature usage on this day' : 'No feature usage in this window'} body="Usage by feature appears here as work runs." headingLevel={3} />
    {/each}
    {#if admin && usageUi.chartMetric === 'cost' && summary.providers.length > 0}
      <div class="where-note"><LazyMount lazy={CostForecastChip} what="cost forecast" quiet props={{ feature: 'agent', provider: summary.providers[0].provider, lead: `Next agent run on ${usageProviderLabel(summary.providers[0].provider)} ≈` }} /></div>
    {/if}
  {:else if activeWhere === 'session'}
    <LazyMount lazy={SessionsTable} what="the sessions" variant="compact" props={{ summary, day, filters,
      onfilter: (change: Partial<SessionFilters>) => { filters = { ...filters, ...change }; },
      onrows: (rows: UsageHistoryRow[], partial: boolean) => { sessionRows = rows; partialHistory = partial; },
    }} />
  {:else if admin}
    {#if !usageUi.cacheReads && usageUi.chartMetric === 'tokens'}<p class="where-note">Work item totals include cache reads: they are not recorded separately there.</p>{/if}
    <LazyMount lazy={AttributionDrilldown} what="the work items" variant="compact" props={{ days: windowDays, day, onrows: (rows: AttributionRow[], dim: AttributionDim) => { attrRows = rows; attrDim = dim; } }} />
  {/if}
</section>

<style>
  /* Hold the viewport while the lazy model view replaces the previous rows. */
  .where.models { min-block-size: min(440px, 60svh); }
  .where {
    container-type: inline-size;
    display: flex;
    flex-direction: column;
    min-inline-size: 0;
    font-variant-numeric: tabular-nums;
  }
  .where-head {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--sp-3) var(--sp-4);
    margin-block-end: var(--sp-3);
  }
  h2 {
    margin: 0;
    font-size: var(--fs-l);
    font-weight: 600;
  }
  .tools { display: flex; align-items: center; gap: var(--sp-3); margin-inline-start: auto; min-inline-size: 0; }
  .switch {
    block-size: auto;
    max-inline-size: 100%;
    flex-wrap: wrap;
  }
  .where-note {
    margin: var(--sp-3) 0 0;
    font-size: var(--fs-s);
    line-height: 1.5;
    color: var(--text-dim);
  }
  @media (pointer: coarse) {
    .switch > button {
      min-block-size: 44px;
    }
    .tools > :global(.icon-btn) { min-block-size: 44px; min-inline-size: 44px; }
  }
</style>
