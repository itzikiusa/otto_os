import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

const panel = (name: string) => new URL('../src/modules/panels/' + name + '.svelte', import.meta.url);
const tabBar = new URL('../src/shell/TabBar.svelte', import.meta.url);

function inspector() {
  const answer = deferred<boolean>();
  const events: string[] = [];
  const c = componentFunctions(panel('InfoPanel'), ['archiveCurrent', 'startRename', 'commitRename', 'applyDirs'], {
    canEdit: true, session: { id: 'a', title: 'Alpha' }, editingTitle: null, titleSaving: false,
    titleDraft: '', titleInput: null, tick: async () => {}, confirmer: { ask: () => answer.promise },
    confirmFreshRestart: async (s: any) => events.push('restart ' + s.id),
    ws: { statusMap: { a: 'working' },
      renameSession(id: string) { events.push('rename ' + id); },
      archiveSession(id: string) { events.push('archive ' + id); c.session = null; },
    },
    toasts: { info() { events.push('extra toast'); } }, toastError() { events.push('error'); },
  });
  return { c, answer, events };
}

test('inspector archive never applies confirmation to another session', async () => {
  const { c, answer, events } = inspector();
  const pending = c.archiveCurrent();
  c.session = { id: 'b', title: 'Beta' };
  answer.resolve(true);
  await pending;
  assert.deepEqual(events, []);
});

test('closing the last tab on archive leaves the store Undo toast intact without a failure', async () => {
  const { c, answer, events } = inspector();
  answer.resolve(true);
  await c.archiveCurrent();
  assert.deepEqual(events, ['archive a']);
});

test('folder confirmation never asks about the next session to restart the first', async () => {
  const { c, answer, events } = inspector();
  const change = c.applyDirs(['dir'], 'added');
  c.session = { id: 'b', title: 'Beta' };
  answer.resolve(true);
  await change;
  assert.deepEqual(events, []);
});

test('a pending inspector rename cannot relabel the next tab on blur', async () => {
  const { c, events } = inspector();
  await c.startRename();
  c.titleDraft = 'Alpha edited';
  c.session = { id: 'b', title: 'Beta' };
  await c.commitRename();
  assert.deepEqual(events, []);
});

test('session tab menu resolves Close tabs after against the anchor after another tab disappears', () => {
  const closed: string[][] = [];
  const ws = { openTabs: ['x', 'a', 'b', 'c'], recentlyClosed: [] };
  const c = componentFunctions(tabBar, ['tabMenu', 'tidy'], {
    ws, tabsEl: null, CLOSE_VIEW: 'Close this view', DB_PANE_ID: 'db', notSession: () => true,
    closeMany(ids: string[]) { closed.push([...ids]); },
  });
  const menu = c.tabMenu('a', 1);
  const run = (name: string) => menu.find((item: any) => item.label === name).action();
  ws.openTabs.shift();
  run('Close tabs after');
  ws.openTabs.shift();
  run('Close others');
  run('Close tabs after');
  assert.deepEqual(closed, [['b', 'c']]);
});

test('a previous tab rename completion leaves the new saving lock in place', async () => {
  const first = deferred<void>(), second = deferred<void>();
  const c = componentFunctions(tabBar, ['startRename', 'commitRename'], {
    ws: { renameSession: (id: string) => id === 'a' ? first.promise : second.promise },
    renamingId: null, draft: '', renameSaving: null, renameError: '', renameInputEl: null,
    notSession: () => false, title: (id: string) => id,
  });
  c.startRename('a'); c.draft = 'first'; const old = c.commitRename(true);
  c.startRename('b'); c.draft = 'next'; const current = c.commitRename(true);
  first.resolve(); await old;
  assert.ok(c.renameSaving);
  second.resolve(); await current;
  assert.ok(!c.renameSaving);
});

test('detaching a canvas in A leaves the same scene attached in B', async () => {
  const removal = deferred<void>();
  const c = componentFunctions(panel('CanvasPanel'), ['detach'], {
    sessionId: 'a', api: { del: () => removal.promise }, refs: [{ id: 'shared' }],
  });
  const pending = c.detach('shared');
  c.sessionId = 'b'; c.refs = [{ id: 'shared' }];
  removal.resolve();
  await pending;
  assert.equal(c.refs.length, 1);
});

test('a new attach search survives a delayed success from another session', async () => {
  const sent = deferred<void>();
  const c = componentFunctions(panel('CanvasPanel'), ['attachExisting'], {
    sessionId: 'a', api: { post: () => sent.promise }, attachOpen: true, attachQuery: '', load() {},
  });
  const request = c.attachExisting('shared');
  c.sessionId = 'b'; c.attachQuery = 'other';
  sent.resolve(); await request;
  assert.equal(c.attachQuery, 'other');
  assert.equal(c.attachOpen, true);
});

test('reopening the canvas picker retires an old load even when it fails late', async () => {
  const first = deferred<unknown[]>(), second = deferred<unknown[]>();
  const requests = [first, second];
  const c = componentFunctions(panel('CanvasPanel'), ['loadAllScenes'], {
    api: { get: () => requests.shift()!.promise }, attachLoading: false, attachError: null,
    allScenes: [], attachSeq: 0, loadErrorText: String,
  });
  const stale = c.loadAllScenes(), latest = c.loadAllScenes();
  second.resolve([{ id: 'new' }]); await latest;
  first.reject(new Error('offline')); await stale;
  assert.equal(c.attachError, null);
  assert.equal(c.allScenes[0].id, 'new');
});

test('a failed canvas preview fetch can retry by reopening the same revision', async () => {
  let calls = 0;
  const c = componentFunctions(panel('CanvasPanel'), ['togglePreview'], {
    sessionId: 'a', ui: { resolvedScheme: 'light' }, expanded: {}, previews: {}, loadErrorText: String,
    api: { get() { calls++; throw new Error('offline'); } },
  });
  for (let i = 0; i < 3; i++) await c.togglePreview({ id: 'scene', updated_at: 'rev1' });
  assert.equal(calls, 2);
});
