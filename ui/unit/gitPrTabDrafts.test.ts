import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import * as tabs from '../src/modules/git/prTabs.ts';

/** What the store imports; `get` answers its one read, the open count. */
function imports(get: (url: string) => Promise<unknown> = () => Promise.reject(new Error('unexpected read'))) {
  const kept = new Map<string, unknown>();
  return {
    './prTabs': tabs, '../../lib/prSelection': { bindPullRequestSelection() {} },
    '../../lib/api/client': { api: { bg: { get } } },
    './pr-cache': {
      prListKey: (...parts: unknown[]) => parts.join('|'),
      prListCache: {
        get: (k: string) => (kept.has(k) ? { value: kept.get(k) } : undefined),
        set: (k: string, v: unknown) => void kept.set(k, v),
      },
    },
  };
}

function setup() {
  const { prWorkspace: store } = loadSource(new URL('../src/modules/git/prWorkspaceStore.svelte.ts', import.meta.url), imports());
  const closed: number[] = [];
  const off = store.bindEditor('r', { dirty: (n: number) => n === 1, close: (n: number) => closed.push(n) });
  store.open('r', 1);
  return { store, closed, off };
}

test('the Git close shortcut consults the mounted PR editor before removing a dirty tab', () => {
  const { store, closed, off } = setup();
  const close = () => store.requestClose('r', 1);
  close();
  assert.deepEqual(closed, [1]);
  assert.equal(store.tabs('r').active, 1, 'cancel keeps the tab');
  off();
  close();
  assert.equal(store.tabs('r').active, null);
});

test('automatic tab eviction skips draft PRs on multi-open and deep links', () => {
  const { store } = setup();
  store.openMany('r', Array.from({ length: 11 }, (_, i) => i + 2));
  store.reveal('r', 13);
  assert.equal(store.tabs('r').open.length, 12);
  assert.ok(store.tabs('r').open.includes(1));
  assert.equal(store.tabs('r').active, 13);
  store.openMany('r', [14, 15]);
  assert.ok(store.tabs('r').open.includes(1));
  assert.equal(store.tabs('r').active, 14);
});

/** The store as it starts with `saved` in localStorage. */
function restored(saved: unknown) {
  let text = JSON.stringify(saved);
  const { prWorkspace: store } = loadSource(new URL('../src/modules/git/prWorkspaceStore.svelte.ts', import.meta.url), {
    ...imports(),
    '../../lib/safeJson': { safeJsonParseObject: (t: string | null, d: unknown) => (t ? JSON.parse(t) : d) },
  }, { localStorage: { getItem: () => text, setItem: (_k: string, v: string) => { text = v; } } });
  return { store, saved: () => JSON.parse(text) };
}

test('tabs saved before the table existed keep their pull requests and open on the table', () => {
  const { store } = restored({ r: { open: [5, 7], active: 7 } });
  assert.equal(store.front('r'), null);
  assert.deepEqual([...store.tabs('r').open], [5, 7]);
  assert.equal(store.tabs('r').active, 7);
  store.activate('r', 7);
  assert.equal(store.front('r'), 7, 'the tab already in front can be shown');
});

test('the pull request on screen survives a reload; going back to the table does too, with its tabs', () => {
  const first = restored({});
  first.store.open('r', 5);
  assert.equal(first.store.front('r'), 5);
  const again = restored(first.saved());
  assert.equal(again.store.front('r'), 5);
  again.store.showTable('r');
  assert.equal(again.store.front('r'), null);
  const table = restored(again.saved());
  assert.equal(table.store.front('r'), null);
  assert.deepEqual([...table.store.tabs('r').open], [5]);
});

test('a background open leaves the table on screen; closing the last tab returns to it', () => {
  const { store } = setup();
  store.showTable('r');
  store.open('r', 2, true);
  assert.equal(store.front('r'), null);
  store.openMany('r', [2, 3]);
  assert.equal(store.front('r'), 2);
  store.close('r', 2);
  assert.equal(store.front('r'), 3);
  store.closeAll('r');
  assert.equal(store.front('r'), null);
});

test('the open count is read once per repository, and stays absent when it is not known', async () => {
  const urls: string[] = [];
  const answers: Record<string, () => Promise<unknown>> = {
    few: async () => ({ items: [{}, {}], has_more: false }),
    many: async () => ({ items: [{}], has_more: true }),
    down: async () => { throw new Error('forge unreachable'); },
  };
  const { prWorkspace: store } = loadSource(new URL('../src/modules/git/prWorkspaceStore.svelte.ts', import.meta.url), imports((url) => {
    urls.push(url);
    return answers[url.split('/')[2]]();
  }));
  for (const repo of ['few', 'many', 'down', 'few', 'down']) await store.readOpenCount(repo);
  assert.equal(store.openCount.few, 2);
  assert.equal(store.openCount.many, undefined, 'one page of many is not the count');
  assert.equal(store.openCount.down, undefined);
  assert.equal(urls.length, 3, 'one read per repository');
});
