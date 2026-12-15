// Per-frame WS event coalescer & trailing-debounce helpers (IU-1).
// Keeps high-frequency bursts (`session_status`, `canvas_updated`,
// `session_meta_updated`, `trail_appended`, `notifications_changed`) from
// firing N synchronous reactive spreads or redundant HTTP reloads.

import type { OttoEvent } from '../api/types';

export type TrailAppendedEvent = Extract<OttoEvent, { type: 'trail_appended' }>;

export interface QueuedFrame<T extends OttoEvent = OttoEvent> {
  parsed: T;
  rawBytes: number;
}

/** Coalescing key for bursty overwrite-style events, or null for ordered stream events. */
export function burstKey(ev: OttoEvent): string | null {
  switch (ev.type) {
    case 'session_status':
      return `ss:${ev.session_id}`;
    case 'canvas_updated':
      return `cv:${ev.scene_id}`;
    case 'session_meta_updated':
      return `sm:${ev.session_id}`;
    default:
      return null;
  }
}

export interface BurstCoalescerHandlers {
  onOverwrite: (entry: QueuedFrame) => void;
  onTrailBatch: (entries: QueuedFrame<TrailAppendedEvent>[]) => void;
}

/**
 * Buffers overwrite-style events (last-write-wins per key) and `trail_appended`
 * events (ordered per-frame batch) into a single `requestAnimationFrame` flush.
 * Non-coalesced events call `flush()` before dispatching so causal order holds.
 */
export class EventBurstCoalescer {
  private overwrite = new Map<string, QueuedFrame>();
  private trails: QueuedFrame<TrailAppendedEvent>[] = [];
  private raf: number | null = null;
  private readonly handlers: BurstCoalescerHandlers;

  constructor(handlers: BurstCoalescerHandlers) {
    this.handlers = handlers;
  }

  get hasPending(): boolean {
    return this.overwrite.size > 0 || this.trails.length > 0;
  }

  private canScheduleFrame(): boolean {
    return typeof requestAnimationFrame === 'function' && (typeof document === 'undefined' || !document.hidden);
  }

  private schedule(): void {
    if (this.raf === null) {
      this.raf = requestAnimationFrame(this.onFrame);
    }
  }

  private onFrame = (): void => {
    this.raf = null;
    this.drain();
  };

  /**
   * Queue `parsed` if it is frame-coalesceable while visible; returns true if
   * buffered (caller must not dispatch synchronously).
   */
  enqueue(parsed: OttoEvent, rawBytes: number): boolean {
    if (!this.canScheduleFrame()) return false;
    if (parsed.type === 'trail_appended') {
      this.trails.push({ parsed, rawBytes });
      this.schedule();
      return true;
    }
    const key = burstKey(parsed);
    if (!key) return false;
    this.overwrite.set(key, { parsed, rawBytes });
    this.schedule();
    return true;
  }

  /** Synchronously drain any buffered frames (preserving causal order before non-coalesced events). */
  flush(): void {
    if (this.raf !== null && typeof cancelAnimationFrame === 'function') {
      cancelAnimationFrame(this.raf);
      this.raf = null;
    }
    this.drain();
  }

  /** Cancel and discard buffered frames on socket teardown. */
  clear(): void {
    if (this.raf !== null && typeof cancelAnimationFrame === 'function') {
      cancelAnimationFrame(this.raf);
    }
    this.raf = null;
    this.overwrite.clear();
    this.trails = [];
  }

  private drain(): void {
    if (this.overwrite.size > 0) {
      const entries = [...this.overwrite.values()];
      this.overwrite.clear();
      for (let i = 0; i < entries.length; i++) {
        this.handlers.onOverwrite(entries[i]);
      }
    }
    if (this.trails.length > 0) {
      const batch = this.trails;
      this.trails = [];
      this.handlers.onTrailBatch(batch);
    }
  }
}

/** Trailing-edge debouncer returning a callable trigger with `cancel()`/`flush()`. */
export interface TrailingDebouncer {
  (): void;
  cancel(): void;
  flush(): void;
}

export function createTrailingDebouncer(fn: () => void, delayMs: number): TrailingDebouncer {
  let timer: ReturnType<typeof setTimeout> | null = null;
  const trigger = (() => {
    if (timer !== null) clearTimeout(timer);
    timer = setTimeout(() => {
      timer = null;
      fn();
    }, delayMs);
  }) as TrailingDebouncer;
  trigger.cancel = () => {
    if (timer !== null) {
      clearTimeout(timer);
      timer = null;
    }
  };
  trigger.flush = () => {
    if (timer !== null) {
      clearTimeout(timer);
      timer = null;
      fn();
    }
  };
  return trigger;
}
