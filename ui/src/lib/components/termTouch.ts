import type { Terminal } from '@xterm/xterm';
import { bidiColumnAt } from './termBidi.ts';

// Touch gestures are independent of terminal rendering (DOM or WebGL) and
// viewport width: a phone in landscape is still operated with a finger.
export interface TouchPoint {
  pointerId: number;
  clientX: number;
  clientY: number;
  timeStamp: number;
}

interface TouchActions {
  scroll: (dx: number, dy: number, x: number, y: number) => void;
  tap: (x: number, y: number) => void;
  /** A press held still: select the line under it; a drag then extends it. */
  hold?: (x: number, y: number, extend: boolean) => void;
  reset?: () => void;
  canCoast: () => boolean;
  frame?: (cb: FrameRequestCallback) => number;
  cancelFrame?: (id: number) => void;
}

const HOLD_MS = 500;

/** A drag never focuses the keyboard; only a completed tap does. A press held
 *  still selects (touch has no other way to select terminal text). */
export class TerminalTouch {
  private gesture: (TouchPoint & { startX: number; startY: number; moved: boolean; held: boolean; vx: number; vy: number }) | null = null;
  private holdTimer: ReturnType<typeof setTimeout> | null = null;
  private frameId: number | null = null;
  private readonly frame: (cb: FrameRequestCallback) => number;
  private readonly cancelFrame: (id: number) => void;

  private readonly actions: TouchActions;

  constructor(actions: TouchActions) {
    this.actions = actions;
    this.frame = actions.frame ?? ((cb) => requestAnimationFrame(cb));
    this.cancelFrame = actions.cancelFrame ?? ((id) => cancelAnimationFrame(id));
  }

  start(p: TouchPoint): void {
    this.cancel();
    const g = { pointerId: p.pointerId, clientX: p.clientX, clientY: p.clientY, timeStamp: p.timeStamp,
      startX: p.clientX, startY: p.clientY, moved: false, held: false, vx: 0, vy: 0 };
    this.gesture = g;
    const hold = this.actions.hold;
    if (hold) this.holdTimer = setTimeout(() => {
      this.holdTimer = null;
      if (this.gesture !== g || g.moved) return;
      g.held = true;
      hold(g.startX, g.startY, false);
    }, HOLD_MS);
  }

  move(p: TouchPoint): void {
    const g = this.gesture;
    if (!g || g.pointerId !== p.pointerId) return;
    if (g.held) {
      g.clientX = p.clientX;
      g.clientY = p.clientY;
      this.actions.hold?.(p.clientX, p.clientY, true);
      return;
    }
    if (!g.moved && Math.hypot(p.clientX - g.startX, p.clientY - g.startY) < 7) return;
    g.moved = true;
    const dx = g.clientX - p.clientX;
    const dy = g.clientY - p.clientY;
    const elapsed = Math.max(1, p.timeStamp - g.timeStamp);
    g.vx = dx / elapsed;
    g.vy = dy / elapsed;
    this.actions.scroll(dx, dy, p.clientX, p.clientY);
    g.clientX = p.clientX;
    g.clientY = p.clientY;
    g.timeStamp = p.timeStamp;
  }

  end(p: TouchPoint): void {
    const g = this.gesture;
    if (!g || g.pointerId !== p.pointerId) return;
    // The last movement may be coalesced into pointerup. A short swipe
    // with no intervening pointermove is still a drag, never a link tap.
    if (p.clientX !== g.clientX || p.clientY !== g.clientY) this.move(p);
    this.gesture = null;
    this.clearHold();
    if (g.held) return;
    if (!g.moved) {
      this.actions.tap(p.clientX, p.clientY);
      return;
    }
    if (!this.actions.canCoast() || p.timeStamp - g.timeStamp > 80) return;
    let vx = Math.max(-2, Math.min(2, g.vx));
    let vy = Math.max(-2, Math.min(2, g.vy));
    let last: number | null = null;
    let duration = 0;
    const coast: FrameRequestCallback = (now) => {
      this.frameId = null;
      if (!this.actions.canCoast()) return;
      const dt = last === null ? 16 : Math.min(32, now - last);
      last = now;
      duration += dt;
      vx *= Math.exp(-dt / 140);
      vy *= Math.exp(-dt / 140);
      if (duration > 600 || Math.hypot(vx, vy) < 0.025) return;
      this.actions.scroll(vx * dt, vy * dt, p.clientX, p.clientY);
      this.frameId = this.frame(coast);
    };
    this.frameId = this.frame(coast);
  }

  /** Cancellation, a new session or unmount never counts as a tap. */
  cancel(): void {
    this.gesture = null;
    this.clearHold();
    this.actions.reset?.();
    if (this.frameId !== null) this.cancelFrame(this.frameId);
    this.frameId = null;
  }

  private clearHold(): void {
    if (this.holdTimer !== null) clearTimeout(this.holdTimer);
    this.holdTimer = null;
  }
}

/** Map touch movement to scrollback or the active terminal application. */
/** The buffer cell under a point: 1-based column, 0-based buffer row. */
function cellAt(term: Terminal, x: number, y: number, extend = false): { col: number; row: number } | null {
  const box = term.element?.querySelector('.xterm-screen')?.getBoundingClientRect();
  if (!box || !box.width || !box.height || !term.rows || !term.cols) return null;
  if (!extend && (x < box.left || x >= box.left + box.width || y < box.top || y >= box.top + box.height)) return null;
  const clamp = (v: number, n: number): number => Math.min(n - 1, Math.max(0, Math.floor(v * n)));
  const row = clamp((y - box.top) / box.height, term.rows);
  const col = bidiColumnAt(term, row, x) ?? clamp((x - box.left) / box.width, term.cols) + 1;
  return { col: Math.min(col, term.cols), row: term.buffer.active.viewportY + row };
}

// Cached prefers-reduced-motion media query so coast frames don't re-evaluate matchMedia at 60fps.
let reducedMotionMql: MediaQueryList | null = null;
let cachedReducedMotion = false;
function prefersReducedMotion(): boolean {
  if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') return false;
  if (!reducedMotionMql) {
    reducedMotionMql = window.matchMedia('(prefers-reduced-motion: reduce)');
    cachedReducedMotion = reducedMotionMql.matches;
    reducedMotionMql.addEventListener?.('change', (e) => {
      cachedReducedMotion = e.matches;
    });
  }
  return cachedReducedMotion;
}

/** `openLink(col, row)` (1-based, as xterm's link ranges): a tap on a link
 *  opens it — touch sends no mouse click to xterm's link layer. */
export function createTerminalTouch(getTerminal: () => Terminal | null | undefined, readOnly: () => boolean, openLink?: (col: number, row: number) => boolean): TerminalTouch {
  let touchScrollAccum = 0;
  let anchor: number | null = null;
  let cachedTerm: Terminal | null = null;
  let cachedRows = 0;
  let cachedLineHeight = 0;
  let cachedLineHeightAt = 0;

  function lineHeightFor(term: Terminal): number {
    const now = typeof performance !== 'undefined' ? performance.now() : Date.now();
    if (
      cachedTerm === term &&
      cachedRows === term.rows &&
      cachedLineHeight > 0 &&
      now - cachedLineHeightAt < 2_000
    ) {
      return cachedLineHeight;
    }
    const height = term.element?.querySelector('.xterm-screen')?.getBoundingClientRect().height;
    const lh = height && term.rows ? height / term.rows : 20;
    cachedTerm = term;
    cachedRows = term.rows;
    cachedLineHeight = lh;
    cachedLineHeightAt = now;
    return lh;
  }

  return new TerminalTouch({
    reset: () => {
      touchScrollAccum = 0;
      anchor = null;
      cachedTerm = null;
    },
    tap: (x, y) => {
      const term = getTerminal();
      const cell = term ? cellAt(term, x, y) : null;
      if (cell && openLink?.(cell.col, cell.row + 1)) return;
      if (!readOnly()) term?.focus();
    },
    hold: (x, y, extend) => {
      const term = getTerminal();
      const cell = term ? cellAt(term, x, y, extend) : null;
      if (!term || !cell) return;
      const row = cell.row;
      if (!extend) anchor = row;
      if (anchor === null) return;
      term.selectLines(Math.min(anchor, row), Math.max(anchor, row));
    },
    canCoast: () => {
      const term = getTerminal();
      return (
        !!term &&
        term.buffer.active.type === 'normal' &&
        term.modes.mouseTrackingMode === 'none' &&
        !prefersReducedMotion()
      );
    },
    scroll: (dx, dy, x, y) => {
      const term = getTerminal();
      if (!term) return;
      const host = term.element?.parentElement;
      if (host) host.scrollLeft += dx;
      // Let xterm translate wheel movement for interactive full-screen CLIs.
      // A read-only viewer must never turn a gesture into PTY input.
      if (term.buffer.active.type === 'alternate' || term.modes.mouseTrackingMode !== 'none') {
        if (!readOnly()) term.element?.dispatchEvent(new WheelEvent('wheel', {
          deltaY: dy, clientX: x, clientY: y, bubbles: true, cancelable: true,
        }));
        return;
      }
      const lineHeight = lineHeightFor(term);
      touchScrollAccum += dy;
      const lines = Math.trunc(touchScrollAccum / lineHeight);
      if (lines) {
        touchScrollAccum -= lines * lineHeight;
        term.scrollLines(lines);
      }
    },
  });

}
