// Lazy-loaded Svelte components that render SYNCHRONOUSLY once loaded.
//
// `{#await import('./X.svelte') then m}` builds a fresh promise every time the
// block re-renders, so even with the module cached each mount shows the pending
// branch for a tick (a flash on every Query↔Structure switch). This loader keeps
// ONE promise per component and parks the resolved module in reactive state:
// the first open waits for the chunk, every later one renders in the same frame.
//
//   const Structure = lazyComponent(() => import('./StructureView.svelte'));
//   {#if Structure.component}<Structure.component />{:else}…loading / error…{/if}
//
// Reading `.component` starts the load. `prefetch()` warms the chunk on idle so
// the first open is instant too. A failed load (offline, a stale chunk after an
// update) surfaces as `.error`; `retry()` clears it and loads again. A
// stale chunk also reloads the tab once (lib/staleChunk.ts).
import type { Component } from 'svelte';
import { recoverFromChunkError } from './staleChunk';

export interface LazyComponent<T extends Component<any>> {
  /** The loaded component, or null while loading / after a failure. Reading starts the load. */
  readonly component: T | null;
  /** Human message of the last failed load, or null. */
  readonly error: string | null;
  /** Start loading without rendering (idle prefetch). */
  prefetch(): void;
  /** Clear a failure and load again. */
  retry(): void;
}

// eslint-disable-next-line @typescript-eslint/no-explicit-any
export function lazyComponent<T extends Component<any>>(loader: () => Promise<{ default: T }>): LazyComponent<T> {
  let mod = $state.raw<T | null>(null);
  let error = $state<string | null>(null);
  let pending: Promise<void> | null = null;
  let foreground = false;
  /** `silent` (a hover/idle prefetch): a failure is forgotten instead of
   *  surfacing — the first real open then retries rather than showing an
   *  error nobody asked to load yet. */
  function load(silent = false): void {
    if (mod) return;
    if (pending) {
      if (!silent) foreground = true;
      return;
    }
    foreground = !silent;
    pending = loader().then(
      (m) => {
        pending = null;
        error = null;
        mod = m.default;
      },
      (e: unknown) => {
        pending = null;
        if (!foreground) return;
        error = e instanceof Error ? e.message : String(e);
        // A tab older than the daemon's build asks for chunk hashes that
        // are gone: reload once (guarded), like a page does (VS-04).
        recoverFromChunkError(e);
      },
    );
  }
  return {
    get component() {
      // Starting a load from a template read is safe: the state writes land in a
      // later microtask, never during the render that read it.
      if (pending) foreground = true;
      else if (!mod && error === null) queueMicrotask(() => load());
      return mod;
    },
    get error() {
      return error;
    },
    prefetch: () => {
      if (error !== null) error = null;
      load(true);
    },
    retry() {
      error = null;
      load();
    },
  };
}

/** Run `fn` when the main thread is idle (requestIdleCallback, else a timeout). */
export function whenIdle(fn: () => void, timeout = 2000, kind?: 'read'): () => void {
  // WebKit stops accepting fetches at beforeunload, even while the old
  // document is still visible. Only defer speculative reads, never rendering.
  if (kind === 'read' && typeof window !== 'undefined') {
    const ctl = new AbortController();
    const { signal } = ctl;
    let departure: BeforeUnloadEvent | undefined;
    let deferred = false;
    const run = () => { ctl.abort(); fn(); };
    window.addEventListener('beforeunload', e => { departure = e; }, { signal });
    window.addEventListener('pageshow', () => {
      departure = undefined;
      if (deferred) run();
    }, { signal });
    const stop = whenIdle(() => {
      if (departure && !departure.defaultPrevented && !departure.returnValue) deferred = true;
      else run();
    }, timeout);
    return () => { ctl.abort(); stop(); };
  }
  const w = globalThis as typeof globalThis & {
    requestIdleCallback?: (cb: () => void, o?: { timeout: number }) => number;
    cancelIdleCallback?: (h: number) => void;
  };
  if (w.requestIdleCallback) {
    const h = w.requestIdleCallback(fn, { timeout });
    return () => w.cancelIdleCallback?.(h);
  }
  const t = setTimeout(fn, 200);
  return () => clearTimeout(t);
}
