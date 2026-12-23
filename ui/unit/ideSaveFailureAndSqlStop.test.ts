import assert from 'node:assert/strict';
import test from 'node:test';
import { IdeSaveFailures, saveFailureTitle } from '../src/modules/ide/store/ideSaveFailures.ts';
import { sqlStopNote } from '../src/modules/ide/sql/ideSqlStop.ts';

test('autosave failure: first failure notifies, repeats do not stack, success clears', () => {
  const f = new IdeSaveFailures();
  assert.equal(f.fail('/p/a.ts', 'a.ts', 'permission denied'), true);
  assert.equal(f.has('/p/a.ts'), true);
  // Repeated autosave failures update the reason but never show a second notice.
  assert.equal(f.fail('/p/a.ts', 'a.ts', 'SSH connection dropped'), false);
  assert.equal(f.get('/p/a.ts')?.reason, 'SSH connection dropped');
  // Another buffer gets its own notice.
  assert.equal(f.fail('/p/b.ts', 'b.ts', 'disk full'), true);
  // Success clears that buffer only and reports there was something to dismiss.
  assert.equal(f.succeed('/p/a.ts'), true);
  assert.equal(f.has('/p/a.ts'), false);
  assert.equal(f.has('/p/b.ts'), true);
  assert.equal(f.succeed('/p/a.ts'), false);
  // After a success the next failure notifies again.
  assert.equal(f.fail('/p/a.ts', 'a.ts', 'daemon restarted'), true);
  assert.equal(saveFailureTitle('a.ts'), 'Couldn’t save a.ts');
});

test('SQL stop note: only cancelled reads as stopped; the rest say it may still run', () => {
  assert.deepEqual(sqlStopNote('cancelled'), { tone: 'info', text: 'Query stopped.' });
  assert.equal(sqlStopNote(undefined).tone, 'info');
  assert.equal(sqlStopNote('not_running').text, 'The query had already finished.');
  assert.equal(sqlStopNote('aborted').tone, 'warn');
  assert.match(sqlStopNote('aborted').text, /may still finish/);
  assert.equal(sqlStopNote('not_stoppable').tone, 'warn');
  assert.match(sqlStopNote('not_stoppable').text, /still running/);
  const failed = sqlStopNote('failed', 'HTTP 502');
  assert.equal(failed.tone, 'warn');
  assert.match(failed.text, /Couldn’t stop the query \(HTTP 502\)\. It may still be running/);
  assert.doesNotMatch(sqlStopNote('failed').text, /\(\)/);
});
