<script lang="ts">
  import { announceShown } from '../../lib/announce.svelte';
  import { tick, untrack } from 'svelte';
  import { api, authedBlobUrl, isAbortError } from '../../lib/api/client';
  import type { FsRead, FsStat } from '../../lib/api/types';
  import { copyWithToast } from '../../lib/clipboard';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LazyCodeEditor from '../../lib/components/LazyCodeEditor.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Notice from '../../lib/components/Notice.svelte';
  import Tabs from '../../lib/components/Tabs.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { pagePollWhileVisible } from '../../lib/pagePoll.svelte';
  import { router } from '../../lib/router.svelte';
  import { codeWrap } from '../../lib/stores/codeWrap.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { fileReading, fileTabLabels } from './fileReading';
  import { fileMentionContext, type ComposerContext } from './runtime/composerContext';
  import { baseName, previewKindForPath, relToRoot } from './threadsHelpers';
  import { threads, type OpenFileTab } from './threadsStore.svelte';

  const FilePreview = lazyComponent(() => import('../../lib/components/FilePreview.svelte'));
  const FileTree = lazyComponent(() => import('../panels/FileTree.svelte')); // ui-guards: allow — shared Files hierarchy

  interface Props {
    rootPath: string;
    wsKey: string;
    visible: boolean;
    oncontext?: (item: ComposerContext, threadId: string) => boolean;
  }
  let { rootPath, wsKey, visible, oncontext }: Props = $props();

  let wrapEl = $state<HTMLDivElement>();
  let treeOpen = $state(false);
  let treeMounted = $state(false);
  let folder = $state.raw<{ path: string } | null>(null);
  /** `reader` is new when the reader is to be built again; content that changed
   *  on disk goes into the one on screen, which keeps its scroll and selection. */
  let fileRead = $state.raw<{ requested: string; tab: OpenFileTab; selection: object; data: FsRead; reader: object } | null>(null);
  /** The version of the image or PDF on screen; null until it is known. The
   *  preview fetches the bytes again when `revision` is another one. */
  let media = $state.raw<{ path: string; version: string; revision: string } | null>(null);
  /** The last fetch of those bytes (`ok`: some of them are on screen). */
  let bytes = { path: '', ok: false, failed: false };
  /** A newer version of the HTML page or PDF on screen, shown when asked for. */
  let newer = $state.raw<{ tab: OpenFileTab; version: string; data: FsRead | null } | null>(null);
  let fileError = $state<string | null>(null);
  let fileRetry = $state(0);

  const tabState = $derived(threads.fileState(wsKey));
  const activeTab = $derived(tabState.tabs.find((t) => t.path === tabState.activeFilePath) ?? null);
  const labels = $derived(fileTabLabels(tabState.tabs));
  const tabs = $derived(tabState.tabs.map((t, index) => ({
    id: t.path, label: labels[index], title: t.pinned ? t.path : `${t.path} (preview)`,
  })));
  const requested = $derived(activeTab ? resolveFilePath(activeTab.path) : '');
  const kind = $derived(previewKindForPath(requested));
  const binary = $derived(kind === 'image' || kind === 'pdf');
  const preview = $derived(binary || (kind !== 'code' && !(activeTab?.source ?? !!activeTab?.line)));
  /** Shown in a frame: new content would load it from the top, under the reader. */
  const framed = $derived(kind === 'pdf' || (kind === 'html' && preview));
  const treeShown = $derived(!activeTab || treeOpen);
  const browsing = $derived(threads.inspectorCompact && treeShown);

  // File links and folder links both open the Files surface. A direct link
  // spends the entire pane on the file, with no directory request on its path.
  $effect(() => {
    if (!visible) return;
    if (threads.browseRequest?.wsKey === wsKey) {
      folder = threads.browseRequest;
      treeOpen = true;
      threads.browseRequest = null;
    } else if (threads.fileReveal?.wsKey === wsKey) {
      treeOpen = false;
      threads.fileReveal = null;
      focusTab();
    }
  });
  $effect(() => { if (visible && treeShown) treeMounted = true; });

  function pickFile(path: string, pin = false): void {
    threads.openFileTab(wsKey, path, { pin });
    treeOpen = !threads.inspectorCompact;
    if (!treeOpen) focusTab();
  }

  function resolveFilePath(path: string): string {
    if (!path || path.startsWith('/') || !rootPath) return path;
    return `${rootPath.replace(/\/+$/, '')}/${path.replace(/^\.\//, '')}`;
  }

  // Bind the response to its request. The daemon returns a canonical path
  // (e.g. /private/tmp for /tmp), which can differ from the tab's path.
  const matchedRead = $derived(fileRead?.requested === requested && fileRead.tab === activeTab ? fileRead.data : null);
  $effect(() => {
    const path = requested;
    const tab = activeTab;
    void fileRetry;
    // openFileTab replaces the selection even when it keeps the tab. An
    // explicit re-open must see a regenerated report. Keep the last reader
    // visible until the fresh content arrives, preserving its scroll state.
    const selection = tabState;
    if (!tab || !path || binary) {
      fileRead = null;
      fileError = null;
      return;
    }
    if (!visible || (matchedRead && fileRead?.selection === selection)) return;
    const ctl = new AbortController();
    fileError = null;
    void api.get<FsRead>(`/fs/read?path=${encodeURIComponent(path)}`, ctl.signal)
      .then((data) => {
        if (ctl.signal.aborted) return;
        const same = matchedRead?.content === data.content && matchedRead?.truncated === data.truncated
          && matchedRead?.path === data.path && matchedRead?.language === data.language;
        const kept = matchedRead && (same || (preview && matchedRead.content === data.content)) ? fileRead!.reader : {};
        newer = null;
        fileRead = { requested: path, tab, selection, data: same ? { ...matchedRead!, version: data.version } : data, reader: kept };
      })
      .catch((e) => { if (!ctl.signal.aborted && !isAbortError(e)) fileError = loadErrorText(e); });
    return () => ctl.abort();
  });

  // An agent or an editor writes the file while it is open: ask for its version
  // now and then, and read it again when that moved.
  const FILE_POLL_MS = 4_000;
  const pageActive = usePageActive();
  $effect(() => {
    const path = requested;
    const tab = activeTab;
    if (!visible || !threads.inspectorVisible || !tab || !path) return;
    const poller = pagePollWhileVisible((signal) => untrack(() => follow(path, tab, signal)), { ms: FILE_POLL_MS, immediate: binary }, pageActive);
    return () => poller.stop();
  });

  const changed = $derived(framed && !!newer && newer.tab === activeTab
    && newer.version !== (binary ? media?.version : matchedRead?.version));
  function showChanged(): void {
    const next = newer;
    newer = null;
    if (!next || next.tab !== activeTab) return;
    if (next.data && fileRead) fileRead = { ...fileRead, data: next.data };
    else if (binary) media = { path: requested, version: next.version, revision: next.version };
    focusTab(); // the button is gone
  }

  let tries = 0; // of bytes that didn't come
  /** False = the new bytes still don't come: the poller waits longer. */
  async function follow(path: string, tab: OpenFileTab, signal: AbortSignal): Promise<void | false> {
    const stat = `/fs/stat?path=${encodeURIComponent(path)}`;
    if (binary) {
      const shown = media?.path === path ? media : null;
      let version = shown?.version ?? '';
      let answered = false, retry = false;
      try {
        version = (await api.get<FsStat>(stat, signal)).version ?? version;
        answered = true;
      } finally {
        if (signal.aborted) {
          // another file, or none
        } else if (!shown) {
          media = { path, version, revision: version }; // unknown (gone, busy, an older daemon): show what can be read
        } else if (shown.version !== version) {
          if (!framed) media = { path, version, revision: version };
          else if (shown.version) newer = { tab, version, data: null };
          else media = { ...shown, version };
        } else {
          if (answered) newer = null; // put back as it was
          retry = bytes.path === path && bytes.ok && bytes.failed;
          if (retry) media = { ...shown, revision: `${version}+${++tries % 10}` }; // the new bytes didn't come: once more
        }
      }
      return retry ? false : undefined;
    }
    if (!fileRead && !fileError) return; // the first read is on its way
    const { version } = await api.get<FsStat>(stat, signal);
    const known = framed && newer?.tab === tab ? newer.version : matchedRead?.version;
    if (!version || version === known || selecting()) return;
    const data = await api.get<FsRead>(`/fs/read?path=${encodeURIComponent(path)}`, signal);
    if (signal.aborted || requested !== path || activeTab !== tab) return;
    fileError = null;
    const same = matchedRead?.content === data.content && matchedRead.truncated === data.truncated;
    if (framed && matchedRead && !same) {
      newer = { tab, version: data.version ?? version, data };
      return;
    }
    newer = null;
    fileRead = { requested: path, tab, selection: tabState, data, reader: matchedRead ? fileRead!.reader : {} };
  }

  /** Text is selected in the preview: wait, new content would drop it. */
  function selecting(): boolean {
    if (!preview) return false;
    const s = document.getSelection();
    return !!s && !s.isCollapsed && !!s.anchorNode && !!wrapEl?.contains(s.anchorNode);
  }

  async function rawMediaSrc(path: string): Promise<string> {
    const resolved = resolveFilePath(path);
    // The version makes the browser cache tell one content from the next.
    const v = resolved === media?.path && media.version ? `&v=${encodeURIComponent(media.version)}` : '';
    const url = `/fs/raw?path=${encodeURIComponent(resolved)}${v}`;
    if (resolved !== media?.path) return authedBlobUrl(url);
    const ok = bytes.path === resolved && bytes.ok;
    try {
      const src = await authedBlobUrl(url);
      bytes = { path: resolved, ok: true, failed: false };
      return src;
    } catch (e) {
      bytes = { path: resolved, ok, failed: true };
      throw e;
    }
  }

  function focusTab(): void {
    void tick().then(() => {
      const target = wrapEl?.querySelector<HTMLElement>('[role=tab][aria-selected=true]') ??
        wrapEl?.querySelector<HTMLElement>('[role=treeitem][tabindex="0"], .ft-filter-input');
      target?.focus({ preventScroll: true });
    });
  }
  function closeTab(path: string): void {
    threads.closeFileTab(wsKey, path);
    focusTab();
  }
  function openInIde(path: string): void {
    const q = new URLSearchParams({ file: resolveFilePath(path) });
    if (rootPath) q.set('root', rootPath);
    router.go(`ide?${q}`);
  }
  function fileMenu(e: MouseEvent, path: string): void {
    const ownerId = threads.newDraftMode ? null : threads.focusedSessionId;
    const cwd = rootPath;
    const items: MenuItem[] = [];
    if (!tabState.tabs.find((t) => t.path === path)?.pinned) {
      items.push({ label: 'Pin preview', icon: 'star', action: () => threads.pinFileTab(wsKey, path) });
    }
    if (auth.can('agents', 'edit') && /\.(?:html?|zip)$/i.test(path)) {
      const file = resolveFilePath(path);
      const dir = file.slice(0, file.lastIndexOf('/'));
      const target = { kind: 'local' as const, root: cwd || dir };
      const buffer = file === requested && matchedRead && !matchedRead.truncated && /\.html?$/i.test(file) ? matchedRead.content : undefined;
      const save = () => import('../../lib/scratches/saveMockup');
      items.push({
        label: 'Save mockup to Scratches', icon: 'gallery',
        action: () => void save().then(m => m.saveMockup({ target, path: file, folder: false }, buffer)),
      });
      if (dir && /\.html?$/i.test(file)) items.push({
        label: 'Save folder as a mockup ZIP…', icon: 'archive',
        action: () => void save().then(m => m.saveMockup({ target, path: dir, folder: true })),
      });
    }
    items.push(
      { label: 'Insert @file into composer', icon: 'send', action: () => insertIntoComposer(path, ownerId, cwd) },
      { label: 'Copy relative path', icon: 'copy', action: () => void copyWithToast(relToRoot(path, rootPath), 'Copied file path') },
      { label: 'Copy full path', icon: 'copy', action: () => void copyWithToast(resolveFilePath(path), 'Copied file path') },
      { label: 'Open in IDE', icon: 'ide', action: () => openInIde(path) },
      { separator: true },
      { label: 'Close file', icon: 'x', action: () => closeTab(path) },
    );
    if (e.type === 'contextmenu') { e.preventDefault(); ctxMenu.show(e, items); }
    else ctxMenu.showAt(e.currentTarget as HTMLElement, items, { align: 'end' });
  }

  function insertIntoComposer(path: string, ownerId: string | null, cwd: string): void {
    const fid = threads.newDraftMode ? null : threads.focusedSessionId;
    if (!visible || fid !== ownerId || cwd !== rootPath) {
      toasts.info('The thread changed', 'Reopen the file in the intended thread.');
      return;
    }
    const rel = relToRoot(path, rootPath);
    const ref = `@${rel} `;
    if ((fid || threads.newDraftMode) && typeof document !== 'undefined') {
      const paneEl = document.querySelector(fid ? `[data-testid="thread-pane-${CSS.escape(fid)}"]` : '[data-testid="new-thread-stage"]');
      // Target the thread composer specifically — never a question/secret input
      // inside an open RuntimeAttentionDock above it.
      const ta = paneEl?.querySelector<HTMLTextAreaElement>(
        '[data-testid="runtime-composer"]:not([disabled]), [data-testid="new-thread-input"]:not([disabled]), .composer textarea:not([disabled])',
      );
      if (ta) {
        if (fid && ta.dataset.testid === 'runtime-composer' && oncontext && !oncontext(fileMentionContext({ path: resolveFilePath(path), label: rel }), fid)) return;
        const start = ta.selectionStart ?? ta.value.length;
        const end = ta.selectionEnd ?? ta.value.length;
        const prefix = start > 0 && !/\s$/.test(ta.value.slice(0, start)) ? ' ' : '';
        ta.value = `${ta.value.slice(0, start)}${prefix}${ref}${ta.value.slice(end)}`;
        const caret = start + prefix.length + ref.length;
        ta.selectionStart = caret;
        ta.selectionEnd = caret;
        ta.dispatchEvent(new Event('input', { bubbles: true }));
        if (threads.inspectorCompact) threads.setInspectorOpen(false);
        void tick().then(() => ta.focus({ preventScroll: true }));
        toasts.info('Inserted into composer', `@${rel}`);
        return;
      }
    }
    void copyWithToast(`@${rel}`, 'Copied @file reference');
  }
</script>

<div bind:this={wrapEl} class="tf-wrap" class:compact={threads.inspectorCompact} data-testid="inspector-files-tab">
  {#if treeMounted}
    <div class="tf-tree" hidden={!treeShown} class:split={!!activeTab && !threads.inspectorCompact}>
      {#key folder}
        <LazyMount lazy={FileTree} what="the folder" variant="panel" props={{
          root: folder?.path || rootPath, selectedPath: requested, navigation: true, onpick: pickFile,
        }} />
      {/key}
    </div>
  {/if}
  {#if activeTab}
    {@const path = activeTab.path}
    <div class="tf-strip">
      <button type="button" class="icon-btn" title={treeShown ? 'Hide file tree' : 'Browse files'} aria-label="Browse files"
        aria-pressed={treeShown} onclick={() => treeOpen = !treeOpen}><Icon name="folder" size={16} /></button>
      {#if browsing}
        <button type="button" class="btn small ghost tf-back" title={path} onclick={() => { treeOpen = false; focusTab(); }}>
          <span class="ellipsis">Return to <bdi>{baseName(path)}</bdi></span>
        </button>
      {:else}
        <Tabs {tabs} label="Open files" size="s" value={path}
          onchange={(next) => threads.setActiveFile(wsKey, next)} onclose={closeTab} onmenu={fileMenu} />
        {#if !binary && kind !== 'code'}
          <button type="button" class="btn small ghost tf-switch" onclick={() => { activeTab.source = preview; threads.save(); }}>{preview ? 'Source' : 'Preview'}</button>
          <div class="segmented tf-mode" role="group" aria-label="File view">
            <button type="button" aria-pressed={preview} class:active={preview}
              onclick={() => { activeTab.source = false; threads.save(); }}>Preview</button>
            <button type="button" aria-pressed={!preview} class:active={!preview}
              onclick={() => { activeTab.source = true; threads.save(); }}>Source</button>
          </div>
        {/if}
        {#if !preview}
          <button type="button" class="icon-btn" title="Wrap lines" aria-label="Wrap lines" aria-pressed={codeWrap.enabled}
            onclick={() => codeWrap.toggle()}><Icon name="wrap" size={16} /></button>
        {/if}
        <button type="button" class="btn small ghost" title="File actions" aria-label="File actions" aria-haspopup="menu"
          onclick={(e) => fileMenu(e, path)}>File <Icon name="chevronDown" size={12} /></button>
      {/if}
    </div>

    <!-- Preserve media playback and preview state. A hidden source reader
         only needs its tab and scroll offsets, not a live CodeMirror view. -->
    {#if visible || preview}
      {#key activeTab}
        {#key preview}{#key binary ? tabState : matchedRead && fileRead?.reader}
          <div class="tf-reader" hidden={browsing} use:fileReading={{ tab: activeTab, preview }}>
            {#if changed}
              <Notice title="This file changed" testid="file-changed" action={{ label: 'Reload', onclick: showChanged, testid: 'file-changed-reload' }} />
            {/if}
            <LoadState what="file contents" variant="panel" loading={binary ? media?.path !== requested : !matchedRead && !fileError}
              error={binary ? null : fileError} empty={false} onretry={() => fileRetry++}>
              {#if matchedRead?.truncated && !matchedRead.content}
                <EmptyState variant="panel" icon="file" title="No text preview" body="This file contains binary data." />
              {:else if binary || matchedRead}
                {#if matchedRead?.truncated}
                  <div class="tf-limit" use:announceShown={'Showing the beginning of this large file.'}>Showing the beginning of this large file.</div>
                {/if}
                {#if preview}
                  <LazyMount lazy={FilePreview} what="the preview" variant="panel" props={{
                    path: requested, text: matchedRead?.content ?? '', root: rootPath, mediaUrl: rawMediaSrc,
                    mediaRevision: binary ? (media?.revision ?? '') : '',
                    htmlControls: false, onOpenLink: (p: string) => threads.openFileTab(wsKey, p, { pin: true }),
                  }} />
                {:else if matchedRead}
                  {@const inProject = !!rootPath && matchedRead.path.startsWith(rootPath.replace(/\/+$/, '') + '/')}
                  <div class="tf-editor" dir="ltr">
                    <LazyCodeEditor path={matchedRead.path} content={matchedRead.content} root={rootPath}
                      language={matchedRead.language} gotoLine={activeTab.line ?? null} gotoCol={activeTab.col ?? null}
                      wrap={codeWrap.enabled} readOnly lsp={inProject}
                      onDefinitionJump={inProject ? (target) => {
                        if (target.path) threads.openFileTab(wsKey, target.path, { pin: true, line: target.line, col: target.column });
                      } : null} />
                  </div>
                {/if}
              {/if}
            </LoadState>
          </div>
        {/key}{/key}
      {/key}
    {/if}
  {/if}
</div>

<style>
  .tf-wrap, .tf-reader, .tf-editor {
    display: flex;
    flex: 1;
    flex-direction: column;
    min-block-size: 0;
    min-inline-size: 0;
    overflow: hidden;
  }
  /* Preserve the measured scroll range while CodeMirror swaps visible lines.
     Out of flow so it cannot inflate the next content measurement. */
  .tf-editor :global(.cm-scroller)::after {
    content: '';
    position: absolute;
    inset-block-start: 0;
    inline-size: 1px;
    block-size: var(--tf-source-height, 0px);
    pointer-events: none;
  }
  .tf-tree { flex: 1; min-block-size: 0; overflow: hidden; }
  .tf-tree.split { flex: 0 1 34%; border-block-end: 1px solid var(--separator); }
  .tf-reader[hidden] { display: none; }
  .compact .tf-strip { order: -1; }
  .tf-strip {
    container-type: inline-size;
    display: flex;
    align-items: center;
    gap: 2px;
    flex: none;
    padding-inline: 6px;
    min-block-size: 36px;
    box-shadow: inset 0 -1px var(--separator);
  }
  .tf-strip :global(.otabs) {
    flex: 1;
    min-inline-size: 0;
    border: none;
    align-self: stretch;
  }
  .tf-strip > button, .tf-mode { flex: none; }
  .tf-strip > .tf-switch { display: none; }
  @container (max-width: 410px) {
    .tf-mode { display: none; }
    .tf-strip > .tf-switch { display: inline-flex; padding-inline: 4px; }
  }
  .tf-strip > .tf-back { flex: 0 1 auto; min-inline-size: 0; }
  @media (pointer: coarse) {
    .tf-strip > button, .tf-mode > button { min-inline-size: var(--hit-min); min-block-size: var(--hit-min); }
  }
  .tf-strip > button[aria-pressed="true"] { color: var(--text); background: var(--sel-fill); box-shadow: var(--sel-edge); }
  .tf-limit { font-size: var(--fs-s); color: var(--text-dim); padding: 6px 10px; }
</style>
