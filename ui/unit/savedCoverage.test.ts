import assert from 'node:assert/strict';
import { test } from 'node:test';
import { omittedChecks, readCoverage } from '../src/modules/ide/security/savedCoverage.ts';

const zero = { repository: '/app', language: 'Go', family: 'sca', producer: 'Fixture', version: '1', status: 'complete', findings: 0 };
const missing = { ...zero, language: 'Java', version: null, status: 'unavailable', findings: null };
const read = (rows: object[], report = 'r1', roots = ['/app']) =>
  readCoverage(JSON.stringify({ version: 1, report, rows }), 'r1', roots);

test('measured zero never stands in for an unavailable check', () => {
  const rows = [zero, missing, { ...zero, producer: 'Second', status: 'partial', findings: 4 },
    { ...missing, family: 'dast', status: 'skipped' }, { ...missing, family: 'history', status: 'failed' }];
  assert.deepEqual(read(rows).rows, rows);
  assert.throws(() => read([{ ...missing, findings: 0 }]));
  for (const findings of [-1, null, 1.5, 1e20, '0']) assert.throws(() => read([{ ...zero, findings }]));
  assert.throws(() => read([{ ...zero, version: null }]));
});

test('requires matching scope and unique rows and strips unrecognized local metadata on export', () => {
  assert.throws(() => read([zero], 'other'), /different report/);
  assert.throws(() => read([zero], 'r1', ['/app', '/another']), /omits 1 recorded repository\./);
  assert.throws(() => read([zero], 'r1', ['/app', '/another', '/third']), /omits 2 recorded repositories\./);
  assert.throws(() => read([zero], 'r1', ['/another']), /outside/);
  assert.throws(() => read([zero, zero]), /duplicate/);
  assert.throws(() => read([{ ...zero, status: '__proto__' }]));
  assert.throws(() => read([{ ...zero, family: 'unrecognized' }]));
  assert.throws(() => read([]));
  assert.deepEqual(read([{ ...zero, extra: 'private note' }]).rows, [zero]);
});

test('coverage comparisons ignore order, results and version changes but catch substitutions at equal totals', () => {
  const a = read([zero, missing]);
  const b = read([{ ...missing, status: 'skipped' }, { ...zero, version: '2', status: 'partial', findings: 2 }]);
  assert.deepEqual(omittedChecks(a, b), []);
  for (const change of [{ producer: 'Other' }, { family: 'sast' }, { language: 'Rust' }]) {
    const next = read([zero, { ...missing, ...change }]);
    assert.deepEqual(omittedChecks(a, next), [missing]);
    assert.deepEqual(next.rows, [zero, { ...missing, ...change }]);
  }
});

test('coverage comparison keeps repository identity and stops at Clear or a report change', () => {
  const another = { ...zero, repository: '/two/app' };
  const roots = ['/app', '/two/app'];
  const previous = read([zero, another], 'r1', roots);
  const next = read([zero, { ...another, language: 'Rust' }], 'r1', roots);
  assert.deepEqual(omittedChecks(previous, next), [another]);
  assert.deepEqual(omittedChecks(null, next), []);
  assert.deepEqual(omittedChecks(previous, { ...next, report: 'r2' }), []);
});
