// "Expand * into columns" (C-135) and the table hover (C-136) read a
// statement's FROM / JOIN tables (modules/database/sqlColumns.ts).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import * as sqlUtil from '../src/lib/database/sql-util.ts';

const { fromTables, expandStar } = loadSource(new URL('../src/modules/database/sqlColumns.ts', import.meta.url), {
  '../../lib/stores/database.svelte': { database: {} },
  '../../lib/database/sql-util': sqlUtil,
});

const plain = (v: unknown) => JSON.parse(JSON.stringify(v));

test('FROM and JOIN tables with their aliases', () => {
  assert.deepEqual(plain(fromTables('SELECT * FROM orders o JOIN shop.users AS u ON u.id = o.user_id WHERE 1')), [
    { table: 'orders', alias: 'o' },
    { table: 'shop.users', alias: 'u' },
  ]);
  assert.deepEqual(plain(fromTables('select * from orders where id = 1')), [{ table: 'orders', alias: null }]);
});

test('SELECT * expands: one table bare, two aliased tables qualified, an unknown table unchanged', () => {
  assert.equal(expandStar('SELECT * FROM orders', [{ table: 'orders', alias: null, columns: ['id', 'total'] }]), 'SELECT id, total FROM orders');
  assert.equal(
    expandStar('SELECT * FROM orders o JOIN users u ON 1=1', [
      { table: 'orders', alias: 'o', columns: ['id', 'total'] },
      { table: 'users', alias: 'u', columns: ['id', 'name'] },
    ]),
    'SELECT o.id, o.total, u.id, u.name FROM orders o JOIN users u ON 1=1',
  );
  assert.equal(expandStar('SELECT * FROM missing', [{ table: 'missing', alias: null, columns: [] }]), null);
  assert.equal(expandStar('SELECT id FROM orders', [{ table: 'orders', alias: null, columns: ['id'] }]), null);
});
