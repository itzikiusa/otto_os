// Batch UP1 — PR UI fixes (Create PR, merge dialog, Focus, accounts).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';

const createPr = new URL('../src/modules/git/CreatePr.svelte', import.meta.url);

function createState(preflightOk: boolean) {
  const calls: string[] = [];
  const state = componentFunctions(createPr, ['create'], {
    repoId: 'r1', prRepo: {}, revQuery: '', source: 'feat', target: 'main', title: 'T', description: '',
    openAsDraft: false, reviewers: [], busy: false, phase: '',
    canOpenPrs: () => true,
    addReviewer: () => {},
    runPushPreflight: async (_id: string, req: { branch: string }) => { calls.push(`preflight ${req.branch}`); return { ok: preflightOk }; },
    git: { push: async (_id: string, body: object) => { calls.push(`push ${JSON.stringify(body)}`); } },
    api: { post: async () => { calls.push('open pr'); return { number: 1, title: 'T' }; } },
    invalidateFocusPrs: () => {},
    toasts: { push: () => {}, warn: () => {} },
    toastError: (t: string) => calls.push(`error ${t}`),
    router: { go: () => {} },
    oncreated: () => {},
  });
  return { state, calls };
}

test('G-008: Create PR runs the push safety check and stops when it is declined', async () => {
  const { state, calls } = createState(false);
  await state.create();
  assert.deepEqual(calls, ['preflight feat']);
});

test('G-008: a passed safety check acks the push, then opens the PR', async () => {
  const { state, calls } = createState(true);
  await state.create();
  assert.deepEqual(calls, ['preflight feat', 'push {"branch":"feat","preflight_ack":true}', 'open pr']);
});
