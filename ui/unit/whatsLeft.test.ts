// "What’s left" on the Usage page: the order of its rows and their words
// (modules/usage/whatsLeft.ts).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  budgetPace, budgetRank, loginName, loginPlan, loginRank, readNote, usdShort, windowLeft, windowMain, windowNote, windowsWorstFirst, worstFirst,
} from '../src/modules/usage/whatsLeft.ts';
import type { AccountLimits, WindowLimit } from '../src/lib/api/types/usage-limits.ts';
import type { BudgetForecast } from '../src/modules/usage/budgetForecast.ts';

const HOUR = 3_600_000;
const NOW = Date.parse('2026-12-23T12:00:00Z');
const iso = (t: number) => new Date(t).toISOString();
function win(id: string, left: number | null, over: Partial<WindowLimit> = {}): WindowLimit {
  return {
    id, name: id, window_minutes: 300, used_percent: left === null ? null : 100 - left, left_percent: left,
    resets_at: iso(NOW + 29 * HOUR), reset_since_snapshot: false, active: true, ...over,
  } as WindowLimit;
}
function login(windows: WindowLimit[], over: Partial<AccountLimits> = {}): AccountLimits {
  return {
    key: 'k', provider: 'codex', account_id: 'a', label: 'Work', source: 'account', status: 'ok', reason: null, plan: 'plus',
    taken_at: iso(NOW - HOUR), windows, credits: null, limit_reached: null, ...over,
  } as AccountLimits;
}

test('the tightest window leads; idle, reset and unreported ones follow', () => {
  const a = login([win('reset', 3, { reset_since_snapshot: true }), win('idle', 1, { active: false }), win('week', 60), win('5h', 8), win('none', null)]);
  assert.deepEqual(windowsWorstFirst(a, NOW).map((w) => w.id), ['5h', 'week', 'idle', 'reset', 'none']);
});

test('logins and budgets share one order: blocked, then the least left, then no number', () => {
  const blocked = loginRank(login([win('5h', 0)], { limit_reached: 'x' }), false, NOW);
  const tight = loginRank(login([win('5h', 8), win('week', 60)]), false, NOW);
  const budget = budgetRank({ used_fraction: 0.93, exceeded: false }, false);
  const healthy = loginRank(login([win('week', 60)]), false, NOW);
  const old = loginRank(login([win('5h', 5, { reset_since_snapshot: true })]), false, NOW);
  const unknown = loginRank(login([], { status: 'unknown' }), false, NOW);
  const order = [unknown, healthy, tight, blocked, old, budget].sort((x, y) => x - y);
  assert.deepEqual(order, [blocked, budget, tight, healthy, old, unknown]);
  assert.ok(blocked < tight && tight < healthy && healthy < old && old < unknown);
  assert.ok(Math.abs(budget - 7) < 1e-9);
  assert.equal(budgetRank({ used_fraction: 1.4, exceeded: true }, false), -1);
  assert.ok(budgetRank({ used_fraction: 0, exceeded: true }, true) > healthy, 'an unread spend is not "0 used"');
});

test('at the same whole percent a login goes before a budget', () => {
  const row = (rank: number, name: string, isLogin: boolean) => ({ rank, name, login: isLogin || null });
  const codex = row(loginRank(login([win('week', 8)]), false, NOW), 'codex', true);
  const claude = row(budgetRank({ used_fraction: 0.92, exceeded: false }, false), 'claude', false);
  const worse = row(budgetRank({ used_fraction: 0.97, exceeded: false }, false), 'worse', false);
  const unknown = row(Infinity, 'unknown', true);
  assert.deepEqual([unknown, claude, codex, worse].sort(worstFirst).map((r) => r.name), ['worse', 'codex', 'claude', 'unknown']);
});

test('a login is named once', () => {
  assert.equal(loginName({ provider: 'codex', label: 'Work' }), 'Codex, Work');
  assert.equal(loginName({ provider: 'codex', label: 'Default Codex login' }), 'Default Codex login');
  assert.equal(loginPlan({ label: 'Max', plan: 'max' }), '');
  assert.notEqual(loginPlan({ label: 'Work', plan: 'plus' }), '');
});

test('a percent disappears with its window, and comes with its reset and its age', () => {
  const w = win('week', 8);
  assert.equal(windowMain(w, NOW), '8% left');
  assert.equal(windowNote(w, NOW), 'Resets in 1 d 5 h');
  assert.equal(readNote(iso(NOW - 5 * HOUR), NOW), 'Read 5 h ago');
  assert.equal(readNote(null, NOW), '');
  const reset = { ...w, reset_since_snapshot: true };
  assert.equal(windowLeft(reset, NOW), null);
  assert.doesNotMatch(windowMain(reset, NOW), /%/);
  assert.match(windowNote({ ...w, active: false }, NOW), /^Not in effect now/);
  assert.equal(windowMain(win('x', null), NOW), 'Allowance not reported');
});

test('a budget says its pace in one sentence', () => {
  const fc = (over: Partial<BudgetForecast>) => ({ dailyPaceUsd: 32.5, daysUntilCap: null, label: 'On track', tone: 'ok', ...over }) as BudgetForecast;
  assert.equal(usdShort(460), '$460');
  assert.equal(budgetPace(fc({})), 'On track at $32.50 a day');
  assert.equal(budgetPace(fc({ daysUntilCap: 2.2, label: 'x' })), 'At $32.50 a day, reaches the cap in about 3 days');
  assert.equal(budgetPace(fc({ daysUntilCap: 0.4, label: 'x' })), 'At $32.50 a day, reaches the cap in less than a day');
  assert.equal(budgetPace(fc({ daysUntilCap: 0 })), 'Cap reached. Spending $32.50 a day');
  assert.equal(budgetPace(fc({ dailyPaceUsd: 0 })), 'On track, no recent spend');
});
