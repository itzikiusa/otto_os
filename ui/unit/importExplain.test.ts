// I14-UI: import wording never claims a partial save or a cancellation the
// daemon cannot honour; the occurrence pager states its position.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { importFailure, importingNote, occurrenceRange } from '../src/modules/ide/security/importExplain.ts';

test('the in-flight note names the file and the whole-or-nothing rule', () => {
  const n = importingNote({ name: 'lint.sarif', size: 3 * 1024 * 1024 });
  assert.equal(n.title, 'Importing lint.sarif · 3.0 MiB');
  assert.match(n.body, /whole report or nothing/);
  assert.doesNotMatch(n.body, /cancel/i);
  assert.equal(importingNote({ name: 'a', size: 10 }).title, 'Importing a · 1 KiB');
});

test('a refusal saved nothing; a lost reply is unknown, never "failed"', () => {
  const refused = importFailure({ status: 413, message: 'payload too large: The SARIF report exceeds 10,000 findings.' });
  assert.deepEqual(refused, { title: 'Import refused', body: 'The SARIF report exceeds 10,000 findings. Nothing was saved.', unknown: false });
  const lost = importFailure(new TypeError('Failed to fetch'));
  assert.equal(lost.unknown, true);
  assert.equal(lost.title, 'Import result unknown');
  assert.match(lost.body, /check the report list before importing again/);
  assert.equal(importFailure({ status: 502, message: 'bad gateway' }).unknown, true);
});

test('the pager states its position at the boundaries', () => {
  assert.deepEqual(occurrenceRange(50, 50, 50), { label: 'Showing 1–50 of 50 occurrences', more: '', last: true });
  assert.deepEqual(occurrenceRange(50, 51, 50), { label: 'Showing 1–50 of 51 occurrences', more: 'Show 1 more', last: false });
  assert.deepEqual(occurrenceRange(100, 51, 50), { label: 'Showing 1–51 of 51 occurrences', more: '', last: true });
  assert.deepEqual(occurrenceRange(50, 130, 50), { label: 'Showing 1–50 of 130 occurrences', more: 'Show 50 more', last: false });
  assert.equal(occurrenceRange(1, 1, 50).label, 'Showing 1–1 of 1 occurrence');
});
