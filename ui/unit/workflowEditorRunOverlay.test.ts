// The editor's run overlay (modules/workflows/editor/runOverlay.ts): each
// step's glyph + word, its live activity line, elapsed time and "Needs you";
// which run the canvas opens on; the run picker's words.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { initialOverlayRun, nodeOverlay, runBannerWord, runOverlay, runPickLabel } from '../src/modules/workflows/editor/runOverlay.ts';
import { PR_GRAPH, T0, at, node } from './workflowRunFixtures.ts';
import type { WorkflowRun } from '../src/lib/api/types';

const now = T0 + 10 * 60_000;

test('a running step: a glyph and a word, the activity line and elapsed time', () => {
  const o = nodeOverlay(node('n6', 'running', 7, null, { phase: 'working', activity: { phase: 'Reading the contract files', updated_at: at(9), pending_tasks: 0, subagents: [] } }), { now, runState: 'running' });
  assert.deepEqual([o.icon, o.word, o.time, o.line, o.needsYou, o.tone], ['play', 'Working', '3 min', 'Reading the contract files', false, '']);
});

test('a newer daemon’s activity text wins over the phase', () => {
  const activity = { phase: 'Thinking', activity: 'Running the test suite', updated_at: at(9), pending_tasks: 0, subagents: [] };
  assert.equal(nodeOverlay(node('n6', 'running', 7, null, { activity }), { now }).line, 'Running the test suite');
});

test('a step waiting on a person says "Needs you", never by colour alone', () => {
  const asked = nodeOverlay(node('n6', 'running', 7, null, { phase: 'needs_you', attention: { kind: 'question', text: 'Which branch?' } as never }), { now });
  assert.deepEqual([asked.word, asked.icon, asked.needsYou, asked.tone, asked.line], ['Needs you', 'hand', true, 'warning', 'Which branch?']);
  const gate = nodeOverlay(node('n8', 'running', 9, null), { now, approvalNodeId: 'n8' });
  assert.deepEqual([gate.word, gate.line], ['Needs you', 'Waiting for your approval']);
});

test('finished steps: done with the duration, failed with the first line of the error, not run once the run ended', () => {
  const done = nodeOverlay(node('n2', 'success', 0, 38_000, { brief: 'Fetched PROJ-1' }), { now, runState: 'failed' });
  assert.deepEqual([done.icon, done.word, done.time, done.line, done.tone], ['check', 'Done', '38 s', 'Fetched PROJ-1', 'success']);
  const failed = nodeOverlay(node('n5', 'error', 3, 61_000, { error: 'exit 1\nstack…' }), { now, runState: 'failed' });
  assert.deepEqual([failed.icon, failed.word, failed.line, failed.tone], ['warning', 'Failed', 'exit 1', 'danger']);
  assert.equal(nodeOverlay(node('n9', 'pending', null, null), { now, runState: 'failed' }).word, 'Not run');
  assert.equal(nodeOverlay(node('n9', 'pending', null, null), { now, runState: 'running' }).word, 'Not started');
});

test('runOverlay covers only the steps drawn on the canvas', () => {
  const run = { id: 'r', workflow_id: 'w', workspace_id: 'ws', status: 'running', input: {}, started_at: at(0),
    nodes: [node('n1', 'success', 0, 100), node('gone', 'success', 0, 100), node('n2', 'running', 1, null)] } as WorkflowRun;
  const o = runOverlay(run, PR_GRAPH, now);
  assert.deepEqual(Object.keys(o).sort(), ['n1', 'n2']);
  assert.equal(runBannerWord(run, now).word, 'Working 10 min');
});

test('the canvas opens on the run it came from, else the newest live run of this workflow', () => {
  const active = [
    { run_id: 'old', workflow_id: 'w', status: 'running' as const, started_at: at(0) },
    { run_id: 'new', workflow_id: 'w', status: 'pending' as const, started_at: at(5) },
    { run_id: 'other', workflow_id: 'x', status: 'running' as const, started_at: at(9) },
    { run_id: 'held', workflow_id: 'w', status: 'error' as const, started_at: at(9) },
  ];
  assert.equal(initialOverlayRun('w', active, null), 'new');
  assert.equal(initialOverlayRun('w', active, { workflowId: 'w', runId: 'picked' }), 'picked');
  assert.equal(initialOverlayRun('w', active, { workflowId: 'x', runId: 'picked' }), 'new', 'another workflow’s run is not this one');
  assert.equal(initialOverlayRun('z', active, null), null);
});

test('run picker rows say how it went and when it started', () => {
  assert.equal(runPickLabel({ status: 'error', started_at: at(0) }, now, () => '10m ago'), 'Failed · started 10m ago');
  assert.equal(runPickLabel({ status: 'running', started_at: at(0) }, now, () => '10m ago'), 'Working · started 10m ago');
});
