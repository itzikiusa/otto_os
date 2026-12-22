import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';

function fixture() {
  const calls: { method: string; path: string; result: ReturnType<typeof deferred<any>> }[] = [];
  const request = (method: string) => (path: string) => {
    const result = deferred<any>(); calls.push({ method, path, result }); return result.promise;
  };
  const get = request('GET');
  const { loops } = loadSource(new URL('../src/lib/stores/loops.svelte.ts', import.meta.url), {
    '../api/client': { api: { get, del: request('DELETE'), bg: { get }, post: request('POST'), patch: request('PATCH') } },
    '../loadError': { loadErrorText: String }, '../live': { liveQuery() {} },
    '../lazyModule': { announceModule() {} },
  });
  return { loops, calls };
}
const settle = () => new Promise<void>((resolve) => setImmediate(resolve));
const detail = (id: string) => ({ loop: { id, workspace_id: 'A' }, iterations: [] });

test('closing detail discards late detail and iteration bodies', async () => {
  const { loops, calls } = fixture();
  const first = loops.loadDetail('a');
  const iteration = loops.loadIteration('a', { idx: 1, status: 'done' });
  loops.closeDetail();
  calls[0].result.resolve(detail('a')); calls[1].result.resolve({ idx: 1, plan: 'old plan' });
  await first; await iteration; await settle();
  assert.equal(calls.length, 2, 'close must not launch another request');
  assert.equal(loops.detail, null);
  assert.equal(Object.keys(loops.fullIterations).length, 0);
});

test('opening B invalidates A immediately while A is still in flight', async () => {
  const { loops, calls } = fixture();
  const a = loops.loadDetail('a'); const b = loops.loadDetail('b');
  calls[0].result.resolve(detail('a')); await a; await settle();
  assert.equal(loops.detail, null, 'an A response must not publish after B was requested');
  calls[1].result.resolve(detail('b')); await b;
  assert.equal(loops.detail.loop.id, 'b');
});


test('deleting an older loop cannot close the detail opened while waiting for the response', async () => {
  const { componentFunctions } = await import('./componentFunctions.ts');
  const result = deferred<void>();
  const loops = { remove: () => result.promise, closeDetail() {} };
  const page = componentFunctions(new URL('../src/modules/loops/LoopsPage.svelte', import.meta.url), ['open', 'back'], {
    selectedId: 'A', gone: false, loops,
  });
  const detail = componentFunctions(new URL('../src/modules/loops/LoopDetail.svelte', import.meta.url), ['del'], {
    id: 'A', loop: { name: 'A' }, loops, onback: page.back, confirmer: { ask: async () => true }, toasts: { success() {} },
  });
  const pending = detail.del();
  await settle();
  page.open('B');
  result.resolve();
  await pending;
  assert.equal(page.selectedId, 'B');
  page.back();
  assert.equal(page.selectedId, null);
});

test('history list opened alongside a deep link cannot revive a deleted loop', async () => {
  const { loops, calls } = fixture();
  const list = loops.loadList('A');
  const deleting = loops.remove('a');
  calls[1].result.resolve({});
  await deleting;
  calls[0].result.resolve([{ id: 'a' }, { id: 'b' }]);
  await list;
  assert.equal(loops.list.map((x: { id: string }) => x.id).join(','), 'b');
  assert.equal(loops.loadingList, false);
});

test('canceling a loop handoff preserves a newer staged workflow draft', async () => {
  const { componentFunctions } = await import('./componentFunctions.ts');
  const navigation = deferred<boolean>();
  const drafts = new Map<string, string>();
  const sessionStorage = {
    setItem: (key: string, value: string) => drafts.set(key, value),
    getItem: (key: string) => drafts.get(key),
    removeItem: (key: string) => drafts.delete(key),
  };
  const detail = componentFunctions(new URL('../src/modules/loops/LoopDetail.svelte', import.meta.url), ['continueAsGoal'], {
    id: 'A', loop: { name: 'A' }, router: { goChecked: () => navigation.promise }, sessionStorage,
  });
  const pending = detail.continueAsGoal();
  sessionStorage.setItem('otto:automation-draft', 'newer draft');
  navigation.resolve(false);
  await pending;
  assert.equal(sessionStorage.getItem('otto:automation-draft'), 'newer draft');
});
