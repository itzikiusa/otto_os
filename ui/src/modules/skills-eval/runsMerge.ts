// The runs list refreshes by itself: the newest page is read again and merged
// with the older pages already loaded. Pure: unit/skillsLive.test.ts.

interface Row { id: string; created_at?: string }

export interface MergedRuns<T> {
  runs: T[];
  /** Rows that were listed and no longer exist. */
  gone: string[];
  /** Rows from older pages were kept, so the "older" cursor stays as it is. */
  keptOlder: boolean;
}

/** `before` with its newest rows replaced by `page` (newest first). A row the
 *  page should hold and doesn't was deleted; one older than the page stays,
 *  unless `deleted` names it. */
export function mergeNewestRuns<T extends Row>(
  before: readonly T[],
  page: { items: readonly T[]; next_cursor?: string | null },
  deleted: ReadonlySet<string> = new Set(),
): MergedRuns<T> {
  const fresh = new Set(page.items.map((r) => r.id));
  const oldest = page.items.at(-1)?.created_at ?? '';
  const older: T[] = [];
  const gone: string[] = [];
  for (const row of before) {
    if (fresh.has(row.id)) continue;
    if (deleted.has(row.id) || !page.next_cursor || (row.created_at ?? '') > oldest) gone.push(row.id);
    else older.push(row);
  }
  return { runs: [...page.items, ...older], gone, keptOlder: older.length > 0 };
}
