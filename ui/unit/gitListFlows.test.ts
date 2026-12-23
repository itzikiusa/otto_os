import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, mkdtempSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import { pathToFileURL } from 'node:url';
import { parse, compile } from 'svelte/compiler';
import { importRunes, svelteClient } from './runesHarness.ts';
import { loadSource, deferred } from './sourceHarness.ts';
import * as query from '../src/modules/git/pr-query.ts';
import * as checks from '../src/modules/git/prChecksCache.ts';
import * as cache from '../src/modules/git/pr-cache.ts';
import { latestOnly } from '../src/lib/latest.ts';

const git = new URL('../src/modules/git/', import.meta.url);
function componentAst(name: string) {
  const path = new URL(name + '.svelte', git);
  const source = readFileSync(path, 'utf8');
  return { source, tree: parse(source, { modern: true }) };
}
const runtime = await svelteClient();
const dir = mkdtempSync(join(tmpdir(), 'git-lists-'));
const noop = () => {};
const settle = async () => { await new Promise(resolve => setImmediate(resolve)); runtime.flushSync(); };
const prefs = loadSource(new URL('pr-list-prefs.ts', git), { './pr-query': query });
const { mapLimit } = loadSource(new URL('../src/lib/poll.ts', import.meta.url), { './api/lane': {} });

// Compile the actual list scripts as rune modules. Use real client effects for
// request ownership and filtering, and the server renderer for the controls.
async function list(name: string, expose: string) {
  const { source, tree } = componentAst(name);
  const script = tree.instance!.content.body.filter(n => n.type !== 'ImportDeclaration')
    .map(n => {
      const { start, end } = n as typeof n & { start: number; end: number };
      return source.slice(start, end);
    }).join('\n').replace('$props()', '$state(props)');
  const fixtures = {
    ...prefs, writePrefs: noop, ...query, ...checks, ...cache, latestOnly, mapLimit, loadErrorText: String, ApiError: Error, needsYou: () => false,
    viewport: { isPhone: true }, gitBridge: { stashCount: {} }, myGitHandles: { load: noop, handles: new Set() },
    ListSelection: class { stop() {} prune() {} }, PrStatsLoader: class { dispose() {} }, PrChecksQueue: class { kick() {} dispose() {} },
    usePageActive: () => () => true, pollWhileVisible: () => ({ stop: noop }), syncPollerWithPageActive: () => noop,
    window: { addEventListener: noop, removeEventListener: noop }, useSideLists: noop,
    prWorkspace: { setOpenCount: noop },
  };
  const path = join(dir, name + '.ts');
  writeFileSync(path, `import { untrack } from 'svelte';
    export function create(props, { api, ${Object.keys(fixtures)} }) { ${script}
    return { ${expose} }; }`);
  const { create } = await importRunes<{ create: (...args: any[]) => any }>(pathToFileURL(path));
  return (get: (...args: any[]) => any, overrides = {}, props = {}) => {
    let view: any;
    const stop = runtime.effectRoot(() => {
      view = create({ repoId: 'repo', ...props }, { ...fixtures, api: { get, bg: { get } }, ...overrides });
    });
    runtime.flushSync();
    return { view, stop };
  };
}

const queue = await list('PrList', `loadMore, refresh, setPrefs, get prs() { return prs }, get visible() { return visible },
  get more() { return hasMore }, patch(p) { patch = p }, check: loadCi, retryCi`);
const browser = await list('StashBrowser', `loadList, select, search(q) { filter = q }, get current() { return current?.sha },
  openCurrent() { phoneOpen = true }, get open() { return phoneOpen }, get error() { return listError }`);
const row = (number: number, head_sha = 'abc') => ({ number, head_sha, title: '', author: '', source_branch: '', target_branch: '', state: 'open' });

test('cached page revalidation never loses a page loaded before it settles', async t => {
  const pending = deferred<any>();
  const store = new cache.SwrCache<any>(4, 0);
  store.set(cache.prListKey('repo', 'open', 1), { items: [row(1)], has_more: true });
  const { view, stop } = queue((url: string) => url.includes('&page=1&') ? pending.promise :
    Promise.resolve({ items: [row(2)], has_more: false }), { prListCache: store });
  t.after(stop);
  await view.loadMore();
  pending.resolve({ items: [row(3)], has_more: true });
  await settle();
  assert.deepEqual(view.prs.map((p: any) => p.number), [3, 2]);
  assert.equal(view.more, false);
});

test('a detail patch cannot replay its old head over a new page', async t => {
  const { view, stop } = queue(async () => ({ items: [row(1, 'new')], has_more: false }), { prListCache: new cache.SwrCache(4) });
  t.after(stop);
  await settle();
  view.patch({ ...row(1, 'old'), ci_status: 'success' });
  runtime.flushSync();
  assert.equal(view.prs[0].head_sha, 'old');
  await view.refresh(true);
  await settle();
  assert.equal(view.prs[0].head_sha, 'new');
  assert.equal(view.prs[0].ci_status, undefined);
});

const stash = (sha: string) => ({ sha, ref: 'stash@{0}', message: sha });
test('filtering to a different stash changes the action target and dropping the last match closes phone detail', async t => {
  let rows = [stash('one'), stash('two'), ...Array.from({ length: 7 }, (_, i) => stash('other-' + i))];
  const { view, stop } = browser(async (url: string) => url.endsWith('/stashes') ? rows : { files: [] });
  t.after(stop);
  await settle();
  view.search('two');
  await settle();
  assert.equal(view.current, 'two');
  view.openCurrent();
  rows = rows.filter(s => s.sha !== 'two');
  await view.loadList();
  await settle();
  assert.equal(view.current, undefined);
  assert.equal(view.open, false);
  view.search('');
  await settle();
  assert.equal(view.current, 'one');
});

test('failed opening from a phone deep link reveals the stash list Retry', async t => {
  const { view, stop } = browser(async () => { throw Error('offline'); }, {}, { initialSha: 'one' });
  t.after(stop);
  await settle();
  assert.equal(view.error, 'Error: offline');
  assert.equal(view.open, false);
});

test('late post-drop list cannot erase a restored stash after Undo', async t => {
  const slow = deferred<any>();
  let initial = true;
  const { view, stop } = browser(async (url: string) => {
    if (!url.endsWith('/stashes')) return { files: [] };
    if (initial) { initial = false; return slow.promise; }
    return [stash('restored')];
  });
  t.after(stop);
  await view.loadList('restored');
  slow.resolve([]);
  await settle();
  assert.equal(view.current, 'restored');
});

// Render the list content with preloaded data. Children are inert here.
async function renderList(name: string, data: Record<string, unknown>) {
  const { source, tree } = componentAst(name);
  const pane = tree.fragment.nodes.find(n => n.type === 'Component');
  if (pane?.type !== 'Component') throw Error('Expected list root');
  const content = pane.fragment.nodes.filter(n => n.type !== 'SnippetBlock').map(n => source.slice(n.start, n.end)).join('');
  const body = `<script lang="ts">let { ${Object.keys(data)} } = $props();
    const EmptyState = () => {}, LoadState = () => {};</script>${content}`;
  const js = compile(body, { filename: name + '.svelte', generate: 'server' }).js.code.replace(
    /from '([^']+)'/g, (_, spec) => `from '${import.meta.resolve(spec)}'`);
  const component = await import('data:text/javascript;base64,' + Buffer.from(js).toString('base64'));
  const { render } = await import(import.meta.resolve('svelte/server'));
  return render(component.default, { props: data }).body as string;
}

test('empty nonterminal GitHub merged pages still offer Load more', async () => {
  const data = { prs: [], groups: [], review: false, refreshError: '', effState: 'merged', hasMore: true, filtering: false,
    loadingMore: false, moreError: '', visible: [], query: '', activeFilterCount: 0, ciBusy: false, ciBatch: [], ciMissing: [], ciFailed: [] };
  assert.match(await renderList('PrList', data), /Load more/);
  assert.doesNotMatch(await renderList('PrList', { ...data, hasMore: false }), /Load more/);
});

test('after a drop from nine to eight stashes an active search remains clearable', async () => {
  const data = { phone: false, phoneOpen: false, stashes: Array(8), listLoading: false, listError: '', current: null };
  assert.match(await renderList('StashBrowser', { ...data, filter: 'gone' }), /Filter stashes/);
  assert.doesNotMatch(await renderList('StashBrowser', { ...data, filter: '' }), /Filter stashes/);
});

test('CI filter can resolve missing list states on demand in bounded batches, including retries', async t => {
  const items = Array.from({ length: 20 }, (_, i) => row(i+1));
  let active = 0, peak = 0, reads = 0, offline = true;
  const { view, stop } = queue(async (url: string) => {
    if (!url.endsWith('/checks')) return { items, has_more: false };
    reads++;
    peak = Math.max(peak, ++active);
    await new Promise(resolve => setImmediate(resolve));
    active--;
    if (offline && url.endsWith('/1/checks')) throw Error('offline');
    return { ci: { state: url.endsWith('/2/checks') || url.endsWith('/1/checks') ? 'failure' : 'none' } };
  }, { prListCache: new cache.SwrCache(4) });
  t.after(stop);
  await settle();
  view.setPrefs({ ci: 'failing' });
  await settle();
  assert.equal(reads, 0);
  await view.check();
  await settle();
  assert.deepEqual(view.visible.map((p: any) => p.number), [2]);
  assert.equal(reads, 8);
  assert.equal(peak, 2);
  offline = false;
  for (let i = 0; i < 2; i++) { await view.check(); await settle(); }
  await view.retryCi();
  await settle();
  assert.equal(reads, 21);
  assert.deepEqual(view.visible.map((p: any) => p.number), [1, 2]);
});

test('switching queues cancels the old CI batch even for the same PR number', async t => {
  const pending = deferred<any>();
  let reads = 0;
  const { view, stop } = queue(async (url: string) => {
    if (url.endsWith('/checks')) { reads++; return pending.promise; }
    return { items: [row(11), row(12), row(13)], has_more: false };
  }, { prListCache: new cache.SwrCache(4) });
  t.after(stop);
  await settle();
  view.setPrefs({ ci: 'failing' });
  await settle();
  const check = view.check();
  view.setPrefs({ state: 'merged' });
  await settle();
  pending.resolve({ ci: { state: 'failure' } });
  await check;
  await settle();
  assert.equal(reads, 2);
  assert.equal(view.visible.length, 0);
});

test('a closed detail leaves the open queue and its cache without losing later pages', async t => {
  const store = new cache.SwrCache<any>(4);
  const { view, stop } = queue(async (url: string) => {
    if (url.includes('page=2')) return { items: [row(2)], has_more: false };
    if (url.includes('fresh=true')) return { items: [row(3)], has_more: true };
    return { items: [row(1)], has_more: true };
  }, { prListCache: store });
  t.after(stop);
  await settle();
  await view.loadMore();
  view.patch({ ...row(1), state: 'declined' });
  runtime.flushSync();
  assert.deepEqual(view.prs.map((p: any) => p.number), [2]);
  assert.equal(store.get(cache.prListKey('repo', 'open', 1))?.value.items.length, 0);
  await view.refresh(true);
  assert.deepEqual(view.prs.map((p: any) => p.number), [3, 2]);
});

test('review completed in detail clears the review request in the open list', async t => {
  const { view, stop } = queue(async () => ({ items: [{ ...row(1), asks_me: true }], has_more: false }), { prListCache: new cache.SwrCache(4) });
  t.after(stop);
  await settle();
  view.patch({ ...row(1), asks_me: false, review: { status: 'approved', approvals: 1 } });
  runtime.flushSync();
  assert.equal(view.prs[0].asks_me, false);
});

test('stale empty all-states cache cannot unmount the list while page one revalidates', async t => {
  const pending = deferred<any>();
  const store = new cache.SwrCache<any>(4, 0);
  store.set(cache.prListKey('repo', 'all', 1), { items: [], has_more: false });
  let emptied = 0;
  const { view, stop } = queue(() => pending.promise, { prListCache: store, readPrefs: () => ({ ...prefs.DEFAULT_PREFS, state: 'all' }) },
    { onempty: () => emptied++ });
  t.after(stop);
  assert.equal(emptied, 0);
  pending.resolve({ items: [row(42)], has_more: false });
  await settle();
  assert.equal(emptied, 0);
  assert.equal(view.prs[0].number, 42);
});

test('a moving PR head invalidates the in-flight list CI probe even when its number stays the same', async t => {
  const pending = deferred<any>();
  const { view, stop } = queue(async (url: string) => url.endsWith('/checks') ? pending.promise :
    { items: [row(1, 'old')], has_more: false }, { prListCache: new cache.SwrCache(4) });
  t.after(stop);
  await settle();
  view.setPrefs({ ci: 'failing' });
  await settle();
  const check = view.check();
  view.patch(row(1, 'new'));
  runtime.flushSync();
  pending.resolve({ ci: { state: 'failure' } });
  await check;
  await settle();
  assert.equal(view.prs[0].head_sha, 'new');
  assert.equal(view.visible.length, 0);
});
