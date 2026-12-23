import assert from 'node:assert/strict';
import { test } from 'node:test';
import { groupProblems } from '../src/modules/ide/ideProblemGroups.ts';

const at = (path: string, line: number, severity: 'error' | 'warning' | 'info', column?: number) =>
  ({ path, line, column, severity, message: `${path}:${line}` }) as never;

test('problems are grouped by file in line order, numbered across files, with their counts', () => {
  const groups = groupProblems(
    [at('/r/b.go', 9, 'warning'), at('/r/a.go', 4, 'info'), at('/r/b.go', 2, 'error', 8), at('/r/b.go', 2, 'error', 3)],
    (path) => path.slice(3),
  );
  assert.deepEqual(groups.map((g) => [g.relPath, g.errors, g.warnings]), [['b.go', 2, 1], ['a.go', 0, 0]]);
  assert.deepEqual(groups[0].items.map((i) => [i.diag.line, i.diag.column, i.flatIdx]), [[2, 3, 0], [2, 8, 1], [9, undefined, 2]]);
  assert.deepEqual(groups[1].items.map((i) => i.flatIdx), [3]);
});
