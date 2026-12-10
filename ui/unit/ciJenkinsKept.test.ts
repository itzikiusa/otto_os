// Coming back to something seen (CI ▸ Jenkins speed pass, round 2): a job's
// newest builds and its History lists repaint from memory, are not read again
// while fresh, and memory is bounded; a finished log comes back whole, a
// running one is stopped and read anew.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

const page = (n: number) => ({ rows: [{ number: n, building: false }], total: 1, more_in_jenkins: false, summary: { builds: 1, finished: 1, succeeded: 1, durations: [] } });

function history() {
  const calls: string[] = [];
  const mod = loadSource(
    new URL('../src/modules/ci/jenkins/jenkinsHistoryStore.svelte.ts', import.meta.url),
    {
      'lib/api/jenkins': { jenkinsApi: { history: async (_c: string, job: string, o: { limit: number }) => (calls.push(job + ':' + o.limit), page(7)) } },
      'lib/loadError': { loadErrorText: String },
      'svelte/reactivity': { SvelteMap: Map },
    },
    {},
    { relative: true },
  );
  return { mod, calls };
}

test('a job seen moments ago repaints its newest builds and History list with no read', async () => {
  const { mod, calls } = history();
  const s = new mod.JenkinsHistoryStore();
  const yes = () => true;
  await s.open('c1', 'svc-a', yes);
  await s.loadTab('c1', 'svc-a', '', 'all', yes);
  await s.open('c1', 'svc-b', yes);
  assert.deepEqual(calls, ['svc-a:30', 'svc-a:50', 'svc-b:30']);
  await s.open('c1', 'svc-a', yes);
  assert.equal(s.recent.rows[0].number, 7, 'painted from memory');
  assert.ok(s.tabs.get('svc-a\n\nall'), 'the History list is kept by query');
  assert.deepEqual(calls.length, 3, 'fresh: no read');
  await s.open('c1', 'svc-a', yes, false);
  assert.equal(calls.length, 4, 'a finished build asks for the newest page again');
});

test('memory keeps the last 30 and drops the oldest', () => {
  const { mod } = history();
  const m = new Map<string, number>();
  for (let i = 0; i < 40; i++) mod.keep(m, 'k' + i, i);
  mod.keep(m, 'k15', 15);
  assert.equal(m.size, 30);
  assert.ok(!m.has('k9') && m.has('k10'), 'oldest gone');
  assert.equal([...m.keys()].at(-1), 'k15', 'touched: newest');
});

function logMod(reads: string[] = []) {
  return loadSource(
    new URL('../src/modules/ci/jenkins/log/logModel.svelte.ts', import.meta.url),
    {
      'lib/poll': { pollWhileVisible: () => ({ stop() {}, now() {} }) },
      'lib/loadError': { loadErrorText: String },
      'lib/api/client': { isAbortError: () => false, api: { long: { get: async (url: string) => (reads.push(url), { complete: false, lines: 1, fetched: 1, stages: [] }) }, get: async () => ({ blocks: [] }) } },
      'modules/ci/jenkins/log/logRows': { tailPatches: () => ({ lines: false, stages: [] }) },
      'lib/components/terminalLinks': { scanTerminalLinks: () => [] },
      'lib/pathLinks/open': {},
      'lib/ideProjectsModel': {},
      'lib/jenkins/replayModel': { normalizeRemote: String },
      'lib/stores/git.svelte': { git: {} },
      'modules/ci/jenkins/log/renderers': {},
      'lib/hl': {},
    },
    {},
    { relative: true },
  );
}

test('a finished log comes back whole; a running one is stopped and made anew', () => {
  const mod = logMod();
  const src = (key: string) => ({ key, api: {} });
  const done = mod.logModelFor(src('a#1'));
  done.outline = { complete: true, lines: 3 };
  mod.releaseLog(done);
  assert.equal(mod.logModelFor(src('a#1')), done, 'kept whole');
  const live = mod.logModelFor(src('a#2'));
  live.outline = { complete: false, lines: 3 };
  mod.releaseLog(live);
  assert.notEqual(mod.logModelFor(src('a#2')), live, 'a running log is read anew');
});

test('opening a build on its Log tab reads the outline beside the build, once', async () => {
  const reads: string[] = [];
  const mod = logMod(reads);
  mod.primeJenkinsLog('c1', 'svc', 9);
  mod.primeJenkinsLog('c1', 'svc', 9);
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(reads.filter((u) => u.includes('/log/outline')).length, 1, 'one read');
});
