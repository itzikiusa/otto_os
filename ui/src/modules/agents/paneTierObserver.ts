// Shared single ResizeObserver for SessionView `.pane-head` `data-tier` updates.
//
// Replaces per-pane Svelte `bind:clientWidth={headW}` ResizeObservers that
// triggered reactive `$state` cascades across all N panes on every drag frame
// even though CSS `@container pane` already handles visual responsiveness.
// Writes `data-tier` directly to the DOM attribute only when a tier boundary
// is actually crossed (coalesced via trailing debounce), keeping Playwright
// selectors and CSS hooks accurate with zero Svelte reactive churn.

import { paneTier } from '../../lib/paneHeader';

const TIER_SETTLE_MS = 80;

const observed = new Set<HTMLElement>();
let ro: ResizeObserver | null = null;
let flushTimer: ReturnType<typeof setTimeout> | null = null;
const dirty = new Map<HTMLElement, number>();

function applyDirty(): void {
  flushTimer = null;
  for (const [el, width] of dirty) {
    if (!observed.has(el)) continue;
    const next = paneTier(width);
    if (el.dataset.tier !== next) el.dataset.tier = next;
  }
  dirty.clear();
}

function ensureObserver(): ResizeObserver | null {
  if (typeof ResizeObserver === 'undefined') return null;
  if (!ro) {
    ro = new ResizeObserver((entries) => {
      let changed = false;
      for (let i = 0; i < entries.length; i++) {
        const entry = entries[i];
        const el = entry.target as HTMLElement;
        const w = entry.contentBoxSize?.[0]?.inlineSize ?? entry.contentRect.width;
        const next = paneTier(w);
        if (el.dataset.tier !== next) {
          dirty.set(el, w);
          changed = true;
        } else {
          dirty.delete(el);
        }
      }
      if (!changed) return;
      if (flushTimer !== null) clearTimeout(flushTimer);
      flushTimer = setTimeout(applyDirty, TIER_SETTLE_MS);
    });
  }
  return ro;
}

/** Svelte action: keeps `node.dataset.tier` in sync with `.pane-head` width
 *  using a single shared observer and zero reactive `$state` churn. */
export function observePaneTier(node: HTMLElement): { destroy(): void } {
  observed.add(node);
  const w = node.clientWidth;
  if (w > 0) node.dataset.tier = paneTier(w);
  else if (!node.dataset.tier) node.dataset.tier = 'full';
  ensureObserver()?.observe(node);
  return {
    destroy() {
      observed.delete(node);
      dirty.delete(node);
      ro?.unobserve(node);
      if (observed.size === 0 && flushTimer !== null) {
        clearTimeout(flushTimer);
        flushTimer = null;
      }
    },
  };
}
