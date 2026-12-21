import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';
import * as graphWipInsights from '../src/modules/git/gitWorktreeGraphWipInsights.ts';

// architecture-1-09: the refs + history state left GraphView for
// git/graph/graphData.svelte.ts. The splice-safety rules that
// gitGraphSplice.test.ts pinned on the component (lostRef / setRefs /
// applyGraph) run here against the real module: a moved, removed or NEW ref
// whose tip is outside the fresh page forces a full re-read of the history.

const git = (name: string) => new URL(`../src/modules/git/${name}`, import.meta.url);
const list = (...shas: string[]) => shas.map((sha, i) => ({
  sha, short_sha: sha, subject: sha, author: 'a', date: '', refs: [], parents: shas[i + 1] ? [shas[i + 1]] : [],
}));

function data(firstPage: number) {
  const src = loadSource(git('graph/graphData.svelte.ts'), {
    svelte: { untrack: (fn: () => unknown) => fn() },
    '../../../lib/api/client': { api: {} },
    '../../../lib/toast.svelte': { toasts: {} },
    '../../../lib/toastError': { toastError() {} },
    '../../../lib/stores/git.svelte': { git: { refsRev: {} } },
    '../../../lib/api/gitOverview': { readOverview: () => Promise.reject(new Error('no overview in this fixture')) },
    '../../../lib/diff/gitBridge.svelte': { gitBridge: { stashCount: {} } },
    '../graph-cache': { graphCache: { get: () => null, set() {} } },
    '../graph-splice': { spliceHistory: () => null },
    '../ref-menus': loadSource(git('ref-menus.ts'), {}),
    './historyScope': loadSource(new URL('../src/modules/git/graph/historyScope.ts', import.meta.url), { '../gitWorktreeGraphWipInsights': graphWipInsights }),
    './graphSync.svelte': { createGraphSync: () => ({ flushPendingRefs() {}, adoptRefsRev() {}, flushResync() {} }) },
  });
  // Exercise the rules at a 2-commit "first page".
  const d = src.createGraphData({ repoId: 'r1', onstatus() {}, graphVisible: () => true });
  assert.equal(src.FIRST_PAGE, 200);
  const reloads: boolean[] = [];
  d.reloadGraph = async (full = false) => { reloads.push(full); };
  // Seed `commits` the way a reload lands them (gen 0 = the current load).
  const seed = (commits: ReturnType<typeof list>) =>
    d.applyGraph({ gen: 0, want: firstPage, more: null, commits, error: null, stashes: null, worktrees: null });
  return { d, reloads, seed };
}

// graphData checks moved tips against its FIRST_PAGE (2000) prefix: pad the
// histories so "outside the fresh page" means past 2000 commits.
const pad = (n: number, tag: string) => Array.from({ length: n }, (_, i) => `${tag}${i}`);

test('rewinding a same-name ref outside the fresh prefix invalidates the retained tail', () => {
  const { d, seed } = data(2000);
  seed(list(...pad(2000, 'recent-'), 'old-tip', 'base'));
  const refs = (sha: string) => ({ local: [{ name: 'old-branch', sha }], remote: [], tags: [] });
  assert.equal(d.lostRef(refs('old-tip'), refs('base')), true);
  assert.equal(d.lostRef(refs('old-tip'), refs('old-tip')), false);
  // Fast growth whose old tip is inside the checked prefix keeps the splice path.
  assert.equal(d.lostRef(refs('recent-0'), refs('new-tip')), false);
  assert.equal(d.lostRef({ local: [], remote: [], tags: [{ name: 'v1', sha: 'old-tip' }] },
    { local: [], remote: [], tags: [{ name: 'v1', sha: 'base' }] }), true);
});

test('a moved tip displaced from the fresh page also invalidates a spliced tail', () => {
  const { d, reloads, seed } = data(2000);
  seed(list(...pad(1999, 'recent-'), 'old-tip', 'base'));
  d.setRefs({ local: [{ name: 'side', sha: 'old-tip' }], remote: [], tags: [] });
  d.setRefs({ local: [{ name: 'side', sha: 'base' }], remote: [], tags: [] });
  // New unrelated commits pushed the old tip below the fresh boundary.
  d.applyGraph({ gen: 0, want: 2000, more: false, commits: list('new', ...pad(1999, 'recent-'), 'old-tip', 'base'), error: null, stashes: null, worktrees: null });
  assert.deepEqual(reloads, [true]);
});

test('a NEW ref whose tip is older than the fresh page re-reads the history in full', () => {
  const { d, reloads, seed } = data(2000);
  seed(list(...pad(2000, 'recent-'), 'old-feat'));
  d.setRefs({ local: [{ name: 'main', sha: 'recent-0' }], remote: [], tags: [] });
  // A fetched branch whose (weeks-old) commits sit below the page.
  d.setRefs({ local: [{ name: 'main', sha: 'recent-0' }], remote: [{ name: 'origin/old-feature', sha: 'old-feat' }], tags: [] });
  d.applyGraph({ gen: 0, want: 2000, more: false, commits: list(...pad(2000, 'recent-'), 'old-feat'), error: null, stashes: null, worktrees: null });
  assert.deepEqual(reloads, [true]);
});

test('a NEW ref whose tip is inside the fresh page keeps the splice path', () => {
  const { d, reloads, seed } = data(2000);
  seed(list('recent', 'mid', 'base'));
  d.setRefs({ local: [{ name: 'main', sha: 'recent' }], remote: [], tags: [] });
  d.setRefs({ local: [{ name: 'main', sha: 'recent' }, { name: 'topic', sha: 'fresh' }], remote: [], tags: [] });
  d.applyGraph({ gen: 0, want: 2000, more: false, commits: list('fresh', 'recent', 'mid', 'base'), error: null, stashes: null, worktrees: null });
  assert.deepEqual(reloads, []);
  assert.deepEqual(d.commits.map((c: { sha: string }) => c.sha), ['fresh', 'recent', 'mid', 'base']);
  // The tip was consumed: a later unrelated splice doesn't re-read for it.
  d.applyGraph({ gen: 0, want: 2000, more: false, commits: list('fresh', 'recent', 'mid', 'base'), error: null, stashes: null, worktrees: null });
  assert.deepEqual(reloads, []);
});

test('two failed background refreshes in a row raise the stale bar; a success clears it', () => {
  const { d, seed } = data(2000);
  seed(list('a', 'b'));
  const miss = { gen: 0, want: 2000, more: null, commits: null, error: new Error('offline'), stashes: null, worktrees: null };
  d.applyGraph(miss);
  assert.equal(d.refreshError, null);
  d.applyGraph(miss);
  assert.ok(d.refreshError);
  seed(list('a', 'b'));
  assert.equal(d.refreshError, null);
  d.noteBackgroundRead(new Error('x'));
  assert.equal(d.refsStaleError, null);
  d.noteBackgroundRead(new Error('x'));
  assert.ok(d.refsStaleError);
  d.noteBackgroundRead(null);
  assert.equal(d.refsStaleError, null);
});

test('a re-sync whose refs prove the splice unsafe reads the history ONCE, only as much as was held', async () => {
  // A stale branch (tip far below the first page) deleted outside Otto. It
  // used to read a first page, then the old 10k "first page" on top of it.
  const urls: string[] = [];
  let pending: unknown = { local: [{ name: 'main', sha: 'c0' }], remote: [], tags: [] };
  const src = loadSource(git('graph/graphData.svelte.ts'), {
    svelte: { untrack: (fn: () => unknown) => fn() },
    '../../../lib/api/client': {
      api: {
        get: async (url: string) => {
          urls.push(url);
          const limit = Number(/limit=(\d+)/.exec(url)?.[1] ?? 0);
          return url.includes('/log?') ? list(...pad(limit, 'c')) : [];
        },
      },
    },
    '../../../lib/toast.svelte': { toasts: {} },
    '../../../lib/toastError': { toastError() {} },
    '../../../lib/stores/git.svelte': { git: { refsRev: {} } },
    '../../../lib/api/gitOverview': { readOverview: () => Promise.reject(new Error('no overview in this fixture')) },
    '../../../lib/diff/gitBridge.svelte': { gitBridge: { stashCount: {} } },
    '../graph-cache': { graphCache: { get: () => null, set() {} } },
    '../graph-splice': loadSource(git('graph-splice.ts'), {}),
    '../ref-menus': loadSource(git('ref-menus.ts'), {}),
    './historyScope': loadSource(new URL('../src/modules/git/graph/historyScope.ts', import.meta.url), { '../gitWorktreeGraphWipInsights': graphWipInsights }),
    './graphSync.svelte': {
      createGraphSync: (h: { setRefs(r: unknown): void }) => ({
        adoptRefsRev() {},
        flushResync() {},
        pendingRefsFor: () => pending,
        flushPendingRefs() {
          if (pending) h.setRefs(pending);
          pending = null;
        },
      }),
    },
  });
  const d = src.createGraphData({ repoId: 'r1', onstatus() {}, graphVisible: () => true });
  d.applyGraph({ gen: 0, want: 1200, more: true, commits: list(...pad(1200, 'c')), error: null, stashes: null, worktrees: null });
  d.setRefs({ local: [{ name: 'main', sha: 'c0' }, { name: 'stale', sha: 'c900' }], remote: [], tags: [] });
  await d.reloadGraph();
  assert.deepEqual(urls.filter((u) => u.includes('/log?')), ['/repos/r1/log?all=true&limit=1200']);
  assert.equal(d.commits.length, 1200);
  assert.equal(d.hasMore, true);
  // The refs landed and the next ordinary move splices one page again.
  urls.length = 0;
  pending = { local: [{ name: 'main', sha: 'c0' }], remote: [], tags: [] };
  await d.reloadGraph();
  assert.deepEqual(urls.filter((u) => u.includes('/log?')), ['/repos/r1/log?all=true&limit=200']);
});

test('a re-sync that moved only remote refs (a fetch) reads the history alone, not stashes / worktrees', async () => {
  const urls: string[] = [];
  let pending: unknown = null;
  const src = loadSource(git('graph/graphData.svelte.ts'), {
    svelte: { untrack: (fn: () => unknown) => fn() },
    '../../../lib/api/client': { api: { get: async (url: string) => { urls.push(url); return url.includes('/log?') ? list('n', 'c0') : []; } } },
    '../../../lib/toast.svelte': { toasts: {} },
    '../../../lib/toastError': { toastError() {} },
    '../../../lib/stores/git.svelte': { git: { refsRev: {} } },
    '../../../lib/api/gitOverview': { readOverview: () => Promise.reject(new Error('no overview in this fixture')) },
    '../../../lib/diff/gitBridge.svelte': { gitBridge: { stashCount: {} } },
    '../graph-cache': { graphCache: { get: () => null, set() {} } },
    '../graph-splice': loadSource(git('graph-splice.ts'), {}),
    '../ref-menus': loadSource(git('ref-menus.ts'), {}),
    './historyScope': loadSource(new URL('../src/modules/git/graph/historyScope.ts', import.meta.url), { '../gitWorktreeGraphWipInsights': graphWipInsights }),
    './graphSync.svelte': {
      createGraphSync: (h: { setRefs(r: unknown): void }) => ({
        adoptRefsRev() {},
        flushResync() {},
        pendingRefsFor: () => pending,
        flushPendingRefs() { if (pending) h.setRefs(pending); pending = null; },
      }),
    },
  });
  const d = src.createGraphData({ repoId: 'r1', onstatus() {}, graphVisible: () => true });
  d.applyGraph({ gen: 0, want: 200, more: false, commits: list('c0'), error: null, stashes: null, worktrees: null });
  const main = { name: 'main', sha: 'c0' };
  d.setRefs({ local: [main], remote: [{ name: 'origin/main', sha: 'c0' }], tags: [] });
  const sideReads = () => urls.filter((u) => /\/(stashes|worktrees)$/.test(u)).length;
  // A fetch moved origin/main: the log only.
  pending = { local: [main], remote: [{ name: 'origin/main', sha: 'n' }], tags: [] };
  await d.reloadGraph();
  assert.equal(urls.filter((u) => u.includes('/log?')).length, 1);
  assert.equal(sideReads(), 0);
  // A local branch moved (a commit, a new worktree's branch): the side lists too.
  pending = { local: [{ name: 'main', sha: 'n' }], remote: [{ name: 'origin/main', sha: 'n' }], tags: [] };
  await d.reloadGraph();
  assert.equal(sideReads(), 2);
  // A plain reload (a user action) still reads them.
  await d.reloadGraph();
  assert.equal(sideReads(), 4);
});

// G-165 / G-180: a page and a reload in flight together.
function racing() {
  const calls: { url: string; d: ReturnType<typeof deferred<unknown>> }[] = [];
  const src = loadSource(git('graph/graphData.svelte.ts'), {
    svelte: { untrack: (fn: () => unknown) => fn() },
    '../../../lib/api/client': { api: { get: (url: string) => {
      if (!url.includes('/log?')) return Promise.resolve([]);
      const d = deferred<unknown>();
      calls.push({ url, d });
      return d.promise;
    } } },
    '../../../lib/toast.svelte': { toasts: {} },
    '../../../lib/toastError': { toastError() {} },
    '../../../lib/stores/git.svelte': { git: { refsRev: {}, refs: async () => ({ refs: null, error: null }) } },
    '../../../lib/api/gitOverview': { readOverview: () => Promise.reject(new Error('no overview in this fixture')) },
    '../../../lib/diff/gitBridge.svelte': { gitBridge: { stashCount: {} } },
    '../graph-cache': { graphCache: { get: () => null, set() {} } },
    // The reload's page is δ new commits on top of what is held.
    '../graph-splice': { spliceHistory: (held: unknown[], page: { sha: string }[]) => [...page.filter((c) => c.sha.startsWith('new')), ...held] },
    '../ref-menus': loadSource(git('ref-menus.ts'), {}),
    './historyScope': loadSource(new URL('../src/modules/git/graph/historyScope.ts', import.meta.url), { '../gitWorktreeGraphWipInsights': graphWipInsights }),
    './graphSync.svelte': { createGraphSync: () => ({ flushPendingRefs() {}, adoptRefsRev() {}, flushResync() {}, pendingRefsFor: () => null }) },
  });
  const d = src.createGraphData({ repoId: 'r1', onstatus() {}, graphVisible: () => true });
  const held = pad(1200, 'c');
  d.applyGraph({ gen: 0, want: 1200, more: true, commits: list(...held), error: null, stashes: null, worktrees: null });
  const flush = async () => { for (let i = 0; i < 6; i++) await new Promise<void>((r) => queueMicrotask(r)); };
  return { d, calls, held, flush };
}

test('G-165: a page asked for during a reload is dropped, so the cursor stays on what is held', async () => {
  const { d, calls, held, flush } = racing();
  const reload = d.refreshAfter();
  await flush();
  const page = d.loadMore();
  await flush();
  const logs = calls.filter((c) => c.url.includes('/log?'));
  assert.equal(logs.length, 2, logs.map((c) => c.url).join(' '));
  // The reload lands first: 3 new commits on top (δ = 3)…
  logs[0].d.resolve(list('new0', 'new1', 'new2', ...held.slice(0, 197)));
  await reload;
  assert.equal(d.commits.length, 1203);
  // …then the scroll page that was cut at the OLD offset.
  logs[1].d.resolve(list(...held.slice(1197), ...pad(997, 'old')));
  assert.equal(await page, false);
  void d.loadMore();
  await flush();
  const next = calls.filter((c) => c.url.includes('/log?'))[2];
  assert.match(next.url, new RegExp(`skip=${d.commits.length}(&|$)`));
});

test('G-180: a walk to a commit says "unknown" (null) when the read fails, and retries a superseded page', async () => {
  const { d, calls, held, flush } = racing();
  const failed = d.loadUntil('fa12');
  await flush();
  calls.at(-1)!.d.reject(new Error('offline'));
  assert.equal(await failed, null);
  // A reload lands during the walk: the walk goes again from the new cursor.
  const walk = d.loadUntil('fa12');
  await flush();
  const reload = d.refreshAfter();
  await flush();
  const logs = calls.filter((c) => c.url.includes('/log?'));
  const [walkPage, reloadPage] = logs.slice(-2);
  reloadPage.d.resolve(list('new0', ...held.slice(0, 199)));
  await reload;
  walkPage.d.resolve(list(...pad(10, 'x'), 'fa12'));
  await flush();
  const retry = calls.at(-1)!;
  assert.match(retry.url, /until=fa12/);
  assert.match(retry.url, /skip=1201/);
  retry.d.resolve(list(...pad(10, 'x'), 'fa12'));
  assert.equal(await walk, true);
});
