import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

// Thread Flows checklist lifecycle: Created → Implementing → Implemented →
// Verifying → Verified / Failed → Back to implementation → In review → Reviewed,
// derived from the snapshot, and kept live by thread_flow_updated events.

const plural = loadSource(new URL('../src/lib/plural.ts', import.meta.url), {});
const model = loadSource(new URL('../src/modules/threads/flows/flowModel.ts', import.meta.url), { '../../../lib/plural': plural });
const lc = loadSource(new URL('../src/modules/threads/flows/checkLifecycle.ts', import.meta.url), {});

const T = '2026-12-09T00:00:00Z';
function check(id: string, extra: Record<string, unknown> = {}) {
  return { id, run_id: 'run1', seq: 1, title: id, detail: '', kind: 'command', priority: 'high', command: 'true', how: '', expect: '', metric: null, requests: [], method: 'test', source: 'plan', task_ids: ['t1'], status: 'pending', attempts: 0, rounds_allowed: 2, preexisting: false, evidence: [], triage: null, decision: null, created_at: T, updated_at: T, ...extra };
}
const ev = (round: number, passed: boolean, summary = passed ? 'ok' : 'exit 1: boom') => ({ round, kind: 'command', passed, summary, command: 'true', exit_code: passed ? 0 : 1, output_tail: '', value: null, files: [], session_id: null, at: T });
function step(step_key: string, status: string, step_order: number) {
  return { id: step_key, run_id: 'run1', step_key, title: step_key, step_order, status, delegated_to_ai: false, iteration: 0, budget_secs: 600, active_secs: 0, lock_wait_secs: 0, output_summary: null, started_at: null, finished_at: null, updated_at: T };
}
function snap(o: { task?: string; verify?: string; review?: string; run?: string; checks?: ReturnType<typeof check>[] } = {}) {
  return {
    run: { id: 'run1', root_session_id: 'sess1', status: o.run ?? 'running', created_at: T, updated_at: T, config: {}, metrics: {} },
    steps: [step('implement', 'running', 1), step('verify', o.verify ?? 'pending', 2), step('review', o.review ?? 'pending', 3)],
    tasks: [{ id: 't1', run_id: 'run1', seq: 1, title: 'A', status: o.task ?? 'pending', owned_files: [], updated_at: T, group: 'api' }],
    questions: [], findings: [], agents: [],
    checks: o.checks ?? [check('c1')],
  };
}
const stage = (s: ReturnType<typeof snap>, i = 0) => lc.checkLifecycle(s.checks[i], lc.lifecycleCtx(s));

test('lifecycle: a pending check follows its task, then the Verify step', () => {
  assert.equal(stage(snap()).stage, 'created');
  assert.equal(stage(snap({ task: 'in_progress' })).stage, 'implementing');
  assert.equal(stage(snap({ task: 'needs_fixes' })).stage, 'implementing');
  assert.equal(stage(snap({ task: 'ready_for_review' })).stage, 'implemented');
  assert.equal(stage(snap({ task: 'done', verify: 'running' })).stage, 'verifying');
  assert.equal(stage(snap({ checks: [check('c1', { task_ids: [] })] })).stage, 'created', 'a check with no task waits for Verify');
  const self = stage(snap({ task: 'in_progress', checks: [check('c1', { evidence: [ev(0, true)] })] }));
  assert.deepEqual([self.stage, self.label], ['implementing', 'Implementing · self-checked'], 'a task check is early evidence, not a pass');
  assert.equal(stage(snap({ run: 'cancelled', task: 'in_progress' })).stage, 'created', 'nothing works on a finished run');
});

test('lifecycle: pass → verified → in review → reviewed; failure goes back with its attempt', () => {
  const passed = [check('c1', { status: 'passed', attempts: 1, evidence: [ev(1, true)] })];
  assert.equal(stage(snap({ checks: passed, verify: 'completed' })).stage, 'verified');
  assert.equal(stage(snap({ checks: passed, verify: 'completed', review: 'running' })).stage, 'in_review');
  assert.equal(stage(snap({ checks: passed, verify: 'completed', review: 'completed' })).stage, 'reviewed');
  const back = stage(snap({ verify: 'running', checks: [check('c1', { status: 'failed', attempts: 1, evidence: [ev(1, false)] })] }));
  assert.deepEqual([back.stage, back.label, back.attempt], ['reopened', 'Back to implementation · attempt 2', 2]);
  const own = stage(snap({ task: 'needs_fixes', checks: [check('c1', { status: 'failed', evidence: [ev(0, false)] })] }));
  assert.equal(own.stage, 'reopened', 'a task check that failed goes back to its builder');
  const spent = stage(snap({ verify: 'running', checks: [check('c1', { status: 'failed', attempts: 2, evidence: [ev(2, false)] })] }));
  assert.equal(spent.stage, 'failed', 'no rounds left: it stays failed');
  assert.equal(stage(snap({ checks: [check('c1', { status: 'needs_decision' })] })).stage, 'needs_you');
  assert.equal(stage(snap({ checks: [check('c1', { kind: 'human' })] })).label, 'Your call');
  assert.equal(stage(snap({ checks: [check('c1', { status: 'not_relevant' })] })).label, 'Not relevant');
});

test('lifecycle mix: the group head counts stages, attention first, of the total', () => {
  const s = snap({ task: 'in_progress', verify: 'running', checks: [
    check('a', { status: 'passed', evidence: [ev(1, true)] }),
    check('b', { status: 'failed', attempts: 1, evidence: [ev(1, false)] }),
    check('c'), check('d'), check('e', { kind: 'human' }),
  ] });
  assert.equal(lc.lifecycleMix(s.checks, lc.lifecycleCtx(s)), '1 verified · 1 back to implementation · 1 waiting on you · 2 verifying of 5');
});

test('live: check, task and step events move a check through its lifecycle with no refetch', () => {
  let s = snap();
  const apply = (kind: string, payload: Record<string, unknown>) => {
    const next = model.applyFlowEvent(s, { run_id: 'run1', kind, payload });
    assert.ok(next, `${kind} event applied in place`);
    s = next;
    return stage(s).stage;
  };
  const t = '2026-12-09T00:00:0';
  assert.equal(apply('task', { ...s.tasks[0], status: 'in_progress', updated_at: `${t}1Z` }), 'implementing');
  assert.equal(apply('task', { ...s.tasks[0], status: 'ready_for_review', updated_at: `${t}2Z` }), 'implemented');
  assert.equal(apply('step', { ...s.steps[1], status: 'running', updated_at: `${t}3Z` }), 'verifying');
  assert.equal(apply('check', { ...s.checks[0], status: 'failed', attempts: 1, evidence: [ev(1, false)], updated_at: `${t}4Z` }), 'reopened');
  assert.equal(apply('check', { ...s.checks[0], status: 'passed', attempts: 2, evidence: [ev(2, true)], updated_at: `${t}5Z` }), 'verified');
  assert.equal(apply('step', { ...s.steps[2], status: 'running', updated_at: `${t}6Z` }), 'in_review');
});
