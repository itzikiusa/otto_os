<script lang="ts">
  // Older goal loops (goal.md §5.2): Goal Loops are now goals in Workflows.
  // This read-only history keeps the loops made before, reachable from the
  // Runs tab's foot, old notices and pasted `#/loops/<id>` links. An
  // unfinished loop can be continued as a goal (the Goal form on Workflows).
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { loops } from '../../lib/stores/loops.svelte';
  import { loopsPagePort } from '../../lib/uiCommands/loops';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  const LoopCards = lazyComponent(() => import('./LoopCards.svelte'));
  const LoopDetailLazy = lazyComponent(() => import('./LoopDetail.svelte'));
  import Notice from '../../lib/components/Notice.svelte';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import { untrack } from 'svelte';
  import { router } from '../../lib/router.svelte';

  let selectedId = $state<string | null>(null);

  // (Re)load the list when the workspace changes.
  $effect(() => {
    const id = ws.currentId;
    if (id) untrack(() => void loops.loadList(id));
  });

  // A workspace switch closes the open loop (it belongs to the previous workspace).
  // The first workspace of a cold load is not a switch: a pasted `#/loops/<id>`
  // mounts before the workspace is selected and must stay on its loop.
  let viewWs = untrack(() => ws.currentId);
  $effect(() => {
    const id = ws.currentId;
    if (id === viewWs) return;
    const was = viewWs;
    viewWs = id;
    if (was === null) return;
    untrack(switched);
  });
  function switched(): void {
    gone = false;
    if (selectedId) back();
  }

  const list = $derived(loops.list);

  function open(id: string): void {
    // LoopDetail owns loading its own detail so opening a loop never fires a
    // duplicate GET /goal-loops/{id} (Codex UX #141).
    selectedId = id;
    gone = false;
  }
  // The history is read-only and Delete already drops the row locally: no refetch.
  function back(loopId = selectedId): void {
    // A delete started in a previous keyed detail may still be finishing.
    if (loopId !== selectedId) return;
    selectedId = null;
    loops.closeDetail();
  }

  // A history deleted or continued in another window: the list follows, and the
  // open loop, once it is gone, returns to the list with a notice.
  let gone = $state(false);
  function deletedElsewhere(): void {
    back();
    gone = true;
  }
  useResourceSync({
    kinds: ['goal_loop'],
    workspaceId: () => ws.currentId,
    refetch: () => (ws.currentId ? Promise.all([loops.refreshList(ws.currentId), loops.refreshDetail()]) : undefined),
    openId: () => selectedId,
    // Only this workspace's list can say its loop is gone (a pasted link may open another's).
    has: (id) => loops.listWs !== ws.currentId || loops.detail?.loop.id !== id || loops.detail.loop.workspace_id !== ws.currentId || loops.list.some((l) => l.id === id),
    onOpenDeleted: deletedElsewhere,
  });

  // Agent UI control (lib/uiCommands/loops.ts) opens a loop's detail here.
  $effect(() => loopsPagePort.bind({ open, selectedId: () => selectedId }));

  // The URL carries the open loop (`#/loops/<id>`): route → page and back.
  $effect(() => {
    const [mod, id] = router.parts;
    if (mod !== 'loops') return;
    untrack(() => {
      if (id && id !== selectedId) open(id);
      else if (!id && selectedId) back();
    });
  });
  let routedId: string | null = null;
  $effect(() => {
    const id = selectedId;
    const was = routedId;
    routedId = id;
    if (!id && !was) return;
    untrack(() => {
      if (router.module === 'loops' && (router.parts[1] ?? null) !== id) router.replace(id ? `loops/${id}` : 'loops');
    });
  });
</script>

<div class="loops">
  {#if selectedId}
    {#key selectedId}
      <LazyMount lazy={LoopDetailLazy} what="the goal loop" variant="page" props={{ id: selectedId, onback: back }} />
    {/key}
  {:else}
    <PageHeader title="Older goal loops" subtitle="Read-only history. New goals run in Workflows.">
      {#snippet actions()}
        <button class="btn small" data-icon="arrowRight" onclick={() => router.go('workflows')}>Go to Workflows</button>
        {#if ws.currentId}
          <button class="btn small primary" title="New goal in Workflows" onclick={() => router.go('workflows/runs/goal-from-loops')}>{viewport.navDrawer ? 'New goal' : 'New goal in Workflows'}</button>
        {/if}
      {/snippet}
    </PageHeader>
    <PageBody>
    {#if gone}
      <Notice title="History deleted" ondismiss={() => (gone = false)} dismissLabel="Dismiss the deleted-history notice">The goal loop you had open was deleted from another window or device, so it was closed.</Notice>
    {/if}
    {#if !ws.currentId}
      <EmptyState variant="page" icon="refresh" title="No workspace" body="Older goal loops belong to a workspace." />
    {:else}
    {#if viewport.navDrawer}
      <p class="archive-note">This history is read-only. New goals run in Workflows.{loops.listError ? ' Retry reloads older goals.' : ''}</p>
    {/if}
    <LoadState
      what="older goal loops"
      variant="page"
      loading={loops.loadingList}
      error={loops.listError}
      empty={list.length === 0}
      onretry={() => ws.currentId && void loops.loadList(ws.currentId)}
    >
      {#snippet emptyView()}
        <EmptyState variant="page" icon="target" title="No older goal loops" body="This workspace has no saved goal history." />
      {/snippet}
      <LazyMount lazy={LoopCards} what="the older goal list" props={{ list, open }} />
    </LoadState>
    {/if}
    </PageBody>
  {/if}
</div>


<style>
  .archive-note { color: var(--text-dim); font-size: var(--fs-s); margin-block: 0 var(--sp-3); }
  .loops {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
</style>
