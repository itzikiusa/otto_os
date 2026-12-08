// The Table Designer's ALTER generators (`TableDesigner.svelte` is the UI):
// diff the edited column rows against the table's original columns and emit
// engine-correct DDL for the user to review in a query tab. MySQL uses
// CHANGE COLUMN clauses in one ALTER, Postgres a sequence of standard ALTER
// statements (RENAME / ALTER COLUMN TYPE / SET-DROP NOT NULL / SET DEFAULT),
// ClickHouse RENAME/MODIFY COLUMN (no FKs; nullability lives in the type).
//
// Pure (quoting comes from the ONE dialect module) so node:test runs it
// directly — unit/dbTableDesigner.test.ts.
import type { DbColumnDef, DbIndexDef } from '../../lib/api/types';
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
  /** In the primary key (composite keys follow row order). */
  pk: boolean;
  /** AUTO_INCREMENT (MySQL) / identity (Postgres); ClickHouse has none. */
  autoInc: boolean;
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
  /** Emit CREATE TABLE for a new table instead of an ALTER. */
  create?: boolean;
  /** Postgres: the primary-key constraint to drop when the key changes. */
  pkName?: string | null;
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

/** Whether an existing column auto-increments: MySQL says so in `extra`, a
 *  Postgres serial column has a nextval() default. */
const seedAutoInc = (engine: EngineLike, c: DbColumnDef): boolean =>
  engine === 'mysql' ? /\bauto_increment\b/i.test(c.extra ?? '') : engine === 'postgres' && /^nextval\(/i.test(c.default ?? '');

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
      pk: c.key === 'PRI',
      autoInc: seedAutoInc(engine, c),
    };
  });
}

/** A blank new-column row. */
export function newRow(): DesignerRow {
  return { orig: null, name: '', type: 'VARCHAR(255)', notNull: false, def: '', origDef: '', drop: false, pk: false, autoInc: false };
}

/** The first row of a new table: an auto-incrementing integer key. */
export function idRow(engine: EngineLike): DesignerRow {
  const type = engine === 'clickhouse' ? 'UInt64' : engine === 'postgres' ? 'bigint' : 'BIGINT UNSIGNED';
  return { ...newRow(), name: 'id', type, notNull: true, pk: true, autoInc: engine !== 'clickhouse' };
}

const INTEGER_TYPE = /^(?:(?:tiny|small|medium|big)?int(?:eger)?|int[248]|u?int(?:8|16|32|64|128|256))\b/i;

/** Why the rows cannot be generated (null = fine): auto-increment needs an
 *  integer type and a table has at most one such column. */
export function designerProblem(rows: DesignerRow[]): string | null {
  const auto = rows.filter((r) => r.autoInc && !r.drop);
  if (auto.length > 1) return 'Only one auto-increment column per table.';
  const bad = auto.find((r) => !INTEGER_TYPE.test(r.type.trim()));
  return bad ? `Auto-increment needs an integer type (${bad.name || 'new column'}).` : null;
}

interface RowDiff {
  r: DesignerRow;
  orig: DbColumnDef;
  renamed: boolean;
  typeChanged: boolean;
  nullChanged: boolean;
  defChanged: boolean;
  autoIncChanged: boolean;
}

/** Generate the engine-correct ALTER (or CREATE TABLE) SQL ('' when nothing
 *  changed or the rows have a designerProblem). */
export function designerSql(input: DesignerInput): string {
  const { engine, tableRef, columns, rows, indexes, fks } = input;
  if (designerProblem(rows)) return '';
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
    const pgIdentity = engine === 'postgres' && r.autoInc && !orig;
    if (r.def.trim() !== '' && !pgIdentity) s += ` DEFAULT ${r.def.trim()}`;
    if (pgIdentity) s += ' GENERATED BY DEFAULT AS IDENTITY';
    if (engine === 'mysql' && r.autoInc) s += ' AUTO_INCREMENT';
    if (engine === 'mysql' && orig) {
      // CHANGE COLUMN replaces the WHOLE definition — without re-stating the
      // original attributes a rename silently drops ON UPDATE CURRENT_TIMESTAMP
      // and the comment (AUTO_INCREMENT follows the row's toggle above).
      // (DEFAULT_GENERATED is information_schema bookkeeping, not valid DDL.)
      const extra = (orig.extra ?? '').replace(/DEFAULT_GENERATED|\bauto_increment\b/gi, '').trim();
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
      autoIncChanged: r.autoInc !== seedAutoInc(engine, orig),
    };
    return d.renamed || d.typeChanged || d.nullChanged || d.defChanged || d.autoIncChanged ? d : null;
  }

  // ── Primary key ──
  const live = rows.filter((r) => !r.drop && r.name.trim() && r.type.trim());
  const pkCols = live.filter((r) => r.pk).map((r) => qi(r.name));
  const origPk = columns.filter((c) => c.key === 'PRI').map((c) => c.name);
  const pkChanged = rows.some((r) => {
    const wasPk = r.orig !== null && origPk.includes(r.orig);
    return r.drop ? wasPk : r.pk !== wasPk;
  });

  /** CREATE TABLE: the key inline, MySQL indexes inline, Postgres indexes as
   *  their own statements, ClickHouse's sorting key from the PK rows. */
  function createSql(): string {
    if (live.length === 0) return '';
    const lines = live.map((r) => colDef(r, null));
    if (pkCols.length && !isClickhouse) lines.push(`PRIMARY KEY (${pkCols.join(', ')})`);
    const after: string[] = [];
    if (!isClickhouse) {
      for (const ix of indexes) {
        const cols = quoteCols(ix.cols);
        if (!cols) continue;
        const named = ix.name.trim() ? `${qi(ix.name.trim())} ` : '';
        if (engine === 'mysql') lines.push(`${ix.unique ? 'UNIQUE ' : ''}INDEX ${named}(${cols})`);
        else after.push(`CREATE ${ix.unique ? 'UNIQUE ' : ''}INDEX ${named}ON ${tableRef} (${cols});`);
      }
      for (const fk of fks) {
        const cols = quoteCols(fk.cols);
        const refCols = quoteCols(fk.refCols);
        if (!cols || !fk.refTable.trim() || !refCols) continue;
        const named = fk.name.trim() ? `CONSTRAINT ${qi(fk.name.trim())} ` : '';
        lines.push(`${named}FOREIGN KEY (${cols}) REFERENCES ${qi(fk.refTable.trim())} (${refCols})`);
      }
    }
    const tail = isClickhouse ? `\nENGINE = MergeTree\nORDER BY ${pkCols.length ? `(${pkCols.join(', ')})` : 'tuple()'}` : '';
    return [`CREATE TABLE ${tableRef} (\n  ${lines.join(',\n  ')}\n)${tail};`, ...after].join('\n');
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
    if (pkChanged) {
      if (origPk.length) parts.push('DROP PRIMARY KEY');
      if (pkCols.length) parts.push(`ADD PRIMARY KEY (${pkCols.join(', ')})`);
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
      if (d.autoIncChanged) {
        alter(r.autoInc ? `ALTER COLUMN ${col} ADD GENERATED BY DEFAULT AS IDENTITY` : `ALTER COLUMN ${col} DROP IDENTITY IF EXISTS`);
      }
      if (d.defChanged && !d.typeChanged) {
        alter(
          r.def.trim() !== ''
            ? `ALTER COLUMN ${col} SET DEFAULT ${r.def.trim()}`
            : `ALTER COLUMN ${col} DROP DEFAULT`,
        );
      }
    }
    if (pkChanged) {
      if (origPk.length && input.pkName) alter(`DROP CONSTRAINT ${qi(input.pkName)}`);
      if (pkCols.length) alter(`ADD PRIMARY KEY (${pkCols.join(', ')})`);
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

  if (input.create) return createSql();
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

/** One condition row of the index builder's partial-index section. */
export interface IdxCond {
  field: string;
  op: 'exists' | 'in';
  /** Comma-separated literals, for `in` only. */
  values: string;
}

/** Split an existing Mongo `partialFilterExpression` into editable rows; keys
 *  whose shape we don't model are handed back to be preserved verbatim. */
export function parseMongoPartial(pf: unknown): {
  rows: IdxCond[];
  extra: Record<string, unknown> | null;
} {
  const rows: IdxCond[] = [];
  const extra: Record<string, unknown> = {};
  if (pf && typeof pf === 'object') {
    for (const [field, v] of Object.entries(pf as Record<string, unknown>)) {
      const o = v && typeof v === 'object' && !Array.isArray(v) ? (v as Record<string, unknown>) : null;
      const keys = o ? Object.keys(o) : [];
      if (keys.length === 1 && o!.$exists === true) {
        rows.push({ field, op: 'exists', values: '' });
      } else if (keys.length === 1 && Array.isArray(o!.$in)) {
        rows.push({
          field,
          op: 'in',
          values: (o!.$in as unknown[])
            .map((x) => (typeof x === 'string' ? x : JSON.stringify(x)))
            .join(', '),
        });
      } else {
        extra[field] = v;
      }
    }
  }
  return { rows, extra: Object.keys(extra).length > 0 ? extra : null };
}

/** The CREATE for an edited index. Postgres rebuilds from pg_get_indexdef when
 *  the keys are untouched (expressions, INCLUDE, DESC, opclass, WITH stay
 *  verbatim); when they changed but the original has such parts, it opens the
 *  original definition to edit by hand instead of dropping them silently.
 *  `plain` builds the statement from the builder's fields. */
export function editedIndexCreate(
  engine: EngineLike,
  idx: DbIndexDef,
  keysUntouched: boolean,
  nameSql: string,
  unique: boolean,
  plain: () => string,
): string {
  const def = idx.definition;
  const fromDef = engine === 'postgres' && typeof def === 'string' ? pgIndexFromDef(def, nameSql, unique) : null;
  if (fromDef && keysUntouched) return fromDef;
  if (fromDef && pgIndexHasExtras(def as string)) {
    return `-- This index has parts the builder cannot represent (expressions, INCLUDE,\n-- DESC, opclass, WITH): edit its definition below.\n${fromDef}`;
  }
  // A MySQL functional key part has no column name, so the builder cannot carry it.
  return engine === 'mysql' && idx.columns.includes('')
    ? `-- This index has an expression key part the builder cannot carry: add it back below.\n${plain()}`
    : plain();
}

const TYPES: Record<'mysql' | 'postgres' | 'clickhouse', string[]> = {
  mysql: ['INT', 'BIGINT', 'BIGINT UNSIGNED', 'TINYINT(1)', 'SMALLINT', 'DECIMAL(10,2)', 'DOUBLE', 'VARCHAR(255)', 'CHAR(36)', 'TEXT', 'LONGTEXT', 'JSON', 'DATE', 'DATETIME', 'TIMESTAMP', 'TIME', 'BLOB', "ENUM('a','b')"],
  postgres: ['integer', 'bigint', 'smallint', 'numeric(10,2)', 'double precision', 'boolean', 'varchar(255)', 'text', 'uuid', 'jsonb', 'date', 'timestamp', 'timestamptz', 'time', 'interval', 'bytea', 'inet', 'text[]'],
  clickhouse: ['UInt8', 'UInt32', 'UInt64', 'Int32', 'Int64', 'Float64', 'Decimal(18,4)', 'Bool', 'String', 'FixedString(16)', 'UUID', 'Date', 'DateTime', "DateTime64(3, 'UTC')", 'Nullable(String)', 'LowCardinality(String)', 'Array(String)', 'Map(String, String)', 'JSON'],
};

/** The engine's common column types for the designer's type picker (a
 *  suggestion list: any typed form such as `varchar(80)` stays valid). */
export const engineTypes = (engine: EngineLike): string[] =>
  TYPES[engine === 'postgres' || engine === 'clickhouse' ? engine : 'mysql'];
