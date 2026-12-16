import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import * as cadence from '../src/modules/personal-agents/cadence.ts';
import { joinDirective, splitDirective } from '../src/modules/personal-agents/agentHome.ts';

function routine(edit = false) {
  const writes: Record<string, unknown>[] = [];
  const existing = { id: 'r1', directive: 'Brief me', timezone: 'UTC', enabled: true, permission: 'directed', schedule: { at: '09:00', cadence: 'daily' } };
  const calls: string[] = [];
  const ctx = componentFunctions(new URL('../src/modules/personal-agents/RoutineForm.svelte', import.meta.url), ['save'], {
    ...cadence, joinDirective, splitDirective, busy: false, error: null, repeats: 'days', days: [1, 2], at: '09:00', tz: 'UTC',
    agent: { id: 'a1', enabled: true }, ownerAgentId: 'a1', ownerEditable: true, draft: undefined, init: edit ? existing : null,
    name: '', directive: 'Brief me', permission: 'directed', split: splitDirective(existing.directive), idemKey: 'key',
    timing: () => 'changed', initialTiming: 'opened',
    fail: (field: string, text: string) => { ctx.error = { field, text }; }, onclose() {}, loadErrorText: String,
    confirmResume: async () => true, routineLabel: String, confirmer: { ask: async (question: string) => { calls.push(question); return false; } },
    personalAgents: {
      schedulesByAgent: { a1: [existing] },
      createSchedule: async (_id: string, body: Record<string, unknown>) => writes.push(body),
      updateSchedule: async (_a: string, _id: string, body: Record<string, unknown>) => writes.push(body),
    },
  });
  return { ctx, writes, calls };
}

test('a cleared time does not silently schedule midnight, but explicit midnight is valid', async () => {
  const { ctx, writes } = routine();
  ctx.at = '';
  await ctx.save();
  assert.equal(writes.length, 0);
  assert.equal(ctx.error.field, 'at');
  assert.equal(cadence.nextForDays([1], '', 'UTC'), null);
  ctx.at = '00:00';
  await ctx.save();
  assert.equal((writes[0].schedule as { expr: string }).expr, '0 0 * * 1,2');
});

test('duplicate routine detection handles stored JSON key order and equivalent weekdays', async () => {
  const { ctx, writes, calls } = routine();
  ctx.days = [0, 1, 2, 3, 4, 5, 6];
  await ctx.save();
  assert.equal(calls.length, 1);
  assert.equal(writes.length, 0);
  ctx.days = [1, 2, 3, 4, 5];
  ctx.personalAgents.schedulesByAgent.a1[0].schedule = { cadence: 'cron', expr: '0 9 * * 1-5' };
  await ctx.save();
  assert.equal(calls.length, 2);
  assert.equal(writes.length, 0);
  ctx.at = '09:10';
  await ctx.save();
  assert.equal(writes.length, 1);
});

test('retiming does not undo a concurrent pause, new instructions or permission change', async () => {
  const { ctx, writes } = routine(true);
  ctx.personalAgents.schedulesByAgent.a1 = [{ ...ctx.init, enabled: false, permission: 'read_only', directive: 'changed elsewhere' }];
  await ctx.save();
  assert.deepEqual(Object.keys(writes[0]).sort(), ['schedule', 'timezone']);
  ctx.directive = 'New instructions';
  ctx.permission = 'read_only';
  await ctx.save();
  assert.equal(writes[1].directive, 'New instructions');
  assert.equal(writes[1].permission, 'read_only');
});

test('legacy one-digit hours display and compare like the normalized picker value', () => {
  const s = { cadence: 'weekly', at: '9:05', weekday: 0 };
  assert.equal(cadence.daysOf(s)?.at, '09:05');
  assert.equal(cadence.routineTimingKey(s), cadence.routineTimingKey({ ...s, at: '09:05' }));
});

test('invalid intervals cannot become a routine', async () => {
  const { ctx, writes } = routine();
  ctx.repeats = 'interval';
  for (const everyMin of [525601, 6.5]) {
    ctx.other = { everyMin };
    await ctx.save();
    assert.equal(writes.length, 0);
    assert.equal(ctx.error.field, 'every');
  }
});

test('changing the selected agent during a duplicate-time confirmation cannot reroute a new routine', async () => {
  const { ctx, writes } = routine();
  ctx.days = [0, 1, 2, 3, 4, 5, 6];
  ctx.confirmer.ask = async () => true;
  const pending = ctx.save();
  ctx.agent = { id: 'b', enabled: true };
  await pending;
  assert.equal(writes.length, 0);
});

test('an active agent’s new recurring Slack delivery needs confirmation', async () => {
  const { ctx, writes } = routine();
  ctx.agent.delivery = { type: 'slack', chat_id: 'team' };
  let confirmed = false;
  ctx.confirmResume = async () => { confirmed = true; return false; };
  await ctx.save();
  assert.equal(confirmed, true);
  assert.equal(writes.length, 0);
});

test('an editor can retime a default routine without changing its empty directive', async () => {
  const { ctx, writes } = routine(true);
  ctx.ownerEditable = false;
  ctx.init.directive = '';
  ctx.directive = '';
  ctx.split = splitDirective('');
  await ctx.save();
  assert.equal(writes.length, 1);
  assert.deepEqual(Object.keys(writes[0]).sort(), ['schedule', 'timezone']);
});
