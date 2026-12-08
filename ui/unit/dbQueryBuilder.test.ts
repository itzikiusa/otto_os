import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  buildSelect,
  emptyGroup,
  emptyQuery,
  escapeLike,
  findTable,
  literal,
  mergeGroupBy,
  opsFor,
  parseSelect,
  quoteIdent,
  splitList,
  stringLiteral,
  suggestGroupBy,
  validate,
  valueKind,
  type BuilderQuery,
  type Condition,
  type Dialect,
} from '../src/modules/database/builder/sql-builder.ts';

// The visual query builder's SQL layer: dialect quoting, value escaping
// (injection-safety), clause generation and the parse-back round trip.

const DIALECTS: Dialect[] = ['mysql', 'postgres', 'clickhouse'];

function ordersQuery(d: Dialect): BuilderQuery {
  const q = emptyQuery(d);
  q.from = { alias: 'orders', schema: 'shop', table: 'orders' };
  q.types = {
    'orders.id': 'bigint',
    'orders.status': 'varchar(20)',
    'orders.total': 'decimal(10,2)',
    'orders.region': 'varchar(32)',
    'orders.is_gift': 'tinyint(1)',
    'orders.created_at': 'datetime',
    'orders.customer_id': 'int',
  };
  return q;
}
const col = (column: string, alias = 'orders') => ({ alias, column });
let n = 0;
const cond = (c: Omit<Condition, 'kind' | 'id'>): Condition => ({ kind: 'cond', id: `t${++n}`, ...c });

// ── Quoting & escaping ──────────────────────────────────────────────────────

test('identifiers: backticks for MySQL/ClickHouse, double quotes for Postgres, quote chars escaped', () => {
  assert.equal(quoteIdent('mysql', 'order'), '`order`');
  assert.equal(quoteIdent('mysql', 'we`ird'), '`we``ird`');
  assert.equal(quoteIdent('postgres', 'Order'), '"Order"');
  assert.equal(quoteIdent('postgres', 'we"ird'), '"we""ird"');
  assert.equal(quoteIdent('clickhouse', 'we`ird'), '`we``ird`');
  assert.equal(quoteIdent('clickhouse', 'back\\slash'), '`back\\\\slash`');
});

test('string literals: quotes and backslashes escaped per dialect', () => {
  assert.equal(stringLiteral('mysql', "O'Brien"), "'O''Brien'");
  assert.equal(stringLiteral('mysql', 'a\\b'), "'a\\\\b'");
  assert.equal(stringLiteral('postgres', "O'Brien"), "'O''Brien'");
  assert.equal(stringLiteral('postgres', 'a\\b'), "'a\\b'"); // standard_conforming_strings
  assert.equal(stringLiteral('clickhouse', "O'Brien"), "'O''Brien'");
  assert.equal(stringLiteral('clickhouse', 'a\\b'), "'a\\\\b'");
  assert.equal(stringLiteral('mysql', 'nul\0byte'), "'nul\\0byte'");
  assert.equal(stringLiteral('postgres', 'nul\0byte'), "'nulbyte'");
});

test('injection attempts stay inside one literal on every dialect', () => {
  const evil = "x'); DROP TABLE orders; --";
  for (const d of DIALECTS) {
    const q = ordersQuery(d);
    q.where.items.push(cond({ target: { ref: col('status') }, op: '=', value: evil }));
    const sql = buildSelect(q);
    // Re-tokenising the generated SQL must give back exactly the typed value.
    const back = parseSelect(sql, d);
    assert.ok(back.ok, `${d}: ${sql}`);
    if (!back.ok) return;
    const c = back.query.where.items[0] as Condition;
    assert.equal(c.value, evil, d);
    // …and it is ONE predicate: nothing leaked out of the literal into the
    // statement (a leak would add clauses or fail to parse at all).
    assert.equal(back.query.where.items.length, 1, d);
    assert.equal(back.query.limit, 100, `${d}: the LIMIT still ends the statement`);
  }
  // Backslash-quote tricks for the backslash-escaping dialects.
  for (const d of ['mysql', 'clickhouse'] as const) {
    const q = ordersQuery(d);
    q.where.items.push(cond({ target: { ref: col('status') }, op: '=', value: "\\' OR 1=1 -- " }));
    const back = parseSelect(buildSelect(q), d);
    assert.ok(back.ok);
    if (back.ok) assert.equal((back.query.where.items[0] as Condition).value, "\\' OR 1=1 -- ");
  }
});

test('values: numbers bare only when numeric; text columns always quoted', () => {
  assert.equal(literal('mysql', '42', 'number'), '42');
  assert.equal(literal('mysql', '-3.5e2', 'number'), '-3.5e2');
  assert.equal(literal('mysql', '42; DROP TABLE t', 'number'), "'42; DROP TABLE t'");
  assert.equal(literal('mysql', '0x1F', 'number'), "'0x1F'");
  assert.equal(literal('mysql', '123', 'string'), "'123'");
  assert.equal(literal('postgres', 'true', 'bool'), 'TRUE');
  assert.equal(literal('clickhouse', '0', 'bool'), 'false');
});

test('LIKE helpers escape wildcards so user text matches literally', () => {
  assert.equal(escapeLike('50%_off\\'), '50\\%\\_off\\\\');
  const q = ordersQuery('mysql');
  q.where.items.push(cond({ target: { ref: col('status') }, op: 'CONTAINS', value: '50%' }));
  assert.match(buildSelect(q), /WHERE `status` LIKE '%50\\\\%%'/);
  const pg = ordersQuery('postgres');
  pg.where.items.push(cond({ target: { ref: col('status') }, op: 'STARTS_WITH', value: 'a_b' }));
  assert.match(buildSelect(pg), /WHERE "status" LIKE 'a\\_b%'/);
});

test('IN lists: quoted items keep commas; every item escaped', () => {
  assert.deepEqual(splitList("paid, shipped, 'a, b', \"x\"\"y\""), ['paid', 'shipped', 'a, b', 'x"y']);
  const q = ordersQuery('mysql');
  q.where.items.push(cond({ target: { ref: col('status') }, op: 'IN', values: ['paid', "it's"] }));
  q.where.items.push(cond({ target: { ref: col('customer_id') }, op: 'NOT_IN', values: ['1', '2', 'x'] }));
  const sql = buildSelect(q);
  assert.match(sql, /`status` IN \('paid', 'it''s'\)/);
  assert.match(sql, /`customer_id` NOT IN \(1, 2, 'x'\)/);
});

test('operators follow the column type', () => {
  assert.equal(valueKind('BIGINT UNSIGNED'), 'number');
  assert.equal(valueKind('Nullable(UInt64)'), 'number');
  assert.equal(valueKind('tinyint(1)'), 'bool');
  assert.equal(valueKind('timestamptz'), 'time');
  assert.equal(valueKind('varchar(20)'), 'string');
  assert.ok(opsFor('number').includes('BETWEEN'));
  assert.ok(!opsFor('number').includes('CONTAINS'));
  assert.ok(opsFor('string').includes('CONTAINS'));
  assert.equal(opsFor('bool')[0], 'IS_TRUE');
});

// ── Clauses ─────────────────────────────────────────────────────────────────

function reportQuery(d: Dialect): BuilderQuery {
  const q = ordersQuery(d);
  q.select = [
    { kind: 'column', id: 's1', ref: col('region') },
    { kind: 'aggregate', id: 's2', fn: 'COUNT', ref: null, as: 'orders' },
    { kind: 'aggregate', id: 's3', fn: 'SUM', ref: col('total'), as: 'revenue' },
    { kind: 'aggregate', id: 's4', fn: 'COUNT_DISTINCT', ref: col('customer_id'), as: 'buyers' },
  ];
  const g = emptyGroup('OR');
  g.items.push(cond({ target: { ref: col('status') }, op: '=', value: 'paid' }));
  g.items.push(cond({ target: { ref: col('status') }, op: '=', value: 'shipped' }));
  q.where.items.push(g);
  q.where.items.push(cond({ target: { ref: col('created_at') }, op: '>=', value: '2026-01-01' }));
  q.groupBy = [col('region')];
  q.having.items.push(cond({ target: { ref: col('total'), fn: 'SUM' }, op: '>', value: '1000' }));
  q.orderBy = [{ id: 'o1', target: { kind: 'select', id: 's3' }, dir: 'DESC', nulls: 'last' }];
  q.limit = 20;
  q.offset = 40;
  return q;
}

test('GROUP BY / aggregates / HAVING / ORDER BY / LIMIT — MySQL', () => {
  assert.equal(
    buildSelect(reportQuery('mysql')),
    [
      'SELECT ',
      '  `region`,',
      '  COUNT(*) AS `orders`,',
      '  SUM(`total`) AS `revenue`,',
      '  COUNT(DISTINCT `customer_id`) AS `buyers`',
      'FROM `shop`.`orders`',
      "WHERE (`status` = 'paid' OR `status` = 'shipped')",
      "  AND `created_at` >= '2026-01-01'",
      'GROUP BY `region`',
      'HAVING SUM(`total`) > 1000',
      'ORDER BY `revenue` IS NULL ASC, `revenue` DESC',
      'LIMIT 20 OFFSET 40;',
    ].join('\n'),
  );
});

test('same model — PostgreSQL (double quotes, native NULLS LAST)', () => {
  const sql = buildSelect(reportQuery('postgres'));
  assert.match(sql, /FROM "shop"\."orders"/);
  assert.match(sql, /COUNT\(DISTINCT "customer_id"\) AS "buyers"/);
  assert.match(sql, /ORDER BY "revenue" DESC NULLS LAST/);
  assert.match(sql, /HAVING SUM\("total"\) > 1000/);
});

test('same model — ClickHouse (uniqExact, native NULLS LAST)', () => {
  const sql = buildSelect(reportQuery('clickhouse'));
  assert.match(sql, /uniqExact\(`customer_id`\) AS `buyers`/);
  assert.match(sql, /ORDER BY `revenue` DESC NULLS LAST/);
});

test('joins qualify every column; multi-column ON; aliases only when they differ', () => {
  const q = ordersQuery('postgres');
  q.from = { alias: 'o', schema: 'public', table: 'orders' };
  q.joins = [
    {
      type: 'LEFT',
      table: { alias: 'customers', schema: 'public', table: 'customers' },
      on: {
        kind: 'group',
        id: 'on',
        conj: 'AND',
        items: [
          cond({ target: { ref: col('customer_id', 'o') }, op: '=', right: col('id', 'customers') }),
          cond({ target: { ref: col('region', 'o') }, op: '=', right: col('region', 'customers') }),
        ],
      },
    },
  ];
  q.select = [
    { kind: 'column', id: 'a', ref: col('id', 'o') },
    { kind: 'column', id: 'b', ref: col('email', 'customers'), as: 'customer' },
  ];
  q.limit = null;
  assert.equal(
    buildSelect(q),
    [
      'SELECT "o"."id", "customers"."email" AS "customer"',
      'FROM "public"."orders" AS "o"',
      'LEFT JOIN "public"."customers" ON "o"."customer_id" = "customers"."id" AND "o"."region" = "customers"."region";',
    ].join('\n'),
  );
});

test('incomplete rows are skipped, never emitted half-typed', () => {
  const q = ordersQuery('mysql');
  q.where.items.push(cond({ target: { ref: col('status') }, op: '=', value: '' }));
  q.where.items.push(cond({ target: { ref: col('total') }, op: 'BETWEEN', value: '1', value2: '' }));
  q.where.items.push(cond({ target: { ref: col('shipped_at') }, op: 'IS_NULL' }));
  q.where.items.push(emptyGroup('OR'));
  assert.equal(buildSelect(q), 'SELECT *\nFROM `shop`.`orders`\nWHERE `shipped_at` IS NULL\nLIMIT 100;');
});

test('booleans: IS TRUE on MySQL/Postgres, = true on ClickHouse', () => {
  for (const [d, re] of [
    ['mysql', /`is_gift` IS TRUE/],
    ['postgres', /"is_gift" IS TRUE/],
    ['clickhouse', /`is_gift` = true/],
  ] as const) {
    const q = ordersQuery(d);
    q.where.items.push(cond({ target: { ref: col('is_gift') }, op: 'IS_TRUE' }));
    assert.match(buildSelect(q), re, d);
  }
});

test('OFFSET without LIMIT: MySQL gets the max-limit idiom', () => {
  const q = ordersQuery('mysql');
  q.limit = null;
  q.offset = 10;
  assert.match(buildSelect(q), /LIMIT 18446744073709551615 OFFSET 10;$/);
  const pg = ordersQuery('postgres');
  pg.limit = null;
  pg.offset = 10;
  assert.match(buildSelect(pg), /\nOFFSET 10;$/);
});

// ── Validation ──────────────────────────────────────────────────────────────

test('validate: loose columns under GROUP BY, with a one-click fix', () => {
  const q = ordersQuery('mysql');
  q.select = [
    { kind: 'column', id: 'a', ref: col('region') },
    { kind: 'column', id: 'b', ref: col('status') },
    { kind: 'aggregate', id: 'c', fn: 'COUNT', ref: null },
  ];
  q.groupBy = [col('region')];
  const issues = validate(q);
  const err = issues.find((i) => i.level === 'error');
  assert.ok(err);
  assert.match(err!.message, /status is selected but neither grouped nor aggregated/);
  assert.deepEqual(err!.fix?.refs, [col('status')]);
  assert.deepEqual(suggestGroupBy(q), [col('status')]);
});

test('a column selected twice is grouped once (the GROUP BY chips are keyed by alias.column)', () => {
  const q = ordersQuery('mysql');
  // Tick a column, then "+ Column" (which appends the same first column), then
  // "+ Aggregate": autoGroup → suggestGroupBy, and the "Group by them" fix.
  q.select = [
    { kind: 'column', id: 'a', ref: col('region') },
    { kind: 'column', id: 'b', ref: col('region') },
    { kind: 'aggregate', id: 'c', fn: 'COUNT', ref: null },
  ];
  q.groupBy = [];
  assert.deepEqual(suggestGroupBy(q), [col('region')]);
  const err = validate(q).find((i) => i.fix?.kind === 'group-by');
  assert.deepEqual(err?.fix?.refs, [col('region')]);
  assert.match(err!.message, /^region is selected/);
  // The fix never re-adds a ref the GROUP BY already holds.
  assert.deepEqual(mergeGroupBy([col('region')], [col('region'), col('status'), col('status')]), [col('region'), col('status')]);
});

test('validate: duplicate output names, SUM of text, OFFSET without ORDER BY', () => {
  const q = ordersQuery('mysql');
  q.select = [
    { kind: 'aggregate', id: 'a', fn: 'SUM', ref: col('status'), as: 'x' },
    { kind: 'aggregate', id: 'b', fn: 'COUNT', ref: null, as: 'x' },
  ];
  q.offset = 5;
  const msgs = validate(q).map((i) => i.message).join('\n');
  assert.match(msgs, /“x” is used 2 times/);
  assert.match(msgs, /SUM of status/);
  assert.match(msgs, /OFFSET without ORDER BY/);
});

// ── Round trip ──────────────────────────────────────────────────────────────

test('round trip: build → parse → build is stable on every dialect', () => {
  for (const d of DIALECTS) {
    for (const make of [reportQuery, ordersQuery]) {
      const q = make(d);
      const sql = buildSelect(q);
      const back = parseSelect(sql, d);
      assert.ok(back.ok, `${d}: ${back.ok ? '' : back.error}\n${sql}`);
      if (!back.ok) continue;
      back.query.types = q.types;
      assert.equal(buildSelect(back.query), sql, d);
    }
  }
});

test('round trip: contains / starts-with / IN / BETWEEN / NULL come back as builder operators', () => {
  const q = ordersQuery('mysql');
  q.where.items.push(cond({ target: { ref: col('status') }, op: 'CONTAINS', value: '50%' }));
  q.where.items.push(cond({ target: { ref: col('region') }, op: 'STARTS_WITH', value: 'eu' }));
  q.where.items.push(cond({ target: { ref: col('total') }, op: 'BETWEEN', value: '10', value2: '20' }));
  q.where.items.push(cond({ target: { ref: col('customer_id') }, op: 'IN', values: ['1', '2'] }));
  q.where.items.push(cond({ target: { ref: col('notes') }, op: 'IS_NOT_NULL' }));
  const back = parseSelect(buildSelect(q), 'mysql');
  assert.ok(back.ok);
  if (!back.ok) return;
  const ops = back.query.where.items.map((c) => (c as Condition).op);
  assert.deepEqual(ops, ['CONTAINS', 'STARTS_WITH', 'BETWEEN', 'IN', 'IS_NOT_NULL']);
  assert.equal((back.query.where.items[0] as Condition).value, '50%');
});

test('parse: hand-written SQL the builder can hold', () => {
  const r = parseSelect(
    'select o.region, count(*) as n from shop.orders o join shop.customers c on c.id = o.customer_id ' +
      "where o.status <> 'x' and (o.total > 5 or o.total < 1) group by o.region having count(*) >= 2 " +
      'order by n desc limit 5, 10',
    'mysql',
  );
  assert.ok(r.ok, r.ok ? '' : r.error);
  if (!r.ok) return;
  assert.equal(r.query.from?.alias, 'o');
  assert.equal(r.query.joins[0].table.alias, 'c');
  // ON is kept as written (no side swap), so the text reopens unchanged.
  assert.deepEqual({ ...r.query.joins[0].on?.items[0], id: '' }, { kind: 'cond', id: '', target: { ref: col('id', 'c') }, op: '=', right: col('customer_id', 'o') });
  assert.equal(r.query.where.conj, 'AND');
  assert.equal(r.query.where.items[1].kind, 'group');
  assert.equal(r.query.groupBy.length, 1);
  assert.equal(r.query.having.items.length, 1);
  assert.equal(r.query.orderBy[0].target.kind, 'select');
  assert.equal(r.query.limit, 10);
  assert.equal(r.query.offset, 5);
});

test('parse: what the builder cannot hold is refused with a reason', () => {
  for (const sql of [
    'SELECT * FROM a UNION SELECT * FROM b',
    'SELECT * FROM (SELECT 1) t',
    'SELECT * FROM t WHERE id IN (SELECT 1)',
    'WITH x AS (SELECT 1) SELECT * FROM x',
    'SELECT * FROM a JOIN b',
  ]) {
    const r = parseSelect(sql, 'mysql');
    assert.equal(r.ok, false, sql);
  }
  // Expressions in the SELECT list are kept verbatim, not refused.
  const r = parseSelect("SELECT CONCAT(first, ' ', last) AS full_name, id FROM people", 'mysql');
  assert.ok(r.ok);
  if (r.ok) {
    assert.equal(r.query.select[0].kind, 'expr');
    assert.equal(r.query.select[0].as, 'full_name');
    assert.match(buildSelect(r.query), /CONCAT\(first, ' ', last\) AS `full_name`, `id`/);
  }
});

// ── C-476: forms the parser refused to rewrite, and ordinals / name case ────

test('parse: IS NOT TRUE / IS NOT FALSE stay verbatim, never rewritten to IS FALSE / IS TRUE (#155)', () => {
  for (const d of DIALECTS) {
    for (const w of ['TRUE', 'FALSE', 'true']) {
      const r = parseSelect(`SELECT * FROM t WHERE a IS NOT ${w}`, d);
      assert.ok(r.ok, `${d} IS NOT ${w}`);
      if (r.ok) assert.deepEqual({ ...r.query.where.items[0], id: '' }, { kind: 'raw', id: '', sql: `a IS NOT ${w}` });
    }
    assert.ok(parseSelect('SELECT * FROM t WHERE a IS TRUE AND b IS FALSE', d).ok, d);
  }
});

test('parse: ClickHouse FINAL and ANY/ALL/ASOF/GLOBAL joins are refused, not read as aliases (#156)', () => {
  for (const sql of [
    'SELECT * FROM events FINAL',
    'SELECT * FROM events FINAL WHERE id = 1',
    'SELECT * FROM events SAMPLE 0.1',
    'SELECT * FROM a ANY LEFT JOIN b ON a.id = b.id',
    'SELECT * FROM a ALL INNER JOIN b ON a.id = b.id',
    'SELECT * FROM a ASOF JOIN b ON a.id = b.id',
    'SELECT * FROM a GLOBAL JOIN b ON a.id = b.id',
    'SELECT * FROM a AS x GLOBAL INNER JOIN b ON x.id = b.id',
    'SELECT * FROM a ARRAY JOIN tags',
  ]) {
    const r = parseSelect(sql, 'clickhouse');
    assert.equal(r.ok, false, sql);
  }
  const r = parseSelect('SELECT * FROM events FINAL', 'clickhouse');
  if (!r.ok) assert.match(r.error, /“FINAL” is beyond what the builder can edit/);
  // A real alias still parses.
  const ok = parseSelect('SELECT e.id FROM events e', 'clickhouse');
  assert.ok(ok.ok && ok.query.from?.alias === 'e');
});

test('parse: = TRUE stays a comparison on MySQL/Postgres (x = 1 is not x IS TRUE); ClickHouse = true is IS TRUE', () => {
  for (const d of ['mysql', 'postgres'] as const) {
    const r = parseSelect('SELECT * FROM orders WHERE is_gift = TRUE AND x != false', d);
    assert.ok(r.ok, d);
    if (!r.ok) continue;
    const [a, b] = r.query.where.items as Condition[];
    assert.deepEqual([a.op, a.value, b.op, b.value], ['=', 'true', '!=', 'false'], d);
    r.query.types = { 'orders.is_gift': 'boolean', 'orders.x': 'boolean' };
    assert.match(buildSelect(r.query), d === 'mysql' ? /WHERE `is_gift` = TRUE\n  AND `x` <> FALSE/ : /WHERE "is_gift" = TRUE/);
  }
  const ch = parseSelect('SELECT * FROM t WHERE a = true', 'clickhouse');
  assert.ok(ch.ok && (ch.query.where.items[0] as Condition).op === 'IS_TRUE');
});

test('parse: GROUP BY / ORDER BY ordinals point at the output columns (#166)', () => {
  const r = parseSelect('SELECT status, COUNT(*) AS n FROM t GROUP BY 1 ORDER BY 2 DESC', 'mysql');
  assert.ok(r.ok, r.ok ? '' : r.error);
  if (!r.ok) return;
  assert.deepEqual(r.query.groupBy, [{ kind: 'ordinal', n: 1 }]);
  assert.deepEqual(r.query.orderBy[0].target, { kind: 'select', id: r.query.select[1].id });
  const sql = buildSelect(r.query);
  assert.match(sql, /GROUP BY 1\nORDER BY `n` DESC;$/);
  assert.deepEqual(validate(r.query), [], 'the ordinal groups status');
  for (const bad of [
    'SELECT status FROM t GROUP BY 2',
    'SELECT status FROM t GROUP BY 0',
    'SELECT * FROM t GROUP BY 1',
    'SELECT *, status FROM t ORDER BY 2',
    'SELECT t.*, status FROM t ORDER BY 2',
    'SELECT status FROM t ORDER BY 1.5',
  ]) {
    assert.equal(parseSelect(bad, 'mysql').ok, false, bad);
  }
});

test('validate: a GROUP BY ordinal that points at an aggregate or past the list is an error', () => {
  const q = ordersQuery('postgres');
  q.select = [
    { kind: 'column', id: 'a', ref: col('region') },
    { kind: 'aggregate', id: 'b', fn: 'COUNT', ref: null },
  ];
  q.groupBy = [{ kind: 'ordinal', n: 2 }];
  assert.match(validate(q).map((i) => i.message).join('\n'), /GROUP BY 2 doesn’t point at a column/);
  q.groupBy = [{ kind: 'ordinal', n: 1 }];
  assert.deepEqual(validate(q), []);
  assert.deepEqual(suggestGroupBy(q), []);
  assert.deepEqual(mergeGroupBy(q.groupBy, [col('status')]), [{ kind: 'ordinal', n: 1 }, col('status')]);
});

test('parse: unquoted names fold to lower case on Postgres only; quoted names are kept (#164)', () => {
  const pg = parseSelect('SELECT Status, COUNT(*) AS Total FROM Shop.Orders O ORDER BY Total', 'postgres');
  assert.ok(pg.ok, pg.ok ? '' : pg.error);
  if (pg.ok) {
    assert.deepEqual(pg.query.from, { alias: 'o', schema: 'shop', table: 'orders' });
    assert.deepEqual((pg.query.select[0] as { ref: unknown }).ref, { alias: 'o', column: 'status' });
    assert.equal(pg.query.select[1].as, 'total');
    assert.equal(pg.query.orderBy[0].target.kind, 'select');
  }
  const quoted = parseSelect('SELECT "Status" FROM "Orders"', 'postgres');
  assert.ok(quoted.ok && quoted.query.from?.table === 'Orders');
  const my = parseSelect('SELECT Status FROM Orders', 'mysql');
  assert.ok(my.ok && my.query.from?.table === 'Orders');
});

test('findTable: MySQL falls back to the one case-insensitive match; Postgres and ClickHouse are exact (#164)', () => {
  const list = [{ label: 'orders' }, { label: 'Users' }, { label: 'users' }];
  assert.equal(findTable(list, 'Orders', 'mysql'), list[0]);
  assert.equal(findTable(list, 'users', 'mysql'), list[2], 'an exact hit wins');
  assert.equal(findTable(list, 'USERS', 'mysql'), undefined, 'two case-insensitive hits: ambiguous');
  assert.equal(findTable(list, 'Orders', 'postgres'), undefined);
  assert.equal(findTable(list, 'Orders', 'clickhouse'), undefined);
});

test('round trip: what the property test found — aggregate NULLS emulation, STRING_AGG in ORDER BY, LIKE ending in a backslash, MySQL no-limit', () => {
  const my = ordersQuery('mysql');
  my.select = [{ kind: 'column', id: 'a', ref: col('region') }, { kind: 'aggregate', id: 'b', fn: 'MAX', ref: col('total') }];
  my.groupBy = [col('region')];
  my.orderBy = [{ id: 'o', target: { kind: 'select', id: 'b' }, dir: 'DESC', nulls: 'first' }];
  my.where.items.push(cond({ target: { ref: col('status') }, op: 'CONTAINS', value: 'a\\' }));
  my.limit = null;
  my.offset = 5;
  const pg = ordersQuery('postgres');
  pg.select = [{ kind: 'aggregate', id: 'b', fn: 'STRING_AGG', ref: col('status') }];
  pg.orderBy = [{ id: 'o', target: { kind: 'select', id: 'b' }, dir: 'ASC', nulls: 'default' }];
  for (const q of [my, pg]) {
    const sql = buildSelect(q);
    const back = parseSelect(sql, q.dialect);
    assert.ok(back.ok, `${q.dialect}: ${back.ok ? '' : back.error}\n${sql}`);
    if (!back.ok) continue;
    back.query.types = q.types;
    assert.equal(buildSelect(back.query), sql, q.dialect);
  }
  const back = parseSelect(buildSelect(my), 'mysql');
  assert.ok(back.ok && back.query.limit === null && (back.query.where.items[0] as Condition).op === 'CONTAINS');
});

// ── C-481 / C-482: joins and filters beyond equality pairs ──────────────────

const roundTrip = (sql: string, d: Dialect): string => {
  const r = parseSelect(sql, d);
  assert.ok(r.ok, `${d}: ${r.ok ? '' : r.error}\n${sql}`);
  return r.ok ? buildSelect(r.query) : '';
};

test('joins: an ON tree with a range pair and a constant round-trips on every dialect (#313)', () => {
  for (const d of DIALECTS) {
    const q = (n: string) => quoteIdent(d, n);
    const sql = `SELECT *\nFROM ${q('a')}\nLEFT JOIN ${q('b')} ON ${q('a')}.${q('x')} >= ${q('b')}.${q('y')} AND ${q('b')}.${q('kind')} = 'k';`;
    assert.equal(roundTrip(sql, d), sql, d);
    const r = parseSelect(sql, d);
    if (r.ok) assert.deepEqual(r.query.joins[0].on?.items.map((it) => (it.kind === 'cond' ? [it.op, it.right?.column ?? it.value] : it.kind)), [['>=', 'y'], ['=', 'k']]);
  }
});

test('joins: CROSS JOIN and USING are read and written back as such (#314)', () => {
  for (const d of DIALECTS) {
    const q = (n: string) => quoteIdent(d, n);
    const sql = `SELECT *\nFROM ${q('a')}\nCROSS JOIN ${q('b')}\nINNER JOIN ${q('c')} USING (${q('id')}, ${q('k')});`;
    assert.equal(roundTrip(sql, d), sql, d);
    const r = parseSelect(sql, d);
    if (r.ok) {
      assert.deepEqual(r.query.joins.map((j) => [j.type, j.on, j.using ?? null]), [['CROSS', null, null], ['INNER', null, ['id', 'k']]]);
    }
  }
});

test('validate: FULL JOIN is an error on MySQL only (#153)', () => {
  for (const d of DIALECTS) {
    const q = ordersQuery(d);
    q.joins = [{ type: 'FULL', table: { alias: 'c', table: 'customers' }, on: { kind: 'group', id: 'g', conj: 'AND', items: [cond({ target: { ref: col('customer_id') }, op: '=', right: col('id', 'c') })] } }];
    assert.equal(validate(q).some((i) => i.level === 'error' && /FULL OUTER JOIN/.test(i.message)), d === 'mysql', d);
  }
});

test('filters: NOT groups and verbatim predicates round-trip; a typed OR gets parentheses beside siblings (#317, #157)', () => {
  for (const d of DIALECTS) {
    const q = (n: string) => quoteIdent(d, n);
    for (const where of [
      `NOT (${q('status')} = 'a' OR ${q('region')} > 'b')`,
      `NOT (${q('status')} = 'a')`,
      `${q('created_at')} > now() - INTERVAL 7 DAY\n  AND NOT (lower(${q('status')}) = 'x')`,
    ]) {
      const sql = `SELECT *\nFROM ${q('orders')}\nWHERE ${where};`;
      assert.equal(roundTrip(sql, d), sql, `${d}: ${where}`);
    }
  }
  const q = ordersQuery('mysql');
  q.where.items.push({ kind: 'raw', id: 'r1', sql: "status = 'a' OR status = 'b'" }, cond({ target: { ref: col('total') }, op: '>', value: '1' }));
  assert.match(buildSelect(q), /WHERE \(status = 'a' OR status = 'b'\)\n  AND `total` > 1\n/);
  q.where.items = [{ kind: 'raw', id: 'r2', sql: "status BETWEEN 'a' AND 'b'" }, cond({ target: { ref: col('total') }, op: '>', value: '1' })];
  assert.match(buildSelect(q), /WHERE status BETWEEN 'a' AND 'b'\n  AND/, 'BETWEEN … AND needs no parentheses');
});

test('filters: verbatim parts keep their exact text; value words never become quoted columns', () => {
  const pg = parseSelect("SELECT data->>'k' AS k FROM t WHERE data->>'k' = 'v' AND created_at > current_date", 'postgres');
  assert.ok(pg.ok);
  if (pg.ok) {
    assert.deepEqual(pg.query.where.items.map((it) => (it.kind === 'raw' ? it.sql : it.kind)), ["data->>'k' = 'v'", 'created_at > current_date']);
    assert.equal(pg.query.select[0].kind === 'expr' && pg.query.select[0].sql, "data->>'k'");
  }
  // CURRENT_DATE and the like are values: quoting them would make them a column.
  const vw = parseSelect("SELECT current_date FROM t WHERE current_date > '2020-01-01'", 'mysql');
  assert.ok(vw.ok && !buildSelect(vw.query).includes('`current_date`'));
  // MySQL reads "…" as a string, not a name.
  const my = parseSelect('SELECT * FROM t WHERE name = "bob"', 'mysql');
  assert.ok(my.ok && buildSelect(my.query).includes("WHERE `name` = 'bob'"));
  // A column on the right only when qualified or quoted.
  const cmp = parseSelect('SELECT * FROM t WHERE t.a > t.b', 'mysql');
  assert.ok(cmp.ok && buildSelect(cmp.query).includes('WHERE `a` > `b`'));
});

test('validate: a number column compared with text is flagged (#165)', () => {
  const q = ordersQuery('postgres');
  q.where.items.push(cond({ target: { ref: col('total') }, op: '=', value: 'abc' }), cond({ target: { ref: col('id') }, op: 'IN', values: ['1', '2'] }));
  q.having.items.push(cond({ target: { ref: col('id', 'orders'), fn: 'COUNT' }, op: '>', value: 'x' }));
  const warns = validate(q).filter((i) => /is a number/.test(i.message)).map((i) => i.message);
  assert.deepEqual(warns, ['total is a number, but “abc” is not — it is sent as text.', 'COUNT(id) is a number, but “x” is not — it is sent as text.']);
});
