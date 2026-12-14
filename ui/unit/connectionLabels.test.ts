import { test } from 'node:test';
import assert from 'node:assert/strict';
import { connectionLabels } from '../src/lib/connectionLabels.ts';

const west = { id: 'cluster-abcd01', name: 'Orders', scope: 'west' };
const east = { id: 'cluster-abcd02', name: ' orders ', scope: 'east' };

test('unique names stay unchanged and rename or reorder follow the original ID', () => {
  const rows = [west, east];
  const labels = connectionLabels(rows, r => r.scope);
  assert.equal(labels.get(west.id), 'west · Orders');
  assert.equal(labels.get(east.id), 'east ·  orders ');
  assert.deepEqual(connectionLabels([east, west], r => r.scope), labels);
  assert.equal(connectionLabels([west], r => r.scope).get(west.id), west.name);
  assert.equal(connectionLabels([west, { ...east, name: 'New' }], r => r.scope).get(east.id), 'New');
  assert.equal(west.name, 'Orders');
});

test('same scope and missing scope remain distinguishable even with duplicate ID suffixes', () => {
  const twin = { ...west, id: 'mirror-abcd01' };
  const labels = connectionLabels([twin, west], r => r.scope);
  assert.equal(labels.get(west.id), 'west · cluster-abcd01 · Orders');
  assert.notEqual(labels.get(twin.id), labels.get(west.id));
  assert.equal(connectionLabels([west, east], () => null).get(west.id), 'abcd01 · Orders');
});
