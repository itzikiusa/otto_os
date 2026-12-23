import test from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';
import * as sessionRow from '../src/lib/sessionRow.ts';

function fixture() {
  let row!: (id: string, seq: number, status: string) => void;
  let mcp = false;
  const reads: ReturnType<typeof deferred<unknown>>[] = [];
  const { inboxLive } = loadSource(new URL('../src/modules/threads/threadInbox.svelte.ts', import.meta.url), {
    '../../lib/api/client': { api: { get: () => {
      const read = deferred<unknown>();
      reads.push(read);
      return read.promise;
    } } },
    './runtime/runtimeThreads.svelte': { runtimeThreads: { onSequence: (fn: typeof row) => { row = fn; return () => {}; } } },
    '../../lib/sessionRow': sessionRow,
    '../../lib/live': { onLive: () => () => {} },
    './runtime/mcpAsksStore.svelte': { mcpAsks: { hold: () => () => {}, waiting: () => mcp } },
  });
  const stop = inboxLive.mount();
  inboxLive.ensure('thread');
  return { inboxLive, reads, stop, row, setMcp: (flag: boolean) => { mcp = flag; } };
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

test('reconnect clears a stale approval without hiding MCP or replacing a newer live question', async () => {
  const { inboxLive, reads, stop, row, setMcp } = fixture();
  reads[0].resolve(old);
  await reads[0].promise;
  setMcp(true);
  row('thread', 11, 'idle');
  assert.deepEqual([...inboxLive.kindsOf('thread')], ['permission']);
  setMcp(false);
  row('thread', 12, 'awaiting_permission');
  row('thread', 12, 'awaiting_permission');
  assert.equal(reads.length, 2);
  inboxLive.fold({ session_id: 'thread', sequence: 13, type: 'runtime_request.updated', runtime_request: pending });
  row('thread', 12, 'idle');
  reads[1].resolve({ kind: 'snapshot', snapshot_sequence: 12, snapshot: { runtime_requests: [], turns: [] } });
  await reads[1].promise;
  assert.deepEqual([...inboxLive.kindsOf('thread')], ['question']);
  inboxLive.fold({ session_id: 'thread', sequence: 14, type: 'turn.terminal' });
  assert.deepEqual([...inboxLive.kindsOf('thread')], []);
  stop();
});

test('a waiting thread’s request and a working one’s step come from the same events', async () => {
  const { inboxLive, reads, stop } = fixture();
  reads[0].resolve({ kind: 'snapshot', snapshot_sequence: 10, snapshot: {
    runtime_requests: [{ id: 'r', status: 'pending', kind: 'command' }], turns: [],
    turn_items: [{ type: 'approval_request', status: 'waiting', request_id: 'r', prompt: 'git push' }],
  } });
  await reads[0].promise;
  assert.equal(sessionRow.sessionWants(null, inboxLive.requestOf('thread')), 'wants to run git push');
  inboxLive.fold({ session_id: 'thread', sequence: 11, type: 'runtime_request.updated', runtime_request: { id: 'r', status: 'resolved', kind: 'command' } });
  assert.equal(inboxLive.requestOf('thread'), null);
  const item = (status: string, extra = {}) => ({ session_id: 'thread', sequence: 12, type: 'turn_item.updated', turn_item: { type: 'file_change', status, ...extra } });
  inboxLive.fold(item('running', { parent_item_id: 'sub' }));
  assert.equal(inboxLive.doingOf('thread'), null, 'a subagent’s own steps are its row’s');
  inboxLive.fold(item('running'));
  assert.equal(inboxLive.doingOf('thread'), 'editing files');
  inboxLive.fold({ session_id: 'thread', sequence: 13, type: 'turn.terminal' });
  assert.equal(inboxLive.doingOf('thread'), null);
  stop();
});

test('a large wait list reads only mounted inbox rows, and a stale snapshot can be retried', async () => {
  const { inboxLive, reads, stop, row } = fixture();
  for (let i = 0; i < 200; i++) row('child-' + i, 12, 'awaiting_permission');
  assert.equal(reads.length, 1);
  reads[0].resolve(old);
  await reads[0].promise;
  row('thread', 12, 'awaiting_permission');
  reads[1].resolve(old);
  await reads[1].promise;
  row('thread', 12, 'awaiting_permission');
  assert.equal(reads.length, 3);
  reads[2].resolve({ kind: 'snapshot', snapshot_sequence: 12, snapshot: {runtime_requests: [], turns: []} });
  await reads[2].promise;
  assert.deepEqual([...inboxLive.kindsOf('thread')], []);
  stop();
});
