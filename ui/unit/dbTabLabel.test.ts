// Query tab labels (lib/stores/database/statement.ts `tabLabel`): a Mongo
// `db.<collection>.op(…)` tab is named after its collection, not "db".
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { savedInScope, savedQueryGroups, tabLabel } from '../src/lib/stores/database/statement.ts';

const tab = (statement: string, name: string | null = null) => ({ name, statement });

test('Mongo tabs are named after their collection', () => {
  assert.equal(tabLabel(tab('db.orders.find({ status: "paid" })'), 0), 'orders');
  assert.equal(tabLabel(tab('db.users.aggregate([])'), 1), 'users');
  assert.equal(tabLabel(tab('db.getCollectionNames()'), 2), 'db');
});

test('SQL tabs keep their table and verb labels', () => {
  assert.equal(tabLabel(tab('SELECT * FROM shop.orders'), 0), 'orders');
  assert.equal(tabLabel(tab('DELETE FROM t WHERE id = 1'), 0), 'DELETE t');
  assert.equal(tabLabel(tab('SHOW PROCESSLIST'), 0), 'SHOW');
  assert.equal(tabLabel(tab('  '), 3), 'Query 4');
  assert.equal(tabLabel(tab('select 1', 'mine'), 0), 'mine');
});

test('saved queries group by the folder in their name (C-139)', () => {
  const g = savedQueryGroups([{ name: 'reports/daily' }, { name: 'scratch' }, { name: 'admin/users' }, { name: 'reports/weekly' }, { name: 'trail/' }, { name: '/root' }]);
  assert.deepEqual(g.map((x) => [x.folder, x.items.map((i) => i.leaf)]), [
    ['', ['scratch', '/root']],
    ['admin', ['users']],
    ['reports', ['daily', 'weekly']],
    ['trail', ['trail/']],
  ]);
});

// C-129: the Saved list shows this connection's queries (and unbound ones) by default.
test('savedInScope hides another connection\'s saved queries unless all', () => {
  const qs = [{ id: 'a', connection_id: 'A' }, { id: 'b', connection_id: 'B' }, { id: 'n', connection_id: null }];
  assert.deepEqual(savedInScope(qs, 'B', false).map((q) => q.id), ['b', 'n']);
  assert.deepEqual(savedInScope(qs, 'B', true).map((q) => q.id), ['a', 'b', 'n']);
});
