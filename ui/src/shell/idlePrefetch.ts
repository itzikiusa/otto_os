// Load the background queue and its fallback timers only after the first paint.
// Hover prefetch and route navigation stay synchronous in pages.svelte.
import { auth } from '../lib/stores/auth.svelte';
import { canPrefetch, loadPage, loadedPage, warmKey } from './pages.svelte';

type IdleWindow = Window & {
  requestIdleCallback?: (cb: () => void, opts?: { timeout: number }) => number;
  cancelIdleCallback?: (id: number) => void;
};

/** Input-quiet window the timer fallback waits for (perf F9). */
const INPUT_QUIET_MS = 800;
const IDLE_INPUT_EVENTS = ['pointerdown', 'keydown', 'wheel'] as const;
/** `performance.now()` of the last click / key / wheel while an idle callback is pending. */
let lastInput = -Infinity;
let idleWaiters = 0;
const noteIdleInput = (): void => {
  lastInput = performance.now();
};

function attachIdleInput(): void {
  if (idleWaiters++ === 0 && typeof window !== 'undefined') {
    for (const type of IDLE_INPUT_EVENTS) {
      window.addEventListener(type, noteIdleInput, { capture: true, passive: true });
    }
  }
}

function detachIdleInput(): void {
  if (idleWaiters > 0 && --idleWaiters === 0 && typeof window !== 'undefined') {
    for (const type of IDLE_INPUT_EVENTS) {
      window.removeEventListener(type, noteIdleInput, { capture: true });
    }
  }
}

/** Run `cb` when the main thread is idle. WKWebView has no
 *  requestIdleCallback, so it falls back to a short timer — deferred while
 *  the person is clicking or typing, with input listeners attached ONLY while
 *  an idle callback is pending and detached as soon as it fires or cancels. */
function whenIdle(cb: () => void, timeout: number): () => void {
  const w = window as IdleWindow;
  if (w.requestIdleCallback) {
    const id = w.requestIdleCallback(cb, { timeout });
    return () => w.cancelIdleCallback?.(id);
  }
  let t: ReturnType<typeof setTimeout> | null = null;
  let done = false;
  const cleanup = (): void => {
    if (done) return;
    done = true;
    if (t !== null) {
      clearTimeout(t);
      t = null;
    }
    detachIdleInput();
  };
  attachIdleInput();
  const attempt = (): void => {
    t = null;
    if (done) return;
    const quiet = performance.now() - lastInput;
    if (quiet < INPUT_QUIET_MS) {
      t = setTimeout(attempt, INPUT_QUIET_MS - quiet);
      return;
    }
    cleanup();
    cb();
  };
  t = setTimeout(attempt, 120);
  return cleanup;
}

/**
 * Warm `keys` (see lib/prefetchPlan.ts — the visible modules, capped) after
 * the first paint, one chunk per idle slot so a prefetch never lands as one
 * long frame. Returns a stop function. The main window only: a pop-out or
 * side pane shows one module, so it loads just that one (hover prefetch still
 * covers anything it links to).
 */
export function prefetchPagesWhenIdle(keys: readonly string[], startDelayMs = 400, allowed = () => true): () => void {
  const owner = auth.me;
  const queue = keys.filter(canPrefetch);
  let cancel: (() => void) | null = null;
  let stopped = false;
  const next = (): void => {
    if (stopped || !allowed()) return;
    const key = queue.shift();
    if (!key) return;
    if (loadedPage(key)) return next();
    cancel = whenIdle(() => {
      if (stopped || owner !== auth.me || !allowed()) return;
      if (warmKey([key]) !== key) return next();
      void loadPage(key)
        .catch(() => {})
        .then(() => next());
    }, 1000);
  };
  const t = setTimeout(next, startDelayMs);
  return () => {
    stopped = true;
    clearTimeout(t);
    cancel?.();
  };
}
