import { test, expect, type BrowserContext, type Page, type Route } from '@playwright/test';
import { mkdirSync, writeFileSync } from 'node:fs';
import { dirname } from 'node:path';

// ─────────────────────────────────────────────────────────────────────────────
// The Jenkins page's speed map (on demand, not a gate):
//   OTTO_JENKINS_MAP=1 npx playwright test e2e/desktop-jenkins-perf-map.spec.ts --project=desktop-browser
// Every user action of the CI ▸ Jenkins page against a stand-in controller of
// realistic size (440 jobs in 20 folders, a job with 320 builds, a 50k-line
// log, 500 failed tests, a history of 320 rows) whose answers carry the
// latency measured on a real controller: ~100 ms warm, the first jobs / job /
// build read of a page 1.3–1.4 s (cold). For each action it prints: ms to the
// first useful content, ms until the network settled, the requests, how many
// waves they ran in (a wave starts after an earlier answer: waterfalls), and
// the longest main-thread task. The table goes to stdout and to
// OTTO_JENKINS_MAP_OUT (default test-results/jenkins-perf-map.md).
// ─────────────────────────────────────────────────────────────────────────────

test.skip(!process.env.OTTO_JENKINS_MAP, 'on demand: OTTO_JENKINS_MAP=1');
test.describe.configure({ timeout: 300_000 });

const NOW = Date.now();
const C = { id: 'c1', name: 'ci-dev', url: 'https://ci.example.com/', username: 'otto', has_token: true, environment: 'dev', allow_private: false, created_at: '2026-11-28T00:00:00Z', updated_at: '2026-11-28T00:00:00Z' };
const MAIN = 'team-00/svc-00';
const OTHER = 'team-03/svc-05';
const RUN = 'team-01/svc-00';
const WAIT = 'team-02/svc-00';
const BUILDS = 320;
const LOG_LINES = 50_000;
const STAGES = ['Checkout', 'Build', 'Unit tests', 'Package', 'Deploy dev', 'Smoke'];

const sum = (number: number, result: string | null, building = false) => ({ number, result, building, timestamp: NOW - (BUILDS - number) * 3_600_000, duration_ms: 240_000 });
const job = (full: string, extra: Record<string, unknown> = {}) => ({ name: full.split('/').pop(), full_name: full, kind: 'pipeline', class: 'pipeline', ...extra });
const resultOf = (full: string, n: number) => (full === RUN || full === WAIT) && n === lastOf(full) ? null : n % 7 === 0 ? 'FAILURE' : 'SUCCESS';
const lastOf = (full: string) => (full === MAIN ? BUILDS : 12);
const folder = (f: number) => Array.from({ length: 22 }, (_, k) => {
  const full = 'team-' + String(f).padStart(2, '0') + '/svc-' + String(k).padStart(2, '0');
  const n = lastOf(full);
  return job(full, { last_build: sum(n, resultOf(full, n), resultOf(full, n) === null) });
});
const ROOT = Array.from({ length: 20 }, (_, f) => ({ name: 'team-' + String(f).padStart(2, '0'), full_name: 'team-' + String(f).padStart(2, '0'), kind: 'folder', class: 'folder', children: folder(f) }));
const stage = (id: string, name: string, status: string) => ({ id, name, status, start_ms: 0, duration_ms: 40_000, children: [] });
const facts = (full: string, n: number) => ({
  controller_id: 'c1', job: full, number: n, result: resultOf(full, n) ?? undefined, building: resultOf(full, n) === null, timestamp: sum(n, null).timestamp, duration_ms: 240_000,
  display_name: '#' + n, version: '1.0.' + n, branch: 'main', commit: 'abc' + String(n).padStart(4, '0') + 'def', parameters: [{ name: 'ENV', value: 'dev', secret: false }], started_by: n % 2 ? 'Dana' : 'Started by timer',
  stages: STAGES.map((name, i) => ({ name, status: n % 7 === 0 && i === 3 ? 'failed' : 'success', duration_ms: 40_000 })),
});

/** A 50k-line log: 6 stages, a shell block every 100 lines. Running: grows 400 lines per read. */
function outline(full: string, grow: number) {
  const running = full === RUN || full === WAIT;
  const total = running ? 2_000 + grow : LOG_LINES;
  const per = Math.floor(total / STAGES.length);
  const failed = !running && lastOf(full) % 7 === 0;
  const stages = STAGES.map((name, i) => ({ id: i + 1, parent: 0, depth: 1, name, kind: 'stage', status: running && i === STAGES.length - 1 ? 'running' : 'success', lines: [i * per, (i + 1) * per], bytes: [0, 0], blocks: Math.floor(per / 100), errors: 0, warnings: 0 }));
  const root = { id: 0, depth: 0, name: '', kind: 'root', status: running ? 'running' : failed ? 'failed' : 'success', lines: [0, total], bytes: [0, 0], blocks: 0, errors: 0, warnings: 0 };
  return { fetched: total * 60, total: total * 60, lines: total, more: running, complete: !running, result: running ? undefined : 'SUCCESS', errors: 0, warnings: 0, stages: [root, ...stages] };
}
function blocks(stageNo: number, offset: number, limit: number, total: number) {
  const per = Math.floor(total / STAGES.length);
  const count = Math.floor(per / 100);
  const list = Array.from({ length: Math.max(0, Math.min(limit, count - offset)) }, (_, k) => {
    const id = stageNo * 10_000 + offset + k;
    const l0 = (stageNo - 1) * per + (offset + k) * 100;
    return { id, stage: stageNo, kind: 'shell', title: 'make step-' + (offset + k), summary: 'exit 0', status: 'ok', lines: [l0, l0 + 100], bytes: [0, 0], errors: 0, warnings: 0, fields: { command: 'make', commands: 1, exit_code: 0 } };
  });
  return { stage: stageNo, blocks: list, total: count, offset, ...(offset + list.length < count ? { next_offset: offset + list.length } : {}) };
}

interface Req { path: string; start: number; end: number }
interface World { reqs: Req[]; inflight: number; cold: Set<string>; grow: number; waitingAnswered: boolean }

/** Latency of one answer (ms), as measured on the owner's controller. */
function latency(w: World, rest: string, search: URLSearchParams): number {
  const kind = rest.split('?')[0];
  if (kind === 'jobs' || kind === 'job' || kind === 'build') {
    const cold = !w.cold.has(kind);
    w.cold.add(kind);
    if (cold) return kind === 'jobs' ? 1400 : 1300;
    return kind === 'build' && search.get('mode') === 'live' ? 100 : kind === 'jobs' ? 120 : 100;
  }
  if (kind === 'history') return 300;
  if (kind === 'status') return 100;
  if (kind === 'log/outline') return 85;
  if (kind.startsWith('log/')) return 5;
  if (kind === 'input') return 120;
  return 20;
}

function answer(w: World, rest: string, qp: URLSearchParams): unknown {
  const full = qp.get('job') ?? '';
  const n = Number(qp.get('number') ?? 0);
  if (rest === 'jobs') {
    const f = qp.get('folder');
    return { jobs: f ? (ROOT.find((x) => x.full_name === f)?.children ?? []) : ROOT, has_more: false };
  }
  if (rest === 'status') return { queue: [], queue_count: 0, summary_only: qp.get('summary') === 'true', agents_online: 4, agents_total: 4, agents: { busy_executors: 2, total_executors: 8, agents: [] }, waiting_input: w.waitingAnswered ? [] : [{ job: WAIT, number: 12 }] };
  if (rest === 'job') {
    const last = lastOf(full);
    return { builds: Array.from({ length: Math.min(last, 100) }, (_, i) => sum(last - i, resultOf(full, last - i), resultOf(full, last - i) === null)), parameters: [], can_build: true };
  }
  if (rest === 'build') {
    const mode = qp.get('mode');
    const running = resultOf(full, n) === null;
    const stages = { source: 'graph_view', stages: STAGES.map((s, i) => stage(String(i + 1), s, running && i === STAGES.length - 1 ? (full === WAIT ? 'paused' : 'running') : 'success')) };
    if (mode === 'tests') return { tests: { passed: 1500, failed: 500, skipped: 3, failures_loaded: true, failures: Array.from({ length: 500 }, (_, i) => ({ class_name: 'shop.cart.Case' + (i % 40), name: 'case ' + i, status: 'FAILED', error: 'expected ' + i + ' but was ' + (i + 1) })) } };
    if (mode === 'extras') return { changes: Array.from({ length: 12 }, (_, i) => ({ commit: 'c0ffee' + i, message: 'Change ' + i, author: 'Dana' })), artifacts: Array.from({ length: 40 }, (_, i) => ({ file_name: 'app-' + i + '.jar', relative_path: 'build/app-' + i + '.jar' })) };
    if (mode === 'stages') return { stages };
    const detail = { ...sum(n, resultOf(full, n), running), display_name: '#' + n, estimated_duration_ms: 300_000, causes: ['Started by user Dana'], parameters: [{ name: 'ENV', value: 'dev', secret: false }], revision: 'abc1234def', branch: 'refs/remotes/origin/main', changes: [], artifacts: [], extras_loaded: false };
    return { detail, stages, tests: full === MAIN ? { passed: 1500, failed: 500, skipped: 3, failures: [], failures_loaded: false } : null };
  }
  if (rest === 'history') {
    const last = lastOf(full);
    const offset = Number(qp.get('offset') ?? 0);
    const limit = Number(qp.get('limit') ?? 30);
    const nums = Array.from({ length: last }, (_, i) => last - i).filter((x) => !qp.get('q') || String(x).includes(qp.get('q')!));
    const rows = nums.slice(offset, offset + limit).map((x) => facts(full, x));
    return { rows, total: nums.length, ...(offset + limit < nums.length ? { next_offset: offset + limit } : {}), more_in_jenkins: false, summary: { builds: Math.min(last, 50), finished: 50, succeeded: 43, success_rate: 0.86, median_duration_ms: 240_000, failing_stage: { name: 'Package', failures: 7, of_failures: 7 }, durations: rows.slice(0, 50).map((r) => ({ number: r.number, result: r.result, duration_ms: r.duration_ms })) } };
  }
  if (rest === 'log/outline') {
    const grow = full === RUN ? (w.grow += 400) : 0;
    return { job: full, number: n, ...outline(full, grow) };
  }
  if (rest === 'log/blocks') return blocks(Number(qp.get('stage')), Number(qp.get('offset') ?? 0), Number(qp.get('limit') ?? 500), outline(full, w.grow).lines);
  if (rest === 'log/block') {
    const id = Number(qp.get('block'));
    const l0 = ((Math.floor(id / 10_000) - 1) * Math.floor(LOG_LINES / STAGES.length)) + (id % 10_000) * 100;
    return { block: { id, lines: [l0, l0 + 100] }, formatted: true, parts: [{ kind: 'plain', lines: [l0, l0 + 100] }] };
  }
  if (rest === 'log/lines') {
    const from = Number(qp.get('from'));
    const count = Number(qp.get('count') ?? 500);
    return { from, lines: Array.from({ length: Math.max(0, Math.min(count, LOG_LINES - from)) }, (_, i) => ({ text: 'line ' + (from + i) + ' of the build output' })), total: LOG_LINES, complete: true };
  }
  if (rest === 'log/filter') return { total: 0, hits: [], blocks: [], offset: 0, complete: true };
  if (rest === 'input') return { job: WAIT, number: 12, as_user: 'otto', environment: 'dev', prod_pattern: '', inputs: [{ id: 'ok1', message: 'Deploy to staging?', proceed_text: 'Deploy', parameters: [], stage: 'Smoke', production: false, fillable: true, jenkins_url: 'https://ci.example.com/job/x/12/input/' }] };
  if (rest === 'facts/fill') return { state: 'done', jobs_total: 440, jobs_done: 440, builds_added: 0 };
  return undefined;
}

async function standIn(ctx: BrowserContext): Promise<World> {
  const w: World = { reqs: [], inflight: 0, cold: new Set(), grow: 0, waitingAnswered: false };
  await ctx.route('**/api/v1/jenkins/**', async (route: Route) => {
    const url = new URL(route.request().url());
    const p = url.pathname.replace(/^.*\/api\/v1/, '');
    const r: Req = { path: route.request().method() + ' ' + p.replace('/jenkins/controllers/c1', '') + url.search, start: Date.now(), end: 0 };
    w.reqs.push(r);
    w.inflight++;
    let status = 200;
    let json: unknown;
    if (p === '/jenkins/controllers') json = [C];
    else if (p === '/jenkins/pins') json = [];
    else if (p === '/jenkins/search') json = { rows: Array.from({ length: 50 }, (_, i) => ({ ...facts(MAIN, BUILDS - i), controller_name: 'ci-dev', matched: ['version'] })), total: 50, jobs_searched: 440 };
    else {
      const m = /^\/jenkins\/controllers\/c1\/(.*)$/.exec(p);
      json = m ? answer(w, m[1], url.searchParams) : undefined;
      if (json === undefined) status = 404;
      if (m) await new Promise((res) => setTimeout(res, latency(w, m[1], url.searchParams)));
    }
    if (p === '/jenkins/pins') await new Promise((res) => setTimeout(res, 250));
    w.inflight--;
    r.end = Date.now();
    await route.fulfill(status === 200 ? { json } : { status, json: { message: 'not in the stand-in' } });
  });
  // Other providers on the CI page: none.
  await ctx.route('**/api/v1/argocd/**', (route) => route.fulfill({ json: [] }));
  await ctx.route('**/api/v1/github/connections**', (route) => route.fulfill({ json: [] }));
  await ctx.addInitScript(() => {
    const g = window as unknown as { __t0: number; __lt: { s: number; d: number }[] };
    g.__lt = [];
    const stamp = () => (g.__t0 = performance.timeOrigin + performance.now());
    addEventListener('pointerdown', stamp, true);
    addEventListener('keydown', stamp, true);
    try {
      new PerformanceObserver((l) => {
        for (const e of l.getEntries()) g.__lt.push({ s: performance.timeOrigin + e.startTime, d: e.duration });
      }).observe({ type: 'longtask', buffered: true });
    } catch { /* no longtask support */ }
    localStorage.setItem('otto.lastSelection.jenkins.controller', 'c1');
  });
  return w;
}

interface Row { action: string; first: number; settled: number; requests: number; waves: number; longest: number; detail: string }
const rows: Row[] = [];

/** Run one action and record it. `ready`: a selector (or a predicate in the page) for the first useful content. */
async function measure(...args: Parameters<typeof measureOnce>): Promise<Row | void> {
  return measureOnce(...args).catch((e) => void rows.push({ action: args[2] + ': not measured (' + String(e).split('\n')[0].slice(0, 70) + ')', first: 0, settled: 0, requests: 0, waves: 0, longest: 0, detail: '' }));
}

async function measureOnce(page: Page, w: World, action: string, trigger: () => Promise<unknown>, ready: string | ((sel: string) => boolean), opts: { nav?: boolean; quietMs?: number; maxMs?: number } = {}): Promise<Row> {
  const mark = w.reqs.length;
  await page.evaluate(() => { (window as unknown as { __lt: unknown[] }).__lt = []; }).catch(() => {});
  const nodeStart = Date.now();
  await trigger();
  const sel = typeof ready === 'string' ? ready : '';
  const fn = typeof ready === 'string' ? undefined : ready;
  const shown = await page.waitForFunction(
    ([s, f]) => ((f ? new Function('return (' + f + ')')()(s) : !!document.querySelector(s)) ? performance.timeOrigin + performance.now() : false),
    [sel, fn ? fn.toString() : ''] as const,
    { polling: 'raf', timeout: 60_000 },
  );
  const shownAt = (await shown.jsonValue()) as number;
  const t0 = opts.nav ? await page.evaluate(() => performance.timeOrigin) : ((await page.evaluate(() => (window as unknown as { __t0?: number }).__t0)) ?? nodeStart);
  // Settled: no request in flight and none started for quietMs.
  const quiet = opts.quietMs ?? 800;
  const until = Date.now() + (opts.maxMs ?? 12_000);
  let last = Math.max(shownAt, ...w.reqs.slice(mark).map((r) => r.end || Date.now()));
  while (Date.now() < until) {
    await page.waitForTimeout(100); // ui-guards: allow (sampling the network until it is quiet)
    const mine = w.reqs.slice(mark);
    last = Math.max(shownAt, ...mine.map((r) => r.end || Date.now()), ...mine.map((r) => r.start));
    if (w.inflight === 0 && Date.now() - last >= quiet) break;
  }
  const mine = w.reqs.slice(mark).filter((r) => r.end && r.end <= last + 1);
  const wave = new Map<Req, number>();
  for (const r of [...mine].sort((a, b) => a.start - b.start)) wave.set(r, 1 + Math.max(0, ...mine.filter((q) => q.end <= r.start + 2).map((q) => wave.get(q) ?? 0)));
  const lt = (await page.evaluate(() => (window as unknown as { __lt: { s: number; d: number }[] }).__lt)) ?? [];
  const row: Row = {
    action,
    first: Math.round(shownAt - t0),
    settled: Math.round(Math.max(shownAt, last) - t0),
    requests: mine.length,
    waves: Math.max(0, ...wave.values()),
    longest: Math.round(Math.max(0, ...lt.filter((e) => e.s >= t0 - 5).map((e) => e.d))),
    detail: [...mine].sort((a, b) => a.start - b.start).map((r) => 'w' + wave.get(r) + ' ' + r.path.replace(/^GET /, '').slice(0, 90) + ' +' + (r.start - Math.round(t0)) + '..' + (r.end - Math.round(t0))).join('\n    '),
  };
  rows.push(row);
  return row;
}

/** Requests sent while the page sits idle for `ms` (steady traffic). */
async function idle(page: Page, w: World, action: string, ms: number): Promise<void> {
  const mark = w.reqs.length;
  await page.waitForTimeout(ms); // ui-guards: allow (counting what an idle page sends)
  const mine = w.reqs.slice(mark);
  const kinds = new Map<string, number>();
  for (const r of mine) {
    const k = r.path.split('?')[0].replace(/^GET /, '');
    kinds.set(k, (kinds.get(k) ?? 0) + 1);
  }
  rows.push({ action: action + ' (' + ms / 1000 + ' s idle)', first: 0, settled: 0, requests: mine.length, waves: 0, longest: 0, detail: [...kinds].map(([k, n]) => k + ' ×' + n).join(', ') });
}

const buildShown = (n: number) => '[data-testid="jk-build"][data-number="' + n + '"]';
const logShown = '[data-testid="jk-loglist"] [data-testid="jk-log-stage-row"], [data-testid="jk-loglist"] [data-testid="jk-log-block-row"]';

function report(): void {
  const head = '| action | first content ms | settled ms | requests | waves | longest task ms |\n|---|---|---|---|---|---|\n';
  const body = rows.map((r) => '| ' + r.action + ' | ' + r.first + ' | ' + r.settled + ' | ' + r.requests + ' | ' + r.waves + ' | ' + r.longest + ' |').join('\n');
  const details = rows.map((r) => '- ' + r.action + ':\n    ' + (r.detail || '(none)')).join('\n');
  const text = head + body + '\n\n' + details + '\n';
  const out = process.env.OTTO_JENKINS_MAP_OUT ?? 'test-results/jenkins-perf-map.md';
  mkdirSync(dirname(out), { recursive: true });
  writeFileSync(out, text);
  console.log(text);
}

test('the Jenkins page, every action, against a slow realistic controller', async ({ browser }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'Chromium (long tasks)');
  const use = info.project.use;
  const ctx = await browser.newContext({ baseURL: use.baseURL, storageState: use.storageState, viewport: { width: 1440, height: 900 } });
  const w = await standIn(ctx);
  let page = await ctx.newPage();
  try {
  page.setDefaultTimeout(20_000);
  const tab = (name: RegExp) => () => page.getByRole('tab', { name }).click();
  /** Open the job's folder in the tree (no request: the root read brought its jobs). */
  const reveal = async (full: string) => {
    const row = page.getByTestId('jk-job-' + full);
    const folderRow = page.getByTestId('jk-job-' + full.split('/')[0]);
    if (await row.count()) return;
    // The tree is virtualized: from the top, scroll until the job (or its closed folder) is rendered.
    await page.getByRole('tree').hover();
    await page.mouse.wheel(0, -100_000);
    for (let i = 0; i < 80 && !(await row.count()); i++) {
      if (await folderRow.count()) {
        await folderRow.click();
        if (await row.count()) break;
      }
      await page.mouse.wheel(0, 300);
    }
    await expect(row).toBeVisible();
  };

  // Cold: nothing kept; the landing rule picks the job waiting for input.
  await ctx.addInitScript(() => localStorage.setItem('otto.lastSelection.jenkins.job.c1', 'team-00/svc-00'));
  await measure(page, w, 'open the CI page cold', () => page.goto('/#/ci'), '[data-testid^="jk-job-team-00"]', { nav: true });
  await measure(page, w, '… cold: its build and log shown', async () => {}, '[data-testid="jk-build"]', { nav: true });
  // A known job (not the waiting one).
  await reveal(MAIN);
  await measure(page, w, 'pick a job (first time)', () => page.getByTestId('jk-job-' + MAIN).click(), buildShown(BUILDS));
  await expect(page.locator(logShown).first()).toBeVisible({ timeout: 30_000 });
  await measure(page, w, 'tab: Tests (500 failures)', tab(/^Tests/), '[data-testid="jk-tests"] .fail');
  await measure(page, w, 'tab: Artefacts', tab(/^Artefacts/), '[data-testid="jk-artefacts"] li, [data-testid="jk-artefacts"] a');
  await measure(page, w, 'tab: Changes', tab(/^Changes/), '[data-testid="jk-changes"] li');
  await measure(page, w, 'tab: History (320 builds)', tab(/^History/), '[data-testid^="jk-history-row-"]');
  await measure(page, w, 'pick a build (History row)', () => page.getByTestId('jk-history-row-' + (BUILDS - 2)).click(), buildShown(BUILDS - 2));
  await measure(page, w, 'tab: Log', tab(/^Log/), logShown);
  const envTab = page.getByRole('tab', { name: /^Environments/ });
  if (await envTab.count()) await measure(page, w, 'tab: Environments', () => envTab.click(), '[data-testid="jk-env"]');
  await reveal(OTHER);
  await measure(page, w, 'switch to another job', () => page.getByTestId('jk-job-' + OTHER).click(), buildShown(12));
  await reveal(MAIN);
  await measure(page, w, 'come back to the first job', () => page.getByTestId('jk-job-' + MAIN).click(), buildShown(BUILDS));
  await measure(page, w, 'Find builds (filter + Tab)', async () => {
    await page.getByTestId('jk-filter').fill('1.0.3');
    await page.getByTestId('jk-filter').press('Tab');
  }, '#fb-hits li').catch((e) => rows.push({ action: 'Find builds: not measured (' + String(e).slice(0, 60) + ')', first: 0, settled: 0, requests: 0, waves: 0, longest: 0, detail: '' }));
  await page.keyboard.press('Escape');
  await page.getByTestId('jk-filter').fill('');
  await measure(page, w, 'switch module and come back', async () => {
    await page.evaluate(() => (location.hash = '#/home'));
    await expect(page.getByTestId('jenkins-console')).toHaveCount(0);
    await page.evaluate(() => {
      (window as unknown as { __t0: number }).__t0 = performance.timeOrigin + performance.now();
      location.hash = '#/ci';
    });
  }, buildShown(BUILDS));
  await measure(page, w, 'reload the window on a build', () => page.reload(), buildShown(BUILDS), { nav: true });
  await measure(page, w, '… reload: log shown', async () => {}, logShown, { nav: true });
  // Restart: a new window, what was kept persists.
  await page.close();
  w.cold.clear();
  page = await ctx.newPage();
  page.setDefaultTimeout(20_000);
  await measure(page, w, 'open it again (app restart, daemon cold)', () => page.goto('/#/ci'), buildShown(BUILDS), { nav: true });

  // A build waiting for input: the approval dialog, then idle traffic.
  await reveal(WAIT);
  await measure(page, w, 'open the paused build', () => page.getByTestId('jk-job-' + WAIT).click(), buildShown(12));
  await measure(page, w, 'open the approval dialog', () => page.getByTestId('jk-review-input').click(), '[role="dialog"]');
  await page.keyboard.press('Escape');
  await idle(page, w, 'paused build, visible', 20_000);
  // A running build: its log grows on every outline read.
  await reveal(RUN);
  await measure(page, w, 'open a running build', () => page.getByTestId('jk-job-' + RUN).click(), buildShown(12), { maxMs: 3000 });
  await idle(page, w, 'running build, visible', 10_000);
  await page.evaluate(() => {
    Object.defineProperty(document, 'visibilityState', { value: 'hidden', configurable: true });
    document.dispatchEvent(new Event('visibilitychange'));
  });
  await idle(page, w, 'running build, window hidden', 10_000);
  await page.close();

  // Phone: cold, then a job.
  const phone = await browser.newContext({ baseURL: use.baseURL, storageState: use.storageState, viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true });
  const pw = await standIn(phone);
  page = await phone.newPage();
  page.setDefaultTimeout(20_000);
  await measure(page, pw, 'phone: open the CI page cold', () => page.goto('/#/ci'), '[data-testid^="jk-job-team-00"]', { nav: true });
  await reveal(MAIN);
  await measure(page, pw, 'phone: pick a job', () => page.getByTestId('jk-job-' + MAIN).click(), buildShown(BUILDS));
  await phone.close();
  } finally {
    report();
    await ctx.close();
  }
});
