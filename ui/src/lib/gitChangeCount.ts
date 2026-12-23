import type { RepoStatusResp } from './api/types';

/** The status row cap only applies to untracked entries. Keep the actual
 * change count visible even when only a subset is available for staging. */
export function changeCount(status: Pick<RepoStatusResp, 'changes' | 'untracked_truncated' | 'untracked_total'>): number {
  const { changes, untracked_truncated, untracked_total } = status;
  if (!untracked_truncated || untracked_total == null) return changes.length;
  const shown = changes.filter(c => c.kind === 'untracked').length;
  return changes.length + Math.max(0, untracked_total - shown);
}
