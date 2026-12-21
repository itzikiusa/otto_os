import assert from 'node:assert/strict';
import { test } from 'node:test';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';
import { ghaStatus, isLive } from '../src/modules/ci/github/ghaModel.ts';
import { evaluateRerunGuard } from '../src/modules/ci/ciAnalysisModel.ts';

const file = (name: string) => new URL(`../src/modules/ci/${name}`, import.meta.url);
const github = file('github/GhaConsole.svelte');
const yes = () => true;
const reply = (number: number) => ({ rows: [{ number }], next_offset: number });

function jenkins(which: string, api: any) {
  const stores = loadSource(file(`jenkins/jenkins${which}Store.svelte.ts`), {
    './jenkinsExtApi': { jenkinsExtApi: api },
    '../../../lib/api/client': { ApiError: Error, isAbortError: () => false },
    '../../../lib/loadError': { loadErrorText: String },
    '../../../lib/api/jenkins': { jenkinsApi: api },
    './jenkinsViewState': { setJenkinsViewState() {} },
    './jenkinsModel': { landingStage: () => null },
  });
  return new stores[`Jenkins${which}Store`]();
}

test('the previous Jenkins job cannot supply facts for the same number of the new job', async () => {
  const stale = deferred<any>();
  // Both requests include stages. Only the previous job’s paginated History tab is slow.
  let waiting = false;
  const store = jenkins('History', { history: (_: string, job: string, opts: any) => {
    assert.equal(opts.stages, true);
    if (job === 'old' && opts.offset === 0) {
      waiting = true;
      return stale.promise;
    }
    return reply(55);
  } });
  await store.open('c', 'old', yes);
  const late = store.loadTab('c', 'old', '', 'all', yes);
  assert.equal(waiting, true);
  await store.open('c', 'new', yes);
  assert.equal(store.facts(55)?.number, 55);
  stale.resolve({ rows: [{ number: 2, version: 'old' }] });
  await late;
  assert.equal(store.facts(2), undefined);
  assert.equal(store.tabLoading, false);
});

test('More resumes the cached Jenkins query even if the last loaded tab was for another query', async () => {
  const store = jenkins('History', { history: (_: string, job: string, opts: any) => reply(opts.offset ? 10 : opts.q === 'foo' ? 20 : 50) });
  await store.open('c', 'old', yes);
  await store.loadTab('c', 'old', 'foo', 'all', yes);
  await store.loadTab('c', 'old', '', 'all', yes);
  await store.loadTab('c', 'old', 'foo', 'all', yes, true);
  assert.deepEqual(Array.from(store.tabs.get('old\nfoo\nall').r.rows, (r: any) => r.number), [20, 10]);
});

test('a previous Jenkins controller cannot release the new landing wait', async () => {
  const old = deferred<any>();
  const store = jenkins('Status', { statusSummary: () => old.promise });
  store.reset();
  const current = false;
  const late = store.load('c', false, () => current);
  store.reset();
  let ready = false;
  void store.firstRead.then(() => { ready = true; });
  old.resolve({});
  await late;
  assert.equal(ready, false);
});

test('a delayed Jenkins status poll cannot restore a waiting approval after refresh', async () => {
  const old = deferred<any>();
  let n = 0;
  const store = jenkins('Status', { statusSummary: () => ++n === 1 ? old.promise : { summary_only: true, waiting_input: [] } });
  store.reset();
  const late = store.load('c', false, yes);
  await store.load('c', false, yes);
  old.resolve({ summary_only: true, waiting_input: [1] });
  await late;
  assert.equal(store.status.waiting_input.length, 0);
});

const build = (building: boolean) => ({ detail: { number: 4, building, result: building ? null : 'SUCCESS' }, stages: { stages: [] } });
test('a slow Jenkins live poll cannot resurrect a build finished by an abort refresh', async () => {
  const old = deferred<any>();
  let n = 0;
  const store = jenkins('Build', { buildLive: () => ++n === 1 ? old.promise : build(false), buildHeader: () => build(false) });
  store.show('c', 'job', build(true), false);
  const late = store.loadLive('c', 'job', 4, 'log', yes, yes);
  await store.loadLive('c', 'job', 4, 'log', yes, yes);
  old.resolve(build(true));
  await late;
  assert.equal(store.view.detail.building, false);
});

test('Jenkins saved-copy followup cannot undo a newer completed build header', async () => {
  const old = deferred<any>();
  let n = 0;
  const store = jenkins('Build', { buildHeader: (...args: any[]) => {
    if (++n > 1) return build(false);
    args[4](old.promise);
    return build(true);
  } });
  await store.loadBuild('c', 'job', 4, 'log', true, yes, yes);
  await store.loadBuild('c', 'job', 4, 'log', false, yes, yes);
  old.resolve(build(true));
  await old.promise;
  assert.equal(store.view.detail.building, false);
});

test('a stopped Argo poll cannot replace newer list and app data after a round trip', async () => {
  const s = componentFunctions(file('argocd/ArgoConsole.svelte'), ['loadApps', 'loadApp'], {
    argocdApi: { apps: () => [], app: () => ({ resources: [] }), tree: () => [] },
    connId: 'a', selKey: 'k', appsLoading: true, apps: [{ name: 'current' }], detail: { name: 'current' },
    land() {}, memory: new Map(), appKey: () => 'k',
  });
  await s.loadApps('a', AbortSignal.abort());
  await s.loadApp({ connection: 'a' }, 'k', AbortSignal.abort());
  assert.equal(s.apps[0]?.name, 'current');
  assert.equal(s.detail.name, 'current');
  assert.equal(s.appsLoading, true);
});

test('GitHub refresh retries the failed repository workflow list and updates cached workflow names', async () => {
  const mem = { workflows: new Map([['a', { error: 'offline' }], ['b', [{ name: 'old' }]]] as any) };
  const s = componentFunctions(github, ['refresh', 'loadWorkflows'], {
    memFor: () => mem, workflows: mem.workflows, connId: 'c', sel: null, runNonce: 0, statusPoller: null,
    wanted: ['a', 'b'], ghaApi: { workflows: async () => [{ name: 'new' }] },
  });
  s.refresh();
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(s.workflows.get('a')[0]?.name, 'new');
  assert.equal(s.workflows.get('b')[0]?.name, 'new');
});

test('concurrent GitHub pins keep both completed writes in the list and memory', async () => {
  const first = deferred<any>();
  const both = [{ workflow_id: 1 }, { workflow_id: 2 }];
  const cache = {};
  const s = componentFunctions(github, ['togglePin'], {
    memFor: () => cache, pinsRev: new Map(), pins: [], connId: 'c', land() {}, toastError: assert.fail,
    ghaApi: { setPin: (_: string, __: string, id: number) => id === 1 ? first.promise : Promise.resolve(both) },
  });
  const a = s.togglePin('a', 1, true);
  const b = s.togglePin('a', 2, true);
  await Promise.resolve();
  first.resolve(both.slice(0, 1));
  await Promise.all([a, b]);
  assert.equal(s.pins.length, 2);
  assert.equal(s.memFor().pins.length, 2);
});

test('opening the waiting row of the already displayed latest run keeps the view for the unchanged poll key', () => {
  const sel = { repo: 'a', workflow: 1, run: null, attempt: null };
  const s = componentFunctions(github, ['pick'], {
    recent: [], openNodes: [], tabScroll: {}, reviewOpen: false, viewError: '', connId: 'c', sel, runId: 4, view: { run: { id: 4 } }, selectGha: () => ({}), setPhone() {},
  });
  s.pick({ ...sel, run: 4 });
  assert.equal(s.view?.run.id, 4);
  assert.equal(s.sel.run, 4);
});

test('GitHub failed-job re-run includes timeouts and startup failures', () => {
  for (const conclusion of ['timed_out', 'startup_failure', 'skipped']) {
    let failed: boolean | undefined;
    const job = { conclusion, status: 'completed', id: 2 };
    const s = componentFunctions(github, ['more'], {
      conn: { id: 'c' }, canEdit: true, view: { run: { id: 1, status: 'completed' }, jobs: [job] }, job, sel: null,
      isLive, ghaStatus, runUrl: String, viewport: {}, refresh() {}, onmanage() {}, acted() {},
      runRerun: async (_: any, __: any, f: boolean) => { failed = f; },
    });
    s.more().find((item: any) => item.label === 'Re-run…').action();
    assert.equal(failed, conclusion !== 'skipped');
  }
});

test('Jenkins abort, scan and rebuild expire when the same controller ID changes endpoint or environment', async () => {
  const target = { id: 'c', url: 'old', environment: 'test' };
  const s = componentFunctions(file('jenkins/JenkinsConsole.svelte'), ['abort', 'scan', 'rebuild'], {
    ctrl: target, selected: 'x', buildStore: { number: 9 }, mounted: true, isCtrl: () => yes, isBuild: () => yes,
  });
  const check = (opts: any) => {
    const current = opts.stillTarget ?? opts.stillController;
    assert.ok(current());
    s.ctrl = { ...target, url: 'new' };
    assert.equal(current(), false);
    s.ctrl = { ...target, environment: 'prod' };
    assert.equal(current(), false);
    s.ctrl = target;
  };
  s.runAbort = s.runRepoScan = s.runRebuild = check;
  await s.abort();
  await s.scan('x');
  await s.rebuild();
});

test('Jenkins follow does not open the old queue item after a newer item took over during refresh', async () => {
  const open: number[] = [];
  const slow = deferred<any>();
  const s = componentFunctions(file('jenkins/JenkinsConsole.svelte'), ['follow', 'stopQueueFollow', 'stopCorrelate'], {
    ctrl: { id: 'c' }, selected: 'x', mounted: true, queuePoller: null, queued: null, correlatePoller: null,
    startQueueFollow: (_: string, __: number, handlers: any) => ({ ...handlers, stop() {} }),
    loadJobBuilds: () => slow.promise, openBuild: (n: number) => open.push(n), statusStore: { load() {} }, popAnchor: null, isCtrl() {},
  });
  s.follow('x', 1, 'c');
  const old = s.queuePoller.onBuild(11);
  s.follow('x', 2, 'c');
  slow.resolve(null);
  await old;
  await s.queuePoller.onBuild(12);
  assert.deepEqual(open, [12]);
});

test('GitHub cancel and rerun never act on a replacement attempt or a mixed job and run', async () => {
  const posts: any[] = [];
  const actions = loadSource(file('github/ghaActions.ts'), {
    '../../../lib/confirm.svelte': { confirmer: { ask: yes, choose: () => ({ value: 'rerun_job' }) } },
    '../../../lib/api/gha': { ghaApi: { action: (_: string, body: any) => { posts.push(body); return {}; } } },
    '../../../lib/toast.svelte': { toasts: { success() {} } }, '../../../lib/toastError': { toastError: assert.fail },
    '../ciAnalysisModel': { evaluateRerunGuard },
  });
  const run = { id: 1, repo: 'a', status: 'completed', run_attempt: 1, head_sha: 'abc' };
  const s = componentFunctions(github, ['more'], {
    conn: { id: 'c' }, canEdit: true, view: { run, jobs: [] }, job: { id: 7 }, sel: null, isLive, ghaStatus,
    runUrl: String, viewport: {}, refresh() {}, onmanage() {}, acted() {}, ...actions,
  });
  const menu = s.more();
  s.job = { id: 8 };
  s.view = { run: { ...run, id: 2, status: 'in_progress' }, jobs: [] };
  menu.find((item: any) => item.label === 'Re-run…').action();
  const cancel = s.more().find((item: any) => item.label === 'Cancel run…');
  cancel.action();
  s.view = { ...s.view, run: { ...s.view.run, run_attempt: 2 } };
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(posts.length, 0);
  s.more().find((item: any) => item.label === 'Cancel run…').action();
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(posts.length, 1);
  assert.equal(posts[0].run_id, 2);
});

function jenkinsPins(api: any) {
  const pinMemory = { pins: [] };
  const { JenkinsPane } = loadSource(file('jenkins/jenkinsPane.svelte.ts'), {
    '../../../lib/api/jenkins': { jenkinsApi: api }, '../../../lib/toastError': { toastError() {} },
    './jenkinsViewState': { getJenkinsLanding() {} }, './jenkinsModel': { jobLabel: String },
    './jenkinsPageMemory': { pinMemory },
  }, { $derived: Object.assign((v: unknown) => v, { by() {} }) });
  return new JenkinsPane(() => ({ id: 'c', name: 'controller' }));
}

test('a failed Jenkins pin cannot roll back an unrelated successful one', async () => {
  const old = deferred<void>();
  const pane = jenkinsPins({ pin: (_: string, job: string) => job === 'a' ? old.promise : Promise.resolve() });
  const first = pane.togglePin('a', true);
  await pane.togglePin('b', true);
  old.reject(new Error('offline'));
  await first;
  assert.deepEqual(Array.from(pane.pins, (p: any) => p.job), ['b']);
});

test('a delayed Jenkins pin refresh cannot undo a successful unpin', async () => {
  const old = deferred<any[]>();
  const pane = jenkinsPins({ pins: () => old.promise, unpin: async () => {} });
  pane.pins = [{ controller_id: 'c', job: 'first' }];
  const pending = pane.loadPins();
  await pane.togglePin('first', false);
  old.resolve([{ controller_id: 'c', job: 'first' }]);
  await pending;
  assert.equal(pane.pins.length, 0);
});

test('Jenkins completion replaces outstanding artefacts with the final build inventory', async () => {
  const old = deferred<any>();
  let reads = 0;
  const store = jenkins('Build', {
    buildExtras: () => ++reads === 1 ? old.promise : { artifacts: ['release.zip'], changes: [] },
    buildLive: () => build(false),
    buildHeader: () => ({ ...build(false), detail: { ...build(false).detail, extras_loaded: false } }),
  });
  store.show('c', 'job', build(true), false);
  const wait = store.loadExtras('c', 'job', 4, yes);
  await store.loadLive('c', 'job', 4, 'artefacts', yes, yes);
  old.resolve({ artifacts: [], changes: [] });
  await wait;
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(store.view.detail.artifacts[0], 'release.zip');
  assert.equal(store.extrasLoading, false);
});

test('Jenkins tests and stage retry results cannot overwrite the newly opened copy of the same build', async () => {
  const stale = deferred<any>();
  const store = jenkins('Build', { buildTests: () => stale.promise, buildStages: () => stale.promise });
  store.show('c', 'job', build(true), false);
  const waits = [store.retryStages('c', 'job', 4, yes), store.loadTestsPage('c', 'job', 4, 0, false, yes)];
  store.prepareOpen('c', 'job', 5, false);
  store.show('c', 'job', { ...build(false), tests: { failed: 3 } }, false);
  stale.resolve({ tests: { failed: 1 }, stages: { stages: [{ id: 'old' }] } });
  await Promise.all(waits);
  assert.equal(store.view.tests.failed, 3);
  assert.equal(store.view.stages.stages.length, 0);
});

test('a slow Jenkins queue page cannot reappend a removed item after a newer full refresh', async () => {
  const late = deferred<any>();
  const detail = (ids: number[]) => ({ queue: ids.map(id => ({ id })), agents: { agents: [] }, queue_count: ids.length });
  const store = jenkins('Status', { statusDetails: (_: string, opts: any) => opts.queue_offset ? late.promise : detail([3]) });
  store.status = detail([1]);
  const wait = store.loadMore('c', 'queue', yes);
  await store.load('c', true, yes);
  late.resolve(detail([2]));
  await wait;
  assert.deepEqual(Array.from(store.status.queue, (r: any) => r.id), [3]);
  assert.equal(store.loadingMore, false);
});

test('opening a cached finished Jenkins build loads the selected tab if only its header was kept', async () => {
  const store = jenkins('Build', { buildExtras: () => ({ artifacts: ['ready'], changes: [] }) });
  const view = { ...build(false), detail: { ...build(false).detail, extras_loaded: false } };
  const s = componentFunctions(file('jenkins/JenkinsConsole.svelte'), ['openBuild'], {
    ctrl: { id: 'c' }, selected: 'job', mem: { builds: new Map([['job#4', { view }]]) }, buildStore: store,
    buildTab: 'artefacts', isBuild: () => yes, pane: { touch() {} },
  });
  await s.openBuild(4);
  assert.equal(store.view.detail.artifacts?.[0], 'ready');
});

test('a Jenkins menu opened on build 4 cannot abort, rebuild or replay build 5', () => {
  const calls: string[] = [];
  const s = componentFunctions(file('jenkins/JenkinsConsole.svelte'), ['more'], {
    ctrl: { id: 'c' }, selected: 'job', job: { kind: 'pipeline' }, mayBuild: true, canEdit: true,
    buildStore: { view: build(true), number: 4 }, mounted: true, viewport: {}, multibranch: null, replayOpen: false,
    pane: { pinnedHere: new Set() }, isContainer: () => false, hasEnvironments: yes,
    jobUrl: String, onmanage() {}, abort: () => calls.push('abort'), rebuild: () => calls.push('rebuild'),
  });
  const menu = s.more();
  s.buildStore = { view: { detail: { number: 5, building: true } }, number: 5 };
  for (const item of menu.filter((i: any) => i.label?.includes('#4'))) item.action();
  assert.deepEqual(calls, []);
  assert.equal(s.replayOpen, false);
});

test('GitHub history Clear cancels the pending text filter while preserving immediate status edits', () => {
  const timers = new Set<() => void>();
  const s = componentFunctions(file('github/GhaHistory.svelte'), ['typed', 'clearFilters'], {
    timer: undefined, search: '', setTimeout: (fn: () => void) => { timers.add(fn); return fn; }, clearTimeout: (fn: () => void) => timers.delete(fn),
    NO_HISTORY_FILTER: { q: '', status: '' }, set: (p: any) => Object.assign(s.filter, p), filter: { q: 'a', status: 'failure' },
    onfilter: (p: any) => { s.filter = p; },
  });
  s.typed('abc');
  s.clearFilters();
  s.set({ status: 'running' });
  for (const timer of timers) timer();
  assert.equal(s.filter.q, '');
  assert.equal(s.filter.status, 'running');
});
