<script lang="ts">
  import { isImeComposing } from '../../lib/safeNum';
  // The Threads list pane (a ListPane without a header row, design.md §3): one
  // search row (search · filter · New thread) and the counts, then Pinned, then
  // every thread under its workspace's heading, newest first: a row keeps its
  // place, with workers nested under their lead. The search row, counts,
  // headings and rows are the Agents list's (lib/components/side/Session*).
  // The filter menu also holds "Group by project" (the per-project folders),
  // Select, and the pane's other actions; on a phone those are the page's ⋯.
  // Below: the other modules' groups, folded History, and the footer (usage meter; Back while a stage view is open).
  import Icon from '../../lib/components/Icon.svelte';
  import ComputerSelector from '../../lib/components/ComputerSelector.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import SelectionBar from '../../lib/components/side/SelectionBar.svelte';
  import SessionCounts from '../../lib/components/side/SessionCounts.svelte';
  import SessionSearch from '../../lib/components/side/SessionSearch.svelte';
  import WorkspaceGroup from '../../lib/components/side/WorkspaceGroup.svelte';
  import { sessionWorkspaceName } from '../../lib/sessionRow';
  import { agentsInboxState } from '../../lib/stores/agentsInboxState.svelte';
  import { historyOrder, keepHistoryPosition } from './historyPosition';
  import { threadInboxScope } from './historyBrowseState.svelte';
  import { worktreeProjects } from './worktreeProjects.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { git } from '../../lib/stores/git.svelte';
  import { useRepoStatuses } from '../../lib/stores/repoStatuses.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import type { Repo, Session } from '../../lib/api/types';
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
  import { flowPresetName, originGroups, threadAncestors, threadOrigin, threadParentId } from './threadOrigins';
  import { byStart, placedRows, type FamilyRow } from './threadFamilies';
  import { familyCounts, inboxClass, observeThreadRows, splitPinnedFamilies, threadInboxClass, workspaceSections } from './threadInbox';
  import { getContext, setContext, untrack } from 'svelte';
  import { LIST_HOST, type ListDetailCtx } from '../../lib/components/side/context';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  const isPageActive = usePageActive();
  import { inboxLive } from './threadInbox.svelte';
  import { threadRunStates } from './threadRunStates.svelte';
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
  import { buildSidebarLegacyThreadMenu, reviveLegacyThread } from './threadMenu';
  import { pullToRefresh } from '../../lib/pullToRefresh';
  import { asThreadSession, isRuntimeThread, runtimeThreads } from './runtime/runtimeThreads.svelte';
  import { threads } from './threadsStore.svelte';
  import { knownThread, threadSidebarFilters, THREAD_FOLDS, type ThreadFolds } from './threadReveal';
  import { isThreadFamilyFolded } from './threadFamilies';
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
  const onlyWorking = $derived(!onlyNeedsYou && threadsChrome.onlyWorking);
  const statusFilter = $derived(onlyNeedsYou ? 'needs' : onlyWorking ? 'working' : null);
  $effect(() => {
    const wid = ws.currentId;
    return untrack(() => threadRunStates.watch(wid));
  });
  const hasFilter = $derived(!!search.trim() || threads.projectFilters.length > 0 || statusFilter !== null);
  const historyExpanded = $derived(threads.historyExpanded);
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
  const toggleNeedsYou = () => threadsChrome.setStatusFilter(onlyNeedsYou ? null : 'needs');
  const toggleSelection = () => selection.sel.active ? selection.stop() : selection.sel.start();
  const allLiveThreads = $derived([
    ...[...ws.sessions, ...ws.otherWsSessions].filter((s) => !s.archived && (isThreadSession(s, allPool) || s.meta?.source === 'thread_flow')),
    ...runtimeThreads.rows(),
  ]);
  /** Without the threads of Factory runs: they have a group of their own. */
  const ownThreads = $derived(allLiveThreads.filter((s) => threadOrigin(s) !== 'factory'));

  // A worktree thread files under its main checkout (worktreeProjects): learn
  // the worktrees of each repo a thread works in, once per repo and again when
  // one is added, removed or switched in a terminal. A folder no repo explains
  // may be a worktree git just made.
  const worktreeRepos = $derived.by(() => {
    const seen = new Map<string, Repo>();
    const unknown: string[] = [];
    // A busy project may have hundreds of
    // conversations in the same checkout.
    const folders = new Set(ownThreads.map((s) => s.cwd));
    for (const cwd of folders) {
      const r = cwd ? worktreeRepo(cwd) : null;
      if (r) seen.set(r.id, r);
      else if (cwd && !worktreeProjects.of(cwd)) unknown.push(cwd);
    }
    return { repos: [...seen.values()], unknown, any: folders.size > 0 };
  });
  useRepoStatuses(() => worktreeRepos.repos.map((r) => r.id));
  $effect(() => {
    for (const r of worktreeRepos.repos) worktreeProjects.ensure(r, git.sideRev[r.id] ?? 0);
    const { unknown, any } = worktreeRepos;
    if (any && git.allRepos.length) untrack(() => worktreeProjects.unknown(unknown));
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
    for (const s of ownThreads) {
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

  function matchesFilters(s: Session): boolean {
    // Without a filter every row already matches. Reading revealedId here
    // would invalidate and re-sort the entire inbox on each focus change.
    if (!hasFilter) return true;
    // Let a jump from Factory show its destination even through an active
    // search. Editing the filters applies them normally again.
    if (revealedId && (revealedId === s.id || focusedParents.has(s.id))) return true;
    // A run's agent works in a worktree of its own: it files with its lead.
    const factory = threadOrigin(s) === 'factory';
    const lead = factory ? knownThread(threadParentId(s) ?? '') : undefined;
    if (!threads.inProjectFilter(s.cwd) && (!lead || !threads.inProjectFilter(lead.cwd))) return false;
    if (onlyNeedsYou && !needsYou(s)) return false;
    if (onlyWorking && classOf(s) !== 'working') return false;
    const q = searchQuery;
    if (!q) return true;
    if (s.title.toLowerCase().includes(q) || s.provider.toLowerCase().includes(q) || s.cwd?.toLowerCase().includes(q)) return true;
    const br = sessionBranch(s, searchRepo, git.statusById) ?? '';
    if (br.toLowerCase().includes(q)) return true;
    const proj = folderLabel((s.cwd ?? '').replace(/\/+$/, ''));
    const run = factory ? `factory flow ${flowPresetName(s) ?? (lead && flowPresetName(lead)) ?? ''} ${lead?.title ?? ''}` : '';
    return proj.toLowerCase().includes(q) || run.toLowerCase().includes(q);
  }

  // Factory runs, agent runs and module helpers stay out of projects and History.
  const isMain = (s: Session): boolean => threadOrigin(s) === 'main' && matchesFilters(s);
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
    [...allLiveThreads, ...runtimeThreads.rows(true)].filter((s) => matchesFilters(s)),
  ));

  // Pinned on the thread itself (threadMeta): every device shows the same.
  const pinnedThreads = $derived.by(() => {
    const byId = new Map<string, Session>();
    for (const s of allLiveThreads) byId.set(s.id, s);
    for (const s of ws.archivedSessions) if (s.meta?.source !== 'thread_flow' && isThreadSession(s, allPool)) byId.set(s.id, s);
    return [...byId.values()]
      .filter((s) => threadMeta.pinned(s.id) && matchesFilters(s));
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
    const hasAgentWork = runtimeThreads.get(s.id)?.background_tasks?.some((t) => t.kind === 'agent' || t.kind === 'swarm') ?? false;
    return threadInboxClass(cls, hasAgentWork);
  }
  const needsYou = (s: Session): boolean => classOf(s) === 'needs' || threadNeedsYou(s.id);
  // What the two counts above the list say, whatever the filters hide.
  const counts = $derived(familyCounts(allLiveThreads, threadParentId, needsYou, (s) => classOf(s) === 'working'));
  // A thread moved to History stays there while it works; the counts include it.
  const visibleFamilies = $derived(splitPinnedFamilies(filteredLive.filter((s) => !threads.isSettled(s.id)), pinnedThreads, threadParentId));
  const pinnedRows = $derived(placedRows(visibleFamilies.pinned, threadParentId, isFolded));
  const mainPool = $derived(visibleFamilies.main);
  const workspaceLabel = (id: string): string => sessionWorkspaceName(id, ws.workspaceById);
  const sections = $derived(workspaceSections(mainPool, threadParentId, workspaceLabel, isFolded));
  const collapsed = $derived(new Set(agentsInboxState.preferences.collapsed));
  function toggleWorkspace(id: string): void {
    const next = new Set(collapsed);
    if (!next.delete(id)) next.add(id);
    agentsInboxState.patchPreferences({ collapsed: [...next] });
  }
  /** A folded workspace still shows the thread in front of you. */
  const focusRows = (rows: readonly FamilyRow[]): FamilyRow[] =>
    rows.filter((r) => r.session.id === threads.focusedSessionId || focusedParents.has(r.session.id));
  const grouped = $derived(threads.groupByProject);

  // History combines settled + archived daemon threads; build full array only when expanded.
  function visitHistory(fn: (s: Session, kind: 'settled' | 'archived') => void, live = filteredLive): void {
    const seen = new Set<string>();
    for (const s of live) if (threads.isSettled(s.id)) { seen.add(s.id); fn(s, 'settled'); }
    for (const s of archived) if (!seen.has(s.id) && isMain(s)) fn(s, 'archived');
  }
  const historyItems = $derived.by(() => {
    if (!historyExpanded) {
      const id = threads.focusedSessionId;
      if (!id) return [];
      const live = filteredLive.find((s) => s.id === id && threads.isSettled(s.id));
      if (live) return [{ session: live, kind: 'settled' as const }];
      const closed = archived.find((s) => s.id === id && isMain(s));
      return closed ? [{ session: closed, kind: 'archived' as const }] : [];
    }
    const combined: { session: Session; kind: 'settled' | 'archived' }[] = [];
    visitHistory((session, kind) => combined.push({ session, kind }), [...filteredLive].sort(byStart));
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
    for (const s of archived) if (threadOrigin(s) === 'main') seen.add(s.id);
    return seen.size;
  });

  $effect(() => sidebarBodyEl ? observeThreadRows(sidebarBodyEl, (ids) => { threadNav.order = ids; }, selection.setOrder) : undefined);
  let appliedReveal: typeof threadsChrome.threadReveal = null;
  $effect(() => {
    const request = threadsChrome.threadReveal;
    if (!request || request === appliedReveal) return;
    const section = sections.find((g) => g.rows.some((r) => r.session.id === request.id));
    if (section) {
      appliedReveal = request;
      if (collapsed.has(section.key)) untrack(() => toggleWorkspace(section.key));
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
  let filterActions = $state.raw<MenuItem[]>([]);
  const host = getContext<ListDetailCtx | null | undefined>(LIST_HOST);
  function toggleFilter(anchor: HTMLElement): void {
    if (filterAnchor) { filterAnchor = null; return; }
    // A phone has them in the page header's ⋯.
    filterActions = viewport.navDrawer ? [] : [
      ...paneMenu(),
      ...(host?.canHide ? [{ label: 'Hide Threads', icon: 'sidebar', hint: '⌘B', action: () => host.hide() }] : []),
    ];
    filterAnchor = anchor;
  }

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

  function newThreadIn(cwd: string | null, workspaceId = ws.currentId): void {
    threads.startNewThread({ workspaceId, cwd });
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
    if (isRuntimeThread(s)) {
      const ev = { preventDefault() {}, stopPropagation() {}, currentTarget: e.currentTarget, type: e.type, detail: e.detail, clientX: e.clientX, clientY: e.clientY } as unknown as MouseEvent;
      void import('./runtime/runtimeMenu').then(({ runtimeThreadMenu }) => {
        ctxMenu.show(ev, runtimeThreadMenu(s.id, { onselectmany }));
      });
      return;
    }
    ctxMenu.show(
      e,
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
  function toggleFamily(id: string): void {
    threads.setFoldedFamily(id, !isFolded(id));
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
  }
  let browsing = $state(false);
  const atInboxLimit = $derived(runtimeThreads.liveRows.length + runtimeThreads.closedRows.length >= 500);

  // The pane's own actions: the filter menu's last rows, a phone's ⋯.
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
    return [
      ...(!isThreadActionPinned('needs-you') ? [{ label: 'Only what needs you', icon: 'hand', checked: onlyNeedsYou, action: toggleNeedsYou }] : []),
      ...(isThreadActionPinned('select-mode') ? [] : selection.sel.active ? [{ label: 'Done selecting', icon: 'check', action: selection.stop }]
        : selection.visibleCount > 0 ? [{ label: 'Select threads', icon: 'square', action: selection.startFromMenu }] : []),
      { label: 'Add project…', icon: 'folder', action: () => (addingProject = true) },
      { label: 'Pull requests', icon: 'branch', action: () => { threadsChrome.stageView = 'prs'; onselect?.(); } },
      { label: 'Threads settings…', icon: 'gear', action: () => (threadsChrome.sheet = 'settings') },
      { label: 'Usage…', icon: 'chart', action: () => (threadsChrome.sheet = 'usage') },
      { separator: true },
      { label: 'Expand all subagents', icon: 'chevronDown', action: () => foldAll(false) },
      { label: 'Collapse all subagents', icon: 'chevronRight', action: () => foldAll(true) },
      { label: 'Refresh threads and git status', icon: 'refresh', disabled: syncing, action: () => void sync() },
    ];
  }

  let searchInputEl = $state<HTMLInputElement | null>(null);
  function clearSearch(): void { threads.setSidebarSearch(''); searchInputEl?.focus(); }
  function clearAllFilters(): void { threads.setSidebarSearch(''); threads.projectFilters = []; threadsChrome.setStatusFilter(null); }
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
  {#if hasFilter && pinnedThreads.length === 0 && sideGroups.length === 0 && historyCount === 0}
    <EmptyState variant="panel" icon="filter" title={onlyNeedsYou ? 'Nothing needs you right now' : onlyWorking ? 'Nothing is working right now' : 'No threads match'} actionLabel="Clear filters" actionKind="secondary" onaction={clearAllFilters} />
  {:else if !hasFilter && pinnedThreads.length === 0 && sideGroups.length === 0 && historyCount === 0}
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
  {#if isThreadActionPinned('needs-you')}
    <SessionCounts {counts} filter={statusFilter} onfilter={(next) => threadsChrome.setStatusFilter(next)} noun="threads" testids={{ needs: 'threads-needs-filter', working: 'threads-working-filter' }} />
  {/if}
  {#if threads.projectFilters.length > 0 || statusFilter}
    <div class="th-filter-note">
      <span class="ellipsis">Showing {[onlyNeedsYou ? 'needs you' : onlyWorking ? 'working' : null, threads.projectFilters.length > 0 ? activeFilterLabel : null].filter(Boolean).join(' · ')}</span>
      <button type="button" class="btn small ghost" data-testid="threads-filter-clear" onclick={() => { threads.projectFilters = []; threadsChrome.setStatusFilter(null); }}>Clear</button>
    </div>
  {/if}
{/snippet}

<svelte:window onkeydown={(e) => { if (isPageActive()) selection.onKey(e); }} />

<ListPane
  name="Threads"
  count={ownThreads.length}
  head={false}
  primary={isThreadActionPinned('new-thread') ? { icon: 'plus', label: 'New thread', onclick: () => newThreadIn(null), testid: 'threads-new-btn' } : undefined}
  menu={paneMenu}
  selection={selection.sel.active ? selectionBar : undefined}
  filterRow={isThreadActionPinned('needs-you') || threads.projectFilters.length > 0 || statusFilter ? filterNote : undefined}
  rows=".tr-main"
  testid="threads-sidebar"
>
  {#snippet searchRow()}
    <SessionSearch bind:input={searchInputEl} value={search} oninput={(q) => threads.setSidebarSearch(q)} onclear={clearSearch} onkeydown={onSearchKey}
      placeholder="Find a thread" label="Search threads, branches, projects" testid="threads-search"
      filter={{ label: `Filter and select: ${activeFilterLabel}`, title: `Filter and select: ${activeFilterLabel}`, testid: 'threads-project-filter', on: threads.projectFilters.length > 0,
        expanded: !!filterAnchor, onhover: () => FilterPopover.prefetch(), onclick: (e) => toggleFilter(e.currentTarget) }}>
      {#snippet tools()}
        {#if isThreadActionPinned('select-mode') && (selection.sel.active || selection.visibleCount > 0)}
          <button type="button" class="icon-btn" class:on={selection.sel.active} aria-pressed={selection.sel.active} aria-label="Select threads" title={selection.sel.active ? 'Done selecting (Esc)' : 'Select threads'} data-testid="threads-select-toggle" onclick={toggleSelection}>
            <Icon name={selection.sel.active ? 'check' : 'square'} size={14} />
          </button>
        {/if}
        <ComputerSelector mode="threads" />
      {/snippet}
      {#snippet after()}
        {#if !viewport.navDrawer && isThreadActionPinned('new-thread')}
          <button type="button" class="icon-btn" aria-label="New thread" title="New thread" data-testid="threads-new-btn" onclick={() => newThreadIn(null)}><Icon name="plus" size={16} /></button>
        {/if}
      {/snippet}
    </SessionSearch>
  {/snippet}
  {#snippet footer()}<ThreadSidebarFooter />{/snippet}

  <!-- Pinned sits at the top of the list; History stays pinned above the footer. -->
  <div class="th-body" bind:this={sidebarBodyEl}>
  {#if atInboxLimit}
    <button type="button" class="btn small ghost" data-testid="threads-browse-all" onclick={() => (browsing = true)}>Search all threads…</button>
  {/if}
  <div class="th-scroll" use:pullToRefresh={selection.sel.active ? undefined : () => sync(false)} use:keepHistoryPosition={`inbox:${inboxKey}`}>
    {#if ws.otherWsStale}
      <LoadState variant="compact" what="other workspaces" loading={syncing} error="Status may be stale." onretry={() => void sync(false)} />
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
          live: ownThreads,
          mainPool,
          folderLabel,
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
    {:else if sections.length}
      <div class="th-list th-workspaces" data-testid="threads-active-list">
        {#each sections as g (g.key)}
          {@const open = hasFilter || !collapsed.has(g.key)}
          <WorkspaceGroup name={g.label} count={g.count} expanded={open} testid={`threads-workspace-${g.key}`} ontoggle={hasFilter ? undefined : () => toggleWorkspace(g.key)}
            newLabel="New thread in {g.label}" onnew={() => newThreadIn(null, g.key || null)}>
            <div class="th-list">{@render familyRows(open ? g.rows : focusRows(g.rows))}</div>
          </WorkspaceGroup>
        {/each}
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
          filtering: onlyWorking,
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
  <LazyMount lazy={HistoryBrowserView} what="the thread search" quiet onerror={() => (browsing = false)} props={{ onclose: () => (browsing = false), onselect }} />
{/if}

{#if filterAnchor}
  <LazyMount lazy={FilterPopover} what="project filters" quiet onerror={() => (filterAnchor = null)} props={{
    anchor: filterAnchor, projects: projectOptions, homePath, actions: filterActions,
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
  .th-selection { display: contents; }
  .th-filter-note { display: flex; align-items: center; justify-content: space-between; gap: 8px; padding-inline: 14px 8px; font-size: var(--fs-s); color: var(--text-dim); flex-shrink: 0; }
  /* The pane body scrolls nothing itself: the inbox (with Pinned at the top) scrolls, History stays pinned at the bottom. */
  .th-body { --side-bg: var(--bg-sidebar); user-select: none; block-size: 100%; min-height: 0; display: flex; flex-direction: column; }
  .th-scroll { flex: 1; min-height: 0; overflow-y: auto; overflow-anchor: none; scrollbar-gutter: stable; padding-block: var(--sp-2) var(--sp-4); display: flex; flex-direction: column; gap: var(--sp-5); }
  .th-list { display: flex; flex-direction: column; gap: 2px; }
  .th-workspaces { gap: var(--sp-4); }
  @media (pointer: coarse) {
    .th-scroll [data-testid='threads-empty-new'] { min-block-size: calc(var(--hit-min) + 8px); }
  }
  @media (max-width: 640px) {
    .th-list > :global(.tsr-wrap:not(:last-child)) { border-block-end: 1px solid var(--separator); }
  }
</style>
