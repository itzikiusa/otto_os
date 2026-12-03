<script lang="ts">
  // FileTree: lazy browsable file tree + read-only syntax-highlighted viewer
  // with a single merged 32px navigation bar, instant file filter, git status
  // badges, full file & folder context menus, and a resizable tree/viewer split.
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { onDestroy, tick, untrack } from 'svelte';
  import { toastError } from '../../lib/toastError';
  import { toasts } from '../../lib/toast.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { loadErrorText } from '../../lib/loadError';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { git } from '../../lib/stores/git.svelte';
  import { ui } from '../../lib/stores/ui.svelte';
  import { router } from '../../lib/router.svelte';
  import { openFile as openFileSignal } from '../../lib/stores/openfile.svelte';
  import { api } from '../../lib/api/client';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { startMouseDrag } from '../../lib/dragCursor';
  import { paneResizer, RESIZE_TITLE_VERTICAL } from '../../lib/paneResizer';
  import Icon from '../../lib/components/Icon.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LazyCodeEditor from '../../lib/components/LazyCodeEditor.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  const FolderPickerModal = lazyComponent(() => import('../../lib/components/FolderPicker.svelte'));
  import { emptyHistory, folderCrumbs, historyTarget, parentFolder, resolveJump, settleFolder } from '../../lib/components/folderNavigation';
  import { lsGet, lsSet } from '../../lib/storage';
  import { ListWindow } from '../../lib/listWindow.svelte';
  import { tabRowIn, treeKeyAction } from './treeKeys';
  import type { FsBrowse, FsEntry, FsRead } from '../../lib/api/types';

  interface Props {
    root?: string;
    onClose?: () => void;
    onAddSection?: () => void;
    primary?: boolean;
    navigation?: boolean;
    lister?: (path: string, signal?: AbortSignal) => Promise<FsBrowse>;
    reader?: (path: string, signal?: AbortSignal) => Promise<FsRead>;
  }
  const fsList = (p: string, signal?: AbortSignal) => api.get<FsBrowse>(`/fs/browse?path=${encodeURIComponent(p)}&files=true`, signal);
  const fsRead = (p: string, signal?: AbortSignal) => api.get<FsRead>(`/fs/read?path=${encodeURIComponent(p)}`, signal);
  let { root = undefined, onClose = undefined, onAddSection = undefined, primary = false, navigation = false, lister = fsList, reader = fsRead }: Props = $props();

  interface TreeNode {
    entry: FsEntry;
    depth: number;
    open: boolean;
    loaded: boolean;
    loading: boolean;
    children: TreeNode[];
  }

  const wsRoot = $derived(ws.activeSession?.cwd || ws.current?.root_path || '');
  let overriddenRoot = $state<string | undefined>(undefined);
  const effectiveRoot = $derived(overriddenRoot ?? root ?? wsRoot);

  let rootNodes: TreeNode[] = $state([]);
  let rootLoading = $state(false);
  let rootError = $state('');
  let loadedRoot = $state('');
  let rootGeneration = 0;
  let rootRequest: AbortController | undefined;
  let fileGeneration = 0;
  let fileRequest: AbortController | undefined;
  let wrapEl = $state<HTMLDivElement | null>(null);
  let treeListEl = $state<HTMLDivElement | null>(null);
  let lastViewerReq: { path: string; line?: number; col?: number; preview: boolean; revealParent: boolean } | null = null;

  // ── navigation & filter state ─────────────────────────────────────────────
  let listedPath = $state('');
  let listedParent = $state<string | null>(null);
  let history = $state(emptyHistory());
  let walkIndex: number | undefined;
  const backIndex = $derived(historyTarget(history, -1));
  const forwardIndex = $derived(historyTarget(history, 1));
  const HIDDEN_KEY = 'otto_files_show_hidden';
  let showHidden = $state(lsGet(HIDDEN_KEY) !== '0');
  function toggleHidden(): void {
    showHidden = !showHidden;
    lsSet(HIDDEN_KEY, showHidden ? '1' : '0');
  }
  let editingPath = $state(false);
  let pathDraft = $state('');
  let pathInput = $state<HTMLInputElement | null>(null);
  let crumbsEl = $state<HTMLElement | null>(null);
  let filterQuery = $state('');

  function navigate(path: string, index?: number): void {
    if (path === loadedRoot && !rootError) {
      if (index !== undefined) history = { ...history, index };
      return;
    }
    walkIndex = index;
    overriddenRoot = path;
    if (path === loadedRoot) void loadRoot(path);
  }
  function resetRoot(): void {
    walkIndex = undefined;
    overriddenRoot = undefined;
  }
  let followedRoot = untrack(() => root);
  $effect(() => {
    const r = root;
    untrack(() => {
      if (r === followedRoot) return;
      followedRoot = r;
      resetRoot();
      history = emptyHistory();
    });
  });
  function walk(index: number | null): void {
    if (index !== null) navigate(history.paths[index], index);
  }
  async function startPathEdit(): Promise<void> {
    pathDraft = listedPath || effectiveRoot;
    editingPath = true;
    await tick();
    pathInput?.focus();
    pathInput?.select();
  }
  function commitPath(): void {
    const target = resolveJump(pathDraft, listedPath || effectiveRoot);
    editingPath = false;
    if (target) navigate(target);
  }
  function onPathKey(e: KeyboardEvent): void {
    if (e.key === 'Enter') { e.preventDefault(); commitPath(); }
    else if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); editingPath = false; }
  }
  function onFilterKey(e: KeyboardEvent): void {
    if (e.key === 'Escape' && filterQuery) {
      e.preventDefault();
      e.stopPropagation();
      filterQuery = '';
    }
  }

  // ── viewer & splitter state ───────────────────────────────────────────────
  let viewerFile: FsRead | null = $state(null);
  let viewerName = $state('');
  let viewerLoading = $state(false);
  let viewerError = $state('');
  let viewerGotoLine: number | null = $state(null);
  let viewerGotoCol: number | null = $state(null);
  let treeSplitH = $state<number | null>(null);
  let splitting = $state(false);
  let showPicker = $state(false);

  function startSplitDrag(e: MouseEvent): void {
    const wrap = wrapEl;
    if (!wrap) return;
    splitting = true;
    const startY = e.clientY;
    const pane = wrap.querySelector<HTMLElement>('.tree-pane');
    const startH = treeSplitH ?? pane?.getBoundingClientRect().height ?? 180;
    const maxH = Math.max(100, wrap.getBoundingClientRect().height - 160);
    startMouseDrag(e, {
      cursor: 'row-resize',
      onMove: (ev) => {
        treeSplitH = Math.max(80, Math.min(maxH, Math.round(startH + (ev.clientY - startY))));
      },
      onEnd: () => { splitting = false; },
    });
  }

  $effect(() => {
    const r = effectiveRoot;
    if (r && r !== loadedRoot) {
      rootNodes = [];
      void loadRoot(r);
    } else if (!r) {
      rootGeneration++; rootRequest?.abort();
      loadedRoot = ''; rootNodes = []; rootLoading = false; rootError = '';
    }
  });

  let lastOpenN = 0;
  $effect(() => {
    if (!primary) return;
    const req = openFileSignal.request;
    if (!req || req.n <= lastOpenN) return;
    lastOpenN = req.n;
    if (req.dir) { closeViewer(); navigate(req.path); } else void openPath(req.path, req.line, req.col);
  });

  async function loadRoot(r: string): Promise<void> {
    const generation = ++rootGeneration;
    rootRequest?.abort();
    const controller = new AbortController();
    rootRequest = controller;
    loadedRoot = r;
    rootLoading = true;
    rootError = '';
    const index = walkIndex;
    walkIndex = undefined;
    try {
      const data = await lister(r, controller.signal);
      if (generation !== rootGeneration) return;
      rootNodes = data.entries.map((e) => makeNode(e, 0));
      listedPath = data.path;
      listedParent = data.parent;
      history = settleFolder(history, data.path, index);
      await tick();
      if (generation === rootGeneration && crumbsEl) crumbsEl.scrollLeft = crumbsEl.scrollWidth;
    } catch (e) {
      if (generation === rootGeneration) rootError = loadErrorText(e);
    } finally {
      if (generation === rootGeneration) rootLoading = false;
    }
  }

  function makeNode(entry: FsEntry, depth: number): TreeNode {
    return { entry, depth, open: false, loaded: false, loading: false, children: [] };
  }

  async function toggleDir(node: TreeNode): Promise<void> {
    if (!node.entry.is_dir) return;
    const generation = rootGeneration;
    if (!node.open) {
      node.open = true;
      if (!node.loaded) {
        node.loading = true;
        try {
          const data = await lister(node.entry.path);
          if (generation !== rootGeneration) return;
          node.children = data.entries.map((e) => makeNode(e, node.depth + 1));
          node.loaded = true;
        } catch (e) {
          if (generation !== rootGeneration) return;
          toastError(`Couldn’t open ${node.entry.name}`, e);
          node.open = false;
        } finally {
          node.loading = false;
        }
      }
    } else {
      node.open = false;
    }
    if (generation === rootGeneration) rootNodes = [...rootNodes];
  }

  function onTreeRowKey(e: KeyboardEvent, node: TreeNode): void {
    if (e.key === 'ContextMenu' || (e.key === 'F10' && e.shiftKey)) return rowMenu(e, node);
    const list = (e.currentTarget as HTMLElement).closest<HTMLElement>('.tree-list');
    const rows = visibleNodes.map((n) => ({ depth: n.depth, isDir: n.entry.is_dir, open: n.open }));
    const i = visibleNodes.findIndex((n) => n.entry.path === node.entry.path);
    const act = treeKeyAction(e.key, rows, i, !!list && getComputedStyle(list).direction === 'rtl');
    if (act.kind === 'none' || !list) return;
    e.preventDefault();
    if (act.kind === 'toggle') void toggleDir(node);
    else void focusRow(list, act.index);
  }
  async function focusRow(list: HTMLElement, i: number): Promise<void> {
    activeRow = visibleNodes[i]?.entry.path ?? activeRow;
    treeWin.reveal(i);
    await new Promise((r) => requestAnimationFrame(r));
    await tick();
    list.querySelectorAll<HTMLButtonElement>('button.tree-row')[i - treeRange.start]?.focus();
  }

  async function openFile(entry: FsEntry): Promise<void> {
    await readFile(entry.path, undefined, undefined, true, false);
  }
  const folderOf = (path: string): string => parentFolder(path) ?? '/';
  async function openPath(path: string, line?: number, col?: number): Promise<void> {
    await readFile(path, line, col, false, true);
  }

  async function readFile(path: string, line: number | undefined, col: number | undefined, preview: boolean, revealParent: boolean): Promise<void> {
    lastViewerReq = { path, line, col, preview, revealParent };
    const generation = ++fileGeneration;
    fileRequest?.abort();
    const controller = new AbortController();
    fileRequest = controller;
    if (revealParent) overriddenRoot = folderOf(path);
    viewerGotoLine = line ?? null;
    viewerGotoCol = col ?? null;
    viewerLoading = true;
    viewerName = path.split('/').at(-1) ?? path;
    viewerFile = null;
    viewerError = '';
    previewMode = preview;
    try {
      const data = await reader(path, controller.signal);
      if (generation !== fileGeneration) return;
      viewerFile = data;
      if (revealParent) overriddenRoot = folderOf(data.path);
    } catch (e) {
      if (generation !== fileGeneration) return;
      viewerError = `Couldn’t open ${path}: ${loadErrorText(e)}. If the terminal shortened the filename, use its full path.`;
    } finally {
      if (generation === fileGeneration) viewerLoading = false;
    }
  }

  function closeViewer(): void {
    const prevPath = viewerFile?.path ?? activeRow;
    fileGeneration++; fileRequest?.abort();
    viewerFile = null; viewerError = ''; viewerLoading = false;
    viewerName = ''; viewerGotoLine = null; viewerGotoCol = null;
    if (treeListEl) { const idx = visibleNodes.findIndex((n) => n.entry.path === prevPath); void focusRow(treeListEl, idx >= 0 ? idx : 0); }
  }

  onDestroy(() => {
    rootGeneration++; fileGeneration++;
    rootRequest?.abort(); fileRequest?.abort();
  });

  // ── Markdown / HTML preview (resolved from live CSS tokens, zero hex) ────
  let previewMode = $state(true);
  let mdMod = $state<typeof import('../../lib/md') | null>(null);
  const viewerExt = $derived((viewerName.split('.').pop() ?? '').toLowerCase());
  const canPreview = $derived(['md', 'markdown', 'mdx', 'html', 'htm'].includes(viewerExt));
  const isMarkdown = $derived(['md', 'markdown', 'mdx'].includes(viewerExt));
  $effect(() => { if (viewerFile && isMarkdown && !mdMod) void import('../../lib/md').then((m) => (mdMod = m)).catch(() => {}); });
  const renderMarkdown = (src: string): string => (mdMod ? mdMod.renderMarkdownGfm(src, { breaks: true }) : '');
  const PREVIEW_CSS = $derived.by(() => {
    void ui.resolvedScheme;
    void ui.theme;
    void ui.accent;
    const cs = typeof document !== 'undefined' ? getComputedStyle(document.documentElement) : null;
    const tok = (name: string, fb: string) => cs?.getPropertyValue(name).trim() || fb;
    const text = tok('--text', 'currentColor');
    const dim = tok('--text-dim', 'currentColor');
    const link = tok('--accent-text', 'currentColor');
    const line = tok('--border', 'currentColor');
    const fill = tok('--surface-2', 'transparent');
    return `
    :root { color-scheme: ${ui.resolvedScheme}; }
    body { font: 14px/1.6 -apple-system, system-ui, sans-serif; margin: 16px; color: ${text}; background: transparent; }
    h1,h2,h3 { line-height: 1.25; } h1,h2 { border-bottom: 1px solid ${line}; padding-bottom: .2em; }
    a { color: ${link}; } code { background: ${fill}; padding: .15em .35em; border-radius: 4px; font-family: ui-monospace, monospace; }
    pre { background: ${fill}; padding: 12px; border-radius: 6px; overflow: auto; } pre code { background: none; padding: 0; }
    table { border-collapse: collapse; } th,td { border: 1px solid ${line}; padding: 4px 8px; }
    blockquote { border-inline-start: 3px solid ${line}; margin: 0; padding-inline-start: 12px; color: ${dim}; }
    img { max-width: 100%; }
  `;
  });
  const previewSrcdoc = $derived.by(() => {
    if (!viewerFile || !canPreview || (isMarkdown && !mdMod)) return '';
    const inner = isMarkdown ? renderMarkdown(viewerFile.content) : viewerFile.content;
    return `<!doctype html><html><head><meta charset="utf-8"><style>${PREVIEW_CSS}</style></head><body>${inner}</body></html>`;
  });

  // ── Git status map per full file path ─────────────────────────────────────
  type GitMark = { code: string; tone: 'warn' | 'ok' | 'bad' | 'info'; title: string };
  const gitStatusMap = $derived.by(() => {
    const out = new Map<string, GitMark>();
    const repoPath = git.primary?.path?.replace(/\/+$/, '');
    const changes = git.primaryStatus?.changes;
    if (!repoPath || !changes?.length) return out;
    for (const c of changes) {
      const full = `${repoPath}/${c.path.replace(/^\/+/, '')}`;
      if (c.kind === 'untracked') out.set(full, { code: '?', tone: 'ok', title: 'Untracked' });
      else if (c.kind === 'added') out.set(full, { code: 'A', tone: 'ok', title: 'Added' });
      else if (c.kind === 'deleted') out.set(full, { code: 'D', tone: 'bad', title: 'Deleted' });
      else if (c.kind === 'renamed') out.set(full, { code: 'R', tone: 'info', title: 'Renamed' });
      else out.set(full, { code: 'M', tone: 'warn', title: 'Modified' });
    }
    return out;
  });

  // ── Tree flattening & filtering ───────────────────────────────────────────
  function flatten(nodes: TreeNode[], hidden: boolean): TreeNode[] {
    const out: TreeNode[] = [];
    for (const n of nodes) {
      if (!hidden && n.entry.name.startsWith('.')) continue;
      out.push(n);
      if (n.open && n.children.length > 0) out.push(...flatten(n.children, hidden));
    }
    return out;
  }

  const allFlat = $derived(flatten(rootNodes, showHidden || !navigation));
  const visibleNodes = $derived.by(() => {
    const q = filterQuery.trim().toLowerCase();
    if (!q) return allFlat;
    return allFlat.filter((n) => n.entry.name.toLowerCase().includes(q));
  });

  function treePositions(nodes: TreeNode[]): Map<string, { pos: number; size: number }> {
    const out = new Map<string, { pos: number; size: number }>();
    const groups: string[][] = [];
    const close = (depth: number): void => {
      while (groups.length > depth) {
        const g = groups.pop() ?? [];
        g.forEach((path, i) => out.set(path, { pos: i + 1, size: g.length }));
      }
    };
    for (const n of nodes) {
      close(n.depth + 1);
      (groups[n.depth] ??= []).push(n.entry.path);
    }
    close(0);
    return out;
  }
  const positions = $derived(treePositions(visibleNodes));
  let activeRow = $state<string | null>(null);

  function relPathOf(fullPath: string): string {
    const base = (listedPath || effectiveRoot).replace(/\/+$/, '');
    if (base && fullPath.startsWith(`${base}/`)) return fullPath.slice(base.length + 1);
    return fullPath;
  }

  function openInIde(fullPath: string, isDir: boolean): void {
    const base = (listedPath || effectiveRoot).replace(/\/+$/, '');
    const q = isDir
      ? new URLSearchParams({ root: fullPath })
      : new URLSearchParams({ root: base || folderOf(fullPath), file: relPathOf(fullPath) });
    router.go(`ide?${q.toString()}`);
  }

  async function sendAtPath(fullPath: string): Promise<void> {
    const sid = ws.activeSessionId;
    if (!sid || ws.activeSession?.kind !== 'agent') return;
    const rel = relPathOf(fullPath);
    try {
      await api.post(`/sessions/${sid}/input`, { text: `@${rel} `, submit: false });
      toasts.info('Sent to agent', `@${rel}`);
    } catch (e) {
      toastError('Couldn’t send path to agent', e);
    }
  }

  async function copyStr(val: string, label: string): Promise<void> {
    await copyWithToast(val, label);
  }

  function rowMenu(e: MouseEvent | KeyboardEvent, node: TreeNode): void {
    e.preventDefault();
    const full = node.entry.path;
    const rel = relPathOf(full);
    const items: MenuItem[] = [];
    if (node.entry.is_dir) {
      if (navigation) items.push({ label: 'Open as root', icon: 'arrow', action: () => navigate(full) });
    } else {
      items.push({ label: 'Open preview', icon: 'file', action: () => void openFile(node.entry) });
    }
    items.push({ label: 'Open in IDE', icon: 'ide', action: () => openInIde(full, node.entry.is_dir) });
    if (ws.activeSession?.kind === 'agent' && ws.activeSessionId) {
      items.push({ label: 'Send @path to agent', icon: 'send', action: () => void sendAtPath(full) });
    }
    items.push(
      { separator: true },
      { label: 'Copy relative path', icon: 'copy', action: () => void copyStr(rel, 'relative path') },
      { label: 'Copy full path', icon: 'copy', action: () => void copyStr(full, 'full path') },
      { separator: true },
      { label: 'Refresh', icon: 'refresh', action: () => effectiveRoot && void loadRoot(effectiveRoot) },
    );
    ctxMenu.show(e, items);
  }

  function headerMenu(e: MouseEvent): void {
    const items: MenuItem[] = [];
    if (navigation && effectiveRoot) {
      items.push({ label: 'Type a path…', icon: 'edit', action: () => void startPathEdit() });
    }
    items.push({ label: 'Choose folder…', icon: 'folder', action: () => (showPicker = true) });
    if (navigation && overriddenRoot !== undefined && (root ?? wsRoot) && overriddenRoot !== (root ?? wsRoot)) {
      items.push({ label: `Back to ${basename(root ?? wsRoot)}`, icon: 'home', action: resetRoot });
    }
    if (onAddSection) {
      items.push({ separator: true }, { label: 'Add file section', icon: 'plus', action: onAddSection });
    }
    ctxMenu.showAt(e.currentTarget as HTMLElement, items, { align: 'end' });
  }

  const treeWin = new ListWindow('.tree-item');
  const treeRange = $derived(treeWin.range(visibleNodes.length));
  const tabRow = $derived(tabRowIn(visibleNodes.map((n) => n.entry.path), activeRow, treeRange.start, treeRange.end));
  $effect(() => treeWin.findRows(() => null, () => visibleNodes, (n) => n.entry.name));
  const hiddenCount = $derived(navigation && !showHidden ? rootNodes.filter((n) => n.entry.name.startsWith('.')).length : 0);

  function basename(p: string): string {
    return p.split('/').filter(Boolean).pop() ?? p;
  }
  function onPickFolder(path: string): void {
    closeViewer();
    overriddenRoot = path;
    showPicker = false;
  }
</script>

{#if showPicker}
  <LazyMount lazy={FolderPickerModal} what="the folder picker" quiet onerror={() => (showPicker = false)}
    props={{ title: 'Choose folder', start: effectiveRoot, onpick: onPickFolder, onclose: () => (showPicker = false) }} />
{/if}

<div class="ft-wrap" class:splitting bind:this={wrapEl}>
  <!-- Single merged 32px header + folder navigation bar -->
  <div class="ft-bar">
    {#if navigation && effectiveRoot}
      <button type="button" class="icon-btn ft-btn" title="Back" aria-label="Back" disabled={backIndex === null || rootLoading} onclick={() => walk(backIndex)}>
        <Icon name="chevronLeft" size={12} />
      </button>
      <button type="button" class="icon-btn ft-btn" title="Forward" aria-label="Forward" disabled={forwardIndex === null || rootLoading} onclick={() => walk(forwardIndex)}>
        <Icon name="chevronRight" size={12} />
      </button>
      <button type="button" class="icon-btn ft-btn" title="Up one folder" aria-label="Up one folder" disabled={!listedParent || rootLoading} onclick={() => listedParent && navigate(listedParent)}>
        <Icon name="arrowUp" size={12} />
      </button>
      {#if editingPath}
        <input
          bind:this={pathInput}
          bind:value={pathDraft}
          class="input ft-path-input mono"
          dir="ltr"
          aria-label="Go to folder (absolute, ~ or relative path)"
          placeholder="/path, ~/path or sub/folder"
          spellcheck="false"
          autocomplete="off"
          onkeydown={onPathKey}
          onblur={() => (editingPath = false)}
        />
      {:else}
        <nav class="ft-crumbs mono" dir="ltr" aria-label="Folder path" bind:this={crumbsEl}>
          {#each folderCrumbs(listedPath || effectiveRoot) as part, i (part.path)}
            {#if i > 1}<span class="ft-crumb-sep" aria-hidden="true">/</span>{/if}
            <button
              type="button"
              class="ft-crumb"
              title={part.path}
              aria-current={part.path === (listedPath || effectiveRoot) ? 'location' : undefined}
              onclick={() => navigate(part.path)}
              ondblclick={() => void startPathEdit()}
            >{part.label}</button>
          {/each}
        </nav>
      {/if}
    {:else}
      <span class="ft-root-path dim" title={effectiveRoot}>
        <Icon name="folder" size={12} />
        <span class="ft-root-text">{basename(effectiveRoot) || 'Files'}</span>
      </span>
    {/if}
    {#if effectiveRoot}
      <button type="button" class="icon-btn ft-btn" title="Refresh folder" aria-label="Refresh folder" disabled={rootLoading} onclick={() => void loadRoot(effectiveRoot)}>
        <Icon name="refresh" size={12} />
      </button>
    {/if}
    {#if navigation && effectiveRoot}
      <button
        type="button"
        class="icon-btn ft-btn"
        class:on={showHidden}
        title={showHidden ? 'Hide hidden files' : 'Show hidden files'}
        aria-label="Show hidden files"
        aria-pressed={showHidden}
        onclick={toggleHidden}
      >
        <Icon name={showHidden ? 'eye' : 'eyeOff'} size={12} />
      </button>
    {/if}
    <button type="button" class="icon-btn ft-btn" title="Folder actions" aria-label="Folder actions" aria-haspopup="menu" onclick={headerMenu}>
      <Icon name="more" size={12} />
    </button>
    {#if onClose}
      <button type="button" class="icon-btn ft-close-btn" title="Close section" aria-label="Close section" onclick={onClose}>
        <Icon name="x" size={12} />
      </button>
    {/if}
  </div>

  {#if effectiveRoot && rootNodes.length > 0}
    <div class="ft-filter-bar">
      <div class="ft-filter">
        <Icon name="search" size={12} />
        <input
          dir="ltr"
          class="ft-filter-input"
          placeholder="Filter files…"
          aria-label="Filter files"
          bind:value={filterQuery}
          onkeydown={onFilterKey}
          spellcheck="false"
        />
        {#if filterQuery}
          <span class="ft-match-cnt">{visibleNodes.length}/{allFlat.length}</span>
          <button type="button" class="icon-btn ft-clear" title="Clear filter" aria-label="Clear filter" onclick={() => (filterQuery = '')}>
            <Icon name="x" size={12} />
          </button>
        {/if}
      </div>
    </div>
  {/if}

  {#if !effectiveRoot}
    <EmptyState
      icon="folder"
      title="No folder to browse"
      body="Choose a folder to browse, or open a file from a terminal link."
      actionLabel="Choose folder"
      actionIcon="folder"
      onaction={() => (showPicker = true)}
    />
  {:else if (rootLoading || rootError) && rootNodes.length === 0}
    {@const r = effectiveRoot}
    <div class="load-pad">
      <LoadState what="the files in {basename(r)}" loading={rootLoading} error={rootError || null} empty onretry={() => void loadRoot(r)} />
    </div>
  {:else}
    {#if rootError}
      {@const r = effectiveRoot}
      <LoadState what="the files in {basename(r)}" error={rootError} empty={false} onretry={() => void loadRoot(r)} />
    {/if}
    <div class="tree-pane" class:has-viewer={!!viewerFile || viewerLoading || !!viewerError} style:height={(viewerFile || viewerLoading || viewerError) && treeSplitH ? `${treeSplitH}px` : undefined}>
      <div class="tree-list" role="tree" aria-label="Files in {basename(effectiveRoot)}" bind:this={treeListEl} {@attach treeWin.attach}>
        {#if treeRange.top > 0}<div style="height:{treeRange.top}px" aria-hidden="true"></div>{/if}
        {#each visibleNodes.slice(treeRange.start, treeRange.end) as node (node.entry.path)}
          {@const place = positions.get(node.entry.path)}
          {@const selected = viewerFile?.path === node.entry.path}
          {@const gMark = !node.entry.is_dir ? gitStatusMap.get(node.entry.path) : undefined}
          <div class="tree-item side-row" class:selected style:--side-depth={node.depth} role="none">
          <button
            type="button"
            class="tree-row side-row-main"
            role="treeitem"
            aria-level={node.depth + 1}
            aria-setsize={place?.size}
            aria-posinset={place?.pos}
            aria-selected={selected}
            tabindex={node.entry.path === tabRow ? 0 : -1}
            onfocus={() => (activeRow = node.entry.path)}
            oncontextmenu={(e) => rowMenu(e, node)}
            class:is-dir={node.entry.is_dir}
            class:is-open={node.open}
            class:is-file={!node.entry.is_dir}
            aria-expanded={node.entry.is_dir ? node.open : undefined}
            onclick={() => node.entry.is_dir ? toggleDir(node) : openFile(node.entry)}
            ondblclick={() => navigation && node.entry.is_dir && navigate(node.entry.path)}
            onkeydown={(e) => onTreeRowKey(e, node)}
            title={node.entry.path}
          >
            {#if node.entry.is_dir}
              <span class="chevron">
                <Icon name={node.open ? 'chevronDown' : 'chevronRight'} size={12} />
              </span>
              {#if node.loading}
                <span class="spinner" style="--spinner-size: 12px" aria-hidden="true"></span>
              {:else}
                <Icon name="folder" size={12} />
              {/if}
            {:else}
              <span class="file-spacer"></span>
              <Icon name="file" size={12} />
            {/if}
            <span class="row-name side-row-title">{node.entry.name}</span>
            {#if gMark}
              <span class="ft-git tone-{gMark.tone}" title={gMark.title}>{gMark.code}</span>
            {/if}
            {#if node.entry.is_git_repo}
              <span class="git-badge dim"><Icon name="branch" size={12} /></span>
            {/if}
          </button>
          {#if navigation && node.entry.is_dir}
            <button type="button" class="icon-btn enter-btn" tabindex="-1" title="Open folder {node.entry.name}" aria-label="Open folder {node.entry.name}" onclick={() => navigate(node.entry.path)}>
              <Icon name="arrow" size={12} />
            </button>
          {/if}
          </div>
        {/each}
        {#if treeRange.bottom > 0}<div style="height:{treeRange.bottom}px" aria-hidden="true"></div>{/if}
        {#if visibleNodes.length === 0}
          <div class="empty-dir dim">
            {#if filterQuery}
              No files match “{filterQuery}”. <button type="button" class="btn small ghost" onclick={() => (filterQuery = '')}>Clear</button>
            {:else if hiddenCount > 0}
              Only hidden items here. <button type="button" class="btn small ghost" onclick={toggleHidden}>Show hidden</button>
            {:else}
              Empty folder
            {/if}
          </div>
        {/if}
      </div>
    </div>
  {/if}

  {#if viewerFile || viewerLoading || viewerError}
    <div
      class="ft-split"
      role="separator"
      aria-label="Resize file tree and preview"
      title={RESIZE_TITLE_VERTICAL}
      use:paneResizer={{ value: treeSplitH ?? 180, min: 80, max: 600, orientation: 'horizontal', onChange: (h) => (treeSplitH = h), onReset: () => (treeSplitH = null), onDragStart: startSplitDrag }}
    ></div>
    <div class="viewer-pane">
      <div class="viewer-header">
        <span class="viewer-name" title={viewerFile?.path ?? viewerName}>
          <Icon name="file" size={12} />
          <span class="viewer-name-text">{viewerName}</span>
        </span>
        {#if viewerFile?.truncated}
          <span class="truncated-mark dim" title="File truncated at ~400 KB">truncated</span>
        {/if}
        {#if canPreview}
          <div class="preview-toggle">
            <button type="button" class="pv" class:active={!previewMode} aria-pressed={!previewMode} onclick={() => (previewMode = false)}>Source</button>
            <button type="button" class="pv" class:active={previewMode} aria-pressed={previewMode} onclick={() => (previewMode = true)}>Preview</button>
          </div>
        {/if}
        {#if viewerFile}
          <button type="button" class="icon-btn ft-vact" title="Open in IDE" aria-label="Open in IDE" onclick={() => viewerFile && openInIde(viewerFile.path, false)}>
            <Icon name="ide" size={12} />
          </button>
          <button type="button" class="icon-btn ft-vact" title="Copy path" aria-label="Copy path" onclick={() => viewerFile && void copyStr(viewerFile.path, 'path')}>
            <Icon name="link" size={12} />
          </button>
          <button type="button" class="icon-btn ft-vact" title={viewerFile.truncated ? 'Copy preview' : 'Copy contents'} aria-label={viewerFile.truncated ? 'Copy preview' : 'Copy contents'} onclick={() => viewerFile && void copyStr(viewerFile.content, viewerFile.truncated ? 'preview' : 'contents')}>
            <Icon name="copy" size={12} />
          </button>
        {/if}
        <button type="button" class="close-btn icon-btn" onclick={closeViewer} title="Close viewer" aria-label="Close viewer">
          <Icon name="x" size={12} />
        </button>
      </div>
      {#if viewerLoading}
        <div class="loading"><Skeleton rows={8} height={14} label={viewerName} /></div>
      {:else if viewerError}
        <div class="load-pad"><LoadState what={viewerName || 'this file'} variant="compact" error={viewerError} onretry={() => lastViewerReq && void readFile(lastViewerReq.path, lastViewerReq.line, lastViewerReq.col, lastViewerReq.preview, lastViewerReq.revealParent)} /></div>
      {:else if viewerFile}
        {#if canPreview && previewMode}
          <iframe class="preview-frame" title="Preview" sandbox="" srcdoc={previewSrcdoc}></iframe>
        {:else}
          <div class="code-scroll">
            <LazyCodeEditor
              path={viewerFile.path}
              content={viewerFile.content}
              root={effectiveRoot}
              lsp
              gotoLine={viewerGotoLine}
              gotoCol={viewerGotoCol}
              readOnly
            />
          </div>
        {/if}
      {/if}
    </div>
  {/if}
</div>

<style>
  .ft-wrap { display: flex; flex-direction: column; height: 100%; overflow: hidden; }
  .ft-wrap.splitting { user-select: none; }
  .ft-bar {
    display: flex;
    align-items: center;
    gap: 2px;
    block-size: 32px;
    padding-inline: 4px;
    border-block-end: 1px solid var(--separator);
    background: var(--surface);
    flex-shrink: 0;
    min-inline-size: 0;
  }
  .ft-root-path {
    display: flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-s);
    font-weight: 600;
    font-family: var(--font-mono);
    flex: 1;
    min-inline-size: 0;
    overflow: hidden;
    padding-inline-start: 4px;
  }
  .ft-root-text { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .ft-btn { flex-shrink: 0; inline-size: 24px; block-size: 24px; }
  .ft-btn.on { color: var(--accent-text); }
  .ft-close-btn { flex-shrink: 0; inline-size: 24px; block-size: 24px; }
  .ft-close-btn:hover { color: var(--danger); }
  .ft-crumbs {
    flex: 1;
    min-inline-size: 0;
    display: flex;
    align-items: center;
    gap: 2px;
    overflow-x: auto;
    white-space: nowrap;
    scrollbar-width: none;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .ft-crumbs::-webkit-scrollbar { display: none; }
  .ft-crumb {
    flex-shrink: 0;
    font: inherit;
    color: inherit;
    border: none;
    border-radius: var(--radius-s);
    background: transparent;
    padding-block: 2px;
    padding-inline: 4px;
    cursor: pointer;
  }
  .ft-crumb:hover { background: var(--hover); color: var(--text); }
  .ft-crumb[aria-current] { color: var(--text); font-weight: 600; }
  .ft-crumb-sep { flex-shrink: 0; }
  .ft-path-input { flex: 1; min-inline-size: 0; block-size: 24px; font-size: var(--fs-xs); }
  /* Instant filter strip */
  .ft-filter-bar { padding-block: 4px; padding-inline: 8px; border-block-end: 1px solid var(--separator); flex-shrink: 0; }
  .ft-filter {
    display: flex;
    align-items: center;
    gap: 6px;
    block-size: 26px;
    padding-inline: 8px 4px;
    border-radius: var(--radius-m);
    background: var(--field-fill);
    color: var(--text-dim);
  }
  .ft-filter:focus-within { box-shadow: 0 0 0 2px var(--accent-soft-strong); color: var(--text); }
  .ft-filter-input {
    flex: 1;
    min-inline-size: 0;
    border: none;
    background: transparent;
    color: var(--text);
    font: inherit;
    font-size: var(--fs-xs);
    outline: none;
  }
  .ft-match-cnt { flex-shrink: 0; font-size: var(--fs-xs); font-variant-numeric: tabular-nums; color: var(--text-dim); }
  .ft-clear { inline-size: 20px; block-size: 20px; flex-shrink: 0; }
  /* Tree */
  .tree-pane { flex: 1 1 0; overflow-y: auto; min-height: 60px; }
  .tree-pane.has-viewer { flex: 0 0 auto; max-height: 65%; }
  .tree-list { padding-block: 2px; padding-inline: 8px; }
  .enter-btn { flex-shrink: 0; inline-size: 20px; block-size: 20px; margin-inline-end: 4px; opacity: 0; }
  .tree-item:hover .enter-btn, .tree-item:focus-within .enter-btn { opacity: 1; }
  @media (hover: none) { .enter-btn { opacity: 0.6; } }
  .tree-row { gap: 4px; white-space: nowrap; overflow: hidden; }
  .chevron { display: flex; align-items: center; justify-content: center; inline-size: 14px; flex-shrink: 0; color: var(--text-dim); }
  .file-spacer { inline-size: 14px; flex-shrink: 0; }
  .row-name { flex: 1; }
  .ft-git { flex-shrink: 0; font-family: var(--font-mono); font-size: var(--fs-xs); font-weight: 600; padding-inline: 4px; }
  .ft-git.tone-warn { color: var(--warning); }
  .ft-git.tone-ok { color: var(--success); }
  .ft-git.tone-bad { color: var(--danger); }
  .ft-git.tone-info { color: var(--info); }
  .git-badge { flex-shrink: 0; display: flex; align-items: center; }
  .empty-dir { padding-block: 8px; padding-inline: 12px; font-size: var(--fs-xs); }
  /* Horizontal splitter */
  .ft-split {
    flex-shrink: 0;
    block-size: 6px;
    cursor: row-resize;
    border-block-start: 1px solid var(--separator);
    background: transparent;
    transition: background var(--dur-fast) ease-out;
    transition-delay: 100ms;
  }
  .ft-split:hover,
  .ft-wrap.splitting .ft-split { background: var(--accent-line); }
  .ft-wrap.splitting .ft-split { transition-delay: 0ms; }
  .ft-split:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  /* Viewer */
  .viewer-pane { flex: 1 1 0; display: flex; flex-direction: column; overflow: hidden; min-height: 80px; }
  .viewer-header {
    display: flex;
    align-items: center;
    gap: 4px;
    padding-block: 4px;
    padding-inline: 8px;
    border-block-end: 1px solid var(--separator);
    background: var(--surface);
    flex-shrink: 0;
    min-inline-size: 0;
  }
  .viewer-name {
    display: flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-xs);
    font-family: var(--font-mono);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    flex: 1;
    min-inline-size: 0;
    color: var(--text);
  }
  .viewer-name-text { min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; }
  .truncated-mark {
    font-size: var(--fs-xs);
    padding-block: 2px;
    padding-inline: 4px;
    border-radius: var(--radius-s);
    background: var(--accent-soft);
    color: var(--accent-text);
    flex-shrink: 0;
  }
  .ft-vact, .close-btn { flex-shrink: 0; inline-size: 22px; block-size: 22px; }
  .code-scroll { flex: 1; overflow: hidden; min-height: 0; }
  .preview-toggle { display: inline-flex; gap: 2px; margin-inline-start: auto; }
  .pv {
    block-size: 20px;
    padding-block: 0;
    padding-inline: 8px;
    border: none;
    background: transparent;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    cursor: pointer;
    border-radius: var(--radius-s);
  }
  .pv.active { background: var(--accent-soft); color: var(--accent-text); }
  .preview-frame { flex: 1; min-height: 0; inline-size: 100%; border: none; background: var(--bg); }
  .loading { padding: 12px; font-size: var(--fs-s); }
  .load-pad { padding: 12px; }
</style>
