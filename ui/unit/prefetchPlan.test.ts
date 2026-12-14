import { test } from 'node:test';
import assert from 'node:assert/strict';
import { isLoopbackHost, shouldPrefetch } from '../src/lib/prefetchGate.ts';
import { PREFETCH_CAP, idleQueue, prefetchQueue } from '../src/lib/prefetchPlan.ts';

const KNOWN = new Set(['agents', 'home', 'git', 'database', 'vault', 'api', 'kubernetes', 'aws', 'usage', 'settings', 'plugin']);
const keyOf = (id: string): string | null => {
  const m = id.split('/')[0];
  if (m === 'connections') return 'database';
  return KNOWN.has(m) ? m : null;
};

test('favorites first, then the visible order, mapped + deduped + capped', () => {
  const q = prefetchQueue(['agents', 'home', 'git', 'connections', 'vault', 'api', 'kubernetes', 'aws'], ['aws', 'hidden-one'], keyOf, {
    skip: ['agents'],
  });
  assert.deepEqual(q, ['aws', 'home', 'git', 'database', 'vault', 'api']);
  assert.equal(q.length, PREFETCH_CAP);
});

test('modules the user cannot see (RBAC / hidden) are never warmed', () => {
  const q = prefetchQueue(['home', 'git'], ['usage'], keyOf, { cap: 10 });
  assert.deepEqual(q, ['home', 'git', 'settings']);
});

test('plugin routes and unknown ids are skipped', () => {
  assert.deepEqual(prefetchQueue(['plugin/x', 'nope', 'home'], [], keyOf, { cap: 2 }), ['home', 'settings']);
});

test('only a local daemon on a non-phone without Save-Data prefetches', () => {
  const href = 'tauri://localhost/index.html';
  assert.equal(shouldPrefetch({ isPhone: false, base: 'http://127.0.0.1:7700', href }), true);
  assert.equal(shouldPrefetch({ isPhone: true, base: 'http://127.0.0.1:7700', href }), false);
  assert.equal(shouldPrefetch({ isPhone: false, saveData: true, base: 'http://127.0.0.1:7700', href }), false);
  assert.equal(shouldPrefetch({ isPhone: false, base: '', href: 'https://otto.example.ts.net/' }), false);
  assert.equal(shouldPrefetch({ isPhone: false, base: '', href: 'http://localhost:5173/' }), true);
  assert.ok(isLoopbackHost('[::1]'));
  assert.ok(!isLoopbackHost('192.168.1.4'));
});

test('idle bytes are incremental and oversized favorites do not starve smaller pages', () => {
  const costs = { bytes: [10, 20, 30, 40, 50], chunks: { home: [0], git: [0,1,2], aws: [2,3], api: [3,4], vault: [1] } };
  const opts = { skip: ['home'], recent: ['aws', 'usage'], costs, budget: 90 };
  const pages = ['home','git','vault','api','aws'];
  assert.deepEqual(prefetchQueue(pages, ['git'], keyOf, opts), ['git', 'aws', 'vault']);
  assert.deepEqual(prefetchQueue(pages, ['api'], keyOf, opts), ['api']);
  assert.deepEqual(prefetchQueue(pages, ['api'], keyOf, { ...opts, budget: 70 }), ['aws']);
  assert.equal(isLoopbackHost('127.external.example'), false);
});

test('missing or malformed measurements never release the idle download queue', async t => {
  const sizes = { bytes: [2], chunks: { settings: [0] } };
  let manifest: unknown = sizes;
  t.mock.method(globalThis, 'fetch', async () =>
    manifest === undefined ? new Response('{') : Response.json(manifest));
  const stop = new AbortController();
  const plan = () => idleQueue(['home'], [], id => id, 'agents', [], stop.signal);
  assert.deepEqual(await plan(), ['settings']);
  for (manifest of [undefined, null, [], {}, { bytes: [1], chunks: [] },
    ...[null, -30000, 0.5, Number.MAX_SAFE_INTEGER + 1].map(n => ({
      bytes: [n, 280000], chunks: { home: [0], settings: [1] },
    })),
    ...[null, [1], [-1], [0.5], ['0']].map(ids => ({
      bytes: [1], chunks: { agents: ids, settings: [0] },
    })),
  ]) {
    assert.deepEqual(await plan(), []);
  }
  manifest = sizes;
  stop.abort();
  assert.deepEqual(await plan(), []);
});
