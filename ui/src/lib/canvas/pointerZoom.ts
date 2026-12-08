// Pan / zoom / fit for the diagram previews (MermaidCanvas, D2Canvas; the
// visual query builder uses fitTransform). The
// canvas keeps the transform in a rune and renders it; everything that moves
// it — fit, the zoom buttons, wheel/pinch, arrow keys, drag and two-finger
// pinch — lives here, so the two canvases keep only their rendering code.
import { panDelta } from './panKeys.ts';

interface Point { x: number; y: number }
export interface Transform { scale: number; tx: number; ty: number }

/** Scale every gesture clamps into. */
export const MIN_SCALE = 0.1;
export const MAX_SCALE = 6;
/** Fit never blows a small diagram up past this. */
export const FIT_MAX_SCALE = 4;
/** Fit leaves an 8 % margin around the diagram. */
const FIT_MARGIN = 0.92;
/** Shared surface tooltip distinguishing pan vs pinch/Ctrl-scroll zoom. */
export const CANVAS_PAN_HELP = 'Drag or scroll to pan · pinch or Ctrl+scroll to zoom · arrow keys pan when focused (Shift = bigger steps)';

const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));

/** Scale `t` by `factor` about the surface point (cx, cy), so that point stays put. */
export function zoomAt(t: Transform, factor: number, cx: number, cy: number): Transform {
  const scale = clamp(t.scale * factor, MIN_SCALE, MAX_SCALE);
  const ratio = scale / t.scale;
  return { scale, tx: cx - (cx - t.tx) * ratio, ty: cy - (cy - t.ty) * ratio };
}

/** Centre a `natW`×`natH` diagram in a `width`×`height` surface. */
export function fitTransform(width: number, height: number, natW: number, natH: number): Transform {
  const scale = clamp(Math.min(width / natW, height / natH) * FIT_MARGIN, MIN_SCALE, FIT_MAX_SCALE);
  return { scale, tx: (width - natW * scale) / 2, ty: (height - natH * scale) / 2 };
}

/** Pointer coordinates are relative to the preview surface, not the page. */
export class PointerZoom {
  private points = new Map<number, Point>();

  get active(): boolean { return this.points.size > 0; }
  down(id: number, x: number, y: number): void { this.points.set(id, { x, y }); }
  up(id: number): void { this.points.delete(id); }
  clear(): void { this.points.clear(); }

  move(id: number, x: number, y: number, current: Transform): Transform {
    const previous = this.points.get(id);
    if (!previous) return current;
    const before = [...this.points.values()].slice(0, 2);
    this.points.set(id, { x, y });
    if (before.length === 1) {
      return { ...current, tx: current.tx + x - previous.x, ty: current.ty + y - previous.y };
    }
    const after = [...this.points.values()].slice(0, 2);
    const distance = (p: Point[]) => Math.hypot(p[1].x - p[0].x, p[1].y - p[0].y);
    const midpoint = (p: Point[]) => ({ x: (p[0].x + p[1].x) / 2, y: (p[0].y + p[1].y) / 2 });
    const a = midpoint(before), b = midpoint(after);
    const oldDistance = distance(before);
    const scale = clamp(current.scale * (oldDistance > 0 ? distance(after) / oldDistance : 1), MIN_SCALE, MAX_SCALE);
    const ratio = scale / current.scale;
    return { scale, tx: b.x - (a.x - current.tx) * ratio, ty: b.y - (a.y - current.ty) * ratio };
  }
}

/** How a canvas hands its surface + transform rune to `PanZoom`. */
export interface PanZoomHost {
  /** The preview surface (the element carrying the handlers). */
  surface: () => HTMLElement | null;
  get: () => Transform;
  set: (t: Transform) => void;
  /** The canvas's "the user panned or zoomed" flag: re-renders and resizes
   *  keep their view instead of re-fitting while it is set. Gestures set it,
   *  `fitView()` clears it (and so does the canvas on a fresh generate). */
  adjusted: () => boolean;
  setAdjusted: (on: boolean) => void;
  /** A drag started / ended (the grabbing cursor). */
  onDragging?: (on: boolean) => void;
}

export class PanZoom {
  private natW = 800;
  private natH = 600;
  private dragging = false;
  private pointers = new PointerZoom();
  private host: PanZoomHost;
  private gestureRect: { left: number; top: number; width: number; height: number } | null = null;
  private wheelRect: { left: number; top: number; width: number; height: number } | null = null;
  private pendingTransform: Transform | null = null;
  private rafId = 0;

  constructor(host: PanZoomHost) {
    this.host = host;
  }

  private scheduleTransform(next: Transform): void {
    this.pendingTransform = next;
    if (typeof requestAnimationFrame !== 'function') {
      this.flushTransform();
      return;
    }
    if (!this.rafId) {
      this.rafId = requestAnimationFrame(() => this.flushTransform());
    }
  }

  private flushTransform(): void {
    this.rafId = 0;
    this.wheelRect = null;
    const next = this.pendingTransform;
    this.pendingTransform = null;
    if (next) this.host.set(next);
  }

  private cancelPending(): void {
    this.pendingTransform = null;
    this.wheelRect = null;
    this.gestureRect = null;
    if (this.rafId && typeof cancelAnimationFrame === 'function') {
      cancelAnimationFrame(this.rafId);
    }
    this.rafId = 0;
  }

  private currentTransform(): Transform {
    return this.pendingTransform ?? this.host.get();
  }

  /** Pin the rendered `<svg>` to its natural (viewBox) size so the CSS
   *  transform is the only scaling, then fit unless the user has moved it. */
  sizeSvg(content: HTMLElement | null | undefined): void {
    const svg = content?.querySelector('svg');
    if (!svg) return;
    const vb = svg.viewBox?.baseVal;
    this.natW = (vb && vb.width) || svg.getBoundingClientRect().width || 800;
    this.natH = (vb && vb.height) || svg.getBoundingClientRect().height || 600;
    svg.style.maxWidth = 'none';
    svg.style.width = `${this.natW}px`;
    svg.style.height = `${this.natH}px`;
    if (!this.host.adjusted()) this.fit();
  }

  fit(): void {
    const r = this.host.surface()?.getBoundingClientRect();
    if (!r || !r.width || !r.height) return;
    this.host.set(fitTransform(r.width, r.height, this.natW, this.natH));
  }

  fitView(): void {
    this.cancelPending();
    this.host.setAdjusted(false);
    this.fit();
  }

  /** The zoom buttons: about the surface centre. */
  zoomBy(factor: number): void {
    this.flushTransform();
    const r = this.host.surface()?.getBoundingClientRect();
    if (!r) return;
    this.host.setAdjusted(true);
    this.host.set(zoomAt(this.host.get(), factor, r.width / 2, r.height / 2));
  }

  /** Pinch (ctrl+wheel on macOS) zooms about the cursor; a plain two-finger
   *  scroll pans. Bounds are cached for the frame and transforms publish at rAF. */
  wheel(e: WheelEvent): void {
    e.preventDefault();
    const r = (this.wheelRect ??= this.host.surface()?.getBoundingClientRect() ?? null);
    if (!r) return;
    this.host.setAdjusted(true);
    const t = this.currentTransform();
    if (!e.ctrlKey) {
      this.scheduleTransform({ ...t, tx: t.tx - e.deltaX, ty: t.ty - e.deltaY });
      return;
    }
    this.scheduleTransform(zoomAt(t, Math.exp(-e.deltaY * 0.0015), e.clientX - r.left, e.clientY - r.top));
  }

  /** Arrow-key pan while the surface itself has focus (same state as a drag). */
  key(e: KeyboardEvent): void {
    const d = panDelta(e);
    if (!d) return;
    e.preventDefault();
    this.flushTransform();
    this.host.setAdjusted(true);
    const t = this.host.get();
    this.host.set({ ...t, tx: t.tx - d.dx, ty: t.ty - d.dy });
  }

  pointerDown(e: PointerEvent): void {
    const surface = this.host.surface();
    if ((e.target as HTMLElement | null)?.closest?.('a') || !surface) return;
    const r = surface.getBoundingClientRect();
    this.gestureRect = { left: r.left, top: r.top, width: r.width, height: r.height };
    this.pointers.down(e.pointerId, e.clientX - r.left, e.clientY - r.top);
    this.setDragging(true);
    this.host.setAdjusted(true);
    (e.currentTarget as HTMLElement | null)?.setPointerCapture?.(e.pointerId);
  }

  pointerMove(e: PointerEvent): void {
    if (!this.dragging) return;
    const r = this.gestureRect ?? this.host.surface()?.getBoundingClientRect();
    if (!r) return;
    this.scheduleTransform(this.pointers.move(e.pointerId, e.clientX - r.left, e.clientY - r.top, this.currentTransform()));
  }

  /** Up and cancel alike. */
  pointerUp(e: PointerEvent): void {
    this.flushTransform();
    this.pointers.up(e.pointerId);
    this.setDragging(this.pointers.active);
    if (!this.pointers.active) this.gestureRect = null;
    const target = e.currentTarget as HTMLElement | null;
    if (target?.hasPointerCapture?.(e.pointerId)) target.releasePointerCapture(e.pointerId);
  }

  /** Attach focus, keyboard pan, wheel/pinch zoom and pointer drag listeners
   *  to the surface element, returning a cleanup that tears them down and
   *  releases any in-flight drag state if unmounted mid-gesture. */
  attach(el: HTMLElement): () => void {
    el.tabIndex = 0;
    const onKey = (e: KeyboardEvent) => this.key(e);
    const onWheel = (e: WheelEvent) => this.wheel(e);
    const onDown = (e: PointerEvent) => this.pointerDown(e);
    const onMove = (e: PointerEvent) => this.pointerMove(e);
    const onUp = (e: PointerEvent) => this.pointerUp(e);
    el.addEventListener('keydown', onKey);
    el.addEventListener('wheel', onWheel, { passive: false });
    el.addEventListener('pointerdown', onDown);
    el.addEventListener('pointermove', onMove);
    el.addEventListener('pointerup', onUp);
    el.addEventListener('pointercancel', onUp);
    return () => {
      el.removeEventListener('keydown', onKey);
      el.removeEventListener('wheel', onWheel);
      el.removeEventListener('pointerdown', onDown);
      el.removeEventListener('pointermove', onMove);
      el.removeEventListener('pointerup', onUp);
      el.removeEventListener('pointercancel', onUp);
      this.cancelPending();
      this.pointers.clear();
      this.setDragging(false);
    };
  }

  private setDragging(on: boolean): void {
    if (on === this.dragging) return;
    this.dragging = on;
    this.host.onDragging?.(on);
  }
}
