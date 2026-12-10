// Returning to the CI/CD page (modules/ci/jenkins/jenkinsPageMemory.ts and
// the stores it keeps): what the page paints comes from memory with no
// request, the one background refresh after the frame is one read per part,
// and nothing repeats while the page sits idle (DESIGN §11 "Return to the CI
// page"; no new steady polling).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

function boot() {
  const calls: string[] = [];
  const job = { name: 'svc-gateway', full_name: 'svc-gateway', kind: 'pipeline', class: '', last_build: { number: 7, building: false, timestamp: 1, duration_ms: 1, result: 'SUCCESS' } };
  const view = { detail: { number: 7, building: false, result: 'SUCCESS', timestamp: 1, duration_ms: 1, display_name: '#7', estimated_duration_ms: 0, causes: [], parameters: [], changes: [], artifacts: [] }, stages: { source: 'none', stages: [] } };
  const history = { rows: [], total: 0, more_in_jenkins: false, summary: { builds: 0, finished: 0, succeeded: 0, durations: [] } };
  const mod = loadSource(
    new URL('../src/modules/ci/jenkins/jenkinsPageMemory.ts', import.meta.url),
    {
      'modules/ci/jenkins/jenkinsExtApi': {
        jenkinsExtApi: {
          jobsPage: async () => (calls.push('jobs'), { jobs: [job], has_more: false }),
          buildHeader: async () => (calls.push('build'), view),
        },
      },
      'lib/api/jenkins': { jenkinsApi: { history: async () => (calls.push('history'), history) } },
      'lib/api/client': { ApiError: class extends Error {} },
      'lib/storage': { lsGet: () => null, lsSet() {}, lsRemove() {} },
      'lib/win': { winKey: (k: string) => k },
    },
    {},
    { relative: true },
  );
  return { mod, calls };
}

test('a return paints the kept tree, build and history from memory without a request, then stays quiet', async () => {
  const { mod, calls } = boot();
  const yes = () => true;
  // First visit: the page reads what it shows.
  const m = mod.pageMemory('c1');
  await m.tree.load('c1', yes);
  m.build.prepareOpen('c1', 'svc-gateway', 7, false);
  await m.build.loadBuild('c1', 'svc-gateway', 7, 'log', true, yes, () => {});
  await m.history.open('c1', 'svc-gateway', yes);
  m.jobView = { job: 'svc-gateway', view: { builds: [], parameters: [], can_build: false } };
  assert.deepEqual([...calls], ['jobs', 'build', 'history']);

  // Leave and return: the console mounts again on the same memory.
  calls.length = 0;
  const back = mod.pageMemory('c1');
  assert.equal(back, m, 'the same stores');
  assert.equal(back.tree.tree.length, 1);
  assert.equal(back.build.view.detail.number, 7);
  assert.ok(back.history.recent);
  assert.equal(mod.warmFor(back, { job: 'svc-gateway', number: 7 }), true, 'painted from memory');
  assert.deepEqual([...calls], [], 'no request before paint');

  // After the frame: one refresh per part (the console's afterPaint).
  await back.tree.load('c1', yes);
  await back.history.open('c1', 'svc-gateway', yes, false);
  assert.deepEqual([...calls], ['jobs', 'history']);

  // Idle: nothing the stores scheduled fires.
  await new Promise((r) => setTimeout(r, 300));
  assert.deepEqual([...calls], ['jobs', 'history'], 'nothing repeats while idle');
});

test('memory is per connection and is cold for another build or after sign-out', () => {
  const { mod } = boot();
  const a = mod.pageMemory('c1');
  assert.notEqual(mod.pageMemory('c2'), a);
  assert.equal(mod.warmFor(a, { job: 'svc-gateway', number: 7 }), false, 'nothing loaded yet: cold');
  a.tree.tree = [{ full_name: 'x' }];
  a.jobView = { job: 'x', view: {} };
  a.build.view = { detail: { number: 3 } };
  a.build.number = 3;
  assert.equal(mod.warmFor(a, { job: 'x', number: 3 }), true);
  assert.equal(mod.warmFor(a, { job: 'x', number: 4 }), false, 'another build: cold');
  assert.equal(mod.warmFor(a, { job: 'y', number: 3 }), false, 'another job: cold');
  assert.equal(mod.warmFor(a, null), false);
  mod.clearPageMemory();
  assert.notEqual(mod.pageMemory('c1'), a, 'sign-out drops it');
});
