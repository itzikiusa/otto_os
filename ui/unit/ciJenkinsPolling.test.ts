// Polling that matches the build's state (CI ▸ Jenkins speed pass): a log
// that stops growing is read less and less often (8 s at most; a build paused
// on an input step at most once a minute, and an answer reads it at once);
// a running build's live read backs off the same way while nothing changes.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

type Run = (s: AbortSignal) => Promise<unknown>;

function logModel(outline: (kept?: boolean) => unknown, prime = false) {
  const box: { run?: Run; opts?: { ms: number }; nows: unknown[] } = { nows: [] };
  const mod = loadSource(
    new URL('../src/modules/ci/jenkins/log/logModel.svelte.ts', import.meta.url),
    {
      'lib/poll': { pollWhileVisible: (fn: Run, o: { ms: number }) => ((box.run = fn), (box.opts = o), { stop() {}, now: (x: unknown) => box.nows.push(x) }) },
      'lib/loadError': { loadErrorText: String },
      'lib/api/client': { isAbortError: () => false },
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
  const model = new mod.LogModel({ key: 'k', api: { outline: async (_s: AbortSignal, kept?: boolean) => outline(kept), filter: async () => ({ blocks: [] }) } });
  if (prime) model.prime();
  model.start();
  return { model, box, tick: () => box.run!(new AbortController().signal) };
}

test('a log that stops growing is read less often, up to 8 s; it grows: every second again', async () => {
  let lines = 100;
  const { box, tick } = logModel(() => ({ lines, fetched: lines * 10, complete: false, more: true, stages: [] }));
  assert.equal(box.opts!.ms, 1000);
  const seen: number[] = [];
  for (let i = 0; i < 8; i++) {
    await tick();
    seen.push(box.opts!.ms);
  }
  assert.deepEqual(seen, [1000, 1000, 1000, 2000, 4000, 8000, 8000, 8000]);
  lines += 5;
  await tick();
  assert.equal(box.opts!.ms, 1000, 'new lines: back to every second');
});

test('the build page\'s first outline read takes what the daemon has (kept); every poll after it is plain', async () => {
  const kepts: unknown[] = [];
  const { tick } = logModel((kept) => (kepts.push(kept), { lines: 7, fetched: 70, complete: false, more: true, stages: [] }), true);
  await new Promise((r) => setTimeout(r, 0));
  await tick();
  await tick();
  assert.deepEqual(kepts, [true, false, false]);
});

test('a build paused on an input step: its log at most once a minute; the answer reads it at once', async () => {
  const { model, box, tick } = logModel(() => ({ lines: 7, fetched: 70, complete: false, more: true, stages: [] }));
  model.setSlow(true);
  for (let i = 0; i < 12; i++) await tick();
  assert.equal(box.opts!.ms, 60_000);
  assert.deepEqual(box.nows, []);
  model.setSlow(false);
  assert.equal(box.nows.length, 1, 'read now');
  assert.equal(box.opts!.ms, 1000);
});

test('a running build whose live read changes nothing is counted quiet; a change resets it', async () => {
  let stage = 'running';
  const live = () => ({ detail: { result: null, building: true, timestamp: 1, duration_ms: 0, estimated_duration_ms: 0, display_name: '#3' }, stages: { source: 'graph_view', stages: [{ id: '1', name: 'Build', status: stage, children: [] }] } });
  const mod = loadSource(
    new URL('../src/modules/ci/jenkins/jenkinsBuildStore.svelte.ts', import.meta.url),
    {
      'lib/api/client': { ApiError: class extends Error {} },
      'lib/loadError': { loadErrorText: String },
      'modules/ci/jenkins/jenkinsExtApi': { jenkinsExtApi: { buildHeader: async () => ({ ...live(), detail: { ...live().detail, causes: [], parameters: [], changes: [], artifacts: [] } }), buildLive: async () => live() } },
      'modules/ci/jenkins/jenkinsModel': { landingStage: () => null },
      'modules/ci/jenkins/jenkinsViewState': { setJenkinsViewState() {} },
    },
    {},
    { relative: true },
  );
  const store = new mod.JenkinsBuildStore();
  const yes = () => true;
  store.prepareOpen('c1', 'svc', 3, true);
  await store.loadBuild('c1', 'svc', 3, 'log', true, yes, () => {});
  await store.loadLive('c1', 'svc', 3, 'log', yes, () => {});
  await store.loadLive('c1', 'svc', 3, 'log', yes, () => {});
  assert.equal(store.quiet, 2);
  stage = 'success';
  await store.loadLive('c1', 'svc', 3, 'log', yes, () => {});
  assert.equal(store.quiet, 0);
  store.prepareOpen('c1', 'svc', 4, true);
  assert.equal(store.quiet, 0, 'another build starts at the running cadence');
});
