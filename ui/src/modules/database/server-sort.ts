// "Sort on server" for a capped / paged result. The grid's header sort orders
// only the LOADED rows (a 1,000-row page of a million-row table), which reads
// like sorting the table. When the statement on screen is one plain SELECT the
// "Query by value" splicer already parses (`splitStatement`), this rewrites its
// ORDER BY so the server sorts before the LIMIT. Anything else (UNION, INTO,
// several statements, a WITH, a non-identifier column) gets no rewrite — the
// chip then only says it sorted the loaded rows. Pure, so node tests import it.
import type { EngineLike } from '../../lib/database/sql-dialect.ts';
import { quoteIdent } from '../../lib/database/sql-dialect.ts';
import { scanTopLevel, splitStatement, stripSqlComments } from '../../lib/stores/database/statement.ts';

/** Clauses that follow ORDER BY: the new ORDER BY goes before the first. */
const AFTER_ORDER = new Set(['limit', 'settings', 'format']);
/** Clauses the rewrite does not attempt. */
const REFUSE = new Set(['union', 'union all', 'except', 'intersect', 'into', 'prewhere']);

/** `sql` with its top-level ORDER BY replaced by `ORDER BY <column> <dir>`
 *  (then each of `more`, C-218), or null when the statement isn't a single
 *  plain SELECT this can rewrite safely. */
export function withServerOrder(
  sql: string,
  column: string,
  dir: 'asc' | 'desc',
  engine: EngineLike,
  more: readonly { name: string; dir: 'asc' | 'desc' }[] = [],
): string | null {
  if (engine !== 'mysql' && engine !== 'postgres' && engine !== 'clickhouse') return null;
  const keys = [{ name: column, dir }, ...more];
  // A result column ORDER BY can name: a plain identifier (no expression text).
  if (!keys.every((k) => /^[A-Za-z_][A-Za-z0-9_$]*$/.test(k.name))) return null;
  const core = sql.trim().replace(/;\s*$/, '');
  if (!/^select\b/i.test(stripSqlComments(core).trim())) return null;
  // The simple scanner doesn't understand dollar quotes or comments between
  // ORDER and BY. Either could make it cut a literal or emit a second ORDER BY.
  if (engine === 'postgres' && /\$(?:[a-z_]\w*)?\$/i.test(core)) return null;
  if (/\border\s*(?:\/\*|--)/i.test(core)) return null;
  if (!splitStatement(core)) return null;
  const hits = scanTopLevel(core);
  if (hits.some((h) => REFUSE.has(h.kw))) return null;
  const order = `ORDER BY ${keys.map((k) => `${quoteIdent(engine, k.name)} ${k.dir.toUpperCase()}`).join(', ')}`;
  const ob = hits.find((h) => h.kw === 'order by');
  // The scanner matches `order by` with one space only: any other spelling of
  // an existing ORDER BY would be left in place and doubled — refuse instead.
  if (/\border(?! by\b)\s+by\b/i.test(stripSqlComments(core))) return null;
  // OFFSET / FETCH / FOR UPDATE are not scanner keywords: find them at depth 0
  // (strings, comments and parenthesised groups blanked, offsets kept).
  let flat = core.replace(/'(?:[^']|'')*'|"(?:[^"]|"")*"|`[^`]*`|--[^\n]*|\/\*[\s\S]*?\*\//g, (s) => ' '.repeat(s.length));
  for (let prev = ''; prev !== flat; ) [prev, flat] = [flat, flat.replace(/\([^()]*\)/g, (s) => ' '.repeat(s.length))];
  const lockOrPage = [...flat.matchAll(/\s(offset|fetch|for)\b/gi)].map((m) => ({ kw: m[1], idx: m.index + 1 }));
  const after = [...hits, ...lockOrPage]
    .filter((h) => (AFTER_ORDER.has(h.kw) || lockOrPage.includes(h)) && (!ob || h.idx > ob.idx))
    .sort((x, y) => x.idx - y.idx)[0];
  const head = core.slice(0, ob ? ob.idx : after ? after.idx : core.length).trimEnd();
  const tail = after ? core.slice(after.idx).trim() : '';
  return tail ? `${head}\n${order}\n${tail}` : `${head}\n${order}`;
}

/** Whether the editor buffer holds exactly the statement that ran (a trailing
 *  `;` aside) — only then may a rewrite of it replace the whole buffer. */
export function bufferIsRan(buffer: string | null | undefined, ran: string | null | undefined): boolean {
  const norm = (s: string | null | undefined) => (s ?? '').trim().replace(/;\s*$/, '');
  return !!ran && norm(buffer) === norm(ran);
}

/** The rewrite for "Sort on server", only when the editor still holds exactly
 *  the statement on screen (so nothing else in the buffer is replaced) and
 *  every sort column's name is unique in the result. The edit target's key
 *  columns (`pk`) follow as a tie-breaker, so offset pages over tied values
 *  neither repeat nor skip rows (C-191). */
export function serverSortSql(
  buffer: string | null | undefined,
  ran: string | null | undefined,
  columns: readonly { name: string }[],
  col: number,
  dir: 'asc' | 'desc',
  engine: EngineLike,
  then: readonly { col: number; dir: 'asc' | 'desc' }[] = [],
  pk: readonly string[] = [],
): string | null {
  if (!ran || !bufferIsRan(buffer, ran)) return null;
  const names = [col, ...then.map((k) => k.col)].map((c) => columns[c]?.name);
  if (names.some((n) => !n || columns.filter((c) => c.name === n).length !== 1)) return null;
  const ties = pk.filter((k) => !names.includes(k)).map((name) => ({ name, dir }));
  const more = then.map((k, i) => ({ name: names[i + 1]!, dir: k.dir }));
  return withServerOrder(ran, names[0]!, dir, engine, [...more, ...ties]) ?? withServerOrder(ran, names[0]!, dir, engine, more);
}
