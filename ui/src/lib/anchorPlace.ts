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
  /** Effective CSS zoom factor applied to the panel's containing block (default 1).
   *  When `zoom !== 1`, viewport-space `anchor` and `viewport` coordinates are
   *  converted into zoomed CSS pixels before computing `top`, `left`, and `maxH`. */
  zoom?: number;
}

function parseCssZoom(raw: unknown): number {
  if (typeof raw === 'number') return Number.isFinite(raw) && raw > 0 ? raw : 1;
  if (typeof raw !== 'string') return 1;
  const trimmed = raw.trim();
  if (!trimmed || trimmed === 'normal' || trimmed === 'initial' || trimmed === 'unset') return 1;
  const parsed = trimmed.endsWith('%') ? Number.parseFloat(trimmed.slice(0, -1)) / 100 : Number.parseFloat(trimmed);
  return Number.isFinite(parsed) && parsed > 0 ? parsed : 1;
}

/** Return the cumulative CSS `zoom` factor affecting `el` (1 when unzoomed or in non-DOM tests). */
export function effectiveCssZoom(el: Element | null | undefined): number {
  if (!el) return 1;
  const current = (el as { currentCSSZoom?: unknown }).currentCSSZoom;
  if (typeof current === 'number' && Number.isFinite(current) && current > 0) {
    return current;
  }
  if (typeof getComputedStyle !== 'function') return 1;
  let scale = 1;
  let cur: Element | null = el;
  let depth = 0;
  while (cur && depth < 64) {
    const cs = getComputedStyle(cur) as CSSStyleDeclaration & { zoom?: string };
    const z = parseCssZoom(cs?.zoom);
    if (z !== 1) scale *= z;
    cur = cur.parentElement ?? null;
    depth++;
  }
  return Number.isFinite(scale) && scale > 0 ? scale : 1;
}

/** Measure a panel's natural unconstrained size without letting a stylesheet
 *  or previously applied inline `max-height` / `max-block-size` truncate it. */
export function measureNaturalPanelSize(panel: HTMLElement): BoxSize {
  const style = (panel as { style?: CSSStyleDeclaration }).style;
  if (!style) {
    return { width: panel.offsetWidth, height: panel.scrollHeight };
  }
  const prevMaxH = style.maxHeight ?? '';
  const prevMaxBlock = style.maxBlockSize ?? '';
  const clearMaxH = prevMaxH !== 'none';
  const clearMaxBlock = prevMaxBlock !== 'none';
  try {
    if (clearMaxH) style.maxHeight = 'none';
    if (clearMaxBlock) style.maxBlockSize = 'none';
    const width = panel.offsetWidth;
    const height = Math.max(panel.scrollHeight, panel.offsetHeight || 0);
    return { width, height };
  } finally {
    if (clearMaxH) style.maxHeight = prevMaxH;
    if (clearMaxBlock) style.maxBlockSize = prevMaxBlock;
  }
}

/** Pure viewport-clamped anchor placement (unit-testable without DOM).
 *  Guarantees `top >= margin`, `left >= margin`, and `maxH <= max(40, vh - 2*margin)`
 *  in the panel's CSS coordinate space (accounting for CSS `zoom` when `zoom !== 1`)
 *  so a popover taller than the window never flips to a negative top. */
export function computeAnchoredPlacement(
  anchor: RectEdges,
  panel: BoxSize,
  viewport: BoxSize,
  opts: AnchorPlaceOptions = {},
): AnchorPlacement {
  const zoom = Number.isFinite(opts.zoom) && (opts.zoom as number) > 0 ? (opts.zoom as number) : 1;
  const margin = Math.max(0, opts.margin ?? 8);
  const gap = Math.max(0, opts.gap ?? 6);
  const vw = Math.max(0, Number.isFinite(viewport.width) ? viewport.width : 0) / zoom;
  const vh = Math.max(0, Number.isFinite(viewport.height) ? viewport.height : 0) / zoom;
  const aTop = (Number.isFinite(anchor.top) ? anchor.top : 0) / zoom;
  const aBottom = (Number.isFinite(anchor.bottom) ? anchor.bottom : 0) / zoom;
  const aLeft = (Number.isFinite(anchor.left) ? anchor.left : 0) / zoom;
  const aRight = (Number.isFinite(anchor.right) ? anchor.right : 0) / zoom;
  const w = Math.max(0, Number.isFinite(panel.width) ? panel.width : 0);
  const h = Math.max(0, Number.isFinite(panel.height) ? panel.height : 0);
  const availH = Math.max(40, vh - 2 * margin);
  const roomAbove = Math.max(0, aTop - gap - margin);
  const roomBelow = Math.max(0, vh - aBottom - gap - margin);
  const preferAbove = (opts.prefer ?? 'below') === 'above';
  const targetFit = Math.min(h, 360, availH);
  const above = preferAbove
    ? roomAbove >= targetFit || roomAbove > roomBelow
    : !(roomBelow >= targetFit || roomBelow >= roomAbove);
  const sideRoom = above ? roomAbove : roomBelow;
  const maxH = Math.min(Math.max(Math.min(160, availH), sideRoom), availH);
  const height = Math.min(h, maxH);
  let top = above ? aTop - gap - height : aBottom + gap;
  top = Math.max(margin, Math.min(top, Math.max(margin, vh - margin - height)));
  const end = (opts.align ?? 'start') === 'end';
  const rtl = Boolean(opts.rtl);
  let left = end !== rtl ? aRight - w : aLeft;
  left = Math.max(margin, Math.min(left, Math.max(margin, vw - margin - w)));
  return { top, left, maxH };
}

/** Clamp a fixed-position box `(x, y, width, height)` inside the viewport with
 *  a guaranteed `margin` floor and `maxH` height cap so tall boxes stay reachable.
 *  When `zoom !== 1`, viewport-space `(x, y)` and `viewport` dimensions are
 *  converted into zoomed CSS pixels consistently with `computeAnchoredPlacement`. */
export function clampViewportBox(
  x: number,
  y: number,
  width: number,
  height: number,
  viewport: BoxSize,
  margin = 8,
  zoom = 1,
): AnchorPlacement {
  const z = Number.isFinite(zoom) && zoom > 0 ? zoom : 1;
  const pad = Math.max(0, margin);
  const vw = Math.max(0, Number.isFinite(viewport.width) ? viewport.width : 0) / z;
  const vh = Math.max(0, Number.isFinite(viewport.height) ? viewport.height : 0) / z;
  const maxH = Math.max(40, vh - 2 * pad);
  const clampedH = Math.min(Math.max(0, Number.isFinite(height) ? height : 0), maxH);
  const clampedW = Math.max(0, Number.isFinite(width) ? width : 0);
  const rawX = Number.isFinite(x) ? x / z : pad;
  const rawY = Number.isFinite(y) ? y / z : pad;
  const left = Math.max(pad, Math.min(rawX, Math.max(pad, vw - pad - clampedW)));
  const top = Math.max(pad, Math.min(rawY, Math.max(pad, vh - pad - clampedH)));
  return { top, left, maxH };
}

export function placeAnchored(
  anchor: Element,
  panel: HTMLElement,
  opts: { prefer?: 'above' | 'below'; align?: 'start' | 'end'; gap?: number; zoom?: number } = {},
): AnchorPlacement {
  const a = anchor.getBoundingClientRect();
  const size = measureNaturalPanelSize(panel);
  const zoom = opts.zoom ?? effectiveCssZoom(panel);
  return computeAnchoredPlacement(
    { top: a.top, bottom: a.bottom, left: a.left, right: a.right },
    size,
    { width: window.innerWidth, height: window.innerHeight },
    {
      ...opts,
      zoom,
      rtl: getComputedStyle(anchor).direction === 'rtl',
    },
  );
}
