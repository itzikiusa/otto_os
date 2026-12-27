// Unit tests for T2-1 (KeepAlivePool, poller pause/resume, Usage SWR) & T3-3 (resetShellScroll fast-path).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import { resetShellScroll } from '../src/lib/viewportFit.ts';

test('KeepAlivePool retains all persistent shell pages in stable insertion order and enforces bounded LRU cap', () => {
  const { KeepAlivePool, KEEP_ALIVE_CAP, KEEP_ALIVE_PAGES } = loadSource(
    new URL('../src/shell/keepAlive.svelte.ts', import.meta.url),
    {}, {}, { relative: true },
  ) as {
    KeepAlivePool: new (cap?: number) => {
      slots: { key: string; component: unknown }[];
      has(key: string): boolean;
      touch(key: string, component: unknown): void;
      clear(): void;
    };
    KEEP_ALIVE_CAP: number;
    KEEP_ALIVE_PAGES: ReadonlySet<string>;
  };

  assert.ok(KEEP_ALIVE_CAP >= KEEP_ALIVE_PAGES.size, `KEEP_ALIVE_CAP (${KEEP_ALIVE_CAP}) must cover all ${KEEP_ALIVE_PAGES.size} persistent pages`);
  const allPersistent = [
    'home', 'agents', 'threads', 'rooms', 'workflows', 'loops',
    'scheduled-tasks', 'personal-agents', 'ide', 'factory', 'git',
    'design', 'product', 'vault', 'skills-eval', 'connections', 'database',
    'brokers', 'aws', 'kubernetes', 'containers', 'ci', 'api', 'browser',
    'mcp', 'insights', 'usage', 'settings', 'walkthroughs', 'plugin',
  ];
  for (const k of allPersistent) {
    assert.equal(KEEP_ALIVE_PAGES.has(k), true, `${k} must be keep-alive eligible`);
  }
  for (const nonPersistent of ['workbench', 'canvas', 'snip', 'route-gate']) {
    assert.equal(KEEP_ALIVE_PAGES.has(nonPersistent), false, `${nonPersistent} redirect/utility route must stay out of keep-alive`);
  }

  // Default pool keeps every persistent page mounted without evicting any earlier page.
  const fullPool = new KeepAlivePool();
  const comps = Object.fromEntries([...KEEP_ALIVE_PAGES].map((k) => [k, { name: k }]));
  fullPool.touch('route-gate', { name: 'route-gate' });
  fullPool.touch('snip', { name: 'snip' });
  assert.equal(fullPool.slots.length, 0);

  for (const k of allPersistent) fullPool.touch(k, comps[k]);
  assert.equal(fullPool.slots.length, allPersistent.length);
  assert.deepEqual([...fullPool.slots.map((s) => s.key)], allPersistent);
  // Re-touching 'browser' must NOT reorder DOM slots.
  fullPool.touch('browser', comps.browser);
  assert.deepEqual([...fullPool.slots.map((s) => s.key)], allPersistent);

  // Explicit small cap still enforces deterministic LRU eviction while keeping DOM order stable.
  const bounded = new KeepAlivePool(3);
  bounded.touch('browser', comps.browser);
  bounded.touch('agents', comps.agents);
  bounded.touch('ide', comps.ide);
  bounded.touch('browser', comps.browser); // bump recency without reordering slots
  assert.deepEqual([...bounded.slots.map((s) => s.key)], ['browser', 'agents', 'ide']);
  bounded.touch('aws', comps.aws); // evicts LRU ('agents')
  assert.equal(bounded.slots.length, 3);
  assert.equal(bounded.has('agents'), false);
  assert.equal(bounded.has('browser'), true);
  assert.equal(bounded.has('ide'), true);
  assert.equal(bounded.has('aws'), true);

  fullPool.clear();
  assert.equal(fullPool.slots.length, 0);
});

test('useOwnRouteParts latches module route segments while hidden and updates immediately on return', () => {
  const preEffects: (() => void)[] = [];
  const fakeEffect = Object.assign(
    (fn: () => void) => { fn(); },
    {
      pre: (fn: () => void) => {
        preEffects.push(fn);
        fn();
      },
      root: (fn: () => void) => {
        fn();
        return () => {};
      },
    },
  );
  const { matchesModuleParts, useOwnRouteParts } = loadSource(
    new URL('../src/lib/pageActive.svelte.ts', import.meta.url),
    { svelte: { getContext: () => undefined, setContext() {}, untrack: <T>(fn: () => T) => fn() } },
    { $effect: fakeEffect },
    { relative: true },
  ) as {
    matchesModuleParts(module: string, parts: readonly string[]): boolean;
    useOwnRouteParts(module: string, getParts: () => readonly string[], isActive?: () => boolean): () => readonly string[];
  };

  assert.equal(matchesModuleParts('browser', ['browser?url=foo']), true);
  assert.equal(matchesModuleParts('agents', []), true);
  assert.equal(matchesModuleParts('aws', ['agents', 's1']), false);

  let currentParts: readonly string[] = ['aws', 'acct-1', 's3', 'my-bucket'];
  let active = true;
  const parts = useOwnRouteParts('aws', () => currentParts, () => active);
  assert.deepEqual(parts(), ['aws', 'acct-1', 's3', 'my-bucket']);

  // Leaving AWS for Agents: latched segments stay on the open S3 bucket.
  active = false;
  currentParts = ['agents', 'sess-9'];
  for (const fn of preEffects) fn();
  assert.deepEqual(parts(), ['aws', 'acct-1', 's3', 'my-bucket']);

  // Returning to AWS on a new sub-route updates immediately.
  active = true;
  currentParts = ['aws', 'acct-1', 'logs', '/aws/lambda/fn'];
  for (const fn of preEffects) fn();
  assert.deepEqual(parts(), ['aws', 'acct-1', 'logs', '/aws/lambda/fn']);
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
