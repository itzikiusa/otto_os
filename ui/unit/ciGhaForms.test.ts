import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

const here = (name: string) => new URL(`../src/modules/ci/github/${name}.svelte`, import.meta.url);
const conn = { id: 'one', account_login: 'account' };

function dispatch() {
  const sent: any[] = [];
  const s = componentFunctions(here('GhaDispatchModal'), ['load', 'refChanged', 'run', 'defaultInput'], {
    rev: 0, form: null, previous: null, values: {}, busy: false, error: '', workflow: 5, repo: 'a/b', conn,
    ref: 'main', refTimer: undefined, setTimeout() {}, canRun: true, prodEnv: null,
    ghaApi: {}, loadErrorText: String, sentAs: String, confirmer: { ask: async () => true },
    sendGhaAction: async (_: unknown, body: unknown) => { sent.push(body); },
  });
  return { s, sent };
}

const form = { ref: 'main', name: 'Check', dispatchable: true, environments: [], inputs: [] };

test('editing a ref immediately retires the last form, including a reply during debounce and after a failed reload', async () => {
  const { s } = dispatch();
  s.ghaApi.dispatchForm = async () => form;
  await s.load();
  const delayed = deferred<any>();
  s.ghaApi.dispatchForm = () => delayed.promise;
  const loading = s.load();
  s.ref = 'release';
  s.refChanged();
  delayed.resolve(form);
  await loading;
  assert.equal(s.form, null);
  s.ghaApi.dispatchForm = async () => { throw new Error('offline'); };
  await s.load();
  assert.equal(s.form, null);
  assert.match(s.error, /offline/);
});

test('dispatch takes the new ref defaults, keeps compatible edits and drops stale choice and type', async () => {
  const { s, sent } = dispatch();
  const before = [
    { name: 'version', type: 'string', default: 'a' }, { name: 'note', type: 'string' },
    { name: 'target', type: 'choice', options: ['prod', 'dev'] }, { name: 'debug', type: 'string' },
  ];
  s.ghaApi.dispatchForm = async () => ({ ...form, inputs: before });
  await s.load();
  Object.assign(s.values, { note: 'edited', target: 'dev', debug: 'true' });
  s.ref = 'next';
  s.refChanged();
  const inputs = [{ ...before[0], default: 'b' }, before[1], { ...before[2], options: ['qa'] }, { name: 'debug', type: 'boolean' }];
  s.ghaApi.dispatchForm = async () => ({ ...form, ref: 'next', inputs });
  await s.load();
  await s.run();
  assert.deepEqual({ ...sent[0].inputs }, { version: 'b', note: 'edited', target: 'qa', debug: false });
});

test('optional empty numbers and choices are omitted, zero and false are explicit', async () => {
  const { s, sent } = dispatch();
  const inputs = [{ name: 'count', type: 'number' }, { name: 'mode', type: 'choice', options: ['fast'] },
    { name: 'retry', type: 'number' }, { name: 'debug', type: 'boolean' }];
  s.ghaApi.dispatchForm = async () => ({ ...form, inputs });
  await s.load();
  Object.assign(s.values, { mode: '', retry: 0 });
  await s.run();
  assert.deepEqual({ ...sent[0].inputs }, { retry: 0, debug: false });
});

test('polling cannot broaden an approval to all environments by emptying the selection during confirmation', async () => {
  const sent: any[] = [];
  const confirm = deferred<boolean>();
  const env = { environment: { id: 7, name: 'stage' } };
  const s = componentFunctions(here('GhaReviewDialog'), ['answer'], {
    can: true, typedOk: true, comment: '', busy: false, production: false, conn, names: 'stage', chosen: [env],
    run: { id: 27, repo: 'a/b', name: 'Deploy', run_attempt: 1 }, runLabel: String, sentAs: String,
    confirmer: { ask: () => confirm.promise }, sendGhaAction: async (_: unknown, body: unknown) => { sent.push(body); },
  });
  const pending = s.answer('approved');
  s.chosen = [];
  confirm.resolve(true);
  await pending;
  assert.equal(sent.length, 0);
  s.chosen = [env];
  await s.answer('approved');
  assert.deepEqual([...sent[0].environment_ids], [7]);
});

test('dispatch from a context menu opens the returned run in its own workflow', () => {
  const s = componentFunctions(here('GhaConsole'), ['acted'], {
    runNonce: 0, statusPoller: null, later: undefined, setTimeout() {},
    dispatchFor: { repo: 'a/b', workflow: 7 }, sel: { repo: 'c/d', workflow: 9 },
    pick: (next: any) => { s.sel = next; },
  });
  s.acted({ action: 'dispatch', repo: 'a/b', workflow_id: 7, run_id: 41 });
  assert.deepEqual({ ...s.sel }, { repo: 'a/b', workflow: 7, run: 41, attempt: null, job: null });
});
