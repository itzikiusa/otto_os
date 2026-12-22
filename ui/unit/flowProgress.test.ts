import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

// Flow Monitor progress counts (owner 2026-12-09): how many tasks run, are
// done and wait, the parallel cap, and which step of how many is on.

const plural = loadSource(new URL('../src/lib/plural.ts', import.meta.url), {});
const model = loadSource(new URL('../src/modules/factory/flows/flowModel.ts', import.meta.url), { '../../../lib/plural': plural });

const capacity = loadSource(new URL('../src/modules/factory/flows/flowCapacity.ts', import.meta.url), { '../../../lib/plural': plural, './flowModel': model });

const step = (id: string, key: string, status: string) => ({ id, step_key: key, title: key, status });
function snap(statuses: string[], extra: { max_parallel_agents?: number; max_worktrees?: number; max_total_tokens?: number | null; current?: string | null } = {}) {
  return {
    run: {
      status: 'running',
      current_step_id: extra.current === undefined ? 's4' : extra.current,
      config: {
        max_parallel_agents: extra.max_parallel_agents ?? 3,
        max_worktrees: extra.max_worktrees ?? 3,
        max_total_tokens: extra.max_total_tokens ?? null,
        steps: [
          { key: 'plan', kind: 'plan' }, { key: 'tasks', kind: 'task_list' }, { key: 'scan', kind: 'scan' },
          { key: 'build', kind: 'implement' }, { key: 'review', kind: 'task_review' }, { key: 'full', kind: 'full_review' },
          { key: 'docs', kind: 'summary' }, { key: 'final', kind: 'final_summary' },
        ],
      },
    },
    steps: [
      step('s1', 'plan', 'completed'), step('s2', 'tasks', 'completed'), step('s3', 'scan', 'skipped'),
      step('s4', 'build', 'running'), step('s5', 'review', 'pending'), step('s6', 'full', 'pending'),
      step('s7', 'docs', 'pending'), step('s8', 'final', 'pending'),
    ],
    tasks: statuses.map((status, i) => ({ id: `t${i}`, status })),
  };
}

test('8 tasks, 3 in progress, 5 pending: running · done · queued of total, capped at 3', () => {
  const p = capacity.taskProgress(snap(['in_progress', 'in_progress', 'in_progress', 'pending', 'pending', 'pending', 'pending', 'pending']));
  assert.deepEqual({ ...p }, {
    total: 8, running: 3, done: 0, queued: 5, cap: 3,
    tab: '0/8',
    summary: '3 running · 0 done · 5 queued of 8 · up to 3 at a time',
    step: '3 of 8 running, 0 done · up to 3 at a time',
  });
});

test('done and skipped count as done, only active tasks count as running', () => {
  const p = capacity.taskProgress(snap(['done', 'skipped', 'in_review', 'needs_fixes', 'needs_input', 'ready_for_review']));
  assert.equal(p.done, 2);
  assert.equal(p.running, 1);
  assert.equal(p.queued, 0);
  assert.equal(p.cap, null, 'nothing waits: the cap is not what limits it');
  assert.equal(p.tab, '2/6');
  assert.equal(p.summary, '1 running · 2 done · 3 waiting · 0 queued of 6');
});

test('a token cap runs one task at a time, as the engine does', () => {
  const p = capacity.taskProgress(snap(['in_progress', 'pending'], { max_parallel_agents: 4, max_total_tokens: 1000 }));
  assert.equal(p.cap, 1);
  assert.match(p.summary, /up to 1 at a time .*token budget/);
});

test('a ten-agent flow can be constrained by worktrees, and paused tasks are not running', () => {
  const s = snap(['in_progress', 'in_progress', ...Array(8).fill('pending')], { max_parallel_agents: 10, max_worktrees: 2 });
  assert.equal(capacity.taskProgress(s).cap, 2);
  assert.match(capacity.taskProgress(s).summary, /2 at a time .*worktree/);
  const paused = { ...s, run: { ...s.run, status: 'paused' } };
  assert.equal(capacity.taskProgress(paused).running, 0);
  assert.match(capacity.taskProgress(paused).summary, /2 waiting/);
});

test('implementers are reused across tasks: counts come from task status, not agents', () => {
  // 1 agent finished task 1 and now runs task 4; 2 more run tasks 2 and 3.
  const s = { ...snap(['done', 'in_progress', 'in_progress', 'in_progress', 'pending', 'pending']), agents: [
    { id: 'a1', role: 'implementer', task_id: 't3', status: 'running' },
    { id: 'a2', role: 'implementer', task_id: 't1', status: 'running' },
    { id: 'a3', role: 'implementer', task_id: 't2', status: 'running' },
  ] };
  const p = capacity.taskProgress(s);
  assert.equal(p.tab, '1/6', 'task 1 is done though its agent is still running (on task 4)');
  assert.equal(p.summary, '3 running · 1 done · 2 queued of 6 · up to 3 at a time');
});

test('no tasks: no counts', () => {
  assert.equal(capacity.taskProgress(snap([])), null);
});

test('only task steps (implement, task review) carry task counts', () => {
  const s = snap(['pending']);
  const kinds = s.steps.map((st) => model.isTaskStep(s.run, st.step_key));
  assert.deepEqual(kinds, [false, false, false, true, true, false, false, false]);
});

test('Steps tab: step N of M over the shown (not skipped) steps', () => {
  assert.equal(model.stepPosition(snap([])), '3 of 7', 'the skipped scan is not counted');
  assert.equal(model.stepPosition(snap([], { current: null })), null);
  assert.equal(model.stepPosition(snap([], { current: 's3' })), null, 'a skipped current step has no position');
});

test('worker count excludes lock waits, approvals, finished jobs and synthesis', () => {
  const run = { status: 'running' };
  const agent = { status: 'running', label: 'Plan · planner-1', role: 'planner' };
  const agents = [
    agent, { ...agent, finished_at: 'done' }, { ...agent, status: 'waiting_lock' },
    { ...agent, status: 'waiting_input' },
  ];
  assert.equal(capacity.flowActivity({ agents, run }), '1 worker running · 1 waiting for a lock · 1 waiting for input');
  assert.equal(capacity.flowActivity({ agents, run: { status: 'paused' } }), '');
  const judge = { ...agent, role: 'conductor', label: 'Plan · synthesis' };
  assert.equal(capacity.flowActivity({ run, agents: [judge] }), 'Synthesizing results');
});
