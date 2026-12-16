import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';
import { componentFunctions } from './componentFunctions.ts';
import { parseInteractiveSlashInput } from '../src/lib/slashActions.ts';

const stage = new URL('../src/modules/threads/NewThreadStage.svelte', import.meta.url);
function worktree() {
  const creation = deferred<unknown>();
  const s = componentFunctions(stage, ['makeWorktree', 'setCwd', 'pickWorktree'], {
    newWt: { repo: { id: 'a' }, branch: 'named' }, targetWs: 'w', pendingSetup: null, stageDraftKey: 'a',
    worktree: null, wtProgress: null, wtError: null, cwdError: '', pickedCwd: '/a',
    takenBranches: async () => ({}), createWorktree: () => creation.promise,
    preparedNote: () => null, loadErrorText: String, runWorktreeSetup: async () => ({ok: true}),
    setupFailure: () => 'Failed', toastError() {},
  });
  return { s, creation };
}

test('worktree creation cannot switch back to a folder the user left', async () => {
  const { s, creation } = worktree();
  const start = s.makeWorktree({}, 'w');
  await new Promise(resolve => setImmediate(resolve));
  s.setCwd('/b');
  creation.resolve({ path: '/new', branch: 'named' });
  await start;
  assert.equal(s.pickedCwd, '/b');
  assert.equal(s.worktree, null);
});

test('a late worktree failure does not offer the old setup retry in another project', async () => {
  const { s, creation } = worktree();
  s.runWorktreeSetup = async () => ({ok: false});
  const start = s.makeWorktree({}, 'w');
  await new Promise(resolve => setImmediate(resolve));
  s.setCwd('/b');
  creation.resolve({ path: '/new', branch: 'named', prepared: { setup: 'install' } });
  assert.equal(await start, null);
  assert.equal(s.pendingSetup, null);
  assert.equal(s.wtError, null);
});

test('a setup retry still reuses the made worktree in the original project', async () => {
  const { s, creation } = worktree();
  s.runWorktreeSetup = async () => ({ok: false});
  creation.resolve({ path: '/new', branch: 'named', prepared: { setup: 'install' } });
  assert.equal(await s.makeWorktree({}, 'w'), null);
  assert.equal(s.pendingSetup.path, '/new');
  s.createWorktree = assert.fail;
  s.runWorktreeSetup = async () => ({ok: true});
  await s.makeWorktree({}, 'w');
  assert.equal(s.pickedCwd, '/new');
  assert.equal(s.pendingSetup, null);
});

test('command-enter preserves a background council start through slash prompt expansion', async () => {
  const calls: boolean[] = [];
  const s = componentFunctions(new URL('../src/modules/threads/RuntimeStartComposer.svelte', import.meta.url), ['launch'], {
    busy: false, files: { pending: 0, list: [] }, stageContext: [], flowSlash: [], isFlowCommand: () => false,
    parseInteractiveSlashInput, interactionMode: 'full', councilOn: true, councilReady: true,
    assembleComposerMessage: (t: string) => t, run: (o: {background: boolean}) => calls.push(o.background),
  });
  for (const prompt of ['/plan handle retries', '/review']) {
    s.prompt = prompt;
    await s.launch(true, undefined, true);
  }
  assert.deepEqual(calls, [true, true]);
});

test('a foreground council completing after navigation offers Show without replacing the active panes', async () => {
  const response = deferred<unknown>();
  let opened = 0;
  const notices: string[] = [];
  const { council } = loadSource(new URL('../src/modules/threads/runtime/councilStage.svelte.ts', import.meta.url), {
    '../../../lib/api/client': { api: { post: () => response.promise } },
    '../../../lib/providerModels': {}, '../../../lib/providers': {}, '../../../lib/router.svelte': {},
    '../../../lib/stores/auth.svelte': {}, '../../../lib/stores/providerAccounts.svelte': {},
    '../../../lib/toast.svelte': { toasts: { push: (_: string, title: string) => notices.push(title) } },
    '../threadsStore.svelte': { threads: { openGroup: () => opened++ } },
    './council': {}, './runtimeThreads.svelte': { runtimeThreads: { put() {} } },
  });
  let current = true;
  const start = council.start('ws', {prompt: 'a'}, 'panes', [], () => current);
  current = false;
  response.resolve({ seats: [{ id: 'a' }, { id: 'b' }] });
  await start;
  assert.equal(opened, 0);
  assert.deepEqual(notices, ['Started 2 threads']);
});

for (const kind of ['checkout', 'branch']) {
  test(`a slow ${kind} menu cannot open against another project`, async () => {
    const list = deferred<unknown[]>();
    const shown: unknown[] = [];
    const menu = componentFunctions(new URL('../src/modules/threads/threadGitMenus.ts', import.meta.url), ['openCheckoutMenu', 'openBranchMenu'], {
      gitApi: { readRefs: async () => ({ refs: { local: [] } }) },
      worktreeProjects: { fetchLight: () => list.promise }, git: { statusById: {} }, ws: {},
      ctxMenu: { seq: 1, showAt: (_: unknown, entries: unknown) => shown.push(entries) },
    });
    const anchor = { isConnected: true, closest: () => null };
    let current = true;
    const valid = () => current;
    const start = kind === 'checkout'
      ? menu.openCheckoutMenu(anchor, { id: 'a' }, '/a', assert.fail, undefined, { pending: false }, valid)
      : menu.openBranchMenu(anchor, { id: 'a' }, valid);
    current = false;
    list.resolve([]);
    await start;
    assert.equal(shown.length, 0);
  });
}

test('a pending worktree suggestion cannot move the next send to a previous folder', async () => {
  const base = deferred<string>();
  const s = componentFunctions(stage, ['suggestWorktree', 'chooseNewWorktree', 'setCwd'], {
    stageDraftKey: 'ws:a', pickedCwd: '/a', repo: { id: 'a' }, worktree: null, newWt: null,
    pendingSetup: null, wtError: null, wtProgress: null, cwdError: '', worktreeBase: () => base.promise,
  });
  const start = s.suggestWorktree();
  s.setCwd('/b');
  s.stageDraftKey = 'ws:b';
  base.resolve('main');
  await start;
  const staleSuggestion = s.newWt;
  assert.equal(staleSuggestion, null);
  await s.suggestWorktree();
  assert.equal(s.newWt.base, 'main');
});
