// A story, its sections and the list follow changes made elsewhere without a
// loading state (audit C 4 to 11). The page's one sync calls `syncOpen`.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';
import { savedChange, withHeld } from '../src/lib/heldRow.ts';

const src = (file: string) => new URL(`../src/lib/${file}`, import.meta.url);
const poll = loadSource(src('poll.ts'), { './api/lane': { inLane: (_: string, fn: () => unknown) => fn(), tagSignal() {} } });
const { LiveRegistry, ...live0 } = loadSource(src('live.ts'), { './poll': poll });
const { cueSource } = loadSource(src('liveCues.ts'), { './live': { LiveRegistry, ...live0 } });
const { syncResource } = loadSource(src('resourceSync.ts'), { './live': { LiveRegistry, ...live0 }, './api/origin': { CLIENT_ORIGIN: 'me' }, './api/lane': { inLane: (_: string, fn: () => unknown) => fn() } });

const detail = (id: string, title = id) => ({ story: { id, title, workspace_id: 'ws' }, source: { body_md: id } });
class ApiError extends Error { status: number; constructor(status: number) { super(String(status)); this.status = status; } }

function fixture(get: (url: string) => unknown) {
  const reads: string[] = [];
  const { product } = loadSource(new URL('../src/lib/stores/product.svelte.ts', import.meta.url), {
    '../api/client': { api: { get: async (url: string) => { reads.push(url); return get(url); } }, ApiError },
    '../loadError': { loadErrorText: String },
    './workspace.svelte': { ws: { currentId: 'ws' } }, '../lazyModule': { announceModule() {} }, '../labels': { NO_WORKSPACE: 'x' },
  });
  product.selectedId = 'A';
  product.detail = detail('A');
  product.stories = [detail('A').story];
  return { product, reads };
}

test('a change elsewhere re-reads the list, the open story and the open tab with no loading state', async () => {
  const { product } = fixture((url) => {
    assert.equal(product.loadingStories, false);
    assert.equal(product.loadingDetail, false);
    return url.endsWith('/product/stories') ? [detail('A', 'renamed').story, detail('B').story] : detail('A', 'renamed');
  });
  let tab = 0;
  const off = product.onSync(() => { tab++; });
  await product.syncOpen();
  assert.equal(product.stories.length, 2);
  assert.equal(product.detail.story.title, 'renamed');
  assert.equal(tab, 1);
  off();
  await product.syncOpen();
  assert.equal(tab, 1, 'a closed tab reads nothing');
});

test('an unchanged story keeps its identity, so nothing on the page runs again', async () => {
  const { product } = fixture((url) => (url.endsWith('/product/stories') ? [detail('A').story] : detail('A')));
  const { detail: shown, stories } = product;
  await product.syncOpen();
  assert.equal(product.detail, shown);
  assert.equal(product.stories, stories);
});

test('a failed background read keeps the last data and raises no error', async () => {
  const { product } = fixture(() => { throw new ApiError(500); });
  let tab = 0;
  product.onSync(() => { tab++; });
  assert.equal((await product.syncOpen()).deleted, false);
  assert.equal(product.stories.length, 1);
  assert.equal(product.error, null);
  assert.equal(product.detailError, null);
  assert.equal(product.detail.story.id, 'A');
  assert.equal(tab, 1);
});

test('a story deleted elsewhere is reported, and its row leaves the list', async () => {
  const { product } = fixture((url) => { if (url.endsWith('/product/stories')) return []; throw new ApiError(404); });
  assert.equal((await product.syncOpen()).deleted, true);
  assert.equal(product.stories.length, 0);
  assert.equal(product.selectedId, 'A', 'the page decides where to go');
});

test('a background read waits for the load a person started instead of replacing it', async () => {
  const first = deferred<unknown>();
  let n = 0;
  const { product } = fixture((url) => (url.endsWith('/notes') ? (++n === 1 ? first.promise : [{ id: 'n2' }]) : detail('A')));
  const mine = product.loadNotes();
  const quiet = product.loadNotes(true);
  await Promise.resolve();
  assert.equal(n, 1);
  assert.equal(product.loadingNotes, true);
  first.resolve([{ id: 'n1' }]);
  await mine;
  assert.equal(product.notes[0].id, 'n1');
  await quiet;
  assert.equal(product.notes[0].id, 'n2');
  assert.equal(product.loadingNotes, false);
});

test('an own edit that lands during a background read is not undone by it', async () => {
  const slow = deferred<unknown>();
  let n = 0;
  const { product } = fixture((url) => (url.endsWith('/product/stories') ? [] : ++n === 1 ? slow.promise : detail('A', 'mine')));
  const sync = product.syncOpen();
  await new Promise((r) => setTimeout(r));
  product.detail = detail('A', 'mine');
  slow.resolve(detail('A', 'older'));
  await sync;
  assert.equal(product.detail.story.title, 'mine');
});

test('transcripts: the page on screen is re-read in place, and a search keeps its rows', async () => {
  const { product, reads } = fixture((url) => (url.includes('/transcripts') ? { items: [{ id: 't2' }, { id: 't1' }], next_cursor: null } : detail('A')));
  await product.loadTranscripts('c1');
  await product.syncTranscripts();
  assert.match(reads.at(-1)!, /cursor=c1/);
  assert.equal(product.transcripts.map((t: { id: string }) => t.id).join(), 't2,t1');
  product.transcriptPageBeforeSearch = product.transcripts;
  product.transcripts = [{ id: 'hit' }];
  await product.syncTranscripts();
  assert.equal(product.transcripts[0].id, 'hit');
});

test('product_changed counts as a story cue, also after a reconnect and from a hidden page', async () => {
  const live = new LiveRegistry();
  let reads = 0, active = true;
  const sync = syncResource({
    kinds: ['product_story'], source: cueSource({ product_changed: 'product_story' }, live),
    refetch: () => { reads++; }, debounceMs: 5, resyncSpreadMs: 0, active: () => active,
  });
  const settle = () => new Promise((r) => setTimeout(r, 25));
  live.dispatch({ type: 'product_changed', story_id: 'A', section: 'analysis', status: 'done' });
  live.dispatch({ type: 'resource_changed', kind: 'product_story', op: 'updated' });
  await settle();
  assert.equal(reads, 1, 'one read for a burst');
  live.resync();
  await settle();
  assert.equal(reads, 2);
  active = false;
  live.dispatch({ type: 'product_changed', story_id: 'A', section: 'plan', status: 'done' });
  await settle();
  assert.equal(reads, 2, 'a hidden page reads nothing');
  active = true;
  sync.resume();
  await settle();
  assert.equal(reads, 3);
  sync.stop();
  live.dispatch({ type: 'product_changed', story_id: 'A', section: 'plan', status: 'done' });
  await settle();
  assert.equal(reads, 3);
});

test('a row being edited stays in its place when it is deleted elsewhere', () => {
  const a = { id: 'a', body: '1' }, b = { id: 'b', body: '2' }, c = { id: 'c', body: '3' };
  assert.deepEqual(withHeld([a, c], [b], [a, b, c]), [a, b, c]);
  assert.deepEqual(withHeld([c], [b], [a, b, c]), [b, c]);
  assert.deepEqual(withHeld([a, b, c], [b], [a, b, c]), [a, b, c]);
  const text = (r: { body: string }) => r.body;
  assert.equal(savedChange([a, b], b, text), null);
  assert.equal(savedChange([a, { ...b, body: 'x' }], b, text), 'changed');
  assert.equal(savedChange([a], b, text), 'deleted');
  assert.equal(savedChange([a], null, text), null);
});
