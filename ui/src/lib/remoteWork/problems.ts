// What went wrong with one Mac, kept beside it until a person has read it or
// tries again: the daemon's sentence can be the only advice there is, and a
// toast is gone before it is followed. Pure (unit/remoteWork.test.ts).

export interface MacProblem {
  /** The Mac it is about. */
  name: string;
  /** "Couldn’t allow Laptop". */
  title: string;
  /** The daemon's own words, in full. */
  text: string;
  /** About a Mac that asks, not one in the list. */
  asking: boolean;
}

/** By the id of the request, or of the Mac in the list. */
export type MacProblems = Readonly<Record<string, MacProblem>>;

export function withoutProblem(all: MacProblems, id: string): MacProblems {
  return Object.fromEntries(Object.entries(all).filter(([k]) => k !== id));
}

/** A Mac that was approved needs none of its older advice: it may ask again
 *  under a new id. */
export function settledMac(all: MacProblems, name: string): MacProblems {
  return Object.fromEntries(Object.entries(all).filter(([, p]) => p.name !== name));
}

/** Those without a row on the page now, so that they are not lost with it: a
 *  request that ended, a list that is hidden. `macs` are the ids that still
 *  lack the right; one that got it, or was removed, needs no advice. */
export function looseProblems(all: MacProblems, rows: readonly string[], macs: readonly string[]): [string, MacProblem][] {
  return Object.entries(all).filter(([id, p]) => !rows.includes(id) && (p.asking || macs.includes(id)));
}
