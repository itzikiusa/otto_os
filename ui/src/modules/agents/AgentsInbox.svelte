<script lang="ts">
  // The Agents inbox groups terminals and threads by workspace in All workspaces.
  // ListPane owns the keyboard walk through InboxRow. Closed sessions stay in History.
  import { tick, untrack } from 'svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import SelectionBar from '../../lib/components/side/SelectionBar.svelte';
  import { ListSelection } from '../../lib/listSelection.svelte';
  import InboxFold from '../../lib/components/InboxFold.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import ProjectBadge from '../../lib/components/ProjectBadge.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { toastError } from '../../lib/toastError';
  import { plural } from '../../lib/plural';
  import { lazyComponent, whenIdle } from '../../lib/lazy-component.svelte';
  import { popoutItems } from '../../lib/popoutMenu';
  import { router } from '../../lib/router.svelte';
  import { events } from '../../lib/events.svelte';
  import { sessionState } from '../../lib/status';
  import { inboxClass, sessionWord } from '../../lib/statusWords';
  import { delegatedParentId, hasPausedFilter, hiddenWorkingCount, isForeground } from '../../lib/stores/sessionBuckets';
  import { inboxOrder } from '../threads/threadFamilies'; // ui-guards: allow — shared session family ordering
  import { auth } from '../../lib/stores/auth.svelte';
  import { git } from '../../lib/stores/git.svelte';
  import { sessionOrder, applyOrder, applyTokenOrder } from '../../lib/stores/sessionOrder.svelte';
  import { sessionUsage } from '../../lib/stores/sessionUsage.svelte';
  import { pollWhileVisible } from '../../lib/poll'; import { syncPollerWithPageActive, usePageActive } from '../../lib/pageActive.svelte';
  import WindowedRows from '../../lib/components/WindowedRows.svelte'; const isPageActive = usePageActive();
  import { ui } from '../../lib/stores/ui.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { ws, SCRATCH_WORKSPACE_ID } from '../../lib/stores/workspace.svelte';
  import type { Session } from '../../lib/api/types';
  import { ShareModalChunk } from '../../shell/overlays.svelte';
  import { RemovedWorkspacesChunk } from '../../shell/lazyDialogs';
  import { closeConfirm } from '../../shell/closeConfirm';
  import { checkOpenTabs } from '../../shell/openTabsCheck';
  import { newScratchSession, newSessionIn } from '../../shell/workspaceActions';
  import { announceShown } from '../../lib/announce.svelte';
  import AgentsInboxWorkspace from './AgentsInboxWorkspace.svelte';
  import AgentsInboxRow from './AgentsInboxRow.svelte';
  import AgentsWorkingRevealBar from './AgentsWorkingRevealBar.svelte';
  import { pausedFilterDescription, workingRevealRowMenuItems, workingRevealSortMenuItems } from './workingRevealMenu';
  import {
    buildRepoPathMap, byRecent, filterInboxGroups, groupAgentSessions, sessionMatcher, sessionOverview, sessionBranch, sessionListStatus,
    visibleInboxThreads, SESSION_GROUPING_LABELS, SESSION_LIST_STATUS_LABELS, type InboxGroup, type SessionGrouping,
  } from './agentsInbox';
  import { agentsInboxState } from './agentsInboxState.svelte';
  import { ensurePendingKinds, pendingKinds, startThreadFeeds } from './threadFeeds.svelte';

  // The inbox lists the same structured threads as Threads (spec A: one set of sessions, two views).
  type RuntimeStore = typeof import('../threads/runtime/runtimeThreads.svelte').runtimeThreads; // ui-guards: allow — one store
  // …and read their state the Threads way (threadNav `threadClass`: one needs-you derivation).
  type ThreadNav = typeof import('../threads/threadNav.svelte'); // ui-guards: allow — one derivation
  // The Threads footer's meter (the focused session's agent): after first paint.
  const UsageMeter = lazyComponent(() => import('../threads/ThreadUsageMeter.svelte')); // ui-guards: allow — the Threads footer meter, one implementation

  let { tileMenuItem }: { tileMenuItem?: MenuItem } = $props();
  const query = $derived(agentsInboxState.query);
  const sel = new ListSelection();
  let bulkFailed = $state.raw<{ action: 'archive' | 'delete'; ids: string[] } | null>(null);
  let bulkBusy = $state(false);
  let shareId = $state<string | null>(null);
  let removedOpen = $state(false);

  $effect(() => {
    if (agentsInboxState.historyOpen && !ws.archivedLoaded && !ws.archivedLoading && !ws.archivedError) loadArchived(false);
  });

  // Structured threads come from the Threads runtime store — its own chunk,
  // loaded after first paint so the terminal is never behind it (and skipped
  // entirely while Hide threads is on, loading on demand if turned back off).
  let rt = $state<RuntimeStore | null>(null);
  let nav = $state<ThreadNav | null>(null);
  let meterReady = $state(false);
  // Grouping, folded workspaces, and Hide threads belong to the signed-in
  // person across workspace switches, sidebar remounts, and AgentsPage (⌥⌘N).
  const preferences = $derived(agentsInboxState.preferences);
  const hideThreads = $derived(preferences.hideThreads);
  $effect(() => {
    if (hideThreads || rt) return;
    let gone = false;
    const cancel = whenIdle(() => {
      void startThreadFeeds().then(([m, n]) => {
        if (gone) return;
        rt = m.runtimeThreads;
        nav = n;
      }, () => {}); // a failed chunk load is retried by the next visit (threadFeeds)
    });
    return () => {
      gone = true;
      cancel();
    };
  });
  // Mount the footer usage meter only after the initial session list settles so
  // an empty workspace (which hides this pane) never fires a throwaway /usage/limits GET.
  $effect(() => {
    if (meterReady || !ws.listSettled || (!rt && !hideThreads)) return;
    return whenIdle(() => {
      meterReady = true;
    }, 300);
  });
  const collapsed = $derived(new Set(preferences.collapsed));
  function isFiltering(): boolean {
    return query.trim() !== '' || ws.needsYouFilter || !!ws.workingReveal;
  }
  function isCollapsed(group: InboxGroup): boolean {
    return group.kind === 'workspace' && collapsed.has(group.key) && !isFiltering();
  }
  $effect(() => {
    const mod = router.module;
    if (mod !== '' && mod !== 'agents' && ws.workingReveal) untrack(() => ws.restoreWorkingReveal());
  });
  function toggleWorkspace(id: string): void {
    const next = new Set(collapsed);
    if (!next.delete(id)) next.add(id);
    agentsInboxState.patchPreferences({ collapsed: [...next] });
  }
  const multiWorkspace = $derived(ws.multiWorkspaceScope);
  const grouping = $derived(multiWorkspace ? preferences.groupBy : 'single');
  const grouped = $derived(grouping === 'workspace' || grouping === 'status');

  // ── Single-workspace sort (Recent · Manual · Tokens) ────────────────────
  $effect(() => sessionOrder.load(ws.currentId ?? SCRATCH_WORKSPACE_ID));
  const canUsage = $derived(auth.can('usage', 'view'));
  const usageWs = $derived(ws.currentId ?? SCRATCH_WORKSPACE_ID);
  const manualSort = $derived(!multiWorkspace && sessionOrder.mode === 'manual');
  const tokensSort = $derived(!multiWorkspace && sessionOrder.mode === 'tokens' && canUsage && sessionUsage.available);
  // The 30-day rollup feeds the Tokens sort only; polled while it is on.
  $effect(() => { if (!tokensSort) return; const wid = usageWs; const p = pollWhileVisible(() => sessionUsage.loadWorkspace(wid), { ms: 60_000 }); const stopSync = syncPollerWithPageActive(p, isPageActive); return () => { stopSync(); p.stop(); }; });

  const stale = $derived(events.state !== 'connected');
  const workspaceNames = $derived(new Map(ws.workspaces.map((w) => [w.id, w.name])));
  const wsName = (id: string | null | undefined): string =>
    id === SCRATCH_WORKSPACE_ID || !id ? 'No workspace' : (workspaceNames.get(id) ?? 'Workspace');
  const isThread = (s: Session): boolean => !!rt && !!rt.get(s.id);

  const ownPtyRows = $derived(
    manualSort ? applyOrder(ws.plainAgentSessions, sessionOrder.order)
      : tokensSort ? applyTokenOrder(ws.plainAgentSessions, sessionUsage.tokensFor(usageWs))
        : ws.plainAgentSessions,
  );
  // The current workspace's terminals, scratch, and the other workspaces'
  // foreground terminals when All workspaces is on.
  const ptyRows = $derived([
    ...ownPtyRows, ...ws.scratchSessions, ...(multiWorkspace ? ws.otherAgentSessions : []),
  ]);
  const scope = (s: Session): boolean =>
    multiWorkspace || s.workspace_id === ws.currentId || s.workspace_id === SCRATCH_WORKSPACE_ID;
  const scopedThreadRows = $derived(rt ? rt.rows().filter((s) => isForeground(s) && scope(s)) : []);
  const threadRows = $derived(visibleInboxThreads(scopedThreadRows, hideThreads));
  // After reload the session row only says it is waiting. Use the same
  // bounded, deduplicated request-kind lookup as the Threads inbox.
  $effect(() => {
    for (const row of threadRows) {
      if (row.meta?.runtime_waiting === true) untrack(() => ensurePendingKinds(row.id));
    }
  });
  const hiddenThreadCount = $derived(hideThreads ? scopedThreadRows.length : 0);

  function stateOf(s: Session, forDisplay = true) {
    return nav && isThread(s)
      ? (forDisplay ? nav.threadRowState(s) : nav.threadLastKnownState(s))
      : sessionState(s, ws.statusMap[s.id] ?? s.status, ws.needsYou[s.id] === true, { stale: forDisplay && stale });
  }
  const unread = (s: Session): boolean => ws.unread[s.id] === true && ws.activeSessionId !== s.id;
  const classOf = (s: Session, state = stateOf(s, false)) =>
    nav && isThread(s) ? nav.threadClass(s, unread(s), state) : inboxClass(state.key, unread(s));
  /** A thread's pending requests' kinds (Approval vs Question in its word). */
  const kindsOf = (s: Session): string[] => (isThread(s) ? pendingKinds(s.id) : []);
  const repoByPath = $derived(buildRepoPathMap(git.allRepos, git.repos));
  const branchOf = (s: Session): string | null =>
    sessionBranch(s, repoByPath, (id) => git.statusById[id]?.branch ?? null);
  const matchesText = $derived(sessionMatcher(query, wsName, branchOf));
  const matches = (s: Session): boolean =>
    ws.workingReveal ? ws.workingSessionIds.has(s.id) : (!ws.needsYouFilter || classOf(s) === 'needs') && matchesText(s);

  // Use last-known state for ordering. Reconnecting changes the row's display
  // hint, not its position or group.
  // Sort independently of the query so typing never repeats timestamp parsing,
  // workspace comparisons, or status bucketing.
  const groups = $derived(groupAgentSessions(
    [...ptyRows, ...threadRows],
    (s) => {
      const state = stateOf(s, false);
      return sessionListStatus(state.key, classOf(s, state));
    },
    grouping,
    ws.currentId,
    manualSort || tokensSort,
    (id) => wsName(id),
  ));
  const inbox = $derived(isFiltering() ? filterInboxGroups(groups, matches) : groups);
  const matchedCount = $derived(inbox.reduce((count, group) => count + group.sessions.length, 0));
  function orderRows(sessions: readonly Session[]) {
    // Most groups have no workers. Manual order also intentionally ignores
    // parent links. In both cases the rows are already in display order.
    if (manualSort || !sessions.some(delegatedParentId)) {
      return sessions.map((session) => ({ session, child: false }));
    }
    const position = new Map(sessions.map((s, index) => [s.id, index]));
    return inboxOrder(sessions, (s) => position.get(s.id) ?? 0, delegatedParentId);
  }
  const orderedInbox = $derived(inbox.map((group) => ({ ...group, rows: orderRows(group.sessions) })));
  const visibleInboxIds = $derived(new Set(orderedInbox.flatMap((g) => (isCollapsed(g) ? [] : g.rows.map(({ session }) => session.id)))));
  const hiddenWorking = $derived(hiddenWorkingCount(ws.workingSessions, visibleInboxIds));
  const pausedFilterHint = $derived(pausedFilterDescription(ws.workingReveal));
  // Short-circuit historyRows while History fold is closed so long archived lists cost zero per delta.
  const allHistoryRows = $derived.by(() => {
    if (!agentsInboxState.historyOpen) return [] as Session[];
    const archivedThreads = hideThreads || !rt ? [] : rt.rows(true).filter((s) => isForeground(s) && scope(s));
    return [...ws.archivedAgentSessions, ...archivedThreads];
  });
  const historyRows = $derived(allHistoryRows.filter(matches));
  const telegram = $derived(ws.telegramSessions.filter(matches));
  const slack = $derived(ws.slackSessions.filter(matches));

  const own = (s: Session): boolean => s.workspace_id === ws.currentId || s.workspace_id === SCRATCH_WORKSPACE_ID;
  const canSelect = (s: Session): boolean => !isThread(s) && ws.canEditSession(s);
  // Outside selection mode stop at the first editable row. Leave the full
  // visible order and its ID set lazy until the person starts selecting.
  const canStartSelection = $derived(
    orderedInbox.some((group) => !isCollapsed(group) && group.rows.some(({ session }) => canSelect(session)))
      || historyRows.some(canSelect),
  );
  const selectable = $derived(
    [...orderedInbox.flatMap((group) => isCollapsed(group) ? [] : group.rows.map(({ session }) => session)), ...(agentsInboxState.historyOpen ? historyRows : [])]
      .filter(canSelect),
  );
  const selectableIds = $derived(selectable.map((s) => s.id));
  const selIds = $derived(selectableIds.filter((id) => sel.has(id)));
  const archivedIds = $derived(new Set(ws.archivedAgentSessions.map((a) => a.id)));
  const liveSel = $derived(selIds.filter((id) => !archivedIds.has(id)));
  const tileSel = $derived(selectable.filter((s) => sel.has(s.id) && own(s) && !s.archived).map((s) => s.id));
  $effect(() => {
    if (!sel.active) return;
    const visible = new Set(selectableIds);
    untrack(() => sel.prune((id) => visible.has(id)));
  });
  // A failed batch must shrink with the selection, never grow again when a
  // filter is cleared. Successful rows have already left the eligible set.
  $effect(() => {
    if (!bulkFailed) return;
    const checked = new Set(bulkFailed.action === 'archive' ? liveSel : selIds);
    const ids = bulkFailed.ids.filter(id => checked.has(id));
    if (!ids.length) bulkFailed = null;
    else if (ids.length !== bulkFailed.ids.length) bulkFailed = { ...bulkFailed, ids };
  });
  function setSelectMode(on: boolean): void {
    if (on) sel.start();
    else {
      if (document.activeElement?.closest('.ai-selection')) searchEl?.focus();
      sel.stop();
      bulkFailed = null;
    }
  }
  function askClose(ids: string[], permanent: boolean): Promise<boolean> {
    const titleById = new Map(selectable.map((s) => [s.id, s.title]));
    const titles = ids.map((id) => titleById.get(id) ?? id);
    const working = ids.filter((id) => ws.isAgentMidTurn(id)).length;
    const { message, ...opts } = closeConfirm({ titles, working, permanent });
    return confirmer.ask(message, opts);
  }
  async function runBulkAction(action: 'archive' | 'delete', ids: string[], skipConfirm: boolean): Promise<void> {
    if (ids.length === 0 || bulkBusy) return;
    if (!skipConfirm) {
      const needAsk = action === 'delete' || ids.some((id) => ws.isAgentMidTurn(id));
      if (needAsk && !(await askClose(ids, action === 'delete'))) return;
    }
    // A live status update can remove a row while the confirmation is open.
    const checked = new Set(action === 'archive' ? liveSel : selIds);
    if (!sel.active || ids.some(id => !checked.has(id))) {
      toasts.info('Selection changed', `Review the selected sessions before trying to ${action} them again.`);
      return;
    }
    bulkBusy = true;
    try {
      const failures = action === 'archive' ? await ws.archiveSessions(ids) : await ws.killSessions(ids);
      checkOpenTabs(true);
      if (failures > 0) {
        if (sel.active) bulkFailed = { action, ids };
        return;
      }
      bulkFailed = null;
      setSelectMode(false);
    } finally { bulkBusy = false; }
  }
  const archiveSelected = (): Promise<void> => runBulkAction('archive', liveSel, false);
  const deleteSelected = (): Promise<void> => runBulkAction('delete', selIds, false);
  const retryBulkFailed = (): void => { if (bulkFailed) void runBulkAction(bulkFailed.action, bulkFailed.ids, true); };
  function tileSelected(): void {
    if (tileSel.length === 0) return;
    ws.tileSessions(tileSel);
    setSelectMode(false);
  }

  // ── Manual order: drag rows (pointer only; the menu has "Move to top"). The
  // first drag implies Manual, seeded from the order as shown. ──────────────
  const dragOn = $derived(!multiWorkspace && !query.trim() && !sel.active && !ws.needsYouFilter && !ws.workingReveal && !viewport.isPhone);
  const shownOwn = (): string[] =>
    (manualSort || tokensSort ? ownPtyRows : byRecent(ownPtyRows)).map((x) => x.id);
  let dragId = $state<string | null>(null);
  let dragOver = $state<string | null>(null);
  const ownIds = $derived(new Set(ws.plainAgentSessions.map((s) => s.id)));
  function dragFor(s: Session) {
    if (!dragOn || !ownIds.has(s.id)) return null;
    return {
      over: dragOver === s.id,
      onstart: (e: DragEvent) => {
        dragId = s.id;
        e.dataTransfer?.setData('text/plain', s.id);
        if (e.dataTransfer) e.dataTransfer.effectAllowed = 'move';
      },
      onover: (e: DragEvent) => {
        if (!dragId || dragId === s.id) return;
        e.preventDefault();
        dragOver = s.id;
      },
      onleave: () => {
        if (dragOver === s.id) dragOver = null;
      },
      ondrop: (e: DragEvent) => {
        e.preventDefault();
        if (dragId && dragId !== s.id) sessionOrder.dragTo(shownOwn(), dragId, s.id);
        dragId = dragOver = null;
      },
      onend: () => (dragId = dragOver = null),
    };
  }

  // ── Row actions ────────────────────────────────────────────────────────
  // A lazily mounted terminal must not steal focus midway through a search
  // or keyboard walk. Opening a row hands focus to its pane as usual.
  let browsing = $state(false);
  function open(e: MouseEvent, s: Session): void {
    if (sel.active && canSelect(s)) return sel.click(e, s.id, selectableIds);
    browsing = false;
    // A thread opens (or focuses) as a chat pane here; ⌘-click takes it to Threads.
    if (isThread(s) && (e.metaKey || e.ctrlKey)) return router.go(`threads/${s.id}`);
    if (isThread(s)) {
      if (s.workspace_id && s.workspace_id !== ws.currentId && s.workspace_id !== SCRATCH_WORKSPACE_ID) {
        void ws.openInWorkspace(s.workspace_id, s.id, 'thread');
      } else {
        ws.openSession(s.id, 'thread');
        ws.navigateToSession(s.id);
      }
    } else if (s.archived) void ws.unarchiveAndOpen(s.id).catch((err) => toastError('Couldn’t reopen the session', err));
    else if (s.workspace_id !== ws.currentId && s.workspace_id !== SCRATCH_WORKSPACE_ID) void ws.openInWorkspace(s.workspace_id, s.id);
    else if (e.metaKey || e.ctrlKey) ws.openInSplit(s.id);
    else ws.navigateToSession(s.id);
  }
  async function rename(s: Session): Promise<void> {
    if (isThread(s) || !ws.canEditSession(s)) return;
    const next = await confirmer.promptText('Session name', { title: 'Rename session', initial: s.title, confirmLabel: 'Rename' });
    if (next?.trim() && next.trim() !== s.title) await ws.renameSession(s.id, next.trim()).catch((e) => toastError('Couldn’t rename the session', e));
  }
  function rowMenu(e: MouseEvent, s: Session): void {
    e.preventDefault();
    const revealItems = workingRevealRowMenuItems(ws, hiddenWorking, isFiltering());
    if (isThread(s)) {
      const other = !!s.workspace_id && s.workspace_id !== ws.currentId && s.workspace_id !== SCRATCH_WORKSPACE_ID;
      // Here first (open beside the terminals), then Threads; the rest is the thread's own menu.
      const here: MenuItem[] = [
        ...revealItems,
        ...(other ? [] : [{ label: 'Open beside', icon: 'split' as const, action: () => void ws.openInSplit(s.id, 'thread') }]),
        { label: 'Open in Threads', icon: 'threads' as const, action: () => router.go(`threads/${s.id}`) },
        { separator: true },
      ];
      // Threads' Active / History tidy changes nothing in this list: Close thread is the way to History here.
      const drop = new Set(['Open beside', 'Move to History', 'Move back to Active']);
      void import('../threads/runtime/runtimeMenu').then((m) => ctxMenu.show(e, [...here, ...m.runtimeThreadMenu(s.id).filter((i) => !drop.has(i.label ?? ''))])); // ui-guards: allow — a thread's own menu
      return;
    }
    const edit = ws.canEditSession(s);
    const other = s.workspace_id !== ws.currentId && s.workspace_id !== SCRATCH_WORKSPACE_ID;
    const status = ws.statusMap[s.id] ?? s.status;
    const items: MenuItem[] = [
      ...revealItems,
      ...(s.archived
        ? edit
          ? [
              { label: 'Unarchive', icon: 'refresh' as const, action: () => void ws.unarchiveSession(s.id) },
              { label: 'Delete…', icon: 'trash' as const, danger: true as const, action: () => void ws.requestDeleteSession(s.id) },
            ]
          : []
        : [
            // Session · Share · Danger — the tab and pane menus' order.
            ...(edit ? [{ label: 'Rename…', icon: 'edit' as const, action: () => void rename(s) }] : []),
            ...(other ? [] : [{ label: 'Open beside', icon: 'split' as const, action: () => void ws.openInSplit(s.id) }]),
            ...(s.cwd ? [{ label: 'Copy folder path', icon: 'copy' as const, action: () => void copyWithToast(s.cwd!, 'folder path') }] : []),
            ...(manualSort && ownIds.has(s.id)
              ? [{ label: 'Move to top', icon: 'arrowUp' as const, action: () => { const ids = shownOwn(); sessionOrder.dragTo(ids, s.id, ids[0]); } }]
              : []),
            { separator: true as const },
            ...(other ? [] : [{ label: 'Share…', icon: 'share' as const, action: () => (shareId = s.id) }]),
            ...(other ? [] : popoutItems(`agents/${s.id}`, s.title)),
            ...(edit
              ? [
                  { separator: true as const },
                  ...(s.kind === 'agent' && (status === 'running' || status === 'working')
                    ? [{ label: 'Restart session', icon: 'refresh' as const, action: () => void ws.requestRestart(s.id) }]
                    : []),
                  { label: 'Archive', icon: 'archive' as const, action: () => void ws.requestArchive(s.id).catch((err: unknown) => toastError('Couldn’t archive the session', err)) },
                  { label: 'Delete…', icon: 'trash' as const, danger: true as const, action: () => void ws.requestDeleteSession(s.id) },
                ]
              : []),
          ]),
    ];
    const home = s.workspace_id && s.workspace_id !== SCRATCH_WORKSPACE_ID ? s.workspace_id : ws.currentId;
    items.push(
      { separator: true },
      home ? { label: `New session in “${wsName(home)}”…`, icon: 'plus', action: () => void newSessionIn(home) } : { label: 'New session…', icon: 'plus', action: () => (ui.newSessionOpen = true) },
      { label: 'New session (no workspace)…', icon: 'home', action: newScratchSession },
    );
    ctxMenu.show(e, items);
  }

  const sortLabel = $derived((hideThreads ? 'threads hidden · ' : '') + (grouping === 'single'
    ? sessionOrder.mode === 'manual' ? 'Manual order' : sessionOrder.mode === 'tokens' ? 'Sorted by tokens' : 'Recent first'
    : grouping === 'none' ? 'Recent first' : `Grouped by ${SESSION_GROUPING_LABELS[grouping].toLowerCase()}`));
  function sortMenu(e: MouseEvent): void {
    const order: MenuItem[] = multiWorkspace
      ? (Object.keys(SESSION_GROUPING_LABELS) as SessionGrouping[]).map((groupBy) => ({
          label: `Group by ${SESSION_GROUPING_LABELS[groupBy]}`,
          checked: grouping === groupBy,
          action: () => agentsInboxState.patchPreferences({ groupBy }),
        }))
      : [
          { label: 'Sort: Recent', checked: sessionOrder.mode === 'recent', action: () => sessionOrder.setMode('recent') },
          { label: 'Sort: Manual (drag rows)', checked: manualSort, action: () => sessionOrder.setMode('manual', byRecent(ws.plainAgentSessions).map((x) => x.id)) },
          ...(canUsage ? [{ label: 'Sort: Tokens (most first, 30 days)', checked: sessionOrder.mode === 'tokens', action: () => sessionOrder.setMode('tokens') }] : []),
          { label: 'Reset to recent', icon: 'refresh', disabled: sessionOrder.mode === 'recent', action: () => sessionOrder.reset() },
        ];
    const revealSortItems = typeof workingRevealSortMenuItems === 'function' ? workingRevealSortMenuItems(ws) : [];
    ctxMenu.showAt(e.currentTarget as HTMLElement, [
      ...revealSortItems,
      { label: 'This workspace', checked: !ws.allWorkspaces, action: () => ws.setAllWorkspaces(false) },
      { label: 'All workspaces', checked: ws.allWorkspaces, action: () => ws.setAllWorkspaces(true) },
      { label: 'Only what needs you', checked: ws.needsYouFilter, action: () => { if (ws.workingReveal) ws.dismissWorkingReveal(); ws.needsYouFilter = !ws.needsYouFilter; } },
      { label: 'Hide threads', checked: hideThreads, title: 'Show only terminal sessions in Agents', action: () => agentsInboxState.setHideThreads(!hideThreads) },
      { separator: true },
      ...order,
    ]);
  }
  let searchEl = $state<HTMLInputElement | null>(null);
  let listsEl = $state<HTMLDivElement | null>(null);
  function onSearchKeydown(e: KeyboardEvent): void {
    // Keep the candidate picker in charge, including Escape in select mode.
    if (e.isComposing || e.keyCode === 229) return e.stopPropagation();
    if (e.key === 'Escape') {
      e.preventDefault();
      if (query) agentsInboxState.query = '';
      else if (ws.workingReveal) ws.restoreWorkingReveal();
      else searchEl?.blur();
    } else if (e.key === 'ArrowDown') {
      e.preventDefault();
      listsEl?.querySelector<HTMLElement>('.tr-main')?.focus();
    } else if (e.key === 'Enter') {
      // A recent delegated worker can bring its parent to the top. Enter
      // follows the displayed row, just like ArrowDown followed by Enter.
      const first = orderedInbox.find((g) => !isCollapsed(g))?.rows[0]?.session;
      if (first) {
        e.preventDefault();
        open(new MouseEvent('click'), first);
      }
    }
  }
  function onListKeydown(e: KeyboardEvent): void {
    if (!manualSort || !e.altKey || e.metaKey || e.ctrlKey || e.shiftKey) return;
    if (e.key !== 'ArrowUp' && e.key !== 'ArrowDown') return;
    const rowEl = (e.target as HTMLElement | null)?.closest<HTMLElement>('[data-session-id]');
    const sid = rowEl?.dataset.sessionId;
    if (!sid || !ownIds.has(sid)) return;
    const ids = shownOwn();
    const idx = ids.indexOf(sid);
    const nextIdx = idx + (e.key === 'ArrowUp' ? -1 : 1);
    if (idx < 0 || nextIdx < 0 || nextIdx >= ids.length) return;
    e.preventDefault();
    sessionOrder.dragTo(ids, sid, ids[nextIdx]);
  }
  function clearSearch(): void {
    agentsInboxState.query = '';
    searchEl?.focus();
  }
  function clearFilters(): void {
    if (ws.workingReveal) { ws.restoreWorkingReveal(); return; }
    ws.needsYouFilter = false;
    clearSearch();
  }
  let refreshing = $state(false);
  let failedThreadScope = $state<string | null>(null);
  const staleThreads = $derived(!hideThreads && failedThreadScope === usageWs && (!rt || !!rt.loadErrors[usageWs]));
  const staleGroups = $derived([multiWorkspace && ws.otherWsStale && 'other workspaces', staleThreads && 'threads'].filter(Boolean).join(' and '));

  async function refreshThreads() {
    const scope = usageWs;
    try {
      if (!rt) {
        const [m, n] = await startThreadFeeds();
        if (hideThreads) return;
        rt = m.runtimeThreads;
        nav = n;
      }
      await rt.loadAll({ force: true, workspaces: [scope] });
      failedThreadScope = null;
    } catch {
      failedThreadScope = scope;
    }
  }
  async function refreshInbox() {
    if (refreshing) return;
    refreshing = true;
    try {
      await Promise.all([ws.refreshSessions(), multiWorkspace && ws.refreshOtherSessions(), !hideThreads && refreshThreads()]);
    } finally {
      refreshing = false;
    }
  }
  // ⋯ after "Hide Sessions ⌘B" (the pane adds it).
  const Overview = lazyComponent(() => import('./SessionOverview.svelte'));
  let overviewOpen = $state(false);
  const overviewRows = $derived(overviewOpen ? sessionOverview([...ptyRows, ...threadRows], s => {
    const state = stateOf(s, false);
    const kind = classOf(s, state);
    const status = state.key === 'suspended' ? state.label : sessionWord(state, { unread: unread(s), kinds: kindsOf(s) }).word;
    return { kind, status: kind === 'needs' && !['Question', 'Approval'].includes(status) ? 'Needs you' : status,
      parentId: delegatedParentId(s), workspace: wsName(s.workspace_id),
      stale: stale || (isThread(s) ? staleThreads : own(s) ? !!ws.sessionsError : ws.otherWsStale) };
  }) : []);
  function paneMenu(): MenuItem[] {
    return [
      { label: 'Session overview…', icon: 'grid', disabled: sel.active, action: () => (overviewOpen = true) },
      { label: 'Refresh sessions', icon: 'refresh', disabled: refreshing, action: () => void refreshInbox() },
      ...(tileMenuItem ? [tileMenuItem, { separator: true }] : []),
      { label: 'New session (no workspace)…', icon: 'home', action: newScratchSession },
      { label: 'Usage', icon: 'chart', action: () => router.go('usage') },
      { label: 'Add workspace…', icon: 'folder', action: () => (ui.newWorkspaceOpen = true) },
      { label: 'Removed workspaces…', icon: 'archive', action: () => (removedOpen = true) },
    ];
  }
  // The selection bar's ⋯: Tile and Delete (Archive is its one button).
  function selectionMenu(): MenuItem[] {
    return [
      { label: 'Tile', icon: 'grid', disabled: tileSel.length < 2, action: tileSelected },
      { label: 'Delete…', icon: 'trash', danger: true, disabled: selIds.length === 0, action: () => void deleteSelected() },
    ];
  }
  // Preserve the inbox's control IDs while the shared bar owns the buttons.
  function selectionTestIds(bar: HTMLElement): void {
    void tick().then(() => {
      bar.querySelector('button[aria-haspopup="menu"]')?.setAttribute('data-testid', 'agents-select-more');
      bar.querySelector('button[aria-keyshortcuts="Escape"]')?.setAttribute('data-testid', 'agents-select-done');
    });
  }
  function toggleHistory(): void {
    agentsInboxState.historyOpen = !agentsInboxState.historyOpen;
  }
  function loadArchived(more: boolean): void {
    // The workspace store owns errors and clears them on selection change.
    // The effect stays paused until an explicit retry.
    void ws.loadArchived(more).catch(() => {});
  }
</script>

{#snippet row(s: Session, showWorkspace = true, child = false)}
  {@const thread = isThread(s)}
  {@const other = s.workspace_id !== ws.currentId && s.workspace_id !== SCRATCH_WORKSPACE_ID}
  {@const staleRow = thread ? staleThreads : other ? ws.otherWsStale : !!ws.sessionsError}
  {@const st = stateOf(s)}
  {@const groupingState = st.key === 'stale' && grouped ? stateOf(s, false) : st}
  {@const word = s.archived ? { word: 'Stopped', tone: '' as const }
    : staleRow ? { word: 'Stale', tone: '' as const }
    : st.key === 'suspended' ? { word: st.label, tone: '' as const }
    : sessionWord(st, { unread: unread(s), kinds: kindsOf(s) })}
  {@const cls = s.archived ? 'rest' : classOf(s, groupingState)}
  <AgentsInboxRow
    session={s}
    {child}
    project={showWorkspace && (ws.allWorkspaces || s.workspace_id !== ws.currentId) ? wsName(s.workspace_id) : null}
    status={word}
    strong={!staleRow && (cls === 'needs' || cls === 'done')}
    kind={s.archived ? 'archived' : thread ? 'chat' : 'terminal'}
    branch={s.archived ? null : branchOf(s)}
    selected={!sel.active && ws.activeSessionId === s.id && router.module !== 'threads'}
    inPane={ws.panes.includes(s.id)}
    tip={[s.title, st.hint ?? st.label, s.cwd].filter(Boolean).join('\n')}
    stateKey={s.archived ? 'archived' : staleRow ? 'stale' : st.key}
    select={sel.active && canSelect(s) ? { on: true, checked: sel.has(s.id), ontoggle: () => sel.toggle(s.id) } : null}
    drag={dragFor(s)}
    onclick={(e) => open(e, s)}
    onmenu={(e) => rowMenu(e, s)}
    onrename={() => void rename(s)}
    close={!s.archived && !thread && ws.canEditSession(s) ? { title: ws.closeTabTitle(s.id, 'session'), onclose: () => void ws.requestCloseTab(s.id) } : null}
  />
{/snippet}

{#snippet selectionBar()}
  <div class="ai-selection" data-preserve-focus {@attach selectionTestIds}>
    <SelectionBar count={selIds.length} total={selectableIds.length} noun="session" testid="agents-select-tools"
      onall={() => sel.all(selectableIds)} onclear={() => sel.clear()}
      action={{ label: 'Archive', disabled: !liveSel.length || bulkBusy, testid: 'agents-archive-selected', onclick: () => void archiveSelected() }}
      menu={selectionMenu} ondone={() => setSelectMode(false)} />
  </div>
{/snippet}

<ListPane
  name="Sessions"
  count={ptyRows.length + threadRows.length}
  primary={viewport.navDrawer ? { icon: 'plus', label: 'New session (⌘T)', onclick: () => (ui.newSessionOpen = true), testid: 'agents-inbox-new' } : undefined}
  menu={paneMenu}
  onrefresh={sel.active ? undefined : refreshInbox}
  selection={sel.active ? selectionBar : undefined}
  loading={ws.sessionsLoading && ptyRows.length === 0 && threadRows.length === 0}
  rows=".tr-main"
  testid="agents-inbox"
>
  {#snippet searchRow()}
    <div class="side-search ai-search" data-preserve-focus={browsing || undefined} onfocusin={() => (browsing = true)}>
      <Icon name="search" size={14} />
      <input bind:this={searchEl} type="search" dir="auto" bind:value={agentsInboxState.query} oninput={() => { if (ws.workingReveal && agentsInboxState.query) ws.dismissWorkingReveal(); }} placeholder={ws.workingReveal && pausedFilterHint ? `Filter paused (${pausedFilterHint})…` : 'Filter sessions…'} aria-label="Search sessions, branches, workspaces" data-testid="agents-search" onkeydown={onSearchKeydown} />
      {#if query}
        <button type="button" class="icon-btn ai-tool" aria-label="Clear search" title="Clear search" onclick={clearSearch}><Icon name="x" size={12} /></button>
      {/if}
      {#if sel.active || canStartSelection}
        <button type="button" class="icon-btn ai-tool" class:on={sel.active} aria-pressed={sel.active} aria-label="Select sessions" title={sel.active ? 'Done selecting' : 'Select sessions to tile, archive or delete'} data-testid="agents-select-toggle" onclick={() => setSelectMode(!sel.active)}>
          <Icon name={sel.active ? 'check' : 'square'} size={14} />
        </button>
      {/if}
      <button type="button" class="icon-btn ai-tool" class:on={ws.allWorkspaces || sessionOrder.mode !== 'recent' || ws.needsYouFilter || hideThreads || !!ws.workingReveal} aria-haspopup="menu" aria-label="Show and sort sessions" title="Showing {ws.allWorkspaces ? 'all workspaces' : 'this workspace'} · {sortLabel}" data-testid="agents-sort-toggle" onclick={sortMenu}>
        <Icon name="filter" size={14} />
      </button>
    </div>
  {/snippet}
  {#snippet filterRow()}
    <AgentsInboxWorkspace onremoved={() => (removedOpen = true)} />
  {/snippet}
  {#snippet footer()}
    {#if meterReady}
      <LazyMount lazy={UsageMeter} what="usage" variant="compact" quiet props={{ session: ws.getSession(ws.activeSessionId) ?? null, onopen: () => router.go('usage'), quiet: true }} />
    {/if}
  {/snippet}

  <div class="ai-lists" class:grouped bind:this={listsEl} onkeydown={onListKeydown} role="presentation"
    data-preserve-focus={browsing || undefined} onfocusin={() => (browsing = true)}>
    {#if staleGroups}
      <LoadState variant="compact" what={staleGroups} loading={refreshing} error="Status may be stale." onretry={refreshInbox} />
    {/if}
    {#if bulkFailed && sel.active}
      <div data-testid="agents-bulk-retry-bar">
        <LoadState variant="compact" what="selected sessions" loading={bulkBusy}
          errorTitle={`Couldn’t ${bulkFailed.action} ${plural(bulkFailed.ids.length, 'session')}`}
          error="Retry applies only to checked sessions that failed." empty onretry={retryBulkFailed} />
      </div>
    {/if}
    {#if ws.workingReveal}
      <AgentsWorkingRevealBar reveal={ws.workingReveal} count={matchedCount} onrestore={(opts) => void ws.restoreWorkingReveal(opts)} />
    {:else if isFiltering()}
      {@const summary = `${ws.needsYouFilter ? 'Only what needs you · ' : ''}${matchedCount} of ${plural(ptyRows.length + threadRows.length, 'session')}`}
      <div class="ai-filter-note">
        <span use:announceShown={summary} data-testid="agents-match-count">{summary}</span>
        <button type="button" class="btn small ghost" onclick={clearFilters}>Clear</button>
      </div>
    {/if}
    {#if hideThreads}
      {@const caption = `${hiddenThreadCount > 0 ? `${plural(hiddenThreadCount, 'thread')} hidden` : 'Threads hidden'} · History filtered too`}
      <div class="ai-filter-note ai-history-note" data-testid="agents-hide-threads-note">
        <span class="ellipsis" title={caption}>{caption}</span>
        <button type="button" class="btn small ghost" data-testid="agents-show-threads" onclick={() => agentsInboxState.setHideThreads(false)}>Show</button>
      </div>
    {/if}
    <div class="ai-list" data-testid="agents-list">
      {#each orderedInbox as group (group.kind + ':' + group.key)}
        {#if group.kind === 'workspace'}
          {@const name = wsName(group.key)}
          {@const expanded = !isCollapsed(group)}
          <div class="ai-ws-group">
            <InboxFold
              label={name}
              count={group.sessions.length}
              {expanded}
              sticky
              folder
              testid={`agents-workspace-${group.key}`}
              ontoggle={isFiltering() ? undefined : () => toggleWorkspace(group.key)}
            >
              {#snippet leading()}<ProjectBadge {name} />{/snippet}
              {#if expanded}
                <WindowedRows items={group.rows} keyOf={(r) => r.session.id} rowSel="[data-session-id]" min={40} rowH={50} overscan={8}>{#snippet render({ session: s, child })}<div data-session-id={s.id}>{@render row(s, false, child)}</div>{/snippet}</WindowedRows>
              {/if}
            </InboxFold>
            <button type="button" class="icon-btn ai-ws-new reveal-on-hover" aria-label="New session in {name}" title="New session in {name}" onclick={() => (group.key === SCRATCH_WORKSPACE_ID ? newScratchSession() : void newSessionIn(group.key))}><Icon name="plus" size={12} /></button>
          </div>
        {:else if group.kind === 'status'}
          <InboxFold label={SESSION_LIST_STATUS_LABELS[group.key]} count={group.sessions.length} sticky>
            <WindowedRows items={group.rows} keyOf={(r) => r.session.id} rowSel="[data-session-id]" min={40} rowH={50} overscan={8}>{#snippet render({ session: s, child })}<div data-session-id={s.id}>{@render row(s, true, child)}</div>{/snippet}</WindowedRows>
          </InboxFold>
        {:else}
          <WindowedRows items={group.rows} keyOf={(r) => r.session.id} rowSel="[data-session-id]" min={40} rowH={50} overscan={8}>{#snippet render({ session: s, child })}<div data-session-id={s.id}>{@render row(s, true, child)}</div>{/snippet}</WindowedRows>
        {/if}
      {:else}
        {#if ws.workingReveal}
          <div class="ai-empty">
            <p>No agents working right now</p>
            <button type="button" class="btn small ghost" onclick={() => ws.restoreWorkingReveal()}>{hasPausedFilter(ws.workingReveal) ? 'Restore filter' : 'Show all sessions'}</button>
          </div>
        {:else if isFiltering()}
          <div class="ai-empty">
            <p>No sessions match</p>
            <button type="button" class="btn small ghost" onclick={clearFilters}>Clear filter</button>
          </div>
        {/if}
      {/each}
    </div>
    {#if telegram.length > 0}
      <InboxFold label="Telegram" count={telegram.length} expanded={agentsInboxState.telegramOpen} ontoggle={() => (agentsInboxState.telegramOpen = !agentsInboxState.telegramOpen)}>
        {#if agentsInboxState.telegramOpen}{#each telegram as s (s.id)}{@render row(s)}{/each}{/if}
      </InboxFold>
    {/if}
    {#if slack.length > 0}
      <InboxFold label="Slack" count={slack.length} expanded={agentsInboxState.slackOpen} ontoggle={() => (agentsInboxState.slackOpen = !agentsInboxState.slackOpen)}>
        {#if agentsInboxState.slackOpen}{#each slack as s (s.id)}{@render row(s)}{/each}{/if}
      </InboxFold>
    {/if}
    {#if ws.hasArchived || ws.archivedError || historyRows.length > 0}
      <InboxFold label="History" ariaLabel="Archived sessions" count={ws.archivedLoaded ? historyRows.length : undefined} expanded={agentsInboxState.historyOpen} testid="archived-toggle" ontoggle={toggleHistory}>
        {#if agentsInboxState.historyOpen}
          <div class="ai-list" data-testid="agents-history-list">
            {#each historyRows as s (s.id)}
              {@render row(s)}
            {/each}
            {#if ws.archivedError}
              <LoadState what="archived sessions" variant="compact" error={ws.archivedError} empty onretry={() => void loadArchived(ws.archivedLoaded)} />
            {:else if ws.archivedLoading}
              <Skeleton rows={2} height={48} label="archived sessions" />
            {:else if ws.archivedLoaded && historyRows.length === 0}
              <p class="ai-empty">
                {#if isFiltering()}
                  No matches in {plural(allHistoryRows.length, 'loaded archived session')}.{ws.archivedHasMore ? ' Load more to search older history.' : ''}
                {:else}
                  Sessions you archive appear here.
                {/if}
              </p>
            {/if}
            {#if !ws.archivedError && !ws.archivedLoading && ws.archivedHasMore}
              {#if isFiltering() && historyRows.length > 0}
                <p class="ai-history-scope">Searched {plural(allHistoryRows.length, 'loaded archived session')}</p>
              {/if}
              <button type="button" class="btn small ghost ai-more" data-testid="archived-load-more" onclick={() => void loadArchived(true)}>Load more</button>
            {/if}
          </div>
        {/if}
      </InboxFold>
    {/if}
  </div>
</ListPane>

{#if overviewOpen}
  <LazyMount lazy={Overview} what="session overview" quiet onerror={() => (overviewOpen = false)}
    props={{ rows: overviewRows, runtime: rt, hideThreads, multiWorkspace, usageWs, canUsage, refreshing, refresh: refreshInbox,
      onclose: () => (overviewOpen = false), onopen: (s: Session) => { overviewOpen = false; open(new MouseEvent('click'), s); } }} />
{/if}
{#if removedOpen}<LazyMount lazy={RemovedWorkspacesChunk} what="removed workspaces" quiet onerror={() => (removedOpen = false)} props={{ onclose: () => (removedOpen = false) }} />{/if}
{#if shareId}
  {@const id = shareId}
  <LazyMount lazy={ShareModalChunk} what="the share dialog" quiet onerror={() => (shareId = null)} props={{ sessionId: id, onclose: () => (shareId = null) }} />
{/if}

<style>
  :global([data-testid='agents-inbox'] .sph-title) { font-size: var(--fs-m); font-weight: 600; }
  .ai-tool { flex: none; }
  .on { background: var(--sel-fill); color: var(--text); }
  .ai-selection { flex: 1; min-inline-size: 0; display: flex; }
  .ai-selection :global(.sel-count .ellipsis) { white-space: normal; line-height: 1.15; }
  .ai-lists { display: flex; flex-direction: column; gap: var(--sp-4); }
  .ai-filter-note { display: flex; align-items: center; justify-content: space-between; gap: 6px; padding: 4px 8px; border-radius: var(--radius-s); background: var(--sel-fill); color: var(--text); font-size: var(--fs-xs); font-variant-numeric: tabular-nums; }
  .ai-history-note { gap: var(--sp-2); padding: 0 var(--sp-2); border-block-end: 1px solid var(--separator); border-radius: 0; background: transparent; color: var(--text-dim); }
  .ai-history-note button { flex: none; padding-inline: var(--sp-2); font-size: inherit; }
  .ai-history-scope { margin: 4px 8px 0; font-size: var(--fs-xs); color: var(--text-dim); font-variant-numeric: tabular-nums; }
  .ai-ws-group { position: relative; }
  .ai-ws-new { position: absolute; inset-block-start: 2px; inset-inline-end: 24px; z-index: var(--z-sticky); width: 22px; height: 22px; }
  @media (pointer: coarse), (max-width: 640px) {
    .ai-ws-group :global(.if-fold.folder), .ai-ws-group :global(.if-head) { min-block-size: 44px; padding-inline-end: 52px; }
    .ai-ws-new { inset-block-start: 0; inset-inline-end: 0; inline-size: 44px; block-size: 44px; opacity: 1; }
  }
  .ai-list { display: flex; flex-direction: column; gap: 2px; }
  .ai-empty { margin: 0; padding: 20px 8px; text-align: start; font-size: var(--fs-s); color: var(--text-dim); display: flex; flex-direction: column; align-items: flex-start; gap: 6px; }
  .ai-empty p { margin: 0; }
  .ai-more { margin: 6px 8px; }
  @media (pointer: coarse) { .ai-tool { inline-size: 44px; block-size: 44px; } }
</style>
