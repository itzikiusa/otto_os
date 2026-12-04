import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { BackgroundTask, TurnItem } from '../src/lib/api/types';
import { nativeTaskRows } from '../src/modules/threads/runtime/nativeTaskRows.ts';

const card = { id: 'card1', type: 'subagent', description: 'Review', status: 'completed' } as TurnItem;
const bg = (id: string, item_id?: string): BackgroundTask => ({
  id, item_id, kind: 'agent', label: 'Review', started_at: '2026-12-05T12:00:00Z',
});
const notice = (id: string, task_id?: string) => ({
  id, type: 'system_notice', message: 'Background agent finished: Review', status: 'completed',
  ...(task_id ? { task_settlement: { task_id, label: 'Review', kind: 'agent', status: 'completed' } } : {}),
}) as TurnItem;

test('native sidebar keeps same-label tasks with distinct stable ids', () => {
  const rows = nativeTaskRows([card, notice('bg:task2', 'task2'), notice('legacy')], [
    bg('task1', 'card1'), bg('task2'), bg('task3', 'card3'),
  ]);
  assert.deepEqual(rows.map(({ id }) => id), ['card1', 'bg:task2', 'task3']);
});

test('native sidebar keeps one linked card after the provider removes the live task', () => {
  const itemByTask = new Map<string, string>();
  nativeTaskRows([card], [bg('task1', 'card1')], itemByTask);
  const rows = nativeTaskRows([card, notice('bg:task1', 'task1'), notice('bg:task2', 'task2')], [], itemByTask);
  assert.deepEqual(rows.map(({ id }) => id), ['card1', 'bg:task2']);
});

test('native sidebar pairs a settled card with its notice after reload while keeping extra same-label notices', () => {
  const rows = nativeTaskRows([card, notice('bg:task1', 'task1'), notice('bg:task2', 'task2')], []);
  assert.deepEqual(rows.map(({ id }) => id), ['card1', 'bg:task2']);
  const noticeOnly = nativeTaskRows([notice('bg:task1', 'task1'), notice('bg:task2', 'task2')], []);
  assert.deepEqual(noticeOnly.map(({ id }) => id), ['bg:task1', 'bg:task2']);
});

test('swarm background work uses its board selection id until the member card loads', () => {
  const worker = { ...bg('swarm/Review', 'board-card'), kind: 'swarm' };
  const [row] = nativeTaskRows([], [worker]);
  assert.deepEqual([row.id, row.itemId], ['swarm:Review', null]);
  const swarmCard = { ...card, tool_name: 'swarm' } as TurnItem;
  assert.deepEqual(nativeTaskRows([swarmCard], [worker]).map(({ id }) => id), ['card1']);
});
