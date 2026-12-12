<script lang="ts">
  // The draggable + keyboard-operable divider on the INLINE-END edge of a list /
  // index pane (the "window splitter"): pointer drag, ←/→ (⇧ big step), Home/End,
  // Enter or double-click to reset, with the width remembered per `storageKey`.
  // The page owns the pane's width (`bind:width`) and applies it to the pane:
  //
  //   let listW = $state(loadPaneWidth('proof.railW', LIST_PANE.default, LIST_PANE.min, LIST_PANE.max));
  //   <aside style:width="{listW}px">…</aside>
  //   <PaneDivider bind:width={listW} storageKey="proof.railW" label="Resize the runs list" />
  import { LIST_PANE, paneResizer, pxWide, RESIZE_TITLE, savePaneWidth } from '../paneResizer';
  import { rafCoalesce, startMouseDrag } from '../dragCursor';

  interface Props {
    width: number;
    storageKey: string;
    label: string;
    min?: number;
    max?: number;
    defaultWidth?: number;
    /** The pane sits on the inline-END side of the divider (it grows when the
     *  divider moves toward the inline start), e.g. a right-hand detail pane. */
    invert?: boolean;
  }
  let {
    width = $bindable(),
    storageKey,
    label,
    min = LIST_PANE.min,
    max = LIST_PANE.max,
    defaultWidth = LIST_PANE.default,
    invert = false,
  }: Props = $props();

  const clamp = (w: number): number => Math.max(min, Math.min(max, Math.round(w)));
  // The remembered preference can exceed the space available after resize.
  // The divider always acts on the visible width, including its ARIA value.
  const shown = $derived(clamp(width));
  function set(w: number): void {
    width = clamp(w);
    savePaneWidth(storageKey, width);
  }
  function reset(): void {
    // A narrow window temporarily clips the default, just like a saved width.
    width = defaultWidth;
    savePaneWidth(storageKey, width);
  }
  function touchDrag(e: PointerEvent): void {
    if (e.pointerType === 'mouse' || !e.isPrimary) return;
    e.preventDefault();
    const grip = e.currentTarget as HTMLElement;
    const start = shown;
    const sign = (getComputedStyle(grip).direction === 'rtl' ? -1 : 1) * (invert ? -1 : 1);
    const moves = rafCoalesce((x: number) => width = clamp(start + sign * (x - e.clientX)));
    grip.setPointerCapture(e.pointerId);
    grip.onpointermove = ev => { if (ev.pointerId === e.pointerId) moves.push(ev.clientX); };
    grip.onlostpointercapture = ev => {
      if (ev.pointerId !== e.pointerId) return;
      grip.onpointermove = grip.onlostpointercapture = null;
      moves.flush();
      savePaneWidth(storageKey, width);
    };
  }
  function startDrag(e: MouseEvent): void {
    if (e.button !== 0) return;
    const startX = e.clientX;
    const startW = shown;
    const rtl = getComputedStyle(e.currentTarget as HTMLElement).direction === 'rtl';
    const dir = (rtl ? -1 : 1) * (invert ? -1 : 1);
    startMouseDrag(e, {
      cursor: 'col-resize',
      onMove: (ev) => (width = clamp(startW + dir * (ev.clientX - startX))),
      onEnd: () => savePaneWidth(storageKey, width),
    });
  }
</script>

<!-- The ARIA window splitter: paneResizer makes it focusable and adds the
     keys, the drag (startDrag) and the double-click reset. -->
<div
  class="pane-divider"
  role="separator"
  aria-orientation="vertical"
  aria-label={label}
  title={RESIZE_TITLE}
  onpointerdown={touchDrag}
  use:paneResizer={{ value: shown, min, max, invert, step: 10, bigStep: 40, onChange: set, onReset: reset, onDragStart: startDrag, text: pxWide }}
></div>

<style>
  /* A 1px --separator hairline in a 9px grab area; it lights up on hover/focus. */
  .pane-divider {
    flex: none;
    position: relative;
    z-index: var(--z-sticky);
    inline-size: 9px;
    margin-inline: -4px;
    cursor: col-resize;
    touch-action: none;
  }
  .pane-divider::after {
    content: '';
    position: absolute;
    inset-block: 0;
    inset-inline: 4px;
    background: var(--separator);
  }
  .pane-divider:hover::after,
  .pane-divider:focus-visible::after {
    inset-inline: 3px;
    background: var(--accent-line);
  }
  .pane-divider:focus-visible {
    outline: none;
  }
  @media (pointer: coarse) {
    .pane-divider { inline-size: 21px; margin-inline: -10px; }
    .pane-divider::after { inset-inline: 10px; }
    .pane-divider:hover::after, .pane-divider:focus-visible::after { inset-inline: 9px; }
  }
  @media (max-width: 640px) {
    .pane-divider {
      display: none;
    }
  }
</style>
