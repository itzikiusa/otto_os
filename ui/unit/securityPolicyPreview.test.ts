import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { SecurityReviewStatus } from '../src/lib/api/types/ide-security.ts';
import { blankLimits, completeness, decidePolicy } from '../src/modules/ide/security/previewPolicy.ts';

function status(overrides: Partial<SecurityReviewStatus> = {}): SecurityReviewStatus {
  return {
    total: 5,
    open: 3,
    in_progress: 1,
    not_relevant: 1,
    false_positives: 0,
    skipped_engines: 0,
    truncated: false,
    scope_changed: false,
    ...overrides,
  };
}

test('completeness rejects truncated, skipped, scope-changed, and inconsistent saved counts', () => {
  assert.equal(completeness(status()), '');
  assert.match(completeness(status({ truncated: true })), /omitted/);
  assert.match(completeness(status({ skipped_engines: 1 })), /did not finish/);
  assert.match(completeness(status({ scope_changed: true })), /folders have changed/);
  assert.match(completeness(status({ total: 9 })), /inconsistent/);
  assert.match(completeness(status({ false_positives: 2 })), /inconsistent/);
});

test('decidePolicy is repeatable, validates numeric limits, and compares total vs growth rules independently', () => {
  const current = status({ total: 5, open: 3, in_progress: 1, not_relevant: 1 });
  const prev = status({ total: 3, open: 1, in_progress: 1, not_relevant: 1 });

  const pass = decidePolicy({ ...blankLimits(), max_open: '3', max_in_progress: '1' }, current);
  assert.equal(pass.status, 'Would pass');
  assert.deepEqual(pass.policy, { version: 1, max_open: 3, max_in_progress: 1 });
  assert.deepEqual(decidePolicy({ ...blankLimits(), max_open: '3', max_in_progress: '1' }, current), pass);

  const failTotal = decidePolicy({ ...blankLimits(), max_open: '2' }, current);
  assert.equal(failTotal.status, 'Would fail');
  assert.deepEqual(failTotal.checks, [{ label: 'Open items', limit: 2, actual: 3, passed: false }]);

  const needsPrev = decidePolicy({ ...blankLimits(), max_unreviewed_growth: '1' }, current);
  assert.equal(needsPrev.status, 'Unavailable');
  assert.match(needsPrev.reason, /earlier report/i);
  assert.equal(needsPrev.policy, null);

  const failGrowth = decidePolicy({ ...blankLimits(), max_unreviewed_growth: '1' }, current, prev);
  assert.equal(failGrowth.status, 'Would fail');
  assert.deepEqual(failGrowth.checks, [{ label: 'Increase in open items', limit: 1, actual: 2, passed: false }]);

  const passGrowth = decidePolicy({ ...blankLimits(), max_unreviewed_growth: '2' }, current, prev);
  assert.equal(passGrowth.status, 'Would pass');
  assert.deepEqual(passGrowth.policy, { version: 1, max_unreviewed_growth: 2 });

  const badInput = decidePolicy({ ...blankLimits(), max_open: '1.5' }, current);
  assert.equal(badInput.status, 'Unavailable');
  assert.match(badInput.reason, /whole number/i);

  const incompletePrev = decidePolicy({ ...blankLimits(), max_unreviewed_growth: '2' }, current, status({ truncated: true }));
  assert.equal(incompletePrev.status, 'Unavailable');
  assert.match(incompletePrev.reason, /omitted/);
});
