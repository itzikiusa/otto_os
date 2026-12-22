<script lang="ts">
  import { onDestroy, onMount, tick, untrack } from 'svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import InboxFold from '../../../lib/components/InboxFold.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { focusAppContent } from '../../../lib/announce.svelte';
  import { api } from '../../../lib/api/client';
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import { liveQuery, type LiveEvent } from '../../../lib/live';
  import { syncPollerWithPageActive, usePageActive } from '../../../lib/pageActive.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { now as clockNow, nowMinute } from '../../../lib/stores/now.svelte';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import type { ActiveWorkflowRun, RunListPage } from '../../../lib/api/types';
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import { RunPageLazy } from '../lazyViews';
  import type { WorkflowRun } from '../../../lib/api/types';
  import RunRow from './RunRow.svelte';
  import { matchesRunFilter, mergeRecentPage, type RunQueuePosition, type RunStatusFilter } from './inboxFilter';
  import { fromActive, fromHistory, inboxFold, inboxFolds, type InboxRun } from './runWords';
  import { markRunOpened, markInboxSeen, seenRuns } from './seenRuns';

  interface Props {
    workspaceId: string;
    definitionsLoading: boolean;
    active: readonly ActiveWorkflowRun[];
    workflows: readonly { id: string; name: string }[];
    onopen: (workflowId: string, runId: string, position: RunQueuePosition, node?: string | null, child?: string | null) => void;
    onworkflow: (id: string) => void;
    onagain: (run: WorkflowRun) => void;
    restore: RunQueuePosition | null;
    query: string;
    statusFilter: RunStatusFilter;
    menu?: (run: InboxRun) => MenuItem[];
    onrun?: () => void;
    onnewworkflow?: () => void;
    workflowFilter?: string | null;
    refreshKey?: number;
  }
  let { workspaceId, definitionsLoading, restore, query = $bindable(), statusFilter = $bindable(), active, workflows, onopen, onworkflow, onagain, menu, onrun, onnewworkflow, workflowFilter = $bindable(null), refreshKey = 0 }: Props = $props();
  const isPageActive = usePageActive();

  const unread = seenRuns();
  onDestroy(markInboxSeen);
  const isUnread = (r: InboxRun) => unread(r.id, r.finishedAt);
  const saved = untrack(() => restore);
  let width = $state(0);
  let toolsHeight = $state(0);
  let filtersOpen = $state(untrack(() => statusFilter !== 'all' || !!workflowFilter));
  const split = $derived(viewport.isDesktop && width >= 820);
  let selectedId = $state<string | null>(saved?.focusId ?? null);
  function openRow(r: InboxRun) {
    if (!split) return openDetail(r);
    selectedId = r.id;
    focusedRunId = null;
    markRunOpened(r.id);
  }
  const openDetail = (r: InboxRun, node?: string | null, child?: string | null) => onopen(r.workflowId, r.id, {
    workspaceId, focusId: r.id,
    scrollTop: searchEl?.closest('.page-body')?.scrollTop ?? 0,
    recent, recentKey, next, loadedMore,
  }, node, child);
  onMount(async () => {
    if (!saved) return;
    // Measure before restoring. The narrower queue wraps the filters, which
    // changes the offset of every row below them.
    width = searchEl?.closest('.inbox-layout')?.clientWidth ?? 0;
    await tick();
    if (!searchEl?.isConnected) return;
    const scroller = searchEl?.closest('.page-body');
    if (scroller) scroller.scrollTop = saved.scrollTop;
    focusRunRow(saved.focusId);
  });

  const STATUS_CHIPS: { id: RunStatusFilter; label: string; apiStatus?: string }[] = [
    { id: 'all', label: 'All' },
    { id: 'failed', label: 'Failed', apiStatus: 'error' },
    { id: 'running', label: 'Running', apiStatus: 'running' },
    { id: 'succeeded', label: 'Succeeded', apiStatus: 'success' },
    { id: 'canceled', label: 'Canceled', apiStatus: 'canceled' },
  ];

  let q = $state(untrack(() => query.trim()));
  let recent = $state.raw<InboxRun[]>(saved?.recent ?? []);
  let recentKey = $state(saved?.recentKey ?? '');
  let next = $state<string | null>(saved?.next ?? null);
  let loading = $state(true);
  let error = $state<string | null>(null);
  let moreError = $state<string | null>(null);
  let loadingMore = $state(false);
  let restoring = saved?.loadedMore ?? false;
  let loadedMore = $state(false);
  let reload = $state(0);
  let searchEl = $state<HTMLInputElement | null>(null);
  let focusedRunId = $state<string | null>(null);
  let moreSeq = 0;
  let moreAc: AbortController | null = null;
  onDestroy(() => moreAc?.abort());

  $effect(() => {
    const v = query.trim();
    const t = setTimeout(() => (q = v), 250);
    return () => clearTimeout(t);
  });

  function params(cursor?: string): string {
    const p = new URLSearchParams({ limit: '30' });
    if (q) p.set('q', q);
    if (workflowFilter) p.set('workflow_id', workflowFilter);
    const chip = STATUS_CHIPS.find((c) => c.id === statusFilter);
    if (chip?.apiStatus) p.set('status', chip.apiStatus);
    if (cursor) p.set('cursor', cursor);
    return p.toString();
  }

  const TERMINAL = new Set(['success', 'error', 'canceled']);
  $effect(() => {
    const wid = workspaceId;
    const key = params();
    void reload;
    void refreshKey;
    moreSeq++;
    moreAc?.abort();
    moreAc = null;
    loading = true;
    // Keep the pages already read across one trip to the detail. The live
    // query refreshes page one as usual. Further filter changes reset paging.
    const resumeTail = restoring && saved?.recentKey === key;
    restoring = false;
    loadedMore = resumeTail;
    loadingMore = false;
    error = null;
    moreError = null;
    // Running runs live in the Running / Needs you folds (from `active`);
    // Recent only holds finished ones, so a Running filter fetches nothing.
    if (statusFilter === 'running') {
      recent = [];
      recentKey = key;
      next = null;
      loading = false;
      return;
    }
    let firstFetch = !resumeTail;
    const poller = liveQuery({
      on: ['workflow_run_updated'],
      match: (ev: LiveEvent) => ev.workspace_id === wid && typeof ev.status === 'string' && TERMINAL.has(ev.status),
      fallbackMs: 60_000,
      safetyMs: 120_000,
      minIntervalMs: 5_000,
      run: async (signal) => {
        try {
          const page = await api.bg.get<RunListPage>(`/workspaces/${encodeURIComponent(wid)}/workflow-runs?${key}`, signal);
          if (signal.aborted) return;
          const incoming = page.items.map(fromHistory);
          const preserveTail = !firstFetch && loadedMore;
          recent = mergeRecentPage(recent, incoming, preserveTail);
          recentKey = key;
          if (!preserveTail) next = page.next_cursor ?? null;
          firstFetch = false;
          error = null;
        } catch (e) {
          if (!signal.aborted) error = loadErrorText(e);
          throw e;
        } finally {
          if (!signal.aborted) loading = false;
        }
      },
    });
    const stopSync = syncPollerWithPageActive(poller, isPageActive);
    return () => {
      stopSync();
      poller.stop();
    };
  });

  async function more(): Promise<void> {
    if (!next || loadingMore) return;
    const wid = workspaceId;
    const filterKey = params();
    const cursor = next;
    const seq = ++moreSeq;
    moreAc?.abort();
    const ac = new AbortController();
    moreAc = ac;
    loadingMore = true;
    moreError = null;
    try {
      const page = await api.get<RunListPage>(`/workspaces/${encodeURIComponent(wid)}/workflow-runs?${params(cursor)}`, ac.signal);
      // Drop reply if workspace, filter, or cursor moved while in flight.
      if (ac.signal.aborted || seq !== moreSeq || workspaceId !== wid || params() !== filterKey || next !== cursor) return;
      const existingIds = new Set(recent.map((x) => x.id));
      recent = [...recent, ...page.items.map(fromHistory).filter((i) => !existingIds.has(i.id))];
      next = page.next_cursor ?? null;
      loadedMore = true;
    } catch (e) {
      if (!ac.signal.aborted && seq === moreSeq) moreError = loadErrorText(e);
    } finally {
      if (seq === moreSeq) loadingMore = false;
    }
  }

  const currentFilterKey = $derived(params());
  const live = $derived(active.map(fromActive).filter((r) => matchesRunFilter(r, { q, statusFilter, workflowFilter })));
  const folds = $derived.by(() => {
    const ids = new Set(live.map((r) => r.id));
    // Trust server-matched recent runs for the current query/filter; only apply client-side filter while a stale page is still in flight.
    const trustServer = recentKey === currentFilterKey;
    const filteredRecent = recent.filter(
      (r) =>
        !ids.has(r.id) &&
        inboxFold(r.state) === 'recent' &&
        (trustServer || matchesRunFilter(r, { q, statusFilter, workflowFilter })),
    );
    return inboxFolds([...live, ...filteredRecent], isUnread);
  });
  const failed = $derived(folds.recent.filter(r => r.state === 'failed'));
  const canceled = $derived(folds.recent.filter(r => r.state === 'canceled'));
  const finished = $derived(folds.recent.filter(r => r.state !== 'failed' && r.state !== 'canceled'));
  const allRows = $derived([...folds.needs, ...folds.running, ...failed, ...finished, ...canceled]);
  const selected = $derived(split ? allRows.find(r => r.id === selectedId) ?? allRows[0] : undefined);
  const focusedIdx = $derived(focusedRunId ? allRows.findIndex((r) => r.id === focusedRunId) : -1);
  const filtered = $derived(!!q || statusFilter !== 'all' || !!workflowFilter);
  const noMatches = $derived(filtered && allRows.length === 0);
  const filterName = $derived(workflows.find((w) => w.id === workflowFilter)?.name ?? 'All workflows');
  const nothing = $derived(!definitionsLoading && !loading && !error && !filtered && !next && !allRows.length);
  const recentEmptyTitle = $derived.by(() => {
    if (q) return `No runs match “${q}”`;
    if (statusFilter === 'running') return 'No active runs';
    if (filtered) return 'No runs match these filters';
    return next ? 'No finished runs in this batch' : 'No finished runs yet';
  });

  // Perf: 1-minute tick for Needs you & Recent; 1 Hz tick ONLY for Running when >0 running.
  const calmNow = $derived(nowMinute());
  const liveNow = $derived(folds.running.length > 0 ? clockNow() : calmNow);

  function clearFilters(): void {
    if (allRows.length) searchEl?.focus({ preventScroll: true });
    else void focusAppContent();
    query = '';
    q = '';
    statusFilter = 'all';
    workflowFilter = null;
    focusedRunId = null;
  }

  function pickWorkflow(e: MouseEvent): void {
    const el = e.currentTarget as HTMLElement;
    ctxMenu.showAt(el, [
      { label: 'All workflows', checked: !workflowFilter, pinned: true, action: () => (workflowFilter = null) },
      { separator: true, pinned: true },
      ...workflows.map((w) => ({ label: w.name, checked: w.id === workflowFilter, action: () => (workflowFilter = w.id) })),
    ], { filter: workflows.length > 8, filterPlaceholder: 'Find a workflow' });
  }

  function focusRunRow(id: string): void {
    focusedRunId = id;
    if (split) selectedId = id;
    const rowEl = searchEl?.closest('.runs-inbox')?.querySelector<HTMLElement>(`[data-run-id="${CSS.escape(id)}"]`);
    const btn = rowEl?.querySelector<HTMLButtonElement>('button.tr-main') ?? rowEl;
    btn?.focus({ preventScroll: true });
    rowEl?.scrollIntoView({ block: 'nearest' });
  }

  function onWindowKeydown(e: KeyboardEvent): void {
    if (!isPageActive() || !searchEl || e.defaultPrevented || e.isComposing || e.metaKey || e.ctrlKey || e.altKey) return;
    if (document.querySelector('[role="dialog"][aria-modal="true"], .ctx-menu')) return;
    const target = e.target as HTMLElement | null;
    const row = target?.closest<HTMLElement>('.run-row');
    if ((target === searchEl || row) && allRows.length && (e.key === 'ArrowDown' || e.key === 'ArrowUp')) {
      e.preventDefault();
      const i = allRows.findIndex(r => r.id === row?.dataset.runId);
      const dest = i < 0 ? (e.key === 'ArrowDown' ? 0 : allRows.length - 1) : i + (e.key === 'ArrowDown' ? 1 : -1);
      focusRunRow(allRows[Math.max(0, Math.min(allRows.length - 1, dest))].id);
      return;
    }
    if (row && e.key === 'Enter' && target?.matches('.tr-main') && split) {
      const run = allRows.find(r => r.id === row.dataset.runId);
      if (run) { e.preventDefault(); openDetail(run); }
      return;
    }
    const tag = target?.tagName;
    if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT' || target?.isContentEditable) return;
    if (e.key === '/') {
      e.preventDefault();
      searchEl?.focus();
      searchEl?.select();
    } else if (e.key === 'j' && allRows.length > 0) {
      e.preventDefault();
      const nextIdx = Math.min(allRows.length - 1, focusedIdx + 1);
      focusRunRow(allRows[nextIdx].id);
    } else if (e.key === 'k' && allRows.length > 0) {
      e.preventDefault();
      const prevIdx = Math.max(0, focusedIdx <= 0 ? 0 : focusedIdx - 1);
      focusRunRow(allRows[prevIdx].id);
    } else if (e.key === 'Escape' && focusedRunId) {
      focusedRunId = null;
    }
  }
</script>

<svelte:window onkeydown={onWindowKeydown} />

{#snippet nothingMore()}{/snippet}

{#snippet tools()}
  <div class="tools" bind:clientHeight={toolsHeight}>
    <span class="search">
      <Icon name="search" size={13} />
      <input
        bind:this={searchEl}
        type="search"
        dir="auto"
        bind:value={query}
        placeholder={viewport.isMobile ? "Search runs" : "Search runs, workflows or repos"}
        aria-label="Search runs" aria-keyshortcuts="/"
        data-testid="wf-runs-search"
        onkeydown={(e) => { if (e.key === 'Escape' && query) { e.preventDefault(); query = ''; q = ''; } }}
      />
      {#if !viewport.isMobile && !query}<kbd>/</kbd>{/if}
    </span>
    {#if viewport.isMobile}
      <button class="btn ghost" aria-expanded={filtersOpen} onclick={() => filtersOpen = !filtersOpen}>
        <Icon name="filter" size={14} /> Filters{statusFilter !== 'all' || workflowFilter ? ' •' : ''}
      </button>
    {/if}
    {#if !viewport.isMobile || filtersOpen}
    <div class="status-chips" role="group" aria-label="Filter by run status">
      {#each STATUS_CHIPS as c (c.id)}
        <button
          type="button"
          class="wfchip"
          aria-pressed={statusFilter === c.id}
          data-testid={c.id === 'failed' ? 'wf-runs-filter-failed' : `wf-runs-filter-${c.id}`}
          onclick={() => (statusFilter = statusFilter === c.id && c.id !== 'all' ? 'all' : c.id)}
        >{c.label}</button>
      {/each}
    </div>
    <button type="button" class="btn ghost picker" title={filterName} aria-pressed={!!workflowFilter} data-testid="wf-runs-filter-workflow" onclick={pickWorkflow}>
      <span class="ellipsis">{filterName}</span><Icon name="chevronDown" size={12} />
    </button>
    {/if}
    {#if filtered && (!noMatches || loading || error)}
      <button type="button" class="btn small ghost" onclick={clearFilters}>Clear</button>
    {/if}
  </div>
{/snippet}

<div class="inbox-layout" class:split={split && !nothing} bind:clientWidth={width} style:--tools-height={toolsHeight + 'px'}>
<div class="runs-inbox">
  {#if nothing}
    {#if workflows.length === 0}
      <EmptyState variant="page" icon="workbench" title="No workflows yet" body="A workflow chains agent steps, checks and messages into one run." actionLabel={onnewworkflow ? 'New workflow' : undefined} onaction={onnewworkflow} headingLevel={2} />
    {:else}
      <EmptyState variant="page" icon="play" title="No runs yet" body="Runs started from Slack, a schedule or Run… appear here." actionLabel={onrun ? 'Run…' : undefined} onaction={onrun} headingLevel={2} />
    {/if}
  {:else}
    {@render tools()}
    {#if folds.needs.length}
      <div data-testid="wf-runs-needs">
        <InboxFold label="Needs you" count={folds.needs.length} actions={nothingMore}>
          {#each folds.needs as run (run.id)}<RunRow {run} unread={false} now={calmNow} focused={focusedRunId === run.id} selected={selected?.id === run.id} onopen={openRow} ondetail={openDetail} {menu} />{/each}
        </InboxFold>
      </div>
    {/if}
    {#if folds.running.length}
      <div data-testid="wf-runs-running">
        <InboxFold label="Running" count={folds.running.length} actions={nothingMore}>
          {#each folds.running as run (run.id)}<RunRow {run} unread={false} now={liveNow} focused={focusedRunId === run.id} selected={selected?.id === run.id} onopen={openRow} ondetail={openDetail} {menu} />{/each}
        </InboxFold>
      </div>
    {/if}
    <LoadState what="runs" loading={loading || definitionsLoading} {error} empty={!allRows.length} onretry={() => reload++} rows={4}>
      {#snippet emptyView()}
        <EmptyState variant="panel" icon={filtered ? 'search' : 'play'} title={recentEmptyTitle}
          actionLabel={noMatches ? 'Clear filters' : undefined} actionKind="secondary" onaction={clearFilters} />
      {/snippet}
    {#if failed.length}
      <div data-testid="wf-runs-failed">
        <InboxFold label="Failed" count={failed.length} actions={nothingMore}>
          {#each failed as run (run.id)}<RunRow {run} unread={isUnread(run)} now={calmNow} focused={focusedRunId === run.id} selected={selected?.id === run.id} onopen={openRow} ondetail={openDetail} {menu} />{/each}
        </InboxFold>
      </div>
    {/if}
    <div data-testid="wf-runs-recent">
      {#if finished.length}
        <InboxFold label="Completed" count={finished.length} actions={nothingMore}>
          {#each finished as run (run.id)}<RunRow {run} unread={isUnread(run)} now={calmNow} focused={focusedRunId === run.id} selected={selected?.id === run.id} onopen={openRow} ondetail={openDetail} {menu} />{/each}
        </InboxFold>
      {/if}
    </div>
    {#if canceled.length}
      <div data-testid="wf-runs-canceled">
        <InboxFold label="Canceled" count={canceled.length} actions={nothingMore}>
          {#each canceled as run (run.id)}<RunRow {run} unread={isUnread(run)} now={calmNow} focused={focusedRunId === run.id} selected={selected?.id === run.id} onopen={openRow} ondetail={openDetail} {menu} />{/each}
        </InboxFold>
      </div>
    {/if}
    </LoadState>
    {#if moreError}
      <LoadState what="more runs" variant="compact" error={moreError} empty onretry={() => void more()} />
    {:else if next && currentFilterKey === recentKey && !loading}
      <div class="more"><button type="button" class="btn" disabled={loadingMore} onclick={more}>{loadingMore ? 'Loading more…' : 'Show more'}</button></div>
    {/if}
  {/if}
</div>
{#if selected}
  {#key selected.id}
    {@const item = selected}
    <section class="run-summary" aria-label="Run details" data-testid="wf-inbox-details">
      <LazyMount lazy={RunPageLazy} what="the run" variant="panel" props={{
        inbox: true, workspaceId, workflowId: item.workflowId, runId: item.id,
        workflowLabel: workflows.find(w => w.id === item.workflowId)?.name,
        onselect: (node: string | null, child: string | null) => openDetail(item, node, child),
        onback: () => focusRunRow(item.id), onopenworkflow: () => onworkflow(item.workflowId), onrunagain: onagain,
      }} />
    </section>
  {/key}
{/if}
</div>

<style>
  .inbox-layout { min-inline-size: 0; }
  .split { display: grid; grid-template-columns: clamp(340px, 36%, 520px) minmax(0, 1fr); align-items: start; }
  .run-summary { position: sticky; inset-block-start: 0; max-block-size: calc(100dvh - 128px); overflow: auto; padding: var(--sp-6); min-inline-size: 0; }
  .split .runs-inbox { margin: 0; min-block-size: calc(100dvh - 128px); border-inline-end: 1px solid var(--separator); }
  .runs-inbox { max-inline-size: 760px; margin-inline: auto; min-inline-size: 0; padding-inline: var(--sp-4); }
  .tools .search { flex: 1 1 100%; block-size: 36px; }

  .runs-inbox { display: flex; flex-direction: column; padding-block-end: var(--sp-6); }
  .runs-inbox > div + div:not(:empty) { padding-block-start: var(--sp-3); }
  .tools {
    display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-3); min-inline-size: 0;
    padding-block: var(--sp-5) var(--sp-3); background: var(--bg); border-block-end: 1px solid var(--separator);
  }
  @media (min-height: 620px) { .tools { position: sticky; inset-block-start: 0; z-index: var(--z-sticky); } }
  .status-chips { display: flex; align-items: stretch; flex-wrap: wrap; gap: var(--sp-1); flex: 1 1 100%; }
  .wfchip {
    flex: auto; border: 1px solid transparent; border-radius: var(--radius-s); padding: var(--sp-2);
    font: inherit; font-size: var(--fs-s); min-block-size: 30px; color: var(--text-dim); background: transparent; cursor: pointer;
  }
  .wfchip:hover { background: var(--hover); }
  .picker { min-inline-size: 0; max-inline-size: 78%; margin-inline-end: auto; }
  .search {
    display: flex; align-items: center; gap: var(--sp-3); inline-size: 200px; max-inline-size: 100%; block-size: 28px;
    padding-inline: var(--sp-4); border: 1px solid var(--border-strong); border-radius: var(--radius-m); background: var(--surface); color: var(--text-dim);
  }
  .search:focus-within { border-color: var(--accent-line); box-shadow: 0 0 0 2px var(--accent-soft); }
  .search input { flex: 1; min-inline-size: 0; border: 0; background: transparent; color: var(--text); font: inherit; font-size: var(--fs-m); outline: none; }
  .search input::placeholder { color: var(--text-dim); opacity: 1; }
  .status-chips > button[aria-pressed='true'],
  .picker[aria-pressed='true'] { background: var(--accent-soft); color: var(--accent-text); border-color: var(--accent-line); }
  .more { display: flex; justify-content: center; padding-block: var(--sp-4); }
  @media (pointer: coarse) {
    .tools button, .search { min-block-size: var(--hit-min); min-inline-size: var(--hit-min); }
    /* Real touch targets replace the expanded hit areas that overlap adjacent rows. */
    .tools button::after { content: none; }
  }
  @media (max-width: 640px) {
    .runs-inbox { padding-inline: var(--sp-4); }
    .tools { padding-block: var(--sp-3); }
    .status-chips > button { padding-inline: var(--sp-3); }
    .tools .search { flex: 1 1 140px; inline-size: auto; block-size: 44px; }
    .search input { font-size: max(16px, var(--fs-l)); }
  }
</style>
