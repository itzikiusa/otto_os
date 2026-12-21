// OT-15.27: Keep finding actions bound to the reviewed repository as workspaces change.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';
import {
  dedupeComments,
  dedupeFindings,
  dedupeReviews,
  dedupeTriageLinks,
  findingMatchesOwner,
  resolveRepoOwnership,
  selectActiveLocalReview,
  selectActivePrReview,
  upsertReviewInHistory,
} from '../src/modules/git/reviewRepoBinding.ts';
import { triageIndex } from '../src/modules/git/reviewTriage.ts';
import type { Finding, Review, ReviewComment, ReviewTriage } from '../src/lib/api/types';

const gitFile = (name: string) => new URL(`../src/modules/git/${name}`, import.meta.url);

const mkReview = (id: string, repo_id: string, status: Review['status'], comments: ReviewComment[] = []): Review => ({
  id,
  repo_id,
  pr_number: 12,
  status,
  error: null,
  comments,
  agents: [],
  created_at: '2026-12-20T10:00:00Z',
});

const mkFinding = (overrides: Partial<Finding> = {}): Finding => ({
  id: 'f-1',
  review_id: 'rev-A',
  workspace_id: 'ws-A',
  repo_id: 'repo-A',
  pr_number: 12,
  fingerprint: 'fp-1',
  severity: 'high',
  category: 'correctness',
  path: 'src/app.ts',
  line: 10,
  line_end: 12,
  title: 'Check null',
  body: 'Guard null',
  evidence: '',
  agent_reasoning_summary: '',
  suggested_fix: null,
  status: 'open',
  linked_commit: null,
  linked_test: null,
  reviewer: 'correctness',
  state: 'open',
  regressed: false,
  requires_human_approval: false,
  approval_decision: null,
  approved_by: null,
  approved_at: null,
  jira_key: null,
  jira_url: null,
  produced_by_agent: null,
  repo_rule_id: null,
  fix_session_id: null,
  occurrence_count: 1,
  created_at: '2026-12-20T10:00:00Z',
  updated_at: '2026-12-20T10:00:00Z',
  ...overrides,
});

test('OT-15.27: resolveRepoOwnership binds strictly to the reviewed repo workspace, never ws.currentId', () => {
  const allRepos = [
    { id: 'repo-A', workspace_id: 'ws-A' },
    { id: 'repo-B', workspace_id: 'ws-B' },
  ];
  // Even when the user switched to workspace B, repo-A stays bound to ws-A.
  const ownedA = resolveRepoOwnership('repo-A', allRepos, [{ id: 'repo-B', workspace_id: 'ws-B' }], 'repo-A');
  assert.deepEqual(ownedA, { repoId: 'repo-A', workspaceId: 'ws-A', verified: true, reason: null });

  // Unknown repository -> unverified, actions disabled (never falls back to ws-B)
  const missing = resolveRepoOwnership('repo-unknown', allRepos, [{ id: 'repo-B', workspace_id: 'ws-B' }]);
  assert.equal(missing.verified, false);
  assert.equal(missing.workspaceId, null);
  assert.ok(missing.reason);

  // Loaded review belonging to another repo -> unverified, actions disabled
  const mismatched = resolveRepoOwnership('repo-A', allRepos, [], 'repo-B');
  assert.equal(mismatched.verified, false);
  assert.equal(mismatched.workspaceId, null);
  assert.match(mismatched.reason ?? '', /different repository/i);
});

test('OT-15.27: findingMatchesOwner blocks actions on findings from another repo, workspace, or review', () => {
  const fA = mkFinding({ repo_id: 'repo-A', workspace_id: 'ws-A', review_id: 'rev-A' });
  assert.equal(findingMatchesOwner(fA, { repoId: 'repo-A', workspaceId: 'ws-A', reviewId: 'rev-A' }), true);
  assert.equal(findingMatchesOwner(fA, { repoId: 'repo-A', workspaceId: 'ws-B', reviewId: 'rev-A' }), false);
  assert.equal(findingMatchesOwner(fA, { repoId: 'repo-B', workspaceId: 'ws-A', reviewId: 'rev-A' }), false);
  assert.equal(findingMatchesOwner(fA, { repoId: 'repo-A', workspaceId: 'ws-A', reviewId: 'rev-B' }), false);
  assert.equal(findingMatchesOwner(fA, { repoId: 'repo-A', workspaceId: '', reviewId: 'rev-A' }), false);
});

test('OT-15.27: returning to A restores the running review without duplicating it in history', () => {
  const doneOld = mkReview('rev-old', 'repo-A', 'done');
  const running = mkReview('rev-run', 'repo-A', 'running');
  const runs = [doneOld, running, running];

  const deduped = dedupeReviews(runs);
  assert.deepEqual(deduped.map((r) => r.id), ['rev-old', 'rev-run']);
  assert.equal(selectActiveLocalReview(deduped)?.id, 'rev-run');
  assert.equal(selectActivePrReview(deduped)?.id, 'rev-run');

  const updated = { ...running, status: 'done' as const };
  const nextHistory = upsertReviewInHistory(deduped, updated);
  assert.deepEqual(nextHistory.map((r) => r.id), ['rev-run', 'rev-old']);
  assert.equal(nextHistory.filter((r) => r.id === 'rev-run').length, 1);
});

test('OT-15.27: related drafts and findings link strictly once (1:1 deduplication)', () => {
  const c1: ReviewComment = { id: 'c1', review_id: 'rev-A', path: 'a.ts', line: 5, severity: 'bug', body: 'bug 1', state: 'draft', posted: false, created_at: '' };
  const c2: ReviewComment = { id: 'c2', review_id: 'rev-A', path: 'a.ts', line: 5, severity: 'bug', body: 'bug 2', state: 'draft', posted: false, created_at: '' };

  assert.deepEqual(dedupeComments([c1, c1, c2]).map((c) => c.id), ['c1', 'c2']);
  assert.deepEqual(dedupeFindings([mkFinding({ id: 'f1' }), mkFinding({ id: 'f1' }), mkFinding({ id: 'f2' })]).map((f) => f.id), ['f1', 'f2']);

  const triage: ReviewTriage = {
    review_id: 'rev-A',
    prior: [],
    comments: [
      { comment_id: 'c1', finding_id: 'f1', finding_status: 'open', unverified: false, on_pr: null },
      // Duplicate row for c1 must be ignored
      { comment_id: 'c1', finding_id: 'f1', finding_status: 'waived', unverified: false, on_pr: null },
      // Second draft trying to claim the same finding f1 must not double-link f1
      { comment_id: 'c2', finding_id: 'f1', finding_status: 'open', unverified: false, on_pr: null },
    ],
  };

  const ix = triageIndex(triage, 'rev-A');
  assert.equal(ix.size, 2);
  assert.equal(ix.get('c1')?.finding_id, 'f1');
  assert.equal(ix.get('c1')?.finding_status, 'open');
  assert.equal(ix.get('c2')?.finding_id, null, 'a finding links to at most one draft');

  // Triage for another review is rejected completely
  assert.equal(dedupeTriageLinks(triage, 'rev-B').size, 0);
});

test('OT-15.27: switching from A to B while FindingActions.run is in flight keeps B untouched', async () => {
  const req = deferred<Finding>();
  const patched: Finding[] = [];
  const fA = mkFinding({ id: 'f-A', repo_id: 'repo-A', review_id: 'rev-A', workspace_id: 'ws-A' });
  const fB = mkFinding({ id: 'f-B', repo_id: 'repo-B', review_id: 'rev-B', workspace_id: 'ws-B' });

  const c = componentFunctions(gitFile('FindingActions.svelte'), ['run'], {
    busy: '',
    disabled: false,
    destroyed: false,
    actionSeq: 0,
    finding: fA,
    onupdated: (f: Finding) => patched.push(f),
    toasts: { success() {} },
    toastError() {},
  });

  const pending = c.run('accept', () => req.promise, 'Accepted');
  // Switch to repo B before repo A's accept settles
  c.finding = fB;
  c.actionSeq++;
  req.resolve({ ...fA, status: 'accepted' });
  await pending;

  assert.deepEqual(patched, [], 'late settlement from repo A must not patch repo B');

  // When disabled (ownership unverified), action does not even start
  let started = 0;
  c.disabled = true;
  await c.run('accept', async () => { started++; return fB; }, 'Accepted');
  assert.equal(started, 0);
});

test('OT-15.27: switching from A to B while ReviewPanel.postComment confirm is open cancels mutation', async () => {
  const confirm = deferred<boolean>();
  let postedCalls = 0;
  const c1: ReviewComment = { id: 'c1', review_id: 'rev-A', path: 'a.ts', line: 1, severity: 'bug', body: 'fix', state: 'draft', posted: false, created_at: '' };
  const s = componentFunctions(gitFile('ReviewPanel.svelte'), ['postComment'], {
    repoId: 'repo-A',
    prNumber: 10,
    prWhere: 'repo-A · PR #10',
    PR_WHO: 'reviewers',
    disposed: false,
    reviewGeneration: 1,
    editingBody: {},
    actionBusy: {},
    review: mkReview('rev-A', 'repo-A', 'done', [c1]),
    history: [],
    commentPreview: (c: ReviewComment) => c.body,
    confirmOutward: () => confirm.promise,
    patchCommentInReview: (r: Review, u: ReviewComment) => ({ ...r, comments: [u] }),
    toasts: { warn() {}, error() {}, success() {} },
    toastError() {},
    api: { post: async () => { postedCalls++; return { ...c1, state: 'approved', posted: true }; } },
  });

  const pending = s.postComment(c1);
  // Switch to repo B before user confirms
  s.repoId = 'repo-B';
  s.reviewGeneration = 2;
  confirm.resolve(true);
  const ok = await pending;

  assert.equal(ok, false);
  assert.equal(postedCalls, 0, 'switching repos before confirmation settles must not post to A');
});

test('OT-15.27: switching from A to B and returning restores LocalReviewPanel running review and keeps handoff bound to A', async () => {
  const runningA = mkReview('rev-A-run', 'repo-A', 'running');
  let pollScheduled = 0;
  const navigated: unknown[] = [];
  const infos: string[] = [];
  const handoffReq = deferred<{ id: string }>();
  const s = componentFunctions(gitFile('LocalReviewPanel.svelte'), ['loadExisting', 'handoff'], {
    repoId: 'repo-A',
    alive: true,
    disposed: false,
    reviewGen: 0,
    reviewLoading: false,
    historyError: null,
    history: [],
    review: null,
    checkedIds: ['c-1'],
    dedupeReviews,
    selectActiveLocalReview,
    schedulePoll: () => { pollScheduled++; },
    plural: (n: number, w: string) => `${n} ${n === 1 ? w : w + 's'}`,
    ws: { addSession: (sess: unknown) => navigated.push(sess) },
    toasts: { warn() {}, success() {}, info: (t: string) => infos.push(t) },
    toastError() {},
    api: {
      get: async (url: string) => {
        if (url.includes('repo-A')) return [mkReview('rev-A-old', 'repo-A', 'done'), runningA, runningA];
        return [];
      },
      post: () => handoffReq.promise,
    },
    ApiError: class extends Error {},
    loadErrorText: (e: Error) => e.message,
  });

  // Start handoff on A, then switch to B before it settles
  s.review = mkReview('rev-A-done', 'repo-A', 'done');
  const pendingHandoff = s.handoff('claude');
  s.repoId = 'repo-B';
  await s.loadExisting('repo-B');
  assert.equal(s.review, null);
  assert.equal(pollScheduled, 0);
  handoffReq.resolve({ id: 'sess-A' });
  await pendingHandoff;
  assert.deepEqual(navigated, [], 'late handoff from repo A must not hijack repo B');
  assert.equal(infos.length, 1);

  // Return to A -> restores the still-running review exactly once and resumes polling
  s.repoId = 'repo-A';
  await s.loadExisting('repo-A');
  assert.equal((s.review as Review | null)?.id, 'rev-A-run');
  assert.deepEqual(s.history.map((r: Review) => r.id), ['rev-A-old', 'rev-A-run']);
  assert.equal(pollScheduled, 1);
});

test('OT-15.27: FindingsBoard.quick aborts if repo/workspace changes while confirm is open and patchFinding ignores cross-repo updates', async () => {
  const ask = deferred<boolean>();
  let mutated = 0;
  const fA = mkFinding({ id: 'f-A', repo_id: 'repo-A', workspace_id: 'ws-A', review_id: 'rev-A' });
  const fB = mkFinding({ id: 'f-B', repo_id: 'repo-B', workspace_id: 'ws-B', review_id: 'rev-B' });
  const board = componentFunctions(gitFile('FindingsBoard.svelte'), ['quick', 'patchFinding'], {
    readOnly: false,
    gen: 1,
    reviewId: 'rev-A',
    repoId: 'repo-A',
    workspaceId: 'ws-A',
    findings: [fA],
    canActOnFinding: (f: Finding) => findingMatchesOwner(f, { repoId: board.repoId, workspaceId: board.workspaceId, reviewId: board.reviewId }),
    triagingIds: new Set<string>(),
    boardDestroyed: false,
    canBulk: () => true,
    confirmer: { ask: () => ask.promise },
    falsePositiveFinding: async (id: string) => { mutated++; return { ...fA, id, status: 'false_positive' }; },
    acceptFinding: async (id: string) => { mutated++; return { ...fA, id, status: 'accepted' }; },
    toastError: () => {},
  });

  const pending = board.quick(fA, 'false_positive');
  board.repoId = 'repo-B';
  board.workspaceId = 'ws-B';
  board.reviewId = 'rev-B';
  board.findings = [fB];
  ask.resolve(true);
  await pending;
  assert.equal(mutated, 0, 'switching repo/workspace while confirm is open must abort triage');

  // Late patch from repo A must not touch repo B's findings
  board.patchFinding({ ...fA, status: 'accepted' });
  assert.deepEqual(board.findings, [fB]);
});

test('OT-15.27: FindingsBulkBar aborts pending bulk mutation when repo switches across confirm', async () => {
  const ask = deferred<boolean>();
  let calls = 0;
  const fA = mkFinding({ id: 'f-A', repo_id: 'repo-A', review_id: 'rev-A' });
  const bar = componentFunctions(gitFile('FindingsBulkBar.svelte'), ['run'], {
    busy: false,
    disabled: false,
    destroyed: false,
    repoId: 'repo-A',
    reviewId: 'rev-A',
    selected: [fA],
    canBulk: () => true,
    LABEL: { accept: 'Accept' },
    CALL: { accept: async (id: string) => { calls++; return { ...fA, id, status: 'accepted' }; } },
    plural: (n: number, s: string) => `${n} ${s}`,
    confirmer: { ask: () => ask.promise },
    announce: () => {},
    onupdated: () => {},
    onclear: () => {},
    toasts: { warn() {}, error() {}, success() {} },
    lastFailedAction: null,
    lastFailedCount: 0,
  });

  const pending = bar.run('accept');
  bar.repoId = 'repo-B';
  bar.reviewId = 'rev-B';
  ask.resolve(true);
  await pending;
  assert.equal(calls, 0);
});
