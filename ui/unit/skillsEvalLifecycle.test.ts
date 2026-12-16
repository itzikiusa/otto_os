import assert from 'node:assert/strict';
import { test } from 'node:test';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

const iteration = { id: 'i1', status: 'validating', worktree_path: 'tree', agents: [{}] };
const run = { id: 'e1', status: 'running', source_skill: 'review', iterations: [iteration] };

function detail(api: Record<string, unknown>) {
  return componentFunctions(new URL('../src/modules/skills-eval/RunDetail.svelte', import.meta.url),
    ['isActive', 'canRetry', 'retry', 'cancelRun', 'poll', 'applySnapshot'], {
      run, evalId: run.id, disposed: false, retrying: new Set(), cancelling: false, skillsEvalApi: api,
      confirmer: { ask: async () => true }, runSignature: (s: typeof run) => s.status,
      lastSig: run.status, lastAppliedSeq: 0, nextSnapshotSeq: 0, scoreRevision: 0, toasts: { info() {} },
      onupdate() {}, toastError: assert.fail, pollQueued: false, pollInFlight: null,
      seq: { gen: 0 }, pollStaleError: null, lastPollOkAt: null,
    });
}

test('a stopped evaluation with an abandoned validation no longer polls or offers Stop', () => {
  const s = detail({});
  assert.equal(s.isActive(run), true);
  assert.equal(s.isActive({ ...run, status: 'cancelled' }), false);
  assert.equal(s.isActive({ ...run, status: 'error' }), false);
});

test('only settled non-cancelled runs with worktrees accept a validation retry', async () => {
  let calls = 0;
  const s = detail({ retryValidation: async () => { calls++; return run; } });
  await s.retry(iteration, 0);
  s.run = { ...run, status: 'cancelled' };
  await s.retry(iteration, 0);
  s.run = { ...run, status: 'done' };
  await s.retry({ ...iteration, worktree_path: null }, 0);
  assert.equal(calls, 0);
  await s.retry(iteration, 0);
  assert.equal(calls, 1);
});

test('an in-flight poll cannot resurrect a cancelled evaluation', async () => {
  const old = deferred<typeof run>();
  const s = detail({ get: () => old.promise, cancel: async () => ({ ...run, status: 'cancelled' }) });
  const pending = s.poll();
  await s.cancelRun();
  old.resolve(run);
  await pending;
  assert.equal(s.run.status, 'cancelled');
});
