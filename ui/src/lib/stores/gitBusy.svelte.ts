// G-517: the Git verb running on each repo, shared by every toolbar showing it
// (page header, phone menu, other tabs), so a second Pull can't start beside the
// first. A verb holds the sides it touches — fetch and push the remote, stash, pop
// and branch the working tree, pull both — so a slow fetch leaves Stash free.

type Side = 'remote' | 'local';
const SIDES: Record<string, Side[]> = { fetch: ['remote'], push: ['remote'], pull: ['remote', 'local'] };

export const gitBusy: Record<string, Partial<Record<Side, string>>> = $state({});

/** Takes the sides `verb` needs on `repoId`; null while one is held. Call the result to let go. */
export function claimVerb(repoId: string, verb: string): (() => void) | null {
  const sides = SIDES[verb] ?? ['local'];
  gitBusy[repoId] ??= {};
  const held = gitBusy[repoId];
  if (verb === 'push' && held.local === 'commit') return null;
  if (sides.some((s) => held[s])) return null;
  for (const s of sides) held[s] = verb;
  return () => {
    for (const s of sides) delete gitBusy[repoId][s];
  };
}

/** HEAD may already have moved while status still describes the old commit.
 * Hold publication from staging through that refresh. Reserve the remote as
 * well for Commit and push, without claiming to be pushing before approval. */
export function claimCommit(repoId: string, push: boolean) {
  gitBusy[repoId] ??= {};
  const held = gitBusy[repoId];
  if (held.local || held.remote === 'push' || (push && held.remote)) return null;
  held.local = 'commit';
  if (push) held.remote = 'commit';
  return {
    startPush() {
      if (held.local === 'commit' && held.remote === 'commit') {
        delete held.local;
        held.remote = 'push';
      }
    },
    release() {
      if (held.local === 'commit') delete held.local;
      if (push) delete held.remote;
    },
  };
}
