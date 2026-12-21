import { test } from 'node:test';
import assert from 'node:assert/strict';

import {
  EMBEDDED_CLIENT_VERSION,
  WsReliabilityTracker,
  reconcileSnapshotPreservingDrafts,
  resolveEmbeddedClientVersion,
} from '../src/lib/wsReliability.ts';

test('OT-38.25: tracks bus_seq cursor, deduplicates replayed frames, and preserves drafts on resync', () => {
  const tracker = new WsReliabilityTracker({ clientVersion: '0.8.6', clientApiVersion: 1 });

  // Initial subscribe_ack seeds cursor.
  assert.deepEqual(tracker.observeFrame({ type: 'subscribe_ack', latest_bus_seq: 5 }), {
    kind: 'subscribe_ack',
    latestBusSeq: 5,
  });
  assert.equal(tracker.getLastBusSeq(), 5);

  // Handshake query carries since_bus_seq, version, and restored sessions.
  const qs = tracker.buildHandshakeQuery(['sess-1', 'sess-2']);
  assert.ok(qs.includes('since_bus_seq=5'), qs);
  assert.ok(qs.includes('client_version=0.8.6'), qs);
  assert.ok(qs.includes('client_api_version=1'), qs);
  assert.ok(qs.includes('restored_sessions=sess-1%2Csess-2'), qs);

  // Replayed 6 and 7 apply cleanly; duplicate 6 is rejected.
  assert.deepEqual(tracker.observeFrame({ type: 'notice', bus_seq: 6 }), {
    kind: 'apply',
    busSeq: 6,
  });
  assert.deepEqual(tracker.observeFrame({ type: 'notice', bus_seq: 7 }), {
    kind: 'apply',
    busSeq: 7,
  });
  assert.deepEqual(tracker.observeFrame({ type: 'notice', bus_seq: 6 }), {
    kind: 'duplicate',
    busSeq: 6,
  });
  assert.equal(tracker.getLastBusSeq(), 7);

  // Ring expiry resync advances cursor and preserves unsaved local drafts across snapshot merge.
  const resync = tracker.observeFrame({
    type: 'resync',
    missed_events: true,
    skipped: 600,
    latest_bus_seq: 607,
  });
  assert.deepEqual(resync, { kind: 'resync', latestBusSeq: 607, skipped: 600 });
  assert.equal(tracker.getLastBusSeq(), 607);

  const drafts = new Map<string, string>([
    ['sess-1', 'unsaved user prompt draft'],
    ['sess-2', ''],
  ]);
  const reconciled = reconcileSnapshotPreservingDrafts(
    [{ id: 'sess-1' }, { id: 'sess-2' }],
    drafts,
  );
  assert.equal(reconciled.items.length, 2);
  assert.deepEqual(reconciled.preservedDraftIds, ['sess-1']);
});

test('OT-38.10: captures remote web client version_mismatch notices and notifies listeners', () => {
  const tracker = new WsReliabilityTracker({ clientVersion: '0.8.5', clientApiVersion: 1 });
  const received: string[] = [];
  const off = tracker.onMismatch((m) => {
    if (m) received.push(`${m.severity}:${m.detail}`);
  });

  const action = tracker.observeFrame({
    type: 'version_mismatch',
    client_version: '0.8.5',
    daemon_version: '0.8.6',
    client_api_version: 1,
    daemon_api_version: 2,
    severity: 'breaking',
    detail: 'Remote web client API v1 is incompatible with daemon API v2.',
    action: 'Hard-reload the browser tab to load the matching web client.',
  });
  off();

  assert.equal(action.kind, 'version_mismatch');
  assert.equal(tracker.getMismatch()?.severity, 'breaking');
  assert.equal(received.length, 1);
  assert.ok(received[0].startsWith('breaking:'));
});

test('OT-38.21: measures end-to-end restored-session reconnect including slow snapshot recovery', () => {
  const tracker = new WsReliabilityTracker({ clientVersion: '0.8.6', clientApiVersion: 1 });
  const sub = tracker.buildSubscribePayload(['session_status'], ['sess-a', 'sess-b']);
  assert.deepEqual(sub.restored_sessions, ['sess-a', 'sess-b']);

  tracker.beginReconnect(['sess-a', 'sess-b'], 10_000);
  // Server triggers snapshot resync.
  tracker.observeFrame({
    type: 'resync',
    missed_events: true,
    skipped: 120,
    latest_bus_seq: 900,
  });
  // Client completes slow 450 ms snapshot hydration before calling completeReconnect.
  const wire = tracker.completeReconnect(10_450, 1_700_000_010);
  assert.deepEqual(wire, {
    type: 'reconnect_complete',
    restored_sessions: ['sess-a', 'sess-b'],
    total_ms: 450,
    replay_frames: 0,
    required_snapshot: true,
  });

  const summary = tracker.getReconnectSummary();
  assert.ok(summary);
  assert.equal(summary.session_count, 2);
  assert.equal(summary.max_ms, 450);
  assert.equal(summary.snapshot_resync_count, 2);
});

test('OT-38.25: daemon restart with new boot_id resets bus_seq cursor so fresh events 1..100 are accepted and drafts preserved', () => {
  const tracker = new WsReliabilityTracker({ clientVersion: '0.8.6', clientApiVersion: 1 });
  tracker.observeFrame({ type: 'subscribe_ack', boot_id: 'boot-1', latest_bus_seq: 99 });
  assert.deepEqual(tracker.observeFrame({ type: 'notice', bus_seq: 100 }), {
    kind: 'apply',
    busSeq: 100,
  });
  assert.equal(tracker.getLastBusSeq(), 100);
  assert.equal(tracker.getBootId(), 'boot-1');

  // Daemon restarts -> new boot-2 starts sequence IDs at 1.
  const ack2 = tracker.observeFrame({
    type: 'subscribe_ack',
    boot_id: 'boot-2',
    latest_bus_seq: 0,
  });
  assert.deepEqual(ack2, { kind: 'subscribe_ack', latestBusSeq: 0, bootChanged: true });
  assert.equal(tracker.getBootId(), 'boot-2');
  assert.equal(tracker.getLastBusSeq(), 0);

  // Fresh events 1..100 from boot-2 MUST all apply (never discarded as duplicates).
  for (let seq = 1; seq <= 100; seq++) {
    assert.deepEqual(tracker.observeFrame({ type: 'notice', bus_seq: seq }), {
      kind: 'apply',
      busSeq: seq,
    });
  }
  // Duplicates WITHIN boot-2 are still dropped.
  assert.deepEqual(tracker.observeFrame({ type: 'notice', bus_seq: 50 }), {
    kind: 'duplicate',
    busSeq: 50,
  });

  // Also test EventsClient noteBootId path directly (hello_ack on boot-3).
  assert.equal(tracker.noteBootId('boot-3'), true);
  assert.equal(tracker.getLastBusSeq(), 0);
  assert.deepEqual(tracker.observeFrame({ type: 'notice', bus_seq: 1 }), {
    kind: 'apply',
    busSeq: 1,
  });
});

test('OT-38.10: resolveEmbeddedClientVersion returns independent web build version (never server auth.meta)', () => {
  assert.equal(resolveEmbeddedClientVersion(), EMBEDDED_CLIENT_VERSION);
  const tracker = new WsReliabilityTracker({ clientVersion: resolveEmbeddedClientVersion(), clientApiVersion: 1 });
  const qs = tracker.buildHandshakeQuery();
  assert.ok(qs.includes(`client_version=${encodeURIComponent(EMBEDDED_CLIENT_VERSION)}`), qs);
});

test('OT-38.21/.22/.23/.24/.28: failReconnect distinguishes failed restores and diagnostics_snapshot hydrates live metrics', () => {
  const tracker = new WsReliabilityTracker({ clientVersion: '0.8.6', clientApiVersion: 1 });
  tracker.beginReconnect(['s-1'], 5_000);
  tracker.failReconnect('transcript snapshot 503');
  assert.equal(tracker.getLastReconnectError(), 'transcript snapshot 503');
  assert.equal(tracker.completeReconnect(5_500), null, 'failed reconnect must not emit completeReconnect');

  const snaps: unknown[] = [];
  const off = tracker.onDiagnosticsSnapshot((s) => snaps.push(s));
  const action = tracker.observeFrame({
    type: 'diagnostics_snapshot',
    boot_id: 'boot-diag',
    cpu_split: {
      daemon_cpu_percent: 4.2,
      child_agent_cpu_percent: 19.5,
      per_agent_cpu_percent: { 'child-agent:claude': 19.5 },
      desktop_ui_cpu_percent: 2.3,
      other_cpu_percent: 0,
      total_cpu_percent: 26,
      child_agent_share_percent: 75,
    },
    view_memory: [
      {
        view_id: 'main',
        route: '/threads',
        baseline_mb: 110,
        current_mb: 140,
        delta_mb: 30,
        growth_mb_per_hour: 15,
        sample_count: 4,
        duration_secs: 7200,
        flagged_growth: false,
      },
    ],
    upgrade_latency: {
      before_version: '0.8.5',
      after_version: '0.8.6',
      regressed_count: 0,
      improved_count: 1,
      verdict: 'improved',
      operations: [{
        operation: 'list_sessions',
        before_p50_ms: 16, after_p50_ms: 10, delta_p50_ms: -6,
        before_p95_ms: 40, after_p95_ms: 30, delta_p95_ms: -10,
        pct_change_p95: -25, status: 'improved',
      }],
    },
    storage_split: {
      write_wait_count: 2,
      query_exec_count: 5,
      write_wait_total_ms: 42,
      query_exec_total_ms: 15,
      write_wait_p95_ms: 28,
      query_exec_p95_ms: 4,
      write_wait_p50_ms: 14,
      query_exec_p50_ms: 3,
      write_wait_share_percent: 73.68,
      bottleneck: 'local_state_write_wait',
    },
    reconnect_samples: [
      {
        session_ids: ['s-1'],
        reconnect_ms: 210,
        replay_frames: 4,
        required_snapshot: true,
        recorded_at: 1_700_000_200,
      },
    ],
  });
  off();

  assert.equal(action.kind, 'diagnostics_snapshot');
  assert.equal(snaps.length, 1);
  assert.equal(tracker.getDiagnosticsSnapshot()?.cpu_split?.child_agent_cpu_percent, 19.5);
  assert.equal(tracker.getDiagnosticsSnapshot()?.view_memory[0]?.route, '/threads');
  assert.equal(tracker.getDiagnosticsSnapshot()?.upgrade_latency?.verdict, 'improved');
  const snap = tracker.getDiagnosticsSnapshot();
  assert.equal(snap?.cpu_split?.total_cpu_percent, 26);
  assert.equal(snap?.view_memory[0]?.growth_mb_per_hour, 15);
  assert.equal(snap?.view_memory[0]?.sample_count, 4);
  assert.equal(snap?.upgrade_latency?.operations[0]?.status, 'improved');
  assert.equal(snap?.storage_split?.bottleneck, 'local_state_write_wait');
  assert.equal(tracker.getReconnectSummary()?.max_ms, 210);
});

test('OT-38.21: storage carries aggregate timings only and ignores old session lists', () => {
  const previous = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
  let value = JSON.stringify({ session_count: 1, sessions: [{ session_id: 'private-session' }] });
  Object.defineProperty(globalThis, 'localStorage', {
    configurable: true,
    value: { getItem: () => value, setItem: (_key: string, next: string) => { value = next; } },
  });
  try {
    const sender = new WsReliabilityTracker();
    const receiver = new WsReliabilityTracker();
    assert.equal(receiver.getReconnectSummary(), null);
    sender.beginReconnect(['private-session'], 1_000);
    sender.completeReconnect(1_500);
    assert.equal(sender.getReconnectSummary()?.slowest_session_id, 'private-session');
    assert.equal(value.includes('private-session'), false);
    assert.equal(receiver.getReconnectSummary()?.p95_ms, 500);
    assert.deepEqual(receiver.getReconnectSummary()?.sessions, []);
    sender.resetCursor();
    assert.equal(sender.getReconnectSummary()?.slowest_session_id, null);
  } finally {
    if (previous) Object.defineProperty(globalThis, 'localStorage', previous);
    else Reflect.deleteProperty(globalThis, 'localStorage');
  }
});
