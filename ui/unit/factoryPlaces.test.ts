// Where a work item may work: Otto's own work folders are never a choice, a
// folder or branch that does not exist is named with its field, and the
// repository search says where it looked.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import { flowRunOfPath, isOttoWorktree } from '../src/lib/flowWorktree.ts';
import { folderGone, placeProblem } from '../src/modules/factory/setup/placeCheck.ts';
import { guarded, reposMatching, repoRows, searchedIn } from '../src/modules/factory/setup/pickerModel.ts';
import { defaultStageFolder } from '../src/modules/threads/newThreadDefaults.ts';

const TREE = '/Users/me/Library/Application Support/Otto/otto-runs/thread-flow-worktrees/01RUN/task-01TASK-0';
const api = { name: 'api', path: '/Users/me/code/api' };
const tree = { name: 'task-01TASK-0', path: TREE };

test('a folder Otto made for a run is known by its path, and its run with it', () => {
  assert.equal(isOttoWorktree(TREE), true);
  assert.equal(isOttoWorktree(`${TREE}/src/deep`), true);
  assert.equal(flowRunOfPath(TREE), '01RUN');
  assert.equal(isOttoWorktree('/data/scheduled/01TASK/worktrees/run-1/api'), true);
  assert.equal(flowRunOfPath('/data/scheduled/01TASK/worktrees/run-1/api'), null);
  for (const p of ['/Users/me/code/api', '/Users/me/code/api/.worktrees/x', '/Users/me/thread-flow-worktrees/x', '', null]) assert.equal(isOttoWorktree(p), false, String(p));
});

test('a new thread never starts in one: not from the last thread, the recent ones or a registered row', () => {
  const ws = { name: 'Code', root_path: '/Users/me/code/api' };
  const base = { workspace: ws, homePath: '/Users/me', repos: [tree, api], recentCwds: [`${TREE}/src`], lastProject: TREE };
  assert.deepEqual(defaultStageFolder(base), { path: api.path, kind: 'repo' });
  assert.deepEqual(defaultStageFolder({ ...base, workspace: { name: 'x', root_path: '' }, repos: [tree] }), { path: '/Users/me', kind: 'home' });
  assert.deepEqual(defaultStageFolder({ ...base, workspace: null }), { path: '/Users/me', kind: 'home' });
});

test('opening an agent’s thread registers nothing, and says whose folder it is', async () => {
  const calls: string[] = [];
  const { threadRepos } = loadSource(new URL('../src/modules/threads/threadRepos.svelte.ts', import.meta.url), {
    '../../lib/api/client': { api: { post: async (_: string, b: { path: string }) => { calls.push(b.path); return { id: 'r', path: b.path }; } } },
    '../../lib/loadError': { loadErrorText: String },
    '../../lib/flowWorktree': { isOttoWorktree },
    '../../lib/stores/git.svelte': { git: { repos: [], allRepos: [], ensureStatus() {} } },
    '../../lib/stores/workspace.svelte': { ws: { currentId: 'a' } },
    './threadsHelpers': { repoForCwd: () => null },
  }, { queueMicrotask });
  assert.equal(threadRepos.repoFor(TREE, 'a'), null);
  assert.equal(threadRepos.checked(TREE, 'a'), true);
  assert.match(threadRepos.ottoFolder(TREE, 'a'), /made by Otto for a run/);
  assert.equal(threadRepos.error(TREE, 'a'), null, 'a fact, not a failure to retry');
  assert.equal(threadRepos.ottoFolder(api.path, 'a'), null);
  assert.equal(threadRepos.repoFor(api.path, 'a'), null);
  await new Promise((r) => setImmediate(r));
  assert.deepEqual(calls, [api.path]);
});

const repo = (name: string, path: string) => ({ id: null, name, path, source: 'workspace', workspace_name: null, last_used_at: null });
test('the repository list: words in any order, never Otto’s folders, and where it looked', () => {
  const list = [repo('checkout-gateway', '/Users/me/code/checkout/checkout-gateway'), repo('web', '/Users/me/code/web'), repo(tree.name, tree.path)] as never;
  assert.deepEqual(reposMatching(list, 'gate checkout').map((r) => r.name), ['checkout-gateway']);
  assert.equal(reposMatching(list, ' ').length, 3);
  assert.deepEqual(repoRows(list).map((r) => r.title), ['checkout-gateway', 'web']);
  assert.equal(searchedIn([]), null);
  assert.equal(searchedIn(['/Users/me/code']), 'Searched in ~/code.');
  assert.equal(searchedIn(['/Users/me/code', '/Users/me/work', '/x']), 'Searched in ~/code, ~/work and /x.');
  assert.equal(searchedIn(Array.from({ length: 9 }, (_, i) => `/r${i}`), 2), 'Searched in /r0, /r1 and 7 more folders.');
  assert.equal(searchedIn(['/a', '/b', '/c'], 2), 'Searched in /a, /b and /c.');
  assert.equal(guarded(['/Users/me/Desktop', '/Users/me/Documents']), 'Not searched, because macOS asks first: ~/Desktop and ~/Documents. Add one to search it.');
  assert.equal(guarded([]), null);
});

const refuse = (status: number, message: string) => Object.assign(new Error(message), { status });
test('a refused plan names the field: the folder, the branch, or neither', async () => {
  const asked: object[] = [];
  const daemon = (bad: (r: { path?: string; base_branch?: string }) => Error | null) => async (r: object) => { asked.push(r); const e = bad(r); if (e) throw e; return {} as never; };
  const req = { kind: 'feature', path: '/w/api', base_branch: 'develp', config: { max_worktrees: 2 } } as never;
  assert.deepEqual(await placeProblem(req, daemon((r) => (r.base_branch ? refuse(400, "invalid: there is no branch 'develp' in api; pick another base branch") : null))),
    { field: 'base', words: 'There is no branch \'develp\' in api; pick another base branch.' });
  assert.deepEqual(asked, [{ kind: 'feature', path: '/w/api' }, { kind: 'feature', path: '/w/api', base_branch: 'develp' }], 'asked again with less each time');
  assert.deepEqual(await placeProblem(req, daemon(() => refuse(403, 'forbidden: it holds credentials'))), { field: 'repo', words: 'It holds credentials.' });
  assert.equal(await placeProblem(req, daemon(() => refuse(500, 'boom'))), null, 'a daemon in trouble blames no field');
  assert.equal(await placeProblem(req, daemon(() => null)), null);
  assert.equal(await placeProblem({ kind: 'feature' } as never, daemon(() => refuse(400, 'x'))), null);
});

test('a folder that is gone is said; one that may not be looked at is left to the daemon', async () => {
  const stat = (r: object | Error) => async () => { if (r instanceof Error) throw r; return r; };
  assert.equal((await folderGone('/x', stat({ exists: false })))?.field, 'repo');
  assert.match((await folderGone('/x', stat({ exists: true, is_dir: false, path: '/x' })))!.words, /a file/);
  assert.equal(await folderGone('/x', stat({ exists: true, is_dir: true, path: '/x', is_git_repo: true })), null);
  assert.equal(await folderGone('/x', stat(refuse(403, 'forbidden: no'))), null);
});
