// TrayPage.svelte active hide-during-request tests (X12-227):
// Verifies createTrayLiveSource + part() + real LiveRegistry + real liveQuery
// when the tray hides while an initial, wake, or reconnect request is actively
// in flight — covering resolve/reject while hidden, armed grace/coalesce timer
// cancellation via dispose(), hidden:'pause' trailing-rerun deferral, and clean
// visible-again reconciliation with notification/approval replay and zero stale
// item carryover.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';
import type { LiveEvent, LiveSource } from '../src/lib/live.ts';

const TRAY_PAGE = new URL('../src/modules/desktop/TrayPage.svelte', import.meta.url);

function fakeClock() {
  let seq = 0;
  let now = 1_000_000;
  const pending = new Map<number, { fn: () => void; ms: number; at: number }>();
  return {
    setTimeout: (fn: () => void, ms: number) => {
      pending.set(++seq, { fn, ms, at: now + ms });
      return seq;
    },
    clearTimeout: (id: number) => {
      pending.delete(id);
    },
    pending,
    advance(ms: number) {
      const target = now + ms;
      for (;;) {
        const due = [...pending.entries()]
          .filter(([, t]) => t.at <= target)
          .sort((a, b) => a[1].at - b[1].at)[0];
        if (!due) break;
        pending.delete(due[0]);
        now = due[1].at;
        due[1].fn();
      }
      now = target;
    },
    Date: class {
      static now() {
        return now;
      }
    },
  };
}

function fakeDocument(initial: 'visible' | 'hidden' = 'visible') {
  const listeners = new Set<() => void>();
  return {
    visibilityState: initial as 'visible' | 'hidden',
    get hidden() {
      return this.visibilityState === 'hidden';
    },
    addEventListener(type: string, fn: () => void) {
      if (type === 'visibilitychange') listeners.add(fn);
    },
    removeEventListener(type: string, fn: () => void) {
      if (type === 'visibilitychange') listeners.delete(fn);
    },
    set(state: 'visible' | 'hidden') {
      this.visibilityState = state;
      for (const fn of [...listeners]) fn();
    },
    listeners,
  };
}

const flush = async () => {
  for (let i = 0; i < 4; i++) {
    await new Promise<void>((r) => setImmediate(r));
  }
};

interface LoadedLive {
  LiveRegistry: new () => LiveSource & {
    dispatch(ev: LiveEvent): void;
    resync(): void;
    setConnected(up: boolean): void;
  };
  liveQuery: (
    opts: {
      run: (signal: AbortSignal) => Promise<boolean | void> | boolean | void;
      on: readonly string[];
      fallbackMs: number;
      safetyMs?: number;
      hidden?: 'pause' | number;
      jitter?: number;
      resyncSpreadMs?: number;
    },
    source: LiveSource | null,
  ) => { stop(): void; now(opts?: { background?: boolean; ifIdle?: boolean }): void };
  EVENT_COMPLETE_SAFETY_MS: number;
}

interface TrayHarnessState {
  workspaces: unknown[] | null;
  working: unknown[] | null;
  approvals: unknown[] | null;
  notices: unknown[] | null;
  errors: Record<string, string>;
  sockUp: boolean;
}

type PathHandler = (path: string, signal: AbortSignal, callIndex: number) => Promise<unknown>;

function createTrayEnvironment() {
  const clock = fakeClock();
  const doc = fakeDocument('visible');
  const globals = {
    setTimeout: clock.setTimeout,
    clearTimeout: clock.clearTimeout,
    Date: clock.Date,
    document: doc,
  };
  const poll = loadSource(
    new URL('../src/lib/poll.ts', import.meta.url),
    { './api/lane': loadSource(new URL('../src/lib/api/lane.ts', import.meta.url), {}) },
    globals,
  );
  const live = loadSource(
    new URL('../src/lib/live.ts', import.meta.url),
    { './poll': poll },
    globals,
  ) as unknown as LoadedLive;

  return { clock, doc, live };
}

function mountTraySession(
  env: ReturnType<typeof createTrayEnvironment>,
  handler: PathHandler,
  opts?: { disconnectGraceMs?: number; resyncCoalesceMs?: number; jitter?: number; resyncSpreadMs?: number },
) {
  const { clock, live } = env;
  const counts: Record<string, number> = {
    '/workspaces': 0,
    '/sessions?archived=false&status=working': 0,
    '/mcp/approvals?status=pending': 0,
    '/notifications': 0,
  };
  const signalsByPath: Record<string, AbortSignal[]> = {
    '/workspaces': [],
    '/sessions?archived=false&status=working': [],
    '/mcp/approvals?status=pending': [],
    '/notifications': [],
  };

  const state: TrayHarnessState = {
    workspaces: null,
    working: null,
    approvals: null,
    notices: null,
    errors: {},
    sockUp: false,
  };

  const fns = componentFunctions(TRAY_PAGE, ['createTrayLiveSource', 'part'], {
    setTimeout: clock.setTimeout,
    clearTimeout: clock.clearTimeout,
    auth: { phase: 'ready' },
    api: {
      bg: {
        get: (path: string, signal: AbortSignal) => {
          counts[path] = (counts[path] ?? 0) + 1;
          (signalsByPath[path] ??= []).push(signal);
          return handler(path, signal, counts[path]);
        },
      },
    },
    isAbortError: (e: unknown) =>
      typeof e === 'object' && e !== null && 'name' in e && (e as { name?: unknown }).name === 'AbortError',
    loadErrorText: (e: unknown) => (e instanceof Error ? e.message : String(e)),
    get errors() {
      return state.errors;
    },
    set errors(v: Record<string, string>) {
      state.errors = v;
    },
  });

  const createTrayLiveSource = fns.createTrayLiveSource as (
    base: LiveSource,
    o?: { disconnectGraceMs?: number; resyncCoalesceMs?: number },
  ) => { source: LiveSource; dispose(): void };
  const part = fns.part as <T>(
    key: string,
    path: string,
    set: (v: T) => void,
  ) => (signal: AbortSignal) => Promise<boolean>;

  const reg = new live.LiveRegistry();
  state.sockUp = reg.connected();
  const offConn = reg.onConnection((c) => {
    state.sockUp = c;
  });
  const adapter = createTrayLiveSource(reg, {
    disconnectGraceMs: opts?.disconnectGraceMs ?? 2_500,
    resyncCoalesceMs: opts?.resyncCoalesceMs ?? 200,
  });

  const q = (on: readonly string[], run: (s: AbortSignal) => Promise<boolean>, safetyMs?: number) =>
    live.liveQuery(
      {
        run,
        on,
        fallbackMs: 20_000,
        hidden: 'pause',
        safetyMs,
        jitter: opts?.jitter,
        resyncSpreadMs: opts?.resyncSpreadMs,
      },
      adapter.source,
    );

  const pollers = [
    q([], part<unknown[]>('workspaces', '/workspaces', (v) => { state.workspaces = v; })),
    q(
      ['session_status', 'session_created', 'session_removed'],
      part<unknown[]>('working', '/sessions?archived=false&status=working', (v) => { state.working = v; }),
    ),
    q(
      ['mcp_approval_changed'],
      part<unknown[]>('approvals', '/mcp/approvals?status=pending', (v) => { state.approvals = v; }),
      live.EVENT_COMPLETE_SAFETY_MS,
    ),
    q(
      ['notification', 'notifications_changed'],
      part<unknown[]>('notices', '/notifications', (v) => { state.notices = v; }),
    ),
  ];

  // Mirrors TrayPage.svelte's $effect cleanup on hide (`shown = false`).
  const hideTeardown = () => {
    for (const p of pollers) p.stop();
    offConn();
    adapter.dispose();
    reg.setConnected(false);
    state.working = state.workspaces = state.notices = state.approvals = null;
    state.errors = {};
    state.sockUp = false;
  };

  return { reg, adapter, pollers, counts, signalsByPath, state, hideTeardown };
}

test('active hide during in-flight initial GETs (resolve and reject while hidden) fires zero follow-up timers or GETs', async () => {
  const env = createTrayEnvironment();
  const pending = {
    workspaces: deferred<unknown[]>(),
    working: deferred<unknown[]>(),
    approvals: deferred<unknown[]>(),
    notices: deferred<unknown[]>(),
  };

  const session = mountTraySession(env, (path) => {
    if (path === '/workspaces') return pending.workspaces.promise;
    if (path === '/sessions?archived=false&status=working') return pending.working.promise;
    if (path === '/mcp/approvals?status=pending') return pending.approvals.promise;
    return pending.notices.promise;
  });

  await flush();
  assert.deepEqual(session.counts, {
    '/workspaces': 1,
    '/sessions?archived=false&status=working': 1,
    '/mcp/approvals?status=pending': 1,
    '/notifications': 1,
  });

  // Tray hides while all 4 initial GETs are actively in flight.
  env.doc.set('hidden');
  session.hideTeardown();

  // Every in-flight AbortSignal must be aborted synchronously on hide teardown.
  for (const [path, signals] of Object.entries(session.signalsByPath)) {
    assert.equal(signals.length, 1, `one signal for ${path}`);
    assert.equal(signals[0].aborted, true, `aborted in-flight signal for ${path}`);
  }
  assert.equal(env.clock.pending.size, 0, 'zero timers immediately after hide');

  // Settle in-flight promises while hidden: two resolve with stale data, one rejects with AbortError,
  // and one rejects with a non-abort network error that raced the abort.
  pending.workspaces.resolve([{ id: 'ws-stale', name: 'Stale' }]);
  pending.approvals.resolve([{ id: 'ap-stale', title: 'Stale approval' }]);
  pending.working.reject(new DOMException('Aborted', 'AbortError'));
  pending.notices.reject(new Error('ECONNRESET after hide'));
  await flush();

  // Late settlements must not repopulate cleared state or pollute errors.
  assert.equal(session.state.workspaces, null);
  assert.equal(session.state.working, null);
  assert.equal(session.state.approvals, null);
  assert.equal(session.state.notices, null);
  assert.deepEqual(session.state.errors, {});

  // Late socket churn while hidden must not arm timers or issue hidden GETs.
  session.reg.setConnected(true);
  session.reg.resync();
  session.reg.dispatch({ type: 'mcp_approval_changed', id: 'ap-hidden' });
  session.reg.dispatch({ type: 'notification', id: 'n-hidden' });
  session.reg.setConnected(false);

  env.clock.advance(60_000);
  await flush();

  assert.equal(env.clock.pending.size, 0, 'zero follow-up timers armed while hidden');
  assert.deepEqual(session.counts, {
    '/workspaces': 1,
    '/sessions?archived=false&status=working': 1,
    '/mcp/approvals?status=pending': 1,
    '/notifications': 1,
  });
});

test('active hide during in-flight reconnect/wake GET while disconnect grace or resync coalesce timer is armed cancels everything', async () => {
  // Case 1: Disconnect grace timer armed while a live-event approval GET is in flight.
  {
    const env = createTrayEnvironment();
    let heldApproval = deferred<unknown[]>();
    let holdNextApproval = false;

    const session = mountTraySession(env, async (path) => {
      if (path === '/mcp/approvals?status=pending' && holdNextApproval) {
        holdNextApproval = false;
        return heldApproval.promise;
      }
      return [];
    });

    await flush();
    session.reg.setConnected(true);
    assert.equal(session.state.sockUp, true);

    // Trigger an approval GET and hold it in flight.
    holdNextApproval = true;
    session.reg.dispatch({ type: 'mcp_approval_changed', id: 'ap-1' });
    env.clock.advance(250);
    await flush();
    assert.equal(session.counts['/mcp/approvals?status=pending'], 2, 'approval GET in flight');

    // Socket drops while approval GET is in flight: sockUp goes false immediately,
    // while createTrayLiveSource arms the 2500 ms disconnect grace timer.
    session.reg.setConnected(false);
    assert.equal(session.state.sockUp, false, 'immediate stale indicator on socket drop');
    assert.equal(session.adapter.source.connected(), true, 'adapter still within disconnect grace');
    env.clock.advance(500);

    // Tray hides while BOTH the approval GET is in flight AND the disconnect grace timer is armed.
    env.doc.set('hidden');
    session.hideTeardown();

    assert.equal(session.signalsByPath['/mcp/approvals?status=pending'][1].aborted, true);
    assert.equal(env.clock.pending.size, 0, 'disconnect grace timer cancelled cleanly by dispose()');

    // In-flight approval GET resolves late while hidden.
    heldApproval.resolve([{ id: 'ap-stale', title: 'Should be ignored' }]);
    await flush();
    env.clock.advance(60_000);
    await flush();

    assert.equal(session.state.approvals, null);
    assert.equal(env.clock.pending.size, 0);
    assert.deepEqual(session.counts, {
      '/workspaces': 1,
      '/sessions?archived=false&status=working': 1,
      '/mcp/approvals?status=pending': 2,
      '/notifications': 1,
    });
  }

  // Case 2: Resync coalesce timer armed while a wake (`now({ ifIdle: true })`) GET is in flight.
  {
    const env = createTrayEnvironment();
    const heldNotice = deferred<unknown[]>();
    let holdNextNotice = false;

    const session = mountTraySession(env, async (path) => {
      if (path === '/notifications' && holdNextNotice) {
        holdNextNotice = false;
        return heldNotice.promise;
      }
      return [];
    });

    await flush();
    session.reg.setConnected(true);

    // Wake refresh puts notices GET in flight.
    holdNextNotice = true;
    for (const p of session.pollers) p.now({ ifIdle: true });
    await flush();
    assert.equal(session.counts['/notifications'], 2, 'wake notices GET in flight');

    // Reconnect resync arms the 200 ms coalesce timer while the wake GET is still in flight.
    session.reg.setConnected(false);
    env.clock.advance(1_000);
    session.reg.setConnected(true);
    session.reg.resync();
    env.clock.advance(50);

    // Tray hides while BOTH the wake GET is in flight AND the resync coalesce timer is armed.
    env.doc.set('hidden');
    session.hideTeardown();

    assert.equal(session.signalsByPath['/notifications'][1].aborted, true);
    assert.equal(env.clock.pending.size, 0, 'resync coalesce timer cancelled cleanly by dispose()');

    // Late rejection while hidden must not record an error or reschedule anything.
    heldNotice.reject(new Error('network failure while hidden'));
    await flush();
    env.clock.advance(60_000);
    await flush();

    assert.equal(session.state.notices, null);
    assert.deepEqual(session.state.errors, {});
    assert.equal(env.clock.pending.size, 0);
    assert.deepEqual(session.counts, {
      '/workspaces': 2,
      '/sessions?archived=false&status=working': 2,
      '/mcp/approvals?status=pending': 2,
      '/notifications': 2,
    });
  }
});

test('pause-while-hidden during an in-flight request with queued rerun suppresses hidden GETs until visible again', async () => {
  const env = createTrayEnvironment();
  const heldApproval = deferred<unknown[]>();
  const heldNotice = deferred<unknown[]>();
  let approvalMode: 'hold' | 'fresh' = 'hold';
  let noticeMode: 'hold-fail' | 'fresh' = 'hold-fail';

  const session = mountTraySession(
    env,
    async (path) => {
      if (path === '/mcp/approvals?status=pending') {
        if (approvalMode === 'hold') {
          approvalMode = 'fresh';
          return heldApproval.promise;
        }
        return [{ id: 'ap-fresh', title: 'Fresh approval' }];
      }
      if (path === '/notifications') {
        if (noticeMode === 'hold-fail') {
          noticeMode = 'fresh';
          return heldNotice.promise;
        }
        return [{ id: 'n-fresh', title: 'Fresh notice' }];
      }
      return [];
    },
    { jitter: 0, resyncSpreadMs: 0 },
  );

  await flush();
  session.reg.setConnected(true);
  assert.equal(session.counts['/mcp/approvals?status=pending'], 1);
  assert.equal(session.counts['/notifications'], 1);

  // Dirty events arrive while both requests are still in flight -> queues trailing rerun.
  session.reg.dispatch({ type: 'mcp_approval_changed', id: 'ap-dirty' });
  session.reg.dispatch({ type: 'notification', id: 'n-dirty' });
  env.clock.advance(250);
  await flush();
  assert.equal(session.counts['/mcp/approvals?status=pending'], 1, 'still only 1 in flight');
  assert.equal(session.counts['/notifications'], 1, 'still only 1 in flight');

  // Document becomes hidden BEFORE the in-flight requests settle (before effect teardown).
  env.doc.set('hidden');

  // One resolves, one rejects while hidden.
  heldApproval.resolve([{ id: 'ap-old', title: 'Old approval' }]);
  heldNotice.reject(new Error('transient timeout'));
  await flush();

  // Neither the queued rerun nor a failure backoff timer may fire while hidden.
  assert.equal(env.clock.pending.size, 0, 'zero timers armed while hidden');
  env.clock.advance(60_000);
  await flush();
  assert.equal(session.counts['/mcp/approvals?status=pending'], 1, 'zero hidden approval rerun');
  assert.equal(session.counts['/notifications'], 1, 'zero hidden notice rerun');

  // Becoming visible again pays the owed invalidations cleanly with fresh reads.
  env.doc.set('visible');
  await flush();
  assert.equal(session.counts['/mcp/approvals?status=pending'], 2, 'owed approval read runs on visible');
  assert.equal(session.counts['/notifications'], 2, 'owed notice read runs on visible');
  assert.deepEqual(session.state.approvals, [{ id: 'ap-fresh', title: 'Fresh approval' }]);
  assert.deepEqual(session.state.notices, [{ id: 'n-fresh', title: 'Fresh notice' }]);
  assert.deepEqual(session.state.errors, {}, 'transient error cleared on fresh recovery');

  session.hideTeardown();
  assert.equal(env.clock.pending.size, 0);
});

test('re-showing after hide-during-request reconciles cleanly without stale-item carryover and preserves replay', async () => {
  const env = createTrayEnvironment();
  const staleResyncApproval = deferred<unknown[]>();
  const staleResyncNotice = deferred<unknown[]>();
  let holdSecondRead = false;

  // First show: loads an old pending approval and old unread waiting notice.
  const first = mountTraySession(env, async (path, _signal, callIndex) => {
    if (path === '/mcp/approvals?status=pending') {
      if (callIndex === 1) return [{ id: 'ap-old', title: 'Old pending approval' }];
      if (holdSecondRead) return staleResyncApproval.promise;
    }
    if (path === '/notifications') {
      if (callIndex === 1) return [{ id: 'n-old', title: 'Old waiting notice', read: false }];
      if (holdSecondRead) return staleResyncNotice.promise;
    }
    return [];
  });

  await flush();
  first.reg.setConnected(true);
  assert.deepEqual(first.state.approvals, [{ id: 'ap-old', title: 'Old pending approval' }]);
  assert.deepEqual(first.state.notices, [{ id: 'n-old', title: 'Old waiting notice', read: false }]);

  // Reconnect resync starts fresh reads, held in flight.
  holdSecondRead = true;
  first.reg.setConnected(false);
  env.clock.advance(1_000);
  first.reg.setConnected(true);
  first.reg.resync();
  env.clock.advance(2_000);
  await flush();
  assert.equal(first.counts['/mcp/approvals?status=pending'], 2);
  assert.equal(first.counts['/notifications'], 2);

  // User hides tray mid-resync.
  env.doc.set('hidden');
  first.hideTeardown();
  assert.equal(first.state.approvals, null);
  assert.equal(first.state.notices, null);

  // Aborted requests resolve late with stale pre-decision data while hidden -> ignored.
  staleResyncApproval.resolve([{ id: 'ap-old', title: 'Old pending approval' }]);
  staleResyncNotice.resolve([{ id: 'n-old', title: 'Old waiting notice', read: false }]);
  await flush();
  assert.equal(first.state.approvals, null);
  assert.equal(first.state.notices, null);
  assert.equal(env.clock.pending.size, 0);

  // User opens tray again: mounts a fresh session (mirrors TrayPage.svelte $effect re-run).
  env.doc.set('visible');
  let approvalsVersion = 0;
  let noticesVersion = 0;
  const second = mountTraySession(env, async (path) => {
    if (path === '/mcp/approvals?status=pending') {
      approvalsVersion += 1;
      return approvalsVersion === 1 ? [] : [{ id: 'ap-new', title: 'New approval' }];
    }
    if (path === '/notifications') {
      noticesVersion += 1;
      if (noticesVersion === 1) return [];
      if (noticesVersion === 2) return [{ id: 'n-live', title: 'Live alert', read: false }];
      return [{ id: 'n-replayed', title: 'Replayed notice after boot_id resync', read: false }];
    }
    return [];
  });

  await flush();
  second.reg.setConnected(true);

  // Stale items from the previous show are completely gone.
  assert.deepEqual(second.state.approvals, [], 'resolved approval cleared on re-show');
  assert.deepEqual(second.state.notices, [], 'old notice cleared on re-show');

  // Live approval + notification events wake only their own lists.
  second.reg.dispatch({ type: 'mcp_approval_changed', id: 'ap-new', status: 'pending' });
  env.clock.advance(300);
  await flush();
  assert.deepEqual(second.state.approvals, [{ id: 'ap-new', title: 'New approval' }]);
  assert.equal(second.counts['/notifications'], 1, 'approval event did not touch notices');

  second.reg.dispatch({ type: 'notification', id: 'n-live' });
  env.clock.advance(300);
  await flush();
  assert.deepEqual(second.state.notices, [{ id: 'n-live', title: 'Live alert', read: false }]);

  // Reconnect + boot_id resync replay updates notices once without duplicate bursts.
  second.reg.setConnected(false);
  env.clock.advance(1_000);
  second.reg.setConnected(true);
  second.reg.resync();
  env.clock.advance(25);
  second.reg.resync();
  env.clock.advance(3_000);
  await flush();
  assert.deepEqual(second.state.notices, [
    { id: 'n-replayed', title: 'Replayed notice after boot_id resync', read: false },
  ]);
  assert.deepEqual(second.counts, {
    '/workspaces': 2,
    '/sessions?archived=false&status=working': 2,
    '/mcp/approvals?status=pending': 3,
    '/notifications': 3,
  });

  second.hideTeardown();
  assert.equal(env.clock.pending.size, 0);
});
