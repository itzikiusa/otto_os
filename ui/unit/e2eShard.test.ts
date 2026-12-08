import { test } from 'node:test';
import assert from 'node:assert/strict';
import { DB_PR_SPECS, DESKTOP_GATE_SPECS } from '../e2e/gate-specs.ts';
// @ts-expect-error — plain .mjs CI script, no declaration file
import { partitionSpecs, readDesktopGateSpecs } from '../scripts/e2e-shard.mjs';

test('e2e-shard.mjs parses every entry of DESKTOP_GATE_SPECS without drift', () => {
  assert.deepEqual(readDesktopGateSpecs(), [...DESKTOP_GATE_SPECS]);
  assert.deepEqual(readDesktopGateSpecs(undefined, 'DB_PR_SPECS'), [...DB_PR_SPECS]);
});

test('e2e-shard.mjs partitions DESKTOP_GATE_SPECS into 2 disjoint non-empty shards covering 100% of specs', () => {
  const buckets: string[][] = partitionSpecs([...DESKTOP_GATE_SPECS], 2);
  assert.equal(buckets.length, 2);
  for (const bucket of buckets) {
    assert.ok(bucket.length > 0);
  }
  const flat = buckets.flat();
  assert.equal(new Set(flat).size, DESKTOP_GATE_SPECS.length);
  assert.deepEqual([...flat].sort(), [...DESKTOP_GATE_SPECS].sort());
});

test('e2e-shard.mjs separates the two heaviest critical specs onto distinct shards', () => {
  const buckets: string[][] = partitionSpecs([...DESKTOP_GATE_SPECS], 2);
  const threads = buckets.findIndex((b) => b.includes('desktop-threads-clean.spec.ts'));
  const shell = buckets.findIndex((b) => b.includes('desktop-shell.spec.ts'));
  assert.ok(threads >= 0);
  assert.ok(shell >= 0);
  assert.notEqual(threads, shell);
});
