import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

const draft = { kind: 'plan', plan: [{ action: 'broadcast', text: 'hello' }], optimizedText: 'Send hello' };
const outcome = {
  kind: 'executed', ok: 1, fail: 1, created: ['spawned'], results: [
    { action_index: 0, ok: false, session_ids: ['spawned'], detail: 'spawned 1 of 2' },
    { action_index: 1, ok: true, session_ids: ['existing', 'spawned'], detail: 'broadcast' },
  ],
};

function palette() {
  const opened: string[] = [];
  const executed: string[] = [];
  const ws = {
    currentId: 'a', sessions: [{ id: 'existing' }],
    refreshSessions: async () => { ws.sessions.push({ id: 'spawned' }, { id: 'unrelated' }); },
    navigateToSession: (id: string) => opened.push(id),
    openSession: (id: string) => opened.push(id),
    setViewMode: (mode: string) => opened.push(mode),
  };
  const c = componentFunctions(new URL('../src/shell/Palette.svelte', import.meta.url),
    ['submitEnglish', 'executePlan', 'applyOutcome', 'clearPlan', 'cancelPlan', 'onEnglishInput'], {
      ws, ui: { paletteOpen: true }, mode: 'english', busy: false, executing: false,
      plan: null, planPrompt: null, planWorkspace: null, planMatchesPrompt: true, optimizedText: null,
      paletteInstanceId: 1, plannerRequestSeq: 0, englishText: 'say hello', optimize: true, aiFallback: true,
      textareaEl: null, planTitleEl: null, tick: async () => {}, storeContext: (workspaceId: string) => ({ workspaceId }),
      runEnglish: async () => draft, runPlan: async (id: string) => { executed.push(id); return outcome; },
      toastError: (_: unknown, err: unknown) => { throw err; }, toasts: { success() {}, warn() {} },
    });
  return { c, ws, opened, executed };
}

test('a plan arriving after a workspace switch is discarded', async () => {
  const { c, ws } = palette();
  const pending = c.submitEnglish();
  ws.currentId = 'b';
  await pending;
  assert.equal(c.plan, null);
  assert.equal(c.busy, false);
});

test('a broadcast proposed in one workspace cannot execute in another', async () => {
  const { c, ws, executed } = palette();
  await c.submitEnglish();
  assert.equal(c.plan, draft.plan);
  ws.currentId = 'b';
  await c.executePlan();
  assert.deepEqual(executed, []);
});

test('switching workspace during close confirmation cancels the stale action', async () => {
  const { c, ws } = palette();
  const closed: string[] = [];
  c.runEnglish = async () => ({ kind: 'confirm-close', ids: ['existing'], permanent: true });
  c.closeConfirm = () => ({ message: 'Delete?' });
  c.confirmer = { ask: async () => { ws.currentId = 'b'; return true; } };
  c.applyClose = async (ctx: { workspaceId: string }) => closed.push(ctx.workspaceId);
  c.plural = () => '1 session';
  await c.submitEnglish();
  assert.deepEqual(closed, []);
});

test('only sessions in execution results open, including a partially successful spawn', async () => {
  const { c, opened } = palette();
  c.runEnglish = async () => outcome;
  await c.submitEnglish();
  assert.deepEqual(opened, ['spawned']);
});

test('a superseded execution cannot change layout after a pending refresh', async () => {
  const { c, ws, opened, executed } = palette();
  const loading = deferred<void>();
  const started = deferred<void>();
  ws.refreshSessions = async () => { started.resolve(); await loading.promise; };
  await c.submitEnglish();
  const pending = c.executePlan();
  await started.promise;
  c.ui.paletteOpen = false;
  ws.sessions.push({ id: 'spawned' });
  loading.resolve();
  await pending;
  assert.deepEqual(executed, ['a']);
  assert.deepEqual(opened, []);
});

test('a replacement prompt invalidates the proposal before applying the new text', async () => {
  const { c } = palette();
  await c.submitEnglish();
  c.onEnglishInput('say goodbye');
  assert.equal(c.plan, null);
  assert.equal(c.optimizedText, null);
});

test('cancelling a proposal also clears its optimization', async () => {
  const { c } = palette();
  await c.submitEnglish();
  c.cancelPlan();
  assert.equal(c.optimizedText, null);
});

test('a confirmed broadcast does not open recipients absent from a stale session list', async () => {
  const { c, opened } = palette();
  c.runPlan = async () => ({ kind: 'executed', ok: 1, fail: 0, created: [], results: [
    { action_index: 0, ok: true, session_ids: ['existing', 'unrelated'], detail: 'broadcast' },
  ] });
  c.plural = () => '1 action';
  await c.submitEnglish();
  await c.executePlan();
  assert.deepEqual(opened, []);
});

test('a literal broadcast does not open recipients absent from a stale session list', async () => {
  const { c, opened } = palette();
  c.runEnglish = async () => ({ kind: 'executed', ok: 1, fail: 0, created: [], results: [
    { action_index: 0, ok: true, session_ids: ['unrelated'], detail: 'broadcast' },
  ] });
  c.plural = () => '1 action';
  await c.submitEnglish();
  assert.deepEqual(opened, []);
});
