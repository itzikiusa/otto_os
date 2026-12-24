// Following a live run (runs/runFollow.ts, runs/runWaits.ts, runWords.ts):
// quiet-for, the activity line, tokens in the progress figure, the follow
// rules and the order of the Needs-you stack.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { followTarget, holdFollow, inFlightSteps, nowAgents, quietMs, quietWords } from '../src/modules/workflows/runs/runFollow.ts';
import { runWaits } from '../src/modules/workflows/runs/runWaits.ts';
import { costWords, liveActivity, runMetrics, stepRowTiming, tokenWords } from '../src/modules/workflows/runs/runWords.ts';
import type { StepEntry, StepItem } from '../src/modules/workflows/runs/stepOrder.ts';
import type { LiveLine } from '../src/lib/api/types/live-line';
import type { NodeActivity, NodeRunState, RunOverview, WorkflowRun } from '../src/lib/api/types';
import { at, node, T0 } from './workflowRunFixtures.ts';

const NOW = T0 + 12 * 60_000;
const act = (extra: Partial<NodeActivity> = {}): NodeActivity => ({ phase: 'Working', updated_at: at(11), pending_tasks: 0, subagents: [], ...extra });
const live = (x: Partial<LiveLine>): LiveLine => ({ activity: '', detail: null, last_message: null, last_activity_at: at(0), tool_kind: 'unknown', ...x });
const item = (n: NodeRunState, name = n.node_id): StepItem => ({ id: n.node_id, node: n, name, kind: 'agent_prompt', start: null, end: null });

test('quiet only after a minute without progress or words', () => {
  assert.equal(quietMs(act({ last_progress_at: at(11.5) }), NOW), null);
  assert.equal(quietMs(act({ last_progress_at: at(8) }), NOW), 4 * 60_000);
  assert.equal(quietMs(act({ last_progress_at: at(8), live: live({ last_activity_at: at(11.9) }) }), NOW), null);
  assert.equal(quietMs(act(), NOW), null);
  assert.equal(quietWords(4 * 60_000), 'Quiet for 4 min');
});

test('the activity line prefers the daemon activity, then its words, then the phase', () => {
  assert.equal(liveActivity(act({ live: live({ activity: 'Running cargo test', last_message: 'hi' }) })), 'Running cargo test');
  assert.equal(liveActivity(act({ live: live({ activity: '', last_message: '\n  Checking the diff\nmore' }) })), 'Checking the diff');
  assert.equal(liveActivity(act()), 'Working');
});

test('tokens and cost join the progress figure; a step limit reads "4 min of 10 min"', () => {
  assert.equal(tokenWords({ input_tokens: 150_000, output_tokens: 34_000 }), '184k tokens');
  assert.equal(tokenWords({ input_tokens: 0, output_tokens: 0 }), '');
  assert.equal(costWords(1.2), '$1.20');
  const ov = { steps_done: 6, steps_total: 15, usage: { input_tokens: 184_000, output_tokens: 0, cost_usd: 1.2 } } as unknown as RunOverview;
  assert.equal(runMetrics({ started_at: at(0), finished_at: null, nodes: [], overview: ov }, T0 + 14_200), '6/15 steps · 14 s · 184k tokens · $1.20');
  assert.equal(stepRowTiming(node('a', 'running', 8, null), NOW, 600), '4 min of 10 min');
});

test('Now lists every working agent: steps, their threads and sub-agents', () => {
  const a = node('a', 'running', 8, null, { phase: 'working', activity: act({ live: live({ activity: 'Reading' }), last_progress_at: at(6), subagents: [{ id: 's1', description: 'Sweep', status: 'running', started_at: at(10) }] }), children: [{ id: 'c1', label: 'Lens', provider: 'codex', status: 'running', started_at: at(9) }] });
  const b = node('b', 'running', 9, null, { phase: 'working' });
  const q = node('q', 'running', 9, null, { phase: 'queued' });
  const rows = nowAgents([item(a), item(b), item(q)], NOW);
  assert.deepEqual(rows.map((r) => r.key), ['a', 'a:c:c1', 'a:a:s1', 'b']);
  assert.equal(rows[0].activity, 'Reading');
  assert.equal(rows[0].quietMs, 6 * 60_000);
  assert.deepEqual(inFlightSteps([item(a), item(b), item(q)]), ['a', 'b']);
});

test('follow keeps the step it follows while it still works, then moves on', () => {
  const entries = (a: NodeRunState, b: NodeRunState): StepEntry[] => [{ type: 'group', steps: [item(a), item(b)] }];
  const a = node('a', 'running', 8, null, { phase: 'working' });
  const b = node('b', 'running', 9, null, { phase: 'working' });
  assert.deepEqual(followTarget({ node: 'b', child: null }, 'running', entries(a, b)), { node: 'b', child: null });
  const bDone = node('b', 'success', 9, 1000);
  assert.deepEqual(followTarget({ node: 'b', child: null }, 'running', entries(a, bDone)), { node: 'a', child: null });
  assert.equal(holdFollow({ lastInputAt: NOW - 2000, now: NOW, selecting: false }), true);
  assert.equal(holdFollow({ lastInputAt: NOW - 9000, now: NOW, selecting: false }), false);
  assert.equal(holdFollow({ lastInputAt: 0, now: NOW, selecting: true }), true);
});

test('Needs you lists every wait oldest first, the failure on top', () => {
  const run = {
    started_at: at(0), finished_at: at(12), error: null, waiting_approval: false, approval_node_id: null,
    overview: { attention: [{ kind: 'approval', text: 'Post?', since: at(5), node_id: 'p', name: 'Post' }], failed_step: { node_id: 'f', name: 'F', error: 'boom' } },
    nodes: [node('q', 'running', 1, null, { attention: { kind: 'question', text: 'Which?', since: at(2), thread_id: 't', request_id: 'r' } }), node('f', 'error', 3, 10)],
  } as unknown as WorkflowRun;
  const waits = runWaits(run, 'failed', (id) => id.toUpperCase());
  assert.deepEqual(waits.map((w) => [w.kind, w.nodeId]), [['failure', 'f'], ['question', 'q'], ['approval', 'p']]);
  assert.deepEqual(runWaits(run, 'needs_you', (id) => id).map((w) => w.kind), ['question', 'approval']);
});

test('Now leaves out a step that waits on the person; its threads still at work stay', () => {
  const asks = node('a', 'running', 8, null, { phase: 'needs_you', attention: { kind: 'question', text: 'Which DB?' } as NodeRunState['attention'], children: [{ id: 'c1', label: 'Lens', provider: 'codex', status: 'running', started_at: at(9) }, { id: 'c2', label: 'Ask', provider: 'codex', status: 'needs_you', started_at: at(9) }] });
  const b = node('b', 'running', 9, null, { phase: 'working' });
  const rows = nowAgents([item(asks), item(b)], NOW);
  assert.deepEqual(rows.map((r) => r.key), ['a:c:c1', 'b']);
  assert.ok(rows.every((r) => !r.needsYou));
  assert.deepEqual(nowAgents([item(node('x', 'running', 8, null, { phase: 'needs_you' }))], NOW), []);
});

test('a pause names the steps the daemon says restart, else every step at work', () => {
  const a = node('a', 'running', 8, null, { phase: 'working' });
  const b = node('b', 'running', 9, null, { phase: 'working' });
  assert.deepEqual(inFlightSteps([item(a, 'Build'), item(b, 'Test')], ['b']), ['Test']);
  assert.deepEqual(inFlightSteps([item(a, 'Build'), item(b, 'Test')], []), []);
  assert.deepEqual(inFlightSteps([item(a, 'Build'), item(b, 'Test')], null), ['Build', 'Test']);
});

test('a running step reads against its usual time when it has no limit', () => {
  assert.equal(stepRowTiming(node('a', 'running', 8, null), NOW, null, 10 * 60_000), '4 min of ~10 min');
  assert.equal(stepRowTiming(node('a', 'running', 8, null), NOW, 600, 20 * 60_000), '4 min of 10 min');
  assert.equal(stepRowTiming(node('a', 'success', 8, 5000), NOW, null, 10 * 60_000), '5 s');
});
