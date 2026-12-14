import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';
import { setImmediate as settle } from 'node:timers/promises';
import ts from 'typescript';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

const file = new URL('../src/modules/snip/SnipEditor.svelte', import.meta.url);
const source = readFileSync(file, 'utf8').split('<script lang="ts">')[1].split('</script>')[0];
const script = ts.createSourceFile('editor.ts', source, ts.ScriptTarget.Latest, true);
const mount = script.statements.find(n => ts.isExpressionStatement(n) && n.getText().includes('.onCloseRequested('));
assert.ok(mount);
const register = ts.transpileModule(mount.getText(), {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
}).outputText;

async function editor(secondary = true) {
  const decision = deferred<{ value: 'discard' | 'retry' | null }>();
  const calls = { saves: 0, prompts: 0, closes: 0, destroys: 0, errors: 0, backs: 0 };
  let listener!: (event: { preventDefault(): void }) => void;
  let dispose!: () => void;
  const win = {
    async onCloseRequested(fn: typeof listener) { listener = fn; return () => {}; },
    async close() {
      calls.closes++;
      if (state.rejectClose) throw new Error('close unavailable');
      request();
    },
  };
  // Tauri emits another request on win.close(), then destroys only if allowed.
  function request() {
    let blocked = false;
    listener({ preventDefault() { blocked = true; } });
    if (!blocked) calls.destroys++;
    return blocked;
  }
  const state = componentFunctions(file, ['close', 'approveLeave'], {
    isTauri: true, isSecondaryWindow: secondary, allowClose: false, closing: false,
    leavePending: null, destroyed: false, rejectClose: false,
    async drainPersistence() { return ++calls.saves > 1; },
    confirmer: { choose() { calls.prompts++; return decision.promise; } },
    router: { canGoBack: true, back() { calls.backs++; } },
    toastError() { calls.errors++; },
    onMount(callback: () => () => void) { dispose = callback(); },
  }, { '@tauri-apps/api/window': { getCurrentWindow: () => win } });
  runInNewContext(register, state);
  await settle();
  return {
    calls, request, state, decision,
    unmount() { state.destroyed = true; dispose(); },
  };
}

for (const trigger of ['native', 'toolbar', 'both'] as const) {
  test(`snip editor coalesces repeated ${trigger} close requests across one pending decision`, async () => {
    const { request, calls, state, decision } = await editor();
    if (trigger !== 'toolbar') assert.equal(request(), true);
    if (trigger !== 'native') void state.close();
    await settle();
    if (trigger !== 'toolbar') assert.equal(request(), true);
    if (trigger !== 'native') void state.close();
    assert.deepEqual(calls, { saves: 1, prompts: 1, closes: 0, destroys: 0, errors: 0, backs: 0 });
    decision.resolve({ value: 'discard' });
    await settle();
    assert.deepEqual(calls, { saves: 1, prompts: 1, closes: 1, destroys: 1, errors: 0, backs: 0 });
  });
}

test('cancel releases the native close guard for a later request in the main window', async () => {
  const { request, state, decision, calls } = await editor(false);
  request();
  request();
  decision.resolve({ value: null });
  await settle();
  assert.equal(calls.closes, 0);
  assert.equal(state.allowClose, false);
  assert.equal(request(), true);
  await settle();
  assert.deepEqual(calls, { saves: 2, prompts: 1, closes: 1, destroys: 1, errors: 0, backs: 0 });
});

test('one failed native close permits retry and leaves the editor in place', async () => {
  const { request, state, decision, calls } = await editor();
  state.rejectClose = true;
  request();
  request();
  decision.resolve({ value: 'retry' });
  await settle();
  assert.deepEqual(calls, { saves: 2, prompts: 1, closes: 1, destroys: 0, errors: 1, backs: 0 });
  state.rejectClose = false;
  assert.equal(request(), true);
  await settle();
  assert.deepEqual(calls, { saves: 3, prompts: 1, closes: 2, destroys: 1, errors: 1, backs: 0 });
});

test('a late decision cannot close the next editor after unmount', async () => {
  const { request, state, decision, calls, unmount } = await editor();
  request();
  void state.close();
  unmount();
  decision.resolve({ value: 'discard' });
  await settle();
  assert.equal(calls.closes, 0);
  assert.equal(calls.backs, 0);
});

test('rejected toolbar close keeps the guarded router fallback', async () => {
  const { state, decision, calls } = await editor();
  state.rejectClose = true;
  decision.resolve({ value: 'discard' });
  await state.close();
  assert.equal(state.allowClose, false);
  assert.deepEqual(calls, { saves: 1, prompts: 1, closes: 1, destroys: 0, errors: 0, backs: 1 });
});
