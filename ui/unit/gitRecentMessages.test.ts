import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';

// G-142: ⋯ → Recent messages lists your last distinct subjects in this repo
// (from the log, filtered by your commit email) and a pick fills the summary.

test('recent messages: yours, distinct, at most ten; a pick fills the summary', async () => {
  const urls: string[] = [];
  const log = Array.from({ length: 14 }, (_, i) => ({ subject: i < 2 ? 'fix: same' : `feat: ${i}` }));
  const ctx = componentFunctions(new URL('../src/modules/git/wip/WipComposer.svelte', import.meta.url), ['recentItems'], {
    repoId: 'r1', subject: '', who: { user_email: 'me@x.test' },
    api: { get: async (u: string) => (urls.push(u), log) },
  }) as Record<string, any>;
  const items = await ctx.recentItems();
  assert.equal(urls[0], '/repos/r1/log?limit=30&author=me%40x.test');
  assert.equal(items.length, 10);
  assert.equal(items[0].label, 'fix: same');
  assert.equal(items[1].label, 'feat: 2', 'duplicates folded');
  items[1].action();
  assert.equal(ctx.subject, 'feat: 2');
});

test('a failed log read leaves the entry empty instead of failing the menu', async () => {
  const ctx = componentFunctions(new URL('../src/modules/git/wip/WipComposer.svelte', import.meta.url), ['recentItems'], {
    repoId: 'r1', subject: '', who: null, api: { get: async () => { throw new Error('offline'); } },
  }) as Record<string, any>;
  assert.equal((await ctx.recentItems()).length, 0);
});
