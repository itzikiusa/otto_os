import { test } from 'node:test';
import assert from 'node:assert/strict';
import { budgetProblem, budgetTime, initialBudget, readingText, selectedWindow } from '../src/modules/usage/unattendedBudget.ts';

const row = { login: 'codex:account:fake', window: 'secondary', label: 'Work', observed_at: '2030-01-05T00:00:00Z',
  left_percent: 41, current: true, resets_at: null };
const draft = { ...initialBudget(), login: row.login, window: row.window };

test('suggestions stay unbound until a window and the budget are explicitly chosen', () => {
  const first = initialBudget(new Date(2030, 0, 31, 1, 59));
  assert.equal(first.stop_at, '2030-01-31T02:00');
  assert.equal(initialBudget(new Date(2030, 0, 31, 2, 0)).stop_at, '2030-02-01T02:00');
  assert.equal(first.reserve_percent, 40);
  assert.equal(first.interval_minutes, 30);
  assert.equal(first.renew_until, null);
  assert.equal(selectedWindow(first, [row]), undefined);
  assert.equal(budgetProblem(draft, [row]), '');
});

test('never substitute an unrelated window or a duplicate login', () => {
  assert.equal(selectedWindow(draft, [row, row]), undefined);
  assert.equal(selectedWindow(draft, [{ ...row, login: 'another' }]), undefined);
  assert.equal(selectedWindow(draft, [{ ...row, window: 'primary' }]), undefined);
  assert.equal(selectedWindow(draft, [row]), row);
});

test('invalid drafts explain why they cannot be applied', () => {
  for (const bad of [0, 100, NaN, 40.5]) assert.match(budgetProblem({ ...draft, reserve_percent: bad }, [row]), /whole percentage/);
  for (const bad of [0, 5, 60]) assert.match(budgetProblem({ ...draft, interval_minutes: bad }, [row]), /15 or 30/);
  assert.match(budgetProblem({ ...draft, timezone: 'Not/AZone' }, [row]), /IANA/);
  assert.match(budgetProblem({ ...draft, renew_until: draft.stop_at }, [row]), /final stop/);
});

test('zero is a reading, unknown remains unknown and historical data is labeled', () => {
  assert.match(readingText({ ...row, left_percent: 0 }), /^0%/);
  assert.match(readingText({ ...row, left_percent: null }), /No reading/);
  assert.match(readingText({ ...row, current: false }), /Historical/);
});

test('preview times follow the chosen zone even while editing a zone name', () => {
  assert.notEqual(budgetTime(row.observed_at, 'Asia/Jerusalem'), budgetTime(row.observed_at, 'UTC'));
  assert.match(budgetTime(row.observed_at, 'invalid/zone'), /GMT/);
});
