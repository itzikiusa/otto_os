import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { discardConfirm } from '../src/modules/git/wip/wipTree.ts';

// G-001: a whole-file discard's toast offers Undo, which applies the backup
// stash the daemon kept.

const WIP = new URL('../src/modules/git/WipPanel.svelte', import.meta.url);

function harness(backup?: string) {
  const posts: unknown[] = [];
  const pushed: { action?: { label: string; run: () => Promise<void> } }[] = [];
  const statuses: unknown[] = [];
  const fns = componentFunctions(WIP, ['discardPaths'], {
    repoId: 'r1',
    confirmer: { ask: async () => true },
    discardConfirm,
    status: { changes: [] },
    indexOf: () => 0,
    settleFocus: async () => {},
    pathsLabel: (p: string[]) => p.join(', '),
    plural: (n: number, w: string) => `${n} ${w}${n === 1 ? '' : 's'}`,
    onstatus: (s: unknown) => statuses.push(s),
    toastError: () => {},
    api: {
      post: async (url: string, body: unknown) => {
        posts.push(JSON.parse(JSON.stringify({ url, body })));
        return { changes: [], backup_stash: backup };
      },
    },
    toasts: { push: (_l: string, _t: string, _b: unknown, _ms: number, opts: { action?: never }) => pushed.push(opts), error: () => {}, info: () => {} },
  });
  return { discardPaths: fns.discardPaths as (p: string[], l: string, s: string) => Promise<void>, posts, pushed, statuses };
}

test('Undo applies the backup stash', async () => {
  const h = harness('c'.repeat(40));
  await h.discardPaths(['a.txt', 'new.bin'], '2 files', 'staged');
  const action = h.pushed[0].action!;
  assert.equal(action.label, 'Undo');
  await action.run();
  assert.deepEqual(h.posts[1], { url: '/repos/r1/stash', body: { op: 'apply', sha: 'c'.repeat(40) } });
  assert.equal(h.statuses.length, 2);
});

test('no backup, no Undo', async () => {
  const h = harness();
  await h.discardPaths(['a.txt'], 'a.txt', 'staged');
  assert.equal(h.pushed[0].action, undefined);
});
