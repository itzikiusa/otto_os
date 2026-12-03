<script lang="ts">
  import { tick } from 'svelte';
  import { isTouchFirst } from '../../lib/enterSends';
  import { api, authedBlobUrl, isAbortError } from '../../lib/api/client';
  import { copyWithToast } from '../../lib/clipboard';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import CodeEditor from '../../lib/components/CodeEditor.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { router } from '../../lib/router.svelte';
  import { nextTabIndex, onTabKey } from '../../lib/tabKeys';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import type { FsBrowse, FsEntry, FsRead } from '../../lib/api/types';
  import { baseName, compactPath, previewKindForPath, relToRoot } from './threadsHelpers';
  import { threads } from './threadsStore.svelte';

  // The shared file preview (Markdown, JSON tree, table, image) — the IDE's too.
  const FilePreviewLazy = lazyComponent(() => import('../../lib/components/FilePreview.svelte'));
  // A touch screen has no double-click: its empty state says "Tap".
  const touch = isTouchFirst();

  interface Props {
    rootPath: string;
    wsKey: string;
  }
  let { rootPath, wsKey }: Props = $props();

  let treeOpen = $state(true);
  let showHidden = $state(false);
  let fileFilter = $state('');
  let browseDir = $state('');
  let parentDir = $state<string | null>(null);
  let entries = $state<FsEntry[]>([]);
  let treeLoading = $state(false);
  let treeError = $state<string | null>(null);
  let treeRetry = $state(0);

  let fileRead = $state<FsRead | null>(null);
  let fileLoading = $state(false);
  let fileError = $state<string | null>(null);
  let fileRetry = $state(0);
  let viewMode = $state<'preview' | 'source'>('source');

  const homePath = $derived(ws.scratch?.root_path ?? null);
  const tabState = $derived(threads.fileState(wsKey));
  const activeTab = $derived(tabState.tabs.find((t) => t.path === tabState.activeFilePath) ?? null);
  const previewKind = $derived(activeTab ? previewKindForPath(activeTab.path) : 'code');
  const hasRichPreview = $derived(previewKind !== 'code');

  // Reset browsed folder when workspace/session root changes.
  let prevRoot = '';
  $effect(() => {
    const r = rootPath;
    if (r && r !== prevRoot) {
      prevRoot = r;
      browseDir = r;
    }
  });

  // A folder link clicked in a thread (lib/pathLinks → threads.browseRequest): list it.
  $effect(() => {
    const req = threads.browseRequest;
    if (!req) return;
    browseDir = req.path;
    treeOpen = true;
    threads.browseRequest = null;
  });

  // Load directory listing.
  $effect(() => {
    const dir = browseDir || rootPath;
    void treeRetry;
    if (!dir) {
      entries = [];
      return;
    }
    const ctl = new AbortController();
    treeLoading = true;
    treeError = null;
    void api
      .get<FsBrowse>(`/fs/browse?path=${encodeURIComponent(dir)}&files=true`, ctl.signal)
      .then((res) => {
        if (ctl.signal.aborted) return;
        browseDir = res.path;
        parentDir = res.parent;
        entries = res.entries;
      })
      .catch((e) => {
        if (ctl.signal.aborted || isAbortError(e)) return;
        treeError = loadErrorText(e);
      })
      .finally(() => {
        if (!ctl.signal.aborted) treeLoading = false;
      });
    return () => ctl.abort();
  });

  function resolveFilePath(p: string): string {
    const clean = p.trim();
    if (!clean || clean.startsWith('/')) return clean;
    const base = rootPath.trim().replace(/\/+$/, '');
    if (!base) return clean;
    return `${base}/${clean.replace(/^\.?\//, '')}`;
  }

  // Load active open file content.
  $effect(() => {
    const rawPath = activeTab?.path ?? null;
    void fileRetry;
    if (!rawPath) {
      fileRead = null;
      fileError = null;
      fileLoading = false;
      return;
    }
    const path = resolveFilePath(rawPath);
    const kind = previewKindForPath(path);
    viewMode = kind === 'code' ? 'source' : 'preview';
    if (kind === 'image') {
      fileRead = { path, content: '', language: 'image', truncated: false };
      fileError = null;
      fileLoading = false;
      return;
    }
    const ctl = new AbortController();
    fileRead = null;
    fileLoading = true;
    fileError = null;
    void api
      .get<FsRead>(`/fs/read?path=${encodeURIComponent(path)}`, ctl.signal)
      .then((res) => {
        if (!ctl.signal.aborted) fileRead = res;
      })
      .catch((e) => {
        if (ctl.signal.aborted || isAbortError(e)) return;
        fileRead = null;
        fileError = loadErrorText(e);
      })
      .finally(() => {
        if (!ctl.signal.aborted) fileLoading = false;
      });
    return () => ctl.abort();
  });

  const matchedRead = $derived(
    activeTab && fileRead && resolveFilePath(fileRead.path) === resolveFilePath(activeTab.path) ? fileRead : null,
  );
  const visibleEntries = $derived.by(() => {
    const q = fileFilter.trim().toLowerCase();
    return entries.filter((e) => (showHidden || !e.name.startsWith('.')) && (!q || e.name.toLowerCase().includes(q)));
  });

  const breadcrumbs = $derived.by(() => {
    const full = (browseDir || rootPath).replace(/\/+$/, '');
    if (!full) return [] as { label: string; path: string }[];
    const rootClean = rootPath.replace(/\/+$/, '');
    if (rootClean && (full === rootClean || full.startsWith(`${rootClean}/`))) {
      const rest = full.slice(rootClean.length).split('/').filter(Boolean);
      const crumbs = [{ label: baseName(rootClean) || rootClean, path: rootClean }];
      let acc = rootClean;
      for (const seg of rest) {
        acc = `${acc}/${seg}`;
        crumbs.push({ label: seg, path: acc });
      }
      return crumbs;
    }
    const parts = full.split('/').filter(Boolean);
    const tail = parts.slice(-3);
    const startIdx = parts.length - tail.length;
    return tail.map((seg, i) => ({
      label: seg,
      path: `/${parts.slice(0, startIdx + i + 1).join('/')}`,
    }));
  });

  // Fetch media bytes with Authorization header via authedBlobUrl (never ?token=
  // in image URLs). FilePreview owns and revokes the returned blob: URL.
  function rawMediaSrc(path: string): Promise<string> {
    const resolved = resolveFilePath(path);
    return authedBlobUrl(`/fs/raw?path=${encodeURIComponent(resolved)}`);
  }

  let wrapEl = $state<HTMLDivElement | null>(null);

  function closeTab(path: string): void {
    threads.closeFileTab(wsKey, path);
    void tick().then(() => {
      const target =
        wrapEl?.querySelector<HTMLElement>('.tf-tab-btn[aria-pressed="true"]') ??
        wrapEl?.querySelector<HTMLElement>('.tf-entry, .tf-exp-toggle');
      target?.focus({ preventScroll: true });
    });
  }

  function onFileTabKey(e: KeyboardEvent): void {
    if (e.defaultPrevented || e.metaKey || e.ctrlKey || e.altKey) return;
    const btn = e.currentTarget as HTMLButtonElement;
    const strip = btn.closest<HTMLElement>('.tf-tabstrip');
    if (!strip) return;
    const buttons = Array.from(strip.querySelectorAll<HTMLButtonElement>('.tf-tab-btn'));
    const idx = buttons.indexOf(btn);
    if (idx < 0) return;
    const next = nextTabIndex(e.key, idx, buttons.length, { rtl: getComputedStyle(strip).direction === 'rtl' });
    if (next < 0) return;
    e.preventDefault();
    buttons[next].focus();
    buttons[next].click();
  }

  function insertIntoComposer(path: string): void {
    const rel = relToRoot(path, rootPath);
    const ref = `@${rel} `;
    const fid = threads.focusedSessionId;
    if (fid && typeof document !== 'undefined') {
      const paneEl = document.querySelector(`[data-testid="thread-pane-${CSS.escape(fid)}"]`);
      // Target the thread composer specifically — never a question/secret input
      // inside an open RuntimeAttentionDock above it.
      const ta = paneEl?.querySelector<HTMLTextAreaElement>(
        '[data-testid="runtime-composer"]:not([disabled]), .composer textarea:not([disabled])',
      );
      if (ta) {
        const start = ta.selectionStart ?? ta.value.length;
        const end = ta.selectionEnd ?? ta.value.length;
        const prefix = start > 0 && !/\s$/.test(ta.value.slice(0, start)) ? ' ' : '';
        ta.value = `${ta.value.slice(0, start)}${prefix}${ref}${ta.value.slice(end)}`;
        const caret = start + prefix.length + ref.length;
        ta.selectionStart = caret;
        ta.selectionEnd = caret;
        ta.dispatchEvent(new Event('input', { bubbles: true }));
        ta.focus();
        toasts.info('Inserted into composer', `@${rel}`);
        return;
      }
    }
    void copyWithToast(`@${rel}`, 'Copied @file reference');
  }
</script>

<div bind:this={wrapEl} class="tf-wrap" data-testid="inspector-files-tab">
  <div class="tf-explorer" class:collapsed={!treeOpen}>
    <div class="tf-exp-bar">
      <button
        type="button"
        class="tf-exp-toggle"
        aria-expanded={treeOpen}
        onclick={() => (treeOpen = !treeOpen)}
      >
        <Icon name={treeOpen ? 'chevronDown' : 'chevronRight'} size={12} />
        <Icon name="folder" size={13} />
        <span class="mono ellipsis" dir="ltr" title={browseDir || rootPath}>
          {compactPath(browseDir || rootPath, homePath)}
        </span>
      </button>
      <div class="tf-exp-btns">
        {#if parentDir}
          <button
            type="button"
            class="icon-btn"
            aria-label="Up to parent directory"
            title="Parent folder"
            onclick={() => {
              if (parentDir) browseDir = parentDir;
            }}
          >
            <Icon name="arrowUp" size={12} />
          </button>
        {/if}
        {#if browseDir && rootPath && browseDir !== rootPath}
          <button
            type="button"
            class="icon-btn"
            aria-label="Reset to project root"
            title="Project root"
            onclick={() => (browseDir = rootPath)}
          >
            <Icon name="home" size={12} />
          </button>
        {/if}
        <button
          type="button"
          class="icon-btn"
          class:active={showHidden}
          aria-pressed={showHidden}
          aria-label={showHidden ? 'Hide dotfiles' : 'Show dotfiles'}
          title={showHidden ? 'Hide dotfiles' : 'Show dotfiles'}
          onclick={() => (showHidden = !showHidden)}
        >
          <Icon name={showHidden ? 'eye' : 'eyeOff'} size={12} />
        </button>
        <button
          type="button"
          class="icon-btn"
          aria-label="Refresh directory"
          title="Refresh files"
          onclick={() => treeRetry++}
        >
          <Icon name="refresh" size={12} />
        </button>
      </div>
    </div>

    {#if treeOpen}
      {#if breadcrumbs.length > 1}
        <nav class="tf-crumbs" aria-label="Folder breadcrumbs" dir="ltr">
          {#each breadcrumbs as c, i (c.path)}
            {#if i > 0}<span class="tf-crumb-sep" aria-hidden="true">/</span>{/if}
            <button
              type="button"
              class="tf-crumb"
              class:current={i === breadcrumbs.length - 1}
              aria-current={i === breadcrumbs.length - 1 ? 'location' : undefined}
              title={c.path}
              onclick={() => { fileFilter = ''; browseDir = c.path; }}
            >{c.label}</button>
          {/each}
        </nav>
      {/if}
      {#if entries.length > 10 || fileFilter}
        <div class="tf-filter-row">
          <Icon name="search" size={12} />
          <input
            type="search"
            class="tf-filter-input"
            dir="auto"
            aria-label="Filter files in folder"
            placeholder="Filter files…"
            bind:value={fileFilter}
          />
          {#if fileFilter}
            <button type="button" class="icon-btn" aria-label="Clear file filter" title="Clear filter" onclick={() => (fileFilter = '')}>
              <Icon name="x" size={12} />
            </button>
          {/if}
        </div>
      {/if}
      <div class="tf-tree-list">
        <LoadState
          what="project files"
          variant="compact"
          loading={treeLoading}
          error={treeError}
          empty={visibleEntries.length === 0}
          onretry={() => treeRetry++}
        >
          {#snippet emptyView()}
            <p class="tf-empty-note">Folder is empty.</p>
          {/snippet}
          {#each visibleEntries as entry (entry.path)}
            <button
              type="button"
              class="tf-entry"
              class:active={activeTab !== null && resolveFilePath(activeTab.path) === entry.path}
              dir="ltr"
              onclick={() => {
                if (entry.is_dir) browseDir = entry.path;
                else threads.openFileTab(wsKey, entry.path, { pin: false });
              }}
              ondblclick={() => {
                if (!entry.is_dir) threads.openFileTab(wsKey, entry.path, { pin: true });
              }}
            >
              <Icon name={entry.is_dir ? 'folder' : 'file'} size={13} />
              <span class="ellipsis">{entry.name}</span>
            </button>
          {/each}
        </LoadState>
      </div>
    {/if}
  </div>

  {#if tabState.tabs.length > 0}
    <div class="tf-tabstrip" role="toolbar" aria-label="Open files">
      {#each tabState.tabs as tab (tab.path)}
        {@const active = tab.path === tabState.activeFilePath}
        <div class="tf-tab" class:active class:preview={!tab.pinned}>
          <button
            type="button"
            aria-pressed={active}
            tabindex={active ? 0 : -1}
            class="tf-tab-btn"
            title={tab.path}
            onkeydown={onFileTabKey}
            onclick={() => threads.setActiveFile(wsKey, tab.path)}
            ondblclick={() => threads.pinFileTab(wsKey, tab.path)}
            oncontextmenu={(e) => {
              e.preventDefault();
              ctxMenu.show(e, [
                ...(!tab.pinned ? [{ label: 'Pin tab', icon: 'star' as const, action: () => threads.pinFileTab(wsKey, tab.path) }] : []),
                { label: 'Close tab', icon: 'x' as const, action: () => closeTab(tab.path) },
              ]);
            }}
          >
            <Icon name="file" size={12} />
            <span class="ellipsis" dir="ltr">{baseName(tab.path)}</span>
          </button>
          <button
            type="button"
            class="icon-btn tf-tab-close"
            aria-label="Close {baseName(tab.path)}"
            title="Close file tab"
            onclick={() => closeTab(tab.path)}
          >
            <Icon name="x" size={12} />
          </button>
        </div>
      {/each}
    </div>
  {/if}

  <div class="tf-viewer">
    {#if !activeTab}
      <EmptyState
        variant="panel"
        icon="file"
        title="Open a file to inspect"
        body={touch
          ? 'Tap a file above to preview it. Markdown, JSON, CSV, SVG and code render inline.'
          : 'Click any file above — single-click previews, double-click pins its tab. Markdown, JSON, CSV, SVG and code render inline.'}
      />
    {:else}
      <div class="tf-file-toolbar">
        {#if hasRichPreview}
          <div class="segmented" role="tablist" aria-label="File view mode">
            <button
              type="button"
              role="tab"
              class:active={viewMode === 'preview'}
              aria-selected={viewMode === 'preview'}
              tabindex={viewMode === 'preview' ? 0 : -1}
              onkeydown={onTabKey}
              onclick={() => (viewMode = 'preview')}
            >
              Preview
            </button>
            {#if previewKind !== 'image'}
              <button
                type="button"
                role="tab"
                class:active={viewMode === 'source'}
                aria-selected={viewMode === 'source'}
                tabindex={viewMode === 'source' ? 0 : -1}
                onkeydown={onTabKey}
                onclick={() => (viewMode = 'source')}
              >
                Source
              </button>
            {/if}
          </div>
        {:else}
          <span class="tf-path-hint mono ellipsis" dir="ltr" title={activeTab.path}>
            {relToRoot(activeTab.path, rootPath)}
          </span>
        {/if}

        <div class="tf-file-actions">
          {#if !activeTab.pinned}
            <button
              type="button"
              class="btn small ghost"
              title="Pin this preview tab so opening another file keeps it open"
              aria-label="Pin {baseName(activeTab.path)} tab"
              onclick={() => threads.pinFileTab(wsKey, activeTab.path)}
            >
              <Icon name="star" size={12} />
              Pin
            </button>
          {/if}
          <button
            type="button"
            class="btn small ghost"
            title="Open file in IDE"
            onclick={() => {
              const full = resolveFilePath(activeTab.path);
              const q = new URLSearchParams({ file: full });
              if (rootPath.trim()) q.set('root', rootPath.trim());
              router.go(`ide?${q.toString()}`);
            }}
          >
            <Icon name="ide" size={12} />
            Open in IDE
          </button>
          <button
            type="button"
            class="btn small ghost"
            title="Copy relative file path"
            onclick={() => void copyWithToast(relToRoot(activeTab.path, rootPath), 'Copied file path')}
          >
            <Icon name="copy" size={12} />
            Path
          </button>
          <button
            type="button"
            class="btn small"
            title="Insert @file reference into focused thread composer"
            onclick={() => insertIntoComposer(activeTab.path)}
          >
            <Icon name="send" size={12} />
            <span dir="ltr">@file</span>
          </button>
        </div>
      </div>

      <div class="tf-file-body">
        <LoadState
          what="file contents"
          variant="panel"
          loading={fileLoading || (!!activeTab && !matchedRead && !fileError)}
          error={fileError}
          empty={!matchedRead}
          onretry={() => fileRetry++}
        >
          {#if matchedRead}
            {#if viewMode === 'preview' && hasRichPreview}
              <LazyMount
                lazy={FilePreviewLazy}
                what="the preview"
                variant="panel"
                props={{
                  path: matchedRead.path,
                  text: matchedRead.content,
                  root: rootPath,
                  mediaUrl: rawMediaSrc,
                  onOpenLink: (p: string) => threads.openFileTab(wsKey, p, { pin: false }),
                }}
              />
            {:else}
              <div class="tf-editor-host">
                <CodeEditor
                  path={matchedRead.path}
                  content={matchedRead.content}
                  root={rootPath}
                  language={matchedRead.language}
                  gotoLine={activeTab.line ?? null}
                  readOnly
                />
              </div>
            {/if}
          {/if}
        </LoadState>
      </div>
    {/if}
  </div>
</div>

<style>
  .tf-wrap {
    display: flex;
    flex-direction: column;
    flex: 1;
    min-width: 0;
    min-height: 0;
  }
  .tf-explorer {
    display: flex;
    flex-direction: column;
    max-block-size: 220px;
    border-block-end: 1px solid var(--border);
    flex-shrink: 0;
  }
  .tf-explorer.collapsed {
    max-block-size: none;
  }
  .tf-exp-bar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
    padding: 6px 8px;
    background: var(--surface-2);
  }
  .tf-exp-toggle {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 6px;
    border: 0;
    padding: 2px 4px;
    background: transparent;
    color: var(--text);
    font: inherit;
    font-size: var(--fs-xs);
    font-weight: 500;
    text-align: start;
    cursor: pointer;
  }
  .tf-exp-btns {
    display: flex;
    align-items: center;
    gap: 2px;
    flex-shrink: 0;
  }
  .tf-exp-btns :global(.icon-btn.active) {
    color: var(--accent-text);
    background: var(--accent-soft);
  }
  .tf-crumbs {
    display: flex;
    align-items: center;
    flex-wrap: nowrap;
    gap: 2px;
    padding: 4px 8px;
    overflow-x: auto;
    scrollbar-width: none;
    border-block-start: 1px solid var(--border);
    background: var(--surface);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
  }
  .tf-crumb {
    border: 0;
    padding: 2px 4px;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text-dim);
    font: inherit;
    white-space: nowrap;
    cursor: pointer;
  }
  .tf-crumb:hover {
    background: var(--hover);
    color: var(--text);
  }
  .tf-crumb.current {
    color: var(--text);
    font-weight: 600;
  }
  .tf-crumb-sep {
    color: var(--text-dim);
  }
  .tf-filter-row {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 4px 8px;
    border-block-start: 1px solid var(--border);
    color: var(--text-dim);
  }
  .tf-filter-row:focus-within {
    color: var(--text);
    box-shadow: inset 0 -1px 0 0 var(--accent-text);
  }
  .tf-filter-input {
    flex: 1;
    min-width: 0;
    border: 0;
    padding: 0;
    background: transparent;
    color: var(--text);
    font: inherit;
    font-size: var(--fs-xs);
    outline: none;
  }
  .tf-filter-input:focus-visible {
    box-shadow: none;
  }
  .tf-tree-list {
    overflow-y: auto;
    padding: 4px 6px;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .tf-entry {
    display: flex;
    align-items: center;
    gap: 6px;
    width: 100%;
    padding: 4px 8px;
    border: 0;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text);
    font: inherit;
    font-size: var(--fs-xs);
    text-align: start;
    cursor: pointer;
  }
  .tf-entry:hover {
    background: var(--hover);
  }
  .tf-entry.active {
    background: var(--accent-soft);
    color: var(--text);
    font-weight: 500;
  }
  .tf-empty-note {
    margin: 0;
    padding: 8px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .tf-tabstrip {
    display: flex;
    align-items: center;
    gap: 2px;
    padding: 4px 6px;
    overflow-x: auto;
    border-block-end: 1px solid var(--border);
    background: var(--surface);
    flex-shrink: 0;
    scrollbar-width: none;
  }
  .tf-tabstrip::-webkit-scrollbar {
    display: none;
  }
  .tf-tab {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    padding-inline: 6px 2px;
    padding-block: 2px;
    border-radius: var(--radius-s);
    border: 1px solid transparent;
    background: transparent;
    flex-shrink: 0;
    max-width: 180px;
  }
  .tf-tab:hover {
    background: var(--hover);
  }
  .tf-tab.active {
    background: var(--surface-2);
    border-color: var(--border-strong);
  }
  .tf-tab.preview .tf-tab-btn {
    font-style: italic;
  }
  .tf-tab-btn {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    min-width: 0;
    border: 0;
    padding: 2px 4px;
    background: transparent;
    color: var(--text);
    font: inherit;
    font-size: var(--fs-xs);
    cursor: pointer;
  }
  .tf-tab-close {
    inline-size: 20px;
    block-size: 20px;
  }
  .tf-viewer {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .tf-file-toolbar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 6px 8px;
    border-block-end: 1px solid var(--border);
    background: var(--surface);
    flex-shrink: 0;
  }
  .tf-path-hint {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    min-width: 0;
  }
  .tf-file-actions {
    display: flex;
    align-items: center;
    gap: 4px;
    flex-shrink: 0;
  }
  .tf-file-body {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
    overflow: hidden;
  }
  .tf-editor-host {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
    overflow: auto;
  }
</style>
