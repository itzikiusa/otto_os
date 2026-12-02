import { test } from 'node:test';
import assert from 'node:assert/strict';
import { DESKTOP_GATE_SPECS } from '../e2e/gate-specs.ts';
// @ts-expect-error — plain .mjs CI script, no declaration file
import { partitionSpecs, readDesktopGateSpecs } from '../scripts/e2e-shard.mjs';

test('e2e-shard.mjs parses every entry of DESKTOP_GATE_SPECS without drift', () => {
  assert.deepEqual(readDesktopGateSpecs(), [...DESKTOP_GATE_SPECS]);
});

test('e2e-shard.mjs partitions DESKTOP_GATE_SPECS into 10 disjoint non-empty shards covering 100% of specs', () => {
  const buckets: string[][] = partitionSpecs([...DESKTOP_GATE_SPECS], 10);
  assert.equal(buckets.length, 10);
  for (const bucket of buckets) {
    assert.ok(bucket.length > 0);
  }
  const flat = buckets.flat();
  assert.equal(new Set(flat).size, DESKTOP_GATE_SPECS.length);
  assert.deepEqual([...flat].sort(), [...DESKTOP_GATE_SPECS].sort());
});

test('e2e-shard.mjs separates the two heaviest thread specs onto distinct shards', () => {
  const buckets: string[][] = partitionSpecs([...DESKTOP_GATE_SPECS], 10);
  const routeForget = buckets.findIndex((b) => b.includes('desktop-thread-route-forget.spec.ts'));
  const thinking = buckets.findIndex((b) => b.includes('desktop-thread-thinking-toggle.spec.ts'));
  assert.ok(routeForget >= 0);
  assert.ok(thinking >= 0);
  assert.notEqual(routeForget, thinking);
});
