import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';

// Checks, pull requests and issues live on forges and trackers that push
// nothing to Otto: open pages ask again, slowly and behind what is shown.
const git = (name: string) => new URL(`../src/modules/git/${name}`, import.meta.url);
const checks = loadSource(git('prChecksCache.ts'), {});
const query = loadSource(git('pr-query.ts'), { '../../lib/api/types': {} }, {}, { relative: true });
const ids = (rows: Iterable<{ number: number }>) => Array.from(rows, (r) => r.number);
const pr = (number: number, ci: string | null, over = {}) => ({ number, state: 'open', ci_status: ci, head_sha: 'h' + number, ...over });

test('checks are asked again until they pass, then rarely, and never on a closed PR', () => {
  const open = { state: 'open' };
  for (const s of ['pending', 'failure', 'none', 'unknown', null]) assert.equal(checks.checksDue(s, 1000, open, 1001), true, String(s));
  assert.equal(checks.checksDue('success', 1000, open, 1000 + 120_000), false);
  assert.equal(checks.checksDue('success', 1000, open, 1000 + checks.CHECKS_SETTLED_MS), true);
  assert.equal(checks.checksDue('success', 1000, { state: 'open', ci_status: 'failure' }, 1001), true);
  assert.equal(checks.checksDue('pending', 0, { state: 'merged' }, 1e9), false);
});

test('the detail page re-reads checks without a loading state and keeps them on a failure', async () => {
  let answer = deferred<{ ci: { state: string }; checks: unknown[] }>();
  const shown = { ci: { state: 'pending' }, checks: [] };
  const s = componentFunctions(git('PrDetail.svelte'), ['loadChecks'], {
    repoId: 'r1', number: 7, disposed: false, pr: { head_sha: 'h', ci_status: 'pending' }, checks: shown, checksSeq: 0, checksAt: 0,
    checksLoading: false, checksError: null, onloaded: undefined, forRow: (p: unknown) => p, loadErrorText: String,
    getCachedPrChecks: () => shown, setCachedPrChecks() {}, EMPTY_CHECKS: null,
    api: { bg: { get: () => answer.promise } },
  });
  let p = s.loadChecks('r1', 7, false, true);
  assert.equal(s.checksLoading, false);
  assert.equal(s.checks, shown);
  answer.resolve({ ci: { state: 'success' }, checks: [] });
  await p;
  assert.equal(s.checks.ci.state, 'success', 'a minute-old cache is not the answer');
  answer = deferred();
  p = s.loadChecks('r1', 7, false, true);
  answer.reject(new Error('offline'));
  await p;
  assert.equal(s.checks.ci.state, 'success');
  assert.equal(s.checksError, null);
});

test('the list asks about running checks first, a few at a time, and every row gets its turn', () => {
  const rows = [pr(1, 'success'), pr(2, 'failure'), pr(3, 'pending'), pr(4, 'pending'), pr(5, null), pr(6, 'pending', { state: 'merged' })];
  assert.deepEqual(ids(checks.ciRecheck(rows, 0)), [3, 4, 2]);
  const many = Array.from({ length: 10 }, (_, i) => pr(i + 1, 'pending'));
  assert.deepEqual(ids(checks.ciRecheck(many, 0)), [1, 2, 3, 4, 5, 6]);
  assert.deepEqual(ids(checks.ciRecheck(many, 6)), [7, 8, 9, 10, 1, 2]);
});

test('a list refresh keeps the known check result of the same commit only', () => {
  const merged = query.mergeRefreshed([pr(1, 'pending'), pr(2, 'success')], [pr(1, null), pr(2, null, { head_sha: 'new' })], 2);
  assert.deepEqual(Array.from(merged, (p: any) => p.ci_status), ['pending', null]);
});

test('a refresh of the list re-checks its running rows; a failed check keeps the row', async () => {
  let online = true;
  const asked: string[] = [];
  const s = componentFunctions(git('PrList.svelte'), ['refresh', 'loadCi'], {
    repoId: 'r1', refreshing: false, loading: false, error: '', loadRevision: 1, listTok: 'open', PER_PAGE: 50, page: 1, page1Count: 2,
    prs: [pr(1, 'pending'), pr(2, 'success')], hasMore: false, lastUpdated: 0, ciBusy: false, lastRechecked: 0, ciBatch: [],
    prListCache: { set() {}, delete() {} }, prListKey: () => 'k', prListUrl: () => '/list', mergeRefreshed: query.mergeRefreshed, ciRecheck: checks.ciRecheck,
    ciReads: { begin: () => ({ current: true, signal: undefined }) }, getCachedPrChecks: () => null,
    mapLimit: async (rows: unknown[], _n: number, fn: (r: unknown) => Promise<void>) => { for (const r of rows) await fn(r); },
    api: {
      get: async () => ({ items: [pr(1, null), pr(2, null)], has_more: false }),
      bg: { get: async (u: string) => { asked.push(u); if (!online) throw new Error('offline'); return { ci: { state: 'success' } }; } },
    },
  });
  online = false;
  await s.refresh(false);
  await new Promise((r) => setImmediate(r));
  assert.equal(s.prs[0].ci_status, 'pending');
  online = true;
  await s.refresh(false);
  await new Promise((r) => setImmediate(r));
  assert.deepEqual(asked, ['/repos/r1/prs/1/checks', '/repos/r1/prs/1/checks']);
  assert.equal(s.prs[0].ci_status, 'success');
});

const focus = (get: () => Promise<unknown>, over: Record<string, unknown> = {}) => {
  const repo = { id: 'r1', provider: 'github', git_account_id: 'a' };
  let renewing = 0;
  const s = componentFunctions(git('FocusView.svelte'), ['loadPrs', 'loadWork', 'refreshQuick'], {
    AbortController, prsRevision: 0, prsAbort: null, prsLoading: false, prErrors: 0, prRows: [{ pr: { number: 1 } }], myHandles: new Set(),
    git: { allReposLoaded: true, allRepos: [repo] }, prCandidateRepos: (r: unknown[]) => r, freshPrs: () => { throw new Error('the window cache is not a re-read'); }, savePrs() {},
    fetchFocusPrs: get, live: { renewing: () => { renewing++; } },
    api: { get: async () => [], bg: { get: async () => null } },
    workRevision: 0, issueAccountId: 'j1', work: ['old'], workLoading: false, workError: null, providerErrorText: String,
    quickKey: null, quickRevision: 0, quickLoading: false, quickIssue: null, quickError: null,
    ...over,
  });
  return { s, renewing: () => renewing };
};

test('Focus re-reads pull requests behind the rows, and an empty failed read keeps them', async () => {
  const d = deferred<unknown>();
  const a = focus(() => d.promise);
  const p = a.s.loadPrs(false, true);
  assert.equal(a.s.prsLoading, false);
  assert.equal(a.s.prRows.length, 1);
  d.resolve({ rows: [{ pr: { number: 1 } }, { pr: { number: 2 } }], errors: 0 });
  await p;
  assert.equal(a.s.prRows.length, 2);
  const b = focus(async () => ({ rows: [], errors: 4 }));
  await b.s.loadPrs(false, true);
  assert.equal(b.s.prRows.length, 1);
  assert.equal(b.s.prErrors, 0);
});

test('Focus asks once more when the daemon answered from its kept copy', async () => {
  const a = focus(async () => ({ rows: [], errors: 0, stale: true }), { freshPrs: () => null });
  await a.s.loadPrs();
  assert.equal(a.renewing(), 1);
});

test('Focus re-reads the issues and the open one; a failure keeps both', async () => {
  let online = true;
  const a = focus(async () => null, {
    quickKey: 'K-1', quickIssue: 'old',
    myWork: async () => { if (!online) throw new Error('offline'); return ['new']; },
    getIssue: async () => { if (!online) throw new Error('offline'); return 'new'; },
  });
  await Promise.all([a.s.loadWork('j1', true), a.s.refreshQuick()]);
  assert.deepEqual([...a.s.work], ['new']);
  assert.equal(a.s.quickIssue, 'new');
  online = false;
  await assert.rejects(a.s.loadWork('j1', true));
  await assert.rejects(a.s.refreshQuick());
  assert.deepEqual([...a.s.work], ['new']);
  assert.equal(a.s.quickIssue, 'new');
  assert.equal(a.s.workError, null);
});

test('Focus polls only through the page-aware poller, slowly', () => {
  const polls: { ms: number; immediate?: boolean }[] = [];
  const kinds: string[] = [];
  const { useFocusLive } = loadSource(git('focusLive.svelte.ts'), {
    svelte: { onDestroy() {} },
    '../../lib/pageActive.svelte': { usePageActive: () => () => true },
    '../../lib/pagePoll.svelte': { pagePollWhileVisible: (_r: unknown, o: never) => { polls.push(o); return { stop() {} }; } },
    '../../lib/resourceSync.svelte': { useResourceSync: (o: { kinds: string[] }) => { kinds.push(...o.kinds); } },
  });
  useFocusLive({ prs: async () => true, work: async () => true, accounts: async () => {} });
  assert.equal(polls.length, 2);
  for (const p of polls) { assert.ok(p.ms >= 120_000); assert.equal(p.immediate, false); }
  assert.deepEqual(kinds, ['issue_account']);
});
