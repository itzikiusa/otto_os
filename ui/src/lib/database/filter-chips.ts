// Quick-filter chips: the value model (`FilterVal` / `FilterCond`), how a
// clicked cell becomes a value, how a chip renders as SQL for the active
// engine, and how a chip matches a cell client-side. Extracted from the
// database store (which re-exports everything here) so it is unit-testable and
// so the SQL rendering goes through the ONE dialect module (`sql-dialect.ts`)
// shared with the edit builders and "Query by value".
import { bsonScalar } from '../jsonTree/bson.ts';
import { boolLiteral, quoteIdent, stringLiteral, type EngineLike } from './sql-dialect.ts';

/** A single value in a column filter condition. */
export interface FilterVal {
  /** Literal text (already SQL-unquoted); rendered quoted unless `numeric`. */
  raw: string;
  numeric: boolean;
  isNull: boolean;
  /** Set when the value came from a BOOLEAN cell: renders as the engine's
   *  boolean literal (TRUE/FALSE on Postgres, 1/0 elsewhere) and matches cells
   *  by value, not text. `raw` is then `'true'` / `'false'` (the cell's text).
   *  Absent on chips persisted before it existed (those carry `'1'`/`'0'`). */
  bool?: boolean;
}
/**
 * A quick-filter condition. `col` conditions group all values for one column +
 * direction so repeated equals collapse into IN / NOT IN. `raw` preserves a
 * pre-existing hand-written WHERE as a removable chip.
 */
export type FilterCond =
  | { kind: 'col'; column: string; op: 'in' | 'not_in'; values: FilterVal[] }
  | { kind: 'raw'; text: string };

/** Derive a filter value from a result cell value. */
export function toFilterVal(value: unknown): FilterVal {
  if (value === null || value === undefined) return { raw: 'NULL', numeric: false, isNull: true };
  if (typeof value === 'number' || typeof value === 'bigint')
    return { raw: String(value), numeric: true, isNull: false };
  if (typeof value === 'boolean') return { raw: String(value), numeric: false, isNull: false, bool: value };
  if (typeof value === 'object') {
    // A BSON sentinel filters by its display form (ObjectId("…")/ISODate("…")),
    // matching how the cell renders, so a "Filter: _id = …" actually narrows.
    const b = bsonScalar(value);
    if (b !== null) return { raw: b, numeric: false, isNull: false };
    return { raw: JSON.stringify(value), numeric: false, isNull: false };
  }
  return { raw: String(value), numeric: false, isNull: false };
}

const NUM_TYPE_RE =
  /^(?:nullable\()?\s*(?:u?int\d*|(?:tiny|small|medium|big)?int(?:eger)?|serial|bigserial|smallserial|dec(?:imal)?|numeric|number|float\d*|double(?: precision)?|real|money|decimal\d*)\b/i;
/** Whether an engine type hint names a numeric column (int4, DECIMAL(10,2), Nullable(UInt64)…). */
export function isNumericType(typeHint: string): boolean {
  return NUM_TYPE_RE.test(typeHint.trim());
}

/** Parse a value typed into the filter bar (NULL → IS NULL). Digits stay a bare
 *  number only on a numeric column, or — type unknown — without a leading zero:
 *  `00123` on a VARCHAR zip is a string, never `= 00123`. */
export function parseFilterValText(text: string, typeHint?: string | null): FilterVal {
  const t = text.trim();
  if (t.toUpperCase() === 'NULL') return { raw: 'NULL', numeric: false, isNull: true };
  if (/^-?\d+(\.\d+)?$/.test(t) && (typeHint ? isNumericType(typeHint) : !/^-?0\d/.test(t))) return { raw: t, numeric: true, isNull: false };
  return { raw: text, numeric: false, isNull: false };
}

function quoteFilterVal(v: FilterVal, engine: EngineLike): string {
  if (typeof v.bool === 'boolean') return boolLiteral(engine, v.bool);
  if (v.numeric) return v.raw;
  return stringLiteral(engine, v.raw);
}

/** Render one filter condition as a SQL boolean expression for `engine` (empty
 * when it has no usable values). Equals collapse to `IN`; NULLs become
 * `IS [NOT] NULL`. Identifier quoting, string escaping and boolean literals
 * follow the engine (`sql-dialect.ts`); no engine = MySQL style (labels). */
export function condToSql(c: FilterCond, engine: EngineLike = null): string {
  // Chips are joined with AND: a hand-written `a = 1 OR a = 2` must stay one group.
  if (c.kind === 'raw') return oneGroup(c.text.trim()) ? c.text.trim() : `(${c.text.trim()})`;
  const col = quoteIdent(engine, c.column);
  const quote = (v: FilterVal): string => quoteFilterVal(v, engine);
  const nonNull = c.values.filter((v) => !v.isNull);
  const hasNull = c.values.some((v) => v.isNull);
  const parts: string[] = [];
  if (c.op === 'in') {
    if (nonNull.length === 1) parts.push(`${col} = ${quote(nonNull[0])}`);
    else if (nonNull.length > 1) parts.push(`${col} IN (${nonNull.map(quote).join(', ')})`);
    if (hasNull) parts.push(`${col} IS NULL`);
    if (parts.length === 0) return '';
    return parts.length > 1 ? `(${parts.join(' OR ')})` : parts[0];
  } else {
    if (nonNull.length === 1) parts.push(`${col} <> ${quote(nonNull[0])}`);
    else if (nonNull.length > 1) parts.push(`${col} NOT IN (${nonNull.map(quote).join(', ')})`);
    if (hasNull) parts.push(`${col} IS NOT NULL`);
    // SQL drops NULL rows from <> / NOT IN; keep them, as the grid's preview does.
    if (hasNull || parts.length === 0) return parts.join(' AND ');
    return `(${parts[0]} OR ${col} IS NULL)`;
  }
}

/** Whether `t` is already one parenthesised group: `(…)` whose first `(` closes at the end. */
function oneGroup(t: string): boolean {
  let depth = 0;
  for (let i = 0; i < t.length; i++) {
    if (t[i] === '(') depth++;
    else if (t[i] === ')' && --depth === 0) return i === t.length - 1 && t[0] === '(';
  }
  return false;
}

/** A column chip compiled for the grid's client-side narrowing: Set lookups,
 *  so filtering 100k loaded rows never re-scans the chip's values per row. */
export interface CompiledChip {
  ci: number;
  op: 'in' | 'not_in';
  hasNull: boolean;
  bools: Set<boolean>;
  strVals: Set<string>;
}

/** Compile a column chip whose column sits at result index `ci`. */
export function compileChip(c: Extract<FilterCond, { kind: 'col' }>, ci: number): CompiledChip {
  const out: CompiledChip = { ci, op: c.op, hasNull: false, bools: new Set(), strVals: new Set() };
  for (const v of c.values) {
    if (v.isNull) out.hasNull = true;
    else if (typeof v.bool === 'boolean') out.bools.add(v.bool);
    else out.strVals.add(v.raw);
  }
  return out;
}

/** Whether a loaded row passes every compiled chip — the same rows the chip's
 *  SQL (`condToSql`) returns on Run. `text` is the grid's `cellStr`. */
export function chipsMatch(row: unknown[], chips: readonly CompiledChip[], text: (v: unknown) => string): boolean {
  for (const c of chips) {
    const cell = row[c.ci];
    let inSet = false;
    if (cell === null || cell === undefined) {
      inSet = c.hasNull;
    } else if (c.bools.size > 0 && typeof cell === 'boolean' && c.bools.has(cell)) {
      inSet = true;
    } else if (c.bools.size > 0 && typeof cell === 'number' && (cell === 0 || cell === 1) && c.bools.has(cell === 1)) {
      inSet = true;
    } else if (c.strVals.size > 0 && c.strVals.has(text(cell))) {
      inSet = true;
    } else if (c.bools.size > 0 && typeof cell === 'string') {
      const lc = cell.toLowerCase();
      inSet = ((lc === 'true' || lc === '1') && c.bools.has(true)) || ((lc === 'false' || lc === '0') && c.bools.has(false));
    }
    if (c.op === 'in' ? !inSet : inSet) return false;
  }
  return true;
}

/** Whether a result cell matches a chip value client-side (the grid narrows
 *  the loaded rows before the rewritten query is re-run). `text` is the
 *  grid's display stringifier (`cellStr`). A boolean value matches by VALUE —
 *  its text is `'true'`, never the `'1'` an older chip carried. */
export function filterValMatches(cell: unknown, val: FilterVal, text: (v: unknown) => string): boolean {
  if (val.isNull) return cell === null || cell === undefined;
  if (cell === null || cell === undefined) return false;
  if (typeof val.bool === 'boolean') return cell === val.bool || (typeof cell !== 'boolean' && text(cell) === val.raw);
  return text(cell) === val.raw;
}
