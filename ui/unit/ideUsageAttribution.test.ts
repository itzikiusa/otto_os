import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

test('IDE councils and PTYs keep usage attribution separate from ordinary Threads and source metadata', async () => {
  const posts: Record<string, unknown>[] = [];
  const sessionMeta: Record<string, unknown>[] = [];
  const runtimeThreads = { put() {} };
  const common = {
    '../../../lib/api/client': {
      api: { post: async (_path: string, body: Record<string, unknown>) => {
        posts.push(body);
        return { seats: [{ id: 'first' }, { id: 'second' }] };
      } },
    },
    '../../../lib/providerModels': {},
    '../../../lib/providers': { isRuntimeProvider: (p: string) => p === 'codex' },
    '../../../lib/router.svelte': {},
    '../../../lib/stores/auth.svelte': { auth: {} },
  };
  const { council } = loadSource(new URL('../src/modules/threads/runtime/councilStage.svelte.ts', import.meta.url), {
    ...common,
    '../../../lib/stores/providerAccounts.svelte': {},
    '../../../lib/toast.svelte': { toasts: { push() {} } },
    '../threadsStore.svelte': {},
    './council': { COUNCIL_MIN_SEATS: 2 },
    './runtimeThreads.svelte': { runtimeThreads },
  });
  const { executeIdePromptSend } = loadSource(new URL('../src/modules/ide/agent/ideAgentTurnRunner.svelte.ts', import.meta.url), {
    ...common,
    '../../../lib/ideWorkspacePort.svelte': {},
    '../../../lib/loadError': {},
    '../../../lib/status': {},
    '../../../lib/runtimeThreadPort': {},
    '../../../lib/stores/runtimeDrafts.svelte': {},
    '../../../lib/stores/transcript.svelte': { transcript: { recordOptimisticPrompt() {} } },
    '../../../lib/stores/workspace.svelte': {
      ws: { openSessionWithPrompt: async ({ meta }: { meta: Record<string, unknown> }) => {
        sessionMeta.push(meta);
        return { id: 'pty' };
      } },
    },
    '../ideStore.svelte': {},
    '../store/ideDiffApplier': { stripIdeContextBlocks: (t: string) => t },
    './ideAgentRuntimeOps.svelte': {},
    './ideAgentState.svelte': { ideAgentState: { runtimeSession: { runtimeThreads }, composerUi: { council } } },
    './ideContextBuilders': {},
  });
  const seats = [{ provider: 'codex' }, { provider: 'claude' }];
  const send = { wsId: 'w', files: [], fullPrompt: 'Review', seedText: 'Review', selectSession: async () => {} };
  council.on = true;
  council.seats = seats;
  await executeIdePromptSend({ ...send, provider: 'codex' });
  assert.equal(posts[0].usage_surface, 'ide');
  assert.equal(posts[0].source, undefined);
  await council.start('w', { prompt: 'Review', title: 'Review', cwd: null }, 'background', seats);
  assert.equal(posts[1].usage_surface, undefined, 'background council in Threads stays a thread');
  await executeIdePromptSend({ ...send, provider: 'pty-only' });
  assert.equal(sessionMeta[0].surface, 'threads');
  assert.equal(sessionMeta[0].usage_surface, 'ide');
  assert.equal(sessionMeta[0].source, undefined);
});
