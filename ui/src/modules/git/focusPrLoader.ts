// Focus PR loader: prefers the single-call backend workspace aggregator
// (`GET /git/focus/prs`) and falls back gracefully to incremental per-repo
// fetching on older daemons (never blocking Skeleton for 25–50 s).
// Pure (no runtime store imports) so Node unit tests import it directly.
import type { PrListResp, Repo } from '../../lib/api/types';
import type { FocusPrRow } from './focusPrHelpers';

export interface FocusPrsResp {
  rows: FocusPrRow[];
  errors: number;
  checked_repos: number;
  stale: boolean;
}

function sortRows(rows: FocusPrRow[]): FocusPrRow[] {
  return [...rows].sort((a, b) => {
    const av = a.pr.updated_at ?? '', bv = b.pr.updated_at ?? '';
    return bv > av ? 1 : bv < av ? -1 : 0;
  });
}

async function runPool<T>(items: readonly T[], limit: number, worker: (item: T) => Promise<void>): Promise<void> {
  let idx = 0;
  const n = Math.min(Math.max(1, limit), items.length);
  await Promise.all(
    Array.from({ length: n }, async () => {
      while (idx < items.length) {
        const cur = items[idx++];
        await worker(cur);
      }
    }),
  );
}

export async function fetchFocusPrs(opts: {
  candidates: Repo[];
  force: boolean;
  signal: AbortSignal;
  isStale: () => boolean;
  bgGet: <T>(path: string, signal?: AbortSignal) => Promise<T>;
  onIncremental: (rows: FocusPrRow[], errors: number) => void;
}): Promise<{ rows: FocusPrRow[]; errors: number; stale?: boolean } | null> {
  const { candidates, force, signal, isStale, bgGet, onIncremental } = opts;
  if (candidates.length === 0) return { rows: [], errors: 0 };

  try {
    const resp = await bgGet<FocusPrsResp>(`/git/focus/prs${force ? '?fresh=true' : ''}`, signal);
    if (isStale()) return null;
    if (resp && Array.isArray(resp.rows)) {
      return { rows: sortRows(resp.rows), errors: resp.errors ?? 0, stale: resp.stale };
    }
  } catch (e) {
    if (isStale()) return null;
    // Older daemon without /git/focus/prs: fall back to incremental per-repo loop.
    const status = (e as { status?: number } | null)?.status;
    if (status !== 404) throw e;
  }

  const rows: FocusPrRow[] = [];
  let errors = 0;
  let flushed = 0;
  await runPool(candidates, 4, async (repo) => {
    if (isStale()) return;
    try {
      const page = await bgGet<PrListResp>(`/repos/${repo.id}/prs?state=open`, signal);
      if (isStale()) return;
      if (page.items.length > 0) {
        for (const pr of page.items) rows.push({ repo, pr });
        flushed++;
        onIncremental(sortRows(rows), errors);
      }
    } catch {
      if (isStale()) return;
      errors++;
      if (flushed === 0) onIncremental(sortRows(rows), errors);
    }
  });
  if (isStale()) return null;
  return { rows: sortRows(rows), errors };
}
