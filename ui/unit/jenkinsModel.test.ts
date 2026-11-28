// Jenkins console model (modules/jenkins/jenkinsModel.ts): the tree's
// visible rows, the job the page opens on, the stage the log lands on, the
// capped log buffer.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { appendLog, emptyLog, landingStage, logRows, openingJob, visibleRows, buildStatus } from '../src/modules/jenkins/jenkinsModel.ts';
import type { JenkinsJob, JenkinsStage } from '../src/lib/api/types/jenkins.ts';

const job = (full: string, kind: JenkinsJob['kind'], extra: Partial<JenkinsJob> = {}): JenkinsJob => ({
  name: full.split('/').pop() ?? full,
  full_name: full,
  kind,
  class: '',
  ...extra,
});
const b = (number: number, timestamp: number, result: string | null, building = false) => ({ number, timestamp, result, building, duration_ms: 1 });

const tree = (): JenkinsJob[] => [
  job('team', 'folder', {
    children: [
      job('team/app', 'pipeline', { last_build: b(4, 400, 'SUCCESS') }),
      job('team/svc', 'multibranch', {
        children: [job('team/svc/main', 'pipeline', { last_build: b(2, 300, 'FAILURE') }), job('team/svc/feature-x', 'pipeline', { last_build: b(1, 200, 'SUCCESS') })],
      }),
    ],
  }),
  job('solo', 'pipeline'),
];

test('the page opens on the most recent failed or running build, then the remembered job', () => {
  assert.equal(openingJob(tree(), 'team/app'), 'team/svc/main');
  const t = tree();
  t[0].children![0].last_build = b(5, 500, null, true);
  assert.equal(openingJob(t, null), 'team/app', 'a newer running build wins');
  const calm = tree();
  calm[0].children![1].children![0].last_build = b(2, 300, 'SUCCESS');
  assert.equal(openingJob(calm, 'team/svc/feature-x'), 'team/svc/feature-x', 'nothing failing: the remembered job');
  assert.equal(openingJob(calm, 'gone'), 'team/app', 'else the newest build');
  assert.equal(openingJob([job('x', 'folder', { children: [] }), job('y', 'pipeline')], null), 'y');
  assert.equal(openingJob([], null), null);
});

test('the tree shows expanded children, and every match with its ancestors while filtering', () => {
  const names = (open: string[], q = '') => visibleRows(tree(), new Set(open), q).map((r) => `${r.depth}:${r.job.full_name}`);
  assert.deepEqual(names([]), ['0:team', '0:solo']);
  assert.deepEqual(names(['team']), ['0:team', '1:team/app', '1:team/svc', '0:solo']);
  assert.deepEqual(names([], 'feature'), ['0:team', '1:team/svc', '2:team/svc/feature-x']);
});

test('the log lands on the failing parallel branch, not its parent; else the running stage', () => {
  const st = (name: string, status: string, children: JenkinsStage[] = []): JenkinsStage => ({ id: name, name, status, start_ms: 0, duration_ms: 0, children });
  assert.equal(landingStage([st('Build', 'success'), st('Test', 'failed', [st('Unit', 'failed'), st('Lint', 'success')]), st('Archive', 'skipped')])?.name, 'Unit');
  assert.equal(landingStage([st('Build', 'success'), st('Deploy', 'failed')])?.name, 'Deploy');
  assert.equal(landingStage([st('Build', 'success'), st('Test', 'running')])?.name, 'Test');
  assert.equal(landingStage([st('Build', 'success')]), null);
});

test('the log buffer keeps whole lines, the unfinished tail, and only the last lines', () => {
  const buf = emptyLog();
  appendLog(buf, 'a\nb', 3);
  assert.deepEqual(logRows(buf), ['a', 'b']);
  appendLog(buf, 'c\nd\ne\n', 3);
  assert.deepEqual(buf.lines, ['bc', 'd', 'e']);
  assert.equal(buf.dropped, 1);
  assert.deepEqual(logRows(buf), ['bc', 'd', 'e']);
});

test('build results read as words', () => {
  assert.equal(buildStatus(b(1, 1, null, true)).label, 'Running');
  assert.equal(buildStatus(b(1, 1, 'FAILURE')).label, 'Failed');
  assert.equal(buildStatus(b(1, 1, 'UNSTABLE')).tone, 'warning');
  assert.equal(buildStatus(b(1, 1, 'ABORTED')).label, 'Aborted');
});
