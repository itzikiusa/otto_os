import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

// G-093: a changed file's row menu reaches the IDE, its history, blame and
// its path — each only where it can work for that kind of change.

const opened: unknown[] = [];
const m = loadSource(new URL('../src/modules/git/wip/wipMenus.ts', import.meta.url), {
  '../../../lib/contextmenu.svelte': { ctxMenu: { show() {} } },
  '../../../lib/plural': { plural: (n: number, w: string) => `${n} ${w}s` },
  '../../../lib/clipboard': { copyWithToast: async () => true },
  '../../../lib/diff/gitBridge.svelte': { gitBridge: { openFileTool: (r: unknown) => opened.push(r) } },
  '../../../lib/router.svelte': { router: { go() {} } },
  '../../../lib/stores/git.svelte': { git: { allRepos: [], repos: [] } },
  '../gitQuickJump': { buildIdeRoute: () => 'ide' },
});
const ch = (kind: string, orig_path: string | null = null) => ({ path: 'src/a.ts', orig_path, kind, staged: false, unstaged: true });
const labels = (kind: string, ide: string | null = 'ide') => m.wipFileTools(ch(kind), 'r1', ide).map((i: { label: string }) => i.label).join(', ').split(', ');

test('the row menu per kind of change', () => {
  assert.deepEqual(labels('modified'), ['Open in IDE', 'File history', 'Blame', 'Copy path']);
  assert.deepEqual(labels('untracked'), ['Open in IDE', 'Copy path'], 'a new file has no history');
  assert.deepEqual(labels('added'), ['Open in IDE', 'Copy path']);
  assert.deepEqual(labels('deleted'), ['File history', 'Blame', 'Copy path'], 'nothing on disk to open');
  assert.deepEqual(labels('modified', null), ['File history', 'Blame', 'Copy path'], 'no repo path: no IDE route');
});

test('a renamed file shows the history and blame of the path HEAD has', () => {
  const items = m.wipFileTools(ch('renamed', 'src/old.ts'), 'r1', 'ide');
  items.find((i: { label: string }) => i.label === 'Blame').action();
  assert.deepEqual(JSON.parse(JSON.stringify(opened.at(-1))), { kind: 'blame', repoId: 'r1', path: 'src/old.ts' });
});

test('the list-wide actions keep to what the filter shows and to the sides that have files', () => {
  const calls: unknown[] = [];
  const f = (path: string) => ({ ...ch('modified'), path });
  const base = {
    staged: [f('a')], unstaged: [f('b'), f('c')], untracked: [], filtered: false, treeView: false, folders: 2,
    toggleView: () => calls.push('view'),
    stage: (paths: string[], stage: boolean) => calls.push([paths, stage]),
    discard: (paths: string[], label: string, section: string) => calls.push([paths, label, section]),
  };
  type Item = { label: string; disabled?: boolean; action: () => void };
  const items: Item[] = m.wipFileActions(base);
  assert.deepEqual(JSON.parse(JSON.stringify(items.map((i) => i.label))), ['Include all', 'Leave all out', 'Group by folder', 'Discard all included changes…', 'Discard all unstaged changes…']);
  for (const i of items) i.action();
  assert.deepEqual(JSON.parse(JSON.stringify(calls)), [
    [['b', 'c'], true], [['a'], false], 'view', [['a'], 'all 1 included files', 'staged'], [['b', 'c'], 'all 2 files', 'unstaged'],
  ]);
  const shown: Item[] = m.wipFileActions({ ...base, unstaged: [], filtered: true, folders: 1 });
  assert.deepEqual(JSON.parse(JSON.stringify(shown.map((i) => [i.label, !!i.disabled]))), [['Include shown', true], ['Leave shown out', false], ['Discard shown included changes…', false]]);
});
