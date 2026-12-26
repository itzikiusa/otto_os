<script module lang="ts">
  // Box bodies load on demand, one chunk per kind: the Home chunk no longer
  // carries every kind's dependencies (the DB box alone reaches ResultsGrid →
  // CodeMirror). One promise per kind, shared by every tile on every space;
  // `bodies` is reactive so a tile renders the moment its kind resolves and a
  // second tile of a loaded kind renders synchronously (no skeleton flash).
  import type { Component } from 'svelte';
  import { SvelteMap } from 'svelte/reactivity';
  // Bodies take different subsets of { box, viewId, zoomed, tick, active }.
  type BoxBody = Component<any>;
  const BODY_LOADERS: Record<string, () => Promise<{ default: BoxBody }>> = {
    sessions: () => import('./boxes/SessionsBox.svelte'),
    'db-dashboard': () => import('./boxes/DbDashboardBox.svelte'),
    k8s: () => import('./boxes/K8sBox.svelte'),
    insights: () => import('./boxes/InsightsBox.svelte'),
    usage: () => import('./boxes/UsageBox.svelte'),
    'pr-queue': () => import('./boxes/PrQueueBox.svelte'),
    automations: () => import('./boxes/AutomationsBox.svelte'),
    'status-pages': () => import('./boxes/StatusPagesBox.svelte'),
  };
  const bodies = new SvelteMap<string, BoxBody>();
  const inflight = new Map<string, Promise<void>>();
  function loadBody(kind: string): Promise<void> {
    const load = BODY_LOADERS[kind];
    if (!load) return Promise.resolve();
    let p = inflight.get(kind);
    if (!p) {
      p = load().then(
        (m) => void bodies.set(kind, m.default),
        (e: unknown) => {
          inflight.delete(kind); // let Retry re-import
          throw e;
        },
      );
      inflight.set(kind, p);
    }
    return p;
  }
</script>

<script lang="ts">
  import { rowMenu } from '../../lib/rowMenu';
  // One widget on the Home desktop: a quiet header (kind icon + title; the
  // refresh / zoom / menu controls surface on hover or focus), the kind’s live
  // body, and — in the grid — a drag grip for reordering plus a corner handle
  // for resizing in grid units. Zoom is in place: the SAME instance fills the
  // stage without the grid affordances, so its body keeps its data (no
  // re-fetch, no re-run of a DB widget's SQL), while its siblings are
  // `covered` (hidden, inert, paused). Widgets are opaque content cards
  // resting on the ambient backdrop (elevation 1, --shadow-card).
  import Icon from '../../lib/components/Icon.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { router } from '../../lib/router.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { home, COLS, GAP_PX, MAX_BOXES, MIN_H, MAX_H, MIN_W, ROW_PX, type HomeBox } from './home.svelte';
  import { kindDef } from '../../lib/home/kinds';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';

  interface Props {
    box: HomeBox;
    viewId: string;
    zoomed?: boolean;
    /** Index within the view (for the move-left/right menu). */
    index?: number;
    count?: number;
    /** Drag-reorder plumbing (grid only). */
    ondragbox?: (id: string) => void;
    ondropon?: (id: string) => void;
    /** False while the box’s space is not the one on screen (every space
     *  stays mounted): the body pauses its poller and keeps its data. */
    active?: boolean;
    /** Another box of this space is zoomed over this one: hidden + inert. */
    covered?: boolean;
  }
  let { box, viewId, zoomed = false, index = 0, count = 1, ondragbox, ondropon, active = true, covered = false }: Props = $props();

  const def = $derived(kindDef(box.kind));
  const Body = $derived(bodies.get(box.kind) ?? null);
  // Leaving zoom keeps keyboard focus on this widget: if focus fell to the
  // page (the control that had it was hidden), park it on the zoom button.
  let zoomBtn = $state<HTMLButtonElement | null>(null);
  let wasZoomed = false;
  $effect(() => {
    const z = zoomed;
    if (wasZoomed && !z && (!document.activeElement || document.activeElement === document.body)) zoomBtn?.focus();
    wasZoomed = z;
  });
  const hasLoader = $derived(box.kind in BODY_LOADERS);
  let loadFailed = $state<string | null>(null);
  let loadAttempt = $state(0);
  let el = $state<HTMLElement | null>(null);
  let inView = $state(typeof IntersectionObserver === 'undefined');
  let bodyActivated = $state(false);
  $effect(() => {
    const node = el;
    if (!node || typeof IntersectionObserver === 'undefined') {
      inView = true;
      return;
    }
    const io = new IntersectionObserver(
      (entries) => {
        for (const entry of entries) {
          inView = entry.isIntersecting;
        }
      },
      { rootMargin: '120px' },
    );
    io.observe(node);
    return () => io.disconnect();
  });
  const effectiveActive = $derived(active && (zoomed || inView));
  $effect(() => {
    if (effectiveActive) bodyActivated = true;
  });
  $effect(() => {
    const kind = box.kind;
    void loadAttempt;
    if (!bodyActivated && !effectiveActive) return;
    if (bodies.has(kind)) return;
    let live = true;
    loadFailed = null;
    loadBody(kind).catch((e) => {
      if (live) loadFailed = loadErrorText(e);
    });
    return () => {
      live = false;
    };
  });
  function retryLoad(): void {
    loadAttempt += 1;
  }
  // What the body adds to the title ("Usage, 7 days"); '' = nothing.
  let note = $state('');
  // Bumped by the header’s refresh button; each box body re-fetches on change.
  let tick = $state(0);

  // ── Resize (grid units) ──────────────────────────────────────────────────
  // Pointer-capture drag on the corner handle. The column width is measured
  // from the tile’s own box (cols = current span) so no grid metrics need to
  // be threaded down; rows are the fixed ROW_PX unit.
  let resizing = $state(false);
  let stopResize: (() => void) | null = null;
  let dragging = false;
  $effect(() => () => {
    stopResize?.();
    if (dragging) {
      dragging = false;
      home.interacting = false;
    }
  });
  function onResizeStart(e: PointerEvent): void {
    if (!el || viewport.isPhone) return;
    e.preventDefault();
    stopResize?.();
    const target = e.currentTarget as HTMLElement;
    target.setPointerCapture(e.pointerId);
    const rect = el.getBoundingClientRect();
    const colPx = (rect.width - GAP_PX * (box.w - 1)) / box.w + GAP_PX;
    const rowPx = ROW_PX + GAP_PX;
    const startX = e.clientX;
    const startY = e.clientY;
    const w0 = box.w;
    const h0 = box.h;
    const dir = getComputedStyle(el).direction === 'rtl' ? -1 : 1;
    resizing = true;
    home.interacting = true;
    let changed = false;
    const move = (ev: PointerEvent): void => {
      const w = Math.min(COLS, Math.max(MIN_W, Math.round(w0 + ((ev.clientX - startX) * dir) / colPx)));
      const h = Math.min(MAX_H, Math.max(MIN_H, Math.round(h0 + (ev.clientY - startY) / rowPx)));
      if (w !== box.w || h !== box.h) {
        changed = true;
        // Live visual resize without thrashing localStorage on every pointermove;
        // committed once on pointerup/pointercancel.
        home.resizeBox(viewId, box.id, w, h, false);
      }
    };
    const up = (): void => {
      target.removeEventListener('pointermove', move);
      target.removeEventListener('pointerup', up);
      target.removeEventListener('pointercancel', up);
      if (stopResize === up) stopResize = null;
      resizing = false;
      home.interacting = false;
      if (changed) {
        changed = false;
        home.commitLayout();
      }
    };
    stopResize = up;
    target.addEventListener('pointermove', move);
    target.addEventListener('pointerup', up);
    target.addEventListener('pointercancel', up);
  }

  // Keyboard resize on the handle: arrows nudge one grid unit.
  function onResizeKey(e: KeyboardEvent): void {
    const dir = el && getComputedStyle(el).direction === 'rtl' ? -1 : 1;
    const d: Record<string, [number, number]> = { ArrowRight: [dir, 0], ArrowLeft: [-dir, 0], ArrowDown: [0, 1], ArrowUp: [0, -1] };
    const v = d[e.key];
    if (!v) return;
    e.preventDefault();
    home.resizeBox(viewId, box.id, box.w + v[0], box.h + v[1]);
  }

  // ── Drag reorder (HTML5 DnD on the header handle) ───────────────────────
  let dragOver = $state(false);
  function onDragStart(e: DragEvent): void {
    e.dataTransfer?.setData('text/plain', box.id);
    if (e.dataTransfer) e.dataTransfer.effectAllowed = 'move';
    dragging = true;
    home.interacting = true;
    ondragbox?.(box.id);
  }
  function onDragEnd(): void {
    dragging = false;
    home.interacting = false;
  }
  function onDragOver(e: DragEvent): void {
    if (!ondropon) return;
    e.preventDefault();
    dragOver = true;
  }
  function onDrop(e: DragEvent): void {
    e.preventDefault();
    dragOver = false;
    ondropon?.(box.id);
  }
  // Double-clicking the header bar (outside its action buttons) toggles zoom;
  // keyboard users use the explicit Zoom <button> right inside the header.
  function headZoom(node: HTMLElement): { destroy(): void } {
    const onDblClick = (e: MouseEvent): void => {
      if ((e.target as HTMLElement | null)?.closest('button')) return;
      home.toggleZoom(box.id);
    };
    node.addEventListener('dblclick', onDblClick);
    return {
      destroy() {
        node.removeEventListener('dblclick', onDblClick);
      },
    };
  }

  function onDragLeave(): void {
    dragOver = false;
  }
  // Attach context-menu and drop-target listeners to the landmark <section>;
  // keyboard users reach the same actions via `use:rowMenu` and the header's
  // explicit <button> controls (Refresh, Zoom, Widget options → Move left/right).
  function boxSurface(node: HTMLElement): { destroy(): void } {
    node.addEventListener('contextmenu', menu);
    node.addEventListener('dragover', onDragOver);
    node.addEventListener('dragleave', onDragLeave);
    node.addEventListener('drop', onDrop);
    return {
      destroy() {
        node.removeEventListener('contextmenu', menu);
        node.removeEventListener('dragover', onDragOver);
        node.removeEventListener('dragleave', onDragLeave);
        node.removeEventListener('drop', onDrop);
      },
    };
  }

  function menu(e: MouseEvent | KeyboardEvent): void {
    const others = home.views.filter((v) => v.id !== viewId);
    ctxMenu.show(e, [
      { label: 'Refresh', icon: 'refresh', action: () => (tick += 1) },
      { label: zoomed ? 'Exit zoom' : 'Zoom in', icon: zoomed ? 'minimize' : 'maximize', action: () => home.toggleZoom(box.id) },
      { label: `Open ${def.label}`, icon: 'external', action: () => router.go(def.route) },
      { separator: true },
      ...(zoomed
        ? []
        : [
            { label: 'Move left', icon: 'chevronLeft', disabled: index <= 0, action: () => home.moveBox(viewId, box.id, index - 1) },
            { label: 'Move right', icon: 'chevronRight', disabled: index >= count - 1, action: () => home.moveBox(viewId, box.id, index + 1) },
            { label: 'Fill width', icon: 'maximize', disabled: box.w === COLS, action: () => home.resizeBox(viewId, box.id, COLS, box.h) },
            { label: 'Reset size', icon: 'square', action: () => home.resizeBox(viewId, box.id, def.w, def.h) },
          ]),
      ...others.map((v) => {
        const isFull = v.boxes.length >= MAX_BOXES;
        return {
          label: isFull ? `Move to “${v.name}” (full)` : `Move to “${v.name}”`,
          icon: 'grid',
          disabled: isFull,
          action: () => {
            home.moveBoxToView(viewId, box.id, v.id);
          },
        };
      }),
      { separator: true },
      { label: 'Remove widget', icon: 'trash', danger: true, action: () => home.removeBox(viewId, box.id) }, // ui-guards: allow — instant, no confirm (the widget re-adds from Add widget)
    ]);
  }
</script>

<section
  use:rowMenu
  use:boxSurface
  class="hbox"
  class:zoomed
  class:resizing
  class:drag-over={dragOver}
  bind:this={el}
  style:grid-column={zoomed || viewport.isPhone ? null : `span ${box.w}`}
  style:grid-row={zoomed ? null : `span ${box.h}`}
  data-kind={box.kind}
  data-box-id={box.id}
  hidden={covered}
  inert={covered}
  aria-label={def.label}
>
  <header class="hb-head" use:headZoom>
    {#if !zoomed && !viewport.isPhone}
      <span class="grip" draggable="true" ondragstart={onDragStart} ondragend={onDragEnd} title="Drag to reorder" aria-hidden="true"><Icon name="grip" size={12} /></span>
    {/if}
    <span class="hb-icon"><Icon name={def.icon} size={13} /></span>
    <span class="hb-title ellipsis">{def.label}{note ? `, ${note}` : ''}</span>
    <button class="icon-btn" onclick={() => (tick += 1)} title="Refresh {def.label}" aria-label="Refresh {def.label}"><Icon name="refresh" size={12} /></button>
    <button class="icon-btn" bind:this={zoomBtn} onclick={() => home.toggleZoom(box.id)} title={zoomed ? 'Exit zoom' : 'Zoom in'} aria-label={zoomed ? 'Exit zoom' : 'Zoom in'} aria-keyshortcuts={zoomed ? 'Escape' : undefined}>
      <Icon name={zoomed ? 'minimize' : 'maximize'} size={12} />
    </button>
    <button class="icon-btn" onclick={menu} title="{def.label} widget options" aria-label="{def.label} widget options" aria-haspopup="menu"><Icon name="more" size={14} /></button>
  </header>
  <div class="hb-body">
    {#if Body && bodyActivated}
      <Body {box} {viewId} {zoomed} {tick} active={effectiveActive} onnote={(text: string) => (note = text)} />
    {:else if loadFailed}
      <LoadState what="this widget" variant="compact" error={loadFailed} empty={true} onretry={retryLoad} />
    {:else if hasLoader}
      <Skeleton rows={3} />
    {/if}
  </div>
  {#if !zoomed && !viewport.isPhone}
    <div
      class="resize"
      role="slider"
      tabindex="0"
      aria-label="Resize {def.label} ({box.w} × {box.h})"
      aria-valuetext="{box.w} columns by {box.h} rows"
      aria-valuenow={box.w}
      aria-valuemin={MIN_W}
      aria-valuemax={COLS}
      title="Drag to resize · arrows to nudge"
      onpointerdown={onResizeStart}
      onkeydown={onResizeKey}
    ></div>
  {/if}
</section>

<style>
  .hbox {
    position: relative;
    display: flex;
    flex-direction: column;
    min-height: 0;
    min-width: 0;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius-l);
    box-shadow: var(--shadow-card);
    overflow: hidden;
    transition: box-shadow var(--dur-fast) ease-out, border-color var(--dur-fast) ease-out;
  }
  .hbox.resizing {
    border-color: var(--accent);
    box-shadow: 0 0 0 2px var(--accent-line);
    user-select: none;
  }
  .hbox.drag-over {
    border-color: var(--accent);
  }
  /* `hidden` must win over the flex display above. */
  .hbox[hidden] {
    display: none;
  }
  /* Zoomed in place over the stage (HomePage's `.desk.zooming` is the
     containing block; its other content is hidden). */
  .hbox.zoomed {
    position: absolute;
    inset: var(--zoom-inset, 16px);
    z-index: 1;
  }
  .hb-head {
    display: flex;
    align-items: center;
    gap: 6px;
    min-height: 36px;
    padding-block: 6px 2px; padding-inline: 12px 6px;
    color: var(--text-dim);
    flex: none;
    user-select: none;
  }
  .hb-icon {
    display: grid;
    place-items: center;
    width: 22px;
    height: 22px;
    flex: none;
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text-dim);
  }
  /* Calm at rest: the header controls surface on hover / keyboard focus
     (always shown where there is no hover, e.g. touch). */
  @media (hover: hover) {
    .hb-head .icon-btn,
    .grip {
      opacity: 0;
      transition: opacity var(--dur-fast) ease-out;
    }
    .hbox:hover .hb-head .icon-btn,
    .hbox:hover .grip,
    .hbox:focus-within .hb-head .icon-btn,
    .hbox:focus-within .grip,
    .hbox.zoomed .hb-head .icon-btn {
      opacity: 1;
    }
  }
  .grip {
    display: inline-grid;
    place-items: center;
    cursor: grab;
    color: var(--text-dim);
    margin-inline-start: -8px;
    width: 12px;
  }
  .grip:active {
    cursor: grabbing;
  }
  .hb-title {
    flex: 1;
    min-width: 0;
    font-size: var(--fs-m);
    font-weight: 600;
    color: var(--text);
  }
  .hb-body {
    flex: 1;
    min-height: 0;
    padding: 6px 12px 12px;
    display: flex;
    flex-direction: column;
    overflow: hidden;
  }
  .hb-body > :global(*) {
    flex: 1;
    min-height: 0;
  }
  .resize {
    position: absolute;
    inset-inline-end: 0;
    bottom: 0;
    width: 16px;
    height: 16px;
    cursor: nwse-resize;
    touch-action: none;
  }
  :global([dir='rtl']) .resize {
    cursor: nesw-resize;
  }
  .resize::after {
    content: '';
    position: absolute;
    inset-inline-end: 3px;
    bottom: 3px;
    width: 8px;
    height: 8px;
    border-inline-end: 2px solid var(--text-dim);
    border-bottom: 2px solid var(--text-dim);
    border-end-end-radius: 2px;
    /* Revealed on hover/focus only: a permanent corner mark on every box was
       visual noise. */
    opacity: 0;
    transition: opacity var(--dur-fast) ease-out;
  }
  .hbox:hover .resize::after,
  .resize:focus-visible::after {
    opacity: 0.7;
  }
  .resize:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  .ellipsis {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
</style>
