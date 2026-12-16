import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';
import * as persistence from '../src/lib/stores/runtimeDraftPersistence.ts';
import type { RuntimeComposerDraft } from '../src/lib/stores/runtimeDrafts.svelte.ts';

const settle = () => new Promise<void>((resolve) => setImmediate(resolve));
function setup(put: (url: string, body: { revision: number, draft: {text: string} }) => Promise<unknown>) {
  const stores = loadSource(new URL('../src/lib/stores/runtimeDrafts.svelte.ts', import.meta.url), {});
  const effects: (() => void)[] = [];
  const timers = new Set<() => void>();
  const effect = Object.assign((fn: () => void) => { effects.push(fn); fn(); }, {root: (fn: () => void) => { fn(); return () => {}; }});
  const recovery = loadSource(new URL('../src/lib/stores/runtimeDraftRecovery.svelte.ts', import.meta.url), {
    './runtimeDrafts.svelte': stores,
    './runtimeDraftPersistence': persistence,
    '../api/client': { api: { get: async () => ({revision: 1, draft: null}), put } },
    '../live': { appLive: {} },
  }, {
    $effect: effect,
    setTimeout: (fn: () => void) => { timers.add(fn); return fn; },
    clearTimeout: (fn: () => void) => timers.delete(fn),
  });
  recovery.installRuntimeDraftRecovery();
  const store = stores.runtimeDrafts;
  const draft: RuntimeComposerDraft = store.for('a');
  function edit(value: string) {
    draft.text = value;
    effects[0]();
    for (const fn of [...timers]) fn();
  }
  return { store, draft, edit, limit: stores.IDLE_DRAFTS_KEPT };
}

test('idle pressure retains the original draft and retry if the pending PUT fails', async () => {
  const first = deferred<unknown>();
  const writes: string[] = [];
  const { store, draft, edit, limit } = setup(async (_url, body) => {
    writes.push(body.draft.text);
    return writes.length === 1 ? first.promise : { revision: 2, draft: body.draft };
  });
  await settle();
  edit('unsent');
  for (let i = 0; i < limit; i++) store.for('other-' + i);
  await settle();
  first.reject(new Error('offline'));
  await settle();
  const reopened = store.for('a');
  await settle();
  assert.equal(reopened.text, 'unsent');
  assert.equal(reopened.saveStatus, 'error');
  assert.equal(reopened, draft);
  reopened.retrySave();
  await settle();
  assert.deepEqual(writes, ['unsent', 'unsent']);
  assert.equal(reopened.saveStatus, 'saved');
});

test('typing after a conflict keeps Retry visible without overwriting another window', async () => {
  const writes: string[] = [];
  const { draft, edit } = setup(async (_url, body) => {
    writes.push(body.draft.text);
    if (writes.length === 1) throw { status: 409 };
    return { revision: 2, draft: body.draft };
  });
  await settle();
  edit('first');
  await settle();
  assert.equal(draft.saveStatus, 'error');
  edit('second');
  await settle();
  assert.equal(draft.saveStatus, 'error');
  assert.deepEqual(writes, ['first']);
  draft.retrySave();
  await settle();
  assert.deepEqual(writes, ['first', 'second']);
  assert.equal(draft.saveStatus, 'saved');
});

test('draft save limits count UTF-8 bytes and the serialized PUT envelope', async () => {
  const draft = persistence.emptyDraft();
  let puts = 0;
  const writer = new persistence.DraftPersistence(draft, {
    load: async () => ({ revision: 0, draft: null }),
    save: async (draft, revision) => { puts++; return {draft, revision: revision + 1}; },
  }, () => true);
  await writer.load();
  const budget = persistence.MAX_DRAFT_JSON_BYTES - Buffer.byteLength(JSON.stringify({revision: 0, draft}));
  draft.text = '界'.repeat(Math.ceil((budget + 1) / 3));
  await writer.save();
  assert.equal(puts, 0, 'UTF-8');
  draft.text = 'a'.repeat(budget + 1);
  await writer.save();
  assert.equal(puts, 0, 'request wrapper');
  draft.text = 'a'.repeat(budget);
  await writer.save();
  assert.equal(puts, 1, 'an exactly fitting request unblocks automatic saving');
});

test('a burst of initially loading writers returns to the idle limit once saved', async () => {
  const { store, limit } = setup(async () => { throw new Error('unexpected write'); });
  const opened = Array.from({ length: limit * 2 }, (_, i) => store.for('t' + i));
  await settle();
  assert.equal(opened.filter((draft, i) => store.owns('t' + i, draft)).length, limit);
  assert.equal(store.owns('t' + (opened.length - 1), opened.at(-1)), true);
});

test('idle pressure cannot detach a pending attachment or retry restoration from its writer', async () => {
  for (const pending of [{pendingAttachments: 1}, {restoringTurn: true}]) {
    const { store, draft, limit } = setup(async () => { throw new Error('unexpected write'); });
    await settle();
    Object.assign(draft, pending);
    for (let i = 0; i < limit; i++) store.for('other-' + i);
    await settle();
    assert.equal(store.owns('a', draft), true);
    draft.pendingAttachments = 0;
    draft.restoringTurn = false;
    store.for('next');
    await settle();
    assert.equal(store.owns('a', draft), false);
  }
});
