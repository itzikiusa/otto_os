import test from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';

const row = (id = 'A', updated_at = 'T1', source = 'base') => ({
  id, updated_at, title: id, doc_json: JSON.stringify({ source, format: 'mermaid' }),
});
const conflict = () => { throw Object.assign(new Error('changed'), { status: 409 }); };
function fixture(overrides: Record<string, unknown> = {}) {
  const api = {
    get: async (path: string) => path === '/canvas/scenes' ? [row()] : row(path.includes('/B?') ? 'B' : 'A'),
    post: async () => row('A', 'T2', 'restored'),
    put: conflict,
    ...overrides,
  };
  return loadSource(new URL('../src/lib/stores/canvas.svelte.ts', import.meta.url), {
    '../api/client': { api, getToken: () => 'tok' },
    './workspace.svelte': { ws: { currentId: 'w' } }, '../labels': { NO_WORKSPACE: 'No workspace' },
    '../providers': { defaultAgentProvider: () => 'claude' }, '../loadError': { loadErrorText: String },
    '../canvas/scene': { emptyScene: () => ({}), parseScene: (_: string, title: string) => ({title}) },
  }).canvas;
}

test('Canvas queued edits use the restored revision as the next write base', async () => {
  const gate = deferred<unknown>();
  let stamp = '';
  const canvas = fixture({ post: () => gate.promise, put: async (_: string, body: any) => {
    stamp = body.expect_updated_at;
    return row('A', 'T3');
  } });
  await canvas.open('A');
  const restore = canvas.restoreVersion('A', 'old');
  const save = canvas.persistDoc('A', {source:'newer'});
  gate.resolve(row('A', 'T2', 'restored'));
  await Promise.all([restore, save]);
  assert.equal(stamp, 'T2');
  assert.equal(canvas.source, 'newer');
});

test('Canvas explicit restore supersedes a completed assistant turn’s pinned preview', async () => {
  const canvas = fixture({put: async () => row('A', 'saved')});
  await canvas.open('A');
  await canvas.assist('draw');
  await canvas.persistDoc('A', {source:'local'});
  canvas.finishAssistTurn('A');
  assert.equal(canvas.ingestDoc({source:'late echo'}, 'A'), false);
  await canvas.restoreVersion('A', 'old');
  assert.equal(canvas.source, 'restored');
  assert.equal(canvas.ingestDoc({source:'late echo'}, 'A'), false);
});

test('Canvas restore settles an existing conflict for exactly that scene', async () => {
  const canvas = fixture();
  await canvas.open('A');
  await assert.rejects(canvas.persistDoc('A', {source:'old conflict'}));
  await canvas.restoreVersion('A','old');
  assert.equal(canvas.conflict, null);
  assert.equal(canvas.source, 'restored');
});

test('Canvas copy keeps a newer local draft during the POST and copies the latest staged text', async () => {
  const gate = deferred<unknown>();
  let copied = '';
  const canvas = fixture({post: (_: string, body: any) => { copied = body.doc.source; return gate.promise; }});
  await canvas.open('A');
  await assert.rejects(canvas.persistDoc('A', {source:'initial'}));
  canvas.stageDoc('A', {source:'at click'});
  const pending = canvas.keepMineAsCopy();
  canvas.stageDoc('A', {source:'latest'});
  gate.resolve(row('copy'));
  await pending;
  assert.equal(copied, 'at click');
  assert.equal(canvas.conflict?.doc.source, 'latest');
  assert.equal(canvas.dirty, true);
});

test('Canvas delayed conflict copy cannot discard the next scene’s conflict', async () => {
  const gate = deferred<unknown>();
  const canvas = fixture({post: () => gate.promise});
  await canvas.open('A');
  await assert.rejects(canvas.persistDoc('A', {source:'first'}));
  const pending = canvas.keepMineAsCopy();
  await canvas.open('B');
  await assert.rejects(canvas.persistDoc('B', {source:'second'}));
  gate.resolve(row('copy'));
  await pending;
  assert.equal(canvas.conflict?.id, 'B');
  assert.equal(canvas.currentId, 'B');
  assert.equal(canvas.dirty, true);
});

test('Canvas reload failure leaves the conflicting draft recoverable', async () => {
  let fail = false;
  const canvas = fixture({get: async () => { if (fail) throw new Error('offline'); return row(); }});
  await canvas.open('A');
  await assert.rejects(canvas.persistDoc('A', {source:'unsaved'}));
  fail = true;
  await assert.rejects(canvas.reloadTheirs(), /offline/);
  assert.equal(canvas.conflict?.doc.source, 'unsaved');
  assert.equal(canvas.dirty, true);
  fail = false;
  await canvas.reloadTheirs();
  assert.equal(canvas.conflict, null);
  assert.equal(canvas.dirty, false);
});

test('Canvas ignored live pushes leave dirty and background document guards intact', async () => {
  const guards: string[] = [];
  const canvas = fixture({put: async (_: string, body: any) => { guards.push(body.expect_updated_at); return row(); }});
  await canvas.open('A');
  canvas.stageDoc('A', {source:'mine'});
  assert.equal(canvas.ingestPush(1, 'A', {source:'remote'}), false);
  await canvas.retryDoc('A');
  await canvas.open('B');
  assert.equal(canvas.ingestDoc({source:'remote'}, 'A'), false);
  await canvas.persistDoc('A', {source:'more'});
  assert.deepEqual(guards, ['T1', 'T1']);
});

test('Canvas title changes serialize with autosave and keep the reviewed guard', async () => {
  const gate = deferred<unknown>();
  const stamps: string[] = [];
  const canvas = fixture({put: (_: string, body: any) => {
    stamps.push(body.expect_updated_at);
    return body.title ? gate.promise : row('A', 'T3');
  }});
  await canvas.open('A');
  const rename = canvas.updateMeta('A', {title:'renamed'});
  const save = canvas.persistDoc('A', {source:'mine'});
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(stamps, ['T1']);
  gate.resolve(row('A', 'T2'));
  await Promise.all([save, rename]);
  assert.deepEqual(stamps, ['T1', 'T2']);
});

test('Canvas stale list cannot resurrect a row after a newer refresh', async () => {
  const old = deferred<unknown>();
  let n = 0;
  const canvas = fixture({get: () => ++n === 1 ? old.promise : []});
  const first = canvas.loadScenes();
  await canvas.loadScenes();
  old.resolve([row()]);
  await first;
  assert.equal(canvas.scenes.length, 0);
});

test('Canvas resolving a second conflict does not strand the first draft', async () => {
  const canvas = fixture();
  for (const id of ['A','B']) {
    await canvas.open(id);
    await assert.rejects(canvas.persistDoc(id, {source:id}));
  }
  await canvas.reloadTheirs();
  assert.equal(canvas.conflict?.id, 'A');
  assert.equal(canvas.conflict?.doc.source, 'A');
});

test('Canvas a pending reload never clears edits staged during the fetch', async () => {
  const gate = deferred<unknown>();
  let n = 0;
  const canvas = fixture({get: () => ++n === 1 ? row() : gate.promise});
  await canvas.open('A');
  await assert.rejects(canvas.persistDoc('A', {source:'mine'}));
  const reload = canvas.reloadTheirs();
  canvas.stageDoc('A', {source:'later'});
  gate.resolve(row());
  await reload;
  assert.equal(canvas.conflict?.doc.source, 'later');
  assert.equal(canvas.dirty, true);
});
