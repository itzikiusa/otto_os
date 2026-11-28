// Should #4: the Run panel's coverage tree groups a report's files by directory with
// line totals (covered + partly covered out of all), sorted, and filters by path.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { coveragePct, coverageTree } from '../src/modules/ide/store/ideCoverageTree.ts';

const file = (path: string, covered: number[], partial: number[], missed: number[]) => ({ path, covered, partial, missed });

test('coverageTree groups files by directory with per-file and per-directory percentages', () => {
  const tree = coverageTree([
    file('pkg/b.go', [1, 2], [3], [4]),
    file('pkg/a.go', [1], [], [2, 3, 4]),
    file('main.go', [1, 2, 3], [], []),
  ]);
  assert.deepEqual(tree.map((d) => d.dir), ['.', 'pkg']);
  assert.deepEqual(tree[1].files.map((f) => [f.name, f.covered, f.total, f.pct]), [
    ['a.go', 1, 4, 25],
    ['b.go', 3, 4, 75],
  ]);
  assert.equal(tree[1].pct, 50);
  assert.equal(tree[0].files[0].pct, 100);
});

test('coverageTree filters by path, case-insensitively', () => {
  const tree = coverageTree([file('src/Calc.ts', [1], [], []), file('src/other.ts', [1], [], [])], 'calc');
  assert.deepEqual(tree.flatMap((d) => d.files.map((f) => f.path)), ['src/Calc.ts']);
});

test('coveragePct rounds to one decimal and is 0 for a file with no code lines', () => {
  assert.equal(coveragePct(2, 3), 66.7);
  assert.equal(coveragePct(0, 0), 0);
});
