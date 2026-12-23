// What is left of the plan limits (lib/limitsLeft.ts), for the sidebar's Usage
// row and Home's Limits: only fresh, enforced windows, the emptiest first.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { leftPercent, limitsLeft } from '../src/lib/limitsLeft.ts';

const NOW = Date.parse('2026-12-14T12:00:00Z');
const win = (id: string, left: number | null, extra: object = {}) =>
  ({ id, name: id, window_minutes: 300, used_percent: null, left_percent: left, resets_at: '2026-12-15T00:00:00Z', reset_since_snapshot: false, ...extra });
const account = (key: string, windows: object[], extra: object = {}) =>
  ({ key, provider: 'codex', account_id: null, label: 'default', source: 'default', status: 'ok', reason: null, plan: null, taken_at: '2026-12-14T11:59:00Z', windows, credits: null, limit_reached: null, ...extra });
const read = (...accounts: object[]) =>
  limitsLeft({ accounts, generated_at: '2026-12-14T12:00:00Z', stale_after_secs: 3600 } as never, NOW).map((l) => l.id);

test('the emptiest window comes first', () => {
  assert.deepEqual(read(account('a', [win('5h', 60), win('week', 8)]), account('b', [win('week', 30)])), ['a week', 'b week', 'a 5h']);
  assert.deepEqual(limitsLeft(null, NOW), []);
});

test('no number is shown for a stale, reset or unenforced window', () => {
  assert.deepEqual(read(account('a', [win('w', 8)], { status: 'stale' })), []);
  assert.deepEqual(read(account('a', [win('w', 8)], { taken_at: '2026-12-14T10:00:00Z' })), []);
  assert.deepEqual(read(account('a', [
    win('unknown', null), win('off', 8, { active: false }), win('reset', 8, { reset_since_snapshot: true }), win('past', 8, { resets_at: '2026-12-14T11:00:00Z' }),
  ])), []);
});

test('a sliver left is not zero', () => {
  assert.deepEqual([8, 0.4, 0, 99.6].map(leftPercent), ['8%', '<1%', '0%', '100%']);
});
