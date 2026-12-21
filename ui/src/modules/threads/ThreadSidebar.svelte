<script lang="ts">
  import { isImeComposing } from '../../lib/safeNum';
  // The Threads list pane (a ListPane, design.md §3): "Threads N" with New
  // thread and ⋯ (Hide · Add project · Pull requests · Settings · Refresh),
  // one search row (search · project filter), then Working and Pinned,
  // then one list across projects — needs you, failed, finished unread, then
  // the most recent (threadInbox.ts) — with workers nested under their lead;
  // "Group by project" (filter menu) brings back the per-project folders.
  // Below: the other modules' groups, folded History, and the footer (usage meter; Back while a stage view is open).
  import Icon from '../../lib/components/Icon.svelte';
  import ComputerSelector from '../../lib/components/ComputerSelector.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import SelectionBar from '../../lib/components/side/SelectionBar.svelte';
  import { historyOrder, keepHistoryPosition } from './historyPosition';
  import { threadInboxScope } from './historyBrowseState.svelte';
  import { worktreeProjects } from './worktreeProjects.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { git } from '../../lib/stores/git.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import type { Session } from '../../lib/api/types';
  import { personalAgentName } from '../../lib/personalAgentBadges';
  import ThreadRowSlot from './ThreadRowSlot.svelte';
  import ThreadSidebarRow from './ThreadSidebarRow.svelte';
  import InboxFold from '../../lib/components/InboxFold.svelte';
  import ThreadHistoryFold from './ThreadHistoryFold.svelte';
  import { canSelectThread, markSelectionDone, setupThreadSelection } from './threadSidebarSelection.svelte';
  import ThreadSidebarFooter from './ThreadSidebarFooter.svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import type { MenuItem } from '../../lib/contextmenu.svelte';
  import { toastError } from '../../lib/toastError';
  import { PullRequestsView, SettingsView, UsageView } from './threadLazy.svelte';
  import { threadRepos } from './threadRepos.svelte';
  import { registry } from '../../lib/commands.svelte';
  import { openAdjacentThread, openNextNeedsYou, THREAD_KEYS, threadNav, threadNeedsYou } from './threadNav.svelte';
  import { flowPresetName, isFlowRootSession, originGroups, threadAncestors, threadOrigin, threadParentId } from './threadOrigins';
  import { inboxOrder, type FamilyRow } from './threadFamilies';
  import { filterFolded, inboxClass, inboxScore, inboxSections, observeThreadRows, splitPinnedFamilies, threadInboxClass, type ActiveSortMode, type InboxSortPreferences, type PinnedSortMode } from './threadInbox';
  import { buildSidebarRenameIndex, inboxSortMenuItems, loadInboxSortPrefs, matchingRenamedThreadIds, orderFamilyRowsByPartition, saveInboxSortPrefs } from './threadSidebarSortAndRename';
  import type { RuntimeProjection } from './runtime/projection';
  import { flowRunState } from './flows/flowRunState.svelte';
  import { setContext, untrack } from 'svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  const isPageActive = usePageActive();
  import { mapLimit } from '../../lib/poll';
  import { inboxLive } from './threadInbox.svelte';
  import { labelProjectFolders } from '../../shell/remoteWorkspaceLabels';
  import { threadMeta } from './threadMeta.svelte';
  import { threadClass, threadRowState } from './threadNav.svelte';
  import {
    isThreadSession,
    indexRepoFolders,
    projectName,
    projectNameFromCwd,
    sessionBranch,
  } from './threadsHelpers';
  import { FilterPopover, FolderPickerModal, HistoryBrowserView, OriginGroupsView, ProjectGroupsView } from './threadLazy.svelte';
  import { threadsChrome } from './threadsChrome.svelte';
  import { pullToRefresh } from '../../lib/pullToRefresh';
  import { asThreadSession, isRuntimeThread, runtimeThreads } from './runtime/runtimeThreads.svelte';
  import { threads } from './threadsStore.svelte';
  import { knownThread, threadSidebarFilters, THREAD_FOLDS, type ThreadFolds } from './threadReveal';
  import { isThreadFamilyFolded, linkedArchivedFlowWorkers } from './threadFamilies';
  import { isThreadActionPinned } from './threadViewPreferences';

  interface Props {
    onselect?: () => void;
    onstartroom: (sessionId: string) => void;
  }
  let { onselect, onstartroom }: Props = $props();

  const search = $derived(threads.sidebarSearch);
  const searchQuery = $derived(search.trim().toLowerCase());
  const searchRepo = $derived(indexRepoFolders(git.repos));
  const worktreeRepo = $derived(git.allRepos.length ? indexRepoFolders([...git.repos, ...git.allRepos]) : searchRepo);
  const onlyNeedsYou = $derived(threadsChrome.onlyNeedsYou);
  const hasFilter = $derived(!!search.trim() || threads.projectFilters.length > 0 || onlyNeedsYou);
  const historyExpanded = $derived(threads.historyExpanded);
  const workingExpanded = $derived(threads.workingExpanded);
  const foldedFamilies = $derived(threads.foldedFamilies);
  const archivedError = $derived(ws.archivedError);
  const inboxKey = $derived(JSON.stringify([threadInboxScope(ws.currentId), threadSidebarFilters()]));
  const ordered = historyOrder();
  let sidebarBodyEl = $state<HTMLDivElement | null>(null);

  async function loadArchived(more = false): Promise<void> {
    try {
      await ws.loadArchived(more);
    } catch { /* The workspace store keeps the error until Retry. */ }
  }

  $effect(() => inboxLive.mount());
  // Pins / History / "seen" live on the thread: hear other devices, move this
  // browser's old local lists over once, and mark the thread in front as seen.
  $effect(() => threadMeta.mount(() => (threads.newDraftMode ? null : threads.focusedSessionId)));
  $effect(() => void threads.migrateLocal());
  $effect(() => threadMeta.markSeen(threads.newDraftMode ? null : threads.focusedSessionId));
  let addingProject = $state(false);

  const homePath = $derived(ws.scratch?.root_path ?? null);
  /** A personal agent's folder is `…/personal/<agent id>`: its threads are
   *  grouped under the agent's NAME (from the thread meta / title), never
   *  the folder's ULID. cwd → name. */
  const agentFolderNames = $derived.by(() => {
    const m = new Map<string, string>();
    for (const s of runtimeThreads.rows(false).concat(runtimeThreads.rows(true))) {
      const name = personalAgentName(s.meta as Record<string, unknown> | undefined, s.title);
      const c = (s.cwd ?? '').replace(/\/+$/, '');
      if (name && c && !m.has(c)) m.set(c, name);
    }
    return m;
  });
  const folderLabel = (cwd: string, fallback?: string): string => agentFolderNames.get(cwd) ?? projectName(cwd, fallback);
  // Id index over live + archived sessions: a delegated worker's parent
  // lookup is O(1) instead of a scan of every session per row.
  const allPool = $derived(new Map([...ws.archivedSessions, ...ws.otherWsSessions, ...ws.sessions].map((s) => [s.id, s] as const)));
  const selection = setupThreadSelection(() => allPool);
  const toggleNeedsYou = () => (threadsChrome.onlyNeedsYou = !threadsChrome.onlyNeedsYou);
  const toggleSelection = () => selection.sel.active ? selection.stop() : selection.sel.start();
  const allLiveThreads = $derived([
    ...[...ws.sessions, ...ws.otherWsSessions].filter((s) => !s.archived && (isThreadSession(s, allPool) || s.meta?.source === 'thread_flow')),
    ...runtimeThreads.rows(),
  ]);

  $effect(() => {
    const id = ws.currentId;
    if (id) void import('./flows/threadFlowsStore.svelte').then(({ threadFlows }) => threadFlows.seedActiveRuns?.(id));
  });

  $effect(() => {
    const roots = allLiveThreads.filter(isFlowRootSession);
    if (roots.length === 0) return;
    const controller = new AbortController();
    untrack(() => void import('./flows/threadFlowsStore.svelte').then(({ threadFlows }) =>
      mapLimit(roots, 3, async (s) => {
        if (!controller.signal.aborted) await threadFlows.ensureForSession(s.workspace_id, s.id);
      }),
    ));
    return () => controller.abort();
  });

  // A worktree thread files under its main checkout (worktreeProjects): learn
  // the worktrees of each repo a thread works in, once per repo.
  $effect(() => {
    const seen = new Set<string>();
    // A busy project may have hundreds of
    // conversations in the same checkout.
    const folders = new Set(allLiveThreads.map((s) => s.cwd));
    for (const cwd of folders) {
      const r = cwd ? worktreeRepo(cwd) : null;
      if (r && !seen.has(r.id)) {
        seen.add(r.id);
        worktreeProjects.ensure(r);
      }
    }
  });

  // Distinct project roots across workspaces, repos and threads for the filter pill.
  const projectOptions = $derived.by(() => {
    const map = new Map<string, { key: string; label: string; cwd: string }>();
    if (ws.current?.root_path) {
      const root = ws.current.root_path.replace(/\/+$/, '');
      map.set(root, { key: root, label: ws.current.name || projectNameFromCwd(root), cwd: root });
    }
    for (const r of git.repos) {
      const rp = r.path.replace(/\/+$/, '');
      if (!map.has(rp) && !worktreeProjects.of(rp)) map.set(rp, { key: rp, label: r.name || projectNameFromCwd(rp), cwd: rp });
    }
    for (const s of allLiveThreads) {
      const c = worktreeProjects.root(s.cwd);
      if (c && !map.has(c)) map.set(c, { key: c, label: folderLabel(c), cwd: c });
    }
    for (const c of threads.extraProjects) {
      if (!map.has(c)) map.set(c, { key: c, label: projectNameFromCwd(c), cwd: c });
    }
    return labelProjectFolders([...map.values()]);
  });

  const activeFilterLabel = $derived.by(() => {
    const keys = threads.projectFilters;
    if (keys.length === 0) return 'All projects';
    if (keys.length > 1) return `${keys.length} projects`;
    return projectOptions.find((p) => p.key === keys[0])?.label ?? folderLabel(keys[0]);
  });

  const revealedId = $derived.by(() => {
    const reveal = threadsChrome.threadReveal;
    return reveal && reveal.id === threads.focusedSessionId && reveal.filters === threadSidebarFilters() ? reveal.id : null;
  });

  // OT-03.10: Independent sort preferences for pinned vs active conversation lists.
  let sortPrefs = $state<InboxSortPreferences>(loadInboxSortPrefs());
  const setPinnedSort = (mode: PinnedSortMode): void => { sortPrefs = { ...sortPrefs, pinnedSort: mode }; saveInboxSortPrefs(sortPrefs); };
  const setActiveSort = (mode: ActiveSortMode): void => { sortPrefs = { ...sortPrefs, activeSort: mode }; saveInboxSortPrefs(sortPrefs); };
  // OT-03.11: Index real file rename records per conversation for former-name search
  // (loads runtimeView projections lazily only when searching to keep page:threads small).
  let searchProjections = $state.raw<Readonly<Record<string, RuntimeProjection | undefined>>>({});
  $effect(() => {
    if (!searchQuery) return;
    let active = true;
    void import('./runtime/runtimeView.svelte').then(({ runtimeViews }) => {
      if (active) searchProjections = runtimeViews.projections;
    });
    return () => { active = false; };
  });
  const renameIndex = $derived(
    searchQuery ? buildSidebarRenameIndex(allLiveThreads, searchRepo, git.statusById, searchProjections) : [],
  );
  const renameMatchIds = $derived(matchingRenamedThreadIds(renameIndex, searchQuery));

  function matchesFilters(s: Session): boolean {
    // Without a filter every row already matches. Reading revealedId here
    // would invalidate and re-sort the entire inbox on each focus change.
    if (!hasFilter) return true;
    // Let a jump from the Monitor show its destination even through an active
    // search. Editing the filters applies them normally again.
    if (revealedId && (revealedId === s.id || focusedParents.has(s.id))) return true;
    const parentId = threadParentId(s);
    const parent = parentId ? liveFlowRoots.get(parentId) : undefined;
    if (!threads.inProjectFilter(s.cwd) && (!parent || !threads.inProjectFilter(parent.cwd))) return false;
    if (onlyNeedsYou && classOf(s) !== 'needs' && !threadNeedsYou(s.id)) return false;
    const q = searchQuery;
    if (!q) return true;
    if (renameMatchIds?.has(s.id)) return true;
    if (s.title.toLowerCase().includes(q) || s.provider.toLowerCase().includes(q) || s.cwd?.toLowerCase().includes(q)) return true;
    const br = sessionBranch(s, searchRepo, git.statusById) ?? '';
    if (br.toLowerCase().includes(q)) return true;
    const proj = folderLabel((s.cwd ?? '').replace(/\/+$/, ''));
    const run = flowRunState.forSession(s.id);
    const familyRoot = parent ?? (parentId && s.meta?.source === 'thread_flow' ? knownThread(parentId) : undefined);
    const preset = run?.presetName ?? flowPresetName(s) ??
      (familyRoot && (flowRunState.forSession(familyRoot.id)?.presetName ?? flowPresetName(familyRoot)));
    const flow = (s.meta?.source === 'thread_flow' || isFlowRootSession(s) || run) ? `flow ${preset ?? ''}` : '';
    return proj.toLowerCase().includes(q) || flow.toLowerCase().includes(q);
  }

  // Agent runs and module helpers stay out of projects and History.
  const isMain = (s: Session): boolean => threadOrigin(s) === 'main' && matchesFilters(s);
  const liveFlowRoots = $derived(new Map(allLiveThreads
    .filter((s) => isFlowRootSession(s) || flowRunState.forSession(s.id)?.rootSessionId === s.id)
    .map((s) => [s.id, s])));
  const filteredLive = $derived(allLiveThreads.filter(isMain));
  const archived = $derived.by(() => {
    const rows = new Map<string, Session>();
    for (const s of allPool.values()) {
      if (s.archived && (isThreadSession(s, allPool) || s.meta?.source === 'thread_flow')) rows.set(s.id, s);
    }
    for (const s of runtimeThreads.rows(true)) rows.set(s.id, s);
    return [...rows.values()];
  });
  const sideGroups = $derived(originGroups(
    [...allLiveThreads, ...runtimeThreads.rows(true)].filter((s) => !workingIds.has(s.id) && matchesFilters(s)),
  ));

  // Pinned on the thread itself (threadMeta): every device shows the same.
  const pinnedThreads = $derived.by(() => {
    const byId = new Map<string, Session>();
    for (const s of allLiveThreads) byId.set(s.id, s);
    for (const s of ws.archivedSessions) if (s.meta?.source !== 'thread_flow' && isThreadSession(s, allPool)) byId.set(s.id, s);
    return [...byId.values()]
      .filter((s) => !workingIds.has(s.id) && threadMeta.pinned(s.id) && matchesFilters(s));
  });

  const focusedParents = $derived(threadAncestors(threads.focusedSessionId, (id) => {
    const row = runtimeThreads.get(id);
    return row ? asThreadSession(row) : allPool.get(id);
  }));
  const isFolded = (id: string): boolean => isThreadFamilyFolded(foldedFamilies[id], focusedParents.has(id));
  setContext<ThreadFolds>(THREAD_FOLDS, { isFolded, toggleFamily, holdsFocus: (id) => focusedParents.has(id) });
  /** The class a row shows (ThreadSidebarRow derives the same). Decoupled from `focusedSessionId` so clicking does not re-sort. */
  function classOf(s: Session): ReturnType<typeof inboxClass> {
    if (s.archived) return 'rest';
    const st = threadRowState(s);
    const cls = threadClass(s, st.key !== 'needs-you' && threadMeta.unread(s.id, ws.unread[s.id] === true || runtimeThreads.unread[s.id] === true), st);
    const run = flowRunState.forSession(s.id);
    const flowStatus = run?.rootSessionId === s.id ? run?.status : undefined;
    const hasAgentWork = runtimeThreads.get(s.id)?.background_tasks?.some((t) => t.kind === 'agent' || t.kind === 'swarm') ?? false;
    return threadInboxClass(cls, flowStatus, hasAgentWork);
  }
  const score = (s: Session): number => inboxScore(classOf(s));
  const visibleLive = $derived(allLiveThreads.filter((s) =>
    matchesFilters(s) && (threadOrigin(s) === 'main' || classOf(s) === 'working'),
  ));
  const attachedArchived = $derived(linkedArchivedFlowWorkers(
    archived,
    visibleLive.filter((s) => liveFlowRoots.has(s.id) && (!threads.isSettled(s.id) || classOf(s) === 'working' || threadMeta.pinned(s.id))),
    threadParentId,
  ).filter(isMain));
  const attachedIds = $derived(new Set(attachedArchived.map((s) => s.id)));
  const inboxThreads = $derived([...visibleLive, ...attachedArchived]);
  const cameBack = (s: Session): string => threadMeta.cameBackAt(s);
  const workingRows = $derived(inboxSections(inboxThreads, classOf, threadParentId, undefined, cameBack, true).working);
  const workingIds = $derived(new Set(workingRows.map((r) => r.session.id)));
  const visibleFamilies = $derived(splitPinnedFamilies([...filteredLive, ...attachedArchived].filter((s) => !workingIds.has(s.id) && (!threads.isSettled(s.id) || s.archived)), pinnedThreads, threadParentId));
  const isUnread = (s: Session): boolean => threadMeta.unread(s.id, ws.unread[s.id] === true || runtimeThreads.unread[s.id] === true);
  const pinnedRows = $derived(orderFamilyRowsByPartition(inboxOrder(visibleFamilies.pinned, () => 0, threadParentId, isFolded, cameBack), true, sortPrefs, classOf, isUnread, cameBack));
  const mainPool = $derived(visibleFamilies.main);
  const sections = $derived({
    main: orderFamilyRowsByPartition(inboxOrder(mainPool, score, threadParentId, isFolded, cameBack), false, sortPrefs, classOf, isUnread, cameBack),
    working: filterFolded(workingRows, isFolded),
  });
  const visibleWorking = $derived(workingExpanded
    ? sections.working
    : sections.working.filter((r) => r.session.id === threads.focusedSessionId || focusedParents.has(r.session.id)));
  const grouped = $derived(threads.groupByProject);
  // Keep a worker in the root's project, including agents using other worktrees.
  const projectCwd = (s: Session): Session['cwd'] => liveFlowRoots.get(threadParentId(s) ?? '')?.cwd ?? s.cwd;

  // History combines settled + archived daemon threads; build full array only when expanded.
  function visitHistory(fn: (s: Session, kind: 'settled' | 'archived') => void): void {
    const seen = new Set<string>();
    for (const s of filteredLive) if (threads.isSettled(s.id) && !workingIds.has(s.id)) { seen.add(s.id); fn(s, 'settled'); }
    for (const s of archived) if (!seen.has(s.id) && !attachedIds.has(s.id) && isMain(s)) fn(s, 'archived');
  }
  const historyItems = $derived.by(() => {
    if (!historyExpanded) {
      const id = threads.focusedSessionId;
      if (!id) return [];
      const live = filteredLive.find((s) => s.id === id && threads.isSettled(s.id) && !workingIds.has(s.id));
      if (live) return [{ session: live, kind: 'settled' as const }];
      const closed = archived.find((s) => s.id === id && !attachedIds.has(s.id) && isMain(s));
      return closed ? [{ session: closed, kind: 'archived' as const }] : [];
    }
    const combined: { session: Session; kind: 'settled' | 'archived' }[] = [];
    visitHistory((session, kind) => combined.push({ session, kind }));
    const list = sidebarBodyEl?.querySelector('[data-testid="threads-history-list"]');
    return ordered(inboxKey, combined, !!list?.matches(':hover, :focus-within'));
  });
  const historyCount = $derived.by(() => {
    if (historyExpanded) return historyItems.length;
    let n = 0;
    visitHistory(() => { n++; });
    return n;
  });
  const loadedHistoryTotal = $derived.by(() => {
    if (!historyExpanded) return 0;
    const seen = new Set<string>();
    for (const s of allLiveThreads) if (threadOrigin(s) === 'main' && threads.isSettled(s.id)) seen.add(s.id);
    for (const s of archived) if (!attachedIds.has(s.id) && threadOrigin(s) === 'main') seen.add(s.id);
    return seen.size;
  });

  $effect(() => sidebarBodyEl ? observeThreadRows(sidebarBodyEl, (ids) => { threadNav.order = ids; }, selection.setOrder) : undefined);
  let appliedReveal: typeof threadsChrome.threadReveal = null;
  $effect(() => {
    const request = threadsChrome.threadReveal;
    if (!request || request === appliedReveal) return;
    if (workingIds.has(request.id)) {
      appliedReveal = request;
      if (!workingExpanded) threads.setWorkingExpanded(true);
    } else if (historyItems.some((item) => item.session.id === request.id)) {
      appliedReveal = request;
      if (!historyExpanded) threads.setHistoryExpanded(true);
    }
  });
  $effect(() =>
    !isPageActive() ? undefined : registry.register('threads-nav', [
      { id: 'threads.next-needs-you', title: 'Next thread that needs you', group: 'Threads', shortcut: THREAD_KEYS.needsYou, keywords: 'waiting approval question attention', run: () => void openNextNeedsYou({ notify: true }) },
      { id: 'threads.next', title: 'Next thread', group: 'Threads', shortcut: THREAD_KEYS.next, run: () => void openAdjacentThread(1) },
      { id: 'threads.previous', title: 'Previous thread', group: 'Threads', shortcut: THREAD_KEYS.previous, run: () => void openAdjacentThread(-1) },
    ]),
  );

  // The filter popover (lazy; multi-select, pin, per-project options).
  let filterAnchor = $state<HTMLElement | null>(null);

  function showProjectMenu(e: MouseEvent, grp: { key: string; label: string; cwd: string }): void {
    e.preventDefault();
    const added = threads.extraProjects.includes(grp.key);
    ctxMenu.show(e, [
      ...(grp.cwd && grp.cwd !== '~'
        ? [{ label: 'Open in IDE', icon: 'ide' as const, action: () => void import('./ideProjects.svelte').then(({ openProjectInIde }) => openProjectInIde(grp.cwd, null)) }]
        : []),
      { label: 'New thread here', icon: 'edit', action: () => newThreadIn(grp.cwd) },
      {
        label: threads.isProjectPinned(grp.key) ? 'Unpin project' : 'Pin project',
        icon: 'star',
        action: () => threads.toggleProjectPin(grp.key),
      },
      {
        label: threads.projectFilters.includes(grp.key) ? 'Remove from filter' : 'Add to filter',
        icon: 'filter',
        action: () => threads.toggleProjectFilter(grp.key),
      },
      { label: 'Add project script…', icon: 'play', action: () => void import('./threadGitMenus').then((m) => m.promptNewScript(grp.cwd)) },
      ...(added ? [{ separator: true }, { label: 'Remove from sidebar', icon: 'x', action: () => threads.removeProject(grp.key) }] : []),
    ]);
  }

  function newThreadIn(cwd: string | null): void {
    threads.startNewThread({ workspaceId: ws.currentId, cwd });
    onselect?.();
  }

  // Reading a result must not unarchive it, start a provider or mutate
  // thread_history. Reopening a closed agent is a separate deliberate action.
  function readHistory(s: Session, beside = false): void {
    threadsChrome.threadReveal = null;
    threads.selectThread(s.id, { split: beside });
    onselect?.();
  }

  function showThreadMenu(e: MouseEvent, s: Session): void {
    e.preventDefault();
    e.stopPropagation();
    const onselectmany = canSelectThread(s) ? () => selection.sel.start(s.id) : undefined;
    const ev = { preventDefault() {}, stopPropagation() {}, currentTarget: e.currentTarget, type: e.type, detail: e.detail, clientX: e.clientX, clientY: e.clientY } as unknown as MouseEvent;
    if (isRuntimeThread(s)) {
      void import('./runtime/runtimeMenu').then(({ runtimeThreadMenu }) => {
        ctxMenu.show(ev, runtimeThreadMenu(s.id, { onselectmany }));
      });
      return;
    }
    void import('./threadMenu').then(({ buildSidebarLegacyThreadMenu, reviveLegacyThread }) => {
      ctxMenu.show(
        ev,
        buildSidebarLegacyThreadMenu(s, {
          onreopen: (sess, beside) => {
            if (beside) readHistory(sess, true);
            else void reviveLegacyThread(sess).then(ok => { if (ok) onselect?.(); });
          },
          onstartroom,
          onselect,
          onselectmany,
        }),
      );
    });
  }

  function handleRowClick(e: MouseEvent, s: Session): void {
    if (selection.click(e, s)) return;
    const split = e.metaKey || e.ctrlKey;
    if (s.archived) {
      readHistory(s, split);
      return;
    }
    // A terminal thread of another workspace opens there (its pane reads the
    // open workspace's sessions).
    if (!ws.getSession(s.id) && !isRuntimeThread(s)) {
      void ws.select(s.workspace_id).then((ok) => {
        if (ok) threads.selectThread(s.id, { split });
      });
    } else threads.selectThread(s.id, { split });
    onselect?.();
  }
  function loadArchivedFlowWorkers(): void {
    if (!ws.archivedLoaded && !ws.archivedLoading) void loadArchived();
  }
  function toggleFamily(id: string): void {
    const folded = !isFolded(id);
    threads.setFoldedFamily(id, folded);
    if (!folded && liveFlowRoots.has(id)) loadArchivedFlowWorkers();
  }
  function foldAll(folded: boolean): void {
    const ids = new Set([...allLiveThreads, ...archived].flatMap((s) => threadParentId(s) ?? []));
    for (const s of [...allLiveThreads, ...archived]) {
      const r = runtimeThreads.get(s.id);
      if (r?.background_tasks?.some((task) => task.kind === 'agent' || task.kind === 'swarm')) ids.add(s.id);
    }
    for (const row of sidebarBodyEl?.querySelectorAll<HTMLElement>('[data-thread-row-id]:has(.tr-fold)') ?? []) {
      if (row.dataset.threadRowId) ids.add(row.dataset.threadRowId);
    }
    const changes = [...ids].filter((id) => foldedFamilies[id] !== folded);
    if (!changes.length) return;
    threads.foldedFamilies = { ...foldedFamilies, ...Object.fromEntries(changes.map((id) => [id, folded])) };
    threads.save();
    if (!folded && liveFlowRoots.size) loadArchivedFlowWorkers();
  }
  let browsing = $state(false);
  const atInboxLimit = $derived(runtimeThreads.liveRows.length + runtimeThreads.closedRows.length >= 500);

  // ⋯: what used to be the top row's and the footer's icon buttons.
  let syncing = $state(false);
  async function sync(includeGit = true): Promise<void> {
    if (syncing) return;
    syncing = true;
    try {
      if (includeGit) threadRepos.reset();
      const tasks: Promise<unknown>[] = [
        ws.refreshSessions(),
        ws.refreshOtherSessions(),
        runtimeThreads.loadAll({ force: true, workspaces: [ws.currentId] }),
      ];
      if (includeGit && ws.currentId) tasks.push(git.loadRepos(ws.currentId, true));
      const results = await Promise.allSettled(tasks);
      if (includeGit) for (const id of Object.keys(git.statusById)) void git.refreshStatus(id);
      const firstRejected = results.find((r): r is PromiseRejectedResult => r.status === 'rejected');
      if (firstRejected) toastError('Couldn’t refresh threads', firstRejected.reason);
    } catch (e) {
      toastError('Couldn’t refresh threads', e);
    } finally {
      syncing = false;
    }
  }
  function paneMenu(): MenuItem[] {
    SettingsView.prefetch();
    PullRequestsView.prefetch();
    UsageView.prefetch();
    HistoryBrowserView.prefetch();
    return [
      ...(!isThreadActionPinned('needs-you') ? [{ label: 'Only what needs you', icon: 'hand', checked: onlyNeedsYou, action: toggleNeedsYou }] : []),
      ...(!isThreadActionPinned('select-mode') && selection.visibleCount > 0 ? [{ label: 'Select threads', icon: 'square', action: selection.startFromMenu }] : []),
      { label: 'Search all & saved history…', icon: 'search', action: () => (browsing = true) },
      { label: 'Add project…', icon: 'folder', action: () => (addingProject = true) },
      { label: 'Pull requests', icon: 'branch', action: () => { threadsChrome.stageView = 'prs'; onselect?.(); } },
      { label: 'Threads settings…', icon: 'gear', action: () => (threadsChrome.sheet = 'settings') },
      { label: 'Usage…', icon: 'chart', action: () => (threadsChrome.sheet = 'usage') },
      { separator: true },
      ...inboxSortMenuItems(sortPrefs, setPinnedSort, setActiveSort),
      { separator: true },
      { label: 'Expand all subagents', icon: 'chevronDown', action: () => foldAll(false) },
      { label: 'Collapse all subagents', icon: 'chevronRight', action: () => foldAll(true) },
      { label: 'Refresh threads and git status', icon: 'refresh', disabled: syncing, action: () => void sync() },
    ];
  }

  let searchInputEl = $state<HTMLInputElement | null>(null);
  function clearSearch(): void { threads.setSidebarSearch(''); searchInputEl?.focus(); }
  function clearAllFilters(): void { threads.setSidebarSearch(''); threads.projectFilters = []; threadsChrome.onlyNeedsYou = false; }
  function onSearchKey(e: KeyboardEvent): void {
    if (e.key === 'Escape') { e.preventDefault(); if (selection.sel.active) selection.stop(); else if (search) clearSearch(); else searchInputEl?.blur(); }
    else if (e.key === 'ArrowDown') { e.preventDefault(); sidebarBodyEl?.querySelector<HTMLElement>('.tr-main')?.focus(); }
    else if (e.key === 'Enter' && !isImeComposing(e)) { const first = sidebarBodyEl?.querySelector<HTMLElement>('.tr-main'); if (first) { e.preventDefault(); first.click(); } }
  }
</script>

{#snippet familyRows(rows: readonly FamilyRow[], pinned = false)}
  <!-- The slot already virtualizes each row. Preserve one lightweight focus
       target per thread so remote jumps, End and range selection work
       outside the current viewport and across independently sized folds. -->
  {#each rows as item, i (item.session.id)}
    <ThreadRowSlot session={item.session} eager={i < 12 || item.session.id === threads.focusedSessionId || foldedFamilies[item.session.id] === false}>
      <ThreadSidebarRow
        session={item.session}
        variant={pinned && threads.isPinned(item.session.id) ? 'pinned' : 'active'}
        child={item.child}
        family={{ kids: item.kids, detached: item.detached, folded: isFolded(item.session.id), ontoggle: () => toggleFamily(item.session.id) }}
        onrowclick={handleRowClick}
        onreopen={(sess, beside) => readHistory(sess, beside)}
        onmenu={showThreadMenu}
        {onselect}
      />
    </ThreadRowSlot>
  {/each}
{/snippet}

{#snippet noMainThreads()}
  {#if hasFilter && pinnedThreads.length === 0 && sections.working.length === 0 && sideGroups.length === 0 && historyCount === 0}
    <EmptyState variant="panel" icon="filter" title={onlyNeedsYou ? 'Nothing needs you right now' : 'No threads match'} actionLabel="Clear filters" actionKind="secondary" onaction={clearAllFilters} />
  {:else if !hasFilter && sections.working.length === 0 && pinnedThreads.length === 0 && sideGroups.length === 0 && historyCount === 0}
    <EmptyState variant="panel" title="No threads yet">
      <button type="button" class="btn small ghost" data-testid="threads-empty-new" onclick={() => newThreadIn(null)}>New thread</button>
    </EmptyState>
  {/if}
{/snippet}

{#snippet selectionBar()}
  <div class="th-selection" use:markSelectionDone>
    <SelectionBar
      count={selection.count}
      total={selection.total}
      onall={selection.all}
      onclear={() => selection.sel.clear()}
      action={{ label: 'Delete…', danger: true, disabled: selection.busy, testid: 'threads-delete-selected', onclick: () => void selection.run('bulkDeleteThreads') }}
      menu={selection.menu}
      ondone={selection.stop}
      testid="threads-select-tools"
    />
  </div>
{/snippet}

{#snippet filterNote()}
    <div class="th-filter-note">
      <span class="ellipsis">Showing {[onlyNeedsYou ? 'needs you' : null, threads.projectFilters.length > 0 ? activeFilterLabel : null].filter(Boolean).join(' · ')}</span>
      <button type="button" class="btn small ghost" data-testid="threads-filter-clear" onclick={() => { threads.projectFilters = []; threadsChrome.onlyNeedsYou = false; }}>Clear</button>
    </div>
{/snippet}

<svelte:window onkeydown={(e) => { if (isPageActive()) selection.onKey(e); }} />

<ListPane
  name="Threads"
  count={allLiveThreads.length}
  primary={isThreadActionPinned('new-thread') ? { icon: 'plus', label: 'New thread', onclick: () => newThreadIn(null), testid: 'threads-new-btn' } : undefined}
  menu={paneMenu}
  selection={selection.sel.active ? selectionBar : undefined}
  filterRow={threads.projectFilters.length > 0 || onlyNeedsYou ? filterNote : undefined}
  rows=".tr-main"
  testid="threads-sidebar"
>
  {#snippet searchRow()}
    <div class="side-search th-search">
      <Icon name="search" size={14} />
      <input
        bind:this={searchInputEl}
        type="search"
        dir="auto"
        value={search}
        oninput={(e) => threads.setSidebarSearch(e.currentTarget.value)}
        onkeydown={onSearchKey}
        placeholder="Filter threads…"
        aria-label="Search threads, branches, projects"
        data-testid="threads-search"
      />
      {#if search}
        <button type="button" class="icon-btn th-search-clear" aria-label="Clear search" title="Clear search" onclick={clearSearch}><Icon name="x" size={12} /></button>
      {/if}
      {#if isThreadActionPinned('needs-you')}
      <button
        type="button"
        class="icon-btn"
        class:th-on={onlyNeedsYou}
        aria-pressed={onlyNeedsYou}
        aria-label="Only what needs you"
        title={onlyNeedsYou ? 'Showing only threads that need you' : 'Only what needs you'}
        data-testid="threads-needs-filter"
        onclick={toggleNeedsYou}
      ><Icon name="hand" size={14} /></button>
      {/if}
      {#if isThreadActionPinned('select-mode') && (selection.sel.active || selection.visibleCount > 0)}
        <button type="button" class="icon-btn" class:th-on={selection.sel.active} aria-pressed={selection.sel.active} aria-label="Select threads" title={selection.sel.active ? 'Done selecting (Esc)' : 'Select threads'} data-testid="threads-select-toggle" onclick={toggleSelection}>
          <Icon name={selection.sel.active ? 'check' : 'square'} size={14} />
        </button>
      {/if}
      <ComputerSelector mode="threads" />
      <button type="button" class="icon-btn" class:th-on={threads.projectFilters.length > 0} aria-haspopup="menu" aria-label="Filter by project: {activeFilterLabel}" title="Filter by project ({activeFilterLabel})" data-testid="threads-project-filter" aria-expanded={!!filterAnchor} onpointerenter={() => FilterPopover.prefetch()} onclick={(e) => (filterAnchor = filterAnchor ? null : e.currentTarget)}>
        <Icon name="filter" size={14} />
      </button>
    </div>
  {/snippet}
  {#snippet footer()}<ThreadSidebarFooter />{/snippet}

  <!-- Working and Pinned sit right at the top of the list; History stays pinned above the footer. -->
  <div class="th-body" bind:this={sidebarBodyEl}>
  {#if atInboxLimit}
    <button type="button" class="btn small ghost" data-testid="threads-browse-all" onclick={() => (browsing = true)}>Search all threads…</button>
  {/if}
  <div class="th-scroll" use:pullToRefresh={selection.sel.active ? undefined : () => sync(false)} use:keepHistoryPosition={`inbox:${inboxKey}`}>
    {#if ws.otherWsStale}
      <LoadState variant="compact" what="other workspaces" loading={syncing} error="Status may be stale." onretry={() => void sync(false)} />
    {/if}
    {#if sections.working.length > 0}
      <InboxFold label="Working" ariaLabel="Working threads" count={workingRows.filter((r) => !r.child).length} expanded={workingExpanded} testid="threads-working-toggle" ontoggle={() => threads.setWorkingExpanded(!workingExpanded)}>
        <div class="th-list" data-testid="threads-working-list">
          {@render familyRows(visibleWorking)}
        </div>
      </InboxFold>
    {/if}

    {#if pinnedThreads.length > 0}
      <InboxFold label="Pinned" ariaLabel="Pinned threads">
        <div class="th-list" data-testid="threads-pinned-list">
          {@render familyRows(pinnedRows, true)}
        </div>
      </InboxFold>
    {/if}

    {#if grouped}
      <LazyMount
        lazy={ProjectGroupsView}
        what="project groups"
        variant="compact"
        props={{
          live: allLiveThreads,
          mainPool,
          projectCwd,
          folderLabel,
          score,
          cameBack,
          empty: noMainThreads,
          isFolded,
          rows: familyRows,
          ontogglefamily: toggleFamily,
          onnewthread: newThreadIn,
          onprojectmenu: showProjectMenu,
          onrowclick: handleRowClick,
          onreopen: (sess: Session, beside: boolean) => readHistory(sess, beside),
          onmenu: showThreadMenu,
          onselect,
        }}
      />
    {:else if sections.main.length}
      <div class="th-list" data-testid="threads-active-list">
        {@render familyRows(sections.main)}
      </div>
    {:else}
      {@render noMainThreads()}
    {/if}

    {#if sideGroups.length > 0}
      <LazyMount
        lazy={OriginGroupsView}
        what="other thread groups"
        variant="compact"
        props={{
          groups: sideGroups,
          onrowclick: handleRowClick,
          onreopen: (sess: Session, beside: boolean) => readHistory(sess, beside),
          onmenu: showThreadMenu,
          onselect,
        }}
      />
    {/if}

  </div>
  <ThreadHistoryFold view={inboxKey} count={historyCount} shown={historyItems.length} loaded={loadedHistoryTotal} filtered={hasFilter} error={archivedError} onload={loadArchived}>
    {#each historyItems as h, i (h.session.id)}
      <ThreadRowSlot session={h.session} eager={i < 8 || h.session.id === threads.focusedSessionId || foldedFamilies[h.session.id] === false}>
      <ThreadSidebarRow
        session={h.session}
        variant="history"
        onrowclick={handleRowClick}
        onreopen={(sess, beside) => readHistory(sess, beside)}
        onmenu={showThreadMenu}
        {onselect}
      />
      </ThreadRowSlot>
    {/each}
  </ThreadHistoryFold>
  </div>
</ListPane>

{#if browsing}
  <LazyMount lazy={HistoryBrowserView} what="history search" quiet onerror={() => (browsing = false)} props={{
    onclose: () => (browsing = false), onselect,
  }} />
{/if}

{#if filterAnchor}
  <LazyMount lazy={FilterPopover} what="project filters" quiet onerror={() => (filterAnchor = null)} props={{
    anchor: filterAnchor, projects: projectOptions, homePath,
    onclose: () => (filterAnchor = null), onsettings: showProjectMenu,
  }} />
{/if}

{#if addingProject}
  <LazyMount lazy={FolderPickerModal} what="the folder picker" quiet onerror={() => (addingProject = false)} props={{
    title: 'Add project', start: ws.current?.root_path ?? homePath ?? '',
    onpick: (picked: string) => {
      addingProject = false;
      threads.addProject(picked);
      newThreadIn(picked.replace(/\/+$/, ''));
    }, onclose: () => (addingProject = false),
  }} />
{/if}

<style>
  /* The pane's one search row: a field with the project filter at its end. */
  .th-selection { display: contents; }
  .th-on { background: var(--sel-fill); color: var(--text); }
  .th-search input[type='search']::-webkit-search-cancel-button { display: none; }
  .th-filter-note { display: flex; align-items: center; justify-content: space-between; gap: 8px; padding-inline: 14px 8px; font-size: var(--fs-s); color: var(--text-dim); flex-shrink: 0; }
  /* The pane body scrolls nothing itself: the inbox (with Pinned & Working at the top) scrolls, History stays pinned at the bottom. */
  .th-body { user-select: none; block-size: 100%; min-height: 0; display: flex; flex-direction: column; }
  .th-scroll { flex: 1; min-height: 0; overflow-y: auto; overflow-anchor: none; scrollbar-gutter: stable; padding-block: var(--sp-2) var(--sp-4); display: flex; flex-direction: column; gap: var(--sp-5); }
  .th-list { display: flex; flex-direction: column; gap: 2px; }
  .th-search-clear { flex-shrink: 0; }
  @media (pointer: coarse) {
    .th-scroll [data-testid='threads-empty-new'] { min-block-size: calc(var(--hit-min) + 8px); }
  }
  @media (max-width: 640px) {
    .th-list > :global(.tsr-wrap:not(:last-child)) { border-block-end: 1px solid var(--separator); }
  }
</style>
