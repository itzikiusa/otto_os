import { getCollator } from '../../lib/intlCache.ts';
// "All connections" query history. The daemon serves history per connection
// (`GET …/db/history`); this view asks each database connection for its recent
// rows and merges them newest first, so a query run yesterday on another
// connection is one filter away instead of a connection switch per guess.
// Pure, so node tests import it directly.
import type { DbHistoryEntry } from '../../lib/api/types';

/** How many connections the merged view reads (most recently opened first). */
export const ALL_HISTORY_CONNECTIONS = 20;
/** Rows per connection in the merged view. */
export const ALL_HISTORY_PER_CONN = 50;

export interface ConnLike {
  id: string;
  name: string;
  last_opened_at?: string | null;
}

/** A merged row: the entry plus the connection it ran on. */
export interface AllHistoryRow extends DbHistoryEntry {
  connName: string;
}

export interface AllHistoryCursor {
  before_created_at: string;
  before_id: string;
}

export interface AllHistoryPageResp {
  items: AllHistoryRow[];
  connections: { id: string; name: string }[];
  next_cursor: AllHistoryCursor | null;
  skipped: number;
}

export function buildAllHistoryPath(opts: {
  connectionIds: readonly string[];
  connId?: string;
  search?: string;
  cursor?: AllHistoryCursor | null;
  limit?: number;
}): string {
  const params = new URLSearchParams();
  if (opts.connId) params.set('connection_id', opts.connId);
  else if (opts.connectionIds.length > 0) params.set('connection_ids', opts.connectionIds.join(','));
  const q = opts.search?.trim();
  if (q) params.set('search', q);
  if (opts.cursor) {
    params.set('before_created_at', opts.cursor.before_created_at);
    params.set('before_id', opts.cursor.before_id);
  }
  params.set('limit', String(opts.limit ?? ALL_HISTORY_PER_CONN));
  return `/db/history?${params.toString()}`;
}

/** The newest page over the rows on screen. Rows read further back stay while
 *  the two overlap; more than a page of new rows leaves a hole between them,
 *  so then (and when the page is the whole history) the page stands alone. */
export function mergeNewestPage(
  rows: readonly AllHistoryRow[],
  page: Pick<AllHistoryPageResp, 'items' | 'next_cursor'>,
): { rows: AllHistoryRow[]; keptOlder: boolean } {
  const key = (r: AllHistoryRow): string => `${r.connection_id}\0${r.id}`;
  const fresh = new Set(page.items.map(key));
  const last = rows.findLastIndex((r) => fresh.has(key(r)));
  const older = last >= 0 && page.next_cursor ? rows.slice(last + 1) : [];
  return { rows: [...page.items, ...older], keptOlder: older.length > 0 };
}

const HIST_COLLATOR = getCollator();
const histHaystackCache = new WeakMap<DbHistoryEntry, string>();
function histHaystack(h: DbHistoryEntry): string {
  let hay = histHaystackCache.get(h);
  if (hay === undefined) {
    hay = `${h.statement}\0${h.error ?? ''}`.toLowerCase();
    histHaystackCache.set(h, hay);
  }
  return hay;
}

/** The connections to read: most recently opened first (never-opened last,
 *  by name), capped. */
export function historyConnections<C extends ConnLike>(conns: readonly C[], max = ALL_HISTORY_CONNECTIONS): C[] {
  return [...conns]
    .sort((a, b) => HIST_COLLATOR.compare(b.last_opened_at ?? '', a.last_opened_at ?? '') || HIST_COLLATOR.compare(a.name, b.name))
    .slice(0, max);
}

/** Every connection's rows as one list, newest first, narrowed to `connId`
 *  ('' = all) and to rows whose statement or error contains `search`. */
export function mergeHistory(
  lists: readonly { conn: ConnLike; rows: readonly DbHistoryEntry[] }[],
  connId: string,
  search: string,
): AllHistoryRow[] {
  const needle = search.trim().toLowerCase();
  const out: AllHistoryRow[] = [];
  for (const { conn, rows } of lists) {
    if (connId && conn.id !== connId) continue;
    for (const h of rows) {
      if (needle && !histHaystack(h).includes(needle)) continue;
      out.push({ ...h, connection_id: h.connection_id || conn.id, connName: conn.name });
    }
  }
  return out.sort((a, b) => HIST_COLLATOR.compare(b.created_at, a.created_at));
}
