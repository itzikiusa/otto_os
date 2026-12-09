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
