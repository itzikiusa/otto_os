import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  dropAlias,
  fkSuggestions,
  renameAlias,
  setJoinType,
  autoJoins,
  fromJoins,
  toQuery,
  uniqueAlias,
  walkCanvas,
  type CanvasEdge,
  type CardTable,
  type Clauses,
} from '../src/modules/database/builder/canvas-model.ts';
import { buildSelect, emptyGroup, type CondGroup, type Condition } from '../src/modules/database/builder/sql-builder.ts';

// The builder canvas (cards + drawn edges) → FROM/JOIN, and clause upkeep when
// a card is renamed or removed.

function card(uid: string, table: string, cols: string[], extra: Partial<CardTable> = {}): CardTable {
  return {
    uid,
    db: 'shop',
    table,
    alias: table,
    path: `db:shop/table:${table}`,
    columns: cols.map((name) => ({ name, type: name === 'id' ? 'int' : 'varchar(20)' })),
    pk: ['id'],
    fks: [],
    x: 0,
    y: 0,
    ...extra,
  };
}
const edge = (id: string, f: string, fc: string, t: string, tc: string, type: CanvasEdge['type'] = 'INNER'): CanvasEdge => ({
  id,
  fromUid: f,
  fromCol: fc,
  toUid: t,
  toCol: tc,
  type,
});
function clauses(): Clauses {
  return { distinct: false, select: [], where: emptyGroup(), groupBy: [], having: emptyGroup(), orderBy: [], limit: 10, offset: null };
}

test('walkCanvas: reach order, composite keys ANDed, unconnected cards reported', () => {
  const tables = [
    card('a', 'orders', ['id', 'customer_id', 'region']),
    card('b', 'customers', ['id', 'region']),
    card('c', 'audit', ['id']),
  ];
  const edges = [edge('e1', 'a', 'customer_id', 'b', 'id', 'LEFT'), edge('e2', 'a', 'region', 'b', 'region', 'LEFT')];
  const { joins, unreached } = walkCanvas(tables, edges);
  assert.equal(joins.length, 1);
  assert.equal(joins[0].type, 'LEFT');
  assert.deepEqual(pairs(joins[0].on), [pair(['orders', 'customer_id'], ['customers', 'id']), pair(['orders', 'region'], ['customers', 'region'])]);
  assert.deepEqual(unreached.map((t) => t.uid), ['c']);
});

const pair = (l: [string, string], r: [string, string]) => ({ target: { ref: { alias: l[0], column: l[1] } }, op: '=', right: { alias: r[0], column: r[1] } });
const pairs = (g: CondGroup | null) => g?.items.map((it) => (it.kind === 'cond' ? { target: it.target, op: it.op, right: it.right } : it));

test('walkCanvas: an edge drawn back into scope flips LEFT/RIGHT', () => {
  const tables = [card('a', 'orders', ['id', 'customer_id']), card('b', 'customers', ['id'])];
  // Drawn FROM customers TO orders as LEFT (keep customers) → orders is FROM,
  // so the JOIN of customers must be RIGHT to keep the customers side.
  const { joins } = walkCanvas(tables, [edge('e', 'b', 'id', 'a', 'customer_id', 'LEFT')]);
  assert.equal(joins[0].type, 'RIGHT');
  // The ON condition is written as drawn.
  assert.deepEqual(pairs(joins[0].on), [pair(['customers', 'id'], ['orders', 'customer_id'])]);
});

test('toQuery leaves clauses on unjoined cards out of the SQL', () => {
  const tables = [card('a', 'orders', ['id', 'status']), card('b', 'loose', ['id'])];
  const c = clauses();
  c.select = [
    { kind: 'column', id: 's1', ref: { alias: 'orders', column: 'status' } },
    { kind: 'column', id: 's2', ref: { alias: 'loose', column: 'id' } },
  ];
  const sql = buildSelect(toQuery('mysql', tables, [], c));
  assert.equal(sql, 'SELECT `status`\nFROM `shop`.`orders`\nLIMIT 10;');
});

test('renameAlias / dropAlias keep every clause consistent', () => {
  const c = clauses();
  c.select = [
    { kind: 'column', id: 's1', ref: { alias: 'o', column: 'id' } },
    { kind: 'aggregate', id: 's2', fn: 'COUNT', ref: null },
    { kind: 'column', id: 's3', ref: { alias: 'x', column: 'id' } },
  ];
  c.where.items.push({ kind: 'cond', id: 'c1', target: { ref: { alias: 'o', column: 'id' } }, op: '=', value: '1' });
  c.groupBy = [{ alias: 'o', column: 'id' }, { kind: 'ordinal', n: 1 }];
  c.orderBy = [
    { id: 'o1', target: { kind: 'column', ref: { alias: 'o', column: 'id' } }, dir: 'ASC', nulls: 'default' },
    { id: 'o2', target: { kind: 'select', id: 's3' }, dir: 'ASC', nulls: 'default' },
  ];
  const r = renameAlias(c, 'o', 'ord');
  assert.equal((r.select[0] as { ref: { alias: string } }).ref.alias, 'ord');
  assert.deepEqual(r.groupBy, [{ alias: 'ord', column: 'id' }, { kind: 'ordinal', n: 1 }], 'an ordinal names no table');
  assert.equal((r.where.items[0] as { target: { ref: { alias: string } } }).target.ref.alias, 'ord');
  const d = dropAlias(r, 'x');
  assert.deepEqual(d.select.map((s) => s.id), ['s1', 's2']);
  // The ORDER BY on the dropped output column goes with it.
  assert.deepEqual(d.orderBy.map((o) => o.id), ['o1']);
});

test('FK suggestions: one per unjoined pair, composite keys kept together', () => {
  const orders = card('a', 'orders', ['id', 'cust_id', 'cust_region'], {
    fks: [{ columns: ['cust_id', 'cust_region'], ref_table: 'customers', ref_columns: ['id', 'region'] }],
  });
  const customers = card('b', 'customers', ['id', 'region']);
  const s = fkSuggestions([orders, customers], []);
  assert.equal(s.length, 1);
  assert.deepEqual(s[0].pairs, [
    ['id', 'cust_id'],
    ['region', 'cust_region'],
  ]);
  assert.equal(fkSuggestions([orders, customers], [edge('e', 'a', 'cust_id', 'b', 'id')]).length, 0);
});

test('uniqueAlias sanitizes and suffixes for self-joins', () => {
  assert.equal(uniqueAlias('orders', new Set()), 'orders');
  assert.equal(uniqueAlias('orders', new Set(['orders'])), 'orders_2');
  assert.equal(uniqueAlias('my-table', new Set()), 'my_table');
});

test('setJoinType: a type change applies to every edge of a composite join (#163)', () => {
  const tables = [card('a', 'orders', ['id', 'customer_id', 'region']), card('b', 'customers', ['id', 'region'])];
  let edges = [edge('e1', 'a', 'customer_id', 'b', 'id'), edge('e2', 'a', 'region', 'b', 'region'), edge('e3', 'b', 'id', 'a', 'id')];
  edges = setJoinType(edges, 'e2', 'LEFT');
  assert.deepEqual(edges.map((e) => e.type), ['LEFT', 'LEFT', 'RIGHT']);
  assert.equal(toQuery('mysql', tables, edges, clauses()).joins[0].type, 'LEFT');
});

test('walkCanvas: comparison edges, extra ON conditions, USING and CROSS (#313, #314)', () => {
  const tables = [
    card('a', 'orders', ['id', 'customer_id', 'total']),
    card('b', 'customers', ['id', 'kind']),
    card('c', 'regions', ['id'], { joinType: 'CROSS' }),
    card('d', 'audit', ['id']),
  ];
  const kind: Condition = { kind: 'cond', id: 'k', target: { ref: { alias: 'customers', column: 'kind' } }, op: '=', value: 'vip' };
  const either: CondGroup = { kind: 'group', id: 'g', conj: 'OR', items: [{ kind: 'raw', id: 'r', sql: 'audit.id > orders.id' }, kind] };
  const edges = [{ ...edge('e1', 'a', 'total', 'b', 'id', 'LEFT'), op: '>=' as const }];
  const c = clauses();
  c.joinOn = { b: { kind: 'group', id: 'x', conj: 'AND', items: [kind] }, d: either };
  assert.equal(
    buildSelect(toQuery('postgres', tables, edges, c)),
    [
      'SELECT *',
      'FROM "shop"."orders"',
      'LEFT JOIN "shop"."customers" ON "orders"."total" >= "customers"."id" AND "customers"."kind" = \'vip\'',
      'CROSS JOIN "shop"."regions"',
      'INNER JOIN "shop"."audit" ON audit.id > orders.id OR "customers"."kind" = \'vip\'',
      'LIMIT 10;',
    ].join('\n'),
  );
  const using = walkCanvas([card('a', 'orders', ['id']), card('b', 'items', ['id'])], [{ ...edge('u', 'a', 'id', 'b', 'id'), using: true }]);
  assert.deepEqual([using.joins[0].using, using.joins[0].on], [['id'], null]);
});

test('Use as FROM: moving a card first makes it the FROM table (#168)', () => {
  const a = card('a', 'orders', ['id', 'customer_id']);
  const b = card('b', 'customers', ['id']);
  const edges = [edge('e', 'a', 'customer_id', 'b', 'id', 'LEFT')];
  const q = toQuery('mysql', [b, a], edges, clauses());
  assert.equal(q.from?.table, 'customers');
  assert.deepEqual([q.joins[0].table.table, q.joins[0].type], ['orders', 'RIGHT']);
});

test('autoJoins: one FK joins at once; two FKs to one table stay suggestions (C-487)', () => {
  const orders = card('o', 'orders', ['id', 'customer_id'], { fks: [{ columns: ['customer_id'], ref_table: 'customers', ref_columns: ['id'] }] });
  const customers = card('c', 'customers', ['id']);
  const made = autoJoins([orders, customers], [], 'c');
  assert.deepEqual(made.map((s) => s.pairs), [[['id', 'customer_id']]]);
  const transfers = card('t', 'transfers', ['id', 'from_id', 'to_id'], {
    fks: [
      { columns: ['from_id'], ref_table: 'accounts', ref_columns: ['id'] },
      { columns: ['to_id'], ref_table: 'accounts', ref_columns: ['id'] },
    ],
  });
  const accounts = card('a', 'accounts', ['id']);
  assert.equal(autoJoins([accounts, transfers], [], 't').length, 0, 'ambiguous: no auto-join');
  assert.equal(fkSuggestions([accounts, transfers], []).length, 2, 'both offered as suggestions');
  // One unambiguous FK to each of two placed tables joins both.
  const items = card('i', 'order_items', ['id', 'order_id', 'sku'], {
    fks: [
      { columns: ['order_id'], ref_table: 'orders', ref_columns: ['id'] },
      { columns: ['sku'], ref_table: 'products', ref_columns: ['sku'] },
    ],
  });
  assert.equal(autoJoins([orders, card('p', 'products', ['sku']), items], [], 'i').length, 2);
});

test('fromJoins: an opened statement draws its joins as written and writes them back unchanged (C-483)', async () => {
  const { parseSelect, buildSelect } = await import('../src/modules/database/builder/sql-builder.ts');
  const sql = "SELECT *\nFROM `shop`.`orders` AS `o`\nLEFT JOIN `shop`.`customers` AS `c` ON `o`.`customer_id` = `c`.`id` AND `c`.`vip` = 'y'\nINNER JOIN `shop`.`items` AS `i` USING (`order_id`)\nCROSS JOIN `shop`.`days` AS `d`\nLIMIT 10;";
  const p = parseSelect(sql, 'mysql');
  assert.ok(p.ok);
  const cards = [card('o', 'orders', ['id', 'customer_id', 'order_id']), card('c', 'customers', ['id', 'vip']), card('i', 'items', ['order_id']), card('d', 'days', ['day'])].map((c, k) => ({ ...c, alias: ['o', 'c', 'i', 'd'][k] }));
  let n = 0;
  const built = fromJoins(p.query.joins, cards, () => `e${n++}`);
  assert.equal(built.edges.length, 2);
  assert.ok(built.edges[1].using);
  assert.equal(built.cards[3].joinType, 'CROSS');
  assert.equal(built.joinOn[cards[1].uid].items.length, 1, 'the vip test stays an extra ON condition');
  const q = toQuery('mysql', built.cards, built.edges, { distinct: false, select: [], where: p.query.where, groupBy: [], having: p.query.having, orderBy: [], limit: 10, offset: null, joinOn: built.joinOn });
  assert.equal(buildSelect(q), sql);
});
