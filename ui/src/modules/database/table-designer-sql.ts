// The Table Designer's ALTER generators (`TableDesigner.svelte` is the UI):
// diff the edited column rows against the table's original columns and emit
// engine-correct DDL for the user to review in a query tab. MySQL uses
// CHANGE COLUMN clauses in one ALTER, Postgres a sequence of standard ALTER
// statements (RENAME / ALTER COLUMN TYPE / SET-DROP NOT NULL / SET DEFAULT),
// ClickHouse RENAME/MODIFY COLUMN (no FKs; nullability lives in the type).
//
// Pure (quoting comes from the ONE dialect module) so node:test runs it
// directly — unit/dbTableDesigner.test.ts.
import type { DbColumnDef } from '../../lib/api/types';
import { quoteIdent, stringLiteral, type EngineLike } from '../../lib/database/sql-dialect.ts';

export interface DesignerRow {
  orig: string | null; // existing column name, or null for a new column
  name: string;
  type: string;
  notNull: boolean;
  /** The DEFAULT as SQL text (a literal or an expression), '' = no default. */
  def: string;
  /** `def` as seeded from the original column — what "unchanged" compares to. */
  origDef: string;
  drop: boolean;
}

// New indexes / foreign keys to ADD (the designer adds — it doesn't edit
// existing index/FK metadata, which isn't passed in).
export interface DesignerIndex {
  name: string;
  cols: string; // comma-separated column names
  unique: boolean;
}
export interface DesignerFk {
  name: string;
  cols: string; // comma-separated local columns
  refTable: string;
  refCols: string; // comma-separated referenced columns
}

export interface DesignerInput {
  engine: EngineLike;
  /** The quoted, schema-qualified table reference. */
  tableRef: string;
  /** The table's original columns (as `object_detail` returned them). */
  columns: DbColumnDef[];
  rows: DesignerRow[];
  indexes: DesignerIndex[];
  fks: DesignerFk[];
}

const NUMERIC_TYPE = /^(?:tiny|small|medium|big)?int|^(?:integer|decimal|numeric|float|double|real|bit|bool|boolean|year)\b/i;
const NUMBER = /^-?(?:\d+(?:\.\d*)?|\.\d+)(?:e[-+]?\d+)?$/i;
const NOW_FN = /^(?:current_timestamp|now|localtime|localtimestamp)(?:\(\d*\))?$/i;
const STRING_TYPE = /char|text|enum|set\(/i;

/** A MySQL generated column (`extra` = `VIRTUAL GENERATED` / `STORED GENERATED`):
 *  its expression is not in the metadata, so CHANGE COLUMN cannot restate it —
 *  the designer only renames it (RENAME COLUMN) and keeps type / NN / default read-only. */
export const isGenerated = (engine: EngineLike, c: DbColumnDef | undefined): boolean =>
  engine === 'mysql' && /\b(?:VIRTUAL|STORED) GENERATED\b/i.test(c?.extra ?? '');

/**
 * The editable DEFAULT text for an existing column, as SQL. Postgres and
 * ClickHouse report the default as an expression already (`'x'::text`,
 * `now()`), so it is used verbatim. MySQL's `information_schema.column_default`
 * is the UNQUOTED value (`pending` for `DEFAULT 'pending'`, an empty string for
 * `DEFAULT ''`, `uuid()` for an expression default) — re-emitting it verbatim
 * is a syntax error (or, for `''`, silently drops the default), so it becomes a
 * literal here: numbers / bit values stay bare, CURRENT_TIMESTAMP stays bare,
 * other DEFAULT_GENERATED expressions are parenthesised, everything else is a
 * string literal (which keeps `''` as a real, non-empty default text).
 */
export function seedDefault(engine: EngineLike, c: DbColumnDef): string {
  const d = c.default;
  if (d == null) return '';
  if (engine !== 'mysql') return d;
  if (NOW_FN.test(d.trim())) return d.trim();
  if (/DEFAULT_GENERATED/i.test(c.extra ?? '')) return `(${d})`;
  if (NUMERIC_TYPE.test(c.data_type) && (NUMBER.test(d) || /^b'[01]*'$/i.test(d))) return d;
  return stringLiteral('mysql', d);
}

/** Editable rows seeded from the table's columns. */
export function rowsFromColumns(engine: EngineLike, cols: DbColumnDef[]): DesignerRow[] {
  return cols.map((c) => {
    const def = seedDefault(engine, c);
    return {
      orig: c.name,
      name: c.name,
      type: c.data_type,
      notNull: !c.nullable,
      def,
      origDef: def,
      drop: false,
    };
  });
}

/** A blank new-column row. */
export function newRow(): DesignerRow {
  return { orig: null, name: '', type: 'VARCHAR(255)', notNull: false, def: '', origDef: '', drop: false };
}

interface RowDiff {
  r: DesignerRow;
  orig: DbColumnDef;
  renamed: boolean;
  typeChanged: boolean;
  nullChanged: boolean;
  defChanged: boolean;
}

/** Generate the engine-correct ALTER SQL ('' when nothing changed). */
export function designerSql(input: DesignerInput): string {
  const { engine, tableRef, columns, rows, indexes, fks } = input;
  const isClickhouse = engine === 'clickhouse';
  const qi = (s: string): string => quoteIdent(engine, s);
  /** Quote a comma-separated identifier list: `a, b ` → `` `a`, `b` ``. */
  const quoteCols = (csv: string): string =>
    csv
      .split(',')
      .map((c) => c.trim())
      .filter(Boolean)
      .map(qi)
      .join(', ');

  function colDef(r: DesignerRow, orig: DbColumnDef | null): string {
    let s = `${qi(r.name)} ${r.type}`;
    if (engine === 'mysql' && orig?.collation && /^\w+$/.test(orig.collation) && STRING_TYPE.test(r.type) && !/\bcollate\b/i.test(r.type)) {
      // CHANGE COLUMN restates the whole column: without its collation a
      // rename silently re-collates it to the table default (which changes
      // uniqueness / comparisons and rewrites the table). The collation names
      // its character set, so COLLATE alone carries both.
      s += ` COLLATE ${orig.collation}`;
    }
    if (!isClickhouse) s += r.notNull ? ' NOT NULL' : ' NULL';
    if (r.def.trim() !== '') s += ` DEFAULT ${r.def.trim()}`;
    if (engine === 'mysql' && orig) {
      // CHANGE COLUMN replaces the WHOLE definition — without re-stating the
      // original attributes a rename silently drops AUTO_INCREMENT /
      // ON UPDATE CURRENT_TIMESTAMP and the comment. (DEFAULT_GENERATED is
      // information_schema bookkeeping, not valid DDL.)
      const extra = (orig.extra ?? '').replace(/DEFAULT_GENERATED/gi, '').trim();
      if (extra) s += ` ${extra}`;
      if (orig.comment) s += ` COMMENT ${stringLiteral('mysql', orig.comment)}`;
    }
    return s;
  }

  /** Diff one edited row against its original column (null = unchanged). */
  function diffRow(r: DesignerRow): RowDiff | null {
    const orig = columns.find((c) => c.name === r.orig);
    if (!orig || !r.name.trim() || !r.type.trim()) return null;
    const d: RowDiff = {
      r,
      orig,
      renamed: r.name !== r.orig,
      typeChanged: r.type !== orig.data_type,
      nullChanged: r.notNull === orig.nullable,
      defChanged: r.def !== r.origDef,
    };
    return d.renamed || d.typeChanged || d.nullChanged || d.defChanged ? d : null;
  }

  /** MySQL: one ALTER with comma-separated clauses (CHANGE COLUMN carries all). */
  function mysqlSql(): string {
    const parts: string[] = [];
    for (const r of rows) {
      if (r.orig === null) {
        if (!r.drop && r.name.trim() && r.type.trim()) parts.push(`ADD COLUMN ${colDef(r, null)}`);
        continue;
      }
      if (r.drop) {
        parts.push(`DROP COLUMN ${qi(r.orig)}`);
        continue;
      }
      const d = diffRow(r);
      if (d && isGenerated(engine, d.orig)) {
        if (d.renamed) parts.push(`RENAME COLUMN ${qi(r.orig)} TO ${qi(r.name)}`);
      } else if (d) parts.push(`CHANGE COLUMN ${qi(r.orig)} ${colDef(r, d.orig)}`);
    }
    // New indexes: ADD [UNIQUE] INDEX [name] (cols).
    for (const ix of indexes) {
      const cols = quoteCols(ix.cols);
      if (!cols) continue;
      const kw = ix.unique ? 'UNIQUE INDEX' : 'INDEX';
      const named = ix.name.trim() ? `${qi(ix.name.trim())} ` : '';
      parts.push(`ADD ${kw} ${named}(${cols})`);
    }
    // New foreign keys: ADD [CONSTRAINT name] FOREIGN KEY (cols) REFERENCES t (refcols).
    for (const fk of fks) {
      const cols = quoteCols(fk.cols);
      const refCols = quoteCols(fk.refCols);
      if (!cols || !fk.refTable.trim() || !refCols) continue;
      const named = fk.name.trim() ? `CONSTRAINT ${qi(fk.name.trim())} ` : '';
      parts.push(`ADD ${named}FOREIGN KEY (${cols}) REFERENCES ${qi(fk.refTable.trim())} (${refCols})`);
    }
    return parts.length ? `ALTER TABLE ${tableRef}\n  ${parts.join(',\n  ')};` : '';
  }

  /** Postgres: standard SQL has no CHANGE COLUMN — each change is its own
   *  ALTER statement (rename first, then the rest address the new name). */
  function postgresSql(): string {
    const stmts: string[] = [];
    const alter = (clause: string): void => {
      stmts.push(`ALTER TABLE ${tableRef} ${clause};`);
    };
    for (const r of rows) {
      if (r.orig === null) {
        if (!r.drop && r.name.trim() && r.type.trim()) alter(`ADD COLUMN ${colDef(r, null)}`);
        continue;
      }
      if (r.drop) {
        alter(`DROP COLUMN ${qi(r.orig)}`);
        continue;
      }
      const d = diffRow(r);
      if (!d) continue;
      if (d.renamed) alter(`RENAME COLUMN ${qi(r.orig)} TO ${qi(r.name)}`);
      const col = qi(r.name);
      if (d.typeChanged) {
        // One statement: the old default may not cast to the new type, so it is
        // dropped and re-set around the TYPE … USING (a failure leaves it intact).
        const def = r.def.trim();
        const clauses = [
          ...(r.origDef.trim() ? [`ALTER COLUMN ${col} DROP DEFAULT`] : []),
          `ALTER COLUMN ${col} TYPE ${r.type} USING ${col}::${r.type}`,
          ...(def ? [`ALTER COLUMN ${col} SET DEFAULT ${def}`] : []),
        ];
        alter(clauses.join(', '));
      }
      if (d.nullChanged) alter(`ALTER COLUMN ${col} ${r.notNull ? 'SET' : 'DROP'} NOT NULL`);
      if (d.defChanged && !d.typeChanged) {
        alter(
          r.def.trim() !== ''
            ? `ALTER COLUMN ${col} SET DEFAULT ${r.def.trim()}`
            : `ALTER COLUMN ${col} DROP DEFAULT`,
        );
      }
    }
    for (const ix of indexes) {
      const cols = quoteCols(ix.cols);
      if (!cols) continue;
      const named = ix.name.trim() ? `${qi(ix.name.trim())} ` : '';
      stmts.push(`CREATE ${ix.unique ? 'UNIQUE ' : ''}INDEX ${named}ON ${tableRef} (${cols});`);
    }
    for (const fk of fks) {
      const cols = quoteCols(fk.cols);
      const refCols = quoteCols(fk.refCols);
      if (!cols || !fk.refTable.trim() || !refCols) continue;
      const named = fk.name.trim() ? `CONSTRAINT ${qi(fk.name.trim())} ` : '';
      alter(`ADD ${named}FOREIGN KEY (${cols}) REFERENCES ${qi(fk.refTable.trim())} (${refCols})`);
    }
    return stmts.join('\n');
  }

  /** ClickHouse: RENAME COLUMN + MODIFY COLUMN clauses; nullability is part of
   *  the type (`Nullable(T)`), FKs don't exist, indexes need a skipping TYPE. */
  function clickhouseSql(): string {
    const parts: string[] = [];
    for (const r of rows) {
      if (r.orig === null) {
        if (!r.drop && r.name.trim() && r.type.trim()) parts.push(`ADD COLUMN ${colDef(r, null)}`);
        continue;
      }
      if (r.drop) {
        parts.push(`DROP COLUMN ${qi(r.orig)}`);
        continue;
      }
      const d = diffRow(r);
      if (!d) continue;
      if (d.renamed) parts.push(`RENAME COLUMN ${qi(r.orig)} TO ${qi(r.name)}`);
      // MODIFY changes only what it names: an emptied default needs REMOVE DEFAULT.
      const removeDef = d.defChanged && !r.def.trim() && r.origDef.trim() !== '';
      if (d.typeChanged || (d.defChanged && !removeDef)) parts.push(`MODIFY COLUMN ${colDef(r, d.orig)}`);
      if (removeDef) parts.push(`MODIFY COLUMN ${qi(r.name)} REMOVE DEFAULT`);
    }
    return parts.length ? `ALTER TABLE ${tableRef}\n  ${parts.join(',\n  ')};` : '';
  }

  if (engine === 'postgres') return postgresSql();
  if (engine === 'clickhouse') return clickhouseSql();
  return mysqlSql();
}


// ── Index edits (StructureView's index builder) ─────────────────────────────

/** Split a Postgres `pg_get_indexdef` text into its key list and what follows
 *  it before WHERE (INCLUDE / NULLS NOT DISTINCT / WITH / TABLESPACE); null when
 *  the text is not that shape. Parens and quotes are balanced by hand. */
function pgDefParts(def: string): { keys: string[]; rest: string } | null {
  const using = /\sUSING\s+\w+\s*\(/i.exec(def);
  if (!using) return null;
  const keys: string[] = [];
  let depth = 1;
  let quote = '';
  let start = using.index + using[0].length;
  let i = start;
  for (; i < def.length && depth > 0; i++) {
    const ch = def[i];
    if (quote) {
      if (ch === quote) quote = '';
    } else if (ch === '"' || ch === "'") quote = ch;
    else if (ch === '(') depth++;
    else if (ch === ')') depth--;
    else if (ch === ',' && depth === 1) {
      keys.push(def.slice(start, i).trim());
      start = i + 1;
    }
  }
  if (depth !== 0) return null;
  keys.push(def.slice(start, i - 1).trim());
  return { keys, rest: def.slice(i).split(/\sWHERE\s/i)[0].trim() };
}

/** True when a Postgres index has parts a plain column list cannot carry:
 *  expression keys, DESC / NULLS ordering, an opclass or COLLATE, INCLUDE,
 *  NULLS NOT DISTINCT, WITH (…) or TABLESPACE. */
export function pgIndexHasExtras(def: string): boolean {
  const p = pgDefParts(def);
  return !p || p.rest !== '' || p.keys.some((k) => !/^(?:"(?:[^"]|"")+"|[a-z_][a-z0-9_$]*)$/.test(k));
}

/** Recreate a Postgres index from its `pg_get_indexdef` text under a new name
 *  / UNIQUE, keeping every other part verbatim; null when it is not that shape. */
export function pgIndexFromDef(def: string, nameSql: string, unique: boolean): string | null {
  const t = def.trim().replace(/;$/, '');
  const m = /^CREATE (?:UNIQUE )?INDEX (?:"(?:[^"]|"")+"|\S+) ON /i.exec(t);
  return m ? `CREATE ${unique ? 'UNIQUE ' : ''}INDEX ${nameSql} ON ${t.slice(m[0].length)};` : null;
}

export interface IndexEdit {
  tableRef: string;
  /** The index as DROP INDEX / ALTER INDEX names it (Postgres: schema-qualified). */
  idxRef: string;
  oldName: string;
  newName: string;
  /** The statements StructureView builds for the old and the new index. */
  drop: string;
  create: string;
  /** Only the name changed (same keys, unique and predicate). */
  renameOnly: boolean;
}

/** Compose an index edit so the table is never left without it: a rename when
 *  only the name changed; otherwise MySQL drops and adds in ONE ALTER, Postgres
 *  wraps both in a transaction, and the other engines drop then create. */
export function indexEditSql(engine: EngineLike, e: IndexEdit): string {
  const qi = (s: string): string => quoteIdent(engine, s);
  if (engine === 'mysql' && e.renameOnly && e.oldName !== 'PRIMARY') {
    return `ALTER TABLE ${e.tableRef} RENAME INDEX ${qi(e.oldName)} TO ${qi(e.newName)};`;
  }
  if (engine === 'postgres' && e.renameOnly) return `ALTER INDEX ${e.idxRef} RENAME TO ${qi(e.newName)};`;
  if (engine === 'postgres') return `BEGIN;\n${e.drop}\n${e.create}\nCOMMIT;`;
  const alter = `ALTER TABLE ${e.tableRef} `;
  const on = ` ON ${e.tableRef} `;
  const at = e.create.indexOf('CREATE ');
  const onAt = e.create.indexOf(on, at);
  if (engine === 'mysql' && e.drop.startsWith(alter) && at >= 0 && onAt > at) {
    const dropClause = e.drop.slice(alter.length).replace(/;$/, '');
    const what = e.create.slice(at + 'CREATE '.length, onAt);
    return `${e.create.slice(0, at)}${alter}${dropClause},\n  ADD ${what} ${e.create.slice(onAt + on.length)}`;
  }
  return `${e.drop}\n${e.create}`;
}
