import type { BlameLine, FileDiff } from '../api/types';
import type { Row } from './diff-model';

/** Rows the blame table renders unwindowed (TableWindow's `min`): only those
 *  may wrap — windowing assumes one uniform row height. */
export const BLAME_WRAP_MAX = 400;

/** Where "Blame before this change" should land in the parent revision: the
 *  line's position in the commit that wrote it (`orig_line`), not its number
 *  in the newer file being read. */
export function blameBeforeLine(l: Pick<BlameLine, 'orig_line' | 'line_start'>, lineNum: number): number {
  return l.orig_line ? l.orig_line + (lineNum - l.line_start) : lineNum;
}

/** The new-side line someone reading `file` is at: the top row of the view
 *  when it is one of this file's lines, else the file's first changed line. */
export function readingLine(top: Row | undefined, file: FileDiff): number | undefined {
  const at = top?.file.path !== file.path ? null : top.kind === 'line' ? top.line : top.kind === 'split' ? (top.sr.right ?? top.sr.left) : null;
  return at?.new_line ?? file.hunks[0]?.lines.find((l) => l.new_line != null)?.new_line ?? undefined;
}
