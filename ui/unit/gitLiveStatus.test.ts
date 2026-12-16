import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';
import * as livePaths from '../src/lib/gitLivePaths.ts';
import * as latest from '../src/lib/latest.ts';

// `repo_status_changed` (otto-git watch.rs) → git.applyRepoChanged(): the Git
// page re-reads local status after a 300 ms trailing debounce while active, and
// defers to `liveDirty` (0 HTTP calls) when off-page / unsubscribed / hidden.

const status = (n: number) => ({
  branch: 'main', upstream: 'origin/main', ahead: 0, behind: 0,
  changes: Array.from({ length: n }, (_, i) => ({ path: `f${i}.ts`, kind: 'modified', staged: false, unstaged: true })),
});
const flush = async () => { for (let i = 0; i < 20; i++) await Promise.resolve(); };

function fixture(initialHash = '#/git') {
  let now = 1_000_000;
  let timerId = 0;
  const timers = new Map<number, { at: number; run: () => void }>();
  const listeners = new Map<string, () => void>();
  const document = {
    hidden: false,
    hasFocus: () => true,
    addEventListener: (t: string, fn: () => void) => listeners.set(t, fn),
    removeEventListener: (t: string) => listeners.delete(t),
  };
  const location = { hash: initialHash };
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
  const { git } = loadSource(new URL('../src/lib/stores/git.svelte.ts', import.meta.url), imports, {
    document,
    location,
    setTimeout: (fn: () => void, ms: number) => {
      timers.set(++timerId, { at: now + ms, run: fn });
      return timerId;
    },
    clearTimeout: (id: number) => { timers.delete(id); },
  }, { relative: true });
  const advance = async (ms: number) => {
    now += ms;
    const ready = [...timers].filter(([, t]) => t.at <= now);
    for (const [id, t] of ready) {
      timers.delete(id);
      t.run();
    }
    await flush();
  };
  return { git, gets, document, location, listeners, advance };
}

test('a change to a shown repo re-reads its local status after trailing debounce', async () => {
  const f = fixture('#/git');
  f.git.openRepoIds = ['r1'];
  f.git.applyRepoChanged('r1');
  assert.equal(f.gets.length, 0, 'debounced before 300 ms');
  await f.advance(300);
  assert.deepEqual(f.gets.map((g) => g.url), ['/repos/r1/status']);
  f.gets[0].result.resolve(status(2));
  await flush();
  assert.equal(f.git.statusById.r1.changes.length, 2);
  assert.equal(f.git.liveRev.r1, 1);
  assert.equal(f.git.indexRev.r1, 1);
  f.git.applyRepoChanged('r1', ['f0.ts']);
  await f.advance(300);
  f.gets[1].result.resolve(status(2));
  await flush();
  assert.equal(f.git.indexRev.r1, 1, 'an edit to a tracked file leaves the index alone');
  const forced = f.git.refreshStatus('r1', { force: true });
  f.gets[2].result.resolve(status(2));
  await forced;
  assert.equal(f.git.indexRev.r1, 2);
});

test('status retains cap transitions even if the visible paths do not change', () => {
  const { git } = fixture();
  const s = status(1);
  s.changes[0].kind = 'untracked';
  git.setStatus('r1', s);
  assert.equal(git.setStatus('r1', { ...s, untracked_truncated: true, untracked_total: 2 }), true);
  assert.equal(git.setStatus('r1', { ...s, untracked_truncated: true, untracked_total: 3 }), true);
  assert.equal(git.statusById.r1.untracked_total, 3);
  assert.equal(git.setStatus('r1', s), true);
});

test('a repo nobody shows is ignored', async () => {
  const f = fixture('#/git');
  f.git.openRepoIds = ['r1'];
  f.git.applyRepoChanged('other');
  await f.advance(500);
  assert.equal(f.gets.length, 0);
});

test('off-page repo changes defer to liveDirty with 0 HTTP calls until returning to Git or subscribing', async () => {
  const f = fixture('#/agents');
  f.git.openRepoIds = ['r1'];
  f.git.primary = { id: 'r1', name: 'r1', path: '/repo' };
  for (let i = 0; i < 20; i++) f.git.applyRepoChanged('r1', [`src/f${i}.ts`]);
  await f.advance(1000);
  assert.equal(f.gets.length, 0, '0 HTTP status calls while off Git with no subscribers');
  assert.equal(f.git.isLiveDirty('r1'), true);

  // Returning to the Git surface flushes the accumulated dirty state in 1 call.
  const leave = f.git.enterLiveSurface();
  assert.equal(f.gets.length, 1);
  f.gets[0].result.resolve(status(5));
  await flush();
  assert.equal(f.git.statusById.r1.changes.length, 5);
  assert.equal(f.git.liveTouches('r1', 'src/f19.ts'), true);
  leave();
});

test('a burst while idle collapses into 1 debounced read; a burst while in flight costs 1 follow-up read', async () => {
  const f = fixture('#/git');
  f.git.openRepoIds = ['r1'];
  f.git.applyRepoChanged('r1');
  await f.advance(100);
  f.git.applyRepoChanged('r1');
  await f.advance(100);
  f.git.applyRepoChanged('r1');
  assert.equal(f.gets.length, 0, 'burst keeps pushing trailing timer');
  await f.advance(300);
  assert.equal(f.gets.length, 1, 'entire burst triggers 1 read');

  // More changes arrive while request #1 is in flight -> exactly 1 follow-up.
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
  const f = fixture('#/git');
  f.git.openRepoIds = ['r1'];
  f.document.hidden = true;
  f.git.applyRepoChanged('r1');
  f.git.applyRepoChanged('r1');
  await f.advance(500);
  assert.equal(f.gets.length, 0);
  f.document.hidden = false;
  f.listeners.get('visibilitychange')?.();
  assert.equal(f.gets.length, 1);
  assert.equal(f.listeners.has('visibilitychange'), false);
});

test('the open diff learns which paths a change touched, unioned across a coalesced burst', async () => {
  const f = fixture('#/git');
  f.git.openRepoIds = ['r1'];
  f.git.applyRepoChanged('r1', ['src/a.ts']);
  await f.advance(300);
  f.gets[0].result.resolve(status(1));
  await flush();
  assert.equal(f.git.liveTouches('r1', 'src/a.ts'), true);
  assert.equal(f.git.liveTouches('r1', 'src/b.ts'), false, 'another file skips its re-read');

  // Two events coalesced within debounce window: one read covers both.
  f.git.applyRepoChanged('r1', ['src/b.ts']);
  f.git.applyRepoChanged('r1', ['src/c.ts']);
  await f.advance(300);
  assert.equal(f.gets.length, 2);
  f.gets[1].result.resolve(status(1));
  await flush();
  assert.equal(f.git.liveTouches('r1', 'src/b.ts'), true);
  assert.equal(f.git.liveTouches('r1', 'src/c.ts'), true);

  // No paths (index/HEAD moved): every open diff re-reads.
  f.git.applyRepoChanged('r1');
  await f.advance(300);
  f.gets[2].result.resolve(status(1));
  await flush();
  assert.equal(f.git.liveTouches('r1', 'anything.ts'), true);
});

// G-072 / G-450: the daemon's `refs` flag decides the refs re-read; an
// outside edit or a stage never starts a /refs (and so a history) read.
test('edits and index-only changes leave refs alone; a refs burst is kept across a merge', async () => {
  const f = fixture('#/git');
  f.git.openRepoIds = ['r1'];
  for (let i = 0; i < 20; i++) {
    f.git.applyRepoChanged('r1', ['src/a.ts'], false);
  }
  await f.advance(300);
  f.gets.at(-1)?.result.resolve(status(1));
  await flush();
  f.git.applyRepoChanged('r1', undefined, false); // a stage: index only
  await f.advance(300);
  f.gets.at(-1)?.result.resolve(status(1));
  await flush();
  assert.equal(f.git.refsRev.r1 ?? 0, 0, 'no refs bump for edits or a stage');
  assert.ok(f.gets.every((g) => g.url === '/repos/r1/status'), 'only status reads');

  // A remote-ref move ([]) merged with a file edit in the same burst.
  f.git.applyRepoChanged('r1', ['x.ts'], false);
  f.git.applyRepoChanged('r1', [], true);
  f.git.applyRepoChanged('r1', ['src/b.ts'], false);
  await f.advance(300);
  f.gets.at(-1)?.result.resolve(status(1));
  await flush();
  assert.equal(f.git.refsRev.r1, 1, 'the refs move survives the merge');

  // An older daemon (no flag) keeps today's guess: unknown paths bump refs.
  f.git.applyRepoChanged('r1');
  await f.advance(300);
  f.gets.at(-1)?.result.resolve(status(1));
  await flush();
  assert.equal(f.git.refsRev.r1, 2);
});
