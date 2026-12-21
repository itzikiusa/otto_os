import { test } from 'node:test';
import assert from 'node:assert/strict';
import { closeSummary, compareFile, groupTransfers, mode, transferTarget } from '../src/modules/connections/sftpReview.ts';
import { loadSource } from './sourceHarness.ts';
import type { SftpTransfer, SftpReviewFile } from '../src/lib/api/types/connections.ts';

const file = { size: 2048, modified: 100, uid: 501, gid: 20, mode: 0o100644 };
const row: SftpReviewFile = {
  remote_path: '/build/output', local_path: '/work/output', local: file,
  remote: { ...file, mode: 0o100600 }, remote_hash: null, local_hash: null,
};
const transfer: SftpTransfer = {
  id: 'job', direction: 'upload', local_path: '/work/first', remote_path: '/build/first',
  bytes: 70, total_bytes: 100, elapsed_secs: 2, status: 'failed', error: 'Connection interrupted', resumable: true,
};

test('size and date matching yields to optional checksum and excludes symlinks and unsupported replacements', () => {
  assert.equal(compareFile(row, true).unchanged, true);
  assert.equal(compareFile({ ...row, remote: { ...file, modified: 1 } }, true).unchanged, false);
  assert.equal(compareFile({ ...row, local_hash: 'a', remote_hash: 'b' }, true).unchanged, false);
  assert.equal(compareFile({ ...row, remote: { ...file, modified: 1 }, local_hash: 'a', remote_hash: 'a' }, true).unchanged, true);
  assert.equal(compareFile({ ...row, remote: { ...file, mode: 0o120777 } }, true).allowed, false);
  assert.equal(compareFile(row, false).allowed, false);
  assert.equal(compareFile({ ...row, remote: null }, false).allowed, true);
  assert.equal(mode(file.mode), '0644');
  assert.equal(mode(row.remote!.mode), '0600');
});

test('unfinished and undispatched files are separated from grouped actionable failures', () => {
  const warning = closeSummary([{ ...transfer, status: 'running' }], [row]);
  assert.match(warning, /continue.*\n\/build\/first/);
  assert.match(warning, /will not start.*\n\/build\/output/);
  const denied = { ...transfer, resumable: false, error: 'Permission denied' };
  const groups = groupTransfers([transfer, denied, { ...denied, id: 'another' }]);
  assert.equal(groups.length, 2);
  assert.match(groups[0][0], /resume/);
  assert.match(groups[1][0], /permission/);
  assert.equal(groups[1][1].length, 2);
});

test('two profiles on one bastion never exchange a reviewed write or retry an interrupted POST', async () => {
  const calls: string[] = [];
  const { sftp } = loadSource(new URL('../src/lib/stores/sftp.svelte.ts', import.meta.url), {
    '../api/client': { api: { post: async (url: string) => { calls.push(url); throw new Error('disconnected'); } } },
  });
  const target = transferTarget({ id: 'first', environment: 'prod', params: { host: 'A', jump: 'gateway' } });
  const req = { direction: 'upload', local_path: row.local_path, remote_path: row.remote_path, verify: { target, reviewed: row } };
  await assert.rejects(sftp.transfer('second', req), /profile changed/);
  await assert.rejects(sftp.transfer('first', req), /disconnected/);
  assert.deepEqual(calls, ['/connections/first/sftp/transfers?overwrite=true']);
});

test('a stale failure fetched before resume cannot settle the new waiter for the same ID', async () => {
  let release!: (value: SftpTransfer[]) => void;
  let gets = 0;
  const { sftp } = loadSource(new URL('../src/lib/stores/sftp.svelte.ts', import.meta.url), {
    '../api/client': { api: {
      get: async () => ++gets === 1 ? new Promise<SftpTransfer[]>(resolve => release = resolve)
        : [{ ...transfer, status: 'completed', verified: true }],
      post: async () => ({ ...transfer, status: 'running' }),
    } },
  }, { setTimeout: (fn: () => void) => { queueMicrotask(fn); return 0; }, clearTimeout() {} });
  const stop = sftp.retainTransferPoller('ssh');
  const resumed = sftp.transfer('ssh', { ...transfer, resume_id: transfer.id });
  await Promise.resolve();
  await Promise.resolve();
  release([transfer]);
  assert.equal((await resumed).verified, true);
  assert.equal(gets, 2);
  stop();
});
