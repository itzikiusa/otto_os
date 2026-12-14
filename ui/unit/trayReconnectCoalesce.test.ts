// TrayPage.svelte reconnect coalescing (X12): holding off liveQuery's
// disconnect catch-up across a quick socket reconnect (TopicSocket retries at
// 1 s) and coalescing back-to-back resync signals so each tray list reads once
// per reconnect while preserving live alerts, sustained-outage fallback, and
// zero hidden work.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { loadSource } from './sourceHarness.ts';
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

const flush = () => new Promise<void>((r) => setImmediate(r));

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

function setupTray(
  opts?: {
    disconnectGraceMs?: number;
    resyncCoalesceMs?: number;
    onRun?: (name: string) => Promise<boolean> | boolean;
  },
) {
  const clock = fakeClock();
  const globals = { setTimeout: clock.setTimeout, clearTimeout: clock.clearTimeout, Date: clock.Date };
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
  const fns = componentFunctions(TRAY_PAGE, ['createTrayLiveSource'], {
    setTimeout: clock.setTimeout,
    clearTimeout: clock.clearTimeout,
  });
  const createTrayLiveSource = fns.createTrayLiveSource as (
    base: LiveSource,
    o?: { disconnectGraceMs?: number; resyncCoalesceMs?: number },
  ) => { source: LiveSource; dispose(): void };

  const reg = new live.LiveRegistry();
  const adapter = createTrayLiveSource(reg, {
    disconnectGraceMs: opts?.disconnectGraceMs ?? 2_500,
    resyncCoalesceMs: opts?.resyncCoalesceMs ?? 200,
  });

  const counts: Record<string, number> = {
    workspaces: 0,
    working: 0,
    approvals: 0,
    notices: 0,
  };
  const makeRun = (name: string) => async () => {
    counts[name] += 1;
    if (opts?.onRun) return await opts.onRun(name);
    return true;
  };
  const q = (name: string, on: readonly string[], safetyMs?: number) =>
    live.liveQuery(
      { run: makeRun(name), on, fallbackMs: 20_000, hidden: 'pause', safetyMs },
      adapter.source,
    );
  const pollers = [
    q('workspaces', []),
    q('working', ['session_status', 'session_created', 'session_removed']),
    q('approvals', ['mcp_approval_changed'], live.EVENT_COMPLETE_SAFETY_MS),
    q('notices', ['notification', 'notifications_changed']),
  ];
  const stopAll = () => {
    for (const p of pollers) p.stop();
    adapter.dispose();
  };
  return { clock, reg, adapter, counts, pollers, stopAll };
}

test('brief drop and 1 s reconnect reads each tray list exactly once instead of twice', async () => {
  const { clock, reg, counts, stopAll } = setupTray();
  await flush();
  assert.deepEqual(counts, { workspaces: 1, working: 1, approvals: 1, notices: 1 }, 'initial mount');

  // First connect: no extra GETs.
  reg.setConnected(true);
  clock.advance(2_000);
  await flush();
  assert.deepEqual(counts, { workspaces: 1, working: 1, approvals: 1, notices: 1 }, 'first connect quiet');

  // Drop socket and reconnect 1 s later (TopicSocket initial backoff).
  reg.setConnected(false);
  clock.advance(1_000);
  await flush();
  assert.deepEqual(counts, { workspaces: 1, working: 1, approvals: 1, notices: 1 }, 'no premature disconnect GET');

  reg.setConnected(true);
  reg.resync();
  clock.advance(3_000);
  await flush();
  assert.deepEqual(counts, { workspaces: 2, working: 2, approvals: 2, notices: 2 }, 'exactly 1 reconnect GET per list');
  stopAll();
});

test('back-to-back resync signals (onopen + subscribe_ack boot_id + lag resync) coalesce to one GET per list', async () => {
  const { clock, reg, counts, stopAll } = setupTray();
  await flush();
  reg.setConnected(true);

  reg.setConnected(false);
  clock.advance(1_000);
  reg.setConnected(true);
  reg.resync();
  clock.advance(25);
  reg.resync(); // e.g. subscribe_ack with changed boot_id
  clock.advance(50);
  reg.resync(); // e.g. lag resync frame
  clock.advance(3_000);
  await flush();

  assert.deepEqual(counts, { workspaces: 2, working: 2, approvals: 2, notices: 2 });
  stopAll();
});

test('rapid double-drop cancels the stale pending resync and reads once after the second reconnect', async () => {
  const { clock, reg, counts, stopAll } = setupTray();
  await flush();
  reg.setConnected(true);

  reg.setConnected(false);
  clock.advance(1_000);
  reg.setConnected(true);
  reg.resync();
  // Drops again before the coalesced resync window elapses.
  clock.advance(50);
  reg.setConnected(false);
  clock.advance(1_000);
  await flush();
  assert.deepEqual(counts, { workspaces: 1, working: 1, approvals: 1, notices: 1 }, 'no reads across double-drop');

  reg.setConnected(true);
  reg.resync();
  clock.advance(3_000);
  await flush();
  assert.deepEqual(counts, { workspaces: 2, working: 2, approvals: 2, notices: 2 });
  stopAll();
});

test('sustained outage past disconnect grace enters fallback polling and recovers cleanly on reconnect', async () => {
  const { clock, reg, adapter, counts, stopAll } = setupTray();
  await flush();
  reg.setConnected(true);
  assert.equal(adapter.source.connected(), true);

  reg.setConnected(false);
  clock.advance(2_499);
  assert.equal(adapter.source.connected(), true, 'still inside grace window');

  clock.advance(1);
  assert.equal(adapter.source.connected(), false, 'grace expired -> offline fallback');
  clock.advance(1_500);
  await flush();
  assert.deepEqual(counts, { workspaces: 2, working: 2, approvals: 2, notices: 2 }, 'offline catch-up runs');

  // Reconnect after sustained outage restores connected state and resyncs once.
  reg.setConnected(true);
  reg.resync();
  assert.equal(adapter.source.connected(), true);
  clock.advance(3_000);
  await flush();
  assert.deepEqual(counts, { workspaces: 3, working: 3, approvals: 3, notices: 3 });
  stopAll();
});

test('live alerts (mcp_approval_changed, notification) still wake only their own list', async () => {
  const { clock, reg, counts, stopAll } = setupTray();
  await flush();
  reg.setConnected(true);

  reg.dispatch({ type: 'mcp_approval_changed', id: 'ap-1', status: 'pending' });
  clock.advance(300);
  await flush();
  assert.deepEqual(counts, { workspaces: 1, working: 1, approvals: 2, notices: 1 });

  reg.dispatch({ type: 'notification', id: 'n-1' });
  clock.advance(300);
  await flush();
  assert.deepEqual(counts, { workspaces: 1, working: 1, approvals: 2, notices: 2 });
  stopAll();
});

test('dirty alert arriving while a reconnect resync is in flight queues one trailing refresh without concurrent bursts', async () => {
  let activeApprovals = 0;
  let maxConcurrentApprovals = 0;
  let releaseApproval: (() => void) | null = null;
  let holdNextApproval = false;

  const { clock, reg, counts, stopAll } = setupTray({
    onRun: async (name) => {
      if (name === 'approvals' && holdNextApproval) {
        holdNextApproval = false;
        activeApprovals += 1;
        maxConcurrentApprovals = Math.max(maxConcurrentApprovals, activeApprovals);
        await new Promise<void>((r) => {
          releaseApproval = r;
        });
        activeApprovals -= 1;
      }
      return true;
    },
  });
  await flush();
  reg.setConnected(true);

  holdNextApproval = true;
  reg.setConnected(false);
  clock.advance(1_000);
  reg.setConnected(true);
  reg.resync();
  clock.advance(2_200);
  await flush();
  assert.equal(counts.approvals, 2, 'resync fetch in flight');
  assert.equal(activeApprovals, 1);

  // Dirty trigger arrives while the resync fetch is still in flight.
  reg.dispatch({ type: 'mcp_approval_changed', id: 'ap-2', status: 'approved' });
  clock.advance(300);
  await flush();
  assert.equal(counts.approvals, 2, 'no concurrent duplicate GET while in flight');
  assert.equal(maxConcurrentApprovals, 1);

  const done = releaseApproval as (() => void) | null;
  assert.ok(done);
  done();
  await flush();
  assert.equal(counts.approvals, 3, 'one clean trailing refresh ran after in-flight settled');
  assert.equal(maxConcurrentApprovals, 1);
  stopAll();
});

test('hiding/disposing during grace or resync coalesce cancels timers and fires zero hidden GETs', async () => {
  const { clock, reg, counts, stopAll } = setupTray();
  await flush();
  reg.setConnected(true);

  // Drop -> dispose during disconnect grace window.
  reg.setConnected(false);
  clock.advance(500);
  stopAll();
  clock.advance(30_000);
  await flush();
  assert.deepEqual(counts, { workspaces: 1, working: 1, approvals: 1, notices: 1 }, 'zero hidden GETs after grace dispose');
  assert.equal(clock.pending.size, 0, 'zero leaked timers');

  // Reconnect -> dispose during resync coalesce window.
  const second = setupTray();
  await flush();
  second.reg.setConnected(true);
  second.reg.setConnected(false);
  second.clock.advance(1_000);
  second.reg.setConnected(true);
  second.reg.resync();
  second.clock.advance(50);
  second.stopAll();
  second.clock.advance(30_000);
  await flush();
  assert.deepEqual(
    second.counts,
    { workspaces: 1, working: 1, approvals: 1, notices: 1 },
    'zero hidden GETs after resync dispose',
  );
  assert.equal(second.clock.pending.size, 0, 'zero leaked timers');
});
