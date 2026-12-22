// How the briefing's "Pull requests & reviews" source reads: its status and note
// come from what was checked, so the pull request lists (a remote host) and the
// local reviews can fail, be skipped and recover on their own.
import type { QuietReads } from '../quietReads';
import type { BriefingReviewScope } from './prefs';
import type { BriefingSnapshots } from './sources';

type Reviews = BriefingSnapshots['reviews'];

export function describeReviews(scope: BriefingReviewScope, localReviews: number): Pick<Reviews, 'status' | 'detail'> {
  const { checkedPrRepos, totalPrRepos, checkedLocalRepos, totalLocalRepos, truncatedPrRepos, failedPrRepos = 0, failedLocalRepos = 0 } = scope;
  const parts: string[] = [];
  if (checkedPrRepos < totalPrRepos) parts.push(`Checked ${checkedPrRepos} of ${totalPrRepos} repositories for open PRs.`);
  if (checkedLocalRepos < totalLocalRepos) parts.push(`Checked ${checkedLocalRepos} of ${totalLocalRepos} repositories for local reviews.`);
  if (truncatedPrRepos > 0) parts.push(`${truncatedPrRepos} repository PR list(s) hit the ${scope.prPageSize}-PR limit.`);
  if (failedPrRepos > 0) parts.push(`${failedPrRepos} repository PR list(s) couldn’t be reached.`);
  if (failedLocalRepos > 0) parts.push(`${failedLocalRepos} local review check(s) didn’t answer.`);
  const allFailed = checkedPrRepos > 0 && failedPrRepos >= checkedPrRepos && localReviews === 0;
  const isPartial = checkedPrRepos < totalPrRepos || checkedLocalRepos < totalLocalRepos || truncatedPrRepos > 0;
  return {
    status: allFailed ? 'error' : failedPrRepos > 0 || failedLocalRepos > 0 ? 'stale' : isPartial ? 'partial' : 'ok',
    detail: parts.join(' ') || undefined,
  };
}

/** The reviews source as it is shown (quietReads.ts): what was read appears at
 *  once, a first background failure of either half does not. `keepPrs`: the
 *  pull requests were not asked for, so nothing was learnt about their host. */
export function settleReviews(reads: QuietReads, was: Reviews, next: Reviews & { unread?: boolean }, quiet: boolean, keepPrs: boolean): Reviews {
  const { unread, ...shown } = next;
  const before = was.data.scope;
  const localKnown = !quiet || was.status === 'error' || (before?.failedLocalRepos ?? 0) > 0;
  if (unread) {
    // Not even the repositories: no pull request host was asked.
    return reads.hides('reviews', true, localKnown) ? { ...shown, status: was.status, detail: was.detail, updatedAt: was.updatedAt } : shown;
  }
  const scope = next.data.scope;
  if (!scope) return shown;
  const hideLocal = reads.hides('reviews', (scope.failedLocalRepos ?? 0) > 0, localKnown);
  const hidePrs = !keepPrs && reads.hides('prs', (scope.failedPrRepos ?? 0) > 0, !quiet || was.status === 'error' || (before?.failedPrRepos ?? 0) > 0);
  if (!hideLocal && !hidePrs) return shown;
  const told = { ...scope, failedLocalRepos: hideLocal ? 0 : scope.failedLocalRepos, failedPrRepos: hidePrs ? 0 : scope.failedPrRepos };
  const note = describeReviews(told, next.data.localReviews.length);
  return { ...shown, ...note, data: { ...next.data, scope: told, partialDetail: note.detail } };
}
