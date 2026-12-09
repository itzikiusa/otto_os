import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { carryViewState } from '../src/lib/diff/diff-viewstate.ts';

// G-111: a working-tree reload (a staged hunk, an agent's write) keeps the
// open file open, and the only file of a diff never opens folded.

test('a reload keeps open/folded and "Load anyway" for files still present, even when their content moved', () => {
  const prev = { overrides: { 'big.ts': false, 'gone.ts': true }, composer: null, uncapped: new Map([['big.ts', new Set([2])]]), full: new Set(['big.ts']) };
  const unchanged = new Set<string>(); // big.ts changed (a hunk was staged)
  const carried = carryViewState(prev, unchanged, new Set(['big.ts']));
  assert.deepEqual(carried.overrides, { 'big.ts': false });
  assert.deepEqual([...carried.full], ['big.ts']);
  assert.equal(carried.uncapped.size, 0, 'index-based state still drops');
  assert.deepEqual(carryViewState(prev, unchanged).overrides, {}, 'without present: only unchanged files (PR view)');
});

test('the only file of a diff opens whatever its size; one of several over 400 lines folds', () => {
  const big = { path: 'big.ts', added: 450, deleted: 0, hunks: [] };
  const fns = (files: unknown[]) => componentFunctions(new URL('../src/modules/git/DiffViewer.svelte', import.meta.url), ['defaultCollapsed'], {
    collapseAll: false, isGenerated: () => false, prMode: false, viewed: new Set(), FILE_COLLAPSE_LINES: 400,
    diff: { files }, fileStat: (f: { added: number; deleted: number }) => ({ add: f.added, del: f.deleted }),
  });
  assert.equal(fns([big]).defaultCollapsed(big), false);
  assert.equal(fns([big, { ...big, path: 'b.ts' }]).defaultCollapsed(big), true);
});
