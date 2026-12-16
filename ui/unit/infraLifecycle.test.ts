import assert from 'node:assert/strict';
import { test } from 'node:test';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';
import * as logUtils from '../src/modules/containers/containers-util.ts';

const src = (p: string) => new URL('../src/modules/' + p, import.meta.url);
const athena = src('aws/AthenaView.svelte');

function historyView() {
  const x = { id: 'history', state: 'SUCCEEDED', query: 'select 1' };
  const c = componentFunctions(athena, ['openExecution', 'poll', 'checkAgain'], {
    account: { id: 'a' }, historyRegion: 'west', rq: 'west', workgroup: 'dev', historyWorkgroup: 'dev',
    history: [x], historyGeneration: 1, executionGeneration: 1, qid: 'active', qRegion: 'west',
    qstate: 'RUNNING', submitting: false, running: true, tab: 'history', sql: 'select 2', ranSql: 'select 2',
    resultError: null, pageState: null, loadingMoreRows: false, scanned: 0, execMs: 0, pollN: 1,
    statusUnknown: 'offline', pollFails: 5, MAX_POLL_FAILS: 5, awsLoadText: String,
    confirmer: { ask: async () => true }, awsApi: {}, stopPoll() {}, schedulePoll() {}, toastError() {},
  });
  return { c, x };
}

test('Athena discards a history open when the region changes while cancel is in flight', async () => {
  const { c, x } = historyView();
  const pending = deferred<void>();
  c.awsApi.athenaCancel = () => pending.promise;
  const p = c.openExecution(x);
  await new Promise((done) => setImmediate(done));
  c.rq = c.historyRegion = 'east';
  c.history = [];
  pending.resolve();
  await p;
  assert.equal(c.qid, 'active');
  assert.equal(c.sql, 'select 2');
});

test('Athena history opens with its own retry budget and surfaces failed terminal result reads', async () => {
  const { c, x } = historyView();
  c.running = false;
  c.awsApi.athenaStatus = async () => { throw new Error('unreachable'); };
  await c.openExecution(x);
  await c.poll();
  assert.equal(c.pollFails, 1);
  for (let i = 1; i < 5; i++) await c.poll();
  assert.match(c.resultError, /unreachable/);
  c.checkAgain();
  assert.equal(c.resultError, null);
});

test('Athena catalog refresh while a table is loading does not strand its spinner', async () => {
  const pending = deferred<void>();
  const catalog = { workgroups: [{ state: 'ENABLED', name: 'primary' }], databases: ['db'], tables: {} };
  const c = componentFunctions(athena, ['loadCatalog', 'toggleDb'], {
    aws: { loadAthenaTables: () => pending.promise, loadAthenaCatalog: async () => catalog }, catalog,
    account: { id: 'a' }, workgroup: 'primary', database: 'db', rq: 'east', catalogGeneration: 1,
    catLoading: false, catError: '', openDbs: {}, tablesError: {}, tablesLoading: {}, awsLoadText: String,
  });
  const p = c.toggleDb('db');
  await c.loadCatalog();
  pending.resolve();
  await p;
  assert.ok(!c.tablesLoading.db);
});

test('Athena will not use a disabled saved workgroup or disabled primary as the default', async () => {
  const catalog = { workgroups: [{ state: 'DISABLED', name: 'primary' }, { state: 'ENABLED', name: 'dev' }], databases: ['db'] };
  const c = componentFunctions(athena, ['loadCatalog'], {
    aws: { loadAthenaCatalog: async () => catalog }, account: { id: 'a' }, workgroup: 'primary',
    database: 'gone', rq: 'west', catalogGeneration: 1, catLoading: false, catError: '', awsLoadText: String,
  });
  await c.loadCatalog();
  assert.equal(c.workgroup, 'dev');
  assert.equal(c.database, 'db');
});

test('a stale Athena response cannot overwrite the latest catalog or its expanded tables', async () => {
  let n = 0;
  const catalog = deferred<any>(), tables = deferred<any>();
  const aws = loadSource(src('../lib/stores/aws.svelte.ts'), {
    '../connectionLabels': { connectionLabels: () => ({}) },
    './resource-access.svelte': { resourceAccess: { subscribe() {} } },
    '../api/aws': { awsApi: {
      athenaDatabases: () => n++ ? { databases: ['new'] } : catalog.promise,
      athenaWorkgroups: () => ({ workgroups: [] }),
      athenaTables: () => n++ === 1 ? tables.promise : { tables: ['new'] },
    } }, '../api/client': {}, '../lazyModule': { announceModule() {} },
  }).aws;
  const prior = Promise.all([aws.loadAthenaCatalog('a'), aws.loadAthenaTables('a', 'new')]);
  await aws.loadAthenaCatalog('a');
  await aws.loadAthenaTables('a', 'new');
  catalog.resolve({ databases: ['old'] });
  tables.resolve({ tables: ['old'] });
  await prior;
  assert.equal(aws.athena['a:'].databases[0], 'new');
  assert.equal(aws.athena['a:'].tables.new[0], 'new');
});

test('a failed Insights stop and late status cannot undo a terminal response or restart polling', async () => {
  const pending = deferred<any>();
  let n = 0;
  const c = componentFunctions(src('aws/LogsView.svelte'), ['pollResults', 'stopInsights', 'stopPolling'], {
    disposed: false, qid: 'q', account: { id: 'a' }, iRegion: 'east', insightsSeq: 1, iResult: null, iRunning: true,
    iStopping: false, iPollFails: 0, iPoll: null, iPollN: 0, iError: '', awsLoadText: String,
    statusPollMs: () => 1000, document: {}, setTimeout: () => 1, toastError() {},
    awsApi: { logsInsightsStop: async () => { throw new Error('stop failed'); },
      logsInsightsResults: () => ++n === 1 ? pending.promise : { done: true, status: 'Complete' } },
  });
  const p = c.pollResults('q');
  await c.stopInsights();
  await new Promise((done) => setImmediate(done));
  pending.resolve({ done: false, status: 'Running' });
  await p;
  assert.equal(c.iResult.status, 'Complete');
  assert.equal(c.iPoll, null);
});

function logsView(logs: (...args: any[]) => unknown) {
  return componentFunctions(src('containers/ContainerLogsTab.svelte'), ['loadLogs', 'indexLines', 'makeGapLine'], {
    ...logUtils, AbortController, containersApi: { logs }, containerId: 'db', containerName: 'db', tail: 100,
    activeAbort: null, loadSeq: 0, nextLineId: 1, lastKnownSince: null, boundaryUnknown: false, anchor: undefined,
    pinnedToBottom: false, truncated: false, byteTrimmed: false, gapCount: 0, loading: false, lines: [],
    loadErrorText: String, error: null, staleError: null, announce() {}, timestamps: false,
  });
}
const line = { timestamp: '2026-01-01T00:00:01.123456789Z', stream: 'stdout', text: 'hello' };

test('Docker follow does not repeat long lines on each overlapping second', async () => {
  const c = logsView(() => ({ lines: [{ ...line, text: 'x'.repeat(24_000) }], truncated: false }));
  await c.loadLogs();
  await c.loadLogs({ background: true });
  assert.equal(c.lines.length, 1);
  assert.equal(c.byteTrimmed, true);
});

test('Docker follow does not supersede a slow explicit tail expansion', async () => {
  let count = 0;
  const pending = deferred<any>();
  const c = logsView(() => ++count === 2 ? pending.promise : { lines: [line] });
  await c.loadLogs();
  c.tail = 1000;
  const expanded = c.loadLogs();
  await c.loadLogs({ background: true });
  pending.resolve({ lines: [{ ...line, text: 'older' }, line] });
  await expanded;
  assert.equal(c.lines.length, 2);
  await c.loadLogs({ background: true });
  assert.equal(count, 3);
});

test('Docker follow clears the old cursor when a successful foreground read returns no lines', async () => {
  const options: any[] = [];
  const c = logsView((_, opts) => {
    options.push(opts);
    return { lines: options.length === 1 ? [line] : [] };
  });
  await c.loadLogs();
  await c.loadLogs();
  await c.loadLogs({ background: true });
  assert.equal(options[2].since, undefined);
});

test('Kubernetes opening a row synchronizes selection even when the route already names it', () => {
  const k8s = { selected: { ns: 'app', name: 'b' }, select(v: any) { this.selected = v; } };
  const c = componentFunctions(src('kubernetes/ClusterWorkspace.svelte'), ['openRow'], {
    autoExec: false, inspected: null, k8s, router: { go() {} }, base: 'kubernetes/cluster', kind: 'pods',
  });
  c.openRow({ namespace: 'app', name: 'a' }, 'logs');
  assert.equal(k8s.selected.name, 'a');
});

function simView(extra: Record<string, any>) {
  return componentFunctions(src('browser/simulators/SimulatorView.svelte'),
    ['connectStream', 'disconnectStream', 'pump', 'doRestart', 'doSendText', 'sendStream', 'doShutdown'], {
      deviceId: 'a', dev: { id: 'a' }, liveDevice: null, busy: false, gen: 0, streamHandle: null, fps: 5,
      streamState: 'idle', streamError: '', bitmap: null, imageSize: { width: 0, height: 0 }, decoding: false,
      pendingFrame: null, paused: false, pointerStart: null, draw() {}, alive: true, logRetrySeq: 0,
      simulatorsApi: {}, textInput: 'first', toasts: { info() {}, success() {} }, toastError() {}, ...extra,
    });
}

test('a simulator frame resolving after remote close cannot revive the dead stream', async () => {
  let callbacks: any, closed = 0;
  const pending = deferred<any>();
  const c = simView({ openSimFrameStream: (_: any, __: any, cb: any) => { callbacks = cb; return { close() {} }; },
    createImageBitmap: () => pending.promise });
  c.connectStream('a');
  callbacks.onFrame({}, { seq: 1 });
  callbacks.onClose();
  pending.resolve({ width: 20, height: 20, close: () => { closed++; } });
  await new Promise((done) => setImmediate(done));
  assert.equal(c.streamState, 'idle');
  assert.equal(closed, 1);
});

test('a completed simulator restart after leaving cannot reopen the mirror or reconnect', async () => {
  const pending = deferred<any>();
  let attached = 0;
  const c = simView({ simulatorsApi: { restart: () => pending.promise }, ondevicechange: () => attached++,
    openSimFrameStream: () => { attached++; return {}; } });
  const p = c.doRestart();
  c.alive = false;
  pending.resolve({ id: 'a', state: 'booted', capabilities: { stream: true } });
  await p;
  assert.equal(attached, 0);
});

test('a failed simulator socket send preserves the unsent text', async () => {
  const c = simView({ streamState: 'live', streamHandle: { send: () => false } });
  await c.doSendText();
  assert.equal(c.textInput, 'first');
});

test('a delayed simulator text delivery preserves subsequent typing', async () => {
  const pending = deferred<void>();
  const c = simView({ simulatorsApi: { input: () => pending.promise } });
  const p = c.doSendText();
  c.textInput = 'second';
  pending.resolve();
  await p;
  assert.equal(c.textInput, 'second');
});

test('switching to a cached Athena region reconciles the pickers and clears the canceled loading state', async () => {
  const catalog = { workgroups: [{ state: 'ENABLED', name: 'east' }], databases: ['east_db'] };
  const c = componentFunctions(athena, ['loadCatalog'], {
    aws: { loadAthenaCatalog: async () => { throw new Error('unexpected refresh'); } }, catalog,
    account: { id: 'a' }, workgroup: 'west', database: 'west_db', rq: 'east', catalogGeneration: 1,
    catLoading: true, catError: 'west error', awsLoadText: String,
  });
  await c.loadCatalog(true);
  assert.equal(c.workgroup, 'east');
  assert.equal(c.database, 'east_db');
  assert.equal(c.catLoading, false);
  assert.equal(c.catError, '');
});

test('Athena does not submit an old region’s selectors before the new catalog arrives', async () => {
  let calls = 0;
  const c = componentFunctions(athena, ['run'], {
    canRun: true, running: false, catalog: null, catLoading: true, editorSel: { text: '' }, sql: 'select 1',
    workgroup: 'west', database: 'west_db', account: { id: 'a' }, rq: 'east', executionGeneration: 1,
    stopPoll() {}, qid: null, qRegion: '', qstate: null, submitting: false, resultError: null, pageState: null,
    loadingMoreRows: false, scanned: 0, execMs: 0, ranSql: '', tab: 'results', pollN: 0, pollFails: 0,
    statusUnknown: '', athenaIsRead: () => true, schedulePoll() {},
    awsApi: { athenaQuery: async () => { calls++; return { query_execution_id: 'q1' }; } },
  });
  await c.run();
  assert.equal(calls, 0);
  c.catalog = { workgroups: [{ name: 'primary', state: 'ENABLED' }] };
  c.workgroup = 'primary';
  c.catLoading = false;
  c.database = 'east_db';
  await c.run();
  assert.equal(calls, 1);
});

test('a dismissed simulator picker does not steal the mirror after a late boot or open URL', async () => {
  const d = { id: 'sim', name: 'sim', state: 'booted' };
  for (const action of ['boot', 'openUrl']) {
    const pending = deferred<any>();
    let attached = 0;
    const c = componentFunctions(src('browser/simulators/SimulatorPanel.svelte'), ['boot', 'openUrl', 'updateDevice'], {
      simulatorsApi: { [action]: () => pending.promise }, currentUrl: 'https://example.test',
      busyId: null, alive: true, devices: [d], loading: false, loadSeq: 0, toasts: { success() {} },
      onmirror: () => attached++, toastError: assert.fail,
    });
    const p = c[action](d);
    c.alive = false;
    pending.resolve(action === 'boot' ? d : { forwarded_ports: [] });
    await p;
    assert.equal(attached, 0);
  }
});

for (const [name, service, field] of [['Ec2', 'ec2', 'instances'], ['Eks', 'eks', 'clusters'], ['Rds', 'rds', 'instances']]) {
  test(name + ' unmount retires a pending page before another view refreshes the shared inventory', async () => {
    const pending = deferred<any>();
    const aws = { inventorySignal: () => undefined, accessRevision: 1, [service]: { 'a:west': ['base'] } };
    const { awsRegional } = loadSource(src('aws/regionalState.svelte.ts'), {});
    awsRegional.setNextToken(service, 'a', 'west', 'next');
    const mount = (read: () => unknown) => componentFunctions(src('aws/' + name + 'View.svelte'), ['load', 'dispose'], {
      aws, awsRegional, account: { id: 'a' }, region: 'west', ALL_REGIONS: '*', loadSeq: 0, disposed: false,
      URLSearchParams, detailCtrl: null, detailRequest: 0, loading: false, error: '', moreError: '', awsLoadText: String,
      api: { get: read }, awsApi: { rdsInstances: read },
    });
    const old = mount(() => pending.promise);
    const p = old.load(true);
    old.dispose();
    const fresh = mount(() => ({ [field]: ['fresh'] }));
    await fresh.load();
    pending.resolve({ [field]: ['stale'], next_token: 'stale', region_errors: ['error'] });
    await p;
    assert.deepEqual(JSON.parse(JSON.stringify(aws[service])), { 'a:west': ['fresh'] });
    assert.equal(awsRegional.getErrors(service, 'a', 'west').length, 0);
    if (name !== 'Rds') assert.equal(awsRegional.getNextToken(service, 'a', 'west'), null);
  });
}

function s3View(s3Objects: (...args: any[]) => unknown) {
  const item = { key: 'artifact' };
  return componentFunctions(src('aws/S3Browser.svelte'), ['runSearch', 'loadObjects', 'deleteObject', 'refreshObjects', 'retryObjects'], {
    account: { id: 'a' }, bucket: 'b', prefix: '', scopeKey: 'a/b/', AbortController, DOMException,
    objectRequest: 0, searchCtrl: null, objects: [item], prefixes: [], search: null, moreError: '', objError: '',
    objLoading: false, objFilter: 'art', nextToken: 'next', pagesLoaded: 1, tw: { reset() {} }, objWrap: null,
    mergeS3Head: (_: unknown, listing: unknown) => listing, preview: null, writeTarget: () => ({ env: 'dev' }), confirmProd: async () => true,
    awsApi: { s3Objects, s3Delete: async () => {} }, awsLoadText: String, toasts: { success() {}, error: assert.fail },
  });
}

test('a successful S3 delete cannot be undone in the list by late refresh or prefix results', async () => {
  const pending = deferred<any>();
  const c = s3View(() => pending.promise);
  const p = Promise.all([c.loadObjects(), c.runSearch('art')]);
  await c.deleteObject(c.objects[0]);
  pending.resolve({ prefixes: [], objects: [{ key: 'artifact' }] });
  await p;
  assert.equal(c.objects.length, 0);
  assert.equal(c.search?.objects.length ?? 0, 0);
  assert.ok(!c.search?.loading && !c.objLoading);
});

test('S3 prefix continuation retry keeps its cursor and earlier results', async () => {
  const tokens: (string | undefined)[] = [];
  const c = s3View((_a, _b, _prefix, token) => {
    tokens.push(token);
    if (tokens.length === 2) throw new Error('offline');
    return { objects: [{ key: token ? 'art-b' : 'art-a' }], prefixes: [], is_truncated: !token, next_token: 'more' };
  });
  await c.runSearch('art');
  await c.runSearch('art', true);
  assert.match(c.search.error, /offline/);
  await c.runSearch('art');
  assert.deepEqual(tokens, [undefined, 'more', 'more']);
  assert.equal(c.search.objects.length, 2);
});

test('S3 retry after failed head refresh reloads the head even with a continuation pending', async () => {
  const seen: any[] = [];
  const c = s3View((_a, _b, _prefix, token) => {
    seen.push(token);
    if (seen.length === 1) throw new Error('offline');
    return { objects: [{ key: 'latest' }], prefixes: [], is_truncated: false };
  });
  c.pagesLoaded = 2;
  await c.refreshObjects();
  assert.ok(c.moreError);
  await c.retryObjects();
  assert.deepEqual(seen, [undefined, undefined]);
  assert.equal(c.objects[0].key, 'latest');
});
