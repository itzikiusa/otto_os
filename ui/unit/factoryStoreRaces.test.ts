// Factory store: a slower, older answer never lands last (latestOnly ticket
// + rev guard), events refetch only newer items, `deleted` drops the row.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource, deferred } from './sourceHarness.ts';
import * as model from '../src/modules/factory/factoryModel.ts';

function store(api: Record<string, unknown>, live: { fn?: (ev: Record<string, unknown>) => void } = {}) {
  return loadSource(new URL('../src/modules/factory/factoryStore.svelte.ts', import.meta.url), {
    '../../lib/live': { onLive: (_t: string[], fn: (ev: Record<string, unknown>) => void) => { live.fn = fn; return () => {}; } },
    '../../lib/api/factory': api,
    './factoryModel': model,
  }).factory;
}
const flush = async () => { for (let i = 0; i < 20; i++) await Promise.resolve(); };
const item = (id: string, rev: number, title = `t${rev}`) => ({ id, rev, title, workspace_id: 'w', state: 'running', updated_at: '2026-12-21T00:00:00Z' });

test('an item fetch that answers after a newer one cannot replace it', async () => {
  const pending: ReturnType<typeof deferred<unknown>>[] = [];
  const f = store({ getFactoryItem: () => { const d = deferred<unknown>(); pending.push(d); return d.promise; } });
  const first = f.loadItem('a');
  const second = f.loadItem('a');
  pending[1].resolve(item('a', 5, 'new'));
  await second;
  pending[0].resolve(item('a', 4, 'old'));
  await first;
  assert.equal(f.details.a.title, 'new');
});

test('a written detail with an older rev is ignored', () => {
  const f = store({});
  f.put(item('a', 7, 'seven'));
  f.put(item('a', 6, 'six'));
  assert.equal(f.details.a.title, 'seven');
});

test('a list answer for a workspace we left never lands', async () => {
  const pending: { ws: string; d: ReturnType<typeof deferred<unknown>> }[] = [];
  const f = store({ listFactoryItems: (ws: string) => { const d = deferred<unknown>(); pending.push({ ws, d }); return d.promise; } });
  const a = f.loadList('w1');
  const b = f.loadList('w2');
  pending[1].d.resolve({ items: [item('b', 1)] });
  await b;
  pending[0].d.resolve({ items: [item('a', 1)] });
  await a;
  assert.equal(f.listWs, 'w2');
  assert.deepEqual(f.items.map((r: { id: string }) => r.id), ['b']);
});

test('an item opened by link, with no list loaded, follows its events', async () => {
  let gets = 0;
  const live: { fn?: (ev: Record<string, unknown>) => void } = {};
  const f = store({ getFactoryItem: async () => item('a', ++gets) }, live);
  f.watch('a');
  await f.loadItem('a');
  live.fn!({ type: 'factory_item_updated', workspace_id: 'w', item_id: 'other', rev: 9, deleted: false });
  await flush();
  assert.equal(gets, 1, 'an item nobody opened is not read');
  live.fn!({ type: 'factory_item_updated', workspace_id: 'w', item_id: 'a', rev: 2, deleted: false });
  await flush();
  assert.equal(f.details.a.rev, 2);
  live.fn!({ type: 'factory_item_updated', workspace_id: 'w', item_id: 'a', rev: 3, deleted: true });
  assert.equal(f.details.a, undefined);
});

test('the item page follows the item it shows, and lets go of it when it leaves', async () => {
  const { flush: effects, initComponent, reactive } = await import('./componentInit.ts');
  const watched: string[] = [];
  const props = reactive({ id: 'a', onback() {} });
  const page = initComponent('modules/factory/FactoryItemPage.svelte', {
    props,
    imports: {
      'modules/factory/factoryStore.svelte': { factory: {
        details: {}, detailErrors: {}, gone: {}, slots: {}, loadItem: async () => null,
        watch: (id: string) => { watched.push(id); return () => { watched.splice(watched.indexOf(id), 1); }; },
      } },
      'lib/live': { liveQuery: () => ({ stop() {} }) },
    },
  });
  assert.deepEqual(watched, ['a']);
  props.id = 'b';
  effects();
  assert.deepEqual(watched, ['b'], 'the page went to another item');
  page.destroy();
  assert.deepEqual(watched, []);
});

test('the pull request state follows its Git host', async () => {
  const pr = { number: 7, url: 'https://git.test/o/r/pull/7', state: 'open' as const, title: 'T' };
  assert.equal(model.prStateOnHost(pr, { url: pr.url, state: 'merged' }), 'merged');
  assert.equal(model.prStateOnHost(pr, { url: pr.url, state: 'declined' }), 'closed');
  assert.equal(model.prStateOnHost(pr, { url: pr.url, state: 'open', draft: true }), 'draft');
  assert.equal(model.prStateOnHost({ ...pr, state: 'draft' }, { url: pr.url, state: 'open' }), 'draft', 'the host did not say');
  assert.equal(model.prStateOnHost(pr, { url: 'https://git.test/other/pull/7', state: 'merged' }), 'open', 'another repository');
  const { componentFunctions } = await import('./componentFunctions.ts');
  let answer: unknown = { url: pr.url, state: 'merged' };
  const s = componentFunctions(new URL('../src/modules/factory/ShipView.svelte', import.meta.url), ['readHost'], {
    live: [{ pr, repoId: 'r' }], onHost: {}, prStateOnHost: model.prStateOnHost,
    gitApi: { prs: { get: async (repo: string, n: number) => { assert.deepEqual([repo, n], ['r', 7]); if (!answer) throw new Error('rate limited'); return answer; } } },
  });
  assert.equal(await s.readHost(), true);
  assert.equal(s.onHost[pr.url], 'merged');
  answer = null;
  assert.equal(await s.readHost(), false, 'a failure backs the poll off');
  assert.equal(s.onHost[pr.url], 'merged');
});

test('events: an already-held rev is skipped, a newer one refetches, deleted drops the row', async () => {
  let gets = 0;
  const live: { fn?: (ev: Record<string, unknown>) => void } = {};
  const f = store({ listFactoryItems: async () => ({ items: [item('a', 3)] }), getFactoryItem: async () => { gets++; return item('a', 4); } }, live);
  await f.loadList('w');
  f.put(item('a', 3));
  live.fn!({ type: 'factory_item_updated', workspace_id: 'w', item_id: 'a', rev: 3, deleted: false });
  await flush();
  assert.equal(gets, 0);
  live.fn!({ type: 'factory_item_updated', workspace_id: 'w', item_id: 'a', rev: 4, deleted: false });
  await flush();
  assert.equal(gets, 1);
  assert.equal(f.items[0].rev, 4);
  live.fn!({ type: 'factory_item_updated', workspace_id: 'w', item_id: 'a', rev: 5, deleted: true });
  assert.equal(f.items.length, 0);
  assert.equal(f.details.a, undefined);
});

test('an item a page shows is followed with no queue loaded, and in another workspace than the queue’s', async () => {
  let rev = 1;
  const live: { fn?: (ev: Record<string, unknown>) => void } = {};
  const f = store({ listFactoryItems: async () => ({ items: [] }), getFactoryItem: async (id: string) => item(id, rev) }, live);
  const changed = async (): Promise<void> => {
    rev += 1;
    live.fn!({ type: 'factory_item_updated', workspace_id: 'w', item_id: 'a', rev, deleted: false });
    await flush();
  };
  const leave = f.watch('a');
  await f.loadItem('a');
  await changed();
  assert.equal(f.details.a.rev, 2, 'no queue was ever loaded');
  await f.loadList('elsewhere');
  await changed();
  assert.equal(f.details.a.rev, 3, 'the queue shows another workspace');
  assert.deepEqual(f.items, [], 'its row does not enter that queue');
  leave();
  leave();
  await changed();
  assert.equal(f.details.a.rev, 3, 'nobody looks at it any more');
});
