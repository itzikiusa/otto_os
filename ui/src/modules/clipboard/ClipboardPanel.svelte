<script lang="ts">
  import { getDateTimeFormat } from '../../lib/intlCache';
  // Clipboard history panel (`#/clipboard`, the shell's `otto-clipboard`
  // non-activating panel, summoned by its global shortcut — ⌘⌃⇧V default).
  // Keyboard-first, Raycast-style: type to filter, ↑↓ to move, Return pastes
  // into the app that was in front, ⌘K for Actions, Esc (or a click away)
  // closes. Everything comes from the desktop shell (lib/clipboardHistory) — this page
  // never signs in to the daemon, so nothing here reaches it.
  import { onMount, tick, untrack } from 'svelte';
  import { SvelteMap } from 'svelte/reactivity';
  import Icon, { type IconName } from '../../lib/components/Icon.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import ContextMenu from '../../lib/components/ContextMenu.svelte';
  import ConfirmDialog from '../../lib/components/ConfirmDialog.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { announceShown } from '../../lib/announce.svelte';
  import { onDesktopEvent, useGlassWindow, type DesktopEvent } from '../../lib/desktop';
  import { clip, pressKeysPlace, type ClipEntry, type ClipKind, type ClipStatus } from '../../lib/clipboardHistory';
  import { createClipBlobStore } from './clipBlobs';
  import {
    KIND_LABEL, RENDER_CAP, dayLabel, formatSize, groupByDay, moveSelection, pasteLabel, title,
  } from './clipboardList';

  const KIND_ICON: Record<ClipKind, IconName> = { text: 'text', link: 'link', file: 'file', image: 'image' };

  let status = $state.raw<ClipStatus | null>(null);
  let loadError = $state('');
  let query = $state('');
  let kind = $state<ClipKind | ''>('');
  let entries = $state.raw<ClipEntry[]>([]);
  /** Track the selected entry by stable ID so background copies prepending to
   *  the list never silently shift selection onto another entry. */
  let selectedId = $state<string | null>(null);
  /** Inline line in the bottom bar: the paste fallback, or a failed action. */
  let note = $state<'accessibility' | string>('');
  let previewText = $state('');
  let previewError = $state('');
  let previewLoading = $state(false);
  let previewSeq = 0;
  /** Blob URLs: `t:<id>` thumbnails, `f:<id>` full images, `i:<bundle>` app icons. */
  const urls = new SvelteMap<string, string>();
  const blobStore = createClipBlobStore(urls);
  let filterEl: HTMLInputElement | undefined = $state();
  let listEl: HTMLDivElement | undefined = $state();
  let actionsBtn: HTMLButtonElement | undefined = $state();

  /** Monotonic query generation vs. settled generation so Enter / double-click
   *  never paste or mutate a stale row from before the current search settled. */
  let queryGen = $state(0);
  let settledGen = $state(0);
  let settledOkGen = $state(0);
  const resultsSettled = $derived(!loadError && settledGen === queryGen && settledOkGen === queryGen);
  let searchTimer: ReturnType<typeof setTimeout> | null = null;
  let renderLimit = $state(RENDER_CAP);
  let panelHidden = false;
  let dirtyWhileHidden = false;

  const groups = $derived(groupByDay(entries, Date.now(), renderLimit));
  const flat = $derived(groups.flatMap((g) => g.items));
  const hasListbox = $derived(!loadError && !!status?.enabled && entries.length > 0);
  const selIdx = $derived.by(() => {
    if (flat.length === 0) return -1;
    if (selectedId) {
      const i = flat.findIndex((e) => e.id === selectedId);
      if (i >= 0) return i;
    }
    return 0;
  });
  const current = $derived(selIdx >= 0 ? flat[selIdx] : null);

  function pruneStaleBlobs(list: ClipEntry[]): void {
    const keep = new Set<string>();
    for (const e of list) {
      if (e.kind === 'image') {
        keep.add(`t:${e.id}`);
        keep.add(`f:${e.id}`);
      }
      if (e.source?.bundle_id) keep.add(`i:${e.source.bundle_id}`);
    }
    blobStore.pruneStale(keep);
  }

  let seq = 0;
  async function refresh(opts: { gen?: number; resetSelection?: boolean } = {}): Promise<void> {
    const mine = ++seq;
    const q = query;
    const k = kind;
    const targetGen = opts.gen ?? queryGen;
    try {
      const s = await clip.status();
      const list = s.enabled ? await clip.list(q, k || null) : [];
      if (mine !== seq) return;
      status = s;
      entries = list;
      pruneStaleBlobs(list);
      loadError = '';
      settledGen = targetGen;
      settledOkGen = targetGen;
      if (opts.resetSelection) renderLimit = RENDER_CAP;
      if (opts.resetSelection || !selectedId || !list.some((e) => e.id === selectedId)) {
        selectedId = list[0]?.id ?? null;
      }
    } catch (e) {
      if (mine === seq) {
        entries = [];
        selectedId = null;
        previewText = '';
        previewError = '';
        previewLoading = false;
        loadError = loadErrorText(e);
        settledGen = targetGen;
      }
    }
  }

  // Re-list as the filter or type changes: debounce typed queries (120 ms)
  // while keeping type-dropdown switches immediate, and bump queryGen untracked
  // so Enter never pastes a stale pre-filter entry and the effect never loops.
  let initializedFilter = false;
  let lastQuery = '';
  function syncFilter(q: string, _k: ClipKind | ''): (() => void) | void {
    void _k;
    const gen = untrack(() => ++queryGen);
    if (searchTimer) {
      clearTimeout(searchTimer);
      searchTimer = null;
    }
    const queryChanged = q !== lastQuery;
    lastQuery = q;
    if (!initializedFilter) {
      initializedFilter = true;
      untrack(() => void refresh({ gen, resetSelection: true }));
      return;
    }
    if (queryChanged && q.length > 0) {
      searchTimer = setTimeout(() => {
        searchTimer = null;
        void refresh({ gen, resetSelection: true });
      }, 120);
      return () => {
        if (searchTimer) {
          clearTimeout(searchTimer);
          searchTimer = null;
        }
      };
    }
    untrack(() => void refresh({ gen, resetSelection: true }));
  }

  $effect(() => syncFilter(query, kind));

  function forgetBlobs(): void {
    blobStore.clearAll();
  }

  function hidePanel(): void {
    panelHidden = true;
    blobStore.releaseFullPreviews();
    void clip.hide();
  }

  function observeThumb(node: HTMLElement, id: string | null) {
    let currentId = id;
    let observer: IntersectionObserver | null = null;
    const requestThumb = () => {
      if (!currentId) return;
      const targetId = currentId;
      void blobStore.load(`t:${targetId}`, () => clip.image(targetId, true)).catch(() => {});
    };
    const attach = () => {
      observer?.disconnect();
      observer = null;
      if (!currentId) return;
      if (typeof IntersectionObserver !== 'undefined' && listEl) {
        observer = new IntersectionObserver(
          (items) => {
            if (items.some((item) => item.isIntersecting)) {
              requestThumb();
              observer?.disconnect();
              observer = null;
            }
          },
          { root: listEl, rootMargin: '160px 0px' },
        );
        observer.observe(node);
      } else {
        requestThumb();
      }
    };
    attach();
    return {
      update(nextId: string | null) {
        if (nextId !== currentId) {
          currentId = nextId;
          attach();
        }
      },
      destroy() {
        observer?.disconnect();
        observer = null;
      },
    };
  }

  function loadPreview(e: ClipEntry): void {
    const my = ++previewSeq;
    previewError = '';
    if (e.source?.bundle_id) {
      const b = e.source.bundle_id;
      void blobStore.load(`i:${b}`, () => clip.icon(b)).catch(() => {});
    }
    if (e.kind === 'image') {
      const key = `f:${e.id}`;
      blobStore.setActiveFullKey(key);
      if (urls.has(key)) {
        previewLoading = false;
        return;
      }
      previewLoading = true;
      void blobStore
        .load(key, () => clip.image(e.id, false), { isFull: true, priority: true })
        .then(() => {
          if (my === previewSeq) {
            previewLoading = false;
            previewError = '';
          }
        })
        .catch((err) => {
          if (my === previewSeq) {
            previewLoading = false;
            previewError = loadErrorText(err);
          }
        });
      return;
    }
    blobStore.setActiveFullKey(null);
    previewText = e.text;
    previewLoading = true;
    void clip
      .text(e.id)
      .then((t) => {
        if (my === previewSeq && current?.id === e.id) {
          previewText = t;
          previewError = '';
          previewLoading = false;
        }
      })
      .catch((err) => {
        if (my === previewSeq && current?.id === e.id) {
          previewError = loadErrorText(err);
          previewLoading = false;
        }
      });
  }

  $effect(() => {
    const e = current;
    if (!e) {
      blobStore.setActiveFullKey(null);
      previewError = '';
      previewLoading = false;
      previewText = '';
      return;
    }
    loadPreview(e);
  });

  async function act(how: 'paste' | 'copy', expectedId?: string, expectedGen?: number): Promise<void> {
    if (!resultsSettled) return;
    if (expectedGen !== undefined && queryGen !== expectedGen) return;
    const e = current;
    if (!e) return;
    if (expectedId !== undefined && e.id !== expectedId) return;
    note = '';
    try {
      const pasted = await clip.paste(e.id, how === 'paste');
      if (how === 'copy') hidePanel();
      else if (!pasted) note = 'accessibility';
    } catch (err) {
      note = `Couldn’t ${how}: ${loadErrorText(err)}`;
    }
  }

  async function runEntryAction(entryId: string, expectedGen: number, what: () => Promise<unknown>): Promise<void> {
    if (!resultsSettled || queryGen !== expectedGen || current?.id !== entryId) return;
    await run(what);
  }

  async function run(what: () => Promise<unknown>): Promise<void> {
    try {
      await what();
      await refresh();
    } catch (err) {
      note = loadErrorText(err);
    }
  }

  let clearing = false, panelDestroyed = false;
  $effect(() => () => { panelDestroyed = true; });
  async function clearHistory(): Promise<void> {
    if ((typeof clearing === 'boolean' && clearing) || (typeof panelDestroyed === 'boolean' && panelDestroyed)) return;
    clearing = true;
    try {
      const ok = await confirmer.ask('Every entry, pinned ones too, is deleted from this Mac.', {
        title: 'Clear clipboard history?', confirmLabel: 'Clear history', danger: true,
      });
      if (!ok || (typeof panelDestroyed === 'boolean' && panelDestroyed)) return;
      forgetBlobs();
      await run(() => clip.clear());
    } finally { clearing = false; }
  }

  function openActions(): void {
    if (!actionsBtn) return;
    const e = current;
    const capturedGen = queryGen;
    const items: MenuItem[] = [
      ...(e
        ? [
            { label: pasteLabel(status?.target ?? null), icon: 'send', hint: '↵', disabled: !resultsSettled, action: () => void act('paste', e.id, capturedGen) },
            { label: 'Copy to Clipboard', icon: 'copy', disabled: !resultsSettled, action: () => void act('copy', e.id, capturedGen) },
            { label: e.pinned ? 'Unpin' : 'Pin', icon: 'pin', disabled: !resultsSettled, action: () => void runEntryAction(e.id, capturedGen, () => clip.pin(e.id, !e.pinned)) },
            { label: 'Delete Entry', icon: 'trash', disabled: !resultsSettled, action: () => void runEntryAction(e.id, capturedGen, () => clip.remove(e.id)) },
            { separator: true },
          ]
        : []),
      status?.paused
        ? { label: 'Resume Capture', icon: 'play', action: () => void run(() => clip.set({ paused: false })) }
        : { label: 'Pause Capture', icon: 'pause', action: () => void run(() => clip.set({ paused: true })) },
      { label: 'Clear History…', icon: 'trash', danger: true, action: () => void clearHistory() },
    ];
    ctxMenu.showAt(actionsBtn, items, { align: 'end' });
  }

  function onKey(e: KeyboardEvent): void {
    if (e.defaultPrevented || ctxMenu.open || confirmer.open) return;
    const t = e.target as HTMLElement | null;
    const inList = t === filterEl || t === document.body || !!t?.closest('.list');
    if (e.key === 'Escape') {
      e.preventDefault();
      hidePanel();
    } else if (e.key === 'k' && e.metaKey) {
      e.preventDefault();
      openActions();
    } else if (inList && (e.key === 'ArrowDown' || e.key === 'ArrowUp')) {
      e.preventDefault();
      if (flat.length === 0) return;
      if (e.key === 'ArrowDown' && selIdx >= flat.length - 1 && flat.length < entries.length) {
        renderLimit += RENDER_CAP;
        void tick().then(() => {
          const nextIdx = moveSelection(Math.max(0, selIdx), 1, flat.length);
          selectedId = flat[nextIdx]?.id ?? null;
          void tick().then(() => document.getElementById(`clip-${selectedId}`)?.scrollIntoView({ block: 'nearest' }));
        });
        return;
      }
      const nextIdx = moveSelection(Math.max(0, selIdx), e.key === 'ArrowDown' ? 1 : -1, flat.length);
      selectedId = flat[nextIdx]?.id ?? null;
      void tick().then(() => document.getElementById(`clip-${selectedId}`)?.scrollIntoView({ block: 'nearest' }));
    } else if (inList && e.key === 'Enter' && !e.isComposing) {
      e.preventDefault();
      if (resultsSettled && current) void act('paste');
    }
  }

  async function shown(): Promise<void> {
    panelHidden = false;
    dirtyWhileHidden = false;
    if (searchTimer) {
      clearTimeout(searchTimer);
      searchTimer = null;
    }
    query = '';
    lastQuery = '';
    kind = '';
    note = '';
    selectedId = null;
    renderLimit = RENDER_CAP;
    const gen = ++queryGen;
    await refresh({ gen, resetSelection: true });
    filterEl?.focus();
  }

  const CLIP_TIME_FMT = getDateTimeFormat([], { hour: '2-digit', minute: '2-digit' });
  function fullTime(ms: number): string {
    const d = Number.isFinite(ms) ? new Date(ms) : null;
    const time = d && !Number.isNaN(d.getTime()) ? CLIP_TIME_FMT.format(d) : '';
    return `${dayLabel(ms, Date.now())} at ${time}`;
  }

  onMount(() => {
    useGlassWindow();
    const offs: (() => void)[] = [];
    let disposed = false;
    const on = (name: DesktopEvent, cb: () => void) =>
      void onDesktopEvent(name, cb).then((off) => (disposed ? off() : offs.push(off)));
    on('otto://clipboard-shown', () => void shown());
    on('otto://clipboard-changed', () => {
      if (panelHidden || document.visibilityState === 'hidden') {
        dirtyWhileHidden = true;
        return;
      }
      void refresh();
    });
    const onVisibility = () => {
      if (document.visibilityState === 'hidden') {
        panelHidden = true;
        blobStore.releaseFullPreviews();
      } else {
        panelHidden = false;
        if (dirtyWhileHidden) {
          dirtyWhileHidden = false;
          void refresh();
        }
      }
    };
    document.addEventListener('visibilitychange', onVisibility);
    filterEl?.focus();
    return () => {
      disposed = true;
      document.removeEventListener('visibilitychange', onVisibility);
      if (searchTimer) {
        clearTimeout(searchTimer);
        searchTimer = null;
      }
      offs.forEach((off) => off());
      blobStore.dispose();
    };
  });
</script>

<svelte:window onkeydown={onKey} />

<div class="clip" role="dialog" aria-label="Clipboard history">
  <header class="top">
    <Icon name="search" size={14} />
    <input
      bind:this={filterEl}
      bind:value={query}
      class="filter"
      dir="auto"
      placeholder="Type to filter entries…"
      aria-label="Filter entries"
      role="combobox"
      aria-expanded={hasListbox}
      aria-controls={hasListbox ? 'clip-list' : undefined}
      aria-activedescendant={hasListbox && resultsSettled && current ? `clip-${current.id}` : undefined}
      disabled={!status?.enabled}
    />
    <select class="input kind" bind:value={kind} aria-label="Type" disabled={!status?.enabled}>
      <option value="">All Types</option>
      <option value="text">Text</option>
      <option value="image">Images</option>
      <option value="file">Files</option>
      <option value="link">Links</option>
    </select>
  </header>

  <span class="sr-only" aria-live="polite">
    {#if resultsSettled && status?.enabled && (query || kind)}
      {entries.length} {entries.length === 1 ? 'entry' : 'entries'}
    {/if}
  </span>

  {#if loadError}
    <EmptyState tone="error" icon="warning" title="Couldn’t load clipboard history" body={loadError} actionLabel="Retry" onaction={() => void refresh({ gen: queryGen, resetSelection: true })} />
  {:else if !status}
    <div class="pad"><Skeleton rows={6} height={28} label="clipboard history" /></div>
  {:else if !status.enabled}
    <EmptyState
      icon="copy"
      title="Turn on clipboard history?"
      body="Otto will keep what you copy (text, links, file paths and images) on this Mac only, and never copies marked as passwords."
      actionLabel="Turn on"
      onaction={() => void run(() => clip.set({ enabled: true }))}
    />
  {:else}
    {#if status.access !== 'allowed'}
      {@const why = `macOS ${status.access === 'ask' ? 'asks before' : 'stops'} Otto reading the clipboard, so new copies aren’t kept. Set Otto to Allow in Paste from Other Apps.`}
      <div class="banner" use:announceShown={{ text: why }}>
        <Icon name="warning" size={13} />
        <span>{why}</span>
        <button class="btn small" onclick={() => void clip.openSettings('paste')}>Open System Settings</button>
      </div>
    {:else if status.paused}
      <div class="banner" use:announceShown={{ text: 'Capture is paused.' }}>
        <Icon name="pause" size={13} />
        <span>Capture is paused. New copies aren’t kept.</span>
        <button class="btn small" onclick={() => void run(() => clip.set({ paused: false }))}>Resume</button>
      </div>
    {/if}
    {#if entries.length === 0}
      {#if query || kind}
        <EmptyState icon="search" title="No matching entries" body="Try another word or All Types." />
      {:else}
        <EmptyState icon="copy" title="Nothing copied yet" body="Copy something in any app and it shows up here." />
      {/if}
    {:else}
      <div class="main">
        <div class="list" id="clip-list" role="listbox" aria-label="Entries" bind:this={listEl}>
          {#each groups as g (g.label)}
            <!-- The shared list look (app.css "Side surfaces": section head, row,
                 selected tint); the filter field keeps focus and walks it
                 (aria-activedescendant), the quick-picker way. -->
            <div class="side-section" role="group" aria-label={g.label}>
              <div class="side-section-head" aria-hidden="true"><span class="ssh-title">{g.label}</span></div>
              {#each g.items as e (e.id)}
                {@const isSel = current?.id === e.id}
                {@const thumbUrl = e.kind === 'image' ? urls.get(`t:${e.id}`) : undefined}
                <div class="side-row" class:selected={isSel}>
                  <button
                    id="clip-{e.id}"
                    class="side-row-main clip-entry"
                    class:sel={isSel}
                    role="option"
                    aria-selected={isSel}
                    tabindex="-1"
                    use:observeThumb={e.kind === 'image' ? e.id : null}
                    onclick={() => (selectedId = e.id)}
                    ondblclick={() => { if (resultsSettled) void act('paste'); }}
                  >
                    {#if thumbUrl}
                      <img class="thumb" src={thumbUrl} alt="" />
                    {:else}
                      <span class="kind-icon"><Icon name={KIND_ICON[e.kind]} size={13} /></span>
                    {/if}
                    <span class="side-row-title row-title">{title(e)}</span>
                    {#if e.pinned}<Icon name="pin" size={12} />{/if}
                  </button>
                </div>
              {/each}
            </div>
          {/each}
          {#if flat.length < entries.length}
            <div class="more-row">
              <p class="more">Showing {flat.length} of {entries.length}.</p>
              <button class="btn small ghost" onclick={() => (renderLimit += RENDER_CAP)}>
                Show {Math.min(RENDER_CAP, entries.length - flat.length)} more
              </button>
            </div>
          {/if}
        </div>

        <section class="preview" aria-label="Preview">
          {#if current}
            {@const fullImgUrl = current.kind === 'image' ? urls.get(`f:${current.id}`) : undefined}
            {@const appIconUrl = current.source?.bundle_id ? urls.get(`i:${current.source.bundle_id}`) : undefined}
            <div class="content">
              {#if previewError}
                <LoadState what="the preview" variant="compact" error={previewError} empty onretry={() => current && loadPreview(current)} />
              {:else if current.kind === 'image'}
                {#if fullImgUrl}
                  <img src={fullImgUrl} alt="Copied image, {current.width} by {current.height} pixels" />
                {:else if previewLoading}
                  <Skeleton rows={4} height={24} label="image preview" />
                {/if}
              {:else}
                <pre dir="auto">{previewText}</pre>
              {/if}
            </div>
            <h2 class="info-title">Information</h2>
            <dl class="info">
              <dt>Source</dt>
              <dd>
                {#if appIconUrl}
                  <img class="app-icon" src={appIconUrl} alt="" />
                {/if}
                {current.source?.name ?? 'Unknown'}
              </dd>
              <dt>Type</dt><dd>{KIND_LABEL[current.kind]}</dd>
              {#if current.kind === 'image'}<dt>Dimensions</dt><dd>{current.width}×{current.height}</dd>{/if}
              <dt>Size</dt><dd>{formatSize(current.size)}</dd>
              <dt>Times copied</dt><dd>{current.count}</dd>
              <dt>Last copied</dt><dd>{fullTime(current.last_ms)}</dd>
            </dl>
          {/if}
        </section>
      </div>
    {/if}
  {/if}

  <footer class="bar">
    {#if note === 'accessibility'}
      {@const said = `Copied. To paste for you, Otto needs ${pressKeysPlace(status)}.`}
      <span class="note" use:announceShown={{ text: said }}>{said}</span>
      <button class="btn small" onclick={() => void clip.openSettings('accessibility')}>Open System Settings</button>
    {:else if note}
      <span class="note error" use:announceShown={{ text: note, assertive: true }}>{note}</span>
    {:else}
      <span class="brand"><Icon name="copy" size={13} /> Clipboard History</span>
    {/if}
    <span class="spacer"></span>
    <button class="btn small primary" disabled={!current || !resultsSettled} onclick={() => void act('paste')}>
      {pasteLabel(status?.target ?? null)} <kbd>↵</kbd>
    </button>
    <button class="btn small ghost" bind:this={actionsBtn} aria-haspopup="menu" disabled={!status?.enabled} onclick={openActions}>
      Actions <kbd>⌘K</kbd>
    </button>
  </footer>
</div>

<ContextMenu />
<ConfirmDialog />

<style>
  .clip {
    height: 100vh;
    display: flex;
    flex-direction: column;
    background: var(--bg);
    color: var(--text);
    font-size: var(--fs-m);
    border: 1px solid var(--border);
    border-radius: var(--radius-l);
    overflow: hidden;
  }
  .top {
    display: flex;
    align-items: center;
    gap: 8px;
    padding-block: 10px;
    padding-inline: 14px;
    border-block-end: 1px solid var(--separator);
    color: var(--text-dim);
  }
  .filter {
    flex: 1;
    min-width: 0;
    border: none;
    background: transparent;
    color: var(--text);
    font: inherit;
    font-size: var(--fs-l);
    outline: none;
  }
  .kind {
    width: auto;
  }
  .pad {
    padding: 14px;
  }
  .banner {
    display: flex;
    align-items: center;
    gap: 8px;
    padding-block: 8px;
    padding-inline: 14px;
    background: var(--warning-soft);
    font-size: var(--fs-s);
  }
  .banner span {
    flex: 1;
  }
  .main {
    flex: 1;
    min-height: 0;
    display: flex;
  }
  .list {
    width: 40%;
    overflow-y: auto;
    padding: 8px;
    border-inline-end: 1px solid var(--separator);
    background: var(--bg-sidebar);
  }
  .clip-entry {
    cursor: default;
  }
  .kind-icon {
    display: inline-flex;
    width: 20px;
    justify-content: center;
    color: var(--text-dim);
  }
  .thumb {
    width: 20px;
    height: 20px;
    object-fit: cover;
    border-radius: var(--radius-s);
  }
  .row-title {
    flex: 1;
  }
  .more-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    margin: 8px;
  }
  .more {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .sr-only {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
    white-space: nowrap;
  }
  .preview {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .content {
    flex: 1;
    min-height: 0;
    overflow: auto;
    padding: 14px;
  }
  .content img {
    max-width: 100%;
    max-height: 100%;
    object-fit: contain;
  }
  pre {
    margin: 0;
    font-family: var(--font-mono);
    font-size: var(--fs-s);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .info-title {
    margin: 0;
    padding-block: 8px 4px;
    padding-inline: 14px;
    border-block-start: 1px solid var(--separator);
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
  }
  .info {
    display: grid;
    grid-template-columns: auto 1fr;
    gap: 4px 16px;
    margin: 0;
    padding-block: 0 12px;
    padding-inline: 14px;
    font-size: var(--fs-s);
  }
  .info dt {
    color: var(--text-dim);
  }
  .info dd {
    margin: 0;
    display: flex;
    align-items: center;
    gap: 6px;
    justify-content: flex-end;
  }
  .app-icon {
    width: 16px;
    height: 16px;
  }
  .bar {
    margin-block-start: auto;
    display: flex;
    align-items: center;
    gap: 8px;
    padding-block: 8px;
    padding-inline: 14px;
    border-block-start: 1px solid var(--separator);
    background: var(--surface);
  }
  .brand,
  .note {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .note.error {
    color: var(--danger);
  }
  .spacer {
    flex: 1;
  }
  kbd {
    font-family: var(--font-ui);
    font-size: var(--fs-xs);
    opacity: 0.8;
  }
  .clip-entry:focus-visible,
  .filter:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
</style>
