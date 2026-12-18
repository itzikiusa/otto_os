// Instant recovery on daemon restart:
// 1. `otto:daemon-ready` immediately cancels backoff and reconnects `/ws/events`
//    when offline (no-op when already connected or stopped).
// 2. Reconnect `onopen` dispatches `otto:daemon-ready` (so mounted terminals
//    wake immediately without recursion) and prioritizes active interactive
//    state first, staggering non-critical background refreshes by 350 ms.
// 3. Initial reconnect backoff starts at 250 ms (instead of 1000 ms).
import * as safeJson from '../src/lib/safeJson.ts';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';
import ts from 'typescript';
import { loadSource } from './sourceHarness.ts';

const SRC = new URL('../src/lib/', import.meta.url);

const inert: any = new Proxy(function () {}, {
  get: (_t, k) => (k === 'then' ? undefined : inert),
  apply: () => undefined,
});

function setup() {
  const sockets: any[] = [];
  const log: string[] = [];
  const lanes: string[] = [];
  const listeners = new Map<string, ((ev: any) => void)[]>();
  const dispatched: string[] = [];
  let seq = 0;
  const timers = new Map<number, { fn: () => void; ms: number }>();
  const setT = (fn: () => void, ms = 0) => {
    const id = ++seq;
    timers.set(id, { fn, ms });
    return id;
  };
  const clearT = (id: number) => {
    timers.delete(id);
  };
  const flushTimer = (predicate: (ms: number) => boolean) => {
    for (const [id, t] of [...timers]) {
      if (predicate(t.ms)) {
        timers.delete(id);
        t.fn();
      }
    }
  };
  class FakeEvent {
    type: string;
    constructor(type: string) {
      this.type = type;
    }
  }
  const target = {
    hidden: false,
    addEventListener: (t: string, fn: (ev: any) => void) => listeners.set(t, [...(listeners.get(t) ?? []), fn]),
    dispatchEvent: (ev: { type: string }) => {
      dispatched.push(ev.type);
      for (const fn of listeners.get(ev.type) ?? []) fn(ev);
      return true;
    },
  };
  const require = (p: string): unknown => {
    if (p === './safeJson' || p === './safeJson.ts') return safeJson;
    if (p === './api/client') {
      return {
        getToken: () => 'tok',
        wsConnect: () => {
          const s: any = {
            sent: [],
            readyState: 1,
            send: (f: string) => s.sent.push(f),
            close: () => {
              s.readyState = 3;
              s.closed = true;
            },
          };
          sockets.push(s);
          return s;
        },
        resumeAltLoopback() {},
        suspendAltLoopback() {},
        api: { bg: { post: async () => {} } },
      };
    }
    if (p === './api/lane') {
      return {
        inLane: (lane: string, fn: () => void) => {
          lanes.push(lane);
          fn();
        },
      };
    }
    if (p === './stores/notifications.svelte') {
      return { notifications: { resetForIdentity() {}, load: async () => void log.push('notifications.load') } };
    }
    if (p === './stores/activity.svelte') {
      return {
        activity: {
          reset() {},
          resync: async () => void log.push('activity.resync'),
          loadSummary: async (id: string) => void log.push(`activity.summary:${id}`),
        },
      };
    }
    if (p === './stores/transcript.svelte') {
      return { transcript: { resyncVisible: () => void log.push('transcript.resyncVisible') } };
    }
    if (p === './stores/workspace.svelte') {
      return {
        ws: {
          currentId: 'w1',
          activeSessionId: null,
          otherWsSessions: [],
          statusMap: {},
          refreshSessions: async () => void log.push('ws.refreshSessions'),
          refreshActiveWorkflowRuns: async () => void log.push('ws.refreshActiveWorkflowRuns'),
          refreshOtherSessions: async () => void log.push('ws.refreshOtherSessions'),
        },
      };
    }
    if (p === './events/routes') {
      const { shellRoutes } = loadSource(new URL('events/routes/shell.ts', SRC), {
        '../../stores/notifications.svelte': { notifications: { ingest: () => log.push('notifications.ingest') } },
        '../../stores/workspace.svelte': {}, '../../stores/runtimeAttention.svelte': {},
        '../../stores/activity.svelte': {}, '../../stores/transcript.svelte': {},
        '../../stores/git.svelte': {}, '../../stores/uiControl.svelte': {}, '../../stores/secretRequests.svelte': {},
      });
      return new Proxy(
        {
          featureRoutes: shellRoutes,
          personalAgentsStore: { peek: () => null },
          resyncAutomation: (id: string | null) => void log.push(`automation:${id}`),
        },
        { get: (t: any, k) => (k in t ? t[k] : inert) },
      );
    }
    if (p === './live') {
      return {
        appLive: {
          setConnected() {},
          dispatch() {},
          resync: () => void log.push('liveEvents.resync'),
        },
      };
    }
    if (p === './uiCommands') {
      return new Proxy({ handleUiFrame: () => false, helloFrame: () => ({ visible: !target.hidden }), presenceFrame: () => ({ visible: !target.hidden }) }, {
        get: (t: any, k) => (k in t ? t[k] : () => {}),
      });
    }
    return inert;
  };
  const out = ts.transpileModule(readFileSync(new URL('events.svelte.ts', SRC), 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
  }).outputText;
  const exports: Record<string, any> = {};
  const $state = Object.assign((v: unknown) => v, { raw: (v: unknown) => v, snapshot: (v: unknown) => v });
  runInNewContext(out, {
    exports,
    require,
    $state,
    $derived: (v: unknown) => v,
    setTimeout: setT,
    clearTimeout: clearT,
    Promise,
    JSON,
    Object,
    Math,
    Date,
    Set,
    Map,
    Event: FakeEvent,
    WebSocket: { OPEN: 1, CLOSING: 2, CLOSED: 3 },
    window: target,
    document: target,
    console: { error() {} },
    String,
  });
  const hide = (hidden: boolean) => {
    target.hidden = hidden;
    target.dispatchEvent(new FakeEvent('visibilitychange'));
  };
  return { events: exports.events, sockets, log, lanes, timers, dispatched, flushTimer, target, FakeEvent, hide };
}

test('events: otto:daemon-ready cancels backoff and reconnects immediately, no-op when connected or stopped', () => {
  const h = setup();
  h.events.start();
  assert.equal(h.sockets.length, 1);
  h.sockets[0].onopen();
  assert.equal(h.events.state, 'connected');

  // Already connected → otto:daemon-ready does not drop the healthy socket.
  h.target.dispatchEvent(new h.FakeEvent('otto:daemon-ready'));
  assert.equal(h.sockets.length, 1);

  // Socket drops → schedules fast initial backoff (~250 ms ±25%).
  h.sockets[0].onclose();
  assert.equal(h.events.state, 'offline');
  assert.equal(h.timers.size, 1);
  const firstDelay = [...h.timers.values()][0].ms;
  assert.ok(firstDelay >= 187 && firstDelay <= 313, `expected ~250 ms initial backoff, got ${firstDelay}`);

  // Daemon reports ready → cancels pending timer and reconnects immediately.
  h.target.dispatchEvent(new h.FakeEvent('otto:daemon-ready'));
  assert.equal(h.timers.size, 0, 'pending backoff timer cancelled');
  assert.equal(h.sockets.length, 2, 'reconnected immediately');

  // Stopped client ignores otto:daemon-ready.
  h.events.stop();
  h.target.dispatchEvent(new h.FakeEvent('otto:daemon-ready'));
  assert.equal(h.sockets.length, 2);
});

test('events: reconnect dispatches otto:daemon-ready and prioritizes active state before staggered 350 ms bg resync', () => {
  const h = setup();
  h.events.start();
  h.sockets[0].onopen();
  h.sockets[0].onclose();
  h.target.dispatchEvent(new h.FakeEvent('otto:daemon-ready'));
  h.dispatched.length = 0;
  h.log.length = 0;
  h.lanes.length = 0;

  h.sockets[1].onopen();
  assert.deepEqual(h.dispatched, ['otto:daemon-ready'], 'reconnected open wakes terminals once without recursing');
  assert.equal(h.sockets.length, 2, 'no recursive reconnect from self-dispatched daemon-ready');
  assert.deepEqual(
    h.log,
    ['ws.refreshSessions', 'liveEvents.resync', 'transcript.resyncVisible'],
    'active interactive state refreshes immediately',
  );
  assert.ok(
    [...h.timers.values()].some((t) => t.ms === 350),
    'background resync staggered onto 350 ms timer',
  );

  h.flushTimer((ms) => ms === 350);
  assert.deepEqual(h.log.slice(3), [
    'activity.resync',
    'activity.summary:w1',
    'ws.refreshActiveWorkflowRuns',
    'ws.refreshOtherSessions',
    'notifications.load',
    'automation:w1',
  ]);
  assert.deepEqual(h.lanes, ['bg', 'bg'], 'both immediate and deferred resync run in bg lane');
});

test('events: stop() cancels pending 350 ms deferred background resync', () => {
  const h = setup();
  h.events.start();
  h.sockets[0].onopen();
  h.sockets[0].onclose();
  h.target.dispatchEvent(new h.FakeEvent('otto:daemon-ready'));
  h.log.length = 0;
  h.sockets[1].onopen();
  assert.equal(h.log.length, 3);
  h.events.stop();
  assert.equal(h.timers.size, 0, 'deferred resync timer cleared on stop()');
});

test('events: smooth reconnect ladder stays responsive across a 1–5 s restart and resets on open', () => {
  const h = setup();
  h.events.start();
  h.sockets[0].onopen();
  const delays: number[] = [];
  for (let i = 0; i < 6; i++) {
    h.sockets[h.sockets.length - 1].onclose();
    assert.equal(h.timers.size, 1);
    const [id, t] = [...h.timers.entries()][0];
    delays.push(t.ms);
    h.timers.delete(id);
    t.fn();
  }
  // Ladder [250, 250, 350, 500, 750, 1000] ±25% — stays under 1.25 s through 6 attempts.
  assert.ok(delays[0] >= 187 && delays[0] <= 313, `attempt 0: ${delays[0]}`);
  assert.ok(delays[1] >= 187 && delays[1] <= 313, `attempt 1: ${delays[1]}`);
  assert.ok(delays[2] >= 262 && delays[2] <= 438, `attempt 2: ${delays[2]}`);
  assert.ok(delays[3] >= 375 && delays[3] <= 625, `attempt 3: ${delays[3]}`);
  assert.ok(delays[4] >= 562 && delays[4] <= 938, `attempt 4: ${delays[4]}`);
  assert.ok(delays[5] >= 750 && delays[5] <= 1250, `attempt 5: ${delays[5]}`);

  // Opening resets the ladder back to step 0 (~250 ms).
  h.sockets[h.sockets.length - 1].onopen();
  h.flushTimer((ms) => ms === 350);
  h.sockets[h.sockets.length - 1].onclose();
  const resetDelay = [...h.timers.values()][0].ms;
  assert.ok(resetDelay >= 187 && resetDelay <= 313, `reset delay: ${resetDelay}`);
});

test('a hidden main shell keeps one capped reconnect chain, delivers an alert and catches up once on reveal', () => {
  const h = setup();
  h.events.start();
  h.sockets[0].onopen();
  h.hide(true);
  h.flushTimer(() => true); // presence update
  for (let i = 0; i < 15; i++) {
    const socket = h.sockets.at(-1);
    socket.close();
    socket.onclose();
    assert.equal(h.timers.size, 1, 'one reconnect attempt pending');
    const delay = [...h.timers.values()][0].ms;
    if (i >= 11) assert.ok(delay >= 22500 && delay <= 37500, '30 s ceiling with jitter');
    h.flushTimer(() => true);
    assert.equal(h.sockets.length, i + 2);
  }
  const recovered = h.sockets.at(-1);
  recovered.onopen();
  assert.equal(JSON.parse(recovered.sent[0]).visible, false);
  recovered.onmessage({ data: JSON.stringify({ type: 'notification', notice: { severity: 'warn' } }) });
  h.flushTimer(() => true);
  assert.deepEqual(h.log, ['notifications.ingest'], 'live alert reaches the shell without a hidden store refresh');
  h.hide(false);
  h.hide(false);
  h.flushTimer(() => true);
  assert.equal(h.sockets.length, 16, 'reveal leaves a healthy stream intact');
  assert.equal(h.log.filter(row => row === 'ws.refreshSessions').length, 1);
  assert.equal(h.log.filter(row => row === 'notifications.load').length, 1);
  assert.equal(h.timers.size, 0);
});

test('revealing during hidden backoff opens one socket immediately and stops the old retry', () => {
  const h = setup();
  h.events.start();
  h.sockets[0].onopen();
  h.hide(true);
  h.sockets[0].close();
  h.sockets[0].onclose();
  h.hide(false);
  assert.equal(h.sockets.length, 2);
  h.sockets[1].onopen();
  h.flushTimer(() => true);
  assert.equal(h.sockets.length, 2);
  h.hide(true);
  h.sockets[1].close();
  h.sockets[1].onclose();
  h.events.stop();
  h.hide(false);
  h.flushTimer(() => true);
  assert.equal(h.sockets.length, 2, 'a stopped client stays stopped');
});

test('hiding during the 350 ms reconnect delay parks only the remaining reads until reveal', () => {
  const h = setup();
  h.events.start();
  h.sockets[0].onopen();
  h.sockets[0].close();
  h.sockets[0].onclose();
  h.flushTimer(() => true);
  h.sockets[1].onopen();
  assert.deepEqual(h.log, ['ws.refreshSessions', 'liveEvents.resync', 'transcript.resyncVisible']);
  h.hide(true);
  h.flushTimer(() => true);
  assert.equal(h.log.length, 3, 'no new background reads after the document is hidden');
  h.hide(false);
  h.hide(false);
  h.flushTimer(() => true);
  assert.equal(h.log.filter(row => row === 'ws.refreshSessions').length, 1);
  assert.equal(h.log.filter(row => row === 'notifications.load').length, 1);
  assert.equal(h.log.filter(row => row === 'activity.resync').length, 1);
});

test('a second hidden reconnect replaces an outstanding batch with one full catch-up, and stop drops it', () => {
  for (const stop of [false, true]) {
    const h = setup();
    h.events.start();
    h.sockets[0].onopen();
    h.sockets[0].close();
    h.sockets[0].onclose();
    h.flushTimer(() => true);
    h.sockets[1].onopen();
    h.hide(true);
    h.sockets[1].close();
    h.sockets[1].onclose();
    h.target.dispatchEvent(new h.FakeEvent('otto:daemon-ready'));
    h.sockets[2].onopen();
    h.flushTimer(() => true);
    assert.equal(h.log.length, 3);
    if (stop) h.events.stop();
    h.hide(false);
    h.flushTimer(() => true);
    assert.equal(h.log.filter(row => row === 'ws.refreshSessions').length, stop ? 1 : 2);
    assert.equal(h.log.filter(row => row === 'notifications.load').length, stop ? 0 : 1);
    assert.equal(h.timers.size, 0);
  }
});
