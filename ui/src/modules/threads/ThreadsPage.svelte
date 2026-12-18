<script lang="ts">
  import { rightPanel } from '../../lib/stores/rightPanel.svelte';
  import { computerPane } from '../../lib/stores/computerPane.svelte';
  import { onMount, untrack } from 'svelte';
  import { whenIdle } from '../../lib/lazy-component.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { phoneDevice } from '../../lib/stores/phoneDevice.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import { customizeViewItems } from '../../lib/components/CustomizeViewButton.svelte';
  import { applyThreadDefaultView, isThreadActionPinned, threadView } from './threadViewPreferences';
  import LoadState from '../../lib/components/LoadState.svelte';
  import ListDetail from '../../lib/components/side/ListDetail.svelte';
  import { pageNav } from '../../lib/components/side/pageNav.svelte';
  import { registry } from '../../lib/commands.svelte';
  import { keyContext } from '../../lib/keys';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toastError } from '../../lib/toastError';
  import { toasts } from '../../lib/toast.svelte';
  import { router } from '../../lib/router.svelte';
  import { daemonOrigin } from '../../lib/api/client';
  import { threadFileKey } from './threadsStoreTypes';
  import { useThreadPanels } from './threadPanels.svelte';
  import { foldNavWhileMounted } from '../../lib/foldNavWhileMounted.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { ui } from '../../lib/stores/ui.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { keyboard } from '../../lib/stores/keyboard.svelte';
  import { isTouchFirst } from '../../lib/enterSends';
  import { trackComposerFocus, typingChrome } from './threadsTyping'; import { consumeThreadDraftHandoff } from './recapThreadConsumer';
  import { SCRATCH_WORKSPACE_ID, ws } from '../../lib/stores/workspace.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  const ThreadCanvas = lazyComponent(() => import('./ThreadCanvas.svelte'));
  const ThreadInspector = lazyComponent(() => import('./ThreadInspector.svelte'));
  const ThreadPopoverView = lazyComponent(() => import('./ThreadPopover.svelte'));
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { DetailsCardView, NewThreadStageView, RelatedListView, PullRequestsView, StartRoomView, TerminalDock, ThreadSheetsView } from './threadLazy.svelte';
  import { threadRepos } from './threadRepos.svelte';
  import { threadsChrome } from './threadsChrome.svelte';
  import ThreadSidebar from './ThreadSidebar.svelte';
  import { threadsPageMenu } from './threadsPageMenu';
  import { threadPageMore } from './threadPageMore';
  import { knownThread, revealThread } from './threadReveal';
  import { useThreadInbox } from './threadInboxView.svelte';
  import { historyBrowseState } from './historyBrowseState.svelte';
  import { markThreadControl } from './threadControlTestId';
  import ProjectBadge from '../../lib/components/ProjectBadge.svelte';
  import { CARD_RESERVE, cardFloats } from './threadDetails';
  import { relatedPopover } from './relatedPopover.svelte';
  import { threadPrefs } from './runtime/threadPrefs.svelte';
  import { prepareDeepLink } from '../../lib/deepLinkOpen';
  import { isRuntimeThread, runtimeThreads } from './runtime/runtimeThreads.svelte';
  import { mcpServersSheet } from './runtime/mcpServersSheet.svelte';
  import { isThreadSession, projectName } from './threadsHelpers';
  import { threadOrigin } from './threadOrigins';
  import { personalAgentName } from '../../lib/personalAgentBadges';
  import { threads, type ThreadsLayoutMode } from './threadsStore.svelte';
  import { initialThreadId, openAdjacentThread } from './threadNav.svelte';
  const Remote = lazyComponent(() => import('../../lib/components/EmbeddedComputer.svelte'));
  const remote = $derived(computerPane.forMode('threads'));
  $effect(() => computerPane.watch('threads'));
  onMount(() => () => computerPane.release('threads'));
  let centerWidth = $state(1000);
  let roomSessionId = $state<string | null>(null);
  useThreadInbox();
  onMount(applyThreadDefaultView);

  // Menus and the floating card read "compact" (a phone or a tablet; the card
  // also needs a whole reading column beside it, threadDetails.ts). The thread
  // list and the inspector follow the shared rules instead (ListDetail /
  // DetailPane): a column while there is room, push / a sheet below.
  const compact = $derived(viewport.isPhone || viewport.isTablet);
  // Until the inspector's chunk decides (DetailPane: inline or a sheet), the
  // old guess picks which open flag its toggle drives.
  const isPageActive = usePageActive();
  onMount(() => untrack(() => threads.setInspectorCompact(compact)));
  $effect(() => (!isPageActive() || threads.newDraftMode) ? undefined : toasts.setPageLift(150));

  // Typing with the on-screen keyboard up: what folds away (threadsTyping.ts).
  // `focusIn` is where the caret is — the composer, the attention dock above
  // it (a question's answer, a secret), or elsewhere (the terminal drawer).
  let pageEl = $state<HTMLDivElement | null>(null);
  let focusIn = $state<'composer' | 'dock' | null>(null);
  $effect(() => (pageEl ? trackComposerFocus(pageEl, (f) => (focusIn = f)) : undefined));
  const typing = $derived(typingChrome(keyboard.open, focusIn !== null, keyboard.visibleHeight));
  // The keyboard opening/closing resizes every timeline at once; one that was
  // following the latest message keeps it in view (RuntimeFollow marks it
  // `data-at-bottom`; Chromium's resize scroll event can beat its observer).
  $effect(() => {
    void [keyboard.visibleHeight, typing];
    const el = untrack(() => pageEl);
    const frame = requestAnimationFrame(() => {
      for (const s of el?.querySelectorAll<HTMLElement>('.rt-scroll[data-at-bottom="1"]') ?? []) s.scrollTop = s.scrollHeight;
    });
    return () => cancelAnimationFrame(frame);
  });
  onMount(() => () => threads.setInspectorCompact(false));
  let inspectorWanted = $state(false);
  onMount(() => whenIdle(() => (inspectorWanted = true), 600));

  // Newest activity first, so the page opens on the most recent thread (not
  // an agent's routine run or another module's helper).
  const liveThreadIds = $derived.by(() => {
    const items: Array<{ id: string; last_active_at: string }> = [];
    for (let i = 0; i < ws.sessions.length; i++) {
      const s = ws.sessions[i];
      if (!s.archived && (isThreadSession(s) || s.meta?.source === 'thread_flow') && threadOrigin(s) === 'main') items.push(s);
    }
    const rtRows = runtimeThreads.rows();
    for (let i = 0; i < rtRows.length; i++) {
      const r = rtRows[i];
      if (threadOrigin(r) === 'main') items.push(r);
    }
    items.sort((a, b) => (b.last_active_at > a.last_active_at ? 1 : b.last_active_at < a.last_active_at ? -1 : 0));
    return items.map((s) => s.id);
  });
  // The focused thread is read: clear a runtime thread's unread dot.
  $effect(() => {
    const id = threads.focusedSessionId;
    if (id) untrack(() => runtimeThreads.markRead(id));
  });

  // ⌘K opens on these threads, what needs you first (threadSwitcherSource;
  // its own chunk, so the page does not carry it).
  onMount(() => {
    let off: (() => void) | null = null;
    let gone = false;
    void import('./threadSwitcherSource.svelte').then((m) => (gone ? undefined : (off = m.installThreadSwitcher())));
    return () => {
      gone = true;
      off?.();
    };
  });
  // Subscribe to live cross-session messages + MCP DB activity while mounted.
  onMount(() => threads.mountLive());
  // The header's phone button used to learn this at mount; with the handoff
  // only in ⋯ now, a paired phone must know before the first menu opens.
  onMount(() => void phoneDevice.ensure());
  onMount(() => runtimeThreads.mount());
  // Reacquiring this when the empty sidebar remounts starts another refresh.
  onMount(() => ws.includeSources('thread_flow'));
  onMount(() => {
    ws.otherWsWanted++;
    if (!ws.otherWsFresh()) void ws.refreshOtherSessions();
    return () => void ws.otherWsWanted--;
  });
  const listWorkspaces = $derived([ws.currentId, ws.scratch ? SCRATCH_WORKSPACE_ID : null]);
  $effect(() => {
    const workspaces = listWorkspaces;
    untrack(() => runtimeThreads.loadAll({ workspaces, ttlMs: 15_000 })).catch(() => {});
  });
  onMount(() => foldNavWhileMounted({ get: () => threads.collapseNav, set: (on) => threads.setCollapseNav(on) }, isPageActive));

  // Seed recent cross-session messages from workspace trail.
  $effect(() => {
    const wid = ws.currentId;
    if (wid) void threads.seedWorkspaceTrail(wid);
  });

  $effect(() => {
    if (router.module !== 'threads') return;
    const handoff = untrack(() => consumeThreadDraftHandoff());
    if (handoff) untrack(() => threads.startNewThread({ workspaceId: handoff.workspaceId ?? ws.currentId, draft: handoff.draft }));
  });

  // Keep the selected transcript while the pages that contain it come back.
  // On a phone the list itself may not be mounted during this interval.
  const historyView = $derived(historyBrowseState(ws.currentId));
  const restoringArchive = $derived((threads.historyExpanded || historyView.viewingArchive) &&
    (!ws.archivedLoaded || (ws.archivedHasMore && ws.archivedPages < historyView.archivePages)));

  // Route sync: `#/threads`, `#/threads/<sessionId>` and `#/threads/new`
  // (the composer — the New session sheet's "Start a thread" link).
  let lastRoutedId: string | null = null;
  $effect(() => {
    if (router.module !== 'threads') return;
    const routeSessionId = router.parts[1] ?? null;
    if (routeSessionId === 'new') {
      lastRoutedId = null;
      draftPushed = true;
      untrack(() => {
        threads.startNewThread({ workspaceId: ws.currentId });
        router.replace('threads');
      });
    } else if (routeSessionId && routeSessionId !== lastRoutedId) {
      lastRoutedId = routeSessionId;
      untrack(() => {
        // Resolve the thread's workspace first: a link from another workspace
        // (a phone QR) switches there instead of opening nothing. A remembered
        // route (the sidebar's resume point, the last route at launch) to a
        // thread deleted since goes quietly to the list.
        const forget = router.remembered ? () => {
          if (router.parts[1] !== routeSessionId) return;
          router.replace('threads');
          // The list then opens on the latest thread, as an arrival on #/threads does.
          if (threads.paneIds.length === 0 && liveThreadIds.length > 0) threads.selectThread(initialThreadId(liveThreadIds) ?? liveThreadIds[0], { syncRoute: false });
        } : undefined;
        void (async () => {
          // An older thread can fall outside the newest page. Keep the
          // exact row fetched by the deep link instead of reloading the list.
          if (threads.focusedSessionId === routeSessionId && (historyView.viewingArchive || ws.archivedSessions.some(row => row.id === routeSessionId))) return;
          const found = runtimeThreads.get(routeSessionId) ? 'thread'
            : await prepareDeepLink(ws, routeSessionId, 'thread', forget, (id) => runtimeThreads.loadOne(id));
          if (!found || router.module !== 'threads' || router.parts[1] !== routeSessionId) return;
          const id = found === 'thread'
            ? runtimeThreads.get(routeSessionId)?.id
            : (await ws.ensureSession(routeSessionId))?.id;
          if (id && lastRoutedId === routeSessionId && router.module === 'threads' && router.parts[1] === routeSessionId &&
              (found === 'thread' || !!ws.getSession(id)) && threads.focusedSessionId !== id) {
            revealThread(id);
            threads.selectThread(id, { syncRoute: false });
          }
        })();
      });
    } else if (!routeSessionId) {
      lastRoutedId = null;
    }
  });

  // Keep paneIds clean when sessions are loaded; pick an initial thread or show NewThreadStage.
  $effect(() => {
    // Closed runtime and transcript threads stay open read-only.
    const archived = ws.archivedSessions;
    const rtById = runtimeThreads.byId;
    const liveIds = liveThreadIds;
    const anyLoaded = ws.sessions.some((s) => !s.archived);
    if ((!ws.listSettled || ws.sessionsLoading) && !anyLoaded) return;
    if (ws.currentId && !runtimeThreads.loaded[ws.currentId]) return;
    if (restoringArchive && threads.paneIds.length > 0) return;
    untrack(() => {
      let liveSet: Set<string> | null = null;
      const isKnown = (id: string): boolean => {
        if (id in rtById || ws.getSession(id)?.archived || archived.some(s => s.id === id)) return true;
        if (!liveSet) liveSet = new Set(liveIds);
        return liveSet.has(id);
      };
      const valid = threads.paneIds.filter(isKnown);
      if (valid.length !== threads.paneIds.length) {
        threads.paneIds = valid;
        if (valid.length === 0) {
          threads.focusedSessionId = null;
        } else if (!threads.focusedSessionId || !valid.includes(threads.focusedSessionId)) {
          threads.focusedSessionId = valid[0];
        }
        threads.save(); // the pruned ids leave the saved panes too
      }
      if (threads.paneIds.length === 0 && !threads.newDraftMode) {
        if (liveIds.length > 0 && !router.parts[1]) {
          threads.selectThread(initialThreadId(liveIds) ?? liveIds[0], { syncRoute: false });
        } else {
          threads.newDraftMode = true;
        }
      }
    });
  });

  function cycleThreadsOrPanes(dir: 1 | -1): void {
    if (threads.paneIds.length > 1) {
      const idx = threads.focusedSessionId ? threads.paneIds.indexOf(threads.focusedSessionId) : -1;
      const next = threads.paneIds[(idx + dir + threads.paneIds.length) % threads.paneIds.length];
      if (next) threads.focusPane(next);
      return;
    }
    openAdjacentThread(dir);
  }

  // Page-scoped chords: ⌘T new thread, ⌘W close focused pane in Split/Grid,
  // ⌘D split / open beside, ⌃Tab / ⌃⇧Tab / ⌘[ / ⌘] cycle panes or threads.
  $effect(() => {
    const claim = (e: KeyboardEvent): boolean => {
      if (remote || router.module !== 'threads' || ui.overlayOpen || e.isComposing || e.defaultPrevented) return false;
      if (e.ctrlKey && !e.metaKey && !e.altKey && e.key === 'Tab') {
        e.preventDefault();
        cycleThreadsOrPanes(e.shiftKey ? -1 : 1);
        return true;
      }
      if (!(e.metaKey || e.ctrlKey) || e.altKey || e.shiftKey) return false;
      const k = e.key.toLowerCase();
      if (k === 't') {
        e.preventDefault();
        threads.startNewThread({ workspaceId: ws.currentId });
        return true;
      }
      if (k === 'w') {
        e.preventDefault();
        if (threads.paneIds.length > 1 && threads.focusedSessionId) {
          threads.closePane(threads.focusedSessionId);
        } else if (threadsChrome.zoomedPaneId) {
          threadsChrome.zoomedPaneId = null;
        } else if (threads.newDraftMode && liveThreadIds.length > 0 && threads.paneIds.length > 0) {
          threads.newDraftMode = false;
        }
        return true;
      }
      if (k === 'd') {
        e.preventDefault();
        const extra = liveThreadIds.find((id) => !threads.paneIds.includes(id));
        if (extra && threads.paneIds.length < 4) threads.openBeside(extra);
        else pickLayout('split');
        return true;
      }
      if (e.key === '[' || e.key === ']') {
        e.preventDefault();
        cycleThreadsOrPanes(e.key === '[' ? -1 : 1);
        return true;
      }
      return false;
    };
    keyContext.pageChords = claim;
    return () => {
      if (keyContext.pageChords === claim) keyContext.pageChords = null;
    };
  });

  // Page-level F2 (outside text inputs) renames the focused thread.
  onMount(() => {
    const onF2 = (e: KeyboardEvent): void => {
      if (remote || router.module !== 'threads' || ui.overlayOpen || e.key !== 'F2' || e.metaKey || e.ctrlKey || e.altKey || e.shiftKey) return;
      const el = document.activeElement as HTMLElement | null;
      if (el && (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA' || el.tagName === 'SELECT' || el.isContentEditable || el.closest('.cm-editor, .xterm'))) return;
      if (!focused) return;
      e.preventDefault();
      void renameFocusedThread();
    };
    window.addEventListener('keydown', onF2);
    return () => window.removeEventListener('keydown', onF2);
  });

  // The new-thread stage is its own chunk: fetched while idle, so New thread opens at once.
  $effect(() => { const t = setTimeout(() => NewThreadStageView.prefetch(), 1500); return () => clearTimeout(t); });

  // Register ⌘K commands while Threads is open.
  $effect(() =>
    remote || !isPageActive() ? undefined : registry.register('threads', [
      {
        id: 'threads.new',
        title: 'New thread',
        group: 'Threads',
        shortcut: '⌘T',
        keywords: 'start create thread claude codex antigravity',
        run: () => threads.startNewThread({ workspaceId: ws.currentId }),
      },
      // Off the toolbar ⋯ (≤ 9 entries): the card's "MCP · N servers" row and here.
      ...(focused && runtimeThreads.get(focused.id)
        ? [{ id: 'threads.mcp-servers', title: 'MCP servers for this thread', group: 'Threads', keywords: 'mcp tools servers missing', run: () => mcpServersSheet.open(focused!.id) }]
        : []),
      {
        id: 'threads.layout.reading',
        title: reading ? 'Leave reading layout' : 'Use reading layout',
        group: 'Threads',
        run: () => threadsChrome.setReading(!reading),
      },
      {
        id: 'threads.layout.single',
        title: 'Threads layout: 1-up single view',
        group: 'Threads',
        run: () => pickLayout('single'),
      },
      {
        id: 'threads.layout.split',
        title: 'Threads layout: 2-up Split view',
        group: 'Threads',
        run: () => pickLayout('split'),
      },
      {
        id: 'threads.layout.grid',
        title: 'Threads layout: 4-up Grid view',
        group: 'Threads',
        run: () => pickLayout('grid'),
      },
      {
        id: 'threads.toggle.inspector',
        title: 'Toggle Threads right panel',
        group: 'Threads',
        run: () => threads.toggleInspector(),
      },
      {
        id: 'threads.toggle.changes',
        title: 'Threads: show changes',
        group: 'Threads',
        keywords: 'diff summary git',
        run: () => threads.toggleInspector('changes'),
      },
      {
        id: 'threads.toggle.terminal',
        title: 'Threads: toggle terminal drawer',
        group: 'Threads',
        run: () => threadsChrome.setTerminal(!threadsChrome.terminalOpen),
      },
    ]),
  );

  const failedListId = $derived(listWorkspaces.find((id) => id && runtimeThreads.loadErrors[id]) ?? null);
  const threadListError = $derived((failedListId ? runtimeThreads.loadErrors[failedListId] : null) ?? ws.sessionsError ?? null);
  function retryThreads(): void {
    // The inbox and Scratch share a request. Retry it once for both, even if
    // either list comes back empty and has no session to clear its error.
    if (failedListId) void runtimeThreads.loadAll({ force: true, workspaces: listWorkspaces }).catch(() => {});
    if (ws.sessionsError) void ws.retrySessions();
  }
  const showWelcomeStage = $derived(threads.newDraftMode || threads.paneIds.length === 0);
  const focused = $derived.by(() => {
    const id = showWelcomeStage ? null : threads.focusedSessionId;
    if (!id) return null;
    return knownThread(id) ?? null;
  });
  rightPanel.inspect('threads', () => ({ kind: 'thread', session: remote ? null : focused }));
  const fileKey = $derived(threadFileKey(daemonOrigin(), focused?.workspace_id ?? ws.currentId, focused?.id ?? null));
  useThreadPanels(() => fileKey);
  const crumbProject = $derived.by(() => {
    // A personal agent's thread: its agent's name, never its folder's id.
    const agent = focused ? personalAgentName(focused.meta as Record<string, unknown> | undefined, focused.title) : null;
    if (agent && !showWelcomeStage) return agent;
    const cwd = focused?.cwd ?? (showWelcomeStage ? threads.stageCwd : null) ?? ws.current?.root_path ?? null;
    return cwd ? projectName(cwd, ws.current?.name ?? 'Workspace') : (ws.current?.name ?? 'Scratch');
  });
  const crumbTitle = $derived(showWelcomeStage ? 'New thread' : (focused?.title ?? 'Thread'));
  async function renameFocusedThread(): Promise<void> {
    if (!focused) return;
    const id = focused.id, prev = focused.title;
    const trimmed = (await confirmer.promptText('Thread name', { title: 'Rename thread', initial: prev, confirmLabel: 'Rename' }))?.trim();
    if (!trimmed || trimmed === prev || focused?.id !== id) return;
    try {
      if (runtimeThreads.get(id)) await runtimeThreads.rename(id, trimmed);
      else await ws.renameSession(id, trimmed);
    } catch (e) { toastError('Couldn’t rename thread', e); }
  }
  const contextCwd = $derived(
    focused?.cwd ?? (showWelcomeStage ? threads.stageCwd : null) ?? ws.current?.root_path ?? null,
  );
  const contextRepo = $derived(threadRepos.repoFor(contextCwd, focused?.workspace_id ?? ws.currentId));
  // Thread details (ThreadDetailsCard): float top-right beside ONE
  // conversation while the right panel is closed and a whole reading column
  // is left over (threadDetails.ts `cardFloats`) — the column then centres in
  // the space left of it (`--thread-card-reserve` on .th-stage), so the card
  // never covers a message. Anywhere else the card heads the right panel.
  // Hidden with its ×, remembered on this device; ⋯ › View brings it back.
  const reading = $derived(threadsChrome.reading && !!focused && isRuntimeThread(focused));
  const cardRoom = $derived(
    !reading && cardFloats({
      centerWidth,
      compact,
      rightPanel: threads.inspectorOpen || (ui.rightOpenNow && rightPanel.shown === 'page:selection'),
      panes: showWelcomeStage ? 1 : threads.paneIds.length,
      altView: !!threadsChrome.stageView,
    }),
  );
  const cardShown = $derived(cardRoom && threadsChrome.cardVisible && !!contextCwd);
  // The card mounts once the opened thread has painted (its space is already
  // reserved by the layout rule, so nothing moves when it appears).
  let cardIdle = $state(false);
  // Defer first paint once. Re-arming this on every thread switch blinked the card.
  onMount(() => whenIdle(() => (cardIdle = true), 300));
  let menuBtn = $state<HTMLButtonElement | null>(null);

  $effect(() => {
    menuBtn = pageEl ? markThreadControl(pageEl, '.ph-more', 'threads-thread-menu') : null;
  });

  // PageHeader combines the focused thread's actions with the view toggles.
  const openThreadMenu = (): MenuItem[] => threadPageMore(focused, pageMenu);

  function pageMenu(threadItems: MenuItem[]): MenuItem[] {
    const target = focused;
    const items = threadsPageMenu(
      {
        threadItems,
        layout: threads.layoutMode, reading,
        terminalOpen: threadsChrome.terminalOpen,
        cardOn: cardRoom ? threadsChrome.cardVisible : null,
        threadId: target?.id ?? null,
        compact, touch: isTouchFirst(),
        // A phone on its side is tablet-wide but still the phone: no hand-off to itself.
        phone: viewport.isPhone || viewport.isShort,
        sidebarVisible: !viewport.isPhone && !pageNav.show,
        midTurn: threadPrefs.midTurn,
        tools: threadPrefs.tools,
      },
      {
        newThread: () => threads.startNewThread({ workspaceId: ws.currentId }),
        related: (id) => relatedPopover.open(id),
        toggleCard: () => threadsChrome.toggleCard(),
        layout: pickLayout,
        toggleReading: target && isRuntimeThread(target) ? () => threadsChrome.setReading(!reading) : undefined,
        toggleTerminal: () => threadsChrome.setTerminal(!threadsChrome.terminalOpen),
        toggleSidebar: !viewport.navDrawer && pageNav.toggle ? () => pageNav.toggle?.() : undefined,
        setMidTurn: (m) => threadPrefs.setMidTurn(m),
        setTools: (t) => threadPrefs.setTools(t),
        jump: focused && isRuntimeThread(focused) ? () => window.dispatchEvent(new CustomEvent('otto:thread-jump', { detail: { sessionId: focused.id } })) : undefined,
      },
    );
    if (!compact && !pageNav.show && !isThreadActionPinned('new-thread')) items.push({ label: 'New thread', icon: 'plus', action: () => threads.startNewThread({ workspaceId: ws.currentId }) });
    const view = items.find((item) => item.label === 'View')?.children ?? items;
    view.push(ui.pagePanel
      ? { label: 'Workspace tools', icon: 'panel', action: () => ui.openRight(ui.rightTabNow) }
      : { label: 'Thread panel', icon: 'panel', action: () => threads.setInspectorOpen(true) });
    view.push({ separator: true }, { label: 'Customize view', icon: 'sliders', action: () => ctxMenu.showAt(menuBtn, customizeViewItems(threadView), { align: 'end' }) });
    return items;
  }

  // Phone (design.md §2): `#/threads` is the list; a thread, the new-thread
  // composer or Pull requests is pushed over it, with "‹ Threads" in the header.
  // The new-thread stage counts as pushed only when the person started it from
  // a list that has threads (the stage shown because there are none is the page).
  let draftPushed = $state(false);
  let seenDraftReq = untrack(() => threads.draftRequestSeq);
  $effect(() => {
    const on = threads.newDraftMode;
    const req = threads.draftRequestSeq;
    const hasThreads = liveThreadIds.length > 0;
    untrack(() => {
      const explicit = req !== seenDraftReq;
      seenDraftReq = req;
      draftPushed = on && (draftPushed || explicit || hasThreads);
    });
  });
  const phoneOpen = $derived(!!router.parts[1] || draftPushed || !!threadsChrome.stageView);
  function backToList(): void {
    threadsChrome.stageView = null;
    draftPushed = false;
    if (threads.newDraftMode && (liveThreadIds.length > 0 || !listEmpty)) threads.newDraftMode = false;
    router.go('threads');
  }
  // The empty rule: no thread anywhere (live, closed or in History) → no list
  // pane; the new-thread stage owns the page. History loads once to know.
  const listSettled = $derived(ws.listSettled && !ws.sessionsLoading && (!ws.currentId || !!runtimeThreads.loaded[ws.currentId]));
  $effect(() => {
    if (ws.archivedLoading || ws.archivedError) return;
    if (restoringArchive || (!ws.archivedLoaded && (threads.sidebarSearch.trim() || (listSettled && liveThreadIds.length === 0)))) {
      untrack(() => void ws.loadArchived(ws.archivedLoaded).catch(() => { /* The History fold owns Retry. */ }));
    } else if (ws.archivedLoaded) {
      if (threads.historyExpanded) historyView.archivePages = ws.archivedPages;
      const paneSet = new Set(threads.paneIds); historyView.viewingArchive = ws.archivedSessions.some((s) => paneSet.has(s.id));
    }
  });
  const listEmpty = $derived(
    listSettled && liveThreadIds.length === 0 && ws.archivedLoaded && Object.keys(runtimeThreads.byId).length === 0 && !ws.archivedSessions.some((s) => isThreadSession(s) || s.meta?.source === 'thread_flow'),
  );

  function pickLayout(mode: ThreadsLayoutMode): void {
    threadsChrome.setReading(false);
    threads.setLayout(mode, liveThreadIds);
  }
</script>

{#if remote}
  {#key remote.instance}
    <LazyMount lazy={Remote} what="remote threads" quiet onerror={() => computerPane.local()} props={{ selection: remote }} />
  {/key}
{/if}

<div
  class="th-page" inert={!!remote} style:display={remote ? 'none' : undefined}
  class:kb-nohead={!typing.header}
  class:kb-nobanners={!typing.banners}
  class:kb-noterm={!typing.terminal}
  class:kb-tight={typing.tight}
  class:kb-dockhead={typing.tight && focusIn === 'composer'}
  data-testid="threads-page"
  bind:this={pageEl}
>
  <PageHeader title="Threads" more={openThreadMenu}>
    {#snippet titleContent()}
      <span class="th-crumbs" data-testid="threads-breadcrumb">
        <ProjectBadge name={crumbProject} />
        <span class="th-crumb-project ellipsis" dir="auto">{crumbProject}</span>
        <span class="th-crumb-sep" aria-hidden="true">/</span>
        {#if focused}
          <button type="button" class="th-crumb-title th-crumb-btn ellipsis" dir="auto" title="{crumbTitle} — click to rename (F2)" onclick={() => void renameFocusedThread()} onkeydown={(e) => { if (e.key === 'F2') { e.preventDefault(); void renameFocusedThread(); } }}>{crumbTitle}</button>
        {:else}
          <span class="th-crumb-title ellipsis" dir="auto">{crumbTitle}</span>
        {/if}
      </span>
    {/snippet}

    {#snippet actions()}
      {#if viewport.isDesktop && pageNav.show && isThreadActionPinned('new-thread')}
        <button type="button" class="btn primary sm" onclick={() => threads.startNewThread({ workspaceId: ws.currentId })}><Icon name="plus" size={14} />New thread</button>
      {/if}
    {/snippet}
  </PageHeader>

  <PageBody width="full" padded={false} fill>
    <div class="th-workspace" class:compact>
      <ListDetail
        module="threads"
        name="Threads"
        open={phoneOpen}
        onback={backToList}
        empty={viewport.navDrawer ? listEmpty : false}
        legacy={{ w: 'threads.sidebarW', hidden: () => (threads.sidebarOpen ? null : true) }}
      >
        {#snippet list()}
          <ThreadSidebar onstartroom={(sid) => (roomSessionId = sid)} />
        {/snippet}
        <div class="th-center-col" bind:clientWidth={centerWidth}>
          {#if threadListError && !(liveThreadIds.length === 0 && showWelcomeStage)}
            <LoadState what="threads" variant="compact" error={threadListError} onretry={retryThreads} />
          {/if}
          {#if relatedPopover.openFor}
            {@const missing = [ThreadPopoverView, RelatedListView].filter((view) => !view.component)}
            {@const pending = missing.find((view) => view.error) ?? missing[0]}
            {#if pending}
              <LoadState what="the related threads menu" variant="compact" loading={!pending.error} error={pending.error} empty onretry={() => pending.retry()} />
            {/if}
          {/if}
          <div class="th-stage" style:--thread-card-reserve={cardShown ? `${CARD_RESERVE}px` : '0px'}>
            {#if threadListError && liveThreadIds.length === 0 && showWelcomeStage}
              <LoadState what="threads" error={threadListError} empty onretry={retryThreads} />
            {:else if threadsChrome.stageView === 'prs'}
              <LazyMount lazy={PullRequestsView} what="pull requests" variant="panel" props={{ repo: contextRepo }} />
            {:else if showWelcomeStage}
              <LazyMount lazy={NewThreadStageView} what="the new thread" variant="panel" props={{}} />
            {:else}
              <LazyMount lazy={ThreadCanvas} what="the conversation" variant="panel" props={{ reading, onstartroom: (sid: string) => (roomSessionId = sid) }} />
            {/if}
            {#if cardShown && cardIdle && contextCwd && DetailsCardView.component}
              <div class="th-card-float">
                <DetailsCardView.component floating cwd={contextCwd} threadId={focused?.id ?? null} ondismiss={() => threadsChrome.toggleCard()} />
              </div>
            {/if}
          </div>
          {#if threadsChrome.terminalOpen}
            <LazyMount lazy={TerminalDock} what="the terminal" variant="compact" props={{ cwd: contextCwd }} />
          {/if}
        </div>
        {#snippet detail()}
          <!-- The inspector is a DetailPane (ThreadInspector): inline while the
               conversation keeps its floor, else a right sheet. Its chunk loads
               once the page is idle, so the toggle knows which it will be. -->
          {#if inspectorWanted || threads.inspectorVisible}
            <LazyMount lazy={ThreadInspector} what="the thread details" variant="panel" quiet={!threads.inspectorVisible} props={{ wsKey: fileKey }} />
          {/if}
        {/snippet}
      </ListDetail>
    </div>
  </PageBody>
</div>

{#if threadsChrome.sheet && ThreadSheetsView.component}
  <ThreadSheetsView.component />
{/if}

<!-- ⋯ › Send to another thread… -->
{#if relatedPopover.openFor && menuBtn && ThreadPopoverView.component && RelatedListView.component}
  <ThreadPopoverView.component anchor={menuBtn} label="Send to another thread" testid="threads-related-popover" onclose={() => relatedPopover.close()}>
    <RelatedListView.component threadId={relatedPopover.openFor} onstartroom={(sid: string) => (roomSessionId = sid)} ondone={() => relatedPopover.close()} />
  </ThreadPopoverView.component>
{/if}

{#if roomSessionId && StartRoomView.component}
  <StartRoomView.component sessionId={roomSessionId} onclose={() => (roomSessionId = null)} />
{/if}

<style>
  .th-page {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-width: 0;
    min-height: 0;
  }
  .th-crumbs {
    display: flex;
    align-items: center;
    gap: var(--sp-4);
    min-width: 0;
    max-inline-size: 100%;
    font-size: var(--fs-l);
    font-weight: 400;
  }
  .th-crumb-project {
    color: var(--text-dim);
    max-width: 200px;
  }
  .th-crumb-sep {
    color: var(--text-dim);
  }
  .th-crumb-title { color: var(--text); font-weight: 600; min-width: 0; }
  .th-crumb-btn { border: 0; background: none; padding: 0 2px; border-radius: var(--radius-s); font: inherit; font-weight: 600; color: var(--text); cursor: pointer; -webkit-user-select: none; user-select: none; -webkit-touch-callout: none; }
  @media (hover: hover) { .th-crumb-btn:hover { background: var(--hover); } } /* never a "selected" look on touch */
  @media (max-width: 640px), (max-height: 500px) and (pointer: coarse) {
    .th-crumbs > :global(.pb), .th-crumb-project, .th-crumb-sep { display: none; }
  }
  .th-workspace {
    position: relative;
    display: flex;
    align-items: stretch;
    flex: 1;
    width: 100%;
    min-width: 0;
    min-height: 0;
    overflow: hidden;
  }
  .th-stage {
    position: relative;
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  /* While the details card floats, the conversation keeps out of its way. */
  .th-stage {
    padding-inline-end: var(--thread-card-reserve, 0px);
  }
  .th-card-float {
    position: absolute;
    inset-block-start: var(--sp-6);
    inset-inline-end: 16px;
    inline-size: calc(var(--thread-card-reserve) - 32px);
    max-block-size: calc(100% - 2 * var(--sp-6));
    overflow-y: auto;
    border-radius: var(--radius-l);
    z-index: var(--z-sticky);
  }
  .th-center-col {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
    overflow: hidden;
  }
  /* The conversation's height chain (RuntimeThread's .rt-scroll / .rt-dock):
     the composer never leaves the screen. When height runs short the notices
     and the attention dock above the composer shrink (and scroll inside),
     the composer keeps its size, and the timeline keeps a one-line peek. */
  .th-page :global(.rt-scroll) {
    min-block-size: 22px;
    /* Opaque like the pane: on Android Chrome the see-through scroller kept a
       stale copy of the composer after the keyboard closed. */
    background: var(--bg);
  }
  .th-page :global(.rt-dock) {
    min-block-size: 0;
  }
  .th-page :global(.rt-dock > :not(.rt-composer)) {
    min-block-size: 0;
    overflow: auto;
  }
  .th-page :global(.rt-composer) {
    flex-shrink: 0;
  }
  /* Typing with the on-screen keyboard up (threadsTyping.ts): fold what the
     reply does not need, the least needed first. */
  .th-page.kb-nohead > :global(.page-header-bar) {
    display: none;
  }
  .th-page.kb-nobanners :global(.rt-dock [data-banner='plan']),
  .th-page.kb-nobanners :global(.rt-dock [data-banner='queue']),
  .th-page.kb-nobanners :global(.rt-dock [data-testid='runtime-banners-more']),
  .th-page.kb-nobanners :global(.tfb :is(.tfb-steps, .tfb-health, .tfb-err-bar)),
  .th-page.kb-tight :global(.tfb :is(.tfb-steps, .tfb-health, .tfb-err-bar)) {
    display: none;
  }
  .th-page.kb-noterm :global(:is([data-testid='threads-terminal-dock'], [data-testid^='thread-terminal-drawer-'])) {
    display: none;
  }
  /* Tight (a phone on its side, an iPhone SE): the composer is one row —
     text, attach, send/stop — with the model and access chips back on blur;
     the attention dock shows its one-line head while the caret is in the
     composer (its answers return when you leave it). */
  .th-page.kb-tight :global(.rt-dock) {
    padding-block-end: 4px;
  }
  .th-page.kb-tight :global(.rt-composer) {
    flex-direction: row;
    flex-wrap: wrap;
    align-items: flex-end;
    column-gap: 6px;
    padding-block: 4px;
    padding-inline: 10px 6px;
  }
  .th-page.kb-tight :global(.rt-composer > :not(textarea, .rt-foot)) {
    flex-basis: 100%;
  }
  .th-page.kb-tight :global(.rt-composer textarea) {
    flex: 1 1 0;
    min-inline-size: 0;
    min-block-size: 0;
    max-block-size: calc(3lh + 4px);
    align-self: center;
  }
  .th-page.kb-tight :global(.rt-foot) {
    flex: none;
    gap: 4px;
  }
  /* Leave a full line for typing on a small portrait phone. */
  @container (max-inline-size: 380px) {
    .th-page.kb-tight :global(.rt-foot) { flex: 1 0 100%; gap: 1px; justify-content: space-between; }
  }
  .th-page.kb-tight :global(.rt-foot :is(.rt-grow, [data-testid='runtime-ask-agent'])) {
    display: none;
  }
  .th-page.kb-dockhead :global(.rt-dock :is(.ad-body, .ad-jump)) {
    display: none;
  }
</style>
