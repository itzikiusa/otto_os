// Old Message Brokers links open the cluster under Connections → Open.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { brokerDestination } from '../src/modules/brokers/brokerDestination.ts';

const clusters = [{ id: 'dev' }, { id: 'prod/1' }];

test('a linked cluster opens in the workbench', () => {
  assert.deepEqual(brokerDestination('prod/1', 'dev', clusters), { route: 'database/prod%2F1', missing: false });
});

test('the bare address opens the last cluster, else the first', () => {
  assert.deepEqual(brokerDestination(undefined, 'prod/1', clusters), { route: 'database/prod%2F1', missing: false });
  assert.deepEqual(brokerDestination(undefined, null, clusters), { route: 'database/dev', missing: false });
});

test('a cluster that is gone never opens a different one', () => {
  assert.deepEqual(brokerDestination('gone', 'dev', clusters), { route: 'connections', missing: true });
  assert.deepEqual(brokerDestination(undefined, 'gone', clusters), { route: 'connections', missing: true });
});

test('with no clusters the list shows, quietly unless one was asked for', () => {
  assert.deepEqual(brokerDestination(undefined, null, []), { route: 'connections', missing: false });
  assert.deepEqual(brokerDestination(undefined, 'gone', []), { route: 'connections', missing: false });
  assert.deepEqual(brokerDestination('gone', null, []), { route: 'connections', missing: true });
});
