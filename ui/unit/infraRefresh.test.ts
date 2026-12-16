import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';

const src = (path: string) => new URL('../src/modules/' + path, import.meta.url);

test('switching to a cached SQS region ignores pending list success and failure from another region', async () => {
  for (const fail of [true, false]) {
    const pending = deferred<any>();
    const calls: string[] = [];
    const c = componentFunctions(src('aws/SqsView.svelte'), ['load'], {
      loadSeq: 0, account: { id: 'a' }, loading: false, error: '', rq: 'west', selectedUrl: 'east-queue',
      aws: { loadSqsQueues: () => pending.promise }, shown: [{ url: 'east-queue' }], awsLoadText: String,
      attrMgr: { cancel() {}, fanOut: (_: string, urls: string[]) => calls.push(...urls) },
      autoSelect: () => calls.push('select'),
    });
    const p = c.load();
    c.rq = 'east';
    if (fail) pending.reject(new Error('west offline'));
    else pending.resolve([{ url: 'west-queue' }]);
    await p;
    assert.equal(c.error, '');
    assert.deepEqual(calls, []);
  }
});

test('a canceled SQS batch cannot swallow the selected queue or mark uncommitted attributes fresh', async () => {
  const { SqsAttrManager } = loadSource(src('aws/sqsAttrs.ts'), {});
  const pending = deferred<any>();
  const commits: string[] = [];
  const manager = new SqsAttrManager({
    fetch: () => pending.promise, onCommit: (b: object) => commits.push(...Object.keys(b)),
    onStatusChange() {}, formatError: String,
  });
  const first = manager.fanOut('a', ['selected', 'other'], 'east');
  const picked = manager.loadOne('a', 'selected', 'east');
  manager.cancel();
  pending.resolve({ approx_messages: 3 });
  await Promise.all([first, picked]);
  assert.deepEqual(commits, ['selected']);
  await manager.fanOut('a', ['selected', 'other'], 'east');
  assert.deepEqual(commits, ['selected', 'other']);
});

test('refreshing a Kubernetes manifest invalidates outstanding hidden section reads', async () => {
  const pending = deferred<any>();
  let version = 1;
  const c = componentFunctions(src('kubernetes/ResourceDrawer.svelte'), ['loadDescribe', 'loadEvents', 'refresh'], {
    AbortController, clusterId: 'c', ns: 'demo', name: 'pod', kind: 'pods', objectUid: 'uid',
    current: null, refreshing: false, activeTab: 'manifest', load: async () => {},
    eventsAbort: null, eventsLoaded: false, eventsLoading: false, eventsError: '', eventsList: [],
    describeAbort: null, describeLoaded: false, describeLoading: false, describeError: '', describeText: '',
    fetchResourceSections: () => version === 1 ? pending.promise : { describe: 'new', events: ['new'] },
  });
  const reads = Promise.all([c.loadEvents(), c.loadDescribe()]);
  version++;
  await c.refresh();
  const again = Promise.all([c.loadEvents(), c.loadDescribe()]);
  pending.resolve({ describe: 'stale', events: ['stale'] });
  await Promise.all([reads, again]);
  assert.equal(c.describeText, 'new');
  assert.deepEqual(c.eventsList, ['new']);
});

test('overlapping simulator discovery cannot undo a newer refresh or a completed shutdown', async () => {
  const pending = deferred<any>();
  const d = { id: 'ios:test', name: 'test', state: 'booted' };
  const off = { ...d, state: 'shutdown' };
  let n = 0;
  const c = componentFunctions(src('browser/simulators/SimulatorPanel.svelte'), ['load', 'shutdown', 'updateDevice'], {
    simulatorsApi: { devices: () => (++n === 2 ? { devices: [off], status: 'new' } : pending.promise), shutdown: () => off },
    devices: [d], status: '', loading: false, busyId: null, error: '', platformErrors: {}, loadSeq: 0,
    loadErrorText: String, toasts: { info() {} },
  });
  const older = c.load();
  await c.load(true);
  const refresh = c.load(true);
  await c.shutdown(d);
  pending.resolve({ devices: [d], status: 'old' });
  await Promise.all([older, refresh]);
  assert.equal(c.status, 'new');
  assert.equal(c.devices[0].state, 'shutdown');
  assert.equal(c.loading, false);
});

test('a log group region switch clears old rows and tokens before the first response', async () => {
  const pending = deferred<any>();
  const c = componentFunctions(src('aws/LogsView.svelte'), ['loadGroups'], {
    awsApi: { logGroups: () => pending.promise }, account: { id: 'a' }, region: 'east', groupPrefix: 'q',
    groupSeq: 0, groupsLoading: false, groupsError: '', groupScope: '', selected: 'q-west',
    groups: [{ name: 'q-west' }], groupsToken: 'west', awsLoadText: String,
  });
  const load = c.loadGroups();
  assert.equal(c.groupsToken, null);
  assert.equal(c.groups, null);
  pending.resolve({ groups: [], next_token: 'east' });
  await load;
  assert.equal(c.groupsToken, 'east');
  assert.deepEqual(c.groups, []);
});

test('a stream prefix edit invalidates the old cursor and rows immediately during debounce', async () => {
  const pending = deferred<any>();
  const c = componentFunctions(src('aws/LogStreamPicker.svelte'), ['loadStreams', 'onPrefixInput'], {
    accountId: 'a', group: 'group', region: 'east', prefix: 'a', prefixTimer: null, seq: 0, loading: false,
    setTimeout: () => 1, streams: [{ name: 'a1' }], error: '', nextToken: 'token-a', awsLoadText: String,
    awsApi: { logStreams: () => pending.promise },
  });
  const append = c.loadStreams(true);
  c.onPrefixInput({ currentTarget: { value: 'b' } });
  pending.resolve({ streams: [{ name: 'a2' }], next_token: 'token-a2' });
  await append;
  assert.equal(c.nextToken, null);
  assert.equal(c.streams.length, 0);
});

test('stopping a Logs Insights query retires an outstanding poll, including failed poll retries', async () => {
  for (const reject of [true, false]) {
    const pending = deferred<any>();
    let armed = 0;
    const c = componentFunctions(src('aws/LogsView.svelte'), ['stopInsights', 'stopPolling', 'pollResults'], {
      disposed: false, qid: 'q1', iRegion: 'east', iRunning: true, iStopping: false, insightsSeq: 1,
      iPoll: null, iPollN: 0, iPollFails: 0, iResult: null, iError: '', awsLoadText: String,
      account: { id: 'a' }, awsApi: { logsInsightsResults: () => pending.promise, logsInsightsStop: async () => {} },
      toasts: { info() {} }, statusPollMs: () => 1000, document: { visibilityState: 'visible' },
      setTimeout: () => { armed++; return 1; },
    });
    const poll = c.pollResults('q1');
    await c.stopInsights();
    if (reject) pending.reject(new Error('late error'));
    else pending.resolve({ done: false, status: 'Running' });
    await poll;
    assert.equal(armed, 0);
    assert.equal(c.iError, '');
    assert.equal(c.iResult, null);
  }
});

test('an Insights status retry cancels the scheduled backoff', () => {
  const cleared: number[] = [];
  const c = componentFunctions(src('aws/LogsView.svelte'), ['resumeInsightsPoll', 'stopPolling'], {
    qid: 'q1', iPoll: 5, iPollFails: 1, iError: 'offline', iRunning: true, iStopping: false,
    clearTimeout: (t: number) => cleared.push(t), pollResults() {},
  });
  c.resumeInsightsPoll();
  assert.deepEqual(cleared, [5]);
});

function awsStore(awsApi: Record<string, unknown>) {
  return loadSource(src('../lib/stores/aws.svelte.ts'), {
    '../connectionLabels': { connectionLabels: () => ({}) },
    './resource-access.svelte': { resourceAccess: { subscribe() {} } },
    '../api/aws': { awsApi }, '../api/client': {}, '../lazyModule': { announceModule() {} },
  }).aws;
}

test('a prefix-only SQS search never replaces the full list used to resolve send targets', async () => {
  const all = [{ url: 'alpha' }, { url: 'beta' }];
  const store = awsStore({ sqsQueues: async (_: string, p: string) => ({ queues: all.filter(q => q.url.startsWith(p)) }) });
  await store.loadSqsQueues('a');
  assert.deepEqual(await store.loadSqsQueues('a', 'al'), [all[0]]);
  assert.deepEqual(store.sqsQueues['a:'], all);
});

test('a newer full SQS list wins even when a previous view replies after it', async () => {
  const pending = deferred<any>();
  let n = 0;
  const store = awsStore({ sqsQueues: () => ++n === 1 ? pending.promise : { queues: [{ url: 'new' }] } });
  const old = store.loadSqsQueues('a');
  await store.loadSqsQueues('a');
  pending.resolve({ queues: [{ url: 'old' }] });
  await old;
  assert.equal(store.sqsQueues['a:'][0].url, 'new');
});

test('an EC2 command search does not replace the console inventory under its live continuation token', async () => {
  const store = awsStore({ ec2Instances: () => ({ instances: [{ instance_id: 'filtered' }] }) });
  store.ec2['a:east'] = [{ instance_id: 'existing' }];
  const found = await store.loadEc2('a', 'east', 'running');
  assert.equal(found[0].instance_id, 'filtered');
  assert.equal(store.ec2['a:east'][0].instance_id, 'existing');
});

test('a Kubernetes view with no cached rows cannot expose a same-named resource from the previous kind', () => {
  const { k8s } = loadSource(src('../lib/stores/k8s.svelte.ts'), {
    './auth.svelte': { auth: {} }, './resource-access.svelte': { resourceAccess: { subscribe() {} } },
    '../api/k8s': {}, '../api/client': {}, '../lazyModule': { announceModule() {} },
    '../k8s/kinds': {}, '../k8s/monitor/tickCoalescer': { TickCoalescer: class {} },
  }, {}, { relative: true });
  // Rune identities in this harness require setting the computed lookup key explicitly.
  k8s.clusterId = 'a';
  k8s.kind = 'deployments';
  k8s.currentKey = k8s.rowsKey = 'a|deployments|';
  k8s.rows = [{ namespace: 'app', name: 'api', extra: { selector: 'app=old' } }];
  k8s.rowsLoadedAt = 42;
  k8s.cacheRows(k8s.rowsKey, k8s.rows, false, k8s.rowsLoadedAt);
  k8s.currentKey = 'a|rollouts|';
  k8s.setKind('rollouts');
  k8s.select({ ns: 'app', name: 'api' });
  assert.equal(k8s.rows.length, 0);
  assert.equal(k8s.rowsLoadedAt, null);
  k8s.currentKey = 'a|deployments|';
  k8s.setKind('deployments');
  assert.equal(k8s.rows[0].extra.selector, 'app=old');
});

test('the end of a slow SQS fan-out cannot replace fresher attributes from a selected queue', async () => {
  const { SqsAttrManager } = loadSource(src('aws/sqsAttrs.ts'), {});
  const pending = deferred<any>();
  const saved: Record<string, any> = {};
  let n = 0;
  const manager = new SqsAttrManager({
    fetch: async (_: string, url: string) => url === 'slow' ? pending.promise : { approx_messages: ++n },
    onCommit: (b: object) => Object.assign(saved, b), onStatusChange() {}, formatError: String,
  });
  const load = manager.fanOut('a', ['picked', 'slow'], 'east');
  await new Promise((resolve) => setImmediate(resolve));
  await manager.loadOne('a', 'picked', 'east', { force: true });
  pending.resolve({ approx_messages: 3 });
  await load;
  assert.equal(saved.picked.approx_messages, 2);
  assert.equal(saved.slow.approx_messages, 3);
});

test('the Insights packet uses the original groups after the picker changes', async () => {
  const c = componentFunctions(src('aws/LogsView.svelte'), ['runInsights', 'stopPolling', 'prepareInsightsPacket'], {
    insightGroups: ['first'], query: 'fields @message', region: 'west', account: { id: 'a' }, iPoll: null,
    ranQuery: '', ranGroups: [], iResult: null, iRunning: false, iStopping: false, iPollFails: 0, iError: '',
    iRegion: '', insightsSeq: 1, iPollN: 0, qid: null, disposed: false, rangeMs: () => 1000,
    awsApi: { logsInsightsStart: async () => ({ query_id: 'q' }) }, pollResults() {},
    buildAwsInsightsPacket: (request: unknown) => request, agentPacket: null,
  });
  await c.runInsights();
  c.iResult = { result: { rows: [['a']], columns: [{ name: 'message' }] } };
  c.insightGroups = ['second'];
  c.region = 'east';
  c.prepareInsightsPacket();
  assert.deepEqual([...c.agentPacket.groups], ['first']);
  assert.equal(c.agentPacket.region, 'west');
});

test('log groups keep the cursor on an empty page and after a failed continuation', async () => {
  const tokens: (string | null)[] = [];
  const c = componentFunctions(src('aws/LogsView.svelte'), ['loadGroups'], {
    awsApi: { logGroups: async (_: string, p: string, token: string | null) => {
      tokens.push(token);
      if (!token) return { groups: [], next_token: 'west' };
      if (tokens.length === 2) throw new Error('offline');
      return { groups: [{ name: 'latest' }] };
    } },
    account: { id: 'a' }, region: 'west', groupPrefix: '', groupSeq: 0, groupsLoading: false,
    groupsError: '', selected: '', linkIsPrefix: true, groups: null, groupsToken: null, awsLoadText: String,
  });
  await c.loadGroups();
  await c.loadGroups(true);
  assert.match(c.groupsError, /offline/);
  assert.equal(c.groupsToken, 'west');
  await c.loadGroups(!!c.groupsToken);
  assert.deepEqual(tokens, [null, 'west', 'west']);
  assert.equal(c.groupsError, '');
  assert.equal(c.selected, 'latest');
});
