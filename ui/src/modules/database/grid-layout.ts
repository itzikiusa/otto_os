// Column layout remembered per TABLE (C-189): order, pinned columns, widths and
// hidden columns of a plain single-table SELECT, keyed by connection + db.table
// and kept in localStorage — the most recent LAYOUT_CAP tables only. An ad-hoc
// query (join, expression, Mongo, Redis) gets no key and keeps the per-tab,
// in-memory layout.
import { safeJsonParseArray } from '../../lib/safeJson.ts';
import type { DbEngine } from '../../lib/api/types';
import { parseSimpleSelect, scopeDatabase } from './edit-sql';

export interface GridLayout {
  order?: string[];
  pinned?: string[];
  widths?: Record<string, number>;
  hidden?: string[];
}
const STORE = 'otto.db.gridLayout';
export const LAYOUT_CAP = 100;

/** `table:` + connection + db.table, or null when the statement isn't a plain table view. */
export function tableLayoutKey(
  conn: string | null | undefined,
  statement: string | null | undefined,
  engine: DbEngine | null,
  ranNode: string | null | undefined,
): string | null {
  const t = conn && statement ? parseSimpleSelect(statement, engine) : null;
  return t ? `table:${conn}\u0001${t.db ?? scopeDatabase(ranNode) ?? ''}.${t.table}` : null;
}

function load(store: Storage): [string, GridLayout][] {
  try {
    return safeJsonParseArray<[string, GridLayout]>(store.getItem(STORE), []);
  } catch {
    return [];
  }
}

export function readLayout(key: string, store: Storage = localStorage): GridLayout | null {
  return load(store).find(([k]) => k === key)?.[1] ?? null;
}

/** Merge `patch` into the table's layout and make it the most recent; the
 *  oldest tables past LAYOUT_CAP are dropped. */
export function writeLayout(key: string, patch: GridLayout, store: Storage = localStorage): void {
  const all = load(store);
  const prev = all.find(([k]) => k === key)?.[1] ?? {};
  const next = [...all.filter(([k]) => k !== key), [key, { ...prev, ...patch }] as [string, GridLayout]].slice(-LAYOUT_CAP);
  try {
    store.setItem(STORE, JSON.stringify(next));
  } catch {
    /* storage full or unavailable: the layout stays in memory only */
  }
}

/** A saved layout on this result's columns (`names`): the saved order first
 *  (names that still exist), then columns added since; pins and widths by index. */
export function layoutState(saved: GridLayout | null, names: readonly string[]): { order: number[]; pinned: number[]; widths: Record<number, number> } {
  const at = (n: string) => names.indexOf(n);
  const known = (saved?.order ?? []).map(at).filter((i) => i >= 0);
  return {
    order: [...known, ...names.map((_n, i) => i).filter((i) => !known.includes(i))],
    pinned: (saved?.pinned ?? []).map(at).filter((i) => i >= 0),
    widths: Object.fromEntries(Object.entries(saved?.widths ?? {}).filter(([n]) => at(n) >= 0).map(([n, w]) => [at(n), w])),
  };
}

/** The grid's layout by column name, for `writeLayout`. */
export function layoutOf(names: readonly string[], order: number[], pinned: number[], widths: Record<number, number>): GridLayout {
  return {
    order: order.map((i) => names[i]),
    pinned: pinned.map((i) => names[i]),
    widths: Object.fromEntries(Object.entries(widths).map(([i, w]) => [names[Number(i)], w])),
  };
}
