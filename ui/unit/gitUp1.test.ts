// Batch UP1 — PR UI fixes (Create PR, merge dialog, Focus, accounts).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { loadSource } from './sourceHarness.ts';

const createPr = new URL('../src/modules/git/CreatePr.svelte', import.meta.url);

function createState(preflightOk: boolean) {
  const calls: string[] = [];
  const state = componentFunctions(createPr, ['create'], {
    repoId: 'r1', prRepo: {}, revQuery: '', source: 'feat', target: 'main', title: 'T', description: '',
    openAsDraft: false, reviewers: [], busy: false, phase: '',
    initialSource: undefined, initialTarget: undefined, pinnedHead: undefined, localRefs: [],
    peekPendingPrScopeSelection: () => null,
    validatePrScopeTransition: () => ({ valid: true, requiresRecomparison: false, reason: null, baseChanged: false, headChanged: false, sourceChanged: false }),
    canOpenPrs: () => true,
    forgeCaps: { reviewRequestsAvailable: true },
    addReviewer: () => {},
    runPushPreflight: async (_id: string, req: { branch: string }) => { calls.push(`preflight ${req.branch}`); return { ok: preflightOk }; },
    git: { push: async (_id: string, body: object) => { calls.push(`push ${JSON.stringify(body)}`); } },
    api: { post: async () => { calls.push('open pr'); return { number: 1, title: 'T' }; } },
    invalidateFocusPrs: () => {},
    createErrorScope: 'first-sheet',
    toasts: { push: () => {}, warn: () => {}, resolveErrors: () => {} },
    toastError: (t: string) => calls.push(`error ${t}`),
    router: { go: () => {} },
    oncreated: () => {},
  });
  return { state, calls };
}

test('Create PR retry keeps other sheets, unrelated notices and the new Open PR action', async () => {
  const { state } = createState(true);
  const { toasts } = loadSource(new URL('../src/lib/toast.svelte.ts', import.meta.url), {});
  state.toasts = toasts;
  state.toastError = (title: string, e: Error, scope: string) => toasts.error(title, e.message, scope);
  const other = toasts.error('Couldn’t open the pull request', 'Already open', 'second-sheet');
  const unrelated = toasts.info('Saved draft');
  const success = state.api.post;
  try {
    for (const reason of ['Already open', 'Permission denied']) {
      state.api.post = async () => { throw new Error(reason); };
      await state.create();
      assert.equal(toasts.toasts.length, 3);
      assert.equal(toasts.toasts[2].body, reason);
    }
    state.api.post = success;
    await state.create();
    assert.equal(toasts.toasts.length, 3);
    assert.equal(toasts.toasts[0].id, other);
    assert.equal(toasts.toasts[1].id, unrelated);
    assert.equal(toasts.toasts[2].action.label, 'Open PR');
    const destinations: string[] = [];
    state.router.go = (route: string) => destinations.push(route);
    await toasts.runAction(toasts.toasts[2].id);
    assert.deepEqual(destinations, ['git/r1/pr/1']);
  } finally {
    toasts.dismissAll();
  }
});

test('G-008: Create PR runs the push safety check and stops when it is declined', async () => {
  const { state, calls } = createState(false);
  await state.create();
  assert.deepEqual(calls, ['preflight feat']);
});

test('G-008: a passed safety check acks the push, then opens the PR', async () => {
  const { state, calls } = createState(true);
  await state.create();
  assert.deepEqual(calls, ['preflight feat', 'push {"branch":"feat","preflight_ack":true}', 'open pr']);
});

const mergeModal = new URL('../src/modules/git/PrMergeModal.svelte', import.meta.url);

function probeState(heads: string[], state = 'open') {
  const reads: string[] = [];
  const st = componentFunctions(mergeModal, ['probe'], {
    mergeAnyway: false, ackUnseen: false, unseenCommits: null, liveDetail: null, probeTick: 0, headMoves: 0, liveHead: null, liveState: null, checks: null, readiness: null,
    headLoading: true, checksLoading: true, readinessLoading: true, checksError: false, readinessError: false,
    api: { get: async (p: string) => {
      reads.push(p.split('?')[0].replace('/repos/r/prs/7', '') || 'pr');
      if (p.endsWith('/checks')) return { ci: { state: 'success' }, checks: [] };
      if (p.endsWith('/readiness')) return { unpushed: 0 };
      return { head_sha: heads.shift(), state };
    } },
  });
  return { st, reads };
}

test('G-342: the head is read before and after the probes; a move re-runs them instead of pinning', async () => {
  const { st, reads } = probeState(['aaa', 'bbb']);
  await st.probe('r', 7, () => true);
  assert.deepEqual(reads, ['pr', '/checks', '/readiness', 'pr']);
  assert.equal(st.probeTick, 1);
  assert.equal(st.liveHead, null);
  assert.equal(st.headLoading, true);
});

test('G-342: a head that stayed put is the pin; one that keeps moving leaves CI unverified', async () => {
  const still = probeState(['aaa', 'aaa']);
  await still.st.probe('r', 7, () => true);
  assert.equal(still.st.liveHead, 'aaa');
  assert.equal(still.st.headLoading, false);
  assert.equal(still.st.checksError, false);
  const moving = probeState(['aaa', 'bbb']);
  moving.st.headMoves = 2;
  await moving.st.probe('r', 7, () => true);
  assert.equal(moving.st.probeTick, 0);
  assert.equal(moving.st.checks, null);
  assert.equal(moving.st.checksError, true);
});

test('G-357: the fresh read keeps the state, so a PR merged meanwhile is not offered', async () => {
  const { st } = probeState(['aaa', 'aaa'], 'merged');
  await st.probe('r', 7, () => true);
  assert.equal(st.liveState, 'merged');
});

test('G-354 / G-356: running checks and unpushed local commits are reasons that need "Merge anyway"', () => {
  const st = componentFunctions(mergeModal, ['mergeReasons'], {
    checks: { ci: { state: 'pending' }, checks: [{ state: 'pending' }, { state: 'success' }, { state: 'pending' }] },
    readiness: { unpushed: 2 }, mergeable: true, blockers: 0, checksError: false, readinessError: false, detail: {},
    plural: (n: number, w: string) => `${n} ${n === 1 ? w : w + 's'}`, mergeCheckReasons: () => [],
  });
  assert.deepEqual([...st.mergeReasons()], ['2 checks still running', '2 unpushed local commits']);
  st.checks = { ci: { state: 'success' }, checks: [{ state: 'success' }] };
  st.readiness = { unpushed: 0 };
  assert.deepEqual([...st.mergeReasons()], []);
});

import { markSeen, reduceSeen } from '../src/modules/git/worktreeSeen.ts';
import type { WorktreeInfo } from '../src/lib/api/types';

const wt = (path: string, head: string, changes = 0, dirty_known = true) => ({ path, head, changes, untracked: 0, dirty_known, prunable: false }) as WorktreeInfo;

test('G-291: first sight marks nothing; a later move marks the row until it is opened', () => {
  const first = reduceSeen({}, [wt('/a', 'h1'), wt('/b', 'h1')], '/a');
  assert.equal(first.unseen.size, 0);
  const moved = reduceSeen(first.seen, [wt('/a', 'h1'), wt('/b', 'h2')], '/a');
  assert.deepEqual([...moved.unseen], ['/b']);
  // Still marked on the next load (the remembered state is what you saw).
  assert.deepEqual([...reduceSeen(moved.seen, [wt('/b', 'h2')], '/a').unseen], ['/b']);
  const opened = markSeen(moved.seen, wt('/b', 'h2'));
  assert.equal(reduceSeen(opened, [wt('/b', 'h2')], '/a').unseen.size, 0);
});

test('G-291: the current checkout is never marked; uncommitted edits count', () => {
  const seen = reduceSeen({}, [wt('/a', 'h1'), wt('/b', 'h1')], '/a').seen;
  const r = reduceSeen(seen, [wt('/a', 'h9'), wt('/b', 'h1', 3)], '/a');
  assert.deepEqual([...r.unseen], ['/b']);
  assert.equal(r.seen['/a'], 'h9|0|0');
});

test('G-291: a list without status changes nothing', () => {
  const seen = reduceSeen({}, [wt('/b', 'h1')], '').seen;
  const r = reduceSeen(seen, [wt('/b', 'h2', 0, false)], '');
  assert.equal(r.unseen.size, 0);
  assert.deepEqual(r.seen, seen);
});

import { minePrRows, type FocusPrRow } from '../src/modules/git/focusPrHelpers.ts';

test('G-363: "Opened by me" follows the stable-id match, not the author text (Bitbucket display names)', () => {
  const row = (author: string, is_mine: boolean) => ({ repo: { forge: 'bitbucket' }, pr: { author, is_mine } }) as unknown as FocusPrRow;
  const rows = [row('Itzik Lavon', true), row('itzik', false), row('Maya Cohen', false)];
  assert.deepEqual(minePrRows(rows).map((r) => r.pr.author), ['Itzik Lavon']);
});

test('G-375: the PR ⋯ menu stays at nine entries or fewer', () => {
  let shown: { label?: string; separator?: boolean; children?: unknown[] }[] = [];
  const st = componentFunctions(new URL('../src/modules/git/PrDetail.svelte', import.meta.url), ['moreMenu'], {
    pr: { state: 'open', number: 7, url: 'u', source_branch: 'feat' }, status: null, previewUrls: [], providerName: 'GitHub', repoId: 'r',
    phoneFiles: false, busy: '', NEXT_LABEL: { 'fix-checks': 'Open failed check' }, runNext: () => {}, number: 7, repoSlug: 's',
    refreshAll: () => {}, prAgentBridge: { hint: () => '' }, closeCopy: { menu: 'Close pull request' }, checkoutCmd: 'git checkout feat',
    ctxMenu: { show: (_e: unknown, items: typeof shown) => { shown = items; } },
  });
  st.moreMenu({});
  const rows = shown.filter((i) => !i.separator);
  assert.ok(rows.length <= 9, `${rows.length}: ${rows.map((r) => r.label).join(', ')}`);
  assert.equal(rows.filter((r) => /merge/i.test(r.label ?? '')).length, 1);
  assert.equal(rows.find((r) => r.label === 'Copy')?.children?.length, 4);
  assert.ok(rows.some((r) => r.label === 'Open on GitHub'));
  st.phoneFiles = true;
  st.status = { next: 'fix-checks' };
  st.previewUrls = [{ url: 'https://example.com' }];
  st.moreMenu({});
  assert.ok(shown.filter((r) => !r.separator).length <= 9);
  const links = shown.find((r) => r.label === 'Open')?.children as { label: string }[];
  assert.deepEqual(Array.from(links, (r) => r.label), ['Open failed check', 'Open on GitHub', 'Preview in Browser']);
});

test('G-268: a dirty tree with predicted conflicts says the changes are stashed and when they come back', () => {
  const modal = new URL('../src/modules/git/MergeApprovalModal.svelte', import.meta.url);
  const st = componentFunctions(modal, ['stashNote'], { plural: (n: number, w: string) => `${n} ${n === 1 ? w : w + 's'}` });
  assert.match(st.stashNote(2, true), /2 uncommitted changes\. They’ll be stashed first, and come back when you resolve and commit the merge, or abort it/);
  assert.match(st.stashNote(1, false), /stashed, the merge applied, then restored/);
});

test('Retry of the merge checks renews acknowledgement and unseen commits for the new head', async () => {
  const { st } = probeState(['bbb', 'bbb']);
  Object.assign(st, { liveHead: 'aaa', mergeAnyway: true, ackUnseen: true, unseenCommits: [{ sha: 'aaa' }] });
  await st.probe('r', 7, () => true);
  assert.equal(st.liveHead, 'bbb');
  assert.equal(st.mergeAnyway, false);
  assert.equal(st.ackUnseen, false);
  assert.equal(st.unseenCommits, null);
});

test('closing the merge dialog during a head read does not dispatch further probes', async () => {
  const { st, reads } = probeState(['aaa', 'aaa']);
  let live = true;
  const pending = st.probe('r', 7, () => live);
  live = false;
  await pending;
  assert.deepEqual(reads, ['pr']);
});

test('a retarget during the PR checks invalidates the probe even with a stable source SHA', async () => {
  const { st } = probeState([]);
  const targets = ['dev', 'main'];
  st.api.get = async (p: string) => p.split('?')[0].endsWith('/7') ? { head_sha: 'aaa', target_branch: targets.shift(), state: 'open' } : {};
  await st.probe('r', 7, () => true);
  assert.equal(st.probeTick, 1);
  assert.equal(st.headLoading, true);
});

test('the fresh PR read supplies merge destination and newly opened tasks', async () => {
  const { st } = probeState([]);
  const detail = { head_sha: 'aaa', target_branch: 'main', state: 'open', task_count: { open: 1 } };
  st.api.get = async (p: string) => p.split('?')[0].endsWith('/7') ? detail : {};
  await st.probe('r', 7, () => true);
  assert.equal(st.liveDetail, detail);
});

test('both PR merge head reads bypass the provider TTL and requests in flight', async () => {
  const { st } = probeState([]);
  const heads: string[] = [];
  st.api.get = async (p: string, _: unknown, opts: { noDedupe: boolean }) => {
    if (!p.endsWith('/checks') && !p.endsWith('/readiness')) heads.push(opts?.noDedupe ? p : 'shared');
    return { head_sha: 'aaa', state: 'open' };
  };
  await st.probe('r', 7, () => true);
  assert.deepEqual(heads, ['/repos/r/prs/7?fresh=true', '/repos/r/prs/7?fresh=true']);
});
