// "Changed since you last looked" for worktree rows (G-291, after rgitui's
// worktree_seen.rs): each worktree is remembered on this device as HEAD plus
// its change counts. First sight marks nothing, the checkout you are in is
// never marked, and a row whose status is unknown changes nothing.
import { safeJsonParseObject } from '../../lib/safeJson.ts';
import type { WorktreeInfo } from '../../lib/api/types';
import { lsGet, lsSet } from '../../lib/storage.ts';

export type SeenMap = Record<string, string>;

function fingerprint(w: WorktreeInfo): string | null {
  return w.prunable || !w.dirty_known ? null : `${w.head}|${w.changes}|${w.untracked}`;
}

/** The remembered map with first sights and the current checkout recorded,
 *  and the paths that moved since they were last opened. */
export function reduceSeen(seen: SeenMap, rows: WorktreeInfo[], currentPath: string): { seen: SeenMap; unseen: Set<string> } {
  const next = { ...seen };
  const unseen = new Set<string>();
  for (const w of rows) {
    const fp = fingerprint(w);
    if (fp === null) continue;
    if (!(w.path in seen) || w.path === currentPath) next[w.path] = fp;
    else if (seen[w.path] !== fp) unseen.add(w.path);
  }
  return { seen: next, unseen };
}

/** Opening a worktree is looking at it. */
export function markSeen(seen: SeenMap, w: WorktreeInfo): SeenMap {
  const fp = fingerprint(w);
  return fp === null ? seen : { ...seen, [w.path]: fp };
}

const key = (repoId: string) => `otto_wt_seen_${repoId}`;
export const loadSeen = (repoId: string): SeenMap => {
  return safeJsonParseObject<SeenMap>(lsGet(key(repoId)), {});
};
export const saveSeen = (repoId: string, seen: SeenMap): void => lsSet(key(repoId), JSON.stringify(seen));
