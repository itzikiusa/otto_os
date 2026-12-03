// What opening a repository reads, in ONE request (`GET /repos/{id}/overview`:
// status + refs + stashes / worktrees / submodules) — shared by everyone
// opening the repo (the git store's arrival and primary status, RepoView's
// first status, the graph's first refs and side lists) for a few seconds.
import { api } from './client';
import type { RepoOverview } from './types';

/** Callers within this window share one read. */
const SHARE_MS = 3000;
const READS_MAX = 24;
const reads = new Map<string, { p: Promise<RepoOverview>; at: number }>();

function pruneReads(now: number): void {
  for (const [k, v] of reads) {
    if (now - v.at >= SHARE_MS) reads.delete(k);
  }
  while (reads.size > READS_MAX) {
    const oldest = reads.keys().next().value;
    if (oldest === undefined) break;
    reads.delete(oldest);
  }
}

export function readOverview(repoId: string): Promise<RepoOverview> {
  return recentOverview(repoId) ?? fresh(repoId);
}

/** The read still in its share window, else null (never starts one). */
export function recentOverview(repoId: string): Promise<RepoOverview> | null {
  const hit = reads.get(repoId);
  if (!hit) return null;
  if (Date.now() - hit.at < SHARE_MS) return hit.p;
  reads.delete(repoId);
  return null;
}

function fresh(repoId: string): Promise<RepoOverview> {
  const now = Date.now();
  pruneReads(now);
  const p = api.get<RepoOverview>(`/repos/${encodeURIComponent(repoId)}/overview`);
  p.catch(() => {
    if (reads.get(repoId)?.p === p) reads.delete(repoId);
  });
  reads.set(repoId, { p, at: now });
  return p;
}
