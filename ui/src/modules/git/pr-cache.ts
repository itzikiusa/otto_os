// Stale-while-revalidate cache for the PR list and PR detail views (G1).
// PrList refetched on every mount / state-chip switch and PrDetail on every
// open — each one a forge round-trip (rate-limited on GitHub). Now a view
// renders the last answer instantly and revalidates in the background only
// once it is older than FRESH_MS; the daemon's ETag cache makes that
// revalidation a cheap 304. Writes the user makes (approve/decline/merge/
// edit/comment) invalidate the affected keys so the next read is real.
import type { PrCommit, PrDetail, PrListResp } from '../../lib/api/types';

/** Served without any request while younger than this. */
export const PR_FRESH_MS = 45_000;
/** Older entries are still painted (marked stale) up to this age, then dropped. */
export const PR_MAX_AGE_MS = 10 * 60_000;

export interface CacheHit<T> {
  value: T;
  /** True when younger than `fresh` — the caller may skip revalidating. */
  fresh: boolean;
}

function approxBytes(v: unknown): number {
  if (v == null) return 64;
  try {
    return Math.max(128, JSON.stringify(v).length * 2);
  } catch {
    return 1024;
  }
}

export class SwrCache<T> {
  #map = new Map<string, { value: T; at: number; bytes: number }>();
  #totalBytes = 0;
  readonly max: number;
  readonly fresh: number;
  readonly maxAge: number;
  readonly now: () => number;
  readonly maxBytes: number;
  readonly sizeOf: (v: T) => number;
  constructor(
    max: number,
    fresh = PR_FRESH_MS,
    maxAge = PR_MAX_AGE_MS,
    now: () => number = () => Date.now(),
    maxBytes = Infinity,
    sizeOf: (v: T) => number = approxBytes,
  ) {
    this.max = max;
    this.fresh = fresh;
    this.maxAge = maxAge;
    this.now = now;
    this.maxBytes = maxBytes;
    this.sizeOf = sizeOf;
  }

  get(key: string): CacheHit<T> | undefined {
    const e = this.#map.get(key);
    if (!e) return undefined;
    const age = this.now() - e.at;
    if (age > this.maxAge) {
      this.#map.delete(key);
      this.#totalBytes -= e.bytes;
      return undefined;
    }
    // LRU touch.
    this.#map.delete(key);
    this.#map.set(key, e);
    return { value: e.value, fresh: age < this.fresh };
  }

  set(key: string, value: T): void {
    const old = this.#map.get(key);
    if (old) {
      this.#map.delete(key);
      this.#totalBytes -= old.bytes;
    }
    const bytes = Number.isFinite(this.maxBytes) ? this.sizeOf(value) : 0;
    this.#map.set(key, { value, at: this.now(), bytes });
    this.#totalBytes += bytes;
    while (this.#map.size > this.max || (this.#map.size > 1 && this.#totalBytes > this.maxBytes)) {
      const oldest = this.#map.entries().next().value;
      if (!oldest) break;
      this.#map.delete(oldest[0]);
      this.#totalBytes -= oldest[1].bytes;
    }
  }

  delete(key: string): void {
    const old = this.#map.get(key);
    if (old) {
      this.#map.delete(key);
      this.#totalBytes -= old.bytes;
    }
  }

  /** Drop every key starting with `prefix`. */
  invalidate(prefix: string): void {
    for (const [k, e] of [...this.#map.entries()]) {
      if (k.startsWith(prefix)) {
        this.#map.delete(k);
        this.#totalBytes -= e.bytes;
      }
    }
  }

  get size(): number {
    return this.#map.size;
  }

  get bytes(): number {
    return this.#totalBytes;
  }
}

export const prListCache = new SwrCache<PrListResp>(64, PR_FRESH_MS, PR_MAX_AGE_MS, () => Date.now(), 4 * 1024 * 1024);
export const prDetailCache = new SwrCache<PrDetail>(64, PR_FRESH_MS, PR_MAX_AGE_MS, () => Date.now(), 8 * 1024 * 1024);
export const prCommitsCache = new SwrCache<PrCommit[]>(64, PR_FRESH_MS, PR_MAX_AGE_MS, () => Date.now(), 2 * 1024 * 1024);

export const prListKey = (repoId: string, state: string, page: number): string => `${repoId}|${state}|${page}`;
export const prKey = (repoId: string, num: number): string => `${repoId}|${num}`;

/** After a write to PR `num`: its detail/commits and every list of the repo
 *  (state chips, CI, title) are stale. */
export function invalidatePr(repoId: string, num?: number): void {
  prListCache.invalidate(`${repoId}|`);
  if (num === undefined) {
    prDetailCache.invalidate(`${repoId}|`);
    prCommitsCache.invalidate(`${repoId}|`);
  } else {
    prDetailCache.delete(prKey(repoId, num));
    prCommitsCache.delete(prKey(repoId, num));
  }
}

/** The head a merge is pinned to (S15-305): the head the merge modal read
 *  itself when it opened (or on Retry / after a 409), else the parent view's
 *  copy — which may be a minutes-old cache hit, so it is only the fallback. */
export function pinnedHead(live: string | null, parent: string | null): string | null {
  return live || parent || null;
}
