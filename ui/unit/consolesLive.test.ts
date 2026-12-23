// The infrastructure consoles follow what changes outside Otto (containers, CI,
// Kubernetes, AWS, Kafka): background reads are quiet, a failed one keeps what
// is shown, and one that says nothing new changes nothing.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import { componentFunctions } from './componentFunctions.ts';
import { resetSummary, sortOffsets } from '../src/modules/brokers/groupsUtil.ts';
import { WORKFLOWS_POLL } from '../src/modules/ci/github/ghaModel.ts';
import { joinTail, keepIfSame, keepRows, stableKeys } from '../src/lib/quietRead.ts';

const src = (path: string) => new URL('../src/' + path, import.meta.url);
const plain = (v: unknown) => JSON.parse(JSON.stringify(v ?? null));
const live = () => new AbortController().signal;

test('an identical answer keeps the rows, the list and the value already shown', () => {
  const rows = [{ id: 'a', n: 1 }, { id: 'b', n: 2 }];
  assert.equal(keepRows(rows, structuredClone(rows), (r) => r.id), rows);
  const next = keepRows(rows, [{ id: 'b', n: 2 }, { id: 'a', n: 9 }], (r) => r.id);
  assert.equal(next[0], rows[1], 'an unchanged row keeps its identity');
  assert.deepEqual(next[1], { id: 'a', n: 9 });
  assert.equal(keepIfSame(rows, structuredClone(rows)), rows);
});

test('a re-read log tail adds only its new lines; one that no longer meets them replaces them', () => {
  const shown = ['1', '2', '3', '4'];
  assert.deepEqual(joinTail(shown, ['3', '4', '5']), ['3', '4', '5'], 'fewer than three lines in common: not sure, replace');
  assert.deepEqual(joinTail(shown, ['2', '3', '4', '5']), ['1', '2', '3', '4', '5']);
  assert.equal(joinTail(shown, ['1', '2', '3', '4']), shown);
  assert.deepEqual(joinTail(shown, ['8', '9']), ['8', '9']);
  assert.deepEqual(joinTail(shown, ['2', '3', '4', '5'], 3), ['3', '4', '5']);
  // Lines that repeat: how many were added still counts.
  assert.deepEqual(joinTail(['a', 'x', 'x', 'x'], ['x', 'x', 'x', 'x', 'x']), ['a', 'x', 'x', 'x', 'x', 'x']);
});

test('repeated keys stay unique and follow the item', () => {
  assert.deepEqual(stableKeys(['a', 'b', 'a']), ['a', 'b', 'a#2']);
});

// ── Containers ──────────────────────────────────────────────────────────────

function containers(over: Record<string, unknown> = {}) {
  const api = {
    status: async () => ({ available: true, active_context: 'x' }),
    list: async () => ({ containers: [{ id: '1', name: 'db', state: 'exited' }, { id: '2', name: 'api', state: 'running' }] }),
    contexts: async () => ({ contexts: [] }),
    runtime: async () => null,
    ...over,
  };
  const mod = loadSource(src('modules/containers/containersLive.ts'), {
    '../../lib/api/containers': { containersApi: api },
    './containers-util': { pickInitialContainer: (c: { id: string }[]) => c[0]?.id ?? null },
  }, {}, { relative: true });
  let mark = 0;
  const ctrl: any = {
    activeTab: 'containers', status: { available: true, active_context: 'x' }, activeContextKey: 'x',
    busyIds: new Set(), busyStacks: new Set(), switchingContext: false, runtimeBusy: null,
    containersLoading: false, imagesLoading: false, volumesLoading: false, networksLoading: false,
    containers: [{ id: '1', name: 'db', state: 'running' }, { id: '2', name: 'api', state: 'running' }],
    selectedId: '1', detailLiveTick: 0, contexts: [], runtime: null, inventory: 0,
    get selectedContainer() { return this.containers.find((c: any) => c.id === this.selectedId) ?? null; },
    selectContainer(id: string) { this.selectedId = id; },
    setPhoneDetailOpen() {},
    applyStatus(s: any) { this.status = s; },
    loadActiveInventory() { this.inventory++; },
    readMark: () => mark,
  };
  return { api, ctrl, run: mod.containersLiveRun(ctrl), ms: () => mod.containersLiveMs(ctrl), bump: () => mark++ };
}

test('a container stopped in a terminal shows in the open list; unchanged rows are not replaced', async () => {
  const { ctrl, run } = containers();
  const api = ctrl.containers[1];
  assert.equal(await run(live()), true);
  assert.equal(ctrl.containers[0].state, 'exited');
  assert.equal(ctrl.containers[1], api);
  assert.equal(ctrl.selectedId, '1');
});

test('the open container recreated under its name stays open', async () => {
  const { ctrl, run } = containers({ list: async () => ({ containers: [{ id: '2', name: 'api', state: 'running' }, { id: '9', name: 'db', state: 'running' }] }) });
  await run(live());
  assert.equal(ctrl.selectedId, '9');
});

test('a failed list read keeps the rows and reports the failure to the poller', async () => {
  const { ctrl, run } = containers({ list: async () => { throw new Error('socket busy'); } });
  const rows = ctrl.containers;
  assert.equal(await run(live()), false);
  assert.equal(ctrl.containers, rows);
});

test('nothing is read during an action, and an answer that raced one is dropped', async () => {
  let reads = 0;
  const t = containers({ status: async () => { reads++; return { available: true, active_context: 'x' }; } });
  t.ctrl.busyIds.add('1');
  await t.run(live());
  assert.equal(reads, 0);
  t.ctrl.busyIds.clear();
  const p = t.run(live());
  t.bump(); // the person acted while it ran
  await p;
  assert.equal(t.ctrl.containers[0].state, 'running');
});

test('one slow status answer does not flip the page to offline; two in a row do; coming back loads the tab', async () => {
  let up = false;
  const { ctrl, run } = containers({ status: async () => ({ available: up, active_context: 'x' }) });
  await run(live());
  assert.equal(ctrl.status.available, true);
  await run(live());
  assert.equal(ctrl.status.available, false);
  up = true;
  await run(live());
  assert.equal(ctrl.status.available, true);
  assert.equal(ctrl.inventory, 1);
});

test('containers are read every 5 s, images, volumes and networks every 15 s', () => {
  const { ctrl, ms } = containers();
  assert.equal(ms(), 5_000);
  ctrl.activeTab = 'images';
  assert.equal(ms(), 15_000);
});

// ── Kafka ───────────────────────────────────────────────────────────────────

test('a background group list keeps the last lag while a new one is measured', () => {
  const { mergeCatalog } = loadSource(src('modules/brokers/groupsLive.ts'), { '../../lib/pagePoll.svelte': {} }, {}, { relative: true });
  const shown = [{ group_id: 'a', total_lag: 7, lag_pending: false }, { group_id: 'gone', total_lag: 1, lag_pending: false }];
  const next = mergeCatalog(shown, [{ group_id: 'a', total_lag: null, lag_pending: true }, { group_id: 'new', total_lag: null, lag_pending: true }]);
  assert.deepEqual(plain(next), [{ group_id: 'a', total_lag: 7, lag_pending: true }, { group_id: 'new', total_lag: null, lag_pending: true }]);
});

test('a background lag-alert read shows no loading and keeps the rows on failure', async () => {
  let fail = false;
  const s = componentFunctions(src('modules/brokers/LagAlertsPanel.svelte'), ['loadAlerts'], {
    cluster: { id: 'c' }, alerts: [{ id: 'a', breached: false }], loading: false, loadError: null, evaluatedAt: null, alertsSeq: 0, alertsAbort: null, destroyed: false, AbortController, isAbortError: () => false,
    keepRows, loadErrorText: String,
    api: { get: async () => { if (fail) throw new Error('down'); return [{ id: 'a', breached: true }]; } },
  });
  const p = s.loadAlerts(true);
  assert.equal(s.loading, false);
  await p;
  assert.equal(s.alerts[0].breached, true);
  fail = true;
  assert.equal(await s.loadAlerts(true), false);
  assert.equal(s.loadError, null);
  assert.equal(s.alerts.length, 1);
});

// ── Kubernetes ──────────────────────────────────────────────────────────────

function kube(api: Record<string, unknown>) {
  const follow = { started: 0, stopped: 0 };
  const k8s = loadSource(src('lib/stores/k8s.svelte.ts'), {
    './auth.svelte': { auth: { isRoot: true } },
    './resource-access.svelte': { resourceAccess: { subscribe() {}, get: () => ({ mode: 'legacy' }) } },
    '../api/k8s': { k8sApi: api }, '../api/client': {}, '../lazyModule': { announceModule() {} },
    '../k8s/kinds': {}, '../k8s/monitor/tickCoalescer': { TickCoalescer: class {} },
    '../live': { appLive: { onResync: () => () => {} } },
    '../k8s/clusterFollow': { followCluster: () => { follow.started++; return { stop: () => { follow.stopped++; } }; } },
  }, {}, { relative: true }).k8s;
  return { k8s, follow };
}

test('a background namespace read adds new ones and keeps the list when it fails', async () => {
  let names = ['a'];
  let fail = false;
  const { k8s } = kube({ namespaces: async () => { if (fail) throw new Error('timeout'); return { namespaces: names.map((name) => ({ name })) }; } });
  k8s.clusterId = 'c';
  await k8s.loadNamespaces();
  names = ['a', 'b'];
  assert.equal(await k8s.loadNamespaces(true), true);
  assert.deepEqual(plain(k8s.namespaces.map((n: any) => n.name)), ['a', 'b']);
  fail = true;
  assert.equal(await k8s.loadNamespaces(true), false);
  assert.equal(k8s.namespaces.length, 2);
  assert.equal(k8s.namespacesError, '');
});

test('a background probe that reached no API server does not hide the cluster’s features', async () => {
  let caps: Record<string, unknown> = { server_version: 'v1', metrics_server: true };
  const { k8s } = kube({ capabilities: async () => caps });
  await k8s.loadCapabilities('c', true, true);
  caps = { metrics_server: false };
  await k8s.loadCapabilities('c', true, true);
  assert.equal(k8s.capabilities.c.metrics_server, true);
  caps = { server_version: 'v1', metrics_server: true, argocd: true };
  await k8s.loadCapabilities('c', true, true);
  assert.equal(k8s.capabilities.c.argocd, true);
});

test('leaving the page stops the cluster’s reads and coming back starts them again', () => {
  const { k8s, follow } = kube({});
  k8s.autoRefresh = true;
  k8s.resume();
  assert.equal(follow.started, 0, 'no workspace open');
  k8s.startAutoRefresh();
  k8s.suspend();
  assert.equal(follow.stopped, 1);
  k8s.resume();
  assert.equal(follow.started, 2);
  k8s.stopAutoRefresh(); // the workspace closed
  k8s.resume();
  assert.equal(follow.started, 2);
  k8s.flushUi();
});

test('monitoring settings saved elsewhere: a clean form takes them, one with edits keeps them and says so', async () => {
  const cfgOf = (interval: number) => ({ enabled: true, interval_secs: interval, namespaces: ['shop'] });
  let server = cfgOf(60);
  const s = componentFunctions(src('modules/kubernetes/monitor/MonitorSettings.svelte'), ['hasEdits', 'showSaved', 'followSaved'], {
    cluster: { id: 'c' }, loadGeneration: 1, saving: false, toggling: false, testBusy: false, errors: {}, status: null,
    changedElsewhere: false, savedConfig: cfgOf(60), cfg: cfgOf(60), nsText: 'shop',
    splitNamespaces: (t: string) => t.split(/[,\s]+/).filter(Boolean), structuredClone,
    k8sApi: { monitor: async () => ({ config: structuredClone(server), status: null }) },
  });
  server = cfgOf(120);
  await s.followSaved();
  assert.equal(s.cfg.interval_secs, 120);
  assert.equal(s.changedElsewhere, false);
  s.cfg.interval_secs = 30; // typed, not saved
  server = { ...cfgOf(300), enabled: false };
  await s.followSaved();
  assert.equal(s.cfg.interval_secs, 30);
  assert.equal(s.cfg.enabled, false, 'the switch saves at once, it is no draft');
  assert.equal(s.changedElsewhere, true);
  s.showSaved(structuredClone(s.savedConfig));
  assert.equal(s.cfg.interval_secs, 300);
  assert.equal(s.changedElsewhere, false);
});

// ── AWS ─────────────────────────────────────────────────────────────────────

test('the account rows bring a newer probe (an expired sign-in) and never an older one', async () => {
  const probe = (at: string, login_required: boolean) => ({ checked_at: at, login_required, services: {} });
  let row = probe('2026-12-22T10:00:00Z', false);
  const aws = loadSource(src('lib/stores/aws.svelte.ts'), {
    '../connectionLabels': { connectionLabels: () => ({}) },
    './resource-access.svelte': { resourceAccess: { subscribe() {} } },
    '../api/aws': { awsApi: { listAccounts: async () => [{ id: 'a', region: 'eu-west-1', permissions: row }] } },
    '../api/client': {}, '../lazyModule': { announceModule() {} },
  }, {}, { relative: true }).aws;
  await aws.loadAccounts();
  assert.equal(aws.permissions.a.login_required, false);
  row = probe('2026-12-22T10:20:00Z', true);
  await aws.loadAccounts();
  assert.equal(aws.permissions.a.login_required, true);
  row = probe('2026-12-22T09:00:00Z', false);
  await aws.loadAccounts();
  assert.equal(aws.permissions.a.login_required, true);
});

test('a background history read is quiet; Athena is never asked to run anything', async () => {
  const calls: string[] = [];
  let fail = false;
  const s = componentFunctions(src('modules/aws/AthenaView.svelte'), ['loadHistory'], {
    historyGeneration: 0, history: [{ id: 'q1' }], historyLoading: false, historyError: '', historyRegion: '', historyWorkgroup: '',
    account: { id: 'a' }, rq: '', workgroup: 'primary', keepIfSame, awsLoadText: String,
    awsApi: { athenaHistory: async () => { calls.push('history'); if (fail) throw new Error('throttled'); return { executions: [{ id: 'q2' }, { id: 'q1' }] }; } },
  });
  const p = s.loadHistory(true);
  assert.equal(s.historyLoading, false);
  assert.equal(await p, true);
  assert.equal(s.history.length, 2);
  fail = true;
  assert.equal(await s.loadHistory(true), false);
  assert.equal(s.history.length, 2);
  assert.equal(s.historyError, '');
  assert.deepEqual(calls, ['history', 'history']);
});

// ── Jenkins ─────────────────────────────────────────────────────────────────

test('the console’s one timer reads the strip each tick, builds every 30 s, the tree and pins every minute', async () => {
  let now = 1_000_000;
  let run: (s: AbortSignal) => Promise<unknown>;
  const { startConsoleLive } = loadSource(src('modules/ci/jenkins/jenkinsFollowers.ts'), {
    '../../../lib/api/client': {}, '../../../lib/poll': {}, './jenkinsExtApi': {}, './jenkinsModel': {},
    '../../../lib/pagePoll.svelte': { pagePollWhileVisible: (fn: typeof run) => { run = fn; return { stop() {} }; } },
  }, { Date: class { static now() { return now; } } }, { relative: true });
  const n = { strip: 0, pins: 0, builds: 0, tree: 0 };
  startConsoleLive({ strip: async () => n.strip++, pins: () => n.pins++, builds: () => n.builds++, tree: () => n.tree++ }, () => true);
  for (let i = 0; i < 4; i++) {
    now += 15_000;
    await run!(live());
  }
  assert.deepEqual(n, { strip: 4, pins: 1, builds: 2, tree: 1 });
});

// ── A failed background read slows its poll down (one per console family) ────

test('Jenkins: a failed strip backs the console off; a failing part slows only itself', async () => {
  let now = 1_000_000;
  let run: (s: AbortSignal) => Promise<unknown>;
  const { startConsoleLive } = loadSource(src('modules/ci/jenkins/jenkinsFollowers.ts'), {
    '../../../lib/api/client': {}, '../../../lib/poll': {}, './jenkinsExtApi': {}, './jenkinsModel': {},
    '../../../lib/pagePoll.svelte': { pagePollWhileVisible: (fn: typeof run) => { run = fn; return { stop() {} }; } },
  }, { Date: class { static now() { return now; } } }, { relative: true });
  let strip = true;
  const n = { builds: 0, tree: 0 };
  startConsoleLive({ strip: async () => strip, pins: async () => true, builds: async () => { n.builds++; return false; }, tree: async () => { n.tree++; return true; } }, () => true);
  for (let i = 0; i < 8; i++) {
    now += 15_000;
    assert.equal(await run!(live()), true);
  }
  assert.deepEqual(n, { builds: 2, tree: 2 }, 'builds after 30 s, then 60 s later; the next is due after 120 s');
  strip = false;
  assert.equal(await run!(live()), false);
});

function jenkinsTree(jobsPage: (id: string, o: { folder?: string; offset?: number }) => Promise<unknown>) {
  const { JenkinsTreeStore } = loadSource(src('modules/ci/jenkins/jenkinsTreeStore.svelte.ts'), {
    'svelte/reactivity': { SvelteSet: Set }, './jenkinsExtApi': { jenkinsExtApi: { jobsPage } }, '../../../lib/loadError': { loadErrorText: String },
  }, {}, { relative: true });
  return new JenkinsTreeStore();
}
const folder = (full: string, children?: unknown[]) => ({ name: full.split('/').pop(), full_name: full, kind: 'folder', class: 'folder', ...(children ? { children } : {}) });
const job = (full: string) => ({ name: full.split('/').pop(), full_name: full, kind: 'pipeline', class: 'pipeline' });

test('Jenkins: jobs brought by "Load more" stay after a background refresh', async () => {
  const s = jenkinsTree(async (_id, o) => {
    if (!o.folder) return { jobs: [folder('a', [folder('a/b')])], has_more: false };
    return o.offset ? { jobs: [job('a/b/3')], has_more: false } : { jobs: [job('a/b/1'), job('a/b/2')], has_more: true, next_offset: 2 };
  });
  const names = () => s.tree[0].children[0].children.map((j: { name: string }) => j.name);
  await s.load('c', () => true);
  await s.expand('c', s.tree[0].children[0], () => true);
  await s.loadMoreFolder('c', s.tree[0].children[0], () => true);
  assert.deepEqual(plain(names()), ['1', '2', '3']);
  assert.equal(await s.refresh('c', () => true, null), true);
  assert.deepEqual(plain(names()), ['1', '2', '3']);
});

test('Jenkins: an open folder that fails shows no loading in the background; an unreachable controller is reported', async () => {
  let down = false;
  const s = jenkinsTree(async (_id, o) => {
    if (o.folder || down) throw new Error('denied');
    return { jobs: [folder('a')], has_more: false };
  });
  await s.load('c', () => true);
  await s.expand('c', s.tree[0], () => true);
  const shown = s.folderErrors.a;
  assert.ok(shown);
  let marks = 0;
  const add = s.folderLoading.add.bind(s.folderLoading);
  s.folderLoading.add = (v: string) => { marks++; return add(v); };
  await s.refresh('c', () => true, null);
  assert.equal(marks, 0);
  assert.equal(s.folderErrors.a, shown);
  down = true;
  assert.equal(await s.refresh('c', () => true, null), false);
  assert.equal(s.tree.length, 1);
});

test('Jenkins: a background builds read clears the error above the list and reports a failure', async () => {
  let fail = false;
  const s = componentFunctions(src('modules/ci/jenkins/JenkinsConsole.svelte'), ['loadJobBuilds'], {
    ctrl: { id: 'c' }, selected: 'j', jobSeq: 0, jobView: { builds: [{ number: 1 }] }, jobError: 'timeout', paramsOpen: false, mounted: true, mem: {},
    buildStore: { number: 1, retryFailed: async () => true }, buildTab: 'log', historyStore: { open() {} }, freshJob: () => () => {}, keepJob() {}, isCtrl: () => () => true, isBuild: () => () => true, onBuildFinished() {},
    jenkinsExtApi: { job: async () => { if (fail) throw new Error('down'); return { builds: [{ number: 2 }] }; } },
  });
  assert.equal(await s.loadJobBuilds(true), true);
  assert.equal(s.jobError, '');
  fail = true;
  assert.equal(await s.loadJobBuilds(true), false);
  assert.equal(s.jobView.builds[0].number, 2);
});

test('Jenkins: a job opened with a known build recovers by itself after both first reads failed', async () => {
  let down = true;
  let builds = 0;
  class ApiError extends Error { status = 500; }
  const jenkinsExtApi = {
    job: async () => { if (down) throw new Error('timeout'); return { builds: [{ number: 7 }] }; },
    buildHeader: async () => { builds++; if (down) throw new ApiError('timeout'); return { detail: { number: 7, building: false }, stages: { stages: [] } }; },
  };
  const { JenkinsBuildStore } = loadSource(src('modules/ci/jenkins/jenkinsBuildStore.svelte.ts'), {
    '../../../lib/api/client': { ApiError }, '../../../lib/loadError': { loadErrorText: String }, './jenkinsExtApi': { jenkinsExtApi },
    './jenkinsModel': { landingStage: () => null }, './jenkinsViewState': { setJenkinsViewState() {} },
  }, {}, { relative: true });
  const buildStore = new JenkinsBuildStore();
  const s = componentFunctions(src('modules/ci/jenkins/JenkinsConsole.svelte'), ['loadJobBuilds', 'loadJob'], {
    ctrl: { id: 'c' }, selected: 'j', jobSeq: 0, jobView: null, jobError: '', paramsOpen: false, mounted: true, mem: { jobs: new Map() }, FRESH_MS: 1000, loadErrorText: String,
    buildStore, buildTab: 'log', historyStore: { open() {} }, freshJob: () => () => {}, keepJob() {}, isCtrl: () => () => true, isBuild: () => () => true, onBuildFinished() {},
    openBuild: () => assert.fail('no loading state in the background'), jenkinsExtApi,
  });
  // As `selectJob` opens it: the job and its build at the same time.
  buildStore.prepareOpen('c', 'j', 7, false);
  await Promise.all([s.loadJob(7, false, true), buildStore.loadBuild('c', 'j', 7, 'log', true, () => true, () => {})]);
  assert.ok(s.jobError && buildStore.viewError);
  assert.equal(await s.loadJobBuilds(true), false, 'still down');
  assert.ok(s.jobError && buildStore.viewError, 'the errors stay on screen meanwhile');
  down = false;
  assert.equal(await s.loadJobBuilds(true), true);
  assert.ok(s.jobView);
  assert.equal(s.jobError, '');
  assert.equal(buildStore.view?.detail.number, 7);
  assert.equal(buildStore.viewError, '');

  // Only the build refused: tried again and reported; a build that is gone is not asked again.
  buildStore.view = null;
  buildStore.viewError = 'timeout';
  jenkinsExtApi.buildHeader = async () => { builds++; throw new ApiError('denied'); };
  assert.equal(await s.loadJobBuilds(true), false);
  buildStore.missing = true;
  builds = 0;
  assert.equal(await s.loadJobBuilds(true), true);
  assert.equal(builds, 0);
});

test('Jenkins: a background read waits for Jenkins, never for the saved copy, so its failure is reported', async () => {
  type Opts = { folder?: string; onFresh?: (p: Promise<unknown>) => void };
  let refused = '';
  let loud = 0;
  const reads: string[] = [];
  const s = jenkinsTree(async (_id, o: Opts) => {
    reads.push(o.folder ?? '/');
    if (o.onFresh) loud++; // answered from the saved copy, whatever Jenkins says
    else if (refused === (o.folder ?? '/')) throw new Error('refused');
    return o.folder ? { jobs: [job(`${o.folder}/1`)], has_more: false } : { jobs: [folder('a', [folder('a/b')])], has_more: false };
  });
  await s.load('c', () => true);
  await s.expand('c', s.tree[0].children[0], () => true);
  assert.equal(loud, 2, 'the page paints from the saved copy');
  refused = '/';
  assert.equal(await s.refresh('c', () => true, null), false);
  // One refused folder does not slow the tree, only itself: asked after 1, 2 and 4 refreshes.
  refused = 'a/b';
  reads.length = 0;
  for (let i = 0; i < 7; i++) assert.equal(await s.refresh('c', () => true, null), true);
  assert.equal(reads.filter((r) => r === '/').length, 7);
  assert.equal(reads.filter((r) => r === 'a/b').length, 3);
  assert.equal(s.tree[0].children[0].children.length, 1, 'its last jobs stay');
  assert.equal(loud, 2);

  let onFresh: unknown = 'not read';
  const c = componentFunctions(src('modules/ci/jenkins/JenkinsConsole.svelte'), ['loadJobBuilds'], {
    ctrl: { id: 'c' }, selected: 'j', jobSeq: 0, jobView: { builds: [{ number: 1 }] }, jobError: '', paramsOpen: false, mounted: true, mem: {},
    buildStore: { number: 1, retryFailed: async () => true }, buildTab: 'log', historyStore: { open() {} }, freshJob: () => () => {}, keepJob() {}, isCtrl: () => () => true, isBuild: () => () => true, onBuildFinished() {},
    jenkinsExtApi: { job: async (_id: string, _job: string, f: unknown) => { onFresh = f; return { builds: [{ number: 1 }] }; } },
  });
  await c.loadJobBuilds(true);
  assert.equal(onFresh, undefined);
  await c.loadJobBuilds();
  assert.equal(typeof onFresh, 'function');
});

test('Jenkins: a background refresh reads each open folder once, however many finish before the others', async () => {
  const n = 6;
  const reads: string[] = [];
  const gates: Array<() => void> = [];
  const s = jenkinsTree((_id, o) => {
    if (!o.folder) return Promise.resolve({ jobs: Array.from({ length: n }, (_, i) => folder('f' + i)), has_more: false });
    reads.push(o.folder);
    return new Promise((r) => gates.push(() => r({ jobs: [], has_more: false })));
  });
  await s.load('c', () => true);
  for (let i = 0; i < n; i++) s.open.add('f' + i);
  await s.refresh('c', () => true, null);
  while (gates.length) {
    gates.shift()!();
    await new Promise((r) => setImmediate(r));
  }
  assert.deepEqual(reads.sort(), ['f0', 'f1', 'f2', 'f3', 'f4', 'f5']);
  assert.equal(s.folderLoading.size, 0);
});

test('GitHub: failed background reads of workflows and run details are reported', async () => {
  const wf = componentFunctions(src('modules/ci/github/GhaConsole.svelte'), ['loadWorkflows'], {
    connId: 'g', memFor: () => wf.m, m: { workflows: new Map([['r', []]]) }, workflows: null, keepIfSame, loadErrorText: String,
    ghaApi: { workflows: async () => { throw new Error('rate limited'); } },
  });
  assert.equal(await wf.loadWorkflows('g', 'r', true), false);
  assert.deepEqual(plain(wf.m.workflows.get('r')), []);
  const rd = componentFunctions(src('modules/ci/github/GhaReads.svelte'), ['load'], {
    rev: 0, tab: 'summary', connection: 'g', run: { repo: 'r', id: 1 }, attempt: 1, data: { annotations: [] }, error: '', loading: false, keepIfSame, loadErrorText: String,
    ghaApi: { annotations: async () => { throw new Error('rate limited'); } },
  });
  assert.equal(await rd.load(true), false);
  assert.equal(rd.error, '');
});

test('Kafka: failed background reads are reported; an open group says so at once with "5s auto", else the second time', async () => {
  const { showDetailError, followGroups } = loadSource(src('modules/brokers/groupsLive.ts'), {
    '../../lib/pagePoll.svelte': { pagePollWhileVisible: (run: () => unknown) => { runs.push(run); return { stop() {} }; } },
  }, {}, { relative: true });
  const runs: (() => unknown)[] = [];
  let ready = false;
  followGroups({ active: () => true, fast: true, list: { ready: () => true, read: async () => false }, detail: { ready: () => ready, read: async () => false } });
  assert.equal(await runs[0](), false);
  assert.equal(await runs[1](), true, 'nothing to read is no failure');
  ready = true;
  assert.equal(await runs[1](), false);
  assert.deepEqual([showDetailError(1, true), showDetailError(1, false), showDetailError(2, false)], [true, false, true]);

  let fail = true;
  const s = componentFunctions(src('modules/brokers/GroupsTab.svelte'), ['refreshDetail', 'loadGroups', 'clearLagTimer', 'scheduleLagPoll'], {
    cluster: { id: 'c' }, selected: 'g', detail: { group_id: 'g', total_lag: 5 }, detailError: null, detailLoading: false, detailFetchSeq: 0, detailSession: 0, detailFails: 0, autoRefresh: true,
    groups: [], listRequest: 0, catalogGen: 0, lagSeq: 0, lagTimer: null, loading: false, accessDenied: false, loadError: null, ApiError: class {}, nextLagPoll: () => null,
    keepIfSame, showDetailError, mergeCatalog: (_: unknown, n: unknown) => n, loadErrorText: String,
    api: { get: async () => { if (fail) throw new Error('unreachable'); return { group_id: 'g', total_lag: 6, groups: [] }; } },
  });
  assert.equal(await s.refreshDetail('g', true), false);
  assert.ok(s.detailError, 'a frozen lag must not look live');
  assert.equal(s.detail.total_lag, 5);
  assert.equal(await s.loadGroups(0, true), false);
  fail = false;
  assert.equal(await s.refreshDetail('g', true), true);
  assert.equal(s.detailError, null);
  assert.equal(await s.loadGroups(0, true), true);
});

test('Kubernetes: a failed table, namespace or feature read is reported to its own poll', async () => {
  const runs: (() => Promise<unknown>)[] = [];
  const { followCluster } = loadSource(src('lib/k8s/clusterFollow.ts'), {
    '../poll': { pollWhileVisible: (run: () => Promise<unknown>) => { runs.push(run); return { stop() {} }; } }, './resourcePoll': { resourcesPollMs: () => 10_000 },
  }, {}, { relative: true });
  const k = { clusterId: 'c', k9sSessionId: null, rows: [], rowsLoading: false, rowsLoadedAt: null, lastLoadMs: 0, namespacesReadAt: 0, rowsError: '', loadResources: async () => {}, loadNamespaces: async () => false, loadCapabilities: async (): Promise<unknown> => null };
  followCluster(k);
  assert.equal(await runs[0](), true);
  k.rowsError = 'refused';
  for (const run of runs) assert.equal(await run(), false);
  k.loadCapabilities = async () => ({});
  assert.equal(await runs[2](), true);

  const { k8s } = kube({ capabilities: async () => ({ metrics_server: false }) });
  k8s.capabilities = { c: { server_version: 'v1' } };
  assert.equal(await k8s.loadCapabilities('c', true, true), null, 'no API server reached');
});

test('AWS: a failed sign-in check is remembered for the poll until one succeeds', async () => {
  let fail = true;
  const aws = loadSource(src('lib/stores/aws.svelte.ts'), {
    '../connectionLabels': { connectionLabels: () => ({}) }, './resource-access.svelte': { resourceAccess: { subscribe() {} } },
    '../api/aws': { awsApi: { permissions: async () => { if (fail) throw new Error('down'); return { checked_at: '', services: {} }; } } },
    '../api/client': {}, '../lazyModule': { announceModule() {} },
  }, {}, { relative: true }).aws;
  await aws.loadPermissions('a');
  assert.equal(aws.permFailed.has('a'), true);
  fail = false;
  await aws.loadPermissions('a');
  assert.equal(aws.permFailed.has('a'), false);
});

test('Containers: a slow engine still updates the open container; reads never overlap', async () => {
  let reads = 0;
  let answer: (v: unknown) => void = () => {};
  const s = componentFunctions(src('modules/containers/ContainerDetail.svelte'), ['refreshDetailQuietly'], {
    tab: 'overview', loading: false, loadSeq: 0, container: { id: '1' }, liveTick: 1, refreshTick: 0, detail: { id: '1', state: 'running' }, error: null, inspecting: false, keepIfSame,
    loadedForId: '1', detailTick: 0, detailLive: 0, inLane: (_: string, f: () => unknown) => f(),
    containersApi: { inspect: () => { reads++; return new Promise((r) => { answer = r; }); } },
  });
  const p = s.refreshDetailQuietly();
  s.liveTick = 2; // the list was read again meanwhile
  await s.refreshDetailQuietly();
  assert.equal(reads, 1);
  answer({ id: '1', state: 'exited' });
  await p;
  assert.equal(s.detail.state, 'exited');
});

test('Kafka: the reset confirm names the target and the previewed change; offsets sort by lag without touching the answer', () => {
  assert.equal(resetSummary('to latest', null), 'Reset to latest · Not previewed — use Preview to see the per-partition change first.');
  assert.match(resetSummary('to latest', { partitions: [{}, {}], total_lag_before: 5, total_lag_after: 0 } as any), /^Reset to latest · 2 partitions · lag 5 → 0$/);
  const rows = [{ lag: 1 }, { lag: 9 }] as any[];
  assert.deepEqual(sortOffsets(rows, true).map((r) => r.lag), [9, 1]);
  assert.deepEqual(rows.map((r) => r.lag), [1, 9]);
});

test('a poll slower than a minute notices a service that is back within about 10 minutes', () => {
  type Opts = { ms: number; maxBackoff?: number };
  const longest = (o: Opts) => o.ms * (o.maxBackoff ?? 8);
  const LIMIT = 10 * 60_000;

  const kubePolls: Opts[] = [];
  const { followCluster } = loadSource(src('lib/k8s/clusterFollow.ts'), {
    '../poll': { pollWhileVisible: (_run: unknown, o: Opts) => { kubePolls.push(o); return { stop() {} }; } },
    './resourcePoll': { resourcesPollMs: () => 3 * 50_000 }, // a huge list that takes 50 s to load
  }, {}, { relative: true });
  followCluster({ clusterId: 'c', rows: [], rowsLoadedAt: null, namespacesReadAt: 0 });
  const [table, namespaces, features] = kubePolls;
  assert.ok(longest(table) <= LIMIT, 'Kubernetes table');
  assert.ok(longest(namespaces) <= LIMIT, 'Kubernetes namespaces');
  assert.equal(longest(features), LIMIT, 'Kubernetes features');

  const athenaPolls: Opts[] = [];
  const { followAthena } = loadSource(src('modules/aws/athenaLive.svelte.ts'), {
    svelte: { untrack: (f: () => unknown) => f() },
    '../../lib/pageActive.svelte': { usePageActive: () => () => true },
    '../../lib/pagePoll.svelte': { pagePollWhileVisible: (_run: unknown, o: Opts) => { athenaPolls.push(o); return { stop() {} }; } },
  }, { $effect: (f: () => void) => { f(); } }, { relative: true });
  followAthena({ historyShown: () => true, history: async () => true, catalog: async () => true });
  assert.ok(longest(athenaPolls[0]) <= LIMIT, 'Athena history');
  assert.equal(longest(athenaPolls[1]), LIMIT, 'Athena catalog');

  assert.equal(longest(WORKFLOWS_POLL), LIMIT, 'GitHub workflow lists');
  const { SIGN_IN_POLL } = loadSource(src('modules/aws/util.ts'), { '../../lib/stores/now.svelte': { rel: String } }, {}, { relative: true });
  assert.equal(longest(SIGN_IN_POLL), SIGN_IN_POLL.ms, 'AWS sign-in check: never slower than its own 11.5 minutes');
});
