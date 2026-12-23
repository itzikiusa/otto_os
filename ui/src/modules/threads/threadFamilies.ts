// Threads that belong to a thread (a linked child, a delegated worker, a
// council's seats) nested under it, foldable. `placedRows` is the sidebar's
// order: newest started first, never moved by a state. `inboxOrder` takes any
// score (a family then goes by its best member), for the Agents list's sorts.
// A child whose parent is not in the list (closed, archived, filtered out)
// still shows at the top level, marked detached. Pure
// (unit/threadsChildren.test.ts).
import type { Session } from '../../lib/api/types';

export interface FamilyRow {
  session: Session;
  /** Nested under its parent. */
  child: boolean;
  /** The ids of the threads nested under this one (all of them, folded or not). */
  kids: string[];
  /** Its parent is not in the list. */
  detached: boolean;
}

/** `parentOf` is threadsHelpers' `delegatedParentId` (passed in: this file stays free of stores). */
export function inboxOrder(
  list: readonly Session[],
  score: (s: Session) => number,
  parentOf: (s: Session) => string | null,
  folded: (id: string) => boolean = () => false,
  /** Recency (ISO time, newest first): last activity unless the caller knows better. */
  at: (s: Session) => string = (s) => s.last_active_at,
): FamilyRow[] {
  // Each key once per thread, not per comparison: the sidebar's `score` walks
  // the row's whole state, and a sort calls its comparator ~n·log n times.
  const scoreOf = new Map(list.map((s) => [s.id, score(s)] as const));
  const atOf = new Map(list.map((s) => [s.id, at(s)] as const));
  const sorted = [...list].sort((a, b) => {
    const d = scoreOf.get(a.id)! - scoreOf.get(b.id)!;
    if (d !== 0) return d;
    const av = atOf.get(a.id)!, bv = atOf.get(b.id)!;
    return bv > av ? 1 : bv < av ? -1 : 0;
  });
  const present = new Set(sorted.map((s) => s.id));
  const childrenOf = new Map<string, Session[]>();
  const roots: { s: Session; detached: boolean }[] = [];
  for (const s of sorted) {
    const parentId = parentOf(s);
    if (parentId && parentId !== s.id && present.has(parentId)) {
      const siblings = childrenOf.get(parentId);
      if (siblings) siblings.push(s);
      else childrenOf.set(parentId, [s]);
    } else roots.push({ s, detached: !!parentId && parentId !== s.id });
  }
  // A family sorts by its most urgent member: a parent whose child waits on
  // you rises with it (ties keep the order above — urgency, then recency).
  const rooted = new Set<string>();
  const famScore = (id: string, seen = new Set<string>()): number => {
    if (seen.has(id)) return Number.POSITIVE_INFINITY;
    seen.add(id);
    rooted.add(id);
    let best = scoreOf.get(id) ?? Number.POSITIVE_INFINITY;
    for (const kid of childrenOf.get(id) ?? []) best = Math.min(best, famScore(kid.id, seen));
    return best;
  };
  const rank = new Map(roots.map((r, i) => [r.s.id, i] as const));
  const fam = new Map(roots.map((r) => [r.s.id, famScore(r.s.id)] as const));
  roots.sort((a, b) => fam.get(a.s.id)! - fam.get(b.s.id)! || rank.get(a.s.id)! - rank.get(b.s.id)!);
  const out: FamilyRow[] = [];
  const seat = (s: Session): number => {
    const n = s.meta?.council_seat;
    return typeof n === 'number' && n > 0 ? n : Number.MAX_SAFE_INTEGER;
  };
  const visit = (s: Session, child: boolean, detached: boolean): void => {
    const kids = childrenOf.get(s.id) ?? [];
    // The family still moves with its most urgent member. Keep the numbered
    // comparisons in switcher order as approvals and answers arrive.
    if (s.meta?.council_seat === 1 && kids.length > 1) kids.sort((a, b) => seat(a) - seat(b));
    out.push({ session: s, child, kids: kids.map((k) => k.id), detached });
    if (!kids.length || folded(s.id)) return;
    for (const kid of kids) visit(kid, true, false);
  };
  for (const r of roots) visit(r.s, false, r.detached);
  // Malformed cyclic parent links should still leave the sessions reachable.
  for (const s of sorted) if (!rooted.has(s.id)) out.push({ session: s, child: false, kids: [], detached: true });
  return out;
}

/** The time that never changes: what every list that keeps its rows in place sorts by. */
export const createdAt = (s: Session): string => s.created_at ?? '';

/** Newest started first, then by id, whatever order the list came in. */
export function byStart(a: Session, b: Session): number {
  const at = createdAt(a), bt = createdAt(b);
  return bt > at ? 1 : bt < at ? -1 : a.id < b.id ? -1 : a.id > b.id ? 1 : 0;
}

/** Families in the order they were started. Nothing about a thread's state or
 *  activity is read, so no row moves when an agent starts, stops or asks. */
export function placedRows(
  list: readonly Session[],
  parentOf: (s: Session) => string | null,
  folded?: (id: string) => boolean,
): FamilyRow[] {
  return inboxOrder([...list].sort(byStart), () => 0, parentOf, folded, createdAt);
}

/** Follow focus only until the person explicitly sets a fold's state. */
export function isThreadFamilyFolded(explicit: boolean | undefined, focusedAncestor: boolean): boolean {
  return explicit === undefined ? !focusedAncestor : explicit;
}
