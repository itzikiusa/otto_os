import { test } from 'node:test';
import assert from 'node:assert/strict';
import { conversationScope, initialPosition } from '../src/lib/conversationPosition.ts';

const user = ['daemon', 'reader', 'workspace'];
const pane = (key: string) => ({ closest: () => ({ dataset: { paneKey: key } }) }) as unknown as HTMLElement;
const split = conversationScope(user, pane('left'), 'agents');
const tiled = conversationScope(user, null, 'tiled');
const threads = conversationScope(user, null, 'threads');
const position = (values: [string, number | null | undefined][], target = threads) =>
  initialPosition(new Map(values), target, p => p);

test('first visit inherits the most recent normal layout, including a return to live', () => {
  assert.equal(position([[split, 12]], tiled), 12);
  assert.equal(position([[split, 12], [tiled, 24]]), 24);
  assert.equal(position([[split, 12], [tiled, null]]), null);
  assert.equal(position([[split, 12], [tiled, undefined]]), 12);
  assert.equal(position([[split, 12], [threads + ':reading', 8]]), 8);
  assert.equal(position([[split + ':reading', 12]]), null);
});

test('independent split panes, embedded views and other identities remain isolated', () => {
  const right = conversationScope(user, pane('right'), 'agents');
  assert.equal(position([[tiled, 3], [split, 12]], right), null);
  for (const surface of ['embed', 'child'] as const) {
    const auxiliary = conversationScope(user, null, surface);
    assert.equal(position([[split, 12]], auxiliary), null);
    assert.equal(position([[auxiliary, 9]]), null);
  }
  for (const i of [0, 1, 2]) {
    const different = user.map((key, index) => index === i ? key + '\nthreads' : key);
    const other = conversationScope(different, pane('left'), 'agents');
    assert.equal(position([[other, 9]]), null);
  }
});
