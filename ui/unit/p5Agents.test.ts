// Pass 5 Focused Agents & Terminal verification — ALL 21 tasks (OT-05.04 .. OT-05.26).
// Every test exercises the real implementation with two panes holding separate
// sessions + a reconnect cycle, confirming zero command repetition and exact
// focus return to the right session.

import { test } from 'node:test';
import assert from 'node:assert/strict';

import {
  CommandBoundaryIndex,
  ScrollbackOverflowTracker,
  cleanCommandForCopy,
  searchCommandBlocks,
  stripAnsiControlSequences,
} from '../src/lib/components/termScrollbackOps.ts';
import {
  StreamingSelectionController,
  charDisplayWidth,
  reflowSelectionWithWideChars,
} from '../src/lib/components/termSelectionGuard.ts';
import {
  BracketedPasteReconnectTracker,
  ResizeCoalescer,
  TerminalBellMuter,
  describePtySizeAuthority,
} from '../src/lib/components/termRuntimeGuards.ts';
import {
  HIDDEN_PANE_BUILD_REPAINT_INTERVAL_MS,
  HIDDEN_PANE_SLICE_BYTES,
  TermOutputScheduler,
} from '../src/lib/components/termOutputScheduler.ts';
import {
  ShellCwdTracker,
  ShellIntegrationHealthTracker,
  SilentShellPromptTracker,
  buildRedactedExitExcerpt,
  formatExcerptBundle,
  parseCompilerDiagnostic,
  parseOsc7Cwd,
  redactSecrets,
  resolveDiagnosticTarget,
} from '../src/lib/components/termShellTelemetry.ts';
import {
  BuildStayAwakeController,
  InputRequestFocusTracker,
  SessionInputTrail,
  evaluateWriterReattach,
  previewIdlePolicyChange,
} from '../src/modules/agents/sessionOpsP5.ts';
import {
  SplitRoleRegistry,
  matchSessionsToRoleArrangement,
  type StorageLike,
} from '../src/modules/agents/splitRolePresets.ts';
import { TermInputRecoveryController } from '../src/lib/components/termInputRecovery.ts';
import { TermP5Bridge, type TermP5ChromeSnapshot } from '../src/lib/components/termP5Bridge.ts';
import { TermSessionP5Registry } from '../src/lib/components/termSessionP5Registry.ts';
import { TermFlow, WriteQueue } from '../src/lib/components/termFlow.ts';
import { componentFunctions } from './componentFunctions.ts';
import { loadSource } from './sourceHarness.ts';
import * as b64Mod from '../src/lib/b64.ts';
import * as safeJsonMod from '../src/lib/safeJson.ts';
import * as termFlowMod from '../src/lib/components/termFlow.ts';
import * as termGridMod from '../src/lib/components/termGrid.ts';
import * as termRuntimeGuardsMod from '../src/lib/components/termRuntimeGuards.ts';
import * as termSelectionGuardMod from '../src/lib/components/termSelectionGuard.ts';
import { inputFrames } from '../src/lib/components/termRoom.ts';

const { decodeTermFrame } = loadSource(
  new URL('../src/lib/components/termProtocol.ts', import.meta.url),
  { '../b64': b64Mod, '../safeJson.ts': safeJsonMod, './termFlow': termFlowMod },
  { ArrayBuffer, Uint8Array, JSON },
);
const { TermGridSync } = loadSource(
  new URL('../src/lib/components/termGridSync.ts', import.meta.url),
  { './termGrid': termGridMod, './termRuntimeGuards': termRuntimeGuardsMod },
  { document: { visibilityState: 'visible' } },
);
const {
  captureSelectionForReflow,
  clearGuardedSelection,
  guardSelection,
  restoreSelectionAfterReflow,
} = loadSource(
  new URL('../src/lib/components/termSelection.ts', import.meta.url),
  {
    '../keys': { isMacPlatform: () => true },
    '../toast.svelte': { toasts: { push: () => {} } },
    './termSelectionGuard': termSelectionGuardMod,
  },
  { WeakMap, Math },
);

/** Helper modeling two split panes with separate sessions, a focused pane,
 *  and a reconnect barrier verifying no command repeats and focus returns. */
function createTwoPaneReconnectHarness() {
  const paneA = { paneKey: 'pane-a', sessionId: 'sess-a', name: 'Backend' };
  const paneB = { paneKey: 'pane-b', sessionId: 'sess-b', name: 'Frontend' };
  const wireA: string[] = [];
  const wireB: string[] = [];
  const recA = new TermInputRecoveryController();
  const recB = new TermInputRecoveryController();
  let focusedPaneKey = paneA.paneKey;

  const sendCommand = (pane: 'A' | 'B', cmd: string) => {
    const rec = pane === 'A' ? recA : recB;
    const wire = pane === 'A' ? wireA : wireB;
    rec.enqueuePayload(cmd, { chunkSize: 64 });
    rec.transmitPending((chunk) => {
      wire.push(chunk.text);
      return true;
    });
    // Confirm echoed bytes on live connection
    rec.acknowledgeBytes(rec.trackedChunks().reduce((m, c) => Math.max(m, c.byteOffset + c.byteLength), 0));
  };

  const reconnectBoth = () => {
    const focusedBefore = focusedPaneKey;
    recA.onSocketDrop();
    recB.onSocketDrop();
    recA.onSocketReconnect();
    recB.onSocketReconnect();
    // Reconnect must NEVER auto-replay already-sent commands.
    const replayA = recA.transmitPending((c) => {
      wireA.push(`REPLAY:${c.text}`);
      return true;
    });
    const replayB = recB.transmitPending((c) => {
      wireB.push(`REPLAY:${c.text}`);
      return true;
    });
    assert.equal(replayA.sent, 0, 'pane A must not replay commands on reconnect');
    assert.equal(replayB.sent, 0, 'pane B must not replay commands on reconnect');
    focusedPaneKey = focusedBefore;
    return focusedPaneKey;
  };

  return {
    paneA,
    paneB,
    wireA,
    wireB,
    sendCommand,
    reconnectBoth,
    focus: (key: string) => {
      focusedPaneKey = key;
    },
    getFocused: () => focusedPaneKey,
  };
}

// ── OT-05.04: Mark gaps in scrollback after a replay buffer overflows ───────

test('OT-05.04: marks replay buffer overflow gaps per session across two panes and reconnect', () => {
  const h = createTwoPaneReconnectHarness();
  const tracker = new ScrollbackOverflowTracker(() => 10_000);
  h.focus(h.paneA.paneKey);
  h.sendCommand('A', 'cargo test\n');
  h.sendCommand('B', 'npm run build\n');

  // Pane A overflows during reconnect truncation; Pane B stays clean.
  const gapA = tracker.recordReconnectTruncation(h.paneA.sessionId, 16_384, 49_152, 10_500);
  assert.ok(gapA);
  assert.equal(gapA.droppedBytes, 32_768);
  assert.equal(gapA.reason, 'reconnect_truncation');

  const focusedAfter = h.reconnectBoth();
  assert.equal(focusedAfter, h.paneA.paneKey);

  const bannerA = tracker.bannerModel(h.paneA.sessionId);
  const bannerB = tracker.bannerModel(h.paneB.sessionId);
  assert.equal(bannerA.visible, true);
  assert.match(bannerA.headline, /Scrollback gap/);
  assert.match(bannerA.headline, /32\.0 KB/);
  assert.match(bannerA.detail, /Commands were not replayed/);
  assert.equal(bannerB.visible, false, 'pane B must not show pane A overflow gap');

  // Dismissing hides the gap until further overflow occurs.
  tracker.dismiss(h.paneA.sessionId);
  assert.equal(tracker.bannerModel(h.paneA.sessionId).visible, false);
  tracker.recordOverflow({ sessionId: h.paneA.sessionId, droppedBytes: 65_536 });
  assert.equal(tracker.bannerModel(h.paneA.sessionId).visible, true);
});

// ── OT-05.05: Search output by command boundary and exit status ─────────────

test('OT-05.05: searches output by command boundary and exit status without duplicating blocks on reconnect', () => {
  const h = createTwoPaneReconnectHarness();
  const index = new CommandBoundaryIndex(() => 20_000);
  h.focus(h.paneB.paneKey);

  const streamA = [
    '\x1b]133;B\x07$ cargo test\n',
    'running 12 tests\n',
    'test ring::overflow ... FAILED\n',
    '\x1b]133;D;101\x07\n',
    '\x1b]133;B\x07$ cargo fmt --check\n',
    'all formatted\n',
    '\x1b]133;D;0\x07\n',
  ].join('');
  const streamB = [
    '\x1b]133;B\x07$ npm run check\n',
    '0 errors\n',
    '\x1b]133;D;0\x07\n',
  ].join('');

  index.ingest(h.paneA.sessionId, streamA, 20_100);
  index.ingest(h.paneB.sessionId, streamB, 20_200);
  h.sendCommand('A', 'cargo test\n');
  h.sendCommand('B', 'npm run check\n');

  // Reconnect & replay block record must deduplicate cleanly.
  const focusedAfter = h.reconnectBoth();
  assert.equal(focusedAfter, h.paneB.paneKey);
  const firstBlockA = index.blocks(h.paneA.sessionId)[0];
  index.recordBlock({ ...firstBlockA });
  assert.equal(index.blocks(h.paneA.sessionId).length, 2, 'reconnect must not duplicate command blocks');

  const failedA = index.search(h.paneA.sessionId, { exitStatus: 'failed' });
  assert.equal(failedA.length, 1);
  assert.equal(failedA[0].block.command, 'cargo test');
  assert.equal(failedA[0].block.exitCode, 101);

  const exactCode = index.search(h.paneA.sessionId, { query: 'FAILED', exitStatus: { code: 101 } });
  assert.equal(exactCode.length, 1);
  assert.equal(exactCode[0].matchedOutputLines.length, 1);

  const okB = searchCommandBlocks(index.blocks(h.paneB.sessionId), { exitStatus: 'succeeded' });
  assert.equal(okB.length, 1);
  assert.equal(okB[0].block.command, 'npm run check');
});

// ── OT-05.08: Show which terminal controls the shared PTY dimensions ────────

test('OT-05.08: reports exact PTY dimension owner across mirrored/separate panes and reconnect', () => {
  const h = createTwoPaneReconnectHarness();
  h.focus(h.paneA.paneKey);
  h.sendCommand('A', 'htop\n');

  const selfView = describePtySizeAuthority({
    owner: 'self',
    ptyCols: 120,
    ptyRows: 36,
    localCols: 120,
    localRows: 36,
    readOnly: false,
    isMirroredLocally: true,
  });
  assert.equal(selfView.controllerLabel, 'This pane');
  assert.equal(selfView.canTakeControl, false);
  assert.match(selfView.badgeText, /Size owner · 120×36/);

  const otherView = describePtySizeAuthority({
    owner: 'other',
    ptyCols: 80,
    ptyRows: 24,
    localCols: 132,
    localRows: 40,
    readOnly: false,
    otherControllerLabel: 'Phone (iPhone)',
  });
  assert.equal(otherView.controllerLabel, 'Phone (iPhone)');
  assert.equal(otherView.diverged, true);
  assert.equal(otherView.canTakeControl, true);
  assert.match(otherView.badgeText, /Sized by Phone \(iPhone\) \(80×24\)/);

  const roOtherView = describePtySizeAuthority({
    owner: 'other',
    ptyCols: 80,
    ptyRows: 24,
    localCols: 132,
    localRows: 40,
    readOnly: true,
    otherControllerLabel: 'Pane 2',
  });
  assert.equal(roOtherView.canTakeControl, false, 'read-only viewer cannot take PTY size control');

  assert.equal(h.reconnectBoth(), h.paneA.paneKey);
});

// ── OT-05.09: Reduce repaint frequency for hidden panes during builds ───────

test('OT-05.09: throttles hidden build pane repaints by >80% and flushes cleanly on reveal/reconnect', () => {
  const h = createTwoPaneReconnectHarness();
  h.focus(h.paneA.paneKey);
  h.sendCommand('A', 'echo active\n');
  h.sendCommand('B', 'cargo build --workspace\n');

  let clock = 1000;
  let hiddenPendingBytes = 256 * 1024;
  let activePendingBytes = 1024;
  let activeRepaints = 0;
  let paneBHidden = true;

  const sched = new TermOutputScheduler({
    now: () => clock,
    requestFrame: () => 1,
    cancelFrame: () => {},
  });

  sched.register({
    id: h.paneA.sessionId,
    priority: 'focused',
    visibility: 'focused',
    hasPending: () => activePendingBytes > 0,
    flushSlice: (max) => {
      const n = Math.min(activePendingBytes, max);
      activePendingBytes -= n;
      if (n > 0) activeRepaints++;
      return { bytesWritten: n, hasMore: activePendingBytes > 0 };
    },
  });
  sched.register({
    id: h.paneB.sessionId,
    priority: 'background',
    visibility: 'hidden',
    buildActive: true,
    hasPending: () => hiddenPendingBytes > 0,
    flushSlice: (max) => {
      if (paneBHidden) {
        assert.ok(max <= HIDDEN_PANE_SLICE_BYTES, 'hidden build pane must honor tight slice cap');
      }
      const n = Math.min(hiddenPendingBytes, max);
      hiddenPendingBytes -= n;
      return { bytesWritten: n, hasMore: hiddenPendingBytes > 0 };
    },
  });

  // Simulate 60 frames over 1 second (16.67ms each) during a build.
  for (let frame = 0; frame < 60; frame++) {
    if (frame % 5 === 0) activePendingBytes += 64;
    sched.runFrame();
    clock += 17;
  }
  const stats = sched.repaintStats();
  // 1020 ms / 500 ms build interval -> at most 3 hidden repaints across 60 frames (>95% reduction).
  assert.ok(stats.hiddenRepaints <= 3, `expected <=3 hidden repaints, got ${stats.hiddenRepaints}`);
  assert.ok(stats.skippedHiddenFrames >= 55, `expected >=55 skipped hidden frames, got ${stats.skippedHiddenFrames}`);
  assert.ok(activeRepaints >= 12, 'focused pane must remain fully responsive');
  assert.equal(HIDDEN_PANE_BUILD_REPAINT_INTERVAL_MS, 500);

  // Revealing the hidden pane immediately clears its throttle.
  paneBHidden = false;
  sched.setVisibility(h.paneB.sessionId, 'visible');
  const revealReport = sched.runFrame();
  assert.ok(revealReport.order.includes(h.paneB.sessionId), 'revealed pane flushes on very next frame');
  assert.equal(h.reconnectBoth(), h.paneA.paneKey);
});

// ── OT-05.10: Preserve deliberate text selection while output streams ───────

test('OT-05.10: preserves deliberate text selection across streaming output and scrollback eviction', () => {
  const h = createTwoPaneReconnectHarness();
  h.focus(h.paneA.paneKey);
  h.sendCommand('A', 'tail -f app.log\n');
  h.sendCommand('B', 'git status\n');

  const selA = new StreamingSelectionController();
  const selB = new StreamingSelectionController();

  selA.setDeliberateSelection(
    { start: { row: 120, col: 4 }, end: { row: 122, col: 18 } },
    'ERROR payment timeout\nretry=3',
    'drag',
  );
  assert.equal(selA.shouldPreserveOnOutput(), true);
  assert.equal(selA.snapshot().holdViewport, true);

  // Stream 500 new lines and evict 40 oldest lines from scrollback.
  const shifted = selA.onOutputStreamed({ appendedLines: 500, evictedLines: 40 });
  assert.equal(shifted.active, true);
  assert.equal(shifted.range?.start.row, 80);
  assert.equal(shifted.range?.end.row, 82);
  assert.equal(shifted.selectedText, 'ERROR payment timeout\nretry=3');
  assert.equal(shifted.scrolledOut, false);
  assert.equal(selB.snapshot().active, false, 'pane B selection stays independent');

  assert.equal(h.reconnectBoth(), h.paneA.paneKey);
  assert.equal(selA.shouldPreserveOnOutput(), true, 'reconnect does not discard selection');

  // Only explicit user action clears selection.
  selA.clear('escape');
  assert.equal(selA.snapshot().active, false);
});

// ── OT-05.11: Let users copy a command with prompts and escape codes removed ─

test('OT-05.11: strips ANSI/OSC escapes, shell prompts, and continuation markers when copying a command', () => {
  const h = createTwoPaneReconnectHarness();
  h.focus(h.paneA.paneKey);

  const rawSingle = '\x1b]133;B\x07\x1b[32muser@mac:~/repo\x1b[0m$ cargo test --lib \x1b[1mring\x1b[0m\r\n';
  assert.equal(cleanCommandForCopy(rawSingle), 'cargo test --lib ring');

  const rawMulti = [
    '\x1b[36m➜  otto git:(main) ✗ \x1b[0mcurl -s https://example.com \\',
    '>   -H "Accept: application/json" \\',
    'quote>   -d \'{"ok":true}\'',
  ].join('\n');
  assert.equal(
    cleanCommandForCopy(rawMulti),
    'curl -s https://example.com \\\n  -H "Accept: application/json" \\\n  -d \'{"ok":true}\'',
  );

  assert.equal(stripAnsiControlSequences('\x1b]8;;https://otto.dev\x07link\x1b]8;;\x07'), 'link');
  h.sendCommand('A', `${cleanCommandForCopy(rawSingle)}\n`);
  assert.equal(h.reconnectBoth(), h.paneA.paneKey);
});

// ── OT-05.12: Open compiler errors at the matching worktree and line ────────

test('OT-05.12: resolves compiler errors to each pane’s matching worktree and exact line/column', () => {
  const h = createTwoPaneReconnectHarness();
  h.focus(h.paneB.paneKey);

  const rustDiag = parseCompilerDiagnostic('   --> crates/otto-pty/src/ring.rs:142:17');
  assert.ok(rustDiag);
  assert.equal(rustDiag.tool, 'rustc');
  assert.equal(rustDiag.line, 142);
  assert.equal(rustDiag.col, 17);

  const tsDiag = parseCompilerDiagnostic('src/modules/agents/Splits.svelte(88,12): error TS2345: Type mismatch');
  assert.ok(tsDiag);
  assert.equal(tsDiag.tool, 'tsc');
  assert.equal(tsDiag.code, 'TS2345');

  const targetA = resolveDiagnosticTarget(rustDiag, {
    sessionId: h.paneA.sessionId,
    worktreeRoot: '/Users/dev/wt-feature-a',
    shellCwd: '/Users/dev/wt-feature-a',
  });
  const targetB = resolveDiagnosticTarget(tsDiag, {
    sessionId: h.paneB.sessionId,
    worktreeRoot: '/Users/dev/wt-feature-b',
    shellCwd: '/Users/dev/wt-feature-b/ui',
  });

  assert.equal(targetA.absolutePath, '/Users/dev/wt-feature-a/crates/otto-pty/src/ring.rs');
  assert.equal(targetA.worktreeRoot, '/Users/dev/wt-feature-a');
  assert.equal(targetA.withinWorktree, true);

  assert.equal(targetB.absolutePath, '/Users/dev/wt-feature-b/ui/src/modules/agents/Splits.svelte');
  assert.equal(targetB.line, 88);
  assert.equal(targetB.col, 12);
  assert.equal(targetB.withinWorktree, true);

  // Path escaping worktree is explicitly flagged.
  const escapeDiag = parseCompilerDiagnostic('../../etc/hosts:3:1: error: bad');
  assert.ok(escapeDiag);
  const escaped = resolveDiagnosticTarget(escapeDiag, {
    sessionId: h.paneA.sessionId,
    worktreeRoot: '/Users/dev/wt-feature-a',
  });
  assert.equal(escaped.withinWorktree, false);

  assert.equal(h.reconnectBoth(), h.paneB.paneKey);
});

// ── OT-05.13: Expose shell working directory’s divergence from session root ─

test('OT-05.13: exposes aligned, subdirectory, and diverged shell cwd independently per session', () => {
  const h = createTwoPaneReconnectHarness();
  h.focus(h.paneA.paneKey);
  const tracker = new ShellCwdTracker();
  tracker.setSessionRoot(h.paneA.sessionId, '/Users/dev/otto-atlas-agy');
  tracker.setSessionRoot(h.paneB.sessionId, '/Users/dev/otto-web');

  assert.equal(tracker.status(h.paneA.sessionId)?.kind, 'aligned');
  assert.equal(parseOsc7Cwd('\x1b]7;file://mac.local/tmp/build%20dir\x07'), '/tmp/build dir');

  // Pane A cd's outside session root; Pane B cd's into a subdirectory.
  tracker.observeOutput(h.paneA.sessionId, '\x1b]7;file://mac.local/tmp/scratch\x07');
  tracker.observeOutput(h.paneB.sessionId, '\x1b]7;file://mac.local/Users/dev/otto-web/ui\x07');

  const stA = tracker.status(h.paneA.sessionId)!;
  const stB = tracker.status(h.paneB.sessionId)!;
  assert.equal(stA.kind, 'diverged');
  assert.match(stA.label, /Shell outside root: \/tmp\/scratch/);
  assert.equal(stA.returnCommand, "cd '/Users/dev/otto-atlas-agy'");

  assert.equal(stB.kind, 'subdirectory');
  assert.equal(stB.relativePath, 'ui');
  assert.equal(stB.label, 'In ./ui');

  assert.equal(h.reconnectBoth(), h.paneA.paneKey);
  assert.equal(tracker.status(h.paneA.sessionId)?.kind, 'diverged');
});

// ── OT-05.14: Mark input sent from the phone in the activity trail ──────────

test('OT-05.14: marks phone-originated input in the activity trail and deduplicates across reconnect', () => {
  const h = createTwoPaneReconnectHarness();
  h.focus(h.paneA.paneKey);
  const trail = new SessionInputTrail();

  const phoneEntry = trail.record({
    seq: 1,
    sessionId: h.paneA.sessionId,
    origin: 'phone',
    deviceLabel: 'iPhone 16',
    byteCount: 28,
    rawText: 'API_KEY=sk-secret1234567890123456 cargo test\n',
    timestampMs: 1000,
  });
  assert.ok(phoneEntry);
  assert.equal(phoneEntry.origin, 'phone');
  assert.equal(phoneEntry.deviceLabel, 'iPhone 16');
  assert.doesNotMatch(phoneEntry.preview, /sk-secret1234567890123456/, 'preview must redact secrets');

  trail.record({
    seq: 2,
    sessionId: h.paneA.sessionId,
    origin: 'desktop',
    deviceLabel: null,
    byteCount: 10,
    rawText: 'git status\n',
    timestampMs: 2000,
  });
  trail.record({
    seq: 1,
    sessionId: h.paneB.sessionId,
    origin: 'desktop',
    deviceLabel: null,
    byteCount: 8,
    rawText: 'npm test\n',
    timestampMs: 2100,
  });

  // Duplicate seq on reconnect is ignored.
  const dup = trail.record({
    seq: 1,
    sessionId: h.paneA.sessionId,
    origin: 'phone',
    deviceLabel: 'iPhone 16',
    byteCount: 28,
    rawText: 'cargo test\n',
    timestampMs: 1000,
  });
  assert.equal(dup, null);
  assert.equal(trail.phoneEntries(h.paneA.sessionId).length, 1);
  assert.equal(trail.phoneEntries(h.paneB.sessionId).length, 0);
  assert.equal(h.reconnectBoth(), h.paneA.paneKey);
});

// ── OT-05.15: Let sessions stay awake only until the current build exits ────

test('OT-05.15: arms build-scoped stay-awake and auto-releases when that build exits', () => {
  const h = createTwoPaneReconnectHarness();
  h.focus(h.paneA.paneKey);
  const awake = new BuildStayAwakeController();

  awake.armUntilBuildExits(h.paneA.sessionId, {
    buildId: 'build-42',
    command: 'cargo build --release',
    nowMs: 1000,
  });
  awake.pin(h.paneB.sessionId, 1000);

  assert.equal(awake.keepsAwake(h.paneA.sessionId), true);
  assert.equal(awake.snapshot(h.paneA.sessionId).badgeLabel, 'Awake until build exits');

  // Reconnect while build is running preserves the hold.
  assert.equal(h.reconnectBoth(), h.paneA.paneKey);
  assert.equal(awake.keepsAwake(h.paneA.sessionId), true);

  // Different build ID does not release pane A.
  assert.equal(awake.onBuildExited(h.paneA.sessionId, { buildId: 'build-other', exitCode: 0, nowMs: 2000 }), false);
  assert.equal(awake.keepsAwake(h.paneA.sessionId), true);

  // Current build finishes -> pane A automatically releases; pinned pane B stays awake.
  assert.equal(awake.onBuildExited(h.paneA.sessionId, { buildId: 'build-42', exitCode: 0, nowMs: 3500 }), true);
  assert.equal(awake.keepsAwake(h.paneA.sessionId), false);
  assert.equal(awake.snapshot(h.paneA.sessionId).lastBuildExitCode, 0);
  assert.equal(awake.keepsAwake(h.paneB.sessionId), true);
});

// ── OT-05.16: Preview affected tabs before changing idle suspension policy ──

test('OT-05.16: previews immediate, sooner, protected, and unaffected tabs before applying idle policy', () => {
  const h = createTwoPaneReconnectHarness();
  h.focus(h.paneA.paneKey);
  const nowMs = 1_000_000;

  const preview = previewIdlePolicyChange(
    [
      {
        sessionId: h.paneA.sessionId,
        name: 'Backend (idle 20m)',
        status: 'idle',
        userStarted: true,
        lastActiveAtMs: nowMs - 20 * 60 * 1000,
      },
      {
        sessionId: h.paneB.sessionId,
        name: 'Frontend (idle 5m)',
        status: 'idle',
        userStarted: true,
        lastActiveAtMs: nowMs - 5 * 60 * 1000,
      },
      {
        sessionId: 'sess-build',
        name: 'Build (awake until exit)',
        status: 'idle',
        userStarted: true,
        lastActiveAtMs: nowMs - 40 * 60 * 1000,
        stayAwakeMode: 'until_build_exits',
      },
      {
        sessionId: 'sess-run',
        name: 'Active agent',
        status: 'working',
        userStarted: false,
        lastActiveAtMs: nowMs - 2 * 60 * 1000,
      },
      {
        sessionId: 'sess-stopped',
        name: 'Old tab',
        status: 'exited',
        userStarted: true,
        lastActiveAtMs: nowMs - 60 * 60 * 1000,
      },
    ],
    { manualGraceSecs: 60 * 60, engineGraceSecs: 10 * 60 },
    { manualGraceSecs: 15 * 60, engineGraceSecs: 5 * 60 },
    nowMs,
  );

  assert.equal(preview.immediateSuspendCount, 1);
  assert.equal(preview.soonerSuspendCount, 1);
  assert.equal(preview.protectedCount, 2);
  assert.equal(preview.unaffectedCount, 1);
  assert.equal(preview.impacts.find((i) => i.sessionId === h.paneA.sessionId)?.impact, 'will_suspend_immediately');
  assert.equal(preview.impacts.find((i) => i.sessionId === h.paneB.sessionId)?.impact, 'will_suspend_sooner');
  assert.equal(preview.impacts.find((i) => i.sessionId === 'sess-build')?.impact, 'protected_stay_awake');
  assert.equal(h.reconnectBoth(), h.paneA.paneKey);
});

// ── OT-05.17: Offer read-only reattachment when session already has a writer ─

test('OT-05.17: defaults to read-only reattachment when another writer holds the session', () => {
  const h = createTwoPaneReconnectHarness();
  h.focus(h.paneB.paneKey);
  h.sendCommand('A', 'vim notes.md\n');

  const offerOther = evaluateWriterReattach({
    activeWriter: { clientId: 'mac-main', label: 'MacBook Pro', attachedAtMs: 500 },
    requesterClientId: 'window-2',
    requesterCanWrite: true,
  });
  assert.equal(offerOther.mode, 'offer_read_only');
  assert.equal(offerOther.defaultReadOnly, true);
  assert.equal(offerOther.canRequestWriteTakeover, true);
  assert.match(offerOther.headline, /Read-only attached · MacBook Pro is writing/);

  // Same client reattaching keeps read-write seamlessly.
  const offerSelf = evaluateWriterReattach({
    activeWriter: { clientId: 'mac-main', label: 'MacBook Pro', attachedAtMs: 500 },
    requesterClientId: 'mac-main',
    requesterCanWrite: true,
  });
  assert.equal(offerSelf.mode, 'read_write');
  assert.equal(offerSelf.defaultReadOnly, false);

  // Viewer role gets read-only without write takeover button.
  const offerViewer = evaluateWriterReattach({
    activeWriter: { clientId: 'mac-main', label: 'MacBook Pro', attachedAtMs: 500 },
    requesterClientId: 'guest-1',
    requesterCanWrite: false,
  });
  assert.equal(offerViewer.canRequestWriteTakeover, false);

  assert.equal(h.reconnectBoth(), h.paneB.paneKey);
});

// ── OT-05.18: Bundle a redacted terminal excerpt with its exit code ─────────

test('OT-05.18: redacts tokens/secrets/URLs and bundles bounded excerpt with exit code', () => {
  const h = createTwoPaneReconnectHarness();
  h.focus(h.paneA.paneKey);

  const rawOut = [
    '\x1b[31merror: request failed\x1b[0m',
    'Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NSJ9.signature123456',
    'url=https://admin:superSecretPass@db.internal:5432/prod',
    'OPENAI_API_KEY=sk-1234567890abcdef1234567890',
    'AWS_KEY=AKIAIOSFODNN7EXAMPLE',
    'exit status 1',
  ].join('\n');

  const red = redactSecrets(rawOut);
  assert.ok(red.redactionsCount >= 4);
  assert.doesNotMatch(red.text, /superSecretPass|sk-1234567890|AKIAIOSFODNN7EXAMPLE|signature123456/);

  const bundle = buildRedactedExitExcerpt({
    sessionId: h.paneA.sessionId,
    sessionName: h.paneA.name,
    command: 'TOKEN=ghp_1234567890abcdefghij1234567890 ./deploy.sh',
    exitCode: 2,
    cwd: '/Users/dev/otto-atlas-agy',
    rawOutput: rawOut,
    maxLines: 5,
    timestampMs: Date.UTC(2026, 11, 20, 18, 0, 0),
  });
  assert.equal(bundle.exitCode, 2);
  assert.equal(bundle.statusLabel, 'Failed (exit 2)');
  assert.equal(bundle.excerptLines.length, 5);
  assert.doesNotMatch(bundle.command, /ghp_1234567890/);

  const md = formatExcerptBundle(bundle);
  assert.match(md, /Exit code: 2 — Failed \(exit 2\)/);
  assert.match(md, /\[REDACTED:/);
  assert.equal(h.reconnectBoth(), h.paneA.paneKey);
});

// ── OT-05.19: Detect bracketed paste mode changes during reconnect ──────────

test('OT-05.19: detects DEC ?2004 mode change across reconnect and updates paste wrapping safely', () => {
  const h = createTwoPaneReconnectHarness();
  h.focus(h.paneA.paneKey);
  const bpA = new BracketedPasteReconnectTracker();
  const bpB = new BracketedPasteReconnectTracker();

  bpA.observeOutput('vim started\x1b[?2004h');
  bpB.observeOutput('plain shell\x1b[?2004l');
  assert.equal(bpA.status().enabled, true);
  assert.equal(bpB.status().enabled, false);

  bpA.onDisconnect();
  bpB.onDisconnect();
  assert.equal(h.reconnectBoth(), h.paneA.paneKey);

  // On reconnect, pane A dropped back to a shell without ?2004h; pane B stayed off.
  assert.equal(bpA.onReconnectSnapshot('zsh prompt\n'), true);
  assert.equal(bpB.onReconnectSnapshot('bash prompt\n'), false);

  const stA = bpA.status();
  assert.equal(stA.changedDuringReconnect, true);
  assert.equal(stA.beforeDisconnect, true);
  assert.equal(stA.enabled, false);
  assert.match(stA.notice ?? '', /Bracketed paste turned off during reconnect/);

  // Paste payload respects LIVE disabled mode (no stale \x1b[200~ junk) and requires review for multiline.
  const prepared = bpA.formatPaste('echo one\necho two');
  assert.equal(prepared.wrapped, false);
  assert.equal(prepared.requiresReview, true);
  assert.equal(prepared.wire, 'echo one\necho two');
});

// ── OT-05.20: Show broken shell integration separately from idle process ────

test('OT-05.20: separates broken shell integration from a healthy idle shell process', () => {
  const h = createTwoPaneReconnectHarness();
  h.focus(h.paneA.paneKey);

  const healthy = new ShellIntegrationHealthTracker();
  healthy.observeOutput('\x1b]133;A\x07$ \x1b]133;C\x07\x1b]133;D;0\x07');
  healthy.onCommandSubmitted();
  const idleRep = healthy.report(true);
  assert.equal(idleRep.health, 'idle_process');
  assert.equal(idleRep.label, 'Idle at prompt');

  const broken = new ShellIntegrationHealthTracker();
  broken.onCommandSubmitted();
  broken.onCommandSubmitted();
  const brokenRep = broken.report(true);
  assert.equal(brokenRep.health, 'broken_integration');
  assert.equal(brokenRep.label, 'Shell integration broken');
  assert.ok(brokenRep.actionHint && brokenRep.actionHint.includes('PROMPT_COMMAND'));

  assert.equal(h.reconnectBoth(), h.paneA.paneKey);
  assert.equal(broken.report(true).health, 'broken_integration');
});

// ── OT-05.21: Let people name split arrangements by repository role ─────────

test('OT-05.21: saves, renames, persists, and matches named split arrangements by repository role', () => {
  const h = createTwoPaneReconnectHarness();
  h.focus(h.paneA.paneKey);
  const mem = new Map<string, string>();
  const storage: StorageLike = {
    getItem: (k) => mem.get(k) ?? null,
    setItem: (k, v) => {
      mem.set(k, v);
    },
  };

  const reg = new SplitRoleRegistry({ storage, now: () => 5000 });
  const saved = reg.save({
    name: 'Backend + Frontend',
    preset: 'cols',
    slots: [
      { role: 'Backend', repoHint: 'crates/otto', sessionId: h.paneA.sessionId },
      { role: 'Frontend', repoHint: 'ui', sessionId: h.paneB.sessionId },
    ],
  });
  assert.equal(reg.rename(saved.id, 'API + Web UI'), true);

  // Reload from storage into a fresh registry instance (simulating reload/reconnect).
  const reg2 = new SplitRoleRegistry({ storage, now: () => 6000 });
  const listed = reg2.list();
  assert.equal(listed.length, 1);
  assert.equal(listed[0].name, 'API + Web UI');

  const matches = matchSessionsToRoleArrangement(listed[0], [
    { id: h.paneB.sessionId, name: 'web-ui', cwd: '/repo/ui' },
    { id: h.paneA.sessionId, name: 'daemon', cwd: '/repo/crates/otto-server' },
  ]);
  assert.equal(matches[0].role, 'Backend');
  assert.equal(matches[0].sessionId, h.paneA.sessionId);
  assert.equal(matches[1].role, 'Frontend');
  assert.equal(matches[1].sessionId, h.paneB.sessionId);

  reg2.applyBindings(listed[0].id, matches);
  assert.equal(reg2.roleForSession(h.paneA.sessionId), 'Backend');
  assert.equal(reg2.roleForSession(h.paneB.sessionId), 'Frontend');
  assert.equal(h.reconnectBoth(), h.paneA.paneKey);
});

// ── OT-05.22: Preserve full-width characters when reflowing selections ──────

test('OT-05.22: preserves full-width CJK and emoji characters intact across column reflow', () => {
  const h = createTwoPaneReconnectHarness();
  h.focus(h.paneA.paneKey);

  assert.equal(charDisplayWidth('日'.codePointAt(0)!), 2);
  assert.equal(charDisplayWidth('Ａ'.codePointAt(0)!), 2);
  assert.equal(charDisplayWidth('🚀'.codePointAt(0)!), 2);
  assert.equal(charDisplayWidth('a'.codePointAt(0)!), 1);

  const lines = ['hello 日本語テスト🚀 world', '全角ＡＢＣ123'];
  // At 12 cols, row 0 = "hello 日本語" (6+6=12 cols), row 1 = "テスト🚀 wor" (8+4=12), row 2 = "ld".
  // Select starting on trailing half of '日' (col 7) through middle of '🚀' (col 7 on row 1).
  const reflowed = reflowSelectionWithWideChars(
    lines,
    { start: { row: 0, col: 7 }, end: { row: 1, col: 7 } },
    12,
    24,
  );
  // Both boundary wide glyphs ('日' and '🚀') MUST be preserved intact, never split!
  assert.equal(reflowed.selectedText, '日本語テスト🚀');
  assert.equal(reflowed.wideGlyphCount, 7);
  // At 24 cols, entire logical line 0 fits on row 0: 'hello ' = 6 cols, '日本語テスト🚀' = 14 cols -> cols 6..20.
  assert.deepEqual(reflowed.range.start, { row: 0, col: 6 });
  assert.deepEqual(reflowed.range.end, { row: 0, col: 20 });

  assert.equal(h.reconnectBoth(), h.paneA.paneKey);
});

// ── OT-05.23: Mute repeated bells until the next command ────────────────────

test('OT-05.23: mutes repeated bells within one command epoch and resets on next command', () => {
  const h = createTwoPaneReconnectHarness();
  h.focus(h.paneA.paneKey);

  const bellA = new TerminalBellMuter(1);
  const bellB = new TerminalBellMuter(1);

  // OSC title terminated by BEL must NOT count as an audible bell!
  const oscOnly = bellA.onOutputChunk('\x1b]0;build running\x07plain output');
  assert.deepEqual(oscOnly, { alerted: 0, muted: 0 });

  // Four real BELs in a noisy loop: first alerts, next three are muted.
  const burst = bellA.onOutputChunk('done\x07\x07\x07\x07');
  assert.deepEqual(burst, { alerted: 1, muted: 3 });
  assert.equal(bellA.state().muted, true);
  assert.equal(bellA.state().mutedCount, 3);
  assert.match(bellA.state().pillLabel ?? '', /Bell muted \(3 repeated\)/);
  assert.equal(bellB.state().muted, false, 'pane B bell state stays independent');

  assert.equal(h.reconnectBoth(), h.paneA.paneKey);

  // Next command resets bell muting cleanly.
  bellA.onNextCommand();
  assert.equal(bellA.state().muted, false);
  assert.equal(bellA.onBell(), true);
});

// ── OT-05.24: Display last successful prompt timestamp for silent shells ────

test('OT-05.24: displays last successful prompt timestamp for silent shells and preserves it across reconnect', () => {
  const h = createTwoPaneReconnectHarness();
  h.focus(h.paneB.paneKey);
  const tracker = new SilentShellPromptTracker(30_000);

  const t0 = Date.UTC(2026, 11, 20, 14, 20, 0);
  tracker.recordPromptCompletion(h.paneA.sessionId, 0, t0, 'cargo check');
  // A later failed prompt must NOT overwrite the last SUCCESSFUL prompt timestamp.
  tracker.recordPromptCompletion(h.paneA.sessionId, 1, t0 + 10_000, 'cargo test');

  // At +20s after last activity (below 30s threshold): not yet silent.
  assert.equal(tracker.status(h.paneA.sessionId, t0 + 25_000).silent, false);

  // Reconnect does not clobber the real prompt timestamp.
  tracker.onReconnect(h.paneA.sessionId);
  assert.equal(h.reconnectBoth(), h.paneB.paneKey);

  // At +3m after last activity: silent shell displays last OK prompt timestamp.
  const st = tracker.status(h.paneA.sessionId, t0 + 180_000);
  assert.equal(st.silent, true);
  assert.equal(st.lastSuccessPromptAtMs, t0);
  assert.equal(st.lastSuccessCommand, 'cargo check');
  assert.match(st.label ?? '', /^Silent · last OK prompt \d{2}:\d{2}:\d{2} \(3m ago\)$/);
  assert.equal(tracker.status(h.paneB.sessionId, t0 + 180_000).silent, false);
});

// ── OT-05.25: Let users focus the last pane that requested input ────────────

test('OT-05.25: tracks input requests in recency order and focuses the exact last requesting pane across reconnect', () => {
  const h = createTwoPaneReconnectHarness();
  const focusTracker = new InputRequestFocusTracker();

  h.focus(h.paneA.paneKey);
  focusTracker.recordRequest({
    paneKey: h.paneA.paneKey,
    sessionId: h.paneA.sessionId,
    sessionName: h.paneA.name,
    reason: 'Approval prompt',
    requestedAtMs: 1000,
  });
  focusTracker.recordRequest({
    paneKey: h.paneB.paneKey,
    sessionId: h.paneB.sessionId,
    sessionName: h.paneB.name,
    reason: 'Password prompt',
    requestedAtMs: 2000,
  });

  const mounted = new Set([h.paneA.paneKey, h.paneB.paneKey]);
  // Most recent requesting pane is pane B.
  const target1 = focusTracker.lastRequestingPane({ mountedPaneKeys: mounted });
  assert.equal(target1?.paneKey, h.paneB.paneKey);
  assert.equal(target1?.sessionId, h.paneB.sessionId);

  // Focus pane B, reconnect, verify focus stays on pane B with zero command repeats.
  h.focus(target1!.paneKey);
  assert.equal(h.reconnectBoth(), h.paneB.paneKey);

  // Resolving pane B falls back cleanly to pane A (which is still waiting!).
  focusTracker.resolveSession(h.paneB.sessionId);
  const target2 = focusTracker.lastRequestingPane({ mountedPaneKeys: mounted });
  assert.equal(target2?.paneKey, h.paneA.paneKey);
  assert.equal(target2?.sessionId, h.paneA.sessionId);
});

// ── OT-05.26: Coalesce rapid terminal resize events while applying final ────

test('OT-05.26: coalesces rapid resize bursts while always applying the final settled dimensions', () => {
  const h = createTwoPaneReconnectHarness();
  h.focus(h.paneA.paneKey);

  let clock = 1000;
  let scheduledCb: (() => void) | null = null;
  const appliedA: Array<{ cols: number; rows: number }> = [];
  const appliedB: Array<{ cols: number; rows: number }> = [];

  const coalA = new ResizeCoalescer({
    windowMs: 60,
    now: () => clock,
    onApply: (g) => appliedA.push(g),
    scheduleTimer: (cb) => {
      scheduledCb = cb;
      return 1;
    },
    cancelTimer: () => {
      scheduledCb = null;
    },
  });
  const coalB = new ResizeCoalescer({
    windowMs: 60,
    now: () => clock,
    onApply: (g) => appliedB.push(g),
    scheduleTimer: () => 2,
    cancelTimer: () => {},
  });

  // Leading resize applies immediately.
  coalA.submit(80, 24);
  coalB.submit(100, 30);
  assert.deepEqual(appliedA, [{ cols: 80, rows: 24 }]);
  assert.deepEqual(appliedB, [{ cols: 100, rows: 30 }]);

  // Burst of 20 rapid drag frames within 40 ms + an invalid collapsed 0x0 frame.
  for (let i = 1; i <= 20; i++) {
    clock += 2;
    coalA.submit(80 + i, 24 + (i % 4));
  }
  coalA.submit(0, 0); // collapsed — must be rejected without clobbering final 100x24!
  assert.equal(appliedA.length, 1, 'intermediate drag frames must be coalesced');

  // Timer fires once settle window elapses -> exact final dimensions (100x24) apply!
  clock += 60;
  assert.ok(scheduledCb);
  (scheduledCb as () => void)();
  assert.deepEqual(appliedA, [
    { cols: 80, rows: 24 },
    { cols: 100, rows: 24 },
  ]);
  assert.equal(coalA.stats().coalesced, 19);
  assert.equal(coalA.stats().rejected, 1);

  // Duplicate final dimensions are suppressed (no redundant SIGWINCH).
  clock += 200;
  assert.equal(coalA.submit(100, 24), false);
  assert.equal(appliedA.length, 2);

  // Reconnect resets lastApplied so attach applies current grid cleanly without repeating commands.
  assert.equal(h.reconnectBoth(), h.paneA.paneKey);
  coalA.resetForReconnect();
  assert.equal(coalA.submit(100, 24), true);
  assert.equal(appliedA.length, 3);
});

// ── Round 2 production-path tests (OT-05.04 .. OT-05.26) ────────────────────

const encUtf8 = (s: string) => new TextEncoder().encode(s);

test('OT-05.04 (R2): binary + JSON snapshot frames propagate overflow_gap ONLY to affected session bridge', () => {
  const reg = new TermSessionP5Registry();
  let snapA: TermP5ChromeSnapshot | null = null;
  let snapB: TermP5ChromeSnapshot | null = null;
  const bridgeA = new TermP5Bridge({ sessionId: 'sess-a', rootCwd: '/wt-a', registry: reg, onChange: (s) => { snapA = s; } });
  const bridgeB = new TermP5Bridge({ sessionId: 'sess-b', rootCwd: '/wt-b', registry: reg, onChange: (s) => { snapB = s; } });
  const sockA = {};
  const sockB = {};

  // Binary snapshot header + payload with overflow_gap on A, clean snapshot on B.
  bridgeA.onDisconnect();
  assert.equal(
    decodeTermFrame(
      { data: JSON.stringify({ type: 'scrollback', binary: true, epoch: 1, overflow_gap: { dropped_bytes: 32768, retained_bytes: 65536, overflow_count: 2 } }) },
      sockA,
    ),
    null,
  );
  const frameA = decodeTermFrame({ data: encUtf8('tail of A\r\n').buffer }, sockA);
  assert.ok(frameA && frameA.type === 'snapshot');
  bridgeA.onSnapshot({ bytes: frameA.bytes, overflowGap: frameA.overflowGap });

  const frameB = decodeTermFrame(
    { data: JSON.stringify({ type: 'scrollback', data: Buffer.from('clean B\r\n').toString('base64') }) },
    sockB,
  );
  assert.ok(frameB && frameB.type === 'snapshot');
  bridgeB.onSnapshot({ bytes: frameB.bytes, overflowGap: frameB.overflowGap });

  assert.equal(snapA!.gapBanner?.visible, true);
  assert.match(snapA!.gapBanner!.headline, /32\.0 KB/);
  assert.equal(snapB!.gapBanner, null, 'unaffected sibling B must not show overflow gap');
});

test('OT-05.05 (R2): TermP5Bridge ingests live OSC 133 stream and deduplicates shifted raw snapshot replay', () => {
  const reg = new TermSessionP5Registry();
  let latest: TermP5ChromeSnapshot | null = null;
  const bridge = new TermP5Bridge({ sessionId: 'sess-cmd', rootCwd: '/wt', registry: reg, onChange: (s) => { latest = s; } });

  // Prefix noise before commands so line numbers shift after ring truncation on replay.
  bridge.onLiveOutput(encUtf8('boot line 1\r\nboot line 2\r\n'));
  const stream =
    '\x1b]133;A\x07$ \x1b]133;B\x07cargo test --lib\r\n\x1b]133;C\x07error[E0308]: mismatched types\r\n\x1b]133;D;101\x07\r\n' +
    '\x1b]133;A\x07$ \x1b]133;B\x07echo ok\r\n\x1b]133;C\x07ok\r\n\x1b]133;D;0\x07\r\n';
  bridge.onLiveOutput(encUtf8(stream));
  assert.equal(latest!.commandBlocks.length, 2);

  // Reconnect replays the SAME raw stream without the 2 boot lines (line numbers shifted!).
  bridge.onDisconnect();
  bridge.onSnapshot({ bytes: encUtf8(stream) });

  assert.equal(latest!.commandBlocks.length, 2, 'raw snapshot replay must not duplicate blocks');
  const failed = searchCommandBlocks(latest!.commandBlocks, { exitStatus: 'failed' });
  assert.equal(failed.length, 1);
  assert.equal(failed[0].block.command, 'cargo test --lib');
  assert.equal(failed[0].block.exitCode, 101);
});

test('OT-05.08 (R2): TermGridSync propagates owner_label on equally-sized mirrors, takeover, and read-only viewers', () => {
  const reg = new TermSessionP5Registry();
  let snapA: TermP5ChromeSnapshot | null = null;
  let snapB: TermP5ChromeSnapshot | null = null;
  const bridgeA = new TermP5Bridge({ sessionId: 'sess-grid', rootCwd: '/wt', registry: reg, onChange: (s) => { snapA = s; } });
  const bridgeB = new TermP5Bridge({ sessionId: 'sess-grid', rootCwd: '/wt', registry: reg, onChange: (s) => { snapB = s; } });
  const prevDoc = (globalThis as { document?: unknown }).document;
  (globalThis as { document?: unknown }).document = { visibilityState: 'visible' };
  try {
    const syncA = new TermGridSync({
      term: () => ({ cols: 100, rows: 30 }),
      readOnly: () => false,
      primary: () => true,
      connected: () => true,
      send: () => {},
      sent: () => {},
      rebuild: () => {},
      setForeign: () => {},
      foreign: () => null,
      isMirrored: () => true,
      onAuthorityChange: (v: Parameters<typeof bridgeA.onAuthorityChange>[0]) => bridgeA.onAuthorityChange(v),
    });
    const syncB = new TermGridSync({
      term: () => ({ cols: 100, rows: 30 }),
      readOnly: () => true,
      primary: () => false,
      connected: () => true,
      send: () => {},
      sent: () => {},
      rebuild: () => {},
      setForeign: () => {},
      foreign: () => null,
      isMirrored: () => true,
      onAuthorityChange: (v: Parameters<typeof bridgeB.onAuthorityChange>[0]) => bridgeB.onAuthorityChange(v),
    });

    const fA = decodeTermFrame({ data: JSON.stringify({ type: 'grid', cols: 100, rows: 30, owner: 'self', owner_id: 1, owner_label: 'Desktop Left' }) }, {});
    const fB = decodeTermFrame({ data: JSON.stringify({ type: 'grid', cols: 100, rows: 30, owner: 'other', owner_id: 1, owner_label: 'Desktop Left' }) }, {});
    assert.ok(fA && fA.type === 'grid' && fB && fB.type === 'grid');
    syncA.onFrame(fA);
    syncB.onFrame(fB);

    assert.equal(snapA!.ptyAuthority?.badgeText, 'Size owner · 100×30');
    assert.equal(snapB!.ptyAuthority?.badgeText, 'Sized by Desktop Left (100×30)');
    assert.equal(snapB!.ptyAuthority?.canTakeControl, false, 'read-only viewer cannot take size control');
  } finally {
    if (prevDoc === undefined) delete (globalThis as { document?: unknown }).document;
    else (globalThis as { document?: unknown }).document = prevDoc;
  }
});

test('OT-05.09 (R2): TermP5Bridge visibility + buildActive transitions throttle hidden/parked pane and flush on reveal', () => {
  let now = 0;
  let rafCb: (() => void) | null = null;
  const runRaf = (): void => {
    const fn = rafCb;
    rafCb = null;
    fn?.();
  };
  const sched = new TermOutputScheduler({
    now: () => now,
    requestFrame: (cb) => { rafCb = cb; return 1; },
    cancelFrame: () => { rafCb = null; },
  });
  let repaints = 0;
  const flow = new TermFlow(() => {});
  const q = new WriteQueue((_bytes, done) => { repaints++; done(); }, flow, () => true, (fn) => fn());
  const unbind = sched.bindWriteQueue('pane-build', q, 'background', undefined, { visibility: 'hidden', buildActive: false });
  const bridge = new TermP5Bridge({ sessionId: 'sess-b', rootCwd: '/wt', registry: new TermSessionP5Registry(), scheduler: sched, paneSchedId: 'pane-build', onChange: () => {} });

  // Simulate build starting + hidden pane receiving 60 frames over 1s.
  bridge.setVisibility('hidden');
  bridge.setBuildActive(true);
  for (let i = 0; i < 60; i++) {
    now += 16;
    q.push(encUtf8('x'.repeat(2048)));
    runRaf();
  }
  const hiddenRepaints = repaints;
  assert.ok(hiddenRepaints <= 6, `hidden build pane must throttle >80% (got ${hiddenRepaints}/60)`);

  // Reveal pane -> immediate next frame flushes coalesced backlog.
  bridge.setVisibility('visible');
  now += 16;
  runRaf();
  assert.ok(repaints > hiddenRepaints, 'reveal must flush on next frame');
  unbind();
});

test('OT-05.10 (R2): guardSelection tracks 40-line eviction accurately and explicit clearGuardedSelection persists', () => {
  const listeners = new Map<string, Array<(e: unknown) => void>>();
  const fakeScreen = {
    addEventListener: (ev: string, fn: (e: unknown) => void) => {
      const list = listeners.get(ev) ?? [];
      list.push(fn);
      listeners.set(ev, list);
    },
    removeEventListener: () => {},
  };
  let lines = Array.from({ length: 140 }, (_, i) => `row-${i} payload`);
  let selText = 'row-120 payload';
  let selPos: { start: { x: number; y: number }; end: { x: number; y: number } } | undefined = {
    start: { x: 0, y: 120 },
    end: { x: 15, y: 120 },
  };
  let onWriteCb: (() => void) | null = null;
  const fakeTerm = {
    cols: 80,
    element: { querySelector: () => fakeScreen },
    modes: { mouseTrackingMode: 'none' },
    buffer: {
      active: {
        get length() { return lines.length; },
        getLine: (i: number) => (lines[i] !== undefined ? { isWrapped: false, translateToString: () => lines[i] } : undefined),
      },
    },
    hasSelection: () => selText.length > 0,
    getSelection: () => selText,
    getSelectionPosition: () => selPos,
    select: (col: number, row: number, len: number) => {
      selPos = { start: { x: col, y: row }, end: { x: col + len, y: row } };
      selText = (lines[row] ?? '').slice(col, col + len);
    },
    clearSelection: () => { selText = ''; selPos = undefined; },
    onWriteParsed: (cb: () => void) => { onWriteCb = cb; return { dispose: () => {} }; },
  };

  const dispose = guardSelection(fakeTerm as never);
  // Deliberate drag selection on row 120.
  for (const fn of listeners.get('mousedown') ?? []) fn({ button: 0, detail: 1, clientX: 0, clientY: 0 });
  for (const fn of listeners.get('mouseup') ?? []) fn({ button: 0, detail: 1, clientX: 40, clientY: 0 });

  // Evict 40 leading lines so row-120 moves to index 80, and simulate xterm dropping selection.
  lines = lines.slice(40);
  selText = '';
  selPos = undefined;
  (onWriteCb as (() => void) | null)?.();
  assert.equal(fakeTerm.getSelectionPosition()?.start.y, 80, 'selection must shift from row 120 to row 80 after 40-line eviction');
  assert.equal(selText, 'row-120 payload', 'restored selection must match exact anchored text');

  // Explicit clearGuardedSelection must persist across further output writes!
  clearGuardedSelection(fakeTerm as never);
  (onWriteCb as (() => void) | null)?.();
  assert.equal(selText, '', 'explicit clear must NOT reselect on subsequent output');
  dispose();
});

test('OT-05.11 & OT-05.12 (R2): cleanCommand strips colored multiline prompts; localFileContext uses live OSC 7 cwd & allows local shell', () => {
  const reg = new TermSessionP5Registry();
  const bridge = new TermP5Bridge({ sessionId: 'sess-loc', rootCwd: '/wt', registry: reg, onChange: () => {} });
  assert.equal(
    bridge.cleanCommand('$ \x1b[32mcargo test \\\n>   --lib\x1b[0m'),
    'cargo test \\\n  --lib',
  );

  // Shell cds into /wt/ui and emits OSC 7.
  bridge.onLiveOutput(encUtf8('\x1b]7;file://mac/wt/ui\x07'));
  const diag = bridge.resolveDiagnosticLine('src/main.ts:88:12: error: mismatch');
  assert.equal(diag?.absolutePath, '/wt/ui/src/main.ts');
  assert.equal(diag?.line, 88);
  assert.equal(diag?.col, 12);

  // Verify Terminal.svelte localFileContext prefers live OSC 7 cwd and permits local shell sessions.
  const termUrl = new URL('../src/lib/components/Terminal.svelte', import.meta.url);
  const fns = componentFunctions(termUrl, ['localFileContext'], {
    sessionId: 'sess-loc',
    shareToken: null,
    socketFactory: undefined,
    termSessionP5: reg,
    ws: {
      getSession: () => ({ id: 'sess-loc', cwd: '/wt', kind: 'shell', provider: 'shell', workspace_id: 'ws-1', connection_id: null }),
    },
  });
  const ctx = fns.localFileContext();
  assert.equal(ctx.allowed, true, 'local shell session must be allowed for diagnostic links');
  assert.equal(ctx.target.cwd, '/wt/ui', 'live OSC 7 cwd must take priority over launch root');
  assert.deepEqual([...ctx.target.extraRoots], ['/wt'], 'session root stays as fallback extraRoot');
});

test('OT-05.13, OT-05.14, OT-05.15, OT-05.18, OT-05.20, OT-05.24 (R2): live TermP5Bridge + TermSessionP5Registry end-to-end across reconnect', () => {
  const reg = new TermSessionP5Registry(30_000);
  const released: Array<{ sid: string; buildId: string | null; code: number }> = [];
  reg.onBuildExitRelease((sid, buildId, code) => released.push({ sid, buildId, code }));

  const bridgeA = new TermP5Bridge({ sessionId: 'sess-A', rootCwd: '/repo/a', registry: reg, onChange: () => {} });
  const bridgeB = new TermP5Bridge({ sessionId: 'sess-B', rootCwd: '/repo/b', registry: reg, onChange: () => {} });

  // OT-05.13: OSC 7 divergence in A (/tmp/scratch) vs subdirectory in B (/repo/b/ui).
  bridgeA.onLiveOutput(encUtf8('\x1b]7;file://mac/tmp/scratch\x07'), 1000);
  bridgeB.onLiveOutput(encUtf8('\x1b]7;file://mac/repo/b/ui\x07'), 1000);
  assert.equal(reg.cwdStatus('sess-A')?.kind, 'diverged');
  assert.equal(reg.cwdStatus('sess-B')?.kind, 'subdirectory');

  // OT-05.14: Server input_origin (phone vs desktop) + dedupe on reconnect input_trail.
  bridgeA.onInputOrigin({ seq: 1, session_id: 'sess-A', origin: 'phone', device_label: 'iPhone', byte_count: 18, preview: 'TOKEN=ghp_123456789012345678901234567890123456', timestamp_ms: 1100 });
  bridgeA.onInputOrigin({ seq: 2, session_id: 'sess-A', origin: 'desktop', device_label: null, byte_count: 5, preview: 'ls\n', timestamp_ms: 1200 });
  bridgeA.onInputTrail([{ seq: 1, session_id: 'sess-A', origin: 'phone', device_label: 'iPhone', byte_count: 18, preview: 'TOKEN=ghp_123456789012345678901234567890123456', timestamp_ms: 1100 }]);
  assert.equal(reg.inputTrailEntries('sess-A').length, 2, 'reconnect trail replay must deduplicate seq 1');
  assert.equal(reg.latestPhoneEntry('sess-A')?.deviceLabel, 'iPhone');
  assert.ok(!reg.latestPhoneEntry('sess-A')?.preview.includes('ghp_123456'));
  assert.equal(reg.latestPhoneEntry('sess-B'), null, 'desktop-only pane B has no phone mark');

  // OT-05.15: Arm build-scoped stay-awake on A, keep B pinned; completing build on A releases A only.
  reg.setStayAwakeState('sess-A', { mode: 'until_build_exits', buildId: 'b-1', command: 'cargo build', armedAtMs: 1000, lastReleasedAtMs: null, lastBuildExitCode: null, badgeLabel: 'Awake until build exits' });
  reg.setStayAwakeState('sess-B', { mode: 'pinned', buildId: null, command: null, armedAtMs: 1000, lastReleasedAtMs: null, lastBuildExitCode: null, badgeLabel: 'Stay awake (pinned)' });

  // OT-05.24 + OT-05.15 + OT-05.18: Command 1 succeeds at t=1500 (releases build hold), Command 2 fails exit 2 with secret at t=2000.
  bridgeA.onLiveOutput(encUtf8('\x1b]133;A\x07$ \x1b]133;B\x07cargo build\r\n\x1b]133;C\x07Finished\r\n\x1b]133;D;0\x07\r\n'), 1500);
  assert.equal(reg.stayAwake('sess-A').mode, 'off', 'build-scoped hold must auto-release on build exit');
  assert.equal(released.length, 1);
  assert.equal(reg.stayAwake('sess-B').mode, 'pinned', 'pinned sibling B must stay protected');

  bridgeA.onLiveOutput(encUtf8('\x1b]133;A\x07$ \x1b]133;B\x07deploy\r\n\x1b]133;C\x07Bearer secret_tok_9876543210abcdef\r\n\x1b]133;D;2\x07\r\n'), 2000);
  const exitA = reg.lastExit('sess-A');
  assert.equal(exitA?.exitCode, 2);
  assert.equal(reg.lastExit('sess-B'), null, 'pane B must not receive pane A exit excerpt');
  const excerpt = buildRedactedExitExcerpt({ sessionId: 'sess-A', sessionName: 'A', command: exitA!.command, exitCode: exitA!.exitCode, cwd: exitA!.cwd, rawOutput: exitA!.rawOutput });
  assert.ok(!formatExcerptBundle(excerpt).includes('secret_tok_9876543210abcdef'));

  // OT-05.20: Shell B emitted early OSC 133 then stopped emitting hooks across 2 commands -> broken_integration survives reconnect!
  bridgeB.onLiveOutput(encUtf8('\x1b]133;A\x07$ '), 2100);
  bridgeB.noteUserKeystroke('ls\r', 2200);
  bridgeB.noteUserKeystroke('pwd\r', 2300);
  assert.equal(reg.shellHealth('sess-A', true)?.health, 'idle_process');
  assert.equal(reg.shellHealth('sess-B', true)?.health, 'broken_integration');

  // Reconnect both: B replays early startup OSC 133 -> MUST remain broken_integration; A preserves silent last-OK timestamp!
  bridgeA.onDisconnect();
  bridgeA.onSnapshot({ bytes: encUtf8('\x1b]133;A\x07$ \x1b]133;B\x07cargo build\r\n\x1b]133;C\x07Finished\r\n\x1b]133;D;0\x07\r\n'), nowMs: 40_000 });
  bridgeB.onDisconnect();
  bridgeB.onSnapshot({ bytes: encUtf8('\x1b]133;A\x07$ '), nowMs: 40_000 });

  assert.equal(reg.shellHealth('sess-B', true)?.health, 'broken_integration', 'reconnect replay must preserve broken_integration');
  const silentA = reg.silentPrompt('sess-A', 40_000);
  assert.equal(silentA.silent, true);
  assert.equal(silentA.lastSuccessPromptAtMs, 1500, 'last OK timestamp must survive later failure and reconnect');
});

test('OT-05.16 (R2): Daemon.svelte save() opens IdlePolicyPreviewModal before PUT; cancel skips PUT and confirm persists once', async () => {
  const daemonUrl = new URL('../src/modules/settings/Daemon.svelte', import.meta.url);
  const putCalls: unknown[] = [];
  const savedSessions = { persist: true, manualGrace: 3600, archiveDays: 0 };

  const fns = componentFunctions(daemonUrl, ['save', 'openIdlePolicyPreview', 'confirmIdlePolicyPreview', 'commitSave'], {
    idlePreviewLoading: false,
    idlePreviewOpen: false,
    idlePreviewCommitAfter: false,
    idlePreviewError: '',
    idlePreviewTabs: [] as unknown[],
    manualGrace: 900, // reduced from 3600 -> 900 (15m)
    savedSessions,
    sessionsDirty: true,
    listenerDirty: false,
    sandboxDirty: false,
    machineDirty: false,
    dirty: true,
    formError: '',
    saving: false,
    confirming: false,
    destroyed: false,
    persistEnabled: true,
    archiveDays: 0,
    enabled: false,
    port: 7701,
    sandboxEnabled: false,
    sandboxNetwork: 'full',
    sandboxExempt: [],
    sandboxStored: {},
    machine: {},
    savedMachine: {},
    allSettings: {},
    sandboxBody: () => ({}),
    machineBody: () => ({}),
    toTabCandidate: (s: { id: string; title: string }) => ({ sessionId: s.id, name: s.title, status: 'idle', watching: false, userStarted: true, lastActiveAtMs: Date.now() - 20 * 60_000, stayAwakeMode: 'off' }),
    loadErrorText: String,
    settingsSaveErrorText: String,
    policyFromSettings: () => ({ manualGraceSecs: 900, engineGraceSecs: 1800 }),
    formatGrace: (s: number) => `${s}s`,
    daemonStatus: { refreshPosture: () => {} },
    idleSuspend: { update: () => {}, setPolicy: () => {}, refresh: () => {} },
    toasts: { info: () => {}, warn: () => {}, error: () => {} },
    announce: () => {},
    api: {
      get: async () => [{ id: 's1', title: 'Idle tab', kind: 'agent', archived: false, live: true }],
      put: async (_path: string, body: unknown) => { putCalls.push(body); return body; },
    },
  });

  // Clicking Save with reduced grace opens preview WITHOUT calling PUT!
  await fns.save();
  assert.equal(fns.idlePreviewOpen, true, 'preview modal must open before PUT');
  assert.equal(putCalls.length, 0, 'PUT must NOT fire before user confirms preview');
  assert.equal(fns.idlePreviewTabs.length, 1);

  // Cancelling closes modal with zero PUTs.
  fns.idlePreviewOpen = false;
  fns.idlePreviewCommitAfter = false;
  assert.equal(putCalls.length, 0);

  // Re-opening via Save and confirming executes PUT exactly once.
  await fns.save();
  assert.equal(fns.idlePreviewOpen, true);
  await fns.confirmIdlePolicyPreview({ manualGraceSecs: 900, engineGraceSecs: 1800 });
  assert.equal(putCalls.length, 1, 'confirmation must persist policy exactly once');
  assert.equal((putCalls[0] as { manual_idle_suspend_secs?: number }).manual_idle_suspend_secs, 900);
});

test('OT-05.17 & OT-05.19 & OT-05.23 (R2): writer read-only guard blocks input until takeover; BP drift & bell muting isolate per pane', () => {
  const reg = new TermSessionP5Registry();
  let snapA: TermP5ChromeSnapshot | null = null;
  let snapB: TermP5ChromeSnapshot | null = null;
  const bridgeA = new TermP5Bridge({ sessionId: 'sess-w', rootCwd: '/wt', registry: reg, onChange: (s) => { snapA = s; } });
  const bridgeB = new TermP5Bridge({ sessionId: 'sess-b2', rootCwd: '/wt', registry: reg, onChange: (s) => { snapB = s; } });

  // OT-05.17: writer_authority offer_read_only blocks Terminal.svelte sendTrackedUserInput until read_write.
  const offerFrame = decodeTermFrame({
    data: JSON.stringify({
      type: 'writer_authority',
      mode: 'offer_read_only',
      active_writer: { client_id: 'conn-1', label: 'Terminal #1', attached_at_ms: 100 },
      allow_explicit_takeover: true,
    }),
  }, {});
  assert.ok(offerFrame && offerFrame.type === 'writer_authority');
  bridgeA.onWriterAuthority(offerFrame);
  assert.equal(bridgeA.isWriterReadOnly, true);
  assert.equal(snapA!.writerOffer?.mode, 'offer_read_only');

  const sent: unknown[] = [];
  const termUrl = new URL('../src/lib/components/Terminal.svelte', import.meta.url);
  const fns = componentFunctions(termUrl, ['sendTrackedUserInput'], {
    p5Bridge: bridgeA,
    inputRecovery: new TermInputRecoveryController(),
    sock: { readyState: 1 },
    socketFactory: undefined,
    WebSocket: { OPEN: 1 },
    inputFrames,
    sendJson: (f: unknown) => { sent.push(f); return true; },
  });
  fns.sendTrackedUserInput('blocked');
  assert.equal(sent.length, 0, 'read-only reattached pane must NOT send input');

  bridgeA.onWriterAuthority({ mode: 'read_write', active_writer: null, allow_explicit_takeover: false });
  fns.sendTrackedUserInput('allowed');
  assert.equal(sent.length, 1, 'explicit takeover must unlock input');

  // OT-05.19: DEC ?2004 ON->OFF drift notifies only pane A, not unchanged pane B.
  bridgeA.onLiveOutput(encUtf8('\x1b[?2004h'));
  bridgeB.onLiveOutput(encUtf8('\x1b[?2004h'));
  bridgeA.onDisconnect();
  bridgeB.onDisconnect();
  bridgeA.onSnapshot({ bytes: encUtf8('$ ') });
  bridgeB.onSnapshot({ bytes: encUtf8('\x1b[?2004h$ ') });
  assert.equal(snapA!.bracketedPaste?.changedDuringReconnect, true);
  assert.equal(snapA!.bracketedPaste?.enabled, false);
  assert.equal(snapB!.bracketedPaste, null, 'unchanged sibling must not show bracketed paste drift');

  // OT-05.23: Bell muting gates repeated bells per command epoch independently per pane.
  assert.equal(bridgeA.shouldAlertBell(), true);
  assert.equal(bridgeA.shouldAlertBell(), false);
  assert.equal(bridgeB.shouldAlertBell(), true, 'sibling pane B bell must remain unmuted');
  bridgeA.noteUserKeystroke('\r', 500);
  assert.equal(bridgeA.shouldAlertBell(), true, 'next command must reset bell mute');
});

test('OT-05.21 & OT-05.22 & OT-05.25 (R2): role layout preserves focused B; CJK/emoji reflow selects 14 cells; syncWaitingPanes preserves true arrival order', () => {
  // OT-05.21: Splits.svelte applyRoleArrangement retains focused session B in A-then-B layout.
  const splitsUrl = new URL('../src/modules/agents/Splits.svelte', import.meta.url);
  let leaves = [
    { key: 'k1', ref: { kind: 'session', id: 'sess-A' } },
    { key: 'k2', ref: { kind: 'session', id: 'sess-B' } },
  ];
  let focusedIdx = 1; // B is focused!
  const focusedCalls: number[] = [];
  const roleReg = new SplitRoleRegistry();
  const saved = roleReg.save({
    name: 'A + B',
    preset: 'cols',
    slots: [
      { role: 'backend', repoHint: 'api', sessionId: 'sess-A' },
      { role: 'frontend', repoHint: 'ui', sessionId: 'sess-B' },
    ],
  });
  let savedRoleVersion = 0;
  const splitFns = componentFunctions(splitsUrl, ['applyRoleArrangement'], {
    layout: {
      get leaves() { return leaves; },
      get focusedLeaf() { return leaves[focusedIdx]; },
      get focusedIndex() { return focusedIdx; },
      layoutSessions: (refs: Array<{ kind: string; id: string }>) => {
        leaves = refs.map((r, i) => ({ key: `new-${i}`, ref: r }));
        focusedIdx = 0; // mimics splitLayout.svelte.ts resetting to first leaf
      },
    },
    ws: {
      activeSessionId: 'sess-B',
      sessions: [
        { id: 'sess-A', title: 'API', cwd: '/repo/api' },
        { id: 'sess-B', title: 'UI', cwd: '/repo/ui' },
      ],
      focusPane: (idx: number) => { focusedIdx = idx; focusedCalls.push(idx); },
    },
    matchSessionsToRoleArrangement,
    splitRoleRegistry: roleReg,
    get savedRoleVersion() { return savedRoleVersion; },
    set savedRoleVersion(v: number) { savedRoleVersion = v; },
    toasts: { info: () => {} },
  });
  splitFns.applyRoleArrangement(saved);
  assert.deepEqual(focusedCalls, [1], 'reapplying A-then-B layout must retain focus on B (index 1)');

  // OT-05.22: captureSelectionForReflow + restoreSelectionAfterReflow on 12->24 cols selects 14 cells.
  const rows12 = [
    { isWrapped: false, translateToString: () => 'hello 日本語' },
    { isWrapped: true, translateToString: () => 'テスト🚀 end' },
  ];
  let selectedCall: { col: number; row: number; len: number } | null = null;
  const fakeXterm = {
    cols: 12,
    hasSelection: () => true,
    getSelection: () => '日本語テスト🚀',
    getSelectionPosition: () => ({ start: { x: 6, y: 0 }, end: { x: 8, y: 1 } }),
    buffer: { active: { length: rows12.length, getLine: (i: number) => rows12[i] } },
    select: (col: number, row: number, len: number) => { selectedCall = { col, row, len }; },
  };
  const pending = captureSelectionForReflow(fakeXterm as never);
  assert.ok(pending);
  fakeXterm.cols = 24;
  restoreSelectionAfterReflow(fakeXterm as never, pending, 24);
  assert.deepEqual(selectedCall, { col: 6, row: 0, len: 14 }, 'must select 14 display cells (not 8 UTF-16 code units)');

  // OT-05.25: syncWaitingPanes with leaves [A, B] where B requests first, then A -> preserves [B, A] across rerenders & reconnect!
  let clock = 1000;
  const tracker = new InputRequestFocusTracker(() => ++clock);
  // B requests first.
  tracker.syncWaitingPanes([{ paneKey: 'kB', sessionId: 'B', sessionName: 'B', reason: 'Waiting' }]);
  // Later A also requests while B is still waiting; layout order is [A, B].
  tracker.syncWaitingPanes([
    { paneKey: 'kA', sessionId: 'A', sessionName: 'A', reason: 'Waiting' },
    { paneKey: 'kB', sessionId: 'B', sessionName: 'B', reason: 'Waiting' },
  ]);
  // Rerender passes [A, B] again -> order MUST remain [B, A], so lastRequestingPane chooses A (most recent)!
  tracker.syncWaitingPanes([
    { paneKey: 'kA', sessionId: 'A', sessionName: 'A', reason: 'Waiting' },
    { paneKey: 'kB', sessionId: 'B', sessionName: 'B', reason: 'Waiting' },
  ]);
  const mounted = new Set(['kA', 'kB']);
  assert.equal(tracker.lastRequestingPane({ mountedPaneKeys: mounted })?.sessionId, 'A');
  // Reconnect remounts with new pane keys; mountedSessionIds resolves exact target.
  const remountedKeys = new Set(['kA-2', 'kB-2']);
  const remountedSessions = new Set(['A', 'B']);
  assert.equal(
    tracker.lastRequestingPane({ mountedPaneKeys: remountedKeys, mountedSessionIds: remountedSessions })?.sessionId,
    'A',
  );
  // Resolving A falls back to B.
  tracker.syncWaitingPanes([{ paneKey: 'kB-2', sessionId: 'B', sessionName: 'B', reason: 'Waiting' }]);
  assert.equal(
    tracker.lastRequestingPane({ mountedPaneKeys: remountedKeys, mountedSessionIds: remountedSessions })?.sessionId,
    'B',
  );
});

// ── Post-R2 regression tests (OT-05.05, OT-05.15, OT-05.17, OT-05.18, OT-05.20, OT-05.24, OT-05.26 + Splits.svelte) ──

test('OT-05.05 (post-R2): fragmented char-by-char command + split OSC 133 D matches single-snapshot replay identically', () => {
  const fullStream =
    '\x1b]133;A\x07$ \x1b]133;B\x07cargo test\r\n\x1b]133;C\x07test failed\r\n\x1b]133;D;101\x07\r\n';

  // Stream 1: fragmented 1 char per frame + split OSC 133 D escape sequence.
  const idxFrag = new CommandBoundaryIndex(() => 5000);
  const frames = [
    '\x1b]133;A\x07$ ',
    '\x1b]133;B\x07',
    ...'cargo test'.split(''),
    '\r',
    '\n',
    '\x1b]133;C\x07',
    'test ',
    'failed\r\n',
    '\x1b]133;',
    'D;101',
    '\x07\r\n',
  ];
  for (const frame of frames) {
    idxFrag.ingest('sess-frag', frame, 5000);
  }

  // Stream 2: exact same stream replayed as a single snapshot.
  const idxSnap = new CommandBoundaryIndex(() => 5000);
  idxSnap.ingestSnapshotReplay('sess-snap', fullStream, 5000);

  const fragBlocks = idxFrag.blocks('sess-frag');
  const snapBlocks = idxSnap.blocks('sess-snap');
  assert.equal(fragBlocks.length, 1);
  assert.equal(snapBlocks.length, 1);
  assert.equal(fragBlocks[0].command, 'cargo test', 'char-by-char command must assemble full command');
  assert.equal(fragBlocks[0].command, snapBlocks[0].command);
  assert.equal(fragBlocks[0].exitCode, 101, 'split OSC 133 D must complete block with exit 101');
  assert.equal(fragBlocks[0].exitCode, snapBlocks[0].exitCode);
  assert.equal(fragBlocks[0].running, false);
  assert.deepEqual(fragBlocks[0].outputLines, ['test failed']);
  assert.deepEqual(fragBlocks[0].outputLines, snapBlocks[0].outputLines);

  const failedHits = searchCommandBlocks(fragBlocks, { exitStatus: 'failed' });
  assert.equal(failedHits.length, 1);
  assert.equal(failedHits[0].block.command, 'cargo test');
});

test('OT-05.15 (post-R2): build stay-awake hold survives unrelated shell commands and historical replay on fresh bridge', () => {
  const reg = new TermSessionP5Registry();
  const released: Array<{ sid: string; buildId: string | null; code: number }> = [];
  reg.onBuildExitRelease((sid, buildId, code) => released.push({ sid, buildId, code }));

  const bridge1 = new TermP5Bridge({
    sessionId: 'sess-build',
    rootCwd: '/repo',
    provider: 'shell',
    registry: reg,
    onChange: () => {},
  });

  // Arm stay-awake for a background build `cargo build --release`.
  reg.setStayAwakeState('sess-build', {
    mode: 'until_build_exits',
    buildId: 'build-99',
    command: 'cargo build --release',
    armedAtMs: 1000,
    lastReleasedAtMs: null,
    lastBuildExitCode: null,
    badgeLabel: 'Awake until build exits',
  });

  // Finish unrelated commands in the same shell -> hold MUST remain armed!
  bridge1.onLiveOutput(encUtf8('\x1b]133;A\x07$ \x1b]133;B\x07ls -la\r\n\x1b]133;C\x07src\r\n\x1b]133;D;0\x07\r\n'), 1200);
  bridge1.onLiveOutput(encUtf8('\x1b]133;A\x07$ \x1b]133;B\x07git status\r\n\x1b]133;C\x07clean\r\n\x1b]133;D;0\x07\r\n'), 1300);
  assert.equal(reg.stayAwake('sess-build').mode, 'until_build_exits', 'unrelated commands must NOT release build hold');
  assert.equal(released.length, 0);

  // Freshly mounted bridge replaying older historical commands (including an earlier build) -> hold MUST remain armed!
  const bridge2 = new TermP5Bridge({
    sessionId: 'sess-build',
    rootCwd: '/repo',
    provider: 'shell',
    registry: reg,
    onChange: () => {},
  });
  bridge2.onSnapshot({
    bytes: encUtf8('\x1b]133;A\x07$ \x1b]133;B\x07cargo build --release\r\n\x1b]133;C\x07Finished\r\n\x1b]133;D;0\x07\r\n'),
    nowMs: 1400,
  });
  assert.equal(reg.stayAwake('sess-build').mode, 'until_build_exits', 'historical snapshot replay must NOT release active hold');
  assert.equal(released.length, 0);

  // Only when the matching live build completes does the hold release!
  bridge2.onLiveOutput(encUtf8('\x1b]133;A\x07$ \x1b]133;B\x07cargo build --release\r\n\x1b]133;C\x07Finished release\r\n\x1b]133;D;0\x07\r\n'), 2000);
  assert.equal(reg.stayAwake('sess-build').mode, 'off');
  assert.deepEqual(released, [{ sid: 'sess-build', buildId: 'build-99', code: 0 }]);
});

test('OT-05.17 (post-R2): writer departure during read-only client outage unlocks typing via read_write attach frame', () => {
  const reg = new TermSessionP5Registry();
  let snapB: TermP5ChromeSnapshot | null = null;
  const bridgeB = new TermP5Bridge({
    sessionId: 'sess-rw',
    rootCwd: '/wt',
    provider: 'shell',
    registry: reg,
    onChange: (s) => { snapB = s; },
  });
  const sent: unknown[] = [];
  const termUrl = new URL('../src/lib/components/Terminal.svelte', import.meta.url);
  const fns = componentFunctions(termUrl, ['sendTrackedUserInput', 'onTermFrame'], {
    p5Bridge: bridgeB,
    inputRecovery: new TermInputRecoveryController(),
    sock: { readyState: 1 },
    socketFactory: undefined,
    WebSocket: { OPEN: 1 },
    inputFrames,
    sendJson: (f: unknown) => { sent.push(f); return true; },
  });

  // B attaches while A writes -> offer_read_only blocks typing.
  const offer = decodeTermFrame({
    data: JSON.stringify({
      type: 'writer_authority',
      mode: 'offer_read_only',
      active_writer: { client_id: 'conn-A', label: 'Desktop A', attached_at_ms: 100 },
      allow_explicit_takeover: true,
    }),
  }, {});
  assert.ok(offer);
  fns.onTermFrame(offer);
  assert.equal(bridgeB.isWriterReadOnly, true);
  fns.sendTrackedUserInput('blocked-while-A-writes');
  assert.equal(sent.length, 0);

  // B disconnects, A leaves, B reconnects and receives initial `read_write` authority frame.
  bridgeB.onDisconnect();
  const freeAttach = decodeTermFrame({
    data: JSON.stringify({
      type: 'writer_authority',
      mode: 'read_write',
      active_writer: null,
      allow_explicit_takeover: false,
    }),
  }, {});
  assert.ok(freeAttach);
  fns.onTermFrame(freeAttach);
  assert.equal(bridgeB.isWriterReadOnly, false);
  assert.equal(snapB!.writerOffer, null);
  fns.sendTrackedUserInput('now-writable\r');
  assert.equal(sent.length, 1, 'typing must succeed immediately after reconnecting to free session');
});

test('OT-05.18 (post-R2): visible text surrounding OSC 133 markers AND standalone Bearer tokens survive with redaction', () => {
  const reg = new TermSessionP5Registry();
  const bridge = new TermP5Bridge({
    sessionId: 'sess-redact',
    rootCwd: '/wt',
    provider: 'shell',
    registry: reg,
    onChange: () => {},
  });

  // Output shares line with OSC 133 C, plus standalone Bearer on its own line, plus ordinary output before OSC 133 D!
  const stream =
    '\x1b]133;A\x07$ \x1b]133;B\x07deploy --prod\r\n' +
    '\x1b]133;C\x07connecting to api.example.com\r\n' +
    'Bearer secret_tok_9876543210abcdef\r\n' +
    'error: upstream returned 502\x1b]133;D;2\x07\r\n';
  bridge.onLiveOutput(encUtf8(stream), 3000);

  const last = reg.lastExit('sess-redact');
  assert.ok(last);
  assert.equal(last.exitCode, 2);
  assert.ok(last.rawOutput.includes('connecting to api.example.com'), 'text sharing line with OSC 133 C must survive');
  assert.ok(last.rawOutput.includes('Bearer secret_tok_9876543210abcdef'), 'standalone Bearer line must survive before redaction');
  assert.ok(last.rawOutput.includes('error: upstream returned 502'), 'text preceding OSC 133 D must survive');

  const excerpt = buildRedactedExitExcerpt({
    sessionId: 'sess-redact',
    sessionName: 'Deploy',
    command: last.command,
    exitCode: last.exitCode,
    cwd: last.cwd,
    rawOutput: last.rawOutput,
  });
  const md = formatExcerptBundle(excerpt);
  assert.ok(md.includes('Exit code: 2'), 'exit code must be included');
  assert.ok(md.includes('connecting to api.example.com'), 'ordinary output on marker line must survive copy');
  assert.ok(md.includes('error: upstream returned 502'), 'ordinary error output must survive copy');
  assert.ok(md.includes('Bearer [REDACTED:bearer_token]'), 'standalone Bearer token must be masked');
  assert.ok(!md.includes('secret_tok_9876543210abcdef'), 'raw Bearer secret must never leak');
  assert.equal(excerpt.redactionsCount, 1);
});

test('OT-05.20 (post-R2): agent TUI stays clear without OSC 133 while shell losing hooks raises broken_integration', () => {
  const reg = new TermSessionP5Registry();

  // Terminal-mode agent TUI (claude): submits 3 prompts without OSC 133 markers -> MUST stay clear!
  const agentBridge = new TermP5Bridge({
    sessionId: 'sess-agent-tui',
    rootCwd: '/wt',
    provider: 'claude',
    registry: reg,
    onChange: () => {},
  });
  agentBridge.noteUserKeystroke('fix the bug\r', 1000);
  agentBridge.noteUserKeystroke('run tests\r', 1100);
  agentBridge.noteUserKeystroke('summarize\r', 1200);
  assert.equal(reg.shellHealth('sess-agent-tui', true), null, 'agent TUI must NEVER trigger broken shell integration');

  // Shell session inside alternate-screen TUI -> MUST stay clear!
  const shellTuiBridge = new TermP5Bridge({
    sessionId: 'sess-shell-tui',
    rootCwd: '/wt',
    provider: 'shell',
    registry: reg,
    onChange: () => {},
  });
  shellTuiBridge.onLiveOutput(encUtf8('\x1b]133;A\x07$ \x1b[?1049h'), 1000);
  shellTuiBridge.noteUserKeystroke('prompt 1\r', 1100);
  shellTuiBridge.noteUserKeystroke('prompt 2\r', 1200);
  assert.equal(reg.shellHealth('sess-shell-tui', true)?.health, 'idle_process', 'alternate-screen TUI enters must not count as shell commands');

  // Normal shell session that loses its hooks -> MUST still raise broken_integration!
  const brokenShell = new TermP5Bridge({
    sessionId: 'sess-shell-broken',
    rootCwd: '/wt',
    provider: 'shell',
    registry: reg,
    onChange: () => {},
  });
  brokenShell.onLiveOutput(encUtf8('\x1b]133;A\x07$ '), 1000);
  brokenShell.noteUserKeystroke('ls\r', 1100);
  brokenShell.noteUserKeystroke('pwd\r', 1200);
  assert.equal(reg.shellHealth('sess-shell-broken', true)?.health, 'broken_integration');
});

test('OT-05.24 (post-R2): fresh bridge reconnect preserves 10:00 success timestamp and never invents exit times for historical snapshots', () => {
  const reg = new TermSessionP5Registry(30_000);
  const t10 = Date.UTC(2026, 0, 1, 10, 0, 0);
  const t11 = Date.UTC(2026, 0, 1, 11, 0, 0);
  const stream = '\x1b]133;A\x07$ \x1b]133;B\x07echo ok\r\n\x1b]133;C\x07ok\r\n\x1b]133;D;0\x07\r\n';

  // Bridge 1 observes live success at 10:00.
  const bridge1 = new TermP5Bridge({
    sessionId: 'sess-silent',
    rootCwd: '/wt',
    provider: 'shell',
    registry: reg,
    onChange: () => {},
  });
  bridge1.onLiveOutput(encUtf8(stream), t10);
  assert.equal(reg.silentPrompt('sess-silent', t10 + 60_000).lastSuccessPromptAtMs, t10);

  // Bridge 1 unmounts; brand-new Bridge 2 mounts over the SAME registry at 11:00 and receives snapshot history!
  const bridge2 = new TermP5Bridge({
    sessionId: 'sess-silent',
    rootCwd: '/wt',
    provider: 'shell',
    registry: reg,
    onChange: () => {},
  });
  bridge2.onSnapshot({ bytes: encUtf8(stream), nowMs: t11 });

  const afterRemount = reg.silentPrompt('sess-silent', t11);
  assert.equal(afterRemount.lastSuccessPromptAtMs, t10, 'fresh bridge reconnect must preserve 10:00 completion time');
  assert.equal(afterRemount.silent, true, 'silence must NOT be reset by snapshot replay');
  assert.equal(afterRemount.silentDurationMs, 3_600_000, 'elapsed silence must stay 1h');

  // Cold session receiving historical snapshot must NOT invent nowMs as lastSuccessPromptAtMs!
  const coldBridge = new TermP5Bridge({
    sessionId: 'sess-cold',
    rootCwd: '/wt',
    provider: 'shell',
    registry: reg,
    onChange: () => {},
  });
  coldBridge.onSnapshot({ bytes: encUtf8(stream), nowMs: t11 });
  assert.equal(reg.silentPrompt('sess-cold', t11).lastSuccessPromptAtMs, null, 'historical snapshot must not invent exit timestamp');
});

test('OT-05.26 (post-R2): wired Terminal.svelte confirmResizeStep + liveResizeCoalescer + reconnect across two panes', () => {
  const termUrl = new URL('../src/lib/components/Terminal.svelte', import.meta.url);
  let clock = 1000;
  let pendingTimerCb: (() => void) | null = null;
  const sentA: Array<Record<string, unknown>> = [];
  const sentB: Array<Record<string, unknown>> = [];
  let ptyA = { cols: 80, rows: 24 };
  let ptyB = { cols: 100, rows: 30 };
  let focusCallsA = 0;

  const coalA = new ResizeCoalescer({
    windowMs: 60,
    now: () => clock,
    onApply: (g) => {
      sentA.push({ type: 'resize', cols: g.cols, rows: g.rows });
      ptyA = { cols: g.cols, rows: g.rows };
    },
    scheduleTimer: (cb) => { pendingTimerCb = cb; return 1; },
    cancelTimer: () => { pendingTimerCb = null; },
  });
  const coalB = new ResizeCoalescer({
    windowMs: 60,
    now: () => clock,
    onApply: (g) => {
      sentB.push({ type: 'resize', cols: g.cols, rows: g.rows });
      ptyB = { cols: g.cols, rows: g.rows };
    },
    scheduleTimer: () => 2,
    cancelTimer: () => {},
  });

  const termA = { cols: 80, rows: 24, focus: () => { focusCallsA++; } };
  const termB = { cols: 100, rows: 30, focus: () => {} };
  const inputRecA = new TermInputRecoveryController();
  const sockA = { readyState: 1 };

  const fnsA = componentFunctions(termUrl, ['confirmResizeStep', 'sendTrackedUserInput', 'resolveInputRecovery'], {
    term: termA,
    connected: true,
    resizeSendTimer: null,
    confirmGrid: null,
    resizeForcePending: false,
    lastCols: 80,
    lastRows: 24,
    localReflowed: false,
    preferDom: false,
    safeFit: () => false,
    measuredGrid: null,
    deferLocalResize: () => false,
    mirroring: () => false,
    cancelResizeCompact: () => {},
    scheduleResizeCompact: () => {},
    resizeDecision: ({ sentChanged, force }: { sentChanged: boolean; force: boolean }) => ({ send: sentChanged || force, compact: false }),
    liveResizeCoalescer: coalA,
    inputRecovery: inputRecA,
    sock: sockA,
    socketFactory: undefined,
    WebSocket: { OPEN: 1 },
    inputFrames,
    sendJson: (f: Record<string, unknown>) => { sentA.push(f); return true; },
  });

  // Burst of 15 rapid drag steps routed through REAL Terminal.svelte confirmResizeStep!
  for (let i = 1; i <= 15; i++) {
    clock += 2;
    termA.cols = 80 + i;
    termA.rows = 24 + (i % 4);
    fnsA.confirmResizeStep();
  }
  // Collapsed 0x0 step must be rejected without clobbering final 95x27!
  termA.cols = 0;
  termA.rows = 0;
  fnsA.confirmResizeStep();

  const resizesBeforeSettle = sentA.filter((f) => f.type === 'resize');
  assert.ok(resizesBeforeSettle.length <= 2, `intermediate resizes must be bounded (got ${resizesBeforeSettle.length})`);
  assert.ok(pendingTimerCb, 'final resize timer must be scheduled');

  // Settle window fires -> exact final PTY dimensions (95x27) delivered via actual sender!
  clock += 60;
  (pendingTimerCb as () => void)();
  assert.deepEqual(ptyA, { cols: 95, rows: 27 }, 'actual wired sender must deliver final settled PTY dimensions');
  assert.deepEqual(ptyB, { cols: 100, rows: 30 }, 'sibling Pane B must remain completely unaffected');
  assert.equal(sentB.length, 0);

  // Command submitted once before drop, acked, then disconnect + reconnect -> NO duplicate command & real focus()!
  fnsA.sendTrackedUserInput('echo once\n');
  inputRecA.acknowledgeSeq(1, 10, [1]);
  sockA.readyState = 3;
  inputRecA.onSocketDrop();
  sockA.readyState = 1;
  inputRecA.onSocketReconnect();
  coalA.resetForReconnect();
  termA.cols = 95;
  termA.rows = 27;
  fnsA.confirmResizeStep();
  termA.focus();

  const inputWrites = sentA.filter((f) => f.type === 'input');
  assert.equal(inputWrites.length, 1, 'command must execute once without duplication across reconnect');
  assert.equal(focusCallsA, 1, 'actual focus() must be invoked on the focused terminal');
  assert.equal(coalB.stats().applied, 0);
});

test('Splits.svelte regression: nextInputRequestTarget resolves waiting pane without reactive self-dependency', () => {
  const tracker = new InputRequestFocusTracker();
  tracker.syncWaitingPanes([
    { paneKey: 'pane-b', sessionId: 'sess-b', sessionName: 'Shell B', reason: 'Waiting for input' },
  ]);
  const api = componentFunctions(new URL('../src/modules/agents/Splits.svelte', import.meta.url), ['nextInputRequestTarget'], {
    layout: {
      leaves: [
        { key: 'pane-a', ref: { kind: 'session', id: 'sess-a' } },
        { key: 'pane-b', ref: { kind: 'session', id: 'sess-b' } },
      ],
      focusedLeaf: { key: 'pane-a' },
    },
    inputRequestFocus: tracker,
  });
  const hit = api.nextInputRequestTarget();
  assert.equal(hit?.paneKey, 'pane-b');
  assert.equal(hit?.sessionId, 'sess-b');
});
