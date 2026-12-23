<script lang="ts">
  import { createRafCoalescer } from '../lib/rafCoalesce';
  import { isTopNavigation } from '../lib/workspaceLooks';
  import { rowMenu } from '../lib/rowMenu';
  // Collapsed 44px icon rail (⌘1 expands to the Navigator), in the
  // Navigator's language: workspace tile, Back/Forward, Bell, Now button,
  // group-tinted icons with scroll-aware fades, grouped More menu, footer
  // icons, and a right-edge drag handle to expand back to Navigator.
  import { navFact } from '../lib/navFact';
  import { SidebarDrag } from './sidebarDrag.svelte';
  import { workingNow } from '../lib/workingNow';
  import NavWorkspace from './NavWorkspace.svelte';
  import { needsNow } from './needsNow';
  import { triage } from './triage.svelte';
  import Icon from '../lib/components/Icon.svelte';
  import NotificationBell from './NotificationBell.svelte';
  import { router } from '../lib/router.svelte';
  import { navPending } from '../lib/navPending.svelte';
  import { viewport } from '../lib/stores/viewport.svelte';
  import { lightMode } from '../lib/lightMode.svelte';
  import { ui } from '../lib/stores/ui.svelte';
  import { auth } from '../lib/stores/auth.svelte';
  import { plugins } from '../lib/stores/plugins.svelte';
  import { ctxMenu, type MenuItem } from '../lib/contextmenu.svelte';
  import { sidePane, splitMenuItems, navClick, SPLIT_HINT } from '../lib/stores/sidePane.svelte';
  import { startMouseDrag } from '../lib/dragCursor';
  import { tick } from 'svelte';
  import {
    FAVORITES_ID,
    activeNavId,
    availableModules,
    moduleHome,
    resolveOrder,
    sidebarSections,
    visibleOrder,
    type SidebarModule,
  } from '../lib/sidebar';
  import SidebarMore from './SidebarMore.svelte';
  import { listNav } from '../lib/components/side/listNav';
  import UpdateRow from './UpdateRow.svelte';
  import UpdateRestart from './UpdateRestart.svelte';
  import { navUsage } from '../lib/stores/navUsage.svelte';

  const kind = $derived(viewport.isDesktop ? ui.look.rail : 'icons');
  const horizontal = $derived(viewport.isDesktop && isTopNavigation(ui.look));
  const labeled = $derived(['labels', 'tabs', 'text', 'index', 'captions'].includes(kind));

  const EXPAND_DRAG_PX = 48;

  const pluginEntries = $derived(
    plugins.navigation((slug) => auth.canPlugin(slug, 'view')),
  );
  const resolved = $derived(
    resolveOrder(availableModules((f) => auth.can(f, 'view'), pluginEntries), ui.sidebarOrder),
  );
  const sections = $derived(sidebarSections(visibleOrder(resolved, ui.sidebarHidden), ui.sidebarFavorites, ui.sidebarGroupOrder));

  // The same drag as the Navigator's rows (sidebarDrag.svelte.ts).
  const favIds = $derived(sections[0]?.group.id === FAVORITES_ID ? sections[0].modules.map((m) => m.id) : []);
  const drag = new SidebarDrag(() => ({ favorites: favIds, modules: resolved }), true);
  const refocus = (id: string): void => void tick().then(() => listEl?.querySelector<HTMLElement>(`[data-nav-id="${CSS.escape(id)}"]`)?.focus());

  // Scroll-aware fade masks + keep active icon in view on route change.
  let listEl = $state<HTMLDivElement>();
  let canScrollTop = $state(false);
  let canScrollBottom = $state(false);
  function syncScrollMasks(): void {
    const el = listEl;
    if (!el) return;
    canScrollTop = el.scrollTop > 2;
    canScrollBottom = el.scrollHeight - el.clientHeight - el.scrollTop > 2;
  }
  $effect(() => {
    const el = listEl;
    if (!el) return;
    syncScrollMasks();
    const scheduleMasks = createRafCoalescer(syncScrollMasks);
    const ro = new ResizeObserver(scheduleMasks);
    ro.observe(el);
    return () => { scheduleMasks.cancel(); ro.disconnect(); };
  });
  $effect(() => {
    void router.parts.join('/');
    void kind;
    const el = listEl;
    if (!el) return;
    void tick().then(() => {
      el.querySelector<HTMLElement>('.rail-btn.active')?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
      syncScrollMasks();
    });
  });

  // Right-edge drag-to-expand handle (desktop only).
  let expanding = $state(false);
  function startExpandDrag(e: MouseEvent): void {
    expanding = true;
    const startX = e.clientX;
    let expanded = false;
    const rtl = typeof document !== 'undefined' && getComputedStyle(document.documentElement).direction === 'rtl';
    startMouseDrag(e, {
      onMove: (ev) => {
        if (expanded) return;
        const delta = rtl ? startX - ev.clientX : ev.clientX - startX;
        if (delta >= EXPAND_DRAG_PX) {
          expanded = true;
          ui.toggleRail();
        }
      },
      onEnd: () => {
        expanding = false;
      },
    });
  }

  const activeId = $derived(activeNavId(router.parts));
  const isActive = (id: string): boolean => activeId === id;
  const split = $derived(navUsage.split(sections));
  // Bound horizontal navigation. Unshown modules stay in the searchable
  // More menu even on accounts that visited every module in the last month.
  let stripWidth = $state(0);
  const strip = $derived.by(() => {
    if (!horizontal) return null;
    const modules = split.sections.flatMap((section) => section.modules);
    const slot = kind === 'strip' ? 38 : kind === 'captions' ? 88 : 116;
    const count = kind === 'search' ? 0 : Math.max(1, Math.floor((stripWidth - 56) / slot));
    return { shown: modules.slice(0, count), more: [...modules.slice(count), ...split.more] };
  });

  let focusHeadingRaf = 0;
  $effect(() => () => { if (focusHeadingRaf) { cancelAnimationFrame(focusHeadingRaf); focusHeadingRaf = 0; } });
  function openCustomizeSidebar(): void {
    ui.sidebarEditMode = true;
    if (viewport.isTablet) viewport.toggleTabletRail(true);
    else if (!ui.railExpanded) ui.toggleRail();
    const focusHeading = (): boolean => {
      const heading = document.querySelector<HTMLElement>('.navigator .edit-hint-title');
      if (!heading) return false;
      if (!heading.hasAttribute('tabindex')) heading.tabIndex = -1;
      heading.focus({ preventScroll: true });
      return true;
    };
    void tick().then(() => {
      if (!focusHeading()) {
        if (focusHeadingRaf) cancelAnimationFrame(focusHeadingRaf);
        focusHeadingRaf = requestAnimationFrame(() => { focusHeadingRaf = 0; void focusHeading(); });
      }
    });
  }

  function moduleMenu(e: MouseEvent, id: string, label: string): void {
    const fav = ui.sidebarFavorites.includes(id);
    const at = favIds.indexOf(id);
    const splitItems = splitMenuItems(id, label);
    const items: MenuItem[] = [
      { label: `Open ${label} main page`, icon: 'home', action: () => router.go(moduleHome(id)) },
      { separator: true },
      ...splitItems,
      ...(splitItems.length ? [{ separator: true }] : []),
      ...(fav
        ? ([
            { label: 'Remove from Favorites', icon: 'star', action: () => ui.removeSidebarFavorite(id) },
            { label: 'Move up', icon: 'arrowUp', hint: '⌥↑', disabled: at <= 0, action: () => drag.moveFavorite(id, -1) },
            { label: 'Move down', icon: 'arrowDown', hint: '⌥↓', disabled: at >= favIds.length - 1, action: () => drag.moveFavorite(id, 1) },
          ] satisfies MenuItem[])
        : [{ label: 'Add to Favorites', icon: 'star', action: () => navUsage.addFavorite(id) } satisfies MenuItem]),
      { separator: true },
      {
        label: 'Customize sidebar',
        icon: 'edit',
        action: openCustomizeSidebar,
      },
    ];
    ctxMenu.show(e, items);
  }

  triage.watchApprovals();
  const nowWaits = $derived(needsNow());
  const nowNeeds = $derived(nowWaits.here || nowWaits.elsewhere);
  const nowRunning = $derived(workingNow().total);
  const nowLabel = $derived(
    [nowWaits.text, nowRunning ? `${nowRunning} running` : ''].filter(Boolean).join(' · '),
  );

  function openShortcuts(): void {
    queueMicrotask(() => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: '?', bubbles: true }));
    });
  }

  function accountMenu(e: MouseEvent): void {
    const name = auth.me?.display_name ?? 'Account';
    const sub = auth.isRoot ? 'root' : auth.me?.username;
    ctxMenu.showAt(e.currentTarget as HTMLElement, [
      { label: sub && sub !== name ? `${name} · ${sub}` : name, icon: 'user', disabled: true },
      { separator: true },
      { label: 'Light', checked: ui.scheme === 'light', action: () => ui.setScheme('light') },
      { label: 'Dark', checked: ui.scheme === 'dark', action: () => ui.setScheme('dark') },
      { label: 'Auto', checked: ui.scheme === 'auto', action: () => ui.setScheme('auto') },
      { separator: true },
      { label: 'Shortcuts', icon: 'command', hint: '?', action: openShortcuts },
      { label: 'Settings', icon: 'gear', hint: '⌘,', action: () => router.openModule('settings') },
      { separator: true },
      { label: 'Sign out', icon: 'logout', action: () => auth.logout() },
    ]);
  }
</script>

{#snippet railRow(m: SidebarModule)}
  {@const inSide = sidePane.active && sidePane.key === m.id}
  {@const b = navFact(m.id)}
  <button type="button" use:rowMenu
    class="rail-btn t-{m.group}"
    class:active={isActive(m.id)}
    aria-current={isActive(m.id) ? 'page' : undefined}
    class:side={inSide}
    class:dragging={drag.id === m.id}
    class:drop-zone={drag.zone === m.id}
    class:drop-before={drag.overId === m.id && drag.side === 'before'}
    class:drop-after={drag.overId === m.id && drag.side === 'after'}
    {...viewport.isPhone ? {} : drag.rowProps(m.id, refocus)}
    onclick={(e) => navClick(e, m.id, m.label)}
    oncontextmenu={(e) => moduleMenu(e, m.id, m.label)}
    title={`${m.label}${b ? ` · ${b.title}` : ''}${inSide ? ' · in the side pane' : sidePane.supported ? ` — ${SPLIT_HINT}` : ''}`}
    aria-label={`${m.label}${inSide ? ' (in the side pane)' : ''}${b?.spoken ?? ''}`}
    data-testid={`rail-${m.id}`}
    data-nav-id={m.id}
    aria-busy={navPending.id === m.id || undefined}
  >
    {#if kind !== 'text'}<Icon name={m.icon} size={16} />{/if}
    {#if labeled}<span class="rail-label ellipsis">{m.label}</span>{/if}
    {#if b?.tone === 'needs' && b.count > 0}
      <span class="rail-badge" aria-hidden="true">{b.count}</span>
    {:else if b && b.tone !== 'calm'}
      <span class="rail-dot" class:warn={b.tone === 'needs'} aria-hidden="true"></span>
    {/if}
  </button>
{/snippet}

<nav class="rail sidebar-material" class:expanding class:horizontal data-rail={kind} aria-label="Modules" use:listNav={{ horizontal, rows: '.rail-btn, .ws-switch, .sm-toggle, .bell-btn' }}>
  {#if viewport.isDesktop && !horizontal}
    <div
      class="rail-expand-handle"
      role="presentation"
      title="Drag right or double-click to expand sidebar"
      onmousedown={startExpandDrag}
      ondblclick={() => ui.toggleRail()}
    ></div>
  {/if}
  <button
    type="button"
    class="rail-btn"
    onclick={() => (viewport.isTablet ? viewport.toggleTabletRail(true) : ui.toggleRail())}
    title="Expand sidebar"
    aria-label="Expand sidebar"
    aria-keyshortcuts="Meta+1"
  >
    <Icon name="sidebar" size={16} />
  </button>
  <NavWorkspace compact />
  <button
    type="button"
    class="rail-btn"
    onclick={() => router.back()}
    disabled={!router.canBack}
    title="Go back"
    aria-label="Go back"
    aria-keyshortcuts="Meta+Shift+ArrowLeft"
    data-testid="rail-back"
  >
    <Icon name="chevronLeft" size={14} />
  </button>
  <button
    type="button"
    class="rail-btn"
    onclick={() => router.forward()}
    disabled={!router.canForward}
    title="Go forward"
    aria-label="Go forward"
    aria-keyshortcuts="Meta+Shift+ArrowRight"
    data-testid="rail-forward"
  >
    <Icon name="chevronRight" size={14} />
  </button>
  <NotificationBell />
  {#if nowNeeds > 0 || nowRunning > 0}
    <button
      type="button"
      class="rail-btn rail-now"
      onclick={() => triage.show()}
      title={`Now · ${nowLabel}`}
      aria-label={`Now, ${nowLabel}`}
      aria-keyshortcuts="Meta+Shift+A"
      data-testid="rail-now"
    >
      <Icon name="radar" size={16} />
      {#if nowNeeds > 0}<span class="rail-badge" aria-hidden="true">{nowNeeds}</span>{:else}<span class="rail-dot" aria-hidden="true"></span>{/if}
    </button>
  {/if}

  <div
    class="rail-modules"
    class:fade-top={canScrollTop}
    class:fade-bottom={canScrollBottom}
    bind:this={listEl}
    bind:clientWidth={stripWidth}
    onscroll={syncScrollMasks}
  >
    {#if strip}
      {#if kind === 'search'}
        <button type="button" class="rail-search rail-btn" onclick={() => ui.openPalette('commands')} aria-keyshortcuts="Meta+K">
          <Icon name="search" size={16} /> Quick jump… <kbd>⌘K</kbd>
        </button>
      {/if}
      {#each strip.shown as m (m.id)}{@render railRow(m)}{/each}
      <SidebarMore modules={strip.more} active={activeId} />
    {:else}
    {#if favIds.length === 0 && drag.live}
      <div
        role="presentation"
        class="rail-fav-drop"
        class:drop-zone={drag.zone === FAVORITES_ID}
        ondragover={(e) => drag.zoneOver(e, 'favorites', FAVORITES_ID)}
        ondragleave={() => drag.zoneLeave(FAVORITES_ID)}
        ondrop={(e) => drag.zoneDrop(e, 'favorites')}
        title="Drop here to keep it in Favorites"
        data-testid="rail-fav-drop"
      >
        <Icon name="star" size={14} />
      </div>
    {/if}
    {#each split.sections as sec, si (sec.group.id)}
      {#if si > 0}
        <div class="rail-sep" role="separator" aria-label={sec.group.label} data-testid="rail-sep"></div>
      {/if}
      {#each sec.modules as m (m.id)}
        {@render railRow(m)}
      {/each}
    {/each}
    <SidebarMore modules={split.more} active={activeId} />
    {/if}
  </div>

  <div class="rail-bottom">
    {#if lightMode.available}
      <button
        type="button"
        class="rail-btn"
        class:active={lightMode.active}
        aria-pressed={lightMode.active}
        data-testid="rail-light-toggle"
        onclick={() => void lightMode.set(!lightMode.active)}
        title={lightMode.active ? 'Switch to Full app' : 'Switch to Light version'}
        aria-label={lightMode.active ? 'Switch to Full app' : 'Switch to Light version'}
      >
        <Icon name={lightMode.active ? 'maximize' : 'minimize'} size={16} />
      </button>
    {/if}
    <UpdateRow rail />
    <UpdateRestart rail />
    <button
      type="button"
      class="rail-btn"
      class:active={router.module === 'walkthroughs'}
      aria-current={router.module === 'walkthroughs' ? 'page' : undefined}
      onclick={() => router.openModule('walkthroughs')}
      title="Help"
      aria-label="Help"
    >
      <Icon name="help" size={16} />
    </button>
    <button
      type="button"
      class="rail-btn"
      onclick={openCustomizeSidebar}
      title="Customize sidebar"
      aria-label="Customize sidebar"
    >
      <Icon name="sliders" size={16} />
    </button>
    <button
      type="button"
      class="rail-btn"
      class:active={router.module === 'settings'}
      aria-current={router.module === 'settings' ? 'page' : undefined}
      onclick={() => router.openModule('settings')}
      title="Settings"
      aria-label="Settings"
      aria-keyshortcuts="Meta+,"
    >
      <Icon name="gear" size={16} />
    </button>
    <button
      type="button"
      class="rail-btn user"
      onclick={accountMenu}
      title={auth.me?.display_name ?? 'Account'}
      aria-label="Account"
      aria-haspopup="menu"
    >
      <span class="avatar">{(auth.me?.display_name ?? '?').slice(0, 1).toUpperCase()}</span>
    </button>
  </div>
</nav>

<style>
  .rail {
    position: relative;
    inline-size: 44px;
    block-size: 100%;
    display: flex;
    flex-direction: column;
    align-items: center;
    padding-block: 8px;
    padding-inline: 0;
    gap: 2px;
    border-inline-end: 1px solid var(--separator);
  }
  .rail-expand-handle {
    position: absolute;
    inset-inline-end: -3px;
    inset-block: 0;
    inline-size: 7px;
    cursor: col-resize;
    z-index: var(--z-sticky);
    transition: background var(--dur-fast) var(--ease-out);
    transition-delay: 100ms;
  }
  .rail-expand-handle:hover,
  .rail.expanding .rail-expand-handle {
    background: linear-gradient(to right, transparent 0, var(--accent-line) 45%, var(--accent-line) 55%, transparent 100%);
  }
  .rail.expanding .rail-expand-handle { transition-delay: 0ms; }
  /* Unify NotificationBell button size with the 34x32 rail icon grid. */
  .rail :global(.bell-btn) {
    inline-size: 34px;
    block-size: 32px;
    border-radius: var(--radius-m);
  }
  .rail-modules {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 2px;
    margin-block-start: 8px;
    flex: 1;
    min-block-size: 0;
    inline-size: 100%;
    overflow-y: auto;
    scrollbar-width: none;
    padding-block: 4px;
    scroll-padding-block: 14px 16px;
  }
  .rail-modules::-webkit-scrollbar { display: none; }
  .rail-modules.fade-top { mask-image: linear-gradient(to bottom, transparent, var(--bg) 14px); }
  .rail-modules.fade-bottom { mask-image: linear-gradient(to bottom, var(--bg) calc(100% - 16px), transparent); }
  .rail-modules.fade-top.fade-bottom { mask-image: linear-gradient(to bottom, transparent, var(--bg) 14px, var(--bg) calc(100% - 16px), transparent); }
  .rail-sep {
    flex-shrink: 0;
    inline-size: 20px;
    block-size: 1px;
    margin-block: 2px;
    background: var(--separator);
  }
  .rail-bottom {
    display: flex;
    flex-direction: column;
    gap: 2px;
    align-items: center;
    padding-block-start: 4px;
    border-block-start: 1px solid var(--separator);
    inline-size: 34px;
  }
  .rail-btn {
    position: relative;
    inline-size: 34px;
    block-size: 32px;
    display: grid;
    place-items: center;
    border: none;
    background: transparent;
    border-radius: var(--radius-m);
    color: var(--text-dim);
    cursor: pointer;
    flex-shrink: 0;
    transition: background var(--dur-fast) var(--ease-out), color var(--dur-fast) var(--ease-out);
  }
  .rail-btn:hover:not(:disabled) { background: var(--hover); color: var(--text); }
  .rail-btn:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .rail-btn:disabled { opacity: var(--disabled-opacity); cursor: default; }
  .rail-modules .rail-btn > :global(svg) { color: var(--t, var(--text-dim)); }
  .t-work { --t: var(--tint-work); } .t-automate { --t: var(--tint-automate); } .t-build { --t: var(--tint-build); } .t-infra { --t: var(--tint-infra); } .t-insight { --t: var(--tint-insight); }
  .rail-btn.active {
    background: var(--sel-fill);
    box-shadow: var(--sel-edge);
    color: var(--text);
  }
  .rail-btn.dragging { opacity: 0.5; }
  .rail-btn.drop-before { box-shadow: inset 0 2px 0 var(--accent); }
  .rail-btn.drop-after { box-shadow: inset 0 -2px 0 var(--accent); }
  .drop-zone { background: var(--accent-soft); }
  .rail-fav-drop {
    display: grid;
    place-items: center;
    flex-shrink: 0;
    inline-size: 34px;
    block-size: 32px;
    border: 1px dashed var(--border-strong);
    border-radius: var(--radius-m);
    color: var(--text-dim);
  }
  .rail-btn.side { color: var(--text); box-shadow: inset 0 0 0 1px var(--border-strong); }
  .rail-now {
    margin-block-start: 4px;
    color: var(--text);
  }
  .rail-badge {
    position: absolute;
    inset-block-start: -2px;
    inset-inline-end: -2px;
    min-inline-size: 16px;
    block-size: 16px;
    padding-inline: 4px;
    border-radius: 999px;
    background: var(--badge-solid-needs);
    color: var(--badge-solid-text);
    box-shadow: 0 0 0 2px var(--bg-sidebar);
    font-size: var(--fs-xs);
    font-weight: 600;
    font-variant-numeric: tabular-nums;
    line-height: 1;
    display: grid;
    place-items: center;
  }
  .rail-dot {
    position: absolute;
    inset-block-start: 2px;
    inset-inline-end: 2px;
    inline-size: 8px;
    block-size: 8px;
    border-radius: 50%;
    background: var(--status-working);
    box-shadow: 0 0 0 2px var(--bg-sidebar);
  }
  .rail-dot.warn { background: var(--badge-solid-needs); }
  .avatar {
    inline-size: 24px;
    block-size: 24px;
    border-radius: 50%;
    background: linear-gradient(145deg, var(--tint-insight), var(--accent-solid));
    color: var(--accent-contrast);
    font-size: var(--fs-xs);
    font-weight: 600;
    display: grid;
    place-items: center;
  }
  .rail .rail-label {
    min-inline-size: 0;
    max-inline-size: 100%;
    font-size: var(--fs-s);
    font-weight: 500;
  }
  .rail .rail-modules .rail-btn > :global(svg) { color: currentColor; flex-shrink: 0; }
  .rail .rail-modules .rail-btn.active { box-shadow: none; }
  .rail.horizontal {
    flex-direction: row;
    inline-size: 100%;
    block-size: auto;
    min-inline-size: 0;
    padding: 6px 12px;
    gap: 4px;
    border: none;
    border-block-end: 1px solid var(--separator);
  }
  .horizontal .rail-modules, .horizontal .rail-bottom {
    flex-direction: row;
    align-items: center;
    margin: 0;
    padding: 0;
    inline-size: auto;
    border: none;
  }
  .horizontal .rail-modules {
    min-inline-size: 0;
    justify-content: safe center;
    overflow-x: auto;
    padding-block: 2px;
    mask-image: none;
  }
  .horizontal .rail-modules :global(.sm) { flex-shrink: 0; padding: 0; margin: 0; border: none; }
  .horizontal .rail-now { margin: 0; }
  .rail:is([data-rail="tabs"], [data-rail="text"], [data-rail="index"]) .rail-modules .rail-btn {
    display: flex;
    align-items: center;
    justify-content: center;
    gap: 6px;
    inline-size: auto;
    max-inline-size: 114px;
    padding-inline: 10px;
  }
  .rail[data-rail="tabs"] .rail-modules { justify-content: start; padding-inline-start: 12px; }
  .rail[data-rail="tabs"] .rail-btn.active { background: var(--accent-solid); color: var(--accent-contrast); }
  .rail[data-rail="text"] .rail-label { font-size: var(--fs-m); }
  .rail[data-rail="text"] .rail-btn.active .rail-label { text-decoration: underline; text-underline-offset: 4px; }
  .rail[data-rail="index"] { inline-size: 152px; }
  .rail[data-rail="index"] .rail-modules .rail-btn { inline-size: calc(100% - 12px); max-inline-size: none; justify-content: start; }
  .rail:is([data-rail="index"], [data-rail="grid"], [data-rail="labels"]) .rail-bottom {
    inline-size: 100%;
    flex-direction: row;
    flex-wrap: wrap;
    justify-content: center;
  }
  .rail[data-rail="labels"] { inline-size: 88px; }
  .rail:is([data-rail="labels"], [data-rail="captions"]) .rail-modules .rail-btn {
    inline-size: 84px;
    block-size: 46px;
    gap: 2px;
    align-content: center;
    padding-inline: 4px;
  }
  .rail:is([data-rail="labels"], [data-rail="captions"]) .rail-label { font-size: var(--fs-xs); }
  .rail[data-rail="grid"] { inline-size: 92px; }
  .rail[data-rail="grid"] .rail-modules {
    display: grid;
    grid-template-columns: repeat(2, 38px);
    justify-content: center;
    align-content: start;
    gap: 4px;
  }
  .rail[data-rail="grid"] .rail-sep { grid-column: span 2; inline-size: 100%; }
  .rail[data-rail="grid"] .rail-modules .rail-btn {
    inline-size: 38px;
    block-size: 38px;
    border: 1px solid var(--border);
  }
  .rail.horizontal .rail-search {
    display: flex;
    inline-size: min(70%, 440px);
    gap: 10px;
    padding-inline: 12px;
    background: var(--field-fill);
    font-size: var(--fs-m);
  }
  .rail-search kbd { margin-inline-start: auto; font-size: var(--fs-s); }
</style>
