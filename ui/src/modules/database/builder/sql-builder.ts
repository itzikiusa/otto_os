// The visual query builder's SQL generator + round-trip parser over the model
// in model.ts, for the SQL engines (MySQL, PostgreSQL, ClickHouse). Pure — no
// Svelte; its only value imports are dependency-free modules — so node:test runs it
// directly (unit/dbQueryBuilder.test.ts).
//
// Safety model: every identifier goes through `quoteIdent` and every VALUE the
// user types goes through `literal`; the contains / starts-with / ends-with
// operators first escape the LIKE wildcards with `escapeLike`, then quote the
// pattern with `stringLiteral` — both escaped for the dialect. The only text
// emitted verbatim is an explicit "expression" select item — raw SQL the user
// writes on purpose, exactly like the editor.

import { quoteIdent, stringLiteral } from '../../../lib/database/sql-dialect.ts';
import { loadErrorText } from '../../../lib/loadError.ts';
// ── Model (model.ts) ──────────────────────────────────────────────────────────

export * from './model.ts';
import { emptyGroup, emptyQuery, nid } from './model.ts';
import { Parser, fold, tokenize, type Tok } from './sql-lexer.ts';
import type {
  Dialect,
  AggFn,
  ColRef,
  SourceTable,
  JoinType,
  JoinSpec,
  SelectItem,
  Op,
  CondTarget,
  Condition,
  RawCondition,
  CondGroup,
  GroupItem,
  OrderTarget,
  OrderItem,
  BuilderQuery,
} from './model.ts';

// ── Types → value kinds and operators ─────────────────────────────────────────

export type ValueKind = 'number' | 'string' | 'bool' | 'time' | 'json';

export function valueKind(type: string | null | undefined): ValueKind {
  const t = (type ?? '').trim().toLowerCase().replace(/^nullable\(|^lowcardinality\(/g, '');
  if (/^(bool|boolean|bit\(1\)|tinyint\(1\))/.test(t)) return 'bool';
  if (/^(u?int\d*|tinyint|smallint|mediumint|bigint|int|integer|serial|bigserial|smallserial|dec|decimal|numeric|float\d*|double|real|money)/.test(t)) return 'number';
  if (/^(date|datetime|timestamp|time|year|interval)/.test(t)) return 'time';
  if (/^(json|jsonb|map|array|tuple|object)/.test(t)) return 'json';
  return 'string';
}

export interface OpInfo {
  op: Op;
  label: string;
  /** How many value inputs: 0, 1, 2 (between) or 'list' (IN). */
  arity: 0 | 1 | 2 | 'list';
}

export const OPS: Record<Op, OpInfo> = {
  '=': { op: '=', label: '=', arity: 1 },
  '!=': { op: '!=', label: '≠', arity: 1 },
  '<': { op: '<', label: '<', arity: 1 },
  '<=': { op: '<=', label: '≤', arity: 1 },
  '>': { op: '>', label: '>', arity: 1 },
  '>=': { op: '>=', label: '≥', arity: 1 },
  CONTAINS: { op: 'CONTAINS', label: 'contains', arity: 1 },
  NOT_CONTAINS: { op: 'NOT_CONTAINS', label: 'does not contain', arity: 1 },
  STARTS_WITH: { op: 'STARTS_WITH', label: 'starts with', arity: 1 },
  ENDS_WITH: { op: 'ENDS_WITH', label: 'ends with', arity: 1 },
  LIKE: { op: 'LIKE', label: 'LIKE', arity: 1 },
  NOT_LIKE: { op: 'NOT_LIKE', label: 'NOT LIKE', arity: 1 },
  IN: { op: 'IN', label: 'in', arity: 'list' },
  NOT_IN: { op: 'NOT_IN', label: 'not in', arity: 'list' },
  BETWEEN: { op: 'BETWEEN', label: 'between', arity: 2 },
  NOT_BETWEEN: { op: 'NOT_BETWEEN', label: 'not between', arity: 2 },
  IS_NULL: { op: 'IS_NULL', label: 'is NULL', arity: 0 },
  IS_NOT_NULL: { op: 'IS_NOT_NULL', label: 'is not NULL', arity: 0 },
  IS_TRUE: { op: 'IS_TRUE', label: 'is true', arity: 0 },
  IS_FALSE: { op: 'IS_FALSE', label: 'is false', arity: 0 },
};

/** Operators that make sense for a value kind, most useful first. */
export function opsFor(kind: ValueKind): Op[] {
  const nulls: Op[] = ['IS_NULL', 'IS_NOT_NULL'];
  switch (kind) {
    case 'number':
    case 'time':
      return ['=', '!=', '<', '<=', '>', '>=', 'BETWEEN', 'NOT_BETWEEN', 'IN', 'NOT_IN', ...nulls];
    case 'bool':
      return ['IS_TRUE', 'IS_FALSE', '=', '!=', ...nulls];
    case 'json':
      return [...nulls, '=', '!=', 'CONTAINS', 'LIKE'];
    default:
      return [
        '=', '!=', 'CONTAINS', 'NOT_CONTAINS', 'STARTS_WITH', 'ENDS_WITH', 'IN', 'NOT_IN',
        'LIKE', 'NOT_LIKE', '<', '<=', '>', '>=', 'BETWEEN', ...nulls,
      ];
  }
}

export interface AggInfo {
  fn: AggFn;
  label: string;
  /** Needs a numeric argument (SUM/AVG). */
  numeric?: boolean;
}

/** Aggregates available on a dialect (COUNT DISTINCT spelled per engine). */
export function aggregatesFor(dialect: Dialect): AggInfo[] {
  const base: AggInfo[] = [
    { fn: 'COUNT', label: 'COUNT' },
    { fn: 'COUNT_DISTINCT', label: 'COUNT DISTINCT' },
    { fn: 'SUM', label: 'SUM', numeric: true },
    { fn: 'AVG', label: 'AVG', numeric: true },
    { fn: 'MIN', label: 'MIN' },
    { fn: 'MAX', label: 'MAX' },
  ];
  if (dialect === 'mysql') base.push({ fn: 'GROUP_CONCAT', label: 'GROUP_CONCAT' });
  if (dialect === 'postgres') base.push({ fn: 'STRING_AGG', label: 'STRING_AGG' });
  if (dialect === 'clickhouse') base.push({ fn: 'uniq', label: 'uniq (approx.)' }, { fn: 'groupArray', label: 'groupArray' });
  return base;
}

// ── Quoting / escaping ───────────────────────────────────────────────────────

// Identifier + string-literal quoting live in the ONE dialect module
// (`../sql-dialect.ts`, itself dependency-free) — re-exported so the builder's
// callers and tests keep importing them from here.
export { quoteIdent, stringLiteral };

const NUM_RE = /^-?(?:\d+(?:\.\d+)?|\.\d+)(?:[eE][-+]?\d+)?$/;

/** A typed value: numbers stay bare ONLY when they parse as a number (anything
 *  else becomes a quoted string — never raw text); booleans become TRUE/FALSE;
 *  everything else is a string literal. A string-typed column always gets a
 *  quoted value, even `123`, so MySQL compares it as text and can use the index. */
export function literal(dialect: Dialect, raw: string, kind: ValueKind): string {
  const v = raw.trim();
  if (kind === 'number' && NUM_RE.test(v)) return v;
  if (kind === 'bool') {
    const l = v.toLowerCase();
    if (l === 'true' || l === '1' || l === 't' || l === 'yes') return dialect === 'clickhouse' ? 'true' : 'TRUE';
    if (l === 'false' || l === '0' || l === 'f' || l === 'no') return dialect === 'clickhouse' ? 'false' : 'FALSE';
  }
  return stringLiteral(dialect, raw);
}

/** Escape LIKE wildcards so user text matches literally (`\` is the default
 *  LIKE escape on all three engines). */
export function escapeLike(s: string): string {
  return s.replace(/\\/g, '\\\\').replace(/%/g, '\\%').replace(/_/g, '\\_');
}

/** Split an IN list typed as `a, b, 'c, d'` — quotes group, and wrap, an item. */
export function splitList(text: string): string[] {
  const out: string[] = [];
  let cur = '';
  let quote: string | null = null;
  for (let i = 0; i < text.length; i++) {
    const ch = text[i];
    if (quote) {
      if (ch === quote) {
        if (text[i + 1] === quote) {
          cur += ch;
          i++;
        } else quote = null;
      } else cur += ch;
    } else if (ch === "'" || ch === '"') {
      quote = ch;
    } else if (ch === ',' || ch === '\n') {
      if (cur.trim() !== '') out.push(cur.trim());
      cur = '';
    } else cur += ch;
  }
  if (cur.trim() !== '') out.push(cur.trim());
  return out;
}

// ── Generation ───────────────────────────────────────────────────────────────

function typeOf(q: BuilderQuery, ref: ColRef): string | undefined {
  return q.types?.[`${ref.alias}.${ref.column}`];
}

/** Column references are qualified by alias only when the query joins —
 *  a single-table query reads `status`, not `orders`.`status`. */
function colSql(q: BuilderQuery, ref: ColRef): string {
  if (ref.column === '*') return q.joins.length ? `${quoteIdent(q.dialect, ref.alias)}.*` : '*';
  const c = quoteIdent(q.dialect, ref.column);
  return q.joins.length ? `${quoteIdent(q.dialect, ref.alias)}.${c}` : c;
}

export function aggSql(q: BuilderQuery, fn: AggFn, ref: ColRef | null): string {
  const arg = ref ? colSql(q, ref) : '*';
  switch (fn) {
    case 'COUNT':
      return `COUNT(${arg})`;
    case 'COUNT_DISTINCT':
      return q.dialect === 'clickhouse' ? `uniqExact(${arg})` : `COUNT(DISTINCT ${arg})`;
    case 'GROUP_CONCAT':
      return `GROUP_CONCAT(${arg})`;
    case 'STRING_AGG':
      return `STRING_AGG(${arg}::text, ', ')`;
    default:
      return `${fn}(${arg})`;
  }
}

function tableSql(q: BuilderQuery, t: SourceTable): string {
  // A verbatim source: newlines keep a trailing `--` comment inside the parentheses.
  if (t.sql !== undefined) return `(\n${t.sql}\n) AS ${quoteIdent(q.dialect, t.alias)}`;
  const name = t.schema ? `${quoteIdent(q.dialect, t.schema)}.${quoteIdent(q.dialect, t.table)}` : quoteIdent(q.dialect, t.table);
  // The alias is only spelled when it differs from the table name.
  return t.alias && t.alias !== t.table ? `${name} AS ${quoteIdent(q.dialect, t.alias)}` : name;
}

/** Default output alias for an aggregate, e.g. SUM(total) → `sum_total`. */
export function defaultAggAlias(fn: AggFn, ref: ColRef | null): string {
  const f = fn.toLowerCase();
  return ref && ref.column !== '*' ? `${f}_${ref.column}` : f === 'count' ? 'count' : `${f}_all`;
}

function selectItemSql(q: BuilderQuery, it: SelectItem): string {
  const as = it.as?.trim();
  const alias = as ? ` AS ${quoteIdent(q.dialect, as)}` : '';
  if (it.kind === 'column') return `${colSql(q, it.ref)}${alias}`;
  if (it.kind === 'aggregate') return `${aggSql(q, it.fn, it.ref)}${alias}`;
  return `${it.sql.trim()}${alias}`;
}

/** Comparisons, the only operators a column can stand on the right of. */
export const CMP = new Set<Op>(['=', '!=', '<', '<=', '>', '>=']);

function condIsComplete(c: Condition): boolean {
  const a = OPS[c.op].arity;
  if (a === 0 || (c.right && CMP.has(c.op))) return true;
  // An empty value is a half-typed row, not "= ''" — NULL / empty-string
  // checks are explicit operators (IS NULL) or a quoted value.
  if (a === 1) return (c.value ?? '') !== '';
  if (a === 2) return (c.value ?? '').trim() !== '' && (c.value2 ?? '').trim() !== '';
  return (c.values ?? []).length > 0;
}

function condSql(q: BuilderQuery, c: Condition): string | null {
  if (!condIsComplete(c)) return null;
  const lhs = c.target.fn ? aggSql(q, c.target.fn, c.target.ref.column === '*' ? null : c.target.ref) : colSql(q, c.target.ref);
  // An aggregate's value is numeric (COUNT/SUM/AVG); MIN/MAX follow the column.
  const kind: ValueKind =
    c.target.fn && c.target.fn !== 'MIN' && c.target.fn !== 'MAX'
      ? 'number'
      : valueKind(typeOf(q, c.target.ref));
  const lit = (v: string): string => literal(q.dialect, v, kind);
  const v = c.value ?? '';
  if (c.right && CMP.has(c.op)) return `${lhs} ${c.op === '!=' ? '<>' : c.op} ${colSql(q, c.right)}`;
  switch (c.op) {
    case 'IS_NULL':
      return `${lhs} IS NULL`;
    case 'IS_NOT_NULL':
      return `${lhs} IS NOT NULL`;
    case 'IS_TRUE':
      return q.dialect === 'clickhouse' ? `${lhs} = true` : `${lhs} IS TRUE`;
    case 'IS_FALSE':
      return q.dialect === 'clickhouse' ? `${lhs} = false` : `${lhs} IS FALSE`;
    case 'CONTAINS':
      return `${lhs} LIKE ${stringLiteral(q.dialect, `%${escapeLike(v)}%`)}`;
    case 'NOT_CONTAINS':
      return `${lhs} NOT LIKE ${stringLiteral(q.dialect, `%${escapeLike(v)}%`)}`;
    case 'STARTS_WITH':
      return `${lhs} LIKE ${stringLiteral(q.dialect, `${escapeLike(v)}%`)}`;
    case 'ENDS_WITH':
      return `${lhs} LIKE ${stringLiteral(q.dialect, `%${escapeLike(v)}`)}`;
    case 'LIKE':
      return `${lhs} LIKE ${stringLiteral(q.dialect, v)}`;
    case 'NOT_LIKE':
      return `${lhs} NOT LIKE ${stringLiteral(q.dialect, v)}`;
    case 'IN':
    case 'NOT_IN':
      return `${lhs} ${c.op === 'IN' ? 'IN' : 'NOT IN'} (${(c.values ?? []).map(lit).join(', ')})`;
    case 'BETWEEN':
    case 'NOT_BETWEEN':
      return `${lhs} ${c.op === 'BETWEEN' ? 'BETWEEN' : 'NOT BETWEEN'} ${lit(v)} AND ${lit(c.value2 ?? '')}`;
    case '=':
    case '!=':
      // "= (empty)" on a text column compares to '' — say so in the SQL rather
      // than guessing NULL (the NULL operators are explicit).
      return `${lhs} ${c.op === '=' ? '=' : '<>'} ${lit(v)}`;
    default:
      return `${lhs} ${c.op} ${lit(v)}`;
  }
}

/** A typed raw predicate with a top-level AND/OR (BETWEEN's AND aside) needs
 *  parentheses beside other conditions; an unreadable one always gets them. */
function looseRaw(sql: string, dialect: Dialect): boolean {
  try {
    let depth = 0;
    let between = false;
    for (const t of tokenize(sql, dialect)) {
      if (t.t === 'op' && t.v === '(') depth++;
      else if (t.t === 'op' && t.v === ')') depth--;
      else if (depth === 0 && t.t === 'id' && !t.quoted) {
        const w = t.v.toLowerCase();
        if (w === 'between') between = true;
        else if (w === 'and' && between) between = false;
        else if (w === 'and' || w === 'or') return true;
      }
    }
    return false;
  } catch {
    return true;
  }
}

/** Render a condition group; nested groups are parenthesized, NOT groups are
 *  `NOT (…)`. Empty or incomplete members are skipped (a half-typed row never
 *  breaks the SQL). `sep` goes before each top-level conjunction. */
export function groupSql(q: BuilderQuery, g: CondGroup, nested = false, sep = '\n  '): string | null {
  const parts: { s: string; raw: boolean }[] = [];
  for (const it of g.items) {
    const s = it.kind === 'cond' ? condSql(q, it) : it.kind === 'raw' ? it.sql.trim() || null : groupSql(q, it, true);
    if (s) parts.push({ s, raw: it.kind === 'raw' });
  }
  if (!parts.length) return null;
  const many = parts.length > 1;
  const texts = parts.map((p) => (many && p.raw && looseRaw(p.s, q.dialect) ? `(${p.s})` : p.s));
  if (g.not) return `NOT (${texts.join(` ${g.conj} `)})`;
  if (!many) return texts[0];
  const joined = texts.join(nested ? ` ${g.conj} ` : `${sep}${g.conj} `);
  return nested ? `(${joined})` : joined;
}

function orderSql(q: BuilderQuery, o: OrderItem): string | null {
  let expr: string;
  if (o.target.kind === 'column') expr = colSql(q, o.target.ref);
  else {
    const id = o.target.id;
    const it = q.select.find((s) => s.id === id);
    if (!it) return null;
    // An aliased output column is ordered by its alias (valid on all three);
    // otherwise by the expression itself.
    if (it.as?.trim()) expr = quoteIdent(q.dialect, it.as.trim());
    else if (it.kind === 'column') expr = colSql(q, it.ref);
    else if (it.kind === 'aggregate') expr = aggSql(q, it.fn, it.ref);
    else expr = it.sql.trim();
  }
  if (o.nulls === 'default') return `${expr} ${o.dir}`;
  if (q.dialect === 'mysql') {
    // MySQL has no NULLS FIRST/LAST: sort on `expr IS NULL` first (false < true).
    return `${expr} IS NULL ${o.nulls === 'first' ? 'DESC' : 'ASC'}, ${expr} ${o.dir}`;
  }
  return `${expr} ${o.dir} NULLS ${o.nulls === 'first' ? 'FIRST' : 'LAST'}`;
}

/** The full SELECT for the model, or '' when there is no FROM table yet. */
export function buildSelect(q: BuilderQuery): string {
  if (!q.from) return '';
  const lines: string[] = [];
  const items = q.select.filter((it) => it.kind !== 'expr' || it.sql.trim() !== '');
  const list = items.length ? items.map((it) => selectItemSql(q, it)) : ['*'];
  const head = `SELECT ${q.distinct ? 'DISTINCT ' : ''}`;
  lines.push(list.length > 3 ? `${head}\n  ${list.join(',\n  ')}` : `${head}${list.join(', ')}`);
  lines.push(`FROM ${tableSql(q, q.from)}`);
  for (const j of q.joins) {
    const t = tableSql(q, j.table);
    const kw = j.type === 'FULL' ? 'FULL OUTER JOIN' : `${j.type} JOIN`;
    const on = j.on && groupSql(q, j.on, false, ' ');
    if (j.type !== 'CROSS' && j.using?.length) lines.push(`${kw} ${t} USING (${j.using.map((c) => quoteIdent(q.dialect, c)).join(', ')})`);
    else if (j.type !== 'CROSS' && on) lines.push(`${kw} ${t} ON ${on}`);
    else lines.push(`CROSS JOIN ${t}`);
  }
  const where = groupSql(q, q.where);
  if (where) lines.push(`WHERE ${where}`);
  if (q.groupBy.length) lines.push(`GROUP BY ${q.groupBy.map((g) => ('kind' in g ? String(g.n) : colSql(q, g))).join(', ')}`);
  const having = groupSql(q, q.having);
  if (having) lines.push(`HAVING ${having}`);
  const order = q.orderBy.map((o) => orderSql(q, o)).filter((s): s is string => !!s);
  if (order.length) lines.push(`ORDER BY ${order.join(', ')}`);
  if (q.limit !== null && Number.isFinite(q.limit) && q.limit >= 0) {
    lines.push(`LIMIT ${Math.floor(q.limit)}${q.offset ? ` OFFSET ${Math.floor(q.offset)}` : ''}`);
  } else if (q.offset) {
    // Postgres/ClickHouse accept a bare OFFSET; MySQL needs a LIMIT with it.
    lines.push(q.dialect === 'mysql' ? `LIMIT 18446744073709551615 OFFSET ${Math.floor(q.offset)}` : `OFFSET ${Math.floor(q.offset)}`);
  }
  return `${lines.join('\n')};`;
}

// ── Validation ───────────────────────────────────────────────────────────────

export interface Issue {
  level: 'error' | 'warn';
  message: string;
  /** Machine hint the UI can offer as a one-click fix. */
  fix?: { kind: 'group-by'; refs: ColRef[] };
}

const refKey = (r: ColRef): string => `${r.alias}.${r.column}`;

/** The column refs GROUP BY covers; an ordinal stands for the output column it points at. */
function groupedRefs(q: BuilderQuery): ColRef[] {
  return q.groupBy.flatMap((g) => {
    if (!('kind' in g)) return [g];
    const it = q.select[g.n - 1];
    return it?.kind === 'column' ? [it.ref] : [];
  });
}

/** First occurrence of each column, in order. The select list may name the same
 *  column twice ("+ Column" always appends the first column), and the GROUP BY
 *  chips are keyed by `alias.column` — a duplicate ref there threw. */
function uniqueRefs(refs: readonly ColRef[]): ColRef[] {
  return [...new Map(refs.map((r) => [refKey(r), r] as const)).values()];
}

/** `groupBy` plus the refs it doesn't already hold — what the "Group by them"
 *  fix applies (the same guard the GROUP BY picker has). */
export function mergeGroupBy(groupBy: readonly GroupItem[], refs: readonly ColRef[]): GroupItem[] {
  const have = new Set(groupBy.flatMap((g) => ('kind' in g ? [] : [refKey(g)])));
  return [...groupBy, ...uniqueRefs(refs).filter((r) => !have.has(refKey(r)))];
}

/** Things that would make the server reject the statement (or surprise the
 *  user), stated in words. */
export function validate(q: BuilderQuery): Issue[] {
  const out: Issue[] = [];
  if (!q.from) return out;
  if (q.dialect === 'mysql' && q.joins.some((j) => j.type === 'FULL')) {
    out.push({ level: 'error', message: 'MySQL has no FULL OUTER JOIN — pick another join type.' });
  }
  // A number column compared with text: Postgres/ClickHouse reject it at run time, MySQL coerces it to 0.
  const typed = (g: CondGroup): void => {
    for (const it of g.items) {
      if (it.kind === 'group') typed(it);
      else if (it.kind === 'cond' && !it.right) {
        const numeric = it.target.fn ? it.target.fn !== 'MIN' && it.target.fn !== 'MAX' : valueKind(typeOf(q, it.target.ref)) === 'number';
        const arity = OPS[it.op].arity;
        const vals = arity === 'list' ? (it.values ?? []) : arity === 2 ? [it.value ?? '', it.value2 ?? ''] : arity === 1 ? [it.value ?? ''] : [];
        const bad = numeric && (it.target.fn || typeOf(q, it.target.ref)) ? vals.find((v) => v.trim() !== '' && !NUM_RE.test(v.trim())) : undefined;
        if (bad !== undefined) out.push({ level: 'warn', message: `${it.target.fn ? `${it.target.fn}(${it.target.ref.column})` : it.target.ref.column} is a number, but “${bad}” is not — it is sent as text.` });
      }
    }
  };
  [q.where, q.having, ...q.joins.flatMap((j) => (j.on ? [j.on] : []))].forEach(typed);
  const aggregated = q.select.some((s) => s.kind === 'aggregate') || q.groupBy.length > 0;
  if (aggregated) {
    const grouped = new Set(groupedRefs(q).map(refKey));
    const loose = uniqueRefs(
      q.select
        .filter((s): s is Extract<SelectItem, { kind: 'column' }> => s.kind === 'column')
        .filter((s) => s.ref.column !== '*' && !grouped.has(refKey(s.ref)))
        .map((s) => s.ref),
    );
    if (loose.length) {
      out.push({
        level: 'error',
        message: `${loose.map((r) => r.column).join(', ')} ${loose.length === 1 ? 'is' : 'are'} selected but neither grouped nor aggregated.`,
        fix: { kind: 'group-by', refs: loose },
      });
    }
    if (q.select.some((s) => s.kind === 'column' && s.ref.column === '*')) {
      out.push({ level: 'error', message: 'SELECT * can’t be combined with GROUP BY — pick columns.' });
    }
  }
  for (const g of q.groupBy) {
    if ('kind' in g && q.select[g.n - 1]?.kind !== 'column' && q.select[g.n - 1]?.kind !== 'expr') {
      out.push({ level: 'error', message: `GROUP BY ${g.n} doesn’t point at a column of the output.` });
    }
  }
  const hasHaving = groupSql(q, q.having) !== null;
  if (hasHaving && !aggregated) {
    out.push({ level: 'warn', message: 'HAVING without GROUP BY or an aggregate filters the whole result as one group.' });
  }
  for (const it of q.select) {
    if (it.kind === 'aggregate' && (it.fn === 'SUM' || it.fn === 'AVG') && it.ref) {
      const k = valueKind(typeOf(q, it.ref));
      if (k !== 'number' && typeOf(q, it.ref)) {
        out.push({ level: 'warn', message: `${it.fn} of ${it.ref.column} (${typeOf(q, it.ref)}) — not a numeric column.` });
      }
    }
  }
  const aliases = new Map<string, number>();
  for (const it of q.select) {
    const a = it.as?.trim();
    if (a) aliases.set(a, (aliases.get(a) ?? 0) + 1);
  }
  for (const [a, n] of aliases) if (n > 1) out.push({ level: 'error', message: `The output name “${a}” is used ${n} times.` });
  if (q.offset && q.orderBy.length === 0) {
    out.push({ level: 'warn', message: 'OFFSET without ORDER BY — pages can repeat or skip rows.' });
  }
  return out;
}

/** Plain column items not covered by GROUP BY — what "Group by them" adds. */
export function suggestGroupBy(q: BuilderQuery): ColRef[] {
  const grouped = new Set(groupedRefs(q).map(refKey));
  return uniqueRefs(
    q.select
      .filter((s): s is Extract<SelectItem, { kind: 'column' }> => s.kind === 'column' && s.ref.column !== '*')
      .map((s) => s.ref)
      .filter((r) => !grouped.has(refKey(r))),
  );
}

// ── Round trip: parse a SELECT back into the model ───────────────────────────
//
// Handles the shape the builder emits (and the common hand-written subset):
// SELECT [DISTINCT] cols/aggregates/expressions FROM t [AS a] [JOINs ON a.x =
// b.y [AND …]] [WHERE …] [GROUP BY …] [HAVING …] [ORDER BY … [NULLS …]]
// [LIMIT n [OFFSET m] | LIMIT m, n]. Anything else (sub-queries, UNION, CTEs,
// functions in WHERE) returns an error naming what didn't fit — the editor
// keeps the statement untouched.

const CLAUSE_WORDS = new Set([
  'from', 'where', 'group', 'having', 'order', 'limit', 'offset', 'join', 'inner', 'left', 'right',
  'full', 'cross', 'on', 'union', 'as', 'and', 'or', 'not', 'settings', 'format', 'with',
  // Table modifiers and join prefixes, never an alias: taking `FINAL` or `ANY`
  // as one silently drops what it does (ClickHouse dedup / join strictness).
  'final', 'sample', 'prewhere', 'array', 'any', 'all', 'asof', 'global', 'semi', 'anti', 'paste',
  'natural', 'straight_join', 'use', 'force', 'ignore', 'for', 'tablesample', 'lateral', 'using',
  'window', 'qualify',
]);
const AGG_NAMES: Record<string, AggFn> = {
  count: 'COUNT',
  sum: 'SUM',
  avg: 'AVG',
  min: 'MIN',
  max: 'MAX',
  group_concat: 'GROUP_CONCAT',
  string_agg: 'STRING_AGG',
  grouparray: 'groupArray',
  uniq: 'uniq',
  uniqexact: 'COUNT_DISTINCT',
};

/** STRING_AGG(x::text, ', ') — accept the builder's own spelling after the column. */
function stringAggTail(p: Parser, fn: AggFn): void {
  if (fn !== 'STRING_AGG') return;
  if (p.eatOp('::')) p.ident();
  if (p.eatOp(',')) p.next();
}

/** An unquoted word that reads as a value, not a column: quoting it (as the
 *  generator quotes every name) would turn it into a column reference. */
function valueWord(t: Tok, dialect: Dialect): boolean {
  if (t.t !== 'id' || t.quoted) return false;
  const w = t.v.toLowerCase();
  return /^(null|true|false|default|current_date|current_time|current_timestamp|current_user|session_user|localtime|localtimestamp)$/.test(w) || (dialect === 'postgres' && w === 'user');
}

function isAggStart(p: Parser): AggFn | null {
  const t = p.peek();
  if (t.t !== 'id' || t.quoted || !p.isOp('(', 1)) return null;
  return AGG_NAMES[t.v.toLowerCase()] ?? null;
}

/** The listed table a parsed name means: the exact name, else on MySQL (names
 *  are case-insensitive on macOS/Windows) the only case-insensitive match.
 *  Postgres names are already folded by the parser; ClickHouse's are exact. */
export function findTable<T extends { label: string }>(list: readonly T[], name: string, dialect: Dialect): T | undefined {
  const exact = list.find((t) => t.label === name);
  if (exact || dialect !== 'mysql') return exact;
  const ci = list.filter((t) => t.label.toLowerCase() === name.toLowerCase());
  return ci.length === 1 ? ci[0] : undefined;
}

export type ParseResult = { ok: true; query: BuilderQuery } | { ok: false; error: string };

/**
 * Parse a SELECT back into a builder model. `defaultSchema` fills a missing
 * schema on unqualified tables. Column refs resolve to table aliases; an
 * unqualified column belongs to the FROM table when there are no joins (the
 * builder's own output) — with joins, unqualified names are rejected as
 * ambiguous.
 */
export function parseSelect(sql: string, dialect: Dialect): ParseResult {
  let toks: Tok[];
  try {
    toks = tokenize(sql, dialect);
  } catch (e) {
    return { ok: false, error: loadErrorText(e) };
  }
  const p = new Parser(toks, dialect);
  /** A part kept as written: the exact source text of its tokens. */
  const verbatim = (ts: Tok[]): string => sql.slice(ts[0].at, ts[ts.length - 1].end);
  const q = emptyQuery(dialect);
  q.limit = null;
  try {
    p.expectKw('select');
    if (p.eatKw('distinct')) q.distinct = true;
    // Defer resolving select items until FROM names the aliases.
    const rawItems: { start: number; end: number }[] = [];
    let depth = 0;
    let start = p.i;
    for (;;) {
      const t = p.peek();
      if (t.t === 'eof') throw new Error('expected FROM');
      if (t.t === 'op' && t.v === '(') depth++;
      else if (t.t === 'op' && t.v === ')') depth--;
      else if (depth === 0 && t.t === 'op' && t.v === ',') {
        rawItems.push({ start, end: p.i });
        p.i++;
        start = p.i;
        continue;
      } else if (depth === 0 && p.isKw('from')) {
        rawItems.push({ start, end: p.i });
        break;
      } else if (depth === 0 && t.t === 'id' && !t.quoted && /^(into|straight_join|high_priority|sql_\w+)$/i.test(t.v)) {
        // SELECT … INTO and MySQL's select modifiers are not a select-list expression.
        throw new Error(`“${t.v.toUpperCase()}” is beyond what the builder can edit`);
      }
      p.i++;
    }
    p.expectKw('from');
    const tableRef = (): SourceTable => {
      const parts = p.dotted();
      const table = parts[parts.length - 1];
      const schema = parts.length > 1 ? parts[parts.length - 2] : null;
      let alias = table;
      if (p.eatKw('as')) alias = p.ident();
      else {
        const t = p.peek();
        if (t.t === 'id' && (t.quoted || !CLAUSE_WORDS.has(t.v.toLowerCase()))) alias = p.ident();
      }
      return { alias, schema, table };
    };
    q.from = tableRef();
    if (p.isOp('(') || p.isOp(',')) throw new Error('sub-queries and comma joins are not supported');
    const aliases = new Set([q.from.alias]);
    const resolve = (parts: string[]): ColRef => {
      if (parts.length === 1) {
        if (q.joins.length) throw new Error(`“${parts[0]}” is ambiguous — qualify it with a table`);
        return { alias: q.from!.alias, column: parts[0] };
      }
      const alias = parts[parts.length - 2];
      if (!aliases.has(alias)) {
        // `schema.table.col` or `table.col` where the table has an alias.
        const byTable = [q.from!, ...q.joins.map((j) => j.table)].find((t) => t.table === alias);
        if (!byTable) throw new Error(`unknown table “${alias}”`);
        return { alias: byTable.alias, column: parts[parts.length - 1] };
      }
      return { alias, column: parts[parts.length - 1] };
    };
    const valueTok = (): string => {
      const t = p.next();
      if (t.t === 'str' || t.t === 'num') return t.v;
      if (t.t === 'op' && t.v === '-' && p.peek().t === 'num') return `-${p.next().v}`;
      if (t.t === 'id' && !t.quoted && /^(true|false)$/i.test(t.v)) return t.v.toLowerCase();
      throw new Error('expected a value (functions and sub-queries are not supported)');
    };
    const predicate = (allowAgg: boolean): Condition => {
      let target: CondTarget;
      const fn = allowAgg ? isAggStart(p) : null;
      if (fn) {
        p.i += 2;
        let f: AggFn = fn;
        if (p.eatKw('distinct')) f = 'COUNT_DISTINCT';
        const ref = p.eatOp('*') ? { alias: q.from!.alias, column: '*' } : resolve(p.dotted());
        stringAggTail(p, fn);
        p.expectOp(')');
        target = { ref, fn: f };
      } else {
        if (p.peek().t !== 'id' || valueWord(p.peek(), dialect)) throw new Error('expected a column');
        target = { ref: resolve(p.dotted()) };
      }
      const id = nid('c');
      if (p.eatKw('is')) {
        const not = p.eatKw('not');
        if (p.eatKw('null')) return { kind: 'cond', id, target, op: not ? 'IS_NOT_NULL' : 'IS_NULL' };
        // IS NOT TRUE also matches NULL rows, IS FALSE does not: no operator
        // holds it, so it is refused rather than rewritten.
        if (not && (p.isKw('true') || p.isKw('false'))) throw new Error(`“IS NOT ${p.ident().toUpperCase()}” is beyond what the builder can edit`);
        if (p.eatKw('true')) return { kind: 'cond', id, target, op: 'IS_TRUE' };
        if (p.eatKw('false')) return { kind: 'cond', id, target, op: 'IS_FALSE' };
        throw new Error('expected NULL, TRUE or FALSE after IS');
      }
      const not = p.eatKw('not');
      if (p.eatKw('in')) {
        p.expectOp('(');
        const values: string[] = [];
        do values.push(valueTok());
        while (p.eatOp(','));
        p.expectOp(')');
        return { kind: 'cond', id, target, op: not ? 'NOT_IN' : 'IN', values };
      }
      if (p.eatKw('between')) {
        const value = valueTok();
        p.expectKw('and');
        const value2 = valueTok();
        return { kind: 'cond', id, target, op: not ? 'NOT_BETWEEN' : 'BETWEEN', value, value2 };
      }
      if (p.eatKw('like')) {
        const pat = valueTok();
        return { kind: 'cond', id, target, ...likeToOp(pat, not) };
      }
      if (not) throw new Error('expected IN, BETWEEN or LIKE after NOT');
      const t = p.next();
      if (t.t !== 'op' || !['=', '!=', '<>', '<', '<=', '>', '>='].includes(t.v)) throw new Error('expected a comparison');
      const op = (t.v === '<>' ? '!=' : t.v) as Op;
      // ClickHouse spells IS TRUE as `= true` (buildSelect). Elsewhere `= TRUE` is not
      // IS TRUE (MySQL: x = 1 vs x <> 0), so it stays a comparison.
      if (dialect === 'clickhouse' && (p.isKw('true') || p.isKw('false'))) {
        const b = p.ident().toLowerCase() === 'true';
        if (op === '=' || op === '!=') return { kind: 'cond', id, target, op: (op === '=') === b ? 'IS_TRUE' : 'IS_FALSE' };
      }
      // A column on the right (`a.x >= b.y`); TRUE/FALSE stay values.
      // Only a qualified or quoted name: a bare word may be CURRENT_DATE and the like.
      const r0 = p.peek();
      if (r0.t === 'id' && !valueWord(r0, dialect) && (r0.quoted || p.isOp('.', 1))) return { kind: 'cond', id, target, op, right: resolve(p.dotted()) };
      return { kind: 'cond', id, target, op, value: valueTok() };
    };
    /** Where a predicate may end: AND/OR, `)`, the next clause or the end
     *  (LEFT( / RIGHT( are the string functions). */
    const STOP = /^(and|or|fetch|where|group|having|order|limit|offset|join|inner|left|right|full|cross|natural|straight_join|union|intersect|except|window|qualify|settings|format|for|into)$/i;
    const atEnd = (): boolean => {
      const t = p.peek();
      return t.t === 'eof' || (t.t === 'op' && (t.v === ')' || t.v === ';')) || (t.t === 'id' && !t.quoted && STOP.test(t.v) && !(/^(left|right)$/i.test(t.v) && p.isOp('(', 1)));
    };
    /** A predicate the model cannot type, kept verbatim from `start` (#157).
     *  Sub-queries stay text-only (stage 2 layers). */
    const rawPredicate = (start: number): RawCondition => {
      p.i = start;
      let depth = 0;
      let between = false;
      for (;;) {
        const t = p.peek();
        if (t.t === 'id' && !t.quoted && t.v.toLowerCase() === 'select') throw new Error('sub-queries are beyond what the builder can edit');
        if (depth === 0 && atEnd() && !(between && p.isKw('and'))) break;
        if (t.t === 'op' && t.v === '(') depth++;
        else if (t.t === 'op' && t.v === ')') depth--;
        else if (depth === 0 && t.t === 'id' && !t.quoted) {
          if (p.isKw('between')) between = true;
          else if (p.isKw('and')) between = false;
        }
        p.i++;
      }
      if (p.i === start) throw new Error('expected a condition');
      return { kind: 'raw', id: nid('r'), sql: verbatim(p.toks.slice(start, p.i)) };
    };
    const orExpr = (allowAgg: boolean): CondGroup => {
      const g: CondGroup = { kind: 'group', id: nid('g'), conj: 'OR', items: [andExpr(allowAgg)] };
      while (p.eatKw('or')) g.items.push(andExpr(allowAgg));
      return flatten(g);
    };
    const andExpr = (allowAgg: boolean): Condition | RawCondition | CondGroup => {
      const g: CondGroup = { kind: 'group', id: nid('g'), conj: 'AND', items: [primary(allowAgg)] };
      while (p.isKw('and')) {
        p.i++;
        g.items.push(primary(allowAgg));
      }
      return g.items.length === 1 ? g.items[0] : g;
    };
    const primary = (allowAgg: boolean): Condition | RawCondition | CondGroup => {
      const start = p.i;
      try {
        const not = p.isKw('not') && p.isOp('(', 1);
        if (not) p.i++;
        if (p.eatOp('(')) {
          const g = orExpr(allowAgg);
          p.expectOp(')');
          if (!atEnd()) throw new Error('not a group');
          if (!not) return g;
          const inner = g.items.length === 1 && g.items[0].kind === 'group' && !g.items[0].not ? g.items[0] : g;
          return { ...inner, conj: inner.items.length > 1 ? inner.conj : 'AND', not: true };
        }
        const c = predicate(allowAgg);
        // The model reads an empty value as a half-typed row and leaves it out,
        // so `= ''` stays verbatim.
        if (!condIsComplete(c) || !atEnd()) throw new Error('not a typed predicate');
        return c;
      } catch {
        return rawPredicate(start);
      }
    };
    // JOINs
    for (;;) {
      let type: JoinType | null = null;
      if (p.eatKw('join')) type = 'INNER';
      else if ((p.isKw('inner') || p.isKw('cross')) && p.isKw('join', 1)) {
        type = p.ident().toUpperCase() as JoinType;
        p.i++;
      } else if ((p.isKw('left') || p.isKw('right') || p.isKw('full')) && (p.isKw('join', 1) || (p.isKw('outer', 1) && p.isKw('join', 2)))) {
        const w = p.ident().toUpperCase() as JoinType;
        p.eatKw('outer');
        p.expectKw('join');
        type = w;
      } else break;
      const table = tableRef();
      if (aliases.has(table.alias)) throw new Error(`duplicate table alias “${table.alias}”`);
      aliases.add(table.alias);
      // Pushed first so an unqualified name in ON reads as ambiguous.
      const j: JoinSpec = { type, table, on: null };
      q.joins.push(j);
      if (type === 'CROSS') continue;
      if (p.eatKw('using')) {
        p.expectOp('(');
        j.using = [];
        do j.using.push(p.ident());
        while (p.eatOp(','));
        p.expectOp(')');
      } else {
        p.expectKw('on');
        j.on = asTopGroup(orExpr(false));
      }
    }
    // Resolve the deferred select list now that aliases are known.
    const saved = p.i;
    for (const r of rawItems) {
      const sub = new Parser(toks.slice(r.start, r.end).concat([{ t: 'eof', v: '' }]), dialect);
      const id = nid('s');
      const aliasOf = (): string | undefined => {
        if (sub.eatKw('as')) return sub.ident();
        const t = sub.peek();
        if (t.t === 'id' && sub.peek(1).t === 'eof') return sub.ident();
        return undefined;
      };
      if (sub.isOp('*') && sub.peek(1).t === 'eof') continue; // SELECT *
      const fn = isAggStart(sub);
      if (fn) {
        sub.i += 2;
        let f: AggFn = fn;
        let ref: ColRef | null = null;
        if (sub.eatKw('distinct')) {
          if (fn !== 'COUNT') throw new Error(`${fn}(DISTINCT …) is not supported`);
          f = 'COUNT_DISTINCT';
        }
        if (sub.eatOp('*')) ref = null;
        else ref = resolve(sub.dotted());
        stringAggTail(sub, fn);
        if (sub.eatOp(')')) {
          const as = aliasOf();
          if (sub.peek().t === 'eof') {
            q.select.push({ kind: 'aggregate', id, fn: f, ref, as });
            continue;
          }
        }
      } else {
        const t0 = sub.peek();
        if (t0.t === 'id' && !valueWord(t0, dialect)) {
          const at = sub.i;
          try {
            const parts = sub.dotted();
            const as = aliasOf();
            if (sub.peek().t === 'eof') {
              const ref = resolve(parts);
              q.select.push({ kind: 'column', id, ref, as });
              continue;
            }
          } catch {
            /* not a plain column — fall through to an expression */
          }
          sub.i = at;
        }
      }
      // Anything else is kept verbatim as an expression item (+ trailing alias).
      const slice = toks.slice(r.start, r.end);
      let as: string | undefined;
      let body = slice;
      const last = slice[slice.length - 1];
      const beforeLast = slice[slice.length - 2];
      if (last?.t === 'id' && beforeLast?.t === 'id' && !beforeLast.quoted && beforeLast.v.toLowerCase() === 'as') {
        as = fold(last, dialect);
        body = slice.slice(0, -2);
      }
      q.select.push({ kind: 'expr', id, sql: verbatim(body), as });
    }
    p.i = saved;
    /** `GROUP BY 2` / `ORDER BY 2`: the n-th output column, when every one was parsed (not `*`). */
    const ordinal = (): number => {
      const n = Number(p.next().v);
      const star = q.select.length !== rawItems.length || q.select.some((s) => s.kind === 'column' && s.ref.column === '*');
      if (!Number.isInteger(n) || n < 1 || n > q.select.length || star) throw new Error(`position ${n} is not a column of the output`);
      return n;
    };

    if (p.eatKw('where')) q.where = asTopGroup(orExpr(false));
    if (p.isKw('group') && p.isKw('by', 1)) {
      p.i += 2;
      do q.groupBy.push(p.peek().t === 'num' ? { kind: 'ordinal', n: ordinal() } : resolve(p.dotted()));
      while (p.eatOp(','));
    }
    if (p.eatKw('having')) q.having = asTopGroup(orExpr(true));
    if (p.isKw('order') && p.isKw('by', 1)) {
      p.i += 2;
      do {
        let target: OrderTarget;
        const fn = isAggStart(p);
        const from = p.i;
        const ordinalTarget = p.peek().t === 'num';
        if (ordinalTarget) {
          target = { kind: 'select', id: q.select[ordinal() - 1].id };
        } else if (fn) {
          const at = p.i;
          p.i += 2;
          let f: AggFn = fn;
          if (p.eatKw('distinct')) f = 'COUNT_DISTINCT';
          const ref = p.eatOp('*') ? null : resolve(p.dotted());
          stringAggTail(p, fn);
          p.expectOp(')');
          const hit = q.select.find(
            (s) => s.kind === 'aggregate' && s.fn === f && (s.ref ? ref && refKey(s.ref) === refKey(ref) : !ref),
          );
          if (!hit) {
            p.i = at;
            throw new Error('ORDER BY an aggregate that is not in the SELECT list');
          }
          target = { kind: 'select', id: hit.id };
        } else {
          const parts = p.dotted();
          const byAlias = parts.length === 1 ? q.select.find((s) => s.as === parts[0]) : undefined;
          target = byAlias ? { kind: 'select', id: byAlias.id } : { kind: 'column', ref: resolve(parts) };
        }
        // MySQL's NULLS FIRST/LAST emulation (as emitted by buildSelect), for a
        // column or an aggregate: `x IS NULL DESC, x ASC` → x ASC NULLS FIRST.
        // (`2 IS NULL` is an expression, not the ordinal.)
        if (!ordinalTarget && p.isKw('is') && p.isKw('null', 1)) {
          const span = p.toks.slice(from, p.i);
          p.i += 2;
          const first = p.eatKw('desc');
          if (!first) p.eatKw('asc');
          p.expectOp(',');
          const again = p.toks.slice(p.i, p.i + span.length);
          if (again.length !== span.length || again.some((t, k) => t.t !== span[k].t || t.v !== span[k].v)) {
            throw new Error('unsupported ORDER BY … IS NULL');
          }
          p.i += span.length;
          let dir2: 'ASC' | 'DESC' = 'ASC';
          if (p.eatKw('desc')) dir2 = 'DESC';
          else p.eatKw('asc');
          q.orderBy.push({ id: nid('o'), target, dir: dir2, nulls: first ? 'first' : 'last' });
          continue;
        }
        let dir: 'ASC' | 'DESC' = 'ASC';
        if (p.eatKw('desc')) dir = 'DESC';
        else p.eatKw('asc');
        let nulls: OrderItem['nulls'] = 'default';
        if (p.eatKw('nulls')) {
          if (p.eatKw('first')) nulls = 'first';
          else {
            p.expectKw('last');
            nulls = 'last';
          }
        }
        q.orderBy.push({ id: nid('o'), target, dir, nulls });
      } while (p.eatOp(','));
    }
    if (p.eatKw('limit')) {
      const a = p.next();
      if (a.t !== 'num') throw new Error('expected a LIMIT number');
      if (p.eatOp(',')) {
        const b = p.next();
        if (b.t !== 'num') throw new Error('expected a LIMIT number');
        q.offset = Number(a.v);
        q.limit = Number(b.v);
      } else {
        // MySQL's "no limit" (buildSelect's OFFSET-only idiom) is no limit.
        q.limit = a.v === '18446744073709551615' ? null : Number(a.v);
        if (p.eatKw('offset')) {
          const o = p.next();
          if (o.t !== 'num') throw new Error('expected an OFFSET number');
          q.offset = Number(o.v);
        }
      }
    } else if (p.eatKw('offset')) {
      const o = p.next();
      if (o.t !== 'num') throw new Error('expected an OFFSET number');
      q.offset = Number(o.v);
    }
    p.eatOp(';');
    if (p.peek().t !== 'eof') {
      const t = p.peek();
      throw new Error(`“${t.v}” is beyond what the builder can edit`);
    }
  } catch (e) {
    const at = p.peek().at ?? 0;
    return { ok: false, error: `${loadErrorText(e)} (line ${sql.slice(0, at).split('\n').length})` };
  }
  return { ok: true, query: q };
}

// ── Opening a statement without rewriting it (visual-builder.md 2.6) ─────────

export type OpenMode =
  | { mode: 'editable'; query: BuilderQuery }
  | { mode: 'read-only'; query: BuilderQuery; sql: string }
  | { mode: 'text-only'; error: string };

/** Keywords and the aggregate names the generator spells in upper case. */
const KEYWORDS = new Set([
  'select', 'distinct', 'from', 'where', 'group', 'by', 'having', 'order', 'limit', 'offset', 'join',
  'inner', 'left', 'right', 'full', 'outer', 'cross', 'on', 'and', 'or', 'not', 'is', 'null', 'true',
  'false', 'in', 'between', 'like', 'asc', 'desc', 'nulls', 'first', 'last', 'count', 'sum', 'avg', 'using',
  'min', 'max', 'group_concat', 'string_agg',
]);

/** Token stream compared by openMode: ignores whitespace, keyword case, AS,
 *  quotes the dialect does not need and a trailing semicolon — nothing else. */
function normalTokens(toks: Tok[], dialect: Dialect): string[] {
  const out: string[] = [];
  for (const t of toks) {
    if (t.t === 'eof') break;
    if (t.t === 'id' && !t.quoted && t.v.toLowerCase() === 'as') continue;
    if (t.t === 'id') {
      const kw = !t.quoted && KEYWORDS.has(t.v.toLowerCase());
      out.push(kw ? `k:${t.v.toLowerCase()}` : `i:${fold(t, dialect)}`);
    } else out.push(`${t.t}:${t.v}`);
  }
  if (out[out.length - 1] === 'op:;') out.pop();
  return out;
}

/**
 * How the builder may open a statement: `editable` when generating it back
 * gives the same tokens (the text is left alone until the person edits);
 * `read-only` when it would rewrite something (`sql` is what it would
 * write); `text-only` when it does not parse or has comments, which a
 * regenerated statement cannot keep. `tableTypes` (table → column → type)
 * types the values as the canvas does.
 */
export function openMode(sql: string, dialect: Dialect, tableTypes: Record<string, Record<string, string>> = {}): OpenMode {
  let toks: Tok[];
  try {
    toks = tokenize(sql, dialect, true);
  } catch (e) {
    return { mode: 'text-only', error: loadErrorText(e) };
  }
  if (toks.some((t) => t.t === 'op' && t.v === '--')) return { mode: 'text-only', error: 'comments can’t be kept by the builder' };
  const r = parseSelect(sql, dialect);
  if (!r.ok) return { mode: 'text-only', error: r.error };
  const q = r.query;
  q.types = {};
  for (const s of [q.from!, ...q.joins.map((j) => j.table)]) {
    for (const [col, type] of Object.entries(tableTypes[s.table] ?? {})) q.types[`${s.alias}.${col}`] = type;
  }
  const g = buildSelect(q);
  return sameTokens(g, sql, dialect) ? { mode: 'editable', query: q } : { mode: 'read-only', query: q, sql: g };
}

/** The tokens openMode compares (normalised), or null when the text does not lex. */
export function tokensOf(sql: string, dialect: Dialect): string[] | null {
  try {
    return normalTokens(tokenize(sql, dialect), dialect);
  } catch {
    return null;
  }
}

/** Whether two statements are the same up to what openMode ignores. */
export function sameTokens(a: string, b: string, dialect: Dialect): boolean {
  const x = tokensOf(a, dialect);
  return !!x && x.join('\u0000') === tokensOf(b, dialect)?.join('\u0000');
}

/** One SELECT (or WITH … SELECT) statement — what "Use as a source" can wrap. */
export function isSingleQuery(sql: string, dialect: Dialect): boolean {
  try {
    const toks = tokenize(sql, dialect).filter((t) => t.t !== 'eof');
    const semi = toks.findIndex((t) => t.t === 'op' && t.v === ';');
    const first = toks[0];
    return first?.t === 'id' && /^(select|with)$/i.test(first.v) && (semi < 0 || semi === toks.length - 1);
  } catch {
    return false;
  }
}

/** Map a LIKE pattern back onto contains / starts / ends when it is one. */
function likeToOp(pat: string, not: boolean): Pick<Condition, 'op' | 'value'> {
  const unesc = (s: string): string | null => {
    let out = '';
    for (let i = 0; i < s.length; i++) {
      const c = s[i];
      if (c === '\\') {
        out += s[i + 1] ?? '';
        i++;
      } else if (c === '%' || c === '_') return null; // a real wildcard inside
      else out += c;
    }
    return out;
  };
  // A trailing % is a wildcard unless an odd run of backslashes escapes it.
  const wildEnd = pat.endsWith('%') && (pat.slice(0, -1).match(/\\*$/)?.[0].length ?? 0) % 2 === 0;
  // An empty inner text is no contains / starts / ends value (the model drops it).
  if (pat.length >= 2 && pat.startsWith('%') && wildEnd) {
    const inner = unesc(pat.slice(1, -1));
    if (inner) return { op: not ? 'NOT_CONTAINS' : 'CONTAINS', value: inner };
  }
  if (!not && wildEnd) {
    const inner = unesc(pat.slice(0, -1));
    if (inner) return { op: 'STARTS_WITH', value: inner };
  }
  if (!not && pat.startsWith('%')) {
    const inner = unesc(pat.slice(1));
    if (inner) return { op: 'ENDS_WITH', value: inner };
  }
  return { op: not ? 'NOT_LIKE' : 'LIKE', value: pat };
}

/** Merge same-conjunction children into their parent (a OR (b OR c) → a OR b OR c); NOT groups stay. */
function flatten(g: CondGroup): CondGroup {
  const items: (Condition | RawCondition | CondGroup)[] = [];
  for (const it of g.items) {
    if (it.kind === 'group' && it.conj === g.conj && !it.not) items.push(...flatten(it).items);
    else items.push(it.kind === 'group' ? flatten(it) : it);
  }
  return { ...g, items };
}

/** The top-level WHERE/HAVING is always a group; a single AND chain becomes it. */
function asTopGroup(g: CondGroup): CondGroup {
  if (g.items.length === 1) {
    const only = g.items[0];
    if (only.kind === 'group') return only;
    return { kind: 'group', id: g.id, conj: 'AND', items: [only] };
  }
  return g;
}
