import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';

function stage() {
  const notices: string[] = [];
  const { StageAttachments } = loadSource(new URL('../src/modules/threads/runtime/stageAttachments.svelte.ts', import.meta.url), {
    '../../../lib/toast.svelte': { toasts: { error: (m: string) => notices.push(m) } },
    '../../../lib/toastError': { toastError: (m: string) => notices.push(m) },
    '../../../lib/telemetry': {},
    './hostCommands': {},
    './timeline': {},
    '../../../lib/stores/runtimeDrafts.svelte': {},
  }, { btoa }, { relative: true });
  const files = new StageAttachments(() => ({ images: true }), () => true);
  const state = componentFunctions(new URL('../src/modules/threads/RuntimeStartComposer.svelte', import.meta.url),
    ['hydrateDraft', 'run', 'newAttachments', 'setDraft'], {
      files, StageAttachments, stageCaps: { images: true }, runtime: true, councilOn: false,
      hydratedKey: 'a', draftKey: 'a', prompt: 'review this', stageContext: [], stageExtrasByKey: new Map(),
      untrack: (f: () => unknown) => f(), saveTransientComposerDraft() {}, getTransientComposerDraft: () => '',
      busy: false, provider: 'claude', providerReadiness: () => ({ available: true }), ownError: '',
      councilReady: false, selectedModel: null, accountId: '', takesEffort: false,
      interactionMode: 'full', planSupported: false, accessMode: null, onlaunch: async () => true,
    });
  return { state, notices };
}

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
  state.stageContext = [{id: 'c'}];
  await state.files.add([{ name: 'a.png', type: 'image/png', size: 1, arrayBuffer: async () => new ArrayBuffer(1) }]);
  state.hydrateDraft('made');
  state.setDraft('review this', 'a');
  assert.equal(state.files.list[0]?.name, 'a.png');
  assert.equal(state.stageContext[0]?.id, 'c');
  state.hydrateDraft('a');
  assert.equal(state.files.list.length, 0);
  assert.equal(state.stageContext.length, 0);
});
