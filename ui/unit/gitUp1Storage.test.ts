// G-341: the merge dialog starts on the strategy last merged with in the repo.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';

const store = new Map<string, string>();
(globalThis as { localStorage?: unknown }).localStorage = { getItem: (k: string) => store.get(k) ?? null, setItem: (k: string, v: string) => void store.set(k, v) };
const { lastStrategy, rememberStrategy } = await import('../src/modules/git/pr-merge-strategy.ts');

test('G-341: the last strategy is remembered per repository; junk is ignored', () => {
  assert.equal(lastStrategy('r1'), null);
  rememberStrategy('r1', 'squash');
  assert.equal(lastStrategy('r1'), 'squash');
  assert.equal(lastStrategy('r2'), null);
  store.set('otto_pr_merge_strategy_r2', 'octopus');
  assert.equal(lastStrategy('r2'), null);
});

test('G-341: a successful merge remembers its strategy; the dialog opens on it', async () => {
  const saved: string[] = [];
  const st = componentFunctions(new URL('../src/modules/git/PrMergeModal.svelte', import.meta.url), ['doMerge'], {
    canMerge: true, number: 7, repoId: 'r1', strategy: 'rebase', deleteSource: false, pinSha: 'aaa', disposed: false, merging: false, error: null,
    api: { post: async () => ({}) }, toasts: { success: () => {} }, invalidateFocusPrs: () => {}, onmerged: () => {},
    rememberStrategy: (r: string, s: string) => saved.push(`${r}:${s}`),
  });
  await st.doMerge();
  assert.deepEqual(saved, ['r1:rebase']);
  const text = (await import('node:fs')).readFileSync(new URL('../src/modules/git/PrMergeModal.svelte', import.meta.url), 'utf8');
  assert.match(text, /\$state\(untrack\(\(\) => initialStrategy \?\? lastStrategy\(repoId\)\) \?\? 'merge'\)/);
});
