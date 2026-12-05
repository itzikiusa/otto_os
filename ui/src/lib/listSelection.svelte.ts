// A list's multi-select state (the rules: lib/listSelection.ts). One per list
// pane; pair it with lib/components/side/SelectionBar.svelte in ListPane's
// `selection` snippet and pass each row `checked={sel.active ? sel.has(id) : undefined}`.
//
//   const sel = new ListSelection();
//   onclick={(e) => sel.active ? sel.click(e, row.id, visibleIds) : open(row)}
//   {#snippet bar()}<SelectionBar count={sel.size} total={visibleIds.length} … ondone={() => sel.stop()} />{/snippet}
import {
  EMPTY_SELECTION,
  allState,
  prune,
  selectAll,
  selectionClick,
  toggleId,
  type SelectClick,
  type SelectionState,
} from './listSelection';

export class ListSelection {
  /** Selecting right now (the pane header is the SelectionBar). */
  active = $state(false);
  private st = $state.raw<SelectionState>(EMPTY_SELECTION);

  get ids(): ReadonlySet<string> {
    return this.st.ids;
  }
  get size(): number {
    return this.st.ids.size;
  }
  get anchor(): string | null {
    return this.st.anchor;
  }
  has(id: string): boolean {
    return this.st.ids.has(id);
  }

  /** Enter select mode, optionally with `id` checked (a row's "Select" menu entry). */
  start(id?: string): void {
    this.active = true;
    if (id !== undefined && !this.st.ids.has(id)) this.st = toggleId(this.st, id);
  }
  /** Leave select mode and forget the selection (Done / Esc / after a bulk action). */
  stop(): void {
    this.active = false;
    this.st = EMPTY_SELECTION;
  }
  toggle(id: string): void {
    this.st = toggleId(this.st, id);
  }
  /** A row click while selecting: Shift extends over `order`, anything else toggles. */
  click(e: SelectClick, id: string, order: readonly string[]): void {
    this.st = selectionClick(this.st, e, id, order);
  }
  all(order: readonly string[]): void {
    this.st = selectAll(order);
  }
  clear(): void {
    this.st = EMPTY_SELECTION;
  }
  prune(keep: (id: string) => boolean): void {
    this.st = prune(this.st, keep);
  }
  allState(order: readonly string[]): 'none' | 'some' | 'all' {
    return allState(this.st, order);
  }
}
