// The infrastructure consoles follow what changes outside Otto (containers, CI,
// Kubernetes, AWS, Kafka): background reads are quiet, a failed one keeps what
// is shown, and one that says nothing new changes nothing.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import { componentFunctions } from './componentFunctions.ts';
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
  await s.loadAlerts(true);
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
