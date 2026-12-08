// Visual builder undo/redo (C-477, #159): builder/history.ts.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { DocHistory } from '../src/modules/database/builder/history.ts';

const doc = (n: number) => JSON.stringify({ tables: Array.from({ length: n % 7 }, (_, i) => ({ uid: `t${i}` })), clauses: { limit: n } });

test('200 edits then 200 undos give back the first doc; 200 redos the last', () => {
  const h = new DocHistory();
  for (let i = 0; i <= 200; i++) h.push(doc(i));
  let last = '';
  for (let i = 0; i < 200; i++) last = h.step('undo') ?? 'none';
  assert.equal(last, doc(0));
  assert.equal(h.step('undo'), null);
  for (let i = 0; i < 200; i++) last = h.step('redo') ?? 'none';
  assert.equal(last, doc(200));
  assert.equal(h.step('redo'), null);
});

test('re-recording the applied state keeps redo; a new edit drops it', () => {
  const h = new DocHistory();
  h.push('a');
  h.push('b');
  assert.equal(h.step('undo'), 'a');
  h.push('a'); // the component records what it just applied
  assert.equal(h.step('redo'), 'b');
  h.step('undo');
  h.push('c');
  assert.equal(h.step('redo'), null);
  assert.equal(h.step('undo'), 'a');
});

test('the stack is bounded', () => {
  const h = new DocHistory(3);
  for (const s of ['a', 'b', 'c', 'd', 'e']) h.push(s);
  assert.deepEqual([h.step('undo'), h.step('undo'), h.step('undo'), h.step('undo')], ['d', 'c', 'b', null]);
});
