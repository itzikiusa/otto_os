// getKept: asks for the daemon's saved copy (kept=1); one it answered from that
// copy (X-Otto-Refreshing: 1) is handed over at once, and the same read with
// fresh=1 follows.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

function load(refreshing: boolean) {
  const gets: string[] = [];
  const raws: string[] = [];
  const mod = loadSource(new URL('../src/lib/api/keptRead.ts', import.meta.url), {
    './client': {
      rawRequest: async (_lane: string, path: string) => (raws.push(path), {
        json: async () => ({ copy: true }),
        headers: new Map(refreshing ? [['x-otto-refreshing', '1']] : []),
      }),
      api: {
        get: async (path: string) => {
          gets.push(path);
          return { copy: false };
        },
      },
    },
  });
  return { getKept: mod.getKept as <T>(p: string, on: (f: Promise<T>) => void) => Promise<T>, gets, raws };
}

test('a saved copy answers at once and the fresh read follows with fresh=1', async () => {
  const { getKept, gets, raws } = load(true);
  let fresh: Promise<unknown> | null = null;
  const first = await getKept('/jenkins/controllers/c1/jobs?paged=true', (f) => (fresh = f));
  assert.deepEqual(first, { copy: true });
  assert.deepEqual(raws, ['/jenkins/controllers/c1/jobs?paged=true&kept=1'], 'only a read that asks gets a copy');
  assert.deepEqual(await fresh, { copy: false });
  assert.deepEqual(gets, ['/jenkins/controllers/c1/jobs?paged=true&fresh=1']);
});

test('a live answer asks nothing more', async () => {
  const { getKept, gets, raws } = load(false);
  let called = false;
  assert.deepEqual(await getKept('/jenkins/controllers/c1/job', () => (called = true)), { copy: true });
  assert.deepEqual(raws, ['/jenkins/controllers/c1/job?kept=1']);
  assert.equal(called, false);
  assert.deepEqual(gets, []);
});
