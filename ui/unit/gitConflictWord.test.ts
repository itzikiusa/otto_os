import { test } from 'node:test';
import assert from 'node:assert/strict';
import { conflictWord } from '../src/modules/git/wip/wipTree.ts';

// G-064: the Conflicts section names the conflict's kind from git's letters.
test('conflict kinds read from the status letters', () => {
  assert.equal(conflictWord('UD'), 'deleted by them');
  assert.equal(conflictWord('DU'), 'deleted by us');
  assert.equal(conflictWord('UU'), 'both modified');
  assert.equal(conflictWord('AM'), '');
  assert.equal(conflictWord(undefined), '');
});
