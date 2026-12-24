<script module lang="ts">
  import { getDateTimeFormat, getNumberFormat } from '../../lib/intlCache';
  const HIST_INT_FMT = getNumberFormat();
  const histDtFmt = getDateTimeFormat(undefined, {
    year: 'numeric',
    month: 'numeric',
    day: 'numeric',
    hour: 'numeric',
    minute: '2-digit',
    second: '2-digit',
  });
  function fmtExecTs(iso: string): string {
    const d = new Date(iso);
    return Number.isNaN(d.getTime()) ? iso : histDtFmt.format(d);
  }
</script>

<script lang="ts">
  // Everything sent, from every workspace, newest first: method + path, host,
  // status and when. Opening a row loads its request into a tab (it is NOT
  // re-sent; masked credentials are never sent back — see loadHistoryIntoDraft).
  import { onDestroy, type Snippet } from 'svelte';
  import { apiPageState as pageState } from './apiPageState.svelte';
  import { pageLiveQuery } from '../../lib/pagePoll.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { toastError } from '../../lib/toastError';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import AgentChip from '../../lib/components/AgentChip.svelte';
  import VirtualList from '../../lib/components/VirtualList.svelte';
  import MethodTag, { methodWord } from './MethodTag.svelte';
  import StatusChip from './StatusChip.svelte';
  import RetentionDialog from './RetentionDialog.svelte';
  import { apiClient } from '../../lib/stores/apiClient.svelte';
  /** The API client's home workspace: stable across workspace switches. */
  const homeWs = $derived(apiClient.wsId());
  import { api } from '../../lib/api/client';
  import { confirmer } from '../../lib/confirm.svelte';
  import { rel } from '../../lib/stores/now.svelte';
  import type { MenuItem } from '../../lib/contextmenu.svelte';
  import { splitUrl } from '../../lib/api/apiVars';
  import type { ApiHistorySummary } from '../../lib/api/types';
  import { RETENTION_PRESETS, formatBytes, suggestRetention, type RetentionPreset } from './storageGauge';
  import { toasts } from '../../lib/toast.svelte';

  interface Props {
    /** The pane's views (Requests | Automations | History), its header; without them (a phone) the header names the page. */
    views?: Snippet;
    onopen?: () => void;
  }
  let { views, onopen }: Props = $props();

  const canEdit = $derived(apiClient.home.canEdit);
  let retentionOpen = $state(false);

  // Search: every whitespace-separated token must match method/url/status —
  // the url covers domain, path and query string, so "api.foo 404 get" works.
  const search = $derived(pageState.historySearch);
  let searchInput: HTMLInputElement;
  function resetFilters(): void {
    pageState.historySearch = '';
    pageState.historyOutcome = 'all';
    apiClient.historyAgentOnly = false;
    searchInput.focus();
  }
  const tokens = $derived(search.trim().toLowerCase().split(/\s+/).filter(Boolean));
  // The list holds only the newest HISTORY_PAGE summaries. Once it is full, a
  // search also asks the daemon (debounced, aborted on the next keystroke) so
  // older entries are findable; results merge with the local rows and go
  // through the same all-tokens filter below.
  const HISTORY_PAGE = 100;
  const HISTORY_MAX_BROWSE = 500;
  let olderRows = $state.raw<ApiHistorySummary[] | null>(null);
  let olderLimit = $state(HISTORY_PAGE);
  let olderLoading = $state(false);
  let olderError = $state<string | null>(null);
  let olderExhausted = $state(false);
  let olderGen = 0;

  $effect(() => {
    void homeWs;
    olderGen++;
    olderRows = null;
    olderLimit = HISTORY_PAGE;
    olderLoading = false;
    olderError = null;
    olderExhausted = false;
  });

  async function loadOlderHistory(): Promise<void> {
    const wid = homeWs;
    if (!wid || olderLoading || olderExhausted) return;
    const nextLimit = Math.min(HISTORY_MAX_BROWSE, olderLimit + 150);
    const gen = ++olderGen;
    olderLoading = true;
    olderError = null;
    try {
      const rows = await api.get<ApiHistorySummary[]>(
        `/workspaces/${wid}/api-client/history/summaries?limit=${nextLimit}`,
      );
      if (gen !== olderGen || homeWs !== wid) return;
      olderRows = rows;
      olderLimit = nextLimit;
      if (rows.length < nextLimit || nextLimit >= HISTORY_MAX_BROWSE) olderExhausted = true;
    } catch (e) {
      if (gen !== olderGen || homeWs !== wid) return;
      olderError = loadErrorText(e);
    } finally {
      if (gen === olderGen) olderLoading = false;
    }
  }

  let serverRows = $state.raw<ApiHistorySummary[] | null>(null);
  let serverSearchLoading = $state(false);
  let serverSearchError = $state<string | null>(null);
  let serverSearchTick = $state(0);
  $effect(() => {
    void serverSearchTick;
    const t = tokens;
    const full = apiClient.history.length >= HISTORY_PAGE;
    serverRows = null;
    serverSearchLoading = false;
    serverSearchError = null;
    if (!t.length || !full) return;
    // The daemon matches ONE literal against method/URL (or an exact status):
    // send the most selective token; the rest narrow client-side.
    const text = t.filter((x) => !/^\d{3}$/.test(x)).sort((a, b) => b.length - a.length)[0];
    const params = text ? { q: text } : { status: Number(t[0]) };
    const ctl = new AbortController();
    const timer = setTimeout(() => {
      serverSearchLoading = true;
      apiClient.searchHistory(params, ctl.signal).then(
        (rows) => {
          if (ctl.signal.aborted) return;
          serverRows = rows;
          serverSearchLoading = false;
          serverSearchError = null;
        },
        (e: unknown) => {
          if (ctl.signal.aborted) return;
          serverSearchLoading = false;
          serverSearchError = loadErrorText(e);
        },
      );
    }, 200);
    return () => { clearTimeout(timer); ctl.abort(); };
  });
  const searchPool = $derived.by(() => {
    const extraSource = tokens.length > 0 ? serverRows : olderRows;
    if (!extraSource) return apiClient.history;
    const seen = new Set(apiClient.history.map((h) => h.id));
    const extra = extraSource.filter((h) => !seen.has(h.id));
    if (!extra.length) return apiClient.history;
    return [...apiClient.history, ...extra].sort((a, b) =>
      a.executed_at === b.executed_at ? (a.id < b.id ? 1 : -1) : a.executed_at < b.executed_at ? 1 : -1,
    );
  });
  const canLoadOlder = $derived(
    !tokens.length && !olderExhausted && apiClient.history.length >= HISTORY_PAGE,
  );
  // Precompute lowercase haystacks once per pool update instead of per keystroke × row.
  const haystacks = $derived(
    searchPool.map((h) => `${h.method} ${h.url} ${h.status ?? ''}`.toLowerCase()),
  );
  const filtered = $derived.by(() => {
    const pool = searchPool;
    const hays = haystacks;
    const toks = tokens;
    const agentOnly = apiClient.historyAgentOnly;
    const outcome = pageState.historyOutcome;
    if (!agentOnly && outcome === 'all' && toks.length === 0) return pool;
    const out: ApiHistorySummary[] = [];
    for (let i = 0; i < pool.length; i++) {
      const h = pool[i];
      if (outcome === 'failed' && h.status && h.status < 400) continue;
      if (outcome === 'succeeded' && (!h.status || h.status < 200 || h.status >= 300)) continue;
      if (agentOnly && apiClient.historySource(h)?.kind !== 'agent') continue;
      if (toks.length > 0) {
        const s = hays[i];
        let ok = true;
        for (const t of toks) if (!s.includes(t)) { ok = false; break; }
        if (!ok) continue;
      }
      out.push(h);
    }
    return out;
  });

  function open(h: ApiHistorySummary): void {
    void apiClient.selectHistory(h.id);
    onopen?.();
  }

  async function clear(): Promise<void> {
    if (!(await confirmer.ask(
      'Delete all request history you can edit, including the stored responses? Saved requests are not affected.',
      { title: 'Clear history', confirmLabel: 'Clear history' },
    ))) return;
    await apiClient.clearHistory();
  }

  const retention = $derived(apiClient.historyRetention);
  const retentionText = $derived(
    retention.rows || retention.days
      ? `Keeping ${retention.rows ? `the newest ${retention.rows}` : 'all'}${retention.days ? ` for up to ${retention.days} days` : ''}`
      : 'Keeping every request',
  );

  // Storage gauge (perf2 N2): how big history + runs are, and — past a size
  // with no limit set — an inline offer of retention presets. Opt-in only:
  // nothing is deleted until someone picks a preset and confirms.
  $effect(() => {
    if (homeWs) void apiClient.loadStorage();
  });
  // Sends from any window or agent grow it: read again while the list shows. The
  // daemon sums the tables and keeps the answer for 10 s after the first send of
  // a burst, so an earlier read would only repeat the old figure.
  const gaugeLive = pageLiveQuery({
    run: () => apiClient.refreshStorage(),
    on: ['api_history_appended'],
    fallbackMs: 60_000,
    debounceMs: 11_000,
    maxWaitMs: 15_000,
    immediate: false,
  }, usePageActive());
  onDestroy(() => gaugeLive.stop());
  const gauge = $derived(apiClient.storage);
  const dismissKey = $derived(`otto_api_storage_banner_dismissed:${homeWs ?? ''}`);
  let dismissed = $state(false);
  $effect(() => {
    try { dismissed = localStorage.getItem(dismissKey) === '1'; } catch { dismissed = false; }
  });
  const showBanner = $derived(
    !dismissed && suggestRetention(gauge, { rows: retention.rows, days: retention.days, runsKeep: apiClient.runsKeep }),
  );
  function dismissBanner(): void {
    dismissed = true;
    try { localStorage.setItem(dismissKey, '1'); } catch { /* this session only */ }
  }
  let applying = $state(false);
  async function applyPreset(p: RetentionPreset): Promise<void> {
    if (!canEdit || applying) return;
    const what = [
      p.rows ? `keeps the newest ${HIST_INT_FMT.format(p.rows)} requests` : '',
      p.days ? `deletes requests older than ${p.days} days` : '',
      p.runsKeep ? `keeps the newest ${p.runsKeep} runs of each automation` : '',
    ].filter(Boolean).join(', ');
    if (!(await confirmer.ask(
      `History ${what}. Older entries, with their stored responses, are deleted now and after every request — for everyone who shares them. Saved requests are not affected.`,
      { title: `Retention: ${p.label}`, confirmLabel: 'Apply retention' },
    ))) return;
    applying = true;
    try {
      await apiClient.setHistoryRetention(p.rows, p.days);
      if (p.runsKeep !== null && !apiClient.runsKeep) await apiClient.setRunsKeep(p.runsKeep);
      if (await apiClient.applyRetention()) toasts.success('Retention applied', p.label);
    } catch (e) {
      toastError('Couldn’t save retention', e);
    } finally {
      applying = false;
    }
  }

  function menu(): MenuItem[] {
    return [
      { label: 'Retention…', icon: 'clock', action: () => (retentionOpen = true), disabled: !canEdit },
      { label: 'Clear history…', icon: 'trash', danger: true, disabled: !canEdit || apiClient.history.length === 0, action: () => void clear() },
    ];
  }

  /** ⌘F text of a history row — its cells in DOM order (see the VirtualList). */
  function histFindText(h: ApiHistorySummary): string {
    const u = splitUrl(h.url);
    const agent = apiClient.historySource(h)?.kind === 'agent' ? 'Agent' : '';
    return [methodWord(h.method), u.path, u.host || '—', agent, h.status ?? 'No response', rel(h.executed_at)].join('\n');
  }
</script>

{#snippet searchField()}
  <div class="input-group">
    <Icon name="search" size={12} />
    <input dir="auto" placeholder="Filter by URL, method or status…" bind:value={pageState.historySearch} aria-label="Search request history"
      bind:this={searchInput} onkeydown={e => {
        if (e.isComposing || e.ctrlKey || e.metaKey || e.altKey) return;
        if (e.key === 'Escape' && (search || pageState.historyOutcome !== 'all' || apiClient.historyAgentOnly)) {
          e.preventDefault(); e.stopPropagation(); resetFilters();
        } else if (e.key === 'Enter' && !e.repeat && filtered[0]) {
          e.preventDefault(); open(filtered[0]);
        }
      }} />
    {#if search}
      <button class="icon-btn clear" onclick={() => { pageState.historySearch = ''; searchInput.focus(); }} aria-label="Clear search" title="Clear search"><Icon name="x" size={12} /></button>
    {/if}
  </div>
{/snippet}
{#snippet filters()}
  <div class="filters">
    <select class="input" aria-label="Filter history by result" title="Filter the loaded results" bind:value={pageState.historyOutcome}>
      <option value="all">All results</option>
      <option value="failed">Failed</option>
      <option value="succeeded">2xx success</option>
    </select>
    <button
      class="pill-toggle small"
      class:on={apiClient.historyAgentOnly}
      aria-pressed={apiClient.historyAgentOnly}
      aria-label="Show only agent runs"
      title="Show only requests that agents sent through Otto’s tools"
      onclick={() => (apiClient.historyAgentOnly = !apiClient.historyAgentOnly)}
    >Agent runs only</button>
  </div>
{/snippet}
{#snippet retentionInfo()}
  <span class="ret" title="History retention">{retentionText}{#if gauge}{` · ${formatBytes(gauge.history_bytes)}`}{/if}</span>
{/snippet}

<ListPane
  {views}
  name={views ? undefined : 'API'}
  {menu}
  menuAt="search"
  searchRow={searchField}
  filterRow={filters}
  footer={retentionInfo}
  loading={apiClient.history.length === 0 && !apiClient.historyLoaded && !apiClient.historyLoadError}
  error={apiClient.history.length === 0 ? apiClient.historyLoadError : null}
  issue={apiClient.historyIssue}
  onretry={() => apiClient.retryHistory()}
>
  <div class="hist-wrap">
    {#if showBanner && gauge}
      <div class="size-banner">
        <div class="sb-text">
          History is using <strong>{formatBytes(gauge.history_bytes + gauge.run_bytes)}</strong>
          ({HIST_INT_FMT.format(gauge.history_rows)} requests, {HIST_INT_FMT.format(gauge.run_rows)} automation runs). Everything is kept until you set a limit.
        </div>
        <div class="sb-actions">
          {#if canEdit}
            {#each RETENTION_PRESETS as p (p.label)}
              <button class="btn small" disabled={applying} onclick={() => void applyPreset(p)}>{p.label}</button>
            {/each}
            <button class="btn small ghost" onclick={() => (retentionOpen = true)}>Custom…</button>
          {/if}
          <button class="icon-btn sb-dismiss" onclick={dismissBanner} aria-label="Dismiss storage notice" title="Dismiss"><Icon name="x" size={12} /></button>
        </div>
      </div>
    {/if}

    {#if apiClient.history.length > 0 && apiClient.historyLoadError}
      <LoadState
        what="history"
        variant="compact"
        error={apiClient.historyLoadError}
        issue={apiClient.historyIssue}
        empty={false}
        onretry={() => apiClient.retryHistory()}
      />
    {/if}

    {#if apiClient.historyLoadingId}<div class="state"><span class="spinner" style="--spinner-size: 11px" aria-hidden="true"></span> Loading request…</div>{/if}

    {#if serverSearchLoading || serverSearchError}
      <LoadState
        what="older history"
        variant="compact"
        loading={serverSearchLoading}
        error={serverSearchError}
        empty={false}
        onretry={() => serverSearchTick++}
      />
    {/if}

    {#if apiClient.history.length === 0}
      <EmptyState icon="clock" title="Nothing sent yet" body="Every request you send appears here, so you can open it again later." />
    {:else if filtered.length === 0}
      <div class="state">
        {tokens.length ? `No history matches “${search.trim()}”.` : pageState.historyOutcome !== 'all' ? 'No matching results in loaded history.' : 'No agent runs yet.'}
        <button class="btn ghost small" onclick={resetFilters}>Clear filters</button>
      </div>
    {:else}
      <!-- findText: the row's text in DOM order (MethodTag's short word, path,
           host, source chip, status, duration, age), so ⌘F reaches unmounted rows. -->
      <VirtualList items={filtered} estimateHeight={44} class="hist-vlist" key={(h) => h.id} findText={histFindText}>
        {#snippet row(h: ApiHistorySummary)}
          {@const src = apiClient.historySource(h)}
          {@const u = splitUrl(h.url)}
          <div class="side-row two-line">
            <button class="side-row-main hist-row" data-side-row data-url={h.url} onclick={() => open(h)} title="{h.method} {h.url}&#10;{fmtExecTs(h.executed_at)}">
              <span class="l1">
                <MethodTag method={h.method} fixed />
                <span class="path mono" dir="ltr">{u.path}</span>
              </span>
              <span class="l2">
                <span class="host" dir="ltr">{u.host || '—'}</span>
                {#if src?.kind === 'agent'}<AgentChip title="Sent by an agent session" />{/if}
                <StatusChip status={h.status} small />
                {#if h.duration_ms != null}<span class="dur">{h.duration_ms} ms</span>{/if}
                <span class="when">{rel(h.executed_at)}</span>
              </span>
            </button>
          </div>
        {/snippet}
      </VirtualList>
    {/if}
    {#if apiClient.history.length > 0}
      {#if olderError}
        <LoadState what="older history" variant="compact" loading={false} error={olderError} empty={false} onretry={() => void loadOlderHistory()} />
      {:else if canLoadOlder}
        <div class="older-row">
          <button class="btn ghost small" disabled={olderLoading} onclick={() => void loadOlderHistory()}>
            {olderLoading ? 'Loading older…' : 'Load older history'}
          </button>
        </div>
      {/if}
    {/if}
  </div>
</ListPane>

{#if retentionOpen}<RetentionDialog onclose={() => (retentionOpen = false)} />{/if}

<style>
  .size-banner {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--info-soft);
    font-size: var(--fs-s);
    color: var(--text);
  }
  .sb-actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
  }
  .older-row {
    display: flex;
    justify-content: center;
    padding: 6px 0 4px;
    flex-shrink: 0;
  }
  .sb-dismiss {
    margin-inline-start: auto;
  }
  .hist-wrap {
    display: flex;
    flex-direction: column;
    /* Over the pane's 8 px end padding, as in CollectionsTree. */
    block-size: calc(100% + 8px);
    margin-block-end: -8px;
    min-height: 0;
    min-width: 0;
    gap: 8px;
  }
  .clear {
    width: 20px;
    height: 20px;
  }
  @media (pointer: coarse) {
    .clear {
      width: var(--hit-min);
      height: var(--hit-min);
    }
  }
  .filters {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
  }
  .pill-toggle.small {
    height: 28px;
    font-size: var(--fs-xs);
    flex-shrink: 0;
  }
  .filters select { font: inherit; min-height: 28px; flex: 1; min-width: 0; color: var(--text); border: 1px solid var(--control-border); border-radius: var(--radius-s); background: transparent; }
  @media (pointer: coarse), (max-width: 640px) {
    .filters :is(select, button), .clear { min-block-size: 44px; }
  }
  .ret {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .state {
    font-size: var(--fs-s);
    color: var(--text-dim);
    padding: 4px;
  }
  :global(.hist-vlist) {
    flex: 1;
    min-height: 0;
  }
  /* Two lines in the shared row's 44 px slot (a fixed height: the list is windowed). */
  .hist-row {
    flex-direction: column;
    align-items: stretch;
    justify-content: center;
    gap: 2px;
    block-size: 44px;
    min-block-size: 0;
  }
  .l1,
  .l2 {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }
  .path {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--text);
  }
  .l2 {
    padding-inline-start: 40px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .host {
    min-width: 0;
    flex: 1;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .dur,
  .when {
    flex-shrink: 0;
    font-variant-numeric: tabular-nums;
  }
</style>
