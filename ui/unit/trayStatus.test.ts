// Menu-bar tray status derivation and writer (lib/trayStatus.ts):
// counts parity with TrayPage.svelte + debounced, change-only, flushable IPC.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { trayStatusCounts, trayStatusWriter } from '../src/lib/trayStatus.ts';

const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));

test('tray counts one live wait per session without collapsing distinct alerts or sessions', () => {
  const waiting = { read: false, kind: 'session', severity: 'info', source_key: 'session:s1:waiting' } as const;
  const alert = { read: false, kind: 'system', severity: 'warn', source_key: null } as const;
  const notices = [
    waiting, { ...waiting, severity: 'warn' as const },
    { ...waiting, source_key: 'session:s2:waiting' },
    alert, alert,
  ];
  assert.equal(trayStatusCounts({ running: 0, approvalsCount: 0, notices }).needsYou, 4);
  const seen = { ...waiting, read: true, created_at: '2026-01-02T00:00:00Z' };
  assert.equal(trayStatusCounts({ running: 0, approvalsCount: 0, notices: [...notices, seen] }).needsYou, 3);
});

test('trayStatusCounts counts pending approvals, unread waiting session notices, and unread non-info alerts', () => {
  const counts = trayStatusCounts({
    running: 3,
    approvalsCount: 2,
    notices: [
      // Unread :waiting session notice (info severity) -> counts once
      { read: false, kind: 'session', severity: 'info', source_key: 'session:s1:waiting' },
      // Unread :waiting session notice (warn severity) -> counts once (not double-counted)
      { read: false, kind: 'session', severity: 'warn', source_key: 'session:s2:waiting' },
      // Unread warn/error non-session alerts -> count
      { read: false, kind: 'system', severity: 'warn', source_key: 'workflow:w1' },
      { read: false, kind: 'system', severity: 'error', source_key: null },
      // Unread plain info notice (not :waiting) -> ignored
      { read: false, kind: 'session', severity: 'info', source_key: 'session:s3:idle' },
      { read: false, kind: 'system', severity: 'info', source_key: null },
      // Read notices (even waiting/error) -> ignored
      { read: true, kind: 'session', severity: 'warn', source_key: 'session:s4:waiting' },
      { read: true, kind: 'system', severity: 'error', source_key: null },
    ],
  });
  assert.deepEqual(counts, { running: 3, needsYou: 6 });
});

test('trayStatusCounts clamps negative and fractional inputs to non-negative integers', () => {
  const counts = trayStatusCounts({
    running: -2.5,
    approvalsCount: -1,
    notices: [],
  });
  assert.deepEqual(counts, { running: 0, needsYou: 0 });
  assert.deepEqual(
    trayStatusCounts({ running: 2.9, approvalsCount: 1.7, notices: [] }),
    { running: 2, needsYou: 1 },
  );
});

test('trayStatusWriter collapses bursts into one write of the final pair', async () => {
  const writes: [number, number][] = [];
  const w = trayStatusWriter((r, n) => void writes.push([r, n]), 20);
  w.set(1, 0);
  w.set(2, 0);
  w.set(2, 1);
  await wait(40);
  assert.deepEqual(writes, [[2, 1]]);
});

test('trayStatusWriter skips unchanged pairs and flush writes immediately over pending work', async () => {
  const writes: [number, number][] = [];
  const w = trayStatusWriter((r, n) => void writes.push([r, n]), 20);
  w.set(1, 2);
  await wait(40);
  w.set(1, 2);
  await wait(40);
  assert.deepEqual(writes, [[1, 2]]);
  w.set(3, 4);
  w.flush(0, 0); // teardown wins over the pending (3, 4)
  await wait(40);
  assert.deepEqual(writes, [[1, 2], [0, 0]]);
  // Flushing the same pair again is a no-op
  w.flush(0, 0);
  assert.deepEqual(writes, [[1, 2], [0, 0]]);
});
