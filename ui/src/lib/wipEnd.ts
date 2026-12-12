// A repository's WIP ended: its Git tab closed, a commit landed, or nothing is
// left to commit (nothing staged, no tracked change). The git store reports it;
// the commit composer (modules/git/commitComposer.ts) cancels the message draft
// the person asked for — it has no purpose any more. A tab switch is not an end.
type Listener = (repoId: string, committedMessage?: string, branch?: string) => void;
const fns = new Set<Listener>();

/** Hear every WIP end. */
export function onWipEnd(fn: Listener): void {
  fns.add(fn);
}

/** Only a confirmed local commit carries a message. Closing the tab or
 *  changing the files must never throw away a person's unsent text. */
export function wipEnded(repoId: string, committedMessage?: string, branch?: string): void {
  for (const fn of fns) fn(repoId, committedMessage, branch);
}
