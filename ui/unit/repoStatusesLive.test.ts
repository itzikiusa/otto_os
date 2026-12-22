import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

// The branch labels of rows, panes and lists share the places the daemon has
// for watched repositories.
const src = (p: string): URL => new URL(`../src/${p}`, import.meta.url);
const flush = async () => { for (let i = 0; i < 20; i++) await Promise.resolve(); };

function live() {
  const held = new Set<string>();
  const log: string[] = [];
  const mod = loadSource(src('lib/stores/repoStatuses.svelte.ts'), {
    svelte: { untrack: <T>(fn: () => T) => fn() },
    '../pageActive.svelte': { usePageActive: () => () => true },
    './git.svelte': { git: { subscribeRepo: (id: string) => { held.add(id); log.push('+' + id); return () => { held.delete(id); log.push('-' + id); }; } } },
  }, { queueMicrotask });
  return { held, log, max: mod.MAX_LIVE_REPOS as number, repos: mod.liveRepos };
}

test('all rows of the window together keep at most the shared number of repos live', async () => {
  const l = live();
  const rows = Array.from({ length: l.max + 6 }, (_, i) => ({ id: `r${i}` }));
  for (const r of rows) l.repos.set(r, [r.id]);
  await flush();
  assert.equal(l.held.size, l.max);
  assert.ok(!l.held.has(`r${l.max}`));
  // A row that scrolls away gives its place to one that waited.
  l.repos.drop(rows[0]);
  await flush();
  assert.equal(l.held.size, l.max);
  assert.ok(!l.held.has('r0') && l.held.has(`r${l.max}`));
});

test('a long list never pushes out the rows and panes that show one repo', async () => {
  const l = live();
  l.repos.set('list', Array.from({ length: 40 }, (_, i) => `w${i}`));
  await flush();
  assert.equal(l.held.size, l.max);
  for (const id of ['a', 'b', 'c']) l.repos.set(id, [id]);
  await flush();
  assert.equal(l.held.size, l.max);
  for (const id of ['a', 'b', 'c', 'w0']) assert.ok(l.held.has(id), id);
});

test('two rows of one repo share it, and re-rendering a row does not drop it', async () => {
  const l = live();
  l.repos.set('x', ['r']);
  l.repos.set('y', ['r']);
  await flush();
  l.repos.drop('x');
  l.repos.set('x', ['r']);
  l.repos.drop('y');
  await flush();
  assert.deepEqual(l.log, ['+r']);
  l.repos.drop('x');
  await flush();
  assert.deepEqual(l.log, ['+r', '-r']);
});
