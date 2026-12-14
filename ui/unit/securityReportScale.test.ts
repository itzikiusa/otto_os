import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

function benchmark(kind: 'scale' | 'mixed', args: string[], expectedExit = 0) {
  const cli = fileURLToPath(new URL(`../scripts/security-report-${kind}.mjs`, import.meta.url));
  const result = spawnSync(process.execPath, ['--experimental-strip-types', cli, ...args],
    { encoding: 'utf8', timeout: 30_000 });
  assert.ifError(result.error);
  assert.equal(result.status, expectedExit, result.stdout + result.stderr);
  assert.equal(result.stdout.trimEnd().split('\n').length, 1);
  const summary = JSON.parse(result.stdout);
  assert.equal(summary.version, kind === 'scale' ? 1 : 2);
  assert.equal(summary.suite, kind === 'scale' ? 'saved-report-index' : 'saved-report-mixed');
  assert.equal(summary.synthetic, true);
  assert.equal(summary.status, expectedExit === 0 ? 'passed' : 'invalid');
  return summary;
}

test('saved report index checks the uneven last batch and preserves results across worker counts', () => {
  const args = ['--rows', '10003', '--batch', '3333', '--workers'];
  const parallel = benchmark('scale', [...args, '2']);
  assert.equal(parallel.batches, 4);
  assert.equal(parallel.rows, 10003);
  assert.equal(parallel.verified, 10003);
  assert.equal(parallel.workers, 2);
  const serial = benchmark('scale', [...args, '1']);
  assert.deepEqual(parallel.counts, serial.counts);
  assert.equal(parallel.lookups, serial.lookups);
});

test('one mixed report checks the same accounting as the opt-in scale runs', () => {
  const summary = benchmark('mixed', []);
  assert.equal(summary.reports, 1);
  assert.equal(summary.total, 10000);
  assert.equal(summary.queued + summary.dismissed + summary.pending, summary.total);
  assert.equal(summary.falsePositives, 500);
  assert.equal(summary.reviewRowsVerified, 2500);
  assert.equal(summary.overlappingFilters.partial, 1600);
  assert.equal(summary.overlappingFilters.unassessed, 800);
});

test('invalid benchmark options return JSON without starting a large job', () => {
  benchmark('scale', ['--rows', '0'], 2);
  benchmark('mixed', ['--ten-million', '--hundred-million'], 2);
});
