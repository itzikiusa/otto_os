import assert from 'node:assert/strict';
import { test } from 'node:test';
import { loadSource } from './sourceHarness.ts';
import { historyOrder } from '../src/modules/threads/historyPosition.ts';
import { readInboxView, rememberInbox } from '../src/modules/threads/threadInboxState.ts';

test('identical session ids in separate workspaces, daemon origins, windows and accounts keep separate views', () => {
  let host = 'https://first.example';
  const auth = { me: { id: 'jane' } };
  const win = { windowId: 'main' };
  const { historyBrowseState, threadInboxScope } = loadSource(
    new URL('../src/modules/threads/historyBrowseState.svelte.ts', import.meta.url),
    { '../../lib/api/client': { daemonOrigin: () => host }, '../../lib/stores/auth.svelte': { auth }, '../../lib/win': win },
  );
  const view = historyBrowseState('one');
  view.selected = 'same';
  view.search = 'one';
  view.scroll = 920;
  view.archivePages = 2;
  view.cursors = [{ before_at: '2026-12-01', before_id: 'same' }];
  const first = threadInboxScope('one');
  const second = threadInboxScope('two');
  assert.notEqual(first, second);
  let cache = rememberInbox(undefined, first, readInboxView({
    paneIds: ['same', 'other'], focusedSessionId: 'same', layoutMode: 'split',
    sidebarSearch: 'one', projectFilters: ['foo'], historyExpanded: true,
  }));
  cache = rememberInbox(cache, second, readInboxView({ paneIds: ['same'], sidebarSearch: 'two' }));
  assert.deepEqual(cache.views[first].paneIds, ['same', 'other']);
  assert.equal(cache.views[first].focusedSessionId, 'same');
  assert.equal(cache.views[first].layoutMode, 'split');
  assert.equal(cache.views[first].historyExpanded, true);
  assert.deepEqual(cache.views[second].projectFilters, []);
  assert.equal(cache.views[second].sidebarSearch, 'two');
  assert.equal(historyBrowseState('two').selected, null);
  win.windowId = 'another';
  assert.equal(historyBrowseState('one').search, '');
  win.windowId = 'main';
  host = 'https://second.example';
  assert.equal(historyBrowseState('one').scroll, 0);
  host = 'https://first.example';
  auth.me.id = 'guest';
  assert.equal(historyBrowseState('one').cursors.length, 0);
  auth.me.id = 'jane';
  assert.equal(historyBrowseState('one'), view);
  assert.equal(view.archivePages, 2);
  assert.equal(view.scroll, 920);
});

test('focused history order survives a refresh while titles, arrivals and removals stay live', () => {
  const order = historyOrder();
  const row = (id: string, title = id) => ({ session: { id, title } });
  const changed = [row('new'), row('b', 'renamed'), row('a')];
  order('query', [row('a'), row('b'), row('c')], false);
  assert.deepEqual(order('query', changed, true), [row('a'), row('b', 'renamed'), row('new')]);
  assert.deepEqual(order('other query', changed, true), changed);
});

test('an invalid saved focus falls back to an existing pane and cannot exceed four panes', () => {
  const view = readInboxView({ paneIds: ['a', 'a', 'b', 'c', 'd', 'e'], focusedSessionId: 'gone' });
  assert.deepEqual(view.paneIds, ['a', 'b', 'c', 'd']);
  assert.equal(view.focusedSessionId, 'a');
  assert.equal(readInboxView().focusedSessionId, null);
});
