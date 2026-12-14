import { test } from 'node:test';
import assert from 'node:assert/strict';
import { blankLimits, completeness, decidePolicy } from '../src/modules/ide/security/previewPolicy.ts';

const report = { total: 9, open: 3, in_progress: 2, not_relevant: 4, false_positives: 3, truncated: false, skipped_engines: 0 };
const limits = { max_open: '3', max_in_progress: '2', max_unreviewed_growth: '0' };

test('preview preserves zero, equality, decrease and per-field reasons', () => {
  assert.equal(decidePolicy(blankLimits(), report).policy, null);
  assert.equal(decidePolicy(limits, report).status, 'Unavailable');
  const same = decidePolicy(limits, report, report);
  assert.deepEqual(same.policy, { version: 1, max_open: 3, max_in_progress: 2, max_unreviewed_growth: 0 });
  assert.equal(same.status, 'Would pass');
  const less = decidePolicy(limits, report, { ...report, open: 4, total: 10 });
  assert.equal(less.checks[2].actual, -1);
  assert.equal(less.status, 'Would pass');
  const more = decidePolicy(limits, report, { ...report, open: 2, total: 8 });
  assert.equal(more.status, 'Would fail');
  assert.deepEqual(more.checks.map(item => item.passed), [true, true, false]);
});

test('missing coverage, inconsistent totals and ambiguous limits never generate a verdict or policy', () => {
  for (const patch of [{ total: 0 }, { skipped_engines: 1 }, { truncated: true }, { scope_changed: true },
    { open: -1 }, { false_positives: 5 }, { false_positives: -1 }, { skipped_engines: 0.1 }]) {
    const invalid = { ...report, ...patch };
    assert.ok(completeness(invalid));
    assert.equal(decidePolicy(limits, report, invalid).policy, null);
    assert.equal(decidePolicy(limits, invalid, report).status, 'Unavailable');
  }
  for (const max_open of ['1.0', '1e2', '-1', '+1', '00', '2/3', '9007199254740992']) {
    assert.equal(decidePolicy({ ...limits, max_open }, report, report).policy, null);
  }
});
