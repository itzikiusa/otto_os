// Undo/redo for the visual builder (#159): a bounded stack of JSON snapshots of
// the canvas (cards, joins, clauses). Pure; the component records every change
// it writes and applies what undo/redo hand back.

export class DocHistory {
  private past: string[] = [];
  private future: string[] = [];
  private cur: string | null = null;
  private readonly limit: number;
  constructor(limit = 500) {
    this.limit = limit;
  }

  /** Record the state on screen; a repeat of the current one is ignored (so
   *  re-recording what undo just applied keeps the redo stack). */
  push(json: string): void {
    if (json === this.cur) return;
    if (this.cur !== null) this.past.push(this.cur);
    if (this.past.length > this.limit) this.past.shift();
    this.cur = json;
    this.future = [];
  }

  /** The state to show for undo/redo, or null when there is none. */
  step(action: 'undo' | 'redo'): string | null {
    const [from, to] = action === 'undo' ? [this.past, this.future] : [this.future, this.past];
    const next = from.pop();
    if (next === undefined || this.cur === null) return null;
    to.push(this.cur);
    this.cur = next;
    return next;
  }
}
