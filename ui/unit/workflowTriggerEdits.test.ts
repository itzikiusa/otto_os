import assert from 'node:assert/strict';
import { test } from 'node:test';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';
import * as triggerForm from '../src/modules/workflows/triggerForm.ts';
import type { WorkflowTrigger } from '../src/lib/api/types.ts';

function schedule(spec: Record<string, unknown>, id = 'first'): WorkflowTrigger {
  return { id, spec, enabled: true, kind: 'schedule', workflow_id: 'wf', created_at: '' };
}

test('prompt-only edits preserve an exact one-shot and do not add a missing timezone (both re-arm it)', () => {
  for (const spec of [
    { cadence: 'once', run_at: '2026-11-01T01:30:42-05:00', timezone: 'America/New_York' },
    { cadence: 'once', run_at: '2026-11-01 06:30:42' },
    { cadence: 'once', run_at: '2026-11-01T06:30:42Z', timezone: '' },
  ]) {
    const form = triggerForm.formFromTrigger(schedule(spec));
    form.prompt = 'updated';
    const saved = triggerForm.buildTriggerSpec(form, spec);
    assert.equal(saved.run_at, spec.run_at);
    assert.equal(Object.hasOwn(saved, 'timezone'), Object.hasOwn(spec, 'timezone'));
    assert.equal(saved.timezone, spec.timezone);
    form.timezone = 'Asia/Jerusalem';
    assert.equal(triggerForm.buildTriggerSpec(form, spec).run_at, form.runAt);
    form.runAt = '2027-04-01T11:30';
    assert.equal(triggerForm.buildTriggerSpec(form, spec).run_at, form.runAt);
  }
});

test('schedule editor matches daemon interval range and integer requirement', () => {
  const form = triggerForm.defaultTriggerForm();
  for (const everyMin of [5, 10_081, 525_600]) assert.deepEqual(triggerForm.validateTriggerForm({ ...form, everyMin }), {});
  for (const everyMin of [4, 5.5, 525_601]) assert.ok(triggerForm.validateTriggerForm({ ...form, everyMin }).everyMin);
});

function panel() {
  const result = deferred<WorkflowTrigger>(), list = deferred<WorkflowTrigger[]>();
  const requests: { path: string; body: any }[] = [];
  const send = (path: string, body: any) => { requests.push({ path, body }); return result.promise; };
  const ctx = componentFunctions(new URL('../src/modules/workflows/TriggersPanel.svelte', import.meta.url),
    ['load', 'edit', 'cancelForm', 'addTrigger', 'submitTrigger', 'receiveTrigger', 'toggle', 'buildSpec', 'outwardDeliveryInfo', 'clearServerErrors', 'mapServerValidationError'], {
      toggling: null, pendingApprovalWarning: async () => '',
      ...triggerForm, alive: true, workflowId: 'wf', editingId: null, adding: true, saving: false, draftDirty: false,
      serverFieldErrors: {}, preview: null, saveError: null, saveTransportError: null, previewTransportError: null,
      loading: false, loadError: null, ontriggers: undefined, ondraftdirty: undefined, originalRevision: undefined, baselineSig: '',
      localErrors: {}, form: triggerForm.defaultTriggerForm(), originalSpec: {}, triggers: [], loadSeq: 0, mutationSeq: 0,
      api: { get: () => list.promise, post: send, patch: send }, confirmer: { ask: async () => true },
      toasts: { success() {} }, toastError: assert.fail, loadErrorText: String, ApiError: Error,
    });
  return { ctx, result, list, requests };
}

test('trigger edits keep the revision at open even when a refresh replaces the row', async () => {
  const { ctx, result, requests } = panel();
  const original = { ...schedule({ cadence: 'interval', every_min: 10 }), revision: 0 };
  await ctx.edit(original);
  ctx.triggers = [{ ...original, revision: 1 }];
  ctx.form.prompt = 'new';
  const saving = ctx.addTrigger();
  result.reject(Object.assign(Error('changed'), { status: 409 }));
  await saving;
  assert.equal(requests[0].body.expected_revision, 0);
  assert.equal(ctx.adding, true);
  assert.equal(ctx.form.prompt, 'new');
  assert.match(ctx.saveError, /changed/i);
  assert.equal(ctx.saving, false);
});

test('a stale pause or resume uses the revision of the clicked row', async () => {
  const { ctx, result, requests } = panel();
  const row = { ...schedule({}), revision: 3 };
  const toggling = ctx.toggle(row);
  result.resolve({ ...row, enabled: false });
  await toggling;
  assert.equal(requests[0].body.expected_revision, 3);
});

test('a GET started before adding cannot drop the successfully created trigger', async () => {
  const { ctx, result, list } = panel();
  const loading = ctx.load();
  const saving = ctx.addTrigger();
  result.resolve(schedule({}));
  await saving;
  list.resolve([]);
  await loading;
  assert.equal(ctx.loading, false);
  assert.equal(ctx.triggers[0]?.id, 'first');
});

test('a refresh that already saw the pending create does not produce duplicate keyed rows', async () => {
  const { ctx, result, list } = panel();
  const saving = ctx.addTrigger();
  const loading = ctx.load();
  list.resolve([schedule({})]);
  await loading;
  result.resolve(schedule({}));
  await saving;
  assert.equal(ctx.triggers.length, 1);
});

test('a pending trigger save cannot be redirected to a different editor', async () => {
  const { ctx, result } = panel();
  const saving = ctx.addTrigger();
  await ctx.edit(schedule({}, 'second'));
  assert.equal(ctx.editingId, null);
  ctx.cancelForm();
  assert.equal(ctx.adding, true);
  result.resolve(schedule({}));
  await saving;
  assert.equal(ctx.adding, false);
  assert.equal(ctx.triggers[0]?.id, 'first');
  await ctx.edit(schedule({}, 'second'));
  assert.equal(ctx.editingId, 'second');
});

test('a slower refresh cannot roll back the trigger list returned after conflict recovery', async () => {
  const { ctx, list } = panel();
  const first = ctx.load();
  ctx.api.get = async () => [schedule({}, 'fresh')];
  await ctx.load();
  list.resolve([schedule({}, 'old')]);
  await first;
  assert.equal(ctx.triggers[0].id, 'fresh');
});

test('one-digit hours accepted by the daemon are editable without retiming on prompt edits', () => {
  const spec = { cadence: 'daily', at: '9:05' };
  const form = triggerForm.formFromTrigger(schedule(spec));
  assert.equal(form.atTime, '09:05');
  assert.deepEqual(triggerForm.validateTriggerForm(form), {});
  assert.equal(triggerForm.buildTriggerSpec(form, spec).at, '9:05');
});

test('a trigger created after leaving the inspector retires the draft and dirty flag', async () => {
  const { ctx, result } = panel();
  let dirty = true;
  ctx.ondraftdirty = (d: boolean) => { dirty = d; };
  triggerForm.setTriggerDraft('wf', { adding: true, editingId: null, form: ctx.form, originalSpec: {}, baselineSig: '' });
  const saving = ctx.addTrigger();
  ctx.alive = false;
  result.resolve(schedule({}));
  await saving;
  assert.equal(triggerForm.getTriggerDraft('wf'), null);
  assert.equal(dirty, false);
});

test('a remounted trigger editor can join pending creation without a duplicate POST', async () => {
  const first = panel();
  const pending = first.ctx.addTrigger();
  first.ctx.alive = false;
  const next = panel();
  const joined = next.ctx.receiveTrigger(triggerForm.pendingTriggerSave('wf'));
  first.result.resolve(schedule({}));
  await Promise.all([pending, joined]);
  assert.equal(next.ctx.adding, false);
  assert.equal(next.ctx.triggers.length, 1);
  assert.equal(next.requests.length, 0);
  assert.equal(triggerForm.pendingTriggerSave('wf'), undefined);
});
