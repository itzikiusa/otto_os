// Background re-reads that say nothing new must change nothing: a list or a
// detail keeps its object identity (so no effect re-runs, no row re-renders,
// no text selection is lost, no open view reloads) unless the daemon's answer
// really differs.

function same(a: unknown, b: unknown): boolean {
  return a === b || JSON.stringify(a) === JSON.stringify(b);
}

/** `prev` when the fresh answer is identical, else the fresh answer. */
export function keepIfSame<T>(prev: T, next: T): T {
  return same(prev, next) ? prev : next;
}

/** Unique `{#each}` / open-set keys that follow the ITEM, not its position (a
 *  row added above must not open or close another one): repeats get "#2"… */
export function stableKeys(bases: readonly string[]): string[] {
  const seen = new Map<string, number>();
  return bases.map((base) => {
    const n = (seen.get(base) ?? 0) + 1;
    seen.set(base, n);
    return n === 1 ? base : `${base}#${n}`;
  });
}

/** A re-read log tail joined to the lines shown: what is new goes below, so
 *  the lines being read stay put. A tail that no longer meets them replaces
 *  them; at most `max` lines are kept. */
export function joinTail<T>(shown: readonly T[], tail: readonly T[], max = 5_000): T[] {
  if (!shown.length || !tail.length) return [...tail];
  const text = tail.map((l) => JSON.stringify(l));
  // The tail usually starts inside the lines shown. The longest overlap also
  // counts lines that repeat; under three it could be chance.
  const old = shown.slice(-text.length).map((l) => JSON.stringify(l));
  for (let n = old.length; n >= Math.min(3, shown.length); n--) {
    if (old.slice(-n).every((l, i) => l === text[i])) {
      return n === text.length ? (shown as T[]) : [...shown, ...tail.slice(n)].slice(-max);
    }
  }
  const last = shown.slice(-3).map((l) => JSON.stringify(l));
  for (let end = text.length - 1; end >= last.length - 1; end--) {
    if (last.every((l, i) => text[end - last.length + 1 + i] === l)) {
      const added = tail.slice(end + 1);
      return added.length ? [...shown, ...added].slice(-max) : (shown as T[]);
    }
  }
  return [...tail];
}

/** The fresh list, with each unchanged row kept as the object already shown;
 *  `prev` itself when nothing changed at all. */
export function keepRows<T>(prev: readonly T[], next: readonly T[], key: (row: T) => string): T[] {
  const old = new Map(prev.map((row) => [key(row), row]));
  const out = next.map((row) => {
    const was = old.get(key(row));
    return was !== undefined && same(was, row) ? was : row;
  });
  return out.length === prev.length && out.every((row, i) => row === prev[i]) ? (prev as T[]) : out;
}

/** Accept remote changes without undoing local writes completed after a read began. */
export function reconcileRead<T extends { id: string }>(before: T[], now: T[], rows: T[]): T[] {
  if (before === now) return rows;
  const start = new Map(before.map(t => [t.id, t]));
  const current = new Map(now.map(t => [t.id, t]));
  const seen = new Set(rows.map(t => t.id));
  return [
    ...rows.flatMap(t => {
      const local = current.get(t.id);
      if (!local) return start.has(t.id) ? [] : [t];
      return [local !== start.get(t.id) ? local : t];
    }),
    ...now.filter(t => !seen.has(t.id) && t !== start.get(t.id)),
  ];
}
