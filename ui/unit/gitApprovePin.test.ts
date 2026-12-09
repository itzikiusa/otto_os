// An approval is pinned to the head that was read (G-368).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { pinQuery } from '../src/modules/git/pr-since-review.ts';

test('approve sends the read head; no head, no pin', () => {
  assert.equal(pinQuery('abc1234'), '?expected_head_sha=abc1234');
  assert.equal(pinQuery(''), '');
  assert.equal(pinQuery(null), '');
});
