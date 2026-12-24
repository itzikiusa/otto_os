// The pure half of a thread's details (ThreadDetailsCard.svelte): how they show
// at the panel's foot, and what the Changes row says. The ONE git action beside it (Commit → Push → Create PR →
// "PR #N", ThreadGitSteps.svelte) is shared with Git's commit card:
// lib/gitNextStep.ts.
import { plural } from '../../lib/plural.ts';
import type { DiffResp } from '../../lib/api/types/git.ts';

/** The thread's details at the foot of the right panel: its rows, one line of
 *  them when they are switched off, or nothing (a file reads full height, and
 *  without a folder there is nothing to say). */
export function panelFoot(tab: string, cwd: string | null | undefined, rowsOn: boolean): 'rows' | 'line' | null {
  if (tab === 'files' || !cwd) return null;
  return rowsOn ? 'rows' : 'line';
}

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
