import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { JenkinsBuildDetail, PrSummary } from '../src/lib/api/types';
import { fullRevision, sameBuild, relatedChanges, type BuildReference } from '../src/modules/ci/jenkins/buildRevision.ts';

const sha = 'd8'.repeat(20);
const reference: BuildReference = {
  job: 'compile', controller: '1', controllerName: 'Kitchen', number: 4,
  revision: sha, branch: 'refs/remotes/origin/main', failed: ['Lint'], stage: 'Lint',
};

test('an exact build needs both the number and a full revision', () => {
  const build: JenkinsBuildDetail = { number: 4, revision: sha.toUpperCase(), display_name: '4', timestamp: 1, duration_ms: 100,
    building: false, causes: [], changes: [], artifacts: [], parameters: [], estimated_duration_ms: 100 };
  assert.equal(sameBuild(reference, build), true);
  assert.equal(sameBuild(reference, { ...build, number: 5 }), false);
  assert.equal(sameBuild(reference, { ...build, revision: '6'.repeat(40) }), false);
  assert.equal(fullRevision('A'.repeat(64)), 'a'.repeat(64));
  for (const revision of ['HEAD', '', undefined, sha.slice(0, 10), sha + '~', 'x'.repeat(40)]) {
    assert.equal(fullRevision(revision), null);
    assert.equal(sameBuild({ ...reference, revision: revision ?? '' }, { ...build, revision }), false);
  }
});

test('same branch and abbreviated PR heads remain suspected, exact revisions sort first', () => {
  const pr = (number: number, source_branch: string, head_sha?: string): PrSummary => ({
    number, source_branch, head_sha, title: 'Menu', author: 'A', target_branch: 'release',
    updated_at: '', url: 'https://example.invalid', state: 'open',
  });
  const rows = [pr(1, 'main', 'c'.repeat(40)), pr(2, 'docs'), pr(3, 'release', sha.slice(0, 12)),
    pr(4, 'other', sha), pr(5, 'main'), pr(6, 'other', 'd8')];
  const matches = relatedChanges(reference, rows);
  assert.deepEqual(matches.map(m => [m.pr.number, m.exact]), [[4, true], [1, false], [3, false], [5, false]]);
  assert.match(matches[1].basis, /different revision/);
  assert.match(matches[2].basis, /abbreviated/);
  assert.deepEqual(relatedChanges({ ...reference, revision: 'main' }, rows), []);
});
