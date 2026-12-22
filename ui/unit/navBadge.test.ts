// The sidebar / bottom-nav badge (lib/navBadge.ts) for Workflows: runs that
// wait on a person (needs you, blocked, out of budget) show as a 'needs' count;
// otherwise the running count as 'working'; a paused run counts as neither.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

function badgeFor(states: (string | null)[]) {
  const activeWorkflowRuns = states.map((s, i) => ({ run_id: `r${i}`, ...(s ? { overview: { state: s } } : {}) }));
  const { navBadge } = loadSource(new URL('../src/lib/navBadge.ts', import.meta.url), {
    './stores/factoryNeeds.svelte': { factoryNeeds: { count: 0 } },
    './stores/workspace.svelte': { ws: { activeWorkflowRuns } },
  });
  return navBadge('workflows');
}

test('a run waiting on you outranks the running ones: count of needs-you runs, warning tone', () => {
  const b = badgeFor(['running', 'needs_you', 'blocked', 'exhausted', 'waiting']);
  assert.equal(b.count, 3);
  assert.equal(b.tone, 'needs');
  assert.equal(b.title, '3 waiting on you');
});

test('nothing waits on you: the running count, calm; a paused run is not running', () => {
  const b = badgeFor(['running', 'queued', 'paused', null]);
  assert.equal(b.count, 3, 'an older daemon without overview still counts as running');
  assert.equal(b.tone, 'working');
});

test('an older daemon without an overview: an approval wait still counts as waiting on you (CR1-063)', () => {
  const { navBadge } = loadSource(new URL('../src/lib/navBadge.ts', import.meta.url), {
    './stores/factoryNeeds.svelte': { factoryNeeds: { count: 0 } },
    './stores/workspace.svelte': { ws: { activeWorkflowRuns: [{ run_id: 'r0', status: 'running', waiting_approval: true }, { run_id: 'r1', status: 'running' }] } },
  });
  const b = navBadge('workflows');
  assert.equal(b.count, 1);
  assert.equal(b.tone, 'needs', 'the Runs tab counts it the same way (fallbackState)');
});

test('no active runs, or only paused ones: no badge', () => {
  assert.equal(badgeFor([]), null);
  assert.equal(badgeFor(['paused']), null);
});

test('the Now block\'s running count: working agents + threads + runs neither paused nor waiting on you', () => {
  const activeWorkflowRuns = [
    { run_id: 'a', overview: { state: 'running' } },
    { run_id: 'b', overview: { state: 'paused' } },
    { run_id: 'c', overview: { state: 'needs_you' } },
    { run_id: 'd', status: 'running', waiting_approval: true },
    { run_id: 'e', status: 'running' },
  ];
  const { runningCount } = loadSource(new URL('../src/lib/navBadge.ts', import.meta.url), {
    './stores/factoryNeeds.svelte': { factoryNeeds: { count: 0 } },
    './stores/workspace.svelte': { ws: { activeWorkflowRuns, workingCount: 2, threadsWorkingCount: 1 } },
  });
  assert.equal(runningCount(), 2 + 1 + 2);
});

test('Factory: what waits for the person, in the warning tone; nothing waiting is no badge', () => {
  const factory = (count: number) => loadSource(new URL('../src/lib/navBadge.ts', import.meta.url), {
    './stores/factoryNeeds.svelte': { factoryNeeds: { count } },
    './stores/workspace.svelte': { ws: { activeWorkflowRuns: [] } },
  }).navBadge('factory');
  assert.deepEqual([factory(2).count, factory(2).tone, factory(2).spoken], [2, 'needs', ', 2 waiting on you']);
  assert.equal(factory(0), null);
});
