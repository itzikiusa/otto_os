import * as splitLayoutPure from '../src/lib/stores/splitLayout.ts';
import { test, describe, afterEach } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';
import * as sessionScope from '../src/lib/stores/sessionScope.ts';
import * as sessionPatch from '../src/lib/stores/sessionPatch.ts';
import * as sessionBuckets from '../src/lib/stores/sessionBuckets.ts';

// S13-01: ⌘W / File ▸ Close Tab / End Session used to end the focused pane's
// session from ANY page, and under "Always delete" did so silently.

const activeTimers = new Set<ReturnType<typeof setTimeout>>();

function store(module: string, pref: '' | 'archive' | 'delete', confirmAnswer = true) {
  const deleted: string[] = [];
  const posted: string[] = [];
  const asked: string[] = [];
  // A tiny fake daemon: archive/unarchive flip the row, GET reads it back.
  const row = { id: 's1', workspace_id: 'w', kind: 'agent', status: 'idle', title: 'Agent one', archived: false };
  const api = {
    del: async (path: string) => { deleted.push(path); },
    post: async (path: string) => {
      posted.push(path);
      if (path.endsWith('/archive')) row.archived = true;
      if (path.endsWith('/unarchive')) row.archived = false;
      return { ...row };
    },
    patch: async (path: string) => { posted.push(path); return {}; },
    get: async (path: string) => (path === '/sessions/s1' ? { ...row } : path.startsWith('/sessions?ids=') ? [{ ...row }] : []),
  };
  const confirmer = {
    ask: async (msg: string) => { asked.push(msg); return confirmAnswer; },
    choose: async (msg: string) => { asked.push(msg); return { value: null, remember: false }; },
  };
  // Toasts mirror the real store's contract: the timer can be held (hover /
  // focus), and onClose reports 'expired' when it runs out, 'action' on Undo.
  const undo: (() => Promise<void>)[] = [];
  const held: { expire: () => void; pause: () => void; resume: () => void }[] = [];
  const toasts = {
    info() {}, success() {}, error() {},
    push(_l: string, _t: string, _b: string, ms: number, o: any) {
      let closed = false;
      let handle: ReturnType<typeof setTimeout> | null = null;
      const clear = () => { if (handle) { clearTimeout(handle); activeTimers.delete(handle); handle = null; } };
      const close = (reason: string) => { if (closed) return; closed = true; clear(); o?.onClose?.(reason); };
      const arm = () => {
        clear();
        handle = setTimeout(() => { activeTimers.delete(handle!); handle = null; close('expired'); }, ms);
        activeTimers.add(handle);
      };
      arm();
      held.push({ expire: () => close('expired'), pause: clear, resume: arm });
      if (o?.action) undo.push(async () => { close('action'); await o.action.run(); });
      return 1;
    },
  };
  const layout = { panes: [], focusedIndex: 0, bindKey() {}, restore() {}, retain() {}, replaceSession() {}, persist() {}, removeSession() {}, closeSession() {} };
  const { ws } = loadSource(new URL('../src/lib/stores/workspace.svelte.ts', import.meta.url), {
    '../api/client': { api, getToken: () => 'tok' }, './workflowRuns.svelte': { workflowRuns: { list: [], refresh: async () => {}, apply() {}, clear() {} } }, '../api/workspaces': { fetchWorkspace: async () => ({}) },
    '../router.svelte': { router: { module, parts: [module], go() {} } }, '../toast.svelte': { toasts }, '../toastError': { toastError: () => {} }, '../plural': { plural: (n: number, w: string) => `${n} ${w}` }, '../confirm.svelte': { confirmer },
    './ui.svelte': { ui: { sessionIsolation: false, closeTabPref: pref, setCloseTabPref() {} }, clientId: () => 'test' },
    '../win': { winKey: (key: string) => key }, './splitLayout.svelte': { layout }, './splitLayout': { ...splitLayoutPure, LS_PANES: 'otto_panes_' },
    '../storage': { lsGet: () => null, lsSet() {}, lsRemove() {} },
    '../desktop': { isEmbedded: false }, './runtimeAttention.svelte': { runtimeFlagged: () => 0 }, './sessionScope': sessionScope, './sessionPatch': sessionPatch, './sessionBuckets': sessionBuckets,
    '../lazy-component.svelte': { whenIdle: () => () => {} },
  });
  ws.sessions = [{ id: 's1', workspace_id: 'w', kind: 'agent', status: 'idle', title: 'Agent one', archived: false }];
  ws.statusMap = { s1: 'idle' };
  ws.activeSessionId = 's1';
  ws.tabRefs = ['s1'].map((id: string) => ({ kind: 'session', id }));
  return { ws, deleted, posted, asked, undo, held, row, api };
}

const tick = () => new Promise((r) => setImmediate(r));

describe('closeTabSafety', () => {
afterEach(() => {
  for (const handle of activeTimers) clearTimeout(handle);
  activeTimers.clear();
});

test('⌘W on a non-Agents page never touches the hidden session', async () => {
  for (const module of ['git', 'vault', 'settings', 'home']) {
    const { ws, deleted, posted, asked } = store(module, 'delete');
    assert.equal(ws.closeActiveTab(), false, module);
    await tick();
    assert.deepEqual(deleted, [], `${module}: nothing deleted`);
    assert.deepEqual(posted, [], `${module}: nothing archived`);
    assert.deepEqual(asked, [], `${module}: no dialog about a session the user cannot see`);
  }
});

test('"Always delete": no dialog, but archive first and delete only after the Undo window', async () => {
  const { ws, deleted, posted, asked } = store('agents', 'delete');
  ws.applyArchiveState = () => {};
  ws.unarchiveAndOpen = async () => { posted.push('unarchive'); };
  await ws.deleteWithUndo('s1', 20);
  assert.deepEqual(posted, ['/sessions/s1/archive'], 'archived (stopped, history kept) at once');
  assert.deepEqual(deleted, [], 'not deleted yet');
  await new Promise((r) => setTimeout(r, 40));
  assert.deepEqual(deleted, ['/sessions/s1'], 'deleted when the Undo window ran out');
  assert.deepEqual(asked, [], 'the remembered choice is honoured: no dialog');
});

test('Undo inside the window keeps the session', async () => {
  const { ws, deleted, posted, undo } = store('agents', 'delete');
  ws.applyArchiveState = () => {};
  ws.unarchiveAndOpen = async () => { posted.push('unarchive'); };
  await ws.deleteWithUndo('s1', 20);
  assert.equal(undo.length, 1);
  await undo[0]();
  await new Promise((r) => setTimeout(r, 40));
  assert.deepEqual(deleted, [], 'never deleted');
  assert.deepEqual(posted, ['/sessions/s1/archive', 'unarchive']);
});

test('⌘W closes the view like the ×: the session keeps running whatever the End preference', async () => {
  for (const pref of ['', 'archive', 'delete'] as const) {
    const { ws, deleted, posted, asked } = store('agents', pref);
    ws.statusMap = { s1: 'working' };
    assert.equal(ws.closeActiveTab(), true);
    await tick();
    assert.deepEqual(asked, [], `${pref}: no question`);
    assert.deepEqual(posted, [], `${pref}: not archived`);
    assert.deepEqual(deleted, [], `${pref}: not deleted`);
    assert.deepEqual([...ws.openTabs], [], `${pref}: the tab is gone`);
    assert.deepEqual([...ws.recentlyClosed], ['s1'], `${pref}: ⌘⇧T brings it back`);
  }
});

test('"Always delete": explicit Delete removes idle and working agents without asking', async () => {
  for (const status of ['idle', 'working']) {
    const { ws, deleted, posted, asked } = store('agents', 'delete', false);
    ws.sessions[0].provider = 'claude';
    ws.statusMap = { s1: status };
    await ws.requestDeleteSession('s1');
    assert.deepEqual(deleted, ['/sessions/s1'], `${status}: explicit Delete honours the preference`);
    assert.deepEqual(posted, []);
    assert.deepEqual(asked, [], `${status}: no confirmation`);
    assert.deepEqual(ws.sessions, [], 'deleted session leaves the live list');
    assert.deepEqual([...ws.openTabs], [], 'deleted session tab closes');
  }
});

test('"Always delete": closing a working agent keeps the Undo window without asking', async () => {
  const { ws, deleted, posted, asked, undo } = store('agents', 'delete', false);
  ws.sessions[0].provider = 'claude';
  ws.statusMap = { s1: 'working' };
  await ws.requestCloseTab('s1');
  try {
    assert.deepEqual(posted, ['/sessions/s1/archive'], 'close stops the agent with history retained for Undo');
    assert.deepEqual(deleted, [], 'close does not immediately delete history');
    assert.deepEqual(asked, []);
    assert.equal(undo.length, 1, 'Undo remains available');
  } finally {
    ws.cancelPendingDelete('s1');
  }
});

// Sweep 2026-10-11 prefs S-2: "Always archive" still asked before closing a
// working agent — the same class of bug #101 fixed for "Always delete".
test('"Always archive": closing or archiving a working agent archives without asking', async () => {
  const { ws, deleted, posted, asked } = store('agents', 'archive', false);
  ws.sessions[0].provider = 'claude';
  ws.statusMap = { s1: 'working' };
  ws.applyArchiveState = () => {};
  await ws.requestCloseTab('s1');
  assert.deepEqual(asked, [], 'the remembered choice is honoured mid-turn');
  assert.deepEqual(posted, ['/sessions/s1/archive']);
  assert.deepEqual(deleted, [], 'archive never deletes');

  const explicit = store('agents', 'archive', false);
  explicit.ws.sessions[0].provider = 'claude';
  explicit.ws.statusMap = { s1: 'working' };
  assert.equal(await explicit.ws.requestArchive('s1'), true);
  assert.deepEqual(explicit.asked, []);
  assert.deepEqual(explicit.posted, ['/sessions/s1/archive']);
});

test('"Always archive" still asks before archiving a session an engine run owns', async () => {
  const { ws, posted, asked } = store('home', 'archive', false);
  ws.sessions = [];
  ws.statusMap = {};
  assert.equal(await ws.requestArchive('bg1', { working: true, title: 'Step 3', engine: 'workflow' }), false);
  assert.equal(asked.length, 1);
  assert.match(asked[0], /workflow run that owns it/);
  assert.deepEqual(posted, []);
});

test('explicit Delete without "Always delete" still asks before stopping a working agent', async () => {
  for (const pref of ['', 'archive'] as const) {
    const { ws, deleted, posted, asked } = store('agents', pref, false);
    ws.sessions[0].provider = 'claude';
    ws.statusMap = { s1: 'working' };
    await ws.requestDeleteSession('s1');
    assert.equal(asked.length, 1);
    assert.match(asked[0], /working right now/);
    assert.deepEqual(deleted, [], 'cancel keeps the session');
    assert.deepEqual(posted, []);
    assert.deepEqual([...ws.openTabs], ['s1']);
  }
});

test('"Always delete": bulk close still confirms once and Cancel preserves every session', async () => {
  const { ws, deleted, posted, asked } = store('agents', 'delete', false);
  ws.sessions = [...ws.sessions, { ...ws.sessions[0], id: 's2', title: 'Agent two' }];
  ws.statusMap = { s1: 'working', s2: 'idle' };
  ws.tabRefs = ['s1', 's2'].map((id: string) => ({ kind: 'session', id }));
  await ws.requestCloseTabs(['s1', 's2']);
  assert.equal(asked.length, 1);
  assert.match(asked[0], /deletes 2 sessions/);
  assert.match(asked[0], /Usage may keep titles and times/);
  assert.deepEqual(deleted, []);
  assert.deepEqual(posted, []);
  assert.deepEqual([...ws.openTabs], ['s1', 's2']);
});

// S13-301: every way back from the archive cancels the pending delete.
test('"Always delete" then ⌘⇧T: the reopened session is never deleted', async () => {
  const { ws, deleted, posted } = store('agents', 'delete');
  ws.currentId = 'w'; // the fake daemon's row belongs to this workspace
  ws.closeTab = (id: string) => { ws.tabRefs = ws.tabRefs.filter((t: { id: string }) => t.id !== id); ws.recentlyClosed = [...ws.recentlyClosed, id]; };
  await ws.deleteWithUndo('s1', 20);
  assert.ok(ws.recentlyClosed.includes('s1'));
  await ws.reopenClosedTab();
  assert.ok(posted.includes('/sessions/s1/unarchive'), 'reopen unarchived it');
  await new Promise((r) => setTimeout(r, 60));
  assert.deepEqual(deleted, [], 'no DELETE after the grace period');
});

test('"Always delete" then Archived ▸ Restore: no DELETE', async () => {
  const { ws, deleted } = store('agents', 'delete');
  await ws.deleteWithUndo('s1', 20);
  await ws.unarchiveSession('s1');
  await new Promise((r) => setTimeout(r, 60));
  assert.deepEqual(deleted, []);
});

test('"Always delete" then another window restores it: the re-check keeps it', async () => {
  const { ws, deleted, row } = store('agents', 'delete');
  await ws.deleteWithUndo('s1', 20);
  row.archived = false; // restored elsewhere; this window missed the event
  await new Promise((r) => setTimeout(r, 60));
  assert.deepEqual(deleted, [], 'the server row is live again: never DELETE');
});

test('a toast held open past the grace period still lets Undo win', async () => {
  const { ws, deleted, posted, undo, held } = store('agents', 'delete');
  ws.unarchiveAndOpen = async () => { posted.push('unarchive'); };
  await ws.deleteWithUndo('s1', 20);
  held[0].pause(); // pointer on the toast
  await new Promise((r) => setTimeout(r, 60));
  assert.deepEqual(deleted, [], 'a paused toast pauses the delete');
  await undo[0]();
  assert.deepEqual(posted, ['/sessions/s1/archive', 'unarchive']);
  await new Promise((r) => setTimeout(r, 40));
  assert.deepEqual(deleted, []);
});

test('an expired Undo from an earlier close never commits a later close of the same session', async () => {
  const { ws, deleted, held, undo } = store('agents', 'delete');
  ws.currentId = 'w';
  await ws.deleteWithUndo('s1');
  await ws.unarchiveSession('s1');
  await ws.deleteWithUndo('s1');
  held[0].expire();
  await tick();
  assert.deepEqual(deleted, []);
  await undo[1]();
  assert.deepEqual(deleted, []);
});

test('bulk deletion never includes a tab loaded after the confirmation was shown', async () => {
  const { ws, deleted, asked } = store('agents', 'delete');
  ws.sessions = [ws.sessions[0], {...ws.sessions[0], id: 's2'}];
  ws.tabRefs = ['s1','s2','pending'].map(id => ({kind:'session', id}));
  const close = ws.requestCloseTabs(['s1','s2','pending']);
  ws.sessions = [...ws.sessions, {...ws.sessions[0], id: 'pending'}];
  await close;
  assert.match(asked[0], /deletes 2 sessions/);
  assert.deepEqual(deleted, ['/sessions/s1','/sessions/s2']);
});

test('Restore requested before toast expiry protects the transcript while the daemon is slow', async () => {
  const { ws, api, row, deleted, held } = store('agents', 'delete');
  ws.currentId = 'w';
  await ws.deleteWithUndo('s1');
  const pending = deferred<typeof row>();
  api.post = () => pending.promise;
  const restore = ws.unarchiveSession('s1');
  held[0].expire();
  await tick();
  pending.resolve({...row, archived: false});
  await restore;
  assert.deepEqual(deleted, []);
});

test('a delayed close acknowledgement cannot supersede a second close and its Undo', async () => {
  const { ws, api, row, undo, held, deleted } = store('agents', 'delete');
  ws.currentId = 'w';
  const original = api.post;
  const first = deferred<typeof row>();
  api.post = () => first.promise;
  const oldClose = ws.deleteWithUndo('s1');
  ws.applyEvent({type:'session_archive_changed', session: {...row, archived: true}});
  api.post = original;
  await ws.unarchiveSession('s1');
  await ws.deleteWithUndo('s1');
  first.resolve({...row, archived: true});
  await oldClose;
  assert.equal(undo.length, 1);
  await undo[0]();
  for (const toast of held) toast.expire();
  await tick();
  assert.deepEqual(deleted, []);
});

test('a late close reply does not close a newly restored tab through the fallback', async () => {
  const { ws, api, row } = store('agents', 'archive');
  ws.currentId = 'w';
  const first = deferred<typeof row>();
  api.post = () => first.promise;
  const close = ws.requestCloseTab('s1');
  await tick();
  ws.applyEvent({type:'session_archive_changed', session: {...row, archived: true}});
  ws.applyEvent({type:'session_archive_changed', session: {...row, archived: false}});
  ws.tabRefs = [{kind: 'session', id: 's1'}];
  first.resolve({...row, archived: true});
  await close;
  assert.deepEqual([...ws.openTabs], ['s1']);
});

test('sessionVerbsApply is Agents-only', () => {
  assert.equal(sessionScope.sessionVerbsApply('agents'), true);
  assert.equal(sessionScope.sessionVerbsApply('git'), false);
});

// S14-301: Classrooms' back row and other workspaces draw "working" from their
// own list; the store's statusMap never saw those rows.
test('requestArchive asks for a working row the store has no status for', async () => {
  const { ws, posted, asked } = store('home', '', false);
  ws.sessions = [];
  ws.statusMap = {};
  assert.equal(await ws.requestArchive('bg1', { working: true, title: 'Step 3', engine: 'workflow' }), false);
  assert.equal(asked.length, 1, 'the working guard asked');
  assert.match(asked[0], /“Step 3” is working right now/);
  assert.match(asked[0], /workflow run that owns it/);
  assert.deepEqual(posted, [], 'cancel archives nothing');
});

test('requestArchive: an idle unknown row archives at once; a busy shell never asks', async () => {
  const idle = store('home', '');
  idle.ws.sessions = [];
  idle.ws.statusMap = {};
  assert.equal(await idle.ws.requestArchive('s9', { working: false, title: 'x', engine: null }), true);
  assert.deepEqual(idle.asked, []);
  assert.deepEqual(idle.posted, ['/sessions/s9/archive']);
  const shell = store('agents', '');
  shell.ws.sessions = [{ id: 's1', workspace_id: 'w', kind: 'agent', provider: 'shell', status: 'working', title: 'zsh', archived: false }];
  shell.ws.statusMap = { s1: 'working' };
  assert.equal(await shell.ws.requestArchive('s1'), true);
  assert.equal(await shell.ws.confirmRestart('s1'), true, 'restart uses the same guard as archive');
  assert.deepEqual(shell.asked, []);
});

test('requestArchive and confirmRestart ask for a working agent', async () => {
  const { ws, asked } = store('agents', '', false);
  ws.sessions = [{ id: 's1', workspace_id: 'w', kind: 'agent', provider: 'claude', status: 'working', title: 'Agent one', archived: false }];
  ws.statusMap = { s1: 'working' };
  assert.equal(await ws.requestArchive('s1'), false);
  assert.equal(await ws.confirmRestart('s1'), false);
  assert.equal(asked.length, 2);
});
});
