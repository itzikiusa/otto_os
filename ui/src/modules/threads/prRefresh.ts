// Pull requests live on GitHub, Bitbucket or GitLab, which tell Otto nothing:
// the view on screen asks again now and then. Quietly — what is shown stays
// until the answer is here, and stays when there is none.

/** The forges limit how often they may be asked. */
export const FORGE_POLL_MS = 120_000;

/** After "Load more" a few times, a refresh asks for this many pages only. */
export const MAX_REREAD_PAGES = 4;

interface Page<T> {
  items: T[];
  has_more: boolean;
}
type Shown<T> = Page<T> & { page: number };

/** The pages `shown` again, as one list; null when `signal` ended it. A pull
 *  request that moved to the next page while they were read is listed once.
 *  What lies below the last page read stays as it was. */
export async function rereadPages<T extends { number: number }>(
  read: (page: number) => Promise<Page<T>>,
  shown: Shown<T>,
  signal: AbortSignal,
): Promise<Shown<T> | null> {
  const byNumber = new Map<number, T>();
  const last = Math.min(shown.page, MAX_REREAD_PAGES);
  let page = 0;
  let has_more = true;
  while (has_more && page < last) {
    const r = await read(++page);
    if (signal.aborted) return null;
    for (const item of r.items) if (!byNumber.has(item.number)) byNumber.set(item.number, item);
    has_more = r.has_more;
  }
  const items = [...byNumber.values()];
  const met = shown.items.findLastIndex((p) => byNumber.has(p.number));
  if (!has_more || shown.page <= last || met < 0) return { items, page, has_more };
  return { items: [...items, ...shown.items.slice(met + 1)], page: shown.page, has_more: shown.has_more };
}
