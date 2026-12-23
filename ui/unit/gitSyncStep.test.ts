import { test } from 'node:test';
import assert from 'node:assert/strict';
import { runningStep, syncStep } from '../src/modules/git/syncStep.ts';

// The header's one sync button is named after the branch's own state: these are
// the only four things it can say.

const at = (over: Partial<{ branch: string; upstream: string | null; ahead: number; behind: number }> = {}) =>
  ({ branch: 'main', upstream: 'origin/main', ahead: 0, behind: 0, ...over });

test('the button names the next step from ahead, behind and upstream', () => {
  assert.deepEqual(syncStep(at(), false), { verb: 'fetch', label: 'Fetch', count: 0 });
  assert.deepEqual(syncStep(at({ behind: 3 }), false), { verb: 'pull', label: 'Pull', count: 3 });
  assert.deepEqual(syncStep(at({ ahead: 2 }), false), { verb: 'push', label: 'Push', count: 2 });
  assert.deepEqual(syncStep(at({ upstream: null }), false), { verb: 'push', label: 'Publish', count: 0 });
});

test('a diverged branch pulls first: its push would be refused', () => {
  assert.deepEqual(syncStep(at({ ahead: 2, behind: 3 }), false), { verb: 'pull', label: 'Pull', count: 3 });
});

test('a detached HEAD or a repository without a remote never offers pull, push or publish', () => {
  assert.equal(syncStep(at({ branch: '(detached)', upstream: null, ahead: 4 }), false).verb, 'fetch');
  assert.equal(syncStep(at({ upstream: null }), true).verb, 'fetch');
});

test('a running verb says so, and publishing is not called pushing', () => {
  assert.equal(runningStep('fetch', 'origin/main').label, 'Fetching…');
  assert.equal(runningStep('pull', 'origin/main').label, 'Pulling…');
  assert.equal(runningStep('push', 'origin/main').label, 'Pushing…');
  assert.equal(runningStep('push', null).label, 'Publishing…');
});
