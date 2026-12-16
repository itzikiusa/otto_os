import { readFileSync } from 'node:fs';
import { runInContext } from 'node:vm';
import { parse } from 'svelte/compiler';
import ts from 'typescript';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';

const src = (path: string) => new URL('../src/modules/' + path, import.meta.url);

test('CloudWatch delayed listing does not reorder or evict live events', async () => {
  const page = deferred<any>();
  const c = componentFunctions(src('aws/LogsView.svelte'), ['pushEvents', 'loadEvents', 'resetEvents'], {
    AbortController, rangeMs: () => 1000, events: [], eventsStart: 0, eventsLoading: false, eventsError: '',
    eventsToken: null, eventsAbort: null, selected: 'test', account: { id: 'a' }, region: 'east', stream: '',
    appliedPattern: '', detail: null, seen: new Set(), RING: 3, awsApi: { logEvents: () => page.promise },
  });
  const p = c.loadEvents();
  const event = (timestamp: number) => ({ id: String(timestamp), timestamp });
  c.pushEvents([event(3), event(4)]);
  page.resolve({ events: [event(1), event(2), event(3)] });
  await p;
  assert.deepEqual(Array.from(c.events, (e: any) => e.timestamp), [2, 3, 4]);
  assert.equal(c.pushEvents([event(5), event(5)]), 1);
  assert.deepEqual(Array.from(c.events, (e: any) => e.timestamp), [3, 4, 5]);
});

test('a late SQS peek does not restore a deleted message or strand the button', async () => {
  const read = deferred<any>();
  const msg = { message_id: 'old', receipt_handle: 'h' };
  const c = componentFunctions(src('aws/SqsView.svelte'), ['peek', 'deleteMessage'], {
    account: { id: 'a' }, selectedUrl: 'q', selected: { name: 'orders', url: 'q' }, rq: 'east',
    messages: [msg], peeking: false, peekN: 10, peekVersion: 0, openMsg: 'old',
    awsApi: { sqsPeek: () => read.promise, sqsDeleteMessage() {} }, queueWhere: String,
    attrMgr: { loadOne() {} }, confirmProd: () => true, toasts: { success() {} }, toastError: assert.fail,
  });
  const p = c.peek();
  await c.deleteMessage(msg);
  read.resolve({ messages: [msg] });
  await p;
  assert.equal(c.messages.length, 0);
  assert.equal(c.peeking, false);
  assert.equal(c.openMsg, null);
});

test('SQS post-write attributes come from a read started after the write', async () => {
  const first = deferred<any>();
  let calls = 0;
  const values: number[] = [];
  const { SqsAttrManager } = loadSource(src('aws/sqsAttrs.ts'), {});
  const attrs = new SqsAttrManager({
    fetch: async () => ++calls === 1 ? first.promise : { approx_messages: 4 },
    onCommit: (batch: any) => values.push(batch.q.approx_messages),
    onStatusChange() {}, formatError: String,
  });
  const p = attrs.fanOut('a', ['q'], 'east');
  const refresh = attrs.loadOne('a', 'q', 'east', { force: true, afterWrite: true });
  first.resolve({ approx_messages: 5 });
  await Promise.all([p, refresh]);
  assert.equal(values.at(-1), 4);
  assert.equal(calls, 2);
});

test('S3 quoted attachment names keep literal percent escapes and punctuation', async () => {
  for (const filename of ['100%.txt', 'report%20v2.csv', 'part;003.gz']) {
    const { downloadS3BlobCapped } = loadSource(src('aws/s3Model.ts'), {
      '../../lib/api/client': { getToken: () => '', laneFetch: async () =>
        new Response('data', { headers: { 'content-disposition': 'attachment; filename="' + filename + '"' } }) },
    }, { Blob });
    const result = await downloadS3BlobCapped('/download', 100);
    assert.equal(result.filename, filename);
    assert.equal(await result.blob.text(), 'data');
  }
});

test('S3 explicit cancel survives closing the view before a download gets its job id', async () => {
  for (const cancel of [false, true]) {
    const start = deferred<any>();
    const cancelled: string[] = [];
    const c = componentFunctions(src('aws/S3Browser.svelte'), ['downloadToDir'], {
      dl: null, pickDirFor: null, destroyed: false, account: { id: 'a' }, bucket: 'b', AbortController,
      setTimeout: (f: () => void) => f(), awsApi: {
        s3DownloadTo: () => start.promise,
        s3DownloadCancel: (_: string, job: string) => { cancelled.push(job); return { state: 'cancelled' }; },
      }, toastError: assert.fail,
    });
    const p = c.downloadToDir({ key: 'file' }, 'downloads');
    if (cancel) c.dl.ctrl.abort();
    c.destroyed = true;
    start.resolve({ id: 'job', state: 'running' });
    await p;
    assert.deepEqual(cancelled, cancel ? ['job'] : []);
  }
});

test('simulator screenshot uses the requesting device name after switching mirrors', async () => {
  const pending = deferred<string>();
  const saved: string[] = [];
  const c = componentFunctions(src('browser/simulators/SimulatorView.svelte'), ['doScreenshot'], {
    dev: { id: 'a', name: 'Alpha' }, simulatorsApi: { screenshotBlobUrl: () => pending.promise },
    downloadBlobUrl: (_url: string, name: string) => saved.push(name), toasts: { success() {} }, toastError: assert.fail,
  });
  const p = c.doScreenshot();
  c.dev = { id: 'b', name: 'Beta' };
  pending.resolve('blob:screen');
  await p;
  assert.match(saved[0], /^otto-sim-alpha-/);
});

test('simulator send key reports delivery failure when the socket just closed', async () => {
  let failures = 0;
  const c = componentFunctions(src('browser/simulators/SimulatorView.svelte'), ['doSendKey'], {
    streamState: 'live', sendStream: () => false, toastError: () => failures++,
  });
  await c.doSendKey('HOME');
  assert.equal(failures, 1);
});

// Drive both the opening handler and the real lazy component's submit callback.
test('Kubernetes action sheets keep the resource kind shown when opened across route changes', async () => {
  const path = src('kubernetes/ClusterWorkspace.svelte');
  const file = readFileSync(path, 'utf8');
  const nodes = parse(file, { modern: true }).fragment.nodes;
  for (const [needs, original, value] of [['scale', 'deployments', 3], ['sync', 'applications', { prune: false }]] as const) {
    const actions: string[] = [];
    const c = componentFunctions(path, ['doAction'], {
      cluster: { id: 'k' }, kind: original, scaleFor: null, syncFor: null, scaleBusy: false, syncBusy: false,
      canAction: () => true, runAction: (_cluster: string, kind: string) => { actions.push(kind); },
    });
    await c.doAction({ needs }, { name: 'api', namespace: 'live' });
    c.kind = 'rollouts';
    const block: any = nodes.find((n: any) => n.type === 'IfBlock' && n.test.name === needs + 'For');
    const sheet = block.consequent.nodes.find((n: any) => n.type === 'Component');
    const props = sheet.attributes.find((a: any) => a.name === 'props').value.expression;
    const submit = props.properties.find((p: any) => p.key.name === 'onsubmit').value;
    const js = ts.transpileModule('(' + file.slice(submit.start, submit.end) + ')', {
      compilerOptions: { target: ts.ScriptTarget.ES2022 },
    }).outputText;
    await runInContext(js, c)(value);
    assert.deepEqual(actions, [original]);
  }
});

test('SQS selecting a replacement queue keeps the vanished queue draft', () => {
  const path = src('aws/SqsView.svelte');
  const c = componentFunctions(path, ['autoSelect', 'keepDraft', 'select'], {
    selected: null, selectedUrl: 'a', queues: [{ url: 'b' }], initialSelection: () => 'b', rememberSelection() {},
    account: { id: 'acct' }, rq: '', sendBody: 'work in progress', sendGroup: 'id', sendAttrs: [], sendDedup: '',
    sendDelay: 12, redriveDest: '', peekVersion: 0, peeking: false, openMsg: null, messages: [],
    attrMgr: { loadOne() {} }, aws: { sqsAttrs: {} }, drafts: new Map(),
    $effect: (f: () => void) => f(), untrack: (f: () => void) => f(),
  });
  const script = readFileSync(path, 'utf8').split('</script>')[0].split('<script lang="ts">')[1];
  const file = ts.createSourceFile('sqs.ts', script, ts.ScriptTarget.Latest, true);
  const effect = file.statements.find((s) => ts.isExpressionStatement(s) && s.getText(file).includes('!queues?.length'));
  assert.ok(effect);
  runInContext(ts.transpileModule(effect.getText(file), { compilerOptions: { target: ts.ScriptTarget.ES2022 } }).outputText, c);
  assert.equal(c.selectedUrl, 'b');
  c.select({ url: 'a' });
  assert.equal(c.sendBody, 'work in progress');
  assert.equal(c.sendDelay, 12);
});

function recentClusters() {
  let calls = 0;
  const { k8s } = loadSource(src('../lib/stores/k8s.svelte.ts'), {
    './auth.svelte': { auth: {} }, './resource-access.svelte': { resourceAccess: { subscribe() {} } },
    '../api/k8s': { k8sApi: { listClusters: async () => [{ id: 'saved', name: ++calls === 1 ? 'original' : 'latest' }] } },
    '../api/client': {}, '../lazyModule': { announceModule() {} },
    '../k8s/kinds': {}, '../k8s/monitor/tickCoalescer': { TickCoalescer: class {} },
  }, {}, { relative: true });
  return k8s;
}

test('Kubeconfig conflicts bypass the warm cluster list for file and EKS targets', async () => {
  for (const eks of [false, true]) {
    const k8s = recentClusters();
    await k8s.loadClusters();
    class ApiError extends Error { status = 409; }
    const fail = () => { throw new ApiError(); };
    const c = componentFunctions(src('kubernetes/KubeconfigUpdate.svelte'), ['save'], {
      ApiError, k8s, eks, ready: true, closed: false, reviewing: false, busy: false, conflict: false,
      revision: k8s.accessRevision, row: k8s.clusters[0], defaults: true, context: 'edited', error: '',
      unchanged: () => true, confirmer: { ask: () => true }, k8sApi: { refreshKubeconfig: fail, updateCluster: fail },
    });
    await c.save();
    await new Promise((r) => setImmediate(r));
    assert.equal(c.conflict, true);
    assert.equal(k8s.clusters[0].name, 'latest');
  }
});

test('EKS import refreshes a recently loaded Kubernetes list', async () => {
  const k8s = recentClusters();
  await k8s.loadClusters();
  const c = componentFunctions(src('aws/EksView.svelte'), ['openInK8s'], {
    k8s, canImport: true, account: { id: 'a' }, rowRegion: () => 'west', importing: null,
    confirmer: { ask: () => true }, awsApi: { eksImport: () => ({ id: 'saved', name: 'latest' }) },
    toasts: { success() {} }, jumpToK8s() {}, toastError: assert.fail,
  });
  await c.openInK8s({ name: 'latest' });
  await new Promise((r) => setImmediate(r));
  assert.equal(k8s.clusters[0].name, 'latest');
});

test('a pre-change Kubernetes list cannot restore an old or removed cluster', async () => {
  for (const change of ['force', 'delete', 'update']) {
    const stale = deferred<any[]>();
    let calls = 0;
    const { k8s } = loadSource(src('../lib/stores/k8s.svelte.ts'), {
      './auth.svelte': { auth: {} }, './resource-access.svelte': { resourceAccess: { subscribe() {} } },
      '../api/k8s': { k8sApi: {
        listClusters: () => ++calls === 1 ? stale.promise : [{ id: 'a', name: 'new' }],
        updateCluster: () => ({ id: 'a', name: 'new' }),
      } },
      '../api/client': {}, '../lazyModule': { announceModule() {} },
      '../k8s/kinds': {}, '../k8s/monitor/tickCoalescer': { TickCoalescer: class {} },
    }, {}, { relative: true });
    k8s.clusters = [{ id: 'a', name: 'old' }];
    const pending = k8s.loadClusters();
    if (change === 'force') await k8s.loadClusters(true);
    if (change === 'delete') k8s.applyEvent({ type: 'k8s_cluster_updated', cluster_id: 'a', deleted: true });
    if (change === 'update') await k8s.updateCluster('a', { name: 'new' });
    stale.resolve([{ id: 'a', name: 'old' }]);
    await pending;
    assert.equal(k8s.clusters[0]?.name, change === 'delete' ? undefined : 'new');
  }
});
