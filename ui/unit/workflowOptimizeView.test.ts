import { test } from 'node:test';
import assert from 'node:assert/strict';
import { afterMarks, canApply, estimateLines, groupChanges, initialSelection, listingRemovedText, savingText } from '../src/modules/workflows/optimize/optimizeView.ts';
import type { OptimizeChange } from '../src/lib/api/types';

const ch = (id: string, effect: OptimizeChange['effect'], preselected: boolean, rule: OptimizeChange['rule'] = 'parallel', nodes = ['n1']): OptimizeChange =>
  ({ id, rule, nodes, title: id, why: '', effect, preselected });
const changes = [ch('a', 'may_change_output', true), ch('b', 'same_contract', true, 'go_gates_script'), ch('c', 'changes_findings', false, 'review_declared_lenses'), ch('d', 'may_change_output', true, 'single_repo_skip', ['n3'])];

test('changes are grouped by what they may change, in a fixed order', () => {
  assert.deepEqual(groupChanges(changes).map((g) => [g.label, g.changes.map((c) => c.id)]), [
    ['Same result, faster', ['b']],
    ['Faster; the output may read differently', ['a', 'd']],
    ['May change findings', ['c']],
  ]);
  assert.deepEqual(groupChanges([]), []);
});

test('the first selection is the server\'s; the lens hold starts unticked; Apply needs one tick', () => {
  assert.deepEqual(initialSelection(changes), ['a', 'b', 'd']);
  assert.equal(canApply([]), false);
  assert.equal(canApply(['a']), true);
});

test('saving and estimate words', () => {
  assert.equal(savingText(282_000), '−4.7m');
  assert.equal(savingText(40_000), '−40s');
  assert.equal(savingText(undefined), '');
  const few = estimateLines({ runs: 2 });
  assert.equal(few.none, 'Not enough runs yet to estimate time (2 so far). The changes below are still checked.');
  assert.equal(few.typical, undefined);
  const e = estimateLines({ runs: 25, typical_before_ms: 17 * 60_000, typical_after_ms: 12 * 60_000, slow_before_ms: 29 * 60_000, slow_after_ms: 24 * 60_000 });
  assert.equal(e.typical, 'about 17m → 12m (typical)');
  assert.equal(e.slow, 'slow runs 29m → 24m');
  assert.equal(e.basis, 'from 25 runs');
});

// Seen on a 3-run history of quick runs: "Expected: about 17s → 32s (typical)",
// "−0s" on every change, and the Reads cell's entries run together.
test('a slower "after" is never the expected result, a saving under a second is not printed, the reads entries are separated', () => {
  const slower = estimateLines({ runs: 3, typical_before_ms: 17_000, typical_after_ms: 32_000, slow_before_ms: 56_000, slow_after_ms: 60_000, note: 'replaced steps\' times are estimates until they have run' });
  assert.deepEqual(slower, { none: 'No clear time saving on the last 3 runs. The changes below are still checked.' });
  // What the server sends now: no times at all.
  assert.deepEqual(estimateLines({ runs: 3, note: 'No clear time saving on the last 3 runs' }), slower);
  assert.equal(estimateLines({ runs: 3, typical_before_ms: 17_000, typical_after_ms: 17_000 }).typical, undefined);

  assert.equal(savingText(400), '');
  assert.equal(savingText(999), '');
  assert.equal(savingText(1000), '−1s');
  assert.equal(savingText(0), '');

  assert.equal(listingRemovedText(['step3-gather-context.md', 'step4-run-the-pr-gates.md']), 'No longer listed: step3-gather-context.md, step4-run-the-pr-gates.md');
  assert.equal(listingRemovedText([]), '');
});

test('the After view marks new steps and the steps a ticked change touches', () => {
  const node = (id: string) => ({ id, kind: 'agent_prompt', name: id, x: 0, y: 0, params: null });
  const base = { nodes: [node('n1'), node('n3')], edges: [] };
  const after = { nodes: [node('n1'), node('n3'), node('draft')], edges: [] };
  assert.deepEqual(afterMarks(base, after, changes, ['a']), { n1: 'side by side', draft: 'new' });
  assert.deepEqual(afterMarks(base, after, changes, ['d']), { n3: 'skipped on one repo', draft: 'new' });
});

test('estimate comparisons show seconds across minute and hour boundaries', () => {
  const estimate = estimateLines({runs: 4, typical_before_ms: 123_000, typical_after_ms: 119_000,
    slow_before_ms: 3_601_000, slow_after_ms: 3_599_000});
  assert.equal(estimate.typical, 'about 2m 3s → 1m 59s (typical)');
  assert.equal(estimate.slow, 'slow runs 1h 1s → 59m 59s');
  assert.equal(estimateLines({runs: 3, typical_before_ms: 60_200, typical_after_ms: 59_900}).typical,
    'about 1m 0.2s → 59.9s (typical)');
});
