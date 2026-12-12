import test from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';

function fixture() {
  const reads: ReturnType<typeof deferred<unknown>>[] = [];
  const { inboxLive } = loadSource(new URL('../src/modules/threads/threadInbox.svelte.ts', import.meta.url), {
    '../../lib/api/client': { api: { get: () => {
      const read = deferred<unknown>();
      reads.push(read);
      return read.promise;
    } } },
    '../../lib/live': { onLive: () => () => {} },
    './runtime/mcpAsksStore.svelte': { mcpAsks: { hold: () => () => {}, waiting: () => false } },
  });
  const stop = inboxLive.mount();
  inboxLive.ensure('thread');
  return { inboxLive, reads, stop };
}

const pending = { id: 'q', status: 'pending', kind: 'question' };
const old = { kind: 'snapshot', snapshot_sequence: 10, snapshot: {
  runtime_requests: [pending], turns: [{ status: 'running', started_at: '2026-12-12T00:00:00Z' }],
} };

test('an early inbox read cannot resurrect an answered question or finished turn', async () => {
  const { inboxLive, reads, stop } = fixture();
  inboxLive.fold({ session_id: 'thread', sequence: 11, type: 'runtime_request.updated', runtime_request: { ...pending, status: 'answered' } });
  inboxLive.fold({ session_id: 'thread', sequence: 12, type: 'turn.terminal' });
  reads[0].resolve(old);
  await reads[0].promise;
  assert.equal(inboxLive.kindsOf('thread').length, 0);
  assert.equal(inboxLive.workingSince('thread'), null);
  stop();
});

test('a new inbox visit reads the current request and ignores the previous visit’s reply', async () => {
  const { inboxLive, reads, stop } = fixture();
  stop();
  const leave = inboxLive.mount();
  inboxLive.ensure('thread');
  assert.equal(reads.length, 2);
  reads[1].resolve({ kind: 'snapshot', snapshot_sequence: 11, snapshot: {
    runtime_requests: [{ ...pending, id: 'new', kind: 'permission' }], turns: [],
  } });
  reads[0].resolve(old);
  await Promise.all(reads.map(r => r.promise));
  assert.deepEqual([...inboxLive.kindsOf('thread')], ['permission']);
  leave();
});
