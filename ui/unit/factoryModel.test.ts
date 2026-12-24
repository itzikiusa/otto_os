// Factory's pure model: queue grouping, default stage, cost/time words, rev guard.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { costLabel, defaultView, tokensLabel, tokensTitle, groupQueue, filterItems, isNewer, itemWord, nowLine, overLimit, shownStages, stageStatusWord, startActions, stoppedLine, trackText, upsertRow, workTime, workTimeTitle, slotLine, queueReason, asksYou, queueGroup } from '../src/modules/factory/factoryModel.ts';
import { agentTime, agentTitle, checkRunBy, checkWord, quietLabel, reportMarkdown } from '../src/lib/components/run/runFormat.ts';

const NOW = Date.parse('2026-12-21T12:00:00Z');
const row = (id: string, state: string, extra: Record<string, unknown> = {}) => ({ id, state, updated_at: '2026-12-21T11:00:00Z', finished_at: null, rev: 1, ...extra }) as never;

test('queue groups: needs you once on top, stopped/failed kept, old finished dropped', () => {
  const g = groupQueue([row('a', 'running'), row('b', 'needs_you'), row('c', 'failed'), row('d', 'done', { finished_at: '2026-12-01T00:00:00Z' }), row('e', 'done', { finished_at: '2026-12-20T00:00:00Z' })], NOW);
  assert.deepEqual(g.map((x) => x.id), ['needs', 'progress', 'stopped', 'finished']);
  assert.deepEqual(g[3].items.map((x) => x.id), ['e']);
});

test('default view: result when finished, else the gate stage, else the running stage', () => {
  const base = { stage: 'build', gates: [], stage_info: [{ stage: 'build', status: 'running' }], result: null } as never as Parameters<typeof defaultView>[0];
  assert.equal(defaultView({ ...base, state: 'running' }), 'build');
  assert.equal(defaultView({ ...base, state: 'needs_you', gates: [{ status: 'open', stage: 'review' }] } as never), 'review');
  assert.equal(defaultView({ ...base, state: 'done', result: {} } as never), 'result');
});

test('tokens: the new ones apart from what the cache served, over every role', () => {
  const role = (over: object) => ({ step_id: null, role: 'planner', agents: 1, fresh_input: 0, cache_write: 0, cache_write_1h: 0, cache_read: 0, output: 0, model_calls: 0, ...over }) as never;
  const spent = [role({ fresh_input: 1000, cache_write: 200_000, cache_read: 4_000_000, output: 9000, model_calls: 12 }), role({ fresh_input: 500, output: 500 })];
  assert.equal(tokensLabel(spent), '211k new, 4M cached');
  assert.equal(tokensTitle(spent), 'Input: 1.5k fresh, 200k kept in the cache, 4M read from it. Output: 9.5k. 12 requests to the model.');
  assert.equal(tokensLabel([]), '');
  assert.equal(tokensLabel(undefined), '');
});

test('cost and agent time words are honest', () => {
  assert.equal(costLabel({ usd: 1.4, estimated: true, tokens_in: 1, tokens_out: 1, as_of: null }), '≈$1.40');
  assert.equal(costLabel({ usd: null, estimated: true, tokens_in: 12000, tokens_out: 300, as_of: null }), '12.3k tokens');
  assert.equal(agentTime({ active_secs: 360, budget_secs: 1200 }), '6m of 20m');
  assert.equal(quietLabel({ status: 'working', quiet_secs: 240 }), 'Quiet for 4m');
  assert.equal(quietLabel({ status: 'working', quiet_secs: 10 }), null);
});

test('an older response never replaces a newer row', () => {
  assert.equal(isNewer({ rev: 5 }, { rev: 4 }), false);
  const list = [row('a', 'running', { rev: 5 })];
  assert.equal(upsertRow(list, row('a', 'done', { rev: 4 })), list);
});

test('a queue row says what it waits on once', () => {
  assert.equal(nowLine({ now: 'Waiting: CI · 2 of 4 checks', waiting_on: 'CI · 2 of 4 checks' }), 'Waiting: CI · 2 of 4 checks');
  assert.equal(nowLine({ now: 'Waiting for CI', waiting_on: 'CI · 2 of 4 checks' }), 'Waiting on CI · 2 of 4 checks');
  assert.equal(nowLine({ now: 'Building task 2 of 3', waiting_on: 'a heavy-lock slot' }), 'Building task 2 of 3 · Waiting on a heavy-lock slot');
  assert.equal(nowLine({ now: 'Building task 2 of 3', waiting_on: null }), 'Building task 2 of 3');
});

const cells = (...st: string[]) => ['spec', 'plan', 'build', 'verify', 'review', 'ship'].map((stage, i) => ({ stage, status: st[i] ?? 'pending' }));
const ids = (it: unknown, slots?: { running: number; max: number }): string[] => startActions(it as never, slots).map((a) => a.id);

test('what moves an item: a waiting, held or failed one, and nothing for one that runs or is done', () => {
  const q = { state: 'queued', now: '', stages: cells() };
  assert.deepEqual(ids({ ...q, position: 1 }), ['start', 'hold'], 'the first is already next');
  assert.deepEqual(ids({ ...q, position: 2 }), ['start', 'run_next', 'hold']);
  assert.deepEqual(ids({ ...q, held: true }), ['start', 'queue']);
  assert.deepEqual(ids({ ...q, held: false }), [], 'it is starting');
  assert.deepEqual(ids({ state: 'running', now: '', stages: cells('done') }), []);
  assert.deepEqual(ids({ state: 'done', now: '', stages: cells() }), []);
  assert.equal(startActions({ state: 'failed', now: '', stages: cells('done', 'failing') } as never)[0].label, 'Continue');
  assert.equal(startActions({ state: 'failed', now: '', stages: cells() } as never)[0].label, 'Try again', 'it never started');
  assert.equal(startActions({ state: 'failed', now: '', stages: cells(), flow_run_id: 'r' } as never)[0].label, 'Continue');
});

test('Start now says when it goes over the limit', () => {
  assert.equal(overLimit({ running: 2, max: 3 }), null);
  assert.equal(overLimit(null), null);
  assert.equal(overLimit({ running: 1, max: 1 }), 'This goes over the limit of 1: 1 working.');
  const [start] = startActions({ state: 'queued', now: '', position: 1, stages: cells() } as never, { running: 3, max: 3 });
  assert.match(start.hint, /over the limit of 3: 3 working/);
});

test('the slots say who holds them, so “3 of 2 running” never stands beside “0 working”', () => {
  assert.equal(slotLine({ running: 3, max: 2, asks: 1 }), '2 working, 1 waiting for you (holds a slot)');
  assert.equal(slotLine({ running: 2, max: 2, asks: 2 }), '2 waiting for you (each holds a slot)');
  assert.equal(slotLine({ running: 0, max: 2 }), '0 working');
  assert.equal(queueReason('Waiting for a free slot: 3 of 2 running', { running: 3, max: 2, asks: 1 }), 'Waiting for a free slot: 2 working, 1 waiting for you (holds a slot)');
  assert.equal(queueReason('Waiting for a free slot: 1 of 1 running', { running: 0, max: 1, asks: 0 }), 'Waiting for a free slot: 1 of 1 running', 'nobody to name: the daemon’s own words');
  assert.equal(queueReason('Waiting for a free slot: 3 of 2 running'), 'Waiting for a free slot: 3 of 2 running');
  assert.equal(queueReason('Waiting for memory', { running: 1, max: 1 }), 'Waiting for memory');
});

test('an item a restart paused asks for its Resume; one a person paused waits', () => {
  const row = (now: string, paused_by: string) => ({ id: now, state: 'paused', now, paused_by, waiting_on: null, updated_at: '2026-12-22T00:00:00Z', stages: cells() }) as never;
  const cut = row('Daemon restarted while the run was active; resume it', 'restart'), mine = row('Paused by a person.', 'person'), limit = row('The provider limit is reached.', 'limit');
  assert.equal(asksYou(cut), true);
  assert.equal(asksYou(mine), false);
  assert.equal(queueGroup(limit, 0), 'needs', 'so does one a limit paused');
  assert.equal(nowLine(limit), 'The provider limit is reached.');
  assert.equal(queueGroup(cut, 0), 'needs');
  assert.equal(queueGroup(mine, 0), 'waiting');
  for (const it of [cut, mine]) assert.deepEqual(startActions(it).map((a) => [a.id, a.control]), [['resume', 'resume']]);
  assert.equal(nowLine(cut), 'Otto restarted while it ran. Resume it to go on.');
  assert.equal(nowLine(mine), 'Paused by a person.');
});

test('a stopped item can only be started over; a failed one goes on, or starts over', () => {
  assert.deepEqual(startActions({ state: 'stopped', now: 'Stopped', stages: cells() } as never).map((a) => [a.id, a.control]), [['start_over', 'start_over']]);
  const failed = (o: object) => startActions({ state: 'failed', now: '', flow_run_id: 'r', stages: cells(), ...o } as never).map((a) => a.id);
  assert.deepEqual(failed({ can_continue: true, can_start_over: true }), ['continue', 'start_over']);
  assert.deepEqual(failed({ can_continue: false, can_start_over: true }), ['start_over']);
});

test('held items are On hold, in their own group, never among the waiting ones', () => {
  const g = groupQueue([
    row('h', 'queued', { held: true, now: '' }), row('p2', 'queued', { position: 2 }), row('paused', 'paused'), row('p1', 'queued', { position: 1 }),
  ], NOW);
  assert.deepEqual(g.map((x) => [x.label, x.items.map((i) => i.id)]), [['Waiting', ['paused', 'p1', 'p2']], ['On hold', ['h']]]);
  assert.equal(itemWord({ state: 'queued', held: true, now: '' }).word, 'On hold');
  assert.equal(itemWord({ state: 'queued', position: 1, now: '' }).word, 'Queued');
  assert.equal(nowLine({ state: 'queued', held: true, now: 'Queued: not started yet', waiting_on: null }), 'Waits until you start it');
});

test('the filter takes several words in any order, over title, repository, flow and state', () => {
  const list = [row('a', 'failed', { key: 'F-4', title: 'Rename the README title', now: '', repo_name: 'ledger-service', kind: 'chore', flow_name: 'Feature' })];
  const find = (q: string): number => filterItems(list, { repo: null, mine: false, me: null, q }).length;
  assert.equal(find('title rename'), 1);
  assert.equal(find('ledger  failed readme'), 1);
  assert.equal(find('rename wallet'), 0);
  assert.equal(find('  '), 1);
});

test('a stopped item: where it stood is Stopped, what came after never started, and who did it', () => {
  const s = shownStages({ state: 'stopped', stage: 'plan', stages: cells('done', 'failing', 'skipped', 'skipped', 'skipped', 'pending') } as never);
  assert.equal(trackText(s), 'Spec done, Plan stopped, Build not started, Verify not started, Review not started, Ship not started');
  assert.equal(s[1].word.tone, '');
  assert.equal(trackText(shownStages({ state: 'done', stage: 'ship', stages: cells('done', 'skipped') } as never)).startsWith('Spec done, Plan skipped'), true);
  const log = (by_name: string | null, text: string) => ({ state: 'stopped', log: [{ by: 'you', by_name, text }] }) as never;
  assert.equal(stoppedLine(log('Dana', 'Stopped'), ['Dana']), 'You stopped this');
  assert.equal(stoppedLine(log('Dana', 'Stopped: not needed'), ['Noa']), 'Dana stopped this: not needed');
  assert.equal(stoppedLine({ state: 'stopped', log: [] }, []), 'This was stopped');
  assert.equal(stoppedLine({ state: 'failed', log: [] }, []), null);
});

test('an item’s time is the agents’, with the whole in the tooltip', () => {
  const it = { active_secs: 44, elapsed_secs: 600, finished_at: null };
  assert.equal(workTime(it), '44s');
  assert.equal(workTimeTitle(it), 'Agents worked for 44s, added up over all of them. 10m in all, waiting included, since it was created.');
});

test('a report reads as Markdown, without a stray language line, and says Continue', () => {
  const failed = '## Run failed\n\n**Next:** Fix the cause above and start a new run; the integrated work stays on `x`.';
  assert.equal(reportMarkdown(`Markdown\n\n---\n\n${failed}`), '## Run failed\n\n**Next:** Fix the cause above, then press Continue; the integrated work stays on `x`.');
  assert.equal(reportMarkdown('Markdown'), '');
  assert.equal(reportMarkdown('Markdown tables render now.'), 'Markdown tables render now.');
  assert.equal(reportMarkdown('Added the export.\n\n---\n\nMore'), 'Added the export.\n\n---\n\nMore');
});

test('an agent is named by what it does, not by the engine’s key', () => {
  assert.equal(agentTitle('Plan & Architecture · planner-0'), 'Plan & Architecture · Planner');
  assert.equal(agentTitle('Plan & Architecture · planner-1'), 'Plan & Architecture · Planner 2');
  assert.equal(agentTitle('Review · lens-1-error_handling'), 'Review · error handling');
  assert.equal(agentTitle('Performance scan · discovery-1-6'), 'Performance scan · Scanner 6');
  assert.equal(agentTitle('Build · task-01KX-0'), 'Build');
  assert.equal(agentTitle('Verify · verifier-1-0-ab12'), 'Verify · Verifier');
  assert.equal(agentTitle('Plan · synthesis'), 'Plan · synthesis');
  assert.equal(agentTitle('lead'), 'lead');
});

test('a failing stage reads Failed once the item has ended', () => {
  assert.equal(stageStatusWord('failing').word, 'Failing');
  assert.equal(stageStatusWord('failing', true).word, 'Failed');
  assert.equal(stageStatusWord('done', true).word, 'Done');
});

test('a check that runs no command says who judged it', () => {
  const c = (over: object) => checkRunBy({ kind: 'manual', command: null, status: 'passed', run_by: 'agent', ...over } as never);
  assert.equal(c({}), 'Judged by an agent');
  assert.equal(c({ run_by: null }), 'Checked by a person');
  assert.equal(c({ run_by: null, status: 'pending' }), 'Not checked yet');
  assert.equal(c({ kind: 'command', command: 'npm test' }), 'Run by the agent, observed by Otto');
});

test('a check that ran but waits for its verdict does not read as never run', () => {
  assert.equal(checkWord({ status: 'pending' }).word, 'Not run');
  assert.equal(checkWord({ status: 'pending', run_by: 'otto', exit_code: 0 }).word, 'Not judged yet');
  assert.equal(checkWord({ status: 'pending', run_by: 'agent', exit_code: null }).word, 'Not judged yet');
  assert.equal(checkWord({ status: 'passed', run_by: 'otto', exit_code: 0 }).word, 'Passed');
});
