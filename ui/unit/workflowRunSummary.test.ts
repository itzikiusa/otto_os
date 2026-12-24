import { test } from 'node:test';
import assert from 'node:assert/strict';
import { logTail, restWords, splitSteps, summaryLine, summaryTitle } from '../src/modules/workflows/runs/runSummary.ts';
import { clockTime } from '../src/modules/workflows/runs/runWords.ts';

const START = new Date(2026, 11, 23, 7, 21).toISOString();
const NOW = Date.parse(START) + 180_000;
const step = (id: string, status: string, started = true) => ({ id, name: id, kind: 'log', start: null, end: null, node: { node_id: id, status, logs: [], started_at: started ? START : null } }) as never;

test('the title says what happened, with the step that failed', () => {
  assert.equal(summaryTitle('Release validation', 'failed', 3), 'Release validation failed at step 3');
  assert.equal(summaryTitle('Release validation', 'failed', null), 'Release validation failed');
  assert.equal(summaryTitle('Digest', 'needs_you', null), 'Digest is waiting for you');
  assert.equal(summaryTitle('Digest', 'succeeded', null), 'Digest finished');
  assert.equal(summaryTitle('Digest', 'canceled', null), 'Digest was canceled');
});

test('the line under it: who, when, how long and how long it usually takes', () => {
  const finishedAt = new Date(NOW).toISOString();
  const at = clockTime(START);
  assert.equal(summaryLine({ origin: { kind: 'manual', user_name: 'Alex' }, startedAt: START, finishedAt, typicalMs: 120_000, state: 'failed' }, NOW), `Started by Alex ${at}, ran 3 min, usually 2 min`);
  assert.equal(summaryLine({ origin: { kind: 'schedule' }, startedAt: START, state: 'running' }, NOW), `Started on its schedule ${at}, 3 min so far`);
  assert.equal(summaryLine({ startedAt: START, state: 'queued' }, NOW), `Started ${at}, waiting 3 min`);
  assert.equal(summaryLine({ origin: { kind: 'chat', source: 'slack', user_name: 'Dana', channel_name: '#ops' }, startedAt: START, finishedAt, state: 'succeeded' }, NOW), `Started by Dana in #ops (Slack) ${at}, ran 3 min`);
  // Another day names the day too.
  assert.match(summaryLine({ startedAt: START, finishedAt, state: 'succeeded' }, NOW + 3 * 86_400_000), /23/);
});

test('steps that never started fold; a stopped step stays in the list', () => {
  const steps = [step('a', 'success'), step('b', 'error'), step('c', 'skipped', false), step('d', 'pending', false), step('e', 'skipped')];
  const ended = splitSteps(steps, false);
  assert.deepEqual(ended.shown.map((s) => s.id), ['a', 'b', 'e']);
  assert.deepEqual(ended.rest.map((s) => s.id), ['c', 'd']);
  // While the run goes on, a skipped step was decided; only pending ones are ahead.
  assert.deepEqual(splitSteps(steps, true).rest.map((s) => s.id), ['d']);
  assert.equal(restWords(12, false), '12 steps didn’t run');
  assert.equal(restWords(1, true), '1 step to go');
});

test('the log box shows the last lines, also of a many-line entry', () => {
  assert.equal(logTail(['one', 'two\nthree\n', 'four'], 2), 'three\nfour');
  assert.equal(logTail([]), '');
});
