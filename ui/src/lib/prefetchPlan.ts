// Which pages the main window warms after its first paint (review 06 F5).
// Pure, so it is unit-tested without a DOM (unit/prefetchPlan.test.ts).
//
// Warming used to import AND evaluate all ~31 pages (7.65 MB) on every boot —
// pages RBAC hides, modules the user hid, and on a phone over the network.
// Now: only the modules the user can see, Favorites first, capped; nothing
// at all on a phone, with Save-Data on, or when the daemon isn't local
// (every byte crosses a real network there). Hover/focus prefetch still
// covers anything else the moment the pointer heads for it.

/** Default cap for `prefetchQueue` when no explicit `cap` is passed. */
export const PREFETCH_CAP = 6;
/** Boot-time idle prefetch cap used by the main shell — warms the user's top
 *  favorites and visible modules one per idle slot after first paint. */
export const BOOT_PREFETCH_CAP = 6;
export const BOOT_PREFETCH_BYTES = 256 * 1024;
export interface ChunkCosts { bytes: number[]; chunks: Record<string, number[]> }

/** Page keys to warm, in order: the user's Favorites, then the rest of the
 *  visible sidebar order, then Settings — each mapped to its page key through
 *  `pageKeyOf` (Connections → the Database page), deduped, minus `skip` (the
 *  page already on screen, routes with no page) and capped. */
export function prefetchQueue(
  visibleIds: readonly string[],
  favorites: readonly string[],
  pageKeyOf: (id: string) => string | null,
  opts: { cap?: number; skip?: readonly string[]; recent?: readonly string[]; costs?: ChunkCosts; budget?: number } = {},
): string[] {
  const cap = opts.cap ?? PREFETCH_CAP;
  const skip = new Set(['plugin', 'snip', ...(opts.skip ?? [])]);
  const visible = new Set(visibleIds);
  const preferred = [...favorites, ...(opts.recent ?? [])];
  const ordered = [...preferred.filter((id) => visible.has(id)), ...visibleIds, 'settings'];
  const costs = opts.costs;
  const loaded = new Set((opts.skip ?? []).flatMap(key => costs?.chunks[key] ?? []));
  let budget = opts.budget ?? BOOT_PREFETCH_BYTES;
  const out: string[] = [];
  for (const id of ordered) {
    if (out.length >= cap) break;
    const key = pageKeyOf(id);
    if (!key || skip.has(key) || out.includes(key)) continue;
    if (costs) {
      const files = costs.chunks[key];
      if (!files) continue;
      const bytes = files.reduce((sum, id) => sum + (loaded.has(id) ? 0 : costs.bytes[id]), 0);
      if (!Number.isFinite(bytes) || bytes > budget) continue;
      budget -= bytes;
      for (const id of files) loaded.add(id);
    }
    out.push(key);
  }
  return out;
}

/** Hosts whose daemon is on this machine (prefetch costs no network there). */
export function isLoopbackHost(host: string): boolean {
  const h = host.replace(/^\[|\]$/g, '').toLowerCase();
  return h === 'localhost' || h === '::1' || /^127(?:\.\d{1,3}){3}$/.test(h) || h.endsWith('.localhost');
}

/** Whether idle prefetch should run at all. */
export function shouldPrefetch(env: {
  isPhone: boolean;
  saveData?: boolean;
  /** The daemon's base URL (`baseUrl()`), '' = same origin. */
  base: string;
  /** `location.href`, to resolve a same-origin / relative base. */
  href: string;
}): boolean {
  if (env.isPhone || env.saveData) return false;
  try {
    return isLoopbackHost(new URL(env.base || env.href, env.href).hostname);
  } catch {
    return false;
  }
}

export async function idleQueue(visible: string[], favorites: string[], pageKeyOf: (id: string) => string | null,
  current: string, recent: string[], signal: AbortSignal): Promise<string[]> {
  // Generated from this release's actual static-import closure. Missing or
  // invalid measurements disable speculative downloads, never navigation.
  const response = await fetch('/idle-costs.json', { signal });
  if (!response.ok) return [];
  const costs = await response.json() as ChunkCosts;
  return prefetchQueue(visible, favorites, pageKeyOf, { recent, costs, skip: [current], cap: BOOT_PREFETCH_CAP });
}
