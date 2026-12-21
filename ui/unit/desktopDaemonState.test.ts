import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  daemonSupervisor,
  watchDaemon,
  installFailed,
  healthyWarning,
  offlineDetail,
  supervisorErrorText,
  type DaemonReport,
} from '../src/modules/desktop/daemonState.ts';

const report = (over: Partial<DaemonReport>): DaemonReport => ({
  healthy: false,
  installed: true,
  daemon_version: null,
  app_version: '0.2.0',
  detail: '',
  ...over,
});

test('the offline screen shows the supervisor detail only while the daemon is down', () => {
  const wedged = report({
    detail: 'daemon loaded but not answering after 40 s — click Restart daemon',
  });
  assert.equal(offlineDetail(wedged), wedged.detail);
  assert.equal(offlineDetail(report({ healthy: true, detail: 'daemon healthy' })), null);
  assert.equal(offlineDetail(report({ detail: '   ' })), null);
  assert.equal(offlineDetail(null), null);
});

test('Reinstall is offered only after a failed install', () => {
  assert.equal(
    installFailed(report({ detail: 'install failed: launchctl bootstrap failed after 20s: 5' })),
    true,
  );
  assert.equal(installFailed(report({ detail: 'install panicked: boom' })), true);
  assert.equal(installFailed(report({ detail: 'daemon loaded but not answering after 40 s' })), false);
  assert.equal(installFailed(report({ healthy: true, detail: 'install failed: stale' })), false);
  assert.equal(installFailed(null), false);
});

test('a failed restart reads as one line', () => {
  assert.equal(supervisorErrorText(new Error(' kickstart: no such process ')), 'kickstart: no such process');
  assert.equal(supervisorErrorText('Could not find service'), 'Could not find service');
  assert.equal(supervisorErrorText(''), 'the daemon did not respond');
});

test('outside the Rune shell every supervisor call is a no-op', async () => {
  assert.equal(await daemonSupervisor.status(), null);
  assert.equal(await daemonSupervisor.start(), null);
  assert.equal(await daemonSupervisor.restart(), null);
  assert.equal(await daemonSupervisor.reinstall(), null);
  const stop = await daemonSupervisor.onState(() => {});
  stop();
});

test('a delayed bootstrap snapshot cannot replace a healthy event or restart the daemon', async () => {
  const events: DaemonReport[] = [];
  let starts = 0;
  let stops = 0;
  const healthy = report({ healthy: true });
  const stop = watchDaemon(r => events.push(r), {
    async onState(cb) { cb(healthy); return () => { stops++; }; },
    async status() { return report({ installed: false }); },
    async start() { starts++; return null; },
  });
  await Promise.resolve();
  assert.deepEqual(events, [healthy]);
  assert.equal(starts, 0);
  stop();
  assert.equal(stops, 1);
});

test('a closed window ignores late supervisor setup and releases its listener', async () => {
  let calls = 0;
  let stops = 0;
  const stop = watchDaemon(() => calls++, {
    async onState() { return () => { stops++; }; },
    async status() { return report({ installed: false }); },
    async start() { calls++; return null; },
  });
  stop();
  await Promise.resolve();
  assert.equal(calls, 0);
  assert.equal(stops, 1);
});

test('a healthy but mismatched daemon is surfaced, not hidden (VS-01)', () => {
  const flagged = report({
    healthy: true,
    daemon_version: '0.8.6-rc.8',
    app_version: '0.8.6-rc.9',
    detail: 'version mismatch: running daemon 0.8.6-rc.8, app 0.8.6-rc.9; install failed: bootout',
  });
  assert.equal(healthyWarning(flagged), flagged.detail);
  assert.match(
    healthyWarning(report({ healthy: true, daemon_version: '0.8.6-rc.8', app_version: '0.8.6-rc.9', detail: 'daemon healthy' })) ?? '',
    /^version mismatch: running daemon 0\.8\.6-rc\.8, app 0\.8\.6-rc\.9/,
  );
  assert.equal(healthyWarning(report({ healthy: true, daemon_version: '0.2.0', detail: 'daemon healthy' })), null);
  assert.equal(healthyWarning(report({ healthy: false, detail: 'version mismatch: x' })), null);
  assert.equal(healthyWarning(null), null);
});
