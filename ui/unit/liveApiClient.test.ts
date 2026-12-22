// The API client follows changes made elsewhere and catches up after a dropped
// socket: environments, automations, runs, cookies and the storage gauge.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { setImmediate as settle } from 'node:timers/promises';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';
import { editableSteps, followSteps } from '../src/modules/api/automationInput.ts';

function client() {
  const reads: string[] = [], timers: (() => void)[] = [], resyncs: (() => void)[] = [], toasts: string[] = [];
  const answers: Record<string, () => unknown> = {};
  const get = async (path: string) => {
    const key = path.replace(/^.*\/api-client\//, '').replace(/\?.*$/, '');
    reads.push(key);
    if (!(key in answers)) return [];
    return answers[key]();
  };
  const { apiClient } = loadSource(new URL('../src/lib/stores/apiClient.svelte.ts', import.meta.url), {
    'lib/api/client': { api: { get, post: async () => ({}) }, ApiError: class extends Error {}, isAbortError: () => false },
    'lib/api/scriptRunner': { runScript: async () => ({}) },
    'lib/live': { appLive: { connected: () => true, onConnection: () => () => {}, onResync: (fn: () => void) => { resyncs.push(fn); return () => {}; } } },
    'lib/toast.svelte': { toasts: { error: (t: string) => toasts.push(t), success() {}, info() {} } },
    'lib/stores/workspace.svelte': { ws: { currentId: 'w', workspaces: [{ id: 'w' }] } },
  }, { setTimeout: (fn: () => void) => timers.push(fn), clearTimeout() {} }, { relative: true });
  apiClient.home.saved = 'w';
  return { v: apiClient, reads, answers, toasts, resync: () => { for (const fn of resyncs) fn(); }, tick: async () => { for (const fn of timers.splice(0)) fn(); await settle(); await settle(); } };
}
const run = (id: string) => ({ id, automation_id: 'au', status: 'passed' });
const ids = (rows: { id: string }[]) => Array.from(rows, (r) => r.id);

test('a reconnect reads environments and automations again, without a loading state', async () => {
  const h = client();
  h.answers.automations = () => [{ id: 'au', steps: [] }];
  await h.v.loadAutomations();
  h.v.listsSettledFor = 'w';
  h.answers.environments = () => [{ id: 'e2', name: 'staging' }];
  const slow = deferred<unknown>();
  h.answers.automations = () => slow.promise;
  h.reads.length = 0;
  h.resync();
  await settle();
  assert.ok(h.reads.includes('environments') && h.reads.includes('automations'), h.reads.join());
  assert.equal(h.v.automationsLoading, false);
  slow.resolve([{ id: 'au', steps: [] }, { id: 'new', steps: [] }]);
  await settle();
  assert.deepEqual(ids(h.v.automations), ['au', 'new']);
  assert.deepEqual(ids(h.v.environments), ['e2']);
});

test('a reconnect asks for nothing that was never loaded', async () => {
  const h = client();
  h.resync();
  await settle();
  assert.deepEqual(h.reads.filter((r) => r !== 'requests/summaries' && r !== 'collections'), []);
});

test('a run started elsewhere appears in the open run list; the older pages stay', async () => {
  const h = client();
  const first = Array.from({ length: 50 }, (_, i) => run(`r${50 - i}`));
  h.answers['automation-runs'] = () => first;
  await h.v.loadAutomationRuns('au');
  h.v.automationRuns = [...first, run('older')];
  h.answers['automation-runs'] = () => [run('new'), ...first.slice(0, 49)];
  h.reads.length = 0;
  h.v.noteRunProgress('new', 'running', 'other-automation');
  await h.tick();
  assert.deepEqual(h.reads, [], 'another automation is not on screen');
  for (let i = 0; i < 5; i++) h.v.noteRunProgress('new', 'running', 'au');
  assert.equal(h.v.runsLoading, false);
  await h.tick();
  assert.deepEqual(h.reads, ['automation-runs'], 'a burst of steps is one read');
  assert.deepEqual([h.v.automationRuns[0].id, h.v.automationRuns.at(-1).id, h.v.automationRuns.length], ['new', 'older', 52]);
  h.answers['automation-runs'] = () => { throw new Error('offline'); };
  h.v.noteRunProgress('new', 'passed', 'au');
  await h.tick();
  assert.equal(h.v.automationRuns.length, 52);
  assert.equal(h.v.runsError, null);
});

test('the end of a run is read even when it is told during a read of the list', async () => {
  const h = client();
  h.answers['automation-runs'] = () => [];
  await h.v.loadAutomationRuns('au');
  const slow = deferred<unknown>();
  h.answers['automation-runs'] = () => slow.promise;
  h.v.noteRunProgress('r', 'running', 'au');
  await h.tick();
  h.v.noteRunProgress('r', 'passed', 'au'); // the read on the wire may predate this
  h.answers['automation-runs'] = () => [run('r')];
  slow.resolve([{ ...run('r'), status: 'running' }]);
  await settle(); await settle();
  await h.tick();
  assert.equal(h.v.automationRuns[0].status, 'passed');
  h.reads.length = 0;
  await h.tick();
  assert.deepEqual(h.reads, [], 'and then it is quiet');
});

test('a step told while the run list loads for the first time is read after it', async () => {
  const h = client(), first = deferred<unknown>();
  h.answers['automation-runs'] = () => first.promise;
  const loading = h.v.loadAutomationRuns('au');
  h.v.noteRunProgress('r', 'passed', 'au');
  await h.tick();
  first.resolve([{ ...run('r'), status: 'running' }]);
  await loading;
  h.answers['automation-runs'] = () => [run('r')];
  await h.tick();
  assert.equal(h.v.automationRuns[0].status, 'passed');
});

test('cookies: a quiet read has no loading state and keeps the rows on failure', async () => {
  const h = client();
  h.answers.cookies = () => [{ name: 'a' }];
  await h.v.loadCookies();
  const slow = deferred<unknown>();
  h.answers.cookies = () => slow.promise;
  const pending = h.v.refreshCookies();
  assert.equal(h.v.cookiesLoading, false);
  slow.resolve([{ name: 'a' }, { name: 'b' }]);
  assert.equal(await pending, true);
  assert.equal(h.v.cookies.length, 2);
  h.answers.cookies = () => { throw new Error('offline'); };
  assert.equal(await h.v.refreshCookies(), false);
  assert.deepEqual([h.v.cookies.length, h.v.cookiesError], [2, null]);
});

test('the storage gauge moves in place and a failed read keeps the figures', async () => {
  const h = client();
  h.answers.storage = () => ({ total_bytes: 1 });
  await h.v.loadStorage();
  h.answers.storage = () => ({ total_bytes: 2 });
  assert.equal(await h.v.refreshStorage(), true);
  assert.equal(h.v.storage.total_bytes, 2);
  h.answers.storage = () => { throw new Error('offline'); };
  assert.equal(await h.v.refreshStorage(), false);
  assert.equal(h.v.storage.total_bytes, 2);
});

const step = (request_id: string) => ({ request_id, assertions: [], extract: [] }) as any;

test('an automation saved elsewhere: a copy without edits takes it, an edited one is kept and says so', () => {
  const view = (dirty: boolean) => componentFunctions(new URL('../src/modules/api/AutomationEditor.svelte', import.meta.url), ['followSaved', 'takeSaved'], {
    dirty, basis: JSON.stringify([step('a')]), steps: editableSteps([step('a')]), changedElsewhere: false, extractError: '',
    followSteps, automation: { id: 'x', steps: [step('a'), step('b')] },
  });
  const clean = view(false), key = clean.steps[0].key;
  clean.followSaved(clean.automation);
  assert.deepEqual(Array.from(clean.steps, (s: any) => s.request_id), ['a', 'b']);
  assert.equal(clean.steps[0].key, key, 'the row a person stands in is the same row');
  assert.equal(clean.changedElsewhere, false);
  const edited = view(true);
  edited.followSaved(edited.automation);
  assert.deepEqual([edited.steps.length, edited.changedElsewhere], [1, true]);
  edited.takeSaved();
  assert.deepEqual([edited.steps.length, edited.changedElsewhere, edited.dirty], [2, false, false]);
});
