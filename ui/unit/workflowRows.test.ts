import { test } from 'node:test';
import assert from 'node:assert/strict';
import { libraryRows, splitGoals, workflowRow } from '../src/modules/workflows/list/workflowRows.ts';

const now = Date.parse('2026-11-26T12:00:00Z');
const graph = { nodes: [{ id: 't', kind: 'manual_trigger', name: 'Start', x: 0, y: 0, params: null }, { id: 'a', kind: 'agent_prompt', name: 'A', x: 0, y: 0, params: null }], edges: [] };
const base = { graph, description: '' };
const lr = (x: { id: string; status: string; overview_state?: string; attention?: boolean; ended_at?: string; duration_ms?: number }) =>
  ({ overview_state: null, attention: false, ended_at: null, duration_ms: null, ...x });

test('a workflow that waits on a person says so before anything else', () => {
  const r = workflowRow({ ...base, running_count: 1, last_run: lr({ id: 'r', status: 'running', overview_state: 'needs_you', attention: true }) }, now);
  assert.deepEqual([r.word, r.tone], ['Needs you', 'warning']);
  const held = workflowRow({ ...base, last_run: lr({ id: 'r', status: 'error', overview_state: 'exhausted', attention: true }) }, now);
  assert.deepEqual([held.word, held.tone], ['Out of budget', 'warning']);
});

test('running, failed and finished rows', () => {
  assert.equal(workflowRow({ ...base, running_count: 1, last_run: lr({ id: 'r', status: 'running', overview_state: 'running' }) }, now).word, 'Working');
  assert.equal(workflowRow({ ...base, running_count: 3, last_run: lr({ id: 'r', status: 'running' }) }, now).word, 'Working');
  const failed = workflowRow({ ...base, last_run: lr({ id: 'r', status: 'error', ended_at: '2026-11-26T11:00:00Z', duration_ms: 125_000 }) }, now);
  assert.deepEqual([failed.word, failed.tone, failed.time], ['Failed', 'danger', '1 h ago']);
  assert.equal(failed.duration, '2 min 5 s');
  const done = workflowRow({ ...base, last_run: lr({ id: 'r', status: 'success', overview_state: 'succeeded', ended_at: '2026-11-26T11:58:00Z' }) }, now);
  assert.deepEqual([done.word, done.time, done.duration], ['Done', '2 min ago', '']);
  assert.equal(workflowRow({}, now).word, 'No runs yet');
});

test('the library sorts actual runs before unused workflows and searches step names', () => {
  const wf = { ...base, workspace_id: 'ws', instructions: '', created_by: 'u', created_at: new Date(now).toISOString(), updated_at: new Date(now).toISOString() };
  const unused = { ...wf, name: 'API 1', id: 'unused' };
  const fail = { ...wf, name: 'API 10', id: 'failed', running_count: 1, updated_at: new Date(now - 1000).toISOString(), last_run: lr({ id: 'f', status: 'error', ended_at: new Date(now - 1000).toISOString() }) };
  const done = { ...wf, name: 'API 2', id: 'done', last_run: lr({ id: 'd', status: 'success', ended_at: new Date(now).toISOString() }) };
  const list = [unused, fail, done];
  const wait = { ...unused, last_run: lr({ id: 'w', status: 'running', attention: true }) };
  assert.deepEqual(libraryRows([...list, wait], '', 'needs', 'last-run'), [wait]);
  assert.deepEqual(libraryRows(list, '', 'all', 'last-run'), [fail, done, unused]);
  assert.deepEqual(libraryRows(list, '', 'all', 'name'), [unused, done, fail]);
  assert.deepEqual(libraryRows(list, 'start API', 'all', 'updated'), [unused, done, fail]);
  assert.deepEqual(libraryRows(list, '', 'unused', 'last-run'), [unused]);
  assert.deepEqual(libraryRows(list, '', 'active', 'last-run'), [fail]);
  assert.deepEqual(libraryRows(list, '', 'failed', 'last-run'), [fail]);
  assert.equal(workflowRow(fail, now).word, 'Failed');
});

test('goals fold apart, both keeping the caller\'s sort (Last run / Name)', () => {
  const { workflows, goals } = splitGoals([{ name: 'b' }, { name: 'g', origin: 'goal' }, { name: 'a' }]);
  assert.deepEqual(workflows.map((w) => w.name), ['b', 'a']);
  assert.deepEqual(goals.map((w) => w.name), ['g']);
});
