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

  const STATUSES: { id: RunStatusFilter; label: string; apiStatus?: string }[] = [
    { id: 'all', label: 'Any status' },
    { id: 'failed', label: 'Failed', apiStatus: 'error' },
    { id: 'running', label: 'Running', apiStatus: 'running' },
    { id: 'succeeded', label: 'Finished', apiStatus: 'success' },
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
    const status = STATUSES.find((c) => c.id === statusFilter);
    if (status?.apiStatus) p.set('status', status.apiStatus);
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
  const narrowed = $derived(statusFilter !== 'all' || !!workflowFilter);
  const statusName = $derived(STATUSES.find((c) => c.id === statusFilter)?.label ?? '');
  const workflowName = $derived(workflows.find((w) => w.id === workflowFilter)?.name ?? 'One workflow');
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

  /** Status and workflow, in the one filter menu. */
  function pickFilter(e: MouseEvent): void {
    ctxMenu.showAt(e.currentTarget as HTMLElement, [
      ...STATUSES.map((c) => ({ label: c.label, checked: statusFilter === c.id, pinned: true, action: () => (statusFilter = c.id) })),
      { separator: true, pinned: true },
      { label: 'All workflows', checked: !workflowFilter, pinned: true, action: () => (workflowFilter = null) },
      ...workflows.map((w) => ({ label: w.name, checked: w.id === workflowFilter, action: () => (workflowFilter = w.id) })),
    ], { filter: workflows.length > 8, filterPlaceholder: 'Find a workflow', align: 'end' });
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

{#snippet tools()}
  <div class="tools" bind:clientHeight={toolsHeight}>
    <span class="side-search search">
      <Icon name="search" size={13} />
      <input
        bind:this={searchEl}
        type="search"
        dir="auto"
        bind:value={query}
        placeholder={viewport.isMobile ? 'Find a run' : 'Find a run, workflow or repo'}
        aria-label="Search runs" aria-keyshortcuts="/"
        data-testid="wf-runs-search"
        onkeydown={(e) => { if (e.key === 'Escape' && query) { e.preventDefault(); query = ''; q = ''; } }}
      />
    </span>
    <button type="button" class="icon-btn filter" aria-haspopup="menu" aria-pressed={narrowed} aria-label="Filter by status or workflow" title="Filter by status or workflow" data-testid="wf-runs-filter" onclick={pickFilter}><Icon name="filter" size={14} /></button>
    {#if filtered && (narrowed || !noMatches)}
      <!-- What narrows the list, each one removable. -->
      <div class="on" role="group" aria-label="Filters in use">
        {#if statusFilter !== 'all'}<button type="button" class="chip accent on-chip" title="Remove this filter" data-testid="wf-runs-filter-status" onclick={() => (statusFilter = 'all')}>{statusName}<Icon name="x" size={12} /></button>{/if}
        {#if workflowFilter}<button type="button" class="chip accent on-chip" title="Remove this filter" data-testid="wf-runs-filter-workflow" onclick={() => (workflowFilter = null)}><span class="ellipsis" dir="auto">{workflowName}</span><Icon name="x" size={12} /></button>{/if}
        {#if !noMatches || loading || error}<button type="button" class="btn small ghost" onclick={clearFilters}>Clear</button>{/if}
      </div>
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
        <InboxFold label="Needs you">
          {#each folds.needs as run (run.id)}<RunRow {run} unread={false} now={calmNow} focused={focusedRunId === run.id} selected={selected?.id === run.id} onopen={openRow} ondetail={openDetail} {menu} />{/each}
        </InboxFold>
      </div>
    {/if}
    {#if folds.running.length}
      <div data-testid="wf-runs-running">
        <InboxFold label="Running">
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
        <InboxFold label="Failed">
          {#each failed as run (run.id)}<RunRow {run} unread={isUnread(run)} now={calmNow} focused={focusedRunId === run.id} selected={selected?.id === run.id} onopen={openRow} ondetail={openDetail} {menu} />{/each}
        </InboxFold>
      </div>
    {/if}
    <div data-testid="wf-runs-recent">
      {#if finished.length}
        <InboxFold label="Finished">
          {#each finished as run (run.id)}<RunRow {run} unread={isUnread(run)} now={calmNow} focused={focusedRunId === run.id} selected={selected?.id === run.id} onopen={openRow} ondetail={openDetail} {menu} />{/each}
        </InboxFold>
      {/if}
    </div>
    {#if canceled.length}
      <div data-testid="wf-runs-canceled">
        <InboxFold label="Canceled">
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
  .split { display: grid; grid-template-columns: clamp(320px, 31%, 420px) minmax(0, 1fr); align-items: start; min-block-size: 100%; }
  .run-summary { position: sticky; inset-block-start: 0; max-block-size: calc(100dvh - 128px); overflow: auto; padding: 22px var(--sp-8); min-inline-size: 0; }
  .split .runs-inbox { align-self: stretch; margin: 0; border-inline-end: 1px solid var(--separator); }
  .runs-inbox { max-inline-size: 760px; margin-inline: auto; min-inline-size: 0; padding-inline: var(--sp-4); }
  .runs-inbox { display: flex; flex-direction: column; padding-block-end: var(--sp-6); }
  .runs-inbox > div ~ div:not(:empty) { padding-block-start: var(--sp-4); }
  .tools {
    display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-3); min-inline-size: 0;
    padding-block: var(--sp-5) var(--sp-3); background: var(--bg);
    /* Over the list's own side padding: the sticky layer's edge falls on the divider, not beside it. */
    margin-inline: calc(-1 * var(--sp-4)); padding-inline: var(--sp-4);
  }
  @media (min-height: 620px) { .tools { position: sticky; inset-block-start: 0; z-index: var(--z-sticky); } }
  .search { flex: 1 1 140px; inline-size: auto; }
  .filter[aria-pressed='true'] { background: var(--sel-fill); box-shadow: var(--sel-edge); color: var(--text); }
  .on { flex: 1 1 100%; display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-3); min-inline-size: 0; }
  .on .on-chip { max-inline-size: 100%; min-inline-size: 0; }
  .more { display: flex; justify-content: center; padding-block: var(--sp-4); }
  @media (pointer: coarse) {
    .tools button, .search { min-block-size: var(--hit-min); min-inline-size: var(--hit-min); }
    /* The text is 16px here through app.css, as in every field on a touch screen (iOS focus zoom). */
    .tools .search { min-block-size: 44px; }
    .tools .filter { min-block-size: 44px; min-inline-size: 44px; }
    /* Real touch targets replace the expanded hit areas that overlap adjacent rows. */
    .tools button::after { content: none; }
  }
  @media (max-width: 640px) {
    .tools { padding-block: var(--sp-3); }
  }
</style>
