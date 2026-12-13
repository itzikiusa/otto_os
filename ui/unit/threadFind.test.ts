import { test } from 'node:test';
import assert from 'node:assert/strict';
import { threadFindProvider, rowFindText } from '../src/modules/threads/runtime/threadFind.ts';

test('a thread search reads message text only', () => {
  const msg = { kind: 'message', item: { type: 'assistant_message', id: 'a', text: 'Found it' } };
  assert.equal(rowFindText(msg as never), 'Found it');
  assert.equal(rowFindText({ kind: 'day', id: 'd', label: 'Today' }), '');
  assert.equal(rowFindText(undefined), '');
});

test('search reveals the exact result through a bounded window for both old and recent rows', async () => {
  const hits: number[] = [];
  const provider = threadFindProvider({
    root: () => null, rows: () => Array(500), cap: () => 200, reveal: i => hits.push(i),
  });
  assert.equal(provider.active?.(), true);
  assert.equal(provider.count(), 500);
  await provider.reveal(10);
  await provider.reveal(450);
  assert.deepEqual(hits, [10, 450]);
});
