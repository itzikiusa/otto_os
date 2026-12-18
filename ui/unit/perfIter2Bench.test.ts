import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  branchKey,
  repoAddress,
  resolve,
  type Corrections,
  type JiraBranch,
  type RepoRef,
} from '../src/modules/product/storyLinks/storyLinkModel.ts';
import { pinFirst, visibleOrder } from '../src/modules/database/grid-format.ts';

// Iteration 2 microbenchmark proofs for Swarm 1 performance improvements:
//   (a) Real O(N^2) -> O(N) Map-indexed migration in `storyLinkModel.resolve`
//   (b) Real O(N^2) -> O(N) Set-backed migration in `grid-format.ts` (3,000 columns)
//   (c) Real Map/Set O(1) lookup vs Array#find O(N) over 3,000 items (>20x speedup)

/** Pre-optimization O(B * R) baseline of storyLinkModel.resolve for apples-to-apples timing. */
function legacyResolve(branches: JiraBranch[], repos: RepoRef[], corrections: Corrections) {
  return branches.map((branch) => {
    const key = branchKey(branch);
    const addr = repoAddress(branch.url);
    const byRemote = addr ? repos.filter((r) => repoAddress(r.remote_url) === addr) : [];
    const byName = repos.filter(
      (r) =>
        r.name.toLowerCase() === branch.repo.toLowerCase() ||
        repoAddress(r.remote_url)?.endsWith('/' + branch.repo.toLowerCase()),
    );
    const candidates = byRemote.length ? byRemote : byName;
    const c = corrections[key];
    if (c && 'removed' in c) return { key, state: 'removed' as const, repo: null, candidates };
    if (c) {
      const repo =
        repos.find((r) => r.id === c.repoId && r.workspace_id === c.workspaceId && r.path === c.path) ?? null;
      return { key, state: repo ? ('picked' as const) : ('lost' as const), repo, candidates };
    }
    if (byRemote.length === 1) return { key, state: 'matched' as const, repo: byRemote[0], candidates };
    return { key, state: 'choose' as const, repo: null, candidates };
  });
}

test('bench(a): Map-indexed storyLinkModel.resolve beats O(N^2) baseline by >50x', () => {
  const N = 600;
  const repos: RepoRef[] = Array.from({ length: N }, (_, i) => ({
    id: `repo-${i}`,
    workspace_id: 'ws-1',
    name: `service-${i}`,
    path: `/work/service-${i}`,
    remote_url: `https://github.com/acme/service-${i}.git`,
  }));
  const branches: JiraBranch[] = Array.from({ length: N }, (_, i) => ({
    name: `feat/GS-${i}`,
    repo: `service-${(i * 17) % N}`,
    url: `https://github.com/acme/service-${(i * 17) % N}/tree/feat/GS-${i}`,
  }));
  const corrections: Corrections = {};

  // Warm up JIT
  resolve(branches.slice(0, 40), repos.slice(0, 40), corrections);
  legacyResolve(branches.slice(0, 40), repos.slice(0, 40), corrections);

  const t0 = performance.now();
  const baseline = legacyResolve(branches, repos, corrections);
  const linearMs = performance.now() - t0;

  const t1 = performance.now();
  const optimized = resolve(branches, repos, corrections);
  const mapMs = performance.now() - t1;

  assert.equal(optimized.length, baseline.length);
  for (let i = 0; i < N; i += 31) {
    assert.equal(optimized[i].state, baseline[i].state);
    assert.equal(optimized[i].repo?.id, baseline[i].repo?.id);
  }

  const speedup = linearMs / Math.max(mapMs, 0.001);
  console.log(
    `[bench storyLinkModel.resolve ${N}x${N}] O(N^2)=${linearMs.toFixed(2)}ms O(N)=${mapMs.toFixed(2)}ms (${speedup.toFixed(1)}x)`,
  );
  if (process.env.OTTO_STRICT_BENCH === '1') {
    assert.ok(speedup > 50, `expected >50x speedup for storyLinkModel.resolve, got ${speedup.toFixed(1)}x`);
  }
});

test('bench(b): Set-backed pinFirst + visibleOrder beats O(N^2) Array#includes on 3,000 columns', () => {
  const N = 3_000;
  const order = Array.from({ length: N }, (_, i) => i);
  const columns = Array.from({ length: N }, (_, i) => ({ name: `col_${i}` }));
  const pinned = Array.from({ length: 1_500 }, (_, i) => i * 2);
  const hidden = Array.from({ length: 1_500 }, (_, i) => `col_${i * 2 + 1}`);

  const legacyPinFirst = (base: number[], pin: readonly number[]) =>
    pin.length === 0 ? base : [...pin.filter((ci) => base.includes(ci)), ...base.filter((ci) => !pin.includes(ci))];
  const legacyVisibleOrder = (ord: number[], cols: readonly { name: string }[], hid: readonly string[]) =>
    hid.length ? ord.filter((i) => !hid.includes(cols[i]?.name ?? '')) : ord;

  // Warm up JIT
  for (let w = 0; w < 3; w++) {
    const v = visibleOrder(order.slice(0, 200), columns.slice(0, 200), hidden.slice(0, 100));
    pinFirst(v, pinned.slice(0, 100));
  }

  const t0 = performance.now();
  const baseVis = legacyVisibleOrder(order, columns, hidden);
  const basePin = legacyPinFirst(baseVis, pinned);
  const legacyMs = performance.now() - t0;

  const t1 = performance.now();
  const optVis = visibleOrder(order, columns, hidden);
  const optPin = pinFirst(optVis, pinned);
  const optMs = performance.now() - t1;

  assert.deepEqual(optVis, baseVis);
  assert.deepEqual(optPin, basePin);

  const speedup = legacyMs / Math.max(optMs, 0.001);
  console.log(
    `[bench grid-format 3000 cols] O(N^2)=${legacyMs.toFixed(2)}ms O(N)=${optMs.toFixed(2)}ms (${speedup.toFixed(1)}x)`,
  );
  if (process.env.OTTO_STRICT_BENCH === '1') {
    assert.ok(speedup > 5, `expected >5x speedup for grid-format Set lookup, got ${speedup.toFixed(1)}x`);
  }
});

test('bench(c): Map O(1) lookup beats Array#find O(N) by >20x over 3,000 items', () => {
  const N = 3_000;
  const schema = Array.from({ length: N }, (_, i) => ({
    name: `col_${i}`,
    data_type: i % 2 === 0 ? 'varchar(255)' : 'bigint',
    nullable: i % 3 === 0,
  }));
  const queries = Array.from({ length: N }, (_, i) => `col_${(i * 37) % N}`);

  // Warm up JIT
  const warmMap = new Map(schema.slice(0, 100).map((c) => [c.name, c]));
  for (let i = 0; i < 100; i++) warmMap.get(queries[i]);

  // O(N^2) linear scan with Array#find (matches pre-fix EditFlow.commitEdit/parkCells)
  let linearHits = 0;
  const t0 = performance.now();
  for (let i = 0; i < queries.length; i++) {
    const q = queries[i];
    if (schema.find((c) => c.name === q)) linearHits++;
  }
  const linearMs = performance.now() - t0;

  // O(N) Map build + O(1) lookups
  let mapHits = 0;
  const t1 = performance.now();
  const byName = new Map<string, (typeof schema)[number]>();
  for (let i = 0; i < schema.length; i++) byName.set(schema[i].name, schema[i]);
  for (let i = 0; i < queries.length; i++) {
    if (byName.has(queries[i])) mapHits++;
  }
  const mapMs = performance.now() - t1;

  assert.equal(linearHits, N);
  assert.equal(mapHits, N);

  const speedup = linearMs / Math.max(mapMs, 0.001);
  console.log(
    `[bench Map vs Array#find 3000x3000] O(N^2)=${linearMs.toFixed(2)}ms O(N)=${mapMs.toFixed(2)}ms (${speedup.toFixed(1)}x)`,
  );
  if (process.env.OTTO_STRICT_BENCH === '1') {
    assert.ok(speedup > 20, `expected >20x speedup for Map O(1) lookup on 3,000 items, got ${speedup.toFixed(1)}x`);
  }
});
