<script module lang="ts">
  // Each tab's panel is its own chunk, loaded on demand or warmed on rail hover
  // (perf G1). One promise per panel shared across instances.
  import type { Component } from 'svelte';
  import { toastError } from '../lib/toastError';
  import { announce } from '../lib/announce.svelte';
  import LoadState from '../lib/components/LoadState.svelte';
  import { SvelteMap } from 'svelte/reactivity';
  import { ui as uiStore, RIGHT_MIN, RIGHT_MAX } from '../lib/stores/ui.svelte';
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
  // The Side panel (⌘J), on every page: vibrant macOS chrome header + icon
  // rail, opaque content body, live rail badges, hover chunk prefetch,
  // per-tab width memory with snap-to-collapse, and rail customization menu.
  import Icon from '../lib/components/Icon.svelte';
  import Skeleton from '../lib/components/Skeleton.svelte';
  import FolderPicker from '../lib/components/LazyFolderPicker.svelte';
  import { ui } from '../lib/stores/ui.svelte';
  import { FULL_PAGE_ROUTES, SIDE_PANEL, railClick } from '../lib/rightTabs';
  import { rightPanel, LS_PICKS, type RailTab } from '../lib/stores/rightPanel.svelte';
  import { api, getToken } from '../lib/api/client';
  import type { FsStat } from '../lib/api/types';
  import { startMouseDrag } from '../lib/dragCursor';
  import { router } from '../lib/router.svelte';
  import { ws } from '../lib/stores/workspace.svelte';
  import { git } from '../lib/stores/git.svelte';
  import { activity } from '../lib/stores/activity.svelte';
  import { browser } from '../lib/stores/browser.svelte';
  import { ctxMenu, type MenuItem } from '../lib/contextmenu.svelte';
  import { loadErrorText } from '../lib/loadError';
  import { onDestroy, untrack } from 'svelte';
  import { reloadForStaleChunk } from '../lib/staleChunk';

  interface Props {
    forceOpen?: boolean;
  }
  let { forceOpen = false }: Props = $props();

  // Reactive viewport width so the panel clamps cleanly as the window shrinks.
  let winWidth = $state(typeof window === 'undefined' ? RIGHT_MAX : window.innerWidth);
  const maxWidth = $derived(Math.max(RIGHT_MIN, Math.min(RIGHT_MAX, winWidth - 360)));

  const tabs = $derived(rightPanel.tabs);
  const shown = $derived(rightPanel.shown);
  const shownTab = $derived(tabs.find((t) => t.id === shown) ?? null);
  const pageTab = $derived(rightPanel.pageTabs.find((t) => t.id === shown) ?? null);
  const open = $derived((ui.rightOpenNow || forceOpen) && shown !== null);
  const compactHead = $derived(!forceOpen && rightPanel.module === 'agents');
  const railHidden = $derived(!forceOpen && !open && rightPanel.railAutoHide);

  // Per-tab width memory: restore each tab's remembered width on switch.
  let resizing = $state(false);
  let snapCollapse = $state(false);
  $effect(() => {
    const tab = shown;
    if (!tab || forceOpen) return;
    untrack(() => {
      if (!resizing) ui.setRightWidth(rightPanel.widthFor(tab), false);
    });
  });

  const panelWidth = $derived(Math.min(maxWidth, Math.max(RIGHT_MIN, ui.rightWidth)));

  function startResize(e: MouseEvent): void {
    resizing = true;
    snapCollapse = false;
    const tab = shown;
    const startX = e.clientX;
    const startW = panelWidth;
    let rawW = startW;
    const rtl = typeof document !== 'undefined' && getComputedStyle(document.documentElement).direction === 'rtl';
    startMouseDrag(e, {
      onMove: (ev) => {
        rawW = startW + (rtl ? ev.clientX - startX : startX - ev.clientX);
        snapCollapse = rawW < SNAP_COLLAPSE_PX;
        const clamped = Math.min(maxWidth, Math.max(RIGHT_MIN, Math.round(rawW)));
        ui.setRightWidth(clamped, false);
        rightPanel.setTabWidth(tab, clamped, false);
      },
      onEnd: () => {
        resizing = false;
        const shouldCollapse = snapCollapse;
        snapCollapse = false;
        if (shouldCollapse) {
          rightPanel.setTabWidth(tab, startW, true);
          ui.setRightWidth(startW);
          collapse();
        } else {
          rightPanel.setTabWidth(tab, ui.rightWidth, true);
          ui.setRightWidth(ui.rightWidth);
        }
      },
    });
  }

  function onWidthStep(w: number): void {
    const clamped = Math.min(maxWidth, Math.max(RIGHT_MIN, Math.round(w)));
    ui.setRightWidth(clamped);
    rightPanel.setTabWidth(shown, clamped, true);
  }

  function resetCurrentWidth(): void {
    const def = rightPanel.resetTabWidth(shown);
    ui.setRightWidth(def);
  }

  function onRail(id: string): void {
    const next = forceOpen ? { open: true, tab: id } : railClick(ui.rightOpenNow, shown, id);
    ui.setRight(next.open, next.tab as typeof ui.rightTab);
    rightPanel.pageTabs.find((t) => t.id === id)?.onshow?.(next.open);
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

  // Return focus to main content on Escape inside the panel (when not consumed
  // by an input/menu/dialog).
  function onPanelKey(e: KeyboardEvent): void {
    if (e.key !== 'Escape' || e.defaultPrevented || !open || ui.overlayOpen || ctxMenu.open) return;
    const t = e.target as HTMLElement | null;
    if (!t || !asideEl?.contains(t)) return;
    if (t.tagName === 'INPUT' || t.tagName === 'TEXTAREA' || t.isContentEditable) return;
    e.preventDefault();
    const main = document.querySelector<HTMLElement>('main, [role="main"]');
    if (main) {
      if (!main.hasAttribute('tabindex')) main.tabIndex = -1;
      main.focus({ preventScroll: true });
    }
  }

  // Closing the panel hands focus back to the rail button that owned it.
  let asideEl = $state<HTMLElement | null>(null);
  let wasOpen = false;
  let lastShown: string | null = null;
  $effect.pre(() => {
    const isOpen = open;
    const tab = shown;
    if (wasOpen && !isOpen && !forceOpen) {
      const active = document.activeElement;
      const inPanel = !active || active === document.body || !!asideEl?.contains(active);
      const id = lastShown;
      if (inPanel) {
        queueMicrotask(() => {
          const btn = railEl?.querySelector<HTMLButtonElement>(`.strip-btn[data-tab="${CSS.escape(id ?? '')}"]`)
            ?? railEl?.querySelector<HTMLButtonElement>('.strip-btn');
          btn?.focus();
        });
      }
    }
    wasOpen = isOpen;
    if (isOpen) lastShown = tab;
  });

  // Rail keys: ↑/↓/Home/End move focus; Space/Enter open immediately.
  let railEl = $state<HTMLElement | null>(null);
  function onRailKey(e: KeyboardEvent): void {
    const btns = Array.from(railEl?.querySelectorAll<HTMLButtonElement>('.strip-btn') ?? []);
    const i = btns.indexOf(document.activeElement as HTMLButtonElement);
    if (e.key === 'Enter' || e.key === ' ') {
      if (i >= 0 && btns[i]?.dataset.tab) {
        e.preventDefault();
        onRail(btns[i].dataset.tab!);
      }
      return;
    }
    let next = -1;
    if (e.key === 'ArrowDown') next = (i + 1) % btns.length;
    else if (e.key === 'ArrowUp') next = (i - 1 + btns.length) % btns.length;
    else if (e.key === 'Home') next = 0;
    else if (e.key === 'End') next = btns.length - 1;
    if (next < 0 || !btns.length) return;
    e.preventDefault();
    btns[next].focus();
  }

  // Right-click customization menu on the right rail.
  function railMenu(e: MouseEvent, tab?: RailTab): void {
    const items: MenuItem[] = [];
    if (tab && !tab.page) {
      const fullRoute = FULL_PAGE_ROUTES[tab.id];
      if (fullRoute) {
        items.push({ label: `Open ${tab.label} full page`, icon: 'external', action: () => router.go(fullRoute) });
      }
      items.push({
        label: `Hide ${tab.label}`,
        icon: 'eyeOff',
        disabled: rightPanel.shellTabs.length <= 1,
        action: () => rightPanel.hideTab(tab.id),
      });
    }
    if (rightPanel.hiddenTabs.length > 0) {
      items.push({ label: 'Show all tabs', icon: 'eye', action: () => rightPanel.showAllTabs() });
    }
    if (items.length > 0) items.push({ separator: true });
    if (!forceOpen) {
      items.push({
        label: 'Auto-hide rail when collapsed',
        checked: rightPanel.railAutoHide,
        action: () => rightPanel.setRailAutoHide(!rightPanel.railAutoHide),
      });
      items.push({
        label: 'Reset panel width',
        icon: 'refresh',
        action: resetCurrentWidth,
      });
    }
    if (items.length > 0) ctxMenu.show(e, items);
  }

  // ── folder bar (Git) ────────────────────────────────────────────────────
  const folder = $derived(rightPanel.folder);
  const folderName = $derived(folder.split('/').filter(Boolean).at(-1) ?? folder);
  let pickerOpen = $state(false);
  let pickMissing = $state(false);
  $effect(() => {
    const path = rightPanel.picked ? folder : '';
    pickMissing = false;
    if (!path) return;
    let live = true;
    api
      .get<FsStat>(`/fs/stat?path=${encodeURIComponent(path)}`)
      .then((st) => { if (live) pickMissing = !st.is_dir; })
      .catch((e: unknown) => { if (live) pickMissing = (e as { status?: number })?.status === 404; })
      .finally(() => { if (live && pickMissing) announce('The picked folder was not found.'); });
    return () => { live = false; };
  });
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
  function folderMenu(e: MouseEvent): void {
    const root = ws.current?.root_path ?? '';
    const items: MenuItem[] = [
      {
        label: root ? `Workspace folder · ${root.split('/').filter(Boolean).at(-1) ?? root}` : 'Workspace folder',
        icon: 'folder',
        checked: !rightPanel.picked,
        disabled: !root,
        title: root || 'This workspace has no folder. Choose one below.',
        pinned: true,
        action: () => rightPanel.pickFolder(null),
      },
      { label: 'Choose folder…', icon: 'folder', pinned: true, action: () => (pickerOpen = true) },
    ];
    const repos = git.repos.filter((r) => r.path && r.path !== root);
    if (repos.length) {
      items.push({ separator: true, pinned: true });
      for (const r of repos) {
        items.push({ label: r.name, icon: 'branch', hint: 'repository', title: r.path, checked: folder === r.path, action: () => rightPanel.pickFolder(r.path) });
      }
    }
    const others = ws.workspaces.filter((w) => w.id !== ws.currentId && w.root_path);
    if (others.length) {
      items.push({ separator: true, pinned: true });
      for (const w of others) {
        items.push({ label: w.name, icon: 'folder', hint: 'workspace', title: w.root_path, checked: folder === w.root_path, action: () => rightPanel.pickFolder(w.root_path) });
      }
    }
    ctxMenu.showAt(e.currentTarget as HTMLElement, items, { filter: repos.length + others.length > 8, filterPlaceholder: 'Find a repository or workspace' });
  }

  // ── context subtitle + live corner badges ───────────────────────────────
  const contextSub = $derived.by(() => {
    if (!shown) return '';
    if (shown === 'git') return git.primary?.name ?? folderName;
    if (shown === 'files') return folderName;
    if (shown === 'activity' || shown === 'outputs' || shown === 'canvas') return ws.activeSession?.title ?? '';
    if (shown === 'info') return rightPanel.session ? (ws.activeSession?.title ?? '') : (ws.current?.name ?? '');
    if (shown === 'notes') return ws.current?.name ?? '';
    return '';
  });

  const activeSid = $derived(rightPanel.session ? (ws.activeSession?.id ?? null) : null);
  const gitDirtyCount = $derived(git.primaryStatus?.changes.length ?? 0);
  const outputsCount = $derived(activeSid ? activity.artifacts(activeSid).length : 0);
  const browserTabCount = $derived(browser.tabs.length);
  const activityTone = $derived.by((): 'error' | 'working' | null => {
    if (!activeSid) return null;
    if (activity.trail(activeSid).some((e) => e.level === 'error')) return 'error';
    if (ws.statusMap[activeSid] === 'working' || activity.tasks(activeSid).some((t) => t.status === 'in_progress')) return 'working';
    return null;
  });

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

  function railBadge(id: string): { kind: 'count'; n: number; tone?: 'warn' } | { kind: 'dot'; tone: 'working' | 'error' | 'subtle' } | null {
    if (id === 'git' && gitDirtyCount > 0) return { kind: 'count', n: gitDirtyCount, tone: 'warn' };
    if (id === 'activity' && activityTone) return { kind: 'dot', tone: activityTone };
    if (id === 'outputs' && outputsCount > 0) return { kind: 'count', n: outputsCount };
    if (id === 'notes' && hasNotes) return { kind: 'dot', tone: 'subtle' };
    if (id === 'browser' && browserTabCount > 0) return { kind: 'count', n: browserTabCount };
    return null;
  }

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

<svelte:window onresize={() => (winWidth = window.innerWidth)} onkeydown={onPanelKey} />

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

{#if pickerOpen}
  <FolderPicker
    title="Folder for the {SIDE_PANEL}"
    start={folder}
    onpick={(p) => {
      pickerOpen = false;
      rightPanel.pickFolder(p);
    }}
    onclose={() => (pickerOpen = false)}
  />
{/if}

<div class="rside" class:embedded={forceOpen}>
  {#if open || browserKept}
    <aside
      bind:this={asideEl}
      class="rpanel"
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
      <header class="rpanel-head sidebar-material" class:compact-head={compactHead}>
        <div class="rpanel-heading">
          <h2 class="rpanel-title">{shownTab?.label ?? SIDE_PANEL}</h2>
          {#if contextSub}
            <span class="rpanel-sub" title={contextSub}>· {contextSub}</span>
          {/if}
        </div>
        {#if !forceOpen}
          <button
            type="button"
            class="icon-btn"
            onclick={() => ui.toggleRightWide()}
            title={ui.rightWide ? 'Restore panel width' : 'Expand panel'}
            aria-label={ui.rightWide ? 'Restore panel width' : 'Expand panel'}
          >
            <Icon name={ui.rightWide ? 'minimize' : 'maximize'} size={16} />
          </button>
          <button
            type="button"
            class="icon-btn"
            onclick={collapse}
            title="Collapse panel"
            aria-keyshortcuts="Meta+J"
            aria-label="Collapse panel"
          >
            <Icon name="panel" size={16} />
          </button>
        {/if}
      </header>

      {#if shown && FOLDER_TABS.has(shown) && !rightPanel.session}
        <div class="rpanel-folder">
          <button type="button" class="folder-btn" title={folder ? `${folder} · change the folder` : 'Choose a folder'} aria-haspopup="menu" aria-label="Folder: {folderName || 'none'}. Change folder" onclick={folderMenu}>
            <Icon name="folder" size={12} />
            <span class="folder-name">{folderName || 'Choose a folder'}</span>
            {#if folder}<span class="dim folder-kind">{rightPanel.picked ? 'picked' : 'workspace'}</span>{/if}
            <Icon name="chevronDown" size={12} />
          </button>
          {#if pickMissing}
            <span class="folder-missing">
              <Icon name="warning" size={12} /> Not found
              <button type="button" class="btn small" onclick={() => rightPanel.pickFolder(null)}>Use workspace folder</button>
            </span>
          {/if}
        </div>
      {/if}

      <div class="rpanel-body">
        {#if pageTab}
          {@const PagePanel = pageTab.component}
          <PagePanel {...pageTab.props ?? {}} />
        {:else if shown === 'git' || shown === 'files' || shown === 'activity' || shown === 'outputs' || shown === 'canvas' || shown === 'info'}
          {@render lazyPanel(shown as PanelKey)}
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
              <div class="notes-alert" role="alert">
                {#if saveState === 'error'}
                  <div class="notes-error"><span>Notes not saved. {notesError}</span>
                    <button type="button" class="btn small" onclick={() => void flushNotes()}>Retry</button>
                  </div>
                {/if}
              </div>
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

  {#if !railHidden}
    <div
      class="rstrip sidebar-material"
      class:compact-head={compactHead}
      role="toolbar"
      aria-orientation="vertical"
      tabindex="-1"
      aria-label={SIDE_PANEL}
      bind:this={railEl}
      onkeydown={onRailKey}
      oncontextmenu={(e) => railMenu(e)}
    >
      {#if !forceOpen}
        <div class="rstrip-cap" aria-hidden="true"></div>
      {/if}
      <div class="rstrip-list">
        {#each tabs as t, i (t.id)}
          {@const b = railBadge(t.id)}
          {#if i > 0 && tabs[i - 1].page && !t.page}<span class="strip-sep" aria-hidden="true"></span>{/if}
          <button
            type="button"
            class="icon-btn strip-btn"
            data-tab={t.id}
            class:active={open && shown === t.id}
            onclick={() => onRail(t.id)}
            onpointerenter={() => prefetchTab(t.id)}
            oncontextmenu={(e) => railMenu(e, t)}
            title={open && shown === t.id && !forceOpen ? `${t.label} · click to collapse` : t.label}
            aria-label={t.label}
            aria-pressed={open && shown === t.id}
            aria-controls={open ? 'side-panel-content' : undefined}
          >
            <Icon name={t.icon} size={16} />
            {#if b?.kind === 'count'}
              <span class="rp-cnt" class:warn={b.tone === 'warn'} aria-hidden="true">{b.n > 99 ? '99+' : b.n}</span>
            {:else if b?.kind === 'dot'}
              <span class="rp-dot tone-{b.tone}" aria-hidden="true"></span>
            {/if}
          </button>
        {/each}
      </div>
    </div>
  {/if}
</div>

<style>
  .rside { height: 100%; display: flex; flex-shrink: 0; min-height: 0; }
  .rside.embedded { flex: 1; inline-size: 100%; min-inline-size: 0; }
  .rp-loading { padding: 12px; }
  .rpanel { height: 100%; display: flex; flex-direction: column; border-inline-start: 1px solid var(--separator); background: var(--bg); flex-shrink: 0; min-inline-size: 0; position: relative; }
  .rpanel.snap-collapse { opacity: 0.72; }
  .rpanel[hidden], .browser-host[hidden] { display: none; }
  .rpanel.resizing { user-select: none; }
  .rpanel.embedded { flex: 1; inline-size: auto; border-inline-start: none; }
  .resize-handle { position: absolute; inset-inline-start: -3px; inset-block: 0; inline-size: 7px; cursor: col-resize; z-index: 5; transition: background var(--dur-fast) ease-out; transition-delay: 100ms; }
  .resize-handle:hover, .rpanel.resizing .resize-handle { background: linear-gradient(to right, transparent 0, var(--accent-line) 45%, var(--accent-line) 55%, transparent 100%); }
  .rpanel.resizing .resize-handle { transition-delay: 0ms; }
  .rpanel-head { flex: none; display: flex; align-items: center; gap: 4px; block-size: 46px; padding-inline: 14px 6px; border-block-end: 1px solid var(--separator); color: var(--text-dim); }
  .rpanel-head.compact-head { block-size: 38px; }
  .rpanel-head > :global(.icon-btn) { inline-size: 28px; block-size: 28px; flex-shrink: 0; }
  .rpanel-heading { flex: 1; min-inline-size: 0; display: flex; align-items: baseline; gap: 6px; }
  .rpanel-title { margin: 0; flex-shrink: 0; font-size: var(--fs-m); font-weight: 600; color: var(--text); }
  .rpanel-sub { min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: var(--fs-xs); color: var(--text-dim); }
  .rpanel-folder { display: flex; align-items: center; flex-wrap: wrap; gap: 4px; min-inline-size: 0; padding-block: 4px; padding-inline: 8px; border-block-end: 1px solid var(--separator); }
  .folder-btn { display: inline-flex; align-items: center; gap: 6px; min-inline-size: 0; max-inline-size: 100%; padding-block: 2px; padding-inline: 6px; border: none; border-radius: var(--radius-s); background: transparent; color: var(--text); font-size: var(--fs-s); text-align: start; cursor: pointer; }
  .folder-btn:hover { background: var(--hover); }
  .folder-btn:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .folder-name { min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-family: var(--font-mono); }
  .folder-kind { flex-shrink: 0; font-size: var(--fs-xs); }
  .folder-missing { display: inline-flex; align-items: center; gap: 6px; color: var(--warning); font-size: var(--fs-xs); }
  .rpanel-body { flex: 1; overflow-y: auto; min-height: 0; background: var(--bg); }
  .browser-host { height: 100%; min-height: 0; display: flex; flex-direction: column; }
  .browser-host > :global(*) { flex: 1; min-height: 0; }
  .rstrip { inline-size: 40px; block-size: 100%; display: flex; flex-direction: column; align-items: center; border-inline-start: 1px solid var(--separator); flex-shrink: 0; overflow-x: hidden; overflow-y: auto; scrollbar-width: none; }
  .rstrip::-webkit-scrollbar { display: none; }
  .rstrip-cap { flex-shrink: 0; inline-size: 100%; block-size: 46px; border-block-end: 1px solid var(--separator); }
  .rstrip.compact-head .rstrip-cap { block-size: 38px; }
  .rstrip-list { display: flex; flex-direction: column; align-items: center; gap: 4px; padding-block: 8px; inline-size: 100%; }
  .rside.embedded .rstrip-list { padding-block-start: 44px; }
  .strip-btn { inline-size: 30px; block-size: 30px; border-radius: var(--radius-m); flex-shrink: 0; position: relative; }
  .strip-btn.active { background: var(--sel-fill); box-shadow: var(--sel-edge); color: var(--text); }
  .strip-btn.active::before { content: ''; position: absolute; inset-inline-end: -4px; inset-block: 6px; inline-size: 3px; border-radius: 2px; background: var(--accent); }
  .strip-btn:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .strip-sep { inline-size: 20px; block-size: 1px; margin-block: 2px; background: var(--separator); flex-shrink: 0; }
  .rp-cnt { position: absolute; inset-block-start: -2px; inset-inline-end: -2px; min-inline-size: 14px; block-size: 14px; padding-inline: 4px; border-radius: 999px; background: var(--surface-3); color: var(--text); box-shadow: 0 0 0 1.5px var(--bg-sidebar); font-size: var(--fs-xs); font-weight: 600; font-variant-numeric: tabular-nums; line-height: 1; display: grid; place-items: center; }
  .rp-cnt.warn { background: var(--badge-solid-needs); color: var(--badge-solid-text); }
  .rp-dot { position: absolute; inset-block-start: 2px; inset-inline-end: 2px; inline-size: 7px; block-size: 7px; border-radius: 50%; box-shadow: 0 0 0 1.5px var(--bg-sidebar); }
  .rp-dot.tone-working { background: var(--status-working); }
  .rp-dot.tone-error { background: var(--badge-solid-fail); }
  .rp-dot.tone-subtle { background: var(--accent); }
  .notes-wrap { display: flex; flex-direction: column; height: 100%; }
  .notes { flex: 1; border: none; resize: none; background: transparent; padding: 12px; font-family: var(--font-mono); font-size: var(--fs-s); line-height: 1.6; color: var(--text); outline: none; }
  .notes-error { display: flex; align-items: center; gap: 8px; color: var(--danger); overflow-wrap: anywhere; }
  .notes-error span { flex: 1; min-inline-size: 0; }
  .notes:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .notes-foot { padding-block: 4px 8px; padding-inline: 12px; font-size: var(--fs-xs); }
  @media (prefers-reduced-motion: no-preference) {
    .strip-btn { transition: background var(--dur-fast) ease-out, color var(--dur-fast) ease-out; }
  }
</style>
