// A list re-read usually returns the rows already held. Handing the page new
// objects for them re-runs every effect keyed on a row (an open repository's
// view reloads, its dialogs close), so unchanged rows keep their identity.

/** `next`, with every row that equals its held version replaced by that
 *  version; the held array itself when nothing changed at all. */
export function keepRows<T extends { id: string }>(held: readonly T[], next: readonly T[]): T[] {
  const byId = new Map(held.map((r) => [r.id, r]));
  const out = next.map((r) => {
    const old = byId.get(r.id);
    return old && (old === r || JSON.stringify(old) === JSON.stringify(r)) ? old : r;
  });
  return out.length === held.length && out.every((r, i) => r === held[i]) ? (held as T[]) : out;
}
