// The Kubernetes cluster list stays live across devices: `k8s_cluster_updated`
// adds / updates / removes rows without a refresh, a removed cluster is
// announced so an open view can leave it, and a reconnect (events possibly
// missed) re-reads the list.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { loadSource } from './sourceHarness.ts';

const src = (path: string) => new URL('../src/' + path, import.meta.url);
/** Values from the store's vm realm, comparable with `deepEqual`. */
const plain = (v: unknown) => JSON.parse(JSON.stringify(v ?? null));
const settle = (ms = 220) => new Promise((r) => setTimeout(r, ms));

function kubeStore(api: Record<string, unknown>) {
  const resync: Array<() => void> = [];
  const k8s = loadSource(src('lib/stores/k8s.svelte.ts'), {
    './auth.svelte': { auth: { isRoot: true } }, './resource-access.svelte': { resourceAccess: { subscribe() {} } },
    '../api/k8s': { k8sApi: api }, '../api/client': {}, '../lazyModule': { announceModule() {} },
    '../k8s/kinds': {}, '../k8s/monitor/tickCoalescer': { TickCoalescer: class {} },
    '../live': { appLive: { onResync: (fn: () => void) => { resync.push(fn); return () => {}; } } },
  }, {}, { relative: true }).k8s;
  return { k8s, resync: () => resync.forEach((fn) => fn()) };
}

const row = (id: string, extra: Record<string, unknown> = {}) =>
  ({ id, name: `cluster-${id}`, source: 'imported', context_name: 'ctx', kubeconfig_path: `/kube/${id}.yaml`, params: {}, ...extra });

test('k8s_cluster_updated applies create, edit and delete from another device without a refresh', async () => {
  let server = [row('a'), row('b')];
  let reads = 0;
  const { k8s } = kubeStore({ listClusters: async () => { reads++; return server; } });
  await k8s.loadClusters();
  assert.deepEqual(plain(k8s.clusters.map((c: any) => c.id)), ['a', 'b']);

  // Created elsewhere: a burst of events is one list read.
  server = [row('a'), row('b'), row('c')];
  const before = reads;
  k8s.applyEvent({ type: 'k8s_cluster_updated', cluster_id: 'c', deleted: false });
  k8s.applyEvent({ type: 'k8s_cluster_updated', cluster_id: 'c', deleted: false });
  await settle();
  assert.equal(reads, before + 1);
  assert.deepEqual(plain(k8s.clusters.map((c: any) => c.id)), ['a', 'b', 'c']);

  // Edited elsewhere.
  server = [row('a', { name: 'renamed' }), row('b'), row('c')];
  k8s.applyEvent({ type: 'k8s_cluster_updated', cluster_id: 'a', deleted: false });
  await settle();
  assert.equal(k8s.clusters[0].name, 'renamed');

  // Deleted elsewhere: dropped at once (no read) and announced with its name.
  const reads2 = reads;
  k8s.applyEvent({ type: 'k8s_cluster_updated', cluster_id: 'b', deleted: true });
  assert.deepEqual(plain(k8s.clusters.map((c: any) => c.id)), ['a', 'c']);
  assert.equal(reads, reads2);
  assert.deepEqual(plain(k8s.removed), { id: 'b', name: 'cluster-b' });

  // The echo of a delete already applied announces nothing new.
  k8s.removed = null;
  k8s.applyEvent({ type: 'k8s_cluster_updated', cluster_id: 'b', deleted: true });
  assert.equal(k8s.removed, null);
  k8s.flushUi();
});

test('an open cluster removed elsewhere is deselected and announced', () => {
  const { k8s } = kubeStore({ listClusters: async () => [] });
  k8s.clusters = [row('a')];
  k8s.clusterId = 'a';
  k8s.applyEvent({ type: 'k8s_cluster_updated', cluster_id: 'a', deleted: true });
  assert.equal(k8s.clusterId, null);
  assert.deepEqual(plain(k8s.removed), { id: 'a', name: 'cluster-a' });
  k8s.flushUi();
});

test('a socket reconnect re-reads the cluster list (events may have been missed)', async () => {
  let server = [row('a'), row('b')];
  let reads = 0;
  const { k8s, resync } = kubeStore({ listClusters: async () => { reads++; return server; } });

  // A window that never opened the console has nothing to refresh.
  resync();
  await settle(0);
  assert.equal(reads, 0);

  await k8s.loadClusters();
  assert.equal(reads, 1);
  // While the laptop slept: b deleted, d created on another device. The
  // list is fresh (inside the 30 s cache window) — the resync must still read.
  server = [row('a'), row('d')];
  resync();
  await settle(0);
  assert.equal(reads, 2);
  assert.deepEqual(plain(k8s.clusters.map((c: any) => c.id)), ['a', 'd']);
  assert.deepEqual(plain(k8s.removed), { id: 'b', name: 'cluster-b' });
  k8s.flushUi();
});

test('a kubeconfig replaced elsewhere (same file and context) retires the open target', async () => {
  const caps = { server_version: 'v1.29', metrics_server: true, argo_rollouts: false, argocd: false, checked_at: 'x' };
  let server = [row('a', { capabilities: caps })];
  const { k8s } = kubeStore({
    listClusters: async () => server,
    namespaces: async () => ({ namespaces: [] }),
    capabilities: async () => caps,
  });
  await k8s.loadClusters();
  k8s.clusterId = 'a';
  k8s.rowsKey = 'a|pods|';
  k8s.rows = [{ name: 'read-with-old-credentials' }];
  k8s.cacheRows(k8s.rowsKey, k8s.rows, false, Date.now(), 'old');
  // The daemon clears the cached probe when the kubeconfig is replaced.
  server = [row('a')];
  await k8s.loadClusters(true);
  assert.equal(k8s.rowsCache.size, 0);
  assert.equal(k8s.rows.length, 0);
  assert.equal(k8s.clusterId, 'a', 'the open workspace resumes on the new kubeconfig');
  k8s.flushUi();
});

test('replacing the kubeconfig in Edit retires cached reads even when the target key is unchanged', async () => {
  const updated = row('a');
  const { k8s } = kubeStore({
    updateCluster: async () => updated,
    namespaces: async () => ({ namespaces: [] }),
    capabilities: async () => ({}),
  });
  k8s.clusters = [row('a')];
  k8s.clusterId = 'a';
  k8s.rowsKey = 'a|pods|';
  k8s.rows = [{ name: 'old' }];
  k8s.cacheRows(k8s.rowsKey, k8s.rows, false, Date.now(), 'old');
  k8s.capabilities = { a: { server_version: 'old' } };
  await k8s.updateCluster('a', { kubeconfig_yaml: 'apiVersion: v1', expected_updated_at: 't' });
  assert.equal(k8s.rowsCache.size, 0);
  assert.equal(k8s.capabilities.a, undefined);
  // A plain rename keeps them.
  k8s.rows = [{ name: 'kept' }];
  k8s.cacheRows('a|pods|', k8s.rows, false, Date.now(), 'v');
  await k8s.updateCluster('a', { name: 'x' });
  assert.equal(k8s.rowsCache.size, 1);
  k8s.flushUi();
});
