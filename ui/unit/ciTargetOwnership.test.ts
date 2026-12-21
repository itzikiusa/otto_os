import assert from 'node:assert/strict';
import { test } from 'node:test';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

const path = (name: string) => new URL(`../src/modules/ci/${name}.svelte`, import.meta.url);

test('Argo list replacement retires all action sheets before landing on another application', () => {
  const s = componentFunctions(path('argocd/ArgoConsole'), ['pick'], {
    selKey: 'previous', connId: 'one', review: { key: 'previous' }, detail: {}, tree: {}, rollouts: [], detailError: '', syncOpen: true, sheetOpen: true,
    closed: [], logPod: null, tabScroll: {}, selectArgoApp: () => ({ closed: {}, logPod: null, tabScroll: {} }),
  });
  s.pick('other', false);
  assert.equal(s.review, undefined);
  assert.equal(s.syncOpen, false);
  assert.equal(s.sheetOpen, false);
});

test('the application returned after an Argo action cannot replace a namesake on another connection', () => {
  let polls = 0;
  const s = componentFunctions(path('argocd/ArgoConsole'), ['acted'], {
    connId: 'two', apps: [{ name: 'app', revision: 'B' }], appKey: (a: any) => a.name,
    forgetArgoLinks() {}, appPoller: { now() { polls++; } },
  });
  const result = { app: { name: 'app', revision: 'A' } };
  s.acted(result, 'one');
  assert.equal(s.apps[0].revision, 'B');
  assert.equal(polls, 0);
  s.acted(result, 'two');
  assert.equal(s.apps[0].revision, 'A');
  assert.equal(polls, 1);
});

for (const [component, api, method] of [
  ['argocd/ArgoConnectionsModal', 'argocdApi', 'testConnection'],
  ['jenkins/ControllersModal', 'jenkinsApi', 'testController'],
]) {
  test(`${api} an old connection test never supersedes the automatic retest after Save`, async () => {
    const request = deferred<any>();
    let count = 0;
    const s = componentFunctions(path(component), ['test'], {
      tests: {}, testRev: new Map(), loadErrorText: String,
      [api]: { [method]: () => ++count === 1 ? request.promise : Promise.resolve({ ok: true, message: 'saved' }) },
    });
    const old = s.test({ id: 'same' });
    await s.test({ id: 'same' });
    await s.test({ id: 'other' });
    request.reject(new Error('old'));
    await old;
    assert.equal(s.tests.same.message, 'saved');
    assert.equal(s.tests.other.message, 'saved');
  });
}

test('Jenkins switches jobs through a deep link without reopening the old parameter form', async () => {
  const s = componentFunctions(path('jenkins/JenkinsConsole'), ['selectJob'], {
    ctrl: { id: 'a' }, selected: 'first', queued: null, paramsOpen: true, paramsBusy: false, paramsError: 'failed',
    treeStore: { tree: [], loadAncestors() {} }, historyStore: { open() {} }, mem: { jobs: new Map() },
    buildStore: { resetAll() {} }, jobView: null, jobError: '', note: '', canBuildRetrying: false,
    stopCorrelate() {}, rememberSelection() {}, setJenkinsViewState() {}, parentOf() {}, isCtrl() {}, findJob() {}, loadJob() {},
  });
  await s.selectJob('next');
  assert.equal(s.selected, 'next');
  assert.ok(!s.paramsOpen);
  assert.equal(s.paramsError, '');
});

test('a late Jenkins queued build cannot close another job form or hijack its queue follow', async () => {
  const request = deferred<any>();
  const follows: string[] = [];
  const s = componentFunctions(path('jenkins/JenkinsConsole'), ['confirmBuild'], {
    mounted: true, ctrl: { id: 'a' }, selected: 'first', jobView: { parameters: [] }, paramsBusy: false, paramsError: '',
    paramsOpen: true, runStartBuild: () => request.promise, statusStore: { load() {} }, popAnchor: null, isCtrl() {},
    toasts: { success() {} }, follow: (job: string) => follows.push(job),
  });
  const old = s.confirmBuild({});
  Object.assign(s, { selected: 'next', paramsOpen: true, paramsBusy: true });
  request.resolve({ queue_id: 1 });
  await old;
  assert.equal(s.paramsOpen, true);
  assert.equal(s.paramsBusy, true);
  assert.deepEqual(follows, []);
});

test('a GitHub account change clears selectable repositories from the previous namespace during search and on failure', async () => {
  let timer!: () => Promise<void>;
  const s = componentFunctions(path('github/GhaConnectionsModal'), ['find'], {
    accountId: 'next', query: '', noNamespace: false, findRev: 1, finding: false, findTimer: undefined,
    found: [{ full_name: 'old/repo' }], findError: '', setTimeout(fn: typeof timer) { timer = fn; }, loadErrorText: String,
    ghaApi: { remoteRepos: async () => { throw new Error('offline'); } },
  });
  s.find();
  assert.equal(s.found.length, 0);
  await timer();
  assert.equal(s.found.length, 0);
  assert.match(s.findError, /offline/);
});

test('a late account lookup from the previous GitHub form cannot clear the new account', async () => {
  const first = deferred<any[]>();
  let count = 0;
  const s = componentFunctions(path('github/GhaConnectionsModal'), ['loadAccounts'], {
    accountRev: 0, accountId: 'first', accounts: null, editing: 'new', accountsError: '', loadErrorText: String, find() {},
    ghaApi: { accounts: () => ++count === 1 ? first.promise : Promise.resolve([{ id: 'next' }]) },
  });
  const old = s.loadAccounts();
  s.accountId = 'next';
  await s.loadAccounts();
  first.resolve([{ id: 'first' }]);
  await old;
  assert.equal(s.accountId, 'next');
  assert.equal(s.accounts[0].id, 'next');
});

test('retrying GitHub accounts also loads repositories after recovery', async () => {
  let searches = 0;
  const s = componentFunctions(path('github/GhaConnectionsModal'), ['loadAccounts'], {
    accountRev: 0, accountId: '', accounts: null, editing: 'new', accountsError: 'failed', loadErrorText: String,
    find() { searches++; }, ghaApi: { accounts: async () => [{ id: 'ok' }] },
  });
  await s.loadAccounts();
  assert.equal(s.accountId, 'ok');
  assert.equal(searches, 1);
});

test('Jenkins confirmation expires on a parameter schema change or same-id server replacement', async () => {
  const s = componentFunctions(path('jenkins/JenkinsConsole'), ['confirmBuild'], {
    mounted: true, ctrl: { id: 'a', url: 'one' }, selected: 'deploy', jobView: { parameters: [{ name: 'tag' }] },
    paramsBusy: null, paramsError: '', paramsOpen: true,
  });
  const allowed: boolean[] = [];
  s.runStartBuild = async (_c: unknown, _j: string, _p: unknown, _v: unknown, current: () => boolean) => {
    s.jobView = { parameters: [{ name: 'tag' }] };
    allowed.push(current());
    s.jobView = { parameters: [{ name: 'target' }] };
    allowed.push(current());
    s.jobView = { parameters: [{ name: 'tag' }] };
    s.ctrl = { id: 'a', url: 'two' };
    allowed.push(current());
  };
  await s.confirmBuild({ tag: 'test' });
  assert.deepEqual(allowed, [true, false, false]);
});

test('Jenkins rebuild confirmation expires if the same job switches builds', async () => {
  const s = componentFunctions(path('jenkins/JenkinsConsole'), ['rebuild'], {
    mounted: true, ctrl: { id: 'a' }, selected: 'job', buildStore: { number: 1 },
  });
  s.runRebuild = async ({ stillTarget }: any) => {
    assert.equal(stillTarget(), true);
    s.buildStore.number++;
    assert.equal(stillTarget(), false);
  };
  await s.rebuild();
});

test('slow Jenkins replay handoff cannot replace the newer queue follower', async () => {
  const wait = deferred<void>();
  const followed: string[] = [];
  const s = componentFunctions(path('jenkins/JenkinsConsole'), ['openRequest'], {
    mounted: true, ctrl: { id: 'a' }, selected: '', handedOff: false, phoneOpen: false, requestSeq: 0,
    followNew: (job: string) => followed.push(job),
  });
  s.selectJob = (job: string) => { s.selected = job; return job === 'old' ? wait.promise : Promise.resolve(); };
  const first = s.openRequest({ controller: 'a', job: 'old', queue_id: 4 });
  await s.openRequest({ controller: 'a', job: 'new', queue_id: 5 });
  wait.resolve();
  await first;
  assert.deepEqual(followed, ['new']);
});

function github() {
  const cache: Record<string, any> = { one: {}, two: {} };
  return componentFunctions(path('github/GhaConsole'), ['togglePin', 'loadRuns', 'loadRun', 'loadStatus', 'loadPins'], {
    connId: 'one', pins: [], memFor: (id: string) => cache[id], cache, pinsRev: new Map(),
    wfKey: () => 'wf', wf: 'wf', sel: null, runs: null, runsError: '', runsRev: 0, runKey: 'k',
    view: {}, viewError: '', status: {}, statusError: '', land() {}, isLive: () => false,
    ghaApi: {}, loadErrorText: String, toastError: assert.fail,
  });
}

test('pinning a GitHub workflow updates only the originating connection', async () => {
  const s = github();
  const request = deferred<any>();
  s.ghaApi.setPin = () => request.promise;
  const action = s.togglePin('a/b', 1, true);
  s.connId = 'two';
  request.resolve([{ repo: 'a/b' }]);
  await action;
  assert.equal(s.pins.length, 0);
  assert.equal(s.cache.two.pins, undefined);
  assert.equal(s.cache.one.pins[0].repo, 'a/b');
});

test('a late GitHub pin read cannot undo a successful pin action', async () => {
  const s = github();
  const request = deferred<any>();
  s.ghaApi.pins = () => request.promise;
  s.ghaApi.setPin = async () => [{ repo: 'a/b' }];
  const pending = s.loadPins('one');
  await s.togglePin('a/b', 1, true);
  request.resolve([]);
  await pending;
  assert.equal(s.pins[0]?.repo, 'a/b');
  assert.equal(s.cache.one.pins[0]?.repo, 'a/b');
});

test('GitHub manual refresh wins over a delayed run list for the same workflow', async () => {
  const s = github();
  const request = deferred<any>();
  s.ghaApi.runs = () => request.promise;
  const pending = s.loadRuns('one', {});
  s.ghaApi.runs = async () => ({ runs: [{ id: 2 }] });
  await s.loadRuns('one', {});
  request.resolve({ runs: [{ id: 1 }] });
  await pending;
  assert.equal(s.runs.runs[0].id, 2);
  assert.equal(s.cache.one.runs.page.runs[0].id, 2);
});

test('a stopped GitHub poll cannot stop the replacement following a re-run', async () => {
  const s = github();
  let stops = 0;
  s.runPoller = { stop() { stops++; } };
  s.ghaApi.run = async () => ({ run: { id: 1 } });
  s.ghaApi.status = async () => ({ old: true });
  const signal = AbortSignal.abort();
  await s.loadRun('one', 'a/b', 1, null, 'k', signal);
  await s.loadStatus('one', signal);
  assert.equal(stops, 0);
  assert.equal(s.status.old, undefined);
  assert.equal(s.view.run, undefined);
});

test('when the newest GitHub run changes, its approval sheet cannot transfer to another run', async () => {
  const s = github();
  Object.assign(s, { sel: { run: null }, view: { run: { id: 1 } }, reviewOpen: true });
  s.ghaApi.runs = async () => ({ runs: [{ id: 2 }] });
  await s.loadRuns('one', {});
  assert.equal(s.reviewOpen, false);
  assert.equal(s.view, null);
});

test('a workflow whose last GitHub run disappears shows the empty state', async () => {
  const s = github();
  Object.assign(s, { sel: { run: null }, view: { run: { id: 1 } }, reviewOpen: false });
  s.ghaApi.runs = async () => ({ runs: [] });
  await s.loadRuns('one', {});
  assert.equal(s.view, null);
  s.sel.run = 3;
  s.view = { run: { id: 3 } };
  await s.loadRuns('one', {});
  assert.equal(s.view.run.id, 3);
});

test('Jenkins replay of the same job follows the latest requested queue item', async () => {
  const wait = deferred<void>();
  const followed: number[] = [];
  let count = 0;
  const s = componentFunctions(path('jenkins/JenkinsConsole'), ['openRequest'], {
    mounted: true, ctrl: { id: 'a' }, selected: 'job', handedOff: false, phoneOpen: false, requestSeq: 0,
    selectJob: () => ++count === 1 ? wait.promise : Promise.resolve(),
    followNew: (_j: string, _c: unknown, r: any) => followed.push(r.queue_id),
  });
  const first = s.openRequest({ controller: 'a', job: 'job', queue_id: 4 });
  await s.openRequest({ controller: 'a', job: 'job', queue_id: 5 });
  wait.resolve();
  await first;
  assert.deepEqual(followed, [5]);
});
