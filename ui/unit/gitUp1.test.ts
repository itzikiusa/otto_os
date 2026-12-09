// Batch UP1 — PR UI fixes (Create PR, merge dialog, Focus, accounts).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';

const createPr = new URL('../src/modules/git/CreatePr.svelte', import.meta.url);

function createState(preflightOk: boolean) {
  const calls: string[] = [];
  const state = componentFunctions(createPr, ['create'], {
    repoId: 'r1', prRepo: {}, revQuery: '', source: 'feat', target: 'main', title: 'T', description: '',
    openAsDraft: false, reviewers: [], busy: false, phase: '',
    canOpenPrs: () => true,
    addReviewer: () => {},
    runPushPreflight: async (_id: string, req: { branch: string }) => { calls.push(`preflight ${req.branch}`); return { ok: preflightOk }; },
    git: { push: async (_id: string, body: object) => { calls.push(`push ${JSON.stringify(body)}`); } },
    api: { post: async () => { calls.push('open pr'); return { number: 1, title: 'T' }; } },
    invalidateFocusPrs: () => {},
    toasts: { push: () => {}, warn: () => {} },
    toastError: (t: string) => calls.push(`error ${t}`),
    router: { go: () => {} },
    oncreated: () => {},
  });
  return { state, calls };
}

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
    probeTick: 0, headMoves: 0, liveHead: null, liveState: null, checks: null, readiness: null,
    headLoading: true, checksLoading: true, readinessLoading: true, checksError: false, readinessError: false,
    api: { get: async (p: string) => {
      reads.push(p.replace('/repos/r/prs/7', '') || 'pr');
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
  const text = (await import('node:fs')).readFileSync(mergeModal, 'utf8');
  assert.match(text, /\{#if gone\}\s*<button class="btn primary" onclick=\{\(\) => \{ onstale\?\.\(\); onclose\(\); \}\}>Close<\/button>/);
});

test('G-354 / G-356: running checks and unpushed local commits are reasons that need "Merge anyway"', () => {
  const st = componentFunctions(mergeModal, ['mergeReasons'], {
    checks: { ci: { state: 'pending' }, checks: [{ state: 'pending' }, { state: 'success' }, { state: 'pending' }] },
    readiness: { unpushed: 2 }, mergeable: true, blockers: 0, checksError: false, readinessError: false, pr: {},
    plural: (n: number, w: string) => `${n} ${n === 1 ? w : w + 's'}`, mergeCheckReasons: () => [],
  });
  assert.deepEqual([...st.mergeReasons()], ['2 checks still running', '2 unpushed local commits']);
  st.checks = { ci: { state: 'success' }, checks: [{ state: 'success' }] };
  st.readiness = { unpushed: 0 };
  assert.deepEqual([...st.mergeReasons()], []);
});

test('G-353 / G-351: the account form asks for what the forges issue today', async () => {
  const text = (await import('node:fs')).readFileSync(new URL('../src/modules/git/GitAccounts.svelte', import.meta.url), 'utf8');
  assert.match(text, /bitbucket: 'API token with pull request read\/write scopes .*username = your Atlassian e-mail/);
  assert.doesNotMatch(text, /App password/);
  assert.match(text, /placeholder="https:\/\/gitlab\.example\.com"/);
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
    pr: { state: 'open', number: 7, url: 'u', source_branch: 'feat' }, status: null, previewUrls: [], providerName: 'GitHub', repoId: 'r', number: 7, repoSlug: 's',
    refreshAll: () => {}, prAgentBridge: { hint: () => '' }, closeCopy: { menu: 'Close pull request' }, checkoutCmd: 'git checkout feat',
    ctxMenu: { show: (_e: unknown, items: typeof shown) => { shown = items; } },
  });
  st.moreMenu({});
  const rows = shown.filter((i) => !i.separator);
  assert.ok(rows.length <= 9, `${rows.length}: ${rows.map((r) => r.label).join(', ')}`);
  assert.equal(rows.filter((r) => /merge/i.test(r.label ?? '')).length, 1);
  assert.equal(rows.find((r) => r.label === 'Copy')?.children?.length, 4);
});

test('G-268: a dirty tree with predicted conflicts says the changes are stashed and when they come back', async () => {
  const modal = new URL('../src/modules/git/MergeApprovalModal.svelte', import.meta.url);
  const st = componentFunctions(modal, ['stashNote'], { plural: (n: number, w: string) => `${n} ${n === 1 ? w : w + 's'}` });
  assert.match(st.stashNote(2, true), /2 uncommitted changes\. They’ll be stashed first, and come back when you resolve and commit the merge, or abort it/);
  assert.match(st.stashNote(1, false), /stashed, the merge applied, then restored/);
  // Shown beside the conflict block, not instead of it.
  const text = (await import('node:fs')).readFileSync(modal, 'utf8');
  assert.match(text, /\{\/if\}\s*\{#if !previewLoading && dirty\}/);
});
