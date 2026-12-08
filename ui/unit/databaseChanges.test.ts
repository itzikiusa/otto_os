import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

const { personName, connectionName, executeMessage } = loadSource(
  new URL('../src/modules/database/database-changes.ts', import.meta.url),
  { '../../lib/plural': { plural: (n: number, w: string) => `${n} ${w}${n === 1 ? '' : 's'}` } },
);

const conns = [{ id: 'c1', name: 'Orders prod', environment: 'prod' }, { id: 'c2', name: 'Orders dev', environment: 'dev' }];

test('people and connections show names, falling back to the id (C-009)', () => {
  const detail = { change: {}, attempts: [], history: [], people: { u1: 'Dana' } };
  assert.equal(personName(detail, 'u1'), 'Dana');
  assert.equal(personName(detail, 'u2'), 'u2');
  assert.equal(personName({ ...detail, people: undefined }, 'u1'), 'u1');
  assert.equal(personName(detail, null), '');
  assert.equal(connectionName(conns, 'c1'), 'Orders prod');
  assert.equal(connectionName(conns, 'gone'), 'gone');
});

test('the Execute confirmation names the revision and every target (C-010)', () => {
  const msg = executeMessage(3, [{ connection_id: 'c1', node: 'db:shop' }, { connection_id: 'c2', node: 'shop' }], conns);
  assert.match(msg, /^Run revision 3 on 2 databases\?/);
  assert.match(msg, /• shop on Orders prod \(prod\)/);
  assert.match(msg, /• shop on Orders dev \(dev\)/);
});
