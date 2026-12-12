<script module lang="ts">
  // Each tab's panel is its own chunk, loaded on demand or warmed on tab hover
  // (perf G1). One promise per panel shared across instances.
  import type { Component } from 'svelte';
  import { toastError } from '../lib/toastError';
  import LoadState from '../lib/components/LoadState.svelte';
  import { SvelteMap } from 'svelte/reactivity';
  import { ui as uiStore, RIGHT_MIN } from '../lib/stores/ui.svelte';
  import { paneResizer, pxWide, RESIZE_TITLE } from '../lib/paneResizer';
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  type PanelComponent = Component<any>;
  export type PanelKey = 'git' | 'files' | 'activity' | 'outputs' | 'canvas' | 'info' | 'browserV1' | 'browserV2' | 'api';
  export const PANEL_LOADERS: Record<PanelKey, () => Promise<{ default: PanelComponent }>> = {
    git: () => import('../modules/git/GitPanel.svelte'),
    files: () => import('../modules/panels/FilesPanel.svelte'),
    activity: () => import('../modules/panels/ActivityPanel.svelte'),
    outputs: () => import('../modules/panels/OutputsPanel.svelte'),
    canvas: () => import('../modules/panels/CanvasPanel.svelte'),
    info: () => import('../modules/panels/InfoPanel.svelte'),
    browserV1: () => import('../modules/panels/BrowserPanel.svelte'),
    browserV2: () => import('../modules/panels/BrowserPanelV2.svelte'),
    api: () => import('../modules/api/ApiPanel.svelte'),
  };
  const panels = new SvelteMap<PanelKey, PanelComponent>();
  const failedPanels = new SvelteMap<PanelKey, string>();
  const failedNotesDrafts = new Map<string, { text: string; error: string; token: string | null; rev: number }>();
  const lastSavedNotesRev = new Map<string, number>();
  let notesSaveSeq = 0;
  const notesKey = (wsId: string, token: string | null) => `${token ?? ''}\0${wsId}`;
  const inflight = new Map<PanelKey, Promise<void>>();
  function loadPanel(key: PanelKey): Promise<void> {
    let p = inflight.get(key);
    if (!p) {
      failedPanels.delete(key);
      p = PANEL_LOADERS[key]().then(
        (m) => void panels.set(key, m.default),
        (e: unknown) => {
          inflight.delete(key);
          failedPanels.set(key, loadErrorText(e));
          reloadForStaleChunk();
        },
      );
      inflight.set(key, p);
    }
    return p;
  }
  function panelKeyOf(tab: string | null, browserVersion: string): PanelKey | null {
    if (!tab || tab === 'notes') return null;
    if (tab === 'browser') return browserVersion === 'v1' ? 'browserV1' : 'browserV2';
    return tab in PANEL_LOADERS ? (tab as PanelKey) : null;
  }
  {
    const k = uiStore.rightOpenNow ? panelKeyOf(uiStore.rightTabNow, uiStore.browserPanelVersion) : null;
    if (k) void loadPanel(k);
  }
  /** Files carries its own unified navigation header; only Git uses the shell folder bar. */
  const FOLDER_TABS = new Set(['git']);
  const SNAP_COLLAPSE_PX = 160;
</script>

<script lang="ts">
  // On-demand Side panel (⌘J), Threads-style tabbed inspector drawer:
  // zero edge chrome while closed; when opened, renders a single tabbed
  // header (open tabs + "+" picker + "⋯" actions + "✕" close), resizable width
  // with one saved width and snap-to-collapse, and lazy-loaded tab bodies.
  import Icon from '../lib/components/Icon.svelte';
  import Tabs from '../lib/components/Tabs.svelte';
  import Skeleton from '../lib/components/Skeleton.svelte';
  import LazyMount from '../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../lib/lazy-component.svelte';
  import { ui } from '../lib/stores/ui.svelte';
  import { FULL_PAGE_ROUTES, SIDE_PANEL } from '../lib/rightTabs';
  import { rightPanel, LS_PICKS, type RailTab } from '../lib/stores/rightPanel.svelte';
  import HeaderChrome from '../lib/components/side/HeaderChrome.svelte';
  import { sidePanelChrome } from '../lib/stores/sidePanelChrome.svelte';
  import { sidePanelBadges } from './sidePanelBadges.svelte';
  import { getToken } from '../lib/api/client';
  import { startMouseDrag } from '../lib/dragCursor';

  const FolderBarLazy = lazyComponent(() => import('./RightPanelFolderBar.svelte'));
  import { router } from '../lib/router.svelte';
  import { ws } from '../lib/stores/workspace.svelte';
  import { git } from '../lib/stores/git.svelte';
  import { browser } from '../lib/stores/browser.svelte';
  import { ctxMenu } from '../lib/contextmenu.svelte';
  import { loadErrorText } from '../lib/loadError';
  import { onDestroy, tick, untrack } from 'svelte';
  import { reloadForStaleChunk } from '../lib/staleChunk';

  interface Props {
    forceOpen?: boolean;
    maxWidth: number;
  }
  let { forceOpen = false, maxWidth }: Props = $props();

  const tabs = $derived(rightPanel.tabs);
  const openTabs = $derived(rightPanel.openTabs);
  const shown = $derived(rightPanel.shown);
  const shownTab = $derived(tabs.find((t) => t.id === shown) ?? null);
  const pageTab = $derived(rightPanel.pageTabs.find((t) => t.id === shown) ?? null);
  const open = $derived((ui.rightOpenNow || forceOpen) && shown !== null);

  // One toggle at the outer edge. Keep the original until the lazy pane is ready.
  $effect.pre(() => {
    if (!open || forceOpen) return;
    const transfer = document.activeElement?.matches('[data-testid="open-side-panel"], [data-testid="statusbar-side-panel"]');
    sidePanelChrome.docked = true;
    if (transfer) void tick().then(() => asideEl?.querySelector<HTMLButtonElement>('[data-testid="open-side-panel"]')?.focus({ preventScroll: true }));
    return () => { sidePanelChrome.docked = false; };
  });

  // Ensure any tab opened programmatically (⌘K, file link, StatusBar) joins openTabs.
  $effect(() => {
    if (open && shown) {
      const id = shown;
      untrack(() => rightPanel.ensureOpenTab(id));
    }
  });

  // A single width for the whole panel. The conversation must not
  // reflow each time a different tool takes focus.
  let resizing = $state(false);
  let snapCollapse = $state(false);
  const panelWidth = $derived(Math.min(maxWidth, Math.max(RIGHT_MIN, ui.rightWidth)));

  function startResize(e: MouseEvent): void {
    resizing = true;
    snapCollapse = false;
    const startX = e.clientX;
    const startW = panelWidth;
    const preferred = ui.rightWidth;
    let rawW = startW;
    const rtl = typeof document !== 'undefined' && getComputedStyle(document.documentElement).direction === 'rtl';
    startMouseDrag(e, {
      onMove: (ev) => {
        rawW = startW + (rtl ? ev.clientX - startX : startX - ev.clientX);
        snapCollapse = rawW < SNAP_COLLAPSE_PX;
        const clamped = Math.min(maxWidth, Math.max(RIGHT_MIN, Math.round(rawW)));
        ui.setRightWidth(clamped, false);
      },
      onEnd: () => {
        resizing = false;
        const shouldCollapse = snapCollapse;
        snapCollapse = false;
        if (shouldCollapse) {
          ui.setRightWidth(preferred);
          collapse();
        } else {
          ui.setRightWidth(ui.rightWidth);
        }
      },
    });
  }

  function onWidthStep(w: number): void {
    const clamped = Math.min(maxWidth, Math.max(RIGHT_MIN, Math.round(w)));
    ui.setRightWidth(clamped);
  }

  function resetCurrentWidth(): void {
    ui.setRightWidth(440);
  }

  function selectTab(id: string): void {
    rightPanel.ensureOpenTab(id);
    ui.setRight(true, id as typeof ui.rightTab);
    rightPanel.pageTabs.find((t) => t.id === id)?.onshow?.(true);
  }

  let addBtnEl = $state<HTMLButtonElement | null>(null);

  function closeTab(id: string): void {
    const page = rightPanel.pageTabs.find((t) => t.id === id);
    const next = rightPanel.closeOpenTab(id);
    page?.onshow?.(false);
    if (next) {
      ui.setRight(true, next as typeof ui.rightTab);
      rightPanel.pageTabs.find((t) => t.id === next)?.onshow?.(true);
      void tick().then(() => {
        const btn = asideEl?.querySelector<HTMLButtonElement>('[role="tab"][aria-selected="true"]');
        (btn ?? addBtnEl)?.focus({ preventScroll: true });
      });
    } else {
      ui.setRight(false, ui.rightTabNow);
    }
  }

  function collapse(): void {
    const page = rightPanel.pageTabs.find((t) => t.id === shown);
    ui.toggleRight();
    page?.onshow?.(false);
  }

  function prefetchTab(id: string): void {
    const k = panelKeyOf(id, ui.browserPanelVersion);
    if (k && !panels.has(k)) void loadPanel(k);
  }

  // Escape closes the innermost surface. A compact Drawer owns its own Escape.
  function onPanelKey(e: KeyboardEvent): void {
    if (e.key !== 'Escape' || e.defaultPrevented || e.isComposing || !open || forceOpen || ui.overlayOpen || ctxMenu.open) return;
    const t = e.target as HTMLElement | null;
    if (!t || !asideEl?.contains(t)) return;
    if (t.tagName === 'INPUT' || t.tagName === 'TEXTAREA' || t.isContentEditable) return;
    e.preventDefault();
    collapse();
  }

  // Closing the panel hands focus back to the header Side panel toggle.
  let asideEl = $state<HTMLElement | null>(null);
  let wasOpen = false;
  $effect.pre(() => {
    const isOpen = open;
    if (wasOpen && !isOpen && !forceOpen) {
      const active = document.activeElement;
      const inPanel = !active || active === document.body || !!asideEl?.contains(active);
      if (inPanel) {
        queueMicrotask(() => {
          const btn =
            document.querySelector<HTMLButtonElement>('[data-testid="open-side-panel"]') ??
            document.querySelector<HTMLButtonElement>('[data-testid="statusbar-side-panel"]');
          btn?.focus({ preventScroll: true });
        });
      }
    }
    wasOpen = isOpen;
  });

  // "+" picker menu: every tab available on this page (page tabs + shell tabs).
  function openAddMenu(e: MouseEvent): void {
    const anchor = e.currentTarget as HTMLElement;
    void import('./rightPanelMenus').then(({ buildAddTabItems }) => {
      const items = buildAddTabItems(tabs, shown, tabBadge, selectTab);
      if (items.length > 0) ctxMenu.showAt(anchor, items, { align: 'end' });
    });
  }

  // Tab right-click menu.
  function tabMenu(e: MouseEvent, tab: RailTab): void {
    e.preventDefault();
    const pos = { clientX: e.clientX, clientY: e.clientY } as MouseEvent;
    void import('./rightPanelMenus').then(({ buildTabMenuItems }) => {
      const items = buildTabMenuItems(tab, openTabs.length, {
        openRoute: (r) => router.go(r),
        closeTab,
        closeOtherTabs: (id) => {
          rightPanel.closeOtherTabs(id);
          selectTab(id);
        },
      });
      ctxMenu.show(pos, items);
    });
  }

  // "⋯" panel menu: full-page pop-out, expand/restore width, reset width, close others.
  function openPanelMenu(e: MouseEvent): void {
    const anchor = e.currentTarget as HTMLElement;
    void import('./rightPanelMenus').then(({ buildPanelMenuItems }) => {
      const items = buildPanelMenuItems(shownTab, {
        forceOpen,
        rightWide: panelWidth === maxWidth,
        openTabCount: openTabs.length,
        openRoute: (r) => router.go(r),
        toggleWide: () => ui.toggleRightWide(maxWidth),
        resetWidth: resetCurrentWidth,
        closeTab,
        closeOtherTabs: (id) => rightPanel.closeOtherTabs(id),
      });
      if (items.length > 0) ctxMenu.showAt(anchor, items, { align: 'end' });
    });
  }

  // ── folder bar (Git) ────────────────────────────────────────────────────
  const folder = $derived(rightPanel.folder);
  const folderName = $derived(folder.split('/').filter(Boolean).at(-1) ?? folder);
  $effect(() => {
    const ids = ws.workspaces.map((w) => w.id);
    if (ids.length) untrack(() => rightPanel.prunePicks(ids));
  });
  $effect(() => {
    const onStorage = (e: StorageEvent): void => {
      if (e.storageArea === localStorage && e.key === LS_PICKS) rightPanel.reloadPicks();
    };
    window.addEventListener('storage', onStorage);
    return () => window.removeEventListener('storage', onStorage);
  });

  // ── context subtitle + live badges ──────────────────────────────────────
  const contextSub = $derived.by(() => {
    if (!shown) return '';
    if (shown === 'git') return git.primary?.name ?? folderName;
    if (shown === 'files') return folderName;
    if (shown === 'activity' || shown === 'outputs' || shown === 'canvas') return ws.activeSession?.title ?? '';
    if (shown === 'info') return rightPanel.session ? (ws.activeSession?.title ?? '') : (ws.current?.name ?? '');
    if (shown === 'notes') return ws.current?.name ?? '';
    return '';
  });

  const browserTabCount = $derived(browser.tabs.length);

  const panelTabs = $derived(openTabs.map((tab) => {
    const badge = tabBadge(tab.id);
    return {
      id: tab.id, label: tab.label,
      title: shown === tab.id && contextSub ? `${tab.label} · ${contextSub}` : tab.label,
      testid: `rpanel-tab-${tab.id}`, closeTestid: `rpanel-tab-close-${tab.id}`,
      count: badge?.kind === 'count' ? (badge.n > 99 ? '99+' : badge.n) : undefined,
      signal: badge?.kind === 'dot' ? badge.tone : undefined,
    };
  }));

  // ── notes ────────────────────────────────────────────────────────────────
  let notes = $state('');
  let notesLoadedFor: string | null = $state(null);
  let saveTimer: ReturnType<typeof setTimeout> | null = null;
  let saveState: 'idle' | 'saving' | 'saved' | 'error' = $state('idle');
  let notesError = $state('');
  let notesRevision = 0;
  let notesQueue: Promise<void> = Promise.resolve();
  let pendingNotes: { wsId: string; text: string; token: string | null; saveRev: number } | null = null;
  const canEditNotes = $derived(ws.myRole === 'admin');
  const hasNotes = $derived(notes.trim().length > 0);

  $effect(() => {
    const w = ws.current;
    if (w && notesLoadedFor !== w.id) {
      untrack(() => void flushNotes());
      notesLoadedFor = w.id;
      const failed = failedNotesDrafts.get(notesKey(w.id, getToken()));
      if (failed) {
        notes = failed.text;
        pendingNotes = { wsId: w.id, text: failed.text, token: failed.token, saveRev: failed.rev };
        notesRevision++;
        notesError = failed.error;
        saveState = 'error';
      } else {
        notes = typeof w.settings?.notes === 'string' ? (w.settings.notes as string) : '';
        notesRevision++;
        notesError = '';
        saveState = 'idle';
      }
    }
  });

  async function flushNotes(): Promise<void> {
    if (saveTimer) clearTimeout(saveTimer);
    saveTimer = null;
    const p = pendingNotes;
    pendingNotes = null;
    if (!p || p.token !== getToken()) return;
    const revision = notesRevision;
    saveState = 'saving';
    notesError = '';
    let ran = false;
    const saving = notesQueue.then(() => {
      if (p.token === getToken()) {
        ran = true;
        return ws.saveNotes(p.text, p.wsId);
      }
    });
    notesQueue = saving.catch(() => {});
    const k = notesKey(p.wsId, p.token);
    try {
      await saving;
      if (!ran) return;
      if (p.saveRev > (lastSavedNotesRev.get(k) ?? 0)) lastSavedNotesRev.set(k, p.saveRev);
      const prev = failedNotesDrafts.get(k);
      if (prev && p.saveRev >= prev.rev) failedNotesDrafts.delete(k);
      if (p.token !== getToken() || p.wsId !== notesLoadedFor || revision !== notesRevision) return;
      saveState = 'saved';
    } catch (e) {
      if (p.token !== getToken()) return;
      const msg = loadErrorText(e);
      if (p.saveRev > (lastSavedNotesRev.get(k) ?? 0)) {
        const prev = failedNotesDrafts.get(k);
        if (!prev || p.saveRev >= prev.rev) failedNotesDrafts.set(k, { text: p.text, error: msg, token: p.token, rev: p.saveRev });
      }
      if (p.wsId !== notesLoadedFor) {
        toastError('Couldn’t save the notes', e);
        return;
      }
      if (revision !== notesRevision) return;
      pendingNotes = p;
      notesError = msg;
      saveState = 'error';
    }
  }

  function onNotesInput(): void {
    if (!notesLoadedFor) return;
    if (saveTimer) clearTimeout(saveTimer);
    pendingNotes = { wsId: notesLoadedFor, text: notes, token: getToken(), saveRev: ++notesSaveSeq };
    notesRevision++;
    notesError = '';
    saveState = 'saving';
    saveTimer = setTimeout(() => void flushNotes(), 600);
  }

  onDestroy(() => void flushNotes());

  function tabBadge(id: string): { kind: 'count'; n: number; tone?: 'warn' } | { kind: 'dot'; tone: 'working' | 'error' | 'subtle' } | null {
    if (id === 'git' && sidePanelBadges.gitDirtyCount > 0) return { kind: 'count', n: sidePanelBadges.gitDirtyCount, tone: 'warn' };
    if (id === 'activity' && sidePanelBadges.activityTone) return { kind: 'dot', tone: sidePanelBadges.activityTone };
    if (id === 'outputs' && sidePanelBadges.outputsCount > 0) return { kind: 'count', n: sidePanelBadges.outputsCount };
    if (id === 'notes' && hasNotes) return { kind: 'dot', tone: 'subtle' };
    if (id === 'browser' && browserTabCount > 0) return { kind: 'count', n: browserTabCount };
    return null;
  }

  // Keep a single open Files reader while consulting another tab. Releasing
  // the tab, closing the drawer or changing context drops its tree and editor.
  const filesScope = $derived(JSON.stringify([ws.currentId, rightPanel.session ? ws.activeSessionId : null, folder]));
  let readScope = $state<string | null>(null);
  const filesShown = $derived(open && shown === 'files');
  const keepFiles = $derived(open && openTabs.some((t) => t.id === 'files') && readScope === filesScope);
  $effect(() => {
    if (filesShown) readScope = filesScope;
    else if (!keepFiles) readScope = null;
  });

  // Keep-alive for the v1 Browser.
  let browserKept = $state(false);
  $effect(() => {
    if (open && shown === 'browser' && ui.browserPanelVersion === 'v1') browserKept = true;
  });
  $effect(() => {
    if (browserKept && !tabs.some((t) => t.id === 'browser')) browserKept = false;
  });
  const browserShown = $derived(open && shown === 'browser');

  $effect(() => {
    const k = open ? panelKeyOf(shown, ui.browserPanelVersion) : null;
    if (k && !panels.has(k)) void loadPanel(k);
  });
</script>

<svelte:window onkeydown={onPanelKey} />

{#snippet lazyPanel(key: PanelKey, props: Record<string, unknown> = {})}
  {@const Panel = panels.get(key)}
  {#if Panel}
    <Panel {...props} />
  {:else if failedPanels.has(key)}
    <LoadState what="this panel" variant="compact" error={failedPanels.get(key) ?? 'Couldn’t load this panel.'} empty onretry={() => void loadPanel(key)} />
  {:else}
    <div class="rp-loading"><Skeleton rows={4} /></div>
  {/if}
{/snippet}

{#if open || browserKept}
  <aside
    bind:this={asideEl}
    class="rpanel"
    data-preserve-focus
    id="side-panel-content"
    class:resizing
    class:snap-collapse={snapCollapse}
    class:embedded={forceOpen}
    hidden={!open}
    aria-label={shownTab ? `${shownTab.label} · ${SIDE_PANEL}` : SIDE_PANEL}
    style={forceOpen ? undefined : `width:${panelWidth}px`}
  >
    {#if !forceOpen}
      <div
        class="resize-handle"
        role="separator"
        aria-label="Resize the {SIDE_PANEL}"
        title={`${RESIZE_TITLE} · drag narrow to collapse`}
        use:paneResizer={{ value: panelWidth, min: RIGHT_MIN, max: maxWidth, invert: true, onChange: onWidthStep, onReset: resetCurrentWidth, onDragStart: startResize, text: pxWide }}
      ></div>
    {/if}
    <header class="rpanel-head">
      {#if shown}
        <Tabs tabs={panelTabs} value={shown} label="Open panels" idBase="rpanel" testid="rpanel-tabs"
          onchange={selectTab} onclose={closeTab} onwarm={prefetchTab}
          onmenu={(event, id) => {
            const tab = openTabs.find((item) => item.id === id);
            if (tab) tabMenu(event, tab);
          }} />
      {/if}
      <div class="rp-head-actions">
        <button
          bind:this={addBtnEl}
          type="button"
          class="icon-btn"
          aria-haspopup="menu"
          aria-label="Open another tab"
          title="Open another tab"
          data-testid="rpanel-add-tab"
          onclick={openAddMenu}
        >
          <Icon name="plus" size={14} />
        </button>
        {#if !forceOpen || (shownTab && !shownTab.page && FULL_PAGE_ROUTES[shownTab.id]) || openTabs.length > 1}
          <button
            type="button"
            class="icon-btn"
            aria-haspopup="menu"
            aria-label="{SIDE_PANEL} actions"
            title="{SIDE_PANEL} actions"
            data-testid="rpanel-more"
            onclick={openPanelMenu}
          >
            <Icon name="more" size={14} />
          </button>
        {/if}
        {#if forceOpen}
          <button type="button" class="icon-btn" onclick={collapse} title="Hide {SIDE_PANEL} (⌘J)"
            aria-keyshortcuts="Meta+J" aria-label="Hide {SIDE_PANEL}" data-testid="rpanel-close">
            <Icon name="x" size={16} />
          </button>
        {:else if open}
          <HeaderChrome part="panel" oncollapse={collapse} />
        {/if}
      </div>
    </header>

    {#if shown && FOLDER_TABS.has(shown) && !rightPanel.session}
      <LazyMount lazy={FolderBarLazy} what="folder bar" quiet />
    {/if}

    <div class="rpanel-body" id="rpanel-panel-{shown}" role="tabpanel" aria-labelledby={shown ? `rpanel-tab-${shown}` : undefined}>
      {#if pageTab}
        {@const PagePanel = pageTab.component}
        <PagePanel {...pageTab.props ?? {}} />
      {:else if shown === 'git' || shown === 'activity' || shown === 'outputs' || shown === 'canvas' || shown === 'info'}
        {@render lazyPanel(shown as PanelKey)}
      {/if}
      {#if filesShown || keepFiles}
        <div class="files-host" hidden={!filesShown}>{@render lazyPanel('files')}</div>
      {/if}
      {#if browserShown || (browserKept && ui.browserPanelVersion === 'v1')}
        <div class="browser-host" hidden={!browserShown}>
          {#if ui.browserPanelVersion === 'v2'}
            {@render lazyPanel('browserV2')}
          {:else}
            {@render lazyPanel('browserV1', { active: browserShown })}
          {/if}
        </div>
      {/if}
      {#if shown === 'api'}
        {@render lazyPanel('api')}
      {:else if shown === 'notes'}
        <div class="notes-wrap">
          <textarea dir="auto"
            class="notes"
            aria-label="Workspace notes"
            bind:value={notes}
            oninput={onNotesInput}
            readonly={!canEditNotes}
            title={canEditNotes ? undefined : 'Workspace admins can edit this'}
            placeholder={canEditNotes ? 'Workspace notes (markdown)…' : 'No workspace notes yet.'}
            spellcheck="false"
          ></textarea>
          <div class="notes-foot">
            <LoadState what="workspace notes" errorTitle="Notes not saved" variant="compact"
              error={saveState === 'error' ? notesError : null} empty onretry={() => void flushNotes()} />
            {#if !canEditNotes}<span class="dim">Workspace admins can edit this.</span>{/if}
            {#if saveState === 'saving'}<span class="dim">Saving…</span>
            {:else if saveState === 'saved'}<span class="dim">Saved</span>
            {:else if saveState !== 'error'}<span class="dim">Saved to this workspace as you type</span>{/if}
          </div>
        </div>
      {/if}
    </div>
  </aside>
{/if}

<style>
  .rp-loading { padding: 12px; }
  .rpanel { block-size: 100%; display: flex; flex-direction: column; border-inline-start: 1px solid var(--separator); background: var(--surface); flex-shrink: 0; min-inline-size: 0; position: relative; }
  .rpanel.snap-collapse { opacity: 0.72; }
  .rpanel[hidden], .browser-host[hidden] { display: none; }
  .rpanel.resizing { user-select: none; animation: none; }
  .rpanel.embedded { flex: 1; inline-size: 100%; border-inline-start: none; animation: none; }
  .resize-handle { position: absolute; inset-inline-start: -3px; inset-block: 0; inline-size: 7px; cursor: col-resize; z-index: 5; transition: background var(--dur-fast) var(--ease-out); transition-delay: 100ms; }
  .resize-handle:hover, .rpanel.resizing .resize-handle { background: linear-gradient(to right, transparent 0, var(--accent-line) 45%, var(--accent-line) 55%, transparent 100%); }
  .rpanel.resizing .resize-handle { transition-delay: 0ms; }
  .rpanel-head { flex: none; display: flex; align-items: stretch; gap: 4px; block-size: var(--chrome-row-h); padding-inline: 10px 12px; box-shadow: inset 0 -1px 0 var(--separator); color: var(--text-dim); }
  .rpanel-head :global(.otabs) { flex: 1; padding-inline: 0; border: 0; }
  .rp-head-actions { display: flex; align-items: center; gap: 2px; flex-shrink: 0; }
  .rp-head-actions > :global(.icon-btn) { inline-size: 28px; block-size: 28px; flex-shrink: 0; }
  @media (pointer: coarse) {
    .rpanel.embedded .rpanel-head { block-size: 52px; padding-inline: 6px 4px; }
    .rp-head-actions > :global(.icon-btn:not(.ph-side)) { inline-size: var(--hit-min); block-size: var(--hit-min); }
  }
  .rpanel-body { flex: 1; overflow-y: auto; min-block-size: 0; background: var(--bg); }
  .files-host { block-size: 100%; min-block-size: 0; }
  .browser-host { block-size: 100%; min-block-size: 0; display: flex; flex-direction: column; }
  .browser-host > :global(*) { flex: 1; min-block-size: 0; }
  .notes-wrap { display: flex; flex-direction: column; block-size: 100%; }
  .notes { flex: 1; border: none; resize: none; background: transparent; padding: 12px; font-family: var(--font-ui); font-size: var(--fs-m); line-height: 1.6; color: var(--text); outline: none; }
  .notes:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .notes-foot { padding-block: 4px 8px; padding-inline: 12px; font-size: var(--fs-xs); }
</style>
