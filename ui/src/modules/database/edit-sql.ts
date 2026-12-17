// SQL-engine edit adapter (MySQL / Postgres / ClickHouse): statement parsing
// plus the UPDATE / DELETE / INSERT builders the edit flow used to inline. The
// literal/identifier helpers are exported on their own because ResultsGrid's
// FK navigation and the "WHERE pk IN (…)" copy build predicates with them too.
import type { DbEngine, ObjectDetail } from '../../lib/api/types';
import { backslashEscapes, binaryLiteral, boolLiteral, escapeSqlText, isBinaryType, quoteIdent } from '../../lib/database/sql-dialect.ts';
import { cellStr, compactJson, isComplex, SET_EMPTY, SET_NULL } from './results-format';
import type { DiffLine, EditAdapter, EditCtx, TypedValue } from './edit-types';
import { blobBase64, blobSource, textBlobColumn } from '../../lib/database/blob-text.ts';
import { plural } from '../../lib/plural';

/** Quote a SQL identifier for the active engine — double-quotes for Postgres
 *  (backticks are invalid there), backticks for MySQL/ClickHouse. The rule
 *  lives in `sql-dialect.ts` (shared with the filter chips and the splitter). */
export function qid(engine: DbEngine | null, name: string): string {
  return quoteIdent(engine, name);
}

/** SQL-quote a scalar value typed into the cell editor: numbers bare (when
 * the previous value was numeric), empty → NULL, else 'escaped'. */
export function sqlLiteral(engine: DbEngine | null, raw: string, asNumber: boolean): string {
  if (raw === '' || raw === SET_NULL) return 'NULL';
  if (raw === SET_EMPTY) return "''";
  if (asNumber && /^-?\d+(\.\d+)?$/.test(raw)) return raw;
  return `'${escapeSqlText(raw, backslashEscapes(engine))}'`;
}
/** An integer column type (MySQL `BIGINT UNSIGNED`, Postgres `INT8`,
 *  ClickHouse `Nullable(UInt64)`, …) — never `POINT` / `INTERVAL`. */
export function isIntegerType(typeHint: string | null | undefined): boolean {
  return !!typeHint && /(^|[^a-z])u?(tiny|small|medium|big)?int(eger|[0-9]*)?([^a-z]|$)/i.test(typeHint);
}
/** An integer cell that arrived as its exact decimal STRING: the daemon sends
 *  64-bit values beyond ±(2^53 − 1) as digits, because `JSON.parse` would
 *  round the number — and a rounded key targets a different row. */
export function isExactIntegerCell(v: unknown, typeHint: string | null | undefined): v is string {
  return typeof v === 'string' && /^-?\d+$/.test(v) && isIntegerType(typeHint);
}
/** Whether an edited cell's previous value was numeric (its draft is then
 *  emitted bare) — including an exact-digits 64-bit integer. */
function isNumericCell(v: unknown, typeHint: string | null | undefined): boolean {
  return typeof v === 'number' || isExactIntegerCell(v, typeHint);
}
/** SQL-quote an existing typed value (for WHERE / INSERT values). `typeHint`
 *  is the column's type: an integer column's exact-digits string is emitted
 *  BARE — quoted, MySQL would compare it to the column as a double and match
 *  neighbouring rows. A binary column's base64 cell becomes the engine's
 *  decode of it (`FROM_BASE64('…')`): quoted, the base64 TEXT would be stored
 *  or compared instead of the bytes (a `BINARY(16)` key then matches nothing). */
export function valueLiteral(engine: DbEngine | null, v: unknown, typeHint?: string | null): string {
  if (v === null || v === undefined) return 'NULL';
  if (typeof v === 'number' || typeof v === 'bigint') return String(v);
  if (isExactIntegerCell(v, typeHint)) return v;
  if (typeof v === 'string' && isBinaryType(typeHint)) {
    const bytes = binaryLiteral(engine, v);
    if (bytes) return bytes;
  }
  if (typeof v === 'boolean') return boolLiteral(engine, v);
  if (isComplex(v)) return `'${escapeSqlText(compactJson(v), backslashEscapes(engine))}'`;
  return `'${escapeSqlText(String(v), backslashEscapes(engine))}'`;
}
/** The cell DRAFT a typed value (Vertical editor) parks for a SQL column — the
 *  same raw text the grid's inline input would have produced, so it flows
 *  through `sqlLiteral` unchanged: NULL / '' as the sentinels, booleans as the
 *  engine's literal form (`valueLiteral`'s), everything else as typed. */
export function typedCellDraft(engine: DbEngine | null, tv: TypedValue): string {
  switch (tv.kind) {
    case 'null':
      return SET_NULL;
    case 'bool':
      return boolLiteral(engine, tv.raw === 'true');
    case 'number':
      // Keep integer digits verbatim — `Number()` rounds beyond 2^53.
      // Keep plain decimal digits verbatim — `Number()` rounds past 2^53 and
      // past ~17 significant digits (a DECIMAL(38,20)); exponents go through it.
      return /^\s*-?\d+(\.\d+)?\s*$/.test(tv.raw) ? tv.raw.trim() : String(Number(tv.raw));
    default:
      return tv.raw === '' ? SET_EMPTY : tv.raw;
  }
}
/** Qualified `db.table` (db optional), quoted for the active engine. */
export function tableRef(ctx: EditCtx): string {
  const t = ctx.qid(ctx.target.table);
  return ctx.target.db ? `${ctx.qid(ctx.target.db)}.${t}` : t;
}
/** `\`pk1\` = v1 AND \`pk2\` = v2` targeting one row by its primary key. */
export function whereByPk(ctx: EditCtx, rowIdx: number): string {
  return ctx.target.pkCols
    .map((pk) => {
      const ci = ctx.columns.findIndex((c) => c.name === pk);
      return `${ctx.qid(pk)} = ${valueLiteral(ctx.engine, ctx.liveRows[rowIdx][ci], ctx.columns[ci]?.type_hint)}`;
    })
    .join(' AND ');
}

/** The database/schema a scope node names — mirrors the daemon's `Scope`
 *  parse: a `db:<name>/…` tree path yields its name, a Redis keyspace
 *  (`kdb:N`) is not a database, anything else is a plain name taken verbatim
 *  (so a database literally called `db` keeps its scope). Used for every
 *  engine whose edits need the database a result ran in (SQL and Mongo). */
export function scopeDatabase(node: string | null | undefined): string | null {
  const n = node?.trim();
  if (!n) return null;
  if (n.startsWith('kdb:')) return null;
  if (n.startsWith('db:')) return n.split('/')[0].slice(3).trim() || null;
  return n;
}

/** The columns that identify one row of `table` for edits, all present in
 *  the result: its primary key (composite allowed), else the first unique
 *  index over NOT NULL columns (a Postgres partial `… WHERE …` index does not
 *  qualify) — or why there are none. */
export function editKey(
  detail: Pick<ObjectDetail, 'primary_key' | 'columns' | 'indexes'>,
  cols: readonly { name: string }[],
  table: string,
): { cols: string[]; unique: boolean } | { reason: string } {
  const has = (n: string) => cols.some((c) => c.name === n);
  const pk = detail.primary_key;
  if (pk.length > 0) {
    if (pk.every(has)) return { cols: pk, unique: false };
    return { reason: `Include the primary key ${pk.length > 1 ? 'columns' : 'column'} (${pk.join(', ')}) in your SELECT to enable editing.` };
  }
  const notNull = new Set(detail.columns.filter((c) => !c.nullable).map((c) => c.name));
  const ix = detail.indexes.find((i) =>
    i.unique && i.columns.length > 0 && !(typeof i.definition === 'string' && /\bwhere\b/i.test(i.definition))
    && i.columns.every((n) => notNull.has(n) && has(n)));
  if (ix) return { cols: ix.columns, unique: true };
  return { reason: `“${table}” has no primary key or unique NOT NULL key in this result, so rows can’t be safely targeted for edits.` };
}

const LIT_BS = "'(?:[^'\\\\]|\\\\.|'')*'";
const LIT_STD = "'(?:[^']|'')*'";
const STRIP_COMMENTS_BS_RE = new RegExp(`(${LIT_BS}|"(?:[^"]|"")*"|\`(?:[^\`]|\`\`)*\`)|--[^\\n]*|/\\*[\\s\\S]*?\\*/`, 'g');
const STRIP_COMMENTS_STD_RE = new RegExp(`(${LIT_STD}|"(?:[^"]|"")*"|\`(?:[^\`]|\`\`)*\`)|--[^\\n]*|/\\*[\\s\\S]*?\\*/`, 'g');
const LIT_BS_RE = new RegExp(LIT_BS, 'g');
const LIT_STD_RE = new RegExp(LIT_STD, 'g');
const IDENT_PG = '(?:[A-Za-z_$][\\w$]*|"(?:[^"]|"")+")';
const IDENT_OTHER = '(?:[A-Za-z_$][\\w$]*|`(?:[^`]|``)+`|"(?:[^"]|"")+")';
const SELECT_PG_RE = new RegExp(`^select\\s+(.+?)\\s+from\\s+(${IDENT_PG})(?:\\s*\\.\\s*(${IDENT_PG}))?(?=\\s|$)([\\s\\S]*)$`, 'i');
const SELECT_OTHER_RE = new RegExp(`^select\\s+(.+?)\\s+from\\s+(${IDENT_OTHER})(?:\\s*\\.\\s*(${IDENT_OTHER}))?(?=\\s|$)([\\s\\S]*)$`, 'i');
const DIRECT_PG_RE = new RegExp(`^${IDENT_PG}$`);
const DIRECT_OTHER_RE = new RegExp(`^${IDENT_OTHER}$`);

/** Parse a simple SELECT … FROM <table>. Returns {db, table} or null. */
export function parseSimpleSelect(sql: string, engine: DbEngine | null = null): { db: string | null; table: string } | null {
  // Comments go (strings and quoted names kept as written, C-263); string
  // bodies are blanked for the keyword test, so `'a--b'` or `-- JOIN` count for nothing.
  const bs = backslashEscapes(engine);
  const s = sql
    .replace(bs ? STRIP_COMMENTS_BS_RE : STRIP_COMMENTS_STD_RE, (_m, q) => q ?? ' ')
    .trim().replace(/;\s*$/, '');
  // This is a deliberately small grammar, not a general SQL parser. Editing
  // requires a proven base-column name for BOTH SET and the primary-key WHERE.
  // Aliases, expressions and table modifiers remain read-only.
  if (/;|\bjoin\b|\bgroup\s+by\b|\bunion\b|\bdistinct\b|\bhaving\b/i.test(s.replace(bs ? LIT_BS_RE : LIT_STD_RE, "''"))) return null;
  // A quoted name holds any character but its quote, which it doubles (C-285).
  const isPg = engine === 'postgres';
  const match = s.match(isPg ? SELECT_PG_RE : SELECT_OTHER_RE);
  if (!match) return null;
  const unquote = (v: string) => isPg && !v.startsWith('"')
    ? v.toLowerCase()
    : /^[`"]/.test(v) ? v.slice(1, -1).replaceAll(v[0] + v[0], v[0]) : v;
  const projection = match[1].trim();
  // MySQL's default mode treats "id" as a string literal, whose result
  // column is also named id. Only PostgreSQL proves identifier semantics.
  if (!isPg && projection.includes('"')) return null;
  if (projection !== '*') {
    const names = projection.split(',').map((part) => part.trim());
    const direct = isPg ? DIRECT_PG_RE : DIRECT_OTHER_RE;
    if (!names.every((name) => direct.test(name))) return null;
    if (new Set(names.map((name) => unquote(name).toLowerCase())).size !== names.length) return null;
  }
  // Consume the complete FROM source. A second table, alias, subquery, FINAL,
  // SAMPLE, etc. cannot sneak past a match of only the first table token.
  const tail = match[4].trim();
  if (tail && !/^(?:where\s+|order\s+by\s+|limit\s+|offset\s+)/i.test(tail)) return null;
  return match[3]
    ? { db: unquote(match[2]), table: unquote(match[3]) }
    : { db: null, table: unquote(match[2]) };
}

/** `col = <loaded value>` (or `IS NULL`), or null for a value whose shown
 *  text may not compare equal to what is stored (floats, temporals in a session
 *  time zone, JSON, binary) — those columns stay last-write-wins. */
function loadedGuard(ctx: EditCtx, rowIdx: number, ci: number): string | null {
  const v = ctx.liveRows[rowIdx][ci];
  const c = ctx.columns[ci];
  if (v === null || v === undefined) return `${ctx.qid(c.name)} IS NULL`;
  if (c.binary && textBlobColumn(c) && typeof v === 'string') {
    const loaded = binaryLiteral(ctx.engine, v);
    return loaded ? `${ctx.qid(c.name)} = ${loaded}` : null;
  }
  if (isBinaryType(c.type_hint) || isComplex(v) || (typeof v === 'number' && !Number.isInteger(v))) return null;
  if (/float|double|real|time|date|json|xml|money|geo|point|interval|bit/i.test(c.type_hint ?? '')) return null;
  return `${ctx.qid(c.name)} = ${valueLiteral(ctx.engine, v, c.type_hint)}`;
}

/** Display form of a stored value for a diff line. */
function shown(v: unknown): string {
  return v === null || v === undefined ? 'NULL' : cellStr(v);
}
/** Display form of a parked cell draft (the Set NULL / Set empty sentinels). */
function draftShown(raw: string): string {
  return raw === '' || raw === SET_NULL ? 'NULL' : raw === SET_EMPTY ? "''" : raw;
}

export const sqlAdapter: EditAdapter = {
  target(statement, columnNames = [], ctx = { engine:null, activeDb:null }) {
    const parsed = parseSimpleSelect(statement, ctx.engine);
    if (!parsed || new Set(columnNames.map((name) => name.toLowerCase())).size !== columnNames.length) {
      return {
        target: null,
        reason: 'Editing needs a single-table SELECT of unique, direct columns or * (no aliases or expressions).',
      };
    }
    // `db` stays null when the SQL omits it — EditFlow defaults it from the
    // scope the query RAN in; `pkCols` is filled by the async object_detail lookup.
    return { target: { db: parsed.db, table: parsed.table, pkCols: [] }, reason: null };
  },

  /** ONE statement per pending row — every parked column in a single SET.
   * Multiple rows become a batch (each driver runs statements in order).
   * ClickHouse is excluded because its keys do not enforce uniqueness. */
  buildUpdate(rows, ctx) {
    if (ctx.engine === 'clickhouse') return null; // Sorting keys do not enforce row uniqueness.
    const stmts: string[] = [];
    const undo: string[] = [];
    const stmtRows: number[] = [];
    const diff: DiffLine[] = [];
    for (const { rowIdx, patch } of rows) {
      const entries = [...patch.cells.entries()].sort((a, b) => a[0] - b[0]);
      if (entries.length === 0) continue;
      // The inverse (C-286): the loaded values back, by the same key (key columns are never edited).
      const back = entries.map(([ci]) => `${ctx.qid(ctx.columns[ci].name)} = ${valueLiteral(ctx.engine, ctx.liveRows[rowIdx][ci], ctx.columns[ci].type_hint)}`);
      undo.push(`UPDATE ${tableRef(ctx)} SET ${back.join(', ')} WHERE ${whereByPk(ctx, rowIdx)};`);
      const sets: string[] = [];
      for (const [ci, value] of entries) {
        const col = ctx.columns[ci];
        const old = ctx.liveRows[rowIdx][ci];
        // Only explicitly decoded UTF-8 drafts can cross the binary boundary.
        // Never fall back to quoting base64, or turn an empty BLOB into NULL.
        if (col.binary && (!textBlobColumn(col) || blobSource(old) === null || value === SET_NULL)) return null;
        const literal = col.binary
          ? binaryLiteral(ctx.engine, blobBase64(value === SET_EMPTY ? '' : value))
          : sqlLiteral(ctx.engine, value, isNumericCell(old, col.type_hint));
        if (!literal) return null;
        sets.push(`${ctx.qid(col.name)} = ${literal}`);
      }
      // Each edited column must still hold the loaded value: a row changed
      // since then matches nothing and lands in the "did not match" path,
      // which keeps the draft instead of overwriting the newer value.
      const where = [whereByPk(ctx, rowIdx), ...entries.map(([ci]) => loadedGuard(ctx, rowIdx, ci)).filter(Boolean)].join(' AND ');
      stmts.push(`UPDATE ${tableRef(ctx)} SET ${sets.join(', ')} WHERE ${where};`);
      stmtRows.push(rowIdx);
      for (const [ci, value] of entries) {
        diff.push({
          row: rowIdx,
          path: ctx.columns[ci].name,
          op: 'cell',
          before: ctx.columns[ci].binary ? blobSource(ctx.liveRows[rowIdx][ci])! : shown(ctx.liveRows[rowIdx][ci]),
          after: draftShown(value),
        });
      }
    }
    if (stmts.length === 0) return null;
    return {
      title: 'Review UPDATE',
      sql: stmts.join('\n'),
      diff,
      stmtRows,
      undoSql: undo.join('\n'),
    };
  },

  /** Build a DELETE targeting the given rows (by liveRows index). */
  buildDelete(idxs, ctx) {
    if (ctx.engine === 'clickhouse') return null; // Sorting keys do not enforce row uniqueness.
    if (idxs.length === 0) return null;
    const n = idxs.length;
    const noun = `${plural(n, 'row')}`;
    let where: string;
    if (ctx.target.pkCols.length === 1) {
      const pk = ctx.target.pkCols[0];
      const ci = ctx.columns.findIndex((c) => c.name === pk);
      const list = idxs.map((i) => valueLiteral(ctx.engine, ctx.liveRows[i][ci], ctx.columns[ci]?.type_hint)).join(', ');
      where = `${ctx.qid(pk)} IN (${list})`;
    } else {
      // Composite key: OR a per-row AND of every key column.
      where = idxs.map((i) => `(${whereByPk(ctx, i)})`).join(' OR ');
    }
    const sql = `DELETE FROM ${tableRef(ctx)} WHERE ${where};`;
    return {
      title: `Review DELETE (${noun})`,
      sql,
    };
  },

  /** Each row can have a different set of NULLs. Keep the source index for
   *  type hints (binary, wide integers) and only quote identifiers once. */
  buildInsert(idxs, ctx, options) {
    if (!idxs.length || !ctx.columns.length) return null;
    const ref = tableRef(ctx);
    const names = ctx.columns.map((c) => ctx.qid(c.name));
    const all = names.join(', ');
    return idxs.map((i) => {
      const row = ctx.liveRows[i];
      const cols = options?.omitNulls ? [] as string[] : null;
      const vals: string[] = [];
      ctx.columns.forEach((c, ci) => {
        if (cols && row[ci] === null) return;
        cols?.push(names[ci]);
        vals.push(valueLiteral(ctx.engine, row[ci], c.type_hint));
      });
      if (!vals.length) {
        if (ctx.engine === 'postgres') return `INSERT INTO ${ref} DEFAULT VALUES;`;
        // ClickHouse needs at least one column in VALUES.
        if (ctx.engine === 'clickhouse') return `INSERT INTO ${ref} (${names[0]}) VALUES (DEFAULT);`;
        return `INSERT INTO ${ref} () VALUES ();`;
      }
      return `INSERT INTO ${ref} (${cols?.join(', ') ?? all}) VALUES (${vals.join(', ')});`;
    }).join('\n');
  },

  /** Build an INSERT cloning a row. The engine-filled columns (`ctx.owned`:
   * auto-increment, generated) are left out so they regenerate; without the
   * schema a single PK is assumed to be one. Everything else — a composite or
   * natural key included — is copied for the user to adjust in the review SQL. */
  buildDuplicate(rowIdx, ctx) {
    const omit = ctx.owned ?? new Set(ctx.target.pkCols.length === 1 ? ctx.target.pkCols : []);
    const cols: string[] = [];
    const vals: string[] = [];
    ctx.columns.forEach((c, i) => {
      if (omit.has(c.name)) return; // the engine fills it
      cols.push(ctx.qid(c.name));
      vals.push(valueLiteral(ctx.engine, ctx.liveRows[rowIdx][i], c.type_hint));
    });
    if (!cols.length && ctx.engine === 'postgres') {
      return { title: 'Review INSERT (duplicate row)', sql: `INSERT INTO ${tableRef(ctx)} DEFAULT VALUES;` };
    }
    const sql = `INSERT INTO ${tableRef(ctx)} (${cols.join(', ')}) VALUES (${vals.join(', ')});`;
    return { title: 'Review INSERT (duplicate row)', sql };
  },

  /** `INSERT INTO … VALUES` from a user-typed JSON object (the "Insert
   *  document…" editor): only keys that name a result column are used, in
   *  column order; unknown keys are ignored. Null when nothing matches. */
  buildInsertDoc(doc, ctx) {
    const cols: string[] = [];
    const vals: string[] = [];
    for (const c of ctx.columns) {
      if (!Object.hasOwn(doc, c.name)) continue;
      cols.push(ctx.qid(c.name));
      vals.push(valueLiteral(ctx.engine, doc[c.name], c.type_hint));
    }
    if (cols.length === 0) return null;
    return `INSERT INTO ${tableRef(ctx)} (${cols.join(', ')}) VALUES (${vals.join(', ')});`;
  },

  /** Whole-document save: SET only the columns whose value actually changed.
   *  Null when nothing changed (the caller just closes the editor). */
  buildReplace(rowIdx, doc, ctx) {
    if (ctx.engine === 'clickhouse') return null; // Sorting keys do not enforce row uniqueness.
    const sets: string[] = [];
    const predicates = [whereByPk(ctx, rowIdx)];
    const diff: DiffLine[] = [];
    ctx.columns.forEach((c, i) => {
      if (ctx.target.pkCols.includes(c.name)) return; // key is the row's identity
      if (!Object.hasOwn(doc, c.name)) return;
      const prev = ctx.liveRows[rowIdx]?.[i];
      const next = doc[c.name];
      if (compactJson(prev ?? null) === compactJson(next ?? null)) return;
      sets.push(`${ctx.qid(c.name)} = ${valueLiteral(ctx.engine, next, c.type_hint)}`);
      const guard = loadedGuard(ctx, rowIdx, i);
      if (guard) predicates.push(guard);
      diff.push({ row: rowIdx, path: c.name, op: 'cell', before: shown(prev), after: shown(next) });
    });
    if (sets.length === 0) return null;
    const where = predicates.join(' AND ');
    const sql = `UPDATE ${tableRef(ctx)} SET ${sets.join(', ')} WHERE ${where};`;
    return {
      title: 'Review UPDATE',
      sql,
      diff,
    };
  },
};
