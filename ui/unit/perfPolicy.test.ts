import { test } from 'node:test';
import assert from 'node:assert/strict';
import { assessNavigation, distribution, navigationExceptions } from '../e2e/perfPolicy.ts';

const profile = 'linux-x64-webkit-dev-debug';
const when = Date.parse('2026-12-14T12:00Z');
const entry = {
  component: 'home', profile, opened: '2026-12-14', expires: '2026-12-28',
  issue: 'https://github.com/example/fixture/issues/123',
  evidence: 'https://github.com/example/fixture/actions/runs/345/artifacts/123',
  reason: 'Tracked rendering delay in the Home page',
};
test('a single delayed sample is attributed to Home and never hidden by a percentile', () => {
  const times = new Array<number>(30).fill(32);
  const before = assessNavigation('home', times, 150, new Map());
  assert.equal(before.status, 'passed');
  times[2] = 231;
  const result = assessNavigation('home', times, 150, new Map());
  assert.equal(result.status, 'failed');
  assert.equal(result.component, 'home');
  assert.deepEqual(result.slow, [{ trial: 3, ms: 231 }]);
  assert.equal(result.stats.p95, 32);
  assert.equal(result.stats.max, 231);
  times[2] = 32;
  assert.deepEqual(assessNavigation('home', times, 150, new Map()), before);
});

test('invalid measurements cannot pass or be excepted', () => {
  for (const ms of [NaN, -1, Infinity]) assert.throws(() => distribution([1, ms]));
  assert.throws(() => distribution([]));
  assert.throws(() => assessNavigation('home', [1], 2, new Map()));
  assert.throws(() => assessNavigation('home', new Array(30).fill(3), NaN, new Map()));
});

test('only a current, component-specific, documented exception can annotate a timing miss', () => {
  const exceptions = navigationExceptions([entry], profile, when);
  const times = new Array(30).fill(151);
  assert.equal(assessNavigation('home', times, 150, exceptions).status, 'excepted');
  assert.equal(assessNavigation('home', times, 150, exceptions).slow.length, 30);
  assert.equal(assessNavigation('git', times, 150, exceptions).status, 'failed');
  assert.equal(navigationExceptions([entry], 'darwin-arm64-webkit-dev-debug', when).size, 0);
  assert.throws(() => navigationExceptions([entry, entry], profile, when));
  for (const bad of [
    { expires: '2026-12-14' }, { expires: '2026-12-29' }, { opened: '2026-12-15' },
    { expires: '2026-12-14T16:00:00' }, { expires: '' }, { reason: 'slow' },
    { issue: '' }, { evidence: '' }, { component: '*' }, { profile: '*' },
  ]) assert.throws(() => navigationExceptions([{ ...entry, ...bad }], profile, when));
});
