import assert from 'node:assert/strict';
import { test } from 'node:test';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';

const src = (path: string) => new URL('../src/' + path, import.meta.url);

function awsStore(awsApi: Record<string, unknown>) {
  return loadSource(src('lib/stores/aws.svelte.ts'), {
    '../connectionLabels': { connectionLabels: () => ({}) },
    './resource-access.svelte': { resourceAccess: { subscribe() {} } },
    '../api/aws': { awsApi }, '../api/client': {}, '../lazyModule': { announceModule() {} },
  }).aws;
}

test('deleting an AWS account retires the earlier listing even when the reload fails', async () => {
  const read = deferred<any>();
  let calls = 0;
  const aws = awsStore({
    listAccounts: async () => ++calls === 1 ? read.promise : Promise.reject(new Error('offline')),
    deleteAccount() {},
  });
  aws.accounts = [{ id: 'a' }];
  const pending = aws.loadAccounts();
  await aws.deleteAccount('a');
  read.resolve([{ id: 'a' }]);
  await pending;
  assert.equal(aws.accounts.length, 0);
  assert.match(aws.accountsError, /offline/);
});

test('a superseded AWS account error does not dismiss a newer load', async () => {
  const first = deferred<any>(), next = deferred<any>();
  let calls = 0;
  const aws = awsStore({ listAccounts: () => ++calls === 1 ? first.promise : next.promise });
  const old = aws.loadAccounts();
  const current = aws.loadAccounts();
  first.reject(new Error('old'));
  await old;
  assert.equal(aws.accountsLoading, true);
  assert.equal(aws.accountsError, '');
  next.resolve([]);
  await current;
  assert.equal(aws.accountsLoading, false);
});

test('a replacement SQS refresh adopts pending counts from the cancelled batch', async () => {
  const read = deferred<any>();
  let calls = 0;
  const counts: number[] = [];
  const { SqsAttrManager } = loadSource(src('modules/aws/sqsAttrs.ts'), {});
  const mgr = new SqsAttrManager({
    fetch: () => { calls++; return read.promise; },
    onCommit: (batch: any) => counts.push(batch.q.approx_messages), onStatusChange() {}, formatError: String,
  });
  const first = mgr.fanOut('a', ['q'], 'east');
  const second = mgr.fanOut('a', ['q'], 'east', { force: true });
  read.resolve({ approx_messages: 7 });
  await Promise.all([first, second]);
  assert.equal(calls, 1);
  assert.deepEqual(counts, [7]);
});

test('a slow EC2 inventory cannot be reused by the refresh after a power action', async () => {
  const old = deferred<any>();
  const c = componentFunctions(src('modules/aws/Ec2View.svelte'), ['load', 'act'], {
    account: { id: 'a' }, region: 'east', rowRegion: () => 'east', loading: false, loadSeq: 0,
    aws: { inventorySignal: () => undefined, accessRevision: 1, ec2: {} }, disposed: false, busy: {}, moreError: '', error: '',
    awsRegional: { setErrors() {}, setNextToken() {} }, URLSearchParams, ALL_REGIONS: 'all',
    resourceAccess: { can: () => true }, confirmProd: () => true,
    toasts: { success() {} }, toastError: assert.fail, awsApi: { ec2Action: () => ({}) },
    api: { get: (_url: string, _signal: unknown, options?: { noDedupe?: boolean }) =>
      options?.noDedupe ? { instances: [{ state: 'stopping' }] } : old.promise },
  });
  const pending = c.load();
  const stop = c.act({ instance_id: 'i' }, 'stop');
  await new Promise((r) => setImmediate(r));
  old.resolve({ instances: [{ state: 'running' }] });
  await Promise.all([pending, stop]);
  assert.equal(c.aws.ec2['a:east'][0].state, 'stopping');
});

function kubeStore(api: object) {
  return loadSource(src('lib/stores/k8s.svelte.ts'), {
    './auth.svelte': { auth: { isRoot: true } }, './resource-access.svelte': { resourceAccess: { subscribe() {} } },
    '../api/k8s': { k8sApi: api }, '../api/client': {}, '../lazyModule': { announceModule() {} },
    '../k8s/kinds': {}, '../k8s/monitor/tickCoalescer': { TickCoalescer: class {} },
  }, {}, { relative: true }).k8s;
}

test('editing or reloading a Kubernetes context retires its rows, capabilities and old probes', async () => {
  for (const external of [false, true]) {
    const old = deferred<any>();
    const updated = { id: 'a', context_name: 'new' };
    const k = kubeStore({
      listClusters: async () => [updated], updateCluster: async () => updated,
      namespaces: async () => ({ namespaces: [{ name: 'new' }] }), capabilities: async () => ({ target: 'new' }),
      resourcesIfChanged: () => old.promise,
    });
    k.clusters = [{ id: 'a', context_name: 'old' }];
    k.clusterId = 'a';
    k.currentKey = k.rowsKey = 'a|pods|';
    k.rows = [{ name: 'old' }];
    k.cacheRows(k.rowsKey, k.rows, false, Date.now(), 'old');
    k.capabilities = { a: { target: 'old' } };
    k.k9sSession = { id: 'old', clusterId: 'a', namespace: '' };
    const p = k.loadResources();
    if (external) await k.loadClusters(true);
    else await k.updateCluster('a', { context_name: 'new' });
    old.resolve({ data: { items: [{ name: 'stale' }] } });
    await p;
    assert.equal(k.rows.length, 0);
    assert.equal(k.rowsCache.has(k.currentKey), false);
    assert.equal(k.k9sSession, null);
    assert.notEqual(k.capabilities.a?.target, 'old');
    assert.equal(k.clusterId, 'a');
    k.flushUi();
  }
});

test('suspending Kubernetes mid-refresh releases the loading state', async () => {
  const old = deferred<any>();
  const k = kubeStore({ resourcesIfChanged: () => old.promise });
  k.clusterId = 'a';
  k.currentKey = 'a|pods|';
  const p = k.loadResources();
  assert.equal(k.rowsLoading, true);
  k.suspend();
  old.resolve({ data: { items: [] } });
  await p;
  assert.equal(k.rowsLoading, false);
});

function installer(read: () => Promise<unknown>) {
  let poll!: () => Promise<boolean | void>;
  const completed: string[] = [];
  const { simInstaller } = loadSource(src('lib/simulators/simInstaller.svelte.ts'), {
    '../api/simulators': { simulatorsApi: { installStatus: read,
      startInstall: () => ({ running: true, stage: 'install' }), cancelInstall: () => ({ running: false, stage: 'cancelled' }) } },
    '../poll': { pollWhileVisible: (fn: typeof poll) => { poll = fn; return { stop() {} }; } },
    '../toast.svelte': { toasts: { info() {}, success() {} } }, '../toastError': { toastError: assert.fail },
  });
  simInstaller.onComplete((s: { stage: string }) => completed.push(s.stage));
  return { simInstaller, completed, tick: () => poll() };
}

test('a pre-install status cannot mark a new simulator setup idle', async () => {
  const old = deferred<any>();
  const { simInstaller, completed } = installer(() => old.promise);
  const p = simInstaller.load();
  await simInstaller.start('ios_runtime');
  old.resolve({ running: false, stage: 'idle' });
  await p;
  assert.equal(simInstaller.running, true);
  assert.deepEqual(completed, []);
});

test('a delayed simulator poll cannot restart a cancelled installation', async () => {
  const old = deferred<any>();
  const { simInstaller, completed, tick } = installer(() => old.promise);
  await simInstaller.start('ios_runtime');
  const p = tick();
  await simInstaller.cancel();
  old.resolve({ running: true, stage: 'install' });
  await p;
  assert.equal(simInstaller.running, false);
  assert.deepEqual(completed, ['cancelled']);
});

test('simulator installer signals transient failures to the poll backoff', async () => {
  const { simInstaller, tick } = installer(async () => { throw new Error('offline'); });
  await simInstaller.start('ios_runtime');
  assert.equal(await tick(), false);
});

test('clearing the AWS role sends the empty PATCH value that removes the saved role', () => {
  const c = componentFunctions(src('modules/aws/AccountWizard.svelte'), ['body'], {
    editing: true, mode: 'profile', profile: 'test', region: 'east', roleArn: '   ', endpointUrl: '',
    name: 'Example', color: '', environment: 'dev',
  });
  assert.equal(c.body().role_arn, '');
  c.roleArn = ' role ';
  assert.equal(c.body().role_arn, 'role');
});

test('AWS forced permissions after sign-in supersede a pending overview probe', async () => {
  const old = deferred<any>();
  const aws = awsStore({ permissions: (_id: string, refresh: boolean) =>
    refresh ? { services: { s3: 'allowed' } } : old.promise });
  const pending = aws.loadPermissions('a');
  await aws.loadPermissions('a', true);
  old.resolve({ services: { s3: 'denied' } });
  await pending;
  assert.equal(aws.perms('a').services.s3, 'allowed');
  assert.equal(aws.permLoading.a, false);
});

test('a late pre-install AWS status cannot replace completion', async () => {
  const old = deferred<any>();
  let calls = 0;
  const aws = awsStore({
    status: () => ++calls === 1 ? old.promise : { installed: true, install: { state: 'done' } },
    install: () => ({ state: 'running' }),
  });
  const pending = aws.loadStatus();
  await aws.startInstall();
  old.resolve({ installed: false, install: { state: 'idle' } });
  await pending;
  assert.equal(aws.installed, true);
});

test('Kubernetes installer status stays live inside the boot cache window', async () => {
  let calls = 0;
  const k = kubeStore({
    status: () => ({ install: { kubectl: { state: ++calls === 1 ? 'idle' : 'done' } } }),
    install: () => ({ state: 'running' }),
  });
  await k.loadStatus();
  await k.loadStatus();
  assert.equal(calls, 1);
  await k.install('kubectl');
  await k.loadStatus();
  assert.equal(k.status.install.kubectl.state, 'done');
});

test('Kubernetes pre-install read cannot stop a new installation', async () => {
  const prior = deferred<any>();
  const k = kubeStore({ status: () => prior.promise, install: () => ({ state: 'running' }) });
  k.status = { install: {} };
  const pending = k.loadStatus(true);
  await k.install('kubectl');
  prior.resolve({ install: { kubectl: { state: 'idle' } } });
  await pending;
  assert.equal(k.status.install.kubectl.state, 'running');
});

test('a Kubernetes capabilities refresh wins over an older automatic probe', async () => {
  const old = deferred<any>();
  const k = kubeStore({ capabilities: (_id: string, refresh: boolean) =>
    refresh ? { metrics_server: true } : old.promise });
  const pending = k.loadCapabilities('a');
  await k.loadCapabilities('a', true);
  old.resolve({ metrics_server: false });
  await pending;
  assert.equal(k.capabilities.a.metrics_server, true);
});

test('a missed cluster deletion event is reconciled on reload including terminal and resources', async () => {
  for (const event of [false, true]) {
    const k = kubeStore({ listClusters: () => [] });
    k.clusters = [{ id: 'a' }];
    k.clusterId = 'a';
    k.rowsKey = 'a|pods|';
    k.rows = [{ name: 'gone' }];
    k.cacheRows(k.rowsKey, k.rows, false, Date.now(), 'old');
    k.capabilities = { a: { target: 'gone' } };
    k.k9sSession = { id: 'old', clusterId: 'a', namespace: '' };
    if (event) k.applyEvent({ type: 'k8s_cluster_updated', deleted: true, cluster_id: 'a' });
    else await k.loadClusters(true);
    assert.equal(k.clusterId, null);
    assert.equal(k.rows.length, 0);
    assert.equal(k.k9sSession, null);
    assert.equal(k.rowsCache.size, 0);
    assert.equal(k.capabilities.a, undefined);
    if (!event) assert.equal(k.clustersLoaded, true);
    k.flushUi();
  }
});

test('Athena write confirmation is invalid if a catalog reload changes the database', async () => {
  const confirmed = deferred<boolean>();
  const writes: unknown[] = [];
  const c = componentFunctions(src('modules/aws/AthenaView.svelte'), ['run'], {
    canRun: true, running: false, catalog: {}, catLoading: true, editorSel: { text: '' }, sql: 'DROP TABLE demo',
    account: { id: 'a', name: 'example', region: 'east' }, rq: '', workgroup: 'primary', database: 'original',
    athenaIsRead: () => false, isProdEnv: () => false, confirmProd: () => confirmed.promise, athenaLeadKeyword: () => 'DROP',
    executionGeneration: 0, stopPoll() {}, qid: null, qRegion: '', qstate: null, submitting: false, resultError: null,
    pageState: null, loadingMoreRows: false, scanned: 0, execMs: 0, ranSql: '', tab: 'results', pollFails: 0,
    statusUnknown: '', pollN: 0, schedulePoll() {}, toasts: { warn() {} },
    awsApi: { athenaQuery: (_id: string, req: unknown) => { writes.push(req); return { query_execution_id: 'x' }; } },
  });
  const started = c.run();
  c.database = 'other';
  confirmed.resolve(true);
  await started;
  assert.equal(writes.length, 0);
  await c.run();
  assert.equal(writes.length, 1);
});

test('Athena CSV keeps both same-named columns even when the suffix also occurs', () => {
  let values: unknown[] = [];
  const c = componentFunctions(src('modules/aws/AthenaView.svelte'), ['exportPageCsv'], {
    currentPage: null, qid: 'x', exportCsv: (rows: object[]) => { values = Object.values(rows[0]); },
    result: { columns: ['id', 'id', 'id_2'].map(name => ({ name })), rows: [[1, 2, 3]] },
  });
  c.athenaCsvRows = loadSource(src('modules/aws/athenaResults.ts'), {}).athenaCsvRows;
  c.exportPageCsv();
  assert.deepEqual(values, [1, 2, 3]);
});

test('Docker Run does not submit a form under a different active engine', async () => {
  const sent: string[] = [];
  const c = componentFunctions(src('modules/containers/RunContainerModal.svelte'), ['submit'], {
    contextKey: 'desktop::/engine-a', image: 'mongo', name: '', portsText: '', envText: '', commandText: '',
    volumesText: '', workingDir: '', restartPolicy: 'no', autoRemove: false, pullIfMissing: true,
    submitting: false, fieldErrors: {}, parsePortSpecs: () => ({ ports: [] }), parseEnvLines: () => ({ env: [] }),
    parseCommandArgsResult: () => ({ args: [] }), oncreated() {}, toasts: { success() {}, warn() {} },
    toastError: assert.fail, alive: true,
    containersApi: {
      status: async () => ({ available: true, active_context: 'desktop', socket_path: '/engine-b' }),
      run: async (body: { image: string }) => { sent.push(body.image); return { id: 'id', warnings: [] }; },
    },
  });
  await c.submit();
  assert.deepEqual(sent, []);
  assert.equal(c.image, 'mongo');
  assert.equal(c.submitting, false);
  c.containersApi.status = async () => ({ available: true, active_context: 'desktop', socket_path: '/engine-a' });
  await c.submit();
  assert.deepEqual(sent, ['mongo']);
});

test('Docker Run completion cannot select a container from the previous engine', () => {
  const selected: string[] = [];
  const c = componentFunctions(src('modules/containers/ContainersPage.svelte'), ['onRunCreated'], {
    runContextKey: 'a', closeRunModal() {}, viewport: { navDrawer: false },
    ctrl: { activeContextKey: 'b', setActiveTab() {}, invalidateUsage() {}, selectContainer: (id: string) => selected.push(id),
      refreshStatusOnly() {}, loadContainers() {} },
  });
  c.onRunCreated({ id: 'old' });
  assert.deepEqual(selected, []);
  c.runContextKey = 'b';
  c.onRunCreated({ id: 'new' });
  assert.deepEqual(selected, ['new']);
});

test('switching an AWS profile drops only the replaced account inventory and its pending reads', async () => {
  for (const reload of [false, true]) {
    const old = deferred<any>();
    const changed = { id: 'a', profile: 'new', region: 'east' };
    const b = { id: 'b', profile: 'stable', region: 'east' };
    const aws = awsStore({ updateAccount: () => changed, listAccounts: () => {
      if (!reload) throw new Error('list unavailable');
      return [changed, b];
    }, sqsQueues: () => old.promise });
    aws.accounts = [{ ...changed, profile: 'old' }, b];
    aws.s3Buckets = { a: { buckets: ['old'] }, b: { buckets: ['stable'] } };
    aws.ec2 = { 'a:east': ['old'], 'b:east': ['stable'] };
    const pending = aws.loadSqsQueues('a');
    if (reload) await aws.loadAccounts();
    else await aws.updateAccount('a', { profile: 'new' });
    old.resolve({ queues: ['old'] });
    await pending;
    assert.equal(aws.account('a').profile, 'new');
    assert.equal(aws.sqsQueues['a:'], undefined);
    assert.equal(aws.ec2['a:east'], undefined);
    assert.equal(aws.s3Buckets.a, undefined);
    assert.equal(aws.ec2['b:east'][0], 'stable');
    assert.equal(aws.s3Buckets.b.buckets[0], 'stable');
  }
});

test('Athena teardown flushes only the latest pending SQL edit', () => {
  const writes: string[] = [];
  const c = componentFunctions(src('modules/aws/AthenaView.svelte'), ['queueDraft', 'flushDraft'], {
    sqlSaveTimer: null, SQL_KEY: 'athena', sql: 'select', writeKey: (_: string, sql: string) => writes.push(sql),
  });
  c.queueDraft();
  c.sql = 'select 42';
  const cleanup = c.queueDraft();
  cleanup?.();
  c.flushDraft();
  c.flushDraft();
  assert.deepEqual(writes, ['select 42']);
});

test('opening Kubernetes during a forced refresh cannot supersede it with cached capabilities', async () => {
  const fresh = deferred<any>();
  const k = kubeStore({ capabilities: (_id: string, refresh: boolean) =>
    refresh ? fresh.promise : { metrics_server: false } });
  const pending = k.loadCapabilities('a', true);
  const opening = k.loadCapabilities('a');
  fresh.resolve({ metrics_server: true });
  await Promise.all([pending, opening]);
  assert.equal(k.capabilities.a.metrics_server, true);
});
