// Unit tests for T2-1 (KeepAlivePool, poller pause/resume, Usage SWR) & T3-3 (resetShellScroll fast-path).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import { resetShellScroll } from '../src/lib/viewportFit.ts';

test('KeepAlivePool keeps hot pages in stable insertion order and enforces LRU cap', () => {
  const { KeepAlivePool, KEEP_ALIVE_CAP, KEEP_ALIVE_PAGES } = loadSource(
    new URL('../src/shell/keepAlive.svelte.ts', import.meta.url),
    {}, {}, { relative: true },
  ) as {
    KeepAlivePool: new () => {
      slots: { key: string; component: unknown }[];
      has(key: string): boolean;
      touch(key: string, component: unknown): void;
      clear(): void;
    };
    KEEP_ALIVE_CAP: number;
    KEEP_ALIVE_PAGES: ReadonlySet<string>;
  };

  assert.equal(KEEP_ALIVE_CAP, 12);
  for (const k of [
    'home', 'agents', 'threads', 'connections', 'database', 'git', 'usage',
    'ide', 'vault', 'api', 'workflows', 'kubernetes', 'ci', 'brokers',
    'product', 'design', 'containers', 'scheduled-tasks',
  ]) {
    assert.equal(KEEP_ALIVE_PAGES.has(k), true, `${k} must be keep-alive eligible`);
  }
  assert.equal(KEEP_ALIVE_PAGES.has('rooms'), false, 'rooms must stay out of keep-alive (WebRTC)');
  assert.equal(KEEP_ALIVE_PAGES.has('browser'), false, 'browser must stay out of keep-alive (WKWebView)');

  const pool = new KeepAlivePool();
  const comps = Object.fromEntries([...KEEP_ALIVE_PAGES].map((k) => [k, { name: k }]));
  pool.touch('rooms', { name: 'rooms' }); // non-hot page ignored
  pool.touch('browser', { name: 'browser' }); // non-hot page ignored
  assert.equal(pool.slots.length, 0);

  pool.touch('database', comps.database);
  pool.touch('connections', comps.connections);
  pool.touch('usage', comps.usage);
  assert.deepEqual([...pool.slots.map((s) => s.key)], ['database', 'connections', 'usage']);
  // Re-touching 'database' must NOT reorder DOM slots.
  pool.touch('database', comps.database);
  assert.deepEqual([...pool.slots.map((s) => s.key)], ['database', 'connections', 'usage']);

  for (const k of ['home', 'agents', 'threads', 'git', 'ide', 'vault', 'product', 'design', 'containers']) {
    pool.touch(k, comps[k]);
  }
  assert.equal(pool.slots.length, 12);
  assert.equal(pool.has('database'), true);
  // Touching a 13th hot page evicts the LRU ('connections', since 'database' was re-touched).
  pool.touch('api', comps.api);
  assert.equal(pool.slots.length, 12);
  assert.equal(pool.has('connections'), false);
  assert.equal(pool.has('database'), true);
  assert.equal(pool.has('api'), true);
  pool.clear();
  assert.equal(pool.slots.length, 0);
});

test('usage.loadAll({ force: false }) serves 30 s SWR cache with zero network calls while force: true refetches', async () => {
  const calls: string[] = [];
  let now = 1_000_000;
  const fakeDate = Object.assign(function (...a: unknown[]) { return new (Date as unknown as new (...x: unknown[]) => Date)(...a); }, {
    now: () => now,
    parse: Date.parse,
    UTC: Date.UTC,
  });
  const { usage } = loadSource(new URL('../src/lib/api/usage.svelte.ts', import.meta.url), {
    './client': {
      api: {
        get: async (path: string) => {
          calls.push(path);
          if (path === '/usage/status') return { available: true };
          if (path === '/usage/budgets') return { config: { window_days: 30 }, rows: [] };
          return { days: 30, providers: [], daily: [], sessions: [], models: [], by_kind: [] };
        },
      },
    },
    '../poll': {},
    '../toast.svelte': { toasts: { error() {}, success() {} } },
    '../loadError': { loadErrorText: String },
    '../components/exporters': { exportCsv() {}, downloadJson() {} },
    '../lazyModule': { announceModule() {} },
  }, { Date: fakeDate });

  await usage.loadAll({ force: false });
  assert.equal(calls.length, 3); // status + summary + budgets

  // Warm return 5 s later: 0 API calls!
  now += 5_000;
  await usage.loadAll({ force: false });
  assert.equal(calls.length, 3);

  // Explicit Refresh (force: true default): clears cache and refetches!
  await usage.loadAll();
  assert.equal(calls.length, 6);
});

test('resetShellScroll skips DOM ancestor queries when window and visualViewport have zero drift', () => {
  let queried = 0;
  const win = {
    visualViewport: { height: 900, scale: 1, offsetTop: 0, offsetLeft: 0, addEventListener() {} },
    scrollX: 0,
    scrollY: 0,
    scrollTo() { queried++; },
    document: {
      activeElement: null,
      getElementById() { queried++; return null; },
      querySelector() { queried++; return null; },
    },
  };
  resetShellScroll(win);
  assert.equal(queried, 0);
});
