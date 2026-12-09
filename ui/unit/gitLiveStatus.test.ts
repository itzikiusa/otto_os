import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';
import * as livePaths from '../src/lib/gitLivePaths.ts';
import * as latest from '../src/lib/latest.ts';

// `repo_status_changed` (otto-git watch.rs) → git.applyRepoChanged(): the Git
// page re-reads local status right away instead of on the next auto-fetch.

const status = (n: number) => ({
  branch: 'main', upstream: 'origin/main', ahead: 0, behind: 0,
  changes: Array.from({ length: n }, (_, i) => ({ path: `f${i}.ts`, kind: 'modified', staged: false, unstaged: true })),
});
const flush = async () => { for (let i = 0; i < 20; i++) await Promise.resolve(); };

function fixture() {
  const listeners = new Map<string, () => void>();
  const document = {
    hidden: false,
    hasFocus: () => true,
    addEventListener: (t: string, fn: () => void) => listeners.set(t, fn),
    removeEventListener: (t: string) => listeners.delete(t),
  };
  const gets: { url: string; result: ReturnType<typeof deferred<ReturnType<typeof status>>> }[] = [];
  // The store's typed client (lib/api/git.ts) runs for real over the same
  // transport stub: `relative` loads it, `lib/api/client` is its import.
  const imports: Record<string, unknown> = {
    '../api/client': { api: { get: (url: string) => {
      const result = deferred<ReturnType<typeof status>>();
      gets.push({ url, result });
      return result.promise;
    } } },
    '../loadError': { loadErrorText: (e: unknown) => (e instanceof Error ? e.message : String(e)) },
    '../gitLivePaths': livePaths, '../latest': latest,
  };
  imports['lib/api/client'] = imports['../api/client'];
  const { git } = loadSource(new URL('../src/lib/stores/git.svelte.ts', import.meta.url), imports, { document, setTimeout, clearTimeout }, { relative: true });
  return { git, gets, document, listeners };
}

test('a change to a shown repo re-reads its local status at once', async () => {
  const f = fixture();
  f.git.openRepoIds = ['r1'];
  f.git.applyRepoChanged('r1');
  assert.deepEqual(f.gets.map((g) => g.url), ['/repos/r1/status']);
  f.gets[0].result.resolve(status(2));
  await flush();
  assert.equal(f.git.statusById.r1.changes.length, 2);
  assert.equal(f.git.liveRev.r1, 1);
});

test('a repo nobody shows is ignored', () => {
  const f = fixture();
  f.git.openRepoIds = ['r1'];
  f.git.applyRepoChanged('other');
  assert.equal(f.gets.length, 0);
});

test('a burst while a read is in flight costs exactly one more read', async () => {
  const f = fixture();
  f.git.openRepoIds = ['r1'];
  f.git.applyRepoChanged('r1');
  f.git.applyRepoChanged('r1');
  f.git.applyRepoChanged('r1');
  f.git.applyRepoChanged('r1');
  assert.equal(f.gets.length, 1);
  f.gets[0].result.resolve(status(1));
  await flush();
  assert.equal(f.gets.length, 2);
  f.gets[1].result.resolve(status(3));
  await flush();
  assert.equal(f.gets.length, 2);
  assert.equal(f.git.statusById.r1.changes.length, 3);
});

test('a hidden window waits and reads once when visible again', async () => {
  const f = fixture();
  f.git.openRepoIds = ['r1'];
  f.document.hidden = true;
  f.git.applyRepoChanged('r1');
  f.git.applyRepoChanged('r1');
  assert.equal(f.gets.length, 0);
  f.document.hidden = false;
  f.listeners.get('visibilitychange')?.();
  assert.equal(f.gets.length, 1);
  assert.equal(f.listeners.has('visibilitychange'), false);
});

test('the open diff learns which paths a change touched, unioned across a coalesced burst', async () => {
  const f = fixture();
  f.git.openRepoIds = ['r1'];
  f.git.applyRepoChanged('r1', ['src/a.ts']);
  f.gets[0].result.resolve(status(1));
  await flush();
  assert.equal(f.git.liveTouches('r1', 'src/a.ts'), true);
  assert.equal(f.git.liveTouches('r1', 'src/b.ts'), false, 'another file skips its re-read');

  // Two events while a read is in flight: the follow-up read covers both.
  f.git.applyRepoChanged('r1', ['src/b.ts']);
  f.git.applyRepoChanged('r1', ['src/c.ts']);
  f.gets[1].result.resolve(status(1));
  await flush();
  f.gets[2].result.resolve(status(1));
  await flush();
  assert.equal(f.git.liveTouches('r1', 'src/c.ts'), true);

  // No paths (index/HEAD moved): every open diff re-reads.
  f.git.applyRepoChanged('r1');
  f.gets[3].result.resolve(status(1));
  await flush();
  assert.equal(f.git.liveTouches('r1', 'anything.ts'), true);
});

// G-072 / G-450: the daemon's `refs` flag decides the refs re-read; an
// outside edit or a stage never starts a /refs (and so a history) read.
test('edits and index-only changes leave refs alone; a refs burst is kept across a merge', async () => {
  const f = fixture();
  f.git.openRepoIds = ['r1'];
  for (let i = 0; i < 20; i++) {
    f.git.applyRepoChanged('r1', ['src/a.ts'], false);
    f.gets.at(-1)?.result.resolve(status(1));
    await flush();
  }
  f.git.applyRepoChanged('r1', undefined, false); // a stage: index only
  f.gets.at(-1)?.result.resolve(status(1));
  await flush();
  assert.equal(f.git.refsRev.r1 ?? 0, 0, 'no refs bump for edits or a stage');
  assert.ok(f.gets.every((g) => g.url === '/repos/r1/status'), 'only status reads');

  // A remote-ref move ([]) merged with a file edit while a read is in flight.
  f.git.applyRepoChanged('r1', ['x.ts'], false);
  f.git.applyRepoChanged('r1', [], true);
  f.git.applyRepoChanged('r1', ['src/b.ts'], false);
  f.gets.at(-1)?.result.resolve(status(1));
  await flush();
  f.gets.at(-1)?.result.resolve(status(1));
  await flush();
  assert.equal(f.git.refsRev.r1, 1, 'the refs move survives the merge');

  // An older daemon (no flag) keeps today's guess: unknown paths bump refs.
  f.git.applyRepoChanged('r1');
  f.gets.at(-1)?.result.resolve(status(1));
  await flush();
  assert.equal(f.git.refsRev.r1, 2);
});
