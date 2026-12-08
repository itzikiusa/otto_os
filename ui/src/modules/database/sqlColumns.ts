// Columns of the tables a statement names, asked of the daemon's completion
// (and its metadata cache): the hover card on a table name (C-136) and
// "Expand * into columns" (C-135).
import type { EditorView, Tooltip } from '@codemirror/view';
import { database } from '../../lib/stores/database.svelte';
import { statementRangeAtCursor } from '../../lib/database/sql-util';
import type { SplitMode } from '../../lib/database/sql-dialect';

const NOT_ALIAS = new Set(['on', 'using', 'where', 'join', 'left', 'right', 'inner', 'outer', 'full', 'cross', 'natural', 'group', 'order', 'limit', 'having', 'union', 'window', 'qualify', 'offset', 'fetch', 'for', 'except', 'intersect', 'prewhere', 'final', 'sample', 'settings', 'format', 'set', 'values']);
const TABLE_RE = /\b(?:from|join)\s+((?:[`"]?[\w$]+[`"]?\.)?[`"]?[\w$]+[`"]?)(?:\s+(?:as\s+)?([A-Za-z_][\w$]*))?/gi;
export const STAR_RE = /^\s*select\s+(?:distinct\s+)?\*(?=\s|,|$)/i;

/** The FROM / JOIN tables of one statement with their aliases (best effort). */
export function fromTables(sql: string): { table: string; alias: string | null }[] {
  return [...sql.matchAll(TABLE_RE)].map((m) => ({ table: m[1], alias: m[2] && !NOT_ALIAS.has(m[2].toLowerCase()) ? m[2] : null }));
}

/** `sql` with its leading `SELECT *` replaced by the columns; qualified by
 *  alias (or table) when there are several tables. Null when a table's columns
 *  are unknown. */
export function expandStar(sql: string, tables: { table: string; alias: string | null; columns: string[] }[]): string | null {
  const m = STAR_RE.exec(sql);
  if (!m || !tables.length || tables.some((t) => !t.columns.length)) return null;
  const list = tables.flatMap((t) => t.columns.map((c) => (tables.length > 1 ? `${t.alias ?? t.table}.${c}` : c)));
  return sql.slice(0, m.index + m[0].length - 1) + list.join(', ') + sql.slice(m.index + m[0].length);
}

/** A table's columns with their completion detail ("bigint · PK"). */
export async function columnsOf(table: string): Promise<{ name: string; detail: string | null }[]> {
  const { items } = await database.complete('SELECT t__.', ` FROM ${table} t__`);
  return items.filter((i) => i.kind === 'column' || i.kind === 'field').map((i) => ({ name: i.label, detail: i.detail ?? null }));
}

/** The statement at `cursor` with its `SELECT *` expanded, as a buffer range. */
export async function expandStarAt(sql: string, cursor: number, mode: SplitMode): Promise<{ from: number; to: number; text: string } | null> {
  const r = statementRangeAtCursor(sql, cursor, mode);
  if (!r || !STAR_RE.test(r.text)) return null;
  const tables = await Promise.all(fromTables(r.text).map(async (t) => ({ ...t, columns: (await columnsOf(t.table)).map((c) => c.name) })));
  const text = expandStar(r.text, tables);
  return text === null ? null : { from: r.from, to: r.to, text };
}

/** Hover a table name of the statement under the pointer: its columns. */
export async function tableHover(view: EditorView, pos: number): Promise<Tooltip | null> {
  const word = database.capabilities?.sql ? view.state.wordAt(pos) : null;
  if (!word) return null;
  const name = view.state.sliceDoc(word.from, word.to).toLowerCase();
  const stmt = statementRangeAtCursor(view.state.doc.toString(), pos)?.text ?? '';
  const t = fromTables(stmt).find((x) => x.table.replace(/[`"]/g, '').split('.').pop()!.toLowerCase() === name);
  const cols = t ? await columnsOf(t.table) : [];
  if (!cols.length) return null;
  return {
    pos: word.from,
    end: word.to,
    above: true,
    create: () => {
      const dom = document.createElement('div');
      dom.setAttribute('data-testid', 'db-table-hover');
      dom.style.cssText = 'max-height:240px;overflow:auto;white-space:pre;padding:6px 8px;font-size:var(--fs-xs);font-family:var(--font-mono)';
      dom.textContent = cols.map((c) => (c.detail ? `${c.name} · ${c.detail}` : c.name)).join('\n');
      return { dom };
    },
  };
}
