// Multi-select over a list (layout.md §4.1 "Multi-select"): the pure rules
// behind lib/listSelection.svelte.ts, unit-tested in unit/listSelection.test.ts.
//
//   plain click   toggles the row and makes it the anchor
//   ⌘ / Ctrl      the same (a toggle that never clears the others)
//   Shift         adds every row from the anchor to the clicked one, in the
//                 list's VISIBLE order (`order`); the anchor stays put, so a
//                 second Shift-click re-extends from the same row
//
// `order` is what the person sees right now (folded or filtered rows are
// not in it), so a range never picks up a row they can't see. Ids outside
// `order` that were selected earlier stay selected until `prune` drops them.

export interface SelectionState {
  readonly ids: ReadonlySet<string>;
  /** The row a Shift-click extends from (the last plain / ⌘ click). */
  readonly anchor: string | null;
}

export interface SelectClick {
  shiftKey?: boolean;
  metaKey?: boolean;
  ctrlKey?: boolean;
}

export const EMPTY_SELECTION: SelectionState = { ids: new Set(), anchor: null };

/** Every id from `from` to `to` (inclusive, either direction) in `order`.
 *  An end that isn't in `order` yields just `to` (when it is). */
export function rangeIds(order: readonly string[], from: string | null, to: string): string[] {
  const b = order.indexOf(to);
  if (b < 0) return [];
  const a = from === null ? -1 : order.indexOf(from);
  if (a < 0) return [to];
  return a <= b ? order.slice(a, b + 1) : order.slice(b, a + 1);
}

export function toggleId(st: SelectionState, id: string): SelectionState {
  const ids = new Set(st.ids);
  if (!ids.delete(id)) ids.add(id);
  return { ids, anchor: id };
}

/** Adds the anchor → `id` range; without an anchor, selects `id` and anchors there. */
export function extendTo(st: SelectionState, id: string, order: readonly string[]): SelectionState {
  if (st.anchor === null || !order.includes(st.anchor)) return { ids: new Set([...st.ids, id]), anchor: id };
  return { ids: new Set([...st.ids, ...rangeIds(order, st.anchor, id)]), anchor: st.anchor };
}

export function selectionClick(st: SelectionState, e: SelectClick, id: string, order: readonly string[]): SelectionState {
  return e.shiftKey ? extendTo(st, id, order) : toggleId(st, id);
}

/** All of `order` selected (⌘A / the header check), anchored at the first row. */
export function selectAll(order: readonly string[]): SelectionState {
  return { ids: new Set(order), anchor: order[0] ?? null };
}

/** Drops ids that no longer exist (deleted, filtered out for good). */
export function prune(st: SelectionState, keep: (id: string) => boolean): SelectionState {
  const ids = new Set([...st.ids].filter(keep));
  if (ids.size === st.ids.size) return st;
  return { ids, anchor: st.anchor !== null && ids.has(st.anchor) ? st.anchor : null };
}

/** The header check's state: none / some / all of the visible rows. */
export function allState(st: SelectionState, order: readonly string[]): 'none' | 'some' | 'all' {
  let n = 0;
  for (const id of order) if (st.ids.has(id)) n++;
  return n === 0 ? 'none' : n === order.length ? 'all' : 'some';
}
