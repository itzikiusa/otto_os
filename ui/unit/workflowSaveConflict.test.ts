// A1: a graph save never overwrites a newer save made elsewhere. The daemon's
// 409 asks: reload theirs, overwrite with mine, or cancel.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

class ApiError extends Error {
  status: number;
  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

function fixture(choice: string | null) {
  const patches: Record<string, unknown>[] = [];
  const saved: unknown[] = [];
  const reloaded: unknown[] = [];
  const compared: unknown[] = [];
  let copied = 0;
  let lastChoiceOpts: { options?: { label: string; value: string }[] } | null = null;
  const mod = loadSource(new URL('../src/modules/workflows/workflowsUiState.svelte.ts', import.meta.url), {
    '../../lib/api/client': { ApiError, api: { get: async () => ({ id: 'wf', version: 3, graph: 'theirs', instructions: 'their instructions' }) } },
    '../../lib/api/workflows': {
      patchWorkflow: async (_id: string, body: Record<string, unknown>) => {
        patches.push(body);
        if (body.expected_version !== undefined) throw new ApiError(409, 'conflict: workflow changed elsewhere');
        return { id: 'wf', version: 4, graph: body.graph, instructions: body.instructions };
      },
    },
    '../../lib/confirm.svelte': {
      confirmer: {
        choose: async (_msg: string, opts: { options?: { label: string; value: string }[] }) => {
          lastChoiceOpts = opts;
          return { value: choice, remember: false };
        },
      },
    },
    '../../lib/lastSelection': { rememberSelection() {} },
    '../../lib/toast.svelte': { toasts: { success() {} } },
    '../../lib/toastError': { toastError() {} },
  });
  const { workflowsUi } = mod;
  const save = () => workflowsUi.saveGraph('wf', 'mine', 2, (w: unknown) => saved.push(w), (w: unknown) => reloaded.push(w), undefined, {
    oncompare: (w: unknown) => compared.push(w),
    oncopy: () => { copied++; },
  });
  const saveInstructions = () => workflowsUi.saveInstructions('wf', 'my instructions', 2, (w: unknown) => saved.push(w), (w: unknown) => reloaded.push(w), {
    oncompare: (w: unknown) => compared.push(w),
    oncopy: () => { copied++; },
  });
  return { save, saveInstructions, patches, saved, reloaded, compared, getCopied: () => copied, getOptions: () => lastChoiceOpts?.options ?? [] };
}

test('a stale save sends its base version and, on Reload, saves nothing and hands back theirs', async () => {
  const f = fixture('reload');
  assert.equal(await f.save(), false);
  assert.equal(JSON.stringify(f.patches), JSON.stringify([{ graph: 'mine', expected_version: 2 }]));
  assert.equal(f.saved.length, 0);
  assert.equal(JSON.stringify(f.reloaded), JSON.stringify([{ id: 'wf', version: 3, graph: 'theirs', instructions: 'their instructions' }]));
  assert.ok(f.getOptions().some((o) => o.value === 'reload' && /Discard unsaved changes & reload theirs/i.test(o.label)));
});

test('Overwrite saves without the version check; Cancel saves nothing', async () => {
  const over = fixture('overwrite');
  assert.equal(await over.save(), true);
  assert.equal(JSON.stringify(over.patches.at(-1)), JSON.stringify({ graph: 'mine' }));
  assert.equal(over.saved.length, 1);
  const cancel = fixture(null);
  assert.equal(await cancel.save(), false);
  assert.equal(cancel.saved.length + cancel.reloaded.length, 0);
});

test('Compare and Copy options preserve local edits; saveInstructions reuses 409 conflict recovery', async () => {
  const cmp = fixture('compare');
  assert.equal(await cmp.saveInstructions(), false);
  assert.equal(cmp.compared.length, 1);
  assert.equal(cmp.reloaded.length, 0);

  const cpy = fixture('copy');
  assert.equal(await cpy.saveInstructions(), false);
  assert.equal(cpy.getCopied(), 1);

  const over = fixture('overwrite');
  assert.equal(await over.saveInstructions(), true);
  assert.equal(JSON.stringify(over.patches.at(-1)), JSON.stringify({ instructions: 'my instructions' }));
});
