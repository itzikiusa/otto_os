<script lang="ts">
  import { createRafCoalescer } from '../../lib/rafCoalesce';
  import { projectSecurity } from './security/projectSecurity.svelte';
  import { onScratches } from './shell/ideScratches.svelte';
  import { ideGoOpt } from './goopt/ideGoOptState.svelte';
  import { onDestroy, untrack } from 'svelte';
  import CodeEditor, { registerIdeEditorCore } from '../../lib/components/CodeEditor.svelte';
  import type * as CmIdeDepsMod from '../../lib/components/cm-ide-deps';
  import type * as CmIdeMod from '../../lib/components/cm-ide-extensions';
  import { readIdePreferences } from '../../lib/components/cm-ide-prefs';

  void Promise.all([
    import('../../lib/components/cm-ide-theme'),
    import('../../lib/components/cm-ide-history'),
    import('../../lib/components/cm-editor-smart'),
  ]).then(([themeMod, histMod, smartMod]) => {
    registerIdeEditorCore(themeMod, histMod, smartMod);
  });
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import IdeAgentDestination from './editor/IdeAgentDestination.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { isIdeManifestPath } from '../../lib/components/cm-ide-manifest';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { RESIZE_TITLE, RESIZE_TITLE_VERTICAL, splitter } from '../../lib/paneResizer';
  import { lsGet, lsSet } from '../../lib/storage';
  import { toasts } from '../../lib/toast.svelte';
  import { ide, type IdeCodeAction, type IdeOpenTab, type IdeSymbolNode } from './ideStore.svelte';
  import { ideLayout } from './shell/ideLayout.svelte';
  import { ideEditPreview } from './shell/ideEditPreview.svelte';
  import { ideAgent } from './store/ideAgentController.svelte';
  import { ideCoverage } from './store/ideCoverage.svelte';
  import { isPythonFile, openPythonConsole } from './console/ideConsoleOpen';
  import { ideEditorDebugProps } from './editor/ideEditorDebugBridge';
  import { computeSplitRatioFromKey, fastIdeDocKind } from './editor/ideEditorHelpers';
  import { isSplitVertical, startSplitPaneDrag, toIdeEditorHandle, type ExtendedEditorRef } from './editor/ideEditorAreaHelpers';
  import { resolvePaneJump } from './store/ideTabOrder';
  import { needsGitBaseRead, settledGitBaseDigest } from './editor/ideGitBaseDigest';
  import { ideHistoryKey } from '../../lib/components/cm-ide-drafts';
  import { subscribeIdeBufferEvictions, subscribeIdeFileSaved } from './store/ideBufferPerf';
  import IdeTabBar from './editor/IdeTabBar.svelte';
  import {
    areIdeBreakpointsMuted, classifyIdeFile, evictPersistedIdeGitBase, fetchIdeGitBlame,
    flushAutoLocalHistorySnapshot, getIdeProjectFolders, getPersistedIdeGitBaseDigest,
    getPersistedIdeGitBaseSnapshot, GIT_BASE_CLEAN_SENTINEL, ideEditorPrefs, idePreviewMode, navigateIdeBack, navigateIdeForward,
    performIdeDive, pushIdeNavLocation, resolveIdeGitBaseContent, resolvePersistedIdeGitBase,
    setPersistedIdeGitBase,
  } from './editor/ideEditorStoreBridge.svelte';
  import type { ideGit as IdeGitSingleton } from './git/ideGitController.svelte';
  import type { IdeGutterHunk } from './git/ideGutterHunks';
  import type { IdeOutlineNode } from './editor/ideLangAnalyzer';
  let langAnalyzerMod = $state.raw<typeof import('./editor/ideLangAnalyzer') | null>(null);
  let gutterHunksMod = $state.raw<typeof import('./git/ideGutterHunks') | null>(null);
  let liveGit = $state.raw<typeof IdeGitSingleton | null>(null);
  const fastDocKind = (filePath: string, language?: string): string =>
    fastIdeDocKind(filePath, language, langAnalyzerMod?.detectIdeDocKind);

  // The subbar only renders with an open tab, whose editor already waits on the
  // histReady chunks above; warm it now so it lands in the same window. Until
  // then a 30px placeholder holds its slot (no layout shift).
  const IdeEditorSubbarLazy = lazyComponent(() => import('./editor/IdeEditorSubbar.svelte'));
  import { scratchMockupPath } from './mockups/openMockup';
  const MockupTab = lazyComponent(() => import('./mockups/MockupTab.svelte'));
  IdeEditorSubbarLazy.prefetch();
  const IdeInlinePromptBarLazy = lazyComponent(() => import('./IdeInlinePromptBar.svelte'));
  const IdeCsvViewLazy = lazyComponent(() => import('./editor/IdeCsvView.svelte'));
  const IdeNotebookViewLazy = lazyComponent(() => import('./editor/IdeNotebookView.svelte'));
  const IdeBreakpointPopoverLazy = lazyComponent(() => import('./editor/IdeBreakpointPopover.svelte'));
  const IdeFileStructureModalLazy = lazyComponent(() => import('./editor/IdeFileStructureModal.svelte'));
  const IdeRenameModalLazy = lazyComponent(() => import('./editor/IdeRenameModal.svelte'));
  const IdeIntentionPopoverLazy = lazyComponent(() => import('./editor/IdeIntentionPopover.svelte'));
  const IdeDependencyAnalyzerLazy = lazyComponent(() => import('./editor/IdeDependencyAnalyzer.svelte'));
  const IdeClipboardHistoryModalLazy = lazyComponent(() => import('./editor/IdeClipboardHistoryModal.svelte'));
  const IdeGitHunkPopoverLazy = lazyComponent(() => import('./editor/IdeGitHunkPopover.svelte'));
  const IdeMarkdownBarLazy = lazyComponent(() => import('./editor/IdeMarkdownBar.svelte'));
  const IdePreviewPaneLazy = lazyComponent(() => import('./editor/IdePreviewPane.svelte'));
  const IdeDiskChangedBannerLazy = lazyComponent(() => import('./editor/IdeDiskChangedBanner.svelte'));
  const IdeLspTrustNoticeLazy = lazyComponent(() => import('./editor/IdeLspTrustNotice.svelte'));
  const IdeTouchDebugBarLazy = lazyComponent(() => import('./editor/IdeTouchDebugBar.svelte'));

  const SPLIT_RATIO_KEY = 'otto.ide.splitRatio.v1';
  const readSavedSplitRatio = (): number => { const v = Number(lsGet(SPLIT_RATIO_KEY) ?? ''); return Number.isFinite(v) && v >= 0.2 && v <= 0.8 ? v : 0.5; };
  const persistSplitRatio = (next: number): void => { splitRatio = next; lsSet(SPLIT_RATIO_KEY, next.toFixed(3)); };

  let primaryEditorRef = $state<ExtendedEditorRef | undefined>(undefined);
  let splitEditorRef = $state<ExtendedEditorRef | undefined>(undefined);
  let panesEl = $state<HTMLDivElement | null>(null);
  let everMountedEditor = false;
  let structureOpen = $state(false);
  let clipboardModalOpen = $state(false);
  let bpEditor = $state.raw<{ path: string; line: number; x: number; y: number } | null>(null);
  let hunkPopover = $state.raw<{ path: string; hunkIndex: number; x: number; y: number } | null>(null);
  let intentionState = $state<{
    path: string; line: number; col: number; x: number; y: number; symbol?: string;
    manifestDep: CmIdeDepsMod.IdeDepItem | null;
    serverActions: IdeCodeAction[]; refactorOnly?: boolean;
  } | null>(null);
  let manifestModeByPath = $state<Record<string, 'text' | 'analyzer'>>({});
  let manifestDepsByPath = $state.raw<Record<string, CmIdeDepsMod.IdeDepItem[]>>({});
  let blameEnabledByPath = $state<Record<string, boolean>>({});
  let blameByPath = $state.raw<Record<string, Record<number, string> | null>>({});
  let gitBaseByPath = $state.raw<Record<string, string | null | undefined>>(getPersistedIdeGitBaseSnapshot());
  const gitBaseCtlByPath = new Map<string, AbortController>();
  let splitRatio = $state(readSavedSplitRatio());
  let cancelSplitDrag: (() => void) | null = null;
  let prefs = $state(readIdePreferences());
  let stagedPrimaryTab = $state<IdeOpenTab | null>(null);
  let stagedSplitTab = $state<IdeOpenTab | null>(null);

  function refreshGitBaseForTab(tab: IdeOpenTab, force = false): void {
    const filePath = tab.path;
    if (!filePath || filePath.startsWith('untitled:') || filePath.startsWith('jdt://')) return;
    const digestNow = (): string => (liveGit ? liveGit.fileStatusDigest(filePath) : 'pending');
    const digest = digestNow(), prev = getPersistedIdeGitBaseDigest(filePath);
    if (!force && !needsGitBaseRead(prev, digest, filePath in gitBaseByPath || gitBaseCtlByPath.has(filePath))) {
      if (prev !== digest && filePath in gitBaseByPath) setPersistedIdeGitBase(filePath, gitBaseByPath[filePath], digest, tab.savedContent);
      return;
    }
    if (!force && !tab.truncated && liveGit?.isFileKnownClean(filePath)) {
      gitBaseCtlByPath.get(filePath)?.abort(); setPersistedIdeGitBase(filePath, tab.savedContent, digest, tab.savedContent);
      if (gitBaseByPath[filePath] !== GIT_BASE_CLEAN_SENTINEL || !(filePath in gitBaseByPath)) gitBaseByPath = { ...gitBaseByPath, [filePath]: GIT_BASE_CLEAN_SENTINEL };
      return;
    }
    gitBaseCtlByPath.get(filePath)?.abort();
    const ctl = new AbortController();
    gitBaseCtlByPath.set(filePath, ctl);
    void resolveIdeGitBaseContent(filePath, tab.savedContent, ctl.signal)
      .then((base) => {
        if (ctl.signal.aborted) return;
        const now = digestNow(), settled = settledGitBaseDigest(digest, now);
        const stored = base === tab.savedContent ? GIT_BASE_CLEAN_SENTINEL : base;
        setPersistedIdeGitBase(filePath, base, settled, tab.savedContent);
        if (gitBaseByPath[filePath] !== stored || !(filePath in gitBaseByPath)) {
          gitBaseByPath = { ...gitBaseByPath, [filePath]: stored };
        }
        if (settled !== now) refreshGitBaseForTab(tab); // HEAD moved while this read was in flight
      })
      .catch(() => { /* ignore aborted or non-git paths */ })
      .finally(() => { if (gitBaseCtlByPath.get(filePath) === ctl) gitBaseCtlByPath.delete(filePath); });
  }

  /** A dependency action wrote the manifest itself: take the file from disk (an
   *  edit on top of the old sha would end in a save conflict and a dirty tab). */
  function reloadTabFromDisk(path: string): void {
    void import('./git/ideGitController.svelte').then((m) => m.ideGit.reloadIdeTabIfOpen(path));
  }

  $effect(() => {
    const cur = ide.activeTab;
    if (!cur) { stagedPrimaryTab = null; return; }
    if (!langAnalyzerMod) void import('./editor/ideLangAnalyzer').then((m) => { langAnalyzerMod = m; });
    if (!gutterHunksMod) void import('./git/ideGutterHunks').then((m) => { gutterHunksMod = m; });
    if (!liveGit) void import('./git/ideGitController.svelte').then((m) => { liveGit = m.ideGit; });
    if (!cur.loading && !cur.error) { stagedPrimaryTab = cur; everMountedEditor = true; }
    else if (stagedPrimaryTab && !ide.tabs.some((t) => t.path === stagedPrimaryTab?.path)) stagedPrimaryTab = null;
  });

  $effect(() => {
    const cur = ide.splitTab;
    if (!cur) { stagedSplitTab = null; return; }
    if (!liveGit) void import('./git/ideGitController.svelte').then((m) => { liveGit = m.ideGit; });
    if (!cur.loading && !cur.error) { stagedSplitTab = cur; everMountedEditor = true; }
    else if (stagedSplitTab && !ide.tabs.some((t) => t.path === stagedSplitTab?.path)) stagedSplitTab = null;
  });

  $effect(() => {
    const p = stagedPrimaryTab;
    if (!p) return;
    void (liveGit ? liveGit.fileStatusDigest(p.path) : 'pending');
    untrack(() => refreshGitBaseForTab(p));
  });

  $effect(() => {
    const s = stagedSplitTab;
    if (!s) return;
    void (liveGit ? liveGit.fileStatusDigest(s.path) : 'pending');
    untrack(() => refreshGitBaseForTab(s));
  });

  // Subscribe to repo status digests even when the Git tool panel is closed so
  // external `git restore` / `git checkout` reloads clean open tabs immediately.
  $effect(() => {
    if (liveGit) liveGit.syncExternalRepoChanges();
  });

  $effect(() => {
    let dead = false;
    let stop: (() => void) | null = null;
    void import('./editor/ideEditorWindowEvents').then((m) => {
      if (dead) return;
      stop = m.attachIdeEditorWindowEvents({
        onPrefsChanged: () => { prefs = readIdePreferences(); },
        onOpenClipboardHistory: () => { clipboardModalOpen = true; },
        getPrimaryPath: () => stagedPrimaryTab?.path ?? null,
        getSplitPath: () => stagedSplitTab?.path ?? null,
        applyQuickFixEdits: (pane, edits) => (pane === 'primary' ? primaryEditorRef : splitEditorRef)?.applyQuickFixEdits?.(edits),
        reconnectLspClients: (rootPath) => { primaryEditorRef?.reconnectLspClients?.(rootPath); splitEditorRef?.reconnectLspClients?.(rootPath); },
        refreshGitBase: (tab) => refreshGitBaseForTab(tab, true),
      });
    });
    return () => { dead = true; stop?.(); };
  });

  function disposeAllPooledLsp(): void {
    primaryEditorRef?.disposeLspClients?.();
    splitEditorRef?.disposeLspClients?.();
    if (everMountedEditor) {
      everMountedEditor = false;
      void import('../../lib/components/cm-ide-lsp').then((m) => m.disposePooledLspClients({ forceAll: true })).catch(() => {});
    }
  }

  const unsubEvict = subscribeIdeBufferEvictions((paths) => {
    const pathList = paths === 'all' ? 'all' : [...paths];
    primaryEditorRef?.evictPaths?.(pathList);
    splitEditorRef?.evictPaths?.(pathList);
    if (!primaryEditorRef && !splitEditorRef) {
      const keys = pathList === 'all' ? 'all' : pathList.map(p => ideHistoryKey(p, ide.target.connection_id));
      void import('../../lib/components/cm-ide-history').then((m) => {
        m.evictSingletonIdeState(keys);
        if (keys === 'all') m.forgetIdeUndoJournal('all');
        else for (const p of keys) m.forgetIdeUndoJournal(p);
      }).catch(() => {});
    }
    if (pathList === 'all') {
      for (const ctl of gitBaseCtlByPath.values()) ctl.abort();
      gitBaseCtlByPath.clear(); evictPersistedIdeGitBase('all'); idePreviewMode.forgetRendered('all'); gitBaseByPath = {};
      blameEnabledByPath = {}; blameByPath = {}; manifestModeByPath = {}; manifestDepsByPath = {};
      bpEditor = null; intentionState = null; hunkPopover = null; disposeAllPooledLsp(); return;
    }
    evictPersistedIdeGitBase(pathList);
    idePreviewMode.forgetRendered(pathList);
    const nextBlame = { ...blameByPath }, nextBlameOn = { ...blameEnabledByPath }, nextGitBase = { ...gitBaseByPath };
    const nextManMode = { ...manifestModeByPath }, nextManDeps = { ...manifestDepsByPath };
    for (const p of pathList) {
      gitBaseCtlByPath.get(p)?.abort(); gitBaseCtlByPath.delete(p); delete nextGitBase[p];
      delete nextBlame[p]; delete nextBlameOn[p]; delete nextManMode[p]; delete nextManDeps[p];
      if (bpEditor?.path === p) bpEditor = null;
      if (intentionState?.path === p) intentionState = null;
      if (hunkPopover?.path === p) hunkPopover = null;
    }
    blameByPath = nextBlame; blameEnabledByPath = nextBlameOn; gitBaseByPath = nextGitBase;
    manifestModeByPath = nextManMode; manifestDepsByPath = nextManDeps;
    if (ide.tabs.length === 0) disposeAllPooledLsp();
  });

  const unsubSaved = subscribeIdeFileSaved((savedPath) => {
    flushAutoLocalHistorySnapshot(savedPath);
    if (savedPath === stagedPrimaryTab?.path) primaryEditorRef?.notifyDidSave?.();
    if (savedPath === stagedSplitTab?.path) splitEditorRef?.notifyDidSave?.();
    if (liveGit) liveGit.onIdeFileSaved(savedPath);
    else void import('./git/ideGitController.svelte').then((m) => m.ideGit.onIdeFileSaved(savedPath)).catch(() => {});
  });

  onDestroy(() => {
    cancelSplitDrag?.(); cancelSplitDrag = null;
    for (const ctl of gitBaseCtlByPath.values()) ctl.abort();
    gitBaseCtlByPath.clear(); flushAutoLocalHistorySnapshot(); unsubEvict(); unsubSaved(); disposeAllPooledLsp();
  });

  const projectFolders = $derived(getIdeProjectFolders());
  const hasNonEmptySelection = $derived(ide.cursorInfo.selections.some((s) => s.anchor !== s.head));
  const activeDocKind = $derived(ide.activeTab ? fastDocKind(ide.activeTab.path, ide.activeTab.language) : 'other');
  const activeIsManifest = $derived(ide.activeTab ? isIdeManifestPath(ide.activeTab.path) : false);
  const effectiveManifestMode = $derived(ide.activeTab ? (manifestModeByPath[ide.activeTab.path] ?? 'text') : 'text');
  const activeFileMeta = $derived(ide.activeTab ? classifyIdeFile(ide.activeTab, ide.target.root, projectFolders.slice(1)) : { external: false, sdkLabel: null });
  const effectiveViewMode = $derived.by((): 'table' | 'notebook' | 'text' => {
    const layout = ide.activeTab ? idePreviewMode.layoutFor(ide.activeTab.path) : 'none';
    return layout === 'table' || layout === 'notebook' ? layout : 'text';
  });
  function symbolsForTab(t: IdeOpenTab | null): IdeSymbolNode[] {
    if (!t) return [];
    const lsp = ide.symbolsByPath[t.path];
    if (lsp && lsp.length > 0) return lsp;
    return langAnalyzerMod ? langAnalyzerMod.extractInstantSymbols(t.path, t.language, t.content) : [];
  }
  const effectiveSymbols = $derived(symbolsForTab(ide.activeTab));
  const focusedEditorRef = $derived(ide.focusedPane === 'split' && stagedSplitTab && stagedSplitTab.path === ide.splitTab?.path ? splitEditorRef : primaryEditorRef);
  const focusedSymbols = $derived(ide.focusedPane === 'split' && stagedSplitTab && stagedSplitTab.path === ide.splitTab?.path ? symbolsForTab(stagedSplitTab) : effectiveSymbols);
  const EMPTY_PEER_CURSORS: typeof ide.peerCursors = [], EMPTY_SECURITY_FINDINGS: typeof projectSecurity.problems = [];
  const filterByPath = <T extends { path: string }>(items: readonly T[], p: string | undefined, empty: T[]): T[] => {
    if (!p || items.length === 0) return empty;
    const hit = items.filter((x) => x.path === p);
    return hit.length ? hit : empty;
  };
  const primaryPeerCursors = $derived(filterByPath(ide.peerCursors, stagedPrimaryTab?.path, EMPTY_PEER_CURSORS));
  const splitPeerCursors = $derived(filterByPath(ide.peerCursors, stagedSplitTab?.path, EMPTY_PEER_CURSORS));
  // The findings gutter also marks heap escapes when Go Optimization's "mark in the editor" is on.
  $effect(() => {
    const root = ide.target.root;
    untrack(() => ideGoOpt.useProject(root));
  });
  // The compiler prints canonical paths (`/private/tmp/…`); tabs use the project folder's spelling.
  const gutterFindings = $derived(ideGoOpt.annotations.length ? [...projectSecurity.problems, ...ideGoOpt.annotations.map((a) => ({ ...a, path: ide.resolvePath(a.path) }))] : projectSecurity.problems);
  const primarySecurityFindings = $derived(filterByPath(gutterFindings, stagedPrimaryTab?.path, EMPTY_SECURITY_FINDINGS));
  const splitSecurityFindings = $derived(filterByPath(gutterFindings, stagedSplitTab?.path, EMPTY_SECURITY_FINDINGS));

  let activeJsonPath = $state<string | null>(null);
  $effect(() => {
    const tab = ide.activeTab, mod = langAnalyzerMod, line = ide.cursorInfo.line, col = ide.cursorInfo.col;
    if (activeDocKind !== 'json' || !tab || !mod || tab.content.length > 512 * 1024) { activeJsonPath = null; return; }
    const content = tab.content;
    const timer = setTimeout(() => { activeJsonPath = mod.computeJsonPathAt(content, line, col); }, 60);
    return () => clearTimeout(timer);
  });
  const pathSegments = $derived(ide.activeTab ? ide.relativePath(ide.activeTab.path).split('/').filter(Boolean) : []);
  const resolvedGitBaseFor = (t: IdeOpenTab): string | null | undefined =>
    t.path in gitBaseByPath ? resolvePersistedIdeGitBase(gitBaseByPath[t.path], t.savedContent) : undefined;
  const diffBaseFor = (t: IdeOpenTab): string | null => {
    const gb = resolvedGitBaseFor(t);
    return gb !== undefined ? (gb ?? null) : t.savedContent;
  };
  let activeGitHunks = $state.raw<IdeGutterHunk[]>([]);
  let lastHunkPath = '';
  $effect(() => {
    const tab = ide.activeTab, gh = gutterHunksMod, base = tab ? diffBaseFor(tab) : null;
    if (!tab || !gh || base == null || base === tab.content) { activeGitHunks = []; lastHunkPath = tab?.path ?? ''; return; }
    const cur = tab.content, rel = ide.relativePath(tab.path);
    const isInitialOrSwitch = tab.path !== lastHunkPath;
    lastHunkPath = tab.path;
    if (isInitialOrSwitch) {
      activeGitHunks = gh.extractGutterHunks(base, cur, rel);
      return;
    }
    const timer = setTimeout(() => { activeGitHunks = gh.extractGutterHunks(base, cur, rel); }, 180);
    return () => clearTimeout(timer);
  });
  const activeCursorHunk = $derived(gutterHunksMod ? gutterHunksMod.findGutterHunkAtLine(activeGitHunks, ide.cursorInfo.line) : null);

  $effect(() => {
    const el = panesEl;
    if (!el) return;
    const onDown = (e: MouseEvent): void => {
      const gh = gutterHunksMod;
      if (!gh) return;
      const ln = gh.resolveClickedDiffGutterLine(e);
      if (ln == null) return;
      const isSplit = e.target instanceof Element && Boolean(e.target.closest('.split-secondary'));
      const tab = isSplit ? stagedSplitTab : stagedPrimaryTab;
      const hunks = !tab
        ? []
        : !isSplit && tab.path === ide.activeTab?.path
          ? activeGitHunks
          : gh.extractGutterHunks(diffBaseFor(tab), tab.content, ide.relativePath(tab.path));
      const hit = tab ? gh.findGutterHunkAtLine(hunks, ln) : null;
      if (!tab || !hit) return;
      e.preventDefault(); e.stopPropagation();
      hunkPopover = { path: tab.path, hunkIndex: hit.index, x: e.clientX, y: e.clientY };
    };
    el.addEventListener('mousedown', onDown, true);
    return () => el.removeEventListener('mousedown', onDown, true);
  });

  $effect(() => { ide.registerEditorHandle('primary', primaryEditorRef ? toIdeEditorHandle(primaryEditorRef) : null); return () => ide.registerEditorHandle('primary', null); });
  $effect(() => { ide.registerEditorHandle('split', splitEditorRef ? toIdeEditorHandle(splitEditorRef) : null); return () => ide.registerEditorHandle('split', null); });

  let focusAgentRaf = 0;
  $effect(() => () => { if (focusAgentRaf) { cancelAnimationFrame(focusAgentRaf); focusAgentRaf = 0; } });
  function focusAgentComposer(): void {
    if (focusAgentRaf) cancelAnimationFrame(focusAgentRaf);
    let tries = 0;
    const step = (): void => {
      focusAgentRaf = 0;
      const el = document.querySelector<HTMLElement>('[data-testid="ide-agent-composer"]');
      if (el) el.focus(); else if (++tries < 12) focusAgentRaf = requestAnimationFrame(step);
    };
    focusAgentRaf = requestAnimationFrame(step);
  }

  async function saveWithOptionalFormat(targetPath: string): Promise<void> {
    const storeHandlesFormat = (ide as { formatOnSave?: boolean }).formatOnSave !== undefined;
    if (!storeHandlesFormat && (ideEditorPrefs.formatOnSave || prefs.formatOnSave) && targetPath === ide.activePath) {
      try { await ide.formatActiveFile(); } catch { /* ignore */ }
    }
    await ide.saveFile(targetPath);
  }

  function toggleBlameFor(filePath: string): void {
    const next = !blameEnabledByPath[filePath];
    blameEnabledByPath = { ...blameEnabledByPath, [filePath]: next };
    if (!next) { const copy = { ...blameByPath }; delete copy[filePath]; blameByPath = copy; return; }
    void fetchIdeGitBlame(ide.target.root, filePath).then((res) => {
      if (!blameEnabledByPath[filePath]) return;
      if (!res) toasts.info('No git blame available for this file');
      blameByPath = { ...blameByPath, [filePath]: res };
    });
  }

  function jumpAdjacentSymbol(delta: -1 | 1, pane: 'primary' | 'split' = ide.focusedPane): void {
    const isSplit = pane === 'split' && Boolean(stagedSplitTab);
    const syms = isSplit ? symbolsForTab(stagedSplitTab) : effectiveSymbols;
    const ref = isSplit ? splitEditorRef : primaryEditorRef;
    const path = isSplit ? stagedSplitTab?.path : ide.activePath;
    const flat: IdeSymbolNode[] = [];
    const walk = (nodes: IdeSymbolNode[]) => { for (const n of nodes) { flat.push(n); if (n.children?.length) walk(n.children); } };
    walk(syms);
    if (!flat.length || !path) return;
    flat.sort((a, b) => a.line - b.line);
    const cur = ide.cursorInfo.line;
    const target = delta > 0 ? (flat.find((s) => s.line > cur) ?? flat[0]) : ([...flat].reverse().find((s) => s.line < cur) ?? flat[flat.length - 1]);
    if (target) {
      pushIdeNavLocation(path, cur, ide.cursorInfo.col);
      ref?.goToLine(target.line, (target as IdeOutlineNode).column || 1);
    }
  }

  function openBreakpointPopover(filePath: string, line: number, ev?: MouseEvent): void {
    bpEditor = { path: filePath, line, x: ev?.clientX ?? 240, y: ev?.clientY ?? 180 };
  }

  function openIntentionPopoverAt(
    filePath: string, line: number, col: number,
    opts?: { x?: number; y?: number; symbol?: string; manifestDep?: CmIdeDepsMod.IdeDepItem | null; refactor?: import('../../lib/components/cm-ide-lsp-actions').RefactorChord },
  ): void {
    const rect = document.querySelector<HTMLElement>('[data-testid="ide-editor-more-btn"]')?.getBoundingClientRect();
    const x = opts?.x ?? (rect ? rect.left - 180 : 280);
    const y = opts?.y ?? (rect ? rect.bottom + 6 : 160);
    const dep = opts?.manifestDep ?? (manifestDepsByPath[filePath] ?? []).find((d) => line >= (d.block_start_line ?? d.line) && line <= (d.end_line ?? d.block_end_line ?? d.line)) ?? null;
    if (!opts?.refactor) intentionState = { path: filePath, line, col, x, y, symbol: opts?.symbol, manifestDep: dep, serverActions: [] };
    void Promise.all([ide.fetchCodeActions(filePath, line, col), opts?.refactor && import('../../lib/components/cm-ide-lsp-actions')]).then(([acts, m]) => {
      if (m && opts?.refactor) return m.runRefactorChord(opts.refactor, acts, (a) => void ide.applyCodeAction(filePath, a),
        () => (intentionState = { path: filePath, line, col, x, y, symbol: opts.symbol, manifestDep: dep, serverActions: acts, refactorOnly: true }));
      if (intentionState?.path === filePath && intentionState.line === line) intentionState = { ...intentionState, serverActions: acts };
    }).catch(() => {});
  }

  let narrowSplit = $state(false);
  $effect(() => {
    const el = panesEl;
    if (!el || typeof ResizeObserver === 'undefined') { narrowSplit = false; return; }
    const update = () => { narrowSplit = isSplitVertical(el, ide.splitDirection, ideLayout.stack); };
    update();
    const scheduleUpdate = createRafCoalescer(update);
    const ro = new ResizeObserver(scheduleUpdate);
    ro.observe(el);
    return () => { scheduleUpdate.cancel(); ro.disconnect(); };
  });
  const effectiveSplitDown = $derived(ide.splitDirection === 'down' || ideLayout.stack || narrowSplit);

  function startSplitResize(e: MouseEvent): void {
    if (!panesEl) return;
    cancelSplitDrag?.();
    const down = isSplitVertical(panesEl, ide.splitDirection, ideLayout.stack);
    cancelSplitDrag = startSplitPaneDrag(e, panesEl, down, (r) => (splitRatio = r), () => {
      cancelSplitDrag = null;
      lsSet(SPLIT_RATIO_KEY, splitRatio.toFixed(3));
    });
  }

  function onSplitResizerKeydown(e: KeyboardEvent): void {
    if (e.metaKey || e.ctrlKey || e.altKey) return;
    const down = isSplitVertical(panesEl, ide.splitDirection, ideLayout.stack);
    const rtl = !down && Boolean(panesEl && getComputedStyle(panesEl).direction === 'rtl');
    const next = computeSplitRatioFromKey(splitRatio, e.key, { down, rtl, shiftKey: e.shiftKey });
    if (next === null) return;
    e.preventDefault();
    persistSplitRatio(next);
  }
</script>

<section class="ide-editor-area" aria-label="Code editor" data-testid="ide-editor-area">
  {#if ide.agentDestination}
    <IdeAgentDestination primary={stagedPrimaryTab?.path} onreturn={(line, col) => primaryEditorRef?.goToLine(line, col)} />
  {/if}
  {#if ide.tabs.length > 0}<IdeTabBar onsave={(p) => void saveWithOptionalFormat(p)} />{/if}

  {#if ide.activeTab}
    {@const activeTab = ide.activeTab}
    {#if IdeEditorSubbarLazy.component}
      <IdeEditorSubbarLazy.component
        {activeTab}
        {pathSegments}
        {effectiveSymbols}
        {activeJsonPath}
        sdkLabel={activeFileMeta.sdkLabel}
        {activeDocKind}
        {effectiveViewMode}
        {hasNonEmptySelection}
        blameActive={Boolean(blameEnabledByPath[activeTab.path])}
        activeGitHunk={activeCursorHunk} gitHunkCount={activeGitHunks.length}
        onapplyjson={(txt) => { if (!primaryEditorRef?.applyAgentEdit?.(txt)) ide.updateBuffer(activeTab.path, txt); }}
        onjumpsymbol={jumpAdjacentSymbol} ongotoline={(ln, col) => primaryEditorRef?.goToLine(ln, col)}
        onopenstructure={() => (structureOpen = true)} ontoggleblame={() => toggleBlameFor(activeTab.path)}
        onopenquickfix={(e) => openIntentionPopoverAt(activeTab.path, ide.cursorInfo.line, ide.cursorInfo.col, { x: e.clientX - 200, y: e.clientY + 10 })}
        onopengithunk={(e) => {
          if (!activeCursorHunk) return;
          const r = (e.currentTarget as HTMLElement | null)?.getBoundingClientRect();
          hunkPopover = { path: activeTab.path, hunkIndex: activeCursorHunk.index, x: r ? r.left : e.clientX, y: r ? r.bottom + 4 : e.clientY + 6 };
        }}
        onfocusagent={focusAgentComposer}
      />
    {:else if IdeEditorSubbarLazy.error}
      <LoadState what="the editor toolbar" variant="compact" error={IdeEditorSubbarLazy.error} onretry={() => IdeEditorSubbarLazy.retry()} />
    {:else}
      <div class="ide-subbar-slot" aria-hidden="true"></div>
    {/if}

    {#if ideAgent.inlinePrompt?.open}<LazyMount lazy={IdeInlinePromptBarLazy} what="inline prompt" variant="compact" />{/if}
    <LazyMount lazy={IdeDiskChangedBannerLazy} what="disk change notice" quiet props={{ tab: activeTab }} />
    <LazyMount lazy={IdeLspTrustNoticeLazy} what="language server trust notice" quiet props={{ tab: activeTab }} />
    {#if idePreviewMode.kindOf(activeTab.path) === 'markdown' && idePreviewMode.layoutFor(activeTab.path) !== 'only' && !activeTab.readOnly}<LazyMount lazy={IdeMarkdownBarLazy} what="the Markdown toolbar" variant="compact" />{/if}

    <div class="ide-panes" class:split-down={effectiveSplitDown} bind:this={panesEl}>
      <div class="ide-pane {idePreviewMode.paneClass(stagedPrimaryTab?.path === activeTab.path ? stagedPrimaryTab : null)}" style:flex={ide.splitTab ? `0 0 calc(${(splitRatio * 100).toFixed(1)}% - 3px)` : '1 1 0%'} onfocusin={() => ide.setFocusedPane('primary')}>
        {#if /\.zip$/i.test(activeTab.path) && scratchMockupPath(activeTab.path)}
          <LazyMount lazy={MockupTab} what="ZIP preview" props={{ path: scratchMockupPath(activeTab.path) }} />
        {:else if activeTab.loading || activeTab.error || !stagedPrimaryTab || stagedPrimaryTab.path !== activeTab.path}
          <LoadState what={activeTab.name} variant="panel" loading={activeTab.loading} error={activeTab.error} empty={!stagedPrimaryTab || stagedPrimaryTab.path !== activeTab.path} onretry={() => void ide.openFile(activeTab.path)} />
        {:else if activeIsManifest && effectiveManifestMode === 'analyzer' && stagedPrimaryTab.path === activeTab.path}
          <LazyMount
            lazy={IdeDependencyAnalyzerLazy}
            what="dependency analyzer"
            variant="panel"
            props={{
              filePath: stagedPrimaryTab.path, content: stagedPrimaryTab.content, root: ide.target.root,
              connectionId: ide.target.kind === 'ssh' ? ide.target.connection_id : null, projectFolders,
              readOnly: stagedPrimaryTab.readOnly || !ide.canEditCollab,
              initialDeps: manifestDepsByPath[stagedPrimaryTab.path] ?? [],
              onfilewritten: () => reloadTabFromDisk(stagedPrimaryTab!.path),
              onjumplocation: (loc: { path: string; line: number; column: number }) => { void performIdeDive('definition', stagedPrimaryTab!.path, loc, stagedPrimaryTab!.content); },
              onswitchtext: (ln: number) => { manifestModeByPath = { ...manifestModeByPath, [stagedPrimaryTab!.path]: 'text' }; requestAnimationFrame(() => primaryEditorRef?.goToLine(ln, 1)); },
            }}
          />
        {:else if effectiveViewMode === 'notebook' && activeDocKind === 'notebook' && stagedPrimaryTab.path === activeTab.path}
          <LazyMount
            lazy={IdeNotebookViewLazy}
            what="notebook editor"
            variant="panel"
            props={{
              path: stagedPrimaryTab.path, content: stagedPrimaryTab.content,
              readOnly: stagedPrimaryTab.readOnly || !ide.canEditCollab,
              onchange: (targetPath: string, val: string) => { ide.updateBuffer(targetPath, val); },
              onswitchtext: (targetPath: string) => { idePreviewMode.set(targetPath, 'source'); },
            }}
          />
        {:else if effectiveViewMode === 'table' && (activeDocKind === 'csv' || activeDocKind === 'jsonl') && stagedPrimaryTab.path === activeTab.path}
          <LazyMount
            lazy={IdeCsvViewLazy}
            what="table grid"
            variant="panel"
            props={{
              path: stagedPrimaryTab.path, content: stagedPrimaryTab.content,
              readOnly: stagedPrimaryTab.readOnly || !ide.canEditCollab, isJsonl: activeDocKind === 'jsonl',
              onchange: (val: string) => { ide.updateBuffer(stagedPrimaryTab!.path, val); },
              onswitchtext: (ln: number) => { idePreviewMode.set(stagedPrimaryTab!.path, 'source'); requestAnimationFrame(() => primaryEditorRef?.goToLine(ln, 1)); },
            }}
          />
        {:else}
          {@const pTab = stagedPrimaryTab}
          <CodeEditor
            bind:this={primaryEditorRef}
            path={pTab.path} content={pTab.content} savedContent={pTab.savedContent} gitBaseContent={resolvedGitBaseFor(pTab)}
            blameByLine={blameEnabledByPath[pTab.path] ? (blameByPath[pTab.path] ?? null) : null}
            root={ide.target.root} {projectFolders} language={pTab.language}
            readOnly={pTab.readOnly || !ide.canEditCollab} keepStates={true} lsp={!ide.collabIsGuest} ideMode={true}
            connectionId={ide.target.kind === 'ssh' ? ide.target.connection_id : null}
            breakpoints={ide.breakpointsByPath[pTab.path] ?? []} breakpointsMuted={areIdeBreakpointsMuted()}
            onToggleBreakpoint={(ln) => ide.toggleBreakpoint(pTab.path, ln)}
            onEditBreakpoint={(ln, ev) => openBreakpointPopover(pTab.path, ln, ev)}
            gutterItems={ide.gutterByPath[pTab.path] ?? []}
            onGutterAction={(item, mode) => ide.runFromGutter(item, mode)}
            {...ideEditorDebugProps(pTab.path)}
            peerCursors={primaryPeerCursors}
            keymapPreset={ide.keymapPreset} onSave={() => void saveWithOptionalFormat(pTab.path)} onConsoleAction={isPythonFile(pTab.path) ? (sel) => openPythonConsole(sel.text) : null}
            fontLigatures={prefs.fontLigatures}
            jumpToLine={resolvePaneJump(ide.jumpRequest, pTab.path, stagedSplitTab?.path ?? null, 'primary', ide.focusedPane)}
            onJumpConsumed={(seq) => ide.consumeJumpRequest(seq)}
            onchange={(val) => { ide.updateBuffer(pTab.path, val); }}
            onCursorChange={(info) => { ide.setFocusedPane('primary'); ide.updateCursor(pTab.path, { line: info.line, col: info.column, cursors: info.cursorCount, selections: info.selections }); }}
            onDefinitionJump={(t) => void performIdeDive('definition', pTab.path, t, pTab.content)}
            onImplementationJump={(t) => void performIdeDive('implementation', pTab.path, t, pTab.content)}
            onFindUsages={(ctx) => void ide.findReferences(pTab.path, ctx.line, ctx.column, ctx.symbol)}
            onFileStructure={() => (structureOpen = true)}
            onJumpSymbol={(delta) => jumpAdjacentSymbol(delta)}
            onNavigateBack={() => void navigateIdeBack()}
            onNavigateForward={() => void navigateIdeForward()}
            onToggleBlame={() => toggleBlameFor(pTab.path)}
            onPasteFromHistory={() => (clipboardModalOpen = true)}
            onOpenLocalHistory={() => {
              flushAutoLocalHistorySnapshot(pTab.path);
              window.dispatchEvent(new CustomEvent('otto:ide-open-compare', { detail: { mode: 'local-history', path: pTab.path } }));
            }}
            onOpenDepAnalyzer={() => { manifestModeByPath = { ...manifestModeByPath, [pTab.path]: 'analyzer' }; }}
            onOpenManifestIntention={(ln, dep) => openIntentionPopoverAt(pTab.path, ln, 1, { manifestDep: dep })}
            onManifestDepsUpdated={(items) => untrack(() => {
              const prev = manifestDepsByPath[pTab.path];
              if (!items.length && (!prev || !prev.length)) return;
              manifestDepsByPath = { ...manifestDepsByPath, [pTab.path]: items };
            })}
            onQuickFix={(ctx) => openIntentionPopoverAt(pTab.path, ctx.line, ctx.column, { x: ctx.clientX, y: ctx.clientY, symbol: ctx.symbol, refactor: ctx.refactor })}
            onRenameSymbol={(ctx) => void ide.openRenameModal(pTab.path, ctx.line, ctx.column, ctx.symbol, ctx.newName)}
            onFormat={() => void ide.formatActiveFile()}
            securityFindings={primarySecurityFindings}
            coverage={ideCoverage.linesFor(pTab.path)}
            onDiagnostics={(diags) => ide.setDiagnostics(pTab.path, diags)}
            onAgentAction={(mode, sel) => {
              if (mode === 'inline') ideAgent.openInlineEdit({ path: pTab.path, ...sel });
              else { ideAgent.markSelectionFromEditor({ openPanel: true, selection: { path: pTab.path, ...sel } }); focusAgentComposer(); }
            }}
          />
        {/if}

        {#if stagedPrimaryTab?.path === activeTab.path && (idePreviewMode.layoutFor(stagedPrimaryTab.path) === 'split' || idePreviewMode.layoutFor(stagedPrimaryTab.path) === 'only')}
          <LazyMount lazy={IdePreviewPaneLazy} what="preview" variant="panel" props={{ tab: stagedPrimaryTab }} />
        {/if}
        {#if ide.activeDebug}<LazyMount lazy={IdeTouchDebugBarLazy} what="debugger controls" quiet />{/if}
        {#if activeIsManifest}
          <div class="ide-manifest-tabs" role="group" aria-label="Manifest editor mode" data-testid="ide-dep-mode-switcher">
            <button type="button" class="ide-man-tab" class:active={effectiveManifestMode === 'text'} aria-pressed={effectiveManifestMode === 'text'} onclick={() => (manifestModeByPath = { ...manifestModeByPath, [activeTab.path]: 'text' })}>Text</button>
            <button type="button" class="ide-man-tab" class:active={effectiveManifestMode === 'analyzer'} aria-pressed={effectiveManifestMode === 'analyzer'} onclick={() => (manifestModeByPath = { ...manifestModeByPath, [activeTab.path]: 'analyzer' })} data-testid="ide-dep-analyzer-tab">Dependency Analyzer</button>
          </div>
        {/if}
      </div>

      {#if ide.splitTab}
        {@const splitTab = ide.splitTab}
        <div
          class="ide-split-resizer"
          role="separator"
          aria-label="Resize split editor panes"
          aria-orientation={effectiveSplitDown ? 'horizontal' : 'vertical'}
          aria-valuemin={20}
          aria-valuemax={80}
          aria-valuenow={Math.round(splitRatio * 100)}
          title={effectiveSplitDown ? RESIZE_TITLE_VERTICAL : RESIZE_TITLE}
          use:splitter={{
            onmousedown: startSplitResize,
            ondblclick: () => persistSplitRatio(0.5),
            onkeydown: onSplitResizerKeydown,
          }}
          data-testid="ide-editor-split-resizer"
        ></div>

        <div class="ide-pane split-secondary" class:pane-focused={ide.focusedPane === 'split'} data-testid="ide-split-pane" onfocusin={() => ide.setFocusedPane('split')}>
          <div class="split-head" dir="ltr">
            <span class="split-title">{ide.relativePath(splitTab.path)}</span>
            <button type="button" class="icon-btn" aria-label="Close split pane" title="Close split pane" onclick={() => ide.closeSplit()}><Icon name="x" size={12} /></button>
          </div>
          {#if splitTab.path !== activeTab.path}<LazyMount lazy={IdeDiskChangedBannerLazy} what="disk change notice" quiet props={{ tab: splitTab, watch: false }} />{/if}
          <div class="split-body">
            {#if splitTab.loading || splitTab.error || !stagedSplitTab || stagedSplitTab.path !== splitTab.path}
              <LoadState what={splitTab.name} variant="panel" loading={splitTab.loading} error={splitTab.error} empty={!stagedSplitTab || stagedSplitTab.path !== splitTab.path} onretry={() => void ide.openFile(splitTab.path, { inSplit: true })} />
            {:else}
              {@const sTab = stagedSplitTab}
              <CodeEditor
                bind:this={splitEditorRef}
                path={sTab.path} content={sTab.content} savedContent={sTab.savedContent} gitBaseContent={resolvedGitBaseFor(sTab)}
                blameByLine={blameEnabledByPath[sTab.path] ? (blameByPath[sTab.path] ?? null) : null}
                root={ide.target.root} {projectFolders} language={sTab.language}
                readOnly={sTab.readOnly || !ide.canEditCollab} findOwner={false} keepStates={true} lsp={!ide.collabIsGuest} ideMode={true}
                connectionId={ide.target.kind === 'ssh' ? ide.target.connection_id : null}
                breakpoints={ide.breakpointsByPath[sTab.path] ?? []} breakpointsMuted={areIdeBreakpointsMuted()}
                onToggleBreakpoint={(ln) => ide.toggleBreakpoint(sTab.path, ln)}
                onEditBreakpoint={(ln, ev) => openBreakpointPopover(sTab.path, ln, ev)}
                gutterItems={ide.gutterByPath[sTab.path] ?? []}
                onGutterAction={(item, mode) => ide.runFromGutter(item, mode)}
                {...ideEditorDebugProps(sTab.path)}
                peerCursors={splitPeerCursors}
                keymapPreset={ide.keymapPreset} onSave={() => void saveWithOptionalFormat(sTab.path)} onConsoleAction={isPythonFile(sTab.path) ? (sel) => openPythonConsole(sel.text) : null}
                fontLigatures={prefs.fontLigatures}
                jumpToLine={resolvePaneJump(ide.jumpRequest, sTab.path, stagedPrimaryTab?.path ?? null, 'split', ide.focusedPane)}
                onJumpConsumed={(seq) => ide.consumeJumpRequest(seq)}
                onchange={(val) => { ide.updateBuffer(sTab.path, val); }}
                onCursorChange={(info) => { ide.setFocusedPane('split'); ide.updateCursor(sTab.path, { line: info.line, col: info.column, cursors: info.cursorCount, selections: info.selections }); }}
                onDefinitionJump={(t) => void performIdeDive('definition', sTab.path, t, sTab.content)}
                onImplementationJump={(t) => void performIdeDive('implementation', sTab.path, t, sTab.content)}
                onFindUsages={(ctx) => void ide.findReferences(sTab.path, ctx.line, ctx.column, ctx.symbol)}
                onFileStructure={() => { ide.setFocusedPane('split'); structureOpen = true; }}
                onJumpSymbol={(delta) => jumpAdjacentSymbol(delta, 'split')}
                onNavigateBack={() => void navigateIdeBack()}
                onNavigateForward={() => void navigateIdeForward()}
                onToggleBlame={() => toggleBlameFor(sTab.path)}
                onPasteFromHistory={() => { ide.setFocusedPane('split'); clipboardModalOpen = true; }}
                onOpenLocalHistory={() => { flushAutoLocalHistorySnapshot(sTab.path); window.dispatchEvent(new CustomEvent('otto:ide-open-compare', { detail: { mode: 'local-history', path: sTab.path } })); }}
                onQuickFix={(ctx) => openIntentionPopoverAt(sTab.path, ctx.line, ctx.column, { x: ctx.clientX, y: ctx.clientY, symbol: ctx.symbol, refactor: ctx.refactor })}
                onRenameSymbol={(ctx) => void ide.openRenameModal(sTab.path, ctx.line, ctx.column, ctx.symbol, ctx.newName)}
                onFormat={() => void ide.formatActiveFile(sTab.path)}
                securityFindings={splitSecurityFindings}
                coverage={ideCoverage.linesFor(sTab.path)}
                onDiagnostics={(diags) => ide.setDiagnostics(sTab.path, diags)}
                onAgentAction={(mode, sel) => {
                  if (mode === 'inline') ideAgent.openInlineEdit({ path: sTab.path, ...sel });
                  else { ideAgent.markSelectionFromEditor({ openPanel: true, selection: { path: sTab.path, ...sel } }); focusAgentComposer(); }
                }}
              />
            {/if}
          </div>
        </div>
      {/if}
    </div>
  {:else}
    <div class="ide-empty-editor">
      <EmptyState
        headingLevel={2} icon="ide" title="Select a file to start coding"
        body={onScratches()
          ? ideLayout.stack
            ? 'Tap Files, then open Scratches at the bottom and choose New project… to work in a folder.'
            : 'Open the project switcher and choose New project… to work in a folder. Press ⇧⇧ to search everywhere.'
          : 'Choose a file in the explorer or press ⇧⇧ to search everywhere.'}
        actionLabel="Search everywhere" actionIcon="search" actionKind="secondary"
        onaction={() => { ide.searchInitialTab = 'all'; ide.searchEverywhereOpen = true; }}
      />
    </div>
  {/if}
</section>

{#if intentionState}
  <!-- Actions apply to the pane the popover was opened from (a split-pane ⌥⏎ must not edit the primary file). -->
  {@const iRef = intentionState.path !== stagedPrimaryTab?.path && intentionState.path === stagedSplitTab?.path ? splitEditorRef : primaryEditorRef}
  {@const iTab = ide.tabs.find((t) => t.path === intentionState?.path)}
  {@const qfBundle = iRef?.getAvailableQuickFixes?.(intentionState.line, intentionState.symbol) ?? { clientFixes: [], deterministicFixes: [], docText: iTab?.content ?? '' }}
  <LazyMount
    lazy={IdeIntentionPopoverLazy} what="context actions" quiet onerror={() => (intentionState = null)}
    props={{
      filePath: intentionState.path, root: ide.target.root,
      connectionId: ide.target.kind === 'ssh' ? ide.target.connection_id : null, projectFolders,
      docText: qfBundle.docText, line: intentionState.line, col: intentionState.col,
      anchorX: intentionState.x, anchorY: intentionState.y,
      readOnly: Boolean(iTab?.readOnly || !ide.canEditCollab),
      clientFixes: qfBundle.clientFixes, deterministicFixes: qfBundle.deterministicFixes,
      serverActions: intentionState.serverActions, manifestDep: intentionState.manifestDep, refactorOnly: intentionState.refactorOnly,
      allManifestDeps: manifestDepsByPath[intentionState.path] ?? [],
      onapplyclientfix: (fix: CmIdeMod.ClientDiagQuickFix) => { iRef?.applyClientDiagFix?.(fix); },
      onapplyedits: (edits: CmIdeMod.IdeConcreteTextEdit[]) => { iRef?.applyQuickFixEdits?.(edits); },
      onfilewritten: () => { if (intentionState) reloadTabFromDisk(intentionState.path); },
      onapplyserveraction: (act: IdeCodeAction) => { if (intentionState) ide.applyCodeAction(intentionState.path, act); },
      onrename: () => { if (intentionState) void ide.openRenameModal(intentionState.path, intentionState.line, intentionState.col, intentionState.symbol); },
      onfindusages: () => { if (intentionState) void ide.findReferences(intentionState.path, intentionState.line, intentionState.col, intentionState.symbol); },
      onformat: () => { void ide.formatActiveFile(intentionState?.path); },
      onaskagent: () => {
        const sel = iRef?.getSelectionRange?.();
        if (intentionState && sel) ideAgent.openInlineEdit({ path: intentionState.path, ...sel });
        else ideAgent.openInlineEdit();
      },
      onclose: () => (intentionState = null),
    }}
  />
{/if}

{#if clipboardModalOpen}
  <LazyMount lazy={IdeClipboardHistoryModalLazy} what="clipboard history" quiet onerror={() => (clipboardModalOpen = false)} props={{ filePath: ide.focusedPath ?? '', readOnly: Boolean(!ide.focusedTab || ide.focusedTab.readOnly || !ide.canEditCollab), onpaste: (txt: string) => { focusedEditorRef?.insertText?.(txt); }, onclose: () => (clipboardModalOpen = false) }} />
{/if}
{#if bpEditor}
  <LazyMount lazy={IdeBreakpointPopoverLazy} what="breakpoint editor" quiet onerror={() => (bpEditor = null)} props={{ path: bpEditor.path, line: bpEditor.line, anchorX: bpEditor.x, anchorY: bpEditor.y, onclose: () => (bpEditor = null) }} />
{/if}
{#if hunkPopover}
  {@const hTab = ide.tabs.find((t) => t.path === hunkPopover?.path)}
  {@const hBase = hTab ? diffBaseFor(hTab) : null}
  {@const hList = hTab && hBase != null && gutterHunksMod ? (hTab.path === ide.activeTab?.path ? activeGitHunks : gutterHunksMod.extractGutterHunks(hBase, hTab.content, ide.relativePath(hTab.path))) : []}
  {@const hRef = hunkPopover.path !== stagedPrimaryTab?.path && hunkPopover.path === stagedSplitTab?.path ? splitEditorRef : primaryEditorRef}
  {#if hTab && hBase != null && hList.length > 0}
    <LazyMount lazy={IdeGitHunkPopoverLazy} what="git hunk details" quiet onerror={() => (hunkPopover = null)} props={{
      path: hTab.path, hunks: hList, hunkIndex: hunkPopover.hunkIndex, anchorX: hunkPopover.x, anchorY: hunkPopover.y, readOnly: Boolean(hTab.readOnly || !ide.canEditCollab),
      onselecthunk: (nextIdx: number) => { if (hunkPopover) hunkPopover = { ...hunkPopover, hunkIndex: nextIdx }; const nextH = hList[nextIdx]; if (nextH) hRef?.goToLine(nextH.anchorLine, 1); },
      onrevert: (h: IdeGutterHunk) => { if (!gutterHunksMod) return; const nextText = gutterHunksMod.revertHunkInText(hBase, hTab.content, h.index); if (nextText !== hTab.content && !hRef?.replaceBufferContent?.(nextText)) ide.updateBuffer(hTab.path, nextText); },
      onaskagent: (h: IdeGutterHunk) => { ideAgent.attachGitHunk({ path: hTab.path, startLine: h.startLine, endLine: h.endLine, anchorLine: h.anchorLine, addedCount: h.addedLines.length, removedCount: h.removedLines.length, unifiedDiff: h.unifiedDiff }, { openPanel: true }); focusAgentComposer(); },
      onclose: () => (hunkPopover = null),
    }} />
  {/if}
{/if}
{#if structureOpen}
  <LazyMount lazy={IdeFileStructureModalLazy} what="file structure" quiet onerror={() => (structureOpen = false)} props={{
    open: structureOpen, fileName: ide.focusedTab?.name ?? '', symbols: focusedSymbols, currentLine: ide.cursorInfo.line,
    onjump: (line: number, col: number) => {
      const target = ide.focusedPath;
      if (target) pushIdeNavLocation(target, ide.cursorInfo.line, ide.cursorInfo.col);
      if (ide.focusedPane !== 'split' && (effectiveViewMode === 'table' || effectiveViewMode === 'notebook') && target) idePreviewMode.set(target, 'source');
      requestAnimationFrame(() => focusedEditorRef?.goToLine(line, col));
    },
    onclose: () => (structureOpen = false),
  }} />
{/if}
{#if ide.renameState.open || ideEditPreview.current}
  <LazyMount lazy={IdeRenameModalLazy} what="rename symbol dialog" quiet onerror={() => (ide.renameState.open = false)} />
{/if}

<style>
  .ide-editor-area { display: flex; flex-direction: column; flex: 1; min-inline-size: 0; min-block-size: 0; background: var(--bg); }
  .ide-subbar-slot { block-size: 30px; flex-shrink: 0; background: var(--surface); border-block-end: 1px solid var(--border); }
  .ide-panes { flex: 1; min-block-size: 0; min-inline-size: 0; display: flex; }
  .ide-panes.split-down { flex-direction: column; }
  .ide-pane { flex: 1; min-inline-size: 0; min-block-size: 0; display: flex; flex-direction: column; }
  .ide-split-resizer { appearance: none; border: none; padding: 0; margin: 0; inline-size: 4px; flex-shrink: 0; cursor: col-resize; background: var(--border); transition: background var(--dur-fast) var(--ease-out); }
  .ide-panes.split-down .ide-split-resizer { inline-size: 100%; block-size: 4px; cursor: row-resize; }
  .ide-split-resizer:hover, .ide-split-resizer:focus-visible { background: var(--accent-solid); }
  .split-head { display: flex; align-items: center; justify-content: space-between; padding: var(--sp-1) var(--sp-4); block-size: 28px; flex-shrink: 0; background: var(--surface); border-block-end: 1px solid var(--border); font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--text-dim); }
  .split-secondary.pane-focused .split-head { color: var(--text); box-shadow: inset 0 -2px 0 var(--accent-solid); }
  .split-title { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .split-body { flex: 1; min-block-size: 0; display: flex; flex-direction: column; }
  .ide-manifest-tabs { display: flex; align-items: center; gap: 2px; block-size: 26px; padding-inline: var(--sp-3); background: var(--surface); border-block-start: 1px solid var(--border); flex-shrink: 0; }
  .ide-man-tab { block-size: 22px; padding-inline: var(--sp-3); background: transparent; border: none; border-radius: var(--radius-s); color: var(--text-dim); font-size: var(--fs-xs); cursor: pointer; }
  .ide-man-tab.active { background: var(--surface-2); color: var(--text); font-weight: 500; box-shadow: inset 0 -2px 0 var(--accent-solid); }
  .ide-empty-editor { flex: 1; display: flex; align-items: center; justify-content: center; min-block-size: 0; }
  @media (max-width: 640px) { .ide-panes { flex-direction: column; } .ide-split-resizer { inline-size: 100%; block-size: 4px; cursor: row-resize; } }
</style>
