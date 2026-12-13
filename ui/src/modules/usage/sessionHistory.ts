import type { UsageHistoryRow, UsageReport } from '../../lib/api/usage.svelte';

export const HISTORY_PAGE = 1000;

export interface SessionHistory {
  path: string;
  rows: UsageHistoryRow[];
  unmetered: number;
  offset: number;
  stalled: boolean;
}

// Both lists advance by the same offset, independently. A page can be entirely
// measured or entirely unmetered. A session can gain counters between reads.
export async function readSessionHistory(
  path: string,
  measured: number,
  unmetered: number,
  previous: SessionHistory | null,
  append: boolean,
  get: (url: string) => Promise<UsageReport>,
): Promise<SessionHistory> {
  const rows = new Map<string, UsageHistoryRow>();
  const last = previous?.offset ?? 0;
  if (append) for (const row of previous?.rows ?? []) rows.set(row.session_id, row);
  // A refresh rebuilds exactly the pages the user opened, not the whole
  // database. Commit them together so a failed page leaves the old list intact.
  const end = append ? last + HISTORY_PAGE : last;
  let offset = append ? end : 0;
  let stalled = false;
  for (; offset <= end; offset += HISTORY_PAGE) {
    const report = await get(offset ? path + '&sessions_offset=' + offset : path);
    const before = rows.size;
    unmetered = report.unmetered_session_count ?? unmetered;
    for (const s of report.sessions) rows.set(s.session_id, s);
    for (const s of report.unmetered_sessions ?? []) {
      if (!rows.has(s.session_id)) rows.set(s.session_id, { ...s, unmetered: true });
    }
    if (rows.size >= measured + unmetered) break;
    // A previous daemon may silently ignore sessions_offset. Never offer
    // repeated identical pages as a way to search the rest of the window.
    if (rows.size === before) {
      stalled = true;
      break;
    }
    if (offset === end) break;
  }
  return { path, rows: [...rows.values()], unmetered, offset, stalled };
}
