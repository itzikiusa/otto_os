// Authed object-URL cache for product attachments (`/product/attachments/{id}`),
// shared by the Overview body preview (pasted `attachment:<id>` screenshots)
// and AttachmentsPanel's thumbnails — one in-flight map, one generation guard
// and one revoke path instead of a hand-rolled copy in each component.
//
//   const atts = new AttachmentUrls();
//   const url = await atts.load(id);   // cached, de-duplicated; null on failure
//   atts.reset();                      // story switch: revoke + drop everything
//   atts.dispose();                    // unmount
import { authedBlobUrl } from '../../lib/api/client';
import { loadErrorText } from '../../lib/loadError';

const THUMB_MAX_DIM = 480;
const THUMB_DOWNSCALE_THRESHOLD_BYTES = 180 * 1024;

async function maybeDownscaleBlobUrl(fullUrl: string, maxDim = THUMB_MAX_DIM): Promise<{ url: string; downscaled: boolean }> {
  if (
    typeof fetch !== 'function' ||
    typeof createImageBitmap !== 'function' ||
    typeof document === 'undefined'
  ) {
    return { url: fullUrl, downscaled: false };
  }
  try {
    const resp = await fetch(fullUrl);
    const blob = await resp.blob();
    if (blob.size <= THUMB_DOWNSCALE_THRESHOLD_BYTES || blob.type === 'image/svg+xml' || blob.type === 'image/gif') {
      return { url: fullUrl, downscaled: false };
    }
    const bmp = await createImageBitmap(blob);
    try {
      const w = bmp.width;
      const h = bmp.height;
      if (w <= maxDim && h <= maxDim) {
        return { url: fullUrl, downscaled: false };
      }
      const scale = maxDim / Math.max(w, h);
      const tw = Math.max(1, Math.round(w * scale));
      const th = Math.max(1, Math.round(h * scale));
      const canvas = document.createElement('canvas');
      canvas.width = tw;
      canvas.height = th;
      const ctx = canvas.getContext('2d');
      if (!ctx) return { url: fullUrl, downscaled: false };
      ctx.drawImage(bmp, 0, 0, tw, th);
      const thumbBlob = await new Promise<Blob | null>((res) => canvas.toBlob(res, 'image/webp', 0.84));
      if (!thumbBlob || thumbBlob.size >= blob.size) {
        return { url: fullUrl, downscaled: false };
      }
      URL.revokeObjectURL(fullUrl);
      return { url: URL.createObjectURL(thumbBlob), downscaled: true };
    } finally {
      bmp.close();
    }
  } catch {
    return { url: fullUrl, downscaled: false };
  }
}

export class AttachmentUrls {
  /** id → object URL, for templates. */
  urls = $state<Record<string, string>>({});
  /** id → compact thumbnail object URL (or full URL if small), for attachment cards. */
  thumbs = $state<Record<string, string>>({});
  /** id → a fetch is in flight. */
  loading = $state<Record<string, boolean>>({});
  /** id → why the last fetch failed. */
  errors = $state<Record<string, string>>({});
  #created: string[] = [];
  #inflight = new Map<string, Promise<string | null>>();
  #thumbInflight = new Map<string, Promise<string | null>>();
  /** Bumped by reset(): a fetch that settles after it frees its blob. */
  #gen = 0;

  /** The object URL for `id`, fetched once (concurrent callers share the
   *  request). `null` when the fetch failed or a reset() superseded it. */
  load(id: string): Promise<string | null> {
    const have = this.urls[id];
    if (have) return Promise.resolve(have);
    const pending = this.#inflight.get(id);
    if (pending) return pending;
    const gen = this.#gen;
    this.loading = { ...this.loading, [id]: true };
    const { [id]: _cleared, ...restErr } = this.errors;
    this.errors = restErr;
    const run = (async (): Promise<string | null> => {
      try {
        const url = await authedBlobUrl(`/product/attachments/${encodeURIComponent(id)}`);
        if (gen !== this.#gen) {
          URL.revokeObjectURL(url); // stale — never cached, so free it now
          return null;
        }
        this.#created.push(url);
        this.urls = { ...this.urls, [id]: url };
        return url;
      } catch (e) {
        if (gen === this.#gen) this.errors = { ...this.errors, [id]: loadErrorText(e) };
        return null;
      } finally {
        if (gen === this.#gen) {
          this.#inflight.delete(id);
          this.loading = { ...this.loading, [id]: false };
        }
      }
    })();
    this.#inflight.set(id, run);
    return run;
  }

  /** Load a viewport thumbnail for `id`, downscaling large images and releasing
   *  the full-resolution intermediate blob unless `urls[id]` already holds it. */
  loadThumb(id: string): Promise<string | null> {
    const existing = this.thumbs[id] ?? this.urls[id];
    if (existing) {
      if (!this.thumbs[id]) this.thumbs = { ...this.thumbs, [id]: existing };
      return Promise.resolve(existing);
    }
    const pending = this.#thumbInflight.get(id);
    if (pending) return pending;
    const gen = this.#gen;
    this.loading = { ...this.loading, [id]: true };
    const { [id]: _cleared, ...restErr } = this.errors;
    this.errors = restErr;
    const run = (async (): Promise<string | null> => {
      try {
        const rawUrl = await authedBlobUrl(`/product/attachments/${encodeURIComponent(id)}`);
        if (gen !== this.#gen) {
          URL.revokeObjectURL(rawUrl);
          return null;
        }
        const { url, downscaled } = await maybeDownscaleBlobUrl(rawUrl);
        if (gen !== this.#gen) {
          URL.revokeObjectURL(url);
          return null;
        }
        this.#created.push(url);
        this.thumbs = { ...this.thumbs, [id]: url };
        if (!downscaled && !this.urls[id]) {
          this.urls = { ...this.urls, [id]: url };
        }
        return url;
      } catch (e) {
        if (gen === this.#gen) this.errors = { ...this.errors, [id]: loadErrorText(e) };
        return null;
      } finally {
        if (gen === this.#gen) {
          this.#thumbInflight.delete(id);
          this.loading = { ...this.loading, [id]: false };
        }
      }
    })();
    this.#thumbInflight.set(id, run);
    return run;
  }

  /** Drop (and revoke) one cached URL — the attachment was deleted. */
  forget(id: string): void {
    const url = this.urls[id];
    const thumb = this.thumbs[id];
    if (url) {
      URL.revokeObjectURL(url);
      this.#created = this.#created.filter((u) => u !== url);
    }
    if (thumb && thumb !== url) {
      URL.revokeObjectURL(thumb);
      this.#created = this.#created.filter((u) => u !== thumb);
    }
    const { [id]: _removed, ...rest } = this.urls;
    this.urls = rest;
    const { [id]: _removedThumb, ...restThumbs } = this.thumbs;
    this.thumbs = restThumbs;
  }

  /** Revoke every URL and forget all state; in-flight fetches are dropped. */
  reset(): void {
    ++this.#gen;
    const stale = this.#created.splice(0);
    for (const url of stale) URL.revokeObjectURL(url);
    this.#inflight.clear();
    this.#thumbInflight.clear();
    this.urls = {};
    this.thumbs = {};
    this.loading = {};
    this.errors = {};
  }

  /** Unmount: the same as reset(). */
  dispose(): void {
    this.reset();
  }
}

const storyCaches = new Map<string, { cache: AttachmentUrls; refs: number }>();

/** Svelte action that invokes `onVisible` once when an element enters near the viewport. */
export function observeNearViewport(el: HTMLElement, onVisible: () => void) {
  if (typeof IntersectionObserver === 'undefined') {
    onVisible();
    return {};
  }
  const io = new IntersectionObserver(
    (entries) => {
      if (entries.some((e) => e.isIntersecting)) {
        io.disconnect();
        onVisible();
      }
    },
    { rootMargin: '200px' },
  );
  io.observe(el);
  return {
    destroy() {
      io.disconnect();
    },
  };
}

/** Acquire a story-scoped, reference-counted AttachmentUrls cache shared across
 *  OverviewTab and AttachmentsPanel so pasted images are fetched and retained once. */
export function acquireStoryAttachments(storyId: string | null | undefined): {
  cache: AttachmentUrls;
  release: () => void;
} {
  if (!storyId) {
    const ephemeral = new AttachmentUrls();
    return { cache: ephemeral, release: () => ephemeral.dispose() };
  }
  let slot = storyCaches.get(storyId);
  if (!slot) {
    slot = { cache: new AttachmentUrls(), refs: 0 };
    storyCaches.set(storyId, slot);
  }
  slot.refs += 1;
  let released = false;
  return {
    cache: slot.cache,
    release() {
      if (released) return;
      released = true;
      const cur = storyCaches.get(storyId);
      if (!cur) return;
      cur.refs = Math.max(0, cur.refs - 1);
      if (cur.refs === 0) {
        storyCaches.delete(storyId);
        cur.cache.dispose();
      }
    },
  };
}
