import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { FlowRunSnapshot } from '../src/lib/api/types';
import { phaseAgentThreads } from '../src/modules/threads/flows/flowPhaseThreads.ts';

const time = (seconds: number) => `2026-12-05T08:00:${String(seconds).padStart(2, '0')}Z`;
const stage = (id: string, start: number | null, end: number | null) => ({
  id, title: id, started_at: start === null ? null : time(start), finished_at: end === null ? null : time(end),
});
const agent = (session_id: string | null, start: number, label = '') => ({ session_id, started_at: time(start), label });
const snapshot = (steps: ReturnType<typeof stage>[], agents: ReturnType<typeof agent>[]) => (
  { run: { root_session_id: 'root' }, steps, agents } as FlowRunSnapshot
);

test('Flow phases dive into one distinct worker thread and defer other phases to the monitor', () => {
  const snap = snapshot([stage('Plan', 1, 5), stage('Implement', 6, 10), stage('Review', 11, null), stage('Finish', null, null)], [
    agent('root', 2), agent('planner', 2), agent('planner', 4), agent('worker-1', 7), agent('worker-2', 8),
    agent(null, 12), agent('reviewer', 13),
  ]);
  assert.deepEqual([...phaseAgentThreads(snap)], [['Plan', 'planner'], ['Review', 'reviewer']]);
});

test('Flow phase boundaries never route an ambiguous agent to the wrong phase', () => {
  const steps = [stage('Plan', 1, 5), stage('Review', 5, null)];
  const agents = [agent('planner', 4), agent('reviewer', 5, 'Review · correctness')];
  assert.deepEqual([...phaseAgentThreads(snapshot(steps, agents))], [['Plan', 'planner'], ['Review', 'reviewer']]);
  assert.deepEqual([...phaseAgentThreads(snapshot(steps, [...agents, agent('ambiguous', 5)]))], []);
});
