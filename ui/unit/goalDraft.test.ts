// Insights hands off to the Goal form; nothing starts until Start goal (GL13.1) —
// insights/actionHandoff.ts stages, workflows/goal/goalDraft.ts takes.
import { test, describe, before, after, beforeEach } from 'node:test';
import assert from 'node:assert/strict';
import { buildAutomationDraft, stageAutomationDraft } from '../src/modules/insights/actionHandoff.ts';
import { takeStagedGoalDraft } from '../src/modules/workflows/goal/goalDraft.ts';

const store = new Map<string, string>();
const action = { title: 'Cut review wait', metric: 'wait', current: '40m', target: '10m', effort: 'S' as const, ids: ['A1'] };

describe('goalDraft', () => {
  let prevSessionStorage: unknown;
  let hadSessionStorage = false;
  before(() => {
    hadSessionStorage = 'sessionStorage' in globalThis;
    prevSessionStorage = (globalThis as { sessionStorage?: unknown }).sessionStorage;
    (globalThis as { sessionStorage?: unknown }).sessionStorage = {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => void store.set(k, v),
      removeItem: (k: string) => void store.delete(k),
    };
  });
  after(() => {
    if (hadSessionStorage) (globalThis as { sessionStorage?: unknown }).sessionStorage = prevSessionStorage;
    else delete (globalThis as { sessionStorage?: unknown }).sessionStorage;
  });
  beforeEach(() => store.clear());

test('a goal draft is taken once', () => {
  stageAutomationDraft(buildAutomationDraft('goal', action, 'this week'));
  const d = takeStagedGoalDraft();
  assert.equal(d?.title, 'Cut review wait');
  assert.match(d!.prompt, /Metric: wait \(40m → 10m\)/);
  assert.equal(takeStagedGoalDraft(), null);
});

test('a blank draft and a loop to continue are taken too', () => {
  store.set('otto:automation-draft', JSON.stringify({ target: 'goal', title: '', prompt: '' }));
  assert.deepEqual(takeStagedGoalDraft(), { title: '', prompt: '' });
  store.set('otto:automation-draft', JSON.stringify({ target: 'goal', loop_id: 'L1' }));
  assert.deepEqual(takeStagedGoalDraft(), { title: '', prompt: '', loopId: 'L1' });
});

test('a Scheduled Task draft is left for its own page', () => {
  stageAutomationDraft(buildAutomationDraft('scheduled_task', action));
  assert.equal(takeStagedGoalDraft(), null);
  assert.ok(store.size === 1);
});
});
