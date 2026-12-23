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
  import type { ManifestDialogs } from './history/manifestDialogs.svelte';
  import Tabs, { type TabItem } from '../../lib/components/Tabs.svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { scrollBehavior } from '../../lib/motion';
  import type { MenuItem } from '../../lib/contextmenu.svelte';
  import { rowMenu } from '../../lib/rowMenu';
  import { ideDockPrefs } from './debug/ideDockPrefs.svelte';
  import { ideTreeDirIsDirty } from './git/ideGitTreeOverlay';
  import type { IdeCompareMode } from './history/ideComparisonLoader';
  import type { FlatSymbolNode } from './history/IdeTreeSecondaryTabs.svelte';
  import type { FlatTreeNode } from './history/ideTreeNodeMenus';
  import { treeNavAction, treeRevealScrollTop } from './history/ideTreeNav';
  import { ide, ideBasename, type IdeFsEntry, type IdeSymbolNode } from './ideStore.svelte';
  import { buildTreeGitMeta, buildTreeProjection, buildVisibleTreeNodes,
    cachedNestSiblings, IDE_TREE_ROW_H_COARSE, ideTreeRowHeight, isTreeNodeExpanded, treeRowKey } from './store/ideTreeViewModel';
  import { ideTreeDirErrors } from './store/ideTreeDirErrors.svelte';
  import { ideProjectHealth } from './store/ideProjectHealth.svelte';
  import { ideBreakpointsNav } from './debug/ideBreakpointsNav.svelte';
  import IdeProjectMissingState from './shell/IdeProjectMissingState.svelte';
  import { ideLayout, type IdeExplorerView } from './shell/ideLayout.svelte';
  import IdeTreeFilter from './shell/IdeTreeFilter.svelte';
  import { newScratchFile, onScratches } from './shell/ideScratches.svelte';
  import { scratchMockupPath, showMockups } from './mockups/openMockup';
  import { ideTabRestore } from './shell/ideProjectHelpers';
  import { mountTreeLive } from './store/ideTreeLiveMount.svelte';
  import { treeScroll } from './store/ideProjectSwitch';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { announceShown } from '../../lib/announce.svelte';

  const FolderPickerLazy = lazyComponent(() => import('../../lib/components/FolderPicker.svelte'));
  const treeId = $props.id();
  const statusNames = { M: 'Modified', A: 'Added', D: 'Deleted', U: 'Untracked', R: 'Renamed', C: 'Conflicted' };
  const TreeChanges = lazyComponent(() => import('./git/IdeTreeChanges.svelte'));
  let changesFolder = $state<string | null>(null);
  $effect(() => { void ide.projectRoots; void ide.activeProjectId; changesFolder = null; });
  const IdeTreeSecondaryTabsLazy = lazyComponent(() => import('./history/IdeTreeSecondaryTabs.svelte'));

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
    manifests: ManifestDialogs;
    onOpenCompare?: (opts: CompareModalRequest) => void;
    onOpenSecurity?: () => void;
    /** The pane's footer row (a phone: the project switcher). */
    footer?: Snippet;
  }

  let { onOpenCompare, onOpenSecurity, footer, manifests }: Props = $props();

  const VIRTUAL_MIN = 150;
  // One row height for the virtualiser AND the CSS (`--tree-row-h`): 40 px touch rows on a
  // coarse pointer, GoLand-compact 22 px rows otherwise; offsets stay exact either way.
  const ROW_H = ideTreeRowHeight(typeof window !== 'undefined' && Boolean(window.matchMedia?.('(pointer: coarse)').matches));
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
  let changeUi = $state.raw<typeof import('./git/ideTreeChangeUi') | null>(null);
  const gitUi = $derived(ideDockPrefs.gitStatusInTree ? changeUi : null);
  // One Tab stop for the whole tree (roving tabindex): the row last moved to with the arrow
  // keys, else the open file's row, else the first row.
  let focusKey = $state<string | null>(null);
  // Nested-file parents (go.mod over go.sum) the person opened; collapsed by default.
  let nestOpen = $state<Record<string, boolean>>({});
  // The filter field is put away on the workbench (shell/IdeTreeFilter): what opened it, '' for its icon.
  let filterOpen = $state(Boolean(ide.treeFilter));
  let filterSeed = $state<string | null>(null);
  const filterAlways = $derived(ideLayout.stack || ROW_H === IDE_TREE_ROW_H_COARSE);
  let renamingPath = $state<string | null>(null);
  let renameDraft = $state('');
  let renameBusy = $state(false);
  let renameError = $state<string | null>(null);
  let renameInputEl = $state<HTMLInputElement | undefined>(undefined);
  const clearTreeFilter = (): void => { ide.treeFilter = ''; };
  function openFilter(seed = ''): void {
    filterSeed = seed;
    filterOpen = true;
  }
  function toggleFilter(): void {
    if (!filterOpen) { openFilter(); return; }
    clearTreeFilter();
    closeFilter(true);
  }
  function closeFilter(keyboard: boolean): void {
    filterOpen = false;
    filterSeed = null;
    if (keyboard) void focusRow(visibleIndexByKey.get(tabStopKey ?? '') ?? 0);
  }
  /** ↓ from the filter: the first row it left. */
  function filterDown(): boolean {
    const file = visibleNodes.findIndex((n) => !n.isProjectRoot && !n.loadError);
    const target = file >= 0 ? file : visibleNodes.findIndex((n) => !n.loadError);
    if (target >= 0) void focusRow(target);
    return target >= 0;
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
  function validateInlineRename(draft: string): string | null {
    const nextName = draft.trim();
    if (!nextName) return 'Name cannot be empty.';
    if (nextName === '.' || nextName === '..' || nextName.includes('/') || nextName.includes('\\') || nextName.includes('..')) {
      return 'Enter a single file or folder name.';
    }
    return null;
  }
  function startInlineRename(entry: IdeFsEntry): void {
    renamingPath = entry.path;
    renameDraft = entry.name;
    renameError = null;
  }
  function cancelInlineRename(restoreKey?: string): void {
    renamingPath = null;
    renameDraft = '';
    renameError = null;
    if (restoreKey) {
      const idx = visibleIndexByKey.get(restoreKey);
      if (idx !== undefined) void focusRow(idx);
    }
  }
  async function commitInlineRename(entry: IdeFsEntry, fromBlur = false): Promise<void> {
    if (renameBusy) return;
    const nextName = renameDraft.trim();
    if (nextName === entry.name) {
      cancelInlineRename(entry.path);
      return;
    }
    const validationErr = validateInlineRename(renameDraft);
    if (validationErr) {
      // Leaving an invalid name cancels the rename and restores the row.
      if (fromBlur) { cancelInlineRename(); return; }
      renameError = validationErr;
      queueMicrotask(() => renameInputEl?.focus());
      return;
    }
    renameError = null;
    renameBusy = true;
    const nextPath = `${parentDirOfPath(entry.path).replace(/\/+$/, '')}/${nextName}`;
    try {
      const ok = await ide.mutateFs('rename', entry.path, nextPath);
      if (!ok) {
        renameError = 'Couldn’t rename — check the name and try again.';
        queueMicrotask(() => renameInputEl?.focus());
        return;
      }
      renamingPath = null;
      renameDraft = '';
      renameError = null;
      focusKey = nextPath;
      await tick();
      const idx = visibleIndexByPath.get(nextPath) ?? visibleIndexByKey.get(nextPath);
      if (idx !== undefined) await focusRow(idx);
    } finally {
      renameBusy = false;
    }
  }

  // Live tree: the daemon names the folders shown here whose entries changed on disk.
  const isPageActive = usePageActive();
  const treeLive = mountTreeLive(ide, isPageActive);

  $effect(() => { void import('./git/ideTreeChangeUi').then((m) => { changeUi = m; }); });

  const normPath = (p: string): string => p.replace(/\/+$/, '') || '/';
  const parentDirOfPath = (fullPath: string): string => {
    const idx = fullPath.lastIndexOf('/');
    return idx > 0 ? fullPath.slice(0, idx) : ide.target.root;
  };
  function triggerNewTreeEntry(baseDir: string, op: 'create_file' | 'mkdir', extHint = ''): void {
    void import('./history/ideTreeNodeMenus').then((m) => m.promptCreateTreeEntry(baseDir, op, extHint));
  }
  function openCompareModal(opts: CompareModalRequest): void {
    if (onOpenCompare) return onOpenCompare(opts);
    if (typeof window !== 'undefined') {
      window.dispatchEvent(new CustomEvent('otto:ide-open-compare', { detail: opts }));
    }
  }

  $effect(() => {
    void ide.target.root;
    void ide.projectRoots.length;
    void ide.treeRootEntries.length;
    void ide.activePath;
    const g = gitUi?.ideGit;
    if (g) untrack(() => g.syncVisibleRoots({ probeAll: false }));
  });
  // The project folders nobody opened are looked into in the background, those on screen first.
  $effect(() => {
    const changes = gitUi?.ideTreeChangeState;
    if (!changes) return;
    void changes.repos.length;
    const inView = visibleNodes.slice(Math.floor(scrollTop / ROW_H), Math.ceil((scrollTop + clientHeight) / ROW_H));
    const show = isPageActive() && Boolean(ide.target.root) && !onScratches();
    untrack(() => { if (show) changes.look(inView.flatMap((n) => (n.isProjectRoot ? [n.entry.path] : []))); else changes.rest(); });
  });
  $effect(() => (ide.target.kind === 'local' ? undefined : gitUi?.ideRemoteChanges.watch(isPageActive)));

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

  // The views ARE the pane's header: icons beside the tree (counts in their tooltips), and
  // names without counts on a phone (design.md §7.11).
  const explorerTabs = $derived<readonly TabItem<IdeExplorerView>[]>([
    { id: 'files', label: 'Files', icon: ideLayout.stack ? undefined : 'folder', iconOnly: true, testid: 'ide-tree-tab-files' },
    { id: 'structure', label: 'Structure', icon: ideLayout.stack ? undefined : 'split', iconOnly: true, count: (!ideLayout.stack && flatSymbols.length) || undefined, testid: 'ide-tree-tab-structure' },
    { id: 'breakpoints', label: 'Breakpoints', icon: ideLayout.stack ? undefined : 'bug', iconOnly: true, count: (!ideLayout.stack && ide.allBreakpoints.length) || undefined, testid: 'ide-tree-tab-breakpoints' },
  ]);

  // All project roots default to collapsed; only roots/folders explicitly expanded in
  // `ide.expandedDirs` (or matched by an active filter) open their children.
  const visibleNodes = $derived.by((): FlatTreeNode[] =>
    buildVisibleTreeNodes({
      projectRoots: ide.projectFolders,
      treeRootEntries: ide.treeRootEntries,
      childrenByDir: ide.childrenByDir,
      expandedDirs: ide.expandedDirs,
      dirErrors: ideTreeDirErrors.byPath,
      treeFilter: ide.treeFilter,
      showHidden: ide.showHidden,
      nestRelatedFiles: ideDockPrefs.nestRelatedFiles,
      nestOpen,
      isScratches: onScratches(),
    }),
  );

  const rowKey = treeRowKey;
  const rowExpanded = (node: FlatTreeNode): boolean => isTreeNodeExpanded(node, ide.expandedDirs);
  const toggleNest = (path: string): void => { nestOpen = { ...nestOpen, [path]: !nestOpen[path] }; };
  /** Revealing a nested file (go.sum) opens its parent (go.mod) first. */
  function openNestFor(path: string): void {
    if (!ideDockPrefs.nestRelatedFiles) return;
    const dir = parentDirOfPath(path);
    const siblings = ide.childrenByDir[dir] ?? (normPath(dir) === normPath(ide.target.root) ? ide.treeRootEntries : []);
    const parent = cachedNestSiblings(siblings, true).parentOf.get(path);
    if (parent && !nestOpen[parent]) nestOpen = { ...nestOpen, [parent]: true };
  }
  // Single-pass index + navigation projection over `visibleNodes` (`I12`).
  const treeProjection = $derived(
    buildTreeProjection(visibleNodes, ide.expandedDirs, Boolean(ide.treeFilter.trim())),
  );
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
    if (!act) {
      // Typing in the tree filters it.
      if (e.key.length !== 1 || e.key === ' ' || e.metaKey || e.ctrlKey || e.altKey || filterAlways || filterOpen) return;
      e.preventDefault();
      openFilter(e.key);
      return;
    }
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

  const treeWinGitMeta = $derived(
    buildTreeGitMeta(treeWin.items, ideDockPrefs.gitStatusInTree, gitUi?.ideTreeChangeState.overlay ?? null),
  );
  const treeWinMarks = $derived(gitUi?.treeChangeMarks(treeWin.items, gitUi.ideTreeChangeState.index, {
    expanded: rowExpanded, shown: (path) => visibleIndexByPath.has(path), filtering: Boolean(ide.treeFilter.trim()),
  }) ?? []);
  const onChangeReached = (path: string): void => { focusKey = lastAutoReveal = path; selectedDirPath = parentDirOfPath(path); };
  /** A mark was clicked: go there, or list them when there are too many to open. */
  function goToChanges(folder: string): void {
    void changeUi?.goToFolderChanges(folder, onChangeReached).then((done) => { if (!done) changesFolder = folder; });
  }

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
    const key = visibleIndexByPath.has(path) ? path : `root:${path}`;
    const idx = visibleIndexByKey.get(key) ?? -1;
    if (idx < 0 || !el) return;
    const row = el.querySelector<HTMLElement>(`[data-tree-key="${CSS.escape(key)}"]`);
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
      const curExpanded = Boolean(ide.expandedDirs[node.entry.path]);
      if (!curExpanded && node.isProjectRoot && ideDockPrefs.gitStatusInTree) {
        void import('./git/ideGitController.svelte').then((m) => m.ideGit.ensureRootDetected(node.entry.path));
      }
      void ide.toggleDir(node.entry.path);
      return;
    }
    openTreeFile(node.entry.path);
  }
  function openTreeFile(path: string, reveal = false): void {
    const mockup = scratchMockupPath(path);
    if (mockup && /\.zip$/i.test(path)) return showMockups(mockup);
    if (reveal) {
      clearTreeFilter();
      focusKey = lastAutoReveal = path;
      // The closed dialog hands the keyboard back to the folder it listed: move on to the file.
      void ide.revealInProjectTree(path).then(() => setTimeout(() => {
        const row = visibleIndexByPath.get(path);
        if (row !== undefined && treeScrollEl?.contains(document.activeElement)) void focusRow(row);
      }));
    }
    selectedDirPath = parentDirOfPath(path);
    // A phone: the file is pushed over the list — the marked one too (it comes back unchanged).
    ideLayout.pane = 'editor';
    void ide.openFile(path, { preview: false });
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
      ...(onOpenSecurity ? [{ label: 'Security', icon: 'shield', action: onOpenSecurity }] : []),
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
  const menuCallbacks = {
    showChanges: (folder: string) => (changesFolder = folder),
    isDirty: (path: string) => !!(gitUi && ideTreeDirIsDirty(gitUi.ideTreeChangeState.overlay, path)),
    openCompare: openCompareModal,
    onOpenFolderPicker: () => (addFolderPickerOpen = true),
    get onManifestOutput() { return manifests.showOutput; },
    get previewTidy() { return manifests.previewTidy; },
  };
</script>

{#snippet filesSearch()}<IdeTreeFilter seed={filterSeed} matches={filteredMatchCount} ondown={filterDown} onclose={filterAlways ? undefined : closeFilter} />{/snippet}

{#snippet changeTotal()}{#if gitUi}<gitUi.ChangeTotal onarrive={onChangeReached} />{/if}{/snippet}

<ListPane searchRow={activeTab === 'files' && (filterAlways || filterOpen) ? filesSearch : undefined} onfind={activeTab === 'files' ? () => openFilter() : undefined} filterRow={activeTab === 'files' && gitUi?.ideTreeChangeState.started && !onScratches() ? changeTotal : undefined} secondary={activeTab === 'files' && filterAlways ? selectOpenedFile : undefined} primary={activeTab === 'files' ? newFile : undefined} menu={activeTab === 'files' ? explorerMenu : undefined} footer={activeTab === 'files' ? footer : undefined} testid="ide-project-tree">
  {#snippet views()}<Tabs size="s" variant="pill" label="Project explorer views" idBase="ide-explorer" tabs={explorerTabs} value={activeTab} onchange={(id) => (ideLayout.explorerView = id)} />{#if activeTab === 'files' && !filterAlways}<button type="button" class="icon-btn tree-reveal-btn reveal-on-hover" aria-label={selectOpenedFile.label} title={selectOpenedFile.label} disabled={selectOpenedFile.disabled} onclick={selectOpenedFile.onclick} data-testid={selectOpenedFile.testid}><Icon name="target" size={14} /></button><button type="button" class="icon-btn" aria-label="Filter files" title="Filter files (or type in the tree)" aria-pressed={filterOpen} onmousedown={(e) => e.preventDefault()} onclick={toggleFilter} data-testid="ide-tree-filter-btn"><Icon name="filter" size={14} /></button>{/if}{/snippet}

  {#if activeTab === 'files'}
    <div class="tree-panel" role="tabpanel" id="ide-explorer-panel-files" aria-labelledby="ide-explorer-tab-files">
      {#if onScratches()}<button type="button" class="btn ghost small" data-testid="scratch-mockups" onclick={() => showMockups()}><Icon name="gallery" size={14} />Mockups</button>{/if}
      <div class="tree-scroll" bind:this={treeScrollEl} onscroll={onTreeScroll}>
        {#if ideProjectHealth.issue && ide.treeError}<IdeProjectMissingState issue={ideProjectHealth.issue} />{:else}
        <LoadState what="project files" variant="compact" loading={ide.treeLoading} error={ide.treeError} empty={ide.treeFilter.trim() ? filteredMatchCount === 0 : visibleNodes.length === 0} onretry={() => void ide.loadTree()}>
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
                <div class="tree-row tree-err-row" role="none" style:padding-inline-start="{6 + node.depth * 14}px" data-testid="ide-tree-dir-error">
                  <LoadState what={`“${ideBasename(node.errorDir ?? '')}”`} variant="compact" error={node.loadError} onretry={() => void ide.loadTree(node.errorDir)} />
                </div>
              {:else if !node.isProjectRoot && renamingPath === node.entry.path}
                <div class="tree-row side-row tree-rename-row" role="none" style:--tree-depth={node.depth}>
                  <span class="tree-chevron" aria-hidden="true"></span>
                  <span class="tree-kind" class:is-dir={node.entry.kind === 'dir'}><Icon name={node.entry.kind === 'dir' ? 'folder' : 'file'} size={13} /></span>
                  <input bind:this={renameInputEl} class="input tree-rename-input" class:is-invalid={Boolean(renameError)} type="text" dir="ltr" aria-label="Rename {node.entry.name}" aria-invalid={renameError ? 'true' : undefined} title={renameError ?? undefined} bind:value={renameDraft} disabled={renameBusy} use:selectRenameStem oninput={() => { if (renameError) renameError = validateInlineRename(renameDraft); }} onkeydown={(e) => { if (e.isComposing || e.keyCode === 229) return; if (e.key === 'Enter') { e.preventDefault(); void commitInlineRename(node.entry); } else if (e.key === 'Escape') { e.preventDefault(); cancelInlineRename(rowKey(node)); } }} onblur={() => void commitInlineRename(node.entry, true)} data-testid="ide-tree-inline-rename" />
                  {#if renameError}<div class="tree-rename-error" use:announceShown={{ text: renameError, assertive: true }} data-testid="ide-tree-inline-rename-error">{renameError}</div>{/if}
                </div>
              {:else}
              {@const isExpanded = rowExpanded(node)}
              {@const meta = treeWinGitMeta[localIdx]}
              {@const gitLetter = meta?.gitLetter ?? null}
              {@const mark = treeWinMarks[localIdx] ?? null}
              <!-- WebKit can apply the lazy stylesheet after first paint. Reserve
                   the virtualizer's row and hit target before a pointer lands. -->
              <div class="tree-row side-row has-acts" style:block-size="{ROW_H}px" class:active={!node.isProjectRoot && ide.activePath === node.entry.path} class:selected={!node.isProjectRoot && ide.activePath === node.entry.path} class:is-root={Boolean(node.isProjectRoot)} class:marked={Boolean(mark)} role="none" style:--tree-depth={node.depth} data-testid={node.isProjectRoot ? (node.isPrimaryRoot ? 'ide-tree-root-node' : 'ide-tree-attached-root') : undefined}>
                <button type="button" class="tree-item side-row-main" style:min-block-size="0" style:block-size="100%" data-side-row dir="ltr" role="treeitem" aria-describedby={mark || gitLetter ? treeId + '-' + rowIndex : undefined} aria-level={node.depth + 1} aria-selected={!node.isProjectRoot && ide.activePath === node.entry.path} tabindex={rowKey(node) === mountedTabStopKey ? 0 : -1} data-tree-key={rowKey(node)} onfocus={() => (focusKey = rowKey(node))} aria-expanded={node.entry.kind === 'dir' || node.nestKids ? isExpanded : undefined} data-ignored={node.entry.ignored ? 'true' : undefined} aria-current={node.entry.kind !== 'dir' && ide.activePath === node.entry.path ? 'true' : undefined} onclick={(e) => onNodeClick(node, e)} ondblclick={() => node.entry.kind !== 'dir' && openTreeFile(node.entry.path)} onkeydown={(e) => onNodeKeyDown(e, node, rowIndex)} oncontextmenu={(e) => openNodeMenu(e, node)} use:rowMenu data-tree-tip={node.isProjectRoot ? node.entry.path + (mark ? '\n' + mark.tip : '') : undefined} title={node.isProjectRoot ? undefined : `${ide.relativePath(node.entry.path)}${node.entry.ignored ? ' — ignored by .gitignore' : ''}`}>
                  {#if node.isProjectRoot}
                    <span class="tree-chevron"><Icon name={isExpanded ? 'chevronDown' : 'chevronRight'} size={12} noflip /></span>
                    <span class="tree-kind is-dir is-root-icon"><Icon name={node.isPrimaryRoot && onScratches() ? 'workbench' : 'folder'} size={13} /></span>
                    <span class="tree-name side-row-title is-root-name" data-git={gitLetter ?? undefined}>{node.entry.name}</span>
                    {#if node.subtitle && !mark}<span class="tree-root-path side-row-meta"><bdi dir="ltr">{node.subtitle}</bdi></span>{/if}
                  {:else}
                  {#if node.entry.kind === 'dir'}
                    <span class="tree-chevron"><Icon name={isExpanded ? 'chevronDown' : 'chevronRight'} size={12} noflip /></span>
                  {:else if node.nestKids}
                    <span class="tree-chevron" data-testid="ide-tree-nest-toggle"><Icon name={isExpanded ? 'chevronDown' : 'chevronRight'} size={12} noflip /></span>
                  {:else}
                    <span class="tree-chevron" aria-hidden="true"></span>
                  {/if}
                  <span class="tree-kind" class:is-dir={node.entry.kind === 'dir'} class:is-ignored={Boolean(node.entry.ignored)}><Icon name={node.entry.kind === 'dir' ? 'folder' : 'file'} size={13} /></span>
                  <span class="tree-name side-row-title" class:is-ignored={Boolean(node.entry.ignored)} data-git={gitLetter ?? undefined}>{node.entry.name}</span>
                  {#if node.entry.ignored}<span class="sr-only" data-testid="ide-tree-ignored-label">, ignored by .gitignore</span>{/if}
                  {#if gitLetter}<span class="tree-git-mark mono" aria-hidden="true" data-git={gitLetter} data-testid="ide-tree-git-status">{gitLetter === 'U' ? 'A' : gitLetter}</span>{/if}
                  {/if}
                </button>
                {#if mark && gitUi}<gitUi.ChangeMark {mark} onclick={() => goToChanges(node.entry.path)} />{/if}
                {#if node.entry.kind === 'file' && scratchMockupPath(node.entry.path)}
                  <button type="button" class="btn ghost small tree-preview" title="Preview {node.entry.name}" aria-label="Preview {node.entry.name}" data-testid="scratch-tree-preview" onclick={() => showMockups(scratchMockupPath(node.entry.path))}>Preview</button>
                {/if}
                <button type="button" class="icon-btn side-row-more tree-more" tabindex="-1" aria-hidden="true" aria-label="Actions for {node.entry.name}" title="Actions for {node.entry.name} (⇧F10)" onclick={(e) => openNodeMenu(e, node)}><Icon name="more" size={13} /></button>
                {#if mark || gitLetter}<span class="sr-only" id={treeId + '-' + rowIndex}>{mark && node.subtitle ? node.subtitle + '. ' : ''}{mark ? mark.description : gitLetter ? statusNames[gitLetter] : ''}</span>{/if}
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

{#if changeUi}<changeUi.TreeTip host={treeScrollEl} />{/if}

{#if changesFolder}
  <LazyMount lazy={TreeChanges} what="changed files" quiet props={{ folder: changesFolder, onopen: (path: string) => openTreeFile(path, true), onclose: () => (changesFolder = null) }} onerror={() => (changesFolder = null)} />
{/if}

{#if addFolderPickerOpen}
  <LazyMount lazy={FolderPickerLazy} what="folder picker" quiet props={{ title: 'Add folder to project', start: ide.target.kind === 'local' ? ide.target.root : '', onpick: (picked: string) => { addFolderPickerOpen = false; void ide.addProjectFolder(picked); }, onclose: () => (addFolderPickerOpen = false) }} onerror={() => (addFolderPickerOpen = false)} />
{/if}

<style>
  .tree-panel { display: flex; flex-direction: column; block-size: 100%; min-block-size: 0; min-inline-size: 0; overflow: hidden; }
  .tree-preview { flex: none; color: var(--accent-text); min-block-size: 0; block-size: 100%; padding-block: 0; }
  .tree-reveal-btn { margin-inline-start: auto; }
  .tree-rename-row { z-index: var(--z-sticky); align-items: center; gap: 4px; padding-inline-start: calc(6px + var(--tree-depth) * 14px); padding-inline-end: 6px; }
  .tree-rename-input { flex: 1; min-inline-size: 0; block-size: 20px; padding-inline: 4px; font-size: var(--fs-s); }
  .tree-rename-input.is-invalid { border-color: var(--danger); box-shadow: 0 0 0 1px var(--danger); }
  /* Over the next row, so the virtualized rows keep their height. */
  .tree-rename-error { position: absolute; inset-block-start: 100%; inset-inline: calc(38px + var(--tree-depth) * 14px) 6px; padding: 2px 6px; border: 1px solid var(--danger); border-radius: var(--radius-s); background: var(--surface); color: var(--danger); font-size: var(--fs-xs); line-height: 1.3; }
  .tree-scroll { flex: 1; min-block-size: 0; overflow-y: auto; overflow-x: hidden; }
  /* GoLand-compact project tree: 22 px rows, 14 px depth steps, left-side chevrons on roots & folders,
     and subtle vertical indent guides (zero extra DOM nodes per row). */
  .tree-list { display: flex; flex-direction: column; --tree-row-h: 22px; --tree-depth: 0; }
  .tree-row { position: relative; block-size: var(--tree-row-h); box-sizing: border-box; border-radius: var(--radius-s); }
  .tree-row::before {
    content: '';
    position: absolute;
    inset-block: 0;
    inset-inline-start: 12px;
    inline-size: calc(var(--tree-depth) * 14px);
    pointer-events: none;
    background-image: repeating-linear-gradient(90deg, var(--separator) 0 1px, transparent 1px 14px);
  }
  .tree-list:hover .tree-row::before {
    background-image: repeating-linear-gradient(90deg, var(--border) 0 1px, transparent 1px 14px);
  }
  :global([dir='rtl']) .tree-row::before {
    background-image: repeating-linear-gradient(-90deg, var(--separator) 0 1px, transparent 1px 14px);
  }
  :global([dir='rtl']) .tree-list:hover .tree-row::before {
    background-image: repeating-linear-gradient(-90deg, var(--border) 0 1px, transparent 1px 14px);
  }
  .tree-item {
    gap: 4px;
    padding-block: 1px;
    padding-inline-start: calc(6px + var(--tree-depth) * 14px);
    padding-inline-end: 6px;
    border-radius: var(--radius-s);
    font-size: var(--fs-s);
    line-height: 1.2;
  }
  .tree-more { inline-size: 20px; block-size: 20px; min-block-size: 0; padding: 0; }
  .tree-row.is-root .tree-item { color: var(--text); }
  .tree-chevron { inline-size: 12px; display: inline-flex; align-items: center; justify-content: center; color: var(--text-dim); flex-shrink: 0; }
  .tree-kind { display: inline-flex; align-items: center; color: var(--text-dim); flex-shrink: 0; }
  .tree-kind.is-root-icon { color: var(--text-dim); }
  .side-row.selected .tree-kind { color: var(--text); }
  .tree-name { flex: 1; font-weight: 400; }
  .tree-row.selected .tree-name { font-weight: 600; }
  .tree-name.is-root-name { flex: 0 1 auto; font-size: var(--fs-s); font-weight: 600; color: var(--text); }
  /* The folder name stays whole: the path only takes what is left (basis 0) and loses its
     start, so its tail (the part that tells folders apart) stays readable. */
  .tree-root-path {
    flex: 1 1 0;
    min-inline-size: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    direction: rtl;
    text-align: end;
    white-space: nowrap;
    font-size: var(--fs-xs);
    font-weight: 400;
    color: var(--text-dim);
    margin-inline-start: 2px;
  }
  /* Git-ignored entries recede (GoLand's dimmed ignored files); still 4.5:1 on the surface. */
  /* GoLand-style olive: the warning hue pushed toward the dim text colour. */
  .tree-name.is-ignored, .tree-kind.is-ignored { color: color-mix(in oklab, var(--warning) 55%, var(--text-dim)); }
  /* The letter carries the change, as in the Git page's lists; the name stays plain. */
  .tree-git-mark { color: var(--warning); }
  .tree-git-mark[data-git='A'], .tree-git-mark[data-git='U'] { color: var(--success); }
  .tree-git-mark[data-git='D'], .tree-git-mark[data-git='C'] { color: var(--danger); }
  /* A marked row: the mark follows the name, so the row's button ends there. It still answers
     clicks along the whole row (the mark and ⋯ sit above it). */
  .marked > .tree-item { flex: 0 1 auto; }
  .marked > .tree-item::after { content: ''; position: absolute; inset: 0; border-radius: var(--radius-s); }
  .marked > .tree-item:focus-visible { box-shadow: none; }
  .marked > .tree-item:focus-visible::after { box-shadow: inset 0 0 0 2px var(--accent-text); }
  .marked .tree-name { flex: 0 1 auto; }
  .marked > .tree-more { position: relative; z-index: 1; margin-inline-start: auto; }
  .tree-git-mark { font-size: var(--fs-xs); font-weight: 600; flex-shrink: 0; }
  .tree-err-row { padding-inline-end: 6px; block-size: auto; min-block-size: var(--tree-row-h); }
  .tree-list.is-virtual .tree-err-row { block-size: var(--tree-row-h); overflow: hidden; }
  @media (pointer: coarse) {
    .tree-item { font-size: var(--fs-m); gap: 6px; }
    .tree-more { inline-size: var(--hit-min); block-size: var(--hit-min); }
  }
</style>
