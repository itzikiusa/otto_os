import { test } from 'node:test';
import assert from 'node:assert/strict';
import { annotationLevel } from '../src/modules/ci/github/ghaModel.ts';
import { sessionStatusOf } from '../src/modules/threads/runtime/sessionStatus.ts';

test('GHA annotation level: unknown, empty and null render as a notice (SK-06)', () => {
  assert.equal(annotationLevel('failure').tone, 'danger');
  assert.equal(annotationLevel('warning').tone, 'warning');
  for (const odd of ['', null, undefined, 'critical', 'toString', '__proto__']) {
    assert.deepEqual(annotationLevel(odd), annotationLevel('notice'), String(odd));
  }
});

test('runtime session status: an unknown wire status keeps the last known row status (SK-03)', () => {
  assert.equal(sessionStatusOf('running'), 'working');
  assert.equal(sessionStatusOf('ready', 'working'), 'idle');
  assert.equal(sessionStatusOf('compacting', 'working'), 'working');
  assert.equal(sessionStatusOf('compacting'), 'starting');
  assert.equal(sessionStatusOf('constructor', 'awaiting_permission'), 'awaiting_permission');
});
