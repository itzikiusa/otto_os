import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import { setTimeout as delay } from 'node:timers/promises';

const source = fileURLToPath(new URL('./control-fixture.mjs', import.meta.url));
function runner(t, expectedErrors = []) {
  const worker = spawn(process.execPath, [source], { env: {}, stdio: 'pipe' });
  const lines = createInterface({ input: worker.stdout })[Symbol.asyncIterator]();
  // stdout and stderr are independent pipes. 'close' follows the last
  // diagnostic even if the child has already reported its exit code.
  const closed = once(worker, 'close');
  let diagnostics = '';
  worker.stderr.setEncoding('utf8').on('data', text => { diagnostics += text; });
  t.after(async () => {
    worker.stdin.end();
    const [code, signal] = await closed;
    assert.equal(signal, null);
    assert.equal(code, 0);
    assert.equal(diagnostics, expectedErrors.map(reason => 'Fixture request rejected · ' + reason + '\n').join(''));
  });
  async function call(cmd) {
    worker.stdin.write(JSON.stringify(cmd) + '\n');
    const response = await lines.next();
    assert.equal(response.done, false);
    const row = JSON.parse(response.value);
    assert.equal(row.fixture, true);
    return row;
  }
  async function until(id, status) {
    const deadline = Date.now() + 5000;
    while (Date.now() < deadline) {
      const row = await call({ action: 'status', id });
      if (row.status === status) return row;
      await delay(10);
    }
    assert.fail('Missing status ' + status);
  }
  return { call, until };
}
const start = { action: 'start', projects: ['alpha', 'beta'], revision: 'revision-a' };

test('a delayed job cancels independently and a new job has its own revision and result', async t => {
  const { call, until } = runner(t);
  const a = await call({ ...start, scenario: 'delayed' });
  assert.equal(a.status, 'queued');
  await until(a.id, 'running');
  const b = await call({ ...start, revision: 'revision-b' });
  assert.notEqual(b.id, a.id);
  const cancel = { action: 'cancel', id: a.id };
  const stopped = await call(cancel);
  assert.equal(stopped.status, 'cancelled');
  assert.equal(stopped.result, null);
  assert.deepEqual(await call(cancel), stopped);
  const done = await until(b.id, 'finished');
  assert.equal(done.completed, 2);
  assert.deepEqual(done.result, { synthetic: true, jobId: b.id, revision: 'revision-b', projects: start.projects });
  assert.deepEqual(await call({ action: 'cancel', id: b.id }), done);
  assert.deepEqual(await call({ action: 'status', id: a.id }), stopped);
});

test('a single project may finish partially, timeout stays terminal, invalid work stays separate', async t => {
  const { call, until } = runner(t, ['unknown_job', 'invalid_start', 'invalid_start', 'invalid_start']);
  const partial = await call({ ...start, projects: ['alpha'], scenario: 'partial' });
  assert.deepEqual((await until(partial.id, 'partial')).result.projects, ['alpha']);
  const delayed = await call({ ...start, scenario: 'delayed' });
  const timeout = await call({ action: 'timeout', id: delayed.id });
  assert.equal(timeout.status, 'timed_out');
  assert.equal(timeout.result, null);
  assert.deepEqual(await call({ action: 'timeout', id: delayed.id }), timeout);
  assert.deepEqual(await call({ action: 'cancel', id: delayed.id }), timeout);
  assert.deepEqual(await call({ action: 'status', id: delayed.id }), timeout);
  assert.equal((await call({ action: 'status', id: 'unknown' })).error, 'unknown_job');
  for (const projects of [[], ['alpha', 'alpha'], ['.']]) {
    assert.equal((await call({ ...start, projects })).error, 'invalid_start');
  }
});
