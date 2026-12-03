// Terminal wheel, scrollbar-pin, and viewport-sync helpers (Terminal.svelte).
//
// Fixes split/tiled terminal scrolling in macOS WKWebView & Chromium:
// 1. Narrow split/tiled panes (< MIN_FIT_COLS) set `term.element.style.width`
//    wider than `.term-host` (`overflow-x: auto`). Without vertical-intent
//    handling, xterm 6's `SmoothScrollableElement` (`scrollPredominantAxis: true`,
//    `horizontal: Hidden`) drops diagonal trackpad `deltaY` without calling
//    `preventDefault()`, letting WebKit latch the gesture onto `.term-host`'s
//    horizontal scroller (zero vertical scroll) or chain into `.tiled`.
// 2. Horizontal overflow also pushed `.xterm-scrollable-element > .scrollbar.vertical`
//    past `.term-host`'s right edge; `computeScrollbarShift` pins it flush to
//    the visible right edge.
// 3. After `parkEngine`/`adoptEngine` or `fontSize`/`scrollback` changes, xterm
//    6's `Viewport._sync` skips `setScrollPosition` when `ydisp === _latestYDisp`,
//    leaving `_scrollableElement.scrollTop` at the old cell-height pixel offset
//    so the first wheel-up jumps down. `syncViewportScroll` forces resync.
import type { Terminal } from '@xterm/xterm';

export type WheelIntent = 'vertical' | 'horizontal' | 'none';

/** Duration (ms) after a vertical wheel event during which diagonal trackpad
 *  jitter stays locked to vertical scrolling instead of latching horizontal. */
export const VERTICAL_LOCK_MS = 250;

/** Horizontal `translateX` offset (px, <= 0) that keeps xterm's vertical
 *  scrollbar flush with the visible right edge of a horizontally overflowing
 *  `.term-host` container. */
export function computeScrollbarShift(
  clientWidth: number,
  scrollWidth: number,
  scrollLeft: number,
): number {
  if (clientWidth <= 0 || scrollWidth <= clientWidth) return 0;
  const hidden = Math.max(0, Math.round(scrollWidth - clientWidth - scrollLeft));
  return hidden === 0 ? 0 : -hidden;
}

/** Decide whether a wheel delta over `.term-host` intends vertical terminal
 *  scrolling or horizontal panning of a narrow (`horizontalOverflow`) pane. */
export function classifyWheelIntent(
  dx: number,
  dy: number,
  horizontalOverflow: boolean,
  verticalLockActive: boolean,
): WheelIntent {
  if (dx === 0 && dy === 0) return 'none';
  if (dy === 0) return horizontalOverflow ? 'horizontal' : 'none';
  if (dx === 0) return 'vertical';
  const adx = Math.abs(dx);
  const ady = Math.abs(dy);
  if (ady >= adx) return 'vertical';
  if (!horizontalOverflow) return 'vertical';
  if (verticalLockActive || adx < ady * 2) return 'vertical';
  return 'horizontal';
}

/** Convert a DOM `WheelEvent`'s `(deltaY, deltaMode)` into integer terminal
 *  lines plus updated sub-line remainder (reset on direction reversal). */
export function wheelDeltaLines(
  deltaY: number,
  deltaMode: number,
  cellHeight: number,
  rows: number,
  accum: number,
): { lines: number; accum: number } {
  if (deltaY === 0) return { lines: 0, accum };
  const raw =
    deltaMode === 1
      ? deltaY
      : deltaMode === 2
        ? deltaY * Math.max(1, rows - 1)
        : deltaY / Math.max(10, cellHeight);
  const base = accum !== 0 && Math.sign(raw) !== Math.sign(accum) ? 0 : accum;
  const total = base + raw;
  const lines = Math.trunc(total) || 0;
  return { lines, accum: total - lines || 0 };
}

interface XtermViewportInternals {
  _core?: {
    _viewport?: {
      _latestYDisp?: number;
      _sync?: (ydisp?: number) => void;
      scrollToLine?: (line: number, suppressAnimation?: boolean) => void;
    };
    _renderService?: {
      dimensions?: { css?: { cell?: { height?: number } } };
    };
  };
}

/** Force xterm 6's `Viewport._scrollableElement` to recompute its scroll height
 *  and pixel `scrollTop` from `buffer.active.viewportY * cell.height` after
 *  park/adopt, font-size changes, scrollback updates, or resizes. */
export function syncViewportScroll(term: Terminal | null | undefined): void {
  if (!term) return;
  const vp = (term as unknown as XtermViewportInternals)._core?._viewport;
  if (!vp) return;
  const ydisp = term.buffer.active.viewportY;
  try {
    vp._latestYDisp = undefined;
    vp._sync?.(ydisp);
    vp.scrollToLine?.(ydisp, true);
  } catch {
    /* disposed or private API unavailable */
  }
}

function cellHeightOf(term: Terminal): number {
  try {
    const h = (term as unknown as XtermViewportInternals)._core?._renderService?.dimensions?.css?.cell?.height;
    if (typeof h === 'number' && Number.isFinite(h) && h > 0) return h;
  } catch {
    /* fallback below */
  }
  return 16;
}

export interface TermWheelDeps {
  host: HTMLElement;
  getTerm: () => Terminal | null;
  isReadOnly: () => boolean;
  now?: () => number;
}

/** Attach wheel-isolation, diagonal-trackpad vertical forwarding, and
 *  sticky vertical-scrollbar pinning to `.term-host`. Returns a teardown fn. */
export function attachTermWheel(deps: TermWheelDeps): { syncScrollbar: () => void; destroy: () => void } {
  const { host, getTerm, isReadOnly } = deps;
  const now = deps.now ?? (() => (typeof performance !== 'undefined' ? performance.now() : Date.now()));
  let lastVerticalAt = -Infinity;
  let pixelAccum = 0;
  let forwarding = false;
  let lastShift: number | null = null;

  const syncScrollbar = (): void => {
    const shift = computeScrollbarShift(host.clientWidth, host.scrollWidth, host.scrollLeft);
    if (shift === lastShift) return;
    lastShift = shift;
    if (shift === 0) host.style.removeProperty('--term-vbar-x');
    else host.style.setProperty('--term-vbar-x', `${shift}px`);
  };

  // Capture phase (passive): record vertical scroll timestamps even when xterm
  // stops propagation on `.xterm-scrollable-element`, so diagonal wobble frames
  // mid-gesture stay locked to vertical scrolling.
  const onWheelCapture = (e: WheelEvent): void => {
    if (forwarding || e.ctrlKey) return;
    if (e.deltaY !== 0 && Math.abs(e.deltaY) >= Math.abs(e.deltaX)) {
      lastVerticalAt = now();
    }
  };

  // Bubble phase (non-passive): catches wheel events xterm did NOT consume
  // (diagonal trackpad frames dropped by scrollPredominantAxis, boundary
  // overshoots that would otherwise chain into `.tiled`, or dead-margin hits
  // outside `.xterm-scrollable-element`).
  const onWheelBubble = (e: WheelEvent): void => {
    if (forwarding || e.ctrlKey || e.defaultPrevented) return;
    const term = getTerm();
    if (!term) return;
    const horizOverflow = host.scrollWidth > host.clientWidth + 1;
    const locked = now() - lastVerticalAt < VERTICAL_LOCK_MS;
    const intent = classifyWheelIntent(e.deltaX, e.deltaY, horizOverflow, locked);
    if (intent !== 'vertical') return;

    lastVerticalAt = now();
    e.preventDefault();
    e.stopPropagation();

    const target = e.target as Node | null;
    const xtermEl = term.element;
    const inMouseOrAlt = term.modes.mouseTrackingMode !== 'none' || term.buffer.active.type === 'alternate';
    if (inMouseOrAlt) {
      // Forward dead-margin wheel events (outside `.xterm`) to xterm's mouse/alt handler.
      if (!isReadOnly() && xtermEl && (!target || !xtermEl.contains(target))) {
        forwarding = true;
        try {
          xtermEl.dispatchEvent(
            new WheelEvent('wheel', {
              deltaX: 0,
              deltaY: e.deltaY,
              deltaMode: e.deltaMode,
              clientX: e.clientX,
              clientY: e.clientY,
              ctrlKey: e.ctrlKey,
              altKey: e.altKey,
              shiftKey: e.shiftKey,
              metaKey: e.metaKey,
              bubbles: true,
              cancelable: true,
            }),
          );
        } finally {
          forwarding = false;
        }
      }
      return;
    }

    const sc = xtermEl?.querySelector('.xterm-scrollable-element');
    const missedScrollable = !sc || !target || !sc.contains(target);
    const xtermDroppedDiagonal = Math.abs(e.deltaX) > Math.abs(e.deltaY);
    if (missedScrollable || xtermDroppedDiagonal) {
      const step = wheelDeltaLines(e.deltaY, e.deltaMode, cellHeightOf(term), term.rows, pixelAccum);
      pixelAccum = step.accum;
      if (step.lines !== 0) term.scrollLines(step.lines);
    }
  };

  host.addEventListener('wheel', onWheelCapture, { capture: true, passive: true });
  host.addEventListener('wheel', onWheelBubble, { passive: false });
  host.addEventListener('scroll', syncScrollbar, { passive: true });
  syncScrollbar();

  return {
    syncScrollbar,
    destroy() {
      host.removeEventListener('wheel', onWheelCapture, true);
      host.removeEventListener('wheel', onWheelBubble);
      host.removeEventListener('scroll', syncScrollbar);
      host.style.removeProperty('--term-vbar-x');
      lastShift = null;
    },
  };
}
