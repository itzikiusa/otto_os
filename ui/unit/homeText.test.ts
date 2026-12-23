// The words of Home (modules/home/homeText.ts): the headline that answers "what
// needs me?", the line under it, and what each row says.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  clockOrAge, dayTime, needAction, needDetail, needsHeadline, needTitle, needWhen, workingDetail, workingSentence,
} from '../src/modules/home/homeText.ts';
import { askText, oldestPending } from '../src/modules/home/threadAsk.ts';
import { agentThreadNames, plainThreadTitle } from '../src/lib/personalAgentBadges.ts';
import { homeWorkflowRun, stepText } from '../src/modules/home/homeWorkflowRun.ts';
import type { TodayRow } from '../src/modules/home/today.svelte.ts';

const row = (id: string, extra: Partial<TodayRow> = {}): TodayRow =>
  ({ id, title: id, detail: 'detail', icon: 'terminal', tone: 'warning', open() {}, ...extra });
const name = (p: string) => p[0].toUpperCase() + p.slice(1);
const rel = (iso: string) => `rel(${iso})`;

test('the headline counts, and never says "nothing" before the approvals were read', () => {
  assert.equal(needsHeadline(5, 'ready'), '5 things need you');
  assert.equal(needsHeadline(1, 'checking'), '1 thing needs you');
  assert.equal(needsHeadline(0, 'ready'), 'Nothing needs you');
  assert.equal(needsHeadline(0, 'checking'), 'Checking what needs you');
  assert.equal(needsHeadline(0, 'unchecked'), 'Couldn’t check what needs you');
});

test('the line names one agent, and counts several', () => {
  assert.equal(workingSentence([]), '');
  assert.equal(workingSentence([row('session:a', { title: 'Scout' })]), 'Scout is working.');
  assert.equal(workingSentence([row('session:a', { title: 'Scout' }), row('run:1', { title: 'Release' })]), 'Scout and one workflow are working.');
  assert.equal(workingSentence([row('run:1', { title: 'Release' })]), 'Release is working.');
  assert.equal(
    workingSentence([row('session:a'), row('session:b'), row('thread:c'), row('thread:d'), row('thread:e'), row('run:1'), row('run:2')]),
    'Two agents, three threads and two workflows are working.',
  );
  assert.equal(workingSentence(Array.from({ length: 12 }, (_, i) => row(`session:${i}`))), '12 agents are working.');
  const long = workingSentence([row('session:a', { title: 'x'.repeat(80) })]);
  assert.ok(long.length < 60 && long.includes('…'), long);
});

test('a waiting row says what it is, why it waits and what its button does', () => {
  const run = row('run:1', { title: 'Release', word: 'Approval', current: 'Deploy' });
  assert.equal(needTitle(run), 'Release wants to go ahead');
  assert.equal(needDetail(run, name), 'Workflow, waiting at Deploy');
  assert.equal(needDetail({ ...run, current: '' }, name), 'Workflow, waiting for your approval');
  assert.equal(needAction(run), 'Review');
  // A run that is stuck asks for a decision, not for a go-ahead.
  const stuck = row('run:2', { title: 'Nightly', word: 'Out of budget', current: 'Test' });
  assert.equal(needTitle(stuck), 'Nightly');
  assert.equal(needDetail(stuck, name), 'Workflow, out of budget at Test');

  const session = row('session:s', { provider: 'codex', project: 'app', at: '2026-01-01T00:00:00Z' });
  assert.equal(needDetail(session, name), 'Codex is waiting for your answer in app');
  assert.equal(needDetail({ ...session, provider: 'shell', project: null }, name), 'Terminal is waiting for your answer');
  assert.equal(needAction(session), 'Reply');
  assert.equal(needWhen(session, (iso, opts) => `${rel(iso)} ${opts?.compact} ${opts?.long}`), ', rel(2026-01-01T00:00:00Z) true true', 'in words: "12 min", not "12m"');
  assert.equal(needDetail(row('thread:t'), name), 'Thread, waiting for your approval or answer');
  assert.equal(needAction(row('threads:waiting')), 'Open');
});

test('an agent thread goes by the agent and its work, never by the title or the folder the daemon gave it', () => {
  const meta = { source: 'personal_agent', personal_agent: '01SCOUT', personal_agent_name: 'Scout' };
  assert.deepEqual(agentThreadNames({ ...meta, delegated_by_agent: '01MAIN', delegated_by_name: 'Otto' }, 'Agent: Scout'), { agent: 'Scout', about: 'Delegated by Otto', lead: '01MAIN' });
  assert.equal(agentThreadNames({ ...meta, trigger: 'schedule', routine: 'Morning brief' }, 'Agent: Scout')?.about, 'Morning brief');
  assert.equal(agentThreadNames(meta, 'Fix the flaky test')?.about, 'Fix the flaky test');
  assert.equal(agentThreadNames({}, 'Agent: Scout'), null, 'a plain thread keeps its title');
  assert.equal(plainThreadTitle('Chat: Scout'), 'Scout');

  const scout = row('thread:t', { title: 'Scout', agent: 'Scout', about: 'Delegated by Otto', provider: 'claude' });
  assert.equal(workingDetail(scout, name), 'Delegated by Otto');
  assert.equal(workingDetail(scout, name, 'Why did the nightly build fail?'), 'Why did the nightly build fail?');
  assert.equal(workingSentence([scout, row('run:1')]), 'Scout and one workflow are working.');
  assert.equal(needTitle(scout, 'Why did the nightly build fail?'), 'Scout: Why did the nightly build fail?');
});

test('a waiting thread says what it wants, from its oldest pending request', () => {
  const req = (id: string, kind: string, extra = {}) => ({ id, kind, status: 'pending', created_at: `2026-01-01T00:00:0${id}Z`, ...extra }) as never;
  const gate = (id: string, prompt: string) => ({ id: 'a' + id, type: 'approval_request', status: 'waiting', request_id: id, prompt }) as never;
  assert.equal(askText([], []), '');
  assert.equal(askText([req('1', 'command', { status: 'resolved' })], []), '');
  assert.equal(askText([req('1', 'command')], [gate('1', 'npm test\necho done')]), 'wants to run npm test');
  assert.equal(askText([req('1', 'command')], [gate('2', 'npm test')]), 'wants to run a command', 'another request’s words are not borrowed');
  assert.equal(askText([req('2', 'command'), req('1', 'question', { questions: [{ prompt: 'Which branch?' }] })], []), 'which branch?');
  assert.equal(oldestPending([req('3', 'command'), req('2', 'command'), req('1', 'command', { status: 'resolved' })])?.created_at, '2026-01-01T00:00:02Z');

  const thread = row('thread:t', { provider: 'codex' });
  assert.equal(needDetail(thread, name, 'wants to run npm test'), 'Thread, wants to run npm test');
  assert.match(needDetail(thread, name), /^Thread, .* is waiting for your answer$/);
});

test('an approval shows its server and one plain line, never raw arguments', () => {
  const approval = (detail: string | null) => row('approval:1', { approval: { server_name: 'Slack', detail, expires_at: '2026-01-01T01:00:00Z' } as never });
  assert.equal(needDetail(approval('Post to #team'), name), 'Slack, Post to #team');
  assert.equal(needDetail(approval('{"a":1}'), name), 'Slack');
  assert.equal(needDetail(approval('a\nb'), name), 'Slack');
  assert.equal(needDetail(approval('x'.repeat(200)), name), 'Slack');
  assert.equal(needDetail(approval(null), name), 'Slack');
  assert.equal(needWhen(approval(null), rel), '. Expires rel(2026-01-01T01:00:00Z)');
});

test('the side column says where a run is and who works where', () => {
  assert.equal(workingDetail(row('run:1', { tone: 'working', step: 'Step 3 of 8', current: 'Tests' }), name), 'Step 3 of 8, Tests');
  assert.equal(workingDetail(row('run:1', { tone: 'working' }), name), 'Workflow');
  assert.equal(workingDetail(row('session:s', { provider: 'claude', project: 'app' }), name), 'Claude in app');
  assert.equal(workingDetail(row('thread:t', { provider: 'claude' }), name), 'Thread, Claude');
});

test('a time today is a clock, tomorrow says so, and an old one is its age', () => {
  const now = new Date(2026, 11, 14, 10, 0).getTime();
  const at = (day: number, hour: number) => new Date(2026, 11, day, hour, 0).toISOString();
  assert.match(dayTime(at(14, 14), now), /^Today /);
  assert.match(dayTime(at(15, 9), now), /^Tomorrow /);
  assert.doesNotMatch(dayTime(at(16, 9), now), /^(Today|Tomorrow)/);
  assert.equal(dayTime('nonsense', now), '');
  assert.doesNotMatch(clockOrAge(at(14, 8), now, rel), /rel/);
  assert.match(clockOrAge(at(12, 8), now, rel), /^rel/);
  assert.equal(clockOrAge('nonsense', now, rel), '');
});

test('a run waits on the person when it needs an approval, is blocked or ran out of budget', () => {
  const run = (extra: object) => ({ run_id: 'r', workflow_id: 'w', workflow_name: 'W', status: 'running', nodes_done: 2, nodes_total: 8, ...extra }) as never;
  const needs = (extra: object) => homeWorkflowRun(run(extra)).needsYou;
  assert.equal(needs({}), false);
  assert.equal(needs({ waiting_approval: true }), true);
  for (const state of ['needs_you', 'blocked', 'exhausted']) assert.equal(needs({ status: 'canceled', overview: { state, attention: [] } }), true, state);
  for (const state of ['running', 'paused', 'queued', 'waiting']) assert.equal(needs({ overview: { state, attention: [] } }), false, state);
  assert.equal(stepText(run({})), 'Step 3 of 8');
  assert.equal(stepText(run({ nodes_done: 8 })), 'Step 8 of 8');
  assert.equal(stepText(run({ nodes_total: 0 })), '');
  assert.equal(stepText(run({ overview: { state: 'running', attention: [], steps_done: 0, steps_total: 3 } })), 'Step 1 of 3');
});
