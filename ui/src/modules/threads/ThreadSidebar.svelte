<script lang="ts">
  // The Threads list pane (a ListPane, design.md §3): "Threads N" with New
  // thread and ⋯ (Hide · Add project · Pull requests · Settings · Refresh),
  // one search row (search · project filter), Pinned when there are pins,
  // then ONE list across projects — needs you, failed, finished unread, then
  // the most recent (threadInbox.ts) — with workers nested under their lead;
  // "Group by project" (filter menu) brings back the per-project folders.
  // Below: the other modules' groups, "Working N" (open) and "History N"
  // (folded), and the footer (usage meter; Back while a stage view is open).
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { plural } from '../../lib/plural';
  import { worktreeProjects } from './worktreeProjects.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { git } from '../../lib/stores/git.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import type { Session } from '../../lib/api/types';
  import { personalAgentName } from '../../lib/personalAgentBadges';
  import { canonicalIdePath, groupThreadsByIdeProject } from './ideProjectModel';
  import { ideProjects, openProjectInIde } from './ideProjects.svelte';
  import type { OrderedIdeProjectGroup } from './ThreadIdeProjectsSection.svelte';
  import ThreadSidebarRow from './ThreadSidebarRow.svelte';
  import InboxFold from '../../lib/components/InboxFold.svelte';
  import ThreadSidebarFooter from './ThreadSidebarFooter.svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import type { MenuItem } from '../../lib/contextmenu.svelte';
  import { toastError } from '../../lib/toastError';
  import { PullRequestsView, SettingsView, UsageView } from './threadLazy.svelte';
  import { threadRepos } from './threadRepos.svelte';
  import { registry } from '../../lib/commands.svelte';
  import { openAdjacentThread, openNextNeedsYou, THREAD_KEYS, threadNav, threadNeedsYou } from './threadNav.svelte';
  import { sidebarOrder } from './threadSidebarNav';
  import { originGroups, threadOrigin } from './threadOrigins';
  import { inboxOrder, type FamilyRow } from './threadFamilies';
  import { inboxClass, inboxScore, inboxSections } from './threadInbox';
  import { inboxLive } from './threadInbox.svelte';
  import { threadMeta } from './threadMeta.svelte';
  import { threadClass, threadRowState } from './threadNav.svelte';
  import {
    delegatedParentId,
    isThreadSession,
    projectName,
    projectNameFromCwd,
    repoForCwd,
    sessionBranch,
  } from './threadsHelpers';
  import { FilterPopover, FolderPickerModal, OriginGroupsView, ProjectGroupsView } from './threadLazy.svelte';
  import { threadsChrome } from './threadsChrome.svelte';
  import { buildSidebarLegacyThreadMenu, reviveLegacyThread } from './threadMenu';
  import { asThreadSession, isRuntimeThread, runtimeThreads } from './runtime/runtimeThreads.svelte';
  import { bulkArchiveOrCloseThreads, bulkDeleteThreads, bulkHistoryThreads, bulkPinThreads } from './threadBulkActions';
  import { threads } from './threadsStore.svelte';

  interface Props {
    onselect?: () => void;
    onstartroom: (sessionId: string) => void;
  }
  let { onselect, onstartroom }: Props = $props();

  const search = $derived(threads.sidebarSearch);
  const onlyNeedsYou = $derived(threadsChrome.onlyNeedsYou);
  const hasFilter = $derived(!!search.trim() || threads.projectFilters.length > 0 || onlyNeedsYou);
  const historyExpanded = $derived(threads.historyExpanded);
  const workingExpanded = $derived(threads.workingExpanded);
  const foldedFamilies = $derived(threads.foldedFamilies);
  let selectMode = $state(false);
  let sel = $state<Set<string>>(new Set());
  let archivedError = $state<string | null>(null);
  let sidebarBodyEl = $state<HTMLDivElement | null>(null);

  $effect(() => {
    if (!selectMode) return;
    const onEsc = (e: KeyboardEvent): void => {
      if (e.key === 'Escape') { e.preventDefault(); setSelectMode(false); }
    };
    window.addEventListener('keydown', onEsc);
    return () => window.removeEventListener('keydown', onEsc);
  });

  async function loadArchived(more = false): Promise<void> {
    archivedError = null;
    try {
      await ws.loadArchived(more);
    } catch (e) {
      archivedError = loadErrorText(e);
    }
  }

  $effect(() => inboxLive.mount());
  // Pins / History / "seen" live on the thread: hear other devices, move this
  // browser's old local lists over once, and mark the thread in front as seen.
  $effect(() => threadMeta.mount(() => (threads.newDraftMode ? null : threads.focusedSessionId)));
  $effect(() => void threads.migrateLocal());
  $effect(() => threadMeta.markSeen(threads.newDraftMode ? null : threads.focusedSessionId));
  let addingProject = $state(false);

  // Lazy-load archived sessions when History is expanded or when searching.
  $effect(() => {
    if ((historyExpanded || search.trim() !== '') && !ws.archivedLoaded && !ws.archivedLoading && !archivedError) {
      void loadArchived(false);
    }
  });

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
  // Every workspace's threads (the desktop and the phone may have different
  // workspaces open; the same person sees the same threads on both).
  const allLiveThreads = $derived([
    ...[...ws.sessions, ...ws.otherWsSessions].filter((s) => !s.archived && isThreadSession(s, allPool)),
    ...runtimeThreads.rows(),
  ]);

  // A worktree thread files under its main checkout (worktreeProjects): learn
  // the worktrees of each repo a thread works in, once per repo.
  $effect(() => {
    const repos = [...git.repos, ...git.allRepos];
    const seen = new Set<string>();
    for (const s of allLiveThreads) {
      const r = s.cwd ? repoForCwd(s.cwd, repos) : null;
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
    return [...map.values()];
  });

  const activeFilterLabel = $derived.by(() => {
    const keys = threads.projectFilters;
    if (keys.length === 0) return 'All projects';
    if (keys.length > 1) return `${keys.length} projects`;
    return projectOptions.find((p) => p.key === keys[0])?.label ?? folderLabel(keys[0]);
  });

  function matchesFilters(s: Session): boolean {
    if (!threads.inProjectFilter(s.cwd)) return false;
    if (onlyNeedsYou && !threadNeedsYou(s.id) && inboxLive.kindsOf(s.id).length === 0) return false;
    const q = search.trim().toLowerCase();
    if (!q) return true;
    const br = sessionBranch(s, git.repos, git.statusById) ?? '';
    const proj = folderLabel((s.cwd ?? '').replace(/\/+$/, ''));
    return (
      s.title.toLowerCase().includes(q) ||
      s.provider.toLowerCase().includes(q) ||
      (s.cwd ?? '').toLowerCase().includes(q) ||
      proj.toLowerCase().includes(q) ||
      br.toLowerCase().includes(q)
    );
  }

  // Agent runs and other modules' helpers fold into their own groups
  // (threadOrigins.ts), out of the projects and History.
  const isMain = (s: Session): boolean => threadOrigin(s) === 'main' && matchesFilters(s);
  const filteredLive = $derived(allLiveThreads.filter(isMain));
  const sideGroups = $derived(originGroups([...allLiveThreads, ...runtimeThreads.rows(true)].filter(matchesFilters)));

  // Pinned on the thread itself (threadMeta): every device shows the same.
  const pinnedThreads = $derived.by(() => {
    const byId = new Map<string, Session>();
    for (const s of allLiveThreads) byId.set(s.id, s);
    for (const s of ws.archivedSessions) if (isThreadSession(s, allPool)) byId.set(s.id, s);
    return [...byId.values()]
      .filter((s) => threadMeta.pinned(s.id) && matchesFilters(s))
      .sort((a, b) => threadMeta.cameBackAt(b).localeCompare(threadMeta.cameBackAt(a)));
  });

  // The inbox (threadInbox.ts): every live thread that is not pinned or in
  // History, split into the main list and "Working"; a family moves together
  // and its children nest under it, foldable.
  /** The focused thread's parents: their subagents open, so it stays in view. */
  const focusedParents = $derived.by(() => {
    const out = new Set<string>();
    // One row by id (`rows()` sorts every thread per call).
    const live = (id: string) => { const r = runtimeThreads.get(id); return r && r.status !== 'closed' ? asThreadSession(r) : undefined; };
    let cur = threads.focusedSessionId ? allPool.get(threads.focusedSessionId) ?? live(threads.focusedSessionId) : undefined;
    for (let p = cur ? delegatedParentId(cur) : null; p && !out.has(p); p = cur ? delegatedParentId(cur) : null) {
      out.add(p);
      cur = allPool.get(p) ?? live(p);
    }
    return out;
  });
  const isFolded = (id: string): boolean => foldedFamilies[id] !== false && !focusedParents.has(id);
  /** The class a row shows (ThreadSidebarRow derives the same). Decoupled from `focusedSessionId` so clicking does not re-sort. */
  function classOf(s: Session): ReturnType<typeof inboxClass> {
    const st = threadRowState(s);
    return threadClass(s, st.key !== 'needs-you' && threadMeta.unread(s.id, ws.unread[s.id] === true || runtimeThreads.unread[s.id] === true));
  }
  const score = (s: Session): number => inboxScore(classOf(s));
  function filterFolded(rows: readonly FamilyRow[], folded: (id: string) => boolean): FamilyRow[] {
    const hidden = new Set<string>(), out: FamilyRow[] = [];
    for (const row of rows) {
      if (hidden.has(row.session.id)) { for (const k of row.kids) hidden.add(k); continue; }
      out.push(row);
      if (row.kids.length > 0 && folded(row.session.id)) for (const k of row.kids) hidden.add(k);
    }
    return out;
  }
  const unsettledLive = $derived(filteredLive.filter((s) => !threads.isSettled(s.id) && !threads.isPinned(s.id)));
  const cameBack = (s: Session): string => threadMeta.cameBackAt(s);
  const allSections = $derived(inboxSections(unsettledLive, classOf, delegatedParentId, undefined, cameBack));
  const sections = $derived({ main: filterFolded(allSections.main, isFolded), working: filterFolded(allSections.working, isFolded) });
  const mainPool = $derived.by(() => {
    const workingIds = new Set(allSections.working.map((r) => r.session.id));
    return unsettledLive.filter((s) => !workingIds.has(s.id));
  });
  const grouped = $derived(threads.groupByProject);
  const ideDiscoveredProjects = $derived(ideProjects.projectsFor(allLiveThreads));
  const ideGrouping = $derived(groupThreadsByIdeProject(ideDiscoveredProjects, grouped ? mainPool : []));

  const ideProjectGroups = $derived.by((): OrderedIdeProjectGroup[] => {
    const q = search.trim().toLowerCase();
    if (!grouped) return [];
    return ideGrouping.groups
      .filter((grp) => {
        if (
          threads.projectFilters.length > 0 &&
          grp.items.length === 0 &&
          !grp.project.folders.some((f) => threads.inProjectFilter(f))
        ) {
          return false;
        }
        if (q && grp.items.length === 0) {
          return (
            grp.project.name.toLowerCase().includes(q) ||
            grp.project.primaryRoot.toLowerCase().includes(q)
          );
        }
        return true;
      })
      .map((grp) => ({
        ...grp,
        ordered: inboxOrder(grp.items, score, delegatedParentId, isFolded, cameBack),
      }));
  });

  // Projects → their unsettled threads (excluding threads already grouped under IDE Projects).
  const projectGroups = $derived.by(() => {
    if (!grouped) return [];
    const groups = new Map<string, { key: string; label: string; cwd: string; items: Session[] }>();
    const claimedIdeFolders = new Set(
      ideDiscoveredProjects.flatMap((p) => p.folders.map((f) => canonicalIdePath(f))),
    );
    const ensure = (cwd: string) => {
      let g = groups.get(cwd);
      if (!g) {
        g = { key: cwd, label: folderLabel(cwd, ws.current?.name ?? 'Workspace'), cwd, items: [] };
        groups.set(cwd, g);
      }
      return g;
    };
    for (const s of mainPool) {
      if (ideGrouping.matchedSessionIds.has(s.id)) continue;
      ensure(worktreeProjects.root(s.cwd ?? ws.current?.root_path ?? '~') || '~').items.push(s);
    }
    if (!search.trim()) {
      // First open with no threads: the open workspace's project, ready for one.
      const root = ws.current?.root_path?.replace(/\/+$/, '');
      if (root && groups.size === 0 && ideGrouping.groups.length === 0 && threads.inProjectFilter(root)) ensure(root);
      for (const p of threads.extraProjects) {
        if (claimedIdeFolders.has(canonicalIdePath(p))) continue;
        if (threads.inProjectFilter(p)) ensure(p);
      }
    }
    // Pinned projects first (in pin order), then deterministic alphabetical order so
    // adding or deleting a thread never shuffles project groups around.
    const pinRank = (k: string): number => {
      const i = threads.pinnedProjects.indexOf(k);
      return i < 0 ? Number.MAX_SAFE_INTEGER : i;
    };
    return [...groups.values()]
      .sort((a, b) => pinRank(a.key) - pinRank(b.key) || a.label.localeCompare(b.label) || a.key.localeCompare(b.key))
      .map((g) => ({ ...g, ordered: inboxOrder(g.items, score, delegatedParentId, isFolded, cameBack) }));
  });

  // History combines settled + archived daemon threads; build full array only when expanded.
  function visitHistory(fn: (s: Session, kind: 'settled' | 'archived') => void): void {
    const seen = new Set<string>();
    for (const s of filteredLive) if (threads.isSettled(s.id)) { seen.add(s.id); fn(s, 'settled'); }
    for (const s of ws.archivedSessions) if (!seen.has(s.id) && isThreadSession(s, allPool) && isMain(s)) { seen.add(s.id); fn(s, 'archived'); }
    for (const s of runtimeThreads.rows(true)) if (!seen.has(s.id) && isMain(s)) fn(s, 'archived');
  }
  const historyItems = $derived.by(() => {
    if (!historyExpanded) {
      const fid = threads.focusedSessionId;
      if (!fid) return [] as { session: Session; kind: 'settled' | 'archived' }[];
      const liveHit = filteredLive.find((s) => s.id === fid && threads.isSettled(s.id));
      if (liveHit) return [{ session: liveHit, kind: 'settled' as const }];
      const archHit = ws.archivedSessions.find((s) => s.id === fid && isThreadSession(s, allPool) && isMain(s))
        ?? runtimeThreads.rows(true).find((s) => s.id === fid && isMain(s));
      return archHit ? [{ session: archHit, kind: 'archived' as const }] : [];
    }
    const combined: { session: Session; kind: 'settled' | 'archived' }[] = [];
    visitHistory((session, kind) => combined.push({ session, kind }));
    return combined;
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
    for (const s of ws.archivedSessions) if (!seen.has(s.id) && isThreadSession(s, allPool) && threadOrigin(s) === 'main') seen.add(s.id);
    for (const s of runtimeThreads.rows(true)) if (!seen.has(s.id) && threadOrigin(s) === 'main') seen.add(s.id);
    return seen.size;
  });

  // The order next / previous thread and "Next that needs you" walk (threadNav).
  $effect(() => {
    const lists = grouped ? [...ideProjectGroups.map((g) => ({ items: g.ordered })), ...projectGroups.map((g) => ({ items: g.ordered }))] : [{ items: allSections.main }];
    threadNav.order = sidebarOrder(pinnedThreads, [...lists, { items: allSections.working }], sideGroups);
  });
  $effect(() =>
    registry.register('threads-nav', [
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
        ? [{ label: 'Open in IDE', icon: 'ide' as const, action: () => openProjectInIde(grp.cwd, null) }]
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

  async function reopenArchived(s: Session, beside = false): Promise<void> {
    threads.unsettle(s.id);
    // A closed runtime thread opens read-only: reading it starts no agent.
    // Its view's "Revive" bar, a new message or ⋯ › Reopen thread bring it back.
    if (s.archived && !isRuntimeThread(s)) {
      if (!(await reviveLegacyThread(s, false))) return;
    }
    if (beside) threads.openBeside(s.id);
    else threads.selectThread(s.id);
    onselect?.();
  }

  function showThreadMenu(e: MouseEvent, s: Session): void {
    e.preventDefault();
    e.stopPropagation();
    if (isRuntimeThread(s)) {
      const ev = { preventDefault() {}, stopPropagation() {}, currentTarget: e.currentTarget, type: e.type, detail: e.detail, clientX: e.clientX, clientY: e.clientY } as unknown as MouseEvent;
      void import('./runtime/runtimeMenu').then(({ runtimeThreadMenu }) => {
        ctxMenu.show(ev, runtimeThreadMenu(s.id));
      });
      return;
    }
    ctxMenu.show(
      e,
      buildSidebarLegacyThreadMenu(s, {
        onreopen: (sess, beside) => void reopenArchived(sess, beside),
        onstartroom,
        onselect,
      }),
    );
  }

  const canSelect = (s: Session): boolean => !s.archived && (isRuntimeThread(s) || ws.canEditSession(s));
  const selectable = $derived.by(() => {
    const seen = new Set<string>();
    const out: Session[] = [];
    for (const s of [...pinnedThreads, ...sections.main.map((r) => r.session), ...(workingExpanded ? sections.working.map((r) => r.session) : [])]) {
      if (!seen.has(s.id) && canSelect(s)) { seen.add(s.id); out.push(s); }
    }
    return out;
  });
  const selRows = $derived(selectable.filter((s) => sel.has(s.id)));
  function toggleSel(id: string): void {
    const next = new Set(sel);
    if (!next.delete(id)) next.add(id);
    sel = next;
  }
  function setSelectMode(on: boolean): void {
    selectMode = on;
    if (!on) sel = new Set();
  }
  async function archiveSelected(): Promise<void> { if (await bulkArchiveOrCloseThreads(selRows)) setSelectMode(false); }
  async function pinSelected(): Promise<void> { if (await bulkPinThreads(selRows)) setSelectMode(false); }
  async function historySelected(): Promise<void> { if (await bulkHistoryThreads(selRows)) setSelectMode(false); }
  async function deleteSelected(): Promise<void> { if (await bulkDeleteThreads(selRows)) setSelectMode(false); }

  function handleRowClick(e: MouseEvent, s: Session): void {
    if (selectMode && canSelect(s)) return toggleSel(s.id);
    const split = e.metaKey || e.ctrlKey;
    if (s.archived) {
      void reopenArchived(s, split);
      return;
    }
    threads.unsettle(s.id);
    // A terminal thread of another workspace opens there (its pane reads the
    // open workspace's sessions).
    if (!ws.getSession(s.id) && !isRuntimeThread(s)) {
      void ws.select(s.workspace_id).then((ok) => {
        if (ok) threads.selectThread(s.id);
      });
    } else threads.selectThread(s.id, { split });
    onselect?.();
  }
  function toggleFamily(id: string): void {
    threads.setFoldedFamily(id, !isFolded(id));
  }
  // Hundreds of rows: the first screenful renders at once, the rest follows
  // in small chunks after the first paint (folds render nothing until open).
  const FIRST_ROWS = 30;
  const ROW_CHUNK = 60;
  let rowCap = $state(FIRST_ROWS);
  $effect(() => {
    const n = sections.main.length;
    if (rowCap >= n) return;
    const t = setTimeout(() => (rowCap = Math.min(n, rowCap + ROW_CHUNK)), 16);
    return () => clearTimeout(t);
  });
  const mainRows = $derived.by(() => {
    const m = sections.main;
    if (m.length <= rowCap) return m;
    const out = m.slice(0, rowCap);
    const f = m.find((r) => r.session.id === threads.focusedSessionId);
    if (f && !out.includes(f)) out.push(f);
    return out;
  });

  // ⋯: what used to be the top row's and the footer's icon buttons.
  let syncing = $state(false);
  async function sync(): Promise<void> {
    if (syncing) return;
    syncing = true;
    try {
      threadRepos.reset();
      const tasks: Promise<unknown>[] = [
        ws.refreshSessions(),
        ws.refreshOtherSessions(),
        runtimeThreads.loadAll({ force: true, workspaces: [ws.currentId] }),
      ];
      if (ws.currentId) tasks.push(git.loadRepos(ws.currentId, true));
      const results = await Promise.allSettled(tasks);
      for (const id of Object.keys(git.statusById)) void git.refreshStatus(id);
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
      { label: 'Add project…', icon: 'folder', action: () => (addingProject = true) },
      { label: 'Pull requests', icon: 'branch', action: () => { threadsChrome.stageView = 'prs'; onselect?.(); } },
      { label: 'Threads settings…', icon: 'gear', action: () => (threadsChrome.sheet = 'settings') },
      { label: 'Usage…', icon: 'chart', action: () => (threadsChrome.sheet = 'usage') },
      { separator: true },
      { label: 'Refresh threads and git status', icon: 'refresh', disabled: syncing, action: () => void sync() },
    ];
  }

  let searchInputEl = $state<HTMLInputElement | null>(null);
  function clearSearch(): void { threads.setSidebarSearch(''); searchInputEl?.focus(); }
  function clearAllFilters(): void { threads.setSidebarSearch(''); threads.projectFilters = []; threadsChrome.onlyNeedsYou = false; }
  function onSearchKey(e: KeyboardEvent): void {
    if (e.key === 'Escape') { e.preventDefault(); if (search) clearSearch(); else searchInputEl?.blur(); }
    else if (e.key === 'ArrowDown') { e.preventDefault(); sidebarBodyEl?.querySelector<HTMLElement>('.tr-main')?.focus(); }
    else if (e.key === 'Enter') { const first = sidebarBodyEl?.querySelector<HTMLElement>('.tr-main'); if (first) { e.preventDefault(); first.click(); } }
  }
</script>

{#snippet familyRows(rows: readonly { session: Session; child: boolean; kids: string[]; detached: boolean }[])}
  {#each rows as item (item.session.id)}
    <ThreadSidebarRow
      session={item.session}
      variant="active"
      child={item.child}
      select={selectMode && canSelect(item.session) ? { on: true, checked: sel.has(item.session.id), ontoggle: () => toggleSel(item.session.id) } : null}
      family={{ kids: item.kids, detached: item.detached, folded: isFolded(item.session.id), ontoggle: () => toggleFamily(item.session.id) }}
      onrowclick={handleRowClick}
      onreopen={(sess, beside) => void reopenArchived(sess, beside)}
      onmenu={showThreadMenu}
      {onselect}
    />
  {/each}
{/snippet}

{#snippet selectionBar()}
  <div class="th-sel-bar" data-testid="threads-select-tools">
    <label class="th-sel-count">
      <input type="checkbox" aria-label="Select all threads" checked={selRows.length > 0 && selRows.length === selectable.length} indeterminate={selRows.length > 0 && selRows.length < selectable.length} onchange={() => (sel = selRows.length === selectable.length ? new Set() : new Set(selectable.map((s) => s.id)))} />
      <span class="ellipsis">{selRows.length > 0 ? selRows.length : 'All'}</span>
    </label>
    <button type="button" class="btn small ghost" disabled={selRows.length === 0} title="Pin or unpin selected" onclick={() => void pinSelected()}>Pin</button>
    <button type="button" class="btn small ghost" disabled={selRows.length === 0} title="Move selected to History" onclick={() => void historySelected()}>History</button>
    <button type="button" class="btn small ghost" disabled={selRows.length === 0} data-testid="threads-archive-selected" onclick={() => void archiveSelected()}>Archive</button>
    <button type="button" class="btn small ghost th-del" disabled={selRows.length === 0} data-testid="threads-delete-selected" onclick={() => void deleteSelected()}>Delete…</button>
    <button type="button" class="btn small ghost" data-testid="threads-select-done" onclick={() => setSelectMode(false)}>Done</button>
  </div>
{/snippet}

<ListPane
  name="Threads"
  count={allLiveThreads.length}
  primary={{ icon: 'plus', label: 'New thread', onclick: () => newThreadIn(null), testid: 'threads-new-btn' }}
  menu={paneMenu}
  selection={selectMode ? selectionBar : undefined}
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
      <button
        type="button"
        class="icon-btn"
        class:th-on={onlyNeedsYou}
        aria-pressed={onlyNeedsYou}
        aria-label="Only what needs you"
        title={onlyNeedsYou ? 'Showing only threads that need you' : 'Only what needs you'}
        data-testid="threads-needs-filter"
        onclick={() => (threadsChrome.onlyNeedsYou = !threadsChrome.onlyNeedsYou)}
      ><Icon name="hand" size={14} /></button>
      {#if selectMode || selectable.length > 0}
        <button type="button" class="icon-btn" class:th-on={selectMode} aria-pressed={selectMode} aria-label="Select threads" title={selectMode ? 'Done selecting (Esc)' : 'Select threads'} data-testid="threads-select-toggle" onclick={() => setSelectMode(!selectMode)}>
          <Icon name={selectMode ? 'check' : 'square'} size={14} />
        </button>
      {/if}
      <button type="button" class="icon-btn" class:th-on={threads.projectFilters.length > 0} aria-haspopup="menu" aria-label="Filter by project: {activeFilterLabel}" title="Filter by project ({activeFilterLabel})" data-testid="threads-project-filter" aria-expanded={!!filterAnchor} onpointerenter={() => FilterPopover.prefetch()} onclick={(e) => (filterAnchor = filterAnchor ? null : e.currentTarget)}>
        <Icon name="filter" size={14} />
      </button>
    </div>
  {/snippet}
  {#snippet footer()}<ThreadSidebarFooter />{/snippet}

  {#if threads.projectFilters.length > 0 || onlyNeedsYou}
    <div class="th-filter-note">
      <span class="ellipsis">Showing {[onlyNeedsYou ? 'needs you' : null, threads.projectFilters.length > 0 ? activeFilterLabel : null].filter(Boolean).join(' · ')}</span>
      <button type="button" class="btn small ghost" data-testid="threads-filter-clear" onclick={() => { threads.projectFilters = []; threadsChrome.onlyNeedsYou = false; }}>Clear</button>
    </div>
  {/if}

  <!-- The list scrolls; Working and History stay pinned above the footer. -->
  <div class="th-body" bind:this={sidebarBodyEl}>
  <div class="th-scroll">
    {#if pinnedThreads.length > 0}
      <InboxFold label="Pinned" ariaLabel="Pinned threads">
        <div class="th-list" data-testid="threads-pinned-list">
          {#each pinnedThreads as s (s.id)}
            <ThreadSidebarRow session={s} variant="pinned" select={selectMode && canSelect(s) ? { on: true, checked: sel.has(s.id), ontoggle: () => toggleSel(s.id) } : null} onrowclick={handleRowClick} onreopen={(sess, beside) => void reopenArchived(sess, beside)} onmenu={showThreadMenu} {onselect} />
          {/each}
        </div>
      </InboxFold>
    {/if}

    {#if grouped ? ideProjectGroups.length === 0 && projectGroups.length === 0 : sections.main.length === 0}
      {#if hasFilter && pinnedThreads.length === 0 && sections.working.length === 0 && sideGroups.length === 0}
        <div class="th-empty">
          <p>{onlyNeedsYou ? 'Nothing needs you right now' : 'No threads match'}</p>
          <button type="button" class="btn small ghost" onclick={clearAllFilters}>Clear filters</button>
        </div>
      {:else if !hasFilter && sections.working.length === 0 && pinnedThreads.length === 0 && sideGroups.length === 0 && historyCount === 0}
        <div class="th-empty">
          <p>No threads yet</p>
          <button type="button" class="btn small ghost" data-testid="threads-empty-new" onclick={() => newThreadIn(null)}>New thread</button>
        </div>
      {/if}
    {:else if !grouped}
      <div class="th-list" data-testid="threads-active-list">
        {@render familyRows(mainRows)}
      </div>
    {:else}
      <LazyMount
        lazy={ProjectGroupsView}
        what="project groups"
        variant="compact"
        props={{
          ideGroups: ideProjectGroups,
          groups: projectGroups,
          foldedFamilies,
          rows: familyRows,
          ontogglefamily: toggleFamily,
          onnewthread: newThreadIn,
          onprojectmenu: showProjectMenu,
          onrowclick: handleRowClick,
          onreopen: (sess: Session, beside: boolean) => void reopenArchived(sess, beside),
          onmenu: showThreadMenu,
          onselect,
        }}
      />
    {/if}

    {#if sideGroups.length > 0}
      <LazyMount
        lazy={OriginGroupsView}
        what="other thread groups"
        variant="compact"
        props={{
          groups: sideGroups,
          onrowclick: handleRowClick,
          onreopen: (sess: Session, beside: boolean) => void reopenArchived(sess, beside),
          onmenu: showThreadMenu,
          onselect,
        }}
      />
    {/if}

  </div>
  <!-- Nothing above (every live thread is working): the fold takes the room, no cramped inner scroll. -->
  <div class="th-folds" class:fill={sections.working.length > 0 && mainPool.length === 0 && pinnedThreads.length === 0}>
    {#if sections.working.length > 0}
      <InboxFold label="Working" ariaLabel="Working threads" count={sections.working.filter((r) => !r.child).length} expanded={workingExpanded} testid="threads-working-toggle" ontoggle={() => threads.setWorkingExpanded(!workingExpanded)}>
        <div class="th-list" data-testid="threads-working-list">
          {@render familyRows(workingExpanded ? sections.working : sections.working.filter((r) => r.session.id === threads.focusedSessionId))}
        </div>
      </InboxFold>
    {/if}

    <InboxFold label="History" ariaLabel="History and archived threads" count={historyCount} expanded={historyExpanded} testid="threads-history-toggle" ontoggle={() => threads.setHistoryExpanded(!historyExpanded)}>
      {#if historyExpanded && archivedError && historyItems.length === 0}
        <LoadState what="archived threads" variant="compact" error={archivedError} empty onretry={() => void loadArchived(false)} />
      {:else}
        <div class="th-list" data-testid="threads-history-list">
          {#if historyExpanded && historyItems.length === 0 && !ws.archivedLoading}
            <p class="th-empty-row">
              {#if hasFilter}
                No matches in {plural(loadedHistoryTotal, 'loaded thread')}.{ws.archivedHasMore ? ' Load older threads to search further back.' : ''}
              {:else}
                Threads you move to History or close appear here.
              {/if}
            </p>
          {:else}
            {#each historyItems as h (h.session.id)}
              <ThreadSidebarRow
                session={h.session}
                variant="history"
                onrowclick={handleRowClick}
                onreopen={(sess, beside) => void reopenArchived(sess, beside)}
                onmenu={showThreadMenu}
                {onselect}
              />
            {/each}
          {/if}
          {#if historyExpanded && archivedError}
            <LoadState what="archived threads" variant="compact" error={archivedError} empty onretry={() => void loadArchived(ws.archivedLoaded)} />
          {:else if historyExpanded && ws.archivedHasMore}
            {#if hasFilter && historyItems.length > 0}
              <p class="th-history-scope">Searched {plural(loadedHistoryTotal, 'loaded thread')}</p>
            {/if}
            <button
              type="button"
              class="btn small ghost th-more"
              data-testid="threads-history-load-more"
              disabled={ws.archivedLoading}
              onclick={() => void loadArchived(true)}
            >
              {ws.archivedLoading ? 'Loading more…' : 'Load older threads'}
            </button>
          {/if}
        </div>
      {/if}
    </InboxFold>
  </div>
  </div>
</ListPane>

{#if filterAnchor && FilterPopover.component}
  <FilterPopover.component
    anchor={filterAnchor}
    projects={projectOptions}
    {homePath}
    onclose={() => (filterAnchor = null)}
    onsettings={(e: MouseEvent, p: { key: string; label: string; cwd: string }) => showProjectMenu(e, p)}
  />
{/if}

{#if addingProject && FolderPickerModal.component}
  <FolderPickerModal.component
    title="Add project"
    start={ws.current?.root_path ?? homePath ?? ''}
    onpick={(picked) => {
      addingProject = false;
      threads.addProject(picked);
      newThreadIn(picked.replace(/\/+$/, ''));
    }}
    onclose={() => (addingProject = false)}
  />
{/if}

<style>
  /* The pane's one search row: a field with the project filter at its end. */
  .th-on { color: var(--accent-text); }
  .th-search input[type='search']::-webkit-search-cancel-button { display: none; }
  .th-sel-bar { flex: 1; min-width: 0; display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-1); }
  .th-del { color: var(--danger); }
  .th-sel-count { display: flex; align-items: center; gap: var(--sp-2); min-width: 0; flex: 1; padding-inline-start: 8px; font-size: var(--fs-s); color: var(--text-dim); white-space: nowrap; }
  .th-sel-bar :global(.btn) { flex: none; }
  .th-filter-note { display: flex; align-items: center; justify-content: space-between; gap: 8px; padding-inline: 14px 8px; font-size: var(--fs-s); color: var(--text-dim); flex-shrink: 0; }
  /* The pane body scrolls nothing itself: the inbox scrolls, Working and History stay pinned. */
  .th-body { block-size: 100%; min-height: 0; display: flex; flex-direction: column; }
  /* At most ~40 % of the sidebar; an open fold scrolls inside, its header stays. */
  .th-folds { flex-shrink: 0; max-block-size: 40%; display: flex; flex-direction: column; padding-block: var(--sp-2); border-block-start: 1px solid var(--separator); }
  .th-folds.fill { flex: 1 1 auto; max-block-size: none; }
  .th-body:has(.th-folds.fill) .th-scroll { flex: 0 1 auto; }
  .th-folds :global(.if-group) { flex: 0 1 auto; min-height: 0; }
  .th-folds .th-list { min-height: 0; overflow-y: auto; overflow-anchor: none; scrollbar-gutter: stable; }
  .th-scroll { flex: 1; min-height: 0; overflow-y: auto; overflow-anchor: none; scrollbar-gutter: stable; padding-block: var(--sp-2) var(--sp-4); display: flex; flex-direction: column; gap: var(--sp-5); }
  .th-list { display: flex; flex-direction: column; gap: 1px; }
  .th-empty { margin: 0; padding: 20px 8px; text-align: center; font-size: var(--fs-s); color: var(--text-dim); display: flex; flex-direction: column; align-items: center; gap: 6px; }
  .th-empty p { margin: 0; }
  .th-search-clear { flex-shrink: 0; }
  .th-empty-row { margin: 0; padding-block: 4px; padding-inline: 28px 8px; font-size: var(--fs-s); color: var(--text-dim); }
  .th-history-scope { margin: 4px 8px 0; font-size: var(--fs-xs); color: var(--text-dim); }
  .th-more { margin: 6px 8px; }
  @media (max-width: 640px) {
    .th-list > :global(.tsr-wrap:not(:last-child)) { border-block-end: 1px solid var(--separator); }
    .th-folds { max-block-size: 32%; }
  }
</style>
