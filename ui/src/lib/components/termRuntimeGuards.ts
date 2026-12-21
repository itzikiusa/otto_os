// Pass 5 runtime terminal guards:
// - OT-05.08: Shared PTY dimension controller visibility & take-control model
// - OT-05.09: Hidden-pane build repaint throttling constants & policy
// - OT-05.19: Bracketed paste mode change detection across reconnects
// - OT-05.23: Repeated bell muting until the next command boundary
// - OT-05.26: Rapid terminal resize coalescing guaranteeing final dimensions
//
// Pure TypeScript — zero DOM/xterm imports — wired into TermGridSync,
// TermOutputScheduler, termFitBatch, and TermP5Chrome.svelte.

import type { GridOwner } from './termGrid.ts';

/** Active writer metadata for read-only reattachment guard (OT-05.17). */
export interface ActiveWriterInfo {
  clientId: string;
  label: string;
  attachedAtMs: number;
}

/** Reattach mode offer shown by TermP5Chrome when another writer is active (OT-05.17). */
export interface WriterReattachOffer {
  mode: 'read_write' | 'offer_read_only';
  defaultReadOnly: boolean;
  activeWriter: ActiveWriterInfo | null;
  canRequestWriteTakeover: boolean;
  headline: string;
  detail: string;
}

// ── OT-05.08: Shared PTY dimension controller visibility ────────────────────

export interface PtyDimensionInput {
  owner: GridOwner;
  ptyCols: number;
  ptyRows: number;
  localCols: number;
  localRows: number;
  readOnly: boolean;
  /** Friendly name of the external controller when `owner === 'other'` (e.g. "Pane 2", "iPhone"). */
  otherControllerLabel?: string | null;
  /** True when 2+ local split panes share this same live session. */
  isMirroredLocally?: boolean;
}

export interface PtyDimensionAuthorityView {
  owner: GridOwner;
  controllerLabel: string;
  ptyDimensions: string;
  localDimensions: string;
  diverged: boolean;
  canTakeControl: boolean;
  /** Calm badge text shown when PTY is shared or sized by another terminal. */
  badgeText: string;
  tooltip: string;
}

/** Build the user-facing PTY dimension authority summary (OT-05.08). */
export function describePtySizeAuthority(input: PtyDimensionInput): PtyDimensionAuthorityView {
  const ptyDims = `${input.ptyCols}×${input.ptyRows}`;
  const localDims = `${input.localCols}×${input.localRows}`;
  const diverged =
    input.ptyCols > 0 &&
    input.ptyRows > 0 &&
    (input.ptyCols !== input.localCols || input.ptyRows !== input.localRows);

  if (input.owner === 'self') {
    return {
      owner: 'self',
      controllerLabel: 'This pane',
      ptyDimensions: ptyDims,
      localDimensions: localDims,
      diverged,
      canTakeControl: false,
      badgeText: input.isMirroredLocally ? `Size owner · ${ptyDims}` : `PTY ${ptyDims}`,
      tooltip: `This terminal controls the shared PTY dimensions (${ptyDims}).`,
    };
  }
  if (input.owner === 'other') {
    const label = input.otherControllerLabel?.trim() || 'Another terminal';
    return {
      owner: 'other',
      controllerLabel: label,
      ptyDimensions: ptyDims,
      localDimensions: localDims,
      diverged,
      canTakeControl: !input.readOnly,
      badgeText: `Sized by ${label} (${ptyDims})`,
      tooltip: diverged
        ? `${label} controls the shared PTY (${ptyDims}; this pane fits ${localDims}).`
        : `${label} controls the shared PTY (${ptyDims}).`,
    };
  }
  return {
    owner: 'none',
    controllerLabel: 'Unclaimed',
    ptyDimensions: ptyDims,
    localDimensions: localDims,
    diverged,
    canTakeControl: !input.readOnly,
    badgeText: `No size owner (${ptyDims})`,
    tooltip: `No terminal currently owns the shared PTY dimensions (${ptyDims}).`,
  };
}

// ── OT-05.19: Bracketed paste mode change detection across reconnects ───────

const BP_ENABLE = '\x1b[?2004h';
const BP_DISABLE = '\x1b[?2004l';
const BP_WRAP_START = '\x1b[200~';
const BP_WRAP_END = '\x1b[201~';

export interface BracketedPasteStatus {
  enabled: boolean;
  beforeDisconnect: boolean | null;
  changedDuringReconnect: boolean;
  notice: string | null;
}

/**
 * Tracks DEC private mode 2004 (`?2004h` / `?2004l`) across socket drops and
 * reconnect snapshots so pasted text never injects raw `200~` tokens or
 * executes unexpectedly after a reconnect mode change (OT-05.19).
 */
export class BracketedPasteReconnectTracker {
  private enabled = false;
  private beforeDisconnect: boolean | null = null;
  private changedDuringReconnect = false;

  observeOutput(chunk: string): boolean {
    if (!chunk) return this.enabled;
    let idx = 0;
    while (idx < chunk.length) {
      const nextEnable = chunk.indexOf(BP_ENABLE, idx);
      const nextDisable = chunk.indexOf(BP_DISABLE, idx);
      if (nextEnable === -1 && nextDisable === -1) break;
      if (nextEnable !== -1 && (nextDisable === -1 || nextEnable < nextDisable)) {
        this.enabled = true;
        idx = nextEnable + BP_ENABLE.length;
      } else {
        this.enabled = false;
        idx = nextDisable + BP_DISABLE.length;
      }
    }
    return this.enabled;
  }

  onDisconnect(): void {
    this.beforeDisconnect = this.enabled;
    this.changedDuringReconnect = false;
  }

  /** Apply a full reconnect snapshot; returns true if mode 2004 changed. */
  onReconnectSnapshot(snapshotText: string): boolean {
    const prev = this.beforeDisconnect ?? this.enabled;
    this.enabled = false;
    this.observeOutput(snapshotText);
    this.changedDuringReconnect = this.enabled !== prev;
    return this.changedDuringReconnect;
  }

  acknowledgeChange(): void {
    this.changedDuringReconnect = false;
    this.beforeDisconnect = this.enabled;
  }

  status(): BracketedPasteStatus {
    let notice: string | null = null;
    if (this.changedDuringReconnect) {
      notice = this.enabled
        ? 'Bracketed paste turned on during reconnect — paste wrapping updated.'
        : 'Bracketed paste turned off during reconnect — review multiline pastes before sending.';
    }
    return {
      enabled: this.enabled,
      beforeDisconnect: this.beforeDisconnect,
      changedDuringReconnect: this.changedDuringReconnect,
      notice,
    };
  }

  /** Format a paste payload according to the LIVE reconnected mode 2004 state. */
  formatPaste(text: string): { wire: string; wrapped: boolean; requiresReview: boolean } {
    const sanitized = text.replace(/\x1b\[20[01]~/g, '');
    const multiline = /[\r\n]/.test(sanitized);
    if (this.enabled) {
      return {
        wire: `${BP_WRAP_START}${sanitized}${BP_WRAP_END}`,
        wrapped: true,
        requiresReview: this.changedDuringReconnect && multiline,
      };
    }
    return {
      wire: sanitized,
      wrapped: false,
      requiresReview: multiline,
    };
  }
}

// ── OT-05.23: Mute repeated bells until the next command ────────────────────

export interface BellMuterState {
  muted: boolean;
  bellsInEpoch: number;
  mutedCount: number;
  permanentlySilenced: boolean;
  pillLabel: string | null;
}

/**
 * Mutes repeated terminal bells (`\x07`) within the same command epoch and
 * automatically re-arms on the next command boundary (OT-05.23).
 */
export class TerminalBellMuter {
  private readonly allowBeforeMute: number;
  private bellsInEpoch = 0;
  private mutedCount = 0;
  private permanentlySilenced = false;

  constructor(allowBeforeMute = 1) {
    this.allowBeforeMute = Math.max(1, Math.floor(allowBeforeMute));
  }

  /** Process an incoming BEL (`\x07`). Returns `true` if the alert should play/flash. */
  onBell(): boolean {
    if (this.permanentlySilenced) {
      this.mutedCount++;
      return false;
    }
    this.bellsInEpoch++;
    if (this.bellsInEpoch <= this.allowBeforeMute) {
      return true;
    }
    this.mutedCount++;
    return false;
  }

  /** Scan an output chunk for BEL (`\x07`) excluding BEL terminators of OSC sequences. */
  onOutputChunk(chunk: string): { alerted: number; muted: number } {
    if (!chunk || !chunk.includes('\x07')) return { alerted: 0, muted: 0 };
    // Strip OSC sequences terminated by BEL so OSC title/cwd/133 never trigger bell muting.
    const withoutOsc = chunk.replace(/\x1b\][^\x07\x1b]*\x07/g, '');
    let alerted = 0;
    let muted = 0;
    for (let i = 0; i < withoutOsc.length; i++) {
      if (withoutOsc.charCodeAt(i) === 0x07) {
        if (this.onBell()) alerted++;
        else muted++;
      }
    }
    return { alerted, muted };
  }

  /** Automatically reset bell muting when the next command begins. */
  onNextCommand(): void {
    this.bellsInEpoch = 0;
    this.mutedCount = 0;
  }

  setPermanentlySilenced(silenced: boolean): void {
    this.permanentlySilenced = silenced;
  }

  state(): BellMuterState {
    const muted = this.permanentlySilenced || this.bellsInEpoch >= this.allowBeforeMute;
    let pillLabel: string | null = null;
    if (this.permanentlySilenced) {
      pillLabel = 'Bell silenced';
    } else if (this.mutedCount > 0) {
      pillLabel = `Bell muted (${this.mutedCount} repeated) · resets next command`;
    }
    return {
      muted,
      bellsInEpoch: this.bellsInEpoch,
      mutedCount: this.mutedCount,
      permanentlySilenced: this.permanentlySilenced,
      pillLabel,
    };
  }
}

// ── OT-05.26: Rapid terminal resize coalescer ───────────────────────────────

export interface ResizeGrid {
  cols: number;
  rows: number;
}

export interface ResizeCoalescerStats {
  submitted: number;
  applied: number;
  coalesced: number;
  rejected: number;
  lastApplied: ResizeGrid | null;
  pending: ResizeGrid | null;
}

export const MIN_VALID_RESIZE_COLS = 2;
export const MIN_VALID_RESIZE_ROWS = 2;
export const MAX_VALID_RESIZE_COLS = 500;
export const MAX_VALID_RESIZE_ROWS = 300;

/**
 * Coalesces rapid terminal resize events while ALWAYS applying the final
 * settled dimensions and suppressing duplicate or collapsed sizes (OT-05.26).
 */
export class ResizeCoalescer {
  private readonly windowMs: number;
  private readonly applyFn: (grid: ResizeGrid) => void;
  private readonly now: () => number;
  private readonly scheduleTimer: (cb: () => void, ms: number) => unknown;
  private readonly cancelTimer: (handle: unknown) => void;

  private lastApplied: ResizeGrid | null = null;
  private lastAppliedAtMs: number | null = null;
  private pending: ResizeGrid | null = null;
  private timerHandle: unknown = null;
  private submitted = 0;
  private applied = 0;
  private coalesced = 0;
  private rejected = 0;

  constructor(opts: {
    windowMs?: number;
    onApply: (grid: ResizeGrid) => void;
    now?: () => number;
    scheduleTimer?: (cb: () => void, ms: number) => unknown;
    cancelTimer?: (handle: unknown) => void;
  }) {
    this.windowMs = Math.max(1, opts.windowMs ?? 60);
    this.applyFn = opts.onApply;
    this.now = opts.now ?? (() => Date.now());
    this.scheduleTimer = opts.scheduleTimer ?? ((cb, ms) => setTimeout(cb, ms));
    this.cancelTimer = opts.cancelTimer ?? ((h) => clearTimeout(h as ReturnType<typeof setTimeout>));
  }

  static isValid(grid: ResizeGrid): boolean {
    return (
      Number.isInteger(grid.cols) &&
      Number.isInteger(grid.rows) &&
      grid.cols >= MIN_VALID_RESIZE_COLS &&
      grid.cols <= MAX_VALID_RESIZE_COLS &&
      grid.rows >= MIN_VALID_RESIZE_ROWS &&
      grid.rows <= MAX_VALID_RESIZE_ROWS
    );
  }

  /** Submit a newly measured terminal size. */
  submit(cols: number, rows: number): boolean {
    const grid: ResizeGrid = { cols: Math.floor(cols), rows: Math.floor(rows) };
    this.submitted++;
    if (!ResizeCoalescer.isValid(grid)) {
      this.rejected++;
      return false;
    }
    if (
      this.pending === null &&
      this.lastApplied !== null &&
      this.lastApplied.cols === grid.cols &&
      this.lastApplied.rows === grid.rows
    ) {
      return false;
    }
    const t = this.now();
    const withinWindow =
      this.lastAppliedAtMs !== null && t - this.lastAppliedAtMs < this.windowMs;

    if (!withinWindow && this.pending === null) {
      this.emitApply(grid, t);
      return true;
    }

    if (this.pending !== null) {
      this.coalesced++;
    }
    this.pending = grid;
    if (this.timerHandle === null) {
      const delay = Math.max(1, this.windowMs - (this.lastAppliedAtMs !== null ? t - this.lastAppliedAtMs : 0));
      this.timerHandle = this.scheduleTimer(() => {
        this.timerHandle = null;
        this.flushNow();
      }, delay);
    }
    return false;
  }

  /** Immediately apply any pending final dimensions (e.g. on drag end or reconnect). */
  flushNow(): boolean {
    if (this.timerHandle !== null) {
      this.cancelTimer(this.timerHandle);
      this.timerHandle = null;
    }
    const target = this.pending;
    this.pending = null;
    if (!target) return false;
    if (
      this.lastApplied !== null &&
      this.lastApplied.cols === target.cols &&
      this.lastApplied.rows === target.rows
    ) {
      return false;
    }
    this.emitApply(target, this.now());
    return true;
  }

  /** Reset after a reconnect so the next attach applies the current pane dimensions. */
  resetForReconnect(): void {
    if (this.timerHandle !== null) {
      this.cancelTimer(this.timerHandle);
      this.timerHandle = null;
    }
    this.lastApplied = null;
    this.lastAppliedAtMs = null;
  }

  dispose(): void {
    if (this.timerHandle !== null) {
      this.cancelTimer(this.timerHandle);
      this.timerHandle = null;
    }
    this.pending = null;
  }

  stats(): ResizeCoalescerStats {
    return {
      submitted: this.submitted,
      applied: this.applied,
      coalesced: this.coalesced,
      rejected: this.rejected,
      lastApplied: this.lastApplied ? { ...this.lastApplied } : null,
      pending: this.pending ? { ...this.pending } : null,
    };
  }

  private emitApply(grid: ResizeGrid, atMs: number): void {
    this.lastApplied = { ...grid };
    this.lastAppliedAtMs = atMs;
    this.applied++;
    this.applyFn({ ...grid });
  }
}
