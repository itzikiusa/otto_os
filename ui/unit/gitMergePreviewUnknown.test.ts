import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';

// G-255: the merge dialog never reads "no conflicts" when the dry-run could
// not tell — a failed request or a daemon `unknown` reason both say so.

const MODAL = new URL('../src/modules/git/MergeApprovalModal.svelte', import.meta.url);
const { uncheckedText } = componentFunctions(MODAL, ['uncheckedText'], {});
const clean = { conflicts: false, conflicted_files: [], up_to_date: false };

test('a clean preview says nothing extra', () => {
  assert.equal(uncheckedText(clean, false), null);
});

test('a daemon that could not tell names its reason', () => {
  assert.equal(
    uncheckedText({ ...clean, unknown: 'fatal: refusing to merge unrelated histories' }, false),
    'Couldn’t check for conflicts — fatal: refusing to merge unrelated histories',
  );
});

test('a rejected preview request is "couldn’t check", not clean', () => {
  assert.equal(uncheckedText(null, true), 'Couldn’t check for conflicts.');
});
