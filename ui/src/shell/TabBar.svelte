<script lang="ts">
  import LazyMount from '../lib/components/LazyMount.svelte';
  import { ShareModalChunk } from './overlays.svelte';
  import { rowMenu } from '../lib/rowMenu';
  // Session tabs: click activates, middle-click closes, ⌘W closes active,
  // ⌃Tab cycles (handled in keys.ts → workspace store).
  import Icon from '../lib/components/Icon.svelte';
  import { focusOnMount } from '../lib/focusOnMount';
  import { toastError } from '../lib/toastError';
  import { loadErrorText } from '../lib/loadError';
  import { announceShown } from '../lib/announce.svelte';
  import { events } from '../lib/events.svelte';
  import { sessionState, type SessionStateInfo } from '../lib/status';
  import { statusWord } from '../lib/statusWords';
  import { ws, DB_PANE_ID } from '../lib/stores/workspace.svelte';
  import { ui, isDesktopApp } from '../lib/stores/ui.svelte';
  import { startWindowDrag } from '../lib/windowDrag';
  import { router } from '../lib/router.svelte';
  import { sidePane } from '../lib/stores/sidePane.svelte';
  import { embedChrome } from '../lib/stores/embedChrome.svelte';
  import { isEmbedded, isPopout } from '../lib/desktop';
  import { rightPanel } from '../lib/stores/rightPanel.svelte';
  import PaneControls from '../lib/components/PaneControls.svelte';
  import { ctxMenu } from '../lib/contextmenu.svelte';
  import { layout, presetItems } from '../lib/stores/splitLayout.svelte';
  import { applyTileOrder, sessionRef, threadRef } from '../lib/stores/splitLayout';
  import { popoutItems } from '../lib/popoutMenu';
  import { confirmer } from '../lib/confirm.svelte';
  import type { MenuItem } from '../lib/contextmenu.svelte';
  import { onTabKey } from '../lib/tabKeys';
  import { tick } from 'svelte';
  import { checkOpenTabs } from './openTabsCheck';
  import HeaderChrome from '../lib/components/side/HeaderChrome.svelte';
  import AgentDrivingBar from '../lib/components/AgentDrivingBar.svelte';
  import { pageNav } from '../lib/components/side/pageNav.svelte';
  import { uiControl } from '../lib/stores/uiControl.svelte';
  import { viewport } from '../lib/stores/viewport.svelte';

  // Share modal: tracks the session id we're sharing; null = closed.
  let shareSessionId = $state<string | null>(null);

  let renamingId: string | null = $state(null);
  let draft = $state('');
  let renameSaving = $state.raw<object | null>(null);
  let renameError = $state('');
  let renameInputEl: HTMLInputElement | null = $state(null);

  function activate(id: string): void {
    // Navigate via the route so Back/Forward walk session history.
    ws.navigateToSession(id);
  }

  // A thread tab (a chat pane) reads its title from Threads' store, loaded
  // only once such a tab exists; it has no rename, share or pop-out here.
  type RuntimeStore = typeof import('../modules/threads/runtime/runtimeThreads.svelte').runtimeThreads;
  let rt = $state<RuntimeStore | null>(null);
  $effect(() => {
    if (!rt && ws.threadPanes.length > 0) void import('../modules/threads/runtime/runtimeThreads.svelte').then((m) => (rt = m.runtimeThreads));
  });
  const notSession = (id: string): boolean => id === DB_PANE_ID || ws.threadPanes.includes(id);

  function title(id: string): string {
    if (id === DB_PANE_ID) return 'Database';
    if (ws.threadPanes.includes(id)) return rt?.get(id)?.title ?? 'Thread';
    return ws.getSession(id)?.title ?? '…';
  }

  /** Rich hover tooltip: title · provider · cwd (+ suspended note). */
  function tabTooltip(id: string): string {
    if (id === DB_PANE_ID) return 'Database Explorer';
    if (ws.threadPanes.includes(id)) return `${rt?.get(id)?.title ?? 'Thread'}\nThread`;
    const s = ws.getSession(id);
    if (!s) return 'Double-click to rename';
    // One short line per fact: a single very long line made a native tooltip
    // wider than the window, pinned to its edge and clipped.
    const title = s.title.length > 80 ? `${s.title.slice(0, 79).trimEnd()}…` : s.title;
    const parts = [title, [s.provider, s.cwd].filter((p) => p !== '' && p != null).join(' · ')].filter(Boolean);
    const st = tabState(id);
    return [...parts, st.resumable ? (st.hint ?? st.label) : 'Double-click to rename'].join('\n');
  }

  // ── Keep the active tab visible + surface overflow ────────────────────────
  // The strip is overflow-x:auto with the scrollbar hidden, so without these a
  // ⌃Tab / ⌘] activation can land on a tab scrolled fully out of view with no
  // visual feedback at all.
  let tabsEl: HTMLElement | null = $state(null);
  const stripTabs = $derived(ws.viewMode === 'tabs' && ws.openTabs.length > 1 ? ws.openTabs : []);
  let overflowing = $state(false);
  let fadeStart = $state(false);
  let fadeEnd = $state(false);

  function measureOverflow(): void {
    const el = tabsEl;
    if (!el || !stripTabs.length) {
      overflowing = false;
      fadeStart = false;
      fadeEnd = false;
      return;
    }
    const maxScroll = Math.max(0, el.scrollWidth - el.clientWidth);
    overflowing = maxScroll > 1;
    const pos = Math.abs(el.scrollLeft);
    fadeStart = overflowing && pos > 2;
    fadeEnd = overflowing && pos < maxScroll - 2;
  }
  function onTabsWheel(e: WheelEvent): void {
    const el = tabsEl;
    if (!el || !overflowing || e.deltaY === 0) return;
    if (Math.abs(e.deltaY) <= Math.abs(e.deltaX)) return;
    const rtl = getComputedStyle(el).direction === 'rtl';
    const delta = rtl ? -e.deltaY : e.deltaY;
    const before = el.scrollLeft;
    el.scrollLeft = before + delta;
    if (el.scrollLeft !== before) {
      e.preventDefault();
    }
  }
  function openOverflowMenu(btn: HTMLElement): void {
    ctxMenu.showAt(
      btn,
      ws.openTabs.map((id) => ({
        label: title(id),
        icon: id === DB_PANE_ID ? 'db' : ws.threadPanes.includes(id) ? 'threads' : 'terminal',
        checked: ws.activeSessionId === id,
        action: () => activate(id),
      })),
    );
  }

  $effect(() => {
    measureOverflow();
  });

  $effect(() => {
    const el = tabsEl;
    if (!el || !stripTabs.length || typeof ResizeObserver === 'undefined') return;
    // The overflow button takes width from the strip. Measuring and
    // inserting it during resize delivery can drop a WebKit notification.
    let frame = 0;
    const ro = new ResizeObserver(() => {
      if (!frame) frame = requestAnimationFrame(() => { frame = 0; measureOverflow(); });
    });
    ro.observe(el);
    return () => { ro.disconnect(); cancelAnimationFrame(frame); };
  });

  $effect(() => {
    const id = ws.activeSessionId;
    if (!id || !tabsEl) return;
    tabsEl
      .querySelector(`[data-tab-id="${CSS.escape(id)}"]`)
      ?.scrollIntoView({ inline: 'nearest', block: 'nearest' });
  });

  // Keyboard on a focused tab: ←/→ (visual direction — RTL mirrors), Home and
  // End move AND select through the shared tablist helper; ⌥⇧←/→ moves the tab
  // itself (the keyboard path for drag-to-reorder); Delete closes it.
  function onTabKeydown(e: KeyboardEvent, id: string): void {
    if (e.altKey && e.shiftKey && !e.metaKey && !e.ctrlKey && (e.key === 'ArrowLeft' || e.key === 'ArrowRight')) {
      e.preventDefault();
      const rtl = getComputedStyle(e.currentTarget as Element).direction === 'rtl';
      moveTab(id, (e.key === 'ArrowRight') !== rtl ? 1 : -1);
      return;
    }
    if (e.key === 'F2' && !e.metaKey && !e.ctrlKey && !e.altKey) {
      e.preventDefault();
      startRename(id);
      return;
    }
    if ((e.key === 'Delete' || e.key === 'Backspace') && !e.metaKey && !e.ctrlKey && !e.altKey) {
      e.preventDefault();
      void ws.requestCloseTab(id);
      return;
    }
    onTabKey(e);
  }

  /** Move a tab one place toward the end (+1) or the start (−1) of the strip
   *  and keep focus on it. */
  function moveTab(id: string, dir: 1 | -1): void {
    const from = ws.openTabs.indexOf(id);
    const to = from + dir;
    if (from < 0 || to < 0 || to >= ws.openTabs.length) return;
    ws.reorderTab(id, to);
    void tick().then(() =>
      tabsEl?.querySelector<HTMLElement>(`[data-tab-id="${CSS.escape(id)}"] .tab-main`)?.focus(),
    );
  }

  /** Close several tabs (one confirm), then re-check what is still open. */
  function closeMany(ids: string[]): void {
    void ws.requestCloseTabs(ids).then(() => checkOpenTabs(true));
  }

  /** The tab's context menu. "Move left / right" are the pointer-free way to
   *  reorder (also ⌥⇧←/→ on a focused tab); they name the VISUAL direction,
   *  so in RTL "Move left" moves toward the end of the strip. */
  function tabMenu(id: string, tabIdx: number): MenuItem[] {
    const rtl = !!tabsEl && getComputedStyle(tabsEl).direction === 'rtl';
    const last = ws.openTabs.length - 1;
    const canBack = tabIdx > 0;
    const canFwd = tabIdx < last;
    const leftOk = rtl ? canFwd : canBack;
    const rightOk = rtl ? canBack : canFwd;
    return tidy([
      ...(!notSession(id) && ws.myRole !== 'viewer'
        ? [{ label: 'Rename', icon: 'edit', action: () => startRename(id) } as MenuItem]
        : []),
      ...(!notSession(id)
        ? [{ label: 'Share…', icon: 'share', action: () => (shareSessionId = id) } as MenuItem]
        : []),
      ...(id === DB_PANE_ID
        ? popoutItems('database', 'Database')
        : notSession(id) ? [] : popoutItems(`agents/${id}`, ws.getSession(id)?.title)),
      ...(leftOk || rightOk
        ? [
            { separator: true } as MenuItem,
            ...(leftOk ? [{ label: 'Move left', hint: '⌥⇧←', action: () => moveTab(id, rtl ? 1 : -1) } as MenuItem] : []),
            ...(rightOk ? [{ label: 'Move right', hint: '⌥⇧→', action: () => moveTab(id, rtl ? -1 : 1) } as MenuItem] : []),
          ]
        : []),
      { separator: true },
      { label: 'Close tab', icon: 'x', action: () => void ws.requestCloseTab(id) },
      ...(ws.openTabs.length > 1
        ? [{
            label: 'Close others',
            icon: 'x',
            action: () => { if (ws.openTabs.includes(id)) closeMany(ws.openTabs.filter((t) => t !== id)); },
          }]
        : []),
      ...(tabIdx < ws.openTabs.length - 1
        ? [{
            label: 'Close tabs after',
            icon: 'x',
            action: () => {
              const index = ws.openTabs.indexOf(id);
              if (index >= 0) closeMany(ws.openTabs.slice(index + 1));
            },
          }]
        : []),
      ...(ws.openTabs.length > 1
        ? [{
            label: 'Close all tabs',
            icon: 'x',
            action: () => { if (ws.openTabs.includes(id)) closeMany([...ws.openTabs]); },
          }]
        : []),
      ...(ws.recentlyClosed.length > 0
        ? [{ label: 'Reopen closed tab', icon: 'refresh', action: () => ws.reopenClosedTab() }]
        : []),
      ...(!notSession(id) ? sessionRows(id) : []),
      { separator: true },
      { label: 'New session…', icon: 'plus', action: () => (ui.newSessionOpen = true) },
      {
        label: ws.viewMode === 'tiled' ? 'Switch to tabbed view' : 'Switch to tiled view',
        icon: ws.viewMode === 'tiled' ? 'square' : 'grid',
        action: () => ws.setViewMode(ws.viewMode === 'tiled' ? 'tabs' : 'tiled'),
      },
    ]);
  }

  // One session vocabulary (lib/status.ts): the tab's dot/↻ and tooltip line
  // come from `sessionState` — the same state the sidebar row shows. A stale
  // events socket stops the working pulse ("Reconnecting…").
  function tabState(id: string): SessionStateInfo {
    const s = ws.getSession(id);
    return sessionState(s, ws.statusMap[id] ?? 'idle', needsYou(id), { stale: events.state !== 'connected' });
  }
  function isResumable(id: string): boolean {
    return !notSession(id) && tabState(id).resumable;
  }

  // A tab "needs you" when its session is blocked on operator input — distinct
  // from idle. Cleared by the store when the session is opened / fed input.
  function needsYou(id: string): boolean {
    return id !== DB_PANE_ID && (ws.needsYou[id] === true || rt?.get(id)?.status === 'awaiting_permission');
  }

  function startRename(id: string): void {
    if (ws.myRole === 'viewer' || notSession(id)) return;
    renamingId = id;
    draft = title(id);
    renameError = '';
    renameSaving = null;
  }

  function focusTab(id: string): void {
    void tick().then(() =>
      tabsEl?.querySelector<HTMLElement>(`[data-tab-id="${CSS.escape(id)}"] .tab-main`)?.focus(),
    );
  }
  function cancelRename(): void {
    const id = renamingId;
    renamingId = null;
    renameError = '';
    renameSaving = null;
    if (id) focusTab(id);
  }
  async function commitRename(fromBlur = false): Promise<void> {
    const id = renamingId;
    if (!id || renameSaving) return;
    const activeBefore = ws.activeSessionId;
    const next = draft.trim();
    if (!next || next === title(id)) {
      if (fromBlur && renameError) return;
      renamingId = null;
      renameError = '';
      if (!fromBlur && ws.activeSessionId === activeBefore) focusTab(id);
      return;
    }
    const request = {};
    renameSaving = request;
    renameError = '';
    try {
      await ws.renameSession(id, next);
      if (renameSaving === request && renamingId === id) {
        const wrap = renameInputEl?.closest('.tab-rename-wrap') ?? null;
        const activeEl = typeof document !== 'undefined' ? document.activeElement : null;
        const keepFocus = !fromBlur && ws.activeSessionId === activeBefore && (
          activeEl === null || activeEl === document.body || (wrap !== null && wrap.contains(activeEl))
        );
        renamingId = null;
        renameError = '';
        if (keepFocus) focusTab(id);
      }
    } catch (e) {
      if (renameSaving === request && renamingId === id) {
        renameError = loadErrorText(e);
        if (!fromBlur && ws.activeSessionId === activeBefore) {
          void tick().then(() => {
            renameInputEl?.focus();
            renameInputEl?.select();
          });
        }
      }
    } finally {
      if (renameSaving === request) renameSaving = null;
    }
  }

  /** Drop leading, trailing and doubled separators — rows above are
   *  conditional (the DB pane has no Rename/Share; the web build no pop-out). */
  function tidy(items: MenuItem[]): MenuItem[] {
    const out: MenuItem[] = [];
    for (const it of items) {
      if (it.separator && (out.length === 0 || out[out.length - 1].separator)) continue;
      out.push(it);
    }
    while (out.length > 0 && out[out.length - 1].separator) out.pop();
    return out;
  }

  // The SESSION rows of the tab menu — the same verbs, words and order as the
  // pane ⋯ menu and the sidebar row (Rename · Share… · Restart · Archive ·
  // Delete), so a session means the same thing wherever it is right-clicked.
  function sessionRows(id: string): MenuItem[] {
    const s = ws.getSession(id);
    if (!s || !ws.canEditSession(s)) return [];
    const st = ws.statusMap[id] ?? s.status;
    return [
      { separator: true },
      ...(s.kind === 'agent' && (st === 'running' || st === 'working')
        ? [{ label: 'Restart session', icon: 'refresh', action: () => void ws.requestRestart(id) } as MenuItem]
        : []),
      ...(!s.archived
        ? [{ label: 'Archive', icon: 'archive', action: () => void archiveTab(id) } as MenuItem]
        : []),
      { label: 'Delete…', icon: 'trash', danger: true, action: () => void deleteTab(id) },
    ];
  }

  async function archiveTab(id: string): Promise<void> {
    try {
      await ws.requestArchive(id); // confirms first when the agent is mid-turn
    } catch (e) {
      toastError('Couldn’t archive the session', e);
    }
  }

  // Asks first unless the user chose "Always delete" (ws.requestDeleteSession).
  function deleteTab(id: string): Promise<void> {
    return ws.requestDeleteSession(id);
  }

  // ── Drag-to-reorder tabs ─────────────────────────────────────────────────
  // HTML5 drag: tracks which tab is being dragged (dragId) and which position
  // the tab is being dragged over (dragOverId). On drop we reorder and persist.
  let dragId: string | null = $state(null);
  let dragOverId: string | null = $state(null);

  function onDragStart(e: DragEvent, id: string): void {
    dragId = id;
    e.dataTransfer?.setData('text/plain', id);
    if (e.dataTransfer) e.dataTransfer.effectAllowed = 'move';
  }

  function onDragOver(e: DragEvent, id: string): void {
    // Only accept drags from our own tabs.
    if (!dragId || id === dragId) return;
    e.preventDefault();
    if (e.dataTransfer) e.dataTransfer.dropEffect = 'move';
    dragOverId = id;
  }

  function onDragLeave(id: string): void {
    if (dragOverId === id) dragOverId = null;
  }

  function onDrop(e: DragEvent, id: string): void {
    e.preventDefault();
    if (!dragId || id === dragId) return;
    const targetIdx = ws.openTabs.indexOf(id);
    ws.reorderTab(dragId, targetIdx);
    dragId = null;
    dragOverId = null;
  }

  function onDragEnd(): void {
    dragId = null;
    dragOverId = null;
  }

  // In the side-by-side pane the tab row carries the pane's controls, like a
  // PageHeader does on every other page (lib/stores/embedChrome).
  let barEl: HTMLDivElement | undefined = $state();
  $effect(() => (barEl ? embedChrome.claim(barEl) : undefined));
  const hostsPrimaryPane = $derived(!isEmbedded && isDesktopApp && sidePane.active && !!barEl && embedChrome.owner === barEl);
  const hostsPane = $derived(isEmbedded && !!barEl && embedChrome.owner === barEl);
  // A tablet (design.md §7.12): this strip is the page's one header row, as a
  // PageHeader is elsewhere — the shell bar steps aside, the Side panel button
  // ends the row and the agent-driving strip sits under it.
  const tabletRow = $derived(!viewport.isDesktop && !isDesktopApp && !isEmbedded);
  const showSideToggle = $derived(
    (!isEmbedded && (viewport.isDesktop || isPopout || !isDesktopApp)) || (isEmbedded && rightPanel.session),
  );
  $effect(() => (barEl && tabletRow ? uiControl.claimBar(barEl) : undefined));
  const hostsBar = $derived(!!barEl && uiControl.barOwner === barEl);
  /** Tiled → the free layout: the tiles in their current order as an equal grid. */
  function freeLayout(): void {
    const tiles = applyTileOrder([...ws.mainSessions, ...ws.threadPanes.map((id) => ({ id, thread: true as const }))], layout.tileOrder);
    layout.layoutSessions(tiles.map((s) => ('thread' in s ? threadRef : sessionRef)(s.id)), 'grid');
    ws.setViewMode('tabs');
  }
</script>

<!-- The bar's empty space is a pointer-only window-drag region (presentation);
     every tab inside is its own button. -->
<div
  bind:this={barEl}
  role="presentation"
  class="tabbar chrome-material"
  class:desktop-pad={(isDesktopApp && !isEmbedded && !ui.railExpanded && !(sidePane.showing && sidePane.placement === 'leading')) ||
    (hostsPane && embedChrome.padTraffic)}
  data-otto-drag-region
  onmousedown={startWindowDrag}
>
  <!-- The strip is Agents' page header row (design.md §7.3, §7.12): "Show
       Sessions" at its start while the list pane is hidden; on a tablet the
       Side panel button at its end (the shell bar steps aside). -->
  <HeaderChrome part="lead" show={pageNav.show} />
  <!-- The strip only with two or more tabs in the tabbed view (A3): one tab
       repeats the pane's own header, and the tiled grid shows every tab. -->
  <div class="tabs" class:fade-start={fadeStart} class:fade-end={fadeEnd} bind:this={tabsEl} onscroll={measureOverflow} onwheel={onTabsWheel} role="tablist" aria-label="Session tabs">
    {#each stripTabs as id, tabIdx (id)}
      <!-- The tab is the main <button role="tab">; the × is its SIBLING (a
           button inside a tab is a nested control screen readers can't
           reach). The wrapper only draws the shared chrome. -->
      <div
        class="tab"
        role="presentation"
        class:active={ws.activeSessionId === id}
        class:resumable={isResumable(id)}
        class:needs-you={needsYou(id)}
        class:unread={ws.unread[id] === true}
        class:drag-over={dragOverId === id}
        data-tab-id={id}
      >
        {#if renamingId === id}
          <div class="tab-rename-wrap">
            <input dir="auto"
              bind:this={renameInputEl}
              class="tab-rename"
              class:has-error={!!renameError}
              bind:value={draft}
              disabled={!!renameSaving}
              use:focusOnMount
              aria-label="Session name"
              aria-invalid={renameError ? 'true' : undefined}
              title={renameError || undefined}
              oninput={() => { if (renameError) renameError = ''; }}
              onblur={(e) => {
                if (renameError) return;
                const wrap = (e.currentTarget as HTMLElement).closest('.tab-rename-wrap');
                if (wrap?.contains(e.relatedTarget as Node | null)) return;
                void commitRename(true);
              }}
              onkeydown={(e) => {
                if (e.isComposing || e.keyCode === 229) return;
                if (e.key === 'Enter') { e.preventDefault(); void commitRename(false); }
                else if (e.key === 'Escape') { e.preventDefault(); cancelRename(); }
              }}
            />
            {#if renameError}
              <span class="tab-rename-err" use:announceShown={{ text: `Couldn’t rename: ${renameError}`, assertive: true }} title={renameError}>Failed</span>
              <button
                type="button"
                class="tab-rename-retry"
                disabled={!!renameSaving}
                onmousedown={(e) => e.preventDefault()}
                onclick={() => void commitRename(false)}
                title={`Save rename again (${renameError})`}
                aria-label="Retry rename"
              >
                <Icon name="refresh" size={12} />
              </button>
            {/if}
          </div>
        {:else}
          <button use:rowMenu
            class="tab-main"
            role="tab"
            aria-selected={ws.activeSessionId === id}
            tabindex={ws.activeSessionId === id ? 0 : -1}
            draggable={id !== DB_PANE_ID}
            aria-keyshortcuts="Alt+Shift+ArrowLeft Alt+Shift+ArrowRight Backspace Delete"
            onclick={() => activate(id)}
            onkeydown={(e) => onTabKeydown(e, id)}
            ondblclick={() => startRename(id)}
            ondragstart={(e) => onDragStart(e, id)}
            ondragover={(e) => onDragOver(e, id)}
            ondragleave={() => onDragLeave(id)}
            ondrop={(e) => onDrop(e, id)}
            ondragend={onDragEnd}
            onauxclick={(e) => {
              if (e.button === 1) {
                e.preventDefault();
                void ws.requestCloseTab(id);
              }
            }}
            oncontextmenu={(e) => ctxMenu.show(e, tabMenu(id, tabIdx))}
          >
            {#if id === DB_PANE_ID}
              <Icon name="db" size={12} />
            {:else if isResumable(id)}
              {@const st = tabState(id)}
              <span class="susp-dot" role="img" aria-label={st.label} title={st.hint}>
                <Icon name="refresh" size={12} />
              </span>
            {/if}
            <span class="tab-title" title={tabTooltip(id)}>{title(id)}</span>
            <!-- A word only when the tab wants you (the pane header says the rest; no bare dots). -->
            {#if needsYou(id)}
              <span class="tab-word needs" title="Waiting on you">Needs you</span>
            {:else if ws.unread[id] === true && ws.activeSessionId !== id}
              {@const quiet = tabState(id).label === 'Quiet'}
              <span class="tab-word" title={quiet ? 'Went quiet since you last looked' : 'Finished since you last looked'}>{statusWord('done', { quiet })}</span>
            {/if}
          </button>
        {/if}
        <button
          class="tab-close reveal-on-hover"
          tabindex={ws.activeSessionId === id ? 0 : -1}
          onclick={() => void ws.requestCloseTab(id)}
          aria-label="Close {title(id)}"
          title={ws.closeTabTitle(id)}
        >
          <Icon name="x" size={12} />
        </button>
      </div>
    {/each}
  </div>
  {#if overflowing && stripTabs.length}
    <button
      type="button"
      class="icon-btn new-tab"
      aria-haspopup="menu"
      aria-label="All open tabs ({ws.openTabs.length})"
      title="All open tabs ({ws.openTabs.length})"
      onclick={(e) => openOverflowMenu(e.currentTarget)}
    >
      <Icon name="chevronDown" size={12} />
    </button>
  {/if}
  <div class="view-toggle" role="group" aria-label="View mode">
    <button
      class:active={ws.viewMode === 'tabs'}
      aria-pressed={ws.viewMode === 'tabs'}
      onclick={() => ws.setViewMode('tabs')}
      title="Tabbed view"
      aria-label="Tabbed view"
    >
      <Icon name="stop" size={12} />
    </button>
    <button
      class:active={ws.viewMode === 'tiled'}
      aria-pressed={ws.viewMode === 'tiled'}
      onclick={() => ws.setViewMode('tiled')}
      title="Tiled view"
      aria-label="Tiled view"
    >
      <Icon name="grid" size={12} />
    </button>
    <!-- The free layout's presets act on the whole canvas, so they live with its view control, not in a pane's ⋯. -->
    {#if ws.viewMode === 'tabs' && layout.panes.length > 1}
      <button aria-haspopup="menu" onclick={(e) => ctxMenu.showAt(e.currentTarget, presetItems())} title="Arrange the panes: columns, rows, grid…" aria-label="Arrange panes" data-testid="arrange-panes">
        <Icon name="split" size={12} />
      </button>
    {:else if ws.viewMode === 'tiled' && ws.mainSessions.length + ws.threadPanes.length > 1}
      <!-- Tiles → the split tree in their current order (every edge a gutter, panes nestable). -->
      <button onclick={freeLayout} title="Free layout: every pane edge resizable, panes nestable, presets under Arrange panes" aria-label="Free layout" data-testid="tiled-free-layout">
        <Icon name="split" size={12} />
      </button>
    {/if}
  </div>
  <button
    class="icon-btn new-tab"
    onclick={() => (ui.newSessionOpen = true)}
    title="New session" aria-keyshortcuts="Meta+T"
    aria-label="New session"
  >
    <Icon name="plus" size={13} />
  </button>
  {#if hostsPane}<PaneControls />{:else if hostsPrimaryPane}<PaneControls pane="primary" />{/if}
  {#if showSideToggle}<HeaderChrome part="trail" />{/if}
</div>
{#if hostsBar}<AgentDrivingBar />{/if}

<style>
  .tabbar { display: flex; align-items: center; gap: 4px; block-size: var(--chrome-row-h); padding-inline: 8px; border-block-end: 1px solid var(--separator); flex-shrink: 0; font-variant-numeric: tabular-nums; }
  .tabbar.desktop-pad { padding-inline-start: 84px; }
  .tabbar > :global(.icon-btn) { inline-size: var(--chrome-control-h); block-size: var(--chrome-control-h); }
  .tabs { display: flex; align-items: center; gap: 2px; overflow-x: auto; scrollbar-width: none; flex: 1; min-width: 0; height: 100%; padding: 4px 0; }
  .tabs::-webkit-scrollbar { display: none; }
  /* Logical start/end overflow fades — only the scrolled side fades. */
  .tabs.fade-start { mask-image: linear-gradient(to right, transparent 0, var(--text) 14px); }
  .tabs.fade-end { mask-image: linear-gradient(to right, var(--text) calc(100% - 14px), transparent); }
  :global([dir='rtl']) .tabs.fade-start { mask-image: linear-gradient(to left, transparent 0, var(--text) 14px); }
  :global([dir='rtl']) .tabs.fade-end { mask-image: linear-gradient(to left, var(--text) calc(100% - 14px), transparent); }
  .tabs.fade-start.fade-end { mask-image: linear-gradient(to right, transparent 0, var(--text) 14px, var(--text) calc(100% - 14px), transparent 100%); }
  .tab { display: flex; align-items: center; gap: 4px; block-size: var(--chrome-control-h); padding-block: 0; padding-inline: 0 6px; border-radius: var(--radius-s); border: 1px solid transparent; color: var(--text-dim); font-size: var(--fs-s); cursor: pointer; white-space: nowrap; transition: background var(--dur-fast) var(--ease-out), color var(--dur-fast) var(--ease-out); max-width: 200px; flex-shrink: 0; }
  .tab:hover { background: var(--hover); }
  .tab.active { background: var(--sel-fill); border-color: var(--separator); color: var(--text); }
  .tab.resumable:not(.active) { opacity: 0.74; }
  .tab.resumable:not(.active):hover { opacity: 1; }
  .tab.drag-over { border-color: var(--accent); }
  .tab.needs-you:not(.active) { border-color: color-mix(in srgb, var(--warning) 45%, transparent); color: var(--text); }
  .tab-word { flex-shrink: 0; font-size: var(--fs-xs); color: var(--text-dim); }
  .tab-word.needs { color: var(--warning); font-weight: 600; }
  .susp-dot { display: grid; place-items: center; width: 9px; height: 9px; flex-shrink: 0; color: var(--text-dim); }
  .tab-title { flex: 1 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; }
  .tab-close { display: grid; place-items: center; width: 16px; height: 16px; border: none; border-radius: var(--radius-s); background: transparent; color: var(--text-dim); cursor: pointer; transition: opacity var(--dur-fast) var(--ease-out), background var(--dur-fast) var(--ease-out); flex-shrink: 0; }
  .tab.active .tab-close { opacity: 1; }
  @media (pointer: coarse) {
    .tab-close { position: relative; }
    .tab-close::after { content: ''; position: absolute; inset: -10px; }
    .view-toggle button { position: relative; }
    .view-toggle button::after { content: ''; position: absolute; inset-block: -7px; inset-inline: -5px; }
  }
  .tab-main { display: flex; align-items: center; gap: 8px; flex: 1 1 auto; min-width: 0; height: 100%; padding-block: 0; padding-inline: 10px 2px; border: none; border-radius: var(--radius-s); background: transparent; color: inherit; font: inherit; cursor: pointer; white-space: nowrap; }
  .tab-main:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .tab:has(.tab-rename) { max-width: 340px; padding-inline-start: 10px; gap: 8px; }
  .tab-rename-wrap { display: inline-flex; align-items: center; gap: 4px; min-width: 0; }
  .tab-rename-err { font-size: var(--fs-xs); color: var(--danger); font-weight: 500; flex-shrink: 0; }
  .tab-rename-retry { display: inline-grid; place-items: center; border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface-2); color: var(--accent-text); width: 20px; height: 20px; padding: 0; cursor: pointer; flex-shrink: 0; }
  .tab-rename-retry:hover:not(:disabled) { background: var(--hover); }
  .tab-rename-retry:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -1px; }
  .tab-close:focus-visible { outline: 1px solid var(--accent-text); }
  .tab.unread:not(.active) { color: var(--text); }
  .tab-close:hover { background: color-mix(in srgb, var(--text-dim) 22%, transparent); color: var(--text); }
  .new-tab { flex-shrink: 0; }
  .tab-rename { font-size: var(--fs-s); background: var(--surface-2); border: 1px solid var(--accent); border-radius: var(--radius-s); color: var(--text); padding: 0 6px; max-width: 150px; outline: none; }
  .tab-rename.has-error { border-color: var(--danger); }
  .tab-rename:focus { border-color: var(--accent-text); box-shadow: 0 0 0 3px var(--accent-soft-strong); }
  .tab-rename.has-error:focus { border-color: var(--danger); box-shadow: 0 0 0 3px var(--danger-soft); }
  .view-toggle { display: flex; flex-shrink: 0; block-size: var(--chrome-control-h); padding: 2px; gap: 2px; border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface-2); }
  .view-toggle button { display: grid; place-items: center; inline-size: 26px; border: 0; border-radius: var(--radius-s); background: transparent; color: var(--text-dim); cursor: pointer; transition: background var(--dur-fast) var(--ease-out), color var(--dur-fast) var(--ease-out); }
  .view-toggle button:hover { background: var(--hover); color: var(--text); }
  .view-toggle button.active { background: var(--sel-fill); box-shadow: var(--sel-edge); color: var(--text); }
</style>

{#if shareSessionId}
  <!-- Loaded on first use: it bundles the QR encoder (not shell code). -->
  {@const id = shareSessionId}
  <LazyMount lazy={ShareModalChunk} what="the share dialog" quiet onerror={() => (shareSessionId = null)} props={{ sessionId: id, onclose: () => (shareSessionId = null) }} />
{/if}
