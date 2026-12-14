import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';
import { componentFunctions } from './componentFunctions.ts';
import { graphCache, type GraphSnapshot } from '../src/modules/git/graph-cache.ts';
import { buildRepoTabMenu } from '../src/modules/git/repoTabFit.ts';
import { computeSqueezeLevel } from '../src/modules/git/toolbarFit.ts';
import type { CommitInfo, RefsResp } from '../src/lib/api/types';

test('computeSqueezeLevel picks the smallest squeeze level arithmetically without reflows', () => {
  // savings: [state=140, stash=44, pop=36, fetch=44, pull=38, push=42]
  const savings = [140, 44, 36, 44, 38, 42];
  // Fits with state words under availWant (with 4px slack).
  assert.equal(computeSqueezeLevel(500, 496, 496, savings), 0);
  // Doesn't fit availWant, but removing state (140) fits availFloor (360).
  assert.equal(computeSqueezeLevel(500, 450, 360, savings), 1);
  // Need to drop state (140) + stash (44) + pop (36) = 220 → 500 - 220 = 280 <= 280.
  assert.equal(computeSqueezeLevel(500, 260, 280, savings), 3);
  // Very narrow: squeezes all 6 steps.
  assert.equal(computeSqueezeLevel(500, 100, 100, savings), 6);
});

test('buildRepoTabMenu includes Close tab, Close others, Close to the right, and Close all', () => {
  const closed: string[][] = [];
  const moved: number[] = [];
  const items = buildRepoTabMenu(['r1', 'r2', 'r3'], 'r2', false, {
    move: (d) => moved.push(d),
    close: (ids) => closed.push([...ids]),
  });
  const labels = items.filter((i) => !i.separator).map((i) => i.label);
  assert.deepEqual(labels, ['Move left', 'Move right', 'Close tab', 'Close others', 'Close to the right', 'Close all']);

  items.find((i) => i.label === 'Close others')!.action!();
  items.find((i) => i.label === 'Close to the right')!.action!();
  items.find((i) => i.label === 'Close all')!.action!();
  assert.deepEqual(closed, [['r1', 'r3'], ['r3'], ['r1', 'r2', 'r3']]);

  // Last tab omits "Close to the right" and "Move right".
  const lastLabels = buildRepoTabMenu(['r1', 'r2'], 'r2', false, { move() {}, close() {} })
    .filter((i) => !i.separator)
    .map((i) => i.label);
  assert.deepEqual(lastLabels, ['Move left', 'Close tab', 'Close others', 'Close all']);
});

test('graphCache persists scrollTop, selectedSha, wipSelected, and sidebarState across data updates', () => {
  const base: GraphSnapshot = {
    refs: { local: [], remote: [], tags: [] } as unknown as RefsResp,
    commits: [{ sha: 'abc1234', short_sha: 'abc1234', subject: 'init', author: 'a', date: '2026-11-24T00:00:00Z', parents: [], refs: [] } as unknown as CommitInfo],
    stashes: [],
    stashesKnown: true,
    worktrees: [],
    submodules: [],
    hasMore: false,
    skipCursor: 1,
  };
  graphCache.drop('repo-ui');
  graphCache.set('repo-ui', base);
  graphCache.patchUi('repo-ui', {
    scrollTop: 640,
    selectedSha: 'abc1234',
    wipSelected: false,
    sidebarState: {
      localOpen: true,
      remoteOpen: false,
      tagsOpen: true,
      collapsedFolders: ['local:feat'],
      filter: 'main',
    },
  });

  // Subsequent data-only snapshot write preserves UI fields.
  graphCache.set('repo-ui', { ...base, skipCursor: 2 });
  const restored = graphCache.peek('repo-ui');
  assert.equal(restored?.scrollTop, 640);
  assert.equal(restored?.selectedSha, 'abc1234');
  assert.equal(restored?.wipSelected, false);
  assert.deepEqual(restored?.sidebarState, {
    localOpen: true,
    remoteOpen: false,
    tagsOpen: true,
    collapsedFolders: ['local:feat'],
    filter: 'main',
  });
  graphCache.drop('repo-ui');
});

test('graphSelection gitBridge.focus calls revealSha directly for commits older than 200 (no h.has guard)', async () => {
  const effects: (() => void)[] = [];
  const gitBridge = { focus: { repoId: 'repo-1', sha: 'oldsha123456', nonce: 1 } };
  const log: string[] = [];
  const toasts: string[] = [];
  const oldCommit = { sha: 'oldsha123456', short_sha: 'oldsha12', subject: 'Ancient commit', parents: [], refs: [] } as unknown as CommitInfo;
  const commits: CommitInfo[] = [];
  const bySha = new Map<string, CommitInfo>();

  const { createGraphSelection } = loadSource(
    new URL('../src/modules/git/graph/graphSelection.svelte.ts', import.meta.url),
    {
      svelte: { tick: async () => {}, untrack: <T>(fn: () => T) => fn() },
      '../../../lib/toast.svelte': { toasts: { error: (t: string, d: string) => toasts.push(`${t}: ${d}`), info: (t: string, d: string) => toasts.push(`${t}: ${d}`) } },
      '../../../lib/stores/git.svelte': { git: { wipRequest: null } },
      '../../../lib/router.svelte': { router: { parts: ['git'] } },
      '../../../lib/diff/gitBridge.svelte': { gitBridge },
      '../deepLink': { routeGraphRef: () => null },
      '../graph-commit-diff.svelte': { prefetchCommitSummary: () => () => {} },
    },
    { $effect: (fn: () => void) => effects.push(fn) },
  );

  const sel = createGraphSelection({
    repoId: 'repo-1',
    status: { branch: 'main', changes: [], ahead: 0, behind: 0, upstream: null },
    compact: false,
    sheetOnOpen: () => false,
    phone: false,
    showGraph: async () => {},
    refs: { local: [], remote: [], tags: [] },
    get commits() { return commits; },
    commitsLoading: false,
    bySha,
    firstParentChild: new Map(),
    has: () => false, // NOT in the first 200 loaded commits!
    loadUntil: async (sha: string) => {
      log.push(`loadUntil ${sha}`);
      commits.push(oldCommit);
      bySha.set(sha, oldCommit);
      return true;
    },
    chipsFor: () => [],
    branchTipCommit: () => null,
    scrollToCommit: (sha: string) => log.push(`scroll ${sha}`),
    focusRow: () => {},
    isHeadCommit: () => false,
  });

  // Run registered effects (triggers gitBridge.focus effect).
  for (const fn of effects) fn();
  await new Promise((r) => setImmediate(r));

  assert.deepEqual(log, ['loadUntil oldsha123456', 'scroll oldsha123456']);
  assert.equal(gitBridge.focus, null, 'a remount must not replay a consumed jump over the saved row');
  assert.equal(sel.selectedSha, 'oldsha123456');
  assert.deepEqual(toasts, []);
});

test('switching tabs preserves a deep selection and scroll window while trimming unseen rows', () => {
  const commits = Array.from({ length: 5000 }, (_, i) => ({ sha: String(i) }) as CommitInfo);
  const snapshot: GraphSnapshot = {
    refs: { local: [], remote: [], tags: [] } as unknown as RefsResp,
    commits, stashes: [], stashesKnown: true, worktrees: [], submodules: [],
    hasMore: false, skipCursor: commits.length,
  };
  graphCache.set('deep', snapshot);
  graphCache.patchUi('deep', { selectedSha: '900', scrollTop: 780 * 32 });
  graphCache.set('next', snapshot);
  const deep = graphCache.get('deep')!;
  assert.equal(deep.commits[900]?.sha, deep.selectedSha);
  assert.ok(deep.commits.length < commits.length);
  assert.equal(deep.skipCursor, deep.commits.length);
  assert.ok(deep.hasMore);
  graphCache.set('deep', snapshot);
  assert.equal(graphCache.peek('next')?.commits.length, 500);
  graphCache.patchUi('deep', { selectedSha: '12', scrollTop: 720 * 32 });
  graphCache.set('next', snapshot);
  assert.equal(graphCache.peek('deep')?.commits[750]?.sha, '750');
  graphCache.drop('deep');
  graphCache.drop('next');
});

test('a late page cannot add results or errors after changing the search field for the same text', async () => {
  for (const fail of [false, true]) {
    const old = deferred<{ sha: string }[]>();
    const state = componentFunctions(new URL('../src/modules/git/GraphSearchBar.svelte', import.meta.url),
      ['run', 'cancelPending', 'loadMoreHits'], {
        queryComplete: true, mode: 'grep', ran: 'match', ranMode: 'grep', results: [{ sha: 'first' }],
        loadingMoreHits: false, moreHits: true, nextOffset: 1, PAGE_HITS: 1, timer: null, inflight: null,
        activeSha: null, searchError: null, searching: false, AbortController, isAbortError: () => false,
        listEl: null, savedScroll: 0, searchUrl: (field: string) => field, loadErrorText: String,
        api: { get: (field: string) => field === 'grep' ? old.promise : [{ sha: 'author-match' }] },
      });
    const pending = state.loadMoreHits();
    state.mode = 'author';
    await state.run('match');
    if (fail) old.reject(new Error('late failure'));
    else old.resolve([{ sha: 'obsolete-result' }]);
    await pending;
    assert.equal(state.searchError, null);
    assert.deepEqual(Array.from(state.results, (c: any) => c.sha), ['author-match']);
  }
});
