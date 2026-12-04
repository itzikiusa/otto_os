import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  exitCodeHint,
  formatEventTime,
  friendlyLogsError,
  logsInstanceMismatchNote,
  parsePodDiagnostics,
  sortResourceEvents,
} from '../src/modules/kubernetes/podDiagnostics.ts';

test('parsePodDiagnostics extracts lastState.terminated, waiting, init containers, and unhealthy conditions', () => {
  const manifest = {
    spec: {
      initContainers: [{ name: 'migrate', image: 'app:1.0' }],
      containers: [{ name: 'gameproviders', image: 'dockerhub.example/gameproviders:6.00.01' }],
    },
    status: {
      initContainerStatuses: [
        { name: 'migrate', ready: true, restartCount: 0, state: { terminated: { reason: 'Completed', exitCode: 0 } } },
      ],
      containerStatuses: [
        {
          name: 'gameproviders',
          ready: true,
          restartCount: 1,
          state: { running: { startedAt: '2026-12-04T09:58:08Z' } },
          lastState: {
            terminated: {
              reason: 'Error',
              exitCode: 2,
              signal: 0,
              message: 'panic: invalid config',
              finishedAt: '2026-12-04T09:58:07Z',
            },
          },
        },
      ],
      conditions: [
        { type: 'Ready', status: 'True' },
        { type: 'ContainersReady', status: 'False', reason: 'ContainersNotReady', message: 'restarting' },
      ],
    },
  };
  const diag = parsePodDiagnostics(manifest);
  assert.equal(diag.containers.length, 2);
  assert.equal(diag.primaryIssue?.name, 'gameproviders');
  assert.equal(diag.primaryIssue?.lastTerminated?.exitCode, 2);
  assert.equal(diag.primaryIssue?.lastTerminated?.message, 'panic: invalid config');
  assert.equal(diag.unhealthyConditions.length, 1);
  assert.equal(diag.unhealthyConditions[0].type, 'ContainersReady');
});

test('sortResourceEvents puts Warnings before Normal and sorts newest first within each group', () => {
  const sorted = sortResourceEvents([
    { type: 'Normal', reason: 'Started', message: 'Container started', count: 2, last_seen: '2026-12-04T09:58:08Z' },
    { type: 'Warning', reason: 'BackOff', message: 'Back-off restarting', count: 3, last_seen: '2026-12-04T09:57:00Z' },
    { type: 'Warning', reason: 'Unhealthy', message: 'Liveness probe failed', count: 1, last_seen: '2026-12-04T09:58:00Z' },
    { type: 'Normal', reason: 'Pulled', message: 'Pulled image', count: 1, last_seen: '2026-12-04T09:56:00Z' },
  ]);
  assert.deepEqual(
    sorted.map((e) => `${e.type}:${e.reason}`),
    ['Warning:Unhealthy', 'Warning:BackOff', 'Normal:Started', 'Normal:Pulled'],
  );
});

test('exitCodeHint, formatEventTime, and friendlyLogsError return crisp operator copy', () => {
  assert.match(exitCodeHint(137), /SIGKILL|OOM/);
  assert.match(exitCodeHint(2, 'Error'), /Application error/);
  assert.equal(exitCodeHint(0, 'OOMKilled'), 'Out of memory (OOMKilled)');

  const nowMs = Date.parse('2026-12-04T10:01:07Z');
  const t = formatEventTime('2026-12-04T09:58:07Z', nowMs);
  assert.equal(t.rel, '3m ago');
  assert.ok(t.full.length > 0);

  const friendly = friendlyLogsError('previous terminated container "app" in pod "p1" not found', true);
  assert.match(friendly, /No previous terminated container logs/);

  // Whole-second comparison: same second is clean, 3 seconds later warns.
  assert.equal(
    logsInstanceMismatchNote({
      expectedPodUid: 'uid-1',
      actualPodUid: 'uid-1',
      expectedFinishedAt: '2026-12-04T09:58:08Z',
      actualFinishedAt: '2026-12-04T09:58:08Z',
    }),
    '',
  );
  assert.match(
    logsInstanceMismatchNote({
      expectedPodUid: 'uid-1',
      actualPodUid: 'uid-1',
      expectedFinishedAt: '2026-12-04T09:58:08Z',
      actualFinishedAt: '2026-12-04T09:58:11Z',
    }),
    /newer restart occurred/,
  );
  assert.match(
    logsInstanceMismatchNote({
      expectedPodUid: 'uid-2',
      actualPodUid: 'uid-1',
      expectedFinishedAt: '2026-12-04T09:58:08Z',
      actualFinishedAt: '2026-12-04T09:58:08Z',
    }),
    /recreated/,
  );
});

test('primaryPreviousIssue ignores never-started sidecars in ImagePullBackOff and picks restarted app', () => {
  const manifest = {
    spec: {
      containers: [{ name: 'sidecar', image: 'bad:tag' }, { name: 'gameproviders', image: 'app:1.0' }],
    },
    status: {
      containerStatuses: [
        { name: 'sidecar', ready: false, restartCount: 0, state: { waiting: { reason: 'ImagePullBackOff', message: 'Back-off pulling image' } } },
        {
          name: 'gameproviders',
          ready: true,
          restartCount: 1,
          state: { running: { startedAt: '2026-12-04T09:58:09Z' } },
          lastState: { terminated: { reason: 'Error', exitCode: 2, finishedAt: '2026-12-04T09:58:08Z' } },
        },
      ],
    },
  };
  const diag = parsePodDiagnostics(manifest);
  assert.equal(diag.primaryIssue?.name, 'sidecar');
  assert.equal(diag.primaryPreviousIssue?.name, 'gameproviders');

  const noRestarts = parsePodDiagnostics({
    spec: { containers: [{ name: 'sidecar', image: 'bad:tag' }] },
    status: {
      containerStatuses: [{ name: 'sidecar', ready: false, restartCount: 0, state: { waiting: { reason: 'ImagePullBackOff' } } }],
    },
  });
  assert.equal(noRestarts.primaryPreviousIssue, null);
});
