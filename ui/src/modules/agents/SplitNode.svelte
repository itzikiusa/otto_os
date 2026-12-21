<script lang="ts">
  import { onDestroy } from 'svelte';
  import { rowMenu } from '../../lib/rowMenu';
  // One node of the split TREE (C2). A `split` lays its two children out with an
  // 8px draggable gutter between them; a `leaf` renders the pane itself plus the
  // C3a drop veil. The component mounts itself for a/b — the tree is arbitrarily
  // deep, so the recursion lives here rather than in Splits.svelte.
  //
  // Tracks are `fr`, never `%`: `f% 8px (100−f)%` sums to 100 % + 8 px and would
  // overflow 8 px per nesting level (the flat grid this replaced kept the gutter
  // outside the tracks via `gap`, which a tree cannot do). Each is
  // `minmax(0, Nfr)`: a bare `Nfr` has an `auto` minimum, so sizing the tracks
  // measured the panes' content — with a live terminal inside, every output
  // frame re-ran the grid's flex-fraction search (r3-12-01). A 0 minimum
  // makes the split purely proportional; panes clip/scroll their own content.
  import Self from './SplitNode.svelte';
  import SessionView from './SessionView.svelte';
  import SplitPickerPane from './SplitPickerPane.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  // A thread pane is its own chunk: a split of terminals only never loads it.
  const ThreadPane = lazyComponent(() => import('./AgentsThreadPane.svelte'));
  // The Database pane is rare; importing DatabasePage statically dragged
  // CodeMirror + the DB views (~1.6 MB) into the Agents route — the default
  // one — before first paint. Load it on demand from the page registry, which
  // shares the chunk with the Database route (never fetched twice).
  import { loadPage, loadedPage } from '../../shell/pages.svelte';
  import { reloadForStaleChunk } from '../../lib/staleChunk';
  import { ws, DB_PANE_ID } from '../../lib/stores/workspace.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { splitter } from '../../lib/paneResizer';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { shouldHandOffPlaceholderFocus } from './paneMountQueue';
  import {
    layout,
    presetItems,
    MIN_PANE_PX,
    canClosePaneWithoutEndingSession,
    isPickerRef,
    mirrorInfoForLeaf,
    pickerSourceId,
    type LayoutNode,
    type Side,
  } from '../../lib/stores/splitLayout.svelte';

  interface Props {
    node: LayoutNode;
    /** Nesting depth — informational (styling hook), the tree recurses on `node`. */
    depth?: number;
    /** Session leaf keys currently admitted to mount their live terminal. */
    mountedKeys?: ReadonlySet<string>;
  }
  let { node, depth = 0, mountedKeys }: Props = $props();

  /** Bumped by the Database pane's Retry: re-keys the `{#await}` so a fresh
   *  `loadPage('database')` runs (a failed load is forgotten there). */
  let dbLoad = $state(0);
  /** The Database pane's chunk; a failure reloads once (a deploy since this tab opened). */
  function loadDbPane() {
    return loadPage('database').catch((e: unknown) => {
      reloadForStaleChunk();
      throw e;
    });
  }

  // ── split: gutter drag + keyboard resize ─────────────────────────────────
  let el = $state<HTMLDivElement | null>(null);

  /** Pointer drag on THIS node's gutter: the fraction is measured against the
   *  node's own rect, then guarded so neither side drops below MIN_PANE_PX. The
   *  guard is skipped when the node itself is narrower than two minimum panes —
   *  it cannot satisfy it, and clamping there would pin the gutter mid-drag. */
  function startDrag(e: PointerEvent): void {
    if (node.kind !== 'split' || !el) return;
    e.preventDefault();
    const rect = el.getBoundingClientRect();
    const { key, axis } = node;
    const rtl = getComputedStyle(el).direction === 'rtl';
    let raf = 0;
    let pendingEv: PointerEvent | null = null;
    const apply = (): void => {
      raf = 0;
      const ev = pendingEv;
      if (!ev) return;
      const size = axis === 'col' ? rect.width : rect.height;
      if (size <= 0) return;
      const along =
        axis === 'col' ? (rtl ? rect.right - ev.clientX : ev.clientX - rect.left) : ev.clientY - rect.top;
      let frac = along / size;
      // Magnetic 50% snap (hold ⌥ to disable).
      if (!ev.altKey && Math.abs(frac - 0.5) < 0.025) frac = 0.5;
      if (size >= 2 * MIN_PANE_PX) {
        frac = Math.min(1 - MIN_PANE_PX / size, Math.max(MIN_PANE_PX / size, frac));
      }
      layout.setFrac(key, frac);
    };
    const move = (ev: PointerEvent): void => {
      pendingEv = ev;
      if (!raf) raf = requestAnimationFrame(apply);
    };
    let stopDrag: (() => void) | null = null;
    const up = (): void => {
      if (raf) {
        cancelAnimationFrame(raf);
        apply();
      }
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
      window.removeEventListener('pointercancel', up);
      window.removeEventListener('blur', up);
      if (stopSplitDrag === stopDrag) stopSplitDrag = null;
    };
    stopDrag = up;
    stopSplitDrag?.();
    stopSplitDrag = up;
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
    window.addEventListener('pointercancel', up);
    window.addEventListener('blur', up);
  }
  let stopSplitDrag: (() => void) | null = null;
  onDestroy(() => {
    stopSplitDrag?.();
    stopSplitDrag = null;
  });

  /** Keyboard resize (a11y — pointer-only otherwise): arrows nudge 2 %, Home/End
   *  jump to the 10/90 bounds clampFrac allows. */
  function gutterKeydown(e: KeyboardEvent): void {
    if (node.kind !== 'split') return;
    const horizontal = node.axis === 'col';
    const rtl = el ? getComputedStyle(el).direction === 'rtl' : false;
    const dec = horizontal ? (rtl ? e.key === 'ArrowRight' : e.key === 'ArrowLeft') : e.key === 'ArrowUp';
    const inc = horizontal ? (rtl ? e.key === 'ArrowLeft' : e.key === 'ArrowRight') : e.key === 'ArrowDown';
    let next: number | null = null;
    if (dec) next = node.frac - 0.02;
    else if (inc) next = node.frac + 0.02;
    else if (e.key === 'Home') next = 0.1;
    else if (e.key === 'End') next = 0.9;
    if (next === null) return;
    e.preventDefault();
    layout.setFrac(node.key, next);
  }

  // ── leaf: index-based workspace calls + the C3a drop veil ─────────────────
  const idx = $derived(node.kind === 'leaf' ? layout.leaves.findIndex((l) => l.key === node.key) : -1);
  const paneCount = $derived(ws.panes.length);
  const leafMirror = $derived(node.kind === 'leaf' ? mirrorInfoForLeaf(layout.tree, node.key) : null);
  const closePaneOnly = $derived(node.kind === 'leaf' && canClosePaneWithoutEndingSession(layout.tree, node.key));
  function closeLeafPane(key: string, id: string, paneOnly: boolean): void {
    if (paneOnly) {
      ws.closeSplitLeaf(key);
      return;
    }
    void ws.requestCloseTab(id);
  }

  /** Drop zone under the cursor: the outer quarter on each side moves the pane
   *  there, the middle swaps the two sessions. */
  let zone = $state<Side | 'centre' | null>(null);
  const ZONE_LABEL: Record<Side | 'centre', string> = {
    centre: 'Swap',
    left: 'Move left',
    right: 'Move right',
    up: 'Move up',
    down: 'Move down',
  };

  let veilGeom: { rect: DOMRect; rtl: boolean } | null = null;

  function onVeilEnter(e: DragEvent): void {
    const target = e.currentTarget as HTMLElement;
    veilGeom = {
      rect: target.getBoundingClientRect(),
      rtl: getComputedStyle(target).direction === 'rtl',
    };
  }

  function zoneAt(e: DragEvent): Side | 'centre' {
    if (!veilGeom) {
      const target = e.currentTarget as HTMLElement;
      veilGeom = {
        rect: target.getBoundingClientRect(),
        rtl: getComputedStyle(target).direction === 'rtl',
      };
    }
    const { rect: r, rtl } = veilGeom;
    const rawPx = r.width > 0 ? (e.clientX - r.left) / r.width : 0.5;
    const px = rtl ? 1 - rawPx : rawPx;
    const py = r.height > 0 ? (e.clientY - r.top) / r.height : 0.5;
    const edge = Math.min(px, 1 - px, py, 1 - py);
    if (edge > 0.25) return 'centre';
    if (edge === px) return 'left';
    if (edge === 1 - px) return 'right';
    if (edge === py) return 'up';
    return 'down';
  }

  function onVeilOver(e: DragEvent): void {
    e.preventDefault();
    if (e.dataTransfer) e.dataTransfer.dropEffect = 'move';
    zone = zoneAt(e);
  }

  function onVeilLeave(): void {
    zone = null;
    veilGeom = null;
  }

  function onVeilDrop(e: DragEvent): void {
    e.preventDefault();
    const from = layout.dragKey;
    const z = zone;
    zone = null;
    veilGeom = null;
    layout.dragKey = null;
    if (!from || node.kind !== 'leaf' || from === node.key || !z) return;
    if (z === 'centre') layout.swap(from, node.key);
    else layout.move(from, node.key, z);
    // `activeSessionId` follows the focused leaf and only focusPane routes to
    // navigateToSession — keep the URL + navigator highlight in step.
    ws.focusPane(layout.focusedIndex);
  }

  // Hand keyboard focus to the new pane when hydration replaces a focused
  // placeholder button, so Tab users never lose their position (FE-2).
  let leafEl = $state<HTMLDivElement | null>(null);
  let pendingBtn = $state<HTMLButtonElement | null>(null);
  let restorePlaceholderFocus = false;
  const sessionMounted = $derived(node.kind === 'leaf' && (!mountedKeys || mountedKeys.has(node.key)));
  function capturePlaceholderFocus(): void {
    if (shouldHandOffPlaceholderFocus(sessionMounted, pendingBtn, document.activeElement)) {
      restorePlaceholderFocus = true;
    }
  }
  function finishPlaceholderFocus(): void {
    if (!sessionMounted || !restorePlaceholderFocus) return;
    restorePlaceholderFocus = false;
    if (!leafEl || leafEl.contains(document.activeElement)) return;
    leafEl.querySelector<HTMLElement>('.pane-title, button, textarea, [tabindex]:not([tabindex="-1"])')?.focus();
  }
  $effect.pre(capturePlaceholderFocus);
  $effect(finishPlaceholderFocus);

</script>

{#if node.kind === 'split'}
  <!-- Enforce the same minimum on restore and resize as on drag. For a
       narrow parent share what fits. Never persist the temporary clamp. -->
  {@const floor = `min(${MIN_PANE_PX}px, 50% - 4px)`}
  <div
    class="split-node"
    bind:this={el}
    data-axis={node.axis}
    data-key={node.key}
    data-depth={depth}
    style={node.axis === 'col'
      ? `grid-template-columns: minmax(${floor}, ${node.frac}fr) 8px minmax(${floor}, ${1 - node.frac}fr); grid-template-rows: minmax(0, 1fr);`
      : `grid-template-rows: minmax(${floor}, ${node.frac}fr) 8px minmax(${floor}, ${1 - node.frac}fr); grid-template-columns: minmax(0, 1fr);`}
  >
    <Self node={node.a} depth={depth + 1} {mountedKeys} />
    <!-- The window splitter (`splitter`: focus, keys, drag, double-click reset). -->
    <div
      class="gutter"
      role="separator"
      aria-orientation={node.axis === 'col' ? 'vertical' : 'horizontal'}
      aria-label="Resize split (arrow keys; double-click resets)"
      title="Drag to resize · double-click to split evenly"
      aria-valuenow={Math.round(node.frac * 100)}
      aria-valuemin={10}
      aria-valuemax={90}
      use:splitter={{ onkeydown: gutterKeydown, onpointerdown: startDrag, ondblclick: () => node.kind === 'split' && layout.setFrac(node.key, 0.5) }}
    ></div>
    <Self node={node.b} depth={depth + 1} {mountedKeys} />
  </div>
{:else}
  <div class="leaf" bind:this={leafEl} data-pane-key={node.key} data-session={node.ref.id}>
    {#if node.ref.id === DB_PANE_ID}
      <div
        class="db-pane"
        role="group"
        aria-label="Database"
        class:focused={ws.focusedPane === idx && paneCount > 1}
        onpointerdown={() => ws.focusPane(idx)}
      >
        {#if paneCount > 1}
          <button use:rowMenu
            class="db-pane-close"
            title="Close pane — right-click for layout presets"
            aria-label="Close pane"
            onclick={() => ws.closePane(idx)}
            oncontextmenu={(e) => ctxMenu.show(e, presetItems())}
          ><Icon name="x" size={12} /></button>
        {/if}
        {#if loadedPage('database')}
          {@const DatabasePage = loadedPage('database')!}
          <DatabasePage />
        {:else}
          <!-- A failed chunk is usually a background update (a stale import()
               promise): Retry asks `loadPage` again (it forgets the failure),
               Reload Otto picks up the new build — the UsagePage pattern. -->
          {#key dbLoad}
            {#await loadDbPane()}
              <div class="db-pane-loading"><Skeleton rows={3} label="the Database pane" /></div>
            {:catch}
              <div class="db-pane-loading">
                <LoadState what="the Database pane" variant="panel" empty
                  error="Otto may have been updated in the background. Retry, or reload Otto to pick up the new version."
                  onretry={() => dbLoad++}>
                  {#snippet errorActions()}<button class="btn" onclick={() => location.reload()}>Reload Otto</button>{/snippet}
                </LoadState>
              </div>
            {/await}
          {/key}
        {/if}
      </div>
    {:else if isPickerRef(node.ref)}
      <SplitPickerPane
        paneKey={node.key}
        sourceId={pickerSourceId(node.ref)}
        focused={ws.focusedPane === idx && paneCount > 1}
        onfocus={() => ws.focusPane(idx)}
        onclose={() => closeLeafPane(node.key, node.ref.id, true)}
      />
    {:else if node.ref.kind === 'thread'}
      {@const id = node.ref.id}
      <!-- Keyed: another thread in this pane is a fresh pane (its own read, its own "seen"). -->
      {#key id}<LazyMount lazy={ThreadPane} what="the thread" variant="panel" props={{
        threadId: id,
        focused: ws.focusedPane === idx && paneCount > 1,
        showClose: paneCount > 1,
        showZoom: paneCount > 1,
        showGrip: paneCount > 1,
        dragKey: node.key,
        ondragpane: (phase: 'start' | 'end') => (layout.dragKey = phase === 'start' ? node.key : null),
        onfocus: () => ws.focusPane(idx),
        onclose: () => (closePaneOnly ? closeLeafPane(node.key, id, true) : ws.closeTab(id)),
      }} />{/key}
    {:else if sessionMounted}
      <SessionView
        sessionId={node.ref.id}
        focused={ws.focusedPane === idx && paneCount > 1}
        showClose={paneCount > 1}
        showZoom={paneCount > 1}
        showGrip={paneCount > 1}
        dragKey={node.key}
        mirrorInfo={leafMirror?.isMirrored ? { paneIndex: leafMirror.paneIndex, totalMirrors: leafMirror.totalMirrors } : null}
        ondragpane={(phase) => (layout.dragKey = phase === 'start' ? node.key : null)}
        onfocus={() => ws.focusPane(idx)}
        closeTitle={closePaneOnly ? 'Close mirrored view (keeps shared session open)' : ws.closeTabTitle(node.ref.id, 'session')}
        onclosepane={() => closeLeafPane(node.key, node.ref.id, closePaneOnly)}
      />
    {:else}
      {@const pendingSession = ws.getSession(node.ref.id)}
      <button
        type="button"
        class="pane pane-pending"
        bind:this={pendingBtn}
        onclick={() => ws.focusPane(idx)}
        title="Click to focus this terminal now"
      >
        <span class="pane-pending-head">
          <span class="pane-pending-title">{pendingSession?.title ?? node.ref.id}</span>
        </span>
        <span class="pane-pending-body">
          <Icon name="terminal" size={24} />
          <span class="pane-pending-cta">Opening terminal…</span>
        </span>
      </button>
    {/if}
    <!-- Drop veil: hit-testable only while a pane drag is in flight, so the
         terminal below never sees the drag. -->
    <div
      role="presentation"
      class="drop-veil"
      class:armed={zone !== null}
      data-zone={zone ?? ''}
      hidden={!layout.dragKey || layout.dragKey === node.key}
      ondragenter={onVeilEnter}
      ondragover={onVeilOver}
      ondragleave={onVeilLeave}
      ondrop={onVeilDrop}
    >
      {#if zone}
        <span class="drop-ind" data-ind={zone}></span>
        <span class="drop-cap">{ZONE_LABEL[zone]}</span>
      {/if}
    </div>
  </div>
{/if}

<style>
  .db-pane-loading {
    padding: 16px;
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  .split-node {
    display: grid;
    min-width: 0;
    min-height: 0;
  }
  .split-node > :global(*) {
    min-width: 0;
    min-height: 0;
  }
  .leaf {
    position: relative;
    display: flex;
    min-width: 0;
    min-height: 0;
    contain: style;
  }
  .leaf > :global(*) {
    flex: 1;
    min-width: 0;
    min-height: 0;
  }
  .pane-pending {
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
    width: 100%;
    height: 100%;
    padding: 0;
    text-align: start;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    overflow: hidden;
    background: var(--term-bg);
    color: var(--text);
    cursor: pointer;
    contain: layout style;
  }
  .pane-pending-head {
    display: flex;
    align-items: center;
    height: 30px;
    padding-inline: 10px;
    background: var(--surface);
    border-bottom: 1px solid var(--border);
    flex-shrink: 0;
  }
  .pane-pending-title {
    font-size: var(--fs-s);
    font-weight: 600;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .pane-pending-body {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 6px;
    color: var(--text-dim);
  }
  .pane-pending-cta {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .db-pane {
    position: relative;
    min-width: 0;
    min-height: 0;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    overflow: hidden;
  }
  .db-pane.focused {
    border-color: var(--accent-line-strong);
  }
  .db-pane-close {
    position: absolute;
    top: 6px;
    inset-inline-end: 8px;
    z-index: 9;
    width: 20px;
    height: 20px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface);
    color: var(--text-dim);
    cursor: pointer;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    padding: 0;
  }
  .db-pane-close:hover {
    color: var(--text);
  }
  /* The gutter is its own 8px grid track, so it never overlaps a pane — but
     its HIT AREA does: `::before` reaches 6px into each neighbour's edge, so
     the frame between two panes grabs like a window border (a 20px target),
     while the drawn line stays thin. Pseudo-element areas hit-test as the
     gutter itself, and z-index 8 keeps it above both pane frames (pane chrome
     stays ≤ 5; the terminal is its own stacking context via `contain`). The
     panes are NOT `isolation: isolate`: they host non-portalled Modals and the
     image Lightbox, which must still rise above the app chrome. */
  .gutter {
    position: relative;
    z-index: 8;
  }
  .gutter::before {
    content: '';
    position: absolute;
    inset: 0;
  }
  .split-node[data-axis='col'] > .gutter::before {
    inset: 0 -6px;
  }
  .split-node[data-axis='row'] > .gutter::before {
    inset: -6px 0;
  }
  .split-node[data-axis='col'] > .gutter {
    cursor: col-resize;
  }
  .split-node[data-axis='row'] > .gutter {
    cursor: row-resize;
  }
  .gutter:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
    border-radius: 2px;
  }
  /* Always drawn, faintly, so the resize handle is discoverable without
     hovering; hover / focus brighten it. */
  .gutter::after {
    content: '';
    position: absolute;
    inset: 0;
    margin: auto;
    background: var(--separator);
    transition: background var(--dur-fast) ease-out;
  }
  .gutter:hover::after,
  .gutter:focus-visible::after {
    background: var(--accent-line);
  }
  .gutter:focus-visible::after {
    background: var(--accent-line-strong);
  }
  .split-node[data-axis='col'] > .gutter::after {
    inline-size: 1px;
  }
  .split-node[data-axis='row'] > .gutter::after {
    block-size: 1px;
  }
  /* C3a drop target. `hidden` keeps it out of the hit-test entirely unless a
     pane drag is in flight (a permanently-mounted overlay would eat every
     terminal click). */
  .drop-veil {
    position: absolute;
    inset: 0;
    z-index: 10; /* top of the in-pane range: over the pane and its close button */
    display: flex;
    align-items: center;
    justify-content: center;
    border-radius: var(--radius-m);
  }
  .drop-veil[hidden] {
    display: none;
  }
  .drop-veil.armed {
    background: var(--accent-faint);
    outline: 1px dashed color-mix(in srgb, var(--accent-text) 60%, transparent);
    outline-offset: -2px;
  }
  .drop-ind {
    position: absolute;
    background: var(--accent-soft-strong);
    border: 1px solid var(--accent-line-strong);
    border-radius: var(--radius-s);
    pointer-events: none;
  }
  .drop-ind[data-ind='centre'] {
    inset: 6px;
  }
  .drop-ind[data-ind='left'] {
    inset-block: 6px; inset-inline: 6px 50%;
  }
  .drop-ind[data-ind='right'] {
    inset-block: 6px; inset-inline: 50% 6px;
  }
  .drop-ind[data-ind='up'] {
    inset: 6px 6px 50% 6px;
  }
  .drop-ind[data-ind='down'] {
    inset: 50% 6px 6px 6px;
  }
  .drop-cap {
    position: relative;
    padding: 2px 10px;
    border-radius: 999px;
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--accent-contrast);
    background: var(--accent-solid);
    box-shadow: var(--glass-shadow);
    pointer-events: none;
  }
</style>
