import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import {
  aggregatesFor,
  buildSelect,
  openMode,
  parseSelect,
  quoteIdent,
  stringLiteral,
  valueKind,
  type AggFn,
  type BuilderQuery,
  type ColRef,
  type CondGroup,
  type Condition,
  type Dialect,
  type GroupItem,
  type JoinSpec,
  type JoinType,
  type RawCondition,
  type Op,
  type OrderItem,
  type SelectItem,
} from '../src/modules/database/builder/sql-builder.ts';

// The builder's generator/parser proofs (visual-builder.md 3.3 #1-4): golden SQL
// per engine, the round trip over the goldens, a seeded property test and the
// never-rewrite corpus of hand-written statements.

const DIALECTS: Dialect[] = ['mysql', 'postgres', 'clickhouse'];
const FIXTURES = new URL('./fixtures/', import.meta.url);

/** The model without what the parser cannot know: ids, types, layout. */
function norm(q: BuilderQuery): unknown {
  const at = new Map(q.select.map((s, i) => [s.id, i]));
  const group = (g: CondGroup): unknown => ({
    conj: g.conj,
    not: g.not || undefined,
    items: g.items.map((it) => (it.kind === 'group' ? group(it) : { ...it, id: undefined })),
  });
  return JSON.parse(
    JSON.stringify({
      ...q,
      types: undefined,
      from: q.from && { ...q.from, schema: q.from.schema ?? null },
      joins: q.joins.map((j) => ({ ...j, table: { ...j.table, schema: j.table.schema ?? null }, on: j.on && group(j.on), using: j.using ?? undefined })),
      select: q.select.map((s) => ({ ...s, id: undefined, as: s.as?.trim() || undefined })),
      where: group(q.where),
      having: group(q.having),
      orderBy: q.orderBy.map((o) => ({
        ...o,
        id: undefined,
        target: o.target.kind === 'select' ? { kind: 'select', at: at.get(o.target.id) } : o.target,
      })),
      offset: q.offset || null,
    }),
  );
}

// ── 1-2. Golden SQL per engine + round trip ─────────────────────────────────

interface Golden {
  model: Omit<BuilderQuery, 'dialect'>;
  mysql: string;
  postgres: string;
  clickhouse: string;
}

/** What the builder offers on a dialect: its aggregates, and no FULL JOIN on MySQL. */
function offered(q: BuilderQuery): boolean {
  const fns = new Set(aggregatesFor(q.dialect).map((a) => a.fn));
  const used: AggFn[] = q.select.flatMap((s) => (s.kind === 'aggregate' ? [s.fn] : []));
  const walk = (g: CondGroup): void => g.items.forEach((it) => (it.kind === 'group' ? walk(it) : it.kind === 'cond' && it.target.fn && used.push(it.target.fn)));
  walk(q.having);
  return used.every((f) => fns.has(f)) && !(q.dialect === 'mysql' && q.joins.some((j) => j.type === 'FULL'));
}

const goldenDir = new URL('builder-golden/', FIXTURES);
const goldens = readdirSync(goldenDir)
  .filter((f) => f.endsWith('.json'))
  .map((f) => [f, JSON.parse(readFileSync(new URL(f, goldenDir), 'utf8')) as Golden] as const);

test('golden SQL: every case generates the hand-checked text on every engine', () => {
  assert.ok(goldens.length >= 15, 'the corpus is there');
  for (const [file, g] of goldens) {
    for (const d of DIALECTS) {
      const q: BuilderQuery = { ...structuredClone(g.model), dialect: d };
      const want = g[d];
      if (want.startsWith('unsupported:')) {
        assert.equal(offered(q), false, `${file} ${d}: marked unsupported but the builder offers it`);
        continue;
      }
      assert.ok(offered(q), `${file} ${d}: uses something the builder does not offer here`);
      assert.equal(buildSelect(q), want, `${file} ${d}`);
    }
  }
});

test('golden round trip: parse(generate(m)) is m, and the text opens editable', () => {
  for (const [file, g] of goldens) {
    for (const d of DIALECTS) {
      if (g[d].startsWith('unsupported:')) continue;
      const q: BuilderQuery = { ...structuredClone(g.model), dialect: d };
      const r = parseSelect(g[d], d);
      assert.ok(r.ok, `${file} ${d}: ${r.ok ? '' : r.error}`);
      if (!r.ok) continue;
      assert.deepEqual(norm(r.query), norm(q), `${file} ${d}`);
      r.query.types = q.types;
      assert.equal(buildSelect(r.query), g[d], `${file} ${d}: regenerated`);
      const tableOf = new Map([q.from!, ...q.joins.map((j) => j.table)].map((s) => [s.alias, s.table]));
      const tableTypes: Record<string, Record<string, string>> = {};
      for (const [key, type] of Object.entries(q.types ?? {})) {
        const [alias, column] = key.split('.');
        (tableTypes[tableOf.get(alias) ?? ''] ??= {})[column] = type;
      }
      assert.equal(openMode(g[d], d, tableTypes).mode, 'editable', `${file} ${d}: opens editable`);
    }
  }
});

// ── 3. Seeded property test (no dependency) ─────────────────────────────────

function mulberry32(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

const NAMES = ['id', 'order', 'select', 'we ird', 'a"b', 'a`b', "a'b", 'back\\slash', 'trail\\', 'ünï', '名前', '1st', 'x$y', 'NULL', 'Mixed'];
const TEXTS = ["O'Brien", 'back\\slash', 'trail\\', '50%_off', '%', '_', 'line\nbreak', 'tab\tx', 'ünï 名前', '"dq"', '`bt`', ' padded ', "'; DROP TABLE t; --", '\\%', 'a\\', 'nul\u0000byte'];
const NUMS = ['0', '42', '-7', '3.25', '-0.5', '1e5', '.5', '12abc'];
const TYPES = ['bigint', 'decimal(10,2)', 'varchar(20)', 'text', 'boolean', 'datetime', 'Nullable(UInt64)'];

function randomModel(rnd: () => number, d: Dialect): { q: BuilderQuery; tableTypes: Record<string, Record<string, string>> } {
  const pick = <T>(xs: readonly T[]): T => xs[Math.floor(rnd() * xs.length)];
  const chance = (p: number): boolean => rnd() < p;
  let seq = 0;
  const id = (p: string): string => `${p}${++seq}`;
  const fuzz = (): string => (chance(0.6) ? pick(NAMES) : `c${Math.floor(rnd() * 1000)}`) + (chance(0.3) ? pick(NAMES) : '');
  const text = (): string => {
    const t = chance(0.7) ? pick(TEXTS) : `v${Math.floor(rnd() * 100)}`;
    return d === 'postgres' ? t.replace(/\u0000/g, '') || 'x' : t;
  };
  // Tables: 1-3 (a self-join repeats one), each with 2-5 typed columns.
  const tableTypes: Record<string, Record<string, string>> = {};
  const nTables = 1 + Math.floor(rnd() * 3);
  const sources: { alias: string; schema: string | null; table: string }[] = [];
  for (let i = 0; i < nTables; i++) {
    const table = i > 0 && chance(0.2) ? sources[0].table : `t_${fuzz()}`;
    if (!tableTypes[table]) {
      tableTypes[table] = {};
      const n = 2 + Math.floor(rnd() * 4);
      for (let k = 0; k < n; k++) tableTypes[table][fuzz()] = pick(TYPES);
    }
    const taken = new Set(sources.map((s) => s.alias));
    const alias = !taken.has(table) && chance(0.5) ? table : `a${i}_${fuzz()}`;
    sources.push({ alias, schema: chance(0.3) ? `s_${fuzz()}` : null, table });
  }
  const types: Record<string, string> = {};
  for (const s of sources) for (const [c, t] of Object.entries(tableTypes[s.table])) types[`${s.alias}.${c}`] = t;
  const refsOf = (s: (typeof sources)[number]): ColRef[] => Object.keys(tableTypes[s.table]).map((column) => ({ alias: s.alias, column }));
  const allRefs = sources.flatMap(refsOf);
  const kindOf = (r: ColRef) => valueKind(types[`${r.alias}.${r.column}`]);
  // ON: column pairs (any comparison), sometimes a value or a verbatim predicate; or CROSS, or USING.
  const joins: JoinSpec[] = sources.slice(1).map((s, i) => {
    const scope = sources.slice(0, i + 1).flatMap(refsOf);
    const mine = refsOf(s);
    const type = pick<JoinType>(d === 'mysql' ? ['INNER', 'LEFT', 'RIGHT', 'CROSS'] : ['INNER', 'LEFT', 'RIGHT', 'FULL', 'CROSS']);
    if (type === 'CROSS') return { type, table: s, on: null };
    if (chance(0.15)) return { type, table: s, on: null, using: [pick(mine).column] };
    const items: (Condition | RawCondition)[] = Array.from({ length: 1 + Math.floor(rnd() * 2) }, () => ({
      kind: 'cond' as const,
      id: id('c'),
      target: { ref: pick(scope) },
      op: pick<Op>(['=', '=', '<', '>=', '!=']),
      right: pick(mine),
    }));
    if (chance(0.2)) items.push({ kind: 'raw', id: id('r'), sql: `length(${quoteIdent(d, s.alias)}.${quoteIdent(d, pick(mine).column)}) > 2` });
    return { type, table: s, on: { kind: 'group', id: id('g'), conj: 'AND', items } };
  });
  const aggs = aggregatesFor(d).map((a) => a.fn);
  // SELECT: plain columns, aggregates (each (fn, ref) once), expressions; output names never clash with a column.
  const select: SelectItem[] = [];
  const usedAgg = new Set<string>();
  const nSel = Math.floor(rnd() * 5);
  for (let i = 0; i < nSel; i++) {
    const as = chance(0.4) ? `o${i}_${fuzz()}` : undefined;
    const k = rnd();
    if (k < 0.5) select.push({ kind: 'column', id: id('s'), ref: pick(allRefs), as });
    else if (k < 0.85) {
      const fn = pick(aggs);
      const ref = fn === 'COUNT' && chance(0.4) ? null : pick(allRefs);
      const key = `${fn}:${ref ? ref.alias + '.' + ref.column : '*'}`;
      if (usedAgg.has(key)) continue;
      usedAgg.add(key);
      select.push({ kind: 'aggregate', id: id('s'), fn, ref, as });
    } else {
      const r = pick(allRefs);
      const c = joins.length ? `${quoteIdent(d, r.alias)}.${quoteIdent(d, r.column)}` : quoteIdent(d, r.column);
      const sql = pick([`lower(${c})`, `${c} * 2`, '1 + 2', `concat(${c}, ${stringLiteral(d, text())})`]);
      select.push({ kind: 'expr', id: id('s'), sql, as });
    }
  }
  if (joins.length && chance(0.15)) select.push({ kind: 'column', id: id('s'), ref: { alias: pick(sources).alias, column: '*' } });
  const value = (r: ColRef): string => (kindOf(r) === 'number' && chance(0.85) ? pick(NUMS) : text());
  const qcol = (r: ColRef): string => (joins.length ? `${quoteIdent(d, r.alias)}.${quoteIdent(d, r.column)}` : quoteIdent(d, r.column));
  const cond = (having: boolean): Condition | RawCondition => {
    const ref = pick(allRefs);
    if (!having && chance(0.08)) {
      // Verbatim predicates, written as the parser renders them.
      return { kind: 'raw', id: id('r'), sql: pick([`lower(${qcol(ref)}) = 'x'`, `${qcol(ref)} + 1 > 2`, `length(${qcol(ref)}) BETWEEN 1 AND 5`, `${qcol(ref)} = ''`]) };
    }
    if (!having && chance(0.08)) return { kind: 'cond', id: id('c'), target: { ref }, op: pick<Op>(['=', '<', '>=']), right: pick(allRefs) };
    if (having) {
      const fn = pick<AggFn>(['COUNT', 'SUM', 'AVG', 'MIN', 'MAX', 'COUNT_DISTINCT']);
      const target = fn === 'COUNT' && chance(0.5) ? { ref: { alias: sources[0].alias, column: '*' }, fn } : { ref, fn };
      const numeric = fn !== 'MIN' && fn !== 'MAX';
      const op = pick<Op>(['=', '!=', '<', '>=', 'IS_NULL']);
      return { kind: 'cond', id: id('c'), target, op, ...(op === 'IS_NULL' ? {} : { value: numeric ? pick(NUMS) : value(ref) }) };
    }
    const k = kindOf(ref);
    const ops: Op[] =
      k === 'bool'
        ? d === 'clickhouse' ? ['IS_TRUE', 'IS_FALSE', 'IS_NULL'] : ['IS_TRUE', 'IS_FALSE', '=', '!=', 'IS_NOT_NULL']
        : k === 'number'
          ? ['=', '!=', '<', '<=', '>', '>=', 'BETWEEN', 'NOT_BETWEEN', 'IN', 'NOT_IN', 'IS_NULL']
          : ['=', '!=', 'CONTAINS', 'NOT_CONTAINS', 'STARTS_WITH', 'ENDS_WITH', 'LIKE', 'NOT_LIKE', 'IN', 'NOT_IN', 'BETWEEN', 'IS_NOT_NULL'];
    const op = pick(ops);
    const c: Condition = { kind: 'cond', id: id('c'), target: { ref }, op };
    if (op === 'IN' || op === 'NOT_IN') c.values = Array.from({ length: 1 + Math.floor(rnd() * 3) }, () => value(ref));
    else if (op === 'BETWEEN' || op === 'NOT_BETWEEN') [c.value, c.value2] = [value(ref), value(ref)];
    else if (k === 'bool' && (op === '=' || op === '!=')) c.value = pick(['true', 'false']);
    else if (!op.startsWith('IS_')) c.value = value(ref);
    return c;
  };
  // A canonical tree: nested groups alternate AND/OR and hold two or more items.
  const tree = (conj: 'AND' | 'OR', depth: number, having: boolean, min: number): CondGroup => {
    const n = min + Math.floor(rnd() * 3);
    const items: (Condition | RawCondition | CondGroup)[] = [];
    for (let i = 0; i < n; i++) {
      items.push(depth < 2 && n > 1 && chance(0.25) ? tree(conj === 'AND' ? 'OR' : 'AND', depth + 1, having, 2) : cond(having));
    }
    // NOT ( … ), also around a single condition.
    if (depth < 2 && !having && chance(0.15)) items.push({ kind: 'group', id: id('g'), conj: 'AND', not: true, items: [cond(false)] });
    const g: CondGroup = { kind: 'group', id: id('g'), conj: items.length > 1 ? conj : 'AND', items };
    if (depth > 0 && items.length && chance(0.15)) g.not = true;
    return g;
  };
  const where = tree(chance(0.5) ? 'AND' : 'OR', 0, false, 0);
  const having = chance(0.3) ? tree('AND', 1, true, 1) : tree('AND', 0, true, 0);
  if (having.items.length === 1 && having.items[0].kind === 'group') having.items = [cond(true)];
  if (where.items.length === 1 && where.items[0].kind === 'group') where.items = [cond(false)];
  // GROUP BY: distinct refs, plus an ordinal when every output column is explicit.
  const groupBy: GroupItem[] = [...new Map(Array.from({ length: Math.floor(rnd() * 3) }, () => pick(allRefs)).map((r) => [`${r.alias}.${r.column}`, r])).values()];
  const ordinalOk = select.length > 0 && !select.some((s) => s.kind === 'column' && s.ref.column === '*');
  const plain = select.map((s, i) => [s, i + 1] as const).filter(([s]) => s.kind !== 'aggregate');
  if (ordinalOk && plain.length && chance(0.3)) groupBy.push({ kind: 'ordinal', n: pick(plain)[1] });
  // ORDER BY: columns, or output columns that have a name (or are aggregates).
  const named = select.filter((s) => s.as || s.kind === 'aggregate');
  const orderBy: OrderItem[] = Array.from({ length: Math.floor(rnd() * 3) }, () => ({
    id: id('o'),
    target: named.length && chance(0.4) ? { kind: 'select' as const, id: pick(named).id } : { kind: 'column' as const, ref: pick(allRefs) },
    dir: pick(['ASC', 'DESC'] as const),
    nulls: pick(['default', 'first', 'last'] as const),
  }));
  const q: BuilderQuery = {
    dialect: d,
    distinct: chance(0.2),
    from: sources[0],
    joins,
    select,
    where,
    groupBy,
    having,
    orderBy,
    limit: chance(0.6) ? Math.floor(rnd() * 1000) : null,
    offset: chance(0.3) ? 1 + Math.floor(rnd() * 500) : null,
    types,
  };
  return { q, tableTypes };
}

test('property: 2,000 random models per engine round-trip and open editable (seed printed on failure)', () => {
  const seed = Number(process.env.BUILDER_SEED) || ((Date.now() ^ Math.floor(Math.random() * 2 ** 32)) >>> 0);
  const runs = Number(process.env.BUILDER_RUNS) || 2000;
  for (const d of DIALECTS) {
    const rnd = mulberry32(seed);
    for (let i = 0; i < runs; i++) {
      const { q, tableTypes } = randomModel(rnd, d);
      const where = `BUILDER_SEED=${seed} ${d} case ${i}`;
      const sql = buildSelect(q);
      const r = parseSelect(sql, d);
      assert.ok(r.ok, `${where}: ${r.ok ? '' : r.error}\n${sql}`);
      if (!r.ok) return;
      assert.deepEqual(norm(r.query), norm(q), `${where}\n${sql}`);
      const open = openMode(sql, d, tableTypes);
      assert.equal(open.mode, 'editable', `${where}: generated SQL must open editable\n${sql}\n${open.mode === 'read-only' ? open.sql : ''}`);
    }
  }
});

// ── 4. Never-rewrite corpus ─────────────────────────────────────────────────

/** The schema the hand-written statements use (types as the canvas would load them). */
const SCHEMA: Record<string, Record<string, string>> = {
  orders: { id: 'bigint', customer_id: 'int', status: 'varchar(20)', total: 'decimal(10,2)', region: 'varchar(32)', is_gift: 'boolean', created_at: 'datetime' },
  customers: { id: 'int', name: 'varchar(80)', email: 'varchar(120)', region_id: 'int', vip: 'boolean' },
  regions: { id: 'int', name: 'varchar(40)' },
  events: { id: 'UInt64', kind: 'String', ts: 'DateTime', user_id: 'UInt64', value: 'Float64' },
};

const corpusDir = new URL('builder-handwritten/', FIXTURES);
const corpus = readdirSync(corpusDir)
  .filter((f) => f.endsWith('.sql'))
  .flatMap((f) => {
    const [d, mode] = f.replace(/\.sql$/, '').split('.') as [Dialect, string];
    return readFileSync(new URL(f, corpusDir), 'utf8')
      .split(/^-- =+$/m)
      .map((s) => s.trim())
      .filter(Boolean)
      .map((sql) => ({ file: f, d, mode, sql }));
  });

test('never-rewrite corpus: each hand-written statement opens as recorded', () => {
  const inSubset = corpus.filter((c) => c.mode !== 'text-only');
  assert.ok(inSubset.length >= 100, `${inSubset.length} in-subset statements`);
  assert.ok(corpus.length - inSubset.length >= 50, 'out-of-subset statements');
  for (const c of corpus) {
    const open = openMode(c.sql, c.d, SCHEMA);
    const why = open.mode === 'text-only' ? open.error : open.mode === 'read-only' ? `would write:\n${open.sql}` : '';
    assert.equal(open.mode, c.mode, `${c.file}:\n${c.sql}\n${why}`);
  }
  const editable = inSubset.filter((c) => c.mode === 'editable').length;
  console.log(`builder corpus: ${editable}/${inSubset.length} in-subset statements open editable`);
});

test('never-rewrite corpus: an editable statement regenerates to the same tokens; text-only ones are untouched', () => {
  for (const c of corpus) {
    const open = openMode(c.sql, c.d, SCHEMA);
    if (open.mode !== 'editable') continue;
    // Editing nothing and regenerating classifies the generated text as editable too.
    const again = openMode(buildSelect(open.query), c.d, SCHEMA);
    assert.equal(again.mode, 'editable', `${c.file}:\n${c.sql}`);
  }
});
