// The words on a hunk in Changes: which lines it covers, and what its buttons do
// to the commit being written ("Leave this part out", "Include 4 lines").
import { plural } from '../../lib/plural.ts';
import type { HunkOp } from '../../lib/api/types';

export { hunkRange } from '../../lib/hunkLabel.ts';

const WORDS: Record<HunkOp, [verb: string, whole: string]> = {
  stage: ['Include', 'Include this part'],
  unstage: ['Leave out', 'Leave this part out'],
  discard: ['Discard', 'Discard this part'],
};

/** The button for `op`; `picked` lines of the hunk narrow it. */
export function hunkAction(op: HunkOp, picked: number): string {
  const [verb, whole] = WORDS[op];
  return picked > 0 ? `${verb} ${plural(picked, 'line')}` : whole;
}
