// error-handling-3-03: a by-id fetch that FAILS is not evidence that the open
// tabs / panes it covers are gone — they (and their last known rows) survive
// the refresh. A successful `?ids=` answer that omits a tab still prunes it.
// error-handling-3-01: a failed list load reads as loadErrorText, not raw text.
// ui-correctness-3-06: a workspace switch clears the old workspace's runs.
import * as splitLayoutPure from '../src/lib/stores/splitLayout.ts';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';
import * as sessionScope from '../src/lib/stores/sessionScope.ts';
import * as sessionPatch from '../src/lib/stores/sessionPatch.ts';
import * as sessionBuckets from '../src/lib/stores/sessionBuckets.ts';

const row = (id: string, workspace_id = 'w') =>
  ({ id, workspace_id, kind: 'agent', status: 'idle', archived: false, title: id, last_active_at: '2026-10-01', meta: {} });

function fixture(get: (path: string) => Promise<unknown>) {
  const api = {
    get, del: async (_path: string) => {},
    patch: async (_path: string, _data: unknown): Promise<unknown> => ({}),
    post: async (_path: string): Promise<unknown> => ({}),
  };
  const route: string[] = [];
  const saved = new Map<string, string>();
  const retained: string[][] = [];
  const cleared: (string | null)[] = [];
  const panes: string[] = [];
  const { ws } = loadSource(new URL('../src/lib/stores/workspace.svelte.ts', import.meta.url), {
    '../api/client': { getToken: () => 'token', api },
    './workflowRuns.svelte': { workflowRuns: { list: [], refresh: async () => {}, apply() {}, clear: (id: string | null = null) => cleared.push(id) } },
    '../api/workspaces': { fetchWorkspace: async () => ({}) },
    '../router.svelte': { router: { mayChangeWorkspace: () => true, go: (p: string) => route.push(p) } }, '../toast.svelte': { toasts: { push() {}, info() {} } }, '../toastError': { toastError() {} },
    '../plural': { plural() {} }, '../confirm.svelte': { confirmer: {} },
    './ui.svelte': { ui: {}, clientId: () => 'test' }, '../win': { winKey: (k: string) => k },
    './splitLayout.svelte': { layout: { panes, focusedIndex: 0, reset() { panes.length = 0; }, replaceSession() {}, addBeside() { return true; }, persist() {}, bindKey() {}, restore() {}, retain: (keep: (r: { kind: string; id: string }) => boolean) => retained.push(panes.filter((id) => keep({ kind: 'session', id }))), setFocusedSession() {} } },
    './splitLayout': { ...splitLayoutPure, LS_PANES: 'panes' },
    '../storage': { lsGet: (k: string) => saved.get(k) ?? null, lsSet: (k: string, v: string) => saved.set(k,v), lsRemove: (k: string) => saved.delete(k) }, '../desktop': { isEmbedded: false },
    './runtimeAttention.svelte': { runtimeFlagged: () => 0 }, './sessionScope': sessionScope, './sessionPatch': sessionPatch, './sessionBuckets': sessionBuckets,
    '../lazy-component.svelte': { whenIdle: () => () => {} },
  });
  ws.currentId = 'w';
  ws.archivedKnown = true; // no idle archive probe
  // The harness does not run Svelte reactivity: derive the lookup live.
  Object.defineProperty(ws, 'sessionById', { get: () => new Map(ws.sessions.map((s: any) => [s.id, s])) });
  Object.defineProperty(ws, 'plainAgentSessions', { get: () => sessionBuckets.bucketSessions(ws.sessions).plainAgent });
  return { ws, retained, cleared, panes, api, route, saved };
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

test('list snapshots preserve newer status events before and after the frame flush', async () => {
  const { deferred } = await import('./sourceHarness.ts');
  for (const flush of [true, false]) {
    const current = deferred<unknown>();
    const other = deferred<unknown>();
    const { ws } = fixture(async (path) => {
      if (path.startsWith('/workspaces/w/sessions')) return current.promise;
      if (path.startsWith('/sessions?archived=false')) return other.promise;
      return [];
    });
    ws.workspaces = [{ id: 'w' }, { id: 'w2' }];
    ws.allWorkspaces = true;
    ws.sessions = [row('s')];
    ws.otherWsSessions = [row('t', 'w2')];
    const reads = Promise.all([ws.refreshSessions(), ws.refreshOtherSessions()]);
    for (const [session_id, workspace_id] of [['s', 'w'], ['t', 'w2']]) {
      ws.applyEvent({ type: 'session_status', session_id, workspace_id, status: 'working' });
    }
    if (flush) ws.flushStatus();
    current.resolve([{ ...row('s'), prompt_waiting: true }]);
    other.resolve([{ ...row('t', 'w2'), prompt_waiting: true }]);
    await reads;
    ws.flushStatus();
    for (const s of [ws.sessions[0], ws.otherWsSessions[0]]) {
      assert.equal(ws.statusMap[s.id], 'working');
      assert.equal(s.status, 'working');
      assert.equal(ws.needsYou[s.id], undefined);
      assert.notEqual(s.last_active_at, '2026-10-01');
    }
    // The next snapshot starts AFTER the event. It can repair missed events.
    await Promise.all([ws.refreshSessions(), ws.refreshOtherSessions()]);
    for (const id of ['s', 't']) {
      assert.equal(ws.statusMap[id], 'idle');
      assert.equal(ws.needsYou[id], true);
    }
  }
});

test('a PTY prompt edge wins over an older idle list even if status never changed', async () => {
  const { deferred } = await import('./sourceHarness.ts');
  const d = deferred<unknown>();
  const { ws } = fixture(async path => path.startsWith('/workspaces/w/sessions') ? d.promise : []);
  const read = ws.refreshSessions();
  ws.applyEvent({ type: 'session_attention', session_id: 's', workspace_id: 'w', reason: 'prompt_open' });
  d.resolve([{ ...row('s'), prompt_waiting: false }]);
  await read;
  assert.equal(ws.needsYou.s, true);
  await ws.refreshSessions();
  assert.equal(ws.needsYou.s, undefined, 'a later reconnect snapshot repairs a missed close');
});

test('a list read restores a closing question, and a newer edge wins over an older list', async () => {
  const { deferred } = await import('./sourceHarness.ts');
  const waiting = { kind: 'question', text: 'Red or blue?' };
  const asks = [{ ...row('s'), prompt_waiting: false, waiting }];
  const reads: Promise<unknown>[] = [Promise.resolve(asks)];
  const { ws } = fixture(async path => path.startsWith('/workspaces/w/sessions') ? reads.shift() ?? [] : []);
  await ws.refreshSessions();
  assert.equal(ws.needsYou.s, true);
  assert.deepEqual(ws.sessions[0].waiting, waiting);
  const d = deferred<unknown>();
  reads.push(d.promise);
  const read = ws.refreshSessions();
  ws.applyEvent({ type: 'session_attention', session_id: 's', workspace_id: 'w', reason: 'question_closed' });
  d.resolve(asks);
  await read;
  assert.equal(ws.needsYou.s, undefined);
  assert.equal(ws.sessions[0].waiting, null);
});

test('an obsolete archive failure cannot replace the new workspace page or interrupt paging', async () => {
  let late!: (error: unknown) => void;
  const { ws } = fixture((path) => path.startsWith('/workspaces/w/sessions?archived=')
    ? new Promise<never>((_, reject) => { late = reject; })
    : Promise.resolve([]));
  const first = ws.loadArchived();
  ws.currentId = 'w2';
  ws.resetArchived();
  await ws.loadArchived();
  late(new TypeError('old request failed'));
  await first;
  assert.equal(ws.archivedLoading, false);
  assert.equal(ws.archivedLoaded, true);
  assert.equal(ws.archivedPages, 1);
  assert.equal(ws.archivedError, null);
});

test('retry after a failed older page keeps the original cursor and advances once', async () => {
  const cursors: string[] = [];
  const { ws } = fixture(async (path) => {
    if (!path.startsWith('/workspaces/w/sessions?archived=')) return [];
    if (!path.includes('&before=')) {
      return Array.from({ length: 100 }, (_, i) => ({ ...row('past-' + i), archived: true, created_at: new Date(i).toISOString() }));
    }
    cursors.push(path);
    if (cursors.length === 1) throw new TypeError('Load failed');
    return [];
  });
  await ws.loadArchived();
  assert.ok(ws.archivedHasMore);
  await assert.rejects(ws.loadArchived(true));
  assert.equal(ws.archivedPages, 1);
  assert.ok(ws.archivedError);
  await ws.loadArchived(ws.archivedLoaded);
  assert.equal(cursors[0], cursors[1]);
  assert.equal(ws.archivedPages, 2);
  assert.equal(ws.archivedError, null);
  assert.equal(ws.archivedHasMore, false);
});

test('reconnection clears a missed resolution without hiding a newer hook notification', async () => {
  const { deferred } = await import('./sourceHarness.ts');
  const d = deferred<unknown>();
  const { ws } = fixture(async path => path.startsWith('/workspaces/w/sessions') ? d.promise : []);
  ws.markNeedsYou('earlier', { noticeAt: 1000 });
  const read = ws.refreshSessions();
  ws.markNeedsYou('during', { noticeAt: 2000 });
  d.resolve(['earlier', 'during'].map(id => ({ ...row(id), status: 'working', prompt_waiting: false })));
  await read;
  assert.equal(ws.needsYou.earlier, undefined);
  assert.equal(ws.needsYou.during, true);
  ws.applyEvent({ type: 'session_attention', session_id: 'during', workspace_id: 'w', reason: 'prompt_closed' });
  assert.equal(ws.needsYou.during, undefined);
});

test('a new tab survives a list refresh started before session_created', async () => {
  const { ws } = fixture(async () => []);
  const read = ws.refreshSessions();
  ws.applyEvent({type: 'session_created', session: row('new')});
  ws.applyEvent({type: 'session_status', session_id: 'new', status: 'working'});
  ws.tabRefs = [{kind: 'session', id: 'new'}];
  await read;
  ws.flushStatus();
  assert.deepEqual([...ws.openTabs], ['new']);
  assert.equal(ws.getSession('new')?.status, 'working');
  assert.equal(ws.otherWsSessions.length, 0);
});

test('rename and metadata events outlive older own and grouped session lists', async () => {
  const { ws } = fixture(async path => path.startsWith('/workspaces/w/sessions') ? [row('s')] :
    path.startsWith('/sessions?archived=false') ? [row('t','w2')] : []);
  ws.workspaces = [{id: 'w'}, {id: 'w2'}];
  ws.allWorkspaces = true;
  ws.sessions = [row('s')];
  ws.otherWsSessions = [row('t','w2')];
  const read = Promise.all([ws.refreshSessions(), ws.refreshOtherSessions()]);
  for (const session_id of ['s','t']) {
    ws.applyEvent({type: 'session_renamed', session_id, title: 'renamed'});
    ws.applyEvent({type: 'session_meta_updated', session_id, meta: {label: 'updated'}});
  }
  await read;
  for (const s of [ws.sessions[0], ws.otherWsSessions[0]]) {
    assert.equal(s.title, 'renamed');
    assert.equal(s.meta.label, 'updated');
  }
});

test('archive and restore stay in the right lists across concurrent stale pages', async () => {
  const archived = { ...row('arch'), archived: true, created_at: '2026-10-02' };
  const restored = { ...row('back'), created_at: '2026-10-01' };
  const { ws } = fixture(async path => path.startsWith('/workspaces/w/sessions?archived=true')
    ? [{...restored, archived: true}] : path.startsWith('/workspaces/w/sessions') ? [row('arch')] : []);
  ws.sessions = [row('arch')];
  ws.closeTab = () => {};
  const read = Promise.all([ws.refreshSessions(), ws.loadArchived()]);
  ws.applyEvent({type: 'session_archive_changed', session: archived});
  ws.applyEvent({type: 'session_archive_changed', session: restored});
  await read;
  assert.deepEqual(Array.from(ws.sessions, (s: any) => s.id), ['back']);
  assert.deepEqual(Array.from(ws.archivedSessions, (s: any) => s.id), ['arch']);
});

test('session_removed wins over a pending fetch by id and a delayed status event', async () => {
  const { ws } = fixture(async () => [row('gone')]);
  const read = ws.ensureSession('gone');
  ws.applyEvent({type: 'session_removed', session_id: 'gone'});
  ws.applyEvent({type: 'session_status', session_id: 'gone', status: 'exited'});
  assert.equal(await read, null);
  ws.flushStatus();
  assert.equal(ws.getSession('gone'), null);
});

test('a late status cannot undo removal while the list refresh is in flight', async () => {
  const { ws } = fixture(async path => path.startsWith('/workspaces/w/sessions') ? [row('gone')] : []);
  const read = ws.refreshSessions();
  ws.applyEvent({type: 'session_removed', session_id: 'gone'});
  ws.applyEvent({type: 'session_status', session_id: 'gone', status: 'exited'});
  await read;
  ws.flushStatus();
  assert.equal(ws.getSession('gone'), null);
});

test('HTTP creation survives a pre-existing read before its socket event arrives', async () => {
  const { ws } = fixture(async () => []);
  ws.navigateToSession = () => {};
  const read = ws.refreshSessions();
  ws.addSession(row('new'));
  await read;
  assert.equal(ws.getSession('new')?.title, 'new');
});

test('late launch response cannot undo a working event during prompt handoff', () => {
  const { ws } = fixture(async () => []);
  ws.navigateToSession = () => {};
  ws.applyEvent({type: 'session_created', session: row('new')});
  ws.applyEvent({type: 'session_status', session_id: 'new', status: 'working'});
  ws.flushStatus();
  ws.addSession(row('new'));
  assert.equal(ws.statusMap.new, 'working');
  assert.equal(ws.getSession('new').status, 'working');
});

test('a created, resumed or restored session keeps saying how its status is known', async () => {
  // These answers and events carry the bare row, without the list's extras.
  const { ws, api } = fixture(async () => []);
  const agy = { ...row('s'), provider: 'agy' };
  ws.applyEvent({type: 'session_created', session: agy});
  assert.equal(ws.getSession('s').status_source, 'screen');
  api.post = async () => ({ ...agy });
  await ws.resumeSession('s');
  assert.equal(ws.getSession('s').status_source, 'screen');
  ws.applyEvent({type: 'session_archive_changed', session: { ...agy, status: 'reconnectable' }});
  assert.equal(ws.getSession('s').status_source, 'screen');
});

test('a create answer that beats its event already says how its status is known', () => {
  // A dialog that posts by itself hands addSession the bare row.
  const { ws } = fixture(async () => []);
  ws.navigateToSession = () => {};
  const agy = { ...row('s'), provider: 'agy' };
  ws.addSession(agy);
  assert.equal(ws.getSession('s').status_source, 'screen');
  ws.applyEvent({type: 'session_created', session: agy});
  assert.equal(ws.getSession('s').status_source, 'screen');
  assert.equal(ws.sessions.length, 1);
});

test('replayed creation respects each workspace and drops rows deleted during the same read', async () => {
  const { ws } = fixture(async () => []);
  ws.workspaces = [{id: 'w'}, {id: 'w2'}];
  ws.allWorkspaces = true;
  const read = Promise.all([ws.refreshSessions(), ws.refreshOtherSessions()]);
  for (const session of [row('here'), row('other', 'w2'), row('gone', 'w2'), row('scratch', 'scratch')]) {
    ws.applyEvent({type: 'session_created', session});
  }
  ws.applyEvent({type: 'session_removed', session_id: 'gone'});
  await read;
  assert.deepEqual(Array.from(ws.sessions, (s: any) => s.id), ['here', 'scratch']);
  assert.deepEqual(Array.from(ws.otherWsSessions, (s: any) => s.id), ['other']);
});

test('a background pane opened by id during refresh survives its earlier shown-list read', async () => {
  const { deferred } = await import('./sourceHarness.ts');
  const pending = deferred<unknown>();
  const { ws } = fixture(async path => path.startsWith('/sessions?ids=') ? [{...row('bg'), meta: {source: 'review'}}] :
    path.startsWith('/workspaces/w/sessions') ? pending.promise : []);
  const read = ws.refreshSessions();
  await ws.ensureSession('bg');
  ws.tabRefs = [{kind: 'session', id: 'bg'}];
  pending.resolve([]);
  await read;
  assert.deepEqual([...ws.openTabs], ['bg']);
  assert.equal(ws.getSession('bg')?.id, 'bg');
});

test('archiving the final workspace detaches rows, tabs and saved selection before scratch answers', async () => {
  const scratch = deferred<unknown>();
  const { ws, panes, saved } = fixture(path => path.includes('/scratch/') ? scratch.promise : Promise.resolve([]));
  ws.workspaces = [{id: 'w'}];
  ws.sessions = [row('old'), row('keep','scratch')];
  ws.tabRefs = [{kind: 'session', id: 'old'}];
  ws.maximizedId = 'old';
  panes.push('old');
  saved.set('otto_workspace', 'w');
  const action = ws.archiveWorkspace('w');
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(ws.currentId, null);
  assert.equal(ws.getSession('old'), null);
  assert.equal(ws.getSession('keep').workspace_id, 'scratch');
  assert.deepEqual([...ws.openTabs], []);
  assert.deepEqual(panes, []);
  assert.equal(ws.maximizedId, null);
  assert.equal(saved.has('otto_workspace'), false);
  scratch.resolve([row('keep','scratch')]);
  await action;
});

test('a scratch-only outage keeps the last known rows and offers a retry', async () => {
  let offline = true;
  const { ws } = fixture(async () => {
    if (offline) throw new TypeError('offline');
    return [row('back','scratch')];
  });
  ws.currentId = null;
  ws.sessions = [row('known','scratch')];
  await ws.refreshSessions();
  assert.ok(ws.sessionsError);
  assert.ok(ws.getSession('known'));
  offline = false;
  await ws.retrySessions();
  assert.equal(ws.sessionsError, null);
  assert.ok(ws.getSession('back'));
});

test('switching into a workspace being removed cannot leave it selected after DELETE', async () => {
  const removed = deferred<void>();
  const { ws, api } = fixture(async () => []);
  api.del = () => removed.promise;
  ws.workspaces = [{id: 'w'}, {id: 'B'}];
  const action = ws.archiveWorkspace('B');
  await ws.select('B');
  removed.resolve();
  await action;
  assert.equal(ws.currentId, 'w');
  assert.deepEqual(Array.from(ws.workspaces, (w: any) => w.id), ['w']);
});

test('grouped list in flight cannot reinsert rows of a removed workspace', async () => {
  const pending = deferred<unknown>();
  const { ws } = fixture(() => pending.promise);
  ws.workspaces = [{id: 'w'}, {id: 'B'}, {id: 'C'}];
  const read = ws.refreshOtherSessions();
  await ws.archiveWorkspace('B');
  pending.resolve([row('old','B'), row('other','C')]);
  await read;
  assert.deepEqual(Array.from(ws.otherWsSessions, (s: any) => s.id), ['other']);
});

test('a queued refresh in A cannot block B layout or issue another request against B', async () => {
  const old = deferred<unknown>();
  let reads = 0;
  const { ws } = fixture(async path => {
    if (path.startsWith('/workspaces/w/sessions')) return old.promise;
    if (path.startsWith('/workspaces/B/sessions')) { reads++; return [row('b','B')]; }
    return [];
  });
  const first = ws.refreshSessions(), second = ws.refreshSessions();
  const switched = ws.select('B');
  await new Promise(resolve => setImmediate(resolve));
  const ready = ws.layoutReady;
  old.resolve([]);
  await Promise.all([first, second, switched]);
  assert.deepEqual([ready, reads], [true, 1]);
});

test('Threads keeps receiving created and restored sessions with the grouped sidebar off', () => {
  const { ws } = fixture(async () => []);
  ws.workspaces = [{id: 'w'}, {id: 'B'}];
  ws.allWorkspaces = false;
  ws.otherWsWanted = 1;
  ws.applyEvent({type: 'session_created', session: row('new','B')});
  ws.applyEvent({type: 'session_archive_changed', session: row('back','B')});
  assert.deepEqual(Array.from(ws.otherWsSessions, (s: any) => s.id), ['new','back']);
  assert.equal(ws.hasArchived, false);
});

test('archive events from a different workspace leave local reopen history and History fold untouched', () => {
  const { ws } = fixture(async () => []);
  ws.recentlyClosed = ['mine'];
  ws.applyEvent({type: 'session_archive_changed', session: {...row('other','B'), archived: true}});
  ws.applyEvent({type: 'session_archive_changed', session: row('other','B')});
  assert.deepEqual([...ws.recentlyClosed], ['mine']);
  assert.equal(ws.hasArchived, false);
});

test('archive Undo from the grouped list selects the owner before navigating', async () => {
  const { ws, api, route } = fixture(async path => path.includes('/B/') ? [row('back','B')] : []);
  ws.workspaces = [{id: 'w'}, {id: 'B'}];
  api.post = async () => row('back','B');
  await ws.unarchiveAndOpen('back');
  assert.equal(ws.currentId, 'B');
  assert.ok(ws.getSession('back'));
  assert.deepEqual(route, ['agents/back']);
});

test('an open tab closed before hydration is not restored from its pending open', async () => {
  const { ws } = fixture(async path => path.includes('/B/') ? [row('b','B')] : []);
  const switching = ws.select('B');
  ws.openSession('b');
  ws.closeTab('b');
  await switching;
  assert.deepEqual([...ws.openTabs], []);
});

test('a late rename response preserves newer status and metadata on the same session', async () => {
  const { ws, api } = fixture(async () => []);
  ws.sessions = [row('a')];
  api.patch = async () => ({...row('a'), title: 'new', meta: {title_source: 'user'}});
  const rename = ws.renameSession('a', 'new');
  ws.applyEvent({type: 'session_status', session_id: 'a', status: 'working'});
  ws.flushStatus();
  ws.applyEvent({type: 'session_meta_updated', session_id: 'a', meta: {foo: 'bar'}});
  await rename;
  const s = ws.getSession('a');
  assert.deepEqual([s.title, s.status, s.meta.foo, s.meta.title_source], ['new','working','bar','user']);
});

test('without a socket, completed rename and meta writes outlive earlier list reads', async () => {
  const old = deferred<unknown>();
  const { ws, api } = fixture(async path => path.startsWith('/workspaces/w/') ? old.promise : []);
  ws.sessions = [row('a')];
  api.patch = async (_path, data) => ({...row('a'), ...data as object});
  const refreshing = ws.refreshSessions();
  await ws.renameSession('a', 'after');
  await ws.updateSessionMeta('a', {label: 'new'});
  old.resolve([row('a')]);
  await refreshing;
  assert.deepEqual([ws.getSession('a').title, ws.getSession('a').meta.label], ['after', 'new']);
});

test('a delayed first rename cannot roll back a second acknowledged rename', async () => {
  const first = deferred<unknown>();
  const { ws, api } = fixture(async () => []);
  ws.sessions = [row('a')];
  api.patch = async () => first.promise;
  const old = ws.renameSession('a','one');
  ws.applyEvent({type: 'session_renamed', session_id: 'a', title: 'one'});
  api.patch = async () => ({...row('a'), title: 'two'});
  await ws.renameSession('a','two');
  first.resolve({...row('a'), title: 'one'});
  await old;
  assert.equal(ws.getSession('a').title, 'two');
});

test('loaded history receives rename and metadata changes from another window', () => {
  const { ws } = fixture(async () => []);
  ws.archivedSessions = [{...row('a'), archived: true}];
  ws.applyEvent({type: 'session_renamed', session_id: 'a', title: 'changed'});
  ws.applyEvent({type: 'session_meta_updated', session_id: 'a', meta: {label: 'new'}});
  const s = ws.archivedSessions[0];
  assert.deepEqual([s.title, s.meta.label], ['changed','new']);
});

test('a context packet defaults to the most recently active eligible current-workspace row', () => {
  const { ws } = fixture(async () => []);
  ws.sessions = [{...row('recent'), last_active_at: '2026-10-04'}, row('older'), {...row('ended'),status: 'exited'},
    {...row('hidden'),meta: {source:'review'}}, row('foreign','scratch')];
  ws.activeSessionId = 'foreign';
  assert.equal(ws.targetAgentId, 'recent');
  ws.activeSessionId = 'older';
  assert.equal(ws.targetAgentId, 'older');
  ws.sessions = ws.sessions.slice(2);
  assert.equal(ws.targetAgentId, null);
});

test('a saved tab closed during hydration stays closed across a second reload', async () => {
  const { ws, saved } = fixture(async path => path.includes('/B/') ? [row('b','B')] : []);
  saved.set('otto_tabs_B', '["b"]');
  const switching = ws.select('B');
  ws.openSession('b');
  ws.closeTab('b');
  await switching;
  ws.adoptPersistedLayout();
  assert.deepEqual([...ws.openTabs], []);
});

test('a split opened during a switch survives layout hydration', async () => {
  const { ws } = fixture(async path => path.includes('/B/') ? [row('b','B')] : []);
  const switching = ws.select('B');
  ws.openInSplit('b');
  await switching;
  assert.deepEqual([...ws.openTabs], ['b']);
});

test('deleting the final loaded history row removes the empty History fold', async () => {
  const { ws } = fixture(async path => path.includes('/w/sessions?archived=true') ? [{...row('old'),archived:true}] : []);
  await ws.loadArchived();
  assert.ok(ws.hasArchived);
  ws.applyEvent({type:'session_removed',session_id:'old'});
  assert.equal(ws.hasArchived,false);
});

test('undo from a delayed restore does not reopen a workspace removed during POST', async () => {
  const { ws, api, route } = fixture(async () => []);
  ws.workspaces = [{id:'w'}, {id:'B'}];
  const pending = deferred<unknown>();
  api.post = () => pending.promise;
  const restored = ws.unarchiveAndOpen('s');
  await ws.archiveWorkspace('B');
  pending.resolve(row('s','B'));
  await restored;
  assert.equal(ws.currentId,'w');
  assert.deepEqual(route,[]);
});

test('reopen hydrates an archived session already cached by the by-id endpoint', async () => {
  const { ws, api, route } = fixture(async () => [{...row('old'),archived:true}]);
  ws.recentlyClosed = ['old'];
  api.post = async () => row('old');
  await ws.ensureSession('old');
  await ws.reopenClosedTab();
  assert.equal(ws.getSession('old').archived, false);
  assert.deepEqual(route,['agents/old']);
});

test('reopen skips a removed workspace before sending any unarchive request', async () => {
  const { ws, api, route } = fixture(async () => [{...row('gone','B'), archived:true}]);
  ws.workspaces = [{id:'w'}];
  ws.sessions = [row('mine')];
  ws.recentlyClosed = ['mine','gone'];
  const posted: string[] = [];
  api.post = async path => { posted.push(path); return row('gone','B'); };
  await ws.reopenClosedTab();
  assert.deepEqual(posted,[]);
  assert.deepEqual(route,['agents/mine']);
});

test('reopen never skips to an older session on a failed lookup, and remains retryable', async () => {
  let offline = true;
  const { ws, route } = fixture(async () => {
    if (offline) throw new TypeError('offline');
    return [row('latest')];
  });
  ws.sessions = [row('older')];
  ws.recentlyClosed = ['older', 'latest'];
  await ws.reopenClosedTab();
  assert.deepEqual(route, []);
  assert.deepEqual([...ws.recentlyClosed], ['older', 'latest']);
  offline = false;
  await ws.reopenClosedTab();
  assert.deepEqual(route, ['agents/latest']);
});

test('a rejected unarchive keeps the tab available for another reopen', async () => {
  const { ws, api, route } = fixture(async () => [{ ...row('arch'), archived: true }]);
  ws.recentlyClosed = ['arch'];
  api.post = async () => { throw new TypeError('offline'); };
  await ws.reopenClosedTab();
  api.post = async () => row('arch');
  await ws.reopenClosedTab();
  assert.deepEqual(route, ['agents/arch']);
});

test('retry of a failed selection preserves pending opens, splits and explicit closes', async () => {
  let offline = true;
  const { ws, saved } = fixture(async path => {
    if (!path.includes('/B/')) return [];
    if (offline) throw new TypeError('offline');
    return ['saved','new','side'].map(id => row(id,'B'));
  });
  saved.set('otto_tabs_B', '["saved"]');
  const selecting = ws.select('B');
  ws.openSession('saved');
  ws.closeTab('saved');
  ws.openSession('new');
  ws.openInSplit('side');
  await selecting;
  assert.ok(ws.sessionsError);
  offline = false;
  await ws.retrySessions();
  assert.deepEqual([...ws.openTabs], ['new','side']);
  ws.adoptPersistedLayout();
  assert.deepEqual([...ws.openTabs], ['new','side']);
});

test('unresolved pinned sessions survive a cold selection and a new tab until retry', async () => {
  let offline = true;
  const { ws, saved } = fixture(async path => {
    if (path.startsWith('/sessions?ids=')) {
      if (offline) throw new TypeError('offline');
      return [{...row('review','B'), meta: {source:'review'}}];
    }
    return path.includes('/B/') ? [row('new','B')] : [];
  });
  saved.set('otto_tabs_B', '["review"]');
  await ws.select('B');
  ws.openSession('new');
  offline = false;
  await ws.retrySessions();
  assert.deepEqual([...ws.openTabs], ['review','new']);
  assert.ok(ws.getSession('review'));
});

test('a transient scratch failure in a selected workspace preserves its known scratch list', async () => {
  let failure = 503;
  const { ws } = fixture(async path => {
    if (path.includes('/scratch/')) throw {status: failure};
    return [row('fresh')];
  });
  ws.sessions = [row('known','scratch')];
  await ws.refreshSessions();
  assert.ok(ws.getSession('fresh'));
  assert.ok(ws.getSession('known'));
  failure = 403;
  await ws.refreshSessions();
  assert.equal(ws.getSession('known'), null);
});

test('a launch finishing in the old workspace reaches the grouped inbox without a socket', async () => {
  const pending = deferred<unknown>();
  const { ws, api, route } = fixture(async () => []);
  ws.workspaces = [{id:'w'}, {id:'B'}];
  api.post = () => pending.promise;
  const launch = ws.createSession({});
  await ws.select('B');
  pending.resolve(row('late'));
  await launch;
  assert.equal(ws.getAnySession('late')?.workspace_id, 'w');
  assert.equal(ws.getSession('late'), null);
  assert.deepEqual(route, []);
});

test('removed workspaces stay out of grouped lists after late restore and create events', async () => {
  const { ws } = fixture(async () => []);
  ws.workspaces = [{id:'w'}, {id:'B'}];
  ws.listSettled = true;
  await ws.archiveWorkspace('B');
  ws.applyEvent({type:'session_created', session:row('late','B')});
  ws.applyEvent({type:'session_archive_changed', session:row('restored','B')});
  assert.deepEqual([...ws.otherWsSessions], []);
});

test('prompt handoff cannot resurrect an agent closed or deleted while launching', async () => {
  for (const removed of [true, false]) {
    const { ws, api, route } = fixture(async () => []);
    api.post = async () => ({session:row('late')});
    const launch = ws.openSessionWithPrompt({}, {route:true});
    ws.applyEvent({type:'session_created', session:row('late')});
    ws.applyEvent(removed ? {type:'session_removed',session_id:'late'} :
      {type:'session_archive_changed',session:{...row('late'),archived:true}});
    await assert.rejects(launch, /no longer available/);
    assert.equal(ws.getSession('late'), null);
    assert.deepEqual(route, []);
  }
});

test('a restart reply cannot undo a working status or rename received during launch', async () => {
  const { ws, api } = fixture(async () => []);
  ws.sessions = [row('a')];
  api.post = async () => ({...row('a'),status:'running'});
  const restarting = ws.restartSession('a');
  ws.applyEvent({type:'session_status',session_id:'a',status:'working'});
  ws.applyEvent({type:'session_renamed',session_id:'a',title:'renamed'});
  ws.flushStatus();
  await restarting;
  assert.ok(ws.isAgentMidTurn('a'));
  assert.deepEqual([ws.getSession('a').status, ws.getSession('a').title], ['working','renamed']);
});

test('a resume acknowledgement updates grouped sessions and outlives an older list without socket events', async () => {
  const pending = deferred<unknown>();
  const { ws, api } = fixture(() => pending.promise);
  ws.workspaces = [{id:'w'}, {id:'B'}];
  const old = {...row('a','B'),status:'reconnectable'};
  ws.otherWsSessions = [old];
  api.post = async () => ({...old, status:'running'});
  const refresh = ws.refreshOtherSessions();
  await ws.resumeSession('a');
  assert.equal(ws.getAnySession('a').status, 'running');
  pending.resolve([old]);
  await refresh;
  assert.equal(ws.getAnySession('a').status, 'running');
  assert.equal(ws.statusMap.a, 'running');
});

test('a stale workspace menu cannot reselect an archived workspace after its removal', async () => {
  const { ws, saved } = fixture(async () => []);
  ws.workspaces = [{id:'w'}, {id:'B'}];
  ws.listSettled = true;
  await ws.archiveWorkspace('B');
  assert.equal(await ws.select('B'), false);
  assert.equal(ws.currentId, 'w');
  assert.notEqual(saved.get('otto_workspace'), 'B');
});

test('a successful workspace creation survives an older workspace discovery response', async () => {
  const list = deferred<unknown>();
  const { ws, api } = fixture(async path => path === '/workspaces' ? list.promise : []);
  api.post = async () => ({id:'new',name:'New'});
  const discovery = ws.load();
  await ws.createWorkspace('New', '~/new');
  list.resolve([{id:'old'}]);
  await discovery;
  assert.equal(ws.currentId, 'new');
  assert.deepEqual(Array.from(ws.workspaces, (w: any) => w.id), ['old','new']);
});

test('deleting a workspace during discovery survives a stale response that still lists it', async () => {
  const list = deferred<unknown>();
  const { ws } = fixture(async path => path === '/workspaces' ? list.promise : []);
  ws.loadedToken = 'token';
  ws.workspaces = [{id:'w'}, {id:'B'}];
  const discovery = ws.load();
  await ws.archiveWorkspace('B');
  list.resolve([{id:'w'},{id:'B'}]);
  await discovery;
  assert.deepEqual(Array.from(ws.workspaces, (w: any) => w.id), ['w']);
});

test('the grouped inbox freshness flag resets on a warm switch even if the previous workspace has rows', async () => {
  const list = deferred<unknown>();
  const { ws } = fixture(async path => path.startsWith('/sessions?archived=false') ? list.promise : []);
  ws.workspaces = [{id:'w'}, {id:'B'}];
  ws.sessions = [row('a')];
  ws.otherWsLoaded = true;
  ws.otherWsLoadedAt = Date.now();
  ws.allWorkspaces = false; // Threads will request grouped sessions when next opened.
  const selecting = ws.select('B');
  assert.equal(ws.otherWsFresh(), false);
  list.resolve([]);
  await selecting;
});

test('a late workspace create keeps the new workspace available without stealing a newer selection', async () => {
  const pending = deferred<unknown>();
  const { ws, api, saved } = fixture(async () => []);
  ws.workspaces = [{id:'w'}, {id:'B'}];
  api.post = () => pending.promise;
  const creating = ws.createWorkspace('Created', '~/created');
  await ws.select('B');
  pending.resolve({id:'created', name:'Created'});
  await creating;
  assert.deepEqual([ws.currentId, saved.get('otto_workspace')], ['B','B']);
  assert.equal(ws.workspaces.at(-1).id, 'created');
});

test('archiving and then restoring before the archive reply preserves the live session and its new tab', async () => {
  const { ws, api } = fixture(async () => []);
  const response = deferred<unknown>();
  const past = { ...row('one'), archived: true, status: 'exited' };
  ws.sessions = [row('one')];
  ws.archivedLoaded = true;
  api.post = () => response.promise;
  const close = ws.archiveSession('one').catch(() => {});
  ws.applyEvent({ type: 'session_archive_changed', session: past });
  ws.applyEvent({ type: 'session_archive_changed', session: row('one') });
  ws.openSession('one');
  response.resolve(past);
  await close;
  assert.equal(ws.getSession('one')?.archived, false);
  assert.deepEqual([...ws.openTabs], ['one']);
  assert.equal(ws.archivedSessions.length, 0);
});

test('deletion during a restore request prevents a phantom row and navigation', async () => {
  const { ws, api, route } = fixture(async () => []);
  const response = deferred<unknown>();
  api.post = () => response.promise;
  const restore = ws.unarchiveAndOpen('one').catch(() => {});
  ws.applyEvent({ type: 'session_removed', session_id: 'one' });
  response.resolve(row('one'));
  await restore;
  assert.equal(ws.getSession('one'), null);
  assert.deepEqual(route, []);
});

test('deleting a history item cannot evict the oldest of ten reopenable tabs', async () => {
  const { ws } = fixture(async () => []);
  const previous = Array.from({length: 10}, (_, i) => 'tab-' + i);
  ws.recentlyClosed = previous;
  await ws.killSession('old');
  assert.deepEqual([...ws.recentlyClosed], previous);
});

test('workspace discovery preserves concurrent settings and name acknowledgements', async () => {
  const list = deferred<unknown>();
  const { ws, api, saved } = fixture(async path => path === '/workspaces' ? list.promise : []);
  const old = {id: 'w', name: 'before', settings: {notes: 'previous'}, my_role: 'admin'};
  ws.workspaces = [old];
  ws.loadedToken = 'token';
  saved.set('otto_workspace', 'w');
  const discovery = ws.load();
  api.patch = async () => ({...old, name: 'renamed', settings: {notes: 'new'}});
  await ws.updateWorkspace('w', {name: 'renamed'});
  await ws.saveNotes('new');
  list.resolve([{ ...old, my_role: 'editor' }]);
  await discovery;
  const current = ws.workspaces[0];
  assert.equal(current.name, 'renamed');
  assert.equal(current.settings.notes, 'new');
  assert.equal(current.my_role, 'editor');
});

test('a delayed workspace rename cannot roll back independently saved notes', async () => {
  const { ws, api } = fixture(async () => []);
  const old = {id: 'w', name: 'before', settings: {notes: 'previous'}};
  ws.workspaces = [old];
  const first = deferred<unknown>();
  api.patch = async (_path, data: any) => data.name ? first.promise : {...old, name: 'after', settings: {notes: 'new'}};
  const rename = ws.updateWorkspace('w', {name: 'after'});
  await ws.saveNotes('new');
  first.resolve({...old, name: 'after'});
  await rename;
  assert.equal(ws.workspaces[0].settings.notes, 'new');
  assert.equal(ws.workspaces[0].name, 'after');
});

test('tile selection made during a warm switch survives hydration and persists', async () => {
  const sessions = [row('a', 'B'), row('b', 'B')];
  const { ws, saved } = fixture(async path => path.startsWith('/workspaces/B/sessions?') ? sessions : []);
  ws.workspaces = [{id: 'w'}, {id:'B'}];
  ws.otherWsSessions = sessions;
  const switched = ws.select('B');
  ws.tileSessions(['a','b']);
  await switched;
  assert.deepEqual([...ws.openTabs], ['a','b']);
  assert.deepEqual(splitLayoutPure.parseTabRefs(saved.get('otto_tabs_B') ?? null).map(t => t.id), ['a','b']);
});

test('Threads mounted during discovery receives its background flows', async () => {
  const { ws } = fixture(async path => path.includes('/w/sessions?') && path.includes('thread_flow') ? [{...row('flow'), meta: {source:'thread_flow'}}] : []);
  const selecting = ws.select('w');
  const release = ws.includeSources('thread_flow');
  await selecting;
  release();
  assert.equal(ws.getSession('flow')?.id, 'flow');
});

test('a workspace switch flushes the last split resize under its original key', () => {
  const saved = new Map<string, string>();
  const { layout } = loadSource(new URL('../src/lib/stores/splitLayout.svelte.ts', import.meta.url), {
    '../win': {winKey: String}, './splitLayout': splitLayoutPure,
  }, {localStorage: {getItem: (k: string) => saved.get(k) ?? null, setItem: (k: string, v: string) => saved.set(k,v)}});
  layout.restore('one', () => true, null);
  layout.tree = splitLayoutPure.split('row', splitLayoutPure.leaf(splitLayoutPure.sessionRef('a')), splitLayoutPure.leaf(splitLayoutPure.sessionRef('b')));
  layout.persist();
  layout.setFrac(layout.tree.key, 0.7);
  layout.reset();
  layout.bindKey('two');
  layout.restore('two', () => true, null);
  layout.flush();
  assert.equal(JSON.parse(saved.get('otto_panes_one')!).tree.frac, 0.7);
  assert.equal(saved.has('otto_panes_two'), false);
});
