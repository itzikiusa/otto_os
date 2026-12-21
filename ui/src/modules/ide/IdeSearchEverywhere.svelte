<script lang="ts">
  // The IDE quick-open: ⇧⇧ All, ⌘P Files (an empty query lists recent files), ⌘E
  // recent files, ⌘G `:line` in the active file, ⌘O Symbols, the Actions tab (from
  // shell/ideActions.ts) and Find & Replace in Path (⌘⇧F / ⌘⇧R: Match Case, Whole
  // Word, Regex, File Mask, Scope, grouped matches, per-file Replace, Replace All).
  //
  // A top-anchored panel, not a centred Modal: its top edge never moves while results
  // arrive, and on a phone it is a full-width sheet under the status bar that keeps
  // above the keyboard. Focus handling is the shared `dialogFocus` (trap, Esc, return).
  import { onDestroy, untrack } from 'svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Tabs from '../../lib/components/Tabs.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { dialogFocus } from '../../lib/dialogFocus';
  import { plural } from '../../lib/plural';
  import { ui } from '../../lib/stores/ui.svelte';
  import { ide, ideBasename } from './ideStore.svelte';
  import { pushIdeNavLocation } from './editor/ideEditorStoreBridge.svelte';
  import { compileHighlightRegex, highlightMatchSegmentsWithRegex } from './search/ideFindInPathModel';
  import { ideFindInPath } from './search/ideFindInPathState.svelte';
  import { quickOpenRequest } from './search/ideQuickOpen.svelte';
  import {
    buildQuickOpenSearchKey, compileFileMask, computeQuickOpenFreshness,
    parentFolderOf, parseQuickOpenQuery, QUICK_OPEN_TABS, quickOpenPlaceholder, type QuickOpenTab,
  } from './search/ideQuickOpenModel';
  import { currentIdeShellCtx, ideActionHint, ideActionsFor, type IdeAction } from './shell/ideActions';
  import { ideLayout } from './shell/ideLayout.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { cancelWorkspaceSearch } from './shell/ideLspAndSearchHelpers';
  import { quickOpenRows, rowKey, type NavRow } from './search/ideQuickOpenRows';
  const MatchPreviewLazy = lazyComponent(() => import('./search/IdeSearchMatchPreview.svelte'));
  const ReplacePreviewLazy = lazyComponent(() => import('./search/IdeSearchReplacePreview.svelte'));

  const ROW_CAP = 120;
  const uid = $props.id();

  let tab = $state<QuickOpenTab>('all');
  let query = $state('');
  let replacement = $state(ideFindInPath.replacement);
  let caseSensitive = $state(ideFindInPath.caseSensitive);
  let wholeWord = $state(ideFindInPath.wholeWord);
  let regex = $state(ideFindInPath.regex);
  let fileGlob = $state(ideFindInPath.fileGlob);
  let scopeMode = $state<'project' | 'folder' | 'custom'>(ideFindInPath.scopeMode);
  let customScopePath = $state(ideFindInPath.customScopePath);
  let excludeDepsOnce = $state(false);
  let excludedDepsCount = $state(0);
  let replaceOpen = $state(false);
  let replaceMode = $state<'preview' | 'apply' | null>(null);
  let replaceError = $state<string | null>(null);
  let selectedIdx = $state(0);
  let showAllRows = $state(false);
  let showAllPreviews = $state(false);
  let settledQueryKey = $state('');
  let warmReadyKey = $state('');
  let pendingSearch = $state(false);
  let searchDebouncing = $state(false);
  let resultsEl = $state<HTMLDivElement | undefined>(undefined);
  let inputEl = $state<HTMLInputElement | undefined>(undefined);
  let debounceTimer: ReturnType<typeof setTimeout> | null = null;
  let downOnBackdrop = false, destroyed = false;
  let wasOpen = false;
  let syncedInitTab: QuickOpenTab = 'all';
  let syncedReplaceMode = false;
  let syncedSeq = -1;

  $effect(() => {
    const onSeed = (e: Event): void => {
      const q = (e as CustomEvent<{ query?: string }>).detail?.query;
      if (typeof q === 'string' && q.length > 0) {
        query = q;
        selectedIdx = 0;
        triggerSearch(0);
      }
    };
    window.addEventListener('otto:ide-search-seed', onSeed);
    return () => window.removeEventListener('otto:ide-search-seed', onSeed);
  });

  function loadFindInPathState(): void {
    query = ideFindInPath.query;
    replacement = ideFindInPath.replacement;
    caseSensitive = ideFindInPath.caseSensitive;
    wholeWord = ideFindInPath.wholeWord;
    regex = ideFindInPath.regex;
    fileGlob = ideFindInPath.fileGlob;
    scopeMode = ideFindInPath.scopeMode;
    customScopePath = ideFindInPath.customScopePath;
    if (ideFindInPath.results.length > 0 && ideFindInPath.query) {
      ide.searchResults = [...ideFindInPath.results];
      ide.searchTruncated = ideFindInPath.truncated;
    }
  }

  function persistFindInPathState(): void {
    if (tab !== 'text') return;
    ideFindInPath.query = query;
    ideFindInPath.replacement = replacement;
    ideFindInPath.caseSensitive = caseSensitive;
    ideFindInPath.wholeWord = wholeWord;
    ideFindInPath.regex = regex;
    ideFindInPath.fileGlob = fileGlob;
    ideFindInPath.scopeMode = scopeMode;
    ideFindInPath.customScopePath = customScopePath;
  }

  function hasActiveQuery(t: QuickOpenTab, q: string): boolean {
    return t === 'text' ? q.length > 0 : q.trim().length > 0;
  }

  const focusedFilePath = $derived(ide.focusedPath ?? ide.activePath);

  const activeDirPath = $derived.by((): string => {
    const p = focusedFilePath;
    if (!p) return ide.target.root;
    const idx = p.lastIndexOf('/');
    return idx > 0 ? p.slice(0, idx) : ide.target.root;
  });

  const effectiveScopePath = $derived.by((): string | undefined => {
    if (scopeMode === 'folder') return activeDirPath;
    if (scopeMode === 'custom' && customScopePath.trim()) return customScopePath.trim();
    return undefined;
  });

  let replaceCriteriaEpoch = 0;

  // A preview (and any in-flight Replace All confirmation) only describes the
  // query, replacement and options it ran with.
  $effect(() => {
    void [query, replacement, caseSensitive, wholeWord, regex, fileGlob, effectiveScopePath];
    replaceCriteriaEpoch += 1;
    persistFindInPathState();
    ide.replacePreview = null;
    replaceError = null;
    showAllPreviews = false;
  });

  const parsed = $derived(parseQuickOpenQuery(tab, query));
  const compiledFileMask = $derived(tab === 'text' ? compileFileMask(fileGlob) : null);
  const hlQueryText = $derived(tab === 'text' ? query : parsed.cleanQuery);
  const highlightRe = $derived(
    compileHighlightRegex(hlQueryText, {
      caseSensitive: tab === 'text' && caseSensitive,
      regex: tab === 'text' && regex,
      wholeWord: tab === 'text' && wholeWord,
    }),
  );
  const replaceHighlightRe = $derived(
    replaceOpen && replacement.length > 0 ? compileHighlightRegex(replacement, { caseSensitive }) : null,
  );
  const currentSearchKey = $derived(buildQuickOpenSearchKey({
    target: ide.target, tab, query, cleanQuery: parsed.cleanQuery, caseSensitive, wholeWord, regex, fileGlob, scopePath: effectiveScopePath,
  }));
  const searchFreshness = $derived(computeQuickOpenFreshness({
    tab, lineOnly: parsed.lineOnly, hasActiveQuery: hasActiveQuery(tab, query), pendingSearch,
    debouncing: searchDebouncing, currentSearchKey, settledQueryKey, warmReadyKey, resultCount: ide.searchResults.length,
  }));
  const warmHitsReady = $derived(searchFreshness.warmHitsReady);
  const resultsStale = $derived(searchFreshness.resultsStale);
  const refreshingWarm = $derived(searchFreshness.refreshingWarm);

  // Register as an open overlay: the native browser webview hides, and the IDE's own
  // window keys stand down (except the ones that retarget this picker).
  $effect(() => {
    untrack(() => ui.pushModal());
    return () => untrack(() => ui.popModal());
  });

  $effect(() => {
    const open = ide.searchEverywhereOpen;
    const nextInitTab = ide.searchInitialTab;
    const nextReplace = Boolean(ide.searchReplaceMode);
    const seq = quickOpenRequest.seq;
    if (open && (!wasOpen || nextInitTab !== syncedInitTab || nextReplace !== syncedReplaceMode || seq !== syncedSeq)) {
      untrack(() => {
        tab = nextInitTab;
        replaceOpen = nextReplace;
        syncedInitTab = nextInitTab;
        syncedReplaceMode = nextReplace;
        if (nextInitTab === 'text') {
          if (ide.searchScopePath) ideFindInPath.applyScopeOverride(ide.searchScopePath);
          loadFindInPathState();
          syncedSeq = seq;
        } else if (!wasOpen || seq !== syncedSeq) {
          // A request's starting query (`:` for Go to Line, '' for ⌘P / ⌘E) is taken once.
          query = quickOpenRequest.query;
          quickOpenRequest.query = '';
          syncedSeq = seq;
        }
        if (nextInitTab !== 'text') {
          if (ide.searchScopePath) {
            customScopePath = ide.searchScopePath;
            scopeMode = 'custom';
          } else if (!wasOpen) {
            scopeMode = 'project';
          }
        }
        selectedIdx = 0;
        showAllRows = false;
        ide.replacePreview = null;
        if (hasActiveQuery(tab, query) && tab !== 'actions') triggerSearch(0);
        queueMicrotask(() => {
          inputEl?.focus();
          if (nextInitTab === 'text' && query.length > 0) {
            inputEl?.select();
          } else {
            const end = inputEl?.value.length ?? 0;
            inputEl?.setSelectionRange(end, end);
          }
        });
      });
    }
    wasOpen = open;
  });

  onDestroy(() => {
    destroyed = true;
    if (debounceTimer) clearTimeout(debounceTimer);
    cancelWorkspaceSearch();
  });

  const actionCtx = $derived({ ...currentIdeShellCtx(), stack: ideLayout.stack });

  const filteredActions = $derived.by((): IdeAction[] => {
    if (tab !== 'all' && tab !== 'actions') return [];
    const q = query.trim().toLowerCase();
    if (!q) return tab === 'actions' ? ideActionsFor('search', actionCtx) : [];
    return ideActionsFor('search', actionCtx).filter((a) =>
      `${a.title} ${a.label?.(actionCtx) ?? ''} ${a.keywords ?? ''} ${a.id}`.toLowerCase().includes(q),
    );
  });

  const rows = $derived(quickOpenRows(tab, query, parsed, focusedFilePath, filteredActions, compiledFileMask));
  const visibleRows = $derived(!showAllRows && rows.length > ROW_CAP ? rows.slice(0, ROW_CAP) : rows);
  const visibleRowHighlightSegments = $derived.by(() =>
    visibleRows.map((row) => (row.kind !== 'hit' ? null : highlightMatchSegmentsWithRegex(row.item.kind === 'file' ? ideBasename(row.item.path) : row.item.preview, highlightRe))),
  );
  const selectedHit = $derived.by(() => {
    const row = visibleRows[selectedIdx];
    return row && row.kind === 'hit' && row.item.kind === 'text' ? row.item : null;
  });

  const dialogLabel = $derived(
    parsed.lineOnly ? 'Go to line' : replaceOpen ? 'Replace in path' : tab === 'text' ? 'Find in path' : tab === 'files' ? 'Go to file' : 'Search everywhere',
  );

  function buildSearchOpts(consumeOneShot = false) {
    // The match options belong to Find in path; Files / Symbols / All search the name as typed.
    const text = tab === 'text';
    ide.searchScopePath = text ? (effectiveScopePath ?? null) : null;
    const useExcludeOnce = excludeDepsOnce;
    if (consumeOneShot && excludeDepsOnce) excludeDepsOnce = false;
    return {
      caseSensitive: text && caseSensitive,
      regex: text && regex,
      wholeWord: text && wholeWord,
      fileGlob: text ? fileGlob.trim() || undefined : undefined,
      scopePath: text ? (effectiveScopePath ?? null) : null,
      excludeDependencyTreesOnce: useExcludeOnce,
    };
  }

  function close(): void {
    if (ide.replaceLoading) return;
    if (debounceTimer) { clearTimeout(debounceTimer); debounceTimer = null; }
    searchDebouncing = false; warmReadyKey = '';
    persistFindInPathState(); cancelWorkspaceSearch();
    ide.searchLoading = false; ide.searchReplaceMode = false; ide.searchScopePath = null; ide.searchEverywhereOpen = false;
  }

  function openInDock(): void {
    // Codex UX #52: pin resolved directory for "Current dir" searches.
    if (scopeMode === 'folder' && activeDirPath) { customScopePath = activeDirPath; scopeMode = 'custom'; }
    persistFindInPathState();
    ideFindInPath.recordResults(ide.searchResults, ide.searchTruncated);
    close();
    ide.openBottomTab('find');
  }

  function triggerSearch(delayMs = 120): void {
    if (debounceTimer) { clearTimeout(debounceTimer); debounceTimer = null; }
    searchDebouncing = false;
    const effectiveQ = tab === 'text' ? query : parsed.cleanQuery.trim();
    const keySnapshot = currentSearchKey;
    if (warmReadyKey !== keySnapshot) warmReadyKey = '';
    if (tab === 'actions' || effectiveQ.length === 0) {
      cancelWorkspaceSearch(); pendingSearch = false; settledQueryKey = keySnapshot; warmReadyKey = '';
      ide.searchLoading = false; ide.searchResults = [];
      if (tab === 'text') ideFindInPath.recordResults([], false);
      return;
    }
    const mode = tab === 'all' ? 'all' : tab;
    pendingSearch = true;
    const run = () => {
      debounceTimer = null; searchDebouncing = false;
      const toStableKey = (item: { path: string; kind: string; line?: number | null; column?: number | null; preview?: string | null }): string =>
        `${item.path.replace(/\\/g, '/')}::${item.line ?? 0}:${item.column ?? 0}::${item.kind === 'file' ? item.path : (item.preview ?? '')}`;
      const selRow = visibleRows[selectedIdx];
      const searchOpts = {
        ...buildSearchOpts(true),
        selectedKey: selRow && selRow.kind === 'hit' ? toStableKey(selRow.item) : null,
        onWarmHits: () => { if (currentSearchKey === keySnapshot) warmReadyKey = keySnapshot; },
        onSearchMeta: (meta: { activeSelectionKey: string | null; excludedCount: number }) => {
          if (currentSearchKey !== keySnapshot) return;
          excludedDepsCount = meta.excludedCount;
          if (meta.activeSelectionKey) {
            const nextIdx = visibleRows.findIndex(
              (r) => r.kind === 'hit' && toStableKey(r.item) === meta.activeSelectionKey,
            );
            if (nextIdx >= 0) selectedIdx = nextIdx;
          }
        },
      };
      void ide.searchWorkspace(effectiveQ, mode, searchOpts).then(() => {
        if (currentSearchKey === keySnapshot) { settledQueryKey = keySnapshot; pendingSearch = false; }
        if (mode === 'text' && tab === 'text' && currentSearchKey === keySnapshot) ideFindInPath.recordResults(ide.searchResults, ide.searchTruncated);
      });
    };
    if (delayMs <= 0) run();
    else { searchDebouncing = true; debounceTimer = setTimeout(run, delayMs); }
  }

  function onQueryInput(): void {
    selectedIdx = 0;
    showAllRows = false;
    ide.replacePreview = null;
    triggerSearch(120);
  }

  function activateRow(row: NavRow | undefined, opts: { inSplit?: boolean } = {}): void {
    if (!row) return;
    if (resultsStale && row.kind === 'hit') return;
    if (row.kind === 'line' && row.line === null) return;
    const targetPath = focusedFilePath;
    close();
    if (row.kind === 'action') {
      if (!row.action.disabled?.(actionCtx)) row.action.run(actionCtx);
      return;
    }
    if (targetPath) pushIdeNavLocation(targetPath, ide.cursorInfo.line, ide.cursorInfo.col);
    if (row.kind === 'line') {
      if (targetPath && row.line) ide.jumpTo(targetPath, row.line, row.col ?? 1);
      return;
    }
    if (row.kind === 'recent') {
      void ide.openFile(row.path, { preview: false, inSplit: opts.inSplit });
      return;
    }
    const jumpLn = parsed.line ?? row.item.line ?? undefined;
    const jumpCol = parsed.col ?? row.item.column ?? undefined;
    void ide.openFile(row.item.path, { line: jumpLn, col: jumpCol, preview: false, inSplit: opts.inSplit });
  }

  function scrollSelectedIntoView(): void {
    queueMicrotask(() => {
      resultsEl?.querySelector<HTMLElement>('[aria-selected="true"]')?.scrollIntoView({ block: 'nearest' });
    });
  }

  function onKeydown(e: KeyboardEvent): void {
    if (e.isComposing || e.keyCode === 229) return;
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      if (visibleRows.length > 0) {
        selectedIdx = (selectedIdx + 1) % visibleRows.length;
        scrollSelectedIntoView();
      }
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      if (visibleRows.length > 0) {
        selectedIdx = (selectedIdx - 1 + visibleRows.length) % visibleRows.length;
        scrollSelectedIntoView();
      }
    } else if (e.key === 'Enter' && !e.shiftKey) {
      e.preventDefault();
      const needsServerSettle = tab !== 'actions' && !parsed.lineOnly && hasActiveQuery(tab, query);
      if (needsServerSettle && !warmHitsReady && (searchDebouncing || debounceTimer !== null || pendingSearch || settledQueryKey !== currentSearchKey)) {
        triggerSearch(0);
        return;
      }
      activateRow(visibleRows[selectedIdx], { inSplit: e.metaKey || e.ctrlKey || e.altKey });
    }
  }

  const snapshotReplace = () => ({ target: ide.target, epoch: replaceCriteriaEpoch, q: query, repl: replacement, opts: { ...buildSearchOpts() } });

  async function previewReplace(): Promise<void> {
    if (query.length === 0) return;
    const s = snapshotReplace();
    replaceMode = 'preview';
    replaceError = null;
    try {
      await ide.replaceInWorkspace(s.q, s.repl, true, s.opts);
      if (s.epoch !== replaceCriteriaEpoch) ide.replacePreview = null;
    } finally { replaceMode = null; }
  }

  async function replaceSingleFile(filePath: string): Promise<void> {
    if (query.length === 0 || replaceMode !== null) return;
    const s = snapshotReplace();
    replaceMode = 'apply';
    try {
      await ide.replaceInWorkspace(s.q, s.repl, false, { caseSensitive: s.opts.caseSensitive, regex: s.opts.regex, wholeWord: s.opts.wholeWord, paths: [filePath] });
      if (!(typeof destroyed === 'boolean' && destroyed) && s.epoch === replaceCriteriaEpoch) { await previewReplace(); triggerSearch(0); }
    } finally { replaceMode = null; }
  }

  async function confirmAndReplaceAll(): Promise<void> {
    if (query.length === 0 || replaceMode !== null) return;
    // Codex UX #51: immutable criteria snapshot across dry-run, confirmation, and apply.
    const s = snapshotReplace();
    replaceMode = 'apply';
    replaceError = null;
    try {
      const preview = await ide.replaceInWorkspace(s.q, s.repl, true, s.opts);
      if ((typeof destroyed === 'boolean' && destroyed) || s.epoch !== replaceCriteriaEpoch || !preview || preview.replacements === 0) {
        if (s.epoch !== replaceCriteriaEpoch) ide.replacePreview = null;
        return;
      }
      const ok = await confirmer.ask(
        `Replace ${plural(preview.replacements, 'occurrence')} across ${plural(preview.files_changed, 'file')}?`,
        { title: 'Replace in path', confirmLabel: 'Replace all', danger: true },
      );
      if (!ok || (typeof destroyed === 'boolean' && destroyed) || s.target !== ide.target || s.epoch !== replaceCriteriaEpoch) {
        if (s.epoch !== replaceCriteriaEpoch) ide.replacePreview = null;
        return;
      }
      const applied = await ide.replaceInWorkspace(s.q, s.repl, false, { ...s.opts, paths: preview.previews.map((p) => p.path) });
      if (typeof destroyed === 'boolean' && destroyed) return;
      if (!applied) {
        replaceError = 'Replace all was canceled or failed. Preview kept so you can retry.';
        return;
      }
      close();
    } finally { replaceMode = null; }
  }

</script>

<div
  class="qo-backdrop"
  role="presentation"
  onpointerdown={(e) => (downOnBackdrop = e.target === e.currentTarget)}
  onclick={(e) => {
    if (downOnBackdrop && e.target === e.currentTarget) close();
    downOnBackdrop = false;
  }}
>
  <div class="qo-panel" role="dialog" aria-modal="true" aria-label={dialogLabel} use:dialogFocus={close} data-testid="ide-quick-open">
    <Tabs
      size="s"
      label="Search scope"
      idBase="ide-se"
      tabs={QUICK_OPEN_TABS}
      value={tab}
      onchange={(id) => {
        persistFindInPathState();
        tab = id;
        selectedIdx = 0;
        showAllRows = false;
        if (id === 'text') {
          loadFindInPathState();
        } else {
          replaceOpen = false;
        }
        triggerSearch(0);
      }}
    />

    <div class="se-input-row">
      <span class="se-lead-icon"><Icon name="search" size={14} /></span>
      <input
        bind:this={inputEl}
        class="se-input"
        type="search"
        dir="ltr"
        role="combobox"
        aria-expanded="true"
        aria-autocomplete="list"
        aria-controls="{uid}-list"
        aria-activedescendant={visibleRows.length ? `${uid}-opt-${selectedIdx}` : undefined}
        aria-label={dialogLabel}
        placeholder={quickOpenPlaceholder(tab)}
        bind:value={query}
        oninput={onQueryInput}
        onkeydown={onKeydown}
        data-testid="ide-search-input"
      />
      {#if query.length > 0}
        <button type="button" class="icon-btn se-clear-btn" aria-label="Clear search query" title="Clear search query" onclick={() => { query = ''; onQueryInput(); inputEl?.focus(); }} data-testid="ide-search-clear"><Icon name="x" size={12} /></button>
      {/if}
      {#if tab === 'text'}
        <div class="se-opts" data-testid="ide-se-find-options">
          <button type="button" class="btn small ghost se-opt" aria-label="Match case" title="Match case" aria-pressed={caseSensitive} onclick={() => { caseSensitive = !caseSensitive; triggerSearch(0); }} data-testid="ide-se-case-btn">Aa</button>
          <button type="button" class="btn small ghost se-opt" aria-label="Whole word" title="Match whole word" aria-pressed={wholeWord} onclick={() => { wholeWord = !wholeWord; triggerSearch(0); }} data-testid="ide-se-word-btn">W</button>
          <button type="button" class="btn small ghost se-opt" aria-label="Regular expression" title="Use regular expression" aria-pressed={regex} onclick={() => { regex = !regex; triggerSearch(0); }} data-testid="ide-se-regex-btn">.*</button>
          <button type="button" class="btn small ghost" aria-pressed={replaceOpen} onclick={() => (replaceOpen = !replaceOpen)} data-testid="ide-se-replace-toggle">Replace…</button>
          <button type="button" class="btn small ghost" disabled={query.length === 0 || resultsStale || !!ide.searchError} onclick={openInDock} title="Pin results in the bottom Find dock" data-testid="ide-se-open-dock">Open in Dock</button>
        </div>
      {:else if tab !== 'actions'}
        <div class="se-opts">
          <button type="button" class="btn small ghost se-opt" aria-pressed={excludeDepsOnce} title="Exclude node_modules, target, vendor, dist for this search only" onclick={() => { excludeDepsOnce = !excludeDepsOnce; if (excludeDepsOnce && hasActiveQuery(tab, query)) triggerSearch(0); }} data-testid="ide-se-exclude-deps-once">
            {excludedDepsCount > 0 ? `Skip deps once (-${excludedDepsCount})` : 'Skip deps once'}
          </button>
        </div>
      {/if}
    </div>

    {#if tab === 'text'}
      <div class="se-filter-row">
        <div class="segmented" role="group" aria-label="Directory scope">
          <button type="button" aria-pressed={scopeMode === 'project'} onclick={() => { scopeMode = 'project'; triggerSearch(0); }}>In project</button>
          {#if ide.activePath}
            <button type="button" aria-pressed={scopeMode === 'folder'} onclick={() => { scopeMode = 'folder'; triggerSearch(0); }} title={activeDirPath}>Current dir</button>
          {/if}
          {#if customScopePath}
            <button type="button" aria-pressed={scopeMode === 'custom'} onclick={() => { scopeMode = 'custom'; triggerSearch(0); }} title={customScopePath}>Directory</button>
          {/if}
        </div>
        <input class="se-mask-input mono" type="text" dir="ltr" aria-label="File mask filter" placeholder="File mask: *.go, *.ts, !*_test.go" bind:value={fileGlob} oninput={() => triggerSearch(150)} data-testid="ide-se-mask-input" />
        <button type="button" class="btn small ghost se-opt" aria-pressed={excludeDepsOnce} title="Exclude node_modules, target, vendor, dist for this search only" onclick={() => { excludeDepsOnce = !excludeDepsOnce; if (excludeDepsOnce) triggerSearch(0); }} data-testid="ide-se-exclude-deps-once">
          {excludedDepsCount > 0 ? `Skip deps once (-${excludedDepsCount})` : 'Skip deps once'}
        </button>
      </div>

      {#if replaceOpen}
        <form
          class="se-replace-row"
          onsubmit={(e) => {
            e.preventDefault();
            if (query.length > 0 && !ide.replaceLoading) void confirmAndReplaceAll();
          }}
        >
          <input class="se-input" type="text" dir="ltr" aria-label="Replacement text" placeholder="Replace with…" bind:value={replacement} data-testid="ide-replace-input" />
          <button type="button" class="btn small" disabled={query.length === 0 || ide.replaceLoading} onclick={() => void previewReplace()}>
            {ide.replaceLoading && replaceMode === 'preview' ? 'Previewing…' : 'Preview'}
          </button>
          <button type="submit" class="btn small primary" disabled={query.length === 0 || ide.replaceLoading} data-testid="ide-replace-all-btn">
            {ide.replaceLoading && replaceMode === 'apply' ? 'Replacing…' : 'Replace all'}
          </button>
        </form>
        <p class="se-replace-err" role="alert" data-testid={replaceError ? 'ide-replace-error' : undefined}>{replaceError ?? ''}</p>

        {#if ide.replacePreview}
          <LazyMount
            lazy={ReplacePreviewLazy}
            what="replace preview"
            quiet
            props={{
              highlightRe,
              replaceHighlightRe,
              showAllPreviews,
              onopenfile: (target: string) => { close(); void ide.openFile(target, { preview: false }); },
              onreplacefile: (filePath: string) => void replaceSingleFile(filePath),
              onloadmorefiles: async () => {
                const cur = ide.replacePreview;
                if (!cur || !cur.previews.length) return;
                const [{ api }, bridgeMod, diskMod] = await Promise.all([
                  import('../../lib/api/client'),
                  import('./shell/ideSearchFormatBridge'),
                  import('./store/ideDiskChange.svelte').catch(() => null),
                ]);
                const nextPlan = await bridgeMod.extendMultiFileCapturePlan({
                  existingPlan: cur.capturePlan,
                  query,
                  replacement,
                  regex,
                  wholeWord,
                  caseSensitive,
                  previews: cur.previews,
                  loadTarget: async (relOrFull) => {
                    const resolvedPath = ide.resolvePath(relOrFull);
                    const openTab = ide.tabs.find((t) => t.path === resolvedPath);
                    let content: string | null = openTab && !openTab.truncated ? ide.getBuffer(resolvedPath) : null;
                    if (content === null) {
                      const r = await api
                        .get<{ content?: string }>(`/ide/fs/file?${ide.targetQuery({ path: resolvedPath })}`)
                        .catch(() => null);
                      content = typeof r?.content === 'string' ? r.content : null;
                    }
                    if (content === null) return null;
                    return {
                      path: relOrFull,
                      content,
                      baseContent: openTab?.savedContent,
                      externalDiskContent: diskMod?.ideDiskChange.notices[resolvedPath]?.diskContent,
                      dirty: Boolean(openTab?.dirty),
                    };
                  },
                });
                if (nextPlan && ide.replacePreview === cur) {
                  ide.replacePreview = { ...cur, capturePlan: nextPlan };
                }
              },
            }}
          />
        {/if}
      {/if}
    {/if}

    <div class="se-results" bind:this={resultsEl}>
      <LoadState
        what="search results"
        variant="compact"
        loading={ide.searchLoading && rows.length === 0 && hasActiveQuery(tab, query) && !parsed.lineOnly}
        error={hasActiveQuery(tab, query) && !parsed.lineOnly ? ide.searchError : null}
        empty={rows.length === 0 && hasActiveQuery(tab, query)}
        onretry={() => triggerSearch(0)}
      >
        {#snippet emptyView()}
          <EmptyState
            icon="search"
            title={parsed.lineOnly ? 'Open a file first' : 'No matches found'}
            body={parsed.lineOnly ? 'Go to line moves the cursor in the file you are editing.' : 'Try a shorter query, or switch to All.'}
          />
        {/snippet}

        {#if rows.length === 0 && !hasActiveQuery(tab, query)}
          <p class="se-hint">{tab === 'symbols' ? 'Type a function, type or class name.' : tab === 'text' ? 'Type text to find across the project.' : 'No recent files yet. Type to search the project.'}</p>
        {/if}
        <div class="se-list" role="listbox" id="{uid}-list" aria-label="Results" aria-busy={resultsStale}>
          {#if resultsStale && visibleRows.length > 0}<div class="se-stale-bar" data-testid="ide-search-stale">Updating results…</div>{:else if refreshingWarm && visibleRows.length > 0}<div class="se-stale-bar" data-testid="ide-search-refreshing">Showing warm index results · refreshing…</div>{/if}
          {#each visibleRows as row, idx (rowKey(row, idx))}
            {#if row.kind === 'hit' && row.groupStart}
              <div class="se-group-head mono" dir="ltr" role="presentation">
                <Icon name="file" size={12} />
                <span>{ide.relativePath(row.item.path)}</span>
              </div>
            {:else if row.kind === 'recent' && row.groupStart}
              <div class="se-section-head" role="presentation">{row.groupStart === 'recent' ? 'Recent files' : 'Open tabs'}</div>
            {/if}
            <button
              type="button"
              id="{uid}-opt-{idx}"
              class="se-row"
              class:selected={idx === selectedIdx}
              class:is-stale={resultsStale && row.kind === 'hit'}
              disabled={resultsStale && row.kind === 'hit'}
              role="option"
              tabindex="-1"
              aria-selected={idx === selectedIdx}
              onmouseenter={() => (selectedIdx = idx)}
              onclick={(e) => activateRow(row, { inSplit: e.metaKey || e.ctrlKey || e.altKey })}
              data-testid="ide-qo-row"
              data-kind={row.kind}
            >
              {#if row.kind === 'action'}
                {@const hint = ideActionHint(row.action)}
                <Icon name={row.action.icon} size={13} />
                <span class="se-main">{row.action.label?.(actionCtx) ?? row.action.title}</span>
                {#if tab === 'all'}<Badge variant="outline" tone="accent" label="Action" />{/if}
                {#if hint}<kbd class="se-kbd">{hint}</kbd>{/if}
              {:else if row.kind === 'recent'}
                {@const rel = ide.relativePath(row.path)}
                <Icon name="file" size={13} />
                <span class="se-hit-body se-hit-inline" dir="ltr">
                  <span class="se-name mono">{ideBasename(row.path)}</span>
                  <span class="se-sub">{parentFolderOf(rel)}</span>
                </span>
              {:else if row.kind === 'line'}
                <Icon name="step" size={13} />
                <span class="se-hit-body" dir="ltr">
                  <span class="se-main">{row.line ? `Go to line ${row.line}${row.col ? `, column ${row.col}` : ''}` : 'Type a line number, or line:column'}</span>
                  <span class="se-sub">{focusedFilePath ? ide.relativePath(focusedFilePath) : ''}</span>
                </span>
              {:else}
                {@const segs = visibleRowHighlightSegments[idx] ?? []}
                <Icon name={row.item.kind === 'file' ? 'file' : row.item.kind === 'symbol' ? 'function' : 'search'} size={13} />
                <span class="se-hit-body" dir="ltr">
                  <span class="se-main mono">
                    {#each segs as seg, si (si)}
                      {#if seg.hit}<mark class="se-hl">{seg.text}</mark>{:else}{seg.text}{/if}
                    {/each}
                  </span>
                  <span class="se-sub">{ide.relativePath(row.item.path)}{row.item.line ? `:${row.item.line}` : ''}</span>
                </span>
                <Badge variant="outline" tone={row.item.kind === 'symbol' ? 'info' : 'neutral'} label={row.item.symbol_kind || row.item.kind} />
              {/if}
            </button>
          {/each}
          {#if !showAllRows && rows.length > ROW_CAP}
            <button type="button" class="btn small ghost" onclick={() => (showAllRows = true)}>
              Show all {rows.length} matches ({rows.length - ROW_CAP} more)
            </button>
          {/if}
          {#if ide.searchTruncated && tab !== 'actions'}
            <p class="se-truncated" data-testid="ide-search-truncated">There are more matches than shown. Narrow the query to see the rest.</p>
          {/if}
        </div>
      </LoadState>
    </div>
    {#if selectedHit && !replaceOpen}
      <LazyMount lazy={MatchPreviewLazy} what="match preview" quiet props={{ item: selectedHit, queryLength: query.length }} />
    {/if}
  </div>
</div>

<style>
  /* Percentages of the inset:0 backdrop (= the window), never vh: in the WKWebView vh
     is the SCREEN height (same rule as the ⌘K palette). */
  .qo-backdrop {
    position: fixed; inset: 0; z-index: var(--z-modal);
    display: flex; flex-direction: column; align-items: center;
    background: var(--scrim-soft);
  }
  .qo-backdrop::before { content: ''; flex: 0 0 12%; }
  .qo-panel {
    display: flex; flex-direction: column; gap: var(--sp-3); flex: 0 1 auto; min-block-size: 0;
    inline-size: 720px; max-inline-size: calc(100% - 48px); max-block-size: min(560px, 76%);
    padding: var(--sp-4); background: var(--surface); border: 1px solid var(--glass-border);
    border-radius: var(--radius-l); box-shadow: var(--glass-shadow);
  }
  /* Phone: a full-width sheet from the top, sized to the visible viewport (`--app-h`
     follows the on-screen keyboard), so the field and the first results stay above it.
     A short page (a phone on its side, ~380-430 px tall) gets the same sheet: the
     centred card with a 12% top gap left room for two results (review I4-10). */
  @media (max-width: 640px), (max-height: 520px) {
    .qo-backdrop::before { flex-basis: env(safe-area-inset-top, 0px); }
    .qo-panel {
      inline-size: 100%; max-inline-size: 100%; border-block-start: none;
      border-start-start-radius: 0; border-start-end-radius: 0;
      max-block-size: calc(var(--app-h, 100%) - env(safe-area-inset-top, 0px) - 8px);
    }
  }
  @media (max-height: 520px) {
    .qo-panel { gap: var(--sp-2); padding-block: var(--sp-2); }
  }
  .se-input-row, .se-replace-row, .se-filter-row { display: flex; align-items: center; gap: var(--sp-3); flex-wrap: wrap; }
  .se-opts { display: flex; align-items: center; gap: var(--sp-2); }
  .se-lead-icon { display: inline-flex; color: var(--text-dim); padding-inline-start: var(--sp-2); }
  .se-input {
    flex: 1; min-inline-size: 160px; block-size: 32px; padding-inline: 10px; font-size: var(--fs-s);
    background: var(--surface-2); color: var(--text); border: 1px solid var(--control-border); border-radius: var(--radius-s);
  }
  .se-mask-input {
    flex: 1; min-inline-size: 160px; block-size: 26px; padding-inline: var(--sp-4); font-size: var(--fs-xs);
    background: var(--surface-2); color: var(--text); border: 1px solid var(--control-border); border-radius: var(--radius-s);
  }
  .se-opt { font-family: var(--font-mono); padding-inline: var(--sp-4); }
  .se-opt[aria-pressed='true'] { background: var(--accent-soft); color: var(--accent-text); }
  .se-clear-btn { flex-shrink: 0; }
  .se-results { flex: 1 1 auto; min-block-size: 0; overflow-y: auto; border-block-start: 1px solid var(--border); padding-block-start: var(--sp-3); }
  .se-list { display: flex; flex-direction: column; gap: var(--sp-1); }
  .se-truncated { margin: 0; padding: var(--sp-2) 10px; font-size: var(--fs-xs); color: var(--text-dim); }
  .se-hint { margin: 0; padding: var(--sp-3) 10px; font-size: var(--fs-xs); color: var(--text-dim); }
  .se-section-head { padding: var(--sp-2) 10px; font-size: var(--fs-xs); font-weight: 600; color: var(--text-dim); }
  .se-group-head {
    display: flex; align-items: center; gap: var(--sp-2); padding: var(--sp-2) var(--sp-4);
    font-size: var(--fs-xs); font-weight: 600; color: var(--text-dim); background: var(--surface-2); border-radius: var(--radius-s);
  }
  .se-row {
    display: flex; align-items: center; gap: var(--sp-4); inline-size: 100%; padding: var(--sp-3) 10px;
    background: transparent; border: none; border-radius: var(--radius-s); color: var(--text); font-size: var(--fs-xs); text-align: start; cursor: pointer;
  }
  .se-row.selected, .se-row:hover { background: var(--surface-2); }
  .se-row.is-stale { opacity: 0.55; cursor: progress; }
  .se-stale-bar { padding: 2px 10px; font-size: var(--fs-xs); color: var(--text-dim); }
  .se-replace-err:empty { display: none; }
  .se-replace-err { margin: 0; font-size: var(--fs-xs); color: var(--danger); }
  .se-row.selected { outline: 1px solid var(--accent-line); outline-offset: -1px; }
  .se-hit-body { flex: 1; min-inline-size: 0; display: flex; flex-direction: column; gap: var(--sp-1); }
  .se-hit-inline { flex-direction: row; align-items: baseline; gap: var(--sp-3); }
  .se-name { flex-shrink: 0; max-inline-size: 70%; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .se-main { flex: 1; min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .se-hl { background: var(--warning-soft); color: var(--text); border-radius: var(--radius-s); padding-inline: 1px; }
  .se-sub { min-inline-size: 0; font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--text-dim); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .se-kbd { font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--text-dim); padding: var(--sp-1) var(--sp-3); border: 1px solid var(--border); border-radius: var(--radius-s); white-space: nowrap; }
</style>
