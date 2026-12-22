<script lang="ts">
  // Factory (slice 1): work items that move spec → plan → build → verify →
  // review → ship, each one run by agents behind one otto-flows run.
  //   #/factory        the triage queue (or the Board, remembered per device)
  //   #/factory/<id>   one work item
  // Live: the store refetches an item on its `factory_item_updated`; this
  // page's liveQuery reloads the queue after a socket resync and every 30 s
  // only while the socket is down.
  import { untrack } from 'svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { router } from '../../lib/router.svelte';
  import { liveQuery } from '../../lib/live';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { registry } from '../../lib/commands.svelte';
  import { nowMinute } from '../../lib/stores/now.svelte';
  import type { FactoryItemSummary } from '../../lib/api/types';
  import { factory } from './factoryStore.svelte';
  import { boardColumns, filterItems, groupQueue, reposOf } from './factoryModel';
  import { copyItemLink } from './factoryActions';
  import FactoryQueue from './FactoryQueue.svelte';
  import FactoryBoard from './FactoryBoard.svelte';
  import FactoryItemPage from './FactoryItemPage.svelte';
  import NewItemModal from './NewItemModal.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';

  const RunMonitor = lazyComponent(() => import('./flows/ThreadFlowMonitor.svelte'));

  const VIEW_KEY = 'otto.factory.view';
  let view = $state<'queue' | 'board'>(readView());
  function readView(): 'queue' | 'board' {
    try {
      return localStorage.getItem(VIEW_KEY) === 'board' ? 'board' : 'queue';
    } catch {
      return 'queue';
    }
  }
  function setView(v: 'queue' | 'board'): void {
    view = v;
    try {
      localStorage.setItem(VIEW_KEY, v);
    } catch {
      /* private mode: remembered for this visit */
    }
  }

  let q = $state('');
  let repo = $state<string | null>(null);
  let mine = $state(false);
  let creating = $state(false);

  /** `#/factory/run/<runId>`: a flow run no work item started. */
  const runId = $derived(router.module === 'factory' && router.parts[1] === 'run' ? (router.parts[2] ?? null) : null);
  const openId = $derived(router.module === 'factory' && !runId ? (router.parts[1] ?? null) : null);
  const wid = $derived(ws.currentId);
  const loadedHere = $derived(factory.listWs === wid);
  const items = $derived(loadedHere ? factory.items : []);
  const me = $derived(auth.me?.id ?? null);
  const shown = $derived(filterItems(items, { repo, mine, me, q }));
  const nowMs = $derived(nowMinute());
  const groups = $derived(groupQueue(shown, nowMs));
  const columns = $derived(boardColumns(shown, nowMs));
  const repos = $derived(reposOf(items));
  const filtered = $derived(!!repo || mine || !!q.trim());
  const empty = $derived(loadedHere && factory.listLoaded && items.length === 0);

  // The queue: first load, a resync refetch, and a 30 s poll only while the
  // event socket is down (item events refresh rows through the store).
  $effect(() => {
    const id = wid;
    if (!id || openId) return;
    const poll = liveQuery({ run: (signal) => factory.loadList(id, signal), on: [], fallbackMs: 30_000 });
    return () => poll.stop();
  });

  // A workspace switch leaves an open item (it belongs to the previous workspace).
  let viewWs = untrack(() => ws.currentId);
  $effect(() => {
    const id = ws.currentId;
    if (id === viewWs) return;
    const was = viewWs;
    viewWs = id;
    if (was !== null) untrack(() => { if (openId) router.go('factory'); });
  });

  const open = (id: string) => router.go(`factory/${id}`);
  function rowMenu(e: MouseEvent, it: FactoryItemSummary): void {
    ctxMenu.show(e, [
      { label: 'Open', icon: 'external', action: () => open(it.id) },
      { label: 'Copy link', icon: 'link', action: () => void copyItemLink(it.id) },
    ]);
  }
  function filterMenu(e: MouseEvent): void {
    const items: MenuItem[] = [
      { label: 'Everyone’s items', checked: !mine, action: () => (mine = false) },
      { label: 'Only mine', checked: mine, action: () => (mine = true) },
      { separator: true },
      { label: 'All repositories', checked: repo === null, action: () => (repo = null) },
      ...repos.map((r) => ({ label: r.name, checked: repo === r.id, action: () => (repo = r.id) })),
    ];
    ctxMenu.show(e, items, { maxVisible: 12, filter: repos.length > 8, filterPlaceholder: 'Filter repositories' });
  }
  function clearFilters(): void {
    q = '';
    repo = null;
    mine = false;
  }

  $effect(() =>
    registry.register('factory', [
      { id: 'factory.new', title: 'New work item…', group: 'Factory', keywords: 'factory create feature bug build agents', run: () => (creating = true) },
      { id: 'factory.queue', title: 'Show the queue', group: 'Factory', keywords: 'factory list triage', run: () => { setView('queue'); router.go('factory'); } },
      { id: 'factory.board', title: 'Show the board', group: 'Factory', keywords: 'factory columns kanban stages', run: () => { setView('board'); router.go('factory'); } },
    ]),
  );
</script>

<div class="factory">
  {#if runId}
    <PageHeader title="Run" icon="layers" />
    {#key runId}<LazyMount lazy={RunMonitor} what="the run" variant="panel" props={{ runId }} />{/key}
  {:else if openId}
    {#key openId}
      <FactoryItemPage id={openId} onback={() => router.go('factory')} />
    {/key}
  {:else}
    <PageHeader title="Factory" icon="layers">
      {#snippet tabs()}
        <div class="segmented" role="group" aria-label="View">
          <button type="button" class:active={view === 'queue'} aria-pressed={view === 'queue'} onclick={() => setView('queue')}>Queue</button>
          <button type="button" class:active={view === 'board'} aria-pressed={view === 'board'} onclick={() => setView('board')}>Board</button>
        </div>
      {/snippet}
      {#snippet actions()}
        {#if !empty}
          <label class="input-group f-search">
            <Icon name="search" size={13} />
            <input type="search" placeholder="Search" aria-label="Search work items" dir="auto" bind:value={q} />
          </label>
          <button type="button" class="btn small" data-icon="filter" data-label="Filter" aria-label="Filter work items" title="Filter by repository or owner" aria-haspopup="menu" onclick={filterMenu}>
            <Icon name="filter" size={13} />{#if !viewport.isPhone}{repo || mine ? 'Filtered' : 'Filter'}{/if}
          </button>
          {#if wid}<button type="button" class="btn small primary" data-testid="factory-new" onclick={() => (creating = true)}>New work item</button>{/if}
        {/if}
      {/snippet}
    </PageHeader>
    <PageBody width={view === 'board' ? 'full' : 'readable'}>
      {#if !wid}
        <EmptyState variant="page" icon="layers" title="No workspace" body="Work items belong to a workspace." />
      {:else}
        <LoadState
          what="work items"
          variant="page"
          loading={factory.listLoading || !loadedHere}
          error={loadedHere ? factory.listError : null}
          empty={items.length === 0}
          onretry={() => wid && void factory.loadList(wid)}
        >
          {#snippet emptyView()}
            <EmptyState variant="page" icon="layers" title="No work items yet" body="Describe a change and agents take it from spec to a pull request, asking you at each gate." actionLabel="New work item" onaction={() => (creating = true)} />
          {/snippet}
          {#if filtered && !shown.length}
            <EmptyState variant="panel" icon="search" title="No work items match" body="Try another search or show every repository." actionLabel="Clear filters" actionKind="secondary" onaction={clearFilters} />
          {:else if view === 'board'}
            <FactoryBoard {columns} onopen={open} onmenu={rowMenu} />
          {:else}
            <FactoryQueue {groups} onopen={open} onmenu={rowMenu} />
          {/if}
        </LoadState>
      {/if}
    </PageBody>
  {/if}
</div>

{#if creating && wid}
  <NewItemModal workspaceId={wid} onclose={() => (creating = false)} oncreated={(id) => { creating = false; open(id); }} />
{/if}

<style>
  .factory {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .f-search {
    inline-size: 200px;
    max-inline-size: 40vw;
  }
</style>
