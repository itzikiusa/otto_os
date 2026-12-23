import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';

// Checks, pull requests and issues live on forges and trackers that push
// nothing to Otto: open pages ask again, slowly and behind what is shown.
const git = (name: string) => new URL(`../src/modules/git/${name}`, import.meta.url);
const checks = loadSource(git('prChecksCache.ts'), {});
const query = loadSource(git('pr-query.ts'), { '../../lib/api/types': {} }, {}, { relative: true });
const focusHelpers = loadSource(git('focusPrHelpers.ts'), { '../../lib/plural.ts': {} });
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

test('Refresh on the detail page asks for the checks after the read that drops what the daemon kept', async () => {
  const asked: string[] = [];
  const detail = deferred<boolean>();
  const s = componentFunctions(git('PrDetail.svelte'), ['loadChecks', 'refreshAll'], {
    repoId: 'r1', number: 7, disposed: false, pr: { head_sha: 'h', ci_status: 'failure' }, checks: null, checksSeq: 0, checksAt: 0,
    checksLoading: false, checksError: null, onloaded: undefined, forRow: (p: unknown) => p, loadErrorText: String, toasts: { info() {} },
    getCachedPrChecks: () => assert.fail('a person asked'), setCachedPrChecks() {}, EMPTY_CHECKS: null,
    applyPending: () => { asked.push('detail'); return detail.promise; },
    api: { bg: { get: async (u: string) => { asked.push(u); return { ci: { state: 'success' }, checks: [] }; } } },
  });
  s.refreshAll();
  await new Promise((r) => setImmediate(r));
  assert.deepEqual(asked, ['detail']);
  assert.equal(s.checksLoading, true);
  detail.resolve(true);
  await new Promise((r) => setImmediate(r));
  assert.deepEqual(asked, ['detail', '/repos/r1/prs/7/checks']);
  assert.equal(s.checks.ci.state, 'success');
  assert.equal(s.checksLoading, false);
});

test('the list asks about running checks first, a few at a time, and every row gets its turn', () => {
  const now = 10_000_000;
  const at = new Map<number, number>();
  const next = (rows: ReturnType<typeof pr>[], t = now) => ids(checks.ciRecheck(rows, (r: { number: number }) => at.get(r.number) ?? 0, t));
  const rows = [pr(1, 'success'), pr(2, 'failure'), pr(3, 'pending'), pr(4, 'pending'), pr(5, null), pr(6, 'pending', { state: 'merged' }), pr(7, 'none')];
  at.set(1, now - 1000);
  assert.deepEqual(next(rows), [3, 4, 2, 7], 'a repository whose first check just appeared is noticed too');
  assert.deepEqual(next(rows, now + checks.CHECKS_SETTLED_MS), [3, 4, 2, 7, 1], 'a passed one can be re-run');
  const many = Array.from({ length: 10 }, (_, i) => pr(i + 1, 'pending'));
  at.clear();
  assert.deepEqual(next(many), [1, 2, 3, 4, 5, 6]);
  for (const n of [1, 2, 3, 4, 5, 6]) at.set(n, now);
  assert.deepEqual(next(many), [7, 8, 9, 10, 1, 2]);
  assert.ok(next([...many, pr(11, 'failure')]).includes(11), 'many running ones never starve the rest');
});

test('a list refresh keeps the known check result of the same commit only', () => {
  const merged = query.mergeRefreshed([pr(1, 'pending'), pr(2, 'success')], [pr(1, null), pr(2, null, { head_sha: 'new' })], 2);
  assert.deepEqual(Array.from(merged, (p: any) => p.ci_status), ['pending', null]);
});

/** A PR list on page 1 whose forge answers `answer()` for every check read. */
function prList(prs: ReturnType<typeof pr>[], answer: () => string) {
  const asked: string[] = [], lists: string[] = [];
  const mod = loadSource(git('prChecksCache.ts'), {}); // its own memory of what was asked
  const s = componentFunctions(git('PrList.svelte'), ['refresh', 'loadCi'], {
    repoId: 'r1', refreshing: false, loading: false, error: '', loadRevision: 1, listTok: 'open', PER_PAGE: 50, page: 1, page1Count: prs.length,
    prs, hasMore: false, lastUpdated: 0, ciBusy: false, ciBatch: [],
    prListCache: { set() {}, delete() {} }, prListKey: () => 'k', prListUrl: () => '/list', mergeRefreshed: query.mergeRefreshed, ...mod,
    askedAt: (p: { number: number; head_sha: string }) => mod.checksAskedAt(mod.prChecksKey('r1', p.number, p.head_sha)),
    ciReads: { begin: () => ({ current: true, signal: undefined }) },
    mapLimit: async (rows: unknown[], _n: number, fn: (r: unknown) => Promise<void>) => { for (const r of rows) await fn(r); },
    api: {
      get: async (u: string) => { lists.push(u); return { items: prs.map((p) => pr(p.number, null)), has_more: false }; },
      bg: { get: async (u: string) => { asked.push(u); return { ci: { state: answer() } }; } },
    },
  });
  return { s, asked, lists, noted: (n: number) => mod.noteChecksAsked(mod.prChecksKey('r1', n, 'h' + n)) };
}

test('Refresh asks about every known check result again, past the daemon’s kept answer', async () => {
  const l = prList([pr(1, 'success'), pr(2, 'none'), pr(3, null)], () => 'failure');
  l.noted(1);
  await l.s.refresh(true);
  await new Promise((r) => setImmediate(r));
  assert.deepEqual(l.lists, ['/list&fresh=true'], 'the list read drops what the daemon kept, the checks with it');
  assert.deepEqual(l.asked, ['/repos/r1/prs/1/checks', '/repos/r1/prs/2/checks']);
  assert.deepEqual(Array.from(l.s.prs, (p: any) => p.ci_status), ['failure', 'failure', null]);
});

test('a refresh of the list re-checks its running rows; a failed check keeps the row', async () => {
  let online = true;
  const { s, asked, noted } = prList([pr(1, 'pending'), pr(2, 'success')], () => { if (!online) throw new Error('offline'); return 'success'; });
  noted(2);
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
    fetchFocusPrs: get, keepUnread: focusHelpers.keepUnread, live: { renewing: () => { renewing++; } },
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

test('a partly failed read keeps the rows of the repositories it could not ask', async () => {
  const at = (id: string, number: number) => ({ repo: { id }, pr: { number, updated_at: '2026-01-0' + number } });
  const repos = ['r1', 'r2'].map((id) => ({ id, provider: 'github', git_account_id: 'a' }));
  let saved: unknown[] = [];
  const over = { git: { allReposLoaded: true, allRepos: repos }, prRows: [at('r1', 1), at('r2', 2), at('gone', 3)], savePrs: (_c: unknown, rows: unknown[]) => { saved = rows; } };
  const nums = (rows: Iterable<{ pr: { number: number } }>) => Array.from(rows, (r) => r.pr.number);
  const a = focus(async () => ({ rows: [at('r1', 4)], errors: 1 }), over);
  await a.s.loadPrs(false, true);
  assert.deepEqual(nums(a.s.prRows), [4, 2], 'r2 failed, so its row stays; a removed repository does not');
  assert.deepEqual(nums(saved as never), [4, 2]);
  const b = focus(async () => ({ rows: [at('r1', 4)], errors: 0 }), over);
  await b.s.loadPrs(false, true);
  assert.deepEqual(nums(b.s.prRows), [4], 'a full answer without r2 means it has none');
});

test('the detail’s poll asks for the checks again, but a push reloads the files instead', async () => {
  const calls: string[] = [];
  let next: Record<string, unknown> = { number: 7, head_sha: 'h', state: 'open', comments: [], updated_at: 'a' };
  const s = componentFunctions(git('PrDetail.svelte'), ['pollPr'], {
    repoId: 'r1', number: 7, disposed: false, pr: { ...next }, pending: null, checks: { ci: { state: 'success' } }, checksAt: 0, checksLoading: false,
    prDetailCache: { set() {}, delete() {} }, prKey: () => 'k', onloaded: undefined, forRow: (p: unknown) => p, isMe: () => false, myName: '',
    reviewReconciler: { reconcileWithMeta: () => ({ detail: next, ownReviewSettled: false }) }, checksDue: checks.checksDue,
    headMoved: (a: string, b: string) => a !== b, followHead: () => { calls.push('files'); }, loadChecks: (...a: unknown[]) => { calls.push('checks ' + a.slice(2).join()); },
    prMoved: () => false, isAbortError: () => false, isPrUnavailableError: () => false,
    api: { get: async () => next },
  });
  const signal = { aborted: false };
  await s.pollPr('r1', 7, signal);
  assert.deepEqual(calls, ['checks false,true']);
  s.checksAt = Date.now();
  await s.pollPr('r1', 7, signal);
  assert.equal(calls.length, 1, 'passed a moment ago');
  next = { ...next, head_sha: 'pushed' };
  s.checksAt = 0;
  await s.pollPr('r1', 7, signal);
  assert.deepEqual(calls.slice(1), ['files']);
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
