// A tab opened before a deploy still names the old build's chunk hashes, and
// those 404 now — so the page it shows can't load. Reload once to pick up the
// new build; the guard stops a loop when the failure is something else (the
// error card with Retry / Reload Otto stays the fallback). Pure enough for
// `node --test`: storage, clock and reload are injectable.

const KEY = 'otto.staleChunkReloadAt';
/** No second automatic reload within this window. */
export const STALE_RELOAD_GUARD_MS = 60_000;

type Store = Pick<Storage, 'getItem' | 'setItem'>;

/** Reload unless one already ran within the guard, or the device is offline
 *  (a reload then shows no page at all). Returns whether it reloaded. */
export function reloadForStaleChunk(
  store: Store | null = globalThis.sessionStorage ?? null,
  now: number = Date.now(),
  reload: () => void = () => location.reload(),
  online: boolean = globalThis.navigator?.onLine !== false,
): boolean {
  if (!store || !online) return false;
  try {
    if (now - (Number(store.getItem(KEY)) || 0) < STALE_RELOAD_GUARD_MS) return false;
    store.setItem(KEY, String(now));
  } catch {
    return false; // no storage, no guard: never risk a reload loop
  }
  reload();
  return true;
}

/** A failed dynamic import / module preload — what a stale chunk looks like
 *  in Chromium ("Failed to fetch dynamically imported module"), WebKit
 *  ("Importing a module script failed"), Firefox ("error loading dynamically
 *  imported module") and Vite's preload helper ("Unable to preload CSS"). */
export function isStaleChunkError(e: unknown): boolean {
  const msg = e instanceof Error ? e.message : String(e ?? '');
  return /dynamically imported module|Importing a module script failed|Unable to preload CSS|module script.*MIME type/i.test(msg);
}

/** The one stale-chunk hook for lazy loads (audit VS-04): pages, panels and
 *  every `lazyComponent` overlay (⌘K palette, new-session sheet, context
 *  menus…) route a failed FOREGROUND load here. Reloads (guarded) only for a
 *  chunk-load failure, never for a module that threw while evaluating. */
export function recoverFromChunkError(e: unknown, reload: () => boolean = () => reloadForStaleChunk()): boolean {
  return isStaleChunkError(e) ? reload() : false;
}
