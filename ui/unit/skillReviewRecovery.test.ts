import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

const url = (file: string) => new URL(`../src/modules/skills-lab/${file}.svelte`, import.meta.url);
const running = { id: 'first', workspace_id: 'A', status: 'running', skill_name: 'alpha' };
const done = { ...running, status: 'done', summary: { findings: [{}], patch_plan: [] } };
const flush = () => new Promise<void>(resolve => setImmediate(resolve));

function panel(api: Record<string, unknown> = {}) {
  return componentFunctions(url('SkillReviewPanel'), [
    'openReview', 'cancelReview', 'deleteReview', 'applyFixes', 'newReview', 'loadList',
    'switchWorkspace', 'acceptUpdate', 'hasFixes', 'resetFixer',
  ], {
    wsId: 'A', loadedWs: 'A', selected: running, reviews: [running], disposed: false,
    listLoading: false, listError: null, listGeneration: 1, detailGeneration: 1, phoneOpen: false,
    selectionPending: null, refreshPending: null, detailLoadingId: null, detailError: null, detailErrorId: null,
    fixProvider: 'agent', fixInstructions: '', fixTermOpen: false, applying: false, cancelling: false, deleting: false,
    skillsLabState: { reviewFor: () => ({ reviews: [], loaded: false, selected: null, fSkill: '', fMode: 'agents', fInstructions: '' }) },
    fSkill: '', fMode: 'static', fInstructions: '', fProviders: new Set(['old']), skillOpts: [],
    defaultAgentProvider: () => 'default', loadSkills() {}, untrack: (f: () => unknown) => f(),
    skillReviewApi: { list: async () => [], ...api }, toasts: { info() {} },
    toastError: assert.fail, confirmer: { ask: async () => true }, loadErrorText: String,
  });
}

test('a bus refresh superseding the initial review list clears its loading state', async () => {
  const s = panel();
  await Promise.all([s.loadList(), s.loadList(true)]);
  assert.equal(s.listLoading, false);
});

for (const action of ['delete', 'stop', 'fix']) test(`a delayed review poll cannot undo ${action}`, async () => {
  const poll = deferred<any>();
  const s = panel({ get: () => poll.promise, remove: async () => {},
    cancel: async () => ({ ...running, status: 'cancelled' }),
    apply: async () => ({ ...done, fix_agent: { status: 'pending' } }),
  });
  if (action === 'fix') s.selected = done;
  const previous = s.selected;
  const reading = s.openReview(running.id, true);
  if (action === 'delete') await s.deleteReview(running);
  else if (action === 'stop') await s.cancelReview();
  else await s.applyFixes();
  poll.resolve(previous);
  await reading;
  if (action === 'delete') assert.equal(s.selected, null);
  else if (action === 'stop') assert.equal(s.selected.status, 'cancelled');
  else assert.equal(s.selected.fix_agent?.status, 'pending');
});

test('switching reviews cannot send the previous fixer instructions to another skill', async () => {
  const second = { ...done, id: 'second', skill_name: 'beta' };
  const sent: string[] = [];
  const s = panel({ get: async () => second, apply: async (_: string, body: any) => { sent.push(body.instructions); return second; } });
  s.selected = done;
  s.fixInstructions = 'only for alpha';
  s.fixTermOpen = true;
  await s.openReview('second');
  assert.equal(s.fixTermOpen, false);
  await s.applyFixes();
  assert.deepEqual(sent, ['']);
});

test('opening a review from a different workspace cannot expose mutation controls', async () => {
  const s = panel({ get: async () => ({ ...done, id: 'other', workspace_id: 'B' }) });
  s.toastError = () => {};
  await s.openReview('other');
  assert.equal(s.selected, null);
  assert.ok(s.detailError);
});

test('the fixer uses summary findings when a summary exists, even if empty', async () => {
  let calls = 0;
  const s = panel({ apply: async () => { calls++; return done; } });
  s.selected = { ...done, static_report: { findings: [{}] }, summary: { findings: [], patch_plan: [] } };
  await s.applyFixes();
  assert.equal(calls, 0);
  s.selected.summary = null;
  await s.applyFixes();
  assert.equal(calls, 1);
});

test('retry is unavailable during a review or fixer and after cancellation', async () => {
  let calls = 0;
  const s = componentFunctions(url('SkillReviewAgents'), ['canRetry', 'retryAgent'], {
    review: running, retrying: {}, toasts: { info() {} }, onretried() {},
    skillReviewApi: { retryAgent: async () => { calls++; return running; } }, toastError: assert.fail,
  });
  for (const review of [running, { ...running, status: 'cancelled' }, { ...done, fix_agent: { status: 'waiting' } }]) {
    s.review = review;
    await s.retryAgent(0);
  }
  assert.equal(calls, 0);
  s.review = done;
  await s.retryAgent(0);
  assert.equal(calls, 1);
});

test('a late retry result cannot steal the next selection', async () => {
  const retry = deferred<any>();
  const parent = panel({ get: async () => ({ ...done, id: 'second' }) });
  parent.selected = done;
  const s = componentFunctions(url('SkillReviewAgents'), ['canRetry','retryAgent'], {
    review: done, retrying: {}, toasts: { info() {} }, toastError: assert.fail,
    skillReviewApi: { retryAgent: () => retry.promise },
    onretried: parent.acceptUpdate,
  });
  const request = s.retryAgent(0);
  await parent.openReview('second');
  retry.resolve(running);
  await request;
  assert.equal(parent.selected.id, 'second');
});

test('review workspace switch clears previous instructions and rows when the new list fails', async () => {
  const s = panel({ list: async () => { throw new Error('offline'); } });
  Object.assign(s, { wsId: 'B', fSkill: 'library:alpha', fInstructions: 'private', fixInstructions: 'first' });
  s.switchWorkspace('B');
  await flush();
  assert.equal(s.selected, null);
  assert.equal(s.reviews.length, 0);
  assert.equal(s.fInstructions + s.fSkill + s.fixInstructions, '');
  assert.deepEqual([...s.fProviders], ['default']);
  assert.match(s.listError, /offline/);
});

test('cold list defaults cannot replace a review link or an explicit New form', async () => {
  for (const link of [false, true]) {
    const linked = deferred<any>();
    const s = panel({ list: async () => [running], get: async (id: string) => id === 'link' ? linked.promise : running });
    s.loadedWs = '';
    s.switchWorkspace('A');
    if (link) void s.openReview('link');
    else s.newReview();
    await flush();
    linked.resolve({ ...done, id: 'link' });
    await flush();
    assert.equal(s.selected?.id, link ? 'link' : undefined);
  }
});
