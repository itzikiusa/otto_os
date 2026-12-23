// The scene list and the open board follow changes made elsewhere (audit C 13):
// quietly, never over unsaved drawing, and a board deleted elsewhere closes.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';

type Row = { id: string; title: string; updated_at: string; doc_json: string; session_id: null };
const row = (id: string, updated_at: string, source: string, title = id): Row =>
  ({ id, title, updated_at, session_id: null, doc_json: JSON.stringify({ format: 'mermaid', source }) });

function store(rows: Row[]) {
  const state = { rows, reads: [] as string[], fail: false, hold: null as Promise<unknown> | null, saved: 0 };
  const api = {
    get: async (path: string) => {
      state.reads.push(path);
      if (state.hold) await state.hold;
      if (state.fail) throw new Error('offline');
      if (path === '/canvas/scenes') return state.rows.map(({ doc_json: _doc, ...r }) => r);
      const r = state.rows.find((x) => path.includes(x.id));
      if (!r) throw Object.assign(new Error('gone'), { status: 404 });
      return r;
    },
    put: async () => ({ updated_at: `S${++state.saved}` }),
  };
  const { canvas } = loadSource(new URL('../src/lib/stores/canvas.svelte.ts', import.meta.url), {
    '../api/client': { api, getToken: () => 'tok' },
    './workspace.svelte': { ws: { currentId: 'w1' } }, '../labels': { NO_WORKSPACE: 'x' },
    '../providers': { defaultAgentProvider: () => 'claude' },
    '../loadError': { loadErrorText: (e: unknown) => String(e) },
    '../canvas/scene': { assistToNodes: () => [], emptyScene: () => ({}), parseScene: (_: unknown, title: string) => ({ title }) },
  });
  return { canvas, state };
}

test('a board changed elsewhere shows the new drawing and saves on top of it', async () => {
  const { canvas, state } = store([row('a', 'T1', 'one')]);
  await canvas.loadScenes();
  await canvas.open('a');
  const rev = canvas.rev;
  state.rows = [row('a', 'T2', 'two', 'renamed'), row('b', 'T1', 'x')];
  const sync = canvas.syncElsewhere();
  assert.equal(canvas.listLoading, false, 'no loading state');
  await sync;
  assert.equal(canvas.scenes.length, 2);
  assert.equal(canvas.scenes[0].title, 'renamed');
  assert.equal(canvas.source, 'two');
  assert.equal(canvas.rev, rev, 'the board is not reopened');
});

test('an unchanged board is not read again', async () => {
  const { canvas, state } = store([row('a', 'T1', 'one')]);
  await canvas.open('a');
  state.reads.length = 0;
  await canvas.syncElsewhere();
  assert.deepEqual(state.reads, ['/canvas/scenes']);
});

test('unsaved drawing is never replaced', async () => {
  const { canvas, state } = store([row('a', 'T1', 'one')]);
  await canvas.open('a');
  canvas.stageDoc('a', { format: 'mermaid', source: 'mine' });
  state.rows = [row('a', 'T2', 'two')];
  await canvas.syncElsewhere();
  assert.equal(canvas.source, 'one');
  assert.equal(canvas.dirty, true);
  // The list still says so; deleting it elsewhere keeps the drawing too.
  state.rows = [];
  await canvas.syncElsewhere();
  assert.equal(canvas.currentId, 'a');
});

test('drawing started while the read ran wins', async () => {
  const { canvas, state } = store([row('a', 'T1', 'one')]);
  await canvas.open('a');
  state.rows = [row('a', 'T2', 'two')];
  const gate = deferred<void>();
  state.hold = gate.promise;
  const sync = canvas.syncElsewhere();
  canvas.stageDoc('a', { format: 'mermaid', source: 'mine' });
  gate.resolve();
  await sync;
  assert.equal(canvas.source, 'one');
});

test('a board deleted elsewhere closes and is named once', async () => {
  const { canvas, state } = store([row('a', 'T1', 'one', 'Plan'), row('b', 'T1', 'x')]);
  await canvas.loadScenes();
  await canvas.open('a');
  state.rows = [state.rows[1]];
  await canvas.syncElsewhere();
  assert.equal(canvas.currentId, null);
  assert.equal(canvas.deletedElsewhere, 'Plan');
});

test('a failed background read keeps the list and shows no error', async () => {
  const { canvas, state } = store([row('a', 'T1', 'one')]);
  await canvas.loadScenes();
  await canvas.open('a');
  state.fail = true;
  await canvas.syncElsewhere();
  assert.equal(canvas.scenes.length, 1);
  assert.equal(canvas.listError, null);
  assert.equal(canvas.currentId, 'a');
});
