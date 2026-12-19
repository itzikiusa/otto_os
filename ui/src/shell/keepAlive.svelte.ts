// Bounded LRU Keep-Alive pool for hot shell pages (`shell/App.svelte`).
//
// Hot pages remain mounted in hidden + inert `.page-slot` wrappers up to
// `KEEP_ALIVE_CAP` so returning preserves CodeMirror, ResultsGrid, SchemaTree,
// xterm, GraphView, console views, scroll positions, and DOM without teardown.

import { BUILTIN_PAGES, builtinEnabled } from '../lib/sidebar.ts';
import type { Component } from 'svelte';

// eslint-disable-next-line @typescript-eslint/no-explicit-any
export type KeptPageComponent = Component<any>;

export const KEEP_ALIVE_CAP = 12;

/** Hot top-level pages eligible for LRU keep-alive in the desktop/mobile shell.
 *  Keep `rooms` and `browser` out (live WebRTC / native WKWebView bounds). */
export const KEEP_ALIVE_PAGES: ReadonlySet<string> = new Set(
  [...BUILTIN_PAGES].filter(([, page]) => page.keepAlive).map(([id]) => id),
);

export interface KeptSlot {
  key: string;
  component: KeptPageComponent;
}

/** Touch `key` in the bounded LRU pool (immutable update for `$state.raw`).
 *  Preserves DOM order of existing slots so Svelte never moves live DOM nodes
 *  (which would reset scrollTop / iframe / canvas state); tracks LRU recency
 *  separately via `order`. */
export class KeepAlivePool {
  /** Mounted slots in stable insertion order (stable DOM order for `{#each}`). */
  slots = $state.raw<KeptSlot[]>([]);
  /** LRU recency order (oldest at index 0, most recently active at the end). */
  private order: string[] = [];

  has(key: string): boolean {
    return this.slots.some((s) => s.key === key);
  }

  touch(key: string, component: KeptPageComponent): void {
    if (!KEEP_ALIVE_PAGES.has(key)) return;
    // Update LRU recency without mutating DOM slot order.
    const oi = this.order.indexOf(key);
    if (oi !== -1) this.order.splice(oi, 1);
    this.order.push(key);

    const existing = this.slots.find((s) => s.key === key);
    if (existing) {
      if (existing.component !== component) {
        this.slots = this.slots.map((s) => (s.key === key ? { key, component } : s));
      }
      return;
    }

    let next = [...this.slots, { key, component }];
    while (this.order.length > KEEP_ALIVE_CAP) {
      const evict = this.order.shift();
      if (evict && evict !== key) {
        next = next.filter((s) => s.key !== evict);
      }
    }
    this.slots = next;
  }

  /** Disabling a plugin must also tear down hidden, mounted pages. */
  pruneDisabled(): void {
    const kept = this.slots.filter((s) => builtinEnabled(s.key));
    if (kept.length === this.slots.length) return;
    this.order = this.order.filter(builtinEnabled);
    this.slots = kept;
  }

  clear(): void {
    this.order = [];
    if (this.slots.length > 0) this.slots = [];
  }
}
