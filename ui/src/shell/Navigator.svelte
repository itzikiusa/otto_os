<script lang="ts">
  import { rowMenu } from '../lib/rowMenu';
  import { newScratchSession } from './workspaceActions';
  // Expanded 240px navigator: workspace switcher, quick jump, pinned Now block,
  // Favorites, the other sections (one line each until opened), and one footer row.
  import { foldedFact, navFact, type NavFact } from '../lib/navFact';
  import NavFactMark from './NavFactMark.svelte';
  import { SidebarDrag } from './sidebarDrag.svelte';
  import { sectionStartsOpen } from '../lib/sidebarMore';
  import Badge from '../lib/components/Badge.svelte';
  import NavWorkspace from './NavWorkspace.svelte';
  import NavNowSlot from './NavNowSlot.svelte';
  import NavFoot from './NavFoot.svelte';
  import { navUsage } from '../lib/stores/navUsage.svelte';
  import Icon from '../lib/components/Icon.svelte';
  import NotificationBell from './NotificationBell.svelte';
  import { router } from '../lib/router.svelte';
  import { navPending } from '../lib/navPending.svelte';
  import { ui, RAIL_MIN, RAIL_MAX } from '../lib/stores/ui.svelte';
  import { paneResizer, pxWide, RESIZE_TITLE } from '../lib/paneResizer';
  import { startMouseDrag } from '../lib/dragCursor';
  import { ws } from '../lib/stores/workspace.svelte';
  import { auth } from '../lib/stores/auth.svelte';
  import { plugins } from '../lib/stores/plugins.svelte';
  import { ctxMenu, type MenuItem } from '../lib/contextmenu.svelte';
  import { sidePane, splitMenuItems, navClick, SPLIT_HINT } from '../lib/stores/sidePane.svelte';
  import { viewport } from '../lib/stores/viewport.svelte';
  import { listNav } from '../lib/components/side/listNav';
  import type { Snippet } from 'svelte';
  import { tick, untrack } from 'svelte';
  import {
    FAVORITES_ID,
    activeNavId,
    availableModules,
    moveAmong,
    moveWithinGroup,
    reorderAmong,
    moduleHome,
    resolveGroupOrder,
    resolveOrder,
    sidebarSections,
    agentsLast,
    visibleOrder,
    type SidebarModule,
    type SidebarSection,
  } from '../lib/sidebar';

  const SNAP_COLLAPSE_PX = 125;

  let { extras }: { extras?: Snippet } = $props();

  // Drag-to-resize from inline-end edge; dragging past <125px snaps to Rail on release
  // while preserving the previous expanded width.
  let resizing = $state(false);
  let snapCollapse = $state(false);
  function startResize(e: MouseEvent): void {
    resizing = true;
    snapCollapse = false;
    const startX = e.clientX;
    const startW = ui.railWidth;
    let rawW = startW;
    const rtl = typeof document !== 'undefined' && getComputedStyle(document.documentElement).direction === 'rtl';
    startMouseDrag(e, {
      onMove: (ev) => {
        rawW = startW + (rtl ? startX - ev.clientX : ev.clientX - startX);
        snapCollapse = rawW < SNAP_COLLAPSE_PX;
        ui.setRailWidth(rawW, false);
      },
      onEnd: () => {
        resizing = false;
        const shouldCollapse = snapCollapse;
        snapCollapse = false;
        if (shouldCollapse) {
          ui.setRailWidth(startW);
          ui.toggleRail();
        } else {
          ui.setRailWidth(ui.railWidth);
        }
      },
    });
  }

  // ── Module list ─────────────────────────────────────────────────────────
  const pluginEntries = $derived(
    plugins.navigation((slug) => auth.canPlugin(slug, 'view')),
  );
  const resolved = $derived(
    resolveOrder(availableModules((f) => auth.can(f, 'view'), pluginEntries), ui.sidebarOrder),
  );
  const visible = $derived(visibleOrder(resolved, ui.sidebarHidden));
  const navList = $derived(ui.sidebarEditMode ? resolved : visible);
  const sections = $derived(sidebarSections(navList, ui.sidebarFavorites, ui.sidebarGroupOrder));
  const favIds = $derived(sections[0]?.group.id === FAVORITES_ID ? sections[0].modules.map((m) => m.id) : []);
  const favSet = $derived(new Set(favIds));
  const hiddenSet = $derived(new Set(ui.sidebarHidden));
  const hiddenCount = $derived(resolved.filter((m) => hiddenSet.has(m.id)).length);
  const isFav = (id: string): boolean => favSet.has(id);
  const isHidden = (id: string): boolean => hiddenSet.has(id);

  const activeId = $derived(activeNavId(router.parts));
  const isActive = (id: string): boolean => activeId === id;
  type DrawnSection = SidebarSection & { rest: SidebarModule[] };
  // Each section with the pages not used lately apart (lib/sidebarMore.ts).
  const drawn = $derived<DrawnSection[]>(ui.sidebarEditMode ? sections.map((s) => ({ ...s, rest: [] })) : navUsage.fold(sections));
  /** Favorites on top: the other sections stand under "Everything else". */
  const pinsOnTop = $derived(favIds.length > 0);
  const activeGroup = $derived.by(() => {
    if (favSet.has(activeId) && resolved.some((m) => m.id === activeId)) return FAVORITES_ID;
    return resolved.find((m) => m.id === activeId)?.group ?? null;
  });
  /** The page on screen is one that folds inside its section. */
  const activeInRest = $derived(drawn.some((s) => s.group.id === activeGroup && s.rest.some((m) => m.id === activeId)));
  const names = (mods: SidebarModule[]): string => mods.map((m) => m.label.replace(/ \(Beta\)$/, '')).join(', ');

  function rowTitle(m: SidebarModule, b: NavFact | null): string {
    return `${m.label}${b ? ` · ${b.title}` : ''}${sidePane.supported ? ` — ${SPLIT_HINT}` : ''}`;
  }

  // ── Section fold state ──────────────────────────────────────────────────
  $effect(() => {
    const g = activeGroup;
    const inRest = activeInRest;
    if (g) untrack(() => {
      ui.setSidebarGroupCollapsed(g, false);
      if (inRest && !pinsOnTop) navUsage.setMore(g, true);
    });
  });
  const sectionPinned = (sec: SidebarSection): boolean => ui.sidebarEditMode || sec.group.id === activeGroup;
  function sectionOpen(sec: DrawnSection): boolean {
    if (sectionPinned(sec)) return true;
    const id = sec.group.id;
    if (id === FAVORITES_ID) return !ui.sidebarCollapsedGroups.includes(id);
    return sectionStartsOpen({ id, shown: sec.modules.length, favorites: pinsOnTop, collapsed: ui.sidebarCollapsedGroups, opened: ui.sidebarOpenedGroups });
  }
  /** The unused pages keep a line of their own inside an open section, except
   *  under Favorites or where nothing else is in it: opening it shows them all. */
  const restFolds = (sec: DrawnSection): boolean => !pinsOnTop && sec.modules.length > 0 && sec.rest.length > 0;
  function sectionRows(sec: DrawnSection): SidebarModule[] {
    if (ui.sidebarEditMode || sec.group.id === FAVORITES_ID) return sec.modules;
    return agentsLast(restFolds(sec) ? sec.modules : [...sec.modules, ...sec.rest]);
  }

  // ── Scroll-aware edge masks + keep active row in view ───────────────────
  let scrollEl = $state<HTMLDivElement>();
  let canScrollTop = $state(false);
  let canScrollBottom = $state(false);
  function syncScrollMasks(): void {
    const el = scrollEl;
    if (!el) return;
    canScrollTop = el.scrollTop > 2;
    canScrollBottom = el.scrollHeight - el.clientHeight - el.scrollTop > 2;
  }
  $effect(() => {
    const el = scrollEl;
    if (!el) return;
    syncScrollMasks();
    const ro = new ResizeObserver(syncScrollMasks);
    ro.observe(el);
    if (el.firstElementChild) ro.observe(el.firstElementChild);
    return () => ro.disconnect();
  });
  $effect(() => {
    void router.parts.join('/');
    void ws.activeSessionId;
    const el = scrollEl;
    if (!el) return;
    void tick().then(() => {
      el.querySelector<HTMLElement>('.nav-item.active')?.scrollIntoView({ block: 'nearest' });
      syncScrollMasks();
    });
  });

  // Escape exits customize mode cleanly.
  function onWinKey(e: KeyboardEvent): void {
    if (e.key === 'Escape' && ui.sidebarEditMode && !ui.overlayOpen && !ctxMenu.open) { e.preventDefault(); ui.sidebarEditMode = false; }
  }
  function showAllHidden(): void { for (const id of [...ui.sidebarHidden]) ui.toggleSidebarHidden(id); }

  // ── Reordering ─────────────────────────────────────────────────────────
  const drag = new SidebarDrag(() => ({ favorites: favIds, modules: resolved }));
  /** Any row drags outside Customize too; a phone scrolls instead. */
  const rowProps = (id: string): Record<string, unknown> =>
    ui.sidebarEditMode || viewport.isPhone ? {} : drag.rowProps(id, () => refocus(`[data-nav-id="${CSS.escape(id)}"]`));

  function refocus(selector: string, fallback?: string): void {
    const root = scrollEl;
    if (!root) return;
    void tick().then(() => {
      const el = root.querySelector<HTMLElement>(selector);
      if (el && !(el as HTMLButtonElement).disabled) el.focus();
      else if (fallback) root.querySelector<HTMLElement>(fallback)?.focus();
    });
  }
  const moveBtn = (label: string, dir: 'up' | 'down') => `[aria-label="${CSS.escape(`Move ${label} ${dir}`)}"]`;

  function move(m: SidebarModule, delta: -1 | 1): void {
    if (isFav(m.id)) {
      moveFavorite(m.id, delta, moveBtn(m.label, delta < 0 ? 'up' : 'down'), moveBtn(m.label, delta < 0 ? 'down' : 'up'));
      return;
    }
    const next = moveWithinGroup(resolved, m.id, delta, favIds);
    if (next) ui.setSidebarOrder(next);
    refocus(moveBtn(m.label, delta < 0 ? 'up' : 'down'), moveBtn(m.label, delta < 0 ? 'down' : 'up'));
  }
  function toggleFavorite(id: string): void {
    navUsage.toggleFavorite(id);
    refocus(`[data-testid="sidebar-fav-${CSS.escape(id)}"]`);
  }
  function moveFavorite(id: string, delta: -1 | 1, focusSel?: string, fallback?: string): void {
    drag.moveFavorite(id, delta);
    if (focusSel) refocus(focusSel, fallback);
  }
  // ── Sections: order ─────────────────────────────────────────────────────
  const movableSections = $derived(sections.filter((s) => s.group.id !== FAVORITES_ID).map((s) => s.group.id as string));
  function canMoveSection(id: string, delta: -1 | 1): boolean {
    const i = movableSections.indexOf(id);
    return i >= 0 && i + delta >= 0 && i + delta < movableSections.length;
  }
  function moveSection(id: string, delta: -1 | 1, focusSel?: string, fallback?: string): void {
    const all = resolveGroupOrder(ui.sidebarGroupOrder).map((g) => g.id as string);
    const next = moveAmong(all, id, delta, (g) => movableSections.includes(g));
    if (next) ui.setSidebarGroupOrder(next);
    if (focusSel) refocus(focusSel, fallback);
  }
  const sectionBtn = (label: string, dir: 'up' | 'down') =>
    `[aria-label="${CSS.escape(`Move ${label} section ${dir}`)}"]`;
  let secDragId = $state<string | null>(null);
  let secDragOverId = $state<string | null>(null);
  let secDropSide = $state<'before' | 'after'>('before');
  function onSecDragStart(e: DragEvent, id: string): void {
    secDragId = id;
    e.dataTransfer?.setData('text/plain', `section:${id}`);
    if (e.dataTransfer) e.dataTransfer.effectAllowed = 'move';
  }
  function onSecDragOver(e: DragEvent, id: string): void {
    if (!secDragId || secDragId === id || !movableSections.includes(id)) return;
    e.preventDefault();
    if (e.dataTransfer) e.dataTransfer.dropEffect = 'move';
    secDragOverId = id;
    secDropSide = movableSections.indexOf(secDragId) < movableSections.indexOf(id) ? 'after' : 'before';
  }
  function onSecDrop(e: DragEvent, id: string): void {
    if (!secDragId) return;
    e.preventDefault();
    const from = secDragId;
    secDragId = null;
    secDragOverId = null;
    if (from === id || !movableSections.includes(id)) return;
    const next = reorderAmong(resolveGroupOrder(ui.sidebarGroupOrder).map((g) => g.id as string), from, id);
    if (next) ui.setSidebarGroupOrder(next);
  }
  const area = (id: string): 'favorites' | 'rest' => (id === FAVORITES_ID ? 'favorites' : 'rest');
  function onSectionOver(e: DragEvent, id: string): void {
    if (secDragId) onSecDragOver(e, id);
    else drag.zoneOver(e, area(id), id);
  }
  function onSectionDrop(e: DragEvent, id: string): void {
    if (secDragId) onSecDrop(e, id);
    else drag.zoneDrop(e, area(id));
  }
  function onSectionLeave(id: string): void {
    if (secDragOverId === id) secDragOverId = null;
    drag.zoneLeave(id);
  }
  function onSecDragEnd(): void {
    secDragId = null;
    secDragOverId = null;
  }

  // ── Context menus ───────────────────────────────────────────────────────
  function favoriteMenuItems(m: SidebarModule): MenuItem[] {
    if (!isFav(m.id)) {
      return [{ label: 'Add to Favorites', icon: 'star', action: () => navUsage.addFavorite(m.id) }];
    }
    const i = favIds.indexOf(m.id);
    return [
      { label: 'Remove from Favorites', icon: 'star', action: () => ui.removeSidebarFavorite(m.id) },
      { label: 'Move up', icon: 'arrowUp', hint: '⌥↑', disabled: i <= 0, action: () => moveFavorite(m.id, -1) },
      { label: 'Move down', icon: 'arrowDown', hint: '⌥↓', disabled: i >= favIds.length - 1, action: () => moveFavorite(m.id, 1) },
    ];
  }
  const customizeItem = (): MenuItem => ({
    label: 'Customize sidebar',
    icon: 'edit',
    action: () => (ui.sidebarEditMode = true),
  });
  function splitItems(m: SidebarModule): MenuItem[] {
    const items = splitMenuItems(m.id, m.label);
    return items.length ? [...items, { separator: true }] : [];
  }
  function moduleMenu(e: MouseEvent, m: SidebarModule): void {
    const home: MenuItem = { label: `Open ${m.label} main page`, icon: 'home', action: () => router.go(moduleHome(m.id)) };
    ctxMenu.show(e, [home, { separator: true }, ...splitItems(m), ...favoriteMenuItems(m), { separator: true }, customizeItem()]);
  }
  function sectionMenu(e: MouseEvent, sec: DrawnSection): void {
    const id = sec.group.id;
    const open = sectionOpen(sec);
    const items: MenuItem[] = [
      {
        label: open ? 'Collapse section' : 'Expand section',
        icon: open ? 'chevronRight' : 'chevronDown',
        disabled: sectionPinned(sec),
        action: () => navUsage.setSection(id, !open),
      },
    ];
    if (id !== FAVORITES_ID) {
      items.push(
        { separator: true },
        { label: 'Move section up', icon: 'arrowUp', disabled: !canMoveSection(id, -1), action: () => moveSection(id, -1) },
        { label: 'Move section down', icon: 'arrowDown', disabled: !canMoveSection(id, 1), action: () => moveSection(id, 1) },
      );
    }
    items.push({ separator: true }, customizeItem());
    ctxMenu.show(e, items);
  }
</script>

<svelte:window onkeydown={onWinKey} />

<nav class="navigator sidebar-material" class:resizing class:snap-collapse={snapCollapse} aria-label="Navigator" style:width={viewport.isDesktop ? `${ui.railWidth}px` : undefined}>
  {#if viewport.isDesktop}
  <div
    class="rail-resize"
    role="separator"
    aria-label="Resize the navigator"
    title={`${RESIZE_TITLE} · drag narrow to collapse`}
    use:paneResizer={{ value: ui.railWidth, min: RAIL_MIN, max: RAIL_MAX, onChange: (w) => ui.setRailWidth(w), onReset: () => ui.setRailWidth(240), onDragStart: startResize, text: pxWide }}
  ></div>
  {/if}
  <div class="nav-head">
    {#if !viewport.navDrawer}
    <button
      type="button"
      class="icon-btn nav-back"
      onclick={() => router.back()}
      disabled={!router.canBack}
      title="Go back"
      aria-label="Go back"
      aria-keyshortcuts="Meta+Shift+ArrowLeft"
    >
      <Icon name="chevronLeft" size={16} />
    </button>
    <button
      type="button"
      class="icon-btn"
      onclick={() => router.forward()}
      disabled={!router.canForward}
      title="Go forward"
      aria-label="Go forward"
      aria-keyshortcuts="Meta+Shift+ArrowRight"
    >
      <Icon name="chevronRight" size={16} />
    </button>
    {/if}
    <span class="grow"></span>
    <NotificationBell />
    <button
      type="button"
      class="icon-btn"
      onclick={() => (viewport.navDrawer ? (ui.navDrawerOpen = false) : viewport.isTablet ? viewport.toggleTabletRail(false) : ui.toggleRail())}
      title={viewport.navDrawer ? 'Close Navigator' : 'Collapse sidebar'}
      aria-label={viewport.navDrawer ? 'Close Navigator' : 'Collapse sidebar'}
      aria-keyshortcuts={viewport.navDrawer ? 'Escape' : 'Meta+1'}
    >
      <Icon name={viewport.navDrawer ? 'x' : 'sidebar'} size={16} />
    </button>
  </div>
  <NavWorkspace />
  <button
    type="button"
    class="nav-search"
    onclick={() => { ui.navDrawerOpen = false; ui.openPalette('commands'); }}
    title="Quick jump or run a command (⌘K)"
    aria-keyshortcuts="Meta+K"
    data-testid="nav-quick-jump"
  >
    <Icon name="search" size={16} />
    <span class="grow ellipsis">Quick jump…</span>
    <kbd aria-hidden="true">⌘K</kbd>
  </button>
  <NavNowSlot />
  <div
    class="nav-scroll"
    class:fade-top={canScrollTop}
    class:fade-bottom={canScrollBottom}
    bind:this={scrollEl}
    onscroll={syncScrollMasks}
    use:listNav={{ rows: '.group-head, .nav-item' }}
  >
    <div class="nav-section modules" data-testid="sidebar-modules">
      {#if ui.sidebarEditMode}
        <div class="edit-hint">
          <div class="edit-hint-bar">
            <span class="edit-hint-title">Customize sidebar</span>
          </div>
          <p class="edit-hint-copy">Drag rows or headers (or ⌥↑ / ⌥↓). Star to pin, eye to hide, Esc to finish.</p>
          {#if hiddenCount > 0}
            <div class="edit-hidden-bar">
              <span>{hiddenCount} hidden</span>
              <button type="button" class="edit-link" onclick={showAllHidden}>Show all</button>
            </div>
          {/if}
        </div>
      {/if}
      {#if favIds.length === 0 && (ui.sidebarEditMode || drag.live)}
        <div
          role="presentation"
          class="fav-drop-empty"
          class:over={drag.zone === FAVORITES_ID}
          ondragover={(e) => drag.zoneOver(e, 'favorites', FAVORITES_ID)}
          ondragleave={() => drag.zoneLeave(FAVORITES_ID)}
          ondrop={(e) => drag.zoneDrop(e, 'favorites')}
          data-testid="sidebar-fav-drop"
        >
          <Icon name="star" size={12} />
          <span>{ui.sidebarEditMode ? 'Drop here or star a row to pin to Favorites' : 'Drop here to keep it in Favorites'}</span>
        </div>
      {/if}

      {#each drawn as sec, si (sec.group.id)}
        {@const open = sectionOpen(sec)}
        {@const pinned = sectionPinned(sec)}
        {@const fav = sec.group.id === FAVORITES_ID}
        {@const secMovable = ui.sidebarEditMode && !fav}
        {#if si === 1 && pinsOnTop && !ui.sidebarEditMode}
          <div
            role="presentation"
            class="rest-head"
            class:drop-zone={drag.zone === 'rest'}
            ondragover={(e) => drag.zoneOver(e, 'rest', 'rest')}
            ondragleave={() => drag.zoneLeave('rest')}
            ondrop={(e) => drag.zoneDrop(e, 'rest')}
            data-testid="sidebar-everything-else"
          >Everything else</div>
        {/if}
        <div
          class="nav-group"
          class:favorites={fav}
          class:sec-dragging={secDragId === sec.group.id}
          class:drop-before={secDragOverId === sec.group.id && secDropSide === 'before'}
          class:drop-after={secDragOverId === sec.group.id && secDropSide === 'after'}
          role="group"
          aria-label={sec.group.label}
          data-testid={`sidebar-group-${sec.group.id}`}
          data-open={open}
          class:drop-zone={drag.zone === sec.group.id}
          ondragover={(e) => onSectionOver(e, sec.group.id)}
          ondragleave={() => onSectionLeave(sec.group.id)}
          ondrop={(e) => onSectionDrop(e, sec.group.id)}
        >
          <div
            role="presentation"
            class="group-head-row"
            draggable={secMovable}
            ondragstart={secMovable ? (e) => onSecDragStart(e, sec.group.id) : undefined}
            ondragend={secMovable ? onSecDragEnd : undefined}
          >
            {#if secMovable}
              <span class="grip sec-grip" title="Drag to reorder sections" aria-hidden="true"><Icon name="grip" size={12} /></span>
            {/if}
            <button type="button" use:rowMenu
              class="group-head"
              class:fold-line={!fav}
              class:pinned
              aria-expanded={open}
              onclick={() => !pinned && navUsage.setSection(sec.group.id, !open)}
              oncontextmenu={(e) => sectionMenu(e, sec)}
              title={pinned ? undefined : open ? `Hide ${sec.group.label}` : `Show ${sec.group.label}`}
              data-testid={`sidebar-group-head-${sec.group.id}`}
            >
              {#if !fav && !ui.sidebarEditMode}{@render chevron(open)}{/if}
              <span class="group-label ssh-title">{sec.group.label}</span>
              {#if !open}
                {#if !fav}<span class="group-names ellipsis">{names(sectionRows(sec).concat(restFolds(sec) ? sec.rest : []))}</span>{/if}
                <NavFactMark fact={foldedFact([...sec.modules, ...sec.rest].map((m) => m.id))} />
              {/if}
              {#if fav && !pinned}
                <span class="group-chev reveal-on-hover"><Icon name={open ? 'chevronDown' : 'chevronRight'} size={12} /></span>
              {/if}
            </button>
            {#if secMovable}
              <button
                type="button"
                class="icon-btn move-action reveal-on-hover"
                onclick={() => moveSection(sec.group.id, -1, sectionBtn(sec.group.label, 'up'), sectionBtn(sec.group.label, 'down'))}
                disabled={!canMoveSection(sec.group.id, -1)}
                title="Move section up"
                aria-label={`Move ${sec.group.label} section up`}
              >
                <Icon name="arrowUp" size={12} />
              </button>
              <button
                type="button"
                class="icon-btn move-action reveal-on-hover"
                onclick={() => moveSection(sec.group.id, 1, sectionBtn(sec.group.label, 'down'), sectionBtn(sec.group.label, 'up'))}
                disabled={!canMoveSection(sec.group.id, 1)}
                title="Move section down"
                aria-label={`Move ${sec.group.label} section down`}
              >
                <Icon name="arrowDown" size={12} />
              </button>
            {/if}
          </div>
          {#if open}
            {#each sectionRows(sec) as m, i (m.id)}
              {#if ui.sidebarEditMode}
                {@render editRow(m, i === 0, i === sec.modules.length - 1)}
              {:else if m.id === 'agents'}
                {@render agentsBlock(m)}
              {:else}
                {@render simpleRow(m)}
              {/if}
            {/each}
            {#if restFolds(sec)}
              {@const more = navUsage.more.includes(sec.group.id)}
              <div data-testid={`sidebar-more-${sec.group.id}`}>
                <button
                  type="button"
                  class="group-head fold-line"
                  aria-expanded={more}
                  onclick={() => navUsage.setMore(sec.group.id, !more)}
                  title={more ? 'Show fewer' : `Show ${sec.rest.length} more in ${sec.group.label}`}
                  data-testid={`sidebar-more-toggle-${sec.group.id}`}
                >
                  {@render chevron(more)}
                  <span class="group-label ssh-title">More</span>
                  {#if !more}
                    <span class="group-names ellipsis">{names(sec.rest)}</span>
                    <NavFactMark fact={foldedFact(sec.rest.map((m) => m.id))} />
                  {/if}
                </button>
                {#if more}{#each sec.rest as m (m.id)}{@render simpleRow(m)}{/each}{/if}
              </div>
            {/if}
          {/if}
        </div>
      {/each}
    </div>
  </div>
  <NavFoot {extras} />
</nav>
{#snippet chevron(open: boolean)}
  <span class="group-chev" aria-hidden="true"><Icon name={open ? 'chevronDown' : 'chevronRight'} size={12} /></span>
{/snippet}

{#snippet sideMark(id: string)}
  {#if sidePane.active && sidePane.key === id}
    <span class="side-mark" role="img" title="Open in the side pane" aria-label="Open in the side pane" data-testid={`side-mark-${id}`}>
      <Icon name="columns" size={12} />
    </span>
  {/if}
{/snippet}

{#snippet simpleRow(m: SidebarModule)}
  {@const b = navFact(m.id)}
  <button type="button" use:rowMenu
    class="nav-item t-{m.group}"
    class:active={isActive(m.id)}
    aria-current={isActive(m.id) ? 'page' : undefined}
    class:drop-before={drag.overId === m.id && drag.side === 'before'}
    class:drop-after={drag.overId === m.id && drag.side === 'after'}
    class:dragging={drag.id === m.id}
    data-nav-id={m.id}
    aria-busy={navPending.id === m.id || undefined}
    title={rowTitle(m, b)}
    onclick={(e) => navClick(e, m.id, m.label)}
    oncontextmenu={(e) => moduleMenu(e, m)}
    {...rowProps(m.id)}
  >
    <Icon name={m.icon} size={16} />
    {@render label(m)}
    {@render sideMark(m.id)}
    <NavFactMark fact={b} />
  </button>
{/snippet}

{#snippet editRow(m: SidebarModule, first: boolean, last: boolean)}
  {@const fav = isFav(m.id)}
  <div use:rowMenu
    role="presentation"
    class="edit-row reveal-host t-{m.group}"
    class:hidden-row={isHidden(m.id)}
    class:dragging={drag.id === m.id}
    class:drop-before={drag.overId === m.id && drag.side === 'before'}
    class:drop-after={drag.overId === m.id && drag.side === 'after'}
    draggable={true}
    ondragstart={(e) => drag.start(e, m.id)}
    ondragover={(e) => drag.over(e, m.id)}
    ondragleave={() => drag.leave(m.id)}
    ondrop={(e) => drag.drop(e, m.id)}
    ondragend={() => drag.end()}
    oncontextmenu={(e) => ctxMenu.show(e, favoriteMenuItems(m))}
    onkeydown={(e) => {
      if (!e.altKey || e.metaKey || e.ctrlKey || (e.key !== 'ArrowUp' && e.key !== 'ArrowDown')) return;
      if ((e.key === 'ArrowUp' && first) || (e.key === 'ArrowDown' && last)) return;
      e.preventDefault();
      move(m, e.key === 'ArrowUp' ? -1 : 1);
    }}
    data-testid={`sidebar-edit-row-${m.id}`}
  >
    <span class="grip" title="Drag to reorder" aria-hidden="true"><Icon name="grip" size={14} /></span>
    <Icon name={m.icon} size={16} />
    <span class="grow ellipsis">{m.label}</span>
    <span class="edit-actions">
      <button
        type="button"
        class="icon-btn star-toggle"
        class:on={fav}
        onclick={() => toggleFavorite(m.id)}
        title={fav ? 'Remove from Favorites' : 'Add to Favorites'}
        aria-label={`Favorite ${m.label}`}
        aria-pressed={fav}
        data-testid={`sidebar-fav-${m.id}`}
      >
        <Icon name="star" size={13} />
      </button>
      <button
        type="button"
        class="icon-btn move-action reveal-on-hover"
        onclick={() => move(m, -1)}
        disabled={first}
        title={`Move ${m.label} up`}
        aria-label={`Move ${m.label} up`}
        aria-keyshortcuts="Alt+ArrowUp"
      >
        <Icon name="arrowUp" size={12} />
      </button>
      <button
        type="button"
        class="icon-btn move-action reveal-on-hover"
        onclick={() => move(m, 1)}
        disabled={last}
        title={`Move ${m.label} down`}
        aria-label={`Move ${m.label} down`}
        aria-keyshortcuts="Alt+ArrowDown"
      >
        <Icon name="arrowDown" size={12} />
      </button>
      <button
        type="button"
        class="icon-btn"
        onclick={() => ui.toggleSidebarHidden(m.id)}
        title={isHidden(m.id) ? `Show ${m.label}` : `Hide ${m.label}`}
        aria-label={isHidden(m.id) ? `Show ${m.label}` : `Hide ${m.label}`}
        data-testid={`sidebar-hide-${m.id}`}
      >
        <Icon name={isHidden(m.id) ? 'eyeOff' : 'eye'} size={13} />
      </button>
    </span>
  </div>
{/snippet}

{#snippet label(m: SidebarModule)}
  {#if m.label.endsWith(' (Beta)')}
    <span class="grow ellipsis">{m.label.slice(0, -7)}</span><span class="sr-only"> (</span><Badge variant="outline" label="Beta" /><span class="sr-only">)</span>
  {:else}
    <span class="grow ellipsis">{m.label}</span>
  {/if}
{/snippet}

{#snippet agentsBlock(m: SidebarModule)}
  {@const b = navFact('agents')}
  <div
    class="nav-item-row agents-row"
    class:drop-before={drag.overId === m.id && drag.side === 'before'}
    class:drop-after={drag.overId === m.id && drag.side === 'after'}
    class:dragging={drag.id === m.id}
  >
    <button type="button" use:rowMenu
      class="nav-item t-{m.group}"
      class:active={router.module === 'agents' || router.module === ''}
      aria-current={router.module === 'agents' || router.module === '' ? 'page' : undefined}
      data-nav-id={m.id}
      aria-busy={navPending.id === m.id || undefined}
      title={rowTitle(m, b)}
      onclick={(e) => navClick(e, 'agents', m.label)}
      oncontextmenu={(e) => ctxMenu.show(e, [
        { label: 'New session…', icon: 'plus', action: () => (ui.newSessionOpen = true) },
        { label: 'New session (no workspace)…', icon: 'home', action: newScratchSession },
        { label: 'Add workspace…', icon: 'folder', action: () => (ui.newWorkspaceOpen = true) },
        { separator: true },
        ...splitItems(m),
        ...favoriteMenuItems(m),
        { separator: true },
        customizeItem(),
      ])}
      {...rowProps(m.id)}
    >
      <Icon name="terminal" size={16} />
      <span class="grow ellipsis">Agents</span>
      {@render sideMark('agents')}
      <NavFactMark fact={b} />
    </button>
  </div>
{/snippet}

<style>
  .navigator { --nav-label-inset: 10px; inline-size: 100%; max-inline-size: 100%; min-inline-size: 0; block-size: 100%; display: flex; flex-direction: column; border-inline-end: 1px solid var(--separator); position: relative; font-variant-numeric: tabular-nums; }
  .nav-search, .nav-item, .group-head, .edit-row, .navigator :global(.ws-switch), .navigator :global(.now-h), .navigator :global(.now-row), .navigator :global(.now-more), .navigator :global(.me) { display: flex; align-items: center; justify-content: flex-start; text-align: start; }
  :is(.nav-search, .nav-item, .edit-row) > .grow, .group-label, .navigator :global(.ws-text), .navigator :global(.me-t) { flex: 1; min-width: 0; text-align: start; }
  .navigator :global(.ws-switch) { gap: var(--sp-3); block-size: 40px; margin-block-start: 6px; border: 1px solid var(--separator); border-radius: var(--radius-s); background: transparent; box-shadow: none; transition: background var(--dur-fast) var(--ease-out); }
  .navigator :global(.ws-switch:hover) { background: var(--hover); box-shadow: none; }
  .navigator :global(.ws-tile) { inline-size: var(--sp-8); block-size: var(--sp-8); border-radius: var(--radius-s); box-shadow: none; }
  .navigator :global(.now-h) { padding-inline-start: var(--nav-label-inset); }
  .navigator :global(.me) { padding-inline-start: var(--sp-2); }
  .navigator.snap-collapse { opacity: 0.72; }
  .rail-resize {
    position: absolute;
    inset-inline-end: -3px;
    inset-block: 0;
    inline-size: 7px;
    cursor: col-resize;
    z-index: var(--z-sticky);
    transition: background var(--dur-fast) var(--ease-out);
    transition-delay: 100ms;
  }
  .rail-resize:hover,
  .navigator.resizing .rail-resize {
    background: linear-gradient(to right, transparent 0, var(--accent-line) 45%, var(--accent-line) 55%, transparent 100%);
  }
  .navigator.resizing .rail-resize { transition-delay: 0ms; }
  .nav-head {
    display: flex;
    align-items: center;
    gap: 2px;
    flex-shrink: 0;
    block-size: var(--chrome-row-h);
    padding-inline: 10px 8px; border-block-end: 1px solid var(--separator);
  }
  .nav-head :global(:is(.icon-btn, .bell-btn)) { inline-size: var(--chrome-control-h); block-size: var(--chrome-control-h); }
  .nav-search {
    gap: 10px;
    flex-shrink: 0;
    inline-size: calc(100% - 16px);
    block-size: 30px;
    margin-block: 0 6px;
    margin-inline: 8px;
    padding-inline: 10px 8px;
    border: none;
    border-radius: var(--radius-m);
    background: var(--field-fill);
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-m);
    cursor: pointer;
    transition: background var(--dur-fast) var(--ease-out), color var(--dur-fast) var(--ease-out);
  }
  .nav-search:hover { background: var(--hover); color: var(--text); }
  .nav-search:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .nav-search kbd {
    flex-shrink: 0;
    padding-block: 1px;
    padding-inline: 4px;
    border-radius: var(--radius-s);
    background: color-mix(in srgb, var(--surface) 60%, transparent);
    box-shadow: inset 0 0 0 1px var(--border);
    font-family: var(--font-ui);
    font-size: var(--fs-xs);
    font-weight: 500;
    color: var(--text-dim);
  }
  /* Scroll fade masks only activate when actually scrollable. */
  .nav-scroll {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    contain: paint;
    padding-block: 2px 12px; scroll-padding-block: 16px 20px;
    padding-inline: 8px;
  }
  .nav-scroll.fade-top { mask-image: linear-gradient(to bottom, transparent, var(--bg) 16px); }
  .nav-scroll.fade-bottom { mask-image: linear-gradient(to bottom, var(--bg) calc(100% - 20px), transparent); }
  .nav-scroll.fade-top.fade-bottom { mask-image: linear-gradient(to bottom, transparent, var(--bg) 16px, var(--bg) calc(100% - 20px), transparent); }
  @media (pointer: coarse) { .nav-scroll { background: var(--bg-sidebar); } }
  .nav-item-row { display: flex; align-items: center; }
  .nav-item-row .nav-item { flex: 1; }
  .nav-item {
    position: relative;
    gap: 10px;
    inline-size: 100%;
    block-size: 32px;
    padding-block: 0;
    padding-inline: 10px 8px;
    border: none;
    background: transparent;
    border-radius: var(--radius-s);
    color: var(--text);
    font-size: var(--fs-m);
    font-weight: 500;
    cursor: pointer;
    transition: background var(--dur-fast) var(--ease-out);
  }
  .nav-item:hover { background: var(--hover); }
  .nav-item:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .nav-search > :global(svg) { flex-shrink: 0; color: var(--text-dim); }
  /* The name before the fact's word: NavFactMark drops the word when both do not fit. */
  .nav-item > .grow { flex: 1 1 auto; }
  .nav-item > :global(svg), .edit-row > :global(svg) { flex-shrink: 0; color: currentColor; }
  .t-work { --t: var(--tint-work); } .t-automate { --t: var(--tint-automate); } .t-build { --t: var(--tint-build); } .t-infra { --t: var(--tint-infra); } .t-insight { --t: var(--tint-insight); }
  .nav-item.active {
    background: var(--sel-fill);
    box-shadow: var(--sel-edge);
    font-weight: 600;
  }
  .side-mark { display: inline-flex; flex-shrink: 0; color: var(--text-dim); }
  .navigator :global(.nav-ring) {
    --spinner-size: 12px;
    border-color: var(--run-track);
    border-block-start-color: var(--status-working);
    animation-duration: 1.1s;
  }
  /* ── Sections (macOS source-list headers) ───────────────────────────── */
  .nav-group[data-open='true'] + .nav-group { margin-block-start: 8px; }
  .rest-head {
    margin-block-start: 12px;
    padding-block: 6px;
    padding-inline: var(--nav-label-inset) 6px;
    border-radius: var(--radius-s);
    color: var(--text-dim);
    font-size: var(--fs-xs);
    font-weight: 600;
  }
  .drop-zone { background: var(--accent-soft); border-radius: var(--radius-s); }
  .group-head {
    gap: 6px;
    inline-size: 100%;
    block-size: 32px;
    padding-block: 0;
    padding-inline: var(--nav-label-inset) 6px;
    border: none;
    background: transparent;
    border-radius: var(--radius-s);
    color: var(--text-dim);
    cursor: pointer;
    transition: background var(--dur-fast) var(--ease-out), color var(--dur-fast) var(--ease-out);
  }
  .group-label { font-size: var(--fs-xs); font-weight: 600; color: var(--text-dim); }
  .group-head.pinned { cursor: default; }
  .group-head:not(.pinned):hover { background: var(--hover); color: var(--text); }
  .group-head:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .group-head-row { position: relative; display: flex; align-items: center; gap: var(--sp-1); border-radius: var(--radius-s); }
  .group-head-row > .group-head { flex: 1; min-inline-size: 0; }
  .group-head-row[draggable='true'] { cursor: grab; }
  .group-head-row[draggable='true']:hover { background: var(--hover); }
  .group-head-row .move-action { block-size: 20px; }
  .group-head-row .move-action:last-child { margin-inline-end: 28px; }
  .nav-section.modules { container: navmods / inline-size; }
  @container navmods (max-width: 220px) {
    .edit-row, .group-head-row { --nav-action-size: 20px; }
    .group-head-row .move-action:last-child { margin-inline-end: 24px; }
  }
  .sec-grip { position: absolute; inset-inline-start: var(--sp-4); display: grid; place-items: center; color: var(--text-dim); cursor: grab; }
  .group-chev { display: grid; place-items: center; flex-shrink: 0; }
  /* One line per section: what it is called, then what is in it. */
  .group-head.fold-line { gap: 8px; }
  .fold-line .group-chev { inline-size: 16px; }
  .fold-line .group-label { flex: 0 1 auto; color: var(--text); font-size: var(--fs-m); font-weight: 500; }
  .group-names { flex: 1; min-inline-size: 0; font-size: var(--fs-s); text-align: start; }
  .sec-grip + .group-head { padding-inline-start: 28px; }
  .group-head[aria-expanded='false'] .group-chev { opacity: 1; }
  /* ── Sidebar edit mode ──────────────────────────────────────────────── */
  .edit-hint {
    margin-block: 2px 8px;
    margin-inline: 2px;
    padding: 8px;
    font-size: var(--fs-xs);
    line-height: 1.4;
    color: var(--text-dim);
    background: color-mix(in srgb, var(--surface) 60%, transparent);
    box-shadow: inset 0 0 0 0.5px var(--separator);
    border-radius: var(--radius-m);
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .edit-hint-bar { display: flex; align-items: center; gap: 6px; }
  .edit-hint-title { flex: 1; font-weight: 600; color: var(--text); font-size: var(--fs-s); }
  .edit-hint-copy { margin: 0; }
  .edit-hidden-bar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding-block-start: 4px;
    border-block-start: 1px solid var(--separator);
  }
  .edit-link {
    border: none;
    background: transparent;
    color: var(--accent-text);
    font: inherit;
    font-weight: 500;
    padding-block: 2px;
    padding-inline: 4px;
    border-radius: var(--radius-s);
    cursor: pointer;
  }
  .edit-link:hover { background: var(--hover); }
  .edit-link:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .fav-drop-empty {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-block: 0 8px;
    margin-inline: 2px;
    padding-block: 8px;
    padding-inline: 10px;
    border: 1px dashed var(--border-strong);
    border-radius: var(--radius-m);
    color: var(--text-dim);
    font-size: var(--fs-xs);
    transition: background var(--dur-fast) var(--ease-out), border-color var(--dur-fast) var(--ease-out);
  }
  .fav-drop-empty.over { background: var(--accent-soft); border-color: var(--accent); color: var(--accent-text); }
  .edit-row {
    gap: var(--sp-1);
    block-size: 30px;
    padding-block: 0;
    padding-inline: var(--sp-1) var(--sp-4);
    border-radius: var(--radius-m);
    color: var(--text);
    font-size: var(--fs-m);
    cursor: grab;
  }
  .edit-actions :global(.icon-btn), .move-action { inline-size: var(--nav-action-size, 22px); padding: 0; }
  .edit-actions :global(.icon-btn) { block-size: 22px; }
  @media (hover: hover) {
    :is(.edit-row, .group-head-row):not(:hover, :focus-within) .move-action { inline-size: 0; overflow: hidden; }
  }
  .nav-section .move-action:disabled { opacity: var(--disabled-opacity); }
  .edit-row:hover { background: var(--hover); }
  .drop-before { box-shadow: inset 0 2px 0 var(--accent); }
  .drop-after { box-shadow: inset 0 -2px 0 var(--accent); }
  .edit-row.dragging, .nav-item.dragging, .nav-item-row.dragging, .nav-group.sec-dragging { opacity: 0.5; }
  .edit-actions { display: flex; align-items: center; flex-shrink: 0; }
  .star-toggle.on { color: var(--accent-text); }
  .star-toggle.on :global(svg path) { fill: currentColor; }
  .edit-row.hidden-row { opacity: var(--disabled-opacity); }
  .edit-row .grip { display: grid; place-items: center; color: var(--text-dim); cursor: grab; flex-shrink: 0; }
  @media (pointer: coarse), (max-width: 640px) {
    .navigator :global(.ws-switch) { min-block-size: 44px; }
    .nav-item { block-size: auto; min-block-size: 44px; font-size: var(--fs-l); }
    .group-head { min-block-size: 44px; }
  }
</style>
