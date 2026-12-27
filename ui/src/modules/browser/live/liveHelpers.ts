// Remote live browser / simulator mirror — small pure helpers kept out of the
// .svelte files (unit-tested in node: type-only imports, DOM passed in).

import type { BrowserNetworkEntry } from '../../../lib/api/types';
import { fitContain, type Box, type Point, type Size } from './geometry.ts';

// ── visibility gating ─────────────────────────────────────────────────────
// A stream nobody can see costs a decode + draw per frame for nothing. While
// the document is hidden OR the surface is off-screen (scrolled away, or a
// kept-alive page/panel under `display: none`) the views stop decoding and
// acking; the daemon stops sending un-acked frames, and resumes once shown.

/** On screen = the document is shown AND the surface intersects the viewport. */
export function isOnScreen(hidden: boolean, intersecting: boolean): boolean {
  return !hidden && intersecting;
}

interface VisibilityDoc {
  hidden: boolean;
  addEventListener(type: 'visibilitychange', cb: () => void): void;
  removeEventListener(type: 'visibilitychange', cb: () => void): void;
}
type IOCtor = new (cb: (entries: { isIntersecting: boolean }[]) => void) => { observe(el: Element): void; disconnect(): void };

/** Calls `onChange(onScreen)` each time `el` goes on/off screen (not on the
 *  first, assumed-visible state). Returns the teardown. */
export function watchOnScreen(
  el: Element,
  onChange: (onScreen: boolean) => void,
  doc: VisibilityDoc = document,
  IO: IOCtor = IntersectionObserver,
): () => void {
  let intersecting = true;
  let last = true;
  const sync = (): void => {
    const now = isOnScreen(doc.hidden, intersecting);
    if (now !== last) onChange((last = now));
  };
  const io = new IO((entries) => {
    intersecting = entries[entries.length - 1]?.isIntersecting ?? intersecting;
    sync();
  });
  io.observe(el);
  doc.addEventListener('visibilitychange', sync);
  sync();
  return () => {
    io.disconnect();
    doc.removeEventListener('visibilitychange', sync);
  };
}

/** Combine element viewport visibility with reactive kept-alive page activity. */
export function combineOnScreen(
  surfaceOn: boolean,
  pageActive: boolean,
  prev: boolean,
  onChange: (visible: boolean) => void,
): boolean {
  const next = surfaceOn && pageActive;
  if (next !== prev) onChange(next);
  return next;
}

// ── first-frame deadline ──────────────────────────────────────────────────

/** How long an accepted socket may stay without a painted frame before the
 *  view offers Retry / Reader instead of "Loading the page…" forever. */
export const FIRST_FRAME_DEADLINE_MS = 15_000;

/** The deadline runs only while live, frameless and shown (a hidden view
 *  decodes nothing, so its missing frame is not the page's fault). */
export function armFrameDeadline(status: string, hasFrame: boolean, paused: boolean): boolean {
  return status === 'live' && !hasFrame && !paused;
}

// ── pointer release ───────────────────────────────────────────────────────

/** Clamp a client point onto the contained picture inside `box` — a drag
 *  released over the letterbox still lifts the button at the nearest edge. */
export function clampToFit(client: Point, box: Box, image: Size): Point {
  const fit = fitContain(image, box);
  const clamp = (v: number, lo: number, hi: number): number => Math.min(hi, Math.max(lo, v));
  return {
    x: clamp(client.x, box.left + fit.x, box.left + fit.x + fit.width),
    y: clamp(client.y, box.top + fit.y, box.top + fit.y + fit.height),
  };
}

// ── inspector buffers ─────────────────────────────────────────────────────

/** Fold a batch of network events into the list: an update replaces its
 *  request in place, a new request appends; keeps the newest `cap`. */
export function mergeNetwork(list: BrowserNetworkEntry[], batch: BrowserNetworkEntry[], cap = 200): BrowserNetworkEntry[] {
  const out = list.slice();
  const at = new Map(out.map((n, i) => [n.request_id, i]));
  for (const e of batch) {
    const i = at.get(e.request_id);
    if (i !== undefined) out[i] = e;
    else at.set(e.request_id, out.push(e) - 1);
  }
  return out.length > cap ? out.slice(-cap) : out;
}

// ── follow the tail ───────────────────────────────────────────────────────

/** Within `slack` px of the bottom (the user is reading the newest line). */
export function isNearBottom(el: { scrollHeight: number; scrollTop: number; clientHeight: number }, slack = 8): boolean {
  return el.scrollHeight - el.scrollTop - el.clientHeight <= slack;
}

/** Svelte action: keep a log scroller on its newest line while the user is
 *  at the bottom; scrolling up stops following. Pass anything that changes
 *  when lines arrive. */
export function followTail(el: HTMLElement, _dep: unknown): { update(dep: unknown): void; destroy(): void } {
  let stick = true;
  let raf: number | null = null;
  let destroyed = false;
  const onScroll = (): void => { stick = isNearBottom(el); };
  el.addEventListener('scroll', onScroll, { passive: true });
  return {
    update() {
      if (destroyed || !stick || raf !== null) return;
      raf = requestAnimationFrame(() => {
        raf = null;
        if (!destroyed && stick) el.scrollTop = el.scrollHeight;
      });
    },
    destroy() {
      destroyed = true;
      if (raf !== null) { cancelAnimationFrame(raf); raf = null; }
      el.removeEventListener('scroll', onScroll);
    },
  };
}
