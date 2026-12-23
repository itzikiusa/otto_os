import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

// Stashes, worktrees, remotes and the reflog follow changes made elsewhere,
// also when those arrive while the view is busy.
const src = (p: string): URL => new URL(`../src/${p}`, import.meta.url);
const flush = async () => { for (let i = 0; i < 20; i++) await Promise.resolve(); };

/** Effects that run when told to, like a component whose state just changed.
 *  One that cleans up is the mount effect: it reads no state and runs once. */
function effects() {
  const live: (() => void)[] = [];
  return {
    $effect: (fn: () => void | (() => void)) => { if (!fn()) live.push(fn as () => void); },
    rerun: () => { for (const fn of live) fn(); },
  };
}

test('a side list changed while a dialog works is read when the work ends', async () => {
  const fx = effects();
  const git = { sideRev: { r1: 0 } as Record<string, number> };
  const { QuietRefresh } = loadSource(src('lib/quietRefresh.ts'), {});
  const { useSideLists } = loadSource(src('modules/git/sideLists.svelte.ts'), {
    svelte: { untrack: <T>(fn: () => T) => fn() },
    '../../lib/pageActive.svelte': { usePageActive: () => () => true },
    // No spacing between reads here: only whether one happens matters.
    '../../lib/quietRefresh': { QuietRefresh: class extends QuietRefresh { constructor(run: unknown, visible: unknown) { super(run, visible, 0); } } },
    '../../lib/stores/git.svelte': { git },
  }, { $effect: fx.$effect, document: { hidden: false, addEventListener() {}, removeEventListener() {} } });
  let busy = true;
  let reads = 0;
  let during = () => {};
  useSideLists(() => 'r1', async () => { reads++; during(); }, () => busy);
  git.sideRev.r1 = 1;
  fx.rerun();
  await flush();
  assert.equal(reads, 0);
  busy = false;
  fx.rerun();
  await flush();
  assert.equal(reads, 1);
  // Work that starts while the list is being read drops that answer.
  during = () => { busy = true; };
  git.sideRev.r1 = 2;
  fx.rerun();
  await flush();
  assert.equal(reads, 2);
  during = () => {};
  busy = false;
  fx.rerun();
  await flush();
  assert.equal(reads, 3);
});
