<script lang="ts" module>
  import type { Snippet } from 'svelte';
  import type { HeaderHost } from './side/pageNav.svelte';

  export type PageHeaderHost = HeaderHost & { customize?: Snippet };
</script>

<script lang="ts">
  // Shared page chrome: the ONE header row every top-level module page renders
  // (the Agents page keeps its session TabBar instead). Modelled on the macOS
  // unified toolbar — title + actions in a single fixed-height bar:
  //
  //   [icon] Title  [badge]  subtitle…  [tabs (inline)]  [secondary…] [primary] [⋯]
  //
  // • Fixed height (--chrome-row-h, 46px) and one title size, so every page's chrome
  //   lines up when you move between modules.
  // • It is the window's drag surface in the Rune shell (like TabBar):
  //   `startWindowDrag` bails when the mousedown lands on a control, so the
  //   buttons inside keep working. Pads past the traffic lights when the
  //   sidebar is collapsed (the Rail is narrower than the inset).
  // • ACTION OVERFLOW: the `actions` snippet renders its controls as direct
  //   children of `.ph-actions`. When they don't fit, the lowest-priority ones
  //   collapse into a "⋯" menu (the global, viewport-clamped ctxMenu) instead
  //   of wrapping onto a second line. Collapse order: `data-overflow` value
  //   (a number — lower collapses first; default 0), then right-to-left.
  //   Never collapsed: `.primary` buttons, `[data-keep]`, and anything that
  //   holds a form field (select/input) — a menu row can't host those.
  //   A collapsed button becomes a menu row labelled by `data-label`,
  //   `aria-label`, `title` or its text (icon from `data-icon`); choosing it
  //   `.click()`s the hidden original, so its handler/state stay the source of
  //   truth. A wrapper child (e.g. a button group) becomes one row per button.
  // • `tabs` renders a segmented/tab control either INLINE (in the bar, after
  //   the title — the native-toolbar look), at the START of the bar (before
  //   the title: a switcher shared by several pages, which must not move with
  //   their titles) or BELOW (a second row directly under the bar, for wide
  //   tab sets).
  // • `crumbs` draws a breadcrumb trail before the title (sub-pages such as
  //   Kubernetes / Monitor / Fleet); `leading` hosts a back button for detail
  //   views; `titleContent` swaps the title text for richer content (a
  //   switcher button) while `title` stays the accessible name.
  //
  // Pair it with <PageBody> (the one content-width rule) and, for an empty
  // page, <EmptyState variant="page">. One primary action per page: while a
  // page's list is empty, the EmptyState owns the "New …" CTA and the header
  // omits it.
  import { getContext, tick } from 'svelte';
  import Icon, { type IconName } from './Icon.svelte';
  import { ui, isDesktopApp } from '../stores/ui.svelte';
  import { viewport } from '../stores/viewport.svelte';
  import { windowDrag } from '../windowDrag';
  import { isPopout, isEmbedded } from '../desktop';
  import { sidePane } from '../stores/sidePane.svelte';
  import { embedChrome } from '../stores/embedChrome.svelte';
  import PaneControls from './PaneControls.svelte';
  import AgentDrivingBar from './AgentDrivingBar.svelte';
  import { uiControl } from '../stores/uiControl.svelte';
  import { ctxMenu, type MenuItem } from '../contextmenu.svelte';
  import { FitGate, StyleWriter, WidthCache, nodeSig } from './headerFit';
  import HeaderChrome from './side/HeaderChrome.svelte';
  import { HEADER_HOST, listPageMenu, pageNav } from './side/pageNav.svelte';
  import { usePageActive } from '../pageActive.svelte';

  interface Props {
    title: string;
    /** Optional Icon name drawn dim before the title. */
    icon?: IconName;
    /** One short dim line after the title, on its baseline (ellipsized). */
    subtitle?: string;
    /** Status pill / count next to the title. */
    badge?: Snippet;
    /** Content before the title (e.g. a back button in a detail view). */
    leading?: Snippet;
    /** Breadcrumb trail drawn before the title: `Kubernetes / Monitor / <title>`. */
    crumbs?: { label: string; onclick: () => void }[];
    /** Replaces the plain title text (e.g. a cluster switcher button). The h1
     *  still wraps it; `title` stays the accessible/tooltip name. */
    titleContent?: Snippet;
    /** Buttons/controls, right-aligned; overflow into "⋯". */
    actions?: Snippet;
    /** Rows the "⋯" menu always carries (after any collapsed actions), so a
     *  page's own overflow menu shares the one ⋯ instead of a second one. */
    more?: () => MenuItem[];
    /** Document navigation above the toolbar, separate from views of the active document. */
    navigation?: Snippet;
    /** Segmented control / tab row. */
    tabs?: Snippet;
    tabsPlacement?: 'inline' | 'start' | 'below';
    /** Preferred share for inline tabs when other controls need room.
     *  Kept actions reserve their space first. */
    tabsMin?: number;
    /** Extra class on the root (page-specific tweaks). */
    class?: string;
  }

  let {
    title,
    icon,
    subtitle,
    badge,
    leading,
    crumbs = [],
    titleContent,
    actions,
    more,
    navigation,
    tabs,
    tabsPlacement = 'inline',
    tabsMin = 0.5,
    class: klass = '',
  }: Props = $props();

  let rootEl: HTMLElement | undefined = $state();
  let wrapEl: HTMLDivElement | undefined = $state();
  let actionsEl: HTMLDivElement | undefined = $state();
  let titleEl: HTMLElement | undefined = $state();
  let iconEl: HTMLElement | undefined = $state();
  let badgeEl: HTMLElement | undefined = $state();
  let moreEl: HTMLButtonElement | undefined = $state();
  // Remember the control whose focus moved into overflow, so expanding the
  // toolbar returns the keyboard to the same action rather than the page body.
  let overflowFocus: HTMLElement | null = null;
  /** The controls currently collapsed into the "⋯" menu (DOM order). */
  let collapsed: HTMLElement[] = $state.raw([]);

  const isPageActive = usePageActive();
  // Inside the side-by-side pane the page's top row also carries the pane's
  // controls (Swap / Open in main pane / Close — lib/stores/embedChrome).
  $effect(() => (rootEl && isPageActive() ? embedChrome.claim(rootEl) : undefined));
  const hostsPrimaryPane = $derived(!isEmbedded && isDesktopApp && sidePane.active && !!rootEl && embedChrome.owner === rootEl);
  const hostsPane = $derived(isEmbedded && !!rootEl && embedChrome.owner === rootEl);
  // Agent UI control: the page's top header hosts the "‹agent› is driving…"
  // strip under its row (lib/components/AgentDrivingBar.svelte).
  $effect(() => (rootEl && isPageActive() ? uiControl.claimBar(rootEl) : undefined));
  const hostsBar = $derived(!!rootEl && uiControl.barOwner === rootEl);
  // The page's own top header (not one inside a panel or the side pane).
  const pageTop = $derived(hostsBar && !isEmbedded && !isPopout);
  // Phone and tablet: this header IS the one top row (design.md §7.1, §7.11,
  // decision 12) — the page's title and actions, ⋯, and the Side panel last
  // (HeaderChrome). A phone adds ☰ on a list / top-level page or the list's
  // ‹ Back on a page pushed from it (pageNav, from ListDetail). History arrows
  // and the bell stay in the Rail / Navigator / drawer. A narrow Mac window
  // keeps the shell bar for its traffic lights.
  // The shell's centre column: a static marker, never a class a resize toggles.
  const inCenter = $derived(!!rootEl?.closest('[data-shell-center]'));
  const compactRow = $derived(pageTop && inCenter && !viewport.isDesktop && !isDesktopApp);
  const phoneRow = $derived(compactRow && viewport.navDrawer);
  // On-demand Side panel toggle in the page's top header across desktop, pop-out,
  // tablet and phone (narrow Rune windows host it in the shell's .mtopbar above).
  const showSideToggle = $derived(
    hostsBar && inCenter && !isEmbedded && (viewport.isDesktop || isPopout || !isDesktopApp),
  );
  // (A nested list that pushes for want of room — paneKeys nestedPush — has its
  // Back here on a tablet or desktop too.)
  const back = $derived(phoneRow || pageTop ? pageNav.back : null);
  // …and while a list IS the page (ListDetail on a phone), the row is that
  // list's header: ☰ · name count · its one primary · its ⋯ · Side panel.
  // The page's own `more` rows follow the pane's in that ⋯, and its `tabs`
  // (sections that hold the list: Containers | Images …) stay on the row below.
  const listPage = $derived(phoneRow ? pageNav.listPage : null);
  const itemTitle = $derived(phoneRow ? back?.title : undefined);
  // A page hosting this header at its top (Settings, design.md §7.16) draws the bar there.
  const host = getContext<PageHeaderHost | undefined>(HEADER_HOST);
  const hosted = $derived(!!host?.active);
  $effect(() => (hosted && isPageActive() ? host!.claim(bar) : undefined));
  const moreItems = $derived(listPage ? listPageMenu(listPage.menu, more) : hosted ? listPageMenu(more, host!.more) : more);
  // Desktop / tablet: a hidden list pane's "Show <name>" (design.md §7.3).
  const showPane = $derived(pageTop && !viewport.navDrawer ? pageNav.show : null);
  // A pop-out window's traffic lights live in its own title strip (shell).
  // In a side-by-side split they sit over whichever pane leads: the main
  // pane's header when the side pane trails, the side pane's when it leads.
  const padTraffic = $derived(
    (isDesktopApp &&
      !isEmbedded &&
      viewport.isDesktop &&
      !ui.railExpanded &&
      !isPopout &&
      !(sidePane.showing && sidePane.placement === 'leading')) ||
      (hostsPane && embedChrome.padTraffic),
  );
  // A phone row has no room for title + tabs + actions: tabs drop to the
  // second row there regardless of the requested placement.
  const tabsBelow = $derived(!!tabs && (tabsPlacement === 'below' || viewport.isPhone));

  const FIELD = 'select, input, textarea';
  const GAP = 6; // keep in sync with .ph-actions gap
  const MORE_W = 28; // "⋯" button width (lives inside the wrap, after the actions)
  // Clearance for the focus ring and its offset (.ph-actions-wrap padding).
  const RING = 4;

  function canCollapse(el: HTMLElement): boolean {
    if (el.hasAttribute('data-keep') || el.querySelector('[data-keep]')) return false;
    if (el.classList.contains('primary')) return false;
    if (el.matches(FIELD) || el.querySelector(FIELD)) return false;
    // Nothing to click → nothing a menu row could do.
    return el.matches('button, a, [role="button"]') || !!el.querySelector('button, a, [role="button"]');
  }

  // SF-12 + Perf #30: skip a pass whose inputs are unchanged, keep collapsed
  // actions' intrinsic widths in `WidthCache` instead of un-hiding mid-read
  // (zero forced synchronous layout), and drop same-value style writes.
  const gate = new FitGate();
  const widths = new WidthCache<HTMLElement>();
  const styles = new StyleWriter();
  let cachedRowMetrics: { row: HTMLElement; width: number; gap: number; chrome: number } | null = null;
  let lastActionCount = -1;

  let measuring = false;
  function measure(): void {
    if (!actionsEl || !wrapEl || measuring) return;
    const kids = Array.from(actionsEl.children) as HTMLElement[];
    const sigs = kids.map(nodeSig);
    const row = wrapEl.parentElement;
    const lineText = titleEl?.parentElement?.textContent ?? '';
    if (kids.length !== lastActionCount) {
      lastActionCount = kids.length;
      gate.invalidate();
    }
    if (!gate.shouldRun(gate.signature([rootEl, wrapEl, row ?? undefined], `${lineText}\u0003${sigs.join('\u0003')}`))) return;
    measuring = true;
    try {
      // Phase 0: if any currently-collapsed action lacks a cached intrinsic
      // width for its latest signature, stage it off-flow (`data-ph-measuring`)
      // WITHOUT reading layout in this frame, then measure on the next rAF once
      // the browser has laid it out naturally — zero write→read layout thrash.
      const known = new Map<HTMLElement, number>();
      const staleCollapsed: HTMLElement[] = [];
      kids.forEach((k, i) => {
        if (!k.hasAttribute('data-ph-hidden')) return;
        const w = widths.get(k, sigs[i]);
        if (w === undefined) staleCollapsed.push(k);
        else known.set(k, w);
      });
      if (staleCollapsed.length > 0) {
        for (const k of staleCollapsed) {
          k.setAttribute('data-ph-measuring', '');
          k.removeAttribute('data-ph-hidden');
        }
        gate.invalidate();
        schedule();
        return;
      }

      // Single READ phase: collect every action intrinsic width and header
      // geometry BEFORE any DOM/style writes happen.
      const widthOf = new Map<HTMLElement, number>();
      const visible: HTMLElement[] = [];
      kids.forEach((k, i) => {
        const cached = known.get(k);
        if (cached !== undefined) {
          if (cached > 0) {
            visible.push(k);
            widthOf.set(k, cached);
          }
          return;
        }
        const rect = k.getBoundingClientRect();
        if (rect.width > 0) {
          visible.push(k);
          widthOf.set(k, rect.width);
          widths.set(k, sigs[i], rect.width);
        }
      });
      // What can never collapse (selects, primaries, data-keep) must always
      // fit: reserve it (+ the ⋯ button) as the wrap's min width, so the
      // title block and inline tabs yield — the subtitle ellipsizes — rather
      // than the kept controls being clipped off the start of the row.
      const keep = visible.filter((k) => !canCollapse(k));
      let keepW = keep.reduce((s, k) => s + (widthOf.get(k) ?? 0), 0) + GAP * Math.max(0, keep.length - 1);
      // The ⋯ as drawn (44 px on touch), else its desktop width.
      const moreW = moreEl?.offsetWidth || (viewport.isPhone ? 44 : MORE_W);
      if (moreItems || keep.length < visible.length) keepW += moreW + (keep.length ? GAP : 0);
      // The natural title line (h1 + badges) can yield on crowded rows.
      let titleMin = 0;
      if (rootEl && titleEl) {
        const iconW = iconEl ? iconEl.offsetWidth + 8 : 0;
        const badgeW = badgeEl ? badgeEl.offsetWidth + 8 : 0;
        // The h1 is a flex row of shrinkable parts: add up their natural widths (+ the "/" margins).
        const full = Array.from(titleEl.children as HTMLCollectionOf<HTMLElement>).reduce((s, k) => s + k.scrollWidth + (k.classList.contains('ph-sep') ? 12 : 0), 0);
        titleMin = Math.ceil(full + iconW + badgeW);
        // A phone: a long title ellipsizes before a kept control is squeezed
        // into "⋯" (Threads on a 320 px screen hid its own ⋯ inside another).
        if (viewport.isPhone) titleMin = Math.min(titleMin, 96);
      }
      const lead = row?.querySelector<HTMLElement>(':scope > .ph-leading');
      const titleBlock = row?.querySelector<HTMLElement>(':scope > .ph-title-block');
      const inlineTabs = row?.querySelector<HTMLElement>(':scope > .ph-tabs-inline');
      const pane = row?.querySelector<HTMLElement>(':scope > .pane-controls');
      const side = row?.querySelector<HTMLElement>(':scope > .ph-side');
      const rowW = row ? row.clientWidth : 0;
      const fallbackWrapW = row ? 0 : wrapEl.clientWidth;
      let gap = 12;
      let chrome = 48;
      if (row) {
        if (!cachedRowMetrics || cachedRowMetrics.row !== row || cachedRowMetrics.width !== rowW) {
          const rs = getComputedStyle(row);
          const g = parseFloat(rs.columnGap) || 0;
          const c = parseFloat(rs.paddingInlineStart) + parseFloat(rs.paddingInlineEnd) + g;
          cachedRowMetrics = { row, width: rowW, gap: g, chrome: c };
        }
        gap = cachedRowMetrics.gap;
        chrome = cachedRowMetrics.chrome;
      }
      const leadW = lead ? lead.offsetWidth + gap : 0;
      const tabsNaturalW = inlineTabs ? inlineTabs.scrollWidth : 0;
      const tabsW = inlineTabs ? inlineTabs.offsetWidth + gap : 0;
      const titleNaturalW = titleBlock ? Math.max(titleMin, titleBlock.scrollWidth) : titleMin;
      const paneW = (pane ? pane.offsetWidth + gap : 0) + (side ? side.offsetWidth + gap : 0);
      const room = row ? Math.max(0, rowW - chrome - leadW - paneW) : Infinity;
      const wrapMin = Math.min(Math.ceil(keepW) + RING * 2, room);
      let need = visible.reduce((s, k) => s + (widthOf.get(k) ?? 0), 0) + GAP * Math.max(0, visible.length - 1);
      let tabsCap = 0; let titleCap = 0;
      if (row && rootEl) {
        const reserved = chrome + titleMin + leadW + paneW + (visible.length ? need + RING * 2 + gap : 0) + (moreItems ? moreW + GAP : 0);
        const tabRoom = room - wrapMin - Math.min(titleMin, 96) - gap;
        tabsCap = Math.floor(Math.max(0, Math.min(tabRoom, Math.max(rowW * tabsMin, rowW - reserved))));
        const others = chrome + leadW + tabsW + paneW + (visible.length ? need + RING * 2 + gap : 0);
        const effTabs = inlineTabs ? Math.min(tabsNaturalW, tabsCap) + gap : 0;
        titleCap = Math.floor(Math.max(0, Math.min(room - wrapMin - effTabs, Math.max(rowW * 0.45, rowW - others))));
      }
      let wrapW = fallbackWrapW;
      if (row) {
        const effTabsW = inlineTabs ? Math.min(tabsNaturalW, rootEl ? tabsCap : tabsNaturalW) + gap : 0;
        const effTitleFloor = rootEl ? Math.min(titleMin, titleCap) : titleMin;
        const effTitleWanted = rootEl ? Math.min(titleNaturalW, titleCap) : titleNaturalW;
        const free = Math.max(0, rowW - chrome - leadW - effTabsW - paneW);
        wrapW = Math.max(wrapMin, free - Math.max(effTitleFloor, Math.min(effTitleWanted, free - wrapMin)));
      }
      let avail = wrapW - RING * 2;
      const hidden: HTMLElement[] = [];
      if (moreItems) avail -= moreW + GAP;
      if (need > avail + 0.5) {
        if (!moreItems) avail -= moreW + GAP;
        const order = visible
          .map((el, i) => ({ el, i, p: Number(el.dataset.overflow ?? 0) || 0 }))
          .filter((o) => canCollapse(o.el))
          .sort((a, b) => a.p - b.p || b.i - a.i);
        for (const o of order) {
          if (need <= avail + 0.5) break;
          need -= (widthOf.get(o.el) ?? 0) + GAP;
          hidden.push(o.el);
        }
      }
      const focused = document.activeElement;
      const hidingFocus = focused instanceof HTMLElement && hidden.some((el) => el.contains(focused));
      // A page with its own ⋯ rows keeps the button: focus still goes back to
      // the action it came from once that action is on the bar again.
      const back = overflowFocus?.isConnected && !hidden.some((el) => el.contains(overflowFocus));
      const leavingMore = focused === moreEl && (moreItems ? !!back : hidden.length === 0);
      const expandedFocus = leavingMore ? overflowFocus ?? collapsed
        .flatMap((el) => el.matches('button, a, [role="button"]') ? [el] : Array.from(el.querySelectorAll<HTMLElement>('button, a, [role="button"]')))
        .find((el) => !el.matches(':disabled') && el.getAttribute('aria-disabled') !== 'true') : null;
      if (hidingFocus) overflowFocus = focused as HTMLElement;
      else if (focused !== moreEl) overflowFocus = null;

      // Single WRITE phase: apply CSS vars, clear staging flags, and toggle overflow visibility.
      if (rootEl && titleEl) styles.set(rootEl, rootEl.style, '--ph-title-min', `${titleMin}px`);
      styles.set(wrapEl, wrapEl.style, 'min-width', `${wrapMin}px`);
      if (row && rootEl) { styles.set(rootEl, rootEl.style, '--ph-tabs-max', `${tabsCap}px`); styles.set(rootEl, rootEl.style, '--ph-title-max', `${titleCap}px`); }
      const hiddenSet = new Set(hidden);
      for (const k of kids) {
        if (k.hasAttribute('data-ph-measuring')) k.removeAttribute('data-ph-measuring');
        const hide = hiddenSet.has(k);
        if (hide !== k.hasAttribute('data-ph-hidden')) k.toggleAttribute('data-ph-hidden', hide);
      }
      const next = kids.filter((k) => hiddenSet.has(k));
      if (next.length !== collapsed.length || next.some((k, i) => k !== collapsed[i])) collapsed = next;
      if (hidingFocus || leavingMore) {
        void tick().then(() => {
          // A user or another surface may have moved focus during this render.
          if (document.activeElement !== focused && document.activeElement !== document.body) return;
          const target = hidingFocus ? moreEl : expandedFocus;
          if (target?.isConnected && target.getClientRects().length && !target.matches(':disabled')) {
            target.focus({ preventScroll: true });
          }
          if (leavingMore) overflowFocus = null;
        });
      }
    } finally {
      measuring = false;
    }
  }

  let raf = 0;
  function schedule(): void {
    if (raf) return;
    raf = requestAnimationFrame(() => {
      raf = 0;
      measure();
    });
  }

  // Settings moves this header between its host and the section itself
  // at the drawer breakpoint. Observe the current nodes after each move.
  $effect(() => {
    if (!isPageActive() || !rootEl || !wrapEl || !actionsEl) return;
    gate.invalidate();
    schedule();
    const ro = new ResizeObserver((entries) => {
      gate.observe(entries);
      schedule();
    });
    ro.observe(rootEl);
    ro.observe(wrapEl);
    const row = wrapEl.parentElement;
    if (row) ro.observe(row);
    // Buttons appear/disappear/relabel with page state — re-fit on any change
    // inside the actions (our own data-ph-hidden writes are attributes, which
    // this observer ignores, so it can't loop). A mutation that leaves every
    // action's signature as it was is dropped by the gate in measure().
    const mo = new MutationObserver(schedule);
    // (A class flip resizes too: Git's verbs turn labels into icons by class.)
    mo.observe(actionsEl, { childList: true, subtree: true, characterData: true, attributeFilter: ['class'] });
    // A retitled page (another item selected) changes the title's minimum.
    const line = titleEl?.parentElement;
    if (line) mo.observe(line, { childList: true, subtree: true, characterData: true });
    return () => {
      ro.disconnect();
      mo.disconnect();
      if (raf) cancelAnimationFrame(raf);
      raf = 0;
    };
  });

  function labelOf(el: HTMLElement): string {
    // A button's visible text beats its `title`: the title is usually a
    // sentence of explanation ("Tidy layout into rows"), which made a long,
    // clipped menu row where the button itself read "Tidy". Text with no
    // letters (a bare count, a glyph) still defers to the title.
    const text = (el.textContent ?? '').replace(/\s+/g, ' ').trim();
    return (
      el.dataset.label ||
      el.getAttribute('aria-label') ||
      (/\p{L}/u.test(text) ? text : '') ||
      el.getAttribute('title') ||
      text ||
      'Action'
    );
  }

  function rowFor(el: HTMLElement): MenuItem {
    const disabled = (el as HTMLButtonElement).disabled === true || el.getAttribute('aria-disabled') === 'true';
    const label = labelOf(el);
    // The control's tooltip rides along (it usually says WHY a disabled
    // button is disabled — that reason was lost in the ⋯ menu).
    const tip = el.getAttribute('title');
    return {
      label,
      icon: el.dataset.icon,
      danger: el.classList.contains('danger'),
      disabled,
      title: tip && tip !== label ? tip : undefined,
      action: () => el.click(),
    };
  }

  function openMore(e: MouseEvent): void {
    const items: MenuItem[] = [];
    for (const el of collapsed) {
      if (el.matches('button, a, [role="button"]')) {
        items.push(rowFor(el));
      } else {
        const inner = Array.from(el.querySelectorAll<HTMLElement>('button, a, [role="button"]'));
        if (items.length && inner.length) items.push({ separator: true });
        for (const b of inner) items.push(rowFor(b));
      }
    }
    const extra = moreItems?.() ?? [];
    if (items.length && extra.length) items.push({ separator: true });
    items.push(...extra);
    // Directly under the button, end edges aligned (mirrored in RTL);
    // ContextMenu measures the real menu and clamps it into the viewport.
    ctxMenu.showAt(e.currentTarget as HTMLElement, items, { align: 'end' });
  }
</script>

{#snippet bar()}
<header
  bind:this={rootEl}
  class="page-header-bar chrome-material {klass}"
  class:desktop-pad={padTraffic}
  class:compact-top={compactRow}
  class:phone-top={phoneRow}
  class:has-below={tabsBelow}
  data-otto-drag-region
  use:windowDrag
  data-testid={isPageActive() ? 'page-header' : undefined}
>
  {#if navigation && !listPage}
    <div class="ph-navigation section-divider">{@render navigation()}</div>
  {/if}
  <div class="ph-row section-divider">
    {#if (leading && !listPage) || phoneRow || showPane || back}
      <div class="ph-leading">
        <HeaderChrome part="lead" drawer={phoneRow} {back} show={showPane} />
        {#if !listPage}{@render leading?.()}{/if}
      </div>
    {/if}
    {#if tabs && !listPage && !tabsBelow && tabsPlacement === 'start'}
      <div class="ph-tabs-inline">{@render tabs()}</div>
    {/if}
    <div class="ph-title-block">
      {#if icon}<span class="ph-icon" bind:this={iconEl}><Icon name={icon} size={16} /></span>{/if}
      <div class="ph-titles">
        <div class="ph-title-line">
          {#if listPage?.views}<div class="ph-views">{@render listPage.views()}</div>{:else}
          <h1 class="ph-title" title={listPage?.name ?? itemTitle ?? title} bind:this={titleEl}>
            {#each listPage ? [] : hosted ? [...host!.crumbs, ...crumbs] : crumbs as c (c.label)}
              <button class="ph-crumb" onclick={c.onclick}>{c.label}</button><span class="ph-sep" aria-hidden="true">/</span>
            {/each}
            <span class="ph-title-text">{#if listPage}{listPage.name}{:else if itemTitle}{itemTitle}{:else if titleContent}{@render titleContent()}{:else}{title}{/if}</span>
          </h1>{/if}
          {#if listPage}
            {#if listPage.count !== null}<span class="ph-badge" bind:this={badgeEl}>{listPage.count}</span>{/if}
          {:else if badge}<span class="ph-badge" bind:this={badgeEl}>{@render badge()}</span>{/if}
        </div>
        {#if subtitle && !listPage}<div class="ph-sub" title={subtitle}>{subtitle}</div>{/if}
      </div>
    </div>
    {#if tabs && !listPage && !tabsBelow && tabsPlacement === 'inline'}
      <div class="ph-tabs-inline">{@render tabs()}</div>
    {/if}
    <div class="ph-actions-wrap" bind:this={wrapEl}>
      <div class="ph-actions" bind:this={actionsEl}>
        {#if listPage}
          {#if listPage.primary}
            {@const p = listPage.primary}
            <button type="button" class="icon-btn ph-list-primary" data-keep onclick={p.onclick} title={p.label} aria-label={p.label} data-testid={p.testid}>
              <Icon name={p.icon} size={20} />
            </button>
          {/if}
        {:else if actions}{@render actions()}{/if}
        {@render host?.customize?.()}
      </div>
      {#if collapsed.length || moreItems}
        <button
          bind:this={moreEl}
          class="icon-btn ph-more"
          onclick={openMore}
          title="More actions"
          aria-label="More actions"
          aria-haspopup="menu"
        >
          <Icon name="more" size={16} />
        </button>
      {/if}
    </div>
    {#if hostsPane}<PaneControls />{:else if hostsPrimaryPane}<PaneControls pane="primary" />{/if}
    {#if showSideToggle}<HeaderChrome part="trail" />{/if}
  </div>
  {#if tabs && tabsBelow}
    <div class="ph-tabs-below">{@render tabs()}</div>
  {/if}
  {#if hostsBar}<AgentDrivingBar />{/if}
</header>
{/snippet}
{#if !hosted}{@render bar()}{/if}

<style>
  .page-header-bar {
    flex-shrink: 0;
    display: flex;
    flex-direction: column;
    user-select: none;
    -webkit-user-select: none;
    min-width: 0;
  }
  .ph-row {
    block-size: var(--chrome-row-h);
    flex: none;
    display: flex;
    align-items: center;
    gap: 8px;
    padding-inline: 16px 12px;
    min-width: 0;
  }
  .ph-navigation {
    display: flex;
    align-items: center;
    min-width: 0;
    padding: 4px 12px;
    min-block-size: var(--chrome-row-h);
  }
  .desktop-pad .ph-navigation,
  .desktop-pad .ph-row:first-child {
    padding-inline-start: 84px;
  }
  .ph-leading {
    display: flex;
    align-items: center;
    gap: 4px;
    flex-shrink: 0;
  }
  .ph-title-block {
    display: flex;
    align-items: center;
    gap: 8px;
    /* Natural width (no reserved minimum, so short titles don't leave a gap
       before inline tabs), capped at --ph-title-max (measured in JS: 45% of
       the row, or everything the actions leave free when there are few of
       them). When the actions need the room it shrinks — the subtitle
       ellipsizes — but never below its title line (--ph-title-min). */
    flex: 0 1 auto;
    min-width: min(var(--ph-title-min, 0px), var(--ph-title-max, 45%));
    max-width: var(--ph-title-max, 45%);
  }
  /* A snippet whose content is conditional can render nothing; the empty slot
     must not eat a flex gap. */
  .ph-leading:empty,
  .ph-badge:empty {
    display: none;
  }
  .ph-icon {
    display: inline-flex;
    color: var(--text-dim);
    flex-shrink: 0;
  }
  /* Title and subtitle share ONE baseline (the Design Hall section-header
     look), so the title sits at the same height on every page whether or not
     it has a subtitle — a stacked subtitle pushed the title up against the
     top edge and made headers jump between modules. */
  .ph-titles {
    display: flex;
    align-items: baseline;
    gap: 12px;
    min-width: 0;
  }
  .ph-title-line {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
    /* The subtitle yields first; the title only ellipsizes past the block. */
    flex: 0 0 auto;
    max-width: 100%;
  }
  .ph-title {
    margin: 0;
    font-size: var(--chrome-title-size);
    font-weight: 600;
    line-height: 20px;
    letter-spacing: -0.01em;
    color: var(--text);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    min-width: 0;
  }
  /* The h1 is a row: crumbs give up their room first, the page's own title
     last (an artifact header kept "Design Hall / …" and lost its name). */
  .ph-title {
    display: flex;
    align-items: baseline;
  }
  .ph-title-text,
  .ph-crumb {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .ph-title-text {
    flex: 0 1 auto;
  }
  .ph-crumb {
    /* Shrink weight is factor × width: this many orders above the title's 1 means the title
       loses nothing (not even the sub-pixel that shows an ellipsis) until the crumbs are gone. */
    flex: 0 999999 auto;
    border: none;
    background: none;
    padding: 0;
    font: inherit;
    font-weight: 500;
    color: var(--text-dim);
    cursor: pointer;
  }
  .ph-crumb:hover {
    color: var(--text);
  }
  .ph-sep {
    flex: none;
    color: var(--text-dim);
    opacity: 0.6;
    margin: 0 6px;
    font-weight: 400;
  }
  .ph-badge {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    flex-shrink: 0;
    font-size: var(--fs-xs);
    font-variant-numeric: tabular-nums;
    color: var(--text-dim);
    white-space: nowrap;
  }
  .ph-sub {
    flex: 1 1 auto;
    min-width: 0;
    font-size: var(--fs-s);
    line-height: 20px;
    color: var(--text-dim);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .ph-tabs-inline {
    display: flex;
    align-items: center;
    /* Cap wide tabs to the room left by the title and kept actions.
       On a phone the tabs move to the row below. */
    flex: 0 0 auto;
    max-width: var(--ph-tabs-max, 50%);
    min-width: 0;
    overflow-x: auto;
    scrollbar-width: none;
    /* A scroller clips on both axes: leave room for the tabs' focus rings
       (and a badge's overhang) instead of shaving them off. */
    padding: 4px;
    margin: -4px;
  }
  .ph-tabs-inline::-webkit-scrollbar {
    display: none;
  }
  .ph-tabs-inline > :global(.otabs) { border-block-end: 0; }
  .ph-actions-wrap {
    flex: 1 1 0;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 6px;
    /* Normally everything fits (lower-priority controls collapse into ⋯);
       if the never-collapse ones still don't, scroll rather than clip. */
    overflow-x: auto;
    overflow-y: hidden;
    scrollbar-width: none;
    /* Room for focus rings on the edge buttons (see RING). */
    padding: 4px;
    margin: -4px;
  }
  .ph-actions-wrap::-webkit-scrollbar {
    display: none;
  }
  .ph-actions {
    /* Right-aligned via auto margin (not justify-content: flex-end), so an
       overflowing row scrolls from its start instead of spilling off it. */
    margin-inline-start: auto;
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: nowrap;
    flex-shrink: 0;
    white-space: nowrap;
  }
  .ph-row :global(.btn:not(.customize-btn)) { block-size: var(--chrome-control-h); padding-inline: 8px; font-size: var(--fs-s); }
  .ph-row :global(.icon-btn) { inline-size: var(--chrome-control-h); block-size: var(--chrome-control-h); }
  .ph-actions > :global([data-ph-hidden]) { display: none !important; }
  .ph-actions > :global([data-ph-measuring]) { position: fixed !important; inset-block-start: -9999px !important; visibility: hidden !important; pointer-events: none !important; }
  .ph-more { flex-shrink: 0; }
  /* Phone: every header control takes a finger (44 px; design review 2, H8). */
  @media (max-width: 640px) and (pointer: coarse), (max-height: 500px) and (pointer: coarse) {
    .ph-actions :global(:is(.btn, .icon-btn)), .ph-more { min-block-size: 44px; min-inline-size: 44px; }
  }
  .compact-top .ph-row :global(.hc-btn:not(.desktop)) { inline-size: 38px; block-size: 44px; }
  /* Phone / tablet: the ONE top row (design.md §7.1, decision 12). */
  .page-header-bar.compact-top { background: var(--bg-sidebar); margin-block-start: calc(-1 * var(--safe-top)); padding-block-start: var(--safe-top); }
  .phone-top .ph-row { padding-inline: 2px; gap: 2px; }
  .phone-top .ph-title-block { max-width: none; flex: 1 1 auto; padding-inline-start: 4px; }
  /* A zero basis splits the spare width with the title and clips the
     last button even when all the actions fit. Size to the visible row. */
  .phone-top .ph-actions-wrap { flex: 0 1 auto; }
  .ph-list-primary { min-inline-size: 38px; }
  .ph-views { display: flex; align-self: stretch; min-width: 0; overflow-x: auto; scrollbar-width: none; }
  .ph-views :global(.otabs) { border-block-end: 0; }
  .ph-row :global(.phone-back) { block-size: 44px; }
  .ph-tabs-below { display: flex; align-items: center; padding-block: 4px; padding-inline: 20px 16px; min-width: 0; overflow-x: auto; scrollbar-width: none; }
  .ph-tabs-below::-webkit-scrollbar { display: none; }
  .ph-tabs-below:has(> :global(.otabs)) { padding: 0; flex-wrap: wrap; }
  .ph-tabs-below > :global(.otabs) { flex: 1 1 100%; border-block-end: 0; }
  @media (max-width: 640px) {
    .ph-row { padding-block: 0; padding-inline: 14px 10px; gap: 8px; }
    .ph-title-block { max-width: 60%; }
    /* The action retains its accessible name. Reserve the scarce space for
       the page name and give repeated create actions a single plus target. */
    .ph-actions :global(.ph-action-label), .ph-sub { display: none; }
    .ph-tabs-below { padding-block: 4px; padding-inline: 12px; }
  }
  /* Short touch screens still keep the shared row baseline. */
  @media (max-height: 500px) and (pointer: coarse) {
    .ph-sub { display: none; }
  }
</style>
