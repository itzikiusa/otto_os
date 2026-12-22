// What an item's page reads from its run: attempts, review rounds, why a
// check failed, and the commands that bring a finished branch home.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { flowsOwn } from '../src/modules/factory/setup/roleDefaults.ts';
import { formOf } from '../src/modules/factory/setup/newItemModel.ts';
import { attemptLine, bringHome, earlyResults, expected, noHost, prFailure, reviewEnd, reviewRoundRows, stageAttempt, taskAttempt, tasksDone, whyFailed } from '../src/modules/factory/factoryRun.ts';

const ev = (round: number, passed: boolean, o = {}) => ({ round, passed, summary: passed ? 'The command passed.' : 'No command this thread ran matches it.', command: null, exit_code: null, ...o });
const check = (id: string, title: string, o = {}) => ({ id, title, status: 'pending', attempts: 0, rounds_allowed: 3, task_ids: [], evidence: [], command: null, ...o });
const run = (checks: object[], tasks: object[] = [], o = {}) => ({ run: { finished_at: null, ...o }, checks, tasks }) as never;
const item = (stage: string, tasks: object[] = []) => ({ stage, plan: { approach: null, risks: [], tasks } }) as never;

test('a task sent back by its own checks says which attempt and why', () => {
  const r = run([check('c', 'The tests pass', { task_ids: ['t'], evidence: [ev(0, true), ev(0, false), ev(0, false)] })], [{ id: 't', fix_attempts: 0 }]);
  const a = taskAttempt(r, { id: 't', status: 'running' })!;
  assert.equal(attemptLine(a), 'Attempt 3 of 3, because check “The tests pass” failed');
  assert.equal(attemptLine(stageAttempt(r, item('build', [{ id: 't', status: 'running' }]), 'build')!), attemptLine(a), 'Build says the same');
  assert.equal(taskAttempt(r, { id: 't', status: 'done' }), null);
  assert.equal(taskAttempt(run([], [{ id: 't', fix_attempts: 0 }]), { id: 't', status: 'running' }), null, 'a first try is no attempt to speak of');
  assert.equal(attemptLine(taskAttempt(run([], [{ id: 't', fix_attempts: 1 }]), { id: 't', status: 'running' })!), 'Attempt 2 of 3, because its review asked for changes');
  // A resumed run gets more tries than the first three: no made-up total.
  assert.equal(attemptLine(taskAttempt(run([], [{ id: 't', fix_attempts: 4 }]), { id: 't', status: 'running' })!), 'Attempt 5, because its review asked for changes');
});

test('a round over the whole change counts its rounds, on the stage it is in', () => {
  const r = run([
    check('a', 'The tests pass', { status: 'failed', attempts: 2, rounds_allowed: 4, evidence: [ev(1, false), ev(2, false)] }),
    check('b', 'It builds', { status: 'passed', attempts: 2, rounds_allowed: 4, evidence: [ev(2, true)] }),
  ]);
  assert.equal(attemptLine(stageAttempt(r, item('verify'), 'verify')!), 'Attempt 3 of 4, because check “The tests pass” failed');
  assert.equal(stageAttempt(r, item('verify'), 'build'), null);
  assert.equal(stageAttempt(run([check('a', 'x', { status: 'failed', attempts: 3, evidence: [ev(3, false)] })]), item('verify'), 'verify'), null, 'out of rounds: it asks instead');
  const two = run([check('a', 'A', { status: 'failed', attempts: 1, evidence: [ev(1, false)] }), check('b', 'B', { status: 'failed', attempts: 1, evidence: [ev(1, false)] })]);
  assert.equal(stageAttempt(two, item('verify'), 'verify')!.why, '2 checks failed: “A”, “B”');
  assert.equal(stageAttempt(null, item('verify'), 'verify'), null);
});

test('Verify has results before it began when tasks ran their own checks', () => {
  assert.equal(earlyResults([{ status: 'pending' }] as never), null);
  assert.equal(earlyResults([{ status: 'failed' }, { status: 'failed' }] as never), '2 of 2 checks failing so far');
  assert.equal(earlyResults([{ status: 'passed' }, { status: 'pending' }] as never), '1 of 2 checks passed so far');
});

test('a failed check says why, not what was expected', () => {
  const r = run([
    check('a', 'x', { attempts: 3, evidence: [ev(3, false)] }), check('b', 'y', { command: 'npm test', attempts: 1, evidence: [ev(1, false, { exit_code: 1, summary: 'Two tests failed.' })] }), check('c', 'z', { evidence: [ev(1, true)] }),
  ]);
  assert.equal(whyFailed(r, 'a'), 'No command this thread ran matches it. It failed 3 times.');
  assert.equal(whyFailed(r, 'b'), '“npm test” ended with exit code 1. Two tests failed.');
  assert.equal(whyFailed(r, 'c'), null);
  assert.equal(whyFailed(null, 'a'), null);
});

test('a review lists each round’s reviewers and scores, also with no finding', () => {
  const rows = reviewRoundRows({ run: { review_scores: [{ round: 1, lens: 'correctness', score: 9.5, note: 'fine' }, { round: 2, lens: 'data_loss', score: null, note: '' }, { round: 1, lens: 'tests', score: 9, note: '' }] } } as never);
  assert.deepEqual(rows.map((r) => [r.round, r.lenses.map((l) => `${l.lens} ${l.score}`)]), [[2, ['data loss null']], [1, ['correctness 9.5', 'tests 9']]]);
  assert.deepEqual(reviewRoundRows(null), []);
  assert.equal(reviewEnd('Stopped after review round 1: no confirmed blocker or major finding is open.'), 'No confirmed blocker or major finding is open.');
  assert.equal(reviewEnd('Read the change.'), null);
});

test('the commands for a finished branch survive odd paths', () => {
  assert.deepEqual(bringHome('/Users/me/code/api', 'factory/F-2', 'main'), { look: 'git -C /Users/me/code/api diff main...factory/F-2', merge: 'git -C /Users/me/code/api merge factory/F-2' });
  assert.equal(bringHome("/x/my repo's", 'b', null).merge, "git -C '/x/my repo'\\''s' merge b");
  assert.equal(bringHome('/x', 'b;rm -rf /', 'main').look, "git -C /x diff 'main...b;rm -rf /'");
  assert.equal(tasksDone([{ state: 'integrated' }, { state: 'failed' }] as never), '1 of 2 tasks finished');
  assert.equal(tasksDone([]), null);
});

test('a refused pull request says what to do, with Git’s own words kept apart', () => {
  const raw = "fatal: 'origin' does not appear to be a git repository\nfatal: Could not read from remote repository.";
  assert.deepEqual(prFailure(raw), { words: 'This repository has no remote to send the branch to. Add one, then try again.', raw });
  assert.match(prFailure('remote: Permission denied to me.\nfatal: unable to access').words, /refused the sign-in/);
  assert.match(prFailure('fatal: something odd').words, /^Git could not send the branch/);
  assert.deepEqual(prFailure('The run has not finished'), { words: 'The run has not finished', raw: null });
});

test('no pull request is offered where there is no Git host for one', () => {
  assert.match(noHost({ remote_url: null, forge: null })!, /no remote/);
  assert.match(noHost({ remote_url: 'https://git.corp/x', forge: 'unrecognized' })!, /another host/);
  assert.equal(noHost({ remote_url: 'git@github.com:a/b', forge: 'github' }), null);
  assert.equal(noHost(undefined), null);
});

test('what a check expects comes from the plan', () => {
  assert.equal(expected(run([check('a', 'x', { expect: ' node --test exits 0 ' })]), 'a'), 'node --test exits 0');
  assert.equal(expected(null, 'a'), null);
});

test('the flows’ own model: its name when they agree, else which flow runs which', () => {
  const flow = (name: string, model: string) => ({ name, config: { roles: { lens_reviewer: { provider: 'claude', model } } } }) as never;
  const label = (a: { model: string | null } | null | undefined): string => `Claude · ${a?.model}`;
  assert.deepEqual(flowsOwn([flow('Feature', 'Opus'), flow('Bug', 'Opus')], 'lens_reviewer', label), { label: 'Claude · Opus', by: null });
  assert.deepEqual(flowsOwn([flow('Quick', 'Haiku'), flow('Feature', 'Opus'), flow('Bug', 'Opus')], 'lens_reviewer', label), { label: 'varies by flow', by: 'Claude · Opus: Feature, Bug · Claude · Haiku: Quick' });
  assert.match(flowsOwn([...'abcd'].map((n) => flow(n, 'Opus')).concat(flow('q', 'Haiku')), 'lens_reviewer', label).by!, /Opus: a, b and 2 more flows/);
  assert.equal(flowsOwn([], 'lens_reviewer', label).label, 'the flow’s own');
});

test('starting over brings the request and the item’s own changes, and names what it can’t', () => {
  const d = {
    request: 'Add a flag', kind: 'bug', depth: 'deep', autonomy: 'hands_off', base_branch: 'develop', base_from: 'item', flow: { id: 'mine', name: 'Mine', missing: false }, skills: ['x'], links: ['https://a.b/c'],
    instructions: 'Small', config: { max_worktrees: 5, max_parallel_agents: 9 }, config_changes: ['max_worktrees'], attachments: [{ name: 'a.png', mime: 'image/png', bytes: 1 }],
  };
  const { form, lost } = formOf(d as never);
  assert.deepEqual([form.request, form.base, form.kind, form.flowId, form.depth, form.autonomy, form.config], ['Add a flag', 'develop', 'bug', 'mine', 'deep', 'hands_off', { max_worktrees: 5 }]);
  assert.deepEqual(lost, ['1 file']);
  const gone = formOf({ ...d, attachments: [], base_from: 'workspace', flow: { id: 'mine', name: 'Mine', missing: true } } as never);
  assert.deepEqual([gone.form.flowId, gone.form.base, gone.lost], [null, '', ['the flow Mine, which was deleted']]);
});
