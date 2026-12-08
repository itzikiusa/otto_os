import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

// The flow's story (FlowStory.svelte): the run in order from the snapshot —
// stages, one entry per worker thread with all its turns, rounds, and the
// questions, decisions, scores and PRs between them.

const plural = loadSource(new URL('../src/lib/plural.ts', import.meta.url), {});
const model = loadSource(new URL('../src/modules/threads/flows/flowModel.ts', import.meta.url), { '../../../lib/plural': plural });
const story = loadSource(new URL('../src/modules/threads/flows/flowStory.ts', import.meta.url), { './flowModel': model });
const plain = <V>(v: V): V => JSON.parse(JSON.stringify(v));

const at = (s: number) => new Date(Date.UTC(2026, 11, 8, 9, 0, s)).toISOString();
const step = (id: string, key: string, title: string, order: number, start: number | null, end: number | null, extra = {}) => ({
  id, run_id: 'run', step_key: key, title, step_order: order, status: end ? 'completed' : start != null ? 'running' : 'pending', delegated_to_ai: false,
  iteration: 0, budget_secs: 0, active_secs: 10, lock_wait_secs: 0, output_summary: null, started_at: start == null ? null : at(start), finished_at: end == null ? null : at(end), ...extra,
});
let n = 0;
const agent = (label: string, session: string | null, start: number, extra: Record<string, unknown> = {}) => ({
  id: `a${++n}`, run_id: 'run', role: 'planner', label, provider: 'claude', model: 'opus', session_id: session, task_id: null, lens: null, worktree_path: null,
  status: 'done', activity: 'Turn settled', budget_secs: 0, active_secs: 30, lock_wait_secs: 0, tokens_in: 100, tokens_out: 20, tokens_cached: 0,
  last_heartbeat_at: at(start), started_at: at(start), finished_at: at(start + 1), ...extra,
});

function snapshot() {
  n = 0;
  return {
    run: { id: 'run', root_session_id: 'root', prompt: 'Ship the release notes', created_at: at(0), status: 'running', current_step_id: 's3', pull_requests: [{ repo_id: 'r', number: 7, url: 'https://x/pull/7', branch: 'flow/x', title: 'Release notes', created_at: at(60) }],
      review_scores: [{ round: 1, lens: 'correctness', score: 8, note: 'one gap' }, { round: 2, lens: 'correctness', score: 9.5, note: '' }] },
    steps: [
      step('s1', 'plan', 'Plan', 0, 1, 10),
      step('s2', 'implement', 'Build', 1, 10, 30),
      step('s3', 'review', 'Review', 2, 30, null, { iteration: 2 }),
      step('s4', 'final_summary', 'Summary', 3, null, null),
      step('s5', 'scan', 'Scan', 4, null, null, { status: 'skipped' }),
    ],
    agents: [
      agent('Review · lens-2-correctness', 'lens2', 45, { role: 'lens_reviewer', lens: 'correctness', status: 'running', finished_at: null }),
      agent('Plan · planner-1', 'planner', 2),
      agent('Build · task-t1-0', 'impl', 11, { role: 'implementer', task_id: 't1' }),
      agent('Build · task-t1-0-skills', 'impl', 20, { role: 'implementer', task_id: 't1' }),
      agent('Plan · clarification', 'root', 3),
      agent('Review · lens-1-correctness', 'lens1', 31, { role: 'lens_reviewer', lens: 'correctness' }),
      agent('Review · fix-tasks-1', 'fixer', 35, { role: 'fixer' }),
    ],
    tasks: [{ id: 't1', title: 'Draft the changelog' }],
    questions: [{ id: 'q1', step_key: 'plan', task_id: null, question: 'Include internal PRs?', created_at: at(5), status: 'answered_user', answer: 'No' }],
    findings: [],
    checks: [{ id: 'c1', title: 'Docs build', decision: { decision: 'skip', note: 'not here', by: 'me', at: at(25) } }, { id: 'c2', title: 'No decision', decision: null }],
  };
}

test('the story orders stages by when they ran, skips unstarted ones, and leaves the root thread out', () => {
  const s = plain(story.flowStory(snapshot()));
  assert.equal(s.prompt, 'Ship the release notes');
  assert.deepEqual(s.stages.map((x: { title: string }) => x.title), ['Plan', 'Build', 'Review']);
  const keys = s.stages.flatMap((x: { items: { key: string }[] }) => x.items.map((i) => i.key));
  assert.ok(!keys.includes('root'), 'the root thread is the story itself');
  assert.deepEqual(s.tail.map((p: { number: number }) => p.number), [7]);
});

test('one entry per worker thread holds every flow turn in it, oldest first', () => {
  const build = plain(story.flowStory(snapshot())).stages[1];
  assert.equal(build.items.length, 2, 'the repair turn joins its thread, the decision follows by time');
  const [impl, decision] = build.items;
  assert.equal(impl.key, 'impl');
  assert.deepEqual(impl.turns.map((a: { label: string }) => a.label), ['Build · task-t1-0', 'Build · task-t1-0-skills']);
  assert.equal(impl.activeSecs, 60);
  assert.equal(impl.tokens, 240);
  assert.equal(decision.kind, 'decision');
  assert.equal(decision.check.id, 'c1');
});

test('questions sit in their stage by time, rounds come from the job key, and scores close each round', () => {
  const s = plain(story.flowStory(snapshot()));
  assert.deepEqual(s.stages[0].items.map((i: { kind: string; key: string }) => `${i.kind}:${i.key}`), ['thread:planner', 'question:q:q1']);
  const review = s.stages[2].items.map((i: { kind: string; key: string; round: number | null }) => `${i.kind}:${i.key}:${i.round}`);
  assert.deepEqual(review, ['thread:lens1:1', 'scores:r:1:1', 'thread:fixer:1', 'thread:lens2:2', 'scores:r:2:2']);
  assert.equal(story.agentRound('Verify · verifier-3-0-abc'), 3);
  assert.equal(story.agentRound('Build · review-01JX-1'), null, 'a task id is not a round');
});

test('a running flow turn opens its entry and says what a message does then; a finished one needs no note', () => {
  const s = plain(story.flowStory(snapshot()));
  const lens2 = s.stages[2].items.find((i: { key: string }) => i.key === 'lens2');
  const lens1 = s.stages[2].items.find((i: { key: string }) => i.key === 'lens1');
  assert.equal(lens2.live, true);
  assert.equal(lens1.live, false);
  assert.match(story.storyComposer(lens2), /flow then asks the agent for its report/);
  assert.equal(story.storyComposer(lens1), null);
  assert.equal(story.storyComposer({ live: false, sessionId: null }), 'No thread yet.');
  // A turn the engine settled with a question has finished: the thread is free.
  assert.equal(story.turnLive({ status: 'waiting_input', finished_at: at(9) }), false);
});

test('a plain Continue of a failed run reads the failed step’s latest worker', () => {
  const snap = snapshot();
  assert.equal(story.continueReadsFrom(snap), null);
  snap.run.status = 'failed';
  snap.steps[1].status = 'failed';
  snap.run.current_step_id = 's2';
  snap.agents = snap.agents.filter((a) => a.started_at < at(30));
  assert.equal(story.continueReadsFrom(snap), 'impl');
});

test('sixty worker threads build in one pass, all closed but the running ones', () => {
  const snap = snapshot();
  snap.agents = Array.from({ length: 60 }, (_, i) => agent(`Build · task-t${i}-0`, `w${i}`, 11 + (i % 18), i < 3 ? { status: 'running', finished_at: null } : {}));
  const s = plain(story.flowStory(snap));
  const entries = s.stages.flatMap((x: { items: { kind: string; live?: boolean }[] }) => x.items.filter((i) => i.kind === 'thread'));
  assert.equal(entries.length, 60);
  assert.equal(entries.filter((e: { live: boolean }) => e.live).length, 3);
});
