// Pull requests live on GitHub, Bitbucket or GitLab, which tell Otto nothing:
// the view on screen asks again now and then. Quietly — what is shown stays
// until the answer is here, and stays when there is none.

/** The forges limit how often they may be asked. */
export const FORGE_POLL_MS = 120_000;

interface Page<T> {
  items: T[];
  has_more: boolean;
}

/** The first `pages` pages again, as one list. A pull request that moved to the
 *  next page while they were read is listed once. */
export async function rereadPages<T extends { number: number }>(
  read: (page: number) => Promise<Page<T>>,
  pages: number,
): Promise<Page<T> & { page: number }> {
  const byNumber = new Map<number, T>();
  let page = 0;
  let has_more = true;
  while (has_more && page < pages) {
    const r = await read(++page);
    for (const item of r.items) if (!byNumber.has(item.number)) byNumber.set(item.number, item);
    has_more = r.has_more;
  }
  return { items: [...byNumber.values()], page, has_more };
}
