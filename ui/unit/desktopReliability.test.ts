import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  apiIncompatible,
  versionMismatchDetail,
  type DaemonReport,
} from '../src/modules/desktop/daemonState.ts';

const report = (over: Partial<DaemonReport>): DaemonReport => ({
  healthy: true,
  installed: true,
  daemon_version: '0.8.6',
  app_version: '0.8.6',
  detail: 'daemon healthy',
  api_version: 1,
  expected_api_version: 1,
  ...over,
});

test('apiIncompatible detects mismatched daemon API versions', () => {
  assert.equal(apiIncompatible(report({})), false);
  assert.equal(apiIncompatible(report({ api_version: null })), false);
  assert.equal(apiIncompatible(report({ api_version: 2, expected_api_version: 1 })), true);
  assert.equal(apiIncompatible(null), false);
});

test('versionMismatchDetail reports incompatible API or desktop/daemon version skew', () => {
  assert.equal(versionMismatchDetail(report({})), null);
  assert.equal(versionMismatchDetail(null), null);

  const apiMsg = versionMismatchDetail(
    report({ api_version: 2, expected_api_version: 1 }),
  );
  assert.ok(apiMsg && apiMsg.includes('Incompatible UI API'), String(apiMsg));

  const skewMsg = versionMismatchDetail(
    report({ daemon_version: '0.8.5', app_version: '0.8.6' }),
  );
  assert.ok(skewMsg && skewMsg.includes('Version mismatch'), String(skewMsg));

  // Unhealthy reports don't raise a spurious version mismatch when daemon_version is null.
  assert.equal(
    versionMismatchDetail(report({ healthy: false, daemon_version: null })),
    null,
  );
});

test('OT-38.15: effectiveReadyVersionForReminder hides deferred staged release across relaunch until expiry', async () => {
  const { effectiveReadyVersionForReminder } = await import('../src/lib/updateReminder.ts');
  const base = {
    channel: 'release',
    phase: 'staged',
    version: '0.9.0',
    restart_deferral: {
      version: '0.9.0',
      until_epoch_secs: 2_000,
      reason: 'for_hours' as const,
      set_at: 1_000,
    },
  };
  assert.equal(effectiveReadyVersionForReminder(base, 1_500), null, 'hidden while active deferral matches version');
  assert.equal(effectiveReadyVersionForReminder(base, 2_000), '0.9.0', 'reappears once deferral expires');
  assert.equal(effectiveReadyVersionForReminder({ ...base, version: '0.9.1' }, 1_500), '0.9.1', 'newer release is not hidden by older deferral');
});

test('OT-38.17: resolveEnabledSidebarModules reads user-enabled modules outside git/ide/threads', async () => {
  const { resolveEnabledSidebarModules, filterReleaseNotesByModules, resolveNoteDestination } = await import('../src/modules/desktop/updatePolicy.ts');
  const map = new Map<string, string>([
    ['otto.builtin.kubernetes', '1'],
    ['otto.builtin.database', '0'],
  ]);
  const enabled = resolveEnabledSidebarModules({ getItem: (k: string) => map.get(k) ?? null });
  assert.ok(enabled.includes('kubernetes'), 'user-enabled kubernetes module included');
  assert.ok(!enabled.includes('database'), 'user-disabled database module excluded');

  const md = `## Highlights
- [kubernetes] Pod log tailing — keeps scroll anchor stable
- [database] Query plan cache — faster explains`;
  const filtered = filterReleaseNotesByModules(md, enabled);
  assert.equal(filtered.length, 1);
  assert.equal(filtered[0].module, 'kubernetes');
  assert.equal(resolveNoteDestination(filtered[0]), 'kubernetes');
  assert.equal(filtered[0].command_id, 'go-kubernetes');
});

test('OT-38.27: updater failure history reports null (unknown) on first failure and preserves prior success timestamp', async () => {
  const {
    emptyFailureHistory,
    recordBackgroundUpdateFailure,
    recordBackgroundUpdateSuccess,
  } = await import('../src/lib/updateReminder.ts');
  const { buildLocalDiagnosticSummary, formatDiagnosticSummaryText } = await import('../src/modules/desktop/diagnostics.ts');

  const firstFail = recordBackgroundUpdateFailure(emptyFailureHistory(), 'offline', 'dns timeout', 5_000);
  assert.equal(firstFail.last_failed_at, 5_000);
  assert.equal(firstFail.last_successful_contact_at, null);
  const sum1 = buildLocalDiagnosticSummary({
    appVersion: '0.8.6',
    daemonVersion: '0.8.6',
    components: [{
      component: 'updater',
      status: 'degraded',
      last_successful_contact_at: firstFail.last_successful_contact_at ?? null,
      detail: firstFail.explanation ?? 'error',
    }],
  });
  assert.equal(sum1.components[0].last_successful_contact_at, null);
  assert.match(formatDiagnosticSummaryText(sum1), /last contact: never/);

  const ok = recordBackgroundUpdateSuccess(4_000);
  const laterFail = recordBackgroundUpdateFailure(ok, 'offline', 'socket reset', 6_000);
  assert.equal(laterFail.last_failed_at, 6_000);
  assert.equal(laterFail.last_successful_contact_at, 4_000);
});
