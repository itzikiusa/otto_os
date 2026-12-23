// The Pull requests table in words: one row's checks, its review and the ONE
// action it offers. Pure (types only) — unit/gitPrTable.test.ts.
import type { PrSummary } from '../../lib/api/types';
import type { PrTone } from './prStatus';

export interface PrCell {
  word: string;
  tone: PrTone;
  /** More than the word says, on hover. */
  title?: string;
}

const failing = (pr: PrSummary): boolean => pr.ci_status === 'failing' || pr.ci_status === 'failure';
const passing = (pr: PrSummary): boolean => pr.ci_status === 'passing' || pr.ci_status === 'success';

/** The Checks column. `failed`: how many failed, once the checks were read
 *  (0 = the forge only said that some did). */
export function checksCell(pr: PrSummary, failed = 0): PrCell {
  if (failing(pr)) return { word: failed > 0 ? `${failed} failed` : 'Failed', tone: 'danger' };
  if (passing(pr)) return { word: 'Passed', tone: 'success' };
  if (pr.ci_status === 'pending') return { word: 'Running', tone: 'warning' };
  if (pr.ci_status === 'none') return { word: 'None', tone: 'calm', title: 'No checks run on this pull request' };
  if (pr.ci_status) return { word: 'Unknown', tone: 'warning', title: 'The provider didn’t return a status. Refresh asks again.' };
  // The list carries no checks: an open row on screen asks for its own.
  return pr.state === 'open' ? { word: 'Checking…', tone: 'calm' } : { word: '—', tone: 'calm', title: 'Checks aren’t read once a pull request is closed' };
}

/** The Review column. */
export function reviewCell(pr: PrSummary): PrCell {
  if (pr.state === 'merged') return { word: 'Merged', tone: 'calm' };
  if (pr.state === 'declined') return { word: 'Closed', tone: 'calm' };
  if (pr.review?.status === 'changes_requested') return { word: 'Changes requested', tone: 'warning' };
  if (pr.draft) return { word: 'Draft', tone: 'calm' };
  if (pr.asks_me) return { word: 'Waiting for you', tone: 'calm' };
  if (pr.review?.status === 'approved') return { word: 'Approved', tone: 'calm' };
  if (pr.review?.status === 'waiting') return { word: 'Waiting for review', tone: 'calm' };
  return { word: 'Not started', tone: 'calm' };
}

export type PrRowAction = 'review' | 'failure' | 'merge';
export const ROW_ACTION_LABEL: Record<PrRowAction, string> = { review: 'Review', failure: 'See failure', merge: 'Merge…' };

/** The row's one button. It only opens what the pull request already has: its
 *  page, its checks, or the merge dialog (which asks). None once it is closed,
 *  and none on your own while it waits for somebody else. */
export function rowAction(pr: PrSummary, mine: boolean): PrRowAction | null {
  if (pr.state !== 'open') return null;
  if (failing(pr)) return 'failure';
  if (pr.asks_me) return 'review';
  if (pr.review?.status === 'approved' && !pr.draft) {
    if (passing(pr) || pr.ci_status === 'none') return 'merge';
    // Not read yet: wait, rather than show a button that changes under the pointer.
    if (!pr.ci_status) return null;
  }
  return mine ? null : 'review';
}
