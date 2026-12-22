import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { Session } from '../src/lib/api/types.ts';
import { isThreadFamilyFolded, linkedArchivedFlowWorkers } from '../src/modules/threads/threadFamilies.ts';
import { loadSource } from './sourceHarness.ts';

const row = (id: string, meta: Record<string, unknown> = {}, archived = false, workspace_id = 'here'): Session =>
  ({ id, title: id, workspace_id, meta, archived }) as Session;

const origins = loadSource(new URL('../src/modules/threads/threadOrigins.ts', import.meta.url), {}, {}, { relative: true });
const root = row('root', { flow_root: true });
const closed = row('closed', { source: 'thread_flow', root_session_id: root.id, runtime: 'structured' }, true);
const archivedLegacy = row('legacy', { source: 'thread_flow', root_session_id: root.id }, true, 'elsewhere');

test('a focused child only opens the default fold; explicit values win', () => {
  assert.equal(isThreadFamilyFolded(undefined, false), true);
  assert.equal(isThreadFamilyFolded(undefined, true), false);
  assert.equal(isThreadFamilyFolded(true, true), true);
  assert.equal(isThreadFamilyFolded(false, false), false);
});

test('only archived Flow workers with an inbox root are attached', () => {
  const unrelated = row('unrelated', { source: 'thread_flow', root_session_id: 'missing' }, true);
  const delegated = row('delegated', { parent_session_id: root.id }, true);
  const archives = [closed, archivedLegacy, unrelated, delegated];
  assert.deepEqual(linkedArchivedFlowWorkers(archives, [root], origins.threadParentId), [closed, archivedLegacy]);
  assert.deepEqual(linkedArchivedFlowWorkers(archives, [], origins.threadParentId), []);
});

function harness(known: Session[], found?: Session, accept = true) {
  const calls: string[] = [];
  const rows = new Map(known.map((s) => [s.id, s]));
  const foldedFamilies = { root: true } as Record<string, boolean>;
  const threads = {
    focusedSessionId: 'source',
    newDraftMode: false,
    inspectorCompact: true,
    inspectorTab: 'flow',
    foldedFamilies,
    setFoldedFamily: (id: string, folded: boolean) => { foldedFamilies[id] = folded; },
    setInspectorOpen: (open: boolean) => calls.push(`inspector:${open}`),
    selectThread: (id: string) => { calls.push(`open:${id}`); },
  };
  const chrome = { stageView: 'prs', maximized: false, threadReveal: null as { id: string } | null };
  const ws = {
    currentId: 'here',
    archivedSessions: known.filter((s) => s.archived && s.meta?.runtime !== 'structured'),
    getAnySession: (id: string) => { const s = rows.get(id); return s && !s.archived ? s : null; },
    getSession: (id: string) => rows.get(id),
    ensureSession: async (id: string) => { calls.push(`ensure:${id}`); return null; },
    select: async (id: string) => { calls.push(`workspace:${id}`); ws.currentId = id; return true; },
  };
  const runtime = {
    isRuntimeThread: (s: Session) => s.meta?.runtime === 'structured',
    asThreadSession: (s: Session) => s,
    runtimeThreads: {
      get: (id: string) => { const s = rows.get(id); return s?.meta?.runtime === 'structured' ? s : undefined; },
      loadOne: async (id: string) => {
        calls.push(`load:${id}`);
        if (!found) throw Object.assign(new Error('raw 404'), { status: 404 });
        rows.set(id, found);
        return found;
      },
    },
  };
  const reveal = loadSource(new URL('../src/modules/threads/threadReveal.ts', import.meta.url), {
    '../../lib/stores/workspace.svelte': { ws },
    './runtime/runtimeThreads.svelte': runtime,
    './threadOrigins': origins,
    './threadsChrome.svelte': { threadsChrome: chrome },
    './threadsStore.svelte': { threads },
  });
  const { openFlowThread } = loadSource(new URL('../src/modules/factory/flows/flowNav.ts', import.meta.url), {
    '../../../lib/confirm.svelte': { confirmer: { ask: async () => { calls.push('confirm'); return accept; } } },
    '../../../lib/router.svelte': { router: { module: 'threads' } },
    '../../../lib/stores/workspace.svelte': { SCRATCH_WORKSPACE_ID: 'scratch', ws },
    '../../../lib/toast.svelte': { toasts: { info: (message: string) => calls.push(message) } },
    '../../../lib/toastError': { toastError: (message: string) => calls.push(message) },
    '../../threads/runtime/runtimeThreads.svelte': runtime,
    '../../threads/threadMenu': { reviveLegacyThread: async (s: Session) => { calls.push(`revive:${s.id}`); return true; } },
    '../../threads/threadReveal': reveal,
    '../../threads/threadsChrome.svelte': { threadsChrome: chrome },
    '../../threads/threadsStore.svelte': { threads },
  });
  return { openFlowThread, calls, threads, chrome };
}

test('Flow navigation reveals a closed runtime worker without reviving it', async () => {
  const { openFlowThread, calls, threads, chrome } = harness([root, closed]);
  await openFlowThread(closed.id);
  assert.deepEqual(calls, ['inspector:false', 'open:closed']);
  assert.equal(threads.foldedFamilies.root, false);
  assert.equal(chrome.threadReveal?.id, closed.id);
  assert.equal(chrome.stageView, null);
});

test('Flow navigation changes workspace and confirms before reviving a legacy archive', async () => {
  const { openFlowThread, calls } = harness([root, archivedLegacy]);
  await openFlowThread(archivedLegacy.id);
  assert.deepEqual(calls, ['workspace:elsewhere', 'confirm', 'revive:legacy', 'inspector:false', 'open:legacy']);
  const cancelled = harness([root, archivedLegacy], undefined, false);
  await cancelled.openFlowThread(archivedLegacy.id);
  assert.deepEqual(cancelled.calls, ['workspace:elsewhere', 'confirm']);
});

test('Flow navigation fetches an unlisted runtime and presents a clear missing-thread message', async () => {
  const loaded = harness([root], closed);
  await loaded.openFlowThread(closed.id);
  assert.deepEqual(loaded.calls, ['ensure:closed', 'load:closed', 'inspector:false', 'open:closed']);
  const missing = harness([root]);
  await missing.openFlowThread('deleted');
  assert.deepEqual(missing.calls, ['ensure:deleted', 'load:deleted', 'That agent’s thread was deleted']);
});
