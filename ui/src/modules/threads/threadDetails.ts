// The thread details card's pure half (ThreadDetailsCard.svelte): where the
// card may float. The ONE git action it offers (Commit → Push → Create PR →
// "PR #N") is shared with Git's commit card: lib/gitNextStep.ts.
import { plural } from '../../lib/plural.ts';
import type { DiffResp } from '../../lib/api/types/git.ts';

export { gitAction, type GitAction, type GitActionKind, type GitActionState } from '../../lib/gitNextStep.ts';

/** The daemon sums missing counts as zero, including unreadable untracked
 *  files and those over 4 MiB. Fall back to file count for a partial sum. */
export function workingLineTotals(diff: DiffResp) {
  let added = 0;
  let deleted = 0;
  for (const file of diff.files) {
    if (file.is_binary) continue;
    if (file.added == null || file.deleted == null) return null;
    added += file.added;
    deleted += file.deleted;
  }
  return { added: diff.total_added ?? added, deleted: diff.total_deleted ?? deleted };
}

/** Both card layouts distinguish a clean checkout from edits with no line
 *  delta (binary files, mode changes, empty files, pure renames). */
export function changeStats(files: number | undefined, totals: { added: number; deleted: number } | null, noun: 'file' | 'path' = 'file') {
  const lines = files !== 0 && totals && (totals.added || totals.deleted) ? totals : null;
  const fileLabel = !lines && files ? plural(files, noun) : null;
  return { clean: files === 0, lines, fileLabel };
}

/** The card's inline size and the room it takes beside the conversation
 *  (card + a gap on each side): `--thread-card-reserve` while it floats. */
// 264 + 32 + the 808 column = 1104: floats at 1440 with the sidebar open (~1123).
export const CARD_INLINE = 264;
export const CARD_RESERVE = CARD_INLINE + 32;
/** The reading column the card must never cover, plus its side padding. */
export const READING_COLUMN = 760 + 48;

/** The card floats top-right only beside ONE conversation (or the new-thread
 *  stage), with the right panel closed and a full reading column left over;
 *  everywhere else it heads the right panel. */
export function cardFloats(o: { centerWidth: number; compact: boolean; rightPanel: boolean; panes: number; altView: boolean }): boolean {
  return !o.compact && !o.rightPanel && !o.altView && o.panes <= 1 && o.centerWidth >= READING_COLUMN + CARD_RESERVE;
}
