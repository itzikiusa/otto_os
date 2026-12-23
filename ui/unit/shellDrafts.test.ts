import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';
import { svelteClient } from './runesHarness.ts';
import { annosHash, uploadNeeded } from '../src/modules/snip/annotations.ts';

const broadcast = new URL('../src/lib/components/BroadcastModal.svelte', import.meta.url);
const snip = new URL('../src/modules/snip/SnipEditor.svelte', import.meta.url);
const activity = new URL('../src/modules/panels/ActivityPanel.svelte', import.meta.url);

function composer() {
  const posted = deferred<{ session_ids: string[] }>();
  const c = componentFunctions(broadcast, ['send', 'close'], {
    busy: false, workspaceId: 'w', text: 'first', selected: [{ id: 'a' }], deselected: new Set(),
    ui: { broadcastOpen: true }, ws: { currentId: 'w' }, toasts: { success() {}, warn() {} },
    api: { post: () => posted.promise }, plural: String, toastError: assert.fail,
  });
  return { c, posted };
}

test('a broadcast reply leaves the next edited message in the composer', async () => {
  const { c, posted } = composer();
  const sending = c.send();
  c.text = 'next';
  posted.resolve({ session_ids: ['a'] }); await sending;
  assert.equal(c.text, 'next');
  assert.equal(c.ui.broadcastOpen, true);
});

test('closing and reopening a pending broadcast protects the replacement modal', async () => {
  const { c, posted } = composer();
  const sending = c.send();
  c.close(); c.ui.broadcastOpen = true;
  posted.resolve({ session_ids: ['a'] }); await sending;
  assert.equal(c.ui.broadcastOpen, true);
});

test('no recipients leaves broadcast text ready to retry', async () => {
  const { c, posted } = composer();
  posted.resolve({ session_ids: [] }); await c.send();
  assert.equal(c.text, 'first');
});

test('broadcast and activity inputs leave IME candidate selection to the keyboard', () => {
  const actions: string[] = [];
  const b = componentFunctions(broadcast, ['onKey'], { send: () => actions.push('send') });
  const a = componentFunctions(activity, ['onTaskKeydown', 'onNoteKeydown'], {
    submitTask: () => actions.push('task'), addNote: () => actions.push('note'),
  });
  for (const handler of [b.onKey, a.onTaskKeydown, a.onNoteKeydown]) {
    handler({ key: 'Enter', keyCode: 229, preventDefault() {} });
    handler({ key: 'Enter', isComposing: true, preventDefault() {} });
    handler({ key: 'Enter', preventDefault() {} });
  }
  assert.deepEqual(actions, ['send', 'task', 'note']);
});

test('a successful task or note write keeps edits typed before the reply', async () => {
  const saved = deferred<void>();
  const c = componentFunctions(activity, ['addNote', 'submitTask', 'cancelAddTask'], {
    activity: { addTask: () => saved.promise, addNote: () => saved.promise },
    wsId: 'w', session: { id: 'a' }, draft: { taskTitle: 'first', taskDesc: 'old', addingTask: true,
    note: 'first', adding: false, taskBusy: false }, toastError: assert.fail,
  });
  const pending = Promise.all([c.submitTask(), c.addNote()]);
  c.draft.taskDesc = 'revised'; c.draft.note = 'second';
  saved.resolve(); await pending;
  assert.deepEqual([c.draft.taskDesc, c.draft.addingTask, c.draft.note], ['revised', true, 'second']);
});

test('previous annotation from no selection wraps to the last one', () => {
  const c = componentFunctions(snip, ['onKeydown'], {
    canvasEl: {}, confirmer: { open: false }, textDraft: null, selected: null, annos: [{ id: 1 }, { id: 2 }, { id: 3 }],
  });
  c.onKeydown({ key: '[', target: c.canvasEl, preventDefault() {} });
  assert.equal(c.selected, 3);
  c.onKeydown({ key: ']', target: c.canvasEl, preventDefault() {} });
  assert.equal(c.selected, 1);
});

test('snip undo before the debounce settles without an upload or a permanent Copying indicator', async () => {
  const c = componentFunctions(snip, ['undo', 'commit', 'scheduleCopy', 'copyNow'], {
    savedHash: annosHash([]), uploadNeeded, annos: [{ id: 1 }], undoStack: [[]], redoStack: [],
    copyTimer: null, copyInFlight: null, deleting: false, img: {}, copyState: 'pending', selected: 1,
  });
  c.undo();
  assert.equal(await c.copyNow(), true);
  assert.equal(c.copyState, 'idle');
});

test('a live canvas render does not subscribe its effect to the preview it writes', async () => {
  const rt = await svelteClient();
  const { untrack } = await import(new URL('../node_modules/svelte/src/index-client.js', import.meta.url).href);
  const previews = rt.state({});
  const c = componentFunctions(new URL('../src/modules/panels/CanvasPanel.svelte', import.meta.url), ['renderFromDoc'], {
    sessionId: 'a', ui: { resolvedScheme: 'light' }, untrack, loadErrorText: String,
  }, { '../../lib/render/mermaid': { renderMermaid: async () => ({ svg: 'ok' }) } });
  Object.defineProperty(c, 'previews', { get: () => rt.get(previews), set: v => rt.set(previews, v) });
  let runs = 0;
  const stop = rt.effectRoot(() => rt.effect(() => {
    if (++runs < 3) void c.renderFromDoc('scene', { source: 'graph TD' }, 'live:2');
  }));
  try {
    rt.flushSync();
    await new Promise(resolve => setImmediate(resolve));
    rt.flushSync();
    assert.equal(runs, 1);
    assert.equal(c.previews.scene.svg, 'ok');
  } finally { stop(); }
});

test('switching workspaces cannot redirect a broadcast drafted for the original workspace', async () => {
  const { c, posted } = composer();
  c.workspaceId = 'w'; c.ws.currentId = 'other';
  c.selected = [{ id: 'other-agent' }];
  const calls: string[] = [];
  c.api.post = (url: string) => { calls.push(url); return posted.promise; };
  posted.resolve({ session_ids: ['other-agent'] });
  await c.send();
  assert.deepEqual(calls, []);
});

test('the completion of a snip upload cannot report a later edit as copied', async () => {
  const editing = deferred<{ copied: boolean }>();
  const c = componentFunctions(snip, ['copyNow'], {
    savedHash: annosHash([]), uploadNeeded, annos: [{ id: 1, tool: 'text', text: 'first' }],
    copyTimer: null, copyInFlight: null, deleting: false, img: {}, copyState: 'pending',
    flatten: async () => ({}), snipApi: { saveAnnotatedPng: () => editing.promise }, snipId: 'one', saved: { is() {} },
  });
  const copying = c.copyNow();
  c.annos = [{ id: 2, tool: 'text', text: 'second' }];
  c.copyState = 'pending';
  editing.resolve({ copied: true }); await copying;
  assert.equal(c.copyState, 'pending');
});

test('activity forms follow session IDs and recover an unsent task on return', () => {
  const calls: string[] = [];
  const c = componentFunctions(activity, ['submitTask', 'addNote', 'cancelAddTask', 'draftFor'], {
    session: { id: 'b' }, wsId: 'w', drafts: new Map(), $state: (value: any) => value,
    activity: { addNote: (_: string, id: string) => calls.push(id), addTask: (id: string) => calls.push(id) },
  });
  Object.assign(c.draftFor('a'), { note: 'private note', taskTitle: 'task for a', addingTask: true });
  c.draft = c.draftFor('b');
  void c.submitTask(); void c.addNote();
  assert.deepEqual(calls, []);
  assert.equal(c.draftFor('a').taskTitle, 'task for a');
});
