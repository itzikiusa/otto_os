import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

const editor = new URL('../src/modules/workflows/editor/EditorPage.svelte', import.meta.url);
const page = new URL('../src/modules/workflows/WorkflowsPage.svelte', import.meta.url);

function fixture() {
  const started = deferred<void>(), restored = deferred<{ version: number }>();
  const notices: string[] = [];
  const ctx = componentFunctions(editor, ['restore'], {
    saving: false, hasUnsaved: false, wf: { id: 'a', version: 4 }, workflowId: 'a', instructions: '', editSeq: 0,
    rawDrafts: {}, phoneDraft: null, confirmer: { ask: async () => true, choose: async () => ({ value: 'save' }) },
    restoreWorkflowVersion() { started.resolve(); return restored.promise; }, openVersions() {}, toastError: assert.fail,
    toasts: { warn: (message: string) => notices.push(message) },
    apply(w: { version: number }) { ctx.wf = w; ctx.instructions = 'restored'; ctx.editSeq = 0; },
  });
  return { ctx, started, restored, notices };
}

test('restore preserves edits made after confirmation and leaves the version check intact', async () => {
  const { ctx, started, restored, notices } = fixture();
  const pending = ctx.restore(2);
  await started.promise;
  ctx.instructions = 'typed during restore';
  restored.resolve({ version: 5 });
  await pending;
  assert.equal(ctx.instructions, 'typed during restore');
  assert.equal(ctx.wf.version, 4);
  assert.equal(notices.length, 1);
  assert.equal(ctx.saving, false);
});

test('restore applies normally if nothing changed', async () => {
  const { ctx, restored } = fixture();
  const pending = ctx.restore(2);
  restored.resolve({ version: 5 });
  await pending;
  assert.equal(ctx.wf.version, 5);
  assert.equal(ctx.saving, false);
});

test('save then restore does not proceed past a concurrent graph edit', async () => {
  const { ctx, restored } = fixture();
  ctx.hasUnsaved = true;
  ctx.save = async () => { ctx.editSeq++; return true; };
  restored.resolve({ version: 5 });
  await ctx.restore(2);
  assert.equal(ctx.editSeq, 1);
  assert.equal(ctx.wf.version, 4);
});

test('a completed deletion only removes the workflow that was deleted', () => {
  const routes: string[] = [];
  const ctx = componentFunctions(page, ['workflowDeleted', 'invalidateList'], {
    loadSeq: 0, loadAc: null, loading: false, loadedAt: 0,
    workflows: [{ id: 'a' }, { id: 'b' }], routeWorkflowId: 'b', router: { go: (to: string) => routes.push(to) },
  });
  ctx.workflowDeleted('a');
  assert.deepEqual(ctx.workflows, [{ id: 'b' }]);
  assert.deepEqual(routes, []);
  ctx.workflowDeleted('b');
  assert.deepEqual(routes, ['workflows/all']);
});

test('a completed rename survives an older workflow refresh', async () => {
  const request = deferred<unknown[]>();
  const wf = { id: 'a', workspace_id: 'W', name: 'old', version: 2 };
  const ctx = componentFunctions(page, ['load', 'workflowMenu', 'invalidateList'], {
    ws: { currentId: 'W' }, workflows: [wf], loadSeq: 0, loadedAt: 0, loading: false,
    loadedWs: 'W', loadAc: null, AbortController, error: null, api: { get: () => request.promise },
    actionsFor: async () => ({ renameWorkflow: async () => ({ ...wf, name: 'new' }) }),
  });
  const pending = ctx.load(true);
  await ctx.workflowMenu(wf).find((item: { icon: string }) => item.icon === 'edit').action();
  request.resolve([wf]);
  await pending;
  assert.equal(ctx.workflows[0].name, 'new');
  assert.equal(ctx.loading, false);
});
