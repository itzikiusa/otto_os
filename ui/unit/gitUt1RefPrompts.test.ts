import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import { componentFunctions } from './componentFunctions.ts';
import { refNameProblem } from '../src/lib/gitRefName.ts';

// G-192: every Git-page name prompt validates inline, and a refused tag / flow keeps what was typed.

function graph(answers: (string | null)[], mutateResults: boolean[]) {
  const prompts: { message: string; opts: any }[] = [];
  const mutations: { path: string; body: any }[] = [];
  const { createGraphActions } = loadSource(new URL('../src/modules/git/graph/graphActions.svelte.ts', import.meta.url), {
    '../../../lib/api/client': { api: {}, ApiError: class extends Error {}, isDirtyGitRefusal: () => false },
    '../gitopsPlan': { worktreeName() {}, worktreeRemovePlan() {} },
    '../operationState': { rebasePublishedNote() {} },
    '../../../lib/toast.svelte': { toasts: {} },
    '../../../lib/confirm.svelte': { confirmer: { promptText: async (message: string, opts: any) => { prompts.push({ message, opts }); return answers.shift() ?? null; } } },
    '../../../lib/confirmOutward': { confirmOutward: async () => false },
    '../../../lib/toastError': { toastError() {} },
    '../../../lib/plural': { plural: (n: number, w: string) => `${n} ${w}` },
    '../../../lib/clipboard': { copyTextOrThrow() {} },
    '../../../lib/stores/git.svelte': { git: {} },
    '../../../lib/stores/workspace.svelte': { ws: {} },
    '../pullFlow': { runPull() {} },
    '../stashUndo': { toastStashDropped() {} },
    '../submoduleFollow': { followSubmodules: async () => {} },
    '../../../lib/gitRefName': { refNameProblem },
  });
  const actions = createGraphActions({
    repoId: 'R', refKnowledge: { localNames: new Set(['main', 'feature/login']), remoteNames: new Set(), currentBranch: 'main' },
    normPath: (p: string) => p, adoptRefsRev() {}, refreshAfter: async () => {}, refreshAfterCheckout: async () => {}, holdDiff() {}, stashShortMsg: () => '',
    mutate: async (path: string, body: any) => { mutations.push({ path, body }); return mutateResults.shift() ?? true; },
  });
  return { actions, prompts, mutations };
}

test('create / rename / flow prompts carry the shared validator with the local names', async () => {
  const g = graph([null, null, null], []);
  await g.actions.createBranchAt('abc');
  await g.actions.renameBranch('feature/login');
  await g.actions.startFlowBranch('feature', 'abc');
  const [create, rename, flow] = g.prompts.map((p) => p.opts.validate);
  assert.match(create('my branch'), /try my-branch/);
  assert.match(create('Main'), /letter case/);
  assert.match(create('feature'), /folder of branches/);
  assert.equal(rename('feature/login2'), null);
  assert.match(flow('login'), /already exists/, 'feature/login is taken');
  assert.equal(g.mutations.length, 0, 'nothing was sent');
});

test('branch prompts show the selected base and distinguish the current branch without changing checkout', async () => {
  const g = graph(['26.12.14', null, null], []);
  await g.actions.startFlowBranch('release', 'develop');
  await g.actions.createBranchFrom('main');
  await g.actions.createBranchAt('0123456');
  assert.match(g.prompts[0].message, /from “develop” .*currently on “main”/);
  assert.match(g.prompts[1].message, /from “main”/);
  assert.doesNotMatch(g.prompts[1].message, /currently on/);
  assert.match(g.prompts[2].message, /from “0123456”/);
  assert.deepEqual(structuredClone(g.mutations), [{ path: '/branch', body: { name: 'release/26.12.14', start_point: 'develop', checkout: true } }]);
});

test('a refused tag re-opens with the name and the message that were typed', async () => {
  const g = graph(['v1', 'notes', 'v1', 'notes'], [false, true]);
  await g.actions.createTagAt('a'.repeat(40), true);
  assert.equal(g.mutations.length, 2);
  assert.equal(g.prompts[2].opts.initial, 'v1');
  assert.equal(g.prompts[3].opts.initial, 'notes');
  assert.match(g.prompts[0].opts.validate('bad name'), /Spaces/);
});

test('a refused flow branch re-opens with what was typed', async () => {
  const g = graph(['login-v2', null], [false]);
  await g.actions.startFlowBranch('feature', 'abc');
  assert.equal(g.mutations[0].body.name, 'feature/login-v2');
  assert.equal(g.prompts[1].opts.initial, 'login-v2');
});

test('the toolbar\'s New branch validates against the repo\'s branches, before any request', async () => {
  let asked: any = null;
  const checkouts: unknown[] = [];
  const fns = componentFunctions(new URL('../src/modules/git/GitToolbar.svelte', import.meta.url), ['doCreateBranch'], {
    repoId: 'R', status: { branch: 'main' }, refNameProblem, claimVerb: () => () => {},
    git: { refs: async () => ({ refs: { local: [{ name: 'feature/x' }] } }), checkout: async (...a: unknown[]) => { checkouts.push(a); } },
    confirmer: { promptText: async (_m: string, opts: unknown) => { asked = opts; await Promise.resolve(); return null; } },
  });
  await fns.doCreateBranch();
  assert.match(asked.validate('Feature/X'), /letter case/);
  assert.match(asked.validate('my branch'), /Spaces/);
  assert.equal(checkouts.length, 0);
});
