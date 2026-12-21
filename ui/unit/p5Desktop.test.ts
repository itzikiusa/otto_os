import { test } from 'node:test';
import assert from 'node:assert/strict';

import {
  evaluateRemoteClientVersion,
  hasStaleSidecar,
  lockDiagnosisDetail,
  quitBlockersDetail,
  staleSidecarDetail,
  type DaemonReport,
  type QuitBlockerReport,
} from '../src/modules/desktop/daemonState.ts';
import {
  ActivePanePriorityScheduler,
  DeferredIndexingGate,
  LaunchMeasurementTracker,
  analyzeStartupDelay,
  recoverWindowsAfterMonitorRemoval,
} from '../src/modules/desktop/startupTracker.ts';
import {
  createRestartDeferral,
  emptyFailureHistory,
  isRestartDeferralActive,
  recordBackgroundUpdateFailure,
} from '../src/lib/updateReminder.ts';
import {
  computeSpaceRequirements,
  effectiveBandwidthCapKbps,
  filterReleaseNotesByModules,
  previewPluginCompatibility,
  resolveNoteDestination,
  validatePartialDownloadResume,
} from '../src/modules/desktop/updatePolicy.ts';
import {
  analyzeViewMemoryGrowth,
  buildLocalDiagnosticSummary,
  buildOptInStartupDiagnostics,
  compareUpgradeLatency,
  computeCpuWorkloadSplit,
  formatDiagnosticSummaryText,
  splitStorageTimings,
  summarizeSessionReconnects,
} from '../src/modules/desktop/diagnostics.ts';

const baseReport = (over: Partial<DaemonReport> = {}): DaemonReport => ({
  healthy: true,
  installed: true,
  daemon_version: '0.8.6',
  app_version: '0.8.6',
  detail: 'daemon healthy',
  api_version: 1,
  expected_api_version: 1,
  ...over,
});

test('OT-38.04: identifies which blocking startup phase delayed first interaction', () => {
  const analysis = analyzeStartupDelay([
    { phase: 'menu_build', start_ms: 0, duration_ms: 22, blocks_first_interaction: true },
    { phase: 'daemon_health', start_ms: 22, duration_ms: 1380, blocks_first_interaction: true },
    { phase: 'background_telemetry', start_ms: 1410, duration_ms: 3400, blocks_first_interaction: false },
  ]);
  assert.equal(analysis.slowestPhase, 'daemon_health');
  assert.equal(analysis.durationMs, 1380);
  assert.equal(analysis.totalBlockingMs, 1402);
  assert.ok(analysis.reason?.includes('daemon_health delayed first interaction by 1380 ms'));
});

test('OT-38.05: measures cold launch separately from reopening a window', () => {
  const tracker = new LaunchMeasurementTracker();
  tracker.recordPhase({
    phase: 'primary_window_restore',
    start_ms: 10,
    duration_ms: 420,
    blocks_first_interaction: true,
  });
  tracker.recordColdLaunch(1140);
  // Subsequent cold call is ignored; reopens tracked separately.
  tracker.recordColdLaunch(200);
  tracker.recordWindowReopen(48);
  tracker.recordWindowReopen(36);

  const summary = tracker.snapshot();
  assert.equal(summary.cold_launch_ms, 1140);
  assert.equal(summary.reopen_count, 2);
  assert.equal(summary.last_reopen_ms, 36);
  assert.deepEqual(summary.reopen_samples_ms, [48, 36]);
});

test('OT-38.06: loads the last active pane before background dashboards', () => {
  const scheduler = new ActivePanePriorityScheduler({
    window_label: 'main',
    pane_id: 'pane-editor',
    route: '/threads/t-99',
    recorded_at: 1_700_000_000,
  });
  const ran: string[] = [];
  assert.equal(
    scheduler.scheduleBackgroundDashboard('dashboard-home', () => ran.push('dashboard-home')),
    false,
  );
  assert.equal(
    scheduler.scheduleBackgroundDashboard('dashboard-usage', () => ran.push('dashboard-usage')),
    false,
  );
  assert.equal(scheduler.getPendingDashboardCount(), 2);

  scheduler.scheduleActivePane('pane:/threads/t-99', () => ran.push('pane:/threads/t-99'));
  assert.deepEqual(ran, ['pane:/threads/t-99']);

  const flushed = scheduler.markActivePaneReady();
  assert.deepEqual(flushed, ['dashboard-home', 'dashboard-usage']);
  assert.deepEqual(scheduler.getExecutedOrder(), [
    'pane:/threads/t-99',
    'dashboard-home',
    'dashboard-usage',
  ]);
});

test('OT-38.07: defers indexing until the first user interaction settles', () => {
  const gate = new DeferredIndexingGate(600, 8_000);
  const started: string[] = [];
  assert.equal(gate.enqueue('vault-fts', () => started.push('vault-fts')), false);
  assert.equal(gate.enqueue('git-warm', () => started.push('git-warm')), false);
  assert.equal(gate.getState(), 'pending_first_interaction');
  assert.deepEqual(gate.poll(400), []);

  gate.recordInteraction(500);
  assert.equal(gate.getState(), 'settling');
  assert.deepEqual(gate.poll(950), []);

  const released = gate.poll(1100);
  assert.deepEqual(released, ['vault-fts', 'git-warm']);
  assert.deepEqual(started, ['vault-fts', 'git-warm']);
  assert.equal(gate.getState(), 'released');
  assert.equal(gate.enqueue('late-job', () => started.push('late-job')), true);
});

test('OT-38.08: explains why a daemon lock is still held', () => {
  const staleLock = baseReport({
    healthy: false,
    lock_diagnosis: {
      state: 'stale_dead_pid',
      lock_path: '/tmp/isolated/ottod.lock',
      holder_pid: 44444,
      holder_version: '0.8.5',
      holder_age_secs: 92,
      process_alive: false,
      safe_to_recover: true,
      explanation: 'Stale daemon lock left by exited PID 44444 (process is no longer running).',
      recommended_action: 'Click Restart daemon to clear the stale lock and start ottod.',
    },
  });
  const detail = lockDiagnosisDetail(staleLock);
  assert.ok(detail?.includes('44444') && detail.includes('Restart daemon'));
  assert.equal(lockDiagnosisDetail(baseReport({ lock_diagnosis: null })), null);
});

test('OT-38.09: detects a stale sidecar from another installed build', () => {
  const stale = baseReport({
    sidecar_status: {
      stale: true,
      reason: 'foreign_install_path',
      bundled_path: '/Applications/Otto.app/Contents/MacOS/ottod',
      installed_path: '/Users/alice/Library/Application Support/Otto/bin/ottod',
      running_version: '0.8.5',
      app_version: '0.8.6',
      detail: 'Stale sidecar installed from another bundle; expected /Applications/Otto.app.',
    },
  });
  assert.equal(hasStaleSidecar(stale), true);
  assert.ok(staleSidecarDetail(stale)?.includes('Stale sidecar'));
  assert.equal(hasStaleSidecar(baseReport()), false);
});

test('OT-38.10: reports version mismatches in remote web clients', () => {
  assert.equal(evaluateRemoteClientVersion('0.8.6', '0.8.6', 1, 1), null);
  const minor = evaluateRemoteClientVersion('0.8.4', '0.8.6', 1, 1);
  assert.equal(minor?.severity, 'minor');
  assert.ok(minor?.detail.includes('v0.8.4'));

  const breaking = evaluateRemoteClientVersion('0.8.6', '0.8.6', 2, 1);
  assert.equal(breaking?.severity, 'breaking');
  assert.ok(breaking?.detail.includes('API v2'));
});

test('OT-38.11: previews update compatibility with installed plugins', () => {
  const report = previewPluginCompatibility(
    [
      {
        id: 'team-perf',
        name: 'Team Perf',
        version: '1.2.0',
        min_otto_version: '0.8.0',
        max_otto_version: '0.9.0',
        api_version: 1,
      },
      {
        id: 'old-dash',
        name: 'Old Dash',
        version: '0.4.0',
        max_otto_version: '0.8.5',
        api_version: 1,
      },
      {
        id: 'legacy-bridge',
        name: 'Legacy Bridge',
        version: '0.1.0',
        api_version: 2,
      },
    ],
    '0.8.7',
    1,
  );
  assert.equal(report.compatible_count, 1);
  assert.equal(report.needs_update_count, 1);
  assert.equal(report.incompatible_count, 1);
  assert.equal(report.safe_to_update, false);
});

test('OT-38.12: offers a download bandwidth cap during active calls', () => {
  assert.equal(
    effectiveBandwidthCapKbps({ manual_kbps: null, active_call_kbps: 512, active_call: false }),
    null,
  );
  assert.equal(
    effectiveBandwidthCapKbps({ manual_kbps: null, active_call_kbps: 512, active_call: true }),
    512,
  );
  assert.equal(
    effectiveBandwidthCapKbps({ manual_kbps: 256, active_call_kbps: 512, active_call: true }),
    256,
  );
  assert.equal(
    effectiveBandwidthCapKbps({ manual_kbps: 1024, active_call_kbps: 512, active_call: true }),
    512,
  );
});

test('OT-38.13: resumes partial downloads only after validating release identity', () => {
  const saved = {
    version: '0.8.7',
    url: 'https://github.com/o/r/releases/download/v0.8.7/Otto.tar.gz',
    signature_sha256: 'abc123sig',
    etag: '"etag-087"',
    expected_size: 10_000,
    received_bytes: 4_096,
  };
  assert.deepEqual(
    validatePartialDownloadResume(saved, 4_096, {
      version: '0.8.7',
      url: saved.url,
      signature_sha256: 'abc123sig',
      etag: '"etag-087"',
    }),
    { decision: 'resume', offset_bytes: 4_096 },
  );

  const wrongSig = validatePartialDownloadResume(saved, 4_096, {
    version: '0.8.7',
    url: saved.url,
    signature_sha256: 'tampered',
    etag: '"etag-087"',
  });
  assert.equal(wrongSig.decision, 'restart_fresh');

  const wrongLen = validatePartialDownloadResume(saved, 2_048, {
    version: '0.8.7',
    url: saved.url,
    signature_sha256: 'abc123sig',
    etag: '"etag-087"',
  });
  assert.equal(wrongLen.decision, 'restart_fresh');
});

test('OT-38.14: shows free-space requirements for staging and rollback together', () => {
  const tight = computeSpaceRequirements({
    bundleBytes: 400 * 1024 * 1024,
    archiveBytes: 150 * 1024 * 1024,
    availableBytes: 1_000 * 1024 * 1024,
  });
  assert.equal(tight.sufficient, false);
  assert.ok(tight.shortfall_bytes > 0);
  assert.equal(tight.rollback_copy_bytes, 400 * 1024 * 1024);
  assert.ok(tight.summary.includes('staging') && tight.summary.includes('rollback'));

  const ample = computeSpaceRequirements({
    bundleBytes: 400 * 1024 * 1024,
    archiveBytes: 150 * 1024 * 1024,
    availableBytes: 4 * 1024 * 1024 * 1024,
  });
  assert.equal(ample.capacity_known, true);
  assert.equal(ample.sufficient, true);
  assert.equal(ample.shortfall_bytes, 0);

  const unknown = computeSpaceRequirements({
    bundleBytes: 400 * 1024 * 1024,
    archiveBytes: 150 * 1024 * 1024,
    availableBytes: null,
  });
  assert.equal(unknown.capacity_known, false);
  assert.equal(unknown.sufficient, false);
  assert.ok(unknown.summary.includes('unavailable'));
});

test('OT-38.15: preserves user-selected restart deferrals across launches', () => {
  const deferral = createRestartDeferral('0.8.7', 4, 'for_hours', 1_700_000_000);
  assert.equal(isRestartDeferralActive(deferral, '0.8.7', 1_700_003_600), true);
  assert.equal(isRestartDeferralActive(deferral, '0.8.7', 1_700_014_400), false);
  assert.equal(isRestartDeferralActive(deferral, '0.8.8', 1_700_003_600), false);
});

test('OT-38.16: explains repeated background update failures in Settings', () => {
  let hist = emptyFailureHistory();
  hist = recordBackgroundUpdateFailure(hist, 'offline', 'DNS timeout', 1_700_000_000);
  hist = recordBackgroundUpdateFailure(hist, 'offline', 'DNS timeout', 1_700_001_800);
  assert.equal(hist.consecutive_failures, 2);
  assert.ok(hist.explanation?.includes('2 consecutive background update attempts'));
  assert.ok(hist.remediation?.includes('github.com'));
});

test('OT-38.17: filters release notes by enabled modules and deep-links each change', () => {
  const notes = [
    '## Highlights',
    '- [git] Faster PR diff — streams hunks incrementally',
    '- [kubernetes] Pod logs — keeps tail anchor stable',
    '- [updates] Active-call cap — prevents audio jitter during downloads',
  ].join('\n');
  const filtered = filterReleaseNotesByModules(notes, ['git']);
  assert.equal(filtered.length, 2);
  assert.equal(filtered[0].module, 'git');
  assert.equal(filtered[0].deep_link_route, 'git');
  assert.equal(filtered[0].command_id, 'go-git');
  assert.equal(filtered[1].module, 'updates');
  assert.equal(filtered[1].deep_link_route, 'settings/updates');
  assert.equal(filtered[1].setting_key, 'updates.auto_install');
  assert.equal(
    resolveNoteDestination(filtered[1]),
    'settings/updates?setting=updates.auto_install',
  );
  assert.equal(resolveNoteDestination(filtered[0]), 'git');
});

test('OT-38.18: collects opt-in startup diagnostics without user document content', () => {
  const tracker = new LaunchMeasurementTracker();
  tracker.recordPhase({
    phase: 'restore',
    start_ms: 0,
    duration_ms: 300,
    blocks_first_interaction: true,
    detail: 'opened /Users/alice/private.md token=sk-live999 alice@example.com',
  });
  tracker.recordColdLaunch(650);
  const summary = tracker.snapshot();

  assert.equal(buildOptInStartupDiagnostics(false, summary, '0.8.6'), null);

  const bundle = buildOptInStartupDiagnostics(true, summary, '0.8.6', 1_700_000_000);
  assert.ok(bundle);
  assert.equal(bundle.content_excluded, true);
  const cleanDetail = bundle.phases[0].detail ?? '';
  assert.ok(!cleanDetail.includes('/Users/alice/private.md'));
  assert.ok(!cleanDetail.includes('sk-live999'));
  assert.ok(!cleanDetail.includes('alice@example.com'));
  assert.deepEqual(bundle.redacted_fields, ['phase:restore.detail']);
});

test('OT-38.19: identifies background work preventing normal quit', () => {
  const report: QuitBlockerReport = {
    can_quit_cleanly: false,
    blockers: [
      {
        id: 'wf-1',
        kind: 'workflowwrite',
        label: 'workflow export',
        cancellable: true,
        detail: 'flushing node checkpoint',
      },
    ],
    summary: '1 background task is delaying normal quit: workflow export',
  };
  assert.ok(quitBlockersDetail(report)?.includes('workflow export'));
  assert.equal(
    quitBlockersDetail({ can_quit_cleanly: true, blockers: [], summary: 'none' }),
    null,
  );
});

test('OT-38.20: recovers window positions after a monitor is removed', () => {
  const report = recoverWindowsAfterMonitorRemoval(
    [
      { label: 'main', x: 80, y: 80, w: 1000, h: 700 },
      { label: 'w2', x: 2400, y: 120, w: 1100, h: 720 },
      { label: 'w3', x: 2600, y: 140, w: 1100, h: 720 },
    ],
    [{ x: 0, y: 24, w: 1440, h: 876 }],
  );
  assert.deepEqual(report.unchanged, ['main']);
  assert.equal(report.recovered.length, 2);
  const [r0, r1] = report.recovered;
  assert.ok(r0.recovered.x >= 0 && r0.recovered.x + r0.recovered.w <= 1440);
  assert.ok(r1.recovered.x >= 0 && r1.recovered.x + r1.recovered.w <= 1440);
  assert.notEqual(`${r0.recovered.x},${r0.recovered.y}`, `${r1.recovered.x},${r1.recovered.y}`);
});

test('OT-38.21: reports time spent reconnecting restored sessions', () => {
  const summary = summarizeSessionReconnects([
    { session_id: 's-1', reconnect_ms: 45, replay_frames: 4, required_snapshot: false, reconnected_at: 100 },
    { session_id: 's-2', reconnect_ms: 230, replay_frames: 0, required_snapshot: true, reconnected_at: 101 },
    { session_id: 's-3', reconnect_ms: 85, replay_frames: 7, required_snapshot: false, reconnected_at: 102 },
  ]);
  assert.equal(summary.session_count, 3);
  assert.equal(summary.total_reconnect_ms, 360);
  assert.equal(summary.slowest_session_id, 's-2');
  assert.equal(summary.snapshot_resync_count, 1);
});

test('OT-38.22: separates daemon CPU usage from child-agent workload', () => {
  const split = computeCpuWorkloadSplit([
    { process: 'ottod', cpu_percent: 6.5 },
    { process: 'claude-code', cpu_percent: 42.0 },
    { process: 'codex-cli', cpu_percent: 31.5 },
    { process: 'ui-webcontent', cpu_percent: 12.0 },
  ]);
  assert.equal(split.daemon_cpu_percent, 6.5);
  assert.equal(split.child_agent_cpu_percent, 73.5);
  assert.equal(split.desktop_ui_cpu_percent, 12.0);
  assert.ok(split.child_agent_share_percent > 79);
  assert.equal(split.per_agent_cpu_percent['child-agent:claude'], 42.0);
});

test('OT-38.23: shows memory growth per long-lived view during diagnostics', () => {
  const growth = analyzeViewMemoryGrowth([
    { view_id: 'main', route: '/threads', timestamp_secs: 0, rss_mb: 120 },
    { view_id: 'main', route: '/threads', timestamp_secs: 3600, rss_mb: 175 },
    { view_id: 'otto-tray', route: '/tray', timestamp_secs: 0, rss_mb: 44 },
    { view_id: 'otto-tray', route: '/tray', timestamp_secs: 3600, rss_mb: 47 },
  ]);
  assert.equal(growth[0].view_id, 'main');
  assert.equal(growth[0].delta_mb, 55);
  assert.equal(growth[0].flagged_growth, true);
  assert.equal(growth[1].view_id, 'otto-tray');
  assert.equal(growth[1].flagged_growth, false);
});

test('OT-38.24: compares interaction latency before and after an upgrade', () => {
  const cmp = compareUpgradeLatency(
    '0.8.5',
    [
      { operation: 'ui.tab_switch', p50_ms: 14, p95_ms: 35, samples: 200 },
      { operation: 'ui.command_palette', p50_ms: 28, p95_ms: 80, samples: 120 },
    ],
    '0.8.6',
    [
      { operation: 'ui.tab_switch', p50_ms: 12, p95_ms: 22, samples: 210 },
      { operation: 'ui.command_palette', p50_ms: 48, p95_ms: 130, samples: 140 },
    ],
  );
  assert.equal(cmp.verdict, 'regressed');
  assert.equal(cmp.regressed_count, 1);
  assert.equal(cmp.improved_count, 1);
  assert.equal(cmp.operations[0].operation, 'ui.command_palette');
  assert.equal(cmp.operations[0].status, 'regressed');
  assert.equal(cmp.operations[1].status, 'improved');
});

test('OT-38.27: generates local diagnostic summary with component health, last contact, and redaction preview', () => {
  const summary = buildLocalDiagnosticSummary({
    appVersion: '0.8.6',
    daemonVersion: '0.8.6',
    generatedAt: 1_700_000_500,
    components: [
      {
        component: 'daemon',
        status: 'healthy',
        last_successful_contact_at: 1_700_000_498,
        detail: 'db /Users/alice/otto.db token=sk-secret999 ok',
      },
      {
        component: 'updater',
        status: 'degraded',
        last_successful_contact_at: 1_700_000_100,
        detail: 'check https://github.com/o/r contact alice@example.com',
      },
    ],
  });
  assert.equal(summary.components.length, 2);
  assert.equal(summary.components[0].last_successful_contact_at, 1_700_000_498);
  assert.equal(summary.redaction_preview.total_redactions, 4);
  const text = formatDiagnosticSummaryText(summary);
  assert.ok(!text.includes('/Users/alice'));
  assert.ok(!text.includes('sk-secret999'));
  assert.ok(!text.includes('alice@example.com'));
});

test('OT-38.28: reports local state write wait separately from query execution', () => {
  const split = splitStorageTimings([
    { operation: 'sqlite.write_wait', duration_ms: 48 },
    { operation: 'state.write_wait', duration_ms: 72 },
    { operation: 'sqlite.query.sessions', duration_ms: 6 },
    { operation: 'sqlite.query.messages', duration_ms: 14 },
  ]);
  assert.equal(split.write_wait_count, 2);
  assert.equal(split.write_wait_total_ms, 120);
  assert.equal(split.query_exec_count, 2);
  assert.equal(split.query_exec_total_ms, 20);
  assert.ok(split.write_wait_share_percent > 85);
  assert.equal(split.bottleneck, 'local_state_write_wait');
});
