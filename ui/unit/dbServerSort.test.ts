import { test } from 'node:test';
import assert from 'node:assert/strict';
import { bufferIsRan, serverSortSql, withServerOrder } from '../src/modules/database/server-sort.ts';
import { splitStatement } from '../src/lib/stores/database/statement.ts';

// The grid sorts only the loaded rows; on a capped / paged result "Sort on
// server" re-runs the statement with an ORDER BY — only for a single plain
// SELECT the "Query by value" splicer can parse.
test('adds, replaces or places ORDER BY before LIMIT', () => {
  assert.equal(withServerOrder('SELECT * FROM orders', 'id', 'desc', 'mysql'), 'SELECT * FROM orders\nORDER BY `id` DESC');
  assert.equal(
    withServerOrder('SELECT * FROM orders WHERE status = 1 LIMIT 50;', 'total', 'asc', 'mysql'),
    'SELECT * FROM orders WHERE status = 1\nORDER BY `total` ASC\nLIMIT 50',
  );
  assert.equal(
    withServerOrder('SELECT * FROM orders ORDER BY id LIMIT 10 OFFSET 20', 'created_at', 'desc', 'postgres'),
    'SELECT * FROM orders\nORDER BY "created_at" DESC\nLIMIT 10 OFFSET 20',
  );
  assert.equal(
    withServerOrder('SELECT user_id, count() AS n FROM events GROUP BY user_id', 'n', 'desc', 'clickhouse'),
    'SELECT user_id, count() AS n FROM events GROUP BY user_id\nORDER BY `n` DESC',
  );
  // A subquery's ORDER BY / LIMIT is not the outer one.
  assert.equal(
    withServerOrder('SELECT * FROM t WHERE id IN (SELECT id FROM u ORDER BY id LIMIT 5)', 'id', 'asc', 'mysql'),
    'SELECT * FROM t WHERE id IN (SELECT id FROM u ORDER BY id LIMIT 5)\nORDER BY `id` ASC',
  );
});

test('keeps OFFSET, FETCH FIRST and FOR UPDATE after the new ORDER BY (C-186)', () => {
  assert.equal(
    withServerOrder('SELECT * FROM t ORDER BY a OFFSET 40 ROWS FETCH FIRST 20 ROWS ONLY', 'b', 'asc', 'postgres'),
    'SELECT * FROM t\nORDER BY "b" ASC\nOFFSET 40 ROWS FETCH FIRST 20 ROWS ONLY',
  );
  assert.equal(withServerOrder('SELECT * FROM t OFFSET 10', 'a', 'desc', 'postgres'), 'SELECT * FROM t\nORDER BY "a" DESC\nOFFSET 10');
  assert.equal(withServerOrder('SELECT * FROM t FOR UPDATE', 'a', 'asc', 'mysql'), 'SELECT * FROM t\nORDER BY `a` ASC\nFOR UPDATE');
  assert.equal(withServerOrder('SELECT * FROM t LIMIT 5 FOR UPDATE', 'a', 'asc', 'mysql'), 'SELECT * FROM t\nORDER BY `a` ASC\nLIMIT 5 FOR UPDATE');
  // Inside strings or a subquery they are not the outer clause.
  assert.equal(
    withServerOrder("SELECT * FROM t WHERE n = ' for x' AND id IN (SELECT id FROM u OFFSET 1)", 'id', 'asc', 'mysql'),
    "SELECT * FROM t WHERE n = ' for x' AND id IN (SELECT id FROM u OFFSET 1)\nORDER BY `id` ASC",
  );
});

test('refuses what it cannot rewrite safely', () => {
  for (const sql of [
    'SELECT a FROM t UNION SELECT a FROM u',
    'SELECT 1; SELECT 2',
    'WITH x AS (SELECT 1) SELECT * FROM x',
    'UPDATE t SET a = 1',
    'SELECT 1',
    'SELECT * FROM t ORDER  BY id',
  ]) assert.equal(withServerOrder(sql, 'a', 'asc', 'mysql'), null, sql);
  assert.equal(withServerOrder('SELECT * FROM t', 'count(*)', 'asc', 'mysql'), null, 'an expression column');
  assert.equal(withServerOrder('db.t.find({})', 'a', 'asc', 'mongodb'), null);
});

test('only when the editor still holds the statement on screen and the column is unique', () => {
  const cols = [{ name: 'id' }, { name: 'name' }];
  assert.equal(serverSortSql('SELECT * FROM t;', 'SELECT * FROM t', cols, 1, 'asc', 'mysql'), 'SELECT * FROM t\nORDER BY `name` ASC');
  assert.equal(serverSortSql('SELECT * FROM t; SELECT 2', 'SELECT * FROM t', cols, 1, 'asc', 'mysql'), null);
  assert.equal(serverSortSql('SELECT * FROM t', 'SELECT * FROM t', [{ name: 'id' }, { name: 'id' }], 0, 'asc', 'mysql'), null);
  assert.equal(serverSortSql('SELECT * FROM t', null, cols, 0, 'asc', 'mysql'), null);
});

// C-205: a rewrite may replace the buffer only when it holds exactly the statement that ran.
test('bufferIsRan: exact statement (trailing ; aside) only', () => {
  assert.equal(bufferIsRan('db.b.find({});', 'db.b.find({})'), true);
  assert.equal(bufferIsRan('db.a.find({});\ndb.b.find({})', 'db.b.find({})'), false);
  assert.equal(bufferIsRan('x', null), false);
});

// C-218: several sort keys.
test('ORDER BY with 2 and 3 keys; refused shapes stay refused', () => {
  assert.equal(withServerOrder('SELECT * FROM t LIMIT 5', 'status', 'asc', 'mysql', [{ name: 'created_at', dir: 'desc' }]), 'SELECT * FROM t\nORDER BY `status` ASC, `created_at` DESC\nLIMIT 5');
  assert.equal(withServerOrder('SELECT * FROM t ORDER BY id', 'a', 'desc', 'postgres', [{ name: 'b', dir: 'asc' }, { name: 'c', dir: 'desc' }]), 'SELECT * FROM t\nORDER BY "a" DESC, "b" ASC, "c" DESC');
  assert.equal(withServerOrder('SELECT a FROM t UNION SELECT a FROM u', 'a', 'asc', 'mysql', [{ name: 'b', dir: 'asc' }]), null);
  assert.equal(withServerOrder('WITH x AS (SELECT 1) SELECT * FROM x', 'a', 'asc', 'mysql', [{ name: 'b', dir: 'asc' }]), null);
  assert.equal(withServerOrder('SELECT * FROM t', 'a', 'asc', 'mysql', [{ name: 'count(*)', dir: 'asc' }]), null, 'an expression secondary');
  const cols = [{ name: 'id' }, { name: 'name' }, { name: 'name' }];
  assert.equal(serverSortSql('SELECT * FROM t', 'SELECT * FROM t', cols, 0, 'asc', 'mysql', [{ col: 1, dir: 'desc' }]), null, 'a duplicate secondary name');
  assert.equal(serverSortSql('SELECT * FROM t', 'SELECT * FROM t', [{ name: 'id' }, { name: 'n' }], 1, 'desc', 'mysql', [{ col: 0, dir: 'asc' }]), 'SELECT * FROM t\nORDER BY `n` DESC, `id` ASC');
});

// The WHERE splicer must stop at Postgres paging / locking / set clauses, or a
// filter chip lands after OFFSET and the statement no longer parses.
test('splitStatement ends the WHERE body at OFFSET, FETCH, FOR UPDATE/SHARE, EXCEPT, INTERSECT', () => {
  for (const tail of ['OFFSET 20', 'FETCH FIRST 10 ROWS ONLY', 'FOR UPDATE', 'FOR SHARE', 'EXCEPT SELECT * FROM u', 'INTERSECT SELECT * FROM u']) {
    assert.deepEqual(splitStatement(`SELECT * FROM t WHERE a = 1 ${tail}`), { head: 'SELECT * FROM t ', whereBody: 'a = 1', tail }, tail);
    assert.equal(splitStatement(`SELECT * FROM t ${tail}`)?.tail, tail, `no WHERE: ${tail}`);
  }
});

// C-191: the edit target's key breaks ties so offset pages never repeat or skip rows.
test('serverSortSql appends the primary key as a tie-breaker', () => {
  const cols = [{ name: 'id' }, { name: 'status' }];
  assert.equal(serverSortSql('SELECT * FROM t', 'SELECT * FROM t', cols, 1, 'desc', 'mysql', [], ['id']), 'SELECT * FROM t\nORDER BY `status` DESC, `id` DESC');
  assert.equal(serverSortSql('SELECT * FROM t', 'SELECT * FROM t', cols, 0, 'asc', 'mysql', [], ['id']), 'SELECT * FROM t\nORDER BY `id` ASC', 'sorting on the key adds nothing');
  assert.equal(serverSortSql('SELECT * FROM t', 'SELECT * FROM t', cols, 1, 'asc', 'mysql', [], ['a b']), 'SELECT * FROM t\nORDER BY `status` ASC', 'an unusual key name drops only the tie-breaker');
});

test('server sort refuses compound or ambiguous statements and respects dollar quotes', () => {
  for (const sql of [
    'SELECT * FROM a EXCEPT SELECT * FROM b',
    'SELECT * FROM a INTERSECT SELECT * FROM b',
    'SELECT * FROM t ORDER /* existing */ BY a',
    'SELECT * FROM t WHERE x = $$ ORDER BY y $$',
  ]) assert.equal(withServerOrder(sql, 'a', 'asc', 'postgres'), null, sql);
});
