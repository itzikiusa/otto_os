import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

// architecture-1-10: the quick-filter chips moved out of the DatabaseStore
// façade into lib/stores/database/filters.svelte.ts. These run the real
// sub-store (and its real statement / chip helpers) against a fake host.

function setup(statement: string, engine: string | null = 'mysql') {
  const { DbFiltersStore } = loadSource(
    new URL('../src/lib/stores/database/filters.svelte.ts', import.meta.url),
    {},
    {},
    { relative: true },
  );
  const tab = { statement, filters: [] as unknown[] };
  let persisted = 0;
  const set: string[] = [];
  const f = new DbFiltersStore({
    activeTab: () => tab,
    engine: () => engine,
    setStatement: (s: string) => { set.push(s); tab.statement = s; },
    persistTabs: () => { persisted++; },
  });
  return { f, tab, set, persisted: () => persisted };
}

test('a cell filter folds the hand-written WHERE into a raw chip, then owns the WHERE', () => {
  const h = setup('SELECT * FROM t WHERE a > 1');
  h.f.addQuickFilter('b', 'x', 'include');
  assert.equal(h.f.filters.length, 2);
  assert.match(h.tab.statement, /WHERE \(a > 1\) AND `b` = 'x'/);
  h.f.addQuickFilter('b', 'y', 'include');
  assert.match(h.tab.statement, /`b` IN \('x', 'y'\)/, 'repeated equals collapse into IN');
  h.f.toggleFilterMode(1);
  assert.match(h.tab.statement, /`b` NOT IN/);
  h.f.clearFilters();
  assert.doesNotMatch(h.tab.statement, /WHERE/);
  assert.ok(h.persisted() >= 4, 'every chip change persists the tab');
});

test('Postgres chips quote identifiers with double quotes', () => {
  const h = setup('SELECT * FROM t', 'postgres');
  h.f.addQuickFilter('name', 'o\'neil', 'exclude');
  // An exclude keeps NULL rows on Run, as the grid's preview does (C-185).
  assert.match(h.tab.statement, /\("name" <> 'o''neil' OR "name" IS NULL\)/);
});

test('a hand-written OR stays one group when a chip is ANDed to it (C-183)', () => {
  const h = setup('SELECT * FROM t WHERE a = 1 OR a = 2');
  h.f.addQuickFilter('b', 'x', 'include');
  assert.match(h.tab.statement, /WHERE \(a = 1 OR a = 2\) AND `b` = 'x'/);
  const g = setup('SELECT * FROM t WHERE (a = 1 OR a = 2)');
  g.f.addQuickFilter('b', 'x', 'include');
  assert.match(g.tab.statement, /WHERE \(a = 1 OR a = 2\) AND/, 'an existing group is not wrapped twice');
});

test('client-side chip narrowing agrees with the SQL for NULL cells (C-184)', async () => {
  const { compileChip, chipsMatch, toFilterVal } = await import('../src/lib/database/filter-chips.ts');
  const text = (v: unknown) => String(v);
  const rows = [[null], ['a'], [null]];
  const keep = (op: 'in' | 'not_in', value: unknown) =>
    rows.map((r, i) => (chipsMatch(r, [compileChip({ kind: 'col', column: 'c', op, values: [toFilterVal(value)] }, 0)], text) ? i : -1)).filter((i) => i >= 0);
  assert.deepEqual(keep('in', null), [0, 2], 'Filter: c = NULL keeps the NULL rows');
  assert.deepEqual(keep('not_in', null), [1], 'Exclude NULL drops them');
  assert.deepEqual(keep('in', 'a'), [1]);
  assert.deepEqual(keep('not_in', 'a'), [0, 2], 'an exclude keeps NULL rows, like its SQL');
});

test('a cell "query by value" drops the chips without rebuilding the WHERE from them', () => {
  const h = setup('SELECT * FROM t');
  h.f.addQuickFilter('a', 1, 'include');
  h.f.setStatementFromCellFilter('SELECT * FROM t WHERE c = 2');
  assert.equal(h.f.filters.length, 0);
  assert.deepEqual(h.set, ['SELECT * FROM t WHERE c = 2']);
});

// C-131: digits typed into a chip are a number only on a numeric column.
test('a typed chip value follows the column type, not the look of the text', async () => {
  const { parseFilterValText } = await import('../src/lib/database/filter-chips.ts');
  const h = setup('SELECT * FROM t', 'postgres');
  h.f.addColumnFilter('zip');
  h.f.addFilterValue(0, '00123', 'varchar');
  assert.match(h.tab.statement, /"zip" = '00123'/);
  assert.equal(parseFilterValText('42', 'int4').numeric, true);
  assert.equal(parseFilterValText('42', 'text').numeric, false);
  assert.equal(parseFilterValText('42', 'Nullable(UInt64)').numeric, true);
  assert.equal(parseFilterValText('007').numeric, false, 'unknown type: a leading zero keeps it text');
  assert.equal(parseFilterValText('-1.5').numeric, true);
});

// C-203: a WHERE condition typed after the first chip survives the next chip.
test('a hand edit of the WHERE after a chip is kept when another chip is added', () => {
  const h = setup('SELECT * FROM t');
  h.f.addQuickFilter('a', 1, 'include');
  h.tab.statement = h.tab.statement + ' AND c > 5';
  h.f.addQuickFilter('b', 'x', 'include');
  assert.match(h.tab.statement, /c > 5/);
  assert.match(h.tab.statement, /`b` = 'x'/);
  const g = setup('SELECT * FROM t');
  g.f.addQuickFilter('a', 1, 'include');
  g.f.addQuickFilter('a', 2, 'include');
  assert.equal(g.f.filters.length, 1, 'chips the user did not touch stay chips');
  assert.match(g.tab.statement, /`a` IN \(1, 2\)/);
});

// C-195: a typed condition joins the WHERE the server filters on, quoted per engine.
test('a raw server filter joins the WHERE beside the chips, per engine', () => {
  const my = setup('SELECT * FROM t WHERE a > 1');
  my.f.addRawFilter("status = 'paid' OR status = 'new'");
  my.f.addQuickFilter('b', 'x', 'include');
  assert.match(my.tab.statement, /WHERE \(a > 1\) AND \(status = 'paid' OR status = 'new'\) AND `b` = 'x'/);
  const pg = setup('SELECT * FROM t LIMIT 5', 'postgres');
  pg.f.addRawFilter('  n >= 2 ');
  pg.f.addQuickFilter('b', 'x', 'include');
  assert.match(pg.tab.statement, /WHERE \(n >= 2\) AND "b" = 'x'\s+LIMIT 5/);
  pg.f.addRawFilter('   ');
  assert.equal(pg.f.filters.length, 2, 'a blank condition adds nothing');
});
