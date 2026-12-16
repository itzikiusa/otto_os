import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';
import { serialLatest } from '../src/lib/latest.ts';
import { formToProvider } from '../src/modules/settings/providerForm.ts';

function providers() {
  const writes: Record<string, any>[] = [];
  const pending: ReturnType<typeof deferred<object>>[] = [];
  const allSettings = { pr_draft_model: 'sonnet', default_provider: 'codex', cli_auto_update: { time_of_day: '11:22' } };
  const c = componentFunctions(new URL('../src/modules/settings/Providers.svelte', import.meta.url),
    ['toggleProvider', 'saveDraftModel', 'saveDefaultProvider', 'saveAutoUpdate', 'persist', 'save', 'providerDraft'], {
      disabled: new Set(), saving: false, savingAuto: false,
      auth: { refreshMeta: async () => true }, loadCatalog() {}, allSettings,
      AUTO_UPDATE_DEFAULTS: { time_of_day: '03:00' },
      draftModel: 'opus', defaultProvider: 'claude', timeError: '',
      autoUpdate: { enabled: false, time_of_day: '' },
      toasts: { success() {}, error() {} }, settingsSaveErrorText: String, loadErrorText: String,
      formToProvider, formOpen: true, editing: null, name: 'demo', cmd: 'first', custom: {},
      args: '', resumeArgs: '', updateCmd: '', modelArgs: '', modelFamily: '', formError: '',
      api: { put: (_path: string, data: object) => {
        writes.push(data);
        const gate = deferred<object>();
        pending.push(gate);
        return gate.promise;
      } },
    });
  c.saveDisabled = serialLatest(() => c.api.put('/settings', { disabled_providers: [...c.disabled] }));
  return { c, writes, pending };
}

test('hiding a second provider during the first write sends both choices to the daemon', async () => {
  const { c, writes, pending } = providers();
  const one = c.toggleProvider('one', false);
  await Promise.resolve();
  const two = c.toggleProvider('two', false);
  pending[0].resolve(writes[0]);
  await one;
  await new Promise<void>(resolve => setImmediate(resolve));
  assert.deepEqual([...c.disabled], ['one', 'two']);
  pending[1].resolve(writes[1]);
  await two;
  assert.deepEqual(writes[1].disabled_providers, ['one', 'two']);
  assert.deepEqual([...c.disabled], ['one', 'two']);
});

test('a rejected coalesced visibility change rolls all pending toggles back to the last acknowledgement', async () => {
  const { c, writes, pending } = providers();
  const first = c.toggleProvider('first', false);
  await Promise.resolve();
  const rest = [c.toggleProvider('second', false), c.toggleProvider('third', false)];
  pending[0].resolve(writes[0]);
  await first;
  await new Promise<void>(resolve => setImmediate(resolve));
  pending[1].reject(new Error('offline'));
  await Promise.all(rest);
  assert.deepEqual([...c.disabled], ['first']);
});

test('rejected provider and model choices display the last saved defaults', async () => {
  const { c, pending } = providers();
  const model = c.saveDraftModel();
  pending[0].reject(new Error('offline'));
  await model;
  const agent = c.saveDefaultProvider();
  pending[1].reject(new Error('offline'));
  await agent;
  assert.deepEqual([c.draftModel, c.defaultProvider], ['sonnet', 'codex']);
});

test('disabling updates after clearing the time saves off with the last good schedule', async () => {
  const { c, writes, pending } = providers();
  const save = c.saveAutoUpdate();
  pending[0]?.resolve(writes[0]);
  await save;
  assert.equal(writes[0]?.cli_auto_update.enabled, false);
  assert.equal(c.autoUpdate.time_of_day, '11:22');
});

test('a custom provider edit made while creating survives and saves as an update', async () => {
  const { c, writes, pending } = providers();
  const first = c.save();
  c.cmd = 'second';
  pending[0].resolve(writes[0]);
  await first;
  assert.equal(c.formOpen, true);
  assert.equal(c.editing, 'demo');
  const second = c.save();
  pending[1].resolve(writes[1]);
  await second;
  assert.equal(c.formOpen, false);
  assert.equal(c.custom.demo.cmd, 'second');
});

test('a late reply for a different setting cannot roll the automatic update schedule back after a failed save', async () => {
  const { c, pending } = providers();
  const model = c.saveDraftModel();
  c.autoUpdate = { time_of_day: '13:14', enabled: true };
  const schedule = c.saveAutoUpdate();
  pending[1].resolve({ cli_auto_update: { ...c.autoUpdate } });
  await schedule;
  pending[0].resolve({ pr_draft_model: 'opus', cli_auto_update: { time_of_day: '11:22' } });
  await model;
  c.autoUpdate.time_of_day = '20:21';
  const retry = c.saveAutoUpdate();
  pending[2].reject(new Error('offline'));
  await retry;
  assert.equal(c.autoUpdate.time_of_day, '13:14');
});
