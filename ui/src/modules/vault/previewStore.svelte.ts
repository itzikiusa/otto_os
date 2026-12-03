// Hover / focus page previews for vault links — one popover per note view,
// shared by the structured panel's link chips and the reading view's inline
// wikilinks. Previews are cached per (ws, vault, path); a busy daemon (409)
// or a missing note shows "Preview unavailable" instead of an error toast.

import { vaultNote } from '../../lib/api/vault';
import type { VaultNote } from '../../lib/api/types';
import { previewText } from './structuredNote';
import { vault } from './vault.svelte';

export interface PreviewSummary {
  title: string;
  type: string | null;
  text: string;
  bytes: number;
}

const cache = new Map<string, { promise: Promise<PreviewSummary>; bytes: number; notePrefix: string }>();
const CACHE_MAX = 100;
const CACHE_BYTE_CAP = 512 * 1024;
let totalBytes = 0;
const DELAY_MS = 300;
const HIDE_DELAY_MS = 160;
/** The popover's id: the hovered / focused anchor points `aria-describedby`
 *  at it while it shows, so a screen reader reads the preview with the link
 *  (accessibility-responsive-6-07). */
export const LINK_PREVIEW_ID = 'vault-link-preview';

export interface PreviewState {
  path: string;
  /** Anchor rect (viewport coordinates) the popover hangs under. */
  x: number;
  y: number;
  top: number;
  title: string;
  type: string | null;
  text: string;
  state: 'loading' | 'ok' | 'error';
}

function evictOverflow(): void {
  while (cache.size > CACHE_MAX || (totalBytes > CACHE_BYTE_CAP && cache.size > 1)) {
    const first = cache.entries().next().value;
    if (!first) break;
    cache.delete(first[0]);
    totalBytes = Math.max(0, totalBytes - first[1].bytes);
  }
}

function load(path: string): Promise<PreviewSummary> {
  const v = vault.current!;
  const notePrefix = `${vault.wsId}:${v.id}:${path}:`;
  const key = `${notePrefix}${vault.status?.generation ?? vault.status?.last_scan_at ?? ''}`;
  const hit = cache.get(key);
  if (hit) {
    cache.delete(key);
    cache.set(key, hit);
    return hit.promise;
  }
  // Drop any older generation entry for the same note so stale versions don't linger.
  for (const [k, existing] of cache) {
    if (existing.notePrefix === notePrefix) {
      cache.delete(k);
      totalBytes = Math.max(0, totalBytes - existing.bytes);
    }
  }
  const entry: { promise: Promise<PreviewSummary>; bytes: number; notePrefix: string } = {
    bytes: 0,
    notePrefix,
    promise: vaultNote(vault.wsId, v.id, path).then((n: VaultNote) => {
      const title = n.meta.title;
      const type = n.meta.okf_type;
      const text = n.meta.description || previewText(n.raw);
      const bytes = (title.length + (type?.length ?? 0) + text.length) * 2 + 128;
      if (cache.get(key) === entry) {
        totalBytes += bytes - entry.bytes;
        entry.bytes = bytes;
        evictOverflow();
      }
      return { title, type, text, bytes };
    }),
  };
  entry.promise.catch(() => {
    if (cache.get(key) === entry) {
      cache.delete(key);
      totalBytes = Math.max(0, totalBytes - entry.bytes);
    }
  });
  cache.set(key, entry);
  evictOverflow();
  return entry.promise;
}

class LinkPreview {
  current = $state<PreviewState | null>(null);
  #timer: ReturnType<typeof setTimeout> | undefined;
  #hideTimer: ReturnType<typeof setTimeout> | undefined;
  #generation = 0;
  #anchor: Element | null = null;

  /** Point (or stop pointing) the anchor's `aria-describedby` at the popover. */
  #describe(anchor: Element | null): void {
    if (this.#anchor && this.#anchor !== anchor) this.#anchor.removeAttribute?.('aria-describedby');
    this.#anchor = anchor;
    anchor?.setAttribute?.('aria-describedby', LINK_PREVIEW_ID);
  }

  cancelHide(): void {
    clearTimeout(this.#hideTimer);
    this.#hideTimer = undefined;
  }

  scheduleHide(): void {
    clearTimeout(this.#hideTimer);
    this.#hideTimer = setTimeout(() => {
      this.#hideTimer = undefined;
      this.hide();
    }, HIDE_DELAY_MS);
  }

  show(anchor: Element, path: string | null | undefined): void {
    clearTimeout(this.#timer);
    this.cancelHide();
    const request = ++this.#generation;
    this.current = null;
    this.#describe(null);
    if (!path || !/\.md$/i.test(path) || !vault.current || path === vault.notePath) return;
    const workspace = vault.wsId, id = vault.current.id;
    const current = () => request === this.#generation && vault.wsId === workspace && vault.current?.id === id;
    const r = anchor.getBoundingClientRect();
    this.#timer = setTimeout(() => {
      if (!current()) return;
      this.current = {
        path, x: r.left, y: r.bottom + 6, top: r.top,
        title: path.split('/').pop()!.replace(/\.md$/i, ''), type: null, text: '', state: 'loading',
      };
      this.#describe(anchor);
      load(path).then(
        (s) => {
          if (!current() || this.current?.path !== path) return;
          this.current = { ...this.current, title: s.title, type: s.type, text: s.text, state: 'ok' };
        },
        () => {
          if (current() && this.current?.path === path) this.current = { ...this.current, state: 'error' };
        },
      );
    }, DELAY_MS);
  }

  /** Close the preview. Never moves focus: Escape dismisses the popover and
   *  leaves the reader on the link they were on. */
  hide(): void {
    this.#generation++;
    clearTimeout(this.#timer);
    this.cancelHide();
    this.current = null;
    this.#describe(null);
  }
}

export const linkPreview = new LinkPreview();
