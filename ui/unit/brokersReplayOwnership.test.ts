import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

function replay() {
  const approval = deferred<boolean>();
  const writes: string[] = [];
  const state = componentFunctions(new URL('../src/modules/brokers/ReplayPanel.svelte', import.meta.url), ['runReplay', 'buildSelector', 'leaveReplay'], {
    cluster: { id: 'k', name: 'kafka', bootstrap_servers: 'one', environment: 'dev' },
    guarded: false, running: false, blockReason: null, sourceTopic: 'from', targetTopic: 'to',
    selectorType: 'latest', count: 1, setKey: '', addHeaderKey: '', addHeaderVal: '', result: null,
    partialReplayByTarget: new Map(), lastPartialByCluster: new Map(), replayWarningKey: () => 'k-from-to',
    confirmProd: () => approval.promise, api: { post: async (p: string) => { writes.push(p); return { count: 1 }; } },
    toasts: { success() {}, info() {} }, plural: String, toastError: assert.fail,
  });
  return { approval, writes, state };
}

test('a dismissed replay panel cannot use its pending confirmation', async () => {
  const h = replay();
  const run = h.state.runReplay();
  h.state.leaveReplay();
  h.approval.resolve(true);
  await run;
  assert.deepEqual(h.writes, []);
});

test('a same-id Kafka endpoint replacement invalidates replay approval', async () => {
  const h = replay();
  const run = h.state.runReplay();
  h.state.cluster = { ...h.state.cluster, bootstrap_servers: 'two' };
  h.approval.resolve(true);
  await run;
  assert.deepEqual(h.writes, []);
});
