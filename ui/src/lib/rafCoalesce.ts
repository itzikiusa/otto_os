// Coalesce high-rate callbacks (mousemove, pointermove, ResizeObserver, scroll,
// stream/log/progress bursts) to once per animation frame or microtask.
// DOM-lib-free on purpose so `node --test` can exercise every helper.

type FrameApi = {
  requestAnimationFrame: (cb: () => void) => number;
  cancelAnimationFrame: (id: number) => void;
};
const frames = (): FrameApi => globalThis as unknown as FrameApi;

export function rafCoalesce<A>(fn: (arg: A) => void): { push(arg: A): void; flush(): void; cancel(): void } {
  let pending: { arg: A } | null = null;
  let raf = 0;
  const run = (): void => {
    raf = 0;
    const p = pending;
    pending = null;
    if (p) fn(p.arg);
  };
  return {
    push(arg: A): void {
      pending = { arg };
      if (!raf) raf = frames().requestAnimationFrame(run);
    },
    /** Apply a pending call now (e.g. on mouseup, before persisting). */
    flush(): void {
      if (raf) frames().cancelAnimationFrame(raf);
      run();
    },
    cancel(): void {
      if (raf) frames().cancelAnimationFrame(raf);
      raf = 0;
      pending = null;
    },
  };
}

export interface CoalescedTrigger {
  /** Schedule one invocation on the next animation frame (or microtask in non-DOM runtimes). */
  (): void;
  /** Cancel any pending invocation. */
  cancel(): void;
  /** Synchronously flush a pending invocation if scheduled. */
  flush(): void;
  /** True while a coalesced invocation is queued. */
  readonly pending: boolean;
}

/** Coalesce bursty calls (e.g. ResizeObserver, scroll, canvas redraws) to at most once per frame. */
export function createRafCoalescer(fn: () => void): CoalescedTrigger {
  let rafId: number | null = null;
  let microPending = false;

  const run = (): void => {
    rafId = null;
    microPending = false;
    fn();
  };

  const trigger = (() => {
    if (rafId !== null || microPending) return;
    if (typeof requestAnimationFrame === 'function') {
      rafId = requestAnimationFrame(run);
    } else {
      microPending = true;
      queueMicrotask(() => {
        if (!microPending) return;
        run();
      });
    }
  }) as CoalescedTrigger;

  trigger.cancel = () => {
    if (rafId !== null && typeof cancelAnimationFrame === 'function') {
      cancelAnimationFrame(rafId);
    }
    rafId = null;
    microPending = false;
  };

  trigger.flush = () => {
    if (rafId === null && !microPending) return;
    trigger.cancel();
    fn();
  };

  Object.defineProperty(trigger, 'pending', {
    get: () => rafId !== null || microPending,
  });

  return trigger;
}

export interface BatchCoalescer<T> {
  /** Enqueue an item; schedules one microtask flush for the entire burst. */
  push(item: T): void;
  /** Enqueue multiple items into the current batch. */
  pushMany(items: readonly T[]): void;
  /** Synchronously flush all queued items (no-op if empty). */
  flush(): void;
  /** Discard queued items and cancel any pending flush. */
  clear(): void;
  /** Number of items currently buffered. */
  readonly size: number;
}

/** Coalesce bursty stream/log/event appends into a single ordered microtask batch. */
export function createMicrotaskBatcher<T>(onFlush: (batch: T[]) => void): BatchCoalescer<T> {
  let queue: T[] = [];
  let scheduled = false;

  const drain = (): void => {
    scheduled = false;
    if (queue.length === 0) return;
    const batch = queue;
    queue = [];
    onFlush(batch);
  };

  return {
    push(item: T): void {
      queue.push(item);
      if (!scheduled) {
        scheduled = true;
        queueMicrotask(drain);
      }
    },
    pushMany(items: readonly T[]): void {
      if (items.length === 0) return;
      for (let i = 0; i < items.length; i++) queue.push(items[i]);
      if (!scheduled) {
        scheduled = true;
        queueMicrotask(drain);
      }
    },
    flush(): void {
      drain();
    },
    clear(): void {
      queue = [];
      scheduled = false;
    },
    get size(): number {
      return queue.length;
    },
  };
}

export interface KeyedBatcher<K, V> {
  /** Queue a keyed update (last-write-wins within the same microtask burst). */
  set(key: K, value: V): void;
  /** Synchronously flush all pending keyed entries. */
  flush(): void;
  /** Discard pending entries. */
  clear(): void;
  readonly size: number;
}

/** Coalesce overwrite-style keyed updates (progress, status, metrics) per microtask,
 *  collapsing N writes to the same key into 1 final update. */
export function createKeyedBatcher<K, V>(onFlush: (entries: Map<K, V>) => void): KeyedBatcher<K, V> {
  let pending = new Map<K, V>();
  let scheduled = false;

  const drain = (): void => {
    scheduled = false;
    if (pending.size === 0) return;
    const batch = pending;
    pending = new Map();
    onFlush(batch);
  };

  return {
    set(key: K, value: V): void {
      pending.set(key, value);
      if (!scheduled) {
        scheduled = true;
        queueMicrotask(drain);
      }
    },
    flush(): void {
      drain();
    },
    clear(): void {
      pending.clear();
      scheduled = false;
    },
    get size(): number {
      return pending.size;
    },
  };
}

/** Returns a stateful comparator that returns true ONLY when `(w, h, dpr)` actually changed,
 *  preventing redundant canvas/SVG/layout redraws on no-op resize ticks. */
export function createDimensionGuard(): (width: number, height: number, extra?: number) => boolean {
  let lastW = NaN;
  let lastH = NaN;
  let lastExtra = NaN;
  return (width: number, height: number, extra = 1): boolean => {
    if (width === lastW && height === lastH && extra === lastExtra) return false;
    lastW = width;
    lastH = height;
    lastExtra = extra;
    return true;
  };
}
