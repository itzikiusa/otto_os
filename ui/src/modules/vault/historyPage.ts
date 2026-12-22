/** The daemon's edit-history page size (api.md § vault history). */
export const HISTORY_PAGE = 200;

/** A fresh first page joined to the older pages already loaded. When more than a
 *  page of edits arrived since, the pages no longer meet: only the fresh one is
 *  kept, and the rest is behind "Load older edits" again. */
export function joinHistory<T extends { id: string }>(fresh: T[], shown: T[], more: boolean): { rows: T[]; more: boolean } {
  if (fresh.length < HISTORY_PAGE) return { rows: fresh, more: false };
  const at = shown.findIndex((r) => r.id === fresh[fresh.length - 1].id);
  return at < 0 ? { rows: fresh, more: true } : { rows: [...fresh, ...shown.slice(at + 1)], more };
}
