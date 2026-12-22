// Polling discipline for every UI poller (backlog X1). The webview talks to the
// daemon over HTTP/1.1 with WebKit's 6-connection cap per host, so a poll that
// stacks requests, keeps going while the window is hidden, or outlives its page
// starves every interactive fetch in the app. This is the one sanctioned shape:
//
// - a setTimeout CHAIN, not setInterval: the next tick is scheduled only after
//   the previous run settles, so a slow daemon never gets overlapping requests
//   (the in-flight guard);
// - ticks pause while the document is hidden (or run at a slower `hiddenMs`
//   cadence when the poll must keep a native badge fresh) and a tick skipped
//   while hidden runs the moment the document is visible again;
// - consecutive failures back the cadence off (×2 per failure, capped);
// - ±jitter so many pollers started together don't fire in lockstep;
// - `stop()` aborts the in-flight run's `AbortSignal`, so unmount releases the
//   socket instead of letting a dead page hold one of the six connections.
//
// - lanes (api/client.ts "Request lanes"): a tick the CADENCE or an event
//   fired runs on the background lane — its run executes inside
//   `inLane('bg')` and its AbortSignal is tagged, so `api.get(...)` calls in
//   the run need no opt-in. The first run and an explicit `now()` (the user
//   opened the page / pressed refresh) stay interactive; `lane` forces one.
//
// Exactly ONE chain exists per poller: `now()` during an in-flight run does not
// start a second tick (both would reschedule on settle) — it queues one rerun
// that replaces the scheduled tick when the current run settles.

import { untrack } from 'svelte';
import { inLane, tagSignal, type Lane } from './api/lane';

export interface Poller {
  stop(): void;
  /** Run immediately and restart the cadence. A manual refresh runs on the
   *  interactive lane; `{ background: true }` (a live event, a resync) on the
   *  background one. Use ifIdle only for equivalent reads on focus. A
   *  write or an invalidation still needs a trailing refresh. */
  now(opts?: { background?: boolean; ifIdle?: boolean }): void;
  /** Re-arm the pending tick at the CURRENT cadence without running (the
   *  cadence inputs changed — e.g. liveQuery's event socket came up). */
  reschedule?(): void;
  /** Pause/resume polling for a kept-alive page slot toggled off-screen. */
  setPaused?(paused: boolean): void;
}

export interface PollOptions {
  /** Base cadence between the END of one run and the start of the next. */
  ms: number;
  /** Lower bound on the cadence (default 1000 ms). */
  floorMs?: number;
  /** Maximum backoff multiplier after consecutive failures (default 8). */
  maxBackoff?: number;
  /** Longest wait the slow-downs above (failures, a window out of focus) may
   *  stretch the cadence to: for a poll that renews something which expires.
   *  Re-read per schedule like `ms`; default: no limit. */
  maxMs?: number;
  /** While the document is hidden: `'pause'` (default) skips ticks and runs one
   *  on return; a number keeps polling at that (slower) cadence instead — only
   *  for pollers whose result is visible outside the webview (a menu-bar
   *  badge). */
  hidden?: 'pause' | number;
  /** ± fraction of the delay to randomise (default 0.1; 0 = exact). */
  jitter?: number;
  /** Run once right away (default true). `false` waits one cadence first. */
  immediate?: boolean;
  /** Stopping this signal stops the poller (an owner's unmount signal). */
  signal?: AbortSignal;
  /** Force every run onto this request lane (default: see the module
   *  comment — first run / manual `now()` interactive, the rest `bg`). */
  lane?: Lane;
}

/** A run reports failure by resolving `false` or throwing; anything else
 *  (`true`, `undefined`) is success. The signal aborts when the poller stops. */
export type PollRun = (signal: AbortSignal) => Promise<boolean | void> | boolean | void;

function docHidden(): boolean {
  return typeof document !== 'undefined' && document.visibilityState === 'hidden';
}

const UNFOCUSED_GRACE_MS = 20_000;
const UNFOCUSED_MULT = 4;
const WAKE_STAGGER_MIN_MS = 50;
const WAKE_STAGGER_SPAN_MS = 400;

let unfocusedSince: number | null = null;
let focusListenersInstalled = false;
const focusReschedulers = new Set<() => void>();

function ensureFocusTracking(): void {
  if (focusListenersInstalled || typeof window === 'undefined' || typeof window.addEventListener !== 'function') return;
  focusListenersInstalled = true;
  if (typeof document !== 'undefined' && typeof document.hasFocus === 'function' && !document.hasFocus()) {
    unfocusedSince = Date.now();
  }
  window.addEventListener('blur', () => {
    if (unfocusedSince === null) unfocusedSince = Date.now();
  });
  window.addEventListener('focus', () => {
    const wasSlowed = unfocusedSince !== null && Date.now() - unfocusedSince >= UNFOCUSED_GRACE_MS;
    unfocusedSince = null;
    if (wasSlowed) {
      for (const fn of focusReschedulers) fn();
    }
  });
}

function isUnfocusedSlow(): boolean {
  if (unfocusedSince === null) return false;
  if (typeof document !== 'undefined' && typeof document.hasFocus === 'function' && document.hasFocus()) {
    unfocusedSince = null;
    return false;
  }
  return Date.now() - unfocusedSince >= UNFOCUSED_GRACE_MS;
}

export function pollWhileVisible(run: PollRun, opts: PollOptions): Poller {
  const floor = opts.floorMs ?? 1000;
  const maxBackoff = Math.max(1, opts.maxBackoff ?? 8);
  const jitter = Math.max(0, Math.min(0.5, opts.jitter ?? 0.1));
  const hiddenMode = opts.hidden ?? 'pause';
  let stopped = false;
  let paused = false;
  let failures = 0;
  let handle: ReturnType<typeof setTimeout> | undefined;
  let deadline = Infinity;
  let inFlight: AbortController | null = null;
  let rerun = false;
  /** The lane the queued rerun asked for (interactive wins a tie). */
  let rerunBg = true;
  /** A tick came due while hidden (pause mode) — run it on visibility. */
  let owed = false;
  const isHidden = (): boolean => paused || docHidden();

  const delay = (): number => {
    // `ms` / a numeric `hidden` are re-read per schedule: liveQuery (lib/live.ts)
    // passes getters so the cadence follows the event socket's state. Read them
    // untracked so creating a poller inside a Svelte $effect never subscribes
    // the effect to reactive state read by a dynamic cadence getter.
    const base = Math.max(untrack(() => opts.ms), floor);
    const hiddenNow = untrack(() => opts.hidden) ?? 'pause';
    const hidden = isHidden();
    const hiddenBase = typeof hiddenNow === 'number' && hidden ? Math.max(hiddenNow, floor) : base;
    const focusMult = !hidden && isUnfocusedSlow() ? UNFOCUSED_MULT : 1;
    const backoff = Math.min(2 ** failures, maxBackoff);
    const cap = Math.max(untrack(() => opts.maxMs) ?? Infinity, hiddenBase);
    const d = Math.min(hiddenBase * focusMult * backoff, cap);
    return jitter > 0 ? Math.round(d * (1 - jitter + Math.random() * 2 * jitter)) : d;
  };

  const disarm = (): void => {
    if (handle !== undefined) clearTimeout(handle);
    handle = undefined;
  };

  const arm = (wait: number): void => {
    // Keep the absolute deadline across short hides. Discarding it would
    // either fetch on every tab switch or postpone a due read indefinitely.
    if (hiddenMode === 'pause' && isHidden()) return;
    handle = setTimeout(() => {
      disarm();
      deadline = Infinity;
      void tick(true);
    }, wait);
  };

  const schedule = (keepEarlier = false): void => {
    if (stopped) return;
    const wait = delay();
    const nextDeadline = Date.now() + wait;
    if (keepEarlier && deadline <= nextDeadline) return;
    disarm();
    deadline = nextDeadline;
    arm(wait);
  };

  const tick = async (background: boolean): Promise<void> => {
    if (stopped) return;
    if (inFlight) {
      rerunBg = rerun ? rerunBg && background : background;
      rerun = true;
      return;
    }
    if (hiddenMode === 'pause' && isHidden()) {
      // No timer while hidden: the visibilitychange listener pays the debt.
      owed = true;
      return;
    }
    owed = false;
    const ctl = new AbortController();
    inFlight = ctl;
    const lane: Lane = opts.lane ?? (background ? 'bg' : 'int');
    tagSignal(ctl.signal, lane);
    try {
      const ok = await inLane(lane, () => run(ctl.signal));
      failures = ok === false ? failures + 1 : 0;
    } catch {
      failures += 1;
    } finally {
      inFlight = null;
    }
    if (stopped) return;
    if (rerun) {
      rerun = false;
      void tick(rerunBg);
      return;
    }
    schedule();
  };

  const onVisibility = (): void => {
    if (stopped) return;
    if (isHidden()) {
      if (hiddenMode === 'pause') disarm();
      return;
    }
    if (inFlight) return;
    if (typeof hiddenMode === 'number') {
      // A native badge may still require its slower hidden cadence.
      schedule();
      return;
    }
    if (handle !== undefined) return;
    const remaining = deadline - Date.now();
    if (!owed && remaining > 0) {
      if (deadline !== Infinity) arm(remaining);
      return;
    }
    owed = true;
    if (jitter > 0) {
      // Spread overdue reads across 50–450 ms on return.
      arm(WAKE_STAGGER_MIN_MS + Math.round(Math.random() * WAKE_STAGGER_SPAN_MS));
    } else void tick(true);
  };

  const onFocusSnap = (): void => {
    if (stopped || isHidden() || inFlight || owed) return;
    schedule(true);
  };

  const stop = (): void => {
    if (stopped) return;
    stopped = true;
    deadline = Infinity;
    disarm();
    inFlight?.abort();
    inFlight = null;
    focusReschedulers.delete(onFocusSnap);
    if (typeof document !== 'undefined') document.removeEventListener('visibilitychange', onVisibility);
    opts.signal?.removeEventListener('abort', stop);
  };

  if (opts.signal?.aborted) {
    stopped = true;
    return { stop() {}, now() {} };
  }
  ensureFocusTracking();
  focusReschedulers.add(onFocusSnap);
  opts.signal?.addEventListener('abort', stop);
  if (typeof document !== 'undefined') document.addEventListener('visibilitychange', onVisibility);
  if (opts.immediate === false) schedule();
  else void tick(false);

  return {
    stop,
    now(o) {
      if (stopped || (o?.ifIdle && inFlight) || (owed && isHidden())) return;
      disarm();
      deadline = Infinity;
      failures = 0;
      void tick(o?.background === true);
    },
    reschedule() {
      // In flight → it reschedules on settle; owed → the visibility return runs it.
      if (stopped || inFlight || owed) return;
      schedule();
    },
    setPaused(next: boolean) {
      if (stopped || next === paused) return;
      paused = next;
      onVisibility();
    },
  };
}

/** Run `task` over `items` with at most `limit` in flight (order of results
 *  matches `items`). For fan-outs that must not take every webview socket. */
export async function mapLimit<T, R>(items: readonly T[], limit: number, task: (item: T, index: number) => Promise<R>): Promise<R[]> {
  const out = new Array<R>(items.length);
  let next = 0;
  const worker = async (): Promise<void> => {
    while (next < items.length) {
      const i = next++;
      out[i] = await task(items[i], i);
    }
  };
  await Promise.all(Array.from({ length: Math.max(1, Math.min(limit, items.length)) }, worker));
  return out;
}

/** A shared concurrency gate: at most `limit` tasks run at once, the rest
 *  wait FIFO (an aborted waiter leaves the queue). For independent callers
 *  that together form a fan-out — every tile of a dashboard, every
 *  access-capability check — where `mapLimit` over one array doesn't fit. */
export function createLimiter(limit: number): <T>(task: () => Promise<T>, signal?: AbortSignal) => Promise<T> {
  const max = Math.max(1, limit);
  let active = 0;
  const waiters: (() => void)[] = [];
  const aborted = (): DOMException => new DOMException('The operation was aborted.', 'AbortError');
  return async <T>(task: () => Promise<T>, signal?: AbortSignal): Promise<T> => {
    if (signal?.aborted) throw aborted();
    if (active < max) {
      active += 1;
    } else {
      await new Promise<void>((resolve, reject) => {
        const go = (): void => {
          signal?.removeEventListener('abort', onAbort);
          resolve();
        };
        const onAbort = (): void => {
          const i = waiters.indexOf(go);
          if (i >= 0) waiters.splice(i, 1);
          reject(aborted());
        };
        signal?.addEventListener('abort', onAbort, { once: true });
        waiters.push(go);
      });
    }
    try {
      return await task();
    } finally {
      const next = waiters.shift();
      if (next) next();
      else active -= 1;
    }
  };
}
