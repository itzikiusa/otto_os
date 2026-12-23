<script lang="ts">
  import { createRafCoalescer } from '../../../lib/rafCoalesce';
  // GoLand-style Multi-Tab Bar (locked height, CLS = 0): Back/Forward cursor history,
  // smart middle-ellipsis + parent-folder disambiguation, dirty dot / pin / read-only lock,
  // Local History / Git context items, overflow tabs picker, and Split Right / Down controls.
  // A WAI-ARIA tablist (roving tabindex, ←/→, Delete closes the focused tab); the active tab
  // is scrolled into view; a preview tab (italic) is kept open by a double-click.
  import { rightPanel } from '../../../lib/stores/rightPanel.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import { rowMenu } from '../../../lib/rowMenu';
  import { onTabKey } from '../../../lib/tabKeys';
  import { ide, ideBasename, type IdeOpenTab } from '../ideStore.svelte';
  import { projectSecurity } from '../security/projectSecurity.svelte';
  import {
    canIdeNavigateBack,
    canIdeNavigateForward,
    flushAutoLocalHistorySnapshot,
    formatIdeTabDisplayName,
    isIdeTabPinned,
    navigateIdeBack,
    navigateIdeForward,
    navigateIdeHistoryIndex,
    pushIdeNavLocation,
    toggleIdeTabPinned,
  } from './ideEditorStoreBridge.svelte';
  import { followIdeCompactLayout } from './ideEditorChrome.svelte';
  import { ideRevealDelta } from './ideCrumbs';
  import { ideLayout } from '../shell/ideLayout.svelte';
  import { ideKeymapPresetOf, ideShortcutLabel } from '../shell/ideShortcuts';
  import { ideDiskChange } from '../store/ideDiskChange.svelte';
  import { idePhoneChrome } from './idePhoneChrome.svelte';
  import IdePreviewModeToggle from './IdePreviewModeToggle.svelte';

  const IdePhoneTabRowLazy = lazyComponent(() => import('./IdePhoneTabRow.svelte'));

  // Soft wrap + a narrow gutter whenever the IDE is stacked (phone / narrow window).
  followIdeCompactLayout();

  interface Props {
    onsave: (path: string) => void;
  }

  let { onsave }: Props = $props();
  let stripEl = $state<HTMLDivElement | null>(null);
  let dragPath = $state<string | null>(null);
  let dropTargetPath = $state<string | null>(null);
  let canScrollLeft = $state(false);
  let canScrollRight = $state(false);

  const isOverflowing = $derived(canScrollLeft || canScrollRight);

  const diagByPath = $derived.by(() => {
    const map = new Map<string, { errors: number; warnings: number }>();
    const add = (path: string | undefined, severity: string): void => {
      if (!path || (severity !== 'error' && severity !== 'warning')) return;
      const cur = map.get(path) ?? { errors: 0, warnings: 0 };
      if (severity === 'error') cur.errors += 1;
      else cur.warnings += 1;
      map.set(path, cur);
    };
    for (const p of ide.problems) add(p.path, p.severity);
    for (const p of projectSecurity.problems) add(p.path, p.severity);
    return map;
  });

  // O(N) display label map: bucket by basename so unique tabs format in O(1)
  // and only colliding basenames run disambiguation.
  const tabDisplayLabels = $derived.by(() => {
    const byName = new Map<string, IdeOpenTab[]>();
    for (const tab of ide.tabs) {
      let bucket = byName.get(tab.name);
      if (!bucket) {
        bucket = [];
        byName.set(tab.name, bucket);
      }
      bucket.push(tab);
    }
    const labels = new Map<string, string>();
    for (const bucket of byName.values()) {
      for (const tab of bucket) {
        labels.set(tab.path, formatIdeTabDisplayName(tab, bucket));
      }
    }
    return labels;
  });

  function updateScrollShadows(): void {
    const el = stripEl;
    if (!el) {
      canScrollLeft = false;
      canScrollRight = false;
      return;
    }
    const maxScroll = el.scrollWidth - el.clientWidth;
    canScrollLeft = el.scrollLeft > 2;
    canScrollRight = maxScroll - el.scrollLeft > 2;
  }

  // Single ResizeObserver per strip element (not recreated on tab count changes).
  $effect(() => {
    const el = stripEl;
    if (!el) return;
    updateScrollShadows();
    const scheduleShadows = createRafCoalescer(updateScrollShadows);
    const ro = new ResizeObserver(scheduleShadows);
    ro.observe(el);
    return () => { scheduleShadows.cancel(); ro.disconnect(); };
  });

  $effect(() => {
    void ide.tabs.length;
    updateScrollShadows();
  });

  function openNavHistoryMenu(e: MouseEvent, dir: 'back' | 'forward'): void {
    e.preventDefault();
    const hist = ide.navHistory;
    const cur = ide.navIndex;
    const stops: Array<{ idx: number; path: string; line: number; col: number }> = [];
    if (dir === 'back') {
      for (let i = cur - 1; i >= Math.max(0, cur - 15); i--) {
        const s = hist[i];
        if (s) stops.push({ idx: i, path: s.path, line: s.line, col: s.col });
      }
    } else {
      for (let i = cur + 1; i < Math.min(hist.length, cur + 16); i++) {
        const s = hist[i];
        if (s) stops.push({ idx: i, path: s.path, line: s.line, col: s.col });
      }
    }
    if (stops.length === 0) return;
    const items: MenuItem[] = stops.map((s) => ({
      label: `${ideBasename(s.path)}:${s.line}`,
      icon: 'file',
      hint: ide.relativePath(s.path),
      action: () => {
        void navigateIdeHistoryIndex(s.idx);
      },
    }));
    ctxMenu.showAt(e.currentTarget as HTMLElement, items, { align: 'start' });
  }

  rightPanel.inspect('ide', () => ({ kind: 'file', tab: ide.activeTab, project: ide.activeProject?.name ?? ide.target.root }));
  const keymapPreset = $derived(ideKeymapPresetOf(ide.keymapPreset));
  const backTooltip = $derived.by(() => {
    const k = ideShortcutLabel('navigateBack', keymapPreset);
    return k ? `Back (${k})` : 'Back';
  });
  const forwardTooltip = $derived.by(() => {
    const k = ideShortcutLabel('navigateForward', keymapPreset);
    return k ? `Forward (${k})` : 'Forward';
  });

  function onTabDragStart(e: DragEvent, path: string): void {
    dragPath = path;
    if (e.dataTransfer) {
      e.dataTransfer.effectAllowed = 'move';
      e.dataTransfer.setData('text/plain', path);
    }
  }
  function onTabDragOver(e: DragEvent, path: string): void {
    if (!dragPath || dragPath === path) return;
    e.preventDefault();
    if (e.dataTransfer) e.dataTransfer.dropEffect = 'move';
    dropTargetPath = path;
  }
  function onTabDrop(e: DragEvent, path: string): void {
    e.preventDefault();
    const from = dragPath || e.dataTransfer?.getData('text/plain') || null;
    if (from && from !== path) ide.reorderTab(from, path);
    dragPath = null;
    dropTargetPath = null;
  }
  function onTabDragEnd(): void {
    dragPath = null;
    dropTargetPath = null;
  }

  // Opening a file (or the 16th) must not leave its tab off-screen. Scroll only the strip,
  // never its overflow-hidden ancestors (scrollIntoView would nudge those too).
  $effect(() => {
    const path = ide.activePath;
    void ide.tabs.length;
    const strip = stripEl;
    if (!strip || !path) return;
    const raf = requestAnimationFrame(() => {
      const el = strip.querySelector<HTMLElement>('.ide-tab.active');
      if (!el) return;
      const r = el.getBoundingClientRect(), sr = strip.getBoundingClientRect();
      const d = ideRevealDelta(r.left, r.right, sr.left, sr.right);
      if (d !== 0) strip.scrollLeft += d;
    });
    return () => cancelAnimationFrame(raf);
  });

  /** Double-click keeps a preview tab open (VS Code); pinning stays in the tab's menu. */
  function keepTab(path: string): void {
    const t = ide.tabs.find((x) => x.path === path);
    if (t?.preview) t.preview = false;
  }

  // Codex UX #54: Arrow/Home/End navigation activates tabs while keeping focus
  // inside the tab strip; Enter/Space (or pointer click) enters the editor.
  let keepFocusInStrip = false;

  function activateTab(tab: IdeOpenTab, focusEditor: boolean): void {
    if (ide.activePath && ide.activePath !== tab.path) {
      flushAutoLocalHistorySnapshot(ide.activePath);
      pushIdeNavLocation(ide.activePath, ide.cursorInfo.line, ide.cursorInfo.col);
    }
    ide.activePath = tab.path;
    if (focusEditor) {
      queueMicrotask(() => ide.editorHandleForPath(tab.path)?.focus());
    }
  }

  function onTabKeydown(e: KeyboardEvent, tab: IdeOpenTab, pinned: boolean): void {
    if ((e.key === 'Delete' || e.key === 'Backspace') && !e.metaKey && !e.ctrlKey && !e.altKey) {
      e.preventDefault();
      if (pinned) return;
      void ide.closeTab(tab.path).then(() => {
        requestAnimationFrame(() => stripEl?.querySelector<HTMLElement>('.ide-tab.active .ide-tab-btn')?.focus());
      });
      return;
    }
    if ((e.key === 'Enter' || e.key === ' ') && !e.metaKey && !e.ctrlKey && !e.altKey) {
      e.preventDefault();
      activateTab(tab, true);
      return;
    }
    keepFocusInStrip = true;
    try {
      onTabKey(e);
    } finally {
      keepFocusInStrip = false;
    }
  }

  function openTabMenu(e: MouseEvent, tab: IdeOpenTab): void {
    e.preventDefault();
    const el = e.currentTarget instanceof HTMLElement ? e.currentTarget : null;
    const anchor =
      el && (e.detail === 0 || e.type === 'click')
        ? el
        : new MouseEvent('contextmenu', { clientX: e.clientX, clientY: e.clientY });
    void import('./ideEditorActionsLazy').then((m) => m.openIdeTabContextMenu(anchor, tab, onsave));
  }

  function openOverflowTabsMenu(e: MouseEvent): void {
    const anchor = e.currentTarget as HTMLElement | null;
    void import('./ideEditorActionsLazy').then((m) => m.openIdeOverflowTabsMenu(anchor));
  }
</script>

<!-- A phone gets one row: the active file + "N open" + the editor's ⋯ (IdePhoneTabRow);
     on its side that row lives in the page header, and typing may fold it away. -->
{#if ideLayout.stack}
  {#if idePhoneChrome.current.fileRow}<LazyMount lazy={IdePhoneTabRowLazy} what="file switcher" quiet />{/if}
{:else}
<div class="ide-tabs-row reveal-host">
  <div class="ide-tabs-strip-wrap" class:fade-left={canScrollLeft} class:fade-right={canScrollRight}>
  <div class="ide-tabs-strip" role="tablist" aria-label="Open files" bind:this={stripEl} onscroll={updateScrollShadows} data-testid="ide-tabs-strip"><!-- ui-guards: allow: open-file tabs (close ×, dirty dot, pin) are not <Tabs> page views; same keys via onTabKey -->
    {#each ide.tabs as tab (tab.path)}
      {@const isDirty = tab.dirty ?? (tab.content !== tab.savedContent)}
      {@const isActive = tab.path === ide.activePath}
      {@const isPinned = isIdeTabPinned(tab)}
      {@const displayLabel = tabDisplayLabels.get(tab.path) ?? tab.name}
      {@const diag = diagByPath.get(tab.path)}
      {@const hasErr = Boolean(diag && diag.errors > 0)}
      {@const hasWarn = Boolean(diag && !hasErr && diag.warnings > 0)}
      <div
        class="ide-tab"
        class:active={isActive}
        class:preview={tab.preview}
        class:dragging={dragPath === tab.path}
        class:drop-target={dropTargetPath === tab.path}
        draggable="true"
        ondragstart={(e) => onTabDragStart(e, tab.path)}
        ondragover={(e) => onTabDragOver(e, tab.path)}
        ondragleave={() => { if (dropTargetPath === tab.path) dropTargetPath = null; }}
        ondrop={(e) => onTabDrop(e, tab.path)}
        ondragend={onTabDragEnd}
        oncontextmenu={(e) => openTabMenu(e, tab)}
        onauxclick={(e) => {
          if (e.button === 1 && !isPinned) {
            e.preventDefault();
            void ide.closeTab(tab.path);
          }
        }}
        use:rowMenu
        role="presentation"
        data-testid="ide-tab-item"
      >
        <button
          type="button"
          class="ide-tab-btn"
          role="tab"
          aria-selected={isActive}
          tabindex={isActive ? 0 : -1}
          aria-keyshortcuts="Delete"
          onkeydown={(e) => onTabKeydown(e, tab, isPinned)}
          onclick={() => activateTab(tab, !keepFocusInStrip)}
          ondblclick={() => keepTab(tab.path)}
          title={`${ide.relativePath(tab.path)}${tab.preview ? ' (preview — double-click to keep open)' : ''}${tab.readOnly ? ' (read-only)' : ''}${isDirty ? ' (unsaved)' : ''}${diag ? ` · ${diag.errors ? `${diag.errors} err` : ''}${diag.errors && diag.warnings ? ', ' : ''}${diag.warnings ? `${diag.warnings} warn` : ''}` : ''}`}
        >
          {#if tab.readOnly}<Icon name="lock" size={12} />{/if}
          <span class="ide-tab-label" dir="ltr">{displayLabel}</span>
          {#if hasErr}
            <span class="ide-diag-dot is-err" aria-hidden="true"></span>
          {:else if hasWarn}
            <span class="ide-diag-dot is-warn" aria-hidden="true"></span>
          {/if}
          {#if isDirty}
            <span class="ide-dirty-dot" aria-hidden="true"></span>
          {/if}
          {#if tab.saveError}
            <span class="ide-disk-mark ide-save-failed" title={`Not saved: ${tab.saveError}`} data-testid="ide-tab-not-saved"><Icon name="warning" size={12} /><span class="ide-save-failed-text">Not saved</span></span>
          {/if}
          {#if ideDiskChange.has(tab.path)}
            <span class="ide-disk-mark" title="Changed on disk" data-testid="ide-tab-disk-changed"><Icon name="warning" size={12} /></span>
          {/if}
        </button>
        <button
          type="button"
          class="icon-btn ide-tab-close"
          tabindex={-1}
          aria-hidden="true"
          aria-label={isPinned ? `Unpin ${tab.name}` : `Close ${tab.name}`}
          title={isPinned ? 'Unpin tab' : 'Close tab'}
          onclick={() => (isPinned ? toggleIdeTabPinned(tab.path) : void ide.closeTab(tab.path))}
        >
          <Icon name={isPinned ? 'pin' : 'x'} size={12} />
        </button>
      </div>
    {/each}
  </div>
  </div>

  <div class="ide-tabs-end">
    <div class="ide-nav-btns reveal-on-hover">
      <button
        type="button"
        class="icon-btn"
        aria-label="Navigate back"
        title={`${backTooltip} (right-click for history)`}
        disabled={!canIdeNavigateBack()}
        onclick={() => void navigateIdeBack()}
        oncontextmenu={(e) => openNavHistoryMenu(e, 'back')}
        data-testid="ide-nav-back"
      >
        <Icon name="chevronLeft" size={13} />
      </button>
      <button
        type="button"
        class="icon-btn"
        aria-label="Navigate forward"
        title={`${forwardTooltip} (right-click for history)`}
        disabled={!canIdeNavigateForward()}
        onclick={() => void navigateIdeForward()}
        oncontextmenu={(e) => openNavHistoryMenu(e, 'forward')}
        data-testid="ide-nav-forward"
      >
        <Icon name="chevronRight" size={13} />
      </button>
    </div>
    <IdePreviewModeToggle />
    <button
      type="button"
      class="icon-btn ide-tabs-overflow-btn"
      class:reveal-on-hover={!isOverflowing}
      class:is-overflow={isOverflowing}
      aria-label="All open tabs ({ide.tabs.length})"
      title="All open tabs ({ide.tabs.length})"
      onclick={openOverflowTabsMenu}
      data-testid="ide-tabs-overflow-btn"
    >
      {#if isOverflowing}<span class="ide-tabs-count">{ide.tabs.length}</span>{/if}
      <Icon name="chevronDown" size={13} />
    </button>
    {#if ide.activePath}
      <button
        type="button"
        class="icon-btn reveal-on-hover"
        aria-label="Split editor right"
        title="Split editor right"
        onclick={() => ide.activePath && ide.openInSplit(ide.activePath, 'right')}
        data-testid="ide-split-right-btn"
      >
        <Icon name="split" size={13} />
      </button>
      <button
        type="button"
        class="icon-btn reveal-on-hover"
        aria-label="Split editor down"
        title="Split editor down"
        onclick={() => ide.activePath && ide.openInSplit(ide.activePath, 'down')}
        data-testid="ide-split-down-btn"
      >
        <Icon name="unified" size={13} />
      </button>
    {/if}
    {#if ide.splitPath}
      <button
        type="button"
        class="icon-btn"
        aria-label="Close split editor"
        title="Close split editor"
        onclick={() => ide.closeSplit()}
      >
        <Icon name="minimize" size={13} />
      </button>
    {/if}
  </div>
</div>
{/if}

<style>
  .ide-tabs-row {
    display: flex; align-items: center; flex: 1 1 0; block-size: var(--ide-tab-h, 34px);
    background: var(--surface); border-block-end: 1px solid var(--border); min-inline-size: 0; overflow: hidden;
  }
  .ide-nav-btns { display: inline-flex; align-items: center; gap: var(--sp-1); flex-shrink: 0; }
  .ide-tabs-strip-wrap {
    position: relative; flex: 1; align-self: stretch; min-inline-size: 0; display: flex; align-items: stretch; overflow: hidden;
  }
  .ide-tabs-strip-wrap.fade-left::before,
  .ide-tabs-strip-wrap.fade-right::after {
    content: ''; position: absolute; inset-block: 0; inline-size: 16px; pointer-events: none; z-index: 1;
  }
  .ide-tabs-strip-wrap.fade-left::before {
    inset-inline-start: 0;
    background: linear-gradient(to right, var(--surface), transparent);
  }
  .ide-tabs-strip-wrap.fade-right::after {
    inset-inline-end: 0;
    background: linear-gradient(to left, var(--surface), transparent);
  }
  .ide-tabs-strip { flex: 1; min-inline-size: 0; display: flex; align-items: stretch; gap: var(--sp-1); padding: var(--sp-2); overflow-x: auto; scrollbar-width: none; }
  .ide-tabs-strip::-webkit-scrollbar { display: none; }
  .ide-tab {
    display: inline-flex; align-items: center; padding-inline-end: var(--sp-1);
    border-radius: var(--radius-s); flex-shrink: 0; max-inline-size: 240px;
  }
  .ide-tab:hover { background: var(--hover); }
  .ide-tab.active { background: var(--sel-fill); box-shadow: var(--sel-edge); }
  .ide-tab.dragging { opacity: var(--disabled-opacity); }
  .ide-tab.drop-target { box-shadow: inset 2px 0 0 var(--accent-solid); }
  .ide-tab.preview .ide-tab-label { font-style: italic; }
  .ide-tab-btn {
    display: inline-flex; align-items: center; gap: var(--sp-2); block-size: 100%; padding-inline: 10px var(--sp-2);
    background: transparent; border: none; color: var(--text-dim); font-size: var(--fs-xs); cursor: pointer; min-inline-size: 0;
  }
  .ide-tab.active .ide-tab-btn { color: var(--text); font-weight: 600; }
  .ide-tab-label { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .ide-diag-dot { inline-size: 6px; block-size: 6px; border-radius: 50%; flex-shrink: 0; }
  .ide-diag-dot.is-err { background: var(--danger); }
  .ide-diag-dot.is-warn { background: var(--warning); }
  .ide-save-failed { color: var(--danger); display: inline-flex; align-items: center; gap: 2px; font-size: var(--fs-xs); }
  .ide-dirty-dot { inline-size: 6px; block-size: 6px; border-radius: 50%; background: var(--accent-solid); flex-shrink: 0; }
  .ide-tabs-overflow-btn.is-overflow { inline-size: auto; padding-inline: var(--sp-2); gap: 2px; }
  .ide-tabs-count { font-size: var(--fs-xs); font-variant-numeric: tabular-nums; font-weight: 600; color: var(--text-dim); }
  .ide-tab-close { opacity: 0; }
  .ide-tab:is(:hover, :focus-within) .ide-tab-close, .ide-tab.active .ide-tab-close { opacity: 1; }
  @media (hover: none) { .ide-tab-close { opacity: 1; } }
  /* A solid sibling, never drawn over the last tab. */
  .ide-tabs-end {
    display: flex; align-items: center; gap: var(--sp-1); padding-inline: var(--sp-2); flex-shrink: 0;
    background: var(--surface);
  }
  .ide-disk-mark { display: inline-flex; color: var(--warning); flex-shrink: 0; }
  /* A touch tablet keeps the workbench: finger-sized tabs and controls (the halo in
     app.css brings 24 px icons to the 36 px floor; tabs grow to 40). */
  @media (pointer: coarse) {
    .ide-tabs-row { block-size: 40px; }
    .ide-tab-close { min-inline-size: 32px; }
    .ide-nav-btns, .ide-tabs-end { gap: var(--sp-2); }
  }
</style>
