import assert from 'node:assert/strict';
import test from 'node:test';
import { componentFunctions } from './componentFunctions.ts';

function fixture() {
  const requests: string[] = [];
  const cluster = { id: 'demo', name: 'fixture', environment: 'prod', read_only: true };
  const state = {
    cluster, guarded: true, confirmProd: async () => true,
    api: {
      post: async (url: string) => { requests.push(url); return { group: 'g', partitions: [] }; },
      del: async (url: string) => requests.push(url),
      put: async (url: string) => requests.push(url),
    },
    toasts: { success() {} }, toastError(title: string, error: unknown) { throw error; },
  };
  return { requests, cluster, state };
}

test('read-only Kafka permits offset previews but blocks reset and topic mutations even with approval', async () => {
  const { state, requests } = fixture();
  const groups = componentFunctions(new URL('../src/modules/brokers/GroupsTab.svelte', import.meta.url),
    ['previewReset', 'applyReset', 'resetOffsets'], {
      ...state, selected: 'g', detailSession: 1, resetError: null, dryRunResult: null,
      dryRunLoading: false, buildResetBody: (confirm: boolean) => ({ mode: 'earliest', confirm }),
    });
  await groups.previewReset();
  assert.equal(groups.dryRunResult.group, 'g');
  await groups.applyReset();
  const detail = componentFunctions(new URL('../src/modules/brokers/TopicDetail.svelte', import.meta.url),
    ['produce', 'deleteTopic', 'setConfig'], {
      ...state, producing: false, topic: 'orders', captureTopic: () => () => true,
      cfgSaving: false, cfgName: 'retention.ms', cfgValue: '5000',
    });
  await detail.produce();
  await detail.setConfig();
  await detail.deleteTopic();
  assert.deepEqual(requests, ['/brokers/clusters/demo/groups/g/reset?dry_run=true']);
});

test('Kafka topic creation rechecks read-only after approval', async () => {
  const { state, requests, cluster } = fixture();
  const topics = componentFunctions(new URL('../src/modules/brokers/TopicsTab.svelte', import.meta.url),
    ['createTopic'], {
      ...state, newName: 'orders', newParts: 1, newRf: 1, createBusy: false, creating: true,
      loadSeq: 1, selected: null, load() {},
    });
  await topics.createTopic();
  assert.deepEqual(requests, []);
  cluster.read_only = false;
  topics.confirmProd = async () => { cluster.read_only = true; return true; };
  await topics.createTopic();
  assert.deepEqual(requests, []);
  cluster.read_only = false;
  topics.confirmProd = async () => true;
  await topics.createTopic();
  assert.deepEqual(requests, ['/brokers/clusters/demo/topics']);
});
