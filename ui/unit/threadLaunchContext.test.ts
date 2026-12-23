import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';
import { placeholderTitle } from '../src/modules/threads/threadTitle.ts';

test('the combined inbox registers no repository in another workspace, even for a shared checkout', async () => {
  const calls: string[] = [];
  const local = { id: 'shared-a', workspace_id: 'a', path: '/shared' };
  const other = { id: 'shared-b', workspace_id: 'b', path: '/shared' };
  const { threadRepos } = loadSource(new URL('../src/modules/threads/threadRepos.svelte.ts', import.meta.url), {
    '../../lib/api/client': { api: { post: async (path: string) => { calls.push(path); return other; } } },
    '../../lib/loadError': { loadErrorText: String },
    '../../lib/flowWorktree': { isOttoWorktree: () => false },
    '../../lib/stores/git.svelte': { git: { repos: [local], allRepos: [], ensureStatus() {} } },
    '../../lib/stores/workspace.svelte': { ws: { currentId: 'a' } },
    './threadsHelpers': { repoForCwd: (path: string, repos: typeof local[]) => repos.find(r => r.path === path) ?? null },
  }, { queueMicrotask });
  assert.equal(threadRepos.forInbox('/shared', 'a'), local);
  assert.equal(threadRepos.forInbox('/shared', 'b'), null);
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(calls, []);
  // Opening the pane authorizes discovery in its own workspace.
  assert.equal(threadRepos.repoFor('/shared', 'b'), null);
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(calls, ['/workspaces/b/repos/detect']);
  assert.equal(threadRepos.forInbox('/shared', 'b'), other);
  assert.equal(threadRepos.forInbox('/shared', 'a'), local);
});

test('a registered ancestor cannot override a nested thread checkout, including after failed detection', async () => {
  const parent = { id: 'outer', workspace_id: 'a', path: '/project' };
  const nested = { id: 'inner', workspace_id: 'a', path: '/project/child' };
  const path = '/project/child/src';
  let calls = 0;
  const { threadRepos } = loadSource(new URL('../src/modules/threads/threadRepos.svelte.ts', import.meta.url), {
    '../../lib/api/client': { api: { post: async () => {
      if (++calls === 1) throw new Error('Offline');
      return nested;
    } } },
    '../../lib/loadError': { loadErrorText: String },
    '../../lib/flowWorktree': { isOttoWorktree: () => false },
    '../../lib/stores/git.svelte': { git: { repos: [parent], allRepos: [], ensureStatus() {} } },
    '../../lib/stores/workspace.svelte': { ws: { currentId: 'a' } },
    './threadsHelpers': { repoForCwd: () => parent },
  }, { queueMicrotask });
  assert.equal(threadRepos.repoFor('/project', 'a'), parent);
  assert.equal(threadRepos.forInbox(path, 'a'), parent);
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(calls, 0);
  assert.equal(threadRepos.repoFor(path, 'a'), null);
  assert.equal(threadRepos.checked(path, 'a'), false);
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(threadRepos.repoFor(path, 'a'), null);
  assert.match(threadRepos.error(path, 'a'), /Offline/);
  threadRepos.retry(path, 'a');
  assert.equal(threadRepos.repoFor(path, 'a'), null);
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(threadRepos.error(path, 'a'), null);
  assert.equal(threadRepos.repoFor(path, 'a'), nested);
  assert.equal(threadRepos.forInbox(path, 'a'), nested);
  assert.equal(calls, 2);
});

function fixture(workspace_id = 'a') {
  const history = deferred<unknown>();
  const starts: { target: string; title: string; prompt: string }[] = [];
  const errors: string[] = [];
  const ws = {
    currentId: 'a',
    async openSessionWithPrompt(req: { title: string; prompt: string }, opts: { scratch: boolean }) {
      starts.push({ target: opts.scratch ? 'scratch' : ws.currentId, ...req });
      return { id: 'side' };
    },
  };
  const { startSideChat } = loadSource(new URL('../src/modules/threads/threadSideChat.ts', import.meta.url), {
    '../../lib/api/client': { api: { get: () => history.promise } },
    '../../lib/providerModels': { resolveSessionThreadConfig: () => ({}), supportsInteractionMode: () => true },
    '../../lib/providers': {}, '../../lib/stores/git.svelte': {},
    '../../lib/stores/transcript.svelte': { transcript: { recordOptimisticPrompt() {} } },
    '../../lib/stores/workspace.svelte': { ws, SCRATCH_WORKSPACE_ID: 'scratch' },
    '../../lib/toastError': { toastError: (_title: string, error: unknown) => errors.push(String(error)) },
    './runtime/runtimeThreads.svelte': { isRuntimeThread: () => false },
    './runtime/runtimeView.svelte': {},
    './threadRepos.svelte': { threadRepos: { repoFor: () => null } },
    './threadsHelpers': { harnessLabel: () => 'Claude', isPlainShellSession: () => false },
    './threadsStore.svelte': {}, './threadUndo': {},
  }, {}, { relative: true });
  const ask = (text: string) => startSideChat({ id: 'main', workspace_id, provider: 'claude', cwd: '/a' }, text);
  return { ask, ws, errors, starts, history };
}

test('a side chat never starts in a workspace entered during the transcript read', async () => {
  const { ask, ws, history, errors, starts } = fixture();
  const pending = ask('review changes');
  ws.currentId = 'b';
  history.resolve({ turns: [] });
  await pending;
  assert.equal(starts.length, 0);
  assert.match(errors[0], /workspace/i);
});

test('scratch side chats keep their explicit target across workspace switches', async () => {
  const { ask, ws, history, starts } = fixture('scratch');
  const pending = ask('review changes');
  ws.currentId = 'b';
  history.resolve({ turns: [] });
  await pending;
  assert.equal(starts[0].target, 'scratch');
});

test('thread titles and side chat context never split an emoji into invalid UTF-16 for Rust JSON strings', async () => {
  const { ask, starts, history } = fixture();
  const prompt = 'a'.repeat(47) + '📎';
  history.resolve({ turns: [{ role: 'user', blocks: [{ kind: 'text', md: 'x'.repeat(598) + '📎?' }] }] });
  await ask(prompt);
  const title = placeholderTitle('a'.repeat(54) + '📎detail', 'fallback');
  const fields = [title, starts[0].title, starts[0].prompt];
  assert.deepEqual(fields.map(s => Buffer.from(s, 'utf8').toString('utf8') === s), [true, true, true]);
  assert.ok(title.length <= 56);
  assert.ok(starts[0].prompt.endsWith(prompt));
});
