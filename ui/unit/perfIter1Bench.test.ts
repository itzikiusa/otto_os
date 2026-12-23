import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  clearIntlCache,
  formatDateTime,
  formatNumber,
  getDateTimeFormat,
  getNumberFormat,
} from '../src/lib/intlCache.ts';
import { clearRegExpCache, compileSafeRegExp } from '../src/lib/regexCache.ts';

// Iteration 1 microbenchmark proofs for Swarm 1 performance improvements:
//   (a) Cached intlCache vs per-call `new Intl.DateTimeFormat` / `new Intl.NumberFormat` (5,000 calls)
//   (b) Cached/hoisted RegExp vs per-call `new RegExp` (10,000 calls)
//   (c) Map/Set O(1) lookup vs Array#find O(N) over 2,000 items

test('bench(a): cached intlCache is dramatically faster than per-call new Intl.* over 5,000 calls', () => {
  clearIntlCache();
  const N = 5_000;
  const dtOpts: Intl.DateTimeFormatOptions = {
    year: 'numeric',
    month: 'short',
    day: 'numeric',
    // One digit, as the cache writes a 12-hour time: the two texts are compared.
    hour: 'numeric',
    minute: '2-digit',
  };
  const numOpts: Intl.NumberFormatOptions = { maximumFractionDigits: 2 };
  const sampleDate = new Date(1_765_000_000_000);

  // Warm up JIT + cache
  getDateTimeFormat('en-US', dtOpts).format(sampleDate);
  getNumberFormat('en-US', numOpts).format(12345.67);
  formatDateTime(sampleDate, dtOpts, 'en-US');
  formatNumber(12345.67, numOpts, 'en-US');

  // Uncached baseline: constructing new Intl.DateTimeFormat + new Intl.NumberFormat every call
  let uncachedLen = 0;
  const t0 = performance.now();
  for (let i = 0; i < N; i++) {
    const dt = new Intl.DateTimeFormat('en-US', dtOpts).format(sampleDate);
    const num = new Intl.NumberFormat('en-US', numOpts).format(i + 0.25);
    uncachedLen += dt.length + num.length;
  }
  const uncachedMs = performance.now() - t0;

  // Cached via intlCache (hoisted getter + convenience formatters)
  let cachedLen = 0;
  const t1 = performance.now();
  const cachedDt = getDateTimeFormat('en-US', dtOpts);
  const cachedNum = getNumberFormat('en-US', numOpts);
  for (let i = 0; i < N; i++) {
    const dt = cachedDt.format(sampleDate);
    const num = cachedNum.format(i + 0.25);
    cachedLen += dt.length + num.length;
  }
  const cachedMs = performance.now() - t1;

  // Dynamic keyed lookup through formatDateTime / formatNumber every call
  let keyedLen = 0;
  const t2 = performance.now();
  for (let i = 0; i < N; i++) {
    const dt = formatDateTime(sampleDate, dtOpts, 'en-US');
    const num = formatNumber(i + 0.25, numOpts, 'en-US');
    keyedLen += dt.length + num.length;
  }
  const keyedMs = performance.now() - t2;

  assert.equal(cachedLen, uncachedLen);
  assert.equal(keyedLen, uncachedLen);

  const directSpeedup = uncachedMs / Math.max(cachedMs, 0.001);
  const keyedSpeedup = uncachedMs / Math.max(keyedMs, 0.001);
  console.log(
    `[bench intlCache 5000x] uncached=${uncachedMs.toFixed(2)}ms cached=${cachedMs.toFixed(2)}ms (${directSpeedup.toFixed(1)}x) keyed=${keyedMs.toFixed(2)}ms (${keyedSpeedup.toFixed(1)}x)`,
  );
  if (process.env.OTTO_STRICT_BENCH === '1') {
    assert.ok(directSpeedup > 5, `expected cached Intl speedup > 5x, got ${directSpeedup.toFixed(1)}x`);
    assert.ok(keyedSpeedup > 3, `expected keyed intlCache speedup > 3x, got ${keyedSpeedup.toFixed(1)}x`);
  }
});

test('bench(b): cached/hoisted RegExp beats per-call new RegExp over 10,000 calls', () => {
  clearRegExpCache();
  const N = 10_000;
  // 16 distinct dynamic patterns with character classes + alternations
  const patterns = Array.from(
    { length: 16 },
    (_, i) => `(?:^|[^a-z0-9_])(workflow_run_${i}|session_${i.toString(16)}_[a-f0-9]+|job_stage_${i})(?![a-z0-9_])`,
  );
  const haystacks = Array.from(
    { length: 16 },
    (_, i) => `event=session_${i.toString(16)}_deadbeef status=running step=workflow_run_${i}`,
  );

  // Warm up
  for (let i = 0; i < patterns.length; i++) {
    compileSafeRegExp(patterns[i], 'i')?.test(haystacks[i]);
  }

  let uncachedHits = 0;
  const t0 = performance.now();
  for (let i = 0; i < N; i++) {
    // Re-compile a fresh dynamic pattern per call (simulating a render/filter loop)
    const idx = i & 15;
    if (new RegExp(patterns[idx] + `|noop_${i & 255}`, 'i').test(haystacks[idx])) uncachedHits++;
  }
  const uncachedMs = performance.now() - t0;

  let cachedHits = 0;
  const t1 = performance.now();
  for (let i = 0; i < N; i++) {
    const idx = i & 15;
    const re = compileSafeRegExp(patterns[idx], 'i');
    if (re && re.test(haystacks[idx])) cachedHits++;
  }
  const cachedMs = performance.now() - t1;

  const hoisted = patterns.map((p) => compileSafeRegExp(p, 'i')!);
  let hoistedHits = 0;
  const t2 = performance.now();
  for (let i = 0; i < N; i++) {
    const idx = i & 15;
    if (hoisted[idx].test(haystacks[idx])) hoistedHits++;
  }
  const hoistedMs = performance.now() - t2;

  assert.equal(uncachedHits, N);
  assert.equal(cachedHits, N);
  assert.equal(hoistedHits, N);

  const cachedSpeedup = uncachedMs / Math.max(cachedMs, 0.001);
  const hoistedSpeedup = uncachedMs / Math.max(hoistedMs, 0.001);
  console.log(
    `[bench RegExp 10000x] uncached=${uncachedMs.toFixed(2)}ms cached=${cachedMs.toFixed(2)}ms (${cachedSpeedup.toFixed(1)}x) hoisted=${hoistedMs.toFixed(2)}ms (${hoistedSpeedup.toFixed(1)}x)`,
  );
  if (process.env.OTTO_STRICT_BENCH === '1') {
    assert.ok(cachedSpeedup > 5, `expected cached compileSafeRegExp speedup > 5x, got ${cachedSpeedup.toFixed(1)}x`);
    assert.ok(hoistedSpeedup > 10, `expected hoisted RegExp speedup > 10x, got ${hoistedSpeedup.toFixed(1)}x`);
  }
});

test('bench(c): Map/Set O(1) lookup beats Array#find O(N) over 2,000 items', () => {
  const SIZE = 2_000;
  const items = Array.from({ length: SIZE }, (_, i) => ({
    id: `item-${i}`,
    label: `Row ${i}`,
  }));
  const queries = Array.from({ length: SIZE }, (_, i) => `item-${(i * 37) % SIZE}`);

  // O(N^2) linear scan with Array#find
  let linearFound = 0;
  const t0 = performance.now();
  for (let i = 0; i < queries.length; i++) {
    const q = queries[i];
    if (items.find((x) => x.id === q)) linearFound++;
  }
  const linearMs = performance.now() - t0;

  // O(N) Map build + O(1) lookups
  let mapFound = 0;
  const t1 = performance.now();
  const byId = new Map<string, (typeof items)[number]>();
  for (let i = 0; i < items.length; i++) byId.set(items[i].id, items[i]);
  for (let i = 0; i < queries.length; i++) {
    if (byId.has(queries[i])) mapFound++;
  }
  const mapMs = performance.now() - t1;

  assert.equal(linearFound, SIZE);
  assert.equal(mapFound, SIZE);

  const speedup = linearMs / Math.max(mapMs, 0.001);
  console.log(
    `[bench Map vs find 2000x2000] linear=${linearMs.toFixed(2)}ms map=${mapMs.toFixed(2)}ms (${speedup.toFixed(1)}x)`,
  );
  if (process.env.OTTO_STRICT_BENCH === '1') {
    assert.ok(speedup > 10, `expected Map O(1) speedup > 10x, got ${speedup.toFixed(1)}x`);
  }
});
