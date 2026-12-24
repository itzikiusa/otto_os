// The Vault's one find field: titles first, then notes by their text, and when
// Enter may create a note.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';

const file = (p: string) => new URL(`../src/modules/vault/${p}`, import.meta.url);
const key = (k: string, more: Record<string, unknown> = {}) => ({ key: k, shiftKey: false, preventDefault() {}, ...more });

function find(over: Record<string, unknown> = {}) {
  const created: string[] = [];
  const opened: [string, unknown][] = [];
  const vault: Record<string, any> = {
    current: { id: 1 }, wsId: 'A', lookupGeneration: 1, switcherOpen: true, notePath: null, noteOpenError: null,
    searchQuery: '', leftMode: 'files', listRevealSeq: 0, searchFocusSeq: 0, searches: 0,
    async open(path: string, opts?: unknown) { opened.push([path, opts]); vault.notePath = path; },
    createNote(path: string) { created.push(path); },
    async runSearch() { vault.searches++; },
  };
  const state = componentFunctions(file('Switcher.svelte'),
    ['setOpenError', 'close', 'pick', 'openText', 'keepAsList', 'createFromQuery', 'refreshText', 'onKey'], {
      vault, query: 'token', hits: [], sel: 0, loading: false, lookupError: '', resolvedQuery: 'token',
      textRows: [], textHits: [], textFor: 'token', textMore: false, textError: '', textPending: false, filtered: false, MAX_TEXT: 20,
      openError: null, announce() {}, recentSearches: [], recordRecentSearch: (r: string[], q: string) => [q, ...r], extractSearchMatchText: () => 'token refresh',
      loadErrorText: (e: Error) => e.message, ...over,
    });
  return { state, vault, created, opened };
}

test('the arrows run from the titles into the text results; Enter opens at the match', async () => {
  const { state, opened } = find({ hits: [{ path: 'token.md', title: 'Token' }], textRows: [{ path: 'login.md', title: 'Login', snippet: '‹token›' }] });
  state.onKey(key('ArrowDown'));
  state.onKey(key('ArrowDown'));
  assert.equal(state.sel, 1, 'stops at the last row');
  state.onKey(key('Enter', { metaKey: true }));
  await Promise.resolve();
  assert.deepEqual(JSON.parse(JSON.stringify(opened)), [['login.md', { newTab: true, matchText: 'token refresh' }]]);
  assert.deepEqual(JSON.parse(JSON.stringify(state.recentSearches)), ['token']);
});

test('Enter never creates while text matches, is pending, or an operator filters', () => {
  for (const over of [
    { textRows: [{ path: 'login.md', title: 'Login', snippet: '' }] },
    { textPending: true },
    { filtered: true },
  ]) {
    const { state, created } = find(over);
    state.onKey(key('Enter'));
    assert.deepEqual(created, [], JSON.stringify(over));
  }
  const none = find();
  none.state.onKey(key('Enter'));
  assert.deepEqual(none.created, ['token.md']);
  const asked = find({ textRows: [{ path: 'login.md', title: 'Login', snippet: '' }] });
  asked.state.onKey(key('Enter', { shiftKey: true }));
  assert.deepEqual(asked.created, ['token.md'], 'Shift+Enter always creates');
});

test('a late text answer for another query or vault is dropped; a failure is shown', async () => {
  const late = deferred<unknown[]>();
  const { state, vault } = find({ textFor: null, vaultSearch: () => late.promise });
  const running = state.refreshText('token');
  vault.current = { id: 2 };
  late.resolve([{ path: 'other.md' }]);
  await running;
  assert.deepEqual([state.textHits.length, state.textFor], [0, null]);

  const failed = find({ textFor: null, vaultSearch: async () => { throw new Error('Offline'); } });
  await failed.state.refreshText('token');
  assert.deepEqual([failed.state.textError, failed.state.textFor], ['Offline', 'token']);
});

test('"more" is claimed only when an extra row came back', async () => {
  const rows = (n: number) => Array.from({ length: n }, (_, i) => ({ path: `${i}.md` }));
  for (const [n, shown, more] of [[20, 20, false], [21, 20, true]] as const) {
    const { state } = find({ vaultSearch: async () => rows(n) });
    await state.refreshText('token');
    assert.deepEqual([state.textHits.length, state.textMore], [shown, more]);
  }
});

test('keeping the results moves them into the list pane', () => {
  const { state, vault } = find({ query: ' tag:auth token ' });
  state.keepAsList();
  assert.deepEqual([vault.searchQuery, vault.leftMode, vault.listRevealSeq, vault.searchFocusSeq, vault.searches, vault.switcherOpen],
    ['tag:auth token', 'search', 1, 1, 1, false]);
});

test('recent searches: newest first, once each, eight at most, and a broken value is empty', () => {
  const m = new Map<string, string>();
  const load = () => loadSource(file('recentSearches.ts'), {
    '../../lib/storage': { lsGet: (k: string) => m.get(k) ?? null, lsSet: (k: string, v: string) => void m.set(k, v) },
  }, {}, { relative: true });
  const r = load();
  let recent: string[] = [];
  for (const q of ['a', 'b', ' a ', '', 'c', 'd', 'e', 'f', 'g', 'h', 'i']) recent = r.recordRecentSearch(recent, q);
  assert.deepEqual([...recent], ['i', 'h', 'g', 'f', 'e', 'd', 'c', 'a']);
  assert.deepEqual([...load().loadRecentSearches()], [...recent]);
  m.set('otto.vault.recentSearches', '{oops');
  assert.deepEqual([...load().loadRecentSearches()], []);
  assert.deepEqual([...r.clearRecentSearches()], []);
});

test('a snippet marks balanced matches and escapes everything else', () => {
  const { renderSnippet } = loadSource(file('searchSnippet.ts'), {}, {}, { relative: true });
  assert.equal(renderSnippet('a ‹token› <b>'), 'a <mark>token</mark> &lt;b&gt;');
  assert.equal(renderSnippet('stray › and ‹ open'), 'stray › and ‹ open');
});
