import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import * as tabs from '../src/modules/git/prTabs.ts';

function setup() {
  const { prWorkspace: store } = loadSource(new URL('../src/modules/git/prWorkspaceStore.svelte.ts', import.meta.url), {
    './prTabs': tabs, '../../lib/prSelection': { bindPullRequestSelection() {} },
  });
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
