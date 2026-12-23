// Bulk pin against the real thread meta writes (threadMeta.svelte.ts): a pin
// the daemon refuses is named in one error, never counted as pinned.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { Session } from '../src/lib/api/types/sessions.ts';
import { loadSource } from './sourceHarness.ts';

const row = (id: string, patch: Partial<Session> = {}): Session => ({
  id, title: `Thread ${id}`, workspace_id: 'workspace', kind: 'agent', provider: 'claude',
  status: 'idle', cwd: '/repo', provider_session_id: null, connection_id: null,
  created_by: 'user', created_at: '', last_active_at: '', archived: false, meta: {},
  ...patch,
});

function fixture(sessions: Session[], refused: Record<string, string> = {}) {
  const infos: string[] = [];
  const errors: string[][] = [];
  const failures: { title: string; cause: string }[] = [];
  const writes: [string, unknown][] = [];
  const mod = loadSource(new URL('../src/modules/threads/threadBulkActions.ts', import.meta.url), {
    'lib/api/client': { api: {} },
    'lib/api/lane': { inLane() { throw new Error('Unexpected lane call'); }, tagSignal() {} },
    'lib/confirm.svelte': { confirmer: {} },
    'lib/live': { onLive: () => () => {} },
    'lib/router.svelte': { router: {} },
    'lib/stores/auth.svelte': { auth: { me: { id: 'user' } } },
    'lib/toast.svelte': { toasts: { info: (m: string) => infos.push(m), error: (...m: string[]) => errors.push(m) } },
    'lib/toastError': { toastError: (m: string) => errors.push([m]) },
    'lib/stores/workspace.svelte': {
      bulkFailureText: (items: { title: string; cause: string }[]) => { failures.push(...items); return 'batch failures'; },
      ws: {
        getSession: (id: string) => sessions.find((s) => s.id === id) ?? null,
        updateSessionMeta: async (id: string, patch: unknown) => {
          writes.push([id, patch]);
          if (refused[id]) throw new Error(refused[id]);
        },
      },
    },
    'modules/threads/runtime/runtimeThreads.svelte': { runtimeThreads: { get: () => null } },
    'modules/threads/threadsStore.svelte': {
      threads: { isPinned: (id: string) => sessions.find((s) => s.id === id)?.meta.thread_pinned === true },
    },
    'modules/threads/threadMenu': {},
    'modules/threads/flows/flowRunState.svelte': {},
  }, { Error }, { relative: true }) as unknown as typeof import('../src/modules/threads/threadBulkActions.ts');
  return { pin: () => mod.bulkPinThreads(sessions), infos, errors, failures, writes };
}

test('a pin the daemon refuses is reported once, by name, and the batch is not done', async () => {
  const f = fixture([row('a'), row('b'), row('c')], { b: 'viewer access' });
  assert.equal(await f.pin(), false);
  assert.deepEqual(f.infos, ['Pinned 2 threads']);
  assert.deepEqual(f.errors, [['Couldn’t pin threads', 'batch failures']]);
  assert.deepEqual(f.failures.map((x) => ({ ...x })), [{ title: 'Thread b', cause: 'viewer access' }]);
});

test('when every write fails nothing claims to be pinned or unpinned', async () => {
  const pinned = { meta: { thread_pinned: true } };
  const f = fixture([row('a', pinned), row('b', pinned)], { a: 'daemon down', b: 'daemon down' });
  assert.equal(await f.pin(), false);
  assert.deepEqual(f.infos, []);
  assert.deepEqual(f.errors, [['Couldn’t unpin threads', 'batch failures']]);
});

test('a batch that all lands says so and finishes', async () => {
  const f = fixture([row('a'), row('b', { meta: { thread_pinned: true } }), row('c')]);
  assert.equal(await f.pin(), true);
  assert.deepEqual(f.infos, ['Pinned 3 threads']);
  assert.deepEqual(f.errors, []);
  assert.deepEqual(f.writes.map(([id, p]) => [id, { ...(p as object) }]), [
    ['a', { thread_pinned: true }], ['b', { thread_pinned: true }], ['c', { thread_pinned: true }],
  ]);
});
