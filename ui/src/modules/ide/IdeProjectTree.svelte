<script lang="ts" module>
  /** The open file the tree last revealed; outlives a remount (see the autoReveal effect). */
  let lastAutoReveal: string | null = null;
</script>

<script lang="ts">
  import { tick, untrack, type Snippet } from 'svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import Tabs, { type TabItem } from '../../lib/components/Tabs.svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { scrollBehavior } from '../../lib/motion';
  import type { MenuItem } from '../../lib/contextmenu.svelte';
  import { rowMenu } from '../../lib/rowMenu';
  import { ideDockPrefs } from './debug/ideDockPrefs.svelte';
  import type { ideGit as IdeGitSingleton } from './git/ideGitController.svelte';
  import { ideTreeDirIsDirty, ideTreeGitLetter, type IdeGitLetter } from './git/ideGitTreeOverlay';
  import type { IdeCompareMode } from './history/ideComparisonLoader';
  import type { FlatSymbolNode } from './history/IdeTreeSecondaryTabs.svelte';
  import type { FlatTreeNode } from './history/ideTreeNodeMenus';
  import { treeFilterMatches, treeNavAction, treeRevealScrollTop, treeRowHeight } from './history/ideTreeNav';
  import { nestSiblings } from './history/ideTreeNesting';
  import { ide, ideBasename, type IdeFsEntry, type IdeSymbolNode } from './ideStore.svelte';
  import { ideTreeDirErrors } from './store/ideTreeDirErrors.svelte';
  import { ideProjectHealth } from './store/ideProjectHealth.svelte';
  import { ideBreakpointsNav } from './debug/ideBreakpointsNav.svelte';
  import IdeProjectMissingState from './shell/IdeProjectMissingState.svelte';
  import { ideLayout, type IdeExplorerView } from './shell/ideLayout.svelte';
  import { newScratchFile, onScratches } from './shell/ideScratches.svelte';
  import { ideTabRestore } from './shell/ideProjectHelpers';
  import { IdeTreeLive, LEASE_HEARTBEAT_MS } from './store/ideTreeLive';
  import { treeScroll } from './store/ideProjectSwitch';
  import { pollWhileVisible } from '../../lib/poll';
  import { appLive } from '../../lib/live';

  const FolderPickerLazy = lazyComponent(() => import('../../lib/components/FolderPicker.svelte'));
  const IdeTreeSecondaryTabsLazy = lazyComponent(
    () => import('./history/IdeTreeSecondaryTabs.svelte'),
  );


  interface CompareModalRequest {
    mode: IdeCompareMode;
    path?: string;
    secondPath?: string | null;
    isDir?: boolean;
    filter?: 'all' | 'deleted';
    ref?: string | null;
    clipboardText?: string;
  }

  interface Props {
    onOpenCompare?: (opts: CompareModalRequest) => void;
    /** The pane's footer row (a phone: the project switcher). */
    footer?: Snippet;
  }

  let { onOpenCompare, footer }: Props = $props();

  const VIRTUAL_MIN = 150;
  // One row height for the virtualiser AND the CSS (`--tree-row-h`): 40 px touch rows on a
  // coarse pointer, the dense 26 px row otherwise; offsets stay exact either way.
  const ROW_H = treeRowHeight(typeof window !== 'undefined' && Boolean(window.matchMedia?.('(pointer: coarse)').matches));
  const OVERSCAN = 20;

  // The active view lives in ideLayout: the page names the pane (and the phone Back) after it.
  const activeTab = $derived(ideLayout.explorerView);
  // "Breakpoints (n)…" in the debugger's ⋯ asks for this view (`ideBreakpointsNav.seq` bumps).
  let seenBpSeq = ideBreakpointsNav.seq;
  $effect(() => { const seq = ideBreakpointsNav.seq; if (seq !== seenBpSeq) { seenBpSeq = seq; ideLayout.explorerView = 'breakpoints'; } });
  let treeScrollEl = $state<HTMLDivElement | undefined>(undefined), scrollTop = $state(0), scrollRaf = 0;
  function onTreeScroll(e: Event): void {
    treeScroll.top = (e.currentTarget as HTMLDivElement).scrollTop;
    if (scrollRaf) return;
    scrollRaf = requestAnimationFrame(() => { scrollRaf = 0; if (treeScrollEl) scrollTop = treeScrollEl.scrollTop; });
  }
  $effect(() => () => { if (scrollRaf) { cancelAnimationFrame(scrollRaf); scrollRaf = 0; } });
  // Back to the IDE (a remount): the tree goes back to where it was scrolled.
  treeScroll.pending ??= treeScroll.top;
  let clientHeight = $state(720);
  let addFolderPickerOpen = $state(false);
  let selectedDirPath = $state<string | null>(null);
  $effect(() => {
    void ide.target.root;
    selectedDirPath = null;
  });
  let manifestTreeModal = $state<{ title: string; output: string } | null>(null);
  let liveGit = $state<typeof IdeGitSingleton | null>(null);
  // One Tab stop for the whole tree (roving tabindex): the row last moved to with the arrow
  // keys, else the open file's row, else the first row.
  let focusKey = $state<string | null>(null);
  // Nested-file parents (go.mod over go.sum) the person opened; collapsed by default.
  let nestOpen = $state<Record<string, boolean>>({});
  // The filter input updates at once; the (whole-tree) filtering runs ~80 ms after typing stops.
  let filterDraft = $state(ide.treeFilter);
  let filterTimer: ReturnType<typeof setTimeout> | null = null;
  let renamingPath = $state<string | null>(null);
  let renameDraft = $state('');
  let renameBusy = $state(false);
  function onFilterInput(value: string): void {
    filterDraft = value;
    if (filterTimer) clearTimeout(filterTimer);
    if (!value) {
      filterTimer = null;
      ide.treeFilter = '';
      return;
    }
    filterTimer = setTimeout(() => { filterTimer = null; ide.treeFilter = value; }, 80);
  }
  function clearTreeFilter(): void {
    if (filterTimer) { clearTimeout(filterTimer); filterTimer = null; }
    filterDraft = '';
    ide.treeFilter = '';
  }
  function onFilterKeyDown(e: KeyboardEvent): void {
    if (e.key === 'Escape') {
      if (filterDraft || ide.treeFilter) {
        e.preventDefault();
        clearTreeFilter();
      }
      return;
    }
    if (e.key === 'ArrowDown' || e.key === 'Enter') {
      const idx = visibleNodes.findIndex((n) => !n.isProjectRoot && !n.loadError);
      const targetIdx = idx >= 0 ? idx : visibleNodes.findIndex((n) => !n.loadError);
      if (targetIdx >= 0) {
        e.preventDefault();
        void focusRow(targetIdx);
      }
    }
  }
  function selectRenameStem(el: HTMLInputElement): void {
    queueMicrotask(() => {
      el.focus();
      const val = el.value;
      const dot = val.lastIndexOf('.');
      const end = dot > 0 ? dot : val.length;
      el.setSelectionRange(0, end);
    });
  }
  function startInlineRename(entry: IdeFsEntry): void {
    renamingPath = entry.path;
    renameDraft = entry.name;
  }
  function cancelInlineRename(restoreKey?: string): void {
    renamingPath = null;
    renameDraft = '';
    if (restoreKey) {
      const idx = visibleIndexByKey.get(restoreKey);
      if (idx !== undefined) void focusRow(idx);
    }
  }
  async function commitInlineRename(entry: IdeFsEntry): Promise<void> {
    if (renameBusy) return;
    const nextName = renameDraft.trim();
    if (!nextName || nextName === entry.name || nextName.includes('/') || nextName.includes('..')) {
      cancelInlineRename(entry.path);
      return;
    }
    renameBusy = true;
    const nextPath = `${parentDirOfPath(entry.path).replace(/\/+$/, '')}/${nextName}`;
    try {
      await ide.mutateFs('rename', entry.path, nextPath);
    } finally {
      renameBusy = false;
      renamingPath = null;
      renameDraft = '';
      focusKey = nextPath;
    }
  }
  const EMPTY_NEST = { parentOf: new Map<string, string>(), childrenOf: new Map<string, IdeFsEntry[]>() };
  const nestCache = new WeakMap<readonly IdeFsEntry[], ReturnType<typeof nestSiblings>>();
  function cachedNestSiblings(entries: IdeFsEntry[], enabled: boolean): ReturnType<typeof nestSiblings> {
    if (!enabled || entries.length === 0) return EMPTY_NEST;
    let cached = nestCache.get(entries);
    if (!cached) {
      cached = nestSiblings(entries, true);
      nestCache.set(entries, cached);
    }
    return cached;
  }
  $effect(() => {
    const ext = ide.treeFilter;
    untrack(() => { if (!filterTimer && ext !== filterDraft) filterDraft = ext; });
  });
  $effect(() => () => { if (filterTimer) clearTimeout(filterTimer); });

  // Live tree: the daemon watches the folders shown here and names the ones whose entries
  // changed on disk (ideTreeLive). The lease follows the project and its open folders.
  const treeLive = new IdeTreeLive(ide);
  let leaseTimer: ReturnType<typeof setTimeout> | null = null;
  $effect(() => {
    void ide.target.root;
    void ide.target.kind;
    void ide.projectRoots;
    void ide.expandedDirs;
    void ide.childrenByDir;
    untrack(() => {
      if (leaseTimer) clearTimeout(leaseTimer);
      leaseTimer = setTimeout(() => { leaseTimer = null; treeLive.sync(); }, 250);
    });
  });
  $effect(() => {
    // Back to the window (Remote SSH's only refresh), or events were lost.
    const catchUp = (): void => {
      if (document.visibilityState === 'visible') treeLive.onFocus();
    };
    const offChanged = appLive.on(['ide_fs_changed'], (ev) => treeLive.apply(String(ev.client_id), (ev.dirs as string[] | undefined) ?? []));
    const offResync = appLive.onResync(() => treeLive.onResync());
    // Paused while hidden: the lease then lapses and the return to the window re-posts it.
    const beat = pollWhileVisible(() => treeLive.sync(true), { ms: LEASE_HEARTBEAT_MS, immediate: false });
    window.addEventListener('focus', catchUp);
    document.addEventListener('visibilitychange', catchUp);
    return () => {
      offChanged();
      offResync();
      beat.stop();
      window.removeEventListener('focus', catchUp);
      document.removeEventListener('visibilitychange', catchUp);
      if (leaseTimer) clearTimeout(leaseTimer);
      treeLive.release();
    };
  });

  $effect(() => {
    void import('./git/ideGitController.svelte').then((m) => {
      liveGit = m.ideGit;
    });
  });

  const normPath = (p: string): string => p.replace(/\/+$/, '') || '/';
  const parentDirOfPath = (fullPath: string): string => {
    const idx = fullPath.lastIndexOf('/');
    return idx > 0 ? fullPath.slice(0, idx) : ide.target.root;
  };
  function triggerNewTreeEntry(baseDir: string, op: 'create_file' | 'mkdir', extHint = ''): void {
    void import('./history/ideTreeNodeMenus').then((m) => m.promptCreateTreeEntry(baseDir, op, extHint));
  }
  function openCompareModal(opts: CompareModalRequest): void {
    if (onOpenCompare) {
      onOpenCompare(opts);
      return;
    }
    if (typeof window !== 'undefined') {
      window.dispatchEvent(new CustomEvent('otto:ide-open-compare', { detail: opts }));
    }
  }

  $effect(() => {
    void ide.target.root;
    void ide.projectRoots.length;
    void ide.treeRootEntries.length;
    void ide.activePath;
    const enabled = ideDockPrefs.gitStatusInTree;
    const g = liveGit;
    if (enabled && g) untrack(() => g.syncVisibleRoots({ probeAll: false }));
  });

  // Scroll back once the rows are there: at once from listings the store holds (a remount, a
  // project switched back to), else when the root load (open folders included) lands.
  // The person scrolling (wheel, touch, scrollbar, keys) wins over a scroll-back still waiting.
  $effect(() => {
    const el = treeScrollEl;
    if (!el) return;
    const cancel = (): void => { treeScroll.pending = null; };
    const kinds = ['wheel', 'touchstart', 'pointerdown', 'keydown'] as const;
    for (const k of kinds) el.addEventListener(k, cancel, { passive: true });
    return () => { for (const k of kinds) el.removeEventListener(k, cancel); };
  });
  $effect(() => {
    const el = treeScrollEl;
    void visibleNodes.length;
    const loading = ide.treeLoading;
    untrack(() => {
      const want = treeScroll.pending;
      if (!el || want === null) return;
      const room = el.scrollHeight - el.clientHeight;
      if (room < want && loading) return;
      treeScroll.pending = null;
      el.scrollTop = Math.min(want, Math.max(0, room));
      scrollTop = el.scrollTop;
    });
  });

  $effect(() => {
    const el = treeScrollEl;
    if (!el) return;
    clientHeight = el.clientHeight || 720;
    if (typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver(() => (clientHeight = el.clientHeight || 720));
    ro.observe(el);
    return () => ro.disconnect();
  });

  const flatSymbols = $derived.by((): FlatSymbolNode[] => {
    const out: FlatSymbolNode[] = [];
    const walk = (nodes: IdeSymbolNode[], depth: number): void => {
      for (let i = 0; i < nodes.length; i++) {
        out.push({ sym: nodes[i], depth });
        if (nodes[i].children?.length) walk(nodes[i].children!, depth + 1);
      }
    };
    walk(ide.activeSymbols, 0);
    return out;
  });

  // The views ARE the pane's header; a phone drops their counts (design.md §7.11).
  const explorerTabs = $derived<readonly TabItem<IdeExplorerView>[]>([
    { id: 'files', label: 'Files', testid: 'ide-tree-tab-files' },
    { id: 'structure', label: 'Structure', count: (!ideLayout.stack && flatSymbols.length) || undefined, testid: 'ide-tree-tab-structure' },
    { id: 'breakpoints', label: 'Breakpoints', count: (!ideLayout.stack && ide.allBreakpoints.length) || undefined, testid: 'ide-tree-tab-breakpoints' },
  ]);

  // Decouple `ide.activePath` from `visibleNodes` so switching tabs does not rebuild the
  // flattened tree + `nestSiblings()` maps/sets. Only changes when >4 roots + always-select
  // moves across a different secondary root.
  const activeExpandedRootPath = $derived.by((): string | null => {
    const roots = ide.projectRoots;
    if (roots.length <= 4 || !ideDockPrefs.alwaysSelectOpenedFile || !ide.activePath) return null;
    const curActive = normPath(ide.activePath);
    for (let r = 0; r < roots.length; r++) {
      if (roots[r].isPrimary) continue;
      const rp = normPath(roots[r].path);
      if (curActive === rp || curActive.startsWith(`${rp}/`)) return roots[r].path;
    }
    return null;
  });

  // Scale-disciplined multi-root project tree: in 30+ repo projects, attached
  // secondary roots start collapsed unless expanded or holding the active file.
  const visibleNodes = $derived.by((): FlatTreeNode[] => {
    const q = ide.treeFilter.trim().toLowerCase();
    const out: FlatTreeNode[] = [];
    const dirErrors = ideTreeDirErrors.byPath;
    const hits = treeFilterMatches(q, ide.projectRoots.map((r) => (r.isPrimary ? ide.treeRootEntries : (ide.childrenByDir[r.path] ?? []))), ide.childrenByDir);
    const matchesTree = (entry: IdeFsEntry): boolean => !hits || hits.has(entry.path);
    const pushDirError = (dirPath: string, depth: number): void => {
      const err = dirErrors[dirPath];
      if (err) out.push({ entry: { name: '', path: `${dirPath}\u0000error`, kind: 'file' }, depth, loadError: err, errorDir: dirPath });
    };
    const hidden = (entry: IdeFsEntry): boolean => /^__debug_bin\d*$/.test(entry.name) || (!ide.showHidden && entry.name.startsWith('.'));
    const walk = (entries: IdeFsEntry[], depth: number): void => {
      const nest = cachedNestSiblings(entries, ideDockPrefs.nestRelatedFiles);
      for (let i = 0; i < entries.length; i++) {
        const entry = entries[i];
        if (nest.parentOf.has(entry.path) || hidden(entry)) continue;
        const kids = nest.childrenOf.get(entry.path)?.filter((k) => !hidden(k));
        // Filtering: a parent stays (as context) when one of its nested files matches.
        const shownKids = kids?.filter(matchesTree);
        if (!matchesTree(entry) && !shownKids?.length) continue;
        if (kids?.length) {
          const open = Boolean(nestOpen[entry.path] || (q && shownKids?.length));
          out.push({ entry, depth, nestKids: kids.length, nestOpen: open });
          if (open) for (const kid of q ? shownKids! : kids) out.push({ entry: kid, depth: depth + 1 });
          continue;
        }
        out.push({ entry, depth });
        if (entry.kind === 'dir' && (ide.expandedDirs[entry.path] || Boolean(q && ide.childrenByDir[entry.path]))) {
          const kids = ide.childrenByDir[entry.path];
          if (kids) walk(kids, depth + 1);
          else if (ide.expandedDirs[entry.path]) pushDirError(entry.path, depth + 1);
        }
      }
    };

    const roots = ide.projectRoots;
    const manyRoots = roots.length > 4;
    const expandedActiveRoot = activeExpandedRootPath;
    for (let r = 0; r < roots.length; r++) {
      const root = roots[r];
      const rootKids = root.isPrimary ? ide.treeRootEntries : (ide.childrenByDir[root.path] ?? []);
      const holdsActive = expandedActiveRoot === root.path;
      const defaultExpanded = root.isPrimary || !manyRoots || holdsActive;
      const isExpanded = ide.expandedDirs[root.path] ?? defaultExpanded;
      out.push({
        entry: { name: root.isPrimary && onScratches() ? 'Scratches' : root.name, path: root.path, kind: 'dir' },
        depth: 0,
        isProjectRoot: true,
        isPrimaryRoot: root.isPrimary,
        defaultExpanded,
      });
      if (isExpanded || Boolean(q)) walk(rootKids, 1);
      if (isExpanded && !root.isPrimary && !ide.childrenByDir[root.path]) pushDirError(root.path, 1);
    }
    return out;
  });

  const rowKey = (node: FlatTreeNode): string => `${node.isProjectRoot ? 'root:' : ''}${node.entry.path}`;
  const rowExpanded = (node: FlatTreeNode): boolean =>
    node.nestKids ? Boolean(node.nestOpen) : node.entry.kind === 'dir' && Boolean(ide.expandedDirs[node.entry.path] ?? node.defaultExpanded ?? false);
  const toggleNest = (path: string): void => { nestOpen = { ...nestOpen, [path]: !nestOpen[path] }; };
  /** Revealing a nested file (go.sum) opens its parent (go.mod) first. */
  function openNestFor(path: string): void {
    if (!ideDockPrefs.nestRelatedFiles) return;
    const dir = parentDirOfPath(path);
    const siblings = ide.childrenByDir[dir] ?? (normPath(dir) === normPath(ide.target.root) ? ide.treeRootEntries : []);
    const parent = cachedNestSiblings(siblings, true).parentOf.get(path);
    if (parent && !nestOpen[parent]) nestOpen = { ...nestOpen, [parent]: true };
  }
  // Single-pass index + navigation projection over `visibleNodes` (`I12`) instead of
  // four separate full-tree passes (`visibleIndexByKey`, `visibleIndexByPath`,
  // `filteredMatchCount`, `navRows`).
  const treeProjection = $derived.by(() => {
    const nodes = visibleNodes;
    const expanded = ide.expandedDirs;
    const hasFilter = Boolean(ide.treeFilter.trim());
    const indexByKey = new Map<string, number>();
    const indexByPath = new Map<string, number>();
    const navRows = new Array<{ depth: number; isDir: boolean; expanded: boolean; loadError?: string }>(nodes.length);
    let filteredCount = 0;
    for (let i = 0; i < nodes.length; i++) {
      const n = nodes[i];
      indexByKey.set(rowKey(n), i);
      if (!n.isProjectRoot) {
        indexByPath.set(n.entry.path, i);
        if (hasFilter && !n.loadError) filteredCount++;
      }
      navRows[i] = {
        depth: n.depth,
        isDir: n.entry.kind === 'dir' || Boolean(n.nestKids),
        expanded: n.nestKids ? Boolean(n.nestOpen) : n.entry.kind === 'dir' && Boolean(expanded[n.entry.path] ?? n.defaultExpanded ?? false),
        loadError: n.loadError,
      };
    }
    return { indexByKey, indexByPath, filteredCount, navRows };
  });
  const visibleIndexByKey = $derived(treeProjection.indexByKey);
  const visibleIndexByPath = $derived(treeProjection.indexByPath);
  const filteredMatchCount = $derived(treeProjection.filteredCount);
  const navRows = $derived(treeProjection.navRows);
  const tabStopKey = $derived.by((): string | null => {
    const nodes = visibleNodes;
    if (focusKey && visibleIndexByKey.has(focusKey)) return focusKey;
    const activeIdx = ide.activePath ? visibleIndexByPath.get(ide.activePath) : undefined;
    if (activeIdx !== undefined) return rowKey(nodes[activeIdx]);
    const first = nodes.find((n) => !n.loadError);
    return first ? rowKey(first) : null;
  });

  /** Move keyboard focus to row `index`: scroll it into the (virtualized) window first. */
  async function focusRow(index: number): Promise<void> {
    const node = visibleNodes[index];
    if (!node) return;
    const key = rowKey(node);
    focusKey = key;
    if (treeScrollEl) {
      const top = index * ROW_H;
      if (top < treeScrollEl.scrollTop) treeScrollEl.scrollTop = top;
      else if (top + ROW_H > treeScrollEl.scrollTop + clientHeight) treeScrollEl.scrollTop = top + ROW_H - clientHeight;
      scrollTop = treeScrollEl.scrollTop;
    }
    await tick();
    treeScrollEl?.querySelector<HTMLElement>(`[data-tree-key="${CSS.escape(key)}"]`)?.focus();
  }

  function onTreeKeyDown(e: KeyboardEvent, node: FlatTreeNode, index: number): void {
    if (e.metaKey || e.ctrlKey || e.altKey) return;
    const isRtl = typeof document !== 'undefined' && (document.documentElement.dir === 'rtl' || getComputedStyle(treeScrollEl ?? document.documentElement).direction === 'rtl');
    const mappedKey = isRtl
      ? (e.key === 'ArrowLeft' ? 'ArrowRight' : e.key === 'ArrowRight' ? 'ArrowLeft' : e.key)
      : e.key;
    const act = treeNavAction(navRows, index, mappedKey, e.shiftKey);
    if (!act) return;
    e.preventDefault();
    e.stopPropagation();
    if (act.kind === 'focus') { void focusRow(act.index); return; }
    if (act.kind === 'menu') {
      const el = e.currentTarget instanceof HTMLElement ? e.currentTarget : null;
      if (el) void import('./history/ideTreeNodeMenus').then((m) => m.showTreeNodeContextMenu(el, node, menuCallbacks));
      return;
    }
    // Expand / collapse goes through the same path as a click (lazy child load included).
    focusKey = rowKey(node);
    if (node.nestKids) toggleNest(node.entry.path);
    else onNodeClick(node);
  }

  const treeWin = $derived.by(() => {
    const total = visibleNodes.length;
    if (total <= VIRTUAL_MIN) return { virtual: false, items: visibleNodes, startIdx: 0, topPx: 0, bottomPx: 0 };
    const viewH = Math.max(clientHeight, 260);
    const top = Math.max(0, Math.min(scrollTop, Math.max(0, total * ROW_H - viewH)));
    const start = Math.max(0, Math.floor(top / ROW_H) - OVERSCAN);
    const end = Math.min(total, Math.ceil((top + viewH) / ROW_H) + OVERSCAN);
    return { virtual: true, items: visibleNodes.slice(start, end), startIdx: start, topPx: start * ROW_H, bottomPx: Math.max(0, (total - end) * ROW_H) };
  });

  // Codex UX #53: keep a mounted row at tabindex=0 when virtualization unmounts `tabStopKey`.
  const mountedTabStopKey = $derived.by((): string | null => {
    const items = treeWin.items;
    if (!items.length) return null;
    if (tabStopKey) {
      const idx = visibleIndexByKey.get(tabStopKey);
      if (idx !== undefined && idx >= treeWin.startIdx && idx < treeWin.startIdx + items.length) return tabStopKey;
    }
    const fallback = items.find((n) => !n.loadError);
    return fallback ? rowKey(fallback) : null;
  });

  const treeWinGitMeta = $derived.by(() => {
    const enabled = ideDockPrefs.gitStatusInTree, overlay = enabled && liveGit ? liveGit.treeGitOverlay : null;
    return treeWin.items.map((node): { gitLetter: IdeGitLetter | null; dirtyDir: boolean } => {
      if (!enabled || node.loadError) return { gitLetter: null, dirtyDir: false };
      if (node.entry.kind === 'dir') return { gitLetter: null, dirtyDir: Boolean(overlay && ideTreeDirIsDirty(overlay, node.entry.path)) };
      const live = overlay ? ideTreeGitLetter(overlay, node.entry.path) : undefined;
      if (live !== undefined) return { gitLetter: live, dirtyDir: false };
      const raw = node.entry.git_status;
      const gitLetter: IdeGitLetter | null = (raw === 'M' || raw === 'A' || raw === 'D' || raw === 'U' || raw === 'R' || raw === 'C') ? raw : (raw === '?' ? 'U' : null);
      return { gitLetter, dirtyDir: false };
    });
  });

  // What is on screen drives the listings: a folder open but not listed yet (it came back
  // open with the project) is listed as it scrolls into view, a few at a time, and the live
  // tree re-lists folders that may have changed off screen once they show again.
  let lazyLoads = 0;
  $effect(() => {
    const items = treeWin.items;
    untrack(() => {
      const onScreen = new Set<string>();
      for (const n of items) {
        if (n.isProjectRoot || n.loadError) continue;
        onScreen.add(parentDirOfPath(n.entry.path));
        if (n.entry.kind !== 'dir' || !rowExpanded(n)) continue;
        onScreen.add(n.entry.path);
        if (ide.childrenByDir[n.entry.path] || ideTreeDirErrors.byPath[n.entry.path] || lazyLoads >= 4) continue;
        lazyLoads += 1;
        void ide.loadTree(n.entry.path).finally(() => { lazyLoads -= 1; });
      }
      treeLive.onScreen(onScreen);
    });
  });

  /** Scroll `path`'s row into view if it is not already (never moves focus). */
  async function scrollRowIntoView(path: string): Promise<void> {
    await tick();
    const el = treeScrollEl;
    const idx = visibleIndexByPath.get(path) ?? -1;
    if (idx < 0 || !el) return;
    const row = el.querySelector<HTMLElement>(`[data-tree-key="${CSS.escape(path)}"]`);
    const rowTop = row ? row.getBoundingClientRect().top - el.getBoundingClientRect().top + el.scrollTop : idx * ROW_H;
    const top = treeRevealScrollTop(rowTop, row?.offsetHeight || ROW_H, el.scrollTop, clientHeight);
    if (top !== null) el.scrollTo({ top, behavior: scrollBehavior() });
  }

  let lastRevealSeq = 0;
  $effect(() => {
    const req = ide.treeRevealRequest;
    if (!req || req.seq === lastRevealSeq) return;
    lastRevealSeq = req.seq;
    ideLayout.explorerView = 'files';
    untrack(() => openNestFor(req.path));
    void scrollRowIntoView(req.path);
  });

  // Reveal the active file only when "Always select opened file" is turned on (default OFF,
  // matching IntelliJ/GoLand): when toggled on or when the open tab changes while the Files
  // view shows, open its folders and bring its row into view — without taking focus. Coming
  // back to the IDE (a remount) or tabs coming back with the project (a switch, a reload) is
  // not the open tab changing: the tree stays as the person left it.
  let prevAlwaysSelect = ideDockPrefs.alwaysSelectOpenedFile;
  $effect(() => {
    const alwaysSelect = ideDockPrefs.alwaysSelectOpenedFile;
    const p = ide.activePath;
    const toggledOn = alwaysSelect && !prevAlwaysSelect;
    prevAlwaysSelect = alwaysSelect;
    if (!alwaysSelect) return;
    if (!p || activeTab !== 'files') return;
    if (!toggledOn && p === lastAutoReveal) return;
    lastAutoReveal = p;
    if (!toggledOn && ideTabRestore.active) return;
    // Already on screen in the flattened tree: just scroll; else the store opens its folders
    // (loading them) and sends a reveal request the effect above scrolls to.
    untrack(() => {
      openNestFor(p);
      if (visibleIndexByPath.has(p)) void scrollRowIntoView(p);
      else void ide.revealInProjectTree(p);
    });
  });

  function onNodeClick(node: FlatTreeNode, e?: MouseEvent): void {
    // A nested-file parent (go.mod): its chevron folds go.sum, the rest of the row opens it
    // (← / → fold from the keyboard).
    if (node.nestKids && e?.target instanceof Element && e.target.closest('.tree-chevron')) {
      toggleNest(node.entry.path);
      return;
    }
    if (node.entry.kind === 'dir') {
      selectedDirPath = node.entry.path;
      const curExpanded = ide.expandedDirs[node.entry.path] ?? node.defaultExpanded ?? false;
      if (node.isProjectRoot && ide.expandedDirs[node.entry.path] === undefined) {
        ide.expandedDirs = { ...ide.expandedDirs, [node.entry.path]: curExpanded };
      }
      if (!curExpanded && node.isProjectRoot && ideDockPrefs.gitStatusInTree) {
        void import('./git/ideGitController.svelte').then((m) => m.ideGit.ensureRootDetected(node.entry.path));
      }
      void ide.toggleDir(node.entry.path);
      return;
    }
    selectedDirPath = parentDirOfPath(node.entry.path);
    // A phone: the file is pushed over the list — the marked one too (it comes back unchanged).
    ideLayout.pane = 'editor';
    void ide.openFile(node.entry.path, { preview: false });
  }

  function onNodeKeyDown(e: KeyboardEvent, node: FlatTreeNode, index: number): void {
    onTreeKeyDown(e, node, index);
    if (e.defaultPrevented || node.isProjectRoot) return;
    if (
      (!e.metaKey && !e.ctrlKey && !e.altKey && e.key === 'F2' && !e.shiftKey) ||
      (e.shiftKey && !e.metaKey && !e.ctrlKey && !e.altKey && e.key === 'F6')
    ) {
      e.preventDefault();
      e.stopPropagation();
      startInlineRename(node.entry);
    } else if ((e.key === 'Delete' || (e.metaKey && e.key === 'Backspace')) && !e.shiftKey && !e.altKey) {
      e.preventDefault();
      e.stopPropagation();
      void import('./history/ideTreeNodeMenus').then((m) => m.confirmDeleteTreeEntry(node.entry));
    }
  }

  function openNodeMenu(e: MouseEvent, node: FlatTreeNode): void {
    e.preventDefault();
    e.stopPropagation();
    const el = e.currentTarget instanceof HTMLElement ? e.currentTarget : null;
    const savedAnchor =
      el && (e.detail === 0 || (e.type === 'click' && el.getBoundingClientRect().height <= 48))
        ? el
        : new MouseEvent('contextmenu', { clientX: e.clientX, clientY: e.clientY });
    void import('./history/ideTreeNodeMenus').then((m) => m.showTreeNodeContextMenu(savedAnchor, node, menuCallbacks));
  }

  /** The pane's ⋯ (after "Hide Files ⌘B"): what used to be five icon buttons. */
  function explorerMenu(): MenuItem[] {
    const local = ide.target.kind === 'local';
    return [
      ...(local
        ? [
            { label: 'Add folder to project…', icon: 'worktree', action: () => (addFolderPickerOpen = true) },
            { label: 'Local history and deleted files…', icon: 'clock', action: () => openCompareModal({ mode: 'local-history', path: selectedDirPath || ide.target.root || '', isDir: true, filter: 'all' }) },
          ]
        : []),
      { label: 'Show dotfiles', checked: ide.showHidden, action: () => { ide.showHidden = !ide.showHidden; void ide.loadTree(); } },
      {
        label: 'Always select opened file',
        checked: ideDockPrefs.alwaysSelectOpenedFile,
        action: () => {
          const next = !ideDockPrefs.alwaysSelectOpenedFile;
          ideDockPrefs.setAlwaysSelectOpenedFile(next);
          if (next && ide.activePath) void ide.revealInProjectTree(ide.activePath);
        },
      },
      { separator: true },
      { label: 'Collapse all folders', icon: 'fold', action: () => ide.collapseAllDirs() },
      { label: 'Refresh', icon: 'refresh', action: () => void ide.loadTree() },
    ];
  }
  const selectOpenedFile = $derived({ icon: 'target' as const, label: 'Select Opened File', disabled: !ide.activePath, testid: 'ide-tree-select-opened-file', onclick: () => void ide.revealInProjectTree() });
  const newFile = $derived(onScratches()
    ? { icon: 'plus' as const, label: 'New scratch file…', onclick: () => void newScratchFile(), testid: 'ide-tree-new-file' }
    : { icon: 'plus' as const, label: 'New file…', onclick: () => triggerNewTreeEntry(selectedDirPath || ide.target.root || '', 'create_file'), testid: 'ide-tree-new-file' });
  const menuCallbacks = { openCompare: openCompareModal, onOpenFolderPicker: () => (addFolderPickerOpen = true), onManifestOutput: (title: string, output: string) => (manifestTreeModal = { title, output }) };
</script>

{#snippet filesSearch()}
  <div class="tree-filter-wrap">
    <input class="input tree-filter" type="search" dir="ltr" aria-label="Filter loaded files" placeholder="Filter loaded files…" value={filterDraft} oninput={(e) => onFilterInput(e.currentTarget.value)} onkeydown={onFilterKeyDown} data-testid="ide-tree-filter" />
    {#if ide.treeFilter.trim()}<span class="tree-filter-count mono" title="Matching loaded files">{filteredMatchCount}</span>{/if}
  </div>
{/snippet}

<ListPane searchRow={activeTab === 'files' ? filesSearch : undefined} secondary={activeTab === 'files' ? selectOpenedFile : undefined} primary={activeTab === 'files' ? newFile : undefined} menu={activeTab === 'files' ? explorerMenu : undefined} footer={activeTab === 'files' ? footer : undefined} testid="ide-project-tree">
  {#snippet views()}<Tabs size="s" label="Project explorer views" idBase="ide-explorer" tabs={explorerTabs} value={activeTab} onchange={(id) => (ideLayout.explorerView = id)} />{/snippet}

  {#if activeTab === 'files'}
    <div class="tree-panel" role="tabpanel" id="ide-explorer-panel-files" aria-labelledby="ide-explorer-tab-files">
      <div class="tree-scroll" bind:this={treeScrollEl} onscroll={onTreeScroll}>
        {#if ideProjectHealth.issue && ide.treeError}<IdeProjectMissingState issue={ideProjectHealth.issue} />{:else}
        <LoadState what="project files" variant="compact" loading={ide.treeLoading} error={ide.treeError} empty={visibleNodes.length === 0} onretry={() => void ide.loadTree()}>
          {#snippet emptyView()}
            {#if ide.treeFilter.trim()}
              <EmptyState headingLevel={2} icon="folder" title="No matching loaded files" body="Clear the filter or search the entire project for “{ide.treeFilter.trim()}”." actionLabel="Clear filter" actionKind="secondary" onaction={clearTreeFilter}>
                <button type="button" class="btn small ghost" onclick={() => { const q = ide.treeFilter.trim(); ide.openSearchEverywhere('files'); window.dispatchEvent(new CustomEvent('otto:ide-search-seed', { detail: { query: q } })); }}>Search project for “{ide.treeFilter.trim()}”</button>
              </EmptyState>
            {:else}
              <EmptyState headingLevel={2} icon="folder" title={onScratches() ? 'No scratches yet' : 'Folder is empty'} body={onScratches() ? 'Jot down queries, notes, JSON or snippets — every workspace sees the same scratches.' : 'Create your first source file to start editing.'} actionLabel={onScratches() ? 'New scratch file' : 'New file'} actionKind="secondary" onaction={() => (onScratches() ? void newScratchFile() : triggerNewTreeEntry(ide.target.root, 'create_file'))} />
            {/if}
          {/snippet}

          <div class="tree-list" class:is-virtual={treeWin.virtual} role="tree" aria-label="Project files" style:--tree-row-h="{ROW_H}px">
            {#if treeWin.topPx > 0}<div style:block-size="{treeWin.topPx}px" aria-hidden="true"></div>{/if}
            {#each treeWin.items as node, localIdx (rowKey(node))}
              {@const rowIndex = treeWin.startIdx + localIdx}
              {#if node.loadError}
                <div class="tree-row tree-err-row" role="none" style:padding-inline-start="{8 + node.depth * 12}px" data-testid="ide-tree-dir-error">
                  <LoadState what={`“${ideBasename(node.errorDir ?? '')}”`} variant="compact" error={node.loadError} onretry={() => void ide.loadTree(node.errorDir)} />
                </div>
              {:else if !node.isProjectRoot && renamingPath === node.entry.path}
                <div class="tree-row side-row tree-rename-row" role="none" style:--side-depth={node.depth - 1}>
                  <span class="tree-chevron" aria-hidden="true"></span>
                  <span class="tree-kind" class:is-dir={node.entry.kind === 'dir'}><Icon name={node.entry.kind === 'dir' ? 'folder' : 'file'} size={14} /></span>
                  <input class="input tree-rename-input" type="text" dir="ltr" aria-label="Rename {node.entry.name}" bind:value={renameDraft} disabled={renameBusy} use:selectRenameStem onkeydown={(e) => { if (e.key === 'Enter') { e.preventDefault(); void commitInlineRename(node.entry); } else if (e.key === 'Escape') { e.preventDefault(); cancelInlineRename(rowKey(node)); } }} onblur={() => void commitInlineRename(node.entry)} data-testid="ide-tree-inline-rename" />
                </div>
              {:else}
              {@const isExpanded = rowExpanded(node)}
              {@const meta = treeWinGitMeta[localIdx]}
              {@const gitLetter = meta?.gitLetter ?? null}
              {@const dirtyDir = meta?.dirtyDir ?? false}
              <div class="tree-row side-row" class:active={!node.isProjectRoot && ide.activePath === node.entry.path} class:selected={!node.isProjectRoot && ide.activePath === node.entry.path} class:is-root={Boolean(node.isProjectRoot)} role="none" style:--side-depth={node.isProjectRoot ? 0 : node.depth - 1} data-testid={node.isProjectRoot ? (node.isPrimaryRoot ? 'ide-tree-root-node' : 'ide-tree-attached-root') : undefined}>
                <button type="button" class="tree-item side-row-main" data-side-row dir="ltr" role="treeitem" aria-level={node.depth + 1} aria-selected={!node.isProjectRoot && ide.activePath === node.entry.path} tabindex={rowKey(node) === mountedTabStopKey ? 0 : -1} data-tree-key={rowKey(node)} onfocus={() => (focusKey = rowKey(node))} aria-expanded={node.entry.kind === 'dir' || node.nestKids ? isExpanded : undefined} data-ignored={node.entry.ignored ? 'true' : undefined} aria-current={node.entry.kind !== 'dir' && ide.activePath === node.entry.path ? 'true' : undefined} onclick={(e) => onNodeClick(node, e)} ondblclick={() => node.entry.kind !== 'dir' && void ide.openFile(node.entry.path, { preview: false })} onkeydown={(e) => onNodeKeyDown(e, node, rowIndex)} oncontextmenu={(e) => openNodeMenu(e, node)} use:rowMenu title={node.isProjectRoot ? node.entry.path : `${ide.relativePath(node.entry.path)}${node.entry.ignored ? ' — ignored by .gitignore' : ''}`}>
                  {#if node.isProjectRoot}
                    <span class="tree-name side-row-title is-root-name" data-git={gitLetter ?? undefined}>{node.entry.name}</span>
                    {#if dirtyDir}<span class="tree-dirty-dot" title="Contains uncommitted Git changes" aria-hidden="true"></span>{/if}
                    <span class="tree-chevron tree-root-chevron"><Icon name={isExpanded ? 'chevronDown' : 'chevronRight'} size={12} noflip /></span>
                  {:else}
                  {#if node.entry.kind === 'dir'}
                    <span class="tree-chevron"><Icon name={isExpanded ? 'chevronDown' : 'chevronRight'} size={12} noflip /></span>
                  {:else if node.nestKids}
                    <span class="tree-chevron" data-testid="ide-tree-nest-toggle"><Icon name={isExpanded ? 'chevronDown' : 'chevronRight'} size={12} noflip /></span>
                  {:else}
                    <span class="tree-chevron" aria-hidden="true"></span>
                  {/if}
                  <span class="tree-kind" class:is-dir={node.entry.kind === 'dir'} class:is-ignored={Boolean(node.entry.ignored)}><Icon name={node.entry.kind === 'dir' ? 'folder' : 'file'} size={14} /></span>
                  <span class="tree-name side-row-title" class:is-ignored={Boolean(node.entry.ignored)} data-git={gitLetter ?? undefined}>{node.entry.name}</span>
                  {#if node.entry.ignored}<span class="sr-only" data-testid="ide-tree-ignored-label">, ignored by .gitignore</span>{/if}
                  {#if dirtyDir}<span class="tree-dirty-dot" title="Contains uncommitted Git changes" aria-hidden="true"></span>{/if}
                  {#if gitLetter}<span class="tree-git-mark mono" data-git={gitLetter} data-testid="ide-tree-git-status">{gitLetter === 'U' ? '?' : gitLetter}</span>{/if}
                  {/if}
                </button>
                <button type="button" class="icon-btn side-row-more tree-more" tabindex="-1" aria-hidden="true" aria-label="Actions for {node.entry.name}" title="Actions for {node.entry.name} (⇧F10)" onclick={(e) => openNodeMenu(e, node)}><Icon name="more" size={14} /></button>
              </div>
              {/if}
            {/each}
            {#if treeWin.bottomPx > 0}<div style:block-size="{treeWin.bottomPx}px" aria-hidden="true"></div>{/if}
          </div>
        </LoadState>
        {/if}
      </div>
    </div>
  {:else}
    <LazyMount lazy={IdeTreeSecondaryTabsLazy} what="structure & breakpoints" variant="panel" props={{ tab: activeTab, flatSymbols }} />
  {/if}
</ListPane>

{#if addFolderPickerOpen}
  <LazyMount lazy={FolderPickerLazy} what="folder picker" quiet props={{ title: 'Add folder to project', start: ide.target.kind === 'local' ? ide.target.root : '', onpick: (picked: string) => { addFolderPickerOpen = false; void ide.addProjectFolder(picked); }, onclose: () => (addFolderPickerOpen = false) }} onerror={() => (addFolderPickerOpen = false)} />
{/if}

{#if manifestTreeModal}
  <Modal title={manifestTreeModal.title} width={720} onclose={() => (manifestTreeModal = null)}>
    <pre class="dep-tree-pre mono" dir="ltr" style:max-block-size="{typeof window !== 'undefined' ? Math.max(240, Math.floor(window.innerHeight * 0.6)) : 420}px">{manifestTreeModal.output}</pre>
  </Modal>
{/if}

<style>
  .tree-panel { display: flex; flex-direction: column; block-size: 100%; min-block-size: 0; min-inline-size: 0; overflow: hidden; }
  .tree-filter-wrap { position: relative; display: flex; align-items: center; inline-size: 100%; }
  .tree-filter { inline-size: 100%; }
  .tree-filter-count { position: absolute; inset-inline-end: 24px; padding: 0 6px; border-radius: var(--radius-s); background: var(--accent-soft); color: var(--accent-text); font-size: var(--fs-xs); pointer-events: none; }
  .tree-rename-row { align-items: center; gap: 6px; padding-inline-end: 6px; }
  .tree-rename-input { flex: 1; min-inline-size: 0; block-size: 22px; padding-inline: 6px; font-size: var(--fs-xs); }
  .tree-scroll { flex: 1; min-block-size: 0; overflow-y: auto; overflow-x: hidden; }
  .tree-list { display: flex; flex-direction: column; }
  /* Rows are the shared side rows (app.css .side-row); the virtualiser's row height wins. */
  .tree-list.is-virtual .tree-row { block-size: var(--tree-row-h, 30px); box-sizing: border-box; }
  .tree-list.is-virtual .tree-item { min-block-size: 0; block-size: 100%; }
  .tree-item { gap: 6px; }
  /* A project root is the section head (the side section look: 12/600 dim, sentence case), its fold at the end. */
  .tree-row.is-root:hover { background: none; }
  .tree-row.is-root .tree-item { color: var(--text-dim); }
  .tree-name.is-root-name { flex: 0 1 auto; font-size: var(--fs-s); font-weight: 600; }
  .tree-root-chevron { margin-inline-start: auto; }
  .tree-chevron { inline-size: 12px; display: inline-flex; align-items: center; justify-content: center; color: var(--text-dim); flex-shrink: 0; }
  .tree-kind { display: inline-flex; color: var(--text-dim); flex-shrink: 0; }
  .side-row.selected .tree-kind { color: var(--text); }
  .tree-name { flex: 1; }
  /* Git-ignored entries recede (GoLand's dimmed ignored files); still 4.5:1 on the surface. */
  /* GoLand-style olive: the warning hue pushed toward the dim text colour. */
  .tree-name.is-ignored, .tree-kind.is-ignored { color: color-mix(in oklab, var(--warning) 55%, var(--text-dim)); }
  .tree-name[data-git='M'], .tree-git-mark[data-git='M'] { color: var(--info); }
  .tree-name[data-git='A'], .tree-git-mark[data-git='A'] { color: var(--success); }
  .tree-name[data-git='U'], .tree-git-mark[data-git='U'] { color: var(--warning); }
  .tree-name[data-git='D'], .tree-name[data-git='C'], .tree-git-mark[data-git='D'], .tree-git-mark[data-git='C'] { color: var(--danger); }
  .tree-name[data-git='R'], .tree-git-mark[data-git='R'] { color: var(--accent-text); }
  .tree-dirty-dot { inline-size: 6px; block-size: 6px; border-radius: 50%; background: var(--info); flex-shrink: 0; }
  .tree-git-mark { font-size: var(--fs-xs); font-weight: 600; flex-shrink: 0; }
  .tree-err-row { padding-inline-end: 6px; }
  .tree-list.is-virtual .tree-err-row { overflow: hidden; }
  .dep-tree-pre { overflow: auto; padding: 10px; background: var(--surface-2); border-radius: var(--radius-s); font-size: var(--fs-xs); white-space: pre; }
</style>
