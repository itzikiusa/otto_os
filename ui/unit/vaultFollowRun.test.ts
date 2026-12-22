// The open docs run follows the runs list (live updates, B/V2): retried or resolved
// elsewhere it moves on, deleted elsewhere it closes, and one only pushed off the page stays.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { loadSource } from './sourceHarness.ts';

class ApiError extends Error { status: number; constructor(status: number) { super(String(status)); this.status = status; } }
const { followRun } = loadSource(new URL('../src/modules/vault/followRun.ts', import.meta.url), { '../../lib/api/client': { ApiError } });
const run = (id: string, state = 'done') => ({ id, state });
function reader(answer: () => Promise<unknown>) {
  const asked: string[] = [];
  return { asked, read: (id: string) => { asked.push(id); return answer(); } };
}

test('a finished run takes its row when that moved; an active one is polled and left alone', async () => {
  const { asked, read } = reader(async () => ({}));
  const resumed = run('a', 'running');
  assert.equal(await followRun(run('a', 'interrupted'), [run('b'), resumed], read), resumed);
  assert.equal(await followRun(run('a'), [run('a')], read), 'same');
  assert.equal(await followRun(run('a', 'running'), [run('a', 'done')], read), 'same');
  assert.equal(await followRun(run('a', 'running'), [], read), 'same', 'just started, not listed yet');
  assert.equal(await followRun(null, [], read), 'same');
  assert.deepEqual(asked, []);
});

test('a run missing from the list is gone only when the daemon says so', async () => {
  const deleted = reader(async () => { throw new ApiError(404); });
  assert.equal(await followRun(run('a'), [run('b')], deleted.read), 'gone');
  assert.deepEqual(deleted.asked, ['a']);
  assert.equal(await followRun(run('a'), [run('b')], reader(async () => run('a')).read), 'same', 'pushed off the page');
  assert.equal(await followRun(run('a'), [], reader(async () => { throw new Error('offline'); }).read), 'same');
});
