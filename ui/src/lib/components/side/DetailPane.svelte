<script lang="ts">
  // The ONE right-hand pane about the thing selected on this page (design.md
  // §3 "Detail pane"; grown from DockedDrawer): a 44 px header — the title, or
  // the pane's views as underline tabs (`views`, a Tabs), at most ONE action,
  // ⋯ when `menu` is given, Close — a scrolling body and an optional footer
  // (row navigation "‹ Previous · 3 of 50 · Next ›").
  //
  //   inline   while the content beside it keeps `minContent` (480 px):
  //            resizable (300–560, default 380), persisted as
  //            otto.pane.<module>.<pane>.w; Esc closes, focus returns.
  //   sheet    otherwise (and always on a phone, or a phone on its side —
  //            viewport.navDrawer): a right sheet over the content — full
  //            width on a phone — with the shell Drawer's
  //            backdrop, focus trap and Esc.
  //
  // `control` (a DetailOpen) instead of open / onclose / ontoggle: open beside
  // the content by default, as a sheet only when asked (detailOpen.svelte.ts).
  //
  // `ontoggle` makes ⌥⌘B open / close it. Put it at the end of a ListDetail's
  // content row (its `detail` snippet) or of any flex row.
  //
  //   <DetailPane module="aws" pane="instance" open={!!sel} title="Instance" onclose={() => (sel = null)}>…</DetailPane>
  import type { Snippet } from 'svelte';
  import Drawer from '../../../shell/Drawer.svelte';
  import Icon from '../Icon.svelte';
  import PaneDivider from '../PaneDivider.svelte';
  import { ctxMenu, type MenuItem } from '../../contextmenu.svelte';
  import { dialogReturnTarget } from '../../dialogFocus';
  import { ui } from '../../stores/ui.svelte';
  import HeaderChrome from './HeaderChrome.svelte';
  import { viewport } from '../../stores/viewport.svelte';
  import { tick, untrack } from 'svelte';
  import { detailRoom } from './detailRoom.svelte';
  import { pageNav } from './pageNav.svelte';
  import { usePageActive } from '../../pageActive.svelte';
  import { observeRowWidth } from './observeRowWidth';
  import type { DetailOpen } from './detailOpen.svelte';
  import { DETAIL_PANE, MIN_CONTENT, detailFit, fitPaneMax, loadPaneW, paneKey, paneStorage, type PaneLegacy, type PaneRange } from './paneKeys';

  interface Props {
    /** With `control`: an extra condition (e.g. "a note is open"). */
    open?: boolean;
    /** Inline by default, a sheet only when asked: replaces open / onclose / ontoggle. */
    control?: DetailOpen;
    /** Heading and accessible name ("Thread details"). */
    title: string;
    onclose?: () => void;
    /** Omit when the page already has a persistent toggle above this column. */
    inlineClose?: boolean;
    /** Yield a conflicting sheet to the shell. Keep the module selection. */
    shareEdge?: boolean;
    /** ⌥⌘B: open / close from the keyboard. */
    ontoggle?: () => void;
    module: string;
    pane?: string;
    /** Inside the shared range; a pane that must grow further (a Threads surface) passes its own. */
    range?: PaneRange;
    /** The old width key, read once. */
    legacy?: PaneLegacy;
    /** What the content keeps before this pane becomes a sheet. */
    minContent?: number;
    /** Take all the room the content leaves. */
    maximized?: boolean;
    /** Bound: the pane is presented as a sheet right now. */
    sheet?: boolean;
    /** The pane's views in place of the title (Details | Changes | Files). */
    views?: Snippet;
    /** The ONE header action. */
    action?: Snippet;
    menu?: () => MenuItem[];
    menuLabel?: string;
    footer?: Snippet;
    testid?: string;
    children: Snippet;
  }
  let {
    open: openProp = true,
    control,
    title,
    onclose: oncloseProp,
    inlineClose = true,
    shareEdge = false,
    ontoggle: ontoggleProp,
    module,
    pane = 'detail',
    range = DETAIL_PANE,
    legacy,
    minContent = MIN_CONTENT,
    maximized = $bindable(false),
    sheet = $bindable(false),
    views,
    action,
    menu,
    menuLabel,
    footer,
    testid,
    children,
  }: Props = $props();

  const store = paneStorage();
  // svelte-ignore state_referenced_locally
  let width = $state(loadPaneW(store, module, pane, range, legacy));
  // A pane that changes key (another surface) reads that key's width.
  // svelte-ignore state_referenced_locally
  let loadedKey = paneKey(module, pane, 'w');
  $effect.pre(() => {
    const key = paneKey(module, pane, 'w');
    if (key === loadedKey) return;
    loadedKey = key;
    width = loadPaneW(store, module, pane, range, legacy);
  });

  let anchor = $state<HTMLElement | null>(null);
  let rowW = $state(0);
  let rowSize: ReturnType<typeof observeRowWidth> | undefined;
  $effect(() => {
    const row = anchor?.parentElement;
    if (!row) return;
    rowSize = observeRowWidth(row, (w) => rowW = w);
    return () => {
      rowSize?.destroy();
      rowSize = undefined;
    };
  });
  const requested = $derived(openProp && (control?.open ?? true));
  const room = detailRoom({
    get min() { return range.min; },
    get wanted() { return maximized ? Infinity : width; },
    get keep() { return minContent; },
  });
  $effect.pre(() => {
    const row = anchor?.parentElement;
    if (requested && row) return room.join(row);
  });
  const available = $derived(room.available(rowW));
  const fit = $derived(detailFit(available, width, range, minContent, maximized));
  // A phone, or a phone on its side (navDrawer): always a sheet.
  $effect.pre(() => {
    sheet = viewport.navDrawer || fit.sheet;
    const s = sheet;
    untrack(() => control?.present(s));
  });
  // Register the requested pane, even while suspended. Otherwise the size
  // calculation can alternate between sheet and inline on every resize.
  let suspended = $state(false);
  $effect.pre(() => {
    if (!shareEdge || !requested) { suspended = false; return; }
    if (ui.rightOpenNow) { suspended = sheet || ui.rightOverlayMode; return; }
    if (ui.rightOverlayMode) { suspended = false; return; }
    if (!suspended) return;
    // The last ResizeObserver measurement still includes the shell. Wait
    // for its removal before deciding whether to mount a modal sheet.
    void tick().then(() => {
      if (!ui.rightOpenNow) {
        rowSize?.measure();
        suspended = false;
      }
    });
  });
  const open = $derived(requested && !suspended && (!shareEdge || !sheet || room.last()));
  const onclose = (): void => (control ? control.set(false) : oncloseProp?.());
  const ontoggle = $derived(ontoggleProp ?? (control ? () => control.toggle() : undefined));

  const isPageActive = usePageActive();
  $effect(() => (ontoggle && isPageActive() ? pageNav.claimDetail(ontoggle) : undefined));

  // Inline focus return (the sheet's Drawer owns its own): closing unmounts
  // the focused control; hand focus back to what opened the pane.
  let column = $state<HTMLElement | null>(null);
  $effect(() => {
    if (!open || sheet) return;
    let opener = dialogReturnTarget();
    const onFocusIn = (e: FocusEvent): void => {
      const t = e.target;
      if (t instanceof HTMLElement && t !== document.body && !column?.contains(t)) opener = t;
    };
    document.addEventListener('focusin', onFocusIn);
    return () => {
      document.removeEventListener('focusin', onFocusIn);
      const target = opener;
      queueMicrotask(() => {
        const now = document.activeElement;
        if (target?.isConnected && (!now || now === document.body)) target.focus({ preventScroll: true });
      });
    };
  });

  function onKey(e: KeyboardEvent): void {
    if (!open || sheet || e.isComposing || e.key !== 'Escape' || e.defaultPrevented) return;
    const t = e.target as HTMLElement | null;
    if (t && (t.tagName === 'INPUT' || t.tagName === 'TEXTAREA' || t.tagName === 'SELECT' || t.isContentEditable)) return;
    if (!column?.contains(t)) return;
    if (document.querySelector('[aria-modal="true"]')) return;
    e.stopPropagation();
    onclose();
  }

  $effect(() => {
    if (!open || sheet) return;
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  });

  function openMenu(e: MouseEvent): void {
    if (menu) ctxMenu.showAt(e.currentTarget as HTMLElement, menu(), { align: 'end' });
  }
</script>

<span class="dp-anchor" bind:this={anchor} aria-hidden="true"></span>

{#snippet head()}
  <div class="dp-head">
    {#if views}<div class="dp-views">{@render views()}</div>{:else}<h2 class="dp-title">{title}</h2>{/if}
    {@render action?.()}
    {#if menu}
      <button type="button" class={menuLabel ? 'btn small ghost' : 'icon-btn'} aria-haspopup="menu" aria-label="{title} actions" title={menuLabel ?? 'More'} onclick={openMenu}>
        {#if menuLabel}{menuLabel} <Icon name="chevronDown" size={12} />{:else}<Icon name="more" size={16} />{/if}
      </button>
    {/if}
    {#if shareEdge && sheet && open}<HeaderChrome part="panel" />{/if}
    {#if sheet || inlineClose}
      <button type="button" class="icon-btn" onclick={onclose} aria-label="Close {title}" title="Close {title}" aria-keyshortcuts="Escape" data-testid={testid ? `${testid}-close` : undefined}>
        <Icon name="x" size={16} />
      </button>
    {/if}
  </div>
{/snippet}

{#if open && !sheet}
  <!-- A manual resize starts at the widened edge and exits Widen mode.
       The saved width remains untouched until the user actually resizes. -->
  <PaneDivider
    bind:width={() => maximized ? fit.shown : width, (w) => { maximized = false; width = w; }}
    storageKey={paneKey(module, pane, 'w')} min={range.min} max={fitPaneMax(available, range, minContent)} defaultWidth={range.default} invert label="Resize {title}" />
{/if}

{#snippet content()}
  <aside bind:this={column} class="detail-pane" class:sheet data-preserve-focus hidden={!open}
    style:inline-size={sheet ? undefined : `${fit.shown}px`} aria-label={title} data-testid={testid}>
    {@render head()}
    <div class="dp-body">{@render children()}</div>
    {#if footer}<footer class="dp-foot">{@render footer()}</footer>{/if}
  </aside>
{/snippet}

{#if requested && (sheet || shareEdge)}
  <!-- The same subtree moves between inline, suspended and sheet states.
       Notes in progress, the selected tab and editor focus survive. -->
  <Drawer {open} inline={!sheet || !open} side="right" label={title} width={viewport.isPhone ? '100vw' : 'min(92vw, 420px)'} bare {onclose}>
    {@render content()}
  </Drawer>
{:else if open}
  {@render content()}
{/if}

<style>
  .detail-pane[hidden] { display: none; }
  .dp-anchor {
    flex: none;
    inline-size: 0;
  }
  /* The third plane (redesign.md "DetailPane"): content-coloured, one hairline
     on the edge it opens from. */
  .detail-pane {
    flex: none;
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
    block-size: 100%;
    background: var(--surface);
    border-inline-start: 1px solid var(--separator);
  }
  .detail-pane.sheet {
    flex: 1;
    inline-size: 100%;
    border: 0;
  }
  /* 44 px: a 15/600 title, or the views as underline tabs whose 2 px accent
     line sits on the header's hairline (an inset shadow, so the tab paints
     over it); then ⋯ and Close as 28 px icon buttons. */
  .dp-head {
    flex: none;
    display: flex;
    align-items: center;
    gap: 2px;
    block-size: 44px;
    padding-inline: 16px 6px;
    box-shadow: inset 0 -1px 0 var(--separator);
  }
  .dp-head :global(.icon-btn) {
    inline-size: 28px;
    block-size: 28px;
  }
  .dp-title {
    flex: 1;
    min-width: 0;
    margin: 0;
    font-size: var(--fs-l);
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .dp-views {
    flex: 1;
    min-width: 0;
    display: flex;
    align-self: stretch;
    align-items: center;
    overflow-x: auto;
    scrollbar-width: none;
  }
  .dp-views :global(.otabs) {
    flex: 1;
    align-self: stretch;
    padding-inline: 0;
    border: 0;
  }
  .dp-views :global(.otabs-list:not(:has(.otab-pair))) {
    gap: 14px;
  }
  /* Beats Tabs' own .small .otab (its padding and 11 px). */
  .dp-head .dp-views :global(.otabs-list > .otab) {
    padding-block: 0;
    padding-inline: 2px;
    margin-block-end: 0;
    font-size: var(--fs-m);
    font-weight: 500;
  }
  .dp-head .dp-views :global(.otabs-list > .otab.on) {
    font-weight: 600;
  }
  .dp-head .dp-views :global(.otabs .otab-count) {
    font-size: var(--fs-xs);
    font-weight: 500;
  }
  .dp-body {
    flex: 1;
    min-height: 0;
    overflow: auto;
    display: flex;
    flex-direction: column;
  }
  /* The key / value facts of the item: a 96 px dim key column, 12 px.
     `<dl class="dp-kv"><dt>State</dt><dd>…</dd>…</dl>` inside the pane's
     padded content (16 px in, like the rows' text edge). */
  .dp-body :global(.dp-kv) {
    display: grid;
    grid-template-columns: 96px minmax(0, 1fr);
    gap: 8px 12px;
    margin: 0;
    font-size: var(--fs-s);
  }
  .dp-body :global(.dp-kv dt) {
    min-width: 0;
    color: var(--text-dim);
  }
  .dp-body :global(.dp-kv dd) {
    min-width: 0;
    margin: 0;
    overflow-wrap: anywhere;
  }
  .dp-foot {
    flex: none;
    display: flex;
    align-items: center;
    gap: 8px;
    min-block-size: 40px;
    padding-inline: 16px 8px;
    border-block-start: 1px solid var(--separator);
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  /* A phone sheet: the 52 px phone header row, finger-sized controls. */
  @media (max-width: 640px) {
    .dp-head {
      block-size: 52px;
      padding-inline-end: 4px;
    }
    .dp-head :global(.icon-btn) {
      inline-size: 44px;
      block-size: 44px;
    }
  }
</style>
