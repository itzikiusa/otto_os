import { test } from 'node:test';
import assert from 'node:assert/strict';
import { draftError, emptyIsText, engineOwned, enumValues } from '../src/modules/database/edit-check.ts';

test('enum / set members: quotes doubled or escaped, commas inside members', () => {
  assert.deepEqual(enumValues("enum('a','b''c')"), ['a', "b'c"]);
  assert.deepEqual(enumValues("set('x,y','z')"), ['x,y', 'z']);
  assert.deepEqual(enumValues("ENUM('it\\'s')"), ["it's"]);
  assert.equal(enumValues('varchar(20)'), null);
  assert.equal(enumValues(undefined), null);
});

test('draftError per column kind', () => {
  assert.equal(draftError('abc', 'int'), 'Not a number');
  for (const ok of ['42', '-1.5', '1e3', ' 7 ']) assert.equal(draftError(ok, 'BIGINT UNSIGNED'), null, ok);
  assert.equal(draftError('maybe', 'boolean'), 'Use true or false');
  assert.equal(draftError('t', 'bool'), null);
  assert.match(draftError('31/12/2026', 'date') ?? '', /Not a date/);
  for (const ok of ['2026-12-31', '2026-12-31 23:59:00', '23:59', 'now']) assert.equal(draftError(ok, 'timestamp'), null, ok);
  assert.equal(draftError('anything', 'varchar(5)'), null);
  assert.equal(draftError('anything', null), null, 'untyped (Mongo / Redis) takes anything');
  assert.equal(draftError('', 'int'), null, 'empty is NULL, not checked');
  assert.equal(draftError('\u0000otto:set-null', 'int'), null);
  const def = { name: 's', data_type: "set('a','b')", nullable: true };
  assert.equal(draftError('a,b', 'SET', def), null);
  assert.match(draftError('a,c', 'SET', def) ?? '', /Not one of 'a', 'b'/);
});

test('emptyIsText: only NOT NULL text columns', () => {
  assert.equal(emptyIsText('VARCHAR', { name: 'v', data_type: 'varchar(9)', nullable: false }), true);
  assert.equal(emptyIsText('VARCHAR', { name: 'v', data_type: 'varchar(9)', nullable: true }), false);
  assert.equal(emptyIsText('INT', { name: 'v', data_type: 'int', nullable: false }), false);
  assert.equal(emptyIsText('VARCHAR', undefined), false);
});

test('engineOwned: auto-increment, serial and generated columns', () => {
  const cols = [
    { name: 'id', data_type: 'int', nullable: false, extra: 'auto_increment' },
    { name: 'pid', data_type: 'integer', nullable: false, default: "nextval('t_pid_seq'::regclass)" },
    { name: 'full', data_type: 'varchar(9)', nullable: true, extra: 'STORED GENERATED' },
    { name: 'code', data_type: 'varchar(9)', nullable: false },
  ];
  assert.deepEqual([...engineOwned(cols)], ['id', 'pid', 'full']);
});
