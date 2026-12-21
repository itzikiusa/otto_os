// Pass 4 Major Agents & Terminal verification (OT-05.01, OT-05.02, OT-05.03).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  TermInputRecoveryController,
  containsNewlineOrExec,
  formatSegmentPreview,
  sliceTextByUtf8Bytes,
  splitUtf8Chunks,
  utf8ByteLength,
} from '../src/lib/components/termInputRecovery.ts';
import { TermFlow, WriteQueue } from '../src/lib/components/termFlow.ts';
import {
  BACKGROUND_BACKPRESSURE_BYTES,
  BACKGROUND_FRAME_BYTE_CAP,
  FRAME_BUDGET_MS,
  TYPING_BACKGROUND_BYTE_CAP,
  TermOutputScheduler,
} from '../src/lib/components/termOutputScheduler.ts';
import {
  buildSessionTreeContext,
  classifyProcessTree,
  evidenceLabel,
  executeSelectiveStop,
  planSessionStop,
  toggleProcessSelection,
  type ProcessSnapshot,
  type SessionTreeTarget,
} from '../src/modules/agents/processTreeStop.ts';
import type { Session } from '../src/lib/api/types.ts';
import { componentFunctions } from './componentFunctions.ts';
import { loadSource } from './sourceHarness.ts';
import * as b64Mod from '../src/lib/b64.ts';
import * as safeJsonMod from '../src/lib/safeJson.ts';
import * as termFlowMod from '../src/lib/components/termFlow.ts';
import { inputFrames } from '../src/lib/components/termRoom.ts';
import { TermP5Bridge } from '../src/lib/components/termP5Bridge.ts';
import { TermSessionP5Registry } from '../src/lib/components/termSessionP5Registry.ts';

const { decodeTermFrame } = loadSource(
  new URL('../src/lib/components/termProtocol.ts', import.meta.url),
  { '../b64': b64Mod, '../safeJson.ts': safeJsonMod, './termFlow': termFlowMod },
  { ArrayBuffer, Uint8Array, JSON },
);

const enc = (s: string) => new TextEncoder().encode(s);

// ── OT-05.01: Mid-paste unacknowledged input recovery ───────────────────────

test('OT-05.01: mid-paste socket drop separates confirmed, uncertain, and unsent bytes and blocks auto-replay on reconnect', () => {
  const ctl = new TermInputRecoveryController();
  const payload = 'echo step-one\nrm -rf /tmp/x\ncargo test --lib\n';

  // Split into 14-byte chunks so chunk 0 = "echo step-one\n", chunk 1 = "rm -rf /tmp/x\n", chunk 2+ = unsent.
  const chunks = ctl.enqueuePayload(payload, { chunkSize: 14 });
  assert.ok(chunks.length >= 3, 'payload should split into >=3 tracked chunks');
  for (let i = 0; i < chunks.length; i++) {
    assert.equal(chunks[i].seq, i + 1, 'sequence IDs must be strictly monotonic');
  }

  // Transmit first 2 chunks; socket drops before chunk 3+.
  const wireLog: string[] = [];
  let sentCount = 0;
  const tx = ctl.transmitPending((chunk) => {
    if (sentCount >= 2) return false; // simulate mid-paste socket drop
    sentCount++;
    wireLog.push(chunk.text);
    return true;
  });
  assert.equal(tx.sent, 2);
  assert.equal(tx.held, chunks.length - 2);

  // PTY echoes chunk 1 cleanly (confirming those exact bytes).
  const echoed = ctl.acknowledgeEcho(enc(`\x1b[32m$ \x1b[0m${chunks[0].text}`));
  assert.equal(echoed, chunks[0].byteLength);

  // Socket drops!
  const dropSnap = ctl.onSocketDrop();
  assert.equal(dropSnap.needsDecision, true);
  assert.equal(dropSnap.connected, false);
  assert.equal(dropSnap.confirmedText, chunks[0].text);
  assert.equal(dropSnap.confirmedBytes, chunks[0].byteLength);
  assert.equal(dropSnap.uncertainText, chunks[1].text);
  assert.equal(dropSnap.uncertainBytes, chunks[1].byteLength);
  assert.equal(dropSnap.uncertainHasNewlineOrExec, true, 'uncertain chunk with newline must flag exec warning');
  const expectedUnsent = chunks.slice(2).map((c) => c.text).join('');
  assert.equal(dropSnap.unsentText, expectedUnsent);
  assert.equal(dropSnap.unsentBytes, utf8ByteLength(expectedUnsent));

  // Reconnect MUST NEVER auto-replay uncertain or unsent bytes!
  const reconSnap = ctl.onSocketReconnect();
  assert.equal(reconSnap.connected, true);
  assert.equal(reconSnap.needsDecision, true);
  const autoAttempt = ctl.transmitPending((chunk) => {
    wireLog.push(`AUTO:${chunk.text}`);
    return true;
  });
  assert.equal(autoAttempt.sent, 0, 'reconnect must never auto-transmit pending chunks');
  assert.equal(wireLog.length, 2, 'wire log must remain untouched until user chooses');

  // Explicit user choice 1: send ONLY unsent remainder (skipping uncertain & confirmed).
  const unsentOnly = ctl.resolveDecision('send_unsent_only');
  assert.equal(unsentOnly, expectedUnsent);
  assert.equal(ctl.awaitingDecision, false);
  assert.equal(ctl.snapshot().needsDecision, false);
});

test('OT-05.01: resend uncertain + unsent NEVER replays confirmed bytes (including partial mid-chunk byte watermarks & UTF-8)', () => {
  const ctl = new TermInputRecoveryController();
  const payload = 'echo 🚀alpha\necho beta\necho gamma\n';
  const chunks = ctl.enqueuePayload(payload, { chunkSize: 18 });
  assert.ok(chunks.length >= 2);

  // Write chunk 0 only, leave the rest unsent.
  let sent = 0;
  ctl.transmitPending(() => {
    if (sent >= 1) return false;
    sent++;
    return true;
  });

  // Server confirms a byte watermark strictly INSIDE chunk 0 (after 'echo 🚀' = 5 + 4 = 9 bytes).
  const partialAck = utf8ByteLength('echo 🚀');
  ctl.acknowledgeBytes(partialAck);
  const snap = ctl.onSocketDrop();

  assert.equal(snap.confirmedText, 'echo 🚀');
  assert.equal(snap.confirmedBytes, partialAck);
  assert.equal(snap.uncertainText, chunks[0].text.slice('echo 🚀'.length));
  assert.equal(snap.confirmedText + snap.uncertainText + snap.unsentText, payload);

  ctl.onSocketReconnect();
  const toResend = ctl.resolveDecision('resend_uncertain_and_unsent');
  assert.equal(toResend, payload.slice('echo 🚀'.length), 'confirmed prefix must NEVER be replayed');
  assert.ok(!toResend.startsWith('echo 🚀'));

  // Discard all pending path clears everything cleanly.
  ctl.enqueuePayload('git push --force\n', { chunkSize: 64 });
  ctl.transmitPending(() => true);
  ctl.onSocketDrop();
  assert.equal(ctl.awaitingDecision, true);
  assert.equal(ctl.resolveDecision('discard_all'), '');
  assert.equal(ctl.awaitingDecision, false);
  assert.equal(ctl.snapshot().uncertainBytes, 0);
  assert.equal(ctl.snapshot().unsentBytes, 0);
});

test('OT-05.01: UTF-8 slicing, exec detection, and segment preview formatting handle edge cases', () => {
  assert.equal(containsNewlineOrExec('plain text'), false);
  assert.equal(containsNewlineOrExec('run\r'), true);
  assert.equal(containsNewlineOrExec('run\n'), true);
  assert.equal(containsNewlineOrExec('\x03'), true);

  // Slicing mid-4-byte emoji backs up cleanly to whole character boundary.
  const sliced = sliceTextByUtf8Bytes('ab🚀cd', 4); // 'ab' = 2 bytes, '🚀' = 4 bytes -> cannot split 🚀
  assert.equal(sliced.head, 'ab');
  assert.equal(sliced.tail, '🚀cd');
  assert.equal(sliced.headBytes, 2);

  const utf8Parts = splitUtf8Chunks('🚀🔥✅🧪', 8);
  assert.equal(utf8Parts.join(''), '🚀🔥✅🧪');
  assert.ok(utf8Parts.every((p) => utf8ByteLength(p) <= 8));

  assert.equal(formatSegmentPreview('echo hi\r\n\x03done'), 'echo hi↵ ⟨^C⟩done');
});

test('OT-05.01: Terminal.svelte sendTrackedUserInput + resolveInputRecovery require decision after socket drop and never replay confirmed bytes', () => {
  const termUrl = new URL('../src/lib/components/Terminal.svelte', import.meta.url);
  const sentFrames: Array<{ type: string; data: string }> = [];
  const inputRecovery = new TermInputRecoveryController();
  const sock = { readyState: 1 };
  const fns = componentFunctions(termUrl, ['sendTrackedUserInput', 'resolveInputRecovery'], {
    inputRecovery,
    sock,
    socketFactory: undefined,
    WebSocket: { OPEN: 1 },
    inputFrames,
    sendJson: (frame: { type: string; data: string }) => {
      sentFrames.push(frame);
      // Drop the socket immediately after the first chunk is written!
      if (sentFrames.length === 1) sock.readyState = 3;
      return true;
    },
  });

  // 2.5 KiB paste -> splits across 3 chunks (1024 B each). Chunk 0 sends, then socket drops.
  const lineA = 'echo chunk-zero-confirmed\n' + 'a'.repeat(1010) + '\n';
  const lineB = 'echo chunk-remaining-unsent\n' + 'b'.repeat(1050) + '\n';
  fns.sendTrackedUserInput(lineA + lineB);
  assert.equal(sentFrames.length, 1, 'only first chunk writes before socket drops');

  // Confirm first 26 bytes via echo, then drop & reconnect socket.
  inputRecovery.acknowledgeEcho(enc('echo chunk-zero-confirmed\n'));
  const dropped = inputRecovery.onSocketDrop();
  assert.equal(dropped.needsDecision, true);
  assert.equal(dropped.confirmedText, 'echo chunk-zero-confirmed\n');
  assert.ok(dropped.uncertainBytes > 0);
  assert.ok(dropped.unsentBytes > 0);

  sock.readyState = 1;
  inputRecovery.onSocketReconnect();
  assert.equal(sentFrames.length, 1, 'reconnect must NOT auto-replay anything');

  // Choose send_unsent_only -> sends only unsent remainder, skipping confirmed & uncertain.
  fns.resolveInputRecovery('send_unsent_only');
  assert.ok(sentFrames.length >= 2, 'explicit decision transmits unsent remainder');
  const decodedAfter = sentFrames.slice(1).map((f) => Buffer.from(f.data, 'base64').toString('utf8')).join('');
  assert.equal(decodedAfter, dropped.unsentText);
  assert.ok(!decodedAfter.includes('chunk-zero-confirmed'), 'confirmed bytes must never replay');
});

// ── OT-05.02: Frame-budgeted multi-pane output scheduler & 7-pane flood benchmark ──

test('OT-05.02: 7 flooding background panes stay strictly behind the 8th focused pane with <100 ms p95 keystroke latency', () => {
  // Deterministic virtual clock modeling a reference Mac WebKit xterm parser
  // (~8 MB/s parse rate = 0.125 ms per KiB) + 16.6 ms 60 Hz frame cadence.
  let virtualNow = 0;
  const scheduledCallbacks: Array<() => void> = [];
  const scheduler = new TermOutputScheduler({
    frameBudgetMs: FRAME_BUDGET_MS,
    now: () => virtualNow,
    requestFrame: (cb) => {
      scheduledCallbacks.push(cb);
      return scheduledCallbacks.length;
    },
    cancelFrame: () => {
      scheduledCallbacks.length = 0;
    },
  });

  const makePane = (id: string, priority: 'focused' | 'background') => {
    const flow = new TermFlow(() => {});
    const backpressureHits: number[] = [];
    let parsedBytes = 0;
    const queue = new WriteQueue(
      (bytes, done) => {
        // Simulate real xterm parser main-thread work: 0.125 ms per KiB.
        virtualNow += (bytes.byteLength / 1024) * 0.125;
        parsedBytes += bytes.byteLength;
        done();
      },
      flow,
      () => true,
    );
    const unbind = scheduler.bindWriteQueue(id, queue, priority, (q) => backpressureHits.push(q));
    return {
      id,
      queue,
      backpressureHits,
      get parsedBytes() { return parsedBytes; },
      unbind,
    };
  };

  // Create 7 flooding background panes + 1 focused typing pane (8 total).
  const bgPanes = Array.from({ length: 7 }, (_, i) => makePane(`bg-${i + 1}`, 'background'));
  const focusedPane = makePane('focused-8', 'focused');
  scheduler.setFocused(focusedPane.id);

  const floodChunk = new Uint8Array(32 * 1024).fill(0x61); // 32 KiB per burst
  const keystrokeEcho = enc('x');

  // Seed massive initial flood across all 7 background panes (320 KiB each = 2.24 MiB).
  for (const bg of bgPanes) {
    for (let burst = 0; burst < 10; burst++) {
      bg.queue.push(floodChunk);
    }
  }
  assert.ok(
    bgPanes.every((bg) => bg.backpressureHits.length > 0 && bg.queue.queued >= BACKGROUND_BACKPRESSURE_BYTES),
    'flooding background panes should trigger backpressure signal',
  );

  // Run 60 typing frames (one keystroke every frame while all 7 panes keep flooding).
  const bgPanesServed = new Set<string>();
  for (let frame = 0; frame < 60; frame++) {
    // Advance to next 60 Hz frame boundary (16.6 ms cadence).
    const frameStart = frame * 16.6;
    if (virtualNow < frameStart) virtualNow = frameStart;

    // Continuous heavy flood arriving on all 7 background panes every frame.
    for (const bg of bgPanes) {
      bg.queue.push(floodChunk);
    }

    // User types a keystroke into the 8th focused pane 4 ms before frame paint
    // (simulating real wire + PTY echo turnaround of ~4 ms).
    const keystrokeSentAt = virtualNow;
    scheduler.notifyKeystroke(focusedPane.id, keystrokeSentAt);
    virtualNow += 4; // PTY round-trip arrival before animation frame flushes

    let echoPaintedAt = -1;
    focusedPane.queue.push(keystrokeEcho, () => {
      echoPaintedAt = virtualNow;
    });

    // Execute the frame budget pass.
    const report = scheduler.runFrame();
    assert.equal(
      report.order[0],
      focusedPane.id,
      `frame ${frame}: focused pane must ALWAYS be scheduled strictly first`,
    );
    assert.ok(
      report.backgroundBytesWritten <= TYPING_BACKGROUND_BYTE_CAP,
      `frame ${frame}: background bytes (${report.backgroundBytesWritten}) must stay <= typing cap (${TYPING_BACKGROUND_BYTE_CAP})`,
    );
    assert.ok(
      report.elapsedMs <= FRAME_BUDGET_MS + 1.5,
      `frame ${frame}: frame write work (${report.elapsedMs.toFixed(2)} ms) must respect ${FRAME_BUDGET_MS} ms budget`,
    );
    assert.ok(echoPaintedAt >= keystrokeSentAt, 'focused keystroke echo must render in the same frame');

    for (const id of report.order) {
      if (id.startsWith('bg-')) bgPanesServed.add(id);
    }

    // Add 1 ms compositor paint overhead and record exact keystroke-to-display latency.
    const displayLatencyMs = (echoPaintedAt - keystrokeSentAt) + 1;
    scheduler.recordKeystrokeLatency(displayLatencyMs);
  }

  const stats = scheduler.latencySummary();
  console.log(
    `[OT-05.02 benchmark] 7 flooding panes + 8th focused pane (${stats.count} keystrokes): ` +
    `p50=${stats.p50.toFixed(2)}ms p95=${stats.p95.toFixed(2)}ms max=${stats.max.toFixed(2)}ms`,
  );

  assert.equal(stats.count, 60);
  assert.ok(
    scheduler.p95KeystrokeLatencyMs() < 100,
    `expected p95 < 100 ms, got ${scheduler.p95KeystrokeLatencyMs().toFixed(2)} ms`,
  );
  assert.ok(stats.max < 25, `expected max latency well below 100 ms, got ${stats.max.toFixed(2)} ms`);
  assert.equal(bgPanesServed.size, 7, 'round-robin scheduler must serve all 7 background panes fairly without starvation');

  // Verify real wall-clock execution overhead in Node with 7 flooding panes.
  const wallSched = new TermOutputScheduler({ frameBudgetMs: FRAME_BUDGET_MS });
  const wallBg = Array.from({ length: 7 }, (_, i) => {
    const f = new TermFlow(() => {});
    const q = new WriteQueue((_b, done) => done(), f);
    wallSched.bindWriteQueue(`wbg-${i}`, q, 'background');
    for (let k = 0; k < 8; k++) q.push(floodChunk);
    return q;
  });
  const wallFocusFlow = new TermFlow(() => {});
  const wallFocusQ = new WriteQueue((_b, done) => done(), wallFocusFlow);
  wallSched.bindWriteQueue('wfocus', wallFocusQ, 'focused');
  for (let i = 0; i < 40; i++) {
    const t0 = performance.now();
    wallSched.notifyKeystroke('wfocus', t0);
    wallFocusQ.push(keystrokeEcho);
    const rep = wallSched.runFrame();
    const dt = performance.now() - t0;
    wallSched.recordKeystrokeLatency(dt);
    assert.equal(rep.order[0], 'wfocus');
    assert.ok(rep.backgroundBytesWritten <= BACKGROUND_FRAME_BYTE_CAP);
    if (wallBg[0].queued < 64 * 1024) wallBg[0].push(floodChunk);
  }
  const wallStats = wallSched.latencySummary();
  console.log(
    `[OT-05.02 wall-clock] 7 flooding panes + 8th focused pane (${wallStats.count} keystrokes): ` +
    `p50=${wallStats.p50.toFixed(3)}ms p95=${wallStats.p95.toFixed(3)}ms max=${wallStats.max.toFixed(3)}ms`,
  );
  assert.ok(wallSched.p95KeystrokeLatencyMs() < 100);
  wallSched.dispose();
  scheduler.dispose();
});

// ── OT-05.03: Verified process ownership & selective session tree stop ──────

function processFixture(): { target: SessionTreeTarget; snapshots: ProcessSnapshot[] } {
  const target: SessionTreeTarget = {
    session_id: 'sess-alpha',
    root_pid: 1000,
    root_pgid: 1000,
    root_sid: 1000,
    session_start_time: 1_700_000_000_000,
    workspace_cwd: '/work/otto',
  };
  const snapshots: ProcessSnapshot[] = [
    {
      pid: 1000,
      ppid: 500,
      pgid: 1000,
      sid: 1000,
      command: 'zsh -l',
      cwd: '/work/otto',
      env_session_marker: 'sess-alpha',
      listening_ports: [],
      start_time: 1_700_000_000_000,
    },
    {
      pid: 1001,
      ppid: 1000,
      pgid: 1001,
      sid: 1000,
      command: 'claude --session sess-alpha',
      cwd: '/work/otto',
      env_session_marker: 'sess-alpha',
      listening_ports: [],
      start_time: 1_700_000_001_000,
    },
    // Detached build worker (reparented to PID 1, new PGID/SID, verified OTTO_SESSION_ID)
    {
      pid: 2000,
      ppid: 1,
      pgid: 2000,
      sid: 2000,
      command: 'cargo build --release --workspace',
      cwd: '/work/otto',
      env_session_marker: 'sess-alpha',
      listening_ports: [8088],
      start_time: 1_700_000_010_000,
    },
    // Child spawned by the detached build
    {
      pid: 2001,
      ppid: 2000,
      pgid: 2000,
      sid: 2000,
      command: 'rustc --crate-name otto_server',
      cwd: '/work/otto',
      env_session_marker: null,
      listening_ports: [],
      start_time: 1_700_000_011_000,
    },
    // Unrelated dev server in the EXACT SAME workspace directory (NO verified session link)
    {
      pid: 3000,
      ppid: 1,
      pgid: 3000,
      sid: 3000,
      command: 'node vite --port 5173',
      cwd: '/work/otto',
      env_session_marker: null,
      listening_ports: [5173],
      start_time: 1_700_000_005_000,
    },
    // Another Otto session's process in the same workspace
    {
      pid: 4000,
      ppid: 500,
      pgid: 4000,
      sid: 4000,
      command: 'codex --session sess-beta',
      cwd: '/work/otto',
      env_session_marker: 'sess-beta',
      listening_ports: [4040],
      start_time: 1_700_000_006_000,
    },
  ];
  return { target, snapshots };
}

test('OT-05.03: identifies attached children, detached build, and unrelated server accurately', () => {
  const { target, snapshots } = processFixture();
  const classified = classifyProcessTree(target, snapshots);
  const byPid = new Map(classified.map((c) => [c.snapshot.pid, c]));

  assert.equal(byPid.get(1000)?.ownership, 'owned_attached');
  assert.equal(byPid.get(1000)?.default_selected, true);
  assert.equal(byPid.get(1000)?.selectable, true);

  assert.equal(byPid.get(1001)?.ownership, 'owned_attached');
  assert.equal(byPid.get(1001)?.default_selected, true);

  assert.equal(byPid.get(2000)?.ownership, 'owned_detached');
  assert.equal(byPid.get(2000)?.evidence, 'env_session_marker');
  assert.equal(byPid.get(2000)?.selectable, true);
  assert.equal(byPid.get(2000)?.default_selected, false);
  assert.match(byPid.get(2000)?.effect_summary ?? '', /:8088/);
  assert.equal(evidenceLabel('env_session_marker'), 'Verified OTTO_SESSION_ID marker');

  assert.equal(byPid.get(2001)?.ownership, 'owned_detached');
  assert.equal(byPid.get(2001)?.evidence, 'descendant_of_marked_detached');
  assert.equal(byPid.get(2001)?.selectable, true);

  assert.equal(byPid.get(3000)?.ownership, 'unrelated');
  assert.equal(byPid.get(3000)?.selectable, false);
  assert.equal(byPid.get(3000)?.default_selected, false);
  assert.match(byPid.get(3000)?.effect_summary ?? '', /Unrelated — will NOT be stopped/);
  assert.match(byPid.get(3000)?.effect_summary ?? '', /:5173/);

  assert.equal(byPid.get(4000)?.ownership, 'unrelated');
  assert.equal(byPid.get(4000)?.selectable, false);

  // UI toggle helper allows selecting detached build 2000, refuses locked unrelated 3000.
  const initialSelected = classified.filter((c) => c.default_selected).map((c) => c.snapshot.pid);
  const withDetached = toggleProcessSelection(classified, initialSelected, 2000);
  assert.deepEqual(withDetached, [1000, 1001, 2000]);
  const attemptUnrelated = toggleProcessSelection(classified, withDetached, 3000);
  assert.deepEqual(attemptUnrelated, [1000, 1001, 2000], 'unrelated server must stay locked non-selectable');
});

test('OT-05.03: selective stop stops ONLY selected owned processes and never touches unrelated or unselected detached processes', () => {
  const { target, snapshots } = processFixture();

  // Case A: Default selection (attached only) leaves detached build AND unrelated server untouched.
  const defaultPlan = planSessionStop(target, snapshots);
  assert.deepEqual(defaultPlan.selected_pids, [1000, 1001]);
  assert.deepEqual(defaultPlan.skipped_owned_detached_pids, [2000, 2001]);
  assert.deepEqual(defaultPlan.protected_unrelated_pids, [3000, 4000]);
  assert.deepEqual(defaultPlan.affected_ports, []);
  assert.deepEqual(defaultPlan.preserved_ports, [4040, 5173, 8088]);

  const signaledA: number[] = [];
  const reportA = executeSelectiveStop(defaultPlan, (pid) => {
    signaledA.push(pid);
    return 'signaled';
  });
  assert.deepEqual(signaledA, [1001, 1000], 'stops child before root, leaves detached build and server running');
  assert.deepEqual(reportA.stopped_pids, [1001, 1000]);
  assert.deepEqual(reportA.skipped_pids, [2001, 2000]);
  assert.deepEqual(reportA.protected_pids, [4000, 3000]);

  // Case B: User explicitly selects detached build (2000, 2001); even if unrelated 3000
  // is injected into selectedPids, planner & executor strictly protect 3000.
  const customPlan = planSessionStop(target, snapshots, [1000, 1001, 2000, 2001, 3000]);
  assert.deepEqual(customPlan.selected_pids, [1000, 1001, 2000, 2001]);
  assert.deepEqual(customPlan.protected_unrelated_pids, [3000, 4000]);
  assert.deepEqual(customPlan.affected_ports, [8088]);
  assert.deepEqual(customPlan.preserved_ports, [4040, 5173]);

  const signaledB: number[] = [];
  const reportB = executeSelectiveStop(customPlan, (pid) => {
    signaledB.push(pid);
    return 'signaled';
  });
  assert.deepEqual(signaledB, [2001, 2000, 1001, 1000]);
  assert.ok(!signaledB.includes(3000), 'unrelated dev server must NEVER be signaled');
  assert.ok(!signaledB.includes(4000), 'other session process must NEVER be signaled');
  assert.equal(reportB.failed_pids.length, 0);
});

test('OT-05.03: pre-session process timestamps and Session metadata fallback behave safely', () => {
  const { target, snapshots } = processFixture();
  // Inject a stale process that started 60s before the session with coincidentally reused PGID.
  const withStale: ProcessSnapshot[] = [
    ...snapshots,
    {
      pid: 999,
      ppid: 1,
      pgid: 1000,
      sid: 999,
      command: 'legacy-daemon',
      cwd: '/work/otto',
      env_session_marker: null,
      listening_ports: [9090],
      start_time: 1_699_999_940_000, // 60s before session_start_time
    },
  ];
  const classified = classifyProcessTree(target, withStale);
  const stale = classified.find((c) => c.snapshot.pid === 999);
  assert.equal(stale?.ownership, 'unrelated', 'process predating session must not be claimed');
  assert.equal(stale?.selectable, false);

  const session = {
    id: 'sess-ui',
    title: 'API build',
    workspace_id: 'ws-1',
    cwd: '/work/otto',
    status: 'working',
    kind: 'agent',
    provider: 'claude',
    provider_session_id: null,
    connection_id: null,
    archived: false,
    created_by: 'alice',
    created_at: '2026-12-20T10:00:00Z',
    last_active_at: '2026-12-20T10:05:00Z',
    meta: { pid: 5500 },
  } as Session;
  const ctx = buildSessionTreeContext(session);
  assert.equal(ctx.target.session_id, 'sess-ui');
  assert.equal(ctx.target.root_pid, 5500);
  assert.equal(ctx.snapshots.length, 1);
});

// ── Round 2 regression tests for OT-05.01, OT-05.02, OT-05.03 ───────────────

test('OT-05.01 (R2): unrelated matching output never confirms uncertain paste; only input_ack confirms', () => {
  const termUrl = new URL('../src/lib/components/Terminal.svelte', import.meta.url);
  const sentFrames: Array<{ type: string; data: string; seq?: number }> = [];
  const inputRecovery = new TermInputRecoveryController();
  const sock = { readyState: 1 };
  const p5Bridge = new TermP5Bridge({
    sessionId: 'sess-r2-ack',
    rootCwd: '/wt',
    registry: new TermSessionP5Registry(),
    onChange: () => {},
  });
  const painted: Uint8Array[] = [];
  const fns = componentFunctions(termUrl, ['sendTrackedUserInput', 'onTermFrame'], {
    inputRecovery,
    p5Bridge,
    sock,
    socketFactory: undefined,
    WebSocket: { OPEN: 1 },
    inputFrames,
    sendJson: (frame: { type: string; data: string; seq?: number }) => {
      sentFrames.push(frame);
      return true;
    },
    flow: { credit: 1024 },
    keyLat: null,
    paintPtyBytes: (b: Uint8Array, _s: boolean, _c: number, cb?: () => void) => {
      painted.push(b);
      cb?.();
    },
  });

  // Send a paste starting with 'echo status'.
  fns.sendTrackedUserInput('echo status\necho next\n');
  assert.equal(sentFrames.length, 1);
  assert.equal(sentFrames[0].seq, 1, 'production input frame must carry seq');

  // Unrelated prior output containing 'echo status' arrives BEFORE any input_ack!
  fns.onTermFrame({ type: 'output', bytes: enc('echo status\r\n') });
  assert.equal(painted.length, 1);

  // Drop immediately: 'echo status' MUST still be uncertain (NEVER falsely confirmed).
  const dropUnacked = inputRecovery.onSocketDrop();
  assert.equal(dropUnacked.confirmedBytes, 0, 'unrelated matching output must never confirm bytes');
  assert.equal(dropUnacked.uncertainText, 'echo status\necho next\n');
  assert.equal(dropUnacked.needsDecision, true);

  // Only an explicit server input_ack for seq 1 confirms chunk 1.
  inputRecovery.onSocketReconnect();
  const ackFrame = decodeTermFrame({ data: JSON.stringify({ type: 'input_ack', seq: 1, bytes: 22 }) }, sock);
  assert.ok(ackFrame && ackFrame.type === 'input_ack');
  fns.onTermFrame(ackFrame);
  assert.equal(inputRecovery.snapshot().confirmedText, 'echo status\necho next\n');
  assert.equal(inputRecovery.snapshot().uncertainBytes, 0);
});

test('OT-05.01 (R2): sendJson returning false on open socket halts sequence and keeps failed + later chunks unsent', () => {
  const termUrl = new URL('../src/lib/components/Terminal.svelte', import.meta.url);
  const inputRecovery = new TermInputRecoveryController();
  const sock = { readyState: 1 };
  let calls = 0;
  const fns = componentFunctions(termUrl, ['sendTrackedUserInput', 'resolveInputRecovery'], {
    inputRecovery,
    sock,
    socketFactory: undefined,
    WebSocket: { OPEN: 1 },
    inputFrames,
    sendJson: () => {
      calls++;
      // Succeed on chunk 1, throw/return false on chunk 2 while socket is still OPEN!
      return calls !== 2;
    },
  });

  const c1 = 'A'.repeat(1024);
  const c2 = 'B'.repeat(1024);
  const c3 = 'C'.repeat(200);
  fns.sendTrackedUserInput(c1 + c2 + c3);

  assert.equal(calls, 2, 'must stop immediately on failed chunk 2 without attempting chunk 3');
  const snap = inputRecovery.snapshot();
  assert.equal(snap.needsDecision, true, 'write failure must enter explicit decision mode');
  assert.equal(snap.uncertainText, c1, 'only chunk 1 was sent');
  assert.equal(snap.unsentText, c2 + c3, 'failed chunk 2 and later chunk 3 must BOTH remain unsent');
});

test('OT-05.01 (R2): offline paste after idle drop blocks auto-flush when typing first key after reconnect', () => {
  const termUrl = new URL('../src/lib/components/Terminal.svelte', import.meta.url);
  const inputRecovery = new TermInputRecoveryController();
  const sock = { readyState: 1 };
  const sent: unknown[] = [];
  const fns = componentFunctions(termUrl, ['sendTrackedUserInput'], {
    inputRecovery,
    sock,
    socketFactory: undefined,
    WebSocket: { OPEN: 1 },
    inputFrames,
    sendJson: (f: unknown) => {
      sent.push(f);
      return true;
    },
  });

  // 1. Idle socket drops with zero pending bytes.
  sock.readyState = 3;
  const idleDrop = inputRecovery.onSocketDrop();
  assert.equal(idleDrop.needsDecision, false);

  // 2. User pastes a command while disconnected.
  fns.sendTrackedUserInput('rm -rf /tmp/build\n');
  assert.equal(sent.length, 0);
  assert.equal(inputRecovery.snapshot().needsDecision, true);

  // 3. Reconnect and type one more character -> MUST NOT flush held command!
  sock.readyState = 1;
  inputRecovery.onSocketReconnect();
  fns.sendTrackedUserInput('x');
  assert.equal(sent.length, 0, 'first key after reconnect must NEVER send held offline command');
  assert.equal(inputRecovery.snapshot().unsentText, 'rm -rf /tmp/build\nx');
});

test('OT-05.02 (R2): TermP5Bridge + onTermFrame correlate printable keystrokes FIFO and ignore unrelated output', () => {
  const termUrl = new URL('../src/lib/components/Terminal.svelte', import.meta.url);
  const scheduler = new TermOutputScheduler({
    now: () => 0,
    requestFrame: () => 1,
    cancelFrame: () => {},
  });
  const p5Bridge = new TermP5Bridge({
    sessionId: 'sess-r2-lat',
    rootCwd: '/wt',
    registry: new TermSessionP5Registry(),
    scheduler,
    onChange: () => {},
  });
  let now = 100;
  const fns = componentFunctions(termUrl, ['onTermFrame'], {
    p5Bridge,
    termOutputScheduler: scheduler,
    flow: { credit: 1024 },
    keyLat: null,
    performance: { now: () => now },
    paintPtyBytes: (_b: Uint8Array, _s: boolean, _c: number, cb?: () => void) => {
      now += 2; // simulate xterm parse+paint time
      cb?.();
    },
  });

  // Type 'a' at t=100 and 'b' at t=105.
  p5Bridge.noteUserKeystroke('a', 100);
  p5Bridge.noteUserKeystroke('b', 105);

  // Unrelated output (both without 'a' and large stdout burst containing 'a') must NOT record a sample!
  now = 110;
  fns.onTermFrame({ type: 'output', bytes: enc('progress 42%\r\n') });
  fns.onTermFrame({ type: 'output', bytes: enc('background log output '.repeat(5) + '\r\n') });
  assert.equal(scheduler.latencySummary().count, 0);

  // Echo 'a' wrapped in ANSI color -> correlates with t=100 (112 - 100 = 12ms).
  now = 110;
  fns.onTermFrame({ type: 'output', bytes: enc('\x1b[32ma\x1b[0m') });
  assert.equal(scheduler.latencySummary().count, 1);

  // Echo 'b' -> correlates with t=105 (120 - 105 = 15ms).
  now = 118;
  fns.onTermFrame({ type: 'output', bytes: enc('b') });
  const stats = scheduler.latencySummary();
  assert.equal(stats.count, 2);
  assert.ok(stats.p95 < 100 && stats.p95 >= 12);
});

test('OT-05.03 (R2): buildSessionTreeContext never synthesizes fake PID 1000 when metadata lacks pid', () => {
  const noPidSession = {
    id: 'sess-no-pid',
    title: 'Cold session',
    workspace_id: 'ws-1',
    cwd: '/work/otto',
    status: 'idle',
    kind: 'agent',
    provider: 'claude',
    provider_session_id: null,
    connection_id: null,
    archived: false,
    created_by: 'alice',
    created_at: '2026-12-20T10:00:00Z',
    last_active_at: '2026-12-20T10:05:00Z',
    meta: {},
  } as Session;
  const ctx = buildSessionTreeContext(noPidSession);
  assert.equal(ctx.target.root_pid, 0);
  assert.deepEqual(ctx.snapshots, [], 'missing PID metadata must return empty snapshots, never synthetic PID 1000');

  // Selecting ONLY detached build leaves root & unrelated server completely untouched.
  const { target, snapshots } = processFixture();
  const plan = planSessionStop(target, snapshots, [2000]);
  assert.deepEqual(plan.selected_pids, [2000]);
  assert.ok(!plan.selected_pids.includes(1000), 'root must NOT be selected');
  assert.ok(plan.protected_unrelated_pids.includes(3000));
});

// ── Post-R2 regression tests (OT-05.01, OT-05.02) ───────────────────────────

test('OT-05.01 (post-R2): failed seq 1 followed by acked seq 2 keeps seq 1 recoverable across disconnect', () => {
  const termUrl = new URL('../src/lib/components/Terminal.svelte', import.meta.url);
  const sentFrames: Array<{ type: string; data: string; seq?: number }> = [];
  const writtenErrors: string[] = [];
  const inputRecovery = new TermInputRecoveryController();
  const sock = { readyState: 1 };
  const p5Bridge = new TermP5Bridge({
    sessionId: 'sess-gap-ack',
    rootCwd: '/wt',
    provider: 'shell',
    registry: new TermSessionP5Registry(),
    onChange: () => {},
  });
  const fns = componentFunctions(termUrl, ['sendTrackedUserInput', 'resolveInputRecovery', 'onTermFrame'], {
    inputRecovery,
    p5Bridge,
    sock,
    socketFactory: undefined,
    WebSocket: { OPEN: 1 },
    inputFrames,
    sendJson: (frame: { type: string; data: string; seq?: number }) => {
      sentFrames.push(frame);
      return true;
    },
    term: { write: (s: string) => writtenErrors.push(s) },
  });

  // Send seq 1 and seq 2 in separate tracked writes.
  fns.sendTrackedUserInput('cmd1\n');
  fns.sendTrackedUserInput('cmd2\n');
  assert.equal(sentFrames.length, 2);
  assert.equal(sentFrames[0].seq, 1);
  assert.equal(sentFrames[1].seq, 2);

  // Daemon reports PTY write failure for seq 1, then succeeds writing seq 2!
  const errFrame = decodeTermFrame(
    { data: JSON.stringify({ type: 'error', code: 'input_failed', message: 'pty busy', seqs: [1] }) },
    sock,
  );
  assert.ok(errFrame && errFrame.type === 'error');
  fns.onTermFrame(errFrame);
  assert.equal(writtenErrors.length, 1);

  const ack2 = decodeTermFrame(
    { data: JSON.stringify({ type: 'input_ack', seq: 2, seqs: [2], bytes: 5 }) },
    sock,
  );
  assert.ok(ack2 && ack2.type === 'input_ack');
  fns.onTermFrame(ack2);

  // Now drop socket: seq 2 is confirmed (NEVER replayed), seq 1 MUST stay recoverable!
  sock.readyState = 3;
  const dropped = inputRecovery.onSocketDrop();
  assert.equal(dropped.needsDecision, true, 'failed seq 1 must trigger explicit recovery on drop');
  assert.equal(dropped.confirmedText, 'cmd2\n', 'only delivered seq 2 is confirmed');
  assert.equal(dropped.uncertainText, 'cmd1\n', 'failed seq 1 must remain recoverable');

  // Reconnect and choose resend_uncertain_and_unsent -> ONLY seq 1 replays!
  sock.readyState = 1;
  inputRecovery.onSocketReconnect();
  fns.resolveInputRecovery('resend_uncertain_and_unsent');
  assert.equal(sentFrames.length, 3);
  const replayed = Buffer.from(sentFrames[2].data, 'base64').toString('utf8');
  assert.equal(replayed, 'cmd1\n', 'recovery must replay ONLY failed seq 1, never acked seq 2');

  // Also verify legacy `{ seq: 2, bytes: 5 }` (without `seqs` array or error frame)
  // respects byte count and NEVER confirms skipped seq 1!
  const legacyCtl = new TermInputRecoveryController();
  legacyCtl.enqueuePayload('cmd1\n');
  legacyCtl.enqueuePayload('cmd2\n');
  legacyCtl.transmitPending(() => true);
  legacyCtl.acknowledgeSeq(2, 5);
  const legacyDrop = legacyCtl.onSocketDrop();
  assert.equal(legacyDrop.confirmedText, 'cmd2\n');
  assert.equal(legacyDrop.uncertainText, 'cmd1\n');
});

test('OT-05.02 (post-R2): 7-pane flood + Terminal onTermFrame distinguishes real echoes from incidental output and measures display frame', () => {
  const termUrl = new URL('../src/lib/components/Terminal.svelte', import.meta.url);
  let now = 100;
  const rafQueue: Array<() => void> = [];
  const flushRaf = (dtMs: number): void => {
    now += dtMs;
    const batch = rafQueue.splice(0, rafQueue.length);
    for (const cb of batch) cb();
  };

  const scheduler = new TermOutputScheduler({
    frameBudgetMs: FRAME_BUDGET_MS,
    now: () => now,
    requestFrame: (cb) => {
      rafQueue.push(cb);
      return rafQueue.length;
    },
    cancelFrame: () => {
      rafQueue.length = 0;
    },
  });

  // 7 flooding background panes writing 32 KiB chunks continuously.
  const floodBytes = new Uint8Array(32 * 1024).fill(0x41);
  const bgQueues: WriteQueue[] = [];
  for (let i = 0; i < 7; i++) {
    const flow = new TermFlow(() => {});
    const q = new WriteQueue((b, done) => { now += (b.byteLength / 1024) * 0.1; done(); }, flow, () => true);
    scheduler.bindWriteQueue(`bg-${i}`, q, 'background');
    bgQueues.push(q);
  }

  // 8th focused pane wired through real TermP5Bridge + Terminal.svelte onTermFrame + rAF display paint.
  const focusedFlow = new TermFlow(() => {});
  const focusedQueue = new WriteQueue((b, done) => { now += Math.max(0.2, (b.byteLength / 1024) * 0.1); done(); }, focusedFlow, () => true);
  scheduler.bindWriteQueue('focused-8', focusedQueue, 'focused');
  scheduler.setFocused('focused-8');

  const p5Bridge = new TermP5Bridge({
    sessionId: 'sess-flood-8',
    rootCwd: '/wt',
    provider: 'shell',
    registry: new TermSessionP5Registry(),
    scheduler,
    paneSchedId: 'focused-8',
    onChange: () => {},
  });

  const displayRafs: Array<() => void> = [];
  const fns = componentFunctions(termUrl, ['onTermFrame'], {
    p5Bridge,
    termOutputScheduler: scheduler,
    flow: { credit: 1024 },
    keyLat: null,
    performance: { now: () => now },
    requestAnimationFrame: (cb: () => void) => {
      displayRafs.push(cb);
      return displayRafs.length;
    },
    paintPtyBytes: (b: Uint8Array, _s: boolean, _c: number, cb?: () => void) => {
      focusedQueue.push(b, cb);
    },
  });

  // Type 'a' at t=now, then send SHORT INCIDENTAL output containing 'a' — MUST be rejected!
  p5Bridge.noteUserKeystroke('a', now);
  fns.onTermFrame({ type: 'output', bytes: enc('status: a\r\n') });
  fns.onTermFrame({ type: 'output', bytes: enc('ready (a)') });
  fns.onTermFrame({ type: 'output', bytes: enc('ok a') });
  scheduler.runFrame();
  while (displayRafs.length) displayRafs.shift()!();
  assert.equal(scheduler.latencySummary().count, 0, 'short incidental output containing typed letter must NEVER record echo latency');

  // Clear initial 'a' with its real echo.
  now += 8;
  fns.onTermFrame({ type: 'output', bytes: enc('a') });
  scheduler.runFrame();
  // Before display rAF fires, latency must NOT yet be recorded (display, not parse!).
  assert.equal(scheduler.latencySummary().count, 0, 'latency must record on display frame paint, not parse completion');
  now += 4;
  while (displayRafs.length) displayRafs.shift()!();
  assert.equal(scheduler.latencySummary().count, 1);

  // Run 40 keystrokes under continuous 7-pane flood.
  const chars = 'abcdefghijklmnopqrstuvwxyz0123456789abcd';
  for (let i = 0; i < chars.length; i++) {
    for (const bg of bgQueues) bg.push(floodBytes);
    const ch = chars[i];
    const start = now;
    scheduler.notifyKeystroke('focused-8', start);
    p5Bridge.noteUserKeystroke(ch, start);
    now += 3; // PTY echo arrival
    fns.onTermFrame({ type: 'output', bytes: enc(`\x1b[32m${ch}\x1b[0m`) });
    const rep = scheduler.runFrame();
    assert.equal(rep.order[0], 'focused-8', 'focused pane must stay strictly first under 7-pane flood');
    now += 4; // display paint frame
    while (displayRafs.length) displayRafs.shift()!();
    flushRaf(9);
  }

  const summary = scheduler.latencySummary();
  assert.equal(summary.count, 41);
  assert.ok(summary.p95 > 0 && summary.p95 < 100, `keystroke-to-display p95 must be <100ms under 7-pane flood (got ${summary.p95.toFixed(2)}ms)`);
});

test('OT-36.02: Terminal.svelte sendJson routes through getSharedRemoteTransport().prepareWsSend and blocks on remote machine mismatch', () => {
  const termUrl = new URL('../src/lib/components/Terminal.svelte', import.meta.url);
  const rawSent: string[] = [];
  let blocked = false;
  const sock = {
    readyState: 1,
    send: (s: string) => rawSent.push(s),
  };
  const fakeTransport = {
    guard: { activeIdentity: { machineId: 'mac-a' }, requiresReselection: false },
    prepareWsSend: (frame: Record<string, unknown>) => {
      if (blocked) throw new Error('machine identity changed');
      return { ...frame, _target_machine: { machine_id: 'mac-a', origin: 'https://mac-a', fingerprint: null } };
    },
  };
  const fns = componentFunctions(termUrl, ['sendJson'], {
    sock,
    WebSocket: { OPEN: 1 },
    transformFrame: undefined,
    inputAtGrid: (x: unknown) => x,
    getSharedRemoteTransport: () => fakeTransport,
  });

  assert.equal(fns.sendJson({ type: 'input', data: 'aQ==' }), true);
  assert.equal(rawSent.length, 1);
  assert.equal(JSON.parse(rawSent[0])._target_machine.machine_id, 'mac-a');

  blocked = true;
  fakeTransport.guard.requiresReselection = true;
  assert.equal(fns.sendJson({ type: 'input', data: 'Yg==' }), false, 'changed remote machine identity must block WS send');
  assert.equal(rawSent.length, 1, 'blocked frame must NOT be written to socket');
});
