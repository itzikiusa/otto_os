import { test } from 'node:test';
import assert from 'node:assert/strict';
import { secretPatch } from '../src/modules/mcp/secretPatch.ts';

// EC-01: rotating one secret sends only that key; untouched stored keys are
// never sent (the daemon keeps them); removal is explicit.
test('rotating one key sends only that key', () => {
  assert.deepEqual(secretPatch({ GITHUB_TOKEN: 'new' }, ['GITHUB_TOKEN', 'SLACK_TOKEN'], []), { set: { GITHUB_TOKEN: 'new' } });
});

test('untouched form sends nothing', () => {
  assert.deepEqual(secretPatch({}, ['A', 'B'], []), {});
});

test('explicit removal of a stored key only', () => {
  assert.deepEqual(secretPatch({}, ['A', 'B'], ['B', 'NOT_STORED']), { remove: ['B'] });
  // re-typed after marking removed ⇒ set wins
  assert.deepEqual(secretPatch({ B: 'v' }, ['A', 'B'], ['B']), { set: { B: 'v' } });
});
