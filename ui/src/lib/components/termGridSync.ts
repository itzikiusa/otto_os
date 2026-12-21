// Grid feed + size-authority (claim) negotiation for one terminal viewer
// (docs/contracts/ws.md "Grid feed"), moved out of Terminal.svelte the way
// termFlow / termPark were (architecture-2-01). The decisions themselves are
// the pure `gridStep` (termGrid.ts); this controller owns the per-viewer state
// they read and acts through a small host — the component keeps the socket,
// the xterm and the overlay state.
//
// The daemon tells every viewer the PTY's REAL grid and who sizes it. Before
// it, `lastCols`/`lastRows` (what THIS socket last sent) were all a pane knew,
// so a remote browser that typed (and re-sized the PTY) left the local pane
// painting another grid's output: TUI frames on the wrong cells, and with
// fewer PTY rows a bottom strip the TUI never repaints. Only a session
// restart cleared it.

import type { WsTermClaimFrame, WsTermGridFrame } from '../api/types';
import { gridStep, type GridOwner } from './termGrid';
import { describePtySizeAuthority, type PtyDimensionAuthorityView } from './termRuntimeGuards';

export interface Grid {
  cols: number;
  rows: number;
}

/** What the controller needs from the terminal component. */
export interface GridSyncHost {
  /** The live xterm grid, or null before mount / after dispose. */
  term(): Grid | null;
  readOnly(): boolean;
  /** The session's primary pane (claims on attach). */
  primary(): boolean;
  connected(): boolean;
  send(frame: WsTermClaimFrame | ({ type: 'resize' } & Grid)): void;
  /** Record the grid this socket last sent to the PTY (`lastCols/lastRows`). */
  sent(g: Grid): void;
  /** Rebuild the screen from ONE server snapshot. */
  rebuild(): void;
  /** Show / clear "sized for another window" (the component's `$state`). */
  setForeign(g: Grid | null): void;
  foreign(): Grid | null;
  /** Optional check for whether 2+ viewers share this session (OT-05.08). */
  isMirrored?(): boolean;
  /** Optional observer notified whenever PTY dimension ownership changes (OT-05.08). */
  onAuthorityChange?(view: PtyDimensionAuthorityView): void;
}

/** Trailing debounce before sending PTY `{type:'resize'}` on desktop.
 *  Local xterm resizes on the next rAF (16 ms); the PTY gets one trailing
 *  resize once the drag settles without a 2-stage 200+150 ms freeze. */
export const DESKTOP_RESIZE_SETTLE_MS = 60;
/** Phone software keyboards animate through transient heights; keep the
 *  2-stage settle + confirmation cadence only for phone viewports. */
export const PHONE_RESIZE_SETTLE_MS = 200;
export const PHONE_RESIZE_CONFIRM_MS = 150;

/** A pane can briefly collapse as a tab leaves or returns. Halving the
 * TUI's height in one layout pass can truncate its alternate buffer. Wait
 * for a repeat measurement in this case, even on a forced adoption. Regular
 * desktop drags still reflow on rAF with one trailing PTY resize. */
export const COLLAPSE_CONFIRM_MS = 200;
export function shouldDeferLocalResize(s: {
  preferDom: boolean; connected: boolean; phone: boolean; lastRows?: number; rows?: number;
}): boolean {
  return s.connected && (s.phone || (s.preferDom && !!s.rows && s.rows * 2 <= (s.lastRows ?? 0)));
}

/** What one `sendResize` call does (architecture-2-01, the resize half):
 *  - `confirm-now`: a forced sync (connect, focus re-claim) skips the settle
 *    wait but still runs the stability confirmation at once — an attach can
 *    race a window-restore animation just like a drag can;
 *  - `skip`: no confirmation pending, the grid is what this socket last sent
 *    and xterm did not reflow on its own — nothing to tell the PTY;
 *  - `schedule`: (re)start the settle timer, then confirm. */
export type ResizeSendStep = 'confirm-now' | 'skip' | 'schedule';

export function resizeSendStep(s: {
  force: boolean;
  /** A settle / confirmation timer is already running. */
  timerPending: boolean;
  /** The grid to compare: the measured one for a deferring TUI pane, else xterm's. */
  grid: Grid;
  /** What this socket last sent (`lastCols` / `lastRows`). */
  last: Grid;
  localReflowed: boolean;
}): ResizeSendStep {
  if (s.force) return 'confirm-now';
  if (!s.timerPending && s.grid.cols === s.last.cols && s.grid.rows === s.last.rows && !s.localReflowed) return 'skip';
  return 'schedule';
}

export class TermGridSync {
  /** The PTY's real grid from the latest `grid` frame (null: none yet). */
  pty: Grid | null = null;
  owner: GridOwner = 'none';
  /** Optional external controller label reported by frame/host (OT-05.08). */
  controllerLabel: string | null = null;
  /** Output arrived laid out for another viewer's grid: rebuild from ONE
   *  snapshot as soon as the PTY is at our grid and ours again. */
  owed = false;
  /** A snapshot this socket asked for is still on its way: it IS the
   *  rebuild (the attach snapshot is taken after the attach resize). */
  snapshotAsked = false;

  private readonly host: GridSyncHost;

  constructor(host: GridSyncHost) {
    this.host = host;
  }

  reset(): void {
    this.pty = null;
    this.owner = 'none';
    this.controllerLabel = null;
    this.owed = false;
    this.host.setForeign(null);
    this.snapshotAsked = false;
  }

  /** Structured authority view showing which terminal controls shared PTY dimensions (OT-05.08). */
  authorityView(opts?: { isMirroredLocally?: boolean; otherControllerLabel?: string | null }): PtyDimensionAuthorityView {
    const t = this.host.term();
    return describePtySizeAuthority({
      owner: this.owner,
      ptyCols: this.pty?.cols ?? t?.cols ?? 0,
      ptyRows: this.pty?.rows ?? t?.rows ?? 0,
      localCols: t?.cols ?? 0,
      localRows: t?.rows ?? 0,
      readOnly: this.host.readOnly(),
      otherControllerLabel: opts?.otherControllerLabel ?? this.controllerLabel,
      isMirroredLocally: opts?.isMirroredLocally ?? this.host.isMirrored?.(),
    });
  }

  /** The PTY grid is known (a live process) and differs from this xterm's. */
  differs(): boolean {
    const t = this.host.term();
    return !!t && !!this.pty && this.pty.cols > 0 && (this.pty.cols !== t.cols || this.pty.rows !== t.rows);
  }

  /** Claim size authority AND resize to this pane's grid in one step. */
  claim(): void {
    const t = this.host.term();
    if (!t || this.host.readOnly()) return;
    this.host.send({ type: 'claim', cols: t.cols, rows: t.rows } satisfies WsTermClaimFrame);
    this.host.sent({ cols: t.cols, rows: t.rows });
  }

  /** Re-evaluate after a `grid` frame or a local grid change (termGrid.ts:
   *  owe / do a rebuild, offer the take-over, auto-claim). `autoClaim` only
   *  on a `grid` frame — a local refit never claims on its own. */
  settle(autoClaim = false): void {
    const step = gridStep({
      differs: this.differs(),
      owner: this.owner,
      owed: this.owed,
      snapshotAsked: this.snapshotAsked,
      primary: this.host.primary(),
      readOnly: this.host.readOnly(),
      visible: document.visibilityState === 'visible',
    });
    this.owed = step.owed;
    if (step.rebuild) this.host.rebuild();
    const next = step.foreign && this.pty ? this.pty : null;
    const cur = this.host.foreign();
    if (next?.cols !== cur?.cols || next?.rows !== cur?.rows) this.host.setForeign(next ? { ...next } : null);
    // Not while our own snapshot request is on its way: the attach already
    // claims (primary pane) and resizes with that request.
    if (autoClaim && !this.snapshotAsked) {
      if (step.claim) this.reclaimVacant();
      else if (this.owner === 'self' && this.owed && step.foreign) this.resize();
    }
  }

  private resize(): void {
    const t = this.host.term();
    if (!t) return;
    this.host.send({ type: 'resize', cols: t.cols, rows: t.rows });
    this.host.sent({ cols: t.cols, rows: t.rows });
  }

  private reclaimVacant(): void {
    // The lease may have changed since we received "none". A bare claim
    // followed by a guarded resize cannot evict a newer attached owner.
    this.host.send({ type: 'claim' });
    this.resize();
  }

  onFrame(f: WsTermGridFrame): void {
    this.pty = { cols: f.cols, rows: f.rows };
    this.owner = f.owner;
    const rawLabel = (f as WsTermGridFrame & { owner_label?: unknown }).owner_label;
    this.controllerLabel = typeof rawLabel === 'string' && rawLabel.trim() ? rawLabel.trim() : null;
    this.settle(true);
    this.host.onAuthorityChange?.(this.authorityView());
  }

  /** Focus and visibility also fire when a phone wakes, a parked tab
   * remounts or a sheet closes. None is evidence of keyboard intent. */
  onWindowBack = (): void => {
    if (document.visibilityState !== 'visible' || !this.host.primary() || this.host.readOnly() || !this.host.connected()) return;
    if (this.owner === 'none' && !this.snapshotAsked && this.differs()) this.reclaimVacant();
  };
}
