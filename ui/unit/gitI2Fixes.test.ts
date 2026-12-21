import { peekPendingPrScopeSelection, validatePrScopeTransition } from '../src/lib/prScopeSelection.ts';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';

const git = (name: string) => new URL(`../src/modules/git/${name}`, import.meta.url);

// ── #38 · CreatePr pushes & creates with the snapshotted source/target ───────

test('#38 CreatePr.create uses the pushed source branch even if Source changes during push', async () => {
  const pushed: unknown[] = [];
  const created: Record<string, unknown>[] = [];
  const resolved: string[] = [];
  let releasePush!: () => void;
  const pushWait = new Promise<void>((r) => (releasePush = r));
  const s = componentFunctions(git('CreatePr.svelte'), ['create'], {
    peekPendingPrScopeSelection,
    validatePrScopeTransition,
    localRefs: [],
    pinnedHead: null,
    repoId: 'r1',
    prRepo: { provider: 'github' },
    canOpenPrs: () => true,
    forgeCaps: { reviewRequestsAvailable: true },
    revQuery: '',
    addReviewer() {},
    source: 'feat-a',
    target: 'main',
    title: 'Add feature A',
    description: 'Details',
    openAsDraft: false,
    reviewers: ['alice'],
    busy: false,
    phase: '',
    runPushPreflight: async () => ({ ok: true }),
    git: {
      push: async (_id: string, body: unknown) => {
        pushed.push(body);
        await pushWait;
      },
    },
    api: {
      post: async (_url: string, body: Record<string, unknown>) => {
        created.push({ ...body });
        return { number: 42, title: body.title };
      },
    },
    invalidateFocusPrs() {},
    createErrorScope: 'this-composer',
    toasts: { warn() {}, push() {}, resolveErrors(scope: string) { resolved.push(scope); } },
    toastError() {},
    router: { go() {} },
    oncreated() {},
  });
  const run = s.create();
  await Promise.resolve();
  // User changes Source and Target while the slow push is still in flight.
  s.source = 'feat-b';
  s.target = 'develop';
  releasePush();
  await run;
  assert.deepEqual(JSON.parse(JSON.stringify(pushed)), [{ branch: 'feat-a', preflight_ack: true }]);
  assert.equal(created.length, 1);
  assert.equal(created[0].source_branch, 'feat-a');
  assert.equal(created[0].target_branch, 'main');
  assert.deepEqual(Array.from(created[0].reviewers as string[]), ['alice']);
  assert.deepEqual(resolved, ['this-composer']);
});

// ── #39 · CreatePr.draftWithAgent rejects stale text if Target changes ───────

test('#39 CreatePr.draftWithAgent discards draft when Target changes mid-draft', async () => {
  const warns: string[] = [];
  let resolveDraft!: (v: unknown) => void;
  const draftWait = new Promise((r) => (resolveDraft = r));
  const s = componentFunctions(git('CreatePr.svelte'), ['draftWithAgent'], {
    repoId: 'r1',
    source: 'feat-a',
    target: 'main',
    title: '',
    description: '',
    drafting: false,
    draftElapsed: 0,
    draftCtl: null,
    draftTick: null,
    draftedAt: null,
    alive: true,
    AbortController,
    setInterval,
    clearInterval,
    draftingProvider: 'claude',
    localRefs: [],
    api: {
      bg: { get: async () => ({ local: [{ name: 'feat-a', sha: 'abc1234' }] }) },
      post: async () => draftWait,
    },
    toasts: { warn: (t: string) => warns.push(t), info() {} },
    toastError() {},
    confirmer: { ask: async () => true },
  });
  const run = s.draftWithAgent();
  await Promise.resolve();
  s.target = 'release/2.0';
  resolveDraft({ title: 'Against main', description: 'Old diff', source_branch: 'feat-a' });
  await run;
  assert.equal(s.title, '', 'stale draft for old target must not overwrite title');
  assert.equal(s.description, '', 'stale draft for old target must not overwrite description');
  assert.equal(warns.length, 1);
});

// ── #40 · PrReviewersEdit sequence-guards obsolete lookup errors ─────────────

test('#40 PrReviewersEdit ignores an obsolete failed collaborator lookup', async () => {
  let rejectFirst!: (e: Error) => void;
  let resolveSecond!: (v: unknown[]) => void;
  let calls = 0;
  const s = componentFunctions(git('PrReviewersEdit.svelte'), ['lookup'], {
    repoId: 'r1',
    timer: undefined,
    seq: 0,
    lookupFailed: false,
    suggestions: [],
    setTimeout: (fn: () => void) => {
      fn();
      return 1;
    },
    clearTimeout() {},
    api: {
      get: () => {
        calls++;
        if (calls === 1) return new Promise((_, rej) => (rejectFirst = rej));
        return new Promise((res) => (resolveSecond = res));
      },
    },
  });
  s.lookup('al');
  s.lookup('alice');
  resolveSecond([{ name: 'alice', display_name: 'Alice' }]);
  await Promise.resolve();
  await Promise.resolve();
  assert.equal(s.suggestions.length, 1);
  // Now the older request fails: it must not clear newer results or disable lookup.
  rejectFirst(new Error('network blip'));
  await Promise.resolve();
  await Promise.resolve();
  assert.equal(s.lookupFailed, false);
  assert.equal(s.suggestions.length, 1);
  assert.equal(s.suggestions[0].name, 'alice');
});

// ── #41 · ReviewPanel bulk-post counts reconciled existing comments as posted ─

test('#41 ReviewPanel.postComment returns true when retry reconciles an already-posted comment', async () => {
  const c = { id: 'c1', state: 'approved', posted: false, body: 'Add null guard', path: 'a.ts', line: 10 };
  const s = componentFunctions(git('ReviewPanel.svelte'), ['postComment', 'lookupOnPr'], {
    repoId: 'r1',
    prNumber: 9,
    prWhere: 'repo · PR #9',
    PR_WHO: 'reviewers',
    editingBody: {},
    actionBusy: {},
    review: { comments: [c] },
    history: [],
    toasts: { warn() {}, info() {}, error() {}, success() {} },
    toastError() {},
    alreadyOnPr: () => true,
    patchCommentInReview: (r: { comments: (typeof c)[] }, u: typeof c) => ({
      comments: r.comments.map((x) => (x.id === u.id ? u : x)),
    }),
    confirmOutward: async () => true,
    commentPreview: () => c.body,
    api: {
      get: async () => ({ comments: [{ body: c.body, path: c.path, line: c.line }] }),
      patch: async () => ({ ...c, posted: true }),
      post: async () => {
        throw new Error('must not duplicate post');
      },
    },
  });
  const ok = await s.postComment(c, true, true);
  assert.equal(ok, true, 'reconciled comment must count as succeeded, not failed');
  assert.equal(s.review.comments[0].posted, true);
});

// ── #42 · PrWorkspace preserves PR drafts across tab switches and guards close

test('#42 PrWorkspace stores/restores drafts per PR and guards closing dirty tabs', async () => {
  const closed: number[] = [];
  let askCount = 0;
  let allowClose = false;
  const s = componentFunctions(
    git('PrWorkspace.svelte'),
    ['draftOf', 'setDraft', 'dropDrafts', 'confirmDiscardDrafts', 'closeTab'],
    {
      repoId: 'r1',
      prDrafts: {},
      tabs: { open: [10, 20], active: 10 },
      tablistEl: null,
      findPrBtnEl: null,
      prwEl: null,
      prKey: (r: string, n: number) => `${r}:${n}`,
      nextTabAfterClose: () => 20,
      afterFrame: () => {},
      requestAnimationFrame: () => 0,
      confirmer: {
        ask: async () => {
          askCount++;
          return allowClose;
        },
      },
      prWorkspace: { close: (_r: string, n: number) => closed.push(n) },
    },
  );
  const draft = { editMode: true, editTitle: 'WIP', editDesc: 'body', newComment: 'hi', showRequestChanges: false, requestChangesBody: '' };
  s.setDraft(10, draft);
  assert.deepEqual(JSON.parse(JSON.stringify(s.draftOf(10))), draft);
  assert.equal(s.draftOf(20), null);
  // Closing dirty tab while user cancels keeps both tab and draft.
  await s.closeTab(10);
  assert.equal(askCount, 1);
  assert.deepEqual(closed, []);
  assert.ok(s.draftOf(10));
  // Closing clean tab skips confirmation.
  await s.closeTab(20);
  assert.equal(askCount, 1);
  assert.deepEqual(closed, [20]);
  // Confirming close of dirty tab drops draft and closes tab.
  allowClose = true;
  await s.closeTab(10);
  assert.equal(askCount, 2);
  assert.deepEqual(closed, [20, 10]);
  assert.equal(s.draftOf(10), null);
});

// ── #43 · pr-checkout-run Pull toast refuses to pull after branch switch ─────

test('#43 checkoutPrBranch Pull toast verifies checked-out branch before pulling', async () => {
  const warns: string[] = [];
  const pulls: unknown[] = [];
  const toastActions: { label: string; run: () => Promise<void> }[] = [];
  const s = componentFunctions(git('pr-checkout-run.ts'), ['checkoutPrBranch'], {
    api: {
      post: async () => ({}),
      get: async () => ({ branch: 'other-branch' }),
    },
    git: {
      checkout: async () => ({ branch: 'pr-branch', behind: 2, ahead: 0 }),
      pull: async (...args: unknown[]) => {
        pulls.push(args);
        return { note: null };
      },
      setStatus() {},
      bumpRefs() {},
    },
    checkoutVerdict: () => ({ kind: 'behind', behind: 2 }),
    checkoutToast: () => ({ level: 'warn', title: 'Behind', body: '2 behind' }),
    updateConfirm: () => ({ title: '', message: '', confirmLabel: '' }),
    toasts: {
      push: (_l: string, _t: string, _b: string, _ms?: number, opts?: { action?: { label: string; run: () => Promise<void> } }) => {
        if (opts?.action) toastActions.push(opts.action);
      },
      warn: (t: string) => warns.push(t),
      success() {},
    },
    toastError() {},
    confirmer: { ask: async () => true },
  });
  await s.checkoutPrBranch('r1', 'pr-branch', () => false);
  assert.equal(toastActions.length, 1);
  await toastActions[0].run();
  assert.equal(pulls.length, 0, 'must not pull after user switched to another branch');
  assert.equal(warns.length, 1);
});

// ── #49 · DiffViewer.setAllViewed preserves hidden (e.g. test) viewed files ──

test('#49 DiffViewer.setAllViewed merges visible files into viewed set instead of replacing', () => {
  const saved: Set<string>[] = [];
  const s = componentFunctions(git('DiffViewer.svelte'), ['setAllViewed'], {
    diff: { files: [{ path: 'a.ts' }, { path: 'a.test.ts' }, { path: 'b.ts' }], whitespace_ignored: false },
    stateKey: 'k1',
    visibleFiles: [{ path: 'a.ts' }, { path: 'b.ts' }],
    viewed: new Set(['a.test.ts']),
    viewedRaw: null,
    prMode: true,
    viewedStorageKey: 'vk1',
    vs: { overrides: {}, loaded: new Map() },
    patchVs() {},
    saveViewed: (_k: string, _f: unknown, next: Set<string>) => saved.push(new Set(next)),
  });
  s.setAllViewed(true);
  assert.deepEqual([...s.viewedRaw.v].sort(), ['a.test.ts', 'a.ts', 'b.ts']);
  assert.deepEqual([...saved[0]].sort(), ['a.test.ts', 'a.ts', 'b.ts']);
  // Unmarking visible files also keeps hidden test file marked viewed.
  s.viewed = s.viewedRaw.v;
  s.setAllViewed(false);
  assert.deepEqual([...s.viewedRaw.v].sort(), ['a.test.ts']);
});

// ── #50 · ConflictFilePane sends expected_fingerprint and prompts on 409 ─────

test('#50 ConflictFilePane sends expected_fingerprint and reloads when server returns 409', async () => {
  const posts: { url: string; body: Record<string, unknown> }[] = [];
  let askedTitle = '';
  const f = {
    path: 'src/a.ts',
    is_binary: false,
    worktree_present: true,
    ours_present: true,
    theirs_present: true,
    trailing_newline: true,
    worktree_fingerprint: 'abc123deadbeef',
    segments: [{ kind: 'conflict', ours: ['a'], theirs: ['b'], base: [] }],
  };
  const s = componentFunctions(git('ConflictFilePane.svelte'), ['markResolved', 'takeSide', 'composeContent', 'reloadFromDisk'], {
    file: f,
    mark: 'compose',
    canMark: true,
    saving: false,
    staleOnDisk: false,
    reloadKey: 0,
    repoId: 'r1',
    path: 'src/a.ts',
    choices: [['a']],
    onchoiceschange() {},
    onresolved() {},
    toasts: { success() {} },
    toastError() {},
    confirmer: {
      ask: async (_msg: string, opts: { title: string }) => {
        askedTitle = opts.title;
        return true;
      },
    },
    api: {
      post: async (url: string, body: Record<string, unknown>) => {
        posts.push({ url, body });
        throw Object.assign(new Error('changed on disk'), { status: 409 });
      },
    },
    git: { resolveConflict: async () => {} },
  });
  await s.markResolved();
  assert.equal(posts.length, 1);
  assert.equal(posts[0].body.expected_fingerprint, 'abc123deadbeef');
  assert.equal(askedTitle, 'File changed on disk');
  assert.equal(s.reloadKey, 1, 'confirming reload refreshes conflict from disk');
});
