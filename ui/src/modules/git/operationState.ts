/** Completion eligibility shared by resolver and recovery controls. */
export function canCompleteOperation(op: string | null, files: string[], resolved: ReadonlySet<string>): boolean {
  return (op !== null || files.length > 0) && files.every((file) => resolved.has(file));
}

export interface ConflictSide {
  /** Short name for pills and buttons: a branch, "your commit abc1234", "stash". */
  name: string;
  /** What the side is, for headers and tooltips. */
  role: string;
}

/** G-261: name a conflict's two sides by what they are. git's "ours" is the
 *  checked-out side, so during a rebase it is the base being rebased ONTO and
 *  "theirs" is the person's own commit; during a stash pop "theirs" is the
 *  stash. `ours` is MergeConflictStatus.ours (a rebase's onto), `source` its
 *  source, `step` the paused rebase commit. */
export function conflictSides(
  op: string | null,
  branch: string | null | undefined,
  source: string | null | undefined,
  ours?: string | null,
  step?: { sha?: string | null; subject?: string | null } | null,
): { ours: ConflictSide; theirs: ConflictSide } {
  const mine = { name: branch || 'your branch', role: 'your branch' };
  if (op === 'rebase') {
    const sha = step?.sha?.slice(0, 7);
    return {
      ours: { name: ours || 'upstream', role: 'the base you are rebasing onto' },
      theirs: {
        name: sha ? `your commit ${sha}` : 'your commit',
        role: step?.subject ? `your commit “${step.subject}”` : `your commit${source && source !== 'rebase' ? ` on ${source}` : ''}`,
      },
    };
  }
  if (op === 'cherry_pick') return { ours: mine, theirs: { name: source || 'picked commit', role: 'the commit being picked' } };
  if (op === 'revert') return { ours: mine, theirs: { name: source || 'revert', role: 'the revert' } };
  if (op === null) return { ours: mine, theirs: { name: 'stash', role: 'your stashed changes' } };
  return { ours: mine, theirs: { name: source || 'incoming', role: 'incoming' } };
}

/** "main (your branch)" — a side's header / button label. */
export const sideLabel = (s: ConflictSide): string => (s.name === s.role ? s.name : `${s.name} (${s.role})`);

type FileChoices = Map<string, (string[] | null)[]>;
const keptChoices = new Map<string, { key: string; files: FileChoices }>();

/** G-263: per-file conflict picks that outlive the resolver, so looking at
 *  History mid-resolution and coming back keeps them. Kept per repository and
 *  per operation stop (`stop`: op, source and rebase step), so a new merge or
 *  the next rebase commit never inherits picks from the last one. */
export function conflictChoices(repoId: string, stop: string): FileChoices {
  let k = keptChoices.get(repoId);
  if (!k || k.key !== stop) {
    k = { key: stop, files: new Map() };
    keptChoices.set(repoId, k);
  }
  return k.files;
}

/** Forget a repository's kept picks (the operation completed or was aborted). */
export function dropConflictChoices(repoId: string): void {
  keptChoices.delete(repoId);
}

/** G-266: what a paused operation with no conflicted file is waiting for. */
export function pauseText(step: { reason: string; sha?: string | null; subject?: string | null } | null | undefined): { title: string; body: string } | null {
  if (!step || step.reason === 'conflict') return null;
  const which = step.sha ? ` ${step.sha.slice(0, 7)}${step.subject ? ` “${step.subject}”` : ''}` : '';
  if (step.reason === 'edit')
    return { title: `Stopped to edit commit${which}`, body: 'Amend it from the WIP row in History, then continue the rebase.' };
  return { title: `The rebase is paused${which ? ` at${which}` : ''}`, body: 'Nothing is left to resolve here. Continue the rebase, skip this commit or abort.' };
}

/** G-274: the rebase confirm's warning when planned commits are already on
 *  the upstream. History is linear here, so the commits `ahead` does not
 *  count are the oldest of the `count` replayed and are on `upstream`. */
export function rebasePublishedNote(count: number, upstream: string | null | undefined, ahead: number): string {
  const published = upstream ? Math.max(0, Math.min(count, count - ahead)) : 0;
  if (published === 0) return '';
  const who = published === count ? (count === 1 ? 'It is' : 'All of them are') : `${published} of them ${published === 1 ? 'is' : 'are'}`;
  return ` ${who} already on ${upstream}: pushing afterwards needs a force push.`;
}
