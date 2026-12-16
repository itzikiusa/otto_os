import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';
import { placeholderTitle } from '../src/modules/threads/threadTitle.ts';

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
