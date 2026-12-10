// The CI/CD page's Argo CD model (modules/ci/argocd/argoModel.ts, DESIGN §8):
// versions from images, the applications list (chips, project groups, folds,
// landing) and the resource tree as foldable rows.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  appRows,
  appVersion,
  chipCounts,
  imageTag,
  landingApp,
  nodeFacts,
  rolloutProgress,
  syncOf,
  treeRows,
  type AppRow,
} from '../src/modules/ci/argocd/argoModel.ts';
import type { ArgoCdApp, ArgoCdNode, ArgoCdRollout } from '../src/lib/api/types/argocd.ts';

const app = (name: string, o: Partial<ArgoCdApp> = {}): ArgoCdApp => ({
  name,
  project: 'shop',
  sync: 'Synced',
  health: 'Healthy',
  images: [],
  destination: { namespace: 'shop-dev' },
  auto_sync: false,
  ...o,
});
const node = (uid: string, kind: string, parents: string[] = [], o: Partial<ArgoCdNode> = {}): ArgoCdNode => ({
  uid,
  version: 'v1',
  kind,
  name: uid,
  parents,
  images: [],
  info: [],
  ...o,
});
const names = (rows: AppRow[]) => rows.map((r) => (r.kind === 'group' ? `[${r.project} ${r.count}${r.open ? '' : ' folded'}]` : r.app.name));

test('the version is the first tagged image, else the short revision', () => {
  assert.equal(imageTag('registry.example.com:5000/acme/svc-gateway:1.4.2-77-ab12cd3'), '1.4.2-77-ab12cd3');
  assert.equal(imageTag('registry.example.com:5000/acme/svc-gateway'), null, 'a registry port is not a tag');
  assert.equal(imageTag('acme/svc@sha256:0123'), null);
  assert.equal(imageTag('acme/svc:2.0@sha256:0123'), '2.0');
  assert.equal(imageTag('svc:'), null);
  assert.equal(appVersion(app('a', { images: ['acme/db', 'acme/api:3.1'] })), '3.1');
  assert.equal(appVersion(app('a', { revision: 'a'.repeat(40) })), 'aaaaaaa');
  assert.equal(appVersion(app('a', { revision: 'v1.2.0' })), 'v1.2.0', 'a tag or chart version is kept whole');
  assert.equal(appVersion(app('a')), '');
});

test('the list groups by project, sorted, and filters by text and chip', () => {
  const apps = [
    app('web-prod', { project: 'shop', sync: 'OutOfSync' }),
    app('api-dev', { project: 'shop' }),
    app('billing', { project: 'finance', health: 'Degraded', destination: { namespace: 'money' } }),
    app('lost', { project: 'finance', health: 'Missing', sync: 'OutOfSync' }),
  ];
  assert.deepEqual(names(appRows(apps, '', 'all', new Set())), ['[finance 2]', 'billing', 'lost', '[shop 2]', 'api-dev', 'web-prod']);
  assert.deepEqual(names(appRows(apps, 'WEB', 'all', new Set())), ['[shop 1]', 'web-prod'], 'case-insensitive; empty groups left out');
  assert.deepEqual(names(appRows(apps, 'money', 'all', new Set())), ['[finance 1]', 'billing'], 'matches the destination namespace');
  assert.deepEqual(names(appRows(apps, 'finance', 'all', new Set())), ['[finance 2]', 'billing', 'lost'], 'matches the project');
  assert.deepEqual(names(appRows(apps, '', 'outofsync', new Set())), ['[finance 1]', 'lost', '[shop 1]', 'web-prod']);
  assert.deepEqual(names(appRows(apps, '', 'unhealthy', new Set())), ['[finance 2]', 'billing', 'lost']);
  assert.deepEqual(names(appRows(apps, '', 'all', new Set(['finance']))), ['[finance 2 folded]', '[shop 2]', 'api-dev', 'web-prod'], 'a folded group keeps its count');
  assert.deepEqual(chipCounts(apps), { outofsync: 2, unhealthy: 2 });
});

test('the page opens on the kept application, else the first one shown — never on nothing', () => {
  const apps = [app('b', { project: 'p2' }), app('a', { project: 'p1' }), app('c', { project: 'p1', app_namespace: 'team' })];
  const rows = appRows(apps, '', 'all', new Set());
  assert.equal(landingApp(rows, apps, 'b'), 'b');
  assert.equal(landingApp(rows, apps, 'team/c'), 'team/c', 'an app in another namespace is keyed ns/name');
  assert.equal(landingApp(rows, apps, 'gone'), 'a', 'first of the first group');
  assert.equal(landingApp(rows, apps, null), 'a');
  const foldedAll = appRows(apps, '', 'all', new Set(['p1', 'p2']));
  assert.equal(landingApp(foldedAll, apps, null), 'b', 'every group folded: the first application');
  assert.equal(landingApp(appRows(apps, 'zzz', 'all', new Set()), apps, 'a'), 'a', 'a filter that hides the kept one does not move away');
  assert.equal(landingApp([], [], 'a'), null);
});

test('the resource tree: kind order, depth, folding hides only the descendants', () => {
  const nodes = [
    node('svc', 'Service'),
    node('ro', 'Rollout'),
    node('rs2', 'ReplicaSet', ['ro'], { name: 'rs-old' }),
    node('rs1', 'ReplicaSet', ['ro'], { name: 'rs-new' }),
    node('p1', 'Pod', ['rs1']),
    node('p2', 'Pod', ['rs1']),
    node('ar', 'AnalysisRun', ['ro']),
    node('orphan', 'Pod', ['not-in-tree']),
  ];
  const all = treeRows(nodes, new Set());
  assert.deepEqual(all.map((r) => `${'  '.repeat(r.depth)}${r.node.uid}${r.kids ? `(${r.kids})` : ''}`), [
    'ro(3)',
    '  rs1(2)',
    '    p1',
    '    p2',
    '  rs2',
    '  ar',
    'orphan',
    'svc',
  ]);
  const folded = treeRows(nodes, new Set(['rs1']));
  assert.deepEqual(folded.map((r) => r.node.uid), ['ro', 'rs1', 'rs2', 'ar', 'orphan', 'svc']);
  assert.equal(folded[1].open, false);
  assert.deepEqual(treeRows(nodes, new Set(['ro'])).map((r) => r.node.uid), ['ro', 'orphan', 'svc'], 'folding the root hides the whole subtree');
  assert.deepEqual(treeRows(nodes, new Set(['p1'])).length, all.length, 'folding a leaf changes nothing');
});

test('every node shows exactly once, whatever the parent links (random trees, cycles, several parents)', () => {
  let seed = 7;
  const rnd = (n: number) => ((seed = (seed * 1103515245 + 12345) % 2 ** 31), seed % n);
  for (let round = 0; round < 200; round++) {
    const n = 1 + rnd(30);
    const nodes = Array.from({ length: n }, (_, i) =>
      node(`n${i}`, ['Pod', 'ReplicaSet', 'Service', 'Rollout'][rnd(4)], Array.from({ length: rnd(3) }, () => `n${rnd(n + 3)}`)),
    );
    const rows = treeRows(nodes, new Set());
    assert.equal(rows.length, n, `round ${round}`);
    assert.equal(new Set(rows.map((r) => r.node.uid)).size, n);
    // A row's depth is at most one more than the row before it (a real outline).
    rows.forEach((r, i) => assert.ok(i === 0 ? r.depth === 0 : r.depth <= rows[i - 1].depth + 1));
    // Folding any one node removes exactly its descendants (the rows after it that are deeper).
    const k = rnd(n);
    let desc = 0;
    for (let j = k + 1; j < rows.length && rows[j].depth > rows[k].depth; j++) desc++;
    assert.equal(treeRows(nodes, new Set([rows[k].node.uid])).length, n - desc);
  }
});

test('sync per resource, node facts and rollout progress', () => {
  const sync = syncOf([{ kind: 'Service', name: 'svc', namespace: 'ns', version: 'v1', status: 'OutOfSync', hook: false, requires_pruning: false }]);
  assert.equal(sync(node('x', 'Service', [], { name: 'svc', namespace: 'ns' })), 'OutOfSync');
  assert.equal(sync(node('x', 'Service', [], { name: 'svc', namespace: 'other' })), undefined);
  assert.equal(
    nodeFacts(node('p', 'Pod', [], { info: [{ name: 'Node', value: 'ip-10-0-0-1' }, { name: 'Containers', value: '1/1' }, { name: 'Restart Count', value: '0' }] })),
    '1/1 · 0 restarts',
  );
  const ro = (o: Partial<ArgoCdRollout>): ArgoCdRollout => ({ namespace: 'n', name: 'r', strategy: 'canary', paused: false, aborted: false, actions: [], ...o });
  assert.equal(rolloutProgress(ro({ step: 2, steps: 5, paused: true })), 'Step 3 of 5 · Paused');
  assert.equal(rolloutProgress(ro({ step: 5, steps: 5, phase: 'Healthy' })), 'Step 5 of 5 · Healthy', 'a finished canary stays on its last step');
  assert.equal(rolloutProgress(ro({ step: 1, steps: 4, aborted: true, paused: true })), 'Step 2 of 4 · Aborted');
  assert.equal(rolloutProgress(ro({ strategy: 'blue_green', phase: 'Paused' })), 'Paused');
});
