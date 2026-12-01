// error-handling-3-03: a by-id fetch that FAILS is not evidence that the open
// tabs / panes it covers are gone — they (and their last known rows) survive
// the refresh. A successful `?ids=` answer that omits a tab still prunes it.
// error-handling-3-01: a failed list load reads as loadErrorText, not raw text.
// ui-correctness-3-06: a workspace switch clears the old workspace's runs.
import * as splitLayoutPure from '../src/lib/stores/splitLayout.ts';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import * as sessionScope from '../src/lib/stores/sessionScope.ts';
import * as sessionPatch from '../src/lib/stores/sessionPatch.ts';
import * as sessionBuckets from '../src/lib/stores/sessionBuckets.ts';

const row = (id: string, workspace_id = 'w') =>
  ({ id, workspace_id, kind: 'agent', status: 'idle', archived: false, title: id, last_active_at: '2026-10-01', meta: {} });

function fixture(get: (path: string) => Promise<unknown>) {
  const retained: string[][] = [];
  const cleared: (string | null)[] = [];
  const panes: string[] = [];
  const { ws } = loadSource(new URL('../src/lib/stores/workspace.svelte.ts', import.meta.url), {
    '../api/client': { getToken: () => 'token', api: { get } },
    './workflowRuns.svelte': { workflowRuns: { list: [], refresh: async () => {}, apply() {}, clear: (id: string | null = null) => cleared.push(id) } },
    '../api/workspaces': { fetchWorkspace: async () => ({}) },
    '../router.svelte': { router: { mayChangeWorkspace: () => true } }, '../toast.svelte': { toasts: {} }, '../toastError': { toastError() {} },
    '../plural': { plural() {} }, '../confirm.svelte': { confirmer: {} },
    './ui.svelte': { ui: {}, clientId: () => 'test' }, '../win': { winKey: (k: string) => k },
    './splitLayout.svelte': { layout: { panes, focusedIndex: 0, bindKey() {}, restore() {}, retain: (keep: (r: { kind: string; id: string }) => boolean) => retained.push(panes.filter((id) => keep({ kind: 'session', id }))), setFocusedSession() {} } },
    './splitLayout': { ...splitLayoutPure, LS_PANES: 'panes' },
    '../storage': { lsGet: () => null, lsSet() {} }, '../desktop': { isEmbedded: false },
    './runtimeAttention.svelte': { runtimeFlagged: () => 0 }, './sessionScope': sessionScope, './sessionPatch': sessionPatch, './sessionBuckets': sessionBuckets,
    '../lazy-component.svelte': { whenIdle: () => () => {} },
  });
  ws.currentId = 'w';
  ws.archivedKnown = true; // no idle archive probe
  // The harness does not run Svelte reactivity: derive the lookup live.
  Object.defineProperty(ws, 'sessionById', { get: () => new Map(ws.sessions.map((s: any) => [s.id, s])) });
  return { ws, retained, cleared, panes };
}

test('a failed by-id chunk keeps its tabs, panes and last known rows', async () => {
  const { ws, panes } = fixture(async (path) => {
    if (path.startsWith('/sessions?ids=')) throw new TypeError('Load failed');
    return [];
  });
  ws.sessions = [row('bg')];
  ws.tabRefs = ['bg'].map((id: string) => ({ kind: 'session', id }));
  panes.push('bg');
  await ws.refreshSessions();
  assert.deepEqual([...ws.openTabs], ['bg']);
  assert.deepEqual([...ws.sessions.map((s: any) => s.id)], ['bg']);
  assert.equal(ws.sessionsError, null);
});

test('a successful by-id answer that omits a tab still prunes the phantom', async () => {
  const { ws, retained } = fixture(async (path) => (path.startsWith('/sessions?ids=') ? [row('live')] : []));
  ws.sessions = [row('gone'), row('live')];
  ws.tabRefs = ['gone', 'live'].map((id: string) => ({ kind: 'session', id }));
  await ws.refreshSessions();
  assert.deepEqual([...ws.openTabs], ['live']);
  assert.ok(retained.length > 0);
});

test('a failed list load shows loadErrorText, not the raw exception', async () => {
  const { ws } = fixture(async (path) => {
    if (path.startsWith('/workspaces/w/')) throw new TypeError('Load failed');
    return [];
  });
  await ws.refreshSessions();
  assert.ok(ws.sessionsError);
  assert.notEqual(ws.sessionsError, 'Load failed');
});

test('switching workspace clears the previous workspace’s workflow runs at once', async () => {
  const { ws, cleared } = fixture(async () => []);
  ws.workspaces = [{ id: 'w2', settings: {} }];
  const switching = ws.select('w2').catch(() => {});
  // Synchronously, before the new workspace's sessions (and runs) load.
  assert.deepEqual(cleared, ['w2']);
  await switching;
});

test('a late runs response for the old workspace is dropped after clear(new id)', async () => {
  let resolve!: (v: unknown) => void;
  const { workflowRuns } = loadSource(new URL('../src/lib/stores/workflowRuns.svelte.ts', import.meta.url), {
    '../api/workflows': { listActiveWorkflowRuns: () => new Promise((r) => { resolve = r; }) },
  });
  const late = workflowRuns.refresh('A');
  workflowRuns.clear('B');
  resolve([{ run_id: 'r1', status: 'running' }]);
  await late;
  assert.equal(workflowRuns.list.length, 0);
});

// Tabs that outlive their session (owner report): a tab never shows an
// archived session, and a removal closes the tab by id whatever workspace the
// event names.
test('an archived by-id row prunes its tab like a missing one', async () => {
  const { ws } = fixture(async (path) => (path.startsWith('/sessions?ids=') ? [{ ...row('arch'), archived: true }, row('live')] : []));
  ws.sessions = [row('arch'), row('live')];
  ws.tabRefs = ['arch', 'live'].map((id: string) => ({ kind: 'session', id }));
  await ws.refreshSessions();
  assert.deepEqual([...ws.openTabs], ['live']);
});

test('session_removed closes the tab whatever workspace the event names', () => {
  const { ws } = fixture(async () => []);
  ws.closeTab = (id: string) => { ws.tabRefs = ws.tabRefs.filter((t: { id: string }) => t.id !== id); };
  ws.sessions = [row('s')];
  ws.tabRefs = ['s', 'other'].map((id: string) => ({ kind: 'session', id }));
  ws.applyEvent({ type: 'session_removed', session_id: 's', workspace_id: 'elsewhere' });
  assert.deepEqual([...ws.openTabs], ['other']);
  assert.deepEqual(ws.sessions, []);
});

test('a workspace switch forgets that the other workspaces were listed; an older answer does not restore it', async () => {
  const { deferred } = await import('./sourceHarness.ts');
  const others: ReturnType<typeof deferred<unknown>>[] = [];
  const { ws } = fixture(async (path) => {
    if (path.startsWith('/sessions?archived=false')) { const d = deferred<unknown>(); others.push(d); return d.promise; }
    return [];
  });
  ws.workspaces = [{ id: 'w', settings: {} }, { id: 'w2', settings: {} }];
  ws.allWorkspaces = true;
  ws.otherWsLoaded = true;
  const stale = ws.refreshOtherSessions();
  const switching = ws.select('w2').catch(() => {});
  assert.equal(ws.otherWsLoaded, false, 'the first-run coach must not read the old answer');
  others[0].resolve([]);
  await stale;
  assert.equal(ws.otherWsLoaded, false, 'the answer for the previous selection');
  await switching;
  const fresh = ws.refreshOtherSessions(); // the switch's own read (select ends with it)
  others.at(-1)!.resolve([]);
  await fresh;
  assert.equal(ws.otherWsLoaded, true);
});

test('an answer that lands after the grouped view was turned off does not count as listed (R3-009)', async () => {
  const { deferred } = await import('./sourceHarness.ts');
  const d = deferred<unknown>();
  const { ws } = fixture(async (path) => (path.startsWith('/sessions?archived=false') ? d.promise : []));
  ws.workspaces = [{ id: 'w', settings: {} }, { id: 'w2', settings: {} }];
  ws.allWorkspaces = true;
  const read = ws.refreshOtherSessions();
  ws.allWorkspaces = false;
  d.resolve([]);
  await read;
  assert.equal(ws.otherWsLoaded, false);
});

test('switching workspace with sessions already in memory re-partitions immediately without wiping to empty', async () => {
  const { deferred } = await import('./sourceHarness.ts');
  const nextOwn = deferred<unknown>();
  const nextScratch = deferred<unknown>();
  const { ws } = fixture(async (path) => {
    if (path.startsWith('/workspaces/w2/sessions')) return nextOwn.promise;
    if (path.startsWith('/workspaces/scratch/sessions')) return nextScratch.promise;
    return [];
  });
  ws.workspaces = [{ id: 'w', settings: {} }, { id: 'w2', settings: {} }, { id: 'w3', settings: {} }];
  ws.allWorkspaces = true;
  ws.otherWsLoaded = true;
  ws.sessions = [row('s-w1', 'w'), row('s-scratch', 'scratch')];
  ws.otherWsSessions = [row('s-w2', 'w2'), row('s-w3', 'w3')];

  const switching = ws.select('w2').catch(() => {});
  // Synchronously — before the daemon responds — sessions are re-partitioned (zero empty flash).
  assert.deepEqual(ws.sessions.map((s: { id: string }) => s.id), ['s-scratch', 's-w2']);
  assert.deepEqual(ws.otherWsSessions.map((s: { id: string }) => s.id), ['s-w1', 's-w3']);
  assert.equal(ws.otherWsLoaded, true, 'otherWsLoaded stays true when already hydrated');

  nextOwn.resolve([row('s-w2', 'w2'), row('s-w2-new', 'w2')]);
  nextScratch.resolve([row('s-scratch', 'scratch')]);
  await switching;
  assert.deepEqual([...ws.sessions.map((s: { id: string }) => s.id)], ['s-w2', 's-w2-new', 's-scratch']);
});
