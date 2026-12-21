// Frame-budgeted multi-pane terminal output scheduler (OT-05.02).
//
// Keeps typing responsive in the active/focused terminal pane even when 7+
// sibling or parked panes flood with heavy build/log output simultaneously:
//   - Strictly prioritizes `priority: 'focused'` ahead of every `'background'`
//     pane on every animation frame.
//   - Enforces a strict per-frame write budget (`FRAME_BUDGET_MS = 6` ms) so
//     the main thread stays well inside a 16.6 ms (60 Hz) frame.
//   - Reserves fast-path priority slots for focused-pane keystroke echo and
//     throttles background panes with per-frame byte caps and round-robin
//     fairness + backpressure signaling when multiple background panes flood.
//   - Exposes real keystroke-to-display latency telemetry (`recordKeystrokeLatency`,
//     `p95KeystrokeLatencyMs`, `latencySummary`).
//
// Pure TypeScript with injectable clock & frame hooks so deterministic
// multi-pane flood benchmarks run directly under Node.

export type PanePriority = 'focused' | 'background';
/** Visibility tier for hidden-pane repaint throttling during builds (OT-05.09). */
export type PaneVisibility = 'focused' | 'visible' | 'hidden';

/** Strict total per-animation-frame write budget (ms). */
export const FRAME_BUDGET_MS = 6;
/** Maximum bytes handed to the focused pane per slice. */
export const FOCUSED_SLICE_BYTES = 64 * 1024;
/** Maximum bytes handed to any single background pane per turn. */
export const BACKGROUND_SLICE_BYTES = 8 * 1024;
/** Maximum bytes handed to a hidden pane per throttled repaint turn (OT-05.09). */
export const HIDDEN_PANE_SLICE_BYTES = 4 * 1024;
/** Minimum interval between repaints for a hidden pane (OT-05.09). */
export const HIDDEN_PANE_REPAINT_INTERVAL_MS = 250;
/** Coarser interval between repaints for a hidden pane running a build or while typing (OT-05.09). */
export const HIDDEN_PANE_BUILD_REPAINT_INTERVAL_MS = 500;
/** Maximum cumulative bytes flushed across ALL background panes in one frame. */
export const BACKGROUND_FRAME_BYTE_CAP = 32 * 1024;
/** Tighter cumulative background byte cap while the focused pane has a recent
 *  in-flight keystroke awaiting echo. */
export const TYPING_BACKGROUND_BYTE_CAP = 16 * 1024;
/** Window after a user keystroke in the focused pane during which background
 *  output yields extra frame headroom for echo/paint responsiveness. */
export const TYPING_BOOST_MS = 250;
/** Queued byte watermark above which a background pane receives a backpressure
 *  callback (e.g. to hold credit acks so the daemon coalesces to a snapshot). */
export const BACKGROUND_BACKPRESSURE_BYTES = 256 * 1024;

export interface ScheduledPane {
  id: string;
  priority: PanePriority;
  /** Optional visibility hint (`'hidden'` throttles repaints during builds). */
  visibility?: PaneVisibility;
  /** Optional flag indicating an active build/compile stream in this pane. */
  buildActive?: boolean;
  /** Flush at most `maxBytes` for this pane. */
  flushSlice(maxBytes: number): { bytesWritten: number; hasMore: boolean };
  /** True when this pane has bytes queued and ready to write. */
  hasPending(): boolean;
  /** Current queued bytes (optional, used for backpressure detection). */
  queuedBytes?: () => number;
  /** Called when a background pane exceeds `BACKGROUND_BACKPRESSURE_BYTES`. */
  onBackpressure?: (queuedBytes: number) => void;
}

export interface RepaintStats {
  visibleRepaints: number;
  hiddenRepaints: number;
  skippedHiddenFrames: number;
}

export interface WriteQueueLike {
  readonly queued: number;
  readonly hasPending: boolean;
  pumpSlice(maxBytes?: number): { bytesWritten: number; hasMore: boolean };
  setBudgetedNotifier(notify?: () => void): void;
}

export interface FrameRunReport {
  frameIndex: number;
  elapsedMs: number;
  focusedPaneId: string | null;
  focusedBytesWritten: number;
  backgroundBytesWritten: number;
  /** Exact pane flush order executed during this frame. */
  order: string[];
  budgetExceeded: boolean;
  typingBoostActive: boolean;
}

export interface LatencySummary {
  count: number;
  p50: number;
  p95: number;
  max: number;
}

export interface SchedulerOptions {
  frameBudgetMs?: number;
  focusedSliceBytes?: number;
  backgroundSliceBytes?: number;
  hiddenSliceBytes?: number;
  hiddenRepaintIntervalMs?: number;
  hiddenBuildRepaintIntervalMs?: number;
  backgroundFrameByteCap?: number;
  typingBackgroundByteCap?: number;
  typingBoostMs?: number;
  backpressureBytes?: number;
  maxLatencySamples?: number;
  now?: () => number;
  requestFrame?: (cb: () => void) => unknown;
  cancelFrame?: (handle: unknown) => void;
}

function defaultRequestFrame(cb: () => void): unknown {
  if (typeof globalThis.requestAnimationFrame === 'function') {
    return globalThis.requestAnimationFrame(() => cb());
  }
  return setTimeout(cb, 16);
}

function defaultCancelFrame(handle: unknown): void {
  if (typeof globalThis.cancelAnimationFrame === 'function' && typeof handle === 'number') {
    globalThis.cancelAnimationFrame(handle);
    return;
  }
  clearTimeout(handle as ReturnType<typeof setTimeout>);
}

function percentile(sorted: number[], pct: number): number {
  if (sorted.length === 0) return 0;
  const idx = Math.min(
    sorted.length - 1,
    Math.max(0, Math.ceil((pct / 100) * sorted.length) - 1),
  );
  return sorted[idx];
}

export class TermOutputScheduler {
  private readonly panes = new Map<string, ScheduledPane>();
  private focusedPaneId: string | null = null;
  private bgCursor = 0;
  private frameIndex = 0;
  private scheduledHandle: unknown = null;
  private keystrokeBoostUntilMs = 0;
  private latencySamples: number[] = [];
  private readonly lastBackpressureNotified = new Map<string, number>();
  private readonly lastHiddenRepaintMs = new Map<string, number>();
  private visibleRepaints = 0;
  private hiddenRepaints = 0;
  private skippedHiddenFrames = 0;

  private readonly frameBudgetMs: number;
  private readonly focusedSliceBytes: number;
  private readonly backgroundSliceBytes: number;
  private readonly hiddenSliceBytes: number;
  private readonly hiddenRepaintIntervalMs: number;
  private readonly hiddenBuildRepaintIntervalMs: number;
  private readonly backgroundFrameByteCap: number;
  private readonly typingBackgroundByteCap: number;
  private readonly typingBoostMs: number;
  private readonly backpressureBytes: number;
  private readonly maxLatencySamples: number;
  private readonly now: () => number;
  private readonly requestFrame: (cb: () => void) => unknown;
  private readonly cancelFrame: (handle: unknown) => void;

  constructor(opts: SchedulerOptions = {}) {
    this.frameBudgetMs = opts.frameBudgetMs ?? FRAME_BUDGET_MS;
    this.focusedSliceBytes = opts.focusedSliceBytes ?? FOCUSED_SLICE_BYTES;
    this.backgroundSliceBytes = opts.backgroundSliceBytes ?? BACKGROUND_SLICE_BYTES;
    this.hiddenSliceBytes = opts.hiddenSliceBytes ?? HIDDEN_PANE_SLICE_BYTES;
    this.hiddenRepaintIntervalMs = opts.hiddenRepaintIntervalMs ?? HIDDEN_PANE_REPAINT_INTERVAL_MS;
    this.hiddenBuildRepaintIntervalMs =
      opts.hiddenBuildRepaintIntervalMs ?? HIDDEN_PANE_BUILD_REPAINT_INTERVAL_MS;
    this.backgroundFrameByteCap = opts.backgroundFrameByteCap ?? BACKGROUND_FRAME_BYTE_CAP;
    this.typingBackgroundByteCap = opts.typingBackgroundByteCap ?? TYPING_BACKGROUND_BYTE_CAP;
    this.typingBoostMs = opts.typingBoostMs ?? TYPING_BOOST_MS;
    this.backpressureBytes = opts.backpressureBytes ?? BACKGROUND_BACKPRESSURE_BYTES;
    this.maxLatencySamples = opts.maxLatencySamples ?? 512;
    this.now = opts.now ?? (() => (typeof performance !== 'undefined' ? performance.now() : Date.now()));
    this.requestFrame = opts.requestFrame ?? defaultRequestFrame;
    this.cancelFrame = opts.cancelFrame ?? defaultCancelFrame;
  }

  get size(): number {
    return this.panes.size;
  }

  get activeFocusedPaneId(): string | null {
    return this.focusedPaneId;
  }

  get isFrameScheduled(): boolean {
    return this.scheduledHandle !== null;
  }

  register(pane: ScheduledPane): () => void {
    this.panes.set(pane.id, pane);
    if (pane.priority === 'focused') {
      this.setFocused(pane.id);
    }
    if (pane.hasPending()) {
      this.scheduleNextFrame();
    }
    return () => this.unregister(pane.id);
  }

  /** Bind a `WriteQueue` directly into this scheduler. Returns a cleanup
   *  callback that detaches the queue and unregisters the pane. */
  bindWriteQueue(
    id: string,
    queue: WriteQueueLike,
    priority: PanePriority = 'background',
    onBackpressure?: (queuedBytes: number) => void,
    opts?: { visibility?: PaneVisibility; buildActive?: boolean },
  ): () => void {
    queue.setBudgetedNotifier(() => this.notifyOutput(id));
    const visibility: PaneVisibility =
      opts?.visibility ?? (priority === 'focused' ? 'focused' : 'visible');
    const unregister = this.register({
      id,
      priority,
      visibility,
      buildActive: opts?.buildActive ?? false,
      flushSlice: (maxBytes) => queue.pumpSlice(maxBytes),
      hasPending: () => queue.hasPending,
      queuedBytes: () => queue.queued,
      onBackpressure,
    });
    return () => {
      queue.setBudgetedNotifier(undefined);
      unregister();
    };
  }

  unregister(id: string): void {
    this.panes.delete(id);
    this.lastBackpressureNotified.delete(id);
    this.lastHiddenRepaintMs.delete(id);
    if (this.focusedPaneId === id) {
      this.focusedPaneId = null;
    }
    if (this.panes.size === 0) {
      this.cancelScheduledFrame();
    }
  }

  /** Update visibility (`'focused' | 'visible' | 'hidden'`) for hidden-pane
   *  repaint throttling (OT-05.09). Revealing a hidden pane clears its throttle
   *  and flushes coalesced output on the very next frame. */
  setVisibility(id: string, visibility: PaneVisibility): void {
    const pane = this.panes.get(id);
    if (!pane) return;
    pane.visibility = visibility;
    if (visibility === 'focused') {
      this.lastHiddenRepaintMs.delete(id);
      this.setFocused(id);
      return;
    }
    if (visibility === 'visible') {
      this.lastHiddenRepaintMs.delete(id);
      if (pane.hasPending()) this.scheduleNextFrame();
    }
  }

  /** Mark whether a pane is running an active build/compile stream so hidden
   *  panes use the coarser build repaint interval (OT-05.09). */
  setBuildActive(id: string, active: boolean): void {
    const pane = this.panes.get(id);
    if (pane) pane.buildActive = active;
  }

  /** Return cumulative visible vs hidden repaint telemetry (OT-05.09). */
  repaintStats(): RepaintStats {
    return {
      visibleRepaints: this.visibleRepaints,
      hiddenRepaints: this.hiddenRepaints,
      skippedHiddenFrames: this.skippedHiddenFrames,
    };
  }

  /** Promote `id` to `'focused'` and demote all other registered panes to
   *  `'background'`. Passing `null` clears focused priority. */
  setFocused(id: string | null): void {
    this.focusedPaneId = id;
    for (const [paneId, pane] of this.panes) {
      pane.priority = paneId === id ? 'focused' : 'background';
    }
    if (id && this.panes.get(id)?.hasPending()) {
      this.scheduleNextFrame();
    }
  }

  setPriority(id: string, priority: PanePriority): void {
    if (priority === 'focused') {
      this.setFocused(id);
      return;
    }
    const pane = this.panes.get(id);
    if (!pane) return;
    pane.priority = 'background';
    if (this.focusedPaneId === id) {
      this.focusedPaneId = null;
    }
  }

  /** Mark `id` as having pending output bytes and schedule a frame tick. */
  notifyOutput(id: string): void {
    const pane = this.panes.get(id);
    if (!pane) return;
    if (pane.priority === 'background' && pane.queuedBytes && pane.onBackpressure) {
      const q = pane.queuedBytes();
      const prev = this.lastBackpressureNotified.get(id) ?? 0;
      if (q >= this.backpressureBytes && q > prev) {
        this.lastBackpressureNotified.set(id, q);
        pane.onBackpressure(q);
      } else if (q < this.backpressureBytes / 2 && prev > 0) {
        this.lastBackpressureNotified.delete(id);
      }
    }
    this.scheduleNextFrame();
  }

  /** Notify the scheduler that the user just typed in `id`. Ensures `id` has
   *  focused priority and enables the typing-echo boost window so background
   *  floods yield extra frame headroom until echo renders. */
  notifyKeystroke(id: string, atMs = this.now()): void {
    if (this.panes.has(id) && this.focusedPaneId !== id) {
      this.setFocused(id);
    }
    this.keystrokeBoostUntilMs = Math.max(this.keystrokeBoostUntilMs, atMs + this.typingBoostMs);
    if (this.panes.get(id)?.hasPending()) {
      this.scheduleNextFrame();
    }
  }

  /** Record a measured keystroke-to-display latency sample (milliseconds). */
  recordKeystrokeLatency(ms: number): void {
    if (!Number.isFinite(ms) || ms < 0) return;
    this.latencySamples.push(ms);
    if (this.latencySamples.length > this.maxLatencySamples) {
      this.latencySamples.shift();
    }
  }

  /** Nearest-rank p95 keystroke-to-display latency in milliseconds (0 when no samples). */
  p95KeystrokeLatencyMs(): number {
    if (this.latencySamples.length === 0) return 0;
    const sorted = [...this.latencySamples].sort((a, b) => a - b);
    return percentile(sorted, 95);
  }

  /** Full percentile summary (`count`, `p50`, `p95`, `max`) in milliseconds. */
  latencySummary(): LatencySummary {
    if (this.latencySamples.length === 0) {
      return { count: 0, p50: 0, p95: 0, max: 0 };
    }
    const sorted = [...this.latencySamples].sort((a, b) => a - b);
    return {
      count: sorted.length,
      p50: percentile(sorted, 50),
      p95: percentile(sorted, 95),
      max: sorted[sorted.length - 1],
    };
  }

  resetLatencyStats(): void {
    this.latencySamples = [];
  }

  /** Execute one animation-frame write pass under strict budget & priority rules. */
  runFrame(): FrameRunReport {
    this.scheduledHandle = null;
    this.frameIndex++;
    const frameStart = this.now();
    const typingBoostActive = frameStart < this.keystrokeBoostUntilMs;
    const order: string[] = [];
    let focusedBytesWritten = 0;
    let backgroundBytesWritten = 0;

    // Phase 1: Focused pane ALWAYS runs strictly first. Even if a previous
    // operation took time, the focused pane gets at least one guaranteed slice
    // so keystroke echo is never starved behind background floods.
    const focused = this.focusedPaneId ? this.panes.get(this.focusedPaneId) : undefined;
    if (focused && focused.hasPending()) {
      let focusedSlices = 0;
      do {
        const res = focused.flushSlice(this.focusedSliceBytes);
        if (res.bytesWritten <= 0) break;
        if (focusedSlices === 0) {
          order.push(focused.id);
          this.visibleRepaints++;
        }
        focusedBytesWritten += res.bytesWritten;
        focusedSlices++;
        if (!res.hasMore) break;
      } while (this.now() - frameStart < this.frameBudgetMs && focusedSlices < 4);
    }

    // Phase 2: Background panes share remaining budget with strict byte cap
    // and round-robin fairness so 7+ flooding panes cannot starve each other
    // or blow past the frame budget.
    const bgPanes: ScheduledPane[] = [];
    for (const pane of this.panes.values()) {
      if (pane.priority === 'background' && pane.hasPending()) {
        bgPanes.push(pane);
      }
    }

    const bgTimeLimitMs = typingBoostActive
      ? Math.max(1, this.frameBudgetMs * 0.45)
      : this.frameBudgetMs;
    const bgByteCap = typingBoostActive
      ? this.typingBackgroundByteCap
      : this.backgroundFrameByteCap;

    if (bgPanes.length > 0) {
      const startIdx = this.bgCursor % bgPanes.length;
      let checked = 0;
      let idx = startIdx;
      while (
        checked < bgPanes.length &&
        backgroundBytesWritten < bgByteCap &&
        this.now() - frameStart < bgTimeLimitMs
      ) {
        const pane = bgPanes[idx];
        const isHidden = pane.visibility === 'hidden';
        if (isHidden) {
          const lastPaint = this.lastHiddenRepaintMs.get(pane.id);
          const minInterval =
            pane.buildActive || typingBoostActive
              ? this.hiddenBuildRepaintIntervalMs
              : this.hiddenRepaintIntervalMs;
          if (lastPaint !== undefined && frameStart - lastPaint < minInterval) {
            this.skippedHiddenFrames++;
            idx = (idx + 1) % bgPanes.length;
            checked++;
            continue;
          }
        }
        const remainingBytes = bgByteCap - backgroundBytesWritten;
        const cap = isHidden ? this.hiddenSliceBytes : this.backgroundSliceBytes;
        const sliceLimit = Math.min(cap, remainingBytes);
        const res = pane.flushSlice(sliceLimit);
        if (res.bytesWritten > 0) {
          backgroundBytesWritten += res.bytesWritten;
          order.push(pane.id);
          if (isHidden) {
            this.hiddenRepaints++;
            this.lastHiddenRepaintMs.set(pane.id, frameStart);
          } else {
            this.visibleRepaints++;
          }
        }
        if (pane.queuedBytes && pane.onBackpressure) {
          const q = pane.queuedBytes();
          if (q >= this.backpressureBytes) {
            pane.onBackpressure(q);
          }
        }
        idx = (idx + 1) % bgPanes.length;
        checked++;
      }
      this.bgCursor = idx;
    }

    const elapsedMs = Math.max(0, this.now() - frameStart);
    const anyPending = this.hasAnyPending();
    if (anyPending) {
      this.scheduleNextFrame();
    }

    return {
      frameIndex: this.frameIndex,
      elapsedMs,
      focusedPaneId: this.focusedPaneId,
      focusedBytesWritten,
      backgroundBytesWritten,
      order,
      budgetExceeded: elapsedMs > this.frameBudgetMs,
      typingBoostActive,
    };
  }

  dispose(): void {
    this.cancelScheduledFrame();
    this.panes.clear();
    this.lastBackpressureNotified.clear();
    this.lastHiddenRepaintMs.clear();
    this.focusedPaneId = null;
  }

  private hasAnyPending(): boolean {
    for (const pane of this.panes.values()) {
      if (pane.hasPending()) return true;
    }
    return false;
  }

  private scheduleNextFrame(): void {
    if (this.scheduledHandle !== null) return;
    this.scheduledHandle = this.requestFrame(() => {
      this.runFrame();
    });
  }

  private cancelScheduledFrame(): void {
    if (this.scheduledHandle !== null) {
      this.cancelFrame(this.scheduledHandle);
      this.scheduledHandle = null;
    }
  }
}

/** Shared window-wide terminal output scheduler coordinating all live and
 *  parked panes inside a single per-frame write budget. */
export const termOutputScheduler = new TermOutputScheduler();
