import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

// C-137: ⌘-click on a table name in the query editor opens its Structure.
const mod = loadSource(new URL('../src/modules/database/sql-table-link.ts', import.meta.url), {
  '../../lib/stores/database.svelte': { database: {} },
}) as typeof import('../src/modules/database/sql-table-link.ts');

test('wordAt reads the identifier around an offset', () => {
  assert.equal(mod.wordAt('SELECT * FROM orders WHERE', 16), 'orders');
  assert.equal(mod.wordAt('FROM `order_items`', 9), 'order_items');
  assert.equal(mod.wordAt('a = b', 2), '');
});

test('tableNodeNamed resolves loaded tables only, preferring the active database', () => {
  const levels = [
    [{ id: 'db:old/table:orders', label: 'orders', kind: 'table', has_children: false }],
    [{ id: 'db:shop/table:Orders', label: 'Orders', kind: 'table', has_children: false }, { id: 'db:shop/column:id', label: 'id', kind: 'column', has_children: false }],
  ] as never;
  assert.equal(mod.tableNodeNamed('orders', levels, 'shop')?.id, 'db:shop/table:Orders');
  assert.equal(mod.tableNodeNamed('orders', levels, 'old')?.id, 'db:old/table:orders');
  assert.equal(mod.tableNodeNamed('id', levels, 'shop'), null, 'a column is not a table');
  assert.equal(mod.tableNodeNamed('', levels, 'shop'), null);
});
