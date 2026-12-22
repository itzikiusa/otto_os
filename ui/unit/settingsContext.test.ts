import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

function context() {
  const messages: string[] = [];
  const c = componentFunctions(new URL('../src/modules/settings/ContextSoul.svelte', import.meta.url),
    ['materialize', 'toggleAllSkills', 'load', 'retrySkills', 'retrySouls'], {
      newer: null, generation: 0, wsId: 'a', canMaterialize: true, materializing: null, cfg: null,
      skills: [{ name: 'old' }], souls: [{ name: 'old' }], allSkills: true, selectedSkills: new Set(),
      skillsLoading: false, soulsLoading: false, skillsError: '', soulsError: '',
      loading: false, saving: false, error: '', loadError: '', accept() {}, loadErrorText: String,
      toasts: { success: (s: string) => messages.push(s) }, toastError: (s: string) => messages.push(s),
      contextApi: {
        getWorkspaceContext: async () => ({}),
        listSkills: async () => { throw Error('offline'); },
        listSouls: async () => { throw Error('offline'); },
      },
    });
  return { c, messages };
}

test('failed library reads cannot turn all skills into an empty or stale selection on the next save', async () => {
  const { c } = context();
  await c.load('a');
  c.toggleAllSkills(false);
  assert.equal(c.allSkills, true);
  assert.equal(c.souls.length, 0);
  c.contextApi.listSkills = async () => [{ name: 'new' }];
  await c.retrySkills();
  c.toggleAllSkills(false);
  assert.deepEqual([...c.selectedSkills], ['new']);
});

test('switching workspaces during a library retry keeps the next workspace retryable', async () => {
  const { c } = context();
  const gate = deferred<object[]>();
  c.contextApi.listSkills = c.contextApi.listSouls = () => gate.promise;
  const pending = Promise.all([c.retrySkills(), c.retrySouls()]);
  c.contextApi.listSkills = c.contextApi.listSouls = async () => { throw Error('offline'); };
  await c.load(c.wsId = 'b');
  gate.resolve([{ name: 'old' }]);
  await pending;
  assert.deepEqual([c.skillsLoading, c.soulsLoading], [false, false]);
  assert.deepEqual([c.skillsError, c.soulsError], ['Error: offline', 'Error: offline']);
});

test('a previous workspace context write cannot notify or unlock another workspace’s pending write', async () => {
  const { c, messages } = context();
  const first = deferred<object>();
  const second = deferred<object>();
  c.contextApi.materialize = (id: string) => id === 'a' ? first.promise : second.promise;
  const one = c.materialize('codex');
  await c.load(c.wsId = 'b');
  const two = c.materialize('claude');
  first.resolve({ provider_results: [{ provider: 'codex', files_written: ['old'] }] });
  await one;
  assert.deepEqual(messages, []);
  assert.equal(c.materializing, 'claude');
  second.resolve({ provider_results: [{ provider: 'claude', files_written: ['new'] }] });
  await two;
  assert.deepEqual(messages, ['Materialized claude']);
  assert.equal(c.materializing, null);
});
