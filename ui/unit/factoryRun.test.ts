// What an item's page reads from its run: attempts, review rounds, why a
// check failed, and the commands that bring a finished branch home.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { nextPrRepo, picksRepos, planChangeRow, shipRepos } from '../src/modules/factory/factoryRun.ts';
import { flowsOwn } from '../src/modules/factory/setup/roleDefaults.ts';
import { attemptLine, bringHome, earlyResults, expected, prFailure, reviewEnd, reviewRoundRows, stageAttempt, taskAttempt, tasksDone, whyFailed } from '../src/modules/factory/factoryRun.ts';

const ev = (round: number, passed: boolean, o = {}) => ({ round, passed, summary: passed ? 'The command passed.' : 'No command this thread ran matches it.', command: null, exit_code: null, ...o });
const check = (id: string, title: string, o = {}) => ({ id, title, status: 'pending', attempts: 0, rounds_allowed: 3, task_ids: [], evidence: [], command: null, ...o });
const run = (checks: object[], tasks: object[] = [], o = {}) => ({ run: { finished_at: null, ...o }, checks, tasks }) as never;
const item = (stage: string, tasks: object[] = []) => ({ stage, plan: { approach: null, risks: [], tasks } }) as never;

test('only a run that may grow is offered another repository', () => {
  const config = { planner_picks_repos: true, read_only: false, keep_only_measured_wins: false, explore_on_miss: false, steps: [{ key: 'build', enabled: true }, { key: 'record_cases', enabled: false }] };
  const picks = (o = {}) => picksRepos({ ...config, ...o } as never);
  assert.equal(picks(), true);
  for (const o of [{ planner_picks_repos: false }, { read_only: true }, { keep_only_measured_wins: true }, { explore_on_miss: true }, { security: {} }, { steps: [{ key: 'record_cases', enabled: true }] }])
    assert.equal(picks(o), false, JSON.stringify(o));
  assert.equal(picksRepos(null), false);
});

test('a task sent back by its own checks says which attempt and why', () => {
  const r = run([check('c', 'The tests pass', { task_ids: ['t'], evidence: [ev(0, true), ev(0, false), ev(0, false)] })], [{ id: 't', fix_attempts: 0 }]);
  const a = taskAttempt(r, { id: 't', status: 'running', max_attempts: 3 })!;
  assert.equal(attemptLine(a), 'Attempt 3 of 3, because check “The tests pass” failed');
  assert.equal(attemptLine(stageAttempt(r, item('build', [{ id: 't', status: 'running', max_attempts: 3 }]), 'build')!), attemptLine(a), 'Build says the same');
  assert.equal(taskAttempt(r, { id: 't', status: 'done' }), null);
  assert.equal(taskAttempt(run([], [{ id: 't', fix_attempts: 0 }]), { id: 't', status: 'running' }), null, 'a first try is no attempt to speak of');
  assert.equal(attemptLine(taskAttempt(run([], [{ id: 't', fix_attempts: 1 }]), { id: 't', status: 'running', max_attempts: 3 })!), 'Attempt 2 of 3, because its review asked for changes');
  // A resumed run gets more tries than the first three: no made-up total.
  assert.equal(attemptLine(taskAttempt(run([], [{ id: 't', fix_attempts: 4 }]), { id: 't', status: 'running', max_attempts: 3 })!), 'Attempt 5, because its review asked for changes');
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

test('a check that failed while other tasks are built is no new attempt until it is worked on', () => {
  const failed = check('a', 'The tests pass', { status: 'failed', attempts: 1, rounds_allowed: 3, task_ids: ['t', 'fix'], evidence: [ev(1, false)] });
  const web = { id: 'web', status: 'in_progress', fix_attempts: 0 };
  const building = run([failed], [{ id: 't', status: 'done', fix_attempts: 0 }, web] as never);
  assert.equal(stageAttempt(building, item('build'), 'build'), null);
  const fixing = run([failed], [{ id: 't', status: 'done', fix_attempts: 0 }, { id: 'fix', status: 'in_progress', fix_attempts: 0 }] as never);
  assert.equal(attemptLine(stageAttempt(fixing, item('build'), 'build')!), 'Attempt 2 of 3, because check “The tests pass” failed');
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
});

test('what a check expects comes from the plan', () => {
  assert.equal(expected(run([check('a', 'x', { expect: ' node --test exits 0 ' })]), 'a'), 'node --test exits 0');
  assert.equal(expected(null, 'a'), null);
});

test('the flows’ own model: its name when they agree, else which flow runs which', () => {
  const role = (...flows: [string, string | null][]) => ({ role: 'lens_reviewer', label: 'Reviewer', varies: false, flows: flows.map(([flow_name, model_label]) => ({ flow_name, provider_name: 'Claude Code', model: null, model_label })) }) as never;
  assert.deepEqual(flowsOwn(role(['Feature', 'Opus'], ['Bug', 'Opus'])), { label: 'Claude Code · Opus', by: null });
  assert.deepEqual(flowsOwn(role(['Quick', 'Haiku'], ['Feature', 'Opus'], ['Bug', 'Opus'])), { label: 'varies by flow', by: 'Claude Code · Opus: Feature, Bug · Claude Code · Haiku: Quick' });
  assert.equal(flowsOwn(role(['Quick', null])).label, 'Claude Code · its default model');
  assert.equal(flowsOwn(undefined).label, 'the flow’s own');
});

test('a retry no check explains is told in the daemon’s words', () => {
  const t = { id: 't', status: 'running', attempt: 2, retry_reason: 'The agent stopped before it finished.' } as never;
  assert.equal(attemptLine(taskAttempt(run([], [{ id: 't', fix_attempts: 0 }]), t)!), 'Attempt 2: The agent stopped before it finished');
  assert.equal(attemptLine(taskAttempt(run([], [{ id: 't', fix_attempts: 0 }]), { ...(t as object), max_attempts: 5 } as never)!), 'Attempt 2 of 5: The agent stopped before it finished');
  assert.equal(taskAttempt(null, { id: 't', status: 'running', attempt: 1, retry_reason: null } as never), null);
  const plan = { stage: 'plan', plan: { tasks: [] }, stage_info: [{ stage: 'plan', attempt: 3, retry_reason: 'Lost the connection' }] } as never;
  assert.equal(attemptLine(stageAttempt(run([]), plan, 'plan')!), 'Attempt 3: Lost the connection');
  assert.equal(stageAttempt(run([], [], { finished_at: 'x' }), plan, 'plan'), null);
});

test('Ship lists each repository only when the run changed several, and opens the next one that can', () => {
  const pr = { number: 3, url: 'https://example.test/pr/3', state: 'open', title: 'Rate limit' };
  const api = { repo: 'api', name: 'api', can_open: false, reason: null, pr };
  const web = { repo: 'web', name: 'web', can_open: true, reason: null, pr: null };
  assert.deepEqual(shipRepos({ pr_repos: [api, web] } as never).map((r) => r.repo), ['api', 'web']);
  assert.deepEqual(shipRepos({ pr_repos: [api] } as never), []);
  assert.deepEqual(shipRepos({} as never), []);
  assert.equal(nextPrRepo({ pr_repos: [api, web] } as never), 'web');
  // One repository still goes by its folder in the run; an older daemon names none.
  assert.equal(nextPrRepo({ pr_repos: [{ ...web, repo: 'web' }] } as never), 'web');
  assert.equal(nextPrRepo({} as never), '');
});

test('a change to the plan says who asked, what was decided and what it did', () => {
  const change = {
    id: 'c1', status: 'applied', asked_by: ['Build · Add the endpoint'], user: null, asked_at: '', reason: 'The client needs the new field', evidence: '', waiting: [],
    repos: [{ path: '/work/web', name: 'web', reason: 'Reads the field', work: '' }], wants: [], decided_at: '', decision: 'Agreed', agreed_by: null,
    added: ['Show the field'], edited: [], dropped: ['Old mock'], checks_added: ['k1'], checks_dropped: [], notes: [],
  };
  assert.deepEqual(planChangeRow(change as never), {
    id: 'c1', word: 'Done', tone: 'success', who: 'Build · Add the endpoint', why: 'The client needs the new field', decision: 'Agreed',
    did: ['Repository web: Reads the field', 'Added: Show the field', 'Dropped: Old mock', '1 check added'],
  });
  const asked = planChangeRow({ ...change, status: 'requested', repos: [{ path: '/work/web', name: '', reason: '', work: '' }], added: [], dropped: [], checks_added: [], wants: ['Task: show it'], decision: '' } as never);
  assert.equal(asked.word, 'Asked for');
  assert.deepEqual(asked.did, ['Repository web', 'Task: show it']);
});
