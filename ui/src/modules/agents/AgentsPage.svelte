<script lang="ts">
  import { computerPane } from '../../lib/stores/computerPane.svelte';
  // Agent Mode: the inbox (AgentsInbox — every session, each in its place) beside
  // the canvas (tabbed split panes or the tiled grid), as a ListDetail (design.md
  // §2–§4): the list pane hides under the page's ⋯ or ⌘B ("Show Sessions" then sits at
  // the start of the tab strip), and with nothing at all to list the canvas's
  // EmptyState / first-run coach owns the page. While it is open the app's
  // navigator folds to its icon rail (the person's preference, as on Threads).
  // A phone pushes: `#/agents` is the list (its header is this page's one row),
  // `#/agents/<id>` the session (its pane header carries ‹ Agents).
  import { onMount, untrack } from 'svelte';
  import AgentsInbox from './AgentsInbox.svelte';
  import ListDetail from '../../lib/components/side/ListDetail.svelte';
  import { foldNavWhileMounted } from '../../lib/foldNavWhileMounted.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { activity } from '../../lib/stores/activity.svelte';
  import { router } from '../../lib/router.svelte';
  import { lsGet, lsSet } from '../../lib/storage';
  import { initialSelection, rememberSelection } from '../../lib/lastSelection';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { startThreadFeeds, threadFeeds } from './threadFeeds.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import { ws, SCRATCH_WORKSPACE_ID } from '../../lib/stores/workspace.svelte';
  import { sessionVerbsApply } from '../../lib/stores/sessionScope';
  import { registry } from '../../lib/commands.svelte';
  import { ui } from '../../lib/stores/ui.svelte';
  import { byRecent, nextNeedsYouSession, sessionWorkspaceName, visibleInboxThreads } from './agentsInbox';
  import { agentsInboxState } from '../../lib/stores/agentsInboxState.svelte';
  import { isForeground } from '../../lib/stores/sessionBuckets';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { pageKeyOf } from '../../shell/pages.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { rightPanel } from '../../lib/stores/rightPanel.svelte';
  import AgentsToolbar, { type AgentToolbarAction } from './AgentsToolbar.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import { customizeViewItems, type ViewCustomization } from '../../lib/components/CustomizeViewButton.svelte';
  import { pagePrefs } from '../../lib/stores/pagePrefs.svelte';
  import { layout, presetItems } from '../../lib/stores/splitLayout.svelte';
  import { applyTileOrder, sessionRef, threadRef } from '../../lib/stores/splitLayout';
  import { preloadTerminal } from '../../lib/components/LazyTerminal.svelte';

  const Remote = lazyComponent(() => import('../../lib/components/EmbeddedComputer.svelte'));
  const remote = $derived(computerPane.forMode('sessions'));
  $effect(() => computerPane.watch('sessions'));
  onMount(() => () => computerPane.release('sessions'));
  // Start Splits + Terminal immediately when AgentsPage loads so restored
  // panes render on Frame 0 instead of waiting on a second chunk round-trip.
  const Splits = lazyComponent(() => import('./Splits.svelte'));
  if (!viewport.navDrawer) {
    Splits.prefetch();
    preloadTerminal();
  }
  $effect(() => { if (ws.viewMode === 'tabs' && (ws.panes.length || router.parts[1])) Splits.prefetch(); });
  const TiledView = lazyComponent(() => import('./TiledView.svelte'));
  const FirstRunCoach = lazyComponent(() => import('./FirstRunCoach.svelte'));

  // The focused session's details card (Threads' card: folder, branch, changes
  // → commit → push → PR, context, MCP, subagents) is this page's Side panel
  // tab "Session" (design.md §3: a page registers its tab, as the Vault does).
  // A chat pane's folder comes from its thread row (read by the card's chunk,
  // loaded only when the tab is shown).
  const SessionDetails = lazyComponent(() => import('./SessionDetailsCard.svelte'));
  const SESSION_TAB = 'page:agents-session' as const;
  // The phone list page's header row is a PageHeader; desktop and tablet never
  // draw one here (the tab strip is Agents' row), so it loads on a phone only.
  const PhoneHeader = lazyComponent(() => import('../../lib/components/PageHeader.svelte'));
  $effect(() => {
    if (viewport.navDrawer) PhoneHeader.prefetch();
  });
  const sessionDetails = $derived.by(() => {
    if (router.module !== 'agents' && router.module !== '') return null; // kept alive under another page
    const id = ws.activeSessionId;
    if (id && ws.threadPanes.includes(id)) return { threadId: id, cwd: null };
    const s = rightPanel.session ? ws.getSession(id) : null;
    return s?.cwd ? { threadId: s.id, cwd: s.cwd } : null;
  });
  // Until the person picks a Side panel tab, it opens on this one here (A5).
  onMount(() => {
    if (!ui.taskLayout && lsGet('otto_right_tab') === null) ui.rightTab = SESSION_TAB;
  });
  $effect(() => {
    const props = sessionDetails;
    if (!props) return;
    return untrack(() =>
      rightPanel.register({
        id: SESSION_TAB,
        label: 'Session',
        icon: 'terminal',
        component: LazyMount,
        props: { lazy: SessionDetails, what: 'the session details', variant: 'compact', props },
      }),
    );
  });

  const tiled = $derived(ws.viewMode === 'tiled');
  let wasTiled = untrack(() => tiled);
  $effect.pre(() => {
    if (tiled && !wasTiled) ws.maximizedId = null;
    wasTiled = tiled;
  });
  let equalizeTiles = $state.raw<(() => void) | undefined>();
  const tileMenuItem: MenuItem | undefined = $derived(
    tiled && equalizeTiles ? { label: 'Equalize tiles', icon: 'grid', action: equalizeTiles } : undefined,
  );
  function setEqualizeTiles(action: (() => void) | undefined): void {
    equalizeTiles = action;
  }

  const agentView = {
    pageId: 'agents',
    actions: [
      { id: 'next-needs-you', label: 'Next that needs you' },
      { id: 'focus-tab', label: 'Focus active tab' },
      { id: 'split-view', label: 'Show split view' },
      { id: 'equalize-tiles', label: 'Equalize tiles' },
    ],
    defaultActions: ['next-needs-you'],
    views: [
      { id: 'single', label: 'Focused Tab' },
      { id: 'split', label: 'Split View' },
      { id: 'tiled', label: 'Tiled Grid' },
    ],
    fallbackView: 'single',
  } satisfies ViewCustomization;
  type AgentView = 'single' | 'split' | 'tiled';
  const preferredView = untrack(() => pagePrefs.defaultView(agentView.pageId, ''));
  let defaultApplied = false;

  function showLayout(view: AgentView): void {
    defaultApplied = true;
    ws.maximizedId = null;
    ws.setViewMode(view === 'tiled' ? 'tiled' : 'tabs');
    const active = ws.activeSessionId;
    if (!active) return;
    if (view === 'single' && ws.panes.length > 1) ws.maximizedId = active;
    if (view === 'split' && ws.panes.length === 1 && !viewport.navDrawer) {
      const beside = byRecent(ws.mainSessions).find((s) => s.id !== active);
      if (beside) {
        ws.openInSplit(beside.id);
        ws.openSession(active);
      } else {
        layout.splitFocused('col');
      }
    }
  }

  /** Tiles → the free layout: the tiles in their current order as an equal grid. */
  function freeLayout(): void {
    const tiles = applyTileOrder([...ws.mainSessions, ...ws.threadPanes.map((id) => ({ id, thread: true as const }))], layout.tileOrder);
    layout.layoutSessions(tiles.map((s) => ('thread' in s ? threadRef : sessionRef)(s.id)), 'grid');
    ws.setViewMode('tabs');
  }
  // The free layout and its presets act on the whole canvas: the page's ⋯,
  // never a pane's.
  const layoutItems: MenuItem[] = $derived([
    ...(tiled && ws.mainSessions.length + ws.threadPanes.length > 1
      ? [{ label: 'Free layout', icon: 'split', title: 'Every pane edge resizable, panes nestable, presets under Arrange panes', action: freeLayout }] : []),
    ...(tiled && ws.workspaces.length > 1
      ? [{ label: 'Tiles from all workspaces', icon: 'grid', checked: agentsInboxState.preferences.tileAllWorkspaces,
          title: 'Off: only the sessions of the current workspace are tiles',
          action: () => agentsInboxState.patchPreferences({ tileAllWorkspaces: !agentsInboxState.preferences.tileAllWorkspaces }) }] : []),
    ...(!tiled && layout.panes.length > 1 ? [{ label: 'Arrange panes', icon: 'split', children: presetItems() }] : []),
  ]);

  const toolbarControls: AgentToolbarAction[] = $derived([
    { id: 'next-needs-you', label: 'Next that needs you', icon: 'hand', action: (): void => void openNextNeedsYou() },
    { id: 'focus-tab', label: 'Focus active tab', icon: 'square', checked: !tiled && (ws.panes.length === 1 || !!ws.maximizedId), disabled: !ws.activeSessionId, action: () => showLayout('single') },
    { id: 'split-view', label: 'Show split view', icon: 'split', checked: !tiled && ws.panes.length > 1 && !ws.maximizedId, disabled: !ws.activeSessionId, action: () => showLayout('split') },
    ...(equalizeTiles && tiled ? [{ id: 'equalize-tiles', label: 'Equalize tiles', icon: 'grid' as const, action: equalizeTiles }] : []),
  ]);
  const phoneMenu = (): MenuItem[] => [
    toolbarControls[0],
    { label: 'Customize view', icon: 'sliders', action: () => ctxMenu.showAt(null, customizeViewItems(agentView), { align: 'end' }) },
  ];

  const isPageActive = usePageActive();
  /** Phone: `#/agents` is the list, `#/agents/<id>` the session (pushed). */
  const sessionRouted = $derived(!!router.parts[1]);
  const routedTile = $derived(viewport.navDrawer && router.module === 'agents' ? router.parts[1] : undefined);
  onMount(() =>
    foldNavWhileMounted({
      get: () => lsGet('otto_agents_fold_nav') !== '0',
      set: (on) => lsSet('otto_agents_fold_nav', on ? '1' : '0'),
    }, isPageActive),
  );
  // The per-session task roll-up (row tooltips, pane header); live from events after.
  // Skip when the workspace has no sessions yet (saves a cold-boot HTTP fetch).
  $effect(() => {
    const w = ws.currentId;
    if (w && ws.sessions.length > 0) activity.ensureSummary(w);
  });

  // First-run coach: a guided path from a fresh account to a launched agent.
  // Shown only on a truly empty Agents view — no agent session in this
  // workspace, under "No workspace" or in another loaded workspace (the inbox
  // lists those too) — and only until the user dismisses it or launches a
  // session (remembered per-machine).
  let coachDismissed = $state(lsGet('otto_firstrun_dismissed') === '1');
  const coachMaybe = $derived(
    !coachDismissed && ws.agentSessions.length === 0 && ws.scratchSessions.length === 0 && ws.otherWsSessions.length === 0,
  );
  // …decided only once every list it rests on has answered — on a cold boot
  // they are all empty first: this workspace's sessions, the other
  // workspaces' (the inbox lists them) and the structured threads (someone
  // with threads only is no first-timer). Once shown it stays while the
  // coach's own "create workspace" re-selects (its draft is kept).
  const ptyKnown = $derived(
    ws.layoutReady && (ws.otherWsLoaded || !ws.allWorkspaces || ws.workspaces.every((w) => w.id === ws.currentId)),
  );
  type RuntimeStore = typeof import('../threads/runtime/runtimeThreads.svelte').runtimeThreads; // ui-guards: allow — one store
  type ThreadNav = typeof import('../threads/threadNav.svelte'); // ui-guards: allow — one derivation
  let rt = $state<RuntimeStore | null>(null);
  let nav = $state<ThreadNav | null>(null);
  let rtFailed = $state(false); // its chunk didn't load: no coach, but never a skeleton for good
  // Nothing at all to list (no session here or elsewhere, none in History, no
  // thread): no list pane — the canvas's EmptyState or the coach owns the page.
  const ptyNone = $derived(
    ws.agentSessions.length === 0 && ws.scratchSessions.length === 0 && ws.otherWsSessions.length === 0 &&
      ws.telegramSessions.length === 0 && ws.slackSessions.length === 0 && !ws.hasArchived,
  );
  function ensureThreadFeeds(): Promise<void> {
    if (rt && nav) return Promise.resolve();
    return startThreadFeeds().then(
      ([m, n]) => {
        rt = m.runtimeThreads;
        nav = n;
      },
      () => {
        rtFailed = true;
      },
    );
  }
  $effect(() => {
    if ((coachMaybe || ptyNone) && ptyKnown && !rt) void ensureThreadFeeds();
  });
  const coachKnown = $derived(ptyKnown && ((threadFeeds.settled && !!rt) || rtFailed));
  const coachReady = $derived(coachMaybe && coachKnown && !!rt && Object.keys(rt.byId).length === 0);
  const listEmpty = $derived(ptyNone && coachKnown && (rtFailed || Object.keys(rt?.byId ?? {}).length === 0));
  let coachLatched = $state(false);
  $effect(() => {
    if (coachReady) coachLatched = true;
  });
  const showCoach = $derived(coachMaybe && (coachReady || coachLatched));
  const coachPending = $derived(coachMaybe && !coachKnown && !coachLatched);
  let coachCreating = $state(false);
  let agentsBody: HTMLDivElement;
  function dismissCoach(explicit = false): void {
    coachDismissed = true;
    // The empty state's action can itself be replaced while the workspace
    // finishes loading. Keep the next Tab inside the same view. A successful
    // launch hands focus to the session instead.
    if (explicit) agentsBody.focus({ preventScroll: true });
  }
  const preserveCoachDraft = $derived(
    showCoach && (ws.currentId === null || coachCreating) && !tiled && ws.panes.length === 0,
  );

  // Who waits in the list's scope, chats too (their feed loads once the page is laid out).
  $effect(() => {
    if (ws.layoutReady && !agentsInboxState.hideThreads) void ensureThreadFeeds();
  });
  function attentionPool() {
    const hideThreads = agentsInboxState.hideThreads;
    const inScope = (s: { workspace_id: string }): boolean =>
      ws.multiWorkspaceScope || s.workspace_id === ws.currentId || s.workspace_id === SCRATCH_WORKSPACE_ID;
    const threadPool = visibleInboxThreads(rt ? rt.rows().filter((s) => isForeground(s) && inScope(s)) : [], hideThreads);
    const threadIds = new Set(threadPool.map((s) => s.id));
    const pool = [
      ...ws.plainAgentSessions,
      ...ws.scratchSessions,
      ...(ws.multiWorkspaceScope ? ws.otherAgentSessions : []),
      ...threadPool,
    ];
    const poolById = new Map(pool.map((s) => [s.id, s]));
    const isWaiting = (id: string): boolean => {
      if (threadIds.has(id) && nav) {
        const row = poolById.get(id);
        if (!row) return false;
        const unread = ws.unread[id] === true && ws.activeSessionId !== id;
        return nav.threadClass(row, unread, nav.threadLastKnownState(row)) === 'needs';
      }
      return ws.needsYou[id] === true;
    };
    return { pool, threadIds, isWaiting };
  }
  const attention = $derived(attentionPool());
  // The button counts everyone waiting and names where it goes next.
  const waiting = $derived(attention.pool.filter((s) => !s.archived && attention.isWaiting(s.id)));
  const nextWaiting = $derived(waiting.length ? nextNeedsYouSession(waiting, ws.activeSessionId, () => true) ?? waiting[0] : null);
  const next = $derived({ count: waiting.length, where: nextWaiting ? sessionWorkspaceName(nextWaiting.workspace_id, ws.workspaceById) : null });

  // ⌥⌘N and the header button: go to the next session or chat that waits.
  async function openNextNeedsYou(): Promise<boolean> {
    if (!agentsInboxState.hideThreads && (!rt || !nav)) await ensureThreadFeeds();
    const { pool, threadIds, isWaiting } = attentionPool();
    const target = nextNeedsYouSession(pool, ws.activeSessionId, isWaiting);
    if (!target) {
      toasts.info('All caught up', 'No sessions are waiting for you.');
      return false;
    }
    const isChatTarget = threadIds.has(target.id);
    if (isChatTarget) {
      if (target.workspace_id && target.workspace_id !== ws.currentId && target.workspace_id !== SCRATCH_WORKSPACE_ID) {
        void ws.openInWorkspace(target.workspace_id, target.id, 'thread');
      } else {
        ws.openSession(target.id, 'thread');
        ws.navigateToSession(target.id);
      }
    } else if (target.workspace_id !== ws.currentId && target.workspace_id !== SCRATCH_WORKSPACE_ID) {
      void ws.openInWorkspace(target.workspace_id, target.id);
    } else {
      ws.navigateToSession(target.id);
    }
    return true;
  }
  $effect(() =>
    remote || !isPageActive() ? undefined : registry.register('agents-nav', [
      { id: 'agents.next-needs-you', title: 'Next session that needs you', group: 'Sessions', shortcut: '⌥⌘N', keywords: 'waiting approval attention prompt', run: () => void openNextNeedsYou() },
    ]),
  );
  onMount(() => {
    const onKey = (e: KeyboardEvent): void => {
      if (remote || !sessionVerbsApply(router.module) || ui.overlayOpen) return;
      if (!(e.metaKey || e.ctrlKey) || !e.altKey || e.shiftKey || e.code !== 'KeyN') return;
      const el = document.activeElement as HTMLElement | null;
      if (el?.closest?.('.cm-editor')) return;
      e.preventDefault();
      void openNextNeedsYou();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  });

  const selectionKey = $derived(`agents.${ws.currentId ?? SCRATCH_WORKSPACE_ID}`);
  const openableSessions = $derived(ws.currentId === null ? ws.mainSessions : [...ws.mainSessions, ...ws.scratchSessions]);
  $effect(() => {
    if (defaultApplied || !ws.layoutReady || ws.sessionsLoading || pageKeyOf(router.parts) !== 'agents') return;
    const preferred = preferredView;
    if (preferred !== 'single' && preferred !== 'split' && preferred !== 'tiled') {
      defaultApplied = true;
      return;
    }
    // Let a deep link finish opening its tab before focusing or splitting it.
    if (preferred !== 'tiled' && !viewport.navDrawer) {
      const target = router.parts[1];
      if (target ? ws.activeSessionId !== target : !ws.activeSessionId && openableSessions.length > 0) return;
    }
    untrack(() => showLayout(preferred));
  });
  $effect(() => {
    if (ws.layoutReady && ws.activeSessionId && !ws.guestId) rememberSelection(selectionKey, ws.activeSessionId);
  });

  // Restore a remembered session when arriving at a workspace with no panes.
  // Once the page has a pane, closing it is intentional and must not reopen it.
  let autoOpenedFor: string | undefined;
  $effect(() => {
    if (!ws.layoutReady || ws.sessionsLoading || ws.sessionsError) return;
    const key = selectionKey;
    if (autoOpenedFor === key) return;
    // The hash may already name the next page or session while hashchange is
    // queued. Wait on a named session; if stale, the router drops it to Agents.
    const target = window.location.hash.replace(/^#\/?/, '').split('/');
    if (pageKeyOf(router.parts) !== 'agents' || pageKeyOf(target) !== 'agents') return;
    if (target[1]) {
      if (ws.activeSessionId === target[1]) autoOpenedFor = key;
      return;
    }
    if (ws.panes.length > 0) {
      autoOpenedFor = key;
      return;
    }
    if (viewport.navDrawer || ctxMenu.open || ui.overlayOpen || (tiled && (defaultApplied || preferredView === 'tiled'))) return;
    const id = initialSelection(key, byRecent(openableSessions), (s) => s.id);
    if (!id) return;
    autoOpenedFor = key;
    ws.navigateToSession(id);
  });
</script>

{#if remote}
  {#key remote.instance}
    <LazyMount lazy={Remote} what="remote sessions" quiet onerror={() => computerPane.local()} props={{ selection: remote }} />
  {/key}
{/if}

<div class="agents-page" inert={!!remote} style:display={remote ? 'none' : undefined}>
{#if viewport.navDrawer && !sessionRouted}
  <!-- Phone: the list page's one header row (☰ · Sessions N · New · ⋯ · Side panel). -->
  {#if PhoneHeader.component}<PhoneHeader.component title="Agents" more={phoneMenu} />{/if}
{:else if !viewport.navDrawer && !remote}
  <AgentsToolbar showComputer={listEmpty} view={agentView} controls={toolbarControls} {layoutItems} {next} />
{/if}
<PageBody width="full" padded={false} fill>
<div class="agents">
  <ListDetail
    module="agents"
    name="Agents"
    open={sessionRouted}
    onback={() => router.backTo('agents')}
    empty={listEmpty}
    legacy={{ w: 'agents.inboxW', hidden: () => (lsGet('otto_agents_inbox_hidden') === '1' ? true : null) }}
  >
    {#snippet list()}<AgentsInbox {tileMenuItem} />{/snippet}
  <div class="agents-body" tabindex="-1" bind:this={agentsBody}>
  <!-- Keep the coach mounted while discovering scratch sessions or selecting
       the workspace it just created. Other switches retain the loading state. -->
  {#if ws.sessionsError}
    <LoadState variant="compact" what="sessions" error={ws.sessionsError} empty onretry={() => void ws.retrySessions()} />
  {/if}
  {#if ws.sessionsError && !ws.layoutReady}
    <!-- A failed selection must not mount another workspace's panes. -->
  {:else if ws.sessionsLoading && ws.sessions.length === 0 && !preserveCoachDraft}
    <Skeleton rows={3} height={48} label="sessions" />
  {:else if tiled}
    <LazyMount lazy={TiledView} what="the tiled view" variant="panel" props={{ onequalize: setEqualizeTiles, routedTile }} />
  {:else if ws.panes.length === 0}
    {#if showCoach}
      <LazyMount lazy={FirstRunCoach} what="the getting-started guide" variant="panel"
        props={{ ondismiss: dismissCoach, oncreating: (busy: boolean) => (coachCreating = busy) }} />
    {:else if coachPending}
      <Skeleton rows={3} height={48} label="sessions" />
    {:else if ws.activeSessions.length === 0}
      <EmptyState
        icon="terminal"
        title="No sessions yet"
        body="Start an agent (Claude, Codex) or a plain shell in this workspace (⌘T). Sessions keep running even when you close the app."
        variant="page"
        actionIcon="plus"
        actionLabel="New session…"
        onaction={() => (ui.newSessionOpen = true)}
      />
    {/if}
  {:else}
    <LazyMount lazy={Splits} what="session panes" variant="panel" props={{}} />
  {/if}
  </div>
  </ListDetail>
</div>
</PageBody>
</div>

<style>
  .agents-page {
    height: 100%;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .agents {
    flex: 1;
    min-height: 0;
    display: flex;
  }
  .agents-body {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .agents-body > :global(*:last-child) {
    flex: 1;
    min-height: 0;
  }
</style>
