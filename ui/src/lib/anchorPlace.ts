// Place a fixed popover against its trigger, CLAMPED into the viewport with a
// capped height (AGENTS.md floating-UI rule): it prefers `prefer`, takes the
// roomier side when that doesn't fit, never leaves the 8 px margin, and its
// `maxH` keeps every row reachable by scrolling. Logical `align` (RTL-aware).
export interface AnchorPlacement {
  top: number;
  left: number;
  maxH: number;
}

export interface RectEdges {
  top: number;
  bottom: number;
  left: number;
  right: number;
}

export interface BoxSize {
  width: number;
  height: number;
}

export interface AnchorPlaceOptions {
  prefer?: 'above' | 'below';
  align?: 'start' | 'end';
  gap?: number;
  margin?: number;
  rtl?: boolean;
}

/** Pure viewport-clamped anchor placement (unit-testable without DOM).
 *  Guarantees `top >= margin`, `left >= margin`, and `maxH <= max(40, vh - 2*margin)`
 *  so a popover taller than the window never flips to a negative top. */
export function computeAnchoredPlacement(
  anchor: RectEdges,
  panel: BoxSize,
  viewport: BoxSize,
  opts: AnchorPlaceOptions = {},
): AnchorPlacement {
  const margin = Math.max(0, opts.margin ?? 8);
  const gap = Math.max(0, opts.gap ?? 6);
  const vw = Math.max(0, Number.isFinite(viewport.width) ? viewport.width : 0);
  const vh = Math.max(0, Number.isFinite(viewport.height) ? viewport.height : 0);
  const w = Math.max(0, Number.isFinite(panel.width) ? panel.width : 0);
  const h = Math.max(0, Number.isFinite(panel.height) ? panel.height : 0);
  const availH = Math.max(40, vh - 2 * margin);
  const roomAbove = Math.max(0, anchor.top - gap - margin);
  const roomBelow = Math.max(0, vh - anchor.bottom - gap - margin);
  const preferAbove = (opts.prefer ?? 'below') === 'above';
  const targetFit = Math.min(h, 360, availH);
  const above = preferAbove
    ? roomAbove >= targetFit || roomAbove > roomBelow
    : !(roomBelow >= targetFit || roomBelow >= roomAbove);
  const sideRoom = above ? roomAbove : roomBelow;
  const maxH = Math.min(Math.max(Math.min(160, availH), sideRoom), availH);
  const height = Math.min(h, maxH);
  let top = above ? anchor.top - gap - height : anchor.bottom + gap;
  top = Math.max(margin, Math.min(top, Math.max(margin, vh - margin - height)));
  const end = (opts.align ?? 'start') === 'end';
  const rtl = Boolean(opts.rtl);
  let left = end !== rtl ? anchor.right - w : anchor.left;
  left = Math.max(margin, Math.min(left, Math.max(margin, vw - margin - w)));
  return { top, left, maxH };
}

/** Clamp a fixed-position box `(x, y, width, height)` inside the viewport with
 *  a guaranteed `margin` floor and `maxH` height cap so tall boxes stay reachable. */
export function clampViewportBox(
  x: number,
  y: number,
  width: number,
  height: number,
  viewport: BoxSize,
  margin = 8,
): AnchorPlacement {
  const pad = Math.max(0, margin);
  const vw = Math.max(0, Number.isFinite(viewport.width) ? viewport.width : 0);
  const vh = Math.max(0, Number.isFinite(viewport.height) ? viewport.height : 0);
  const maxH = Math.max(40, vh - 2 * pad);
  const clampedH = Math.min(Math.max(0, Number.isFinite(height) ? height : 0), maxH);
  const clampedW = Math.max(0, Number.isFinite(width) ? width : 0);
  const rawX = Number.isFinite(x) ? x : pad;
  const rawY = Number.isFinite(y) ? y : pad;
  const left = Math.max(pad, Math.min(rawX, Math.max(pad, vw - pad - clampedW)));
  const top = Math.max(pad, Math.min(rawY, Math.max(pad, vh - pad - clampedH)));
  return { top, left, maxH };
}

export function placeAnchored(
  anchor: Element,
  panel: HTMLElement,
  opts: { prefer?: 'above' | 'below'; align?: 'start' | 'end'; gap?: number } = {},
): AnchorPlacement {
  const a = anchor.getBoundingClientRect();
  return computeAnchoredPlacement(
    { top: a.top, bottom: a.bottom, left: a.left, right: a.right },
    { width: panel.offsetWidth, height: panel.scrollHeight },
    { width: window.innerWidth, height: window.innerHeight },
    {
      ...opts,
      rtl: getComputedStyle(anchor).direction === 'rtl',
    },
  );
}
