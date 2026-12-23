// Backlinks arrive a page at a time (`GET …/backlinks?offset=&with_total=true`):
// a hub note in a 10k-note vault has thousands, and the panel grows on demand.
import type { VaultBacklink, VaultBacklinkPage, VaultOutgoingLink } from '../../lib/api/types';
import { compareStrings } from '../../lib/intlCache.ts';

/** A reply from a daemon that predates paging is the bare row array: every
 *  backlink at once, whatever offset was asked for. */
export function toBacklinkPage(reply: VaultBacklinkPage | VaultBacklink[], offset: number): VaultBacklinkPage {
  if (Array.isArray(reply)) return { backlinks: reply, total: reply.length, offset, limit: reply.length };
  return reply;
}

const key = (row: VaultBacklink): string => `${row.path}\n${row.kind}`;

/** The shown rows plus the next page. A row already shown is not repeated:
 *  an edit elsewhere can shift the server's ordering between two pages. */
export function appendBacklinks(shown: VaultBacklink[], next: VaultBacklink[]): VaultBacklink[] {
  const seen = new Set(shown.map(key));
  return [...shown, ...next.filter((row) => !seen.has(key(row)))];
}

/** The notes this one links to as well come first, in the order it names them;
 *  then the rest by path, where 2 comes before 10. */
export function orderBacklinks(rows: readonly VaultBacklink[], outgoing: readonly Pick<VaultOutgoingLink, 'dst_path'>[]): VaultBacklink[] {
  const named = new Map<string, number>();
  for (const { dst_path } of outgoing) if (dst_path && !named.has(dst_path)) named.set(dst_path, named.size);
  const rank = (row: VaultBacklink): number => named.get(row.path) ?? named.size;
  return [...rows].sort((a, b) => rank(a) - rank(b) || compareStrings(a.path, b.path, { numeric: true }));
}

/** Loaded backlinks whose title, path or sentence contains `filter`. */
export function matchBacklinks(rows: VaultBacklink[], filter: string): VaultBacklink[] {
  const q = filter.trim().toLowerCase();
  if (!q) return rows;
  return rows.filter((b) => b.title.toLowerCase().includes(q) || b.path.toLowerCase().includes(q) || (b.context ?? '').toLowerCase().includes(q));
}

/** How many backlinks are not loaded yet (the "Show more" count). */
export function backlinksRemaining(shown: number, total: number): number {
  return Math.max(0, total - shown);
}
