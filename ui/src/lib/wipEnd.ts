// A repository's WIP ended: its Git tab closed, a commit landed, or nothing is
// left to commit (nothing staged, no tracked change). The git store reports it;
// the commit composer (modules/git/commitComposer.ts) cancels the message draft
// the person asked for — it has no purpose any more. A tab switch is not an end.
const fns = new Set<(repoId: string) => void>();

/** Hear every WIP end. */
export function onWipEnd(fn: (repoId: string) => void): void {
  fns.add(fn);
}

/** `repoId`'s WIP ended. */
export function wipEnded(repoId: string): void {
  for (const fn of fns) fn(repoId);
}
