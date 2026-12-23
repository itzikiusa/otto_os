import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';

// Reviews stay live: runs started elsewhere, drafts edited, posted or declined
// elsewhere, findings triaged elsewhere, and what a dropped socket hid.
const git = (name: string) => new URL(`../src/modules/git/${name}`, import.meta.url);
const flush = async () => { for (let i = 0; i < 40; i++) await Promise.resolve(); };
const list = (v: Iterable<unknown>) => Array.from(v);
const comment = (id: string, over = {}) => ({ id, path: 'a.ts', line: 1, body: id, state: 'draft', posted: false, severity: 'warn', title: null, ...over });
const run = (id: string, status = 'done', over = {}) => ({ id, status, agents: [], comments: [], ...over });

// ── which events matter ─────────────────────────────────────────────────────
function follow(reread: (unknown: boolean) => Promise<readonly string[] | null>, current: () => string | null) {
  let now = 0;
  let id = 0;
  let ready = true;
  const timers = new Map<number, { at: number; run: () => void }>();
  const { ReviewFollow } = loadSource(git('reviewFollow.ts'), {}, {
    Date: { now: () => now },
    setTimeout: (fn: () => void, ms: number) => { timers.set(++id, { at: now + ms, run: fn }); return id; },
    clearTimeout: (t: number) => { timers.delete(t); },
  });
  const f = new ReviewFollow({ current, reread, ready: () => ready }, 400);
  const advance = async (ms: number) => {
    await flush();
    now += ms;
    for (const [t, x] of [...timers]) if (x.at <= now) { timers.delete(t); x.run(); }
    await flush();
  };
  return { f, advance, ready: (v: boolean) => { ready = v; if (v) f.resume(); } };
}

test('an unknown run is asked about once; another PR’s run costs nothing after that', async () => {
  const reads: boolean[] = [];
  const h = follow(async (unknown) => { reads.push(unknown); return ['mine']; }, () => 'mine');
  h.f.event('theirs');
  await h.advance(1000);
  for (let i = 0; i < 5; i++) { h.f.event('theirs'); await h.advance(1000); }
  assert.deepEqual(reads, [true]);
  h.f.event('mine');
  await h.advance(1000);
  assert.deepEqual(reads, [true, false]);
});

test('a failed read asks about the unknown run again', async () => {
  let online = false;
  const reads: boolean[] = [];
  const h = follow(async (unknown) => { reads.push(unknown); if (!online) throw new Error('offline'); return ['new']; }, () => null);
  h.f.event('new');
  await h.advance(1000);
  online = true;
  h.f.event('new');
  await h.advance(1000);
  assert.deepEqual(reads, [true, true]);
});

test('after a dropped socket everything is asked about again, once, when the surface shows', async () => {
  const reads: boolean[] = [];
  const h = follow(async (unknown) => { reads.push(unknown); return ['mine']; }, () => 'mine');
  h.f.event('theirs');
  await h.advance(1000);
  h.ready(false);
  h.f.resync();
  h.f.event('mine');
  await h.advance(5000);
  assert.equal(reads.length, 1);
  h.ready(true);
  await h.advance(1000);
  assert.deepEqual(reads, [true, true]);
});

test('the event that lands during a read is not lost', async () => {
  const gates: ReturnType<typeof deferred<string[]>>[] = [];
  const h = follow(() => { const d = deferred<string[]>(); gates.push(d); return d.promise; }, () => 'mine');
  h.f.event('mine');
  await flush();
  h.f.event('mine');
  gates[0].resolve(['mine']);
  await h.advance(1000);
  assert.equal(gates.length, 2);
});

test('the hook hears runs, drafts, findings and the resync', () => {
  const on = new Map<string, (ev: Record<string, unknown>) => void>();
  let resync = () => {};
  let sync: { kinds: string[]; refetch: () => void } | null = null;
  const calls: string[] = [];
  const { useReviewLive } = loadSource(git('reviewLive.svelte.ts'), {
    svelte: { onDestroy() {}, untrack: <T>(fn: () => T) => fn() },
    '../../lib/api/client': { api: {} },
    '../../lib/live': { appLive: {
      on: (types: string[], fn: never) => { for (const t of types) on.set(t, fn); return () => {}; },
      onResync: (fn: () => void) => { resync = fn; return () => {}; },
    } },
    '../../lib/pageActive.svelte': { usePageActive: () => () => true },
    '../../lib/resourceSync.svelte': { useResourceSync: (o: never) => { sync = o; } },
    './reviewFollow': { ReviewFollow: class {
      event(id: string) { calls.push('event ' + id); }
      again() { calls.push('again'); }
      resync() { calls.push('resync'); }
      reset() {} resume() {} stop() {}
    } },
  }, { $effect: () => {} });
  useReviewLive({ scope: () => 'r#1', current: () => 'rv', reread: async () => [] });
  on.get('review_changed')!({ review_id: 'other', status: 'running' });
  on.get('finding_updated')!({ review_id: 'other' });
  on.get('finding_updated')!({ review_id: 'rv' });
  on.get('finding_action_started')!({ review_id: 'rv' });
  resync();
  assert.deepEqual(list(sync!.kinds), ['review_comment']);
  sync!.refetch();
  assert.deepEqual(calls, ['event other', 'again', 'again', 'resync', 'again']);
});

// ── the PR Review tab ───────────────────────────────────────────────────────
function panel(latest: () => unknown, state: Record<string, unknown> = {}) {
  const readiness: string[] = [];
  const s = componentFunctions(git('ReviewPanel.svelte'), ['adoptReview', 'openNewRun', 'refreshFromEvent', 'resetRunState', 'isEditing', 'startReview'], {
    repoId: 'r1', prNumber: 7, reviewGeneration: 1, disposed: false, loading: false, loadError: null,
    review: null, history: [], lastAdopted: null, editingBody: {}, newerRun: false,
    pollTimer: null, pollCount: 0, pollStale: false, mergeReadiness: 'old', readinessError: null, triage: 'old',
    fetchLatestReview: async () => latest(),
    sameReviewPayload: (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b),
    api: { get: async () => [latest(), run('a'), run('older')] },
    ApiError: class extends Error { status = 404; },
    clearTimeout() {}, schedulePoll() {}, loadDiff() {}, resetSnippets() {},
    loadFindingsAndReadiness: (id: string) => { readiness.push(id); },
    ...state,
  });
  return { s, readiness };
}

test('a run started in another window opens; the shown one moves to the past reviews', async () => {
  const { s } = panel(() => run('b', 'running'), { review: run('a'), history: [run('a')] });
  assert.deepEqual(list(await s.refreshFromEvent()), ['b']);
  await flush();
  assert.equal(s.review.id, 'b');
  assert.deepEqual(list(s.history).map((r: any) => r.id), ['b', 'a', 'older']);
  assert.equal(s.mergeReadiness, null, 'the old run’s readiness is gone');
});

test('a new run waits for an open edit, and the typed text stays', async () => {
  const { s } = panel(() => run('b', 'running'), { review: run('a', 'done', { comments: [comment('c1')] }), history: [run('a')], editingBody: { c1: 'my words' } });
  assert.deepEqual(list(await s.refreshFromEvent()), ['b'], 'still known as ours');
  assert.equal(s.review.id, 'a');
  assert.equal(s.newerRun, true);
  assert.deepEqual({ ...s.editingBody }, { c1: 'my words' });
  s.editingBody = {};
  await s.refreshFromEvent();
  assert.equal(s.review.id, 'b');
  assert.equal(s.newerRun, false);
});

test('text left over from an earlier run holds nothing back', async () => {
  const { s } = panel(() => run('b', 'running'), { review: run('a', 'done', { comments: [comment('c1')] }), history: [run('a')], editingBody: { old: 'typed on the run before' } });
  await s.refreshFromEvent();
  assert.equal(s.review.id, 'b');
  assert.equal(s.newerRun, false);
  assert.deepEqual({ ...s.editingBody }, {});
});

test('starting a run asks before it drops typed text, and leaves none behind', async () => {
  let answer = false;
  let asked = 0;
  let posts = 0;
  const { s } = panel(() => run('a'), {
    review: run('a', 'done', { comments: [comment('c1')] }), history: [run('a')], editingBody: { c1: 'my words' },
    starting: false, rerunOptionsOpen: false, attachedIssue: null, reviewContext: '', toastError() {},
    confirmer: { ask: async () => { asked++; return answer; } },
    api: { post: async () => { posts++; return run('b', 'running'); } },
  });
  await s.startReview();
  assert.deepEqual([asked, posts, s.review.id, s.editingBody.c1], [1, 0, 'a', 'my words']);
  answer = true;
  await s.startReview();
  assert.deepEqual([asked, posts, s.review.id], [2, 1, 'b']);
  assert.deepEqual({ ...s.editingBody }, {});
  s.review = run('b', 'done', { comments: [comment('c2')] });
  s.editingBody = { c2: 'c2' };
  await s.startReview();
  assert.equal(asked, 2, 'an open editor without changes is nothing to ask about');
});

test('a draft posted elsewhere shows as posted and the readiness is read again', async () => {
  const posted = run('a', 'done', { comments: [comment('c1', { state: 'approved', posted: true })] });
  const { s, readiness } = panel(() => posted, { review: run('a', 'done', { comments: [comment('c1')] }), history: [run('a')], editingBody: { c2: 'typed' } });
  await s.refreshFromEvent();
  assert.equal(s.review.comments[0].posted, true);
  assert.deepEqual(readiness, ['a']);
  assert.deepEqual({ ...s.editingBody }, { c2: 'typed' });
});

test('no review yet is an answer; a failed read is not', async () => {
  class ApiError extends Error { status: number; constructor(status: number) { super(); this.status = status; } }
  let status = 404;
  const { s } = panel(() => { throw new ApiError(status); }, { ApiError });
  assert.deepEqual(list(await s.refreshFromEvent()), []);
  status = 500;
  await assert.rejects(s.refreshFromEvent());
});

// ── the local review panel ──────────────────────────────────────────────────
const helpers = loadSource(git('reviewPanelHelpers.ts'), {});

test('a local review started elsewhere opens, but never over touched picks', () => {
  const runs = [run('b', 'running'), run('a')];
  const free = helpers.followLocalRuns(runs, 'a', null, false);
  assert.equal(free.open.id, 'b');
  const touched = helpers.followLocalRuns(runs, 'a', null, true);
  assert.equal(touched.open, null);
  assert.equal(touched.offered.id, 'b');
  assert.equal(touched.shown.id, 'a');
  const idle = helpers.followLocalRuns([run('b'), run('a')], null, null, false);
  assert.equal(idle.open, null, 'a finished run only joins the past reviews');
});

test('re-reading a finished review keeps the picks and adds new findings picked', () => {
  const comments = [comment('c1'), comment('c2'), comment('c3', { state: 'declined' })];
  assert.deepEqual({ ...helpers.pickDefault(comments, { c1: false }) }, { c1: false, c2: true, c3: false });
  const done = run('a', 'done', { comments });
  assert.equal(helpers.picksTouched(done, { c1: false, c2: true, c3: false }), true);
  assert.equal(helpers.picksTouched(done, { c1: true, c2: true, c3: false }), false);
});

test('the clean slate stays clean when a draft changes somewhere', async () => {
  let polled = 0;
  const s = componentFunctions(git('LocalReviewPanel.svelte'), ['refreshFromEvent'], {
    repoId: 'r1', reviewGen: 1, disposed: false, alive: true, review: null, history: [], historyError: null, checked: {}, board: { total: null, picked: 0 }, newer: null,
    poll: async () => { polled++; },
    api: { get: async () => [run('a')] },
    followLocalRuns: helpers.followLocalRuns, picksTouched: helpers.picksTouched, initChecked() {}, showRun() {},
  });
  assert.deepEqual(list(await s.refreshFromEvent(false)), ['a']);
  assert.equal(polled, 0);
  assert.equal(s.review, null);
  assert.equal(s.history.length, 1);
});

// ── the drafts in the Files tab ─────────────────────────────────────────────
function overlay(first: unknown) {
  let latest = first;
  let host: any;
  let again = 0;
  const { createPrAiOverlay } = loadSource(git('prAiOverlay.svelte.ts'), {
    '../../lib/api/client': {
      api: { get: async () => latest },
      ApiError: class extends Error { status = 0; },
      listFindings: async () => [],
    },
    '../../lib/confirm.svelte': {}, '../../lib/confirmOutward': {}, '../../lib/toast.svelte': {}, '../../lib/toastError': {},
    './pr-agent-bridge.svelte': {}, './reviewTriageApi': {},
    './reviewLive.svelte': { useReviewLive: (h: unknown) => { host = h; return { again() { again++; } }; } },
  }, { $effect: (fn: () => void) => fn(), $derived: (v: unknown) => v });
  let view: any;
  const o = createPrAiOverlay({ repoId: () => 'r1', prNumber: () => 7, where: () => 'GitHub' });
  view = o;
  return { view, set: (r: unknown) => { latest = r; }, reread: () => host.reread(false), current: () => host.current(), again: () => again };
}

test('the Files tab keeps the last drafts while a new run is going', async () => {
  const o = overlay(run('a', 'done', { comments: [comment('c1')] }));
  await flush();
  assert.equal(o.current(), 'a');
  o.set(run('b', 'running'));
  assert.deepEqual(list(await o.reread()), ['b']);
  assert.equal(o.current(), 'a');
  o.set(run('b', 'done', { comments: [comment('c9')] }));
  await o.reread();
  assert.equal(o.current(), 'b');
});

test('an open card says why its text cannot be saved or what waits for it', async () => {
  const o = overlay(run('a', 'done', { comments: [comment('c1'), comment('c2')] }));
  await flush();
  o.view.data.onEditing('c1', true);
  assert.equal(o.view.data.editNotice('c1'), null);
  o.set(run('a', 'done', { comments: [comment('c1', { state: 'approved', posted: true }), comment('c2')] }));
  await o.reread();
  assert.equal(o.view.data.editNotice('c1'), 'closed');
  assert.equal(o.view.data.editNotice('c2'), null);
  o.view.data.onEditing('c1', false);
  await o.reread();
  o.view.data.onEditing('c2', true);
  o.set(run('b', 'done', { comments: [comment('c9')] }));
  await o.reread();
  assert.equal(o.view.data.editNotice('c2'), 'newer');
  o.view.data.onEditing('c2', false);
  await o.reread();
  assert.equal(o.view.data.editNotice('c9'), null);
});

test('a card whose draft was closed elsewhere never sends its text', async () => {
  let sent = 0;
  const s = componentFunctions(git('DiffAiFindingCard.svelte'), ['saveEdit', 'cancelEdit'], {
    item: { kind: 'comment', comment: comment('c1') }, draftBody: 'my words', editing: true, busy: null, notice: 'closed',
    onEditComment: async () => { sent++; return true; },
  });
  await s.saveEdit();
  assert.equal(sent, 0);
  assert.equal(s.draftBody, 'my words');
  s.notice = null;
  await s.saveEdit();
  assert.equal(sent, 1);
});

test('a linked local review follows its progress, its drafts and a resync', () => {
  const on: Record<string, (ev: Record<string, unknown>) => void> = {};
  let resync = () => {};
  let sync: { kinds: string[]; refetch: () => void } | null = null;
  let shown: string | null = 'rv';
  const reads: string[] = [];
  const { usePinnedReview } = loadSource(git('reviewLive.svelte.ts'), {
    svelte: { onDestroy() {}, untrack: <T>(fn: () => T) => fn() },
    '../../lib/api/client': { api: {} },
    '../../lib/live': { appLive: { on: (types: string[], fn: never) => { for (const t of types) on[t] = fn; return () => {}; }, onResync: (fn: () => void) => { resync = fn; return () => {}; } } },
    '../../lib/pageActive.svelte': { usePageActive: () => () => true },
    '../../lib/resourceSync.svelte': { useResourceSync: (o: never) => { sync = o; } },
    './reviewFollow': {},
  }, { $effect: () => {} });
  usePinnedReview(() => shown, (id: string) => { reads.push(id); });
  on.review_changed({ review_id: 'other' });
  assert.deepEqual(reads, []);
  on.review_changed({ review_id: 'rv' });
  assert.deepEqual(list(sync!.kinds), ['review_comment']);
  sync!.refetch();
  resync();
  assert.deepEqual(reads, ['rv', 'rv', 'rv']);
  shown = null;
  sync!.refetch();
  resync();
  assert.equal(reads.length, 3);
});

test('a card being edited is not replaced by a new run; closing it catches up', async () => {
  const o = overlay(run('a', 'done', { comments: [comment('c1')] }));
  await flush();
  o.view.data.onEditing('c1', true);
  o.set(run('b', 'done', { comments: [comment('c9')] }));
  await o.reread();
  assert.equal(o.current(), 'a');
  o.view.data.onEditing('c1', false);
  assert.equal(o.again(), 1);
  await o.reread();
  assert.equal(o.current(), 'b');
});
