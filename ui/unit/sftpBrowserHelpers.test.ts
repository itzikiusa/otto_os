import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  clearRememberedSftpCwd,
  createTokenGate,
  getRememberedSftpCwd,
  isConflictError,
  filterAndSortSftpEntries,
  joinRemotePath,
  modifiedLabel,
  rememberSftpCwd,
  uploadWithOverwrite,
} from '../src/modules/connections/sftpBrowserHelpers.ts';
import type { SftpTransfer } from '../src/lib/api/types';

test('rememberSftpCwd stores bounded cwd strings without retaining entry listings', () => {
  clearRememberedSftpCwd();
  rememberSftpCwd('c1', '/var/log', 2);
  rememberSftpCwd('c2', '/srv/app', 2);
  assert.equal(getRememberedSftpCwd('c1'), '/var/log');
  // c2 is now oldest, so inserting c3 evicts c2 while keeping c1.
  rememberSftpCwd('c3', '/home/deploy', 2);
  assert.equal(getRememberedSftpCwd('c2'), undefined);
  assert.equal(getRememberedSftpCwd('c1'), '/var/log');
  assert.equal(getRememberedSftpCwd('c3'), '/home/deploy');
  clearRememberedSftpCwd();
});

test('Modified sorts by the parsed timestamp, not the month name', () => {
  const e = (name: string, mtime: string, modified?: string) => ({ name, kind: 'file' as const, size: 1, mtime, modified, perms: '-rw-r--r--', symlink_target: null });
  const rows = [e('new', 'Jan 02 09:00', '2026-01-02T09:00'), e('old', 'Mar 03 2025', '2025-03-03')];
  const sorted = filterAndSortSftpEntries(rows, { query: '', showDotfiles: true, sortCol: 'mtime', sortDir: 'asc' });
  assert.deepEqual(sorted.map((r) => r.name), ['old', 'new']);
  assert.equal(modifiedLabel(rows[0]), '2026-01-02 09:00');
  // An older daemon sends no `modified`: the listing's words are shown as before.
  assert.equal(modifiedLabel(e('x', 'Jun 20 12:00')), 'Jun 20 12:00');
});

test('joinRemotePath freezes exact parent directory joins', () => {
  assert.equal(joinRemotePath('/', 'logs'), '/logs');
  assert.equal(joinRemotePath('/var/www', 'releases'), '/var/www/releases');
  assert.equal(joinRemotePath('/var/www/', '/releases'), '/var/www/releases');
});

test('isConflictError matches HTTP 409 conflict errors only', () => {
  assert.equal(isConflictError({ status: 409, message: 'exists' }), true);
  assert.equal(isConflictError({ status: 500, message: 'boom' }), false);
  assert.equal(isConflictError(new Error('network')), false);
});

test('createTokenGate invalidates pending file reads when a newer open or navigation happens', () => {
  const gate = createTokenGate();
  const slowRead = gate.next();
  assert.equal(gate.isCurrent(slowRead), true);
  const fastRead = gate.next();
  assert.equal(gate.isCurrent(slowRead), false);
  assert.equal(gate.isCurrent(fastRead), true);
  gate.invalidate();
  assert.equal(gate.isCurrent(fastRead), false);
});

test('uploadWithOverwrite polls until completion and stops on AbortSignal', async () => {
  let list: SftpTransfer[] = [];
  let polls = 0;
  await uploadWithOverwrite('ssh1', '/tmp/a.txt', '/remote/a.txt', {
    postTransfer: async () => {
      const started: SftpTransfer = {
        id: 't1',
        direction: 'upload',
        local_path: '/tmp/a.txt',
        remote_path: '/remote/a.txt',
        status: 'running',
        bytes: 0,
        total_bytes: 10,
        elapsed_secs: 0,
        error: null,
      };
      list = [started];
      return started;
    },
    loadTransfers: async () => {
      polls++;
      list = [{ ...list[0], status: polls >= 2 ? 'completed' : 'finalizing', bytes: 10 }];
    },
    getTransfers: () => list,
    sleep: async () => {},
  });
  assert.equal(polls, 2);

  const ac = new AbortController();
  ac.abort();
  let polledAfterAbort = 0;
  await uploadWithOverwrite('ssh1', '/tmp/a.txt', '/remote/a.txt', {
    signal: ac.signal,
    postTransfer: async () => ({
      id: 't2',
      direction: 'upload',
      local_path: '/tmp/a.txt',
      remote_path: '/remote/a.txt',
      status: 'running',
      bytes: 0,
      total_bytes: 10,
      elapsed_secs: 0,
      error: null,
    }),
    loadTransfers: async () => {
      polledAfterAbort++;
    },
    getTransfers: () => [],
    sleep: async () => {},
  });
  assert.equal(polledAfterAbort, 0);
});
