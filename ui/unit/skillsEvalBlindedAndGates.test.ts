import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  classifyGateReasons,
  scoreBlindedPairs,
} from '../src/modules/skills-eval/blindedPairMath.ts';

test('OT-33.03: reversing candidate order reports unstable verdict and withholds winner on position bias', () => {
  const report = scoreBlindedPairs('skill-v1', 'skill-v2', 42, [
    {
      example_id: 'ex-1',
      task: 'implement retry policy',
      forward_x_is_a: true,
      forward: { score_x: 92, score_y: 78, winner: 'x', rationale: 'X looks cleaner' },
      reversed: { score_x: 91, score_y: 79, winner: 'x', rationale: 'X still looks cleaner' },
    },
  ]);

  assert.equal(report.verdict, 'unstable');
  assert.equal(report.winner, null);
  assert.equal(report.winner_withheld, true);
  assert.equal(report.unstable_count, 1);
  assert.equal(report.stability_rate, 0);
  assert.equal(report.examples[0].order_unstable, true);
  assert.equal(report.examples[0].position_bias_detected, true);
  assert.equal(report.examples[0].forward_winner, 'a');
  assert.equal(report.examples[0].reversed_winner, 'b');
  assert.ok(report.reasons.some((r) => r.includes('ex-1')));
});

test('OT-33.03: conflicting matched examples withhold winner and report variance stats', () => {
  const report = scoreBlindedPairs('skill-v1', 'skill-v2', 7, [
    {
      example_id: 'ex-1',
      forward_x_is_a: true,
      forward: { score_x: 90, score_y: 70, winner: 'x' },
      reversed: { score_x: 70, score_y: 90, winner: 'y' },
    },
    {
      example_id: 'ex-2',
      forward_x_is_a: false,
      forward: { score_x: 92, score_y: 70, winner: 'x' },
      reversed: { score_x: 70, score_y: 92, winner: 'y' },
    },
  ]);

  assert.equal(report.verdict, 'conflicting');
  assert.equal(report.winner, null);
  assert.equal(report.winner_withheld, true);
  assert.equal(report.a_wins, 1);
  assert.equal(report.b_wins, 1);
  assert.ok(report.variance > 0);
  assert.ok(report.std_error > Math.abs(report.mean_delta));
});

test('OT-33.03: consistent order-stable improvement crowns winner with paired delta', () => {
  const report = scoreBlindedPairs('skill-v1', 'skill-v2', 99, [
    {
      example_id: 'ex-1',
      forward_x_is_a: true,
      forward: { score_x: 70, score_y: 88, winner: 'y' },
      reversed: { score_x: 86, score_y: 70, winner: 'x' },
    },
    {
      example_id: 'ex-2',
      forward_x_is_a: false,
      forward: { score_x: 90, score_y: 72, winner: 'x' },
      reversed: { score_x: 72, score_y: 92, winner: 'y' },
    },
  ]);

  assert.equal(report.verdict, 'winner_b');
  assert.equal(report.winner, 'skill-v2');
  assert.equal(report.winner_withheld, false);
  assert.equal(report.b_wins, 2);
  assert.equal(report.unstable_count, 0);
  assert.equal(report.stability_rate, 1);
  assert.ok(Math.abs(report.mean_delta - 18) < 1e-9);
});

test('OT-33.01: classifyGateReasons separates deterministic fixtures, held-out tasks, and score reasons', () => {
  const grouped = classifyGateReasons([
    'composite score 70 is below the 80 threshold',
    'deterministic check failed: auth-fixture: `cargo test auth_fixture` → failed',
    "held-out task 'heldout-pagination' was not executed against this candidate revision",
  ]);
  assert.equal(grouped.deterministic.length, 1);
  assert.ok(grouped.deterministic[0].includes('auth-fixture'));
  assert.equal(grouped.heldOut.length, 1);
  assert.ok(grouped.heldOut[0].includes('heldout-pagination'));
  assert.equal(grouped.other.length, 1);
});

test('OT-33.03: missing reversed judgment is never counted as stable and withholds winner', () => {
  const report = scoreBlindedPairs('skill-v1', 'skill-v2', 42, [
    {
      example_id: 'ex-1',
      forward_x_is_a: true,
      forward: { score_x: 80, score_y: 95, winner: 'y', rationale: 'score only' },
      reversed: null,
    },
  ]);
  assert.equal(report.winner_withheld, true);
  assert.equal(report.winner, null);
  assert.equal(report.stability_rate, 0);
  assert.equal(report.unstable_count, 1);
});

test('OT-33.03: conflicting matched examples with unequal margins (+30, +30, -3) withhold winner', () => {
  const mk = (id: string, a: number, b: number) => ({
    example_id: id,
    forward_x_is_a: true,
    forward: { score_x: a, score_y: b, winner: b > a ? 'y' : 'x' },
    reversed: { score_x: b, score_y: a, winner: b > a ? 'x' : 'y' },
  });
  const report = scoreBlindedPairs('skill-v1', 'skill-v2', 11, [
    mk('ex-1', 60, 90),
    mk('ex-2', 60, 90),
    mk('ex-3', 83, 80),
  ]);
  assert.equal(report.verdict, 'conflicting');
  assert.equal(report.winner_withheld, true);
  assert.equal(report.winner, null);
  assert.equal(report.a_wins, 1);
  assert.equal(report.b_wins, 2);
});
