import type { ConflictFile } from '../../lib/api/types';

type OutSeg =
  | { kind: 'context'; text: string }
  | { kind: 'resolved'; ord: number; text: string; deleted: boolean }
  | { kind: 'unresolved'; ord: number };

/** The live recomposition shown in the Output pane: context verbatim, each
 *  conflict either its chosen lines or an explicit "unresolved" marker. */
// Context segments are immutable per load: join each once, not on every
// pick (a huge file re-joined all of its context per click).
const joined = new WeakMap<object, string>();
function contextText(seg: { lines: string[] }): string {
  let t = joined.get(seg);
  if (t === undefined) {
    t = seg.lines.join('\n');
    joined.set(seg, t);
  }
  return t;
}
export function conflictOutput(file: ConflictFile, choices: readonly (string[] | null)[]): OutSeg[] {
  const out: OutSeg[] = [];
  let ord = -1;
  for (const seg of file.segments) {
    if (seg.kind === 'context') {
      if (seg.lines.length > 0) out.push({ kind: 'context', text: contextText(seg) });
    } else {
      ord++;
      const choice = choices[ord];
      if (choice === null || choice === undefined) {
        out.push({ kind: 'unresolved', ord });
      } else {
        out.push({
          kind: 'resolved',
          ord,
          text: choice.join('\n'),
          deleted: choice.length === 0,
        });
      }
    }
  }
  return out;
}
