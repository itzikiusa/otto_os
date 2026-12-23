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

test('a cue while the list loads is answered after the read that follows, however many cues', async () => {
  const answers: ReturnType<typeof deferred<unknown>>[] = [];
  const loops = store(() => { const d = deferred<unknown>(); answers.push(d); return d.promise; });
  const first = loops.loadList('W');
  let seen: string[] | null = null;
  const cue = loops.refreshList('W').then(() => { seen = loops.list.map((l: { id: string }) => l.id); });
  const again = loops.refreshList('W');
  answers[0].resolve([{ id: 'a' }, { id: 'b' }]);
  await first;
  await new Promise((r) => setImmediate(r));
  assert.equal(answers.length, 2, 'one read after the load');
  assert.equal(seen, null, 'not answered from the list read before the change');
  answers[1].resolve([{ id: 'b' }]);
  await Promise.all([cue, again]);
  assert.deepEqual(seen, ['b']);
});

test('a cue for the next workspace is not swallowed by one still waiting in the last', async () => {
  const reads: string[] = [];
  const answers: ReturnType<typeof deferred<unknown>>[] = [];
  const loops = store((path) => { reads.push(path); const d = deferred<unknown>(); answers.push(d); return d.promise; });
  void loops.loadList('A');
  const old = loops.refreshList('A');
  void loops.loadList('B');
  const cue = loops.refreshList('B');
  answers[0].resolve([]);
  await old;
  answers[1].resolve([{ id: 'b' }]);
  await new Promise((r) => setImmediate(r));
  assert.equal(reads.length, 3);
  assert.match(reads[2], /\/B\//);
  answers[2].resolve([]);
  await cue;
  assert.equal(loops.list.length, 0);
});

test('the notice about a deleted history goes when another one is opened or the workspace changes', () => {
  const page = componentFunctions(new URL('../src/modules/loops/LoopsPage.svelte', import.meta.url), ['open', 'back', 'switched'], {
    selectedId: null, gone: true, loops: { closeDetail() {} },
  });
  page.open('b');
  assert.equal(page.gone, false);
  page.gone = true;
  page.switched();
  assert.equal(page.gone, false);
  assert.equal(page.selectedId, null);
});

test('the open loop, deleted elsewhere, returns to the list with a notice', () => {
  const page = componentFunctions(new URL('../src/modules/loops/LoopsPage.svelte', import.meta.url), ['back', 'deletedElsewhere'], {
    selectedId: 'a', gone: false, loops: { closeDetail() {} },
  });
  page.deletedElsewhere();
  assert.equal(page.selectedId, null);
  assert.equal(page.gone, true);
});
