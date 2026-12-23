// Bring an open, unedited document to a newer saved version in place: only the
// part that differs is replaced, so the caret, the selection and the scroll
// position stay where they are. Pure: unit/skillsLive.test.ts.

/** The smallest single replacement that turns `from` into `to`. */
export function changedSpan(from: string, to: string): { from: number; to: number; insert: string } {
  const max = Math.min(from.length, to.length);
  let start = 0;
  while (start < max && from[start] === to[start]) start++;
  let end = 0;
  while (end < max - start && from[from.length - 1 - end] === to[to.length - 1 - end]) end++;
  return { from: start, to: from.length - end, insert: to.slice(start, to.length - end) };
}
