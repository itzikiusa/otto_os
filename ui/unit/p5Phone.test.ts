import test from 'node:test';
import assert from 'node:assert/strict';

import {
  LOW_DATA_SCROLLBACK_LINES,
  TRIAGE_BUDGET_BYTES,
  buildRevokeImpactMessage,
  forecastInvitationExpiry,
  formatLastVerifiedConnection,
  formatMobileNotificationPreview,
  loadLowDataScrollbackPref,
  loadLowPowerAutoPref,
  observePowerSignals,
  packClientTriageBundle,
  resolvePowerAwareProfile,
  saveLowDataScrollbackPref,
  saveLowPowerAutoPref,
  validateApprovalDeviceName,
} from '../src/lib/phonePair.ts';
import {
  MachineIdentityMismatchError,
  createPerComputerDiagnosticsStore,
  createRemoteActionGuard,
  detectTailscaleHostnameChange,
  formatMachineActionBadge,
  type MachineIdentity,
} from '../src/lib/remoteComputer.ts';
import {
  bindSensitiveMobileAction,
  buildCompactChangeExcerpt,
  classifyMacReachability,
  collectPendingLocalEdits,
  computeKeyboardComposerLayout,
  createHoldActionController,
  createRotationReadingPreserver,
  diagnoseQrPairingFailure,
  evaluatePwaReplacementSafety,
} from '../src/lib/phone/mobileUx.ts';
import {
  createDesktopOpenDispatcher,
  createMobileModeFlowController,
  explainMissingLightDestination,
} from '../src/lib/phone/lightModeFlow.ts';
import { createResumableUploadQueue } from '../src/lib/phone/uploadResumer.ts';
import {
  SHARE_LOW_DATA_SCROLLBACK,
  captureShareScrollRatio,
  formatShareHostLabel,
  restoreShareScrollTop,
  shareRecheckIntervalMs,
  trimShareScrollbackLines,
} from '../src/modules/share/shareHelpers.ts';

function memStorage() {
  const m = new Map<string, string>();
  return {
    getItem: (k: string) => m.get(k) ?? null,
    setItem: (k: string, v: string) => { m.set(k, v); },
    removeItem: (k: string) => { m.delete(k); },
  };
}

const MAC_STUDIO: MachineIdentity = {
  machineId: 'ts:studio-mac.tail1.ts.net:7700',
  origin: 'https://studio-mac.tail1.ts.net',
  fingerprint: 'ab'.repeat(32),
  label: 'Studio Mac',
};

const MAC_MINI_SAME_LABEL: MachineIdentity = {
  machineId: 'ts:mini-mac.tail1.ts.net:7700',
  origin: 'https://mini-mac.tail1.ts.net',
  fingerprint: 'cd'.repeat(32),
  label: 'Studio Mac',
};

test('OT-36.04: shows current machine name beside sensitive mobile actions and blocks duplicate send on reconnect', async () => {
  const guard = createRemoteActionGuard(MAC_STUDIO);
  const bound = bindSensitiveMobileAction(MAC_STUDIO, 'Approve migration', guard);
  assert.equal(bound.machineName, 'Studio Mac');
  assert.equal(bound.shortFingerprint, 'ababab…ababab');
  assert.match(bound.ariaLabel, /Approve migration on Studio Mac/);
  assert.equal(bound.blockedByReconnect, false);

  // Simulate reconnect during an in-flight sensitive action.
  let runs = 0;
  let release!: () => void;
  const inflight = guard.dispatch(
    { id: 'cmd-migrate-1', kind: 'api', target: MAC_STUDIO, payload: { approve: true } },
    async ({ signal }) => {
      runs++;
      await new Promise<void>((resolve, reject) => {
        release = resolve;
        signal.addEventListener('abort', () => reject(signal.reason), { once: true });
      });
    },
  );
  const rec = guard.onReconnect(MAC_MINI_SAME_LABEL);
  assert.equal(rec.switched, true);
  assert.equal(rec.abortedCount, 1);
  await assert.rejects(inflight, MachineIdentityMismatchError);
  release?.();

  const afterReconnect = bindSensitiveMobileAction(MAC_STUDIO, 'Approve migration', guard);
  assert.equal(afterReconnect.blockedByReconnect, true);
  assert.ok(afterReconnect.warning?.includes('reselect'));
  assert.equal(runs, 1, 'pending command must not be repeated');

  // Share host badge helper also exposes machine label cleanly.
  assert.equal(formatShareHostLabel('https://studio-mac.tail1.ts.net'), 'studio-mac');
  assert.equal(formatMachineActionBadge({ ...MAC_STUDIO, label: undefined }).machineName, 'studio-mac');
});

test('OT-36.05: explains whether paired Mac is asleep or unreachable when distinguishable', () => {
  const asleep = classifyMacReachability({
    tailscaleLoggedIn: true,
    peerOnline: false,
    inNetworkMap: true,
    machineName: 'Studio Mac',
    lastSeenAt: '2026-12-20T17:40:00Z',
    offlineForSecs: 420,
    networkError: null,
  });
  assert.equal(asleep.kind, 'likely_asleep');
  assert.equal(asleep.distinguishable, true);
  assert.match(asleep.title, /asleep/i);
  assert.match(asleep.remediation, /Keep Awake|Wake/);

  const unreachable = classifyMacReachability({
    tailscaleLoggedIn: true,
    peerOnline: false,
    inNetworkMap: true,
    machineName: 'Studio Mac',
    offlineForSecs: 200_000,
    networkError: 'DNS lookup failed',
  });
  assert.equal(unreachable.kind, 'unreachable');
  assert.equal(unreachable.distinguishable, true);
  assert.match(unreachable.title, /unreachable/i);

  const tsOff = classifyMacReachability({ tailscaleLoggedIn: false, machineName: 'Studio Mac' });
  assert.equal(tsOff.kind, 'tailscale_offline');
  assert.equal(tsOff.distinguishable, true);

  // Without verified peer facts (e.g. phone network dropped mid-poll), report uncertain reachability rather than guessing sleep.
  const uncertain = classifyMacReachability({
    hasVerifiedPeerFacts: false,
    machineName: 'Studio Mac',
    networkError: 'Failed to fetch',
  });
  assert.equal(uncertain.kind, 'unknown');
  assert.equal(uncertain.distinguishable, false);
  assert.match(uncertain.title, /Can’t confirm/i);
  assert.match(uncertain.remediation, /Reconnect/i);
});

test('OT-36.06: guides a Tailscale hostname change through verified re-pairing without replaying old commands', () => {
  const guide = detectTailscaleHostnameChange(
    'https://old-studio.tail1.ts.net',
    'https://new-studio.tail1.ts.net',
  );
  assert.equal(guide.changed, true);
  assert.equal(guide.previousHost, 'old-studio.tail1.ts.net');
  assert.equal(guide.currentHost, 'new-studio.tail1.ts.net');
  assert.equal(guide.steps.length, 3);
  assert.match(guide.steps[1], /6-digit/);

  const unchanged = detectTailscaleHostnameChange(
    'https://new-studio.tail1.ts.net/',
    'https://new-studio.tail1.ts.net',
  );
  assert.equal(unchanged.changed, false);
  assert.equal(unchanged.steps.length, 0);
});

test('OT-36.07: validates and cleans owner-provided phone names during approval', () => {
  const ok = validateApprovalDeviceName('  Itzik Work iPhone \n\t ');
  assert.equal(ok.valid, true);
  assert.equal(ok.cleaned, 'Itzik Work iPhone');
  assert.equal(ok.error, '');

  const tooLong = validateApprovalDeviceName('a'.repeat(80));
  assert.equal(tooLong.valid, false);
  assert.equal(tooLong.cleaned.length, 64);
  assert.match(tooLong.error, /64/);

  const empty = validateApprovalDeviceName('   ');
  assert.equal(empty.valid, true);
  assert.equal(empty.cleaned, '');
});

test('OT-36.08: formats last verified connection details for each paired device', () => {
  const verified = formatLastVerifiedConnection('2026-12-20T16:00:00Z', '100.64.0.2', {
    verifiedAtEpoch: 1797789000,
    peerIp: '100.64.0.9',
    transport: 'Tailscale HTTPS',
    machineName: 'Studio Mac',
  });
  assert.equal(verified.verified, true);
  assert.ok(verified.timestamp);
  assert.match(verified.summary, /Tailscale HTTPS on Studio Mac/);
  assert.match(verified.summary, /100\.64\.0\.9/);

  const fallback = formatLastVerifiedConnection('2026-12-20T16:00:00Z', '100.64.0.2', null);
  assert.equal(fallback.verified, true);
  assert.equal(fallback.timestamp, '2026-12-20T16:00:00Z');
  assert.match(fallback.summary, /100\.64\.0\.2/);

  // Newer authenticated reconnect (11:00, new IP) must NOT be overridden by a stale 10:00 cached record.
  const newerReconnect = formatLastVerifiedConnection('2026-12-20T11:00:00Z', '100.64.0.77', {
    verifiedAtIso: '2026-12-20T10:00:00Z',
    peerIp: '100.64.0.9',
    transport: 'Tailscale HTTPS',
    machineName: 'Studio Mac',
  });
  assert.equal(newerReconnect.timestamp, '2026-12-20T11:00:00Z');
  assert.match(newerReconnect.summary, /100\.64\.0\.77/);
  assert.ok(!newerReconnect.summary.includes('100.64.0.9'));
});

test('OT-36.09: previews active sessions and pending handoffs affected by revoking a device', () => {
  const msg = buildRevokeImpactMessage('Itzik iPhone', {
    device_name: 'Itzik iPhone',
    recently_active: true,
    active_sessions: [{ id: 's1', title: 'deploy-prod terminal' }],
    pending_handoffs: [{ id: 'h1', title: 'Review migration PR #412' }],
    total_affected: 2,
  });
  assert.match(msg, /Affected now \(2\)/);
  assert.match(msg, /deploy-prod terminal/);
  assert.match(msg, /Review migration PR #412/);

  const idleMsg = buildRevokeImpactMessage('Spare iPhone', {
    recently_active: false,
    active_sessions: [],
    pending_handoffs: [],
    total_affected: 0,
  });
  assert.match(idleMsg, /No active sessions or pending handoffs/);

  // Failed preview fetch (null) must NOT falsely assert zero attached sessions.
  const failedPreviewMsg = buildRevokeImpactMessage('Work iPhone', null);
  assert.match(failedPreviewMsg, /unavailable/i);
  assert.match(failedPreviewMsg, /retry/i);
  assert.ok(!/No active sessions/i.test(failedPreviewMsg));
});

test('OT-36.10: offers a low-data option for terminal scrollback and persists preference', () => {
  const st = memStorage();
  assert.equal(loadLowDataScrollbackPref(st, { saveData: true }), true);
  saveLowDataScrollbackPref(false, st);
  assert.equal(loadLowDataScrollbackPref(st, { saveData: true }), false);
  saveLowDataScrollbackPref(true, st);
  assert.equal(loadLowDataScrollbackPref(st, { saveData: false }), true);

  const lines = Array.from({ length: 400 }, (_, i) => `line-${i}: build log payload text`);
  const low = trimShareScrollbackLines(lines, true);
  assert.equal(low.lowData, true);
  assert.ok(low.lines.length <= SHARE_LOW_DATA_SCROLLBACK);
  assert.equal(LOW_DATA_SCROLLBACK_LINES, SHARE_LOW_DATA_SCROLLBACK);
  assert.equal(low.lines[low.lines.length - 1], lines[lines.length - 1]);
  assert.ok(low.omittedLines > 0);
  assert.ok(low.savedBytes > 0);

  const full = trimShareScrollbackLines(lines, false);
  assert.equal(full.lines.length, 400);
  assert.equal(full.omittedLines, 0);
});

test('OT-36.11: preserves mobile reading position after portrait <-> landscape rotation', () => {
  const preserver = createRotationReadingPreserver();
  const anchorPositions = new Map<string, number>([['msg-42', 1120]]);
  const host = {
    scrollTop: 1138,
    scrollHeight: 3200,
    clientHeight: 680,
    viewportWidth: 360,
    viewportHeight: 740,
    findTopAnchor: () => ({ id: 'msg-42', offsetPx: 18 }),
    resolveAnchorTop: (id: string) => anchorPositions.get(id) ?? null,
  };
  const snap = preserver.capture(host);
  assert.equal(snap.anchorId, 'msg-42');

  // Rotate to landscape: heights reflow and msg-42 moves to y=780.
  anchorPositions.set('msg-42', 780);
  host.scrollHeight = 2200;
  host.clientHeight = 360;
  host.viewportWidth = 740;
  host.viewportHeight = 360;
  host.scrollTop = 0; // browser jumped to top during rotation

  const restored = preserver.restore(host);
  assert.equal(restored, 798);
  assert.equal(host.scrollTop, 798);
  assert.equal(preserver.snapshot, null, 'rotation snapshot must be consumed once after reflow');

  // User scrolls further to 1400, then opens software keyboard (resize without rotation).
  // Calling restore() again must preserve the new reading position (1400) rather than snapping back.
  host.scrollTop = 1400;
  host.clientHeight = 220;
  assert.equal(preserver.restore(host), 1400);
  assert.equal(host.scrollTop, 1400);

  // Ratio fallback for SharePage terminal viewport.
  const ratio = captureShareScrollRatio(500, 2500, 500);
  assert.equal(restoreShareScrollTop(ratio, 1500, 300), 300);
});

test('OT-36.12: keeps multiline composers visible and controls reachable above software keyboard', () => {
  const closed = computeKeyboardComposerLayout({
    layoutViewportHeight: 844,
    visualViewportHeight: 844,
    visualViewportOffsetTop: 0,
    safeAreaBottomPx: 20,
  });
  assert.equal(closed.keyboardOpen, false);
  assert.equal(closed.stickyBottomOffsetPx, 20);
  assert.equal(closed.controlsReachable, true);

  // Narrow viewport with 330px software keyboard open.
  const open = computeKeyboardComposerLayout({
    layoutViewportHeight: 844,
    visualViewportHeight: 514,
    visualViewportOffsetTop: 0,
  });
  assert.equal(open.keyboardOpen, true);
  assert.equal(open.keyboardInsetPx, 330);
  assert.equal(open.stickyBottomOffsetPx, 330);
  assert.ok(open.composerMaxHeightPx >= 64 && open.composerMaxHeightPx <= 220);
  assert.equal(open.controlsReachable, true);
});

test('OT-36.13: deliberate hold gesture requires full hold, cancels on slide/reconnect, and never repeats', () => {
  let commits = 0;
  let canceledReason = '';
  const ctl = createHoldActionController({
    holdMs: 800,
    moveCancelPx: 14,
    idempotencyKey: 'deploy-prod-1',
    onCommit: () => { commits++; },
    onCancel: (r) => { canceledReason = r; },
  });

  // Short tap / early release does not fire.
  assert.equal(ctl.start({ x: 100, y: 200, nowMs: 1000 }), true);
  ctl.tick(1300);
  const early = ctl.release(1350);
  assert.equal(early.phase, 'cancelled');
  assert.equal(commits, 0);

  // Sliding finger off control cancels cleanly.
  assert.equal(ctl.start({ x: 100, y: 200, nowMs: 2000 }), true);
  const moved = ctl.move({ x: 130, y: 200, nowMs: 2200 });
  assert.equal(moved.phase, 'cancelled');
  assert.match(canceledReason, /moved off/i);
  assert.equal(commits, 0);

  // Simulated reconnect mid-hold cancels and does not fire.
  assert.equal(ctl.start({ x: 100, y: 200, nowMs: 3000 }), true);
  ctl.tick(3500);
  const blocked = ctl.abortOnReconnect();
  assert.equal(blocked.phase, 'blocked_reconnect');
  assert.equal(commits, 0);

  // Full hold commits EXACTLY once; duplicate ticks/starts with same key do not repeat.
  assert.equal(ctl.start({ x: 100, y: 200, nowMs: 4000 }), true);
  const done = ctl.tick(4850);
  assert.equal(done.phase, 'committed');
  assert.equal(commits, 1);
  assert.equal(ctl.start({ x: 100, y: 200, nowMs: 5000 }), false);
  ctl.tick(6000);
  assert.equal(commits, 1, 'idempotent hold action must never repeat');
});

test('OT-36.14: shows compact change excerpt inside mobile approvals within bounded size', () => {
  const bigDiff = [
    'diff --git a/crates/otto-phone/src/routes.rs b/crates/otto-phone/src/routes.rs',
    '--- a/crates/otto-phone/src/routes.rs',
    '+++ b/crates/otto-phone/src/routes.rs',
    '@@ -10,2 +10,5 @@',
    '-old_guard();',
    '+new_guard();',
    '+verify_identity();',
    ...Array.from({ length: 60 }, (_, i) => `+added line ${i} for approval diff preview`),
  ].join('\n');

  const excerpt = buildCompactChangeExcerpt(bigDiff, { maxBytes: 512, maxLines: 12 });
  assert.equal(excerpt.files.length, 1);
  assert.equal(excerpt.files[0].path, 'crates/otto-phone/src/routes.rs');
  assert.equal(excerpt.totalAdditions, 62);
  assert.equal(excerpt.totalDeletions, 1);
  assert.equal(excerpt.truncated, true);
  assert.ok(excerpt.byteLen <= 512);
  assert.ok(excerpt.shownLines <= 12);
  assert.ok(excerpt.omittedLines > 0);
});

test('OT-36.15: keeps workspace selection when switching between light and full mode across reconnect', () => {
  const flow = createMobileModeFlowController({
    lightChosen: true,
    workspaceId: 'ws-payments',
    currentRoute: 'threads/th-7',
  });
  flow.switchMode(false);
  assert.equal(flow.state.lightChosen, false);
  assert.equal(flow.state.workspaceId, 'ws-payments');

  flow.navigate('kubernetes/pods');
  flow.onReconnect(true);
  flow.switchMode(true);
  assert.equal(flow.state.lightChosen, true);
  assert.equal(flow.state.workspaceId, 'ws-payments');
  assert.equal(flow.state.currentRoute, 'threads');
});

test('OT-36.16: explains missing light-mode destination with its exact full-mode deep link', () => {
  const info = explainMissingLightDestination('kubernetes/pods/api-1', 'ws-payments', 'https://studio-mac.tail1.ts.net');
  assert.equal(info.missing, true);
  assert.equal(info.moduleId, 'kubernetes');
  assert.equal(info.moduleTitle, 'Kubernetes');
  assert.match(info.explanation, /isn’t in the light version/);
  assert.equal(info.fullModeDeepLink, '#/kubernetes/pods/api-1?ws=ws-payments&mode=full');
  assert.equal(info.servedDeepLink, 'https://studio-mac.tail1.ts.net/#/kubernetes/pods/api-1?ws=ws-payments&mode=full');

  const present = explainMissingLightDestination('threads/t1', 'ws-payments');
  assert.equal(present.missing, false);
});

test('OT-36.17: allows temporary full-mode visit to one hidden module without disabling light mode', () => {
  const flow = createMobileModeFlowController({
    lightChosen: true,
    workspaceId: 'ws-payments',
    currentRoute: 'threads/th-9',
  });
  assert.equal(flow.isLightEffective, true);

  const visit = flow.enterTemporaryFullVisit('kubernetes/pods');
  assert.equal(visit.entered, true);
  assert.equal(flow.state.lightChosen, true);
  assert.equal(flow.isLightEffective, false);
  assert.equal(flow.state.temporaryModule, 'kubernetes');
  assert.equal(flow.state.workspaceId, 'ws-payments');

  // Navigating to another hidden module or back to a light module ends the single-module pass.
  flow.navigate('git');
  assert.equal(flow.isLightEffective, true);
  assert.equal(flow.state.temporaryModule, null);
  assert.equal(flow.state.workspaceId, 'ws-payments');
});

test('OT-36.18: opens desktop-only investigations on paired Mac at exact location with idempotency across reconnect', async () => {
  const guard = createRemoteActionGuard(MAC_STUDIO);
  const dispatcher = createDesktopOpenDispatcher(guard);
  let sentCount = 0;

  const target = {
    machine: MAC_STUDIO,
    workspaceId: 'ws-core',
    route: 'ide/editor',
    filePath: 'crates/otto-phone/src/routes.rs',
    line: 142,
    anchor: 'hunk-2',
    idempotencyKey: 'open-ide-142',
  };

  const first = await dispatcher.openOnMac(target, async ({ headers, body }) => {
    sentCount++;
    assert.equal(headers['X-Otto-Expected-Machine'], MAC_STUDIO.machineId);
    assert.equal(body.line, 142);
    assert.equal(body.workspace_id, 'ws-core');
  });
  assert.equal(first.dispatched, true);
  assert.equal(first.idempotentReplay, false);
  assert.match(first.desktopUrl, /ws=ws-core/);
  assert.match(first.desktopUrl, /line=142/);

  // Retry after reconnect replays idempotently without re-sending.
  const replay = await dispatcher.openOnMac(target, async () => { sentCount++; });
  assert.equal(replay.idempotentReplay, true);
  assert.equal(sentCount, 1);

  // If reconnect switches to another Mac, a new open request is blocked until reselection.
  guard.onReconnect(MAC_MINI_SAME_LABEL);
  const blocked = await dispatcher.openOnMac(
    { ...target, idempotencyKey: 'open-ide-143' },
    async () => { sentCount++; },
  );
  assert.equal(blocked.dispatched, false);
  assert.ok(blocked.blockedReason?.includes('reselect'));
  assert.equal(sentCount, 1);
});

test('OT-36.19: exposes pending uploads, transmits real chunk bytes, and resumes from exact offset after network switch', async () => {
  const guard = createRemoteActionGuard(MAC_STUDIO);
  const queue = createResumableUploadQueue(guard);
  const original = new Uint8Array(150_000);
  for (let i = 0; i < original.length; i++) original[i] = (i * 19 + 5) & 0xff;
  queue.enqueue({
    id: 'up-1',
    fileName: 'crash-report.log',
    data: original,
    chunkSize: 65_536,
    target: MAC_STUDIO,
  });
  assert.equal(queue.pendingCount, 1);

  const offsetsSent: number[] = [];
  const receivedChunks: Uint8Array[] = [];
  const afterChunk1 = await queue.resumeNextChunk('up-1', async ({ offset, chunkBytes, data, dataB64 }) => {
    offsetsSent.push(offset);
    assert.ok(data && data.byteLength === chunkBytes);
    assert.ok(dataB64 && dataB64.length > 0);
    receivedChunks.push(new Uint8Array(data));
    return { ackedOffset: offset + chunkBytes };
  });
  assert.equal(afterChunk1.uploadedBytes, 65_536);
  assert.equal(queue.progressPercent('up-1'), 44);

  // Simulate Wi-Fi -> 5G network switch.
  const paused = queue.handleNetworkSwitch();
  assert.equal(paused.length, 1);
  assert.equal(paused[0].status, 'paused_network_switch');
  assert.equal(paused[0].networkSwitches, 1);
  assert.equal(queue.pendingCount, 1);

  // Resume continues cleanly from 65_536 (never repeating offset 0).
  const afterChunk2 = await queue.resumeNextChunk('up-1', async ({ offset, chunkBytes, data }) => {
    offsetsSent.push(offset);
    assert.ok(data && data.byteLength === chunkBytes);
    receivedChunks.push(new Uint8Array(data));
    return { ackedOffset: offset + chunkBytes };
  });
  assert.equal(afterChunk2.uploadedBytes, 131_072);

  const afterChunk3 = await queue.resumeNextChunk('up-1', async ({ offset, chunkBytes, data }) => {
    offsetsSent.push(offset);
    assert.ok(data && data.byteLength === chunkBytes);
    receivedChunks.push(new Uint8Array(data));
    return { ackedOffset: offset + chunkBytes, sha256: 'a'.repeat(64) };
  });
  assert.equal(afterChunk3.status, 'completed');
  assert.equal(afterChunk3.uploadedBytes, 150_000);
  assert.equal(afterChunk3.sha256, 'a'.repeat(64));
  assert.equal(queue.pendingCount, 0);
  assert.deepEqual(offsetsSent, [0, 65_536, 131_072]);

  // Verify reassembled bytes match the original file byte-for-byte.
  const assembled = new Uint8Array(receivedChunks.reduce((n, c) => n + c.byteLength, 0));
  let pos = 0;
  for (const c of receivedChunks) {
    assembled.set(c, pos);
    pos += c.byteLength;
  }
  assert.deepEqual(assembled, original);
});

test('OT-36.20: reduces animation and polling automatically during low-power mode and observes live battery changes', async () => {
  const st = memStorage();
  assert.equal(loadLowPowerAutoPref(st), true);
  saveLowPowerAutoPref(false, st);
  assert.equal(loadLowPowerAutoPref(st), false);

  const normal = resolvePowerAwareProfile({ batteryLevel: 0.85, charging: false, reducedMotion: false, saveData: false });
  assert.equal(normal.lowPower, false);
  assert.equal(normal.animationsEnabled, true);
  assert.equal(normal.pairPollMs, 1_500);
  assert.equal(shareRecheckIntervalMs(normal.lowPower), 60_000);

  const lowBattery = resolvePowerAwareProfile({ batteryLevel: 0.15, charging: false });
  assert.equal(lowBattery.lowPower, true);
  assert.equal(lowBattery.animationsEnabled, false);
  assert.equal(lowBattery.pairPollMs, 6_000);
  assert.equal(shareRecheckIntervalMs(lowBattery.lowPower), 180_000);
  assert.match(lowBattery.reason, /20%/);

  // Live battery observer enters low power at 15% discharging and exits when plugged in.
  const listeners = new Map<string, Set<() => void>>();
  const fakeBattery = {
    level: 0.15,
    charging: false,
    addEventListener(type: string, fn: () => void) {
      if (!listeners.has(type)) listeners.set(type, new Set());
      listeners.get(type)!.add(fn);
    },
    removeEventListener(type: string, fn: () => void) {
      listeners.get(type)?.delete(fn);
    },
  };
  const seen: ReturnType<typeof resolvePowerAwareProfile>[] = [];
  const stop = observePowerSignals((snap) => {
    seen.push(resolvePowerAwareProfile(snap));
  }, {
    getBattery: async () => fakeBattery,
    connection: null,
    matchMedia: () => null,
  });
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(seen[seen.length - 1]?.lowPower, true);
  assert.equal(seen[seen.length - 1]?.pairPollMs, 6_000);

  // Plugging in exits low-power mode dynamically.
  fakeBattery.charging = true;
  for (const fn of listeners.get('chargingchange') ?? []) fn();
  assert.equal(seen[seen.length - 1]?.lowPower, false);
  assert.equal(seen[seen.length - 1]?.pairPollMs, 1_500);
  assert.equal(seen[seen.length - 1]?.animationsEnabled, true);
  stop();
});

test('OT-36.21: hides prompt text from mobile notification previews while keeping machine name', () => {
  const hidden = formatMobileNotificationPreview(
    'Studio Mac',
    'Approval needed',
    'Execute DROP TABLE invoices_backup;',
    true,
  );
  assert.equal(hidden.redacted, true);
  assert.equal(hidden.title, 'Studio Mac · Approval needed');
  assert.ok(!hidden.body.includes('DROP TABLE'));

  const visible = formatMobileNotificationPreview(
    'Studio Mac',
    'Approval needed',
    'Approve PR #412?',
    false,
  );
  assert.equal(visible.redacted, false);
  assert.equal(visible.body, 'Approve PR #412?');
});

test('OT-36.22: shows whether local edits are saved before PWA replacement', () => {
  const unsafe = evaluatePwaReplacementSafety([
    { id: 'd1', label: 'Thread reply draft', saved: false, savedAtMs: null },
    { id: 'd2', label: 'Approval note', saved: true, savedAtMs: 1797789000000 },
  ]);
  assert.equal(unsafe.safeToReplace, false);
  assert.equal(unsafe.unsavedCount, 1);
  assert.equal(unsafe.savedCount, 1);
  assert.match(unsafe.summary, /Thread reply draft/);

  const safe = evaluatePwaReplacementSafety([
    { id: 'd1', label: 'Thread reply draft', saved: true, savedAtMs: 1797789001000 },
  ]);
  assert.equal(safe.safeToReplace, true);
  assert.equal(safe.unsavedCount, 0);
  assert.match(safe.badgeLabel, /All local edits saved/);

  // Real storage draft collector feeds saved & unsaved state accurately.
  const entries = new Map<string, string>([
    ['otto_phone_draft:th-9', JSON.stringify({ label: 'Migration reply', saved: false, text: 'Wait for backup' })],
    ['otto_draft:note-1', JSON.stringify({ label: 'Saved note', saved: true, savedAtMs: 1797789002000 })],
  ]);
  const keys = [...entries.keys()];
  const collected = collectPendingLocalEdits({
    storage: {
      length: keys.length,
      key: (i: number) => keys[i] ?? null,
      getItem: (k: string) => entries.get(k) ?? null,
    },
  });
  const fromStorage = evaluatePwaReplacementSafety(collected);
  assert.equal(fromStorage.safeToReplace, false);
  assert.equal(fromStorage.unsavedCount, 1);
  assert.equal(fromStorage.savedCount, 1);
  assert.match(fromStorage.summary, /Migration reply/);
});

test('OT-36.23: resolves failed QR pairing by identifying the exact failing stage even after pollSecret is cleared', () => {
  const stage1 = diagnoseQrPairingFailure({ phase: 'not-tailnet', httpStatus: 403, hasCode: true, hasPollSecret: false });
  assert.equal(stage1.failedStage, 'tailnet');
  assert.equal(stage1.stageNumber, 1);
  assert.equal(stage1.preservesPendingState, true);
  assert.equal(stage1.steps[0].status, 'failed');

  const stage2 = diagnoseQrPairingFailure({ phase: 'invalid', httpStatus: 404, hasCode: false, hasPollSecret: false });
  assert.equal(stage2.failedStage, 'claim');
  assert.equal(stage2.stageNumber, 2);
  assert.equal(stage2.steps[0].status, 'done');
  assert.equal(stage2.steps[1].status, 'failed');

  const stage3 = diagnoseQrPairingFailure({ phase: 'denied', hasCode: false, hasPollSecret: true });
  assert.equal(stage3.failedStage, 'approval');
  assert.equal(stage3.stageNumber, 3);

  // Approval expiry AFTER persist(null) clears pollSecret must still report Stage 3 (Mac approval).
  const stage3ExpiredAfterClear = diagnoseQrPairingFailure({
    phase: 'expired',
    httpStatus: 410,
    hasCode: false,
    hasPollSecret: false,
    failedStage: 'approval',
    hadPollSecret: true,
  });
  assert.equal(stage3ExpiredAfterClear.failedStage, 'approval');
  assert.equal(stage3ExpiredAfterClear.stageNumber, 3);
  assert.equal(stage3ExpiredAfterClear.preservesPendingState, false);
  assert.match(stage3ExpiredAfterClear.recovery, /new QR code/i);

  const stage4 = diagnoseQrPairingFailure({ phase: 'error', hasCode: false, hasPollSecret: true, reconnecting: true });
  assert.equal(stage4.failedStage, 'collect');
  assert.equal(stage4.stageNumber, 4);
  assert.equal(stage4.preservesPendingState, true);
});

test('OT-36.24: warns when an invitation may expire and checks status once local countdown reaches 0', () => {
  const t0 = Date.parse('2026-12-20T18:00:00Z');
  const risky = forecastInvitationExpiry('2026-12-20T18:00:50Z', t0, 90);
  assert.equal(risky.atRisk, true);
  assert.equal(risky.expired, false);
  assert.equal(risky.checkingStatus, false);
  assert.equal(risky.remainingSecs, 50);
  assert.ok(risky.warning?.includes('50s'));

  const plenty = forecastInvitationExpiry('2026-12-20T18:05:00Z', t0, 90);
  assert.equal(plenty.atRisk, false);
  assert.equal(plenty.checkingStatus, false);
  assert.equal(plenty.warning, null);

  // Displayed deadline passed without authoritative server expiry -> checking status, NOT prematurely expired.
  const checking = forecastInvitationExpiry('2026-12-20T17:59:00Z', t0, 90);
  assert.equal(checking.expired, false);
  assert.equal(checking.checkingStatus, true);
  assert.equal(checking.atRisk, true);
  assert.match(checking.warning ?? '', /checking with your Mac/i);

  // Authoritative server expiry declares it expired.
  const expired = forecastInvitationExpiry('2026-12-20T17:59:00Z', t0, 90, { authoritativeExpired: true });
  assert.equal(expired.expired, true);
  assert.equal(expired.checkingStatus, false);
  assert.equal(expired.atRisk, true);
});

test('OT-36.03: client compact triage strictly enforces 250 KB cap even on oversized metadata with empty evidence', () => {
  const bundle = packClientTriageBundle(
    [{
      id: 'dec-oversize-title',
      title: 'T'.repeat(250_001),
      prompt: 'P'.repeat(20_000),
      binding: {
        machineId: 'ts:studio.tail1.ts.net:7700',
        workspaceId: 'ws-core',
        entityKind: 'approval',
        entityId: 'A-1',
        revision: 'rev-1',
      },
      requiredEvidence: [],
    }],
    [],
    { budgetBytes: TRIAGE_BUDGET_BYTES, mode: 'compact', includeHistory: false },
  );
  assert.ok(bundle.transferredBytes <= TRIAGE_BUDGET_BYTES, `transferredBytes=${bundle.transferredBytes}`);
  assert.equal(bundle.canLoadFullDetails, true);
  assert.equal(bundle.decisions.length, 1);
  assert.ok(bundle.decisions[0].title.length <= 512);
});

test('OT-36.25: keeps remote diagnostics strictly separate for each saved computer', () => {
  const st = memStorage();
  const diag = createPerComputerDiagnosticsStore('otto.remoteComputers:local:u1.diagnostics', st);
  diag.record('https://mac-a.tail1.ts.net', {
    status: 'error',
    lastError: 'SHA-256 fingerprint mismatch',
    reconnectCount: 3,
    note: 'Failed handshake',
  });
  diag.record('https://mac-b.tail1.ts.net', {
    status: 'ok',
    latencyMs: 16,
    lastError: null,
    reconnectCount: 0,
    note: 'Verified Tailscale HTTPS',
  });

  const a = diag.get('https://mac-a.tail1.ts.net');
  const b = diag.get('https://mac-b.tail1.ts.net');
  assert.equal(a.status, 'error');
  assert.equal(a.lastError, 'SHA-256 fingerprint mismatch');
  assert.equal(a.reconnectCount, 3);
  assert.equal(b.status, 'ok');
  assert.equal(b.lastError, null);
  assert.equal(b.latencyMs, 16);

  // Clearing computer A leaves computer B untouched.
  diag.clear('https://mac-a.tail1.ts.net');
  assert.equal(diag.get('https://mac-a.tail1.ts.net').status, 'idle');
  assert.equal(diag.get('https://mac-b.tail1.ts.net').status, 'ok');

  // Rehydrating from storage preserves per-origin isolation.
  const reloaded = createPerComputerDiagnosticsStore('otto.remoteComputers:local:u1.diagnostics', st);
  assert.equal(reloaded.get('https://mac-b.tail1.ts.net').latencyMs, 16);
  assert.equal(reloaded.get('https://mac-a.tail1.ts.net').status, 'idle');
});

test('OT-36.27: returns from a terminal link to the exact same light-mode screen after temporary full-mode visit', () => {
  const flow = createMobileModeFlowController({
    lightChosen: true,
    workspaceId: 'ws-payments',
    currentRoute: 'threads/th-99',
    scrollTop: 420,
    anchorId: 'turn-14',
  });

  // Follow terminal link from Threads while in light mode.
  const entered = flow.enterTemporaryFullVisit('agents/sess-42');
  assert.equal(entered.entered, true);
  assert.equal(flow.isLightEffective, false);
  assert.equal(flow.state.currentRoute, 'agents/sess-42');
  assert.equal(flow.state.workspaceId, 'ws-payments');

  // Simulated reconnect during the temporary terminal visit preserves return origin.
  flow.onReconnect(true);
  assert.equal(flow.state.returnOrigin?.route, 'threads/th-99');

  // Return restores the exact light-mode screen, workspace, scrollTop, and anchorId.
  const back = flow.returnToLightOrigin();
  assert.equal(back.returned, true);
  assert.equal(flow.isLightEffective, true);
  assert.equal(flow.state.lightChosen, true);
  assert.equal(flow.state.currentRoute, 'threads/th-99');
  assert.equal(flow.state.workspaceId, 'ws-payments');
  assert.equal(flow.state.scrollTop, 420);
  assert.equal(flow.state.anchorId, 'turn-14');
});

test('OT-36.09: five failed revoke impact previews with Retry never fall through to DELETE', async () => {
  const { componentFunctions } = await import('./componentFunctions.ts');
  let previewAttempts = 0;
  let chooseCalls = 0;
  let revokeDeletes = 0;
  const errors: string[] = [];

  const pa = componentFunctions(
    new URL('../src/modules/settings/PhoneAccess.svelte', import.meta.url),
    ['revoke'],
    {
      busy: new Set<string>(),
      revokingAll: false,
      destroyed: false,
      devices: [{ id: 'dev-1', name: 'Work iPhone' }],
      devicesSeq: 0,
      devicesLoading: false,
      api: {
        bg: {
          get: async () => {
            previewAttempts++;
            throw new Error('daemon timeout');
          },
        },
      },
      buildRevokeImpactMessage: (name: string, preview: unknown) =>
        preview == null ? `Couldn’t verify active sessions for ${name}.` : `Preview ok`,
      confirmer: {
        choose: async () => {
          chooseCalls++;
          return { value: 'retry' };
        },
        ask: async () => true,
      },
      phoneApi: {
        revoke: async () => {
          revokeDeletes++;
        },
      },
      mark: () => {},
      toasts: {
        success: () => {},
        error: (title: string) => { errors.push(title); },
      },
      loadErrorText: String,
    },
  );

  await pa.revoke({ id: 'dev-1', name: 'Work iPhone' });
  assert.equal(previewAttempts, 5, 'retried 5 times');
  assert.equal(chooseCalls, 5, 'prompted user 5 times');
  assert.equal(revokeDeletes, 0, 'MUST execute zero DELETE calls after 5 failed retries');
  assert.equal(errors.length, 1, 'surfaces cancellation error toast');
});

test('OT-36.05: PairPage populates verifiedPeer from /phone/pair/reachability and keeps unknown fallback on error', async () => {
  const { componentFunctions } = await import('./componentFunctions.ts');
  let fetchImpl: () => Promise<unknown> = async () => ({
    ok: true,
    json: async () => ({
      tailscale_logged_in: true,
      peer_online: false,
      in_network_map: true,
      last_seen_at: '2026-12-20T20:00:00Z',
      offline_for_secs: 600,
    }),
  });

  const page = componentFunctions(
    new URL('../src/modules/phone/PairPage.svelte', import.meta.url),
    ['refreshVerifiedPeer'],
    {
      stopped: false,
      reachabilityFetching: false,
      pairState: { pairingId: 'p-1', pollSecret: 'sec-1', code: null, next: null, confirmCode: '123456', expiresAt: '' },
      targetMachineName: 'studio',
      errorText: 'network timeout',
      verifiedPeer: null,
      getToken: () => null,
      fetch: () => fetchImpl(),
    },
  );
  await page.refreshVerifiedPeer();
  assert.deepEqual(structuredClone(page.verifiedPeer), {
    tailscaleLoggedIn: true,
    peerOnline: false,
    inNetworkMap: true,
    lastSeenAt: '2026-12-20T20:00:00Z',
    offlineForSecs: 600,
  });

  // Network error leaves verifiedPeer null so unknown fallback remains active.
  fetchImpl = async () => { throw new Error('offline'); };
  await page.refreshVerifiedPeer();
  assert.equal(page.verifiedPeer, null);
});

test('OT-36.01/.04/.12/.13/.14: MobileApprovalCard handles empty draft, preserves multi-choice approveOptions, and validates multi-question answers', async () => {
  const { componentFunctions } = await import('./componentFunctions.ts');
  const approved: Array<{ idempotencyKey: string; note: string; decision?: string; answers?: Record<string, string> }> = [];

  // 1. Plain approval with empty/undefined draft forwards chosen approveOption decision.
  const plain = componentFunctions(
    new URL('../src/lib/phone/MobileApprovalCard.svelte', import.meta.url),
    ['handleCommit', 'updateAnswer'],
    {
      questions: [],
      hasMultipleQuestions: false,
      answers: undefined,
      draftValue: '',
      retry: 0,
      validationError: '',
      activeOption: { decision: 'accept_session', label: 'Allow for session' },
      onapprove: (payload: { idempotencyKey: string; note: string; decision?: string; answers?: Record<string, string> }) => {
        approved.push(payload);
      },
    },
  );
  plain.handleCommit('key-plain');
  assert.equal(plain.validationError, '');
  assert.deepEqual(structuredClone(approved), [{ idempotencyKey: 'key-plain', note: '', decision: 'accept_session' }]);

  // 2. Multi-question card blocks commit until all required questions are answered, then submits answers + decision.
  approved.length = 0;
  const multi = componentFunctions(
    new URL('../src/lib/phone/MobileApprovalCard.svelte', import.meta.url),
    ['handleCommit', 'updateAnswer'],
    {
      questions: [
        { id: 'env', header: 'Environment', prompt: 'Which environment?', required: true },
        { id: 'confirm', header: 'Confirmation', prompt: 'Confirm rollout?', required: true },
      ],
      hasMultipleQuestions: true,
      answers: undefined,
      draftValue: '',
      retry: 0,
      validationError: '',
      activeOption: { decision: 'accept', label: 'Submit answers' },
      onapprove: (payload: { idempotencyKey: string; note: string; decision?: string; answers?: Record<string, string> }) => {
        approved.push(payload);
      },
    },
  );
  multi.updateAnswer('env', 'staging');
  multi.handleCommit('key-multi');
  assert.equal(approved.length, 0, 'missing required answer blocks commit');
  assert.match(String(multi.validationError), /Confirmation/);
  assert.equal(multi.retry, 1);

  multi.updateAnswer('confirm', 'yes');
  assert.equal(multi.validationError, '', 'updating an answer clears validation error');
  multi.handleCommit('key-multi');
  assert.equal(approved.length, 1);
  assert.equal(approved[0].idempotencyKey, 'key-multi');
  assert.equal(approved[0].decision, 'accept');
  assert.deepEqual(structuredClone(approved[0].answers), { env: 'staging', confirm: 'yes' });
  assert.equal(approved[0].note, 'Environment: staging\nConfirmation: yes');
});
