// What a run waits for, in the words of its page: how long against how long it
// should take, who decided what, and what a person can choose.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { FlowWait, FlowWaitAnswer } from '../src/lib/api/types';
import { answerLine, asksYou, longWaits, pastWaits, waitChoices, waitReq, waitTime, waitWhat } from '../src/modules/factory/flows/flowWaits.ts';

const NOW = Date.parse('2026-12-23T10:30:00Z');
const wait = (over: Partial<FlowWait> = {}): FlowWait => ({
  id: 'w1', owner: 'o', key: 'k', kind: 'command', what: 'npm test', agent_id: null, task_id: null, started_at: '2026-12-23T10:18:00Z', ended_at: null,
  expected_secs: 300, expected_from: 'the plan', asked_at: null, facts: '', last_line: '', asks_person: false, look_again_secs: null, needed: false, answers: [], ...over,
});
const said = (over: Partial<FlowWaitAnswer> = {}): FlowWaitAnswer => ({
  word: 'wait', reason: 'The suite is large', how: '', look_again_minutes: null, by: 'ai', at: '2026-12-23T10:25:00Z', elapsed_secs: 420, last_line: '', ...over,
});

test('the time says how long it runs and how long it should take, never a limit', () => {
  assert.equal(waitTime(wait(), NOW), 'Running for 12m, expected 5m');
  assert.equal(waitTime(wait({ expected_secs: null }), NOW), 'Running for 12m, expected time not known');
  assert.equal(waitTime(wait({ ended_at: '2026-12-23T10:28:00Z' }), NOW), 'Ran for 10m, expected 5m');
});

test('shown: every command Otto runs, and an agent’s turn or tool only once it is long; what asks comes first', () => {
  const turn = wait({ id: 'turn', kind: 'turn', expected_secs: 3600 });
  const slow = wait({ id: 'slow', kind: 'tool' });
  const asks = wait({ id: 'asks', kind: 'turn', expected_secs: null, asks_person: true });
  const over = wait({ id: 'over', ended_at: '2026-12-23T10:20:00Z', answers: [said()] });
  assert.deepEqual(longWaits([wait(), turn, slow, asks, over], NOW).map((w) => w.id), ['asks', 'w1', 'slow']);
  assert.deepEqual(pastWaits([wait(), over]).map((w) => w.id), ['over']);
  assert.equal(asksYou(asks), true);
  assert.equal(asksYou({ ...asks, ended_at: asks.started_at }), false);
  assert.deepEqual(longWaits(undefined, NOW), []);
});

test('a reader who may not see the command reads that there is one', () => {
  assert.equal(waitWhat(wait({ kind: 'tool', what: '' })), 'A command or tool of an agent');
  assert.equal(waitWhat(wait()), 'npm test');
});

test('a decision names who made it and why', () => {
  const name = (id: string) => (id === 'u1' ? 'You' : null);
  assert.equal(answerLine(said(), name), 'The lead at 7m: keep waiting. The suite is large');
  assert.equal(answerLine(said({ by: 'u1', word: 'again', reason: '', how: 'use the small set' }), name), 'You at 7m: stop and try again, with “use the small set”');
  assert.equal(answerLine(said({ by: 'otto', word: 'look', reason: '' }), name), 'Otto at 7m: look closer');
  assert.equal(answerLine(said({ by: 'u2', word: 'without', reason: '' }), name), 'Another person at 7m: go on without it');
});

test('the choices fit what runs: words only for an agent, “without” only when the run can go on', () => {
  assert.deepEqual(waitChoices(wait()).map((c) => c.id), ['wait', 'look', 'again', 'without']);
  assert.deepEqual(waitChoices(wait({ kind: 'turn', needed: true })).map((c) => c.id), ['wait', 'look', 'again', 'again_how']);
  assert.deepEqual(waitReq('again_how', 'use the small set'), { word: 'again', how: 'use the small set' });
  assert.deepEqual(waitReq('without'), { word: 'without' });
});
