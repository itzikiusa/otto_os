import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';
import { clearTransientComposerDrafts, getTransientComposerDraft, getTransientComposerMode, moveTransientComposerDraft, saveTransientComposerDraft } from '../src/lib/stores/runtimeDraftCursor.ts';

function stage() {
  clearTransientComposerDrafts();
  const notices: string[] = [];
  const { StageAttachments } = loadSource(new URL('../src/modules/threads/runtime/stageAttachments.svelte.ts', import.meta.url), {
    '../../../lib/toast.svelte': { toasts: { error: (m: string) => notices.push(m) } },
    '../../../lib/toastError': { toastError: (m: string) => notices.push(m) },
    '../../../lib/telemetry': {},
    './hostCommands': {},
    './timeline': {},
    '../../../lib/stores/runtimeDrafts.svelte': {},
  }, { btoa, TextDecoder, TextEncoder }, { relative: true });
  const files = new StageAttachments(() => ({ images: true }), () => true);
  const state = componentFunctions(new URL('../src/modules/threads/RuntimeStartComposer.svelte', import.meta.url),
    ['hydrateDraft', 'run', 'newAttachments', 'setDraft', 'handoff'], {
      assembleComposerMessage: (text: string, context: unknown[]) => [text, ...context.map((c) => JSON.stringify(c))].join('\n'),
      files, StageAttachments, stageCaps: { images: true }, runtime: true, councilOn: false,
      hydratedKey: 'a', hydratedChoice: undefined, hydratedText: '', draftKey: 'a', prompt: 'review this', stageExtrasByKey: new Map(),
      untrack: (f: () => unknown) => f(), saveTransientComposerDraft, getTransientComposerDraft, getTransientComposerMode, moveTransientComposerDraft,
      busy: false, blocked: null, terminalReview: false, provider: 'claude', providerReadiness: () => ({ available: true }), ownError: '',
      councilReady: false, selectedModel: null, accountId: '', takesEffort: false,
      interactionMode: 'full', planSupported: false, accessMode: null, onlaunch: async () => true,
    });
  return { state, notices };
}

test('a project draft remembers its own Plan choice through project and mode changes', () => {
  const { state } = stage();
  state.interactionMode = 'plan';
  state.hydrateDraft('b');
  state.interactionMode = 'full';
  state.prompt = 'implement this';
  state.hydrateDraft('a');
  assert.equal(state.prompt, 'review this');
  assert.equal(state.interactionMode, 'plan');
  state.hydrateDraft('b');
  assert.equal(state.prompt, 'implement this');
  assert.equal(state.interactionMode, 'full');
  clearTransientComposerDrafts();
  assert.equal(getTransientComposerMode('a'), undefined);
});

test('text typed before the default folder settled stays; a picked folder or another workspace shows its own draft', () => {
  const { state } = stage();
  state.hydrateDraft('a', 'w1');
  state.hydrateDraft('b', 'w1');
  assert.equal(state.prompt, 'review this');
  assert.equal(getTransientComposerDraft('a') ?? '', '');
  state.hydrateDraft('c', null);
  assert.equal(state.prompt, '');
  state.hydrateDraft('b', 'w1');
  assert.equal(state.prompt, 'review this');
  state.hydrateDraft('d', 'w2');
  assert.equal(state.prompt, '');
});

test('a slow file read follows its original draft across project switches', async () => {
  const { state } = stage();
  const gate = deferred<ArrayBuffer>();
  const pending = state.files.add([{ name: 'a.png', type: 'image/png', size: 1, arrayBuffer: () => gate.promise }]);
  state.hydrateDraft('b');
  gate.resolve(new ArrayBuffer(1));
  await pending;
  assert.equal(state.files.list.length, 0);
  state.hydrateDraft('a');
  assert.equal(state.files.list[0].name, 'a.png');
});

test('start waits for the user to submit after the last file has loaded', async () => {
  const { state } = stage();
  const gate = deferred<ArrayBuffer>();
  const pending = state.files.add([{ name: 'a.png', type: 'image/png', size: 1, arrayBuffer: () => gate.promise }]);
  const message = { message: state.prompt, withPrompt: true };
  assert.equal(await state.run(message), false);
  gate.resolve(new ArrayBuffer(1));
  await pending;
  assert.equal(await state.run(message), true);
});

test('two concurrent picks cannot exceed the combined 16 MiB limit', async () => {
  const { state, notices } = stage();
  const file = { type: 'image/png', size: 9 * 1024 * 1024, arrayBuffer: async () => new ArrayBuffer(9 * 1024 * 1024) };
  await Promise.all(['a.png', 'b.png'].map(name => state.files.add([{ ...file, name }])));
  assert.equal(state.files.list.length, 1);
  assert.equal(notices.length, 1);
});

test('an unreadable picker file reports a failure, keeps other picks and releases send', async () => {
  const { state, notices } = stage();
  await state.files.add([
    { name: 'bad.png', type: 'image/png', size: 1, arrayBuffer: async () => { throw new Error('unreadable'); } },
    { name: 'ok.png', type: 'image/png', size: 1, arrayBuffer: async () => new ArrayBuffer(1) },
  ]);
  assert.equal(state.files.list[0].name, 'ok.png');
  assert.equal(notices.length, 1);
  assert.equal(state.files.pending, 0);
});

test('restoring a failed start in its made worktree moves the file and mention with the text', async () => {
  const { state } = stage();
  state.focus = () => {};
  state.interactionMode = 'plan';
  state.files.context = [{id: 'c'}];
  await state.files.add([{ name: 'a.png', type: 'image/png', size: 1, arrayBuffer: async () => new ArrayBuffer(1) }]);
  state.hydrateDraft('made');
  state.interactionMode = 'full';
  state.setDraft('review this', 'a');
  assert.equal(state.interactionMode, 'plan');
  assert.equal(state.files.list[0]?.name, 'a.png');
  assert.equal(state.files.context[0]?.id, 'c');
  state.hydrateDraft('a');
  assert.equal(state.files.list.length, 0);
  assert.equal(state.files.context.length, 0);
});

test('a mixed drop keeps the image and text on the original project until both finish', async () => {
  const { state, notices } = stage();
  const gate = deferred<ArrayBuffer>();
  const opening = state.files.add([
    { name: 'parser.ts', type: 'text/plain', size: 1, arrayBuffer: () => gate.promise },
    { name: 'view.png', type: 'image/png', size: 1, arrayBuffer: async () => new ArrayBuffer(1) },
  ]);
  state.hydrateDraft('b');
  gate.resolve(new Uint8Array([65]).buffer);
  await opening;
  assert.equal(state.files.context.length, 0);
  assert.equal(state.files.list.length, 0);
  state.hydrateDraft('a');
  assert.equal(state.files.context[0]?.text, 'A');
  assert.equal(state.files.list[0]?.name, 'view.png');
  assert.deepEqual(notices, []);
});

test('Send to Factory waits for an attachment that is still being read, like Send', async () => {
  const { state } = stage();
  const read = deferred<ArrayBuffer>();
  const adding = state.files.add([{ name: 'shot.png', type: 'image/png', size: 4, arrayBuffer: () => read.promise }]);
  assert.equal(state.files.pending, 1);
  assert.equal(state.handoff(), null, 'the draft would leave without it');
  // The + menu says why, instead of offering it.
  let rows: { label?: string; disabled?: boolean; title?: string }[] = [];
  const menu = componentFunctions(new URL('../src/modules/threads/runtime/StageAttach.svelte', import.meta.url), ['open'], {
    files: state.files, onfactory: () => {}, onmention: undefined, onemoji: undefined, onterminal: undefined, oncontext: undefined, input: null, pickFiles: () => {},
    ctxMenu: { showAt: (_: unknown, items: typeof rows) => { rows = items; } },
  });
  const entry = () => { menu.open({ currentTarget: null }); return rows.find((r) => r.label === 'Send to Factory…')!; };
  assert.equal(entry().disabled, true);
  assert.match(entry().title!, /finish reading/);
  read.resolve(new Uint8Array([1, 2, 3, 4]).buffer);
  await adding;
  assert.equal(entry().disabled, false);
  assert.equal(state.handoff().request, 'review this');
  assert.deepEqual([...state.handoff().attachments].map((a: { name: string }) => a.name), ['shot.png']);
});

test('what was typed goes along when the page settles on another folder, and nothing else moves it', () => {
  const { state } = stage();
  state.hydratedText = '';
  // The first folder, with the choice it stands for; then the page learns more.
  state.hydratedChoice = 'ws:';
  state.hydrateDraft('b', 'ws:');
  assert.equal(state.prompt, 'review this');
  assert.equal(getTransientComposerDraft('a'), '', 'moved, not copied');
  // A draft that waited there is not lost either.
  saveTransientComposerDraft('c', 'an older draft');
  state.hydrateDraft('c', 'ws:');
  assert.equal(state.prompt, 'an older draft\n\nreview this');
  // Text nobody touched here stays with its folder.
  state.hydratedText = state.prompt;
  state.hydrateDraft('d', 'ws:');
  assert.equal(state.prompt, '');
  assert.equal(getTransientComposerDraft('c'), 'an older draft\n\nreview this');
  // The person picks a folder: its own draft. A start under way keeps its key.
  state.prompt = 'for d';
  state.hydrateDraft('e', 'ws:/e');
  assert.equal(state.prompt, '');
  assert.equal(getTransientComposerDraft('d'), 'for d');
  state.prompt = 'being sent';
  state.busy = true;
  state.hydrateDraft('f', 'ws:/e');
  assert.equal(state.prompt, '');
  assert.equal(getTransientComposerDraft('e'), 'being sent');
});
