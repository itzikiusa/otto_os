import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { BackgroundTask, TurnItem } from '../src/lib/api/types';
import { nativeTaskRows } from '../src/modules/threads/runtime/nativeTaskRows.ts';

const card = { id: 'card1', type: 'subagent', description: 'Review', status: 'completed' } as TurnItem;

test('native queued, waiting and failed children expose their own progress and evidence', () => {
  const rows = nativeTaskRows([
    { ...card, status: 'pending' },
    { ...card, id: 'child', parent_item_id: 'card1', status: 'waiting', last_tool: 'Read report' } as TurnItem,
    { ...card, id: 'error', status: 'failed', subagent_type: 'worker · gpt-5', error: 'Launch refused' } as TurnItem,
  ], []);
  assert.deepEqual(rows.map((r) => r.status), ['queued', 'needs-you', 'failed']);
  assert.deepEqual([rows[1].parent, rows[1].stepSummary], ['card1', 'Read report']);
  assert.deepEqual([rows[2].sublabel, rows[2].stepSummary], ['worker · gpt-5', 'Launch refused']);
});
const bg = (id: string, item_id?: string): BackgroundTask => ({
  id, item_id, kind: 'agent', label: 'Review', started_at: '2026-12-05T12:00:00Z',
});
test('a Codex launch does not count as a working agent before its receiver exists', () => {
  const launch = { ...card, tool_name: 'spawn_agent', status: 'running' } as TurnItem;
  assert.equal(nativeTaskRows([launch], [])[0].status, 'queued');
  assert.equal(nativeTaskRows([launch], [bg('tid', 'card1')])[0].status, 'running');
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

test('running agy subagent rows show step count and last tool instead of raw prompt', () => {
  const runningWithSteps = {
    id: 'agy-1',
    type: 'subagent',
    tool_name: 'invoke_subagent',
    description: 'Browser Live CDP Engine Upgrader',
    prompt: 'Very long multi-line prompt that should not masquerade as live progress',
    status: 'running',
    tool_uses: 14,
    last_tool: 'Edit cdp.go',
  } as TurnItem;
  const runningNoSteps = {
    id: 'agy-2',
    type: 'subagent',
    tool_name: 'invoke_subagent',
    description: 'DB Explorer Upgrader',
    prompt: 'Long prompt',
    status: 'running',
    tool_uses: 0,
  } as TurnItem;
  const stoppedCard = {
    id: 'agy-3',
    type: 'subagent',
    tool_name: 'invoke_subagent',
    description: 'Killed Worker',
    status: 'cancelled',
    tool_uses: 3,
    last_tool: 'run_command',
  } as TurnItem;
  const rows = nativeTaskRows([runningWithSteps, runningNoSteps, stoppedCard], []);
  assert.equal(rows[0].status, 'running');
  assert.equal(rows[0].stepSummary, '14 steps · Edit cdp.go');
  assert.equal(rows[1].status, 'running');
  assert.equal(rows[1].stepSummary, null);
  assert.equal(rows[2].status, 'stopped');
  assert.equal(rows[2].stepSummary, '3 steps');
});
