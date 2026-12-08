import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';

// UG1 (Git history graph batch): graph/graphSync.svelte.ts re-syncs.
const git = (name: string) => new URL(`../src/modules/git/${name}`, import.meta.url);
const refsOf = (sha: string) => ({ local: [{ name: 'main', sha, is_current: true }], remote: [], tags: [] });

test('G-068: back-to-back refs bumps read /refs at most twice and keep the newest answer', async () => {
  const effects: (() => void)[] = [];
  const store = { refsRev: { r1: 0 } as Record<string, number>, refs: (_id: string) => Promise.resolve({ refs: null, error: null }) };
  const reads: ReturnType<typeof deferred<{ refs: unknown; error: null }>>[] = [];
  store.refs = () => { const d = deferred<{ refs: unknown; error: null }>(); reads.push(d); return d.promise as never; };
  const mod = loadSource(git('graph/graphSync.svelte.ts'), {
    svelte: { untrack: (fn: () => unknown) => fn() },
    '../../../lib/stores/git.svelte': { git: store },
    '../../../lib/diff/gitBridge.svelte': { gitBridge: { graphRefresh: null } },
    '../ref-menus': { withoutRemoteHeads: (r: unknown) => r },
  }, { $effect: (fn: () => void) => effects.push(fn), document: { addEventListener() {}, removeEventListener() {} } });
  const applied: unknown[] = [];
  mod.createGraphSync({
    repoId: 'r1', refs: null, initialLoad: Promise.resolve(),
    graphVisible: () => true, historyMoved: () => false,
    setRefs: (r: unknown) => applied.push(r), noteBackgroundRead() {},
    reloadGraph: async () => {}, refreshAfter: async () => {},
  });
  const refsEffect = effects[0];
  refsEffect(); // first observation
  const flush = async () => { for (let i = 0; i < 6; i++) await new Promise<void>((r) => queueMicrotask(r)); };
  for (let rev = 1; rev <= 3; rev++) {
    store.refsRev.r1 = rev;
    refsEffect();
    await flush();
  }
  assert.equal(reads.length, 1);
  reads[0].resolve({ refs: refsOf('old'), error: null });
  await flush();
  assert.equal(reads.length, 2);
  reads[1].resolve({ refs: refsOf('new'), error: null });
  await flush();
  assert.equal(reads.length, 2);
  assert.deepEqual(applied.at(-1), refsOf('new'));
});
