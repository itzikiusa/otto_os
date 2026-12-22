import assert from 'node:assert/strict';
import { test } from 'node:test';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';
import { mergeNewestRuns } from '../src/modules/skills-eval/runsMerge.ts';

const component = (file: string) => new URL(`../src/modules/skills-eval/${file}.svelte`, import.meta.url);
const task = { id: 't', name: 'Original', prompt: 'Saved text', skill: '', workspace_id: 'A',
  test_cmd: '', lint_cmd: '', build_cmd: '', rubric: '', tags: [], enabled: true };
const common = () => ({
  ws: { currentId: 'A' }, loadErrorText: String, toastError: assert.fail, toasts: { success() {}, info() {} },
  loading: false, loadError: null, listGeneration: 0, selectedId: null, phoneOpen: false,
  confirmer: { ask: async () => true },
});
function golden(api = {}) {
  return componentFunctions(component('GoldenTasksView'),
    ['openEdit','fillForm','currentSnapshot','isFormDirty','confirmDiscardForm','closeForm','resetFields','submit','cancelForm','remove'], {
      ...common(), skillsEvalApi: api, showForm: false, tasks: [task], editingId: null, formGeneration: 0,
      fName: '', fPrompt: '', fSkill: '', fTest: '', fLint: '', fBuild: '', fRubric: '', fTags: '',
      fEnabled: true, saving: false, initialSnapshot: '', edited: { rebase() {} },
    });
}

test('Edit on the current golden task keeps unsaved text', async () => {
  const s = golden();
  await s.openEdit(task);
  s.fPrompt = 'Still writing';
  await s.openEdit(task);
  assert.equal(s.fPrompt, 'Still writing');
  assert.equal(s.isFormDirty(), true);
});

for (const create of [true, false]) test(`typing during golden task ${create ? 'creation' : 'update'} stays editable under the saved id`, async () => {
  const saved = deferred<typeof task>();
  const writes: string[] = [];
  const s = golden({
    createGolden: () => saved.promise,
    updateGolden: (id: string) => { writes.push(id); return saved.promise; },
  });
  if (create) {
    s.tasks = [];
    s.showForm = true;
    s.fName = task.name;
  } else await s.openEdit(task);
  s.fPrompt = 'First edit';
  const pending = s.submit();
  s.fPrompt = 'Second edit';
  saved.resolve({ ...task, prompt: 'First edit' });
  await pending;
  assert.equal(s.showForm, true);
  assert.equal(s.fPrompt, 'Second edit');
  assert.equal(s.isFormDirty(), true);
  assert.equal(s.editingId, task.id);
  assert.equal(s.tasks[0].prompt, 'First edit');
  await s.submit();
  assert.equal(writes.at(-1), task.id);
  assert.equal(s.showForm, false);
});

test('a discard answer cannot open an old golden task in another workspace', async () => {
  const s = golden();
  await s.openEdit(task);
  s.fPrompt = 'changing';
  const pending = s.openEdit({ ...task, id: 'other' });
  s.ws.currentId = 'B';
  s.showForm = false;
  s.editingId = null;
  await pending;
  assert.equal(s.showForm, false);
  assert.equal(s.editingId, null);
});

const running = { id: 'm', name: 'matrix', status: 'running' };
const stopped = { ...running, status: 'cancelled' };
function matrix(api = {}) {
  return componentFunctions(component('MatrixView'),
    ['selectMatrix','refreshSelected','cancel','syncListEntry','openForm','closeForm','create','loadList','switchWorkspace'], {
      ...common(), untrack: (fn: () => unknown) => fn(), workspaceGen: 0, detailGeneration: 0, selected: running, selectedId: running.id,
      matrices: [running], showForm: false, pollError: null, detailError: null, detailLoading: false,
      creating: false, canCreate: true, fName: 'New', fMode: 'score_only', fProviders: ['A'],
      activeProviders: ['A'], fSkills: [{ reference: 'l' }], fTestCmd: 'checks', fPrompts: [{ task: 'secret' }],
      activePrompts: [{ task: 'test' }], defaultAgentProvider: () => 'B', skillsEvalApi: api,
    });
}

test('an old matrix poll cannot restore a stopped matrix', async () => {
  const poll = deferred<typeof running>();
  const s = matrix({ getMatrix: () => poll.promise, cancelMatrix: async () => stopped });
  const pending = s.refreshSelected('m');
  await s.cancel();
  poll.resolve(running);
  await pending;
  assert.equal(s.selected.status, 'cancelled');
  assert.equal(s.matrices[0].status, 'cancelled');
});

test('reopening a matrix ignores a late error for the same id', async () => {
  const first = deferred<typeof running>();
  let reads = 0;
  const s = matrix({ getMatrix: async () => ++reads === 1 ? first.promise : stopped });
  const pending = s.selectMatrix('m');
  await s.selectMatrix('m');
  first.reject(new Error('old load failed'));
  await pending;
  assert.equal(s.selected.status, 'cancelled');
  assert.equal(s.detailError, null);
});

test('cancel New matrix restores the previously open matrix', async () => {
  const s = matrix({ getMatrix: async () => running });
  s.matrices.unshift({ ...running, id: 'newest' });
  s.openForm();
  s.closeForm();
  assert.equal(s.selectedId, 'm');
});

test('matrix creation respects a later selection and inserts a list result only once', async () => {
  const created = deferred<typeof running>();
  const next = { ...running, id: 'new' };
  const s = matrix({ createMatrix: () => created.promise, getMatrix: async () => running });
  s.openForm();
  const pending = s.create();
  s.matrices = [next, running];
  await s.selectMatrix('m');
  created.resolve(next);
  await pending;
  assert.equal(s.selectedId, 'm');
  assert.equal(s.matrices.length, 2);
});

function page(api = {}) {
  return componentFunctions(component('SkillsEvalPage'),
    ['openRunById','newRun','loadList','loadMore','onRunDeleted','onRunGone','start','toSummary','switchWorkspace'], {
      ...common(), loadedWs: 'A', untrack: (fn: () => unknown) => fn(), PAGE: 200, runs: [{ id: 'r' }], nextCursor: null, loadingMore: false,
      selectedId: 'r', compareMode: false, compareFull: {}, compareErrors: {}, compareLoading: {},
      compareSel: new Set(), formSkill: null, formDirty: false, formRequested: false, mode: 'detail',
      starting: false, disposed: false, confirmLeaveForm: async () => true, setTab() {},
      runsTabLoadedWs: 'A', deletedRuns: new Set(), mergeNewestRuns, skillsEvalApi: api, skillsLabState: { startEval: async () => ({ id: 'created', iterations: [] }) },
    });
}
test('a background evaluator reload cannot discard an explicit New evaluation draft', async () => {
  const s = page({ listSummaries: async () => ({ items: s.runs }) });
  const pending = s.loadList('A', true);
  s.newRun();
  s.formDirty = true;
  await pending;
  assert.equal(s.mode, 'form');
});
for (const action of ['delete', 'start']) test(`a pending list cannot roll back evaluation ${action}`, async () => {
  const response = deferred<any>();
  const s = page({ listSummaries: () => response.promise });
  const pending = s.loadList('A', true);
  if (action === 'delete') s.onRunDeleted('r');
  else await s.start({});
  response.resolve({ items: [{ id: 'r' }], next_cursor: null });
  await pending;
  assert.equal(s.runs[0]?.id, action === 'delete' ? undefined : 'created');
  assert.equal(s.loading, false);
});
test('opening a matrix run exits comparison and clears its prior picks', async () => {
  const s = page({ listSummaries: async () => ({ items: [{ id: 'from-matrix' }] }) });
  s.compareMode = true;
  s.compareSel.add('r');
  await s.openRunById('from-matrix');
  assert.equal(s.selectedId, 'from-matrix');
  assert.equal(s.compareMode, false);
  assert.equal(s.compareSel.size, 0);
});

test('switching workspaces clears matrix prompts, commands and execution options', async () => {
  const s = matrix({ listMatrices: async () => [] });
  s.ws.currentId = 'B';
  s.switchWorkspace('B');
  assert.equal(s.fPrompts[0].task, '');
  assert.equal(s.fTestCmd, '');
  assert.equal(s.fMode, 'generate');
  assert.equal(s.fProviders[0], 'B');
  assert.equal(s.fName, '');
  assert.equal(s.fSkills.length, 0);
});

test('an uncached workspace keeps the evaluator empty if its first read fails', async () => {
  const s = page({ listSummaries: async () => { throw new Error('offline'); } });
  s.ws.currentId = 'B';
  s.skillsLabState.evalFor = () => ({ loaded: false });
  s.formSkill = { name: 'old' };
  s.nextCursor = 'old';
  s.switchWorkspace('B', true);
  await new Promise<void>(resolve => setImmediate(resolve));
  assert.equal(s.runs.length, 0);
  assert.equal(s.nextCursor, null);
  assert.equal(s.formSkill, null);
  assert.match(s.loadError, /offline/);
});

test('an obsolete evaluation page cannot append to an already refreshed list', async () => {
  const page2 = deferred<any>();
  const s = page({ listSummaries: async (_ws: string, options: {cursor?: string}) =>
    options.cursor ? page2.promise : { items: [{ id: 'fresh' }], next_cursor: null } });
  s.nextCursor = 'old';
  const pending = s.loadMore();
  await s.loadList('A', true);
  page2.resolve({ items: [{id:'obsolete'}], next_cursor: 'stale' });
  await pending;
  assert.equal(s.runs.length, 1);
  assert.equal(s.nextCursor, null);
  assert.equal(s.loadingMore, false);
});

test('the evaluator does not submit invalid counts, duplicate dimensions or excessive validator combinations', () => {
  let calls = 0;
  const valid = { name: 'typecheck', criteria: 'passes', providers: ['agent'] };
  const s = componentFunctions(component('StartEvalForm'), ['submit', 'validationError'], {
    iterations: 1, validatorPasses: 1, validations: [valid], sourceSel: 'custom', customPath: 'sample',
    task: 'check', implCli: 'agent', improverProvider: 'agent', improverDefaultProvider: 'agent',
    improverModel: '', baseRef: '', testCmd: '', lintCmd: '', onstart() { calls++; },
  });
  for (const patch of [{ iterations: undefined }, { iterations: 11 }, { validatorPasses: 4 },
      { validations: [valid, { ...valid, name: ' typecheck ' }] },
      { validations: Array.from({length: 17}, (_, i) => ({...valid, name: String(i)})) }]) {
    Object.assign(s, { iterations: 1, validatorPasses: 1, validations: [valid] }, patch);
    s.submit();
  }
  assert.equal(calls, 0);
  s.iterations = 10;
  s.validatorPasses = 3;
  s.validations = s.validations.slice(0, 16);
  s.submit();
  assert.equal(calls, 1);
});
