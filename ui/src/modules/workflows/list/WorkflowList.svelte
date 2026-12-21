<script lang="ts">
  import { isImeComposing } from '../../../lib/safeNum';
  import { onMount, tick, untrack } from 'svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import InboxFold from '../../../lib/components/InboxFold.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import { inboxDensity } from '../../../lib/stores/inboxDensity.svelte';
  import { nowMinute } from '../../../lib/stores/now.svelte';
  import { usePageActive } from '../../../lib/pageActive.svelte';
  import { rowMenu } from '../../../lib/rowMenu';
  import { ago } from '../runs/runWords';
  import { plural } from '../../../lib/plural';
  import type { Workflow } from '../../../lib/api/types';
  import { libraryRows, splitGoals, workflowRow, type LibraryFilter, type LibraryPosition, type LibrarySort } from './workflowRows';

  interface Props {
    workflows: readonly Workflow[];
    loading: boolean;
    error: string | null;
    workspace: string;
    restore: LibraryPosition | null;
    onsuspend: (position: LibraryPosition) => void;
    onretry: () => void;
    onopen: (wf: Workflow) => void;
    onlast: (wf: Workflow) => void;
    onrun?: (wf: Workflow) => void;
    menu: (wf: Workflow) => MenuItem[];
    onnew?: () => void;
  }
  let { workflows, loading, error, workspace, restore, onsuspend, onretry, onopen, onlast, onrun, menu, onnew }: Props = $props();
  const active = usePageActive();
  const saved = untrack(() => restore);
  const workspaceId = untrack(() => workspace);
  let query = $state(saved?.query ?? '');
  let filter = $state<LibraryFilter>(saved?.filter ?? 'all');
  let sort = $state<LibrarySort>(saved?.sort ?? 'last-run');
  let goalsOpen = $state(saved?.goalsOpen ?? false);
  let focusId = $state(saved?.focusId ?? null);
  let root: HTMLDivElement;
  let searchEl = $state<HTMLInputElement>();
  let toolsHeight = $state(0);
  const now = $derived(nowMinute());
  const shown = $derived(libraryRows(workflows, query, filter, sort));
  const split = $derived(splitGoals(shown));
  const filtered = $derived(!!query.trim() || filter !== 'all');
  const rows = $derived(goalsOpen ? [...split.workflows, ...split.goals] : split.workflows);

  function rowFor(id: string) {
    return root.querySelector<HTMLButtonElement>(`[data-workflow-id="${CSS.escape(id)}"] .tr-main`);
  }
  onMount(() => {
    const scroller = root.closest('.page-body');
    let scroll = 0;
    function record() { scroll = scroller?.scrollTop ?? 0; }
    scroller?.addEventListener('scroll', record);
    if (saved) void tick().then(() => {
      if (!root?.isConnected || !active()) return;
      if (scroller) scroller.scrollTop = saved.scroll;
      if (saved.focusId) rowFor(saved.focusId)?.focus({ preventScroll: true });
    });
    return () => {
      scroller?.removeEventListener('scroll', record);
      onsuspend({ workspace: workspaceId, query, filter, sort, goalsOpen, focusId, scroll });
    };
  });

  function filterChanged() {
    focusId = null;
    goalsOpen = filtered;
    const scroller = root.closest('.page-body');
    if (scroller) scroller.scrollTop = 0;
  }
  function clearFilter() {
    query = '';
    filter = 'all';
    filterChanged();
    searchEl?.focus();
  }
  function keyboard(e: KeyboardEvent) {
    if (e.defaultPrevented || e.ctrlKey || e.metaKey || e.altKey || e.isComposing || !active()) return;
    if (document.querySelector('[role="dialog"][aria-modal="true"], .ctx-menu')) return;
    const target = e.target;
    if (!(target instanceof HTMLElement)) return;
    if (e.key === '/' && !target.closest('input, textarea, select, [contenteditable]')) {
      e.preventDefault();
      searchEl?.select();
      return;
    }
    if (target !== searchEl && !target.matches('.wf-list .tr-main')) return;
    if (target === searchEl && e.key === 'Escape' && query) {
      e.preventDefault();
      query = '';
      filterChanged();
    } else if (rows.length && (e.key === 'ArrowDown' || e.key === 'ArrowUp')) {
      e.preventDefault();
      const i = rows.findIndex(w => w.id === focusId);
      const idx = target === searchEl || i < 0 ? (e.key === 'ArrowDown' ? 0 : rows.length - 1) :
        Math.max(0, Math.min(rows.length - 1, i + (e.key === 'ArrowDown' ? 1 : -1)));
      const button = rowFor(rows[idx].id);
      button?.focus({ preventScroll: true });
      button?.scrollIntoView({ block: 'nearest' });
    } else if (target === searchEl && e.key === 'Enter' && !isImeComposing(e) && rows.length) {
      e.preventDefault();
      focusId = rows[0].id;
      onopen(rows[0]);
    }
  }

  const FILTERS: Record<LibraryFilter, string> = { all: 'All activity', needs: 'Needs you', active: 'Active', failed: 'Last run failed', unused: 'Never run' };
  const SORTS: Record<LibrarySort, string> = { 'last-run': 'Last run', updated: 'Recently edited', name: 'Name A–Z' };
  /** A filter / sort pick: the shared, viewport-clamped menu (no native select). */
  function pick<K extends string>(e: MouseEvent, words: Record<K, string>, current: K, set: (v: K) => void) {
    const el = e.currentTarget as HTMLElement;
    ctxMenu.showAt(el, (Object.keys(words) as K[]).map((k) => ({ label: words[k], checked: k === current, action: () => { set(k); el.focus(); } })));
  }
  function openMenu(e: MouseEvent, wf: Workflow) {
    e.preventDefault();
    focusId = wf.id;
    ctxMenu.show(e, menu(wf));
  }
</script>

<svelte:window onkeydown={keyboard} />

{#snippet row(wf: Workflow)}
  {@const result = workflowRow(wf, now)}
  {@const steps = wf.graph?.nodes?.length ?? 0}
  <div class="definition" data-testid="wf-workflow-row" data-workflow-id={wf.id}>
    <button type="button" class="tr-main" data-inbox-density={inboxDensity.value} use:rowMenu oncontextmenu={(e) => openMenu(e, wf)}
      onfocus={() => focusId = wf.id} onclick={() => { focusId = wf.id; onopen(wf); }} title={wf.description || wf.name}>
      <span class="identity">
        <strong dir="auto">{wf.name}</strong>
        {#if wf.description}<span class="ellipsis dim" dir="auto">{wf.description}</span>{/if}
      </span>
      <span class="count">{#if sort === 'updated'}<span class="narrow">Edited&nbsp;</span>{ago(now - Date.parse(wf.updated_at))}{:else}{plural(steps, 'step')}{/if}</span>
      {#if wf.running_count && (wf.running_count > 1 || wf.last_run?.ended_at)}
        <span class="activity">{wf.running_count} active</span>
      {/if}
    </button>
    {#if wf.last_run}
      <button type="button" class="latest" aria-label="Open last run of {wf.name}, {result.word} {result.time} {result.duration}"
        title="Open last run of {wf.name}" onclick={() => { focusId = wf.id; onlast(wf); }}>
        <span class="outcome {result.tone}">{result.word}</span>
        <span class="dim time">{result.time || (wf.running_count ? 'In progress' : '')}</span>
        <span class="dim duration">{#if result.duration}<span class="narrow">Took&nbsp;</span>{result.duration}{/if}</span>
        <Icon name="chevronRight" size={12} />
      </button>
    {:else}
      <span class="latest dim" data-testid="wf-last-run-none">Never run</span>
    {/if}
    <div class="actions">
      {#if onrun}
        <button type="button" class="icon-btn" aria-label="Run {wf.name}" title="Run workflow" data-testid="wf-workflow-run" onclick={() => onrun(wf)}><Icon name="play" size={13} /></button>
      {/if}
      <button type="button" class="icon-btn" aria-label="Workflow actions" title="Workflow actions" onclick={(e) => openMenu(e, wf)}><Icon name="more" size={14} /></button>
    </div>
  </div>
{/snippet}

<div class="wf-list" bind:this={root} style:--tools-height={toolsHeight + 'px'}>
  <LoadState what="workflows" variant="page" loading={loading && workflows.length === 0} {error} empty={workflows.length === 0} {onretry}>
    {#snippet emptyView()}
      <EmptyState variant="page" icon="workbench" title="No workflows yet" body="A workflow chains agent steps, checks and messages into one run you can start by hand, on a schedule or from chat." actionLabel={onnew ? 'New workflow' : undefined} onaction={onnew} headingLevel={2} />
    {/snippet}
    <div class="wf-tools" bind:clientHeight={toolsHeight}>
      <div class="wf-bar">
        <span class="search">
          <Icon name="search" size={14} />
          <input type="search" bind:this={searchEl} dir="auto" bind:value={query} oninput={(e) => { query = e.currentTarget.value; filterChanged(); }}
            placeholder="Find a workflow or step" aria-label="Filter workflows" aria-keyshortcuts="/" />
          {#if query}<button type="button" class="icon-btn" aria-label="Clear search" title="Clear search" onclick={() => { query = ''; filterChanged(); searchEl?.focus(); }}><Icon name="x" size={13} /></button>
          {:else}<kbd>/</kbd>{/if}
        </span>
        <button type="button" class="btn ghost picker" aria-haspopup="menu" aria-label="Filter by activity: {FILTERS[filter]}" aria-pressed={filter !== 'all'} data-testid="wf-library-filter"
          onclick={(e) => pick(e, FILTERS, filter, (v) => { filter = v; filterChanged(); })}><Icon name="filter" size={12} /><span class="ellipsis">{FILTERS[filter]}</span><Icon name="chevronDown" size={12} /></button>
        <button type="button" class="btn ghost picker" aria-haspopup="menu" aria-label="Sort: {SORTS[sort]}" data-testid="wf-library-sort"
          onclick={(e) => pick(e, SORTS, sort, (v) => (sort = v))}><span class="ellipsis">Sort: {SORTS[sort]}</span><Icon name="chevronDown" size={12} /></button>
      </div>
      <span class="sr-only" role="status">{plural(shown.length, 'result')}</span>
      <div class="columns" aria-hidden="true">
        <span>{plural(split.workflows.length, 'workflow')}</span>
        <span>{sort === 'updated' ? 'Edited' : 'Steps'}</span><span>Last run</span><span>Finished</span><span>Duration</span>
      </div>
    </div>
    {#each split.workflows as wf (wf.id)}{@render row(wf)}{/each}
    {#if !shown.length}
      <EmptyState variant="panel" icon="search" title={query.trim() ? `No workflows match “${query.trim()}”` : 'No workflows match this filter'}
        actionLabel="Clear filter" actionKind="secondary" onaction={clearFilter} />
    {/if}
    {#if split.goals.length}
      <InboxFold label="Goals" count={split.goals.length} expanded={goalsOpen} ontoggle={() => (goalsOpen = !goalsOpen)} testid="wf-goals-fold">
        {#if goalsOpen}{#each split.goals as wf (wf.id)}{@render row(wf)}{/each}{/if}
      </InboxFold>
    {/if}
  </LoadState>
</div>

<style>
  .wf-list {
    container: library / inline-size;
    padding: 0 var(--sp-6) var(--sp-6);
    --step-col: 106px;
    --outcome-col: 104px;
    --time-col: 110px;
    --duration-col: 82px;
    --action-col: 76px;
  }
  .wf-tools { background: var(--bg); z-index: var(--z-sticky); }
  @media (min-height: 540px) { .wf-tools { position: sticky; inset-block-start: 0; } }
  .wf-bar, .search, .actions { display: flex; align-items: center; gap: var(--sp-2); }
  .wf-bar { padding-block: var(--sp-6); }
  .wf-bar .picker { display: inline-flex; align-items: center; gap: var(--sp-2); block-size: 36px; max-inline-size: 220px; }
  .search {
    flex: 1; min-inline-size: 0; gap: var(--sp-3); block-size: 36px;
    padding-inline: var(--sp-4); border: 1px solid var(--border-strong); border-radius: var(--radius-m); background: var(--surface); color: var(--text-dim);
  }
  .search:focus-within { border-color: var(--accent-line); box-shadow: 0 0 0 2px var(--accent-soft); }
  .search input { flex: 1; min-inline-size: 0; border: 0; background: transparent; color: var(--text); font: inherit; font-size: var(--fs-m); outline: none; }
  .search input::placeholder { color: var(--text-dim); opacity: 1; }
  .search input::-webkit-search-cancel-button { display: none; }
  .definition, .columns {
    display: grid;
    grid-template-columns: minmax(0, 1fr) var(--step-col) var(--outcome-col) var(--time-col) var(--duration-col) 16px var(--action-col);
    align-items: stretch;
    border-block-end: 1px solid var(--separator);
    background: var(--surface);
    font-size: var(--fs-s);
  }
  .columns { padding-block: var(--sp-3); color: var(--text-dim); background: var(--surface-2); font-weight: 500; }
  .columns > span, .tr-main, .latest { padding-inline-start: var(--sp-4); }
  .tr-main, .latest { border: 0; background: transparent; display: grid; grid-template-columns: subgrid; align-items: center; text-align: start; min-inline-size: 0; padding-block: var(--sp-3); padding-inline-end: 0; color: var(--text); font: inherit; }
  .tr-main { grid-column: 1 / 3; scroll-margin-block-start: calc(var(--tools-height) + 4px); }
  .latest { grid-column: 3 / 7; padding-inline-start: 0; }
  .latest > span { padding-inline-start: var(--sp-4); }
  span.latest { display: flex; padding-inline-start: var(--sp-4); }
  .definition button { cursor: pointer; outline-offset: -2px; }
  .definition button:hover { background-color: var(--hover); }
  .identity { display: grid; gap: var(--sp-1); min-inline-size: 0; padding-inline-end: var(--sp-4); }
  .identity strong { font-size: var(--fs-m); font-weight: 600; overflow-wrap: anywhere; }
  .narrow { display: none; }
  .count { padding-inline-start: var(--sp-4); }
  .activity { grid-column: 2; padding-inline-start: var(--sp-4); color: var(--accent-text); }
  .dim, .latest :global(svg) { color: var(--text-dim); }
  .outcome { font-weight: 500; }
  .outcome.success { color: var(--success); }
  .outcome.warning { color: var(--warning); }
  .outcome.danger { color: var(--danger); }
  .actions { justify-content: flex-end; }
  .actions button { min-block-size: 34px; min-inline-size: 34px; }
  @media (min-width: 641px) and (hover: hover) and (pointer: fine) {
    .tr-main[data-inbox-density="compact"] { padding-block: var(--sp-2); }
    .tr-main[data-inbox-density="comfortable"] { padding-block: var(--sp-5); }
  }
  @container library (max-width: 740px) {
    .wf-bar { flex-wrap: wrap; gap: var(--sp-3); }
    .search { flex-basis: 100%; }
    .wf-bar .picker { flex: 1 1 0; min-inline-size: 0; max-inline-size: none; }
    .narrow { display: inline; }
    .columns { display: none; }
    .definition { grid-template-columns: minmax(0, 1fr) auto; }
    .tr-main { grid-column: 1; display: flex; flex-direction: column; align-items: stretch; gap: var(--sp-1); }
    .activity, .count { padding-inline-start: 0; color: var(--text-dim); }
    .actions { grid-area: 1 / 2; }
    .latest { grid-column: 1 / -1; display: flex; flex-wrap: wrap; padding-inline-end: var(--sp-4); }
    .latest :global(svg) { margin-inline-start: auto; }
    .identity .dim { white-space: normal; overflow-wrap: anywhere; }
  }
  @media (max-width: 640px), (pointer: coarse) {
    .wf-list { padding-inline: var(--sp-4); --action-col: 92px; }
    .actions button, .wf-bar .picker, .search, button.latest { min-block-size: 44px; }
    .actions button, .search button { min-inline-size: 44px; min-block-size: 44px; }
    .wf-list button::after { content: none; }
    .search kbd { display: none; }
  }
</style>
