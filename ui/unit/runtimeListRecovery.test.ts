import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

test('failed runtime list retains rows, exposes retryable error, and clears it after recovery', async () => {
  let fails = true;
  const oldRow = { id: 'old', workspace_id: 'ws', status: 'idle' };
  const nextRow = { id: 'next', workspace_id: 'ws', status: 'idle' };
  const { runtimeThreads } = loadSource(new URL('../src/modules/threads/runtime/runtimeThreads.svelte.ts', import.meta.url), {
    '../../../lib/api/client': { api: { get: async () => { if (fails) throw new Error('offline'); return [nextRow]; } } },
    '../../../lib/stores/runtimeDraftRecovery.svelte': { installRuntimeDraftRecovery: () => {} },
    '../../../lib/live': { onLive: () => () => {}, appLive: { onResync: () => () => {} } }, '../../../lib/router.svelte': { router: {} },
    '../../../lib/stores/runtimeAttention.svelte': { noteRuntimeWaiting: () => {}, syncRuntimeWaiting: () => {} },
    '../../../lib/stores/uiControl.svelte': { uiControl: { addSource: () => {} } },
    '../threadsStore.svelte': { threads: {} }, '../../../lib/stores/runtimeDrafts.svelte': { runtimeDrafts: { forget: () => () => {} } },
    './childThreads': { inWatchedFamily: () => false, isEngineThread: () => false },
    '../../../lib/providers': { isRuntimeProvider: (p: string) => ['claude', 'codex', 'agy', 'gemini', 'grok', 'opencode', 'pi'].includes(p), RUNTIME_PROVIDERS: ['claude', 'codex', 'agy', 'gemini', 'grok', 'opencode', 'pi'] },
  });
  runtimeThreads.byId = { old: oldRow };
  await assert.rejects(runtimeThreads.load('ws'), /offline/);
  assert.equal(runtimeThreads.byId.old, oldRow);
  assert.equal(runtimeThreads.loaded.ws, true);
  assert.ok(runtimeThreads.loadErrors?.ws);
  fails = false;
  await runtimeThreads.load('ws');
  assert.equal(runtimeThreads.loadErrors.ws, undefined);
  assert.equal(runtimeThreads.byId.old, undefined);
  assert.equal(runtimeThreads.byId.next.id, 'next');
});

test('loadAll adds threads of every workspace (one started on the phone) without dropping held rows', async () => {
  const paths: string[] = [];
  const held = { id: 'here', workspace_id: 'current', status: 'idle' };
  const phone = { id: 'phone', workspace_id: 'other', status: 'running' };
  const { runtimeThreads } = loadSource(new URL('../src/modules/threads/runtime/runtimeThreads.svelte.ts', import.meta.url), {
    '../../../lib/api/client': { api: { get: async (p: string) => { paths.push(p); return [phone]; } } },
    '../../../lib/stores/runtimeDraftRecovery.svelte': { installRuntimeDraftRecovery: () => {} },
    '../../../lib/live': { onLive: () => () => {}, appLive: { onResync: () => () => {} } }, '../../../lib/router.svelte': { router: {} },
    '../../../lib/stores/runtimeAttention.svelte': { noteRuntimeWaiting: () => {}, syncRuntimeWaiting: () => {} },
    '../../../lib/stores/uiControl.svelte': { uiControl: { addSource: () => {} } },
    '../threadsStore.svelte': { threads: {} }, '../../../lib/stores/runtimeDrafts.svelte': { runtimeDrafts: { forget: () => () => {} } },
    './childThreads': { inWatchedFamily: () => false, isEngineThread: () => false },
    '../../../lib/providers': { isRuntimeProvider: (p: string) => ['claude', 'codex', 'agy', 'gemini', 'grok', 'opencode', 'pi'].includes(p), RUNTIME_PROVIDERS: ['claude', 'codex', 'agy', 'gemini', 'grok', 'opencode', 'pi'] },
  });
  runtimeThreads.byId = { here: held };
  await runtimeThreads.loadAll();
  assert.deepEqual(paths, ['/runtime-sessions']);
  assert.equal(runtimeThreads.byId.here, held);
  assert.equal(runtimeThreads.byId.phone.workspace_id, 'other');
});

test('live session.deleted, session.closed, and turn.terminal update the Threads list immediately', () => {
  const listeners: Array<(ev: { event: unknown }) => void> = [];
  const closedPanes: string[] = [];
  const waitingCalls: Array<[string, boolean]> = [];
  const { runtimeThreads } = loadSource(new URL('../src/modules/threads/runtime/runtimeThreads.svelte.ts', import.meta.url), {
    '../../../lib/api/client': { api: { get: async () => [] } },
    '../../../lib/stores/runtimeDraftRecovery.svelte': { installRuntimeDraftRecovery: () => {} },
    '../../../lib/live': {
      onLive: (_types: string[], fn: (ev: { event: unknown }) => void) => { listeners.push(fn); return () => {}; },
      appLive: { onResync: () => () => {} },
    },
    '../../../lib/router.svelte': { router: { module: 'threads' } },
    '../../../lib/stores/runtimeAttention.svelte': {
      noteRuntimeWaiting: (id: string, w: boolean) => { waitingCalls.push([id, w]); },
      syncRuntimeWaiting: () => {},
    },
    '../../../lib/stores/uiControl.svelte': { uiControl: { addSource: () => {} } },
    '../threadsStore.svelte': {
      threads: {
        paneIds: ['t-del'],
        focusedSessionId: 't-other',
        closePane: (id: string) => { closedPanes.push(id); },
      },
    },
    '../../../lib/stores/runtimeDrafts.svelte': { runtimeDrafts: { forget: () => () => {} } },
    './childThreads': { inWatchedFamily: () => false, isEngineThread: () => false },
    '../../../lib/providers': { isRuntimeProvider: () => true, RUNTIME_PROVIDERS: ['claude', 'codex'] },
  });

  const unmount = runtimeThreads.mount();
  assert.equal(listeners.length, 1);
  const emit = listeners[0];
  runtimeThreads.byId = {
    't-stop': { id: 't-stop', workspace_id: 'ws', status: 'working', last_active_at: '2026-12-02T12:00:00Z', background_tasks: [] },
    't-close': { id: 't-close', workspace_id: 'ws', status: 'working', last_active_at: '2026-12-02T12:00:00Z', background_tasks: [{ id: 'bg1' }] },
    't-del': { id: 't-del', workspace_id: 'ws', status: 'idle', last_active_at: '2026-12-02T12:00:00Z', background_tasks: [] },
  };

  // Stopped/interrupted turn clears Working status immediately.
  emit({ event: { session_id: 't-stop', sequence: 2, ts: '2026-12-02T12:01:00Z', type: 'turn.terminal', turn_id: 'turn-1', status: 'interrupted' } });
  assert.equal(runtimeThreads.byId['t-stop'].status, 'idle');
  assert.equal(runtimeThreads.byId['t-stop'].last_turn_status, 'interrupted');

  // session.closed moves thread to closed and clears background tasks.
  emit({ event: { session_id: 't-close', sequence: 3, ts: '2026-12-02T12:02:00Z', type: 'session.closed' } });
  assert.equal(runtimeThreads.byId['t-close'].status, 'closed');
  assert.equal(runtimeThreads.byId['t-close'].background_tasks.length, 0);

  // patchMeta replaces the $state.raw map reference so Svelte subscribers wake up.
  const beforeMap = runtimeThreads.byId;
  runtimeThreads.patchMeta('t-stop', { resume_at: '2026-12-04T06:00:00Z' });
  assert.notEqual(runtimeThreads.byId, beforeMap);
  assert.equal((runtimeThreads.get('t-stop')?.meta as Record<string, unknown> | null)?.resume_at, '2026-12-04T06:00:00Z');

  // session.deleted removes thread from byId and closes open pane.
  emit({ event: { session_id: 't-del', sequence: 4, ts: '2026-12-02T12:03:00Z', type: 'session.deleted' } });
  assert.equal(runtimeThreads.byId['t-del'], undefined);
  assert.equal(runtimeThreads.removed('t-del'), true);
  assert.deepEqual(closedPanes, ['t-del']);
  assert.ok(waitingCalls.some(([id, w]) => id === 't-del' && w === false));
  unmount();
});
