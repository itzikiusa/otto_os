// Jenkins console model (modules/ci/jenkins/jenkinsModel.ts): the tree's
// visible rows, the job the page opens on, the stage the log lands on.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  buildStatus,
  checkoutGroups,
  endedDeployCount,
  stageLocations,
  computePopoverPlacement,
  isRebuildCauseFor,
  jobLabel,
  keepLoaded,
  landingStage,
  openingJob,
  stagePauses,
  stageAccessibleLabel,
  stageTooltip,
  visibleRows,
  type PagedJenkinsJob,
} from '../src/modules/ci/jenkins/jenkinsModel.ts';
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

test('the Environments refresh count includes deploy stages inside matrix cells', () => {
  const stage = (name: string, status: string, children: JenkinsStage[] = []): JenkinsStage =>
    ({ id: name, name, status, start_ms: 0, duration_ms: 0, children });
  const deploy = stage('Deploy app', 'running');
  const stages = [
    stage('Deploy assets', 'success'),
    stage('Matrix', 'running', [
      stage('Linux', 'running', [stage('Test', 'success'), deploy]),
      stage('Windows', 'skipped', [stage('Deploy app', 'skipped')]),
    ]),
  ];
  assert.equal(endedDeployCount(stages), 1);
  deploy.status = 'success';
  assert.equal(endedDeployCount(stages), 2);
  deploy.status = 'failure';
  assert.equal(endedDeployCount(stages), 2);
});

test('a nested pause refreshes approvals and excludes its matrix and later stages from the prior count', () => {
  const stage = (id: string, status: string, children: JenkinsStage[] = []): JenkinsStage =>
    ({ id, name: id, status, start_ms: 0, duration_ms: 0, children });
  const first = stage('check', 'paused');
  const next = stage('release', 'queued');
  const build = stage('Build', 'success');
  const stages = [
    build,
    stage('Matrix', 'running', [stage('Linux', 'running', [first, next])]),
    stage('Publish', 'queued'),
  ];
  assert.deepEqual(stagePauses(stages), { ids: ['check'], before: [build] });
  first.status = 'success';
  next.status = 'paused';
  assert.deepEqual(stagePauses(stages), { ids: ['release'], before: [build] });
  next.status = 'success';
  assert.deepEqual(stagePauses(stages), { ids: [], before: [] });
});

test('build results read as words', () => {
  assert.equal(buildStatus(b(1, 1, null, true)).label, 'Running');
  assert.equal(buildStatus(b(1, 1, 'FAILURE')).label, 'Failed');
  assert.equal(buildStatus(b(1, 1, 'UNSTABLE')).tone, 'warning');
  assert.equal(buildStatus(b(1, 1, 'ABORTED')).label, 'Aborted');
});

// U8: a re-read of the tree (after a build finishes, after a Scan) reads two
// levels; the folders the person opened deeper than that keep their children.
test('a re-read tree keeps the children loaded since', () => {
  const deep = { name: 'main', full_name: 'org/team/repo/main', kind: 'pipeline' as const, class: 'x' };
  const prev = [{ name: 'org', full_name: 'org', kind: 'folder' as const, class: 'x', children: [
    { name: 'team', full_name: 'org/team', kind: 'folder' as const, class: 'x', children: [
      { name: 'repo', full_name: 'org/team/repo', kind: 'multibranch' as const, class: 'x', children: [deep] }] }] }];
  const next = [{ name: 'org', full_name: 'org', kind: 'folder' as const, class: 'x', children: [
    { name: 'team', full_name: 'org/team', kind: 'folder' as const, class: 'x' }] }];
  const t = keepLoaded(next, prev);
  assert.equal(t[0].children?.[0].children?.[0].children?.[0].full_name, 'org/team/repo/main');
  // A node the new read did load keeps the new read's children.
  const fresh = [{ name: 'org', full_name: 'org', kind: 'folder' as const, class: 'x', children: [] }];
  assert.deepEqual(keepLoaded(fresh, prev)[0].children, []);
});

// U11: multibranch branch jobs arrive URL-encoded.
test('a branch job reads as its real name and filters by it', () => {
  assert.equal(jobLabel('team/svc/feature%2Fx'), 'team/svc/feature/x');
  assert.equal(jobLabel('team/100%'), 'team/100%');
  const tree = [{ name: 'svc', full_name: 'team/svc', kind: 'multibranch' as const, class: 'x', children: [
    { name: 'feature%2Fx', full_name: 'team/svc/feature%2Fx', kind: 'pipeline' as const, class: 'x' },
    { name: 'main', full_name: 'team/svc/main', kind: 'pipeline' as const, class: 'x' }] }];
  assert.deepEqual(visibleRows(tree, new Set(), 'feature/x').map((r) => r.job.full_name), ['team/svc', 'team/svc/feature%2Fx']);
});

// U25: colours, OSC 8 links and charset selects all leave the line.
test('rebuild correlation rejects prefix matches like #123 for #12', () => {
  assert.equal(isRebuildCauseFor(['Rebuilt #12'], 12, 'rebuild'), true);
  assert.equal(isRebuildCauseFor(['Rebuilt #123'], 12, 'rebuild'), false);
  assert.equal(isRebuildCauseFor(['Replayed #120'], 12, 'replay'), false);
  assert.equal(isRebuildCauseFor(['Replayed #12 by alice'], 12, 'replay'), true);
  assert.equal(isRebuildCauseFor(['Replayed #12'], 12, 'rebuild'), false);
  assert.equal(
    isRebuildCauseFor([{ short_description: 'Rebuilt #12', original_number: 12 }], 12, 'rebuild'),
    true,
  );
  assert.equal(
    isRebuildCauseFor([{ short_description: 'Rebuilt #123', original_number: 123 }], 12, 'rebuild'),
    false,
  );
});

test('keepLoaded preserves folder pagination metadata and loaded extra pages', () => {
  const prev: PagedJenkinsJob[] = [
    {
      name: 'team',
      full_name: 'team',
      kind: 'folder',
      class: 'x',
      children_has_more: true,
      children_next_offset: 600,
      children: [
        { name: 'a', full_name: 'team/a', kind: 'pipeline', class: 'x' },
        { name: 'b', full_name: 'team/b', kind: 'pipeline', class: 'x' },
      ],
    },
  ];
  const next: PagedJenkinsJob[] = [
    {
      name: 'team',
      full_name: 'team',
      kind: 'folder',
      class: 'x',
      children_has_more: true,
      children_next_offset: 500,
      children: [{ name: 'a', full_name: 'team/a', kind: 'pipeline', class: 'x' }],
    },
  ];
  const merged = keepLoaded(next, prev);
  assert.deepEqual(
    merged[0].children?.map((c) => c.full_name),
    ['team/a', 'team/b'],
  );
  assert.equal(merged[0].children_has_more, true);
  assert.equal(merged[0].children_next_offset, 600);
});

test('keepLoaded revives an exhausted folder cursor when the fresh read reports more', () => {
  const kid = (n: string): PagedJenkinsJob => ({ name: n, full_name: `team/${n}`, kind: 'pipeline', class: 'x' });
  // Every page was loaded before (cursor exhausted); jobs were added since.
  const prev: PagedJenkinsJob[] = [
    { name: 'team', full_name: 'team', kind: 'folder', class: 'x', children_has_more: false, children: [kid('a'), kid('b'), kid('c')] },
  ];
  const next: PagedJenkinsJob[] = [
    { name: 'team', full_name: 'team', kind: 'folder', class: 'x', children_has_more: true, children_next_offset: 1, children: [kid('a')] },
  ];
  const merged = keepLoaded(next, prev);
  assert.deepEqual(merged[0].children?.map((c) => c.name), ['a', 'b', 'c']);
  assert.equal(merged[0].children_has_more, true, 'Load more stays offered');
  assert.equal(merged[0].children_next_offset, 3, 'resumes after the loaded rows');
});

test('matrix stage accessible labels include full branch ancestry', () => {
  assert.equal(
    stageAccessibleLabel(['Matrix', 'OS=linux'], 'Build', 'Failed', '2 s'),
    'Matrix › OS=linux › Build 2 s · Failed',
  );
  assert.equal(
    stageTooltip(['Matrix', 'OS=mac'], 'Build', 'Succeeded', '1 s'),
    'Matrix › OS=mac › Build · Succeeded · 1 s',
  );
  assert.equal(stageAccessibleLabel([], 'Checkout', 'Succeeded', '0.5 s'), 'Checkout 0.5 s · Succeeded');
});

test('popover placement clamps inside small and resized viewports', () => {
  const placed = computePopoverPlacement(
    { left: 900, top: 700, bottom: 724 },
    { width: 400, height: 300 },
    260,
    340,
  );
  assert.ok(placed.x >= 8 && placed.x + 340 <= 400 - 8, `x out of bounds: ${JSON.stringify(placed)}`);
  assert.ok(placed.y >= 8, `y negative: ${JSON.stringify(placed)}`);
  assert.ok(placed.maxH <= 300 - 16, `maxH exceeds viewport: ${JSON.stringify(placed)}`);
  assert.ok(placed.y + Math.min(260, placed.maxH) <= 300 - 8, `bottom overflows: ${JSON.stringify(placed)}`);
});

test('group repeated full revisions only within a known repository', () => {
  const one = { commit: 'a'.repeat(40), author: 'Dana', message: 'Fix', repository_group: 1 };
  const samePrefix = { ...one, commit: 'a'.repeat(8) + 'b'.repeat(32) };
  const short = { ...one, commit: 'a'.repeat(8) };
  const unknown = { ...one, repository_group: undefined };
  assert.deepEqual(checkoutGroups([one, { ...one, repository_group: 2 }, one, samePrefix, short, short, unknown, unknown])
    .map((g) => g.length), [2, 1, 1, 1, 1, 1, 1]);
});

test('nested stage titles preserve matrix branches when Build is repeated', () => {
  const cell = (id: string, name: string, children: JenkinsStage[] = []): JenkinsStage =>
    ({ id, name, children, start_ms: 1, duration_ms: 1, status: 'failed' });
  const stages = stageLocations([cell('1', 'Matrix', [
    cell('2', 'Linux', [cell('3', 'Build')]), cell('4', 'Mac', [cell('5', 'Build')]),
  ])]);
  assert.equal(stages.get('3')?.path, 'Matrix › Linux › Build');
  assert.equal(stages.get('5')?.path, 'Matrix › Mac › Build');
});
