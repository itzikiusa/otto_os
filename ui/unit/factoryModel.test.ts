// Factory's pure model: queue grouping, default stage, cost/time words, rev guard.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { costLabel, defaultView, groupQueue, isNewer, nowLine, resultRetry, stageStatusWord, upsertRow } from '../src/modules/factory/factoryModel.ts';
import { agentTime, quietLabel } from '../src/lib/components/run/runFormat.ts';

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

test('result view offers only what the daemon accepts: retry a failed run, nothing for done or stopped', () => {
  assert.deepEqual(resultRetry({ state: 'failed', flow_run_id: 'r' }), { action: 'retry', label: 'Retry from the failed step' });
  assert.deepEqual(resultRetry({ state: 'failed', flow_run_id: null }), { action: 'retry', label: 'Try again' }, 'its start failed');
  assert.equal(resultRetry({ state: 'done', flow_run_id: 'r' }), null);
  assert.equal(resultRetry({ state: 'stopped', flow_run_id: 'r' }), null);
});

test('a failing stage reads Failed once the item has ended', () => {
  assert.equal(stageStatusWord('failing').word, 'Failing');
  assert.equal(stageStatusWord('failing', true).word, 'Failed');
  assert.equal(stageStatusWord('done', true).word, 'Done');
});
