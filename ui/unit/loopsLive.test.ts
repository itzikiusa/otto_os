// Older goal loops: a history deleted in another window leaves the open list,
// without a loading state and without losing the list when a read fails.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';
import { componentFunctions } from './componentFunctions.ts';

function store(get: (path: string) => Promise<unknown>) {
  const { loops } = loadSource(new URL('../src/lib/stores/loops.svelte.ts', import.meta.url), {
    '../api/client': { api: { get, bg: { get }, del: async () => {}, post: get, patch: get } },
    '../loadError': { loadErrorText: String }, '../live': { liveQuery() {} }, '../lazyModule': { announceModule() {} },
  });
  return loops;
}

test('a refresh behind the open list is quiet and drops what is gone', async () => {
  const answers: ReturnType<typeof deferred<unknown>>[] = [];
  const loops = store(() => { const d = deferred<unknown>(); answers.push(d); return d.promise; });
  const first = loops.loadList('W');
  assert.equal(loops.loadingList, true);
  answers[0].resolve([{ id: 'a' }, { id: 'b' }]);
  await first;
  const again = loops.refreshList('W');
  assert.equal(loops.loadingList, false);
  answers[1].resolve([{ id: 'b' }]);
  await again;
  assert.deepEqual(loops.list.map((l: { id: string }) => l.id), ['b']);
});

test('a failed refresh keeps the list and reports nothing', async () => {
  let n = 0;
  const loops = store(async () => { if (++n > 1) throw new Error('offline'); return [{ id: 'a' }]; });
  await loops.loadList('W');
  await loops.refreshList('W');
  assert.equal(loops.list.length, 1);
  assert.equal(loops.listError, null);
});

test('a list nobody has opened yet is not read by a cue', async () => {
  let n = 0;
  const loops = store(async () => { n++; return []; });
  await loops.refreshList('W');
  assert.equal(n, 0);
});

test('the open loop, deleted elsewhere, returns to the list with a notice', () => {
  const page = componentFunctions(new URL('../src/modules/loops/LoopsPage.svelte', import.meta.url), ['back', 'deletedElsewhere'], {
    selectedId: 'a', gone: false, loops: { closeDetail() {} },
  });
  page.deletedElsewhere();
  assert.equal(page.selectedId, null);
  assert.equal(page.gone, true);
});
