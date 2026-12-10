import { test, expect, type Page, type Route } from '@playwright/test';
import { mkdirSync } from 'node:fs';
import { join } from 'node:path';
import { openPage } from './helpers';

// ─────────────────────────────────────────────────────────────────────────────
// Jenkins page against a stand-in controller: every /jenkins/** call is
// answered here (page.route), so this runs without the sandbox (CI too).
// What real data a sandbox rarely has: the same test case failing in two
// matrix cells and a commit listed twice (keys), a matrix stage nested two
// levels down, a URL-encoded branch name, a Stage-View-only controller, a
// refresh that fails while a build runs, a job four levels deep, the
// Controllers dialog saving under an open build, a controller switch with
// Diagnose open, a hand-off from another module, and a parameter kind Otto
// cannot fill.
// ─────────────────────────────────────────────────────────────────────────────

test.describe.configure({ timeout: 90_000 });
const SHOTS = process.env.OTTO_E2E_SHOTS ?? '';

/** Light and dark pictures, at the current size, when OTTO_E2E_SHOTS is set. */
async function shot(page: Page, name: string): Promise<void> {
  if (!SHOTS) return;
  mkdirSync(SHOTS, { recursive: true });
  for (const scheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: scheme });
    await page.screenshot({ path: join(SHOTS, name + '-' + scheme + '.png'), animations: 'disabled' });
  }
  await page.emulateMedia({ colorScheme: 'light' });
}

const NOW = Date.now();
const ctl = (id: string, name: string, environment: string) => ({
  id, name, url: 'https://' + id + '.example.com/', username: 'otto', has_token: true, environment,
  allow_private: false, created_at: '2026-11-28T00:00:00Z', updated_at: '2026-11-28T00:00:00Z',
});
const CONTROLLERS = [ctl('c1', 'ci-dev', 'dev'), ctl('c2', 'ci-prod', 'prod')];
const sum = (number: number, result: string | null, building = false, ago = 0) => ({ number, result, building, timestamp: NOW - ago, duration_ms: 4000 });
const job = (full: string, kind: string, extra: Record<string, unknown> = {}) => ({ name: full.split('/').pop(), full_name: full, kind, class: kind, ...extra });
const stage = (id: string, name: string, status: string, children: unknown[] = []) => ({ id, name, status, start_ms: 0, duration_ms: 1200, children });

/** What the stand-in controller holds; tests flip its switches. */
interface World {
  failBuild: boolean;
  runFinished: boolean;
  calls: string[];
  posts: { path: string; body: unknown }[];
}

function tree(folder: string | null): unknown[] {
  if (folder === 'team/svc') return [job('team/svc/main', 'pipeline', { last_build: sum(4, 'SUCCESS', false, 90_000) }), job('team/svc/feature%2Fx', 'pipeline', { last_build: sum(2, 'SUCCESS', false, 80_000) })];
  if (folder === 'org/team') return [job('org/team/repo', 'multibranch', { children: [job('org/team/repo/main', 'pipeline', { last_build: sum(1, 'SUCCESS', false, 70_000) })] })];
  // The default read: two levels (org/team's own jobs are not read).
  return [
    job('team', 'folder', { children: [
      job('team/app', 'pipeline', { last_build: sum(7, 'FAILURE', false, 1000) }),
      job('team/legacy', 'pipeline', { last_build: sum(2, 'SUCCESS', false, 50_000) }),
      job('team/run', 'pipeline', { last_build: sum(3, 'SUCCESS', false, 60_000) }),
      job('team/svc', 'multibranch'),
    ] }),
    job('org', 'folder', { children: [job('org/team', 'folder')] }),
  ];
}

function buildView(w: World, full: string, n: number): unknown {
  const detail = (s: ReturnType<typeof sum>, extra: Record<string, unknown> = {}) => ({
    ...s, display_name: '#' + n, estimated_duration_ms: 60_000, causes: ['Started by user otto'], parameters: [{ name: 'GREETING', value: '[redacted]', secret: false }],
    revision: 'abc1234def', branch: 'refs/remotes/origin/main', changes: [], artifacts: [], ...extra,
  });
  if (full === 'team/app') {
    return {
      detail: detail(sum(7, 'FAILURE'), { changes: [
        { commit: 'abc1234def', message: 'Fix the divide', author: 'Dana' },
        { commit: 'abc1234def', message: 'Fix the divide', author: 'Dana' },
      ] }),
      stages: { source: 'graph_view', stages: [
        stage('1', 'Checkout', 'success'),
        stage('2', 'Matrix', 'failed', [
          stage('3', 'OS=linux', 'failed', [stage('4', 'Build', 'failed')]),
          stage('5', 'OS=mac', 'success', [stage('6', 'Build', 'success')]),
        ]),
      ] },
      tests: { passed: 10, failed: 2, skipped: 0, failures: [
        { class_name: 'app.Math', name: 'divides', status: 'FAILED', error: 'expected 2 but was 3 (linux)' },
        { class_name: 'app.Math', name: 'divides', status: 'FAILED', error: 'expected 2 but was 3 (mac)' },
      ] },
    };
  }
  if (full === 'team/legacy') return { detail: detail(sum(n, 'SUCCESS')), stages: { source: 'stage_view', stages: [stage('a', 'Build', 'success'), stage('b', 'Test', 'success')] }, tests: null };
  if (full === 'team/run') return { detail: detail(sum(3, null, true)), stages: { source: 'graph_view', stages: [stage('r1', 'Build', 'running')] }, tests: null };
  if (full === 'org/team/repo/main') {
    return { detail: detail(w.runFinished ? sum(1, 'SUCCESS') : sum(1, null, true)), stages: { source: 'graph_view', stages: [stage('m1', 'Build', w.runFinished ? 'success' : 'running')] }, tests: null };
  }
  return { detail: detail(sum(n, 'SUCCESS')), stages: { source: 'graph_view', stages: [] }, tests: null };
}

async function standIn(page: Page): Promise<World> {
  const w: World = { failBuild: false, runFinished: false, calls: [], posts: [] };
  await page.route('**/api/v1/jenkins/**', async (route: Route) => {
    const req = route.request();
    const url = new URL(req.url());
    const p = url.pathname.replace(/^.*\/api\/v1/, '');
    const qp = (k: string) => url.searchParams.get(k);
    w.calls.push(req.method() + ' ' + p + url.search);
    if (req.method() !== 'GET') w.posts.push({ path: p, body: req.postDataJSON() });
    const m = /^\/jenkins\/controllers\/([^/]+)(?:\/(.*))?$/.exec(p);
    if (p === '/jenkins/controllers') return route.fulfill({ json: CONTROLLERS });
    if (!m) return route.fulfill({ status: 404, json: { message: 'not here' } });
    const [, id, rest = ''] = m;
    const c = CONTROLLERS.find((x) => x.id === id)!;
    if (!rest && req.method() === 'PATCH') return route.fulfill({ json: c });
    if (rest === 'test') return route.fulfill({ json: { ok: true, latency_ms: 3, message: 'Connected', permissions: { read: 'yes', build: 'yes', replay: 'yes', administer: 'no' }, plugins: { graph_view: 'yes', stage_view: 'yes' } } });
    if (rest === 'jobs') return route.fulfill({ json: tree(qp('folder')) });
    if (rest === 'status') return route.fulfill({ json: { queue: [], agents: { busy_executors: 0, total_executors: 2, agents: [{ name: 'agent-linux', offline: false, temporarily_offline: false, executors: 2, idle: true, labels: ['linux'] }] } } });
    if (rest === 'job') {
      const full = qp('job')!;
      const builds = full === 'team/app' ? [sum(7, 'FAILURE'), sum(6, 'SUCCESS', false, 9000)] : full === 'team/run' ? [sum(3, null, true)] : full === 'org/team/repo/main' ? [w.runFinished ? sum(1, 'SUCCESS') : sum(1, null, true)] : [sum(2, 'SUCCESS'), sum(1, 'SUCCESS', false, 9000)];
      const parameters = full === 'team/legacy' ? [
        { name: 'GREETING', kind: 'string', description: '', default: 'hi' },
        { name: 'BUNDLE', kind: 'FileParameterDefinition', description: 'A file to deploy' },
      ] : [];
      return route.fulfill({ json: { builds, parameters, can_build: true } });
    }
    if (rest === 'build' && req.method() === 'GET') {
      const full = qp('job')!;
      if (w.failBuild && full === 'team/run') return route.fulfill({ status: 502, json: { message: 'Jenkins did not answer in time' } });
      const v = buildView(w, full, Number(qp('number')));
      if (full === 'org/team/repo/main' && !w.runFinished) w.runFinished = true; // the next read: it finished
      return route.fulfill({ json: v });
    }
    if (rest === 'build') return route.fulfill({ json: { queue_id: 9 } });
    if (rest.startsWith('queue/')) return route.fulfill({ json: { id: 9, task: 'x', blocked: false, stuck: false, in_queue_since: NOW, cancelled: false, build_number: 3 } });
    if (rest === 'log') return route.fulfill({ json: { text: '+ make build\nstarted on ' + c.name + '\n', next_offset: 40, more: false, dropped_lines: 0, truncated: false } });
    if (rest === 'stage-log') return route.fulfill({ json: { text: 'stage ' + qp('node') + ' on ' + c.name + '\n', dropped_lines: 0 } });
    if (rest === 'diagnose') {
      return route.fulfill({ json: { job: qp('job'), number: Number(qp('number')), result: 'FAILURE', causes: [], remotes: [], parameters: [], stages: [], log: 'x', log_source: 'console', log_lines_dropped: 0, tests: [], redacted: 0 } });
    }
    return route.fulfill({ status: 404, json: { message: 'not in the stand-in: ' + rest } });
  });
  return w;
}

let errors: string[] = [];
test.beforeEach(async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
  errors = [];
  page.on('pageerror', (e) => errors.push(e.message));
  await page.addInitScript(() => localStorage.setItem('otto.lastSelection.jenkins.controller', 'c1'));
});
test.afterEach(() => {
  expect(errors, errors.join('\n')).toEqual([]);
});

test('a matrix build: duplicate test cases and commits render, the nested failing cell is drawn and selected', async ({ page }) => {
  const w = await standIn(page);
  // The 0.7.1-rc.1 route still lands: the hash becomes #/ci.
  await openPage(page, 'jenkins');
  await expect(page).toHaveURL(/#\/ci$/);
  const build = page.getByTestId('jk-build');
  await expect(build).toHaveAttribute('data-number', '7', { timeout: 20_000 });
  // The page title is CI; the controller is the connection switcher beside it.
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('CI/CD');
  await expect(page.getByTestId('jk-controller')).toContainText('ci-dev');
  // Two levels down: Matrix › OS=linux › Build has its own box, and the log landed on it.
  await expect(page.locator('[data-testid="jk-stage"][data-stage="Build"]')).toHaveCount(2);
  await expect(page.locator('[data-testid="jk-stage"][data-stage="Build"][aria-pressed="true"]')).toHaveAttribute('data-status', 'failed');
  await expect(page.getByTestId('jk-log-stage')).toHaveText('This stage: OS=linux › Build');
  await expect(page.getByTestId('jk-log-stage')).toHaveAttribute('title', 'Matrix › OS=linux › Build');
  await expect(page.getByTestId('jk-log')).toContainText('stage 4 on ci-dev');
  await shot(page, 'mock-matrix-stage');
  await page.getByRole('tab', { name: /Tests/ }).click();
  await expect(page.getByTestId('jk-tests').locator('.fail')).toHaveCount(2);
  await expect(page.getByTestId('jk-tests')).toContainText('(linux)');
  await expect(page.getByTestId('jk-tests')).toContainText('(mac)');
  await shot(page, 'mock-matrix-tests');
  await page.getByRole('tab', { name: /Changes/ }).click();
  await expect(page.getByTestId('jk-changes').locator('li')).toHaveCount(2);
  // Opening a build never asks Jenkins' Replay page (the dialog does).
  expect(w.calls.filter((c) => c.includes('replay/preview'))).toEqual([]);
});

test('a branch name shows decoded and filters by its real name', async ({ page }) => {
  await standIn(page);
  await openPage(page, 'ci');
  await expect(page.getByTestId('jk-build')).toBeVisible({ timeout: 20_000 });
  await page.getByTestId('jk-job-team/svc').click();
  const row = page.getByTestId('jk-job-team/svc/feature%2Fx');
  await expect(row).toContainText('feature/x');
  await expect(row).not.toContainText('%2F');
  await page.getByRole('textbox', { name: 'Filter jobs' }).fill('feature/x');
  await expect(row).toBeVisible();
  await expect(page.getByTestId('jk-job-team/legacy')).toBeHidden();
});

test('Stage View only: plain stage boxes, no per-stage switch, and why', async ({ page }) => {
  await standIn(page);
  await openPage(page, 'ci');
  await expect(page.getByTestId('jk-build')).toBeVisible({ timeout: 20_000 });
  await page.getByTestId('jk-job-team/legacy').click();
  await expect(page.getByTestId('jk-build')).toHaveAttribute('data-number', '2');
  const boxes = page.getByTestId('jk-stage');
  await expect(boxes).toHaveCount(2);
  await expect(page.locator('button[data-testid="jk-stage"]')).toHaveCount(0);
  await expect(page.getByTestId('jk-log-stage')).toHaveCount(0);
  await expect(page.getByTestId('jk-log-whole-only')).toContainText('Pipeline Graph View');
  await shot(page, 'mock-stage-view-only');
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(page.getByTestId('jk-log-whole-only')).toBeVisible();
  await shot(page, 'mock-phone-stage-view-only');
});

test('a failed refresh of a running build keeps its view, says reconnecting, and recovers', async ({ page }) => {
  const w = await standIn(page);
  await openPage(page, 'ci');
  await expect(page.getByTestId('jk-build')).toBeVisible({ timeout: 20_000 });
  await page.getByTestId('jk-job-team/run').click();
  const build = page.getByTestId('jk-build');
  await expect(build).toHaveAttribute('data-number', '3');
  w.failBuild = true;
  await expect(page.getByTestId('jk-reconnecting')).toBeVisible({ timeout: 10_000 });
  await expect(build).toBeVisible();
  await expect(page.getByTestId('jk-stages')).toBeVisible();
  await shot(page, 'mock-reconnecting');
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(page.getByTestId('jk-reconnecting')).toBeVisible();
  await shot(page, 'mock-phone-reconnecting');
  // Still polling (backing off): the next answer clears it.
  w.failBuild = false;
  await expect(page.getByTestId('jk-reconnecting')).toBeHidden({ timeout: 20_000 });
  await expect(build).toBeVisible();
});

test('a job four levels deep keeps its row and Build after its build finishes', async ({ page }) => {
  const w = await standIn(page);
  await openPage(page, 'ci');
  await expect(page.getByTestId('jk-build')).toBeVisible({ timeout: 20_000 });
  await page.getByTestId('jk-job-org').click();
  await page.getByTestId('jk-job-org/team').click();
  await page.getByTestId('jk-job-org/team/repo').click();
  await page.getByTestId('jk-job-org/team/repo/main').click();
  const build = page.getByTestId('jk-build');
  await expect(build).toHaveAttribute('data-number', '1');
  // The first read said running; the next says it finished, so the tree is read again (two levels).
  await expect(build).toHaveAttribute('data-result', 'succeeded', { timeout: 15_000 });
  await expect.poll(() => w.calls.filter((c) => c === 'GET /jenkins/controllers/c1/jobs').length, { timeout: 10_000 }).toBeGreaterThan(1);
  await expect(page.getByTestId('jk-job-org/team/repo/main')).toBeVisible();
  await expect(page.getByTestId('jk-build-btn')).toBeVisible();
});

test('saving in the Controllers dialog keeps the open build', async ({ page }) => {
  const w = await standIn(page);
  await openPage(page, 'ci');
  await expect(page.getByTestId('jk-build')).toHaveAttribute('data-number', '7', { timeout: 20_000 });
  await page.getByTestId('jk-job-team/legacy').click();
  await expect(page.getByTestId('jk-build')).toHaveAttribute('data-number', '2');
  await page.getByRole('button', { name: 'More actions' }).click();
  await page.getByRole('menuitem', { name: 'Connections…' }).click();
  const dlg = page.getByTestId('jenkins-controllers');
  await dlg.getByRole('button', { name: 'Edit ci-dev' }).click();
  await page.getByTestId('jenkins-save').click();
  await expect.poll(() => w.posts.some((x) => x.path === '/jenkins/controllers/c1')).toBe(true);
  // The dialog re-read the list; the console did not start over (one tree read).
  await expect.poll(() => w.calls.filter((c) => c === 'GET /jenkins/controllers').length).toBeGreaterThan(1);
  await page.waitForLoadState('networkidle');
  expect(w.calls.filter((c) => c === 'GET /jenkins/controllers/c1/jobs')).toHaveLength(1);
  await page.keyboard.press('Escape');
  await expect(page.getByTestId('jk-job-team/legacy')).toHaveClass(/selected/);
  await expect(page.getByTestId('jk-build')).toHaveAttribute('data-number', '2');
});

test('a controller switch closes Diagnose; a hand-off for another controller opens its build; a later switch lands', async ({ page }) => {
  // Wide enough for Diagnose to sit beside the build (narrower, it is a sheet over the header).
  await page.setViewportSize({ width: 1800, height: 1000 });
  const w = await standIn(page);
  await openPage(page, 'ci');
  await expect(page.getByTestId('jk-build')).toHaveAttribute('data-number', '7', { timeout: 20_000 });
  await page.getByTestId('jk-diagnose-btn').click();
  await expect(page.getByTestId('jk-diagnose')).toBeVisible();
  await page.getByTestId('jk-controller').click();
  await page.getByRole('menuitemcheckbox', { name: /ci-prod/ }).click();
  await expect(page.getByTestId('jk-controller')).toContainText('ci-prod');
  await expect(page.getByTestId('jk-build')).toHaveAttribute('data-number', '7', { timeout: 20_000 });
  await expect(page.getByTestId('jk-diagnose')).toBeHidden();
  expect(w.calls.filter((c) => c.startsWith('GET /jenkins/controllers/c2/diagnose'))).toEqual([]);
  // Another module (the IDE's Replay) hands over a build of c1 while c2 shows.
  await page.evaluate(async (path) => {
    // The app's own module instance (Vite serves it by path).
    const m = (await import(/* @vite-ignore */ path)) as { jenkinsOpen: { open: (r: object) => void } };
    m.jenkinsOpen.open({ controller: 'c1', job: 'team/legacy', number: 1 });
  }, '/src/lib/jenkins/jenkinsOpen.svelte.ts');
  await expect(page.getByTestId('jk-controller')).toContainText('ci-dev');
  await expect(page.getByTestId('jk-job-team/legacy')).toHaveClass(/selected/, { timeout: 15_000 });
  await expect(page.getByTestId('jk-build')).toHaveAttribute('data-number', '1');
  // A later switch lands as usual (not on "Pick a job").
  await page.getByTestId('jk-controller').click();
  await page.getByRole('menuitemcheckbox', { name: /ci-prod/ }).click();
  await expect(page.getByTestId('jk-build')).toHaveAttribute('data-number', '7', { timeout: 20_000 });
});

test('the CI page: the switcher names each connection’s provider, Add connection shows it, a phone pushes the list', async ({ page }) => {
  await standIn(page);
  await openPage(page, 'ci');
  await expect(page.getByTestId('jk-build')).toHaveAttribute('data-number', '7', { timeout: 20_000 });
  await shot(page, 'ci-page');
  await page.getByTestId('jk-controller').click();
  await expect(page.getByRole('menuitemcheckbox', { name: /ci-prod/ })).toContainText('ci-prod · prod');
  await expect(page.getByRole('menuitemcheckbox', { name: /ci-prod/ })).toContainText('Jenkins');
  await expect(page.getByRole('menuitemcheckbox', { name: /ci-dev/ })).toContainText('Jenkins');
  await shot(page, 'ci-switcher');
  await page.getByRole('menuitem', { name: 'Add connection…' }).click();
  const dlg = page.getByRole('dialog', { name: 'Add connection' });
  await expect(dlg.getByTestId('ci-provider')).toHaveText('Jenkins');
  await shot(page, 'ci-add-connection');
  await page.keyboard.press('Escape');
  await expect(dlg).toBeHidden();
  // A phone: the Jobs list is the page (its header names it), then a job's build.
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(page.getByRole('heading', { level: 1, name: 'Jobs' })).toBeVisible();
  await shot(page, 'ci-phone');
  await page.getByTestId('jk-job-team/app').click();
  await expect(page.getByTestId('jk-build')).toBeVisible();
  await shot(page, 'ci-phone-build');
});

test('no connection yet: the CI empty state offers Add connection', async ({ page }) => {
  await standIn(page);
  await page.route('**/api/v1/jenkins/controllers', (route) => route.fulfill({ json: [] }));
  await openPage(page, 'ci');
  await expect(page.getByText('No CI connection yet')).toBeVisible({ timeout: 20_000 });
  await shot(page, 'ci-empty');
  await page.getByRole('button', { name: 'Add connection' }).click();
  await expect(page.getByRole('dialog', { name: 'Add connection' }).getByTestId('ci-provider')).toHaveText('Jenkins');
});

test('a parameter kind Otto cannot fill is shown, not sent; Cancel on the confirmation keeps the form', async ({ page }) => {
  const w = await standIn(page);
  await openPage(page, 'ci');
  await expect(page.getByTestId('jk-build')).toBeVisible({ timeout: 20_000 });
  await page.getByTestId('jk-job-team/legacy').click();
  await page.getByTestId('jk-build-btn').click();
  const form = page.getByTestId('jk-params');
  await expect(form.locator('[data-param-unknown="BUNDLE"]')).toContainText('Jenkins uses its default');
  await shot(page, 'mock-params-unknown-kind');
  await form.locator('[data-param="GREETING"]').fill('hello there');
  await page.getByTestId('jk-params-build').click();
  await page.getByRole('dialog', { name: 'Build?' }).getByRole('button', { name: 'Cancel' }).click();
  await expect(form.locator('[data-param="GREETING"]')).toHaveValue('hello there');
  await page.getByTestId('jk-params-build').click();
  await page.getByRole('dialog', { name: 'Build?' }).getByRole('button', { name: 'Build', exact: true }).click();
  await expect(form).toBeHidden();
  const sent = w.posts.find((x) => x.path === '/jenkins/controllers/c1/build');
  expect(sent?.body).toEqual({ job: 'team/legacy', parameters: { GREETING: 'hello there' }, confirm_name: 'team/legacy' });
});
