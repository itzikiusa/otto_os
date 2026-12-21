// History scope (G-160): every ref (`log --all`, the default, so nothing
// changes for anyone who never picks) or only what the checked-out branch
// reaches. Remembered per repo.

import type { CommitInfo } from '../../../lib/api/types';
import {
  analyzeVisibleMergeAncestry,
  type BranchFilterAncestryNote,
  type BranchFilterMode,
} from '../gitWorktreeGraphWipInsights';

export type HistoryScope = 'all' | 'head';

const key = (repoId: string): string => `otto_git_history_scope:${repoId}`;

export function historyScope(repoId: string): HistoryScope {
  try {
    return localStorage.getItem(key(repoId)) === 'head' ? 'head' : 'all';
  } catch {
    return 'all';
  }
}

export function saveHistoryScope(repoId: string, scope: HistoryScope): void {
  try {
    if (scope === 'all') localStorage.removeItem(key(repoId));
    else localStorage.setItem(key(repoId), scope);
  } catch {
    // storage blocked: the switch still applies to this read
  }
}

/** The `all=` query of a history read in the repo's scope. */
export const scopeParam = (repoId: string): string => `all=${historyScope(repoId) === 'all'}`;

/** OT-13.13: Explain how the active branch filter affects visible merge ancestry. */
export function describeHistoryScopeAncestry(
  mode: BranchFilterMode,
  commits: readonly Pick<CommitInfo, 'sha' | 'short_sha' | 'subject' | 'parents'>[],
  totalCommitsAll?: number,
): BranchFilterAncestryNote {
  return analyzeVisibleMergeAncestry(mode, commits, totalCommitsAll);
}
