<script lang="ts">
  // Factory: work items that move spec → plan → build → verify → review →
  // ship, each one run by agents behind one otto-flows run.
  //   #/factory                  Work: the queue (or the board, remembered per device)
  //   #/factory/new              New work item (`#/factory?new=1` from a hand-over)
  //   #/factory/flows[/<id>]     the flow library
  //   #/factory/settings         this workspace's defaults and limits
  //   #/factory/run/<runId>      a run Factory did not start
  //   #/factory/<id>             one work item
  // Live: the store refetches an item on its `factory_item_updated`; this
  // page's liveQuery reloads the queue after a socket resync and every 30 s
  // only while the socket is down.
  import { untrack } from 'svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import Tabs from '../../lib/components/Tabs.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { router } from '../../lib/router.svelte';
  import { liveQuery } from '../../lib/live';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { registry } from '../../lib/commands.svelte';
  import { nowMinute } from '../../lib/stores/now.svelte';
  import { lsGet, lsSet } from '../../lib/storage';
  import type { FactoryItemSummary } from '../../lib/api/types';
  import { factory } from './factoryStore.svelte';
  import { boardColumns, filterItems, groupQueue, reposOf } from './factoryModel';
  import { controlItem, copyItemLink } from './factoryActions';
  import { factoryRoute } from './factoryRoute';
  import EarlierRuns from './EarlierRuns.svelte';
  import FactoryQueue from './FactoryQueue.svelte';
  import FactoryBoard from './FactoryBoard.svelte';

  // The queue is the page's first paint; every other screen loads when opened.
  const FactoryItemPage = lazyComponent(() => import('./FactoryItemPage.svelte'));
  const FlowsTab = lazyComponent(() => import('./FlowsTab.svelte'));
  const NewItemPage = lazyComponent(() => import('./NewItemPage.svelte'));
  const RunPage = lazyComponent(() => import('./RunPage.svelte'));
  const SettingsTab = lazyComponent(() => import('./SettingsTab.svelte'));

  const VIEW_KEY = 'otto.factory.view';
  const uid = $props.id();
  let view = $state<'queue' | 'board'>(lsGet(VIEW_KEY) === 'board' ? 'board' : 'queue');
  function setView(v: 'queue' | 'board'): void {
    view = v;
    lsSet(VIEW_KEY, v);
  }

  let q = $state('');
  let repo = $state<string | null>(null);
  let mine = $state(false);

  const route = $derived(factoryRoute(router.parts));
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
  const canEdit = $derived(auth.can('agents', 'edit'));

  // `?new=1` is the hand-over's address; the form has its own.
  $effect(() => {
    if (route.view === 'new' && router.parts[1] !== 'new') router.replace('factory/new');
  });

  // The queue: first load, a resync refetch, and a 30 s poll only while the
  // event socket is down (item events refresh rows through the store).
  $effect(() => {
    const id = wid;
    if (!id || route.view !== 'work') return;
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
    if (was !== null) untrack(() => { if (route.view === 'item' || route.view === 'run') router.go('factory'); });
  });

  const home = (): void => router.go('factory');
  const create = (): void => router.go('factory/new');
  const open = (id: string): void => router.go(`factory/${encodeURIComponent(id)}`);
  const start = (it: FactoryItemSummary): Promise<boolean> => controlItem(it, 'resume', 'Started');
  function rowMenu(e: MouseEvent, it: FactoryItemSummary): void {
    ctxMenu.show(e, [
      { label: 'Open', icon: 'external', action: () => open(it.id) },
      ...(it.state === 'queued' ? [{ label: 'Start now', icon: 'play', action: () => void start(it) }] : []),
      { label: 'Copy link', icon: 'link', action: () => void copyItemLink(it.id) },
    ]);
  }
  function filterMenu(e: MouseEvent): void {
    const menu: MenuItem[] = [
      { label: 'Everyone’s items', checked: !mine, action: () => (mine = false) },
      { label: 'Only mine', checked: mine, action: () => (mine = true) },
      { separator: true },
      { label: 'All repositories', checked: repo === null, action: () => (repo = null) },
      ...repos.map((r) => ({ label: r.name, checked: repo === r.id, action: () => (repo = r.id) })),
    ];
    ctxMenu.show(e, menu, { maxVisible: 12, filter: repos.length > 8, filterPlaceholder: 'Filter repositories' });
  }
  function clearFilters(): void {
    q = '';
    repo = null;
    mine = false;
  }

  const TABS = [
    { id: 'work', label: 'Work', testid: 'factory-tab-work' },
    { id: 'flows', label: 'Flows', testid: 'factory-tab-flows' },
    { id: 'settings', label: 'Settings', testid: 'factory-tab-settings' },
  ] as const;
  type TabId = (typeof TABS)[number]['id'];
  const tab = $derived<TabId>(route.view === 'flows' || route.view === 'settings' ? route.view : 'work');

  $effect(() =>
    registry.register('factory', [
      { id: 'factory.new', title: 'New work item…', group: 'Factory', keywords: 'factory create feature bug build agents', run: create },
      { id: 'factory.queue', title: 'Show the queue', group: 'Factory', keywords: 'factory list triage work', run: () => { setView('queue'); home(); } },
      { id: 'factory.board', title: 'Show the board', group: 'Factory', keywords: 'factory columns kanban stages', run: () => { setView('board'); home(); } },
      { id: 'factory.flows', title: 'Show flows', group: 'Factory', keywords: 'factory flow library steps models custom', run: () => router.go('factory/flows') },
      { id: 'factory.settings', title: 'Factory settings', group: 'Factory', keywords: 'factory limits parallel models defaults repositories folders', run: () => router.go('factory/settings') },
    ]),
  );
</script>

<div class="factory">
  {#if route.view === 'item'}
    {#key route.id}
      <LazyMount lazy={FactoryItemPage} what="the work item" props={{ id: route.id, onback: home }} />
    {/key}
  {:else if route.view === 'run' && wid}
    {#key route.id}<LazyMount lazy={RunPage} what="the run" props={{ id: route.id, onback: home }} />{/key}
  {:else if route.view === 'new' && wid}
    {#key wid}<LazyMount lazy={NewItemPage} what="the new work item form" props={{ workspaceId: wid, onback: home, oncreated: open }} />{/key}
  {:else}
    <PageHeader title="Factory" icon="layers">
      {#snippet tabs()}
        <Tabs tabs={TABS} value={tab} onchange={(t: TabId) => router.go(t === 'work' ? 'factory' : `factory/${t}`)} label="Factory" idBase={uid} />
      {/snippet}
      {#snippet actions()}
        {#if tab === 'work' && !empty && wid}<button type="button" class="btn small primary" data-testid="factory-new" onclick={create}>New work item</button>{/if}
      {/snippet}
    </PageHeader>
    <div class="f-panel" role="tabpanel" id="{uid}-panel-{tab}" aria-labelledby="{uid}-tab-{tab}">
      {#if !wid}
        <PageBody><EmptyState variant="page" icon="layers" title="No workspace" body="Work items belong to a workspace." /></PageBody>
      {:else if tab === 'flows'}
        {#key wid}<LazyMount lazy={FlowsTab} what="the flows" props={{ workspaceId: wid, id: route.id || null, canEdit }} />{/key}
      {:else if tab === 'settings'}
        {#key wid}<LazyMount lazy={SettingsTab} what="the Factory settings" props={{ workspaceId: wid, canEdit }} />{/key}
      {:else}
        <PageBody width={view === 'board' ? 'full' : 'readable'}>
          {#if !empty && loadedHere && factory.listLoaded}
            <div class="f-tools">
              <div class="segmented" role="group" aria-label="View">
                <button type="button" class:active={view === 'queue'} aria-pressed={view === 'queue'} onclick={() => setView('queue')}>Queue</button>
                <button type="button" class:active={view === 'board'} aria-pressed={view === 'board'} onclick={() => setView('board')}>Board</button>
              </div>
              <span class="f-gap"></span>
              <label class="input-group f-search">
                <Icon name="search" size={13} />
                <input type="search" placeholder="Filter work items" aria-label="Filter work items by text" dir="auto" bind:value={q} />
              </label>
              <button type="button" class="btn small" aria-label="Filter work items" title="Filter by repository or owner" aria-haspopup="menu" onclick={filterMenu}>
                <Icon name="filter" size={13} />{#if !viewport.isPhone}{repo || mine ? 'Filtered' : 'Filter'}{/if}
              </button>
            </div>
          {/if}
          <LoadState what="work items" variant="page" loading={factory.listLoading || !loadedHere} error={loadedHere ? factory.listError : null} empty={items.length === 0} onretry={() => wid && void factory.loadList(wid)}>
            {#snippet emptyView()}
              <EmptyState variant="page" icon="layers" title="No work items yet" body="Describe a change and agents take it from spec to a pull request, asking you at each gate." actionLabel="New work item" onaction={create} />
            {/snippet}
            {#if filtered && !shown.length}
              <EmptyState variant="panel" icon="search" title="No work items match" body="Try another search or show every repository." actionLabel="Clear filters" actionKind="secondary" onaction={clearFilters} />
            {:else if view === 'board'}
              <FactoryBoard {columns} onopen={open} onmenu={rowMenu} />
            {:else}
              <FactoryQueue {groups} onopen={open} onmenu={rowMenu} onstart={(it) => void start(it)} />
            {/if}
          </LoadState>
          {#key wid}<EarlierRuns workspaceId={wid} onopen={(id) => router.go(`factory/run/${encodeURIComponent(id)}`)} />{/key}
        </PageBody>
      {/if}
    </div>
  {/if}
</div>

<style>
  .factory,
  .f-panel {
    display: flex;
    flex-direction: column;
    min-block-size: 0;
    min-inline-size: 0;
  }
  .factory {
    block-size: 100%;
  }
  .f-panel {
    flex: 1;
  }
  .f-tools {
    display: flex;
    align-items: center;
    gap: var(--sp-4);
    padding-block-end: var(--sp-5);
  }
  .f-gap {
    flex: 1;
  }
  .f-search {
    flex: 0 1 220px;
    min-inline-size: 0;
  }
</style>
