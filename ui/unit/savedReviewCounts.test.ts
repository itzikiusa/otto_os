import { test } from 'node:test';
import assert from 'node:assert/strict';
import { savedReviewCounts } from '../src/modules/ide/security/savedReviewCounts.ts';

const legacy = { total: 10, open: 4, in_progress: 3, not_relevant: 3, skipped_engines: 0, truncated: false };

test('aggregate display and export omit new free-text fields and retain old count availability', () => {
  const withDetails = { ...legacy, note: 'example', locations: [{ label: 'hidden' }], project_id: 'project', scan_id: 'report' };
  assert.deepEqual(savedReviewCounts(withDetails), legacy);
  for (const scope_changed of [false, true]) {
    const expected = { ...legacy, false_positives: 2, scope_changed };
    assert.deepEqual(savedReviewCounts({ ...withDetails, ...expected }), expected);
  }
  const partial = { ...legacy, skipped_engines: 4, truncated: true };
  assert.deepEqual(savedReviewCounts(partial), partial);
});

test('invalid shapes never become a count display or download, even inside an allowed key', () => {
  for (const value of [null, true, 1, 'sample', [], {}, { ...legacy, open: { text: 'example' } },
    { ...legacy, skipped_engines: '0' }, { ...legacy, scope_changed: null }, { ...legacy, truncated: 0 },
    { ...legacy, false_positives: 4 }, { ...legacy, total: 11 }, { ...legacy, total: Number.MAX_SAFE_INTEGER + 1 },
    { ...legacy, open: 4.5 }, { ...legacy, in_progress: -1 }, { ...legacy, not_relevant: NaN }]) {
    assert.equal(savedReviewCounts(value), null);
  }
});
