// A push moved the PR's head while it was open (PrDetail's background poll).
// The file list and the diff FOLLOW the new head — they used to stay on the
// old one until a manual Refresh, while the PR list's stats and every lazily
// loaded file were already read at the new head (one PR, two heads on one
// screen). What changed is said in the header pill (PrHeadPill): how many
// commits arrived, once the commit list for the new head is in.
import { plural } from '../../lib/plural.ts';

interface Sha {
  sha: string;
}

/** The commits in `next` that `before` didn't hold; null when either list is
 *  unknown (a failed commits read must not claim "0 new commits"). A
 *  force-push that REWROTE history counts every rewritten commit as new —
 *  they are, to the reader. */
export function newCommitCount(before: readonly Sha[] | null, next: readonly Sha[] | null): number | null {
  if (!before || !next) return null;
  const seen = new Set(before.map((c) => c.sha));
  return next.reduce((n, c) => n + (seen.has(c.sha) ? 0 : 1), 0);
}

/** The pill text after the files followed a new head. */
export function headMovedLabel(count: number | null): string {
  if (count == null || count <= 0) return 'New commits · files updated';
  return `${plural(count, 'new commit')} · files updated`;
}

/** Whether the background copy `next` of the PR is at another head than the
 *  one on screen (`shown`; '' = not known yet, which never counts as moved). */
export function headMoved(shown: string | null | undefined, next: string | null | undefined): boolean {
  const a = (shown ?? '').trim();
  const b = (next ?? '').trim();
  return a !== '' && b !== '' && a !== b;
}

/** The diff revision the reviewer actually viewed on the Files tab (OT-14.01 / OT-13.27).
 *  Kept strictly separate from the background diff cache (`diffHead`) so a periodic
 *  refresh while Files is hidden cannot overwrite the reviewer's evidence before Merge. */
export interface ViewedDiffRevision {
  headSha: string;
  baseSha: string | null;
}

export function resolveViewedRevision(
  current: ViewedDiffRevision,
  input: {
    filesVisible: boolean;
    diffLoaded: boolean;
    diffHead: string;
    diffBaseSha: string | null;
    autoFollowed: boolean;
    /** True when at least one patch (or genuinely empty diff) was actually rendered in the visible viewer (OT-14.01). */
    patchRendered?: boolean;
  },
): ViewedDiffRevision {
  const nextHead = input.diffHead.trim();
  if (!input.filesVisible || !input.diffLoaded || !nextHead) {
    return current;
  }
  // A summary-only file list where every file is collapsed (`hunks_omitted=true`,
  // no patch rendered in the visible viewer) must NEVER advance `viewedRev`
  // from unread or from an earlier reviewed revision (OT-14.01).
  if (input.patchRendered === false) {
    return current;
  }
  // A background auto-follow must not silently advance previously viewed evidence
  // until the reviewer explicitly inspects the updated Files tab or reloads.
  if (input.autoFollowed && current.headSha !== '' && current.headSha !== nextHead) {
    return current;
  }
  const nextBase = input.diffBaseSha?.trim() || null;
  if (current.headSha === nextHead && current.baseSha === nextBase) {
    return current;
  }
  // If we already captured the base SHA for this same head, don't wipe it back to null
  // while a background target-tip lookup is still resolving.
  const mergedBase = nextBase ?? (current.headSha === nextHead ? current.baseSha : null);
  return { headSha: nextHead, baseSha: mergedBase };
}

/** True when the visible diff viewer actually rendered at least one expanded file patch (or an empty diff). */
export function hasVisibleRenderedPatch(
  rows: readonly { kind: string }[],
  fileCount: number,
): boolean {
  if (fileCount === 0) return true;
  for (let i = 0; i < rows.length; i++) {
    const k = rows[i].kind;
    if (k === 'hunk' || k === 'line' || k === 'split' || k === 'binary') return true;
  }
  return false;
}
