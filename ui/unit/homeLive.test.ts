// Morning briefing and Work timeline keep themselves current while they are
// open: quiet reads, what is on screen survives a failure, and pull requests
// (a remote, rate-limited host) are never re-read for a local change.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { componentFunctions } from './componentFunctions.ts';
import { loadSource } from './sourceHarness.ts';
import { BRIEFING_LIVE, briefingCue } from '../src/modules/home/briefing/live.ts';
import { QuietReads, settleParts, settleSource } from '../src/modules/home/quietReads.ts';
import { settleReviews } from '../src/modules/home/briefing/reviewStatus.ts';
import { emptySnapshots } from './homeLiveFixtures.ts';

const source = (id: string) => BRIEFING_LIVE.find((s) => s.id === id)!;

test('each briefing source listens to the events that change it, in this workspace only', () => {
  const hit = (id: string, ev: Record<string, unknown>) => source(id).on.includes(ev.type as string) && briefingCue(source(id), ev as never, 'W');
  assert.equal(hit('routines', { type: 'scheduled_task_run_updated', workspace_id: 'W' }), true);
  assert.equal(hit('routines', { type: 'scheduled_task_run_updated', workspace_id: 'other' }), false);
  assert.equal(hit('routines', { type: 'resource_changed', kind: 'scheduled_task', workspace_id: 'W' }), true);
  assert.equal(hit('routines', { type: 'resource_changed', kind: 'vault', workspace_id: 'W' }), false);
  assert.equal(hit('reviews', { type: 'review_changed', workspace_id: 'W' }), true);
  assert.equal(hit('builds', { type: 'resource_changed', kind: 'jenkins_controller' }), true);
  assert.equal(hit('incidents', { type: 'k8s_monitor_cycle', cluster_id: 'c' }), true);
  assert.equal(hit('insights', { type: 'insight_ready', period: 'day' }), true);
  assert.equal(hit('insights', { type: 'resource_changed', kind: 'insight_report' }), true);
  assert.ok(source('usage'));
  for (const s of BRIEFING_LIVE) assert.ok(s.everyMs >= 60_000, s.id);
  assert.ok(source('reviews').everyMs >= 120_000);
});

function briefing(answers: Record<string, unknown>[], more: Record<string, unknown> = {}) {
  const asked: unknown[][] = [];
  const page = componentFunctions(new URL('../src/modules/home/MorningBriefing.svelte', import.meta.url), ['loadOne', 'settle', 'follow'], {
    reads: new QuietReads(), settleSource, settleReviews,
    snap: { ...emptySnapshots(), insights: { status: 'ok', data: ['old'] } },
    scope: { user: 'u', workspace: 'W' }, scopeKey: 'u:W', ws: { currentId: 'W' },
    sourceSeq: { insights: 0, reviews: 0 }, misses: {}, owed: new Set(), loading: false, busySource: '', lastRefreshedAt: 0, statusNotice: '',
    allRepos: false, prsAt: 0, PR_GAP_MS: 120_000, PR_GAP_ALL_MS: 900_000, rootEl: undefined, document: { activeElement: null, body: null },
    abortSource: () => new AbortController().signal, canFeature: () => true, isCurrent: () => true, tick: async () => {}, focusAfterRemoval() {},
    fetchBriefingInsights: async () => answers.shift(),
    fetchBriefingReviews: async (...a: unknown[]) => { asked.push(a); return answers.shift(); },
    ...more,
  });
  return { page, asked };
}

test('a source refreshes behind the briefing without a busy state or an announcement', async () => {
  const { page } = briefing([{ status: 'ok', data: ['new'] }]);
  const pending = page.follow('insights');
  assert.equal(page.busySource, '');
  await pending;
  assert.deepEqual(page.snap.insights.data, ['new']);
  assert.ok(page.lastRefreshedAt > 0);
  assert.equal(page.statusNotice, '');
});

test('one failed refresh is silent, a second one says so and keeps the data', async () => {
  const failed = { status: 'error', data: ['old'], detail: 'offline' };
  const { page } = briefing([failed, failed, { status: 'ok', data: ['new'] }]);
  assert.equal(await page.follow('insights'), false);
  assert.equal(page.snap.insights.status, 'ok');
  assert.equal(page.lastRefreshedAt, 0);
  assert.equal(await page.follow('insights'), false);
  assert.equal(page.snap.insights.status, 'error');
  assert.deepEqual(page.snap.insights.data, ['old']);
  await page.follow('insights');
  assert.equal(page.snap.insights.status, 'ok');
});

test('half of the routines that was read shows, though the other half failed', async () => {
  const answer = { scheduled: { status: 'ok', data: ['new'] }, agents: { status: 'error', data: ['kept'], detail: 'offline' } };
  const { page } = briefing([], { fetchBriefingRoutines: async () => answer });
  page.sourceSeq.routines = 0;
  assert.equal(await page.follow('routines'), false);
  assert.deepEqual(page.snap.scheduled.data, ['new']);
  assert.equal(page.snap.agents.status, 'ok');
  await page.follow('routines');
  assert.equal(page.snap.agents.status, 'error');
  assert.equal(page.snap.scheduled.status, 'ok');
});

test('a cue during a refresh the person asked for is owed, not lost', async () => {
  const { page } = briefing([], { busySource: 'all' });
  await page.follow('insights');
  assert.ok(page.owed.has('insights'));
});

test('a finished review re-reads reviews, and pull requests only when they are due', async () => {
  const ok = { status: 'ok', data: { repos: [], prs: [], localReviews: [] } };
  const { page, asked } = briefing([ok, ok, ok], { prsAt: Date.now() });
  await page.follow('reviews');
  assert.equal(asked[0][5], true, 'keeps the pull requests shown');
  page.prsAt = Date.now() - 200_000;
  await page.follow('reviews');
  assert.equal(asked[1][5], false);
  // After "Check all repos" the wider scope is kept, and read less often.
  page.allRepos = true;
  page.prsAt = Date.now() - 200_000;
  await page.follow('reviews');
  assert.deepEqual(asked[2].slice(4), [true, true]);
});

const REPO = { id: 'r1', workspace_id: 'W' };
function api(down: () => string, calls: string[]) {
  const get = async (path: string) => {
    calls.push(path);
    if (down() && path.includes(down())) throw new Error('offline');
    if (path.endsWith('/repos')) return [REPO];
    if (path.includes('/prs')) return { items: [{ number: 7 }] };
    if (path.includes('/log')) return [{ sha: 'c1' }];
    if (path.includes('/local-reviews')) return [{ id: 'v1', status: 'done' }];
    if (path.includes('/workflows')) return [{ id: 'w1', workspace_id: 'W' }];
    return [];
  };
  return { api: { bg: { get }, get }, ApiError: class extends Error {} };
}
const stubs = (client: object) => ({
  'lib/api/client': client,
  'lib/lightMode.svelte': { lightMode: { active: false }, lightRouteAllowed: () => true },
  'lib/router.svelte': { router: {} }, 'lib/stores/auth.svelte': { auth: { can: () => true } }, 'lib/stores/workspace.svelte': { ws: {} },
  'lib/stores/notifications.svelte': { notifications: { error: null, notices: [] } },
  'lib/receipts/store': { receipts: async () => ({ rows: [] }) }, 'lib/receipts/send': { receiptScope: () => null },
  'lib/api/mcp': { mcpCpApi: {} }, 'lib/api/insights': { insightsApi: {} }, 'lib/api/k8s': { k8sApi: {} },
  'lib/workspaceTasks': {}, 'shell/taskDestinations': {},
  'modules/home/boxes/homeBoxesData': { prCandidateRepos: (r: unknown[]) => r },
});

test('the timeline re-reads local work without asking for pull requests again', async () => {
  const calls: string[] = [];
  const { fetchTimelineData } = loadSource(new URL('../src/modules/home/timeline/sources.ts', import.meta.url), stubs(api(() => '', calls)), {}, { relative: true });
  const signal = new AbortController().signal;
  const first = await fetchTimelineData('W', signal);
  assert.equal(first.prs.length, 1);
  assert.ok(calls.some((c) => c.endsWith('/repos/r1/status')), 'the daemon watches the repository from now on');
  calls.length = 0;
  const next = await fetchTimelineData('W', signal, first, true);
  assert.equal(calls.some((c) => c.includes('/prs')), false);
  assert.equal(next.prs.length, 1);
  assert.equal(next.commits.length, 1);
});

test('a part of the timeline that cannot be read keeps its entries', async () => {
  let down = '';
  const { fetchTimelineData } = loadSource(new URL('../src/modules/home/timeline/sources.ts', import.meta.url), stubs(api(() => down, [])), {}, { relative: true });
  const signal = new AbortController().signal;
  const first = await fetchTimelineData('W', signal);
  for (const part of ['/log', '/prs', '/local-reviews', '/workflows', '/repos']) {
    down = part;
    const next = await fetchTimelineData('W', signal, first);
    assert.deepEqual([next.commits.length, next.prs.length, next.reviews.length, next.workflows.length], [1, 1, 1, 1], part);
  }
});

test('the briefing keeps a repository’s rows when its reviews cannot be read', async () => {
  let down = '';
  const { fetchBriefingReviews } = loadSource(new URL('../src/modules/home/briefing/sources.ts', import.meta.url), stubs(api(() => down, [])), {}, { relative: true });
  const signal = new AbortController().signal;
  const first = await fetchBriefingReviews('W', true, emptySnapshots().reviews.data, signal);
  assert.equal(first.status, 'ok');
  for (const part of ['/prs', '/local-reviews']) {
    down = part;
    const next = await fetchBriefingReviews('W', true, first.data, signal);
    assert.equal(next.status, 'stale', part);
    assert.deepEqual([next.data.prs.length, next.data.localReviews.length], [1, 1], part);
    if (part === '/prs') assert.equal((await fetchBriefingReviews('W', true, next.data, signal, false, true)).status, 'stale', 'an unread list stays marked');
  }
});

function timeline(answers: object[], more: Record<string, unknown> = {}) {
  const page = componentFunctions(new URL('../src/modules/home/WorkTimeline.svelte', import.meta.url), ['follow'], {
    scope: { user: 'u', workspace: 'W' }, scopeKey: 'k', loaded: { scope: 'k', data: { sources: [{ id: 'git', status: 'ok' }], commits: ['old'] } },
    refreshing: false, owed: false, misses: 0, prsAt: 0, watchedAt: 0, PR_GAP_MS: 120_000, WATCH_MS: 240_000, seq: 0, ac: null, timelineState: { returning: false },
    reads: new QuietReads(), settleParts,
    fetchTimelineData: async () => answers.shift(), keepPlace: async (fn: () => void) => fn(), AbortController, ...more,
  });
  return page;
}

test('the timeline refreshes quietly, and one failed read is not reported', async () => {
  const bad = () => ({ sources: [{ id: 'git', status: 'error', detail: 'x', failed: true }], commits: ['old'] });
  const page = timeline([bad(), bad(), { sources: [{ id: 'git', status: 'ok' }], commits: ['new'] }]);
  const pending = page.follow();
  assert.equal(page.refreshing, false);
  assert.equal(await pending, false);
  assert.equal(page.loaded.data.sources[0].status, 'ok');
  await page.follow();
  assert.equal(page.loaded.data.sources[0].status, 'error');
  await page.follow();
  assert.deepEqual(page.loaded.data.commits, ['new']);
});

/** The real reads behind the real panels: a daemon that answers, a pull
 *  request host that doesn't, and local work that moves on. */
function offline() {
  const host = { down: true, commits: 1, review: 'running', prReads: 0 };
  const get = async (path: string) => {
    if (path.includes('/prs')) { host.prReads++; if (host.down) throw new Error('offline'); return { items: [{ number: 7 }] }; }
    if (path.endsWith('/repos')) return [REPO];
    if (path.includes('/log')) return Array.from({ length: host.commits }, (_, i) => ({ sha: `c${i}` }));
    if (path.includes('/local-reviews')) return [{ id: 'v1', status: host.review }];
    return [];
  };
  return { host, client: { api: { bg: { get }, get }, ApiError: class extends Error {} } };
}

test('receipts and work updates hide a first failed read too, and mark the second', async () => {
  let down = false;
  const notifications = { error: null as string | null, notices: [] };
  const { fetchTimelineData } = loadSource(new URL('../src/modules/home/timeline/sources.ts', import.meta.url), {
    ...stubs(api(() => '', [])),
    'lib/receipts/send': { receiptScope: () => 'scope' },
    'lib/receipts/store': { receipts: async () => { if (down) throw new Error('offline'); return { rows: [{ id: 'x' }] }; } },
    'lib/stores/notifications.svelte': { notifications },
  }, {}, { relative: true });
  const first = await fetchTimelineData('W', new AbortController().signal);
  const page = timeline([], { fetchTimelineData, loaded: { scope: 'k', data: first } });
  const bad = () => page.loaded.data.sources.filter((s: { status: string }) => s.status === 'error').map((s: { id: string }) => s.id).join();
  down = true;
  notifications.error = 'offline';
  await page.follow();
  assert.equal(bad(), '');
  assert.equal(page.loaded.data.receipts.length, 1, 'the rows stay');
  await page.follow();
  assert.equal(bad(), 'receipts,notices');
  down = false;
  notifications.error = null;
  await page.follow();
  assert.equal(bad(), '');
});

test('a new commit shows although the pull request host is unreachable, and the outage is marked the second time', async () => {
  const { host, client } = offline();
  const { fetchTimelineData } = loadSource(new URL('../src/modules/home/timeline/sources.ts', import.meta.url), stubs(client), {}, { relative: true });
  host.down = false;
  const first = await fetchTimelineData('W', new AbortController().signal);
  host.down = true;
  const page = timeline([], { fetchTimelineData, loaded: { scope: 'k', data: first } });
  const prs = () => page.loaded.data.sources.find((s: { id: string }) => s.id === 'prs').status;
  host.commits = 2;
  assert.notEqual(await page.follow(), false, 'local work was read: its cadence stays');
  assert.equal(page.loaded.data.commits.length, 2);
  assert.equal(prs(), 'ok');
  // A commit lands between two pull request reads: that read skips the host.
  host.commits = 3;
  await page.follow();
  assert.equal(host.prReads, 2);
  assert.equal(page.loaded.data.commits.length, 3);
  assert.equal(prs(), 'ok');
  page.prsAt = 0;
  await page.follow();
  assert.equal(prs(), 'error', 'the second failure in a row, whatever came between');
  assert.equal(page.loaded.data.prs.length, 1, 'the pull requests stay');
  await page.follow();
  assert.equal(prs(), 'error', 'still marked by a read that skipped them');
  host.down = false;
  page.prsAt = 0;
  await page.follow();
  assert.equal(prs(), 'ok');
});

test('an unreachable daemon is not held against the pull request host: back again, it is asked at once', async () => {
  let down = false;
  const calls: string[] = [];
  const { fetchTimelineData } = loadSource(new URL('../src/modules/home/timeline/sources.ts', import.meta.url), stubs(api(() => (down ? '/' : ''), calls)), {}, { relative: true });
  const first = await fetchTimelineData('W', new AbortController().signal);
  const page = timeline([], { fetchTimelineData, loaded: { scope: 'k', data: first } });
  const status = (id: string) => page.loaded.data.sources.find((s: { id: string }) => s.id === id).status;
  down = true;
  await page.follow();
  assert.deepEqual([status('git'), status('prs')], ['ok', 'ok'], 'the first failure says nothing');
  for (let i = 0; i < 5; i++) await page.follow();
  assert.deepEqual([status('git'), status('prs')], ['error', 'error']);
  assert.equal(page.reads.count('prs'), 0);
  assert.equal(page.loaded.data.prs.length, 1, 'the entries stay');
  down = false;
  calls.length = 0;
  await page.follow();
  assert.ok(calls.some((c) => c.includes('/prs')), 'no back-off: its host never failed');
  assert.deepEqual([status('git'), status('prs')], ['ok', 'ok']);
});

test('the briefing shows a finished review although the pull request host is unreachable, and marks the outage', async () => {
  const { host, client } = offline();
  const { fetchBriefingReviews } = loadSource(new URL('../src/modules/home/briefing/sources.ts', import.meta.url), stubs(client), {}, { relative: true });
  host.down = false;
  const first = await fetchBriefingReviews('W', true, emptySnapshots().reviews.data, new AbortController().signal, true);
  host.down = true;
  const { page } = briefing([{ status: 'ok', data: ['new'] }], { fetchBriefingReviews, allRepos: true, snap: { ...emptySnapshots(), reviews: first } });
  host.review = 'done';
  assert.notEqual(await page.follow('reviews'), false);
  assert.equal(page.snap.reviews.data.localReviews[0].review.status, 'done');
  assert.equal(page.snap.reviews.status, 'ok');
  assert.equal(page.snap.reviews.data.partialDetail, undefined, 'nothing hints at it either');
  assert.equal(page.lastRefreshedAt, 0, 'not everything was read: "Updated" stays');
  // Every five minutes, while "Check all repos" reads the host every fifteen.
  for (let i = 0; i < 2; i++) await page.follow('reviews');
  assert.equal(host.prReads, 2);
  assert.equal(page.snap.reviews.status, 'ok');
  assert.equal(page.lastRefreshedAt, 0);
  page.prsAt = 0;
  await page.follow('reviews');
  assert.equal(page.snap.reviews.status, 'stale');
  assert.match(page.snap.reviews.detail, /couldn’t be reached/);
  assert.equal(page.snap.reviews.data.prs.length, 1);
  await page.follow('reviews');
  assert.equal(page.snap.reviews.status, 'stale', 'still marked by a read that skipped them');
  await page.follow('insights');
  assert.deepEqual(page.snap.insights.data, ['new']);
  assert.equal(page.lastRefreshedAt, 0, 'another source is read: "Updated" still waits for the pull requests');
  host.down = false;
  page.prsAt = 0;
  await page.follow('reviews');
  assert.equal(page.snap.reviews.status, 'ok');
  assert.ok(page.lastRefreshedAt > 0);
});

test('a host that keeps failing is asked less and less often, the second try on time', () => {
  const reads = new QuietReads();
  const gaps = Array.from({ length: 7 }, () => { reads.hides('prs', true, false); return reads.gap('prs', 120_000) / 60_000; });
  assert.deepEqual(gaps, [2, 4, 8, 16, 30, 30, 30]);
  reads.hides('prs', false, false);
  assert.equal(reads.gap('prs', 120_000), 120_000);
});

test('the timeline waits while it is loading or restoring the place the person left', async () => {
  for (const busy of [{ refreshing: true }, { timelineState: { returning: true } }]) {
    const page = timeline([], busy);
    await page.follow();
    assert.equal(page.owed, true);
  }
});
