<script lang="ts">
  // The list / detail page layout (design.md §2–§4): a list pane, the content,
  // and optionally a Detail pane at the end of the content row.
  //
  //   desktop / tablet  [list pane | divider | content | detail]
  //                     the list is resizable (LIST_PANE, or `wide`), clamped
  //                     so the content keeps 480 px (the divider's range says
  //                     so), and can be hidden: ⋯ › "Hide <name>" or ⌘B; while
  //                     hidden PageHeader shows "Show <name>" in its leading slot.
  //   phone             push: the list IS the page until `open` — PageHeader
  //                     then shows the pane's header (☰ · name count · primary
  //                     · ⋯) — and after it the content is, with "‹ <name>"
  //                     in PageHeader (onback).
  //                     Both stay mounted, so going back and forth keeps the
  //                     list's scroll and the content's state.
  //   empty             no pane at all: the content (the page's EmptyState)
  //                     owns the page.
  //   nesting           the ListPane in `list` is this list (ListHost); a
  //                     ListPane in the content stands alone (own header, no
  //                     Hide, no push); a ListDetail in the content is a second
  //                     level (phone: two pushes, Back names the nearer list).
  //   nested, no room   a ListDetail inside another's content whose row can't
  //                     hold the list (min) + 480 pushes like a phone, its Back
  //                     in PageHeader at every size (paneKeys nestedPush).
  //   not on screen     a ListDetail with no width (inside a hidden tool tab or
  //                     a hidden stacked pane) claims nothing in PageHeader:
  //                     the Back names the nearest list the person can see.
  //
  // Width and hidden persist as otto.pane.<module>.<pane>.{w,hidden}; a page
  // that used other keys passes them once as `legacy`. Open on an item (the
  // last, else the first): lib/lastSelection `initialSelection`.
  //
  //   <ListDetail module="insights" name="Reports" open={!!openId} onback={() => (openId = null)} empty={reports.length === 0}>
  //     {#snippet list()}<ListPane count={reports.length} …>…</ListPane>{/snippet}
  //     <ReportView id={selectedId} />
  //   </ListDetail>
  import { getContext, setContext, tick, untrack, type Snippet } from 'svelte';
  import { canAutoFocus } from '../../dialogFocus';
  import Drawer from '../../../shell/Drawer.svelte';
  import PaneDivider from '../PaneDivider.svelte';
  import { viewport } from '../../stores/viewport.svelte';
  import { pageNav } from './pageNav.svelte';
  import { observeRowWidth } from './observeRowWidth';
  import { LIST_PANE, WIDE_LIST_PANE, fitPaneMax, loadPaneHidden, loadPaneW, nestedPush, paneKey, paneStorage, savePaneHidden, type PaneLegacy } from './paneKeys';
  import ListHost from './ListHost.svelte';
  import { LIST_DETAIL, LIST_HOST, type ListDetailCtx, type PaneHeader } from './context';
  import { usePageActive } from '../../pageActive.svelte';

  interface Props {
    /** Key scheme: otto.pane.<module>.<pane>.{w,hidden}. */
    module: string;
    pane?: string;
    /** The list's name: the phone Back says it, so do Hide / Show. */
    name: string;
    /** Phone: an item's content is the page (pushed). Ignored on desktop / tablet. */
    open: boolean;
    /** Phone Back: return to the list (keep the selection; it stays marked). */
    onback: () => void;
    /** A top-level pane hidden by its route can release the header before
     *  ResizeObserver fires. Changing header tabs during delivery resizes it again. */
    navVisible?: boolean;
    /** Phone: the open item's title after "‹ <name>" in PageHeader, when the
     *  page's header is shared by several views (Git: "#482 Fix the login"). */
    title?: string;
    /** The list has nothing: no pane; the content (an EmptyState) owns the page. */
    empty?: boolean;
    /** Any size: the list is the page and the content waits behind it, mounted
     *  (a table whose rows open into the list / detail layout: pull requests). */
    full?: boolean;
    /** Rich rows (pull requests): 420 · 280–720 instead of 280 · 220–420. */
    wide?: boolean;
    /** Keep the editor mounted and offer the list as a drawer when space is tight. */
    drawerBelow?: number;
    drawerOpen?: boolean;
    /** A default inside the range (Settings 240). */
    defaultWidth?: number;
    /** Old storage keys, read once. */
    legacy?: PaneLegacy;
    list: Snippet;
    /** The Detail pane (DetailPane), drawn at the end of the content row. */
    detail?: Snippet;
    testid?: string;
    children: Snippet;
  }
  let { module, pane = 'list', name, open, onback, navVisible, title, empty = false, full = false, wide = false, drawerBelow = 0, drawerOpen = $bindable(false), defaultWidth, legacy, list, detail, testid, children }: Props = $props();

  // svelte-ignore state_referenced_locally
  const range = wide ? WIDE_LIST_PANE : LIST_PANE;
  const store = paneStorage();
  // svelte-ignore state_referenced_locally
  const fallback = defaultWidth ?? range.default;
  // svelte-ignore state_referenced_locally
  let width = $state(loadPaneW(store, module, pane, range, legacy, fallback));
  // svelte-ignore state_referenced_locally
  let hidden = $state(loadPaneHidden(store, module, pane, legacy));
  let rowW = $state(0);

  const parent = getContext<ListDetailCtx | undefined>(LIST_DETAIL);
  // A phone, or a phone on its side (viewport.navDrawer), or a nested list
  // with no room beside its content (nestedPush): the list pushes. `full`
  // asks for the same layout, and the page drives `open` itself.
  const phone = $derived(viewport.navDrawer || full || nestedPush(rowW, range, !!parent));
  const drawer = $derived(!phone && drawerBelow > 0 && (rowW ? rowW < drawerBelow : viewport.isTablet));
  $effect(() => { if (!drawer && drawerOpen) drawerOpen = false; });
  const max = $derived(fitPaneMax(rowW, range));
  const listShown = $derived(!empty && (phone ? !open : !hidden));
  const contentShown = $derived(empty || !phone || open);

  let header = $state.raw<PaneHeader | null>(null);
  // Only a real phone hands the pane's header to the page header.
  const phoneList = $derived(viewport.navDrawer && listShown);

  let listEl: HTMLDivElement | null = $state(null);
  let mainEl: HTMLDivElement | null = $state(null);
  let lastListFocus: HTMLElement | null = null;
  let prevPhoneOpen = untrack(() => phone && open);
  let prevPhone = untrack(() => phone);

  // Phone push / Back focus management: hiding the previously focused pane
  // must not leave keyboard focus stranded in a hidden subtree. A window that
  // only became narrow opened nothing: focus elsewhere (a toolbar action)
  // stays where the person left it.
  $effect(() => {
    const isPhoneOpen = phone && open && !empty;
    const prev = prevPhoneOpen;
    prevPhoneOpen = isPhoneOpen;
    const narrowed = phone && !prevPhone;
    prevPhone = phone;
    if (!phone || empty || prev === isPhoneOpen) return;
    void tick().then(() => {
      const destination = isPhoneOpen ? mainEl : listEl;
      if (!destination || !canAutoFocus(destination) || destination.contains(document.activeElement)) return;
      const held = document.activeElement;
      if (narrowed && held && held !== document.body && !listEl?.contains(held)) return;
      let target: HTMLElement | null;
      if (isPhoneOpen) {
        target = destination.querySelector<HTMLElement>('h1, h2, h3');
        if (target && !target.hasAttribute('tabindex')) target.tabIndex = -1;
      } else {
        target = destination.contains(lastListFocus) ? lastListFocus
          : destination.querySelector<HTMLElement>('[aria-selected="true"], [aria-current="true"], button:not([disabled]), [tabindex="0"]');
      }
      (target ?? destination).focus({ preventScroll: true });
    });
  });

  function setHidden(h: boolean): void {
    if (drawer) { drawerOpen = !h; return; }
    hidden = h;
    savePaneHidden(store, module, pane, h);
  }

  const isPageActive = usePageActive();
  const visible = (): boolean => isPageActive() && (parent ? parent.contentVisible() : true);
  const depth = (parent?.depth ?? -1) + 1;
  const ctx: ListDetailCtx = {
    get name() {
      return name;
    },
    depth,
    get canHide() {
      return !phone && !empty && !drawer;
    },
    get phoneList() {
      return phoneList;
    },
    hide: () => setHidden(true),
    contentVisible: () => visible() && contentShown,
    setHeader: (h) => {
      header = h;
      return () => {
        if (header === h) header = null;
      };
    },
  };
  setContext(LIST_DETAIL, ctx);
  // Only the ListPane in `list` is this list (ListHost); one in the content or
  // the Detail pane is on its own.
  setContext(LIST_HOST, null);

  $effect(() => {
    if (!isPageActive()) return;
    return pageNav.claim({
      depth,
      active: () => visible() && (navVisible ?? rowW > 0),
      back: () => (phone && open && !empty ? { label: name, onclick: onback, title } : null),
      show: () => (!phone && (drawer || hidden) && !empty ? { label: name, onclick: () => setHidden(false) } : null),
      toggle: () => (!phone && !empty ? () => setHidden(drawer ? drawerOpen : !hidden) : null),
      listPage: () => (phoneList ? header : null),
    });
  });
</script>

<div class="ld" class:phone use:observeRowWidth={(w) => rowW = Math.round(w)} data-testid={testid}>
  {#if !empty && drawer}
    <Drawer bind:open={drawerOpen} side="left" label={name} title={name}>
      <ListHost {ctx}>{@render list()}</ListHost>
    </Drawer>
  {:else if !empty}
    <div
      bind:this={listEl}
      class="ld-list"
      hidden={!listShown}
      tabindex="-1"
      style:inline-size={phone ? undefined : `${Math.min(width, max)}px`}
      onfocusin={(e) => {
        if (e.target instanceof HTMLElement && e.target !== listEl) lastListFocus = e.target;
      }}
    >
      <ListHost {ctx}>{@render list()}</ListHost>
    </div>
    {#if listShown && !phone}
      <PaneDivider bind:width storageKey={paneKey(module, pane, 'w')} min={range.min} {max} defaultWidth={fallback} label="Resize {name}" />
    {/if}
  {/if}
  <div bind:this={mainEl} class="ld-main" hidden={!contentShown} tabindex="-1">
    <div class="ld-content">{@render children()}</div>
    {@render detail?.()}
  </div>
</div>

<style>
  .ld {
    flex: 1;
    display: flex;
    min-width: 0;
    min-height: 0;
    block-size: 100%;
  }
  .ld-list {
    flex: none;
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
  }
  .ld.phone .ld-list {
    flex: 1;
    inline-size: 100%;
  }
  .ld-main,
  .ld-content {
    flex: 1;
    display: flex;
    min-width: 0;
    min-height: 0;
  }
  .ld-content {
    flex-direction: column;
  }
  .ld-list[hidden],
  .ld-main[hidden] {
    display: none;
  }
</style>
