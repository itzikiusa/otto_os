// Keys for keyed `{#each}` blocks over data whose natural value can repeat
// (Jenkins/GHA choice lists, Go blank `_` fields, notes, linked issues…).
// A duplicate key throws in Svelte — production builds included — and blanks
// the page, so these keys are unique by construction.

/** `value` suffixed with its position: unique within one list by construction. */
export function keyAt(value: unknown, index: number): string {
  return `${index}\u0000${String(value)}`;
}

/** First occurrence of each `key(item)`, order kept — for display dedupe. */
export function uniqueBy<T>(items: readonly T[] | null | undefined, key: (item: T) => unknown): T[] {
  const seen = new Set<unknown>();
  const out: T[] = [];
  for (const item of items ?? []) {
    const k = key(item);
    if (seen.has(k)) continue;
    seen.add(k);
    out.push(item);
  }
  return out;
}
