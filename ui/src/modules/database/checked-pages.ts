import type { QueryResult } from '../../lib/api/types';
import { pkIndexes, rowKey } from './pending-carry.ts';

// Keep identities only, never outgoing rows, and only for a page transition.
// The visible page is the sole selection used by copy, review and edit actions.
export class CheckedPages {
  private pages = new Map<number, Set<string>>();
  private scope = '';
  private offset = -1;
  private key = '';

  move(scope: string, offset: number, from: QueryResult | null, to: QueryResult | null,
       primary: string[], checked: ReadonlySet<number>) {
    const next = new Set<number>();
    const old = this.offset;
    const key = JSON.stringify(primary);
    this.offset = offset;
    const reset = !scope || scope !== this.scope || old === offset || (this.key && key !== this.key);
    this.key = primary.length ? key : '';
    this.scope = scope;
    const indexes = pkIndexes(to?.columns, primary);
    if (reset || !from || !to || from.masked || to.masked || from.cells_truncated || to.cells_truncated ||
        !indexes || new Set(to.columns.map(c => c.name)).size !== to.columns.length) {
      this.pages.clear();
      return next;
    }
    const identity = (row: unknown[]) => {
      if (indexes.some(i => row[i] == null || typeof row[i] === 'object')) return null;
      const id = rowKey(row, indexes);
      return id.length <= 512 ? id : null;
    };
    this.pages.delete(old);
    if (checked.size > 0 && checked.size <= 500) {
      const ids = new Set<string>();
      const duplicates = new Set<string>();
      for (const i of checked) {
        const id = from.rows[i] && identity(from.rows[i]);
        if (id) ids.add(id);
      }
      for (const row of from.rows) {
        const id = identity(row);
        if (!id || !ids.has(id)) continue;
        if (duplicates.has(id)) ids.delete(id);
        else duplicates.add(id);
      }
      this.pages.set(old, ids);
      if (this.pages.size > 8) this.pages.delete(this.pages.keys().next().value!);
    }
    const saved = this.pages.get(offset);
    if (saved?.size) {
      const matches = new Map<string,number>();
      to.rows.forEach((row,i) => {
        const id = identity(row);
        if (id && saved.has(id)) matches.set(id, matches.has(id) ? -1 : i);
      });
      for (const i of matches.values()) if (i >= 0) next.add(i);
    }
    return next;
  }
}
