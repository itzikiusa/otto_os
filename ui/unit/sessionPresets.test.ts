import assert from 'node:assert/strict';
import { test } from 'node:test';
import { presetCapacity, decodePresets, presetKey, projectPreset } from '../src/modules/agents/sessionPresets.ts';

const selection = { name: 'Draft', provider: 'codex', model: 'model', effort: 'medium' };
test('presets persist only the reusable fields and keep workspace, identity and mode independent', () => {
  const richer = { ...selection, permission: 'edit', account: 'private', prompt: 'private', cwd: 'private', extra_dirs: ['private'] };
  assert.deepEqual(projectPreset(richer), selection);
  assert.deepEqual(decodePresets(JSON.stringify([richer])), [selection]);
  assert.equal(new Set([
    presetKey('x', 'y.z', 'chat'), presetKey('x.y', 'z', 'chat'), presetKey('x', 'y.z', 'terminal'),
    presetKey('x', 'z', 'chat'), presetKey('y', 'z', 'chat'),
  ]).size, 5);
});

test('an unreadable or ambiguous list is unavailable instead of treated as empty and overwritten', () => {
  assert.deepEqual(decodePresets(null), []);
  for (const raw of ['', '{}', '[null]', JSON.stringify([selection, { ...selection, name: ' draft ' }])]) {
    assert.equal(decodePresets(raw), null);
  }
  for (const patch of [{ name: ' ' }, { model: 'invalid\nchoice' }, { effort: 'other' }, { provider: '' }, { name: 'a'.repeat(81) }]) {
    assert.equal(projectPreset({ ...selection, ...patch }), null);
  }
});

import type { AccountLimits, LimitsResp, WindowLimit } from '../src/lib/api/types/usage-limits.ts';

test('preset compares the exact login and filters reset, stale, disabled and model-specific allowance', () => {
  const now = Date.parse('2026-12-14T03:00:00Z');
  const stamp = new Date(now - 1000).toISOString();
  const window: WindowLimit = { id: 'secondary', name: 'Weekly', window_minutes: 10080, used_percent: 31,
    left_percent: 69, resets_at: null, reset_since_snapshot: false };
  const login: AccountLimits = { provider: 'codex', key: 'profile', label: 'Selected', source: 'account',
    account_id: 'selected', plan: null, status: 'ok', reason: null, taken_at: stamp, limit_reached: null,
    windows: [window, { ...window, id: 'mini:primary' }, { ...window, active: false },
      { ...window, resets_at: stamp }, { ...window, reset_since_snapshot: true }], credits: null };
  const data: LimitsResp = { generated_at: stamp, stale_after_secs: 1800, accounts: [login,
    { ...login, account_id: null, source: 'default', windows: [{ ...window, left_percent: 5 }] }] };
  assert.equal(presetCapacity(data, 'codex', 'selected', now), 'Weekly 69% left');
  assert.equal(presetCapacity(data, 'codex', '', now), 'Weekly 5% left');
  assert.equal(presetCapacity(data, 'codex', 'missing', now), null);
  assert.equal(presetCapacity(data, 'claude', 'selected', now), null);
  assert.equal(presetCapacity(data, 'codex', 'selected', now + 1800000), null);
  assert.equal(presetCapacity({ ...data, accounts: [login, login] }, 'codex', 'selected', now), null);
  for (const patch of [{ status: 'stale' as const }, { windows: [] }, { windows: [{ ...window, observed_at: 'invalid' }] }]) {
    assert.equal(presetCapacity({ ...data, accounts: [{ ...login, ...patch }] }, 'codex', 'selected', now), null);
  }
});

test('legacy presets preserve access and only explicit restrictions round-trip', () => {
  const legacy = JSON.stringify([selection]);
  assert.equal(JSON.stringify(decodePresets(legacy)), legacy);
  for (const restriction of ['supervised', 'browser-off']) {
    assert.deepEqual(projectPreset({ ...selection, restriction, account: 'discard', browser: true, prompt: 'discard' }), {
      ...selection, restriction,
    });
  }
  for (const restriction of [false, true, null, '', 'full-access', 'browser-on', { browser: true }]) {
    assert.equal(decodePresets(JSON.stringify([{ ...selection, restriction }])), null);
  }
});
