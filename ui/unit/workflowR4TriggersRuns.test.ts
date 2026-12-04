// Round 4 workflow fixes: one-shot trigger schedules, event filter field
// names, the loopback webhook hint, the start form's typed values held in
// Svelte state proxies, and the Recent list dropping rows page 1 lost.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { buildTriggerSpec, defaultTriggerForm, formFromTrigger, validateTriggerForm } from '../src/modules/workflows/triggerForm.ts';
import { isLoopbackBase, mapTriggerServerError } from '../src/modules/workflows/triggerHelpers.ts';
import { buildInput, type StartField } from '../src/modules/workflows/runs/startForm.ts';
import { mergeRecentPage } from '../src/modules/workflows/runs/inboxFilter.ts';
import type { InboxRun } from '../src/modules/workflows/runs/runWords.ts';
import type { WorkflowTrigger } from '../src/lib/api/types.ts';

test('a one-shot schedule round-trips run_at and needs a date and time', () => {
  const trigger = { id: 't1', kind: 'schedule', spec: { cadence: 'once', run_at: '2026-12-24T09:30', timezone: 'UTC' } } as unknown as WorkflowTrigger;
  const form = formFromTrigger(trigger);
  assert.equal(form.cadence, 'once');
  assert.equal(form.runAt, '2026-12-24T09:30');
  assert.equal(buildTriggerSpec(form, trigger.spec as Record<string, unknown>).run_at, '2026-12-24T09:30');
  assert.deepEqual(validateTriggerForm(form), {});
  assert.ok(validateTriggerForm({ ...form, runAt: '' }).runAt);
  assert.deepEqual(mapTriggerServerError('schedule.run_at must be an RFC3339 instant'), { runAt: 'schedule.run_at must be an RFC3339 instant' });
});

test('an event filter key the event lacks is refused, a real one passes', () => {
  const form = { ...defaultTriggerForm(), kind: 'event' as const, eventKind: 'review_changed' };
  assert.deepEqual(validateTriggerForm({ ...form, filter: '{"status":"done"}' }), {});
  assert.match(validateTriggerForm({ ...form, filter: '{"stauts":"done"}' }).filter ?? '', /stauts.*status/);
});

test('the webhook hint knows a loopback base is unreachable from outside', () => {
  assert.equal(isLoopbackBase('http://127.0.0.1:7700'), true);
  assert.equal(isLoopbackBase('http://localhost:7700'), true);
  assert.equal(isLoopbackBase('https://mac.tail1234.ts.net'), false);
});

test('an unchanged object value held in a proxy is sent without structuredClone', () => {
  const fields: StartField[] = [{ key: 'cfg', label: 'Config' }];
  const raw = new Proxy({ a: [1, 2] }, {});
  assert.throws(() => structuredClone(raw), 'a proxy is not cloneable — the old path threw');
  const text = JSON.stringify({ a: [1, 2] });
  const out = buildInput(fields, { values: { cfg: text }, extra: {}, typed: { cfg: { raw, text } } });
  assert.deepEqual(out.cfg, { a: [1, 2] });
});

test('a refresh after Show more drops rows page 1 no longer holds, keeps the older pages', () => {
  const r = (id: string) => ({ id }) as InboxRun;
  // r4 was pruned (or no longer matches); r1 is on page 2.
  const merged = mergeRecentPage([r('r5'), r('r4'), r('r3'), r('r1')], [r('r6'), r('r5'), r('r3')], true);
  assert.deepEqual(merged.map((x) => x.id), ['r6', 'r5', 'r3', 'r1']);
  // Nothing in common: keep what was loaded.
  assert.deepEqual(mergeRecentPage([r('a')], [r('b')], true).map((x) => x.id), ['b', 'a']);
});
