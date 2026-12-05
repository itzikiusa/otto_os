import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { Session } from '../src/lib/api/types/sessions.ts';
import { deferred, loadSource } from './sourceHarness.ts';

const row = (id: string, patch: Partial<Session> = {}): Session => ({
  id, title: id, workspace_id: 'workspace', kind: 'agent', provider: 'claude',
  status: 'idle', cwd: '/repo', provider_session_id: null, connection_id: null,
  created_by: 'user', created_at: '', last_active_at: '', archived: false, meta: {},
  ...patch,
});
const runtime = (id: string, patch: Partial<Session> = {}): Session =>
  row(id, { ...patch, meta: { runtime: 'structured', ...patch.meta } });

function fixture(opts: {
  held?: Session[];
  fetched?: Session[];
  attachedRoot?: string;
  routeId?: string;
  remove?: (id: string) => Promise<void>;
  includeAgents?: boolean;
  cancel?: boolean;
} = {}) {
  const calls: string[] = [];
  const messages: string[] = [];
  const failures: string[] = [];
  const errors: string[] = [];
  const state = {
    paneIds: ['working', 'terminal'],
    foldedFamilies: { failed: true, working: true, terminal: false },
    closePane: (id: string) => calls.push(`pane:${id}`),
    unsettle: (id: string) => calls.push(`unsettled:${id}`),
    save: () => {},
  };
  const remove = async (kind: string, id: string) => {
    calls.push(`${kind}:${id}`);
    await opts.remove?.(id);
  };
  const { bulkDeleteThreads, bulkReopenThreads } = loadSource(
    new URL('../src/modules/threads/threadBulkActions.ts', import.meta.url),
    {
      'lib/api/client': { api: { get: async (path: string) => { calls.push(path); return opts.fetched ?? []; } } },
      'lib/api/lane': { inLane() { throw new Error('Unexpected lane call'); }, tagSignal() {} },
      'lib/confirm.svelte': { confirmer: {
        ask: async (message: string) => { messages.push(message); return !opts.cancel; },
        choose: async (message: string, choice: { checkboxLabel: string }) => {
          messages.push(message, choice.checkboxLabel);
          return { value: opts.cancel ? null : 'delete', remember: opts.includeAgents === true };
        },
      } },
      'lib/toast.svelte': { toasts: { info: (message: string) => calls.push(message), error: (message: string, cause: string) => errors.push(message, cause) } },
      'lib/router.svelte': { router: { module: 'threads', parts: ['threads', opts.routeId] } },
      'lib/stores/workspace.svelte': {
        bulkFailureText: (items: { title: string }[]) => { failures.push(...items.map((f) => f.title)); return 'batch failures'; },
        ws: {
          sessions: [], otherWsSessions: [], archivedSessions: [],
          killSession: (id: string) => remove('legacy', id),
          canEditSession: () => true,
          isAgentMidTurn: () => false,
        },
      },
      'modules/threads/runtime/runtimeThreads.svelte': {
        isRuntimeThread: (s: Session) => s.meta.runtime === 'structured',
        asThreadSession: (s: Session) => s,
        runtimeThreads: {
          rows: (closed = false) => (opts.held ?? []).filter((s) => s.archived === closed),
          get: () => null,
          remove: (id: string) => remove('runtime', id),
          reopen: async (id: string) => calls.push(`reopen-runtime:${id}`),
        },
      },
      'modules/threads/threadsStore.svelte': { threads: state },
      'modules/threads/threadMeta.svelte': { threadMeta: { overlay: {} } },
      'modules/threads/threadMenu': { reviveLegacyThread: async (s: Session, show: boolean) => { calls.push(`reopen-legacy:${s.id}:${show}`); return true; } },
      'modules/threads/flows/flowRunState.svelte': {
        flowRunState: { forSession: (id: string) => id === opts.attachedRoot ? { rootSessionId: id, runId: 'flow-run' } : null },
      },
    },
    {},
    { relative: true },
  ) as unknown as typeof import('../src/modules/threads/threadBulkActions.ts');
  return { bulkDeleteThreads, bulkReopenThreads, state, calls, messages, failures, errors };
}

test('bulk delete limits requests to four across runtimes and PTYs, and keeps failed rows', async () => {
  const selected = [
    runtime('working', { status: 'working' }), row('terminal', { archived: true }),
    runtime('closed', { archived: true }), runtime('failed'), row('next'),
  ];
  const pending = new Map(selected.map((s) => [s.id, deferred<void>()]));
  const f = fixture({ routeId: 'working', remove: (id) => pending.get(id)!.promise });
  const done = f.bulkDeleteThreads(selected);
  await new Promise(setImmediate);
  assert.deepEqual(f.calls, ['runtime:working', 'legacy:terminal', 'runtime:closed', 'runtime:failed']);
  assert.match(f.messages[0], /2 archived or closed/);
  assert.match(f.messages[0], /1 working/);
  pending.get('closed')!.resolve();
  await new Promise(setImmediate);
  assert.ok(f.calls.includes('legacy:next'));
  f.state.paneIds = ['terminal']; // A live delete event already pruned the working pane.
  pending.get('failed')!.reject({ status: 403 });
  for (const id of ['working', 'terminal', 'next']) pending.get(id)!.resolve();
  assert.equal(await done, false);
  assert.deepEqual(f.failures, ['failed']);
  assert.deepEqual(f.errors, ['Couldn’t delete threads', 'batch failures']);
  assert.deepEqual({ ...f.state.foldedFamilies }, { failed: true });
  assert.ok(f.calls.includes('pane:working'));
  assert.ok(f.calls.includes('pane:terminal'));
  assert.ok(f.calls.includes('unsettled:closed'));
  assert.ok(!f.calls.includes('unsettled:failed'));
  assert.ok(f.calls.includes('Deleted 4 threads'));
});

test('flow worker opt-in includes closed and unlisted workers once and skips unrelated threads', async () => {
  const root = runtime('flow-root');
  const workerMeta = { source: 'thread_flow', flow_root: false, root_session_id: root.id };
  const selected = runtime('already-selected', { meta: workerMeta });
  const fetched = [
    runtime('closed-worker', { archived: true, meta: workerMeta }),
    runtime('unlinked-worker', { meta: { source: 'thread_flow', flow_root: false, run_id: 'flow-run' } }),
    runtime('wrong-root-worker', { meta: { ...workerMeta, root_session_id: 'other-root', run_id: 'flow-run' } }),
    runtime('unrelated-child', { meta: { parent_session_id: root.id } }),
    selected,
  ];
  for (const includeAgents of [false, true]) {
    const f = fixture({ fetched, held: [fetched[0], selected], attachedRoot: root.id, includeAgents });
    assert.equal(await f.bulkDeleteThreads([root, selected]), true);
    assert.equal(f.messages[1], 'Also delete its 2 flow agents');
    assert.deepEqual(f.calls.filter((call) => call.startsWith('runtime:')), [
      'runtime:flow-root', 'runtime:already-selected',
      ...(includeAgents ? ['runtime:closed-worker', 'runtime:unlinked-worker'] : []),
    ]);
  }
  const cancelled = fixture({ fetched, attachedRoot: root.id, includeAgents: true, cancel: true });
  assert.equal(await cancelled.bulkDeleteThreads([root]), false);
  assert.ok(!cancelled.calls.some((call) => call.startsWith('runtime:')));
});

test('bulk reopen revives previously closed sessions without opening or reviving a live thread', async () => {
  const f = fixture();
  assert.equal(await f.bulkReopenThreads([
    runtime('closed', { archived: true }), row('archived', { archived: true }), runtime('live'),
  ]), true);
  assert.ok(f.calls.includes('reopen-runtime:closed'));
  assert.ok(f.calls.includes('reopen-legacy:archived:false'));
  assert.ok(!f.calls.includes('reopen-runtime:live'));
});
