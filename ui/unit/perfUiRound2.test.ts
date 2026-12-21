import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import {
  FAST_BATCH_DELAY_MS,
  INITIAL_MOUNT_DELAY_MS,
  PaneMountQueue,
  STEP_MOUNT_DELAY_MS,
} from '../src/modules/agents/paneMountQueue.ts';
import {
  RUNTIME_PARK_BUDGET_BYTES,
  RUNTIME_PARK_CAP,
  RUNTIME_PARK_CELL_BYTES,
  TermPark,
  parkedTerminalBytes,
} from '../src/lib/components/termPark.ts';
import { stabilizeAutoFontSize } from '../src/lib/components/termFitBatch.ts';
import * as termGrid from '../src/lib/components/termGrid.ts';
import * as termRuntimeGuards from '../src/lib/components/termRuntimeGuards.ts';
const { DESKTOP_RESIZE_SETTLE_MS, shouldDeferLocalResize } = loadSource(
  new URL('../src/lib/components/termGridSync.ts', import.meta.url),
  { './termGrid': termGrid, './termRuntimeGuards': termRuntimeGuards },
  { document: { visibilityState: 'visible' } },
);
import {
  LOCAL_RECONNECT_CAP_MS,
  LOCAL_RECONNECT_INITIAL_MS,
  reconnectDelay,
} from '../src/lib/components/guestReconnect.ts';
import { graphCache, type GraphSnapshot } from '../src/modules/git/graph-cache.ts';

function fakeClock() {
  let now = 0;
  let seq = 0;
  const timers = new Map<number, { at: number; fn: () => void }>();
  const setT = (fn: () => void, ms: number) => {
    timers.set(++seq, { at: now + ms, fn });
    return seq as unknown as ReturnType<typeof setTimeout>;
  };
  const clearT = (id: ReturnType<typeof setTimeout>) => void timers.delete(id as unknown as number);
  const advance = (ms: number) => {
    const target = now + ms;
    while (true) {
      let earliestId: number | null = null;
      let earliestAt = Infinity;
      for (const [id, t] of timers) {
        if (t.at <= target && t.at < earliestAt) {
          earliestAt = t.at;
          earliestId = id;
        }
      }
      if (earliestId === null) break;
      const entry = timers.get(earliestId)!;
      timers.delete(earliestId);
      now = entry.at;
      entry.fn();
    }
    now = target;
  };
  return { setT, clearT, advance, pending: () => timers.size };
}

test('W2-U1: desktop agent resize never defers local xterm reflow and uses 60 ms PTY settle', () => {
  assert.equal(shouldDeferLocalResize({ preferDom: true, connected: true, phone: false }), false);
  assert.equal(shouldDeferLocalResize({ preferDom: true, connected: true, phone: true }), true);
  assert.equal(DESKTOP_RESIZE_SETTLE_MS, 60);
});

test('W2-U1: stabilizeAutoFontSize prevents 12px <-> 13px WebKit oscillation near 80 cols', () => {
  // Stepping down from 13px at 78 cols -> 12px
  const down = stabilizeAutoFontSize({
    curFont: 13,
    proposedCols: 78,
    minFitCols: 80,
    userFontSize: 13,
    effFontSize: 13,
    phone: false,
  });
  assert.equal(down, 12);
  // At 12px with 87 cols (barely over 13px threshold: 12*87/80 = 13.05, 12*87/83 = 12.57): holds 12px!
  const hold = stabilizeAutoFontSize({
    curFont: 12,
    proposedCols: 87,
    minFitCols: 80,
    userFontSize: 13,
    effFontSize: 13,
    phone: false,
  });
  assert.equal(hold, 12, 'hysteresis prevents bouncing back to 13px right at the boundary');
  // Once comfortably wide (92 cols: 12*92/83 = 13.3): steps back up to 13px.
  const up = stabilizeAutoFontSize({
    curFont: 12,
    proposedCols: 92,
    minFitCols: 80,
    userFontSize: 13,
    effFontSize: 13,
    phone: false,
  });
  assert.equal(up, 13);
});

test('W2-U1: TermPark holds 8+ wide agent terminals with zero evictions', () => {
  assert.equal(RUNTIME_PARK_CAP, 12);
  assert.equal(RUNTIME_PARK_CELL_BYTES, 16);
  assert.equal(RUNTIME_PARK_BUDGET_BYTES, 64 * 1024 * 1024);
  const clock = fakeClock();
  const evicted: string[] = [];
  const park = new TermPark<{ cols: number; buffer: { normal: { length: number }; alternate: { length: number } }; lastFocus: number }>(
    (_, id) => evicted.push(id),
    RUNTIME_PARK_CAP,
    300_000,
    clock.setT,
    clock.clearT,
    parkedTerminalBytes,
    RUNTIME_PARK_BUDGET_BYTES,
    (e) => e.lastFocus,
    true,
  );
  for (let i = 0; i < 8; i++) {
    park.put(`agent-${i}`, {
      cols: 200,
      buffer: { normal: { length: 550 }, alternate: { length: 50 } },
      lastFocus: i === 0 ? 9999 : i,
    });
  }
  assert.equal(park.size, 8);
  assert.deepEqual(evicted, []);
});

test('W2-U1: PaneMountQueue admits all parked panes in one 16 ms batch and uses fast cold stagger', () => {
  assert.equal(INITIAL_MOUNT_DELAY_MS, 40);
  assert.equal(STEP_MOUNT_DELAY_MS, 16);
  assert.equal(FAST_BATCH_DELAY_MS, 16);
  const clock = fakeClock();
  const parked = new Set(['p0', 'p1', 'p2', 'p3', 'p4', 'p5', 'p6', 'p7']);
  let latest: string[] = [];
  const q = new PaneMountQueue((s) => (latest = [...s]), {
    setT: clock.setT,
    clearT: clock.clearT,
    isVisible: () => true,
    isFast: (id) => parked.has(id),
  });
  q.sync([...parked], 'p0');
  assert.deepEqual(latest, ['p0'], 'Frame 0 mounts priority pane');
  clock.advance(FAST_BATCH_DELAY_MS);
  assert.equal(latest.length, 8, 'all 7 remaining parked panes mount in a single 16 ms batch');
  assert.equal(clock.pending(), 0);
});

test('S-1: localhost reconnect uses 100 ms initial backoff capped at 1,000 ms', () => {
  assert.equal(LOCAL_RECONNECT_INITIAL_MS, 100);
  assert.equal(LOCAL_RECONNECT_CAP_MS, 1000);
  assert.equal(reconnectDelay({ guest: false, local: true, attempts: 0, refusals: 0, firstRefusalAt: null, now: 0 }), 100);
  assert.equal(reconnectDelay({ guest: false, local: true, attempts: 4, refusals: 0, firstRefusalAt: null, now: 0 }), 1000);
});

test('W2-U2/W2-U3/S-4: LONG_PATHS covers SFTP, DB, Git, and boot-chrome endpoints', () => {
  const { isLongPath } = loadSource(new URL('../src/lib/api/client.ts', import.meta.url), {
    '../stores/serviceHealth.svelte': { serviceHealth: { report() {} } },
    './lane': loadSource(new URL('../src/lib/api/lane.ts', import.meta.url), {}),
  }, { location: { port: '7700', origin: 'http://localhost:7700' }, fetch: async () => new Response('{}') });

  for (const path of [
    '/connections/c1/sftp/ls?path=/',
    '/connections/c1/db/capabilities',
    '/connections/c1/db/processes',
    '/connections/c1/db/schema/counts',
    '/connections/c1/db/export',
    '/connections/c1/db/import',
    '/connections/c1/db/multirun',
    '/repos/r1/overview',
    '/repos/r1/stashes',
    '/repos/r1/push-target',
    '/repos/r1/pull-mode',
    '/repos/r1/push-outlook',
    '/repos/r1/commits/abc123',
    '/git/focus/prs',
    '/telemetry/navigation?days=30',
    '/mcp/approvals?status=pending',
    '/admin/secrets/status',
    '/plugins',
    '/security-posture',
  ]) {
    assert.equal(isLongPath(path), true, `expected LONG_PATHS to match ${path}`);
  }
});

test('W2-U3: graphCache keeps up to 12 repos in LRU memory', () => {
  const emptySnap: GraphSnapshot = {
    refs: { head: null, local: [], remote: [], tags: [], merged: [] } as unknown as GraphSnapshot['refs'],
    commits: [],
    stashes: [],
    stashesKnown: true,
    worktrees: [],
    submodules: [],
    hasMore: false,
    skipCursor: 0,
  };
  for (let i = 0; i < 12; i++) graphCache.set(`r2-cache-${i}`, emptySnap);
  for (let i = 0; i < 12; i++) {
    assert.ok(graphCache.peek(`r2-cache-${i}`), `repo ${i} should stay cached inside MAX_REPOS=12`);
  }
  for (let i = 0; i < 12; i++) graphCache.drop(`r2-cache-${i}`);
});
