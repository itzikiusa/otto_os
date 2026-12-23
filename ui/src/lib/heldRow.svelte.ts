// The rune half of heldRow.ts: one inline editor in a list that refreshes by
// itself. Call during a component's init.
import { untrack } from 'svelte';
import { savedChange, withHeld, type SavedChange } from './heldRow';

export interface EditedRowOptions<T extends { id: string }> {
  rows: () => readonly T[];
  /** The row whose form is open. */
  id: () => string | null;
  /** The part of a row the form edits. */
  text: (row: T) => string;
  /** The person typed something not saved yet (or a save is in flight). */
  dirty: () => boolean;
  /** Nothing typed: fill the form from the newer saved row. */
  refill: (row: T) => void;
  /** Nothing typed and the row is gone: close the form. */
  close: () => void;
}

export interface EditedRow<T> {
  /** The list to show: a row deleted elsewhere stays while its form is open. */
  readonly rows: T[];
  /** What happened to the saved row behind the form. */
  readonly change: SavedChange;
  /** The form now edits the row as it is (after this window saved it). */
  rebase(): void;
}

export function editedRow<T extends { id: string }>(o: EditedRowOptions<T>): EditedRow<T> {
  let base = $state.raw<T | null>(null);
  const take = (): void => {
    const id = o.id();
    base = id ? (untrack(o.rows).find((r) => r.id === id) ?? null) : null;
  };
  $effect.pre(take);
  const held = $derived(base && base.id === o.id() ? base : null);
  const change = $derived(savedChange(o.rows(), held, o.text));
  let before: readonly T[] = [];
  const rows = $derived.by(() => {
    const next = held ? withHeld(o.rows(), [held], before) : [...o.rows()];
    before = next;
    return next;
  });
  $effect(() => {
    if (!change) return;
    void o.rows();
    untrack(() => {
      if (o.dirty()) return;
      const now = o.rows().find((r) => r.id === o.id());
      if (!now) { o.close(); return; }
      base = now;
      o.refill(now);
    });
  });
  return {
    get rows() { return rows; },
    get change() { return change; },
    rebase: () => untrack(take),
  };
}
