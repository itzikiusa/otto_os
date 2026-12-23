<script lang="ts">
  // Search the window's top sessions by title, date, workspace, model or
  // feature. Fetch the broader history only on demand, scoped to the summary.
  import { announceShown } from '../../lib/announce.svelte';
  import { untrack } from 'svelte';
  import { HISTORY_PAGE, readSessionHistory, type SessionHistory } from './sessionHistory';
  import { api } from '../../lib/api/client';
  import type { UsageReport, UsageSummary, UsageHistoryRow as SessionUsage } from '../../lib/api/usage.svelte';
  import { usage } from '../../lib/api/usage.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { getCollator } from '../../lib/intlCache';
  import LoadState from '../../lib/components/LoadState.svelte';
  import VirtualList from '../../lib/components/VirtualList.svelte';
  import { formatCount, formatUsd } from '../../lib/metric-format';
  import { openAgentSession } from '../../lib/openAgentSession';
  import { featureLabel } from './featureLabel';
  import { activityTime, breakdownTitle, fmtLastActive } from './tokenParts';
  import { defaultSessionFilters, usageUi, type SessionFilters } from './usageUiState.svelte';
  import { usageProviderLabel } from './providerCoverage';

  let { summary, day = '', filters, onfilter, onrows }: {
    summary: UsageSummary;
    /** The one day `summary` covers, '' for a window. */
    day?: string; filters: SessionFilters;
    onfilter: (change: Partial<SessionFilters>) => void;
    onrows: (rows: SessionUsage[], partial: boolean) => void;
  } = $props();

  const kind = (s: SessionUsage) => s.kind || (s.workspace_id === 'external' ? 'external' : 'deleted');
  const provider = (s: SessionUsage) => usageProviderLabel(s.provider_slug || s.provider);
  const account = (s: SessionUsage) => s.account_label ? provider(s) + ' · ' + s.account_label : '';
  const name = (s: SessionUsage) => s.title || `Session ${s.session_id.slice(-10)}`;
  const span = (s: SessionUsage) => s.first_active && s.first_active !== s.last_active
    ? fmtLastActive(s.first_active) + ' – ' + fmtLastActive(s.last_active) : fmtLastActive(s.last_active);
  const search = (s: SessionUsage) => [name(s), s.session_id, featureLabel(kind(s)), s.workspace_name,
    s.provider, provider(s), s.account_label, s.model, s.first_active, s.last_active, span(s)].join(' ');
  let searchInput: HTMLInputElement;
  let width = $state(0);
  const wide = $derived(width >= 600);
  let order = $state<'recent' | 'metric'>('recent');
  const estimate = $derived(usageUi.chartMetric === 'cost');
  let full = $state(false);
  let history = $state.raw<SessionHistory | null>(null);
  let pageRequest = $state.raw<{ revision: number; offset: number } | null>(null);
  let error = $state('');
  let loading = $state(false);
  let retry = $state(0);
  const unmetered = $derived(summary.unmetered_session_count ?? 0);
  const measured = $derived(summary.session_count);
  const more = $derived(summary.session_count > summary.sessions.length);
  const filtered = $derived(filters.feature !== 'all' || !!(filters.query.trim() || filters.account || filters.provider));
  const needHistory = $derived(unmetered > 0 || (more && (full || filtered || order === 'metric')));
  const historyPath = $derived(`/usage/report?days=${summary.days}&otto_only=${usage.summaryOttoOnly}&sessions_limit=${HISTORY_PAGE}`
    + (day ? `&day=${day}` : '') + (unmetered ? '&include=unmetered_sessions' : ''));
  // Retain the open list during a background refresh of this same window.
  // A different window must never inherit its rows, count or CSV.
  const expanded = $derived(needHistory && history?.path === historyPath ? history : null);
  const sessions = $derived<SessionUsage[]>(expanded?.rows ?? summary.sessions);
  const total = $derived(Math.max(sessions.length, summary.session_count + (expanded?.unmetered ?? unmetered)));
  const partial = $derived(sessions.length < total);
  const features = $derived([...new Set([...summary.by_kind.map(f => f.feature), ...sessions.map(kind)])].sort());
  const providers = $derived([...new Set([...summary.providers.map(p => p.provider),
    ...sessions.flatMap(s => s.provider_slug ? [s.provider, s.provider_slug] : [s.provider])])].sort());
  const matchesProvider = (s: SessionUsage) => !filters.provider || s.provider === filters.provider || s.provider_slug === filters.provider;
  const hasAccounts = $derived(sessions.some(s => s.account_label));
  const accounts = $derived([...new Set(sessions.filter(matchesProvider).map(account).filter(Boolean))].sort());
  // Re-index only when the data changes. A keystroke should never re-sort
  // thousands of sessions or reformat every date and account label.
  const indexed = $derived(sessions.map(s => ({
    s, time: activityTime(s.last_active), text: search(s).toLocaleLowerCase(),
  })));
  const sorted = $derived.by(() => {
    const byMetric = order === 'metric';
    const col = getCollator();
    const amount = (s: SessionUsage) => s.unmetered ? -1 : usageUi.amount(s);
    return [...indexed].sort((a, b) =>
      (byMetric ? amount(b.s) - amount(a.s) : 0) || col.compare(b.time, a.time));
  });
  const rows = $derived.by(() => {
    const terms = filters.query.trim().toLocaleLowerCase().split(/\s+/);
    const filter = filters.feature;
    return sorted.filter(({ s, text }) => (filter === 'all' || filter === kind(s) || (filter === 'unmatched' && kind(s) === 'deleted'))
      && matchesProvider(s) && (!filters.account || filters.account === account(s))
      && (filters.coverage === 'all' || !!s.unmetered === (filters.coverage === 'unmetered'))
      && terms.every(term => text.includes(term))).map(entry => entry.s);
  });

  function clearFilters(): void {
    onfilter(defaultSessionFilters());
    searchInput.focus({ preventScroll: true });
  }

  function loadMore(): void {
    if (expanded) pageRequest = { revision: usage.summaryRevision, offset: expanded.offset };
    else full = true;
  }

  $effect(() => onrows(loading || error ? [] : rows, partial));
  $effect(() => {
    retry;
    const revision = usage.summaryRevision;
    error = '';
    loading = needHistory;
    if (!needHistory) {
      history = null;
      return;
    }
    // Clearing a filter should keep the rest of the history we just fetched.
    full = true;
    const controller = new AbortController();
    const { signal } = controller;
    const previous = untrack(() => expanded);
    const append = pageRequest?.revision === revision && previous?.offset === pageRequest.offset;
    void readSessionHistory(historyPath, measured, unmetered, previous, append, async url => {
      const report = await api.get<UsageReport>(url, signal, { noDedupe: true });
      signal.throwIfAborted();
      return report;
    }).then(result => {
      if (!signal.aborted) history = result;
    }).catch(e => {
      if (!signal.aborted) error = loadErrorText(e);
    }).finally(() => {
      if (!signal.aborted) loading = false;
    });
    return () => controller.abort();
  });
</script>

<div class="filters" bind:clientWidth={width}>
  <select class="input" aria-label="Session feature" value={filters.feature} onchange={e => onfilter({ feature: e.currentTarget.value })}>
    <option value="all">All features</option>
    {#each features as feature (feature)}
      <option value={feature}>{featureLabel(feature)}</option>
    {/each}
    {#if filters.feature !== 'all' && !features.includes(filters.feature)}
      <option value={filters.feature}>{featureLabel(filters.feature)}</option>
    {/if}
  </select>
  <select class="input" aria-label="Session provider" value={filters.provider} onchange={e => onfilter({ provider: e.currentTarget.value, account: '' })}>
    <option value="">All providers</option>
    {#each providers as id (id)}
      <option value={id}>{usageProviderLabel(id)}</option>
    {/each}
    {#if filters.provider && !providers.includes(filters.provider)}
      <option value={filters.provider}>{usageProviderLabel(filters.provider)}</option>
    {/if}
  </select>
  {#if hasAccounts || filters.account}
    <select class="input" aria-label="Session account" disabled={!accounts.length && !filters.account} value={filters.account} onchange={e => onfilter({ account: e.currentTarget.value })}>
      <option value="">All accounts</option>
      {#each accounts as login (login)}<option>{login}</option>{/each}
      {#if filters.account && !accounts.includes(filters.account)}<option>{filters.account}</option>{/if}
    </select>
  {/if}
  {#if unmetered || filters.coverage !== 'all'}
    <select class="input" aria-label="Token reporting" value={filters.coverage} onchange={e => onfilter({ coverage: e.currentTarget.value as SessionFilters['coverage'] })}>
      <option value="all">All sessions</option>
      <option value="measured">Measured</option>
      <option value="unmetered">No token data</option>
    </select>
  {/if}
  <input bind:this={searchInput} class="input" type="search" dir="auto" placeholder="Search sessions or dates" aria-label="Search sessions or dates" value={filters.query} oninput={e => onfilter({ query: e.currentTarget.value })} />
  <select class="input sort" aria-label="Sort sessions" bind:value={order}>
    <option value="recent">Last active</option>
    <option value="metric">{estimate ? 'Highest cost' : 'Most tokens'}</option>
  </select>
</div>
<div class="status">
  <span role="status">
    {#if loading && !expanded}Loading history…
    {:else}{rows.length} of {total} sessions{loading ? ' · Updating…' : ''}{/if}
  </span>
  {#if filtered || filters.coverage !== 'all'}
    <button class="btn small" onclick={clearFilters}>Clear filters</button>
  {/if}
  {#if partial && !expanded?.stalled && !error}
    <button class="btn small" disabled={loading} onclick={loadMore}>{expanded ? 'Load more history' : 'Show more history'}</button>
  {/if}
</div>
{#if partial && (!loading || expanded)}
  <p class="note">Filters and CSV cover the {sessions.length} loaded sessions. Otto loads the highest-token sessions first.{#if unmetered}{' '}Other sessions are ranked by last activity.{/if}</p>
  {#if expanded?.stalled}
    {@const stalledMessage = 'No additional sessions returned. Refresh Usage to check for more history.'}
    <p class="note" use:announceShown={stalledMessage}>{stalledMessage}</p>
  {/if}
{/if}
{#if unmetered}
  <p class="note">Sessions without token data don’t contribute to charts or estimates.</p>
{/if}
<LoadState what="session history" variant="compact" {loading} {error} empty={!rows.length || (needHistory && !expanded)} onretry={() => retry++}>
  {#snippet emptyView()}
    <p class="note">No matching sessions in the loaded history.{partial ? ' Load more history to search older entries.' : ''}</p>
  {/snippet}
  {#key [order, order === 'metric' && estimate, usageUi.cacheReads, filters.feature, filters.provider, filters.account, filters.coverage, filters.query].join('\0')}
  <VirtualList items={rows} estimateHeight={wide ? 72 : 96} class="sess-vlist" findText={search}>
    {#snippet row(s)}
      {@const open = !s.historical && !!(s.kind || s.title) && !['external', 'unmatched', 'deleted'].includes(kind(s))}
      <div class="sess-row" class:wide title={search(s)}>
        <div class="l1">
          {#if open}
            <button class="sess-name sess-open ellip" onclick={() => void openAgentSession(s.session_id)} aria-label="Open session {name(s)}">{name(s)}</button>
          {:else}
            <span class="sess-name ellip">{name(s)}</span>
          {/if}
          {#if s.unmetered}
            <span class="meta">No token data</span>
          {:else}
            <span class="value" title={breakdownTitle(s)}>
              {estimate ? '≈ ' + formatUsd(s.cost_usd) : formatCount(usageUi.amount(s)) + ' tokens'}
            </span>
          {/if}
        </div>
        <div class="meta ellip">
          {featureLabel(kind(s))}{s.historical ? ' · History' : ''} · <bdi>{provider(s)}</bdi>{#if s.account_label}{' · '}<bdi>{s.account_label}</bdi>{/if}
        </div>
        {#if s.workspace_name || s.model}
          <div class="meta ellip">{[s.workspace_name, s.model].filter(Boolean).join(' · ')}</div>
        {/if}
        <div class="meta time">{span(s)}{#if estimate && s.fallback_priced && !s.unmetered}{' '}· <span class="fallback">Fallback rate</span>{/if}</div>
      </div>
    {/snippet}
  </VirtualList>
  {/key}
</LoadState>

<style>
  .filters, .status, .l1 { display: flex; align-items: center; gap: var(--sp-3); min-inline-size: 0; }
  .filters, .status { flex-wrap: wrap; margin-block-end: var(--sp-3); }
  .filters > * { flex: 1 1 116px; min-inline-size: 0; max-inline-size: 100%; }
  .filters .sort { flex: 0 1 180px; }
  .filters input { flex: 2 1 200px; }
  .status { justify-content: space-between; }
  .meta, .note, .status { font-size: var(--fs-s); color: var(--text-dim); overflow-wrap: anywhere; }
  .fallback { color: var(--warning); }
  .note { margin: 0 0 var(--sp-3); }
  :global(.sess-vlist) { max-block-size: min(520px, 62dvh); }
  .sess-row {
    position: relative;
    display: flex;
    flex-direction: column;
    justify-content: center;
    gap: var(--sp-2);
    min-block-size: 96px;
    line-height: 1.3;
    padding: var(--sp-3);
    border-block-end: 1px solid var(--separator);
    min-inline-size: 0;
  }
  .sess-row.wide {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto;
    align-content: center;
    min-block-size: 72px;
    column-gap: var(--sp-5);
  }
  .wide .l1, .wide .meta.ellip { grid-column: 1; }
  .wide .l1 { display: contents; }
  .wide .l1 > :last-child { text-align: end; }
  .wide .time { grid-column: 2; grid-row: 2; text-align: end; }
  .sess-row:has(.sess-open):hover { background: var(--hover); }
  .sess-name { flex: 1; font-size: var(--fs-m); text-align: start; font-weight: 500; }
  .sess-open { border: 0; background: transparent; padding: 0; cursor: pointer; color: var(--accent-text); }
  .sess-open::after { content: ''; position: absolute; inset: 0; }
  .value { flex: none; font-variant-numeric: tabular-nums; font-weight: 600; }
  .ellip { display: block; min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  @media (pointer: coarse) {
    .filters > *, .status button { min-block-size: 44px; }
  }
</style>
