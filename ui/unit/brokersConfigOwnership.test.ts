import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

function topic(guarded = false) {
  const approve = deferred<boolean>();
  const saved = deferred<unknown[]>();
  const requests: unknown[] = [];
  const successes: string[] = [];
  const state = componentFunctions(new URL('../src/modules/brokers/TopicDetail.svelte', import.meta.url), ['setConfig', 'captureTopic', 'loadDetail'], {
    cluster: { id: 'c1', name: 'cluster', environment: guarded ? 'prod' : 'dev', read_only: false },
    topic: 'demo', reads: new AbortController(), detail: { partitions: [0] }, guarded,
    detailSeq: 0, configSeq: 0, detailLoading: false, detailErr: null, loadErrorText: String,
    cfgName: 'retention.ms', cfgValue: '10000', cfgSaving: false,
    api: { put: (url: string, body: unknown) => { requests.push({ url, body }); return saved.promise; } },
    confirmProd: () => approve.promise, toasts: { success: (msg: string) => successes.push(msg) },
    toastError: (_: string, e: unknown) => { throw e; },
  });
  return { state, approve, saved, requests, successes };
}

test('a Kafka config write keeps the next draft and newer partition data', async () => {
  const h = topic();
  const pending = h.state.setConfig();
  h.state.cfgName = 'segment.bytes';
  h.state.cfgValue = '50000';
  h.state.detail = { partitions: [0, 1] };
  h.saved.resolve([{ name: 'retention.ms', value: '10000' }]);
  await pending;
  assert.deepEqual([h.state.cfgName, h.state.cfgValue], ['segment.bytes', '50000']);
  assert.deepEqual(h.successes, ['Set retention.ms']);
  assert.deepEqual(h.state.detail.partitions, [0, 1]);
  assert.equal(h.state.detail.configs[0].name, 'retention.ms');
});

test('a dismissed Kafka target cannot consume an earlier config approval', async () => {
  const h = topic(true);
  const pending = h.state.setConfig();
  h.state.reads.abort();
  h.approve.resolve(true);
  h.saved.resolve([]);
  await pending;
  assert.equal(h.requests.length, 0);
});

import { cloneProduceDraft, produceDraftMatches, tailCoversSelection } from '../src/modules/brokers/topicDetailHelpers.ts';

function viewer() {
  const requests: any[] = [];
  const replies: any[] = [];
  const h = componentFunctions(new URL('../src/modules/brokers/TopicDetail.svelte', import.meta.url),
    ['consumeWithTail','consume','updateTailOffsets','buildStart','readMessages','retryFailedPeek','resumeLiveTail','capRing'], {
      reads: new AbortController(), consumeUrl: () => '/consume', consuming: false, consumeError: null, autoPoll: true,
      tailOffsets: new Map(), tailSeededPartition: null, detail: { partitions: [{ id: 0 }, { id: 1 }] }, tailCoversSelection,
      tailError: null, tailPaused: false, tailLastSuccess: null, tailAdded: 0, tailSeq: 0, TAIL_CAP: 500,
      partition: '', startMode: 'latest', limit: 50, decode: 'auto', keyFilter: '', valueFilter: '', keyFromBeginning: false,
      maskPayloads: false, result: null, lastReq: null, fullCtl: null, peekError: null, failedPeekArgs: null,
      selected: null, lastMsg: null, tw: { reset() {} }, msgListEl: null, msgSheet: true, loadErrorText: String,
      pausedBuffer: [], pausedPartitions: [], mergePartitionRanges: (a: unknown) => a,
      api: { post: async (_: string, body: any) => {
        requests.push(body);
        const r = replies.shift();
        if (r instanceof Error) throw r;
        return r ?? { messages: [], partitions: [] };
      } },
    });
  return { h, requests, replies };
}

test('Kafka live tail seeds every partition including one with no records', async () => {
  const { h, requests, replies } = viewer();
  replies.push({ messages: [{ partition: 0, offset: 3 }], partitions: [{ partition: 0, high: 4 }, { partition: 1, high: 0 }] });
  await h.consumeWithTail(false);
  await h.consumeWithTail(true);
  assert.deepEqual(JSON.parse(JSON.stringify(requests[1]?.start_offsets ?? [])), [{ partition: 0, offset: 4 }, { partition: 1, offset: 0 }]);
});

test('Kafka filtered seed resumes the capped range and advances completed partitions', async () => {
  const { h, requests, replies } = viewer();
  h.keyFilter = 'needle';
  replies.push({ messages: [], partitions: [{ partition: 0, high: 70000 }, { partition: 1, high: 10 }],
    next_offsets: [{ partition: 0, offset: 50000 }], truncated: true, scan_capped: true });
  await h.consumeWithTail(false);
  await h.consumeWithTail(true);
  assert.deepEqual(JSON.parse(JSON.stringify(requests[1].start_offsets ?? [])), [{ partition: 0, offset: 50000 }, { partition: 1, offset: 10 }]);
});

test('Kafka live tail keeps applied null filters and decode mode until a fresh Peek', async () => {
  const { h, requests } = viewer();
  h.partition = 0;
  h.tailOffsets.set(0, 3);
  h.lastReq = { key_filter: null, value_filter: null, decode: 'auto' };
  h.keyFilter = 'unapplied';
  h.valueFilter = 'draft';
  h.decode = 'json';
  await h.consumeWithTail(true);
  assert.deepEqual([requests[0].key_filter, requests[0].value_filter, requests[0].decode], [null, null, 'auto']);
});

test('Kafka Continue scan and Retry reuse the failed request despite edits', async () => {
  const { h, requests, replies } = viewer();
  h.autoPoll = false;
  h.lastReq = { key_filter: 'old', value_filter: null, decode: 'auto', partition: 0, limit: 50 };
  h.keyFilter = 'new';
  replies.push(new Error('failed'));
  await h.consume(true, [{ partition: 0, offset: 99 }]);
  h.keyFilter = 'third';
  h.retryFailedPeek();
  assert.deepEqual(requests.map(r => [r.key_filter, r.start_offsets[0].offset]), [['old',99],['old',99]]);
});

test('Kafka a replacement Peek discards buffered records from the old partition', async () => {
  const { h, replies } = viewer();
  h.tailPaused = true;
  h.pausedBuffer = [{ partition: 0, offset: 10 }];
  h.partition = 1;
  replies.push({ messages: [{ partition: 1, offset: 9 }], partitions: [{ partition: 1, high: 10 }] });
  await h.consume();
  h.resumeLiveTail();
  assert.deepEqual(Array.from(h.result.messages, (m: any) => m.partition), [1]);
});

test('Kafka a narrow replacement peek cannot retain a previously inspected record', async () => {
  const { h, replies } = viewer();
  h.selected = { partition: 0, offset: 10 };
  replies.push({ messages: [{ partition: 1, offset: 9 }], partitions: [{ partition: 1, high: 10 }] });
  await h.consume();
  assert.equal(h.selected, null);
});

test('Kafka dismissing a topic invalidates pending produce and delete approvals', async () => {
  for (const verb of ['produce', 'deleteTopic']) {
    const requests: string[] = [];
    const approve = deferred<boolean>();
    const h = componentFunctions(new URL('../src/modules/brokers/TopicDetail.svelte', import.meta.url),
      ['produce', 'deleteTopic', 'captureTopic'], {
        reads: new AbortController(), topic: 'demo', cluster: { id: 'c1', environment: 'prod', read_only: false },
        guarded: true, confirmProd: () => approve.promise, producing: false, pValueMode: 'empty', pKeyMode: 'absent',
        pHeaders: [], pPartition: '', pValue: '', pKey: '', pValueBase64: false, pKeyBase64: false,
        uncertain: null, produceError: null, pValueErr: null, cloneProduceDraft, produceDraftMatches, pKeepInputs: true,
        api: { post: async (url: string) => { requests.push(url); return {}; }, del: async (url: string) => requests.push(url) },
        toasts: { success() {} }, ondeleted() {}, loadDetail() {},
      });
    const run = h[verb]();
    h.reads.abort();
    approve.resolve(true);
    await run;
    assert.deepEqual(requests, []);
  }
});

test('Kafka an endpoint change under one cluster ID invalidates config approval', async () => {
  const h = topic(true);
  const pending = h.state.setConfig();
  h.state.cluster.bootstrap_servers = 'other:9092';
  h.approve.resolve(true);
  h.saved.resolve([]);
  await pending;
  assert.equal(h.requests.length, 0);
});

test('a late Kafka detail refresh cannot replace newer partition metadata or errors', async () => {
  const {state} = topic();
  const first = deferred<any>(), second = deferred<any>();
  state.api.get = () => first.promise;
  state.loadDetail(true);
  state.api.get = () => second.promise;
  state.loadDetail(true);
  second.resolve({partitions: [0, 1]});
  await new Promise<void>(resolve => setImmediate(resolve));
  first.resolve({partitions: [0]});
  await new Promise<void>(resolve => setImmediate(resolve));
  assert.deepEqual(state.detail.partitions, [0, 1]);
});

test('older Kafka detail refresh cannot undo a successful config change', async () => {
  const {state, saved} = topic();
  const detail = deferred<any>();
  state.api.get = () => detail.promise;
  state.loadDetail(true);
  saved.resolve([{name: 'retention.ms', value: '10000'}]);
  await state.setConfig();
  detail.resolve({partitions: [0, 1], configs: [{name: 'retention.ms', value: '500'}]});
  await new Promise<void>(resolve => setImmediate(resolve));
  assert.equal(state.detail.configs[0].value, '10000');
  assert.deepEqual(state.detail.partitions, [0, 1]);
});

test('a live tail tick cannot append after live mode is switched off', async () => {
  const { h, replies } = viewer();
  h.partition = 0;
  h.tailOffsets.set(0, 3);
  replies.push({ messages: [{ partition: 0, offset: 4 }], partitions: [{ partition: 0, high: 5 }] });
  const tick = h.consumeWithTail(true);
  h.autoPoll = false;
  await tick;
  assert.equal(h.result, null);
  assert.equal(h.consuming, false);
});

test('retry during a Kafka live tail read cannot request the same offsets twice', async () => {
  const { h, requests, replies } = viewer();
  h.partition = 0;
  h.tailOffsets.set(0, 3);
  const batch = { messages: [{ partition: 0, offset: 4 }], partitions: [{ partition: 0, high: 5 }] };
  replies.push(batch, batch);
  await Promise.all([h.consumeWithTail(true), h.consumeWithTail(true)]);
  assert.equal(requests.length, 1);
  assert.equal(h.result.messages.length, 1);
});
