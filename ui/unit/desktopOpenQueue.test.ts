import { strict as assert } from 'node:assert';
import { test } from 'node:test';
import { desktopOpenQueue, type OpenHost } from '../src/shell/desktopOpenQueue.ts';
import type { PhoneDesktopOpenReceipt as Receipt } from '../src/lib/api/types/phone-operations.ts';

const item: Receipt = {
  request_id: 'req1', machine_id: 'paired', workspace_id: 'work',
  route: 'ide', file_path: 'dir/file.ts', line: 11, anchor: 'code',
  desktop_url: 'https://ignored.invalid', queued_at_epoch: 1, idempotent_replay: false, consumed: false,
};
function fixture() {
  const opened = new Set<string>();
  const calls: string[] = [];
  const host: OpenHost = {
    active: () => true,
    machine: async () => 'paired',
    pending: async () => [item],
    opened: id => opened.has(id),
    remember: id => { opened.add(id); },
    open: async row => { assert.deepEqual(row, item); calls.push('open'); return true; },
    acknowledge: async id => { calls.push('ack ' + id); },
  };
  return { calls, host };
}
test('reconnecting across a lost acknowledgement retries only the receipt even after remount', async () => {
  const { calls, host } = fixture();
  const normal = host.acknowledge;
  host.acknowledge = async () => { throw new Error('offline'); };
  await assert.rejects(desktopOpenQueue(host)(), /offline/);
  host.acknowledge = normal;
  const poll = desktopOpenQueue(host);
  await Promise.all([poll(), poll()]);
  assert.deepEqual(calls, ['open','ack req1']);
});
test('a declined workspace change is never retried by background polls', async () => {
  const { calls, host } = fixture();
  host.open = async () => { calls.push('declined'); return false; };
  const poll = desktopOpenQueue(host);
  await poll();
  await poll();
  assert.deepEqual(calls, ['declined']);
});
test('foreign machine, consumed request, outside file and action routes are not opened', async () => {
  const { calls, host } = fixture();
  host.pending = async () => [
    { ...item, machine_id: 'other' }, { ...item, consumed: true },
    { ...item, file_path: '../outside' }, { ...item, route: 'pair/code' },
    { ...item, route: 'ide?collab=invite' }, { ...item, request_id: 'bad/ack' },
  ];
  await desktopOpenQueue(host)();
  assert.deepEqual(calls, []);
});
test('a changed actor between polling and delivery discards the pending reply', async () => {
  const { calls, host } = fixture();
  host.machine = async () => { host.active = () => false; return 'paired'; };
  await desktopOpenQueue(host)();
  assert.deepEqual(calls, []);
});
