import assert from 'node:assert/strict';
import { test } from 'node:test';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';

const event = { type: 'scheduled_task_run_updated', workspace_id: 'A', task_id: 'T' };
function fixture() {
  const run = deferred<void>(), old = deferred<unknown[]>();
  let calls = 0;
  const { scheduledTasks: store } = loadSource(new URL('../src/lib/stores/scheduledTasks.svelte.ts', import.meta.url), {
    '../api/scheduledTasks': { scheduledTasksApi: {
      list: async () => [], run: () => run.promise,
      runs: () => ++calls === 1 ? old.promise : Promise.resolve([{ status: 'ok' }]),
    } },
    '../loadError': { loadErrorText: String }, '../lazyModule': { announceModule() {} },
  });
  return { store, old, run, calls: () => calls };
}
test('a finish event during the first history request cannot leave a task running', async () => {
  const { store, old } = fixture();
  await store.loadList('A');
  const release = store.watch();
  const loading = store.loadRuns('T');
  store.applyEvent(event);
  old.resolve([{ status: 'running' }]);
  await loading;
  assert.equal(store.runsByTask.T[0].status, 'ok');
  release();
});
test('changing workspaces invalidates outstanding history and run-now follow-ups', async () => {
  const { store, old, run, calls } = fixture();
  await store.loadList('A');
  const running = store.runNow('T');
  const loading = store.loadRuns('T');
  await store.loadList('B');
  old.reject(Error('stale'));
  await loading;
  assert.equal(store.runsError.T, undefined);
  run.resolve();
  await running;
  assert.equal(calls(), 1);
  assert.equal(store.runsByTask.T, undefined);
});
const { taskDefinition } = loadSource(new URL('../src/modules/scheduled-tasks/taskEdits.ts', import.meta.url), {});
const page = new URL('../src/modules/scheduled-tasks/ScheduledTasksPage.svelte', import.meta.url);
test('run now does not steal history opened while starting', async () => {
  const started = deferred<void>();
  const ctx = componentFunctions(page, ['runNow', 'taskCurrent'], {
    taskDefinition, scheduledTasksApi: { get: async () => ({ id: 'T', workspace_id: 'A' }) },
    runningIds: {}, expandedId: null, ws: { currentId: 'A' }, scheduledTasks: { runNow: () => started.promise },
    confirmRunAndDeliver: async () => true, toastError: assert.fail,
  });
  const running = ctx.runNow({ id: 'T', workspace_id: 'A' });
  await Promise.resolve();
  ctx.expandedId = 'other';
  started.resolve();
  await running;
  assert.equal(ctx.expandedId, 'other');
});

test('stopping a run cannot load the old task history into another workspace', async () => {
  const cancel = deferred<void>();
  const reads: string[] = [];
  const ctx = componentFunctions(page, ['stopRun'], {
    confirmer: { ask: async () => true }, ws: { currentId: 'A' }, toasts: { info() {} }, toastError: assert.fail,
    scheduledTasksApi: { cancelRun: () => cancel.promise }, scheduledTasks: { loadRuns: (id: string) => reads.push(id) },
  });
  const stopping = ctx.stopRun({ id: 'run' }, { workspace_id: 'A', id: 'T' });
  await new Promise(resolve => setImmediate(resolve));
  ctx.ws.currentId = 'B';
  cancel.resolve();
  await stopping;
  assert.deepEqual(reads, []);
});

const task = { id: 't', name: 'summary', workspace_id: 'A', enabled: true };
function actions() {
  const answer = deferred<boolean>();
  const requests: string[] = [];
  const ctx = componentFunctions(page, ['taskCurrent', 'toggle', 'remove', 'runNow', 'convertToWorkflow', 'openWorkflowRun'], {
    toggling: new Set(), taskDefinition, savedDestWhere: () => '',
    runningIds: {}, expandedId: null, ws: { currentId: 'A' }, converting: false, convertedWfId: null, runOpenSeq: 0,
    scheduledTasks: {
      setEnabled: async () => requests.push('enable'), remove: async () => requests.push('delete'), runNow: async () => requests.push('launch'),
      loadList: (ws: string) => requests.push(ws),
    },
    scheduledTasksApi: { get: async () => task, convertToWorkflow: async () => { requests.push('convert'); return { workflow_id: 'wf' }; } },
    confirmRunAndDeliver: () => { requests.push('ask'); return answer.promise; },
    confirmer: { choose: async () => { await answer.promise; return { value: 'pause' }; }, ask: () => answer.promise },
    api: { get: async () => { await answer.promise; return { run: { workflow_id: 'wf' } }; } },
    router: { goChecked: async (path: string) => { requests.push(path); return false; } },
    toastError: () => requests.push('error'), focusAppContent() {}, convertOutcome: () => ({ ok: true }), toasts: { success() {}, error() {} },
  });
  return { ctx, answer, requests };
}

test('a second Run now cannot prompt or launch twice during delivery confirmation', async () => {
  const { ctx, answer, requests } = actions();
  const first = ctx.runNow(task), second = ctx.runNow(task);
  answer.resolve(true);
  await Promise.all([first, second]);
  assert.deepEqual(requests, ['ask', 'launch']);
});

test('changing workspace while confirming task deletion or conversion abandons the action', async () => {
  for (const action of ['remove', 'convertToWorkflow']) {
    const { ctx, answer, requests } = actions();
    const pending = ctx[action](task);
    ctx.ws.currentId = 'B';
    answer.resolve(true);
    await pending;
    assert.deepEqual(requests, [], action);
  }
});

test('repeated convert while choosing whether to pause creates one workflow', async () => {
  const { ctx, answer, requests } = actions();
  const first = ctx.convertToWorkflow(task), second = ctx.convertToWorkflow(task);
  answer.resolve(true);
  await Promise.all([first, second]);
  assert.deepEqual(requests, ['convert', 'A']);
});

test('late conversion cannot expose a workflow link or reload the wrong workspace', async () => {
  const { ctx, answer, requests } = actions();
  const convert = deferred<{ workflow_id: string }>();
  ctx.scheduledTasksApi.convertToWorkflow = () => convert.promise;
  const pending = ctx.convertToWorkflow(task);
  answer.resolve(true);
  await new Promise(resolve => setImmediate(resolve));
  ctx.ws.currentId = 'B';
  convert.resolve({ workflow_id: 'private' });
  await pending;
  assert.equal(ctx.convertedWfId, null);
  assert.deepEqual(requests, []);
});

test('an unavailable historical workflow cannot open the task’s new target', async () => {
  const { ctx, requests } = actions();
  ctx.api.get = async () => { throw Error('old run unavailable'); };
  await ctx.openWorkflowRun('old-run', 'new-workflow');
  assert.deepEqual(requests, ['error']);
});

test('late workflow run lookup cannot navigate the next workspace', async () => {
  const { ctx, answer, requests } = actions();
  const pending = ctx.openWorkflowRun('run', 'wf');
  ctx.ws.currentId = 'B';
  answer.resolve(true);
  await pending;
  assert.deepEqual(requests, []);
});

test('a changed destination between display and confirmation blocks Run, Resume, and conversion', async () => {
  for (const action of ['runNow', 'toggle', 'convertToWorkflow']) {
    const { ctx, answer, requests } = actions();
    const displayed = { ...task, enabled: action !== 'toggle', destination: { type: 'none' } };
    ctx.scheduledTasksApi.get = async () => ({ ...displayed, destination: { type: 'slack', chat_id: 'other' } });
    const pending = ctx[action](displayed);
    answer.resolve(true);
    await pending;
    assert.ok(!requests.some(s => ['launch', 'enable', 'convert'].includes(s)), action);
    assert.ok(requests.includes('A'), action);
  }
});

test('a finish after an initial failed history read recovers the history automatically', async () => {
  const { store, old } = fixture();
  await store.loadList('A');
  const release = store.watch();
  const pending = store.loadRuns('T');
  old.reject(Error('offline'));
  await pending;
  store.applyEvent(event);
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(store.runsByTask.T?.[0].status, 'ok');
  assert.equal(store.runsError.T, undefined);
  release();
});

test('a late delete does not load a different workspace or leave a stale history error behind', async () => {
  const removal = deferred<void>(), lists: string[] = [];
  const { scheduledTasks: store } = loadSource(new URL('../src/lib/stores/scheduledTasks.svelte.ts', import.meta.url), {
    '../api/scheduledTasks': { scheduledTasksApi: {
      list: async (id: string) => { lists.push(id); return []; }, remove: () => removal.promise,
    } },
    '../loadError': { loadErrorText: String }, '../lazyModule': { announceModule() {} },
  });
  await store.loadList('A');
  const pending = store.remove('T');
  await store.loadList('B');
  removal.resolve();
  await pending;
  assert.deepEqual(lists, ['A', 'B']);
  store.runsError.T2 = 'offline';
  await store.remove('T2');
  assert.equal(store.runsError.T2, undefined);
});

function formAsk() {
  const opened: string[] = [];
  const ctx = componentFunctions(page, ['openForm', 'startCreate', 'answerFormAsk'], {
    formAsk: null, formWanted: false, ws: { currentId: 'A' }, active: true, isPageActive: () => ctx.active,
  });
  const form = { startCreate: () => opened.push('new'), startEdit: (t: { id: string }) => opened.push(t.id) };
  return { ctx, form, opened };
}

test('New task and Edit wait for the form to load, then open once', () => {
  const { ctx, form, opened } = formAsk();
  ctx.startCreate();
  assert.equal(ctx.formWanted, true);
  assert.deepEqual(opened, []);
  ctx.answerFormAsk(form);
  ctx.answerFormAsk(form);
  assert.deepEqual(opened, ['new']);
  ctx.openForm(task);
  ctx.answerFormAsk(form);
  assert.deepEqual(opened, ['new', 't']);
});

test('a form that loads after you left the workspace or the page does not open', () => {
  const { ctx, form, opened } = formAsk();
  ctx.openForm(task);
  ctx.ws.currentId = 'B';
  ctx.answerFormAsk(form);
  ctx.openForm(null);
  ctx.active = false;
  ctx.answerFormAsk(form);
  ctx.active = true;
  ctx.answerFormAsk(form);
  assert.deepEqual(opened, []);
});
