// The "needs you" bell as a raise/lower flag (lib/attention.ts) and the
// workspace store that persists it: raised by a turn end / prompt (the
// daemon's `:waiting` notice), lowered as soon as the operator enters or
// focuses the session, never re-raised by a reload, raised again by the NEXT
// turn end.
import * as splitLayoutPure from '../src/lib/stores/splitLayout.ts';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  emptyAttention, flagged, flaggedIds, forget, mergeAttention, noticeIsNew, parseAttention, raise, see, serializeAttention,
} from '../src/lib/attention.ts';
import { sessionState } from '../src/lib/status.ts';
import { loadSource } from './sourceHarness.ts';
import * as sessionScope from '../src/lib/stores/sessionScope.ts';
import * as sessionPatch from '../src/lib/stores/sessionPatch.ts';
import * as sessionBuckets from '../src/lib/stores/sessionBuckets.ts';

test('raise on turn end, lower on focus, re-raise on the next turn end', () => {
  let a = emptyAttention();
  assert.equal(flagged(a, 's1'), false, 'idle alone is never a flag');
  a = raise(a, 's1', 1000);
  assert.equal(flagged(a, 's1'), true);
  a = see(a, 's1', 1500); // entered / focused, did nothing
  assert.equal(flagged(a, 's1'), false);
  a = see(a, 's1', 1700);
  assert.equal(flagged(a, 's1'), false, 'stays down');
  a = raise(a, 's1', 2000); // next turn end
  assert.equal(flagged(a, 's1'), true);
  assert.deepEqual(flaggedIds(a), ['s1']);
});

test('a raise while the operator watches the session is seen at once', () => {
  const a = raise(emptyAttention(), 's1', 1000, true);
  assert.equal(flagged(a, 's1'), false);
});

test('no re-raise on reload: an answered notice (daemon clock) stays answered', () => {
  let a = raise(emptyAttention(), 's1', 1000);
  a = see(a, 's1', 1500, /* newest notice, daemon clock */ 9_000);
  const reloaded = parseAttention(serializeAttention(a));
  assert.equal(flagged(reloaded, 's1'), false);
  assert.equal(noticeIsNew(reloaded, 's1', 9_000), false, 'the answered notice');
  assert.equal(noticeIsNew(reloaded, 's1', 8_000), false, 'an older one');
  assert.equal(noticeIsNew(reloaded, 's1', 9_001), true, 'a newer one re-raises');
  // An unseen flag survives the reload.
  const unseen = parseAttention(serializeAttention(raise(emptyAttention(), 's2', 900)));
  assert.equal(flagged(unseen, 's2'), true);
});

test('clocks never mix: a skewed daemon time cannot pin or hide a flag', () => {
  // The daemon clock runs far ahead of this client: its notice time only
  // feeds the notice map; raise / seen use the client clock.
  let a = raise(emptyAttention(), 's1', 1000, false, 9e15);
  assert.equal(flagged(a, 's1'), true);
  a = see(a, 's1', 1100, 9e15);
  assert.equal(flagged(a, 's1'), false, 'entering lowers it despite the skew');
  a = raise(a, 's1', 1200, false, 9e15 + 1);
  assert.equal(flagged(a, 's1'), true, 'the next turn end raises it');
  // …and far behind: an old-looking notice time doesn't stop a live raise.
  assert.equal(flagged(raise(see(emptyAttention(), 's2', 5000), 's2', 6000, false, 1), 's2'), true);
});

test('raises never move backwards; windows merge to the latest of each', () => {
  let a = raise(emptyAttention(), 's1', 2000);
  a = raise(a, 's1', 1000);
  assert.equal(a.raised.s1, 2000);
  const other = see(raise(emptyAttention(), 's3', 50), 's1', 2500);
  const m = mergeAttention(a, other);
  assert.equal(flagged(m, 's1'), false);
  assert.equal(flagged(m, 's3'), true);
});

test('storage is bounded and tolerant; forget drops a session', () => {
  assert.deepEqual(parseAttention('nope'), emptyAttention());
  assert.deepEqual(parseAttention('{"raised":{"a":1,"b":"x"},"seen":[1]}'), { raised: { a: 1 }, seen: {}, notice: {} });
  let a = emptyAttention();
  for (let i = 0; i < 10; i++) a = raise(a, `s${i}`, i);
  const kept = parseAttention(serializeAttention(a, 3));
  assert.deepEqual(Object.keys(kept.raised).sort(), ['s7', 's8', 's9']);
  assert.equal(flagged(forget(a, 's9'), 's9'), false);
});

// ── the workspace store ───────────────────────────────────────────────────
function store(storage: Map<string, string>, module = 'agents') {
  const { ws } = loadSource(new URL('../src/lib/stores/workspace.svelte.ts', import.meta.url), {
    '../api/client': { api: {}, getToken: () => 'tok' }, './workflowRuns.svelte': { workflowRuns: { list: [], refresh: async () => {}, apply() {}, clear() {} } }, '../api/workspaces': { fetchWorkspace: async () => ({}) },
    '../router.svelte': { router: { module, parts: [module], go() {} } }, '../toast.svelte': { toasts: { info() {}, success() {}, error() {}, push() { return 1; } } }, '../toastError': { toastError: () => {} }, '../plural': { plural: (n: number, w: string) => `${n} ${w}` }, '../confirm.svelte': { confirmer: {} },
    './ui.svelte': { ui: { sessionIsolation: false, closeTabPref: '', setCloseTabPref() {} }, clientId: () => 'test' },
    '../win': { winKey: (key: string) => key }, './splitLayout.svelte': { layout: { panes: [], focusedIndex: 0, bindKey() {}, restore() {}, retain() {}, replaceSession() {}, persist() {}, removeSession() {}, closeSession() {} } }, './splitLayout': { ...splitLayoutPure, LS_PANES: 'otto_panes_' },
    '../storage': { lsGet: (k: string) => storage.get(k) ?? null, lsSet: (k: string, v: string) => void storage.set(k, v), lsRemove: (k: string) => void storage.delete(k) },
    '../desktop': { isEmbedded: false }, './runtimeAttention.svelte': { runtimeFlagged: () => 0 }, './sessionScope': sessionScope, './sessionPatch': sessionPatch, './sessionBuckets': sessionBuckets,
    '../lazy-component.svelte': { whenIdle: () => () => {} },
  });
  return ws;
}

test('store: a background session is flagged; focusing it lowers; a reload keeps it down', () => {
  const storage = new Map<string, string>();
  const ws = store(storage);
  ws.activeSessionId = 'other';
  ws.markNeedsYou('s1', { noticeAt: 5_000 });
  assert.equal(ws.needsYou.s1, true);
  assert.equal(ws.unread.s1, true);
  // The operator focuses it (App's effect: clearNeedsYou + the newest notice time).
  ws.activeSessionId = 's1';
  ws.clearNeedsYou('s1', 5_000);
  assert.equal(ws.needsYou.s1, undefined);
  // Reload: a fresh store reads the same storage; restoreNeedsYou re-derives
  // from the still-unread notice it was raised by — it stays down.
  const again = store(storage);
  assert.equal(again.needsYou.s1, undefined);
  again.markNeedsYou('s1', { noticeAt: 5_000, restore: true });
  assert.equal(again.needsYou.s1, undefined);
  // The next turn end raises it again.
  again.activeSessionId = 'other';
  again.markNeedsYou('s1');
  assert.equal(again.needsYou.s1, true);
  // …and an unseen flag survives a reload.
  assert.equal(store(storage).needsYou.s1, true);
});

test('store: a prompt in the session being watched never raises; away from the window it does', () => {
  const ws = store(new Map());
  ws.activeSessionId = 's1';
  ws.markNeedsYou('s1');
  assert.equal(ws.needsYou.s1, undefined, 'watching it');
  ws.operatorPresent = false; // window in the background
  ws.markNeedsYou('s1');
  assert.equal(ws.needsYou.s1, true);
  // On another page the focused pane isn't "watched" either.
  const off = store(new Map(), 'git');
  off.activeSessionId = 's1';
  off.markNeedsYou('s1');
  assert.equal(off.needsYou.s1, true);
});

test('store: only prompt session_attention raises needsYou; plain turn_end stays idle', () => {
  const ws = store(new Map());
  ws.activeSessionId = 'other';
  ws.applyEvent({ type: 'session_attention', session_id: 's1', workspace_id: 'w', reason: 'turn_end' });
  assert.equal(ws.needsYou.s1, undefined, 'normal turn completion is not waiting on input');
  ws.applyEvent({ type: 'session_attention', session_id: 's1', workspace_id: 'w', reason: 'prompt' });
  assert.equal(ws.needsYou.s1, true, 'blocked approval/question prompt raises needsYou');

  // Watching a session in Threads suppresses needsYou while looking right at it.
  const inThreads = store(new Map(), 'threads');
  inThreads.activeThreadId = 't1';
  inThreads.applyEvent({ type: 'session_attention', session_id: 't1', workspace_id: 'w', reason: 'prompt' });
  assert.equal(inThreads.needsYou.t1, undefined, 'watched thread does not nag');
});

test('store: a restored flag settles once its status is known; a fresh raise while working stays', () => {
  const storage = new Map<string, string>();
  const first = store(storage);
  first.activeSessionId = 'other';
  first.markNeedsYou('a');
  first.markNeedsYou('b');
  const ws = store(storage);
  assert.deepEqual([...ws.restoredFlagIds()].sort(), ['a', 'b']);
  ws.settleRestoredFlag('a', 'working'); // resumed while we were away: stale
  ws.settleRestoredFlag('b', 'idle'); // still waiting: keep
  assert.equal(ws.needsYou.a, undefined);
  assert.equal(ws.needsYou.b, true);
  assert.deepEqual([...ws.restoredFlagIds()], []);
  // A prompt raised in THIS run while the status still reads working.
  ws.activeSessionId = 'other';
  ws.markNeedsYou('c');
  ws.settleRestoredFlag('c', 'working');
  assert.equal(ws.needsYou.c, true, 'not a restored flag: untouched');
});

test('store: a reload re-raises only from a notice newer than the one answered', () => {
  const storage = new Map<string, string>();
  const ws = store(storage);
  ws.activeSessionId = 'other';
  ws.markNeedsYou('s1', { noticeAt: 100 });
  ws.clearNeedsYou('s1', 100);
  const again = store(storage);
  again.activeSessionId = 'other';
  again.markNeedsYou('s1', { noticeAt: 100, restore: true });
  assert.equal(again.needsYou.s1, undefined);
  again.markNeedsYou('s1', { noticeAt: 101, restore: true });
  assert.equal(again.needsYou.s1, true);
});

test('an interactive prompt stays visible while focused and closes without a Working transition', () => {
  const storage = new Map<string, string>();
  const ws = store(storage);
  ws.activeSessionId = 's1';
  const edge = (reason: string) => ws.applyEvent({ type: 'session_attention', session_id: 's1', workspace_id: 'w', reason });
  edge('prompt_open');
  ws.clearNeedsYou('s1');
  assert.equal(ws.needsYou.s1, true, 'reading the notice does not answer the question');
  assert.equal(store(storage).needsYou.s1, undefined, 'live prompt state is not persisted');
  ws.activeSessionId = 'other';
  ws.markNeedsYou('s1', { noticeAt: 5000 });
  edge('prompt_closed');
  assert.equal(ws.needsYou.s1, undefined);
  const next = store(storage);
  next.markNeedsYou('s1', { restore: true, noticeAt: 5000 });
  assert.equal(next.needsYou.s1, undefined, 'a reload does not resurrect a resolved prompt');
});

test('a closing question flags the session until the next turn, and never blocks it like a prompt', () => {
  const ws = store(new Map());
  ws.sessions = [{ id: 's1', workspace_id: 'w', status: 'idle', kind: 'agent', meta: {} }];
  ws.activeSessionId = 's1';
  const edge = (reason: string, text?: string) => ws.applyEvent({ type: 'session_attention', session_id: 's1', workspace_id: 'w', reason, text });
  edge('question_open', 'Red or blue?');
  assert.deepEqual(ws.sessions[0].waiting, { kind: 'question', text: 'Red or blue?' });
  assert.equal(ws.sessions[0].prompt_waiting, false);
  edge('turn_end'); // the monitor confirms the same turn's end later
  ws.clearNeedsYou('s1');
  assert.equal(ws.needsYou.s1, true, 'looking at a question does not answer it');
  edge('question_closed');
  assert.equal(ws.needsYou.s1, undefined);
  assert.equal(ws.sessions[0].waiting, null);

  // An approval takes over, and its text is unknown.
  edge('question_open', 'Red or blue?');
  edge('question_closed');
  edge('prompt_open');
  assert.deepEqual(ws.sessions[0].waiting, { kind: 'approval', text: null });
  assert.equal(ws.sessions[0].prompt_waiting, true);

  edge('prompt_closed');
  edge('question_open', 'Red or blue?');
  ws.applyEvent({ type: 'session_status', session_id: 's1', workspace_id: 'w', status: 'working' });
  assert.equal(ws.needsYou.s1, undefined, 'a missed close');
  assert.equal(ws.sessions[0].waiting, null);
  ws.flushStatus();
});

test('a question stays open while the agents of the ended turn work; any other status ends their count', () => {
  const ws = store(new Map());
  ws.sessions = [{ id: 's1', workspace_id: 'w', status: 'idle', kind: 'agent', meta: {} }];
  ws.sessionById = { get: (id: string) => ws.sessions.find((s: { id: string }) => s.id === id) };
  const send = (type: string, rest: object) => ws.applyEvent({ type, session_id: 's1', workspace_id: 'w', ...rest });
  // The daemon's order when agents keep an idle session with a question working.
  send('session_attention', { reason: 'question_open', text: 'Red or blue?' });
  send('session_agents', { working_agents: 2 });
  send('session_status', { status: 'working' });
  send('session_attention', { reason: 'question_open', text: 'Red or blue?' });
  ws.flushStatus();
  assert.equal(ws.sessions[0].working_agents, 2);
  assert.equal(ws.needsYou.s1, true);
  assert.equal(sessionState(ws.sessions[0], ws.statusMap.s1).hint, 'Asks: Red or blue?');
  send('session_status', { status: 'reconnectable' }); // suspended by hand: no count follows
  send('session_status', { status: 'working' });
  ws.flushStatus();
  assert.equal(sessionState(ws.sessions[0], ws.statusMap.s1).hint, 'Working');
});

test('a process status transition clears a live prompt even if the close event was missed', () => {
  for (const status of ['working', 'running', 'exited', 'reconnectable']) {
    const ws = store(new Map());
    ws.applyEvent({ type: 'session_attention', session_id: 's1', workspace_id: 'w', reason: 'prompt_open' });
    assert.equal(ws.needsYou.s1, true);
    ws.applyEvent({ type: 'session_status', session_id: 's1', workspace_id: 'w', status });
    assert.equal(ws.needsYou.s1, undefined, status);
    ws.flushStatus();
  }
});

test('ordinary activity never writes attention history to storage', () => {
  const storage = new Map<string, string>();
  const ws = store(storage);
  for (let i = 0; i < 200; i++) {
    ws.applyEvent({ type: 'session_status', session_id: 's' + i, workspace_id: 'w', status: 'working' });
  }
  ws.flushStatus();
  assert.equal(storage.has('otto_attention_v2'), false);
});
