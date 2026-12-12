import { test, expect, type Page, type Route } from '@playwright/test';
import { mkdirSync } from 'node:fs';
import { join } from 'node:path';
import { openPage, expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';

// ─────────────────────────────────────────────────────────────────────────────
// GitHub Actions on the CI/CD page against a stand-in daemon: every /gha/**
// call is answered here (page.route; docs/contracts/api.md "GitHub Actions"),
// Jenkins and Argo CD have no connection. One connection (owner acme, repos
// shop and gateway); a Deploy run of shop waits for a production approval
// after a build job and a two-job test matrix (one cell failed); its deploy
// job has not run, so GitHub has no log for it yet. Covers: the cold-start
// landing on Waiting for approval, the jobs graph (needs order, matrix
// group, steps), a job's structured log (fold, find), the approval dialog
// (facts, production typed gate, the exact request), and kept state after a
// page switch and a reload.
// ─────────────────────────────────────────────────────────────────────────────

test.describe.configure({ timeout: 90_000 });
const SHOTS = process.env.OTTO_E2E_SHOTS ?? '';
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
const iso = (ago: number) => new Date(NOW - ago).toISOString();
const CONN = { id: 'g1', name: 'acme', account_id: 'a1', account_label: 'acme', account_login: 'dev-otto', repos: ['acme/shop', 'acme/gateway'], prod_pattern: 'prod', created_at: iso(9e6), updated_at: iso(9e6) };
const summary = (id: number, workflow_id: number, name: string, status: string, conclusion?: string) => ({
  id, repo: 'acme/shop', workflow_id, name, display_title: 'Ship the cart fix', run_number: id - 800, run_attempt: 1, event: 'push', status, conclusion,
  head_branch: 'main', head_sha: 'abc1234def5678', actor: { login: 'dev-a' }, created_at: iso((1000 - id) * 1000), run_started_at: iso((1000 - id) * 1000), updated_at: iso(1000), html_url: 'https://github.com/acme/shop/actions/runs/' + id,
});
const WAITING = summary(901, 12, 'Deploy', 'waiting');
const CI = summary(900, 11, 'CI', 'completed', 'success');
const step = (number: number, name: string, conclusion = 'success') => ({ number, name, status: 'completed', conclusion, duration_ms: 1000 * number });
const ghJob = (id: number, name: string, node: string, conclusion: string | null, steps: unknown[]) => ({
  id, name, node, status: conclusion ? 'completed' : 'waiting', conclusion: conclusion ?? undefined, duration_ms: conclusion ? 30_000 : undefined, labels: ['ubuntu-latest'],
  html_url: 'https://github.com/acme/shop/actions/runs/901/job/' + id, run_attempt: 1, steps, log: conclusion ? 'available' : 'pending',
});
const JOBS = [
  ghJob(5001, 'build', 'build', 'success', [step(1, 'Set up job'), step(2, 'Run make build')]),
  ghJob(5002, 'test (linux)', 'test', 'failure', [step(1, 'Set up job'), step(2, 'Run make test', 'failure')]),
  ghJob(5003, 'test (mac)', 'test', 'success', [step(1, 'Set up job'), step(2, 'Run make test')]),
  ghJob(5004, 'deploy', 'deploy', null, []),
];
const RUN_VIEW = {
  run: { ...WAITING, path: '.github/workflows/deploy.yml', attempts: 1, head_commit: { id: 'abc1234def5678', message: 'Ship the cart fix\n\nlonger body', author: 'dev-a' }, pull_requests: [] },
  jobs: JOBS,
  pending: [{ environment: { id: 77, name: 'production' }, wait_timer: 0, current_user_can_approve: true, reviewers: [{ type: 'Team', name: 'release' }], production: true }],
  graph: { source: 'workflow_file', nodes: [
    { key: 'deploy', name: 'deploy', needs: ['test'], jobs: [5004], status: 'waiting', matrix: false },
    { key: 'build', name: 'build', needs: [], jobs: [5001], status: 'completed', conclusion: 'success', matrix: false },
    { key: 'test', name: 'test', needs: ['build'], jobs: [5002, 5003], status: 'completed', conclusion: 'failure', matrix: true },
  ] },
};

/** A job's log as the daemon's log engine serves it: stage 0 the job, one stage per step, one shell block each. */
function jobLog(jobId: number) {
  const steps = jobId === 5002 ? ['Set up job', 'Run make test'] : ['Set up job', 'Run make build'];
  const lines: string[] = [];
  const stages: Record<string, unknown>[] = [];
  const blocks: { id: number; stage: number; lines: [number, number]; [k: string]: unknown }[] = [];
  let firstError: { line: number; stage: number; block: number } | undefined;
  steps.forEach((name, i) => {
    const s0 = lines.length;
    lines.push('Run ' + name.toLowerCase());
    const fail = jobId === 5002 && i === 1;
    lines.push(...Array.from({ length: 30 }, (_, k) => name + ' detail ' + k));
    if (fail) lines.push('cart_test.go:12: expected 2, got 3', '##[error]Process completed with exit code 1.');
    const b1 = lines.length;
    if (fail) firstError = { line: b1 - 1, stage: i + 1, block: i };
    blocks.push({ id: i, stage: i + 1, kind: 'shell', title: name, summary: fail ? 'exit 1' : 'exit 0', status: fail ? 'failed' : 'ok', lines: [s0, b1], bytes: [0, 0], errors: fail ? 1 : 0, warnings: 0, fields: {} });
    stages.push({ id: i + 1, parent: 0, depth: 1, name, kind: 'stage', status: fail ? 'failed' : 'success', lines: [s0, b1], bytes: [0, 0], blocks: 1, errors: fail ? 1 : 0, warnings: 0, ...(fail ? { first_error: b1 - 1 } : {}) });
  });
  const failed = jobId === 5002;
  const root = { id: 0, depth: 0, name: 'job', kind: 'root', status: failed ? 'failed' : 'success', lines: [0, lines.length], bytes: [0, 0], blocks: 0, errors: failed ? 1 : 0, warnings: 0 };
  const outline = { fetched: 100, total: 100, lines: lines.length, more: false, complete: true, result: failed ? 'FAILURE' : 'SUCCESS', errors: failed ? 1 : 0, warnings: 0, first_error: firstError, stages: [root, ...stages] };
  return { lines, blocks, outline };
}

interface World {
  posts: { path: string; body: unknown }[];
  logReads: string[];
  /** Jobs whose log GitHub has not released yet (its storage answers 404 BlobNotFound for a moment after the job ends): the outline says log_pending until the stand-in releases it. */
  unreleased: Set<number>;
}

async function standIn(page: Page): Promise<World> {
  const w: World = { posts: [], logReads: [], unreleased: new Set() };
  await page.route('**/api/v1/jenkins/controllers', (route) => route.fulfill({ json: [] }));
  await page.route('**/api/v1/argocd/connections', (route) => route.fulfill({ json: [] }));
  await page.route('**/api/v1/gha/**', async (route: Route) => {
    const req = route.request();
    const url = new URL(req.url());
    const p = url.pathname.replace(/^.*\/api\/v1/, '');
    const qp = (k: string) => url.searchParams.get(k);
    if (req.method() !== 'GET') w.posts.push({ path: p, body: req.postDataJSON() });
    if (p === '/gha/connections') return route.fulfill({ json: [CONN] });
    const m = /^\/gha\/connections\/g1\/(.*)$/.exec(p);
    if (!m) return route.fulfill({ status: 404, json: { message: 'not here' } });
    const rest = m[1];
    if (rest === 'status') return route.fulfill({ json: { repos: [{ repo: 'acme/shop', waiting: [WAITING], running: [], recent: [CI] }, { repo: 'acme/gateway', waiting: [], running: [], recent: [] }] } });
    if (rest === 'pins') return route.fulfill({ json: [] });
    if (rest === 'history') return route.fulfill({ json: { runs: [WAITING], total: 1, scanned: 1, branches: ['main'], actors: ['dev-a'], events: ['push'] } });
    if (rest === 'workflows') return route.fulfill({ json: qp('repo') === 'acme/shop' ? [{ id: 11, name: 'CI', path: '.github/workflows/ci.yml', state: 'active', html_url: '' }, { id: 12, name: 'Deploy', path: '.github/workflows/deploy.yml', state: 'active', html_url: '' }] : [] });
    if (rest === 'runs') return route.fulfill({ json: { runs: qp('workflow_id') === '12' ? [WAITING] : [CI], total: 1, page: 1 } });
    if (rest === 'run') return route.fulfill({ json: RUN_VIEW });
    if (rest === 'action') {
      const b = req.postDataJSON() as { action: string; environment_ids?: number[] };
      return route.fulfill({ json: { action: b.action, repo: 'acme/shop', sent: true, production: true, message: 'Approved production', run_id: 901, environments: ['production'], plan: { method: 'POST', path: '/repos/acme/shop/actions/runs/901/pending_deployments' } } });
    }
    if (rest.startsWith('log/')) {
      w.logReads.push(rest + ' ' + qp('number'));
      const log = jobLog(Number(qp('number')));
      const n = (k: string) => Number(qp(k) ?? 0);
      if (rest === 'log/outline') {
        if (w.unreleased.has(n('number'))) {
          const root = { id: 0, depth: 0, name: 'job', kind: 'root', status: 'running', lines: [0, 0], bytes: [0, 0], blocks: 0, errors: 0, warnings: 0 };
          return route.fulfill({ json: { job: qp('job'), number: n('number'), fetched: 0, total: null, lines: 0, more: true, complete: false, errors: 0, warnings: 0, stages: [root], log_pending: true } });
        }
        return route.fulfill({ json: { job: qp('job'), number: n('number'), ...log.outline } });
      }
      if (rest === 'log/blocks') {
        const list = log.blocks.filter((b) => b.stage === n('stage'));
        return route.fulfill({ json: { stage: n('stage'), blocks: list, total: list.length, offset: 0 } });
      }
      if (rest === 'log/block') {
        const b = log.blocks[n('block')];
        return route.fulfill({ json: { block: b, formatted: true, parts: [{ kind: 'command', lines: [b.lines[0], b.lines[0] + 1], data: { command: b.title } }, { kind: 'plain', lines: [b.lines[0] + 1, b.lines[1]] }] } });
      }
      if (rest === 'log/lines') {
        const from = n('from');
        return route.fulfill({ json: { from, lines: log.lines.slice(from, from + (n('count') || 500)).map((text) => ({ text })), total: log.lines.length } });
      }
      if (rest === 'log/filter') return route.fulfill({ json: { total: 0, hits: [], blocks: [], offset: 0, complete: true } });
      if (rest === 'log/search') {
        const q = (qp('q') ?? '').toLowerCase();
        const hits = log.lines.flatMap((text, line) => {
          if (!text.toLowerCase().includes(q)) return [];
          const b = log.blocks.find((x) => x.lines[0] <= line && line < x.lines[1]);
          return [{ line, stage: b?.stage ?? 0, block: b?.id ?? 0, col: text.toLowerCase().indexOf(q), excerpt: text }];
        });
        return route.fulfill({ json: { q, count: hits.length, hits, offset: 0, complete: true } });
      }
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
});
test.afterEach(() => {
  expect(errors, errors.join('\n')).toEqual([]);
});

test('a cold start lands on the run waiting for approval: graph by needs, matrix group, the failed job’s log', async ({ page }) => {
  const w = await standIn(page);
  await openPage(page, 'ci');
  const run = page.getByTestId('gha-run');
  await expect(run).toHaveAttribute('data-status', 'waiting', { timeout: 20_000 });
  await expect(page.getByTestId('gha-waiting-row')).toHaveCount(1);
  // One row looks selected: the waiting run, not also its workflow's row.
  await expect(page.locator('[data-testid="gha-pane"] [aria-current="true"]')).toHaveCount(1);
  await expect(page.getByTestId('gha-waiting-row')).toHaveAttribute('aria-current', 'true');
  await expect(page.getByTestId('jk-input-banner')).toContainText('Deploy to production');
  await expect(page.getByTestId('gha-review-btn')).toBeVisible();
  // The graph: build → test (2 jobs) → deploy, in the needs order whatever the file's order.
  const nodes = page.getByTestId('gha-node');
  await expect(nodes).toHaveCount(3);
  expect(await nodes.evaluateAll((els) => els.map((e) => e.getAttribute('data-node')))).toEqual(['build', 'test', 'deploy']);
  await expect(page.locator('[data-testid="gha-node"][data-node="test"]')).toContainText('2');
  // The log opened on the failed matrix cell, on its first error (GitHub's ##[error] marker shown as a word).
  const list = page.getByTestId('jk-loglist');
  await expect(list).toContainText('Error: Process completed with exit code 1.');
  expect(w.logReads.some((r) => r === 'log/outline 5002')).toBe(true);
  // The matrix node opens to its jobs; the selected job shows its steps.
  await page.locator('[data-testid="gha-node"][data-node="test"] .head').click();
  await expect(page.getByTestId('gha-job')).toHaveCount(2);
  await expect(page.getByTestId('gha-step')).toHaveCount(2);
  // Fold the failed step, then Find opens it again.
  const failedStep = page.locator('[data-testid="jk-log-stage-row"][data-stage="2"]');
  await expect(failedStep).toHaveAttribute('aria-expanded', 'true');
  await failedStep.click();
  await expect(list).not.toContainText('exit code 1.');
  await page.getByTestId('jk-log-find').fill('run make test detail 29');
  await expect(page.getByTestId('jk-log')).toContainText('1/1');
  await expect(failedStep).toHaveAttribute('aria-expanded', 'true');
  await shot(page, 'mock-gha-run');
  // The deploy job has not run: GitHub has no log for it yet, and the page says so.
  await page.locator('[data-testid="gha-node"][data-node="deploy"] .head').click();
  await expect(page.getByTestId('gha-log-pending')).toContainText('GitHub releases a job’s log when the job ends');
  expect(w.logReads.some((r) => r.endsWith(' 5004'))).toBe(false);
});

test('a finished job whose log GitHub has not released yet says so, then shows the log on its own', async ({ page }) => {
  const w = await standIn(page);
  w.unreleased.add(5003);
  await openPage(page, 'ci');
  await expect(page.getByTestId('gha-run')).toBeVisible({ timeout: 20_000 });
  await page.locator('[data-testid="gha-node"][data-node="test"] .head').click();
  await page.getByTestId('gha-job').filter({ hasText: 'test (mac)' }).click();
  await expect(page.getByTestId('jk-log-not-released')).toContainText('GitHub releases a job’s log when the job ends');
  w.unreleased.delete(5003);
  await expect(page.getByTestId('jk-loglist')).toContainText('Run make build', { timeout: 10_000 });
  await expect(page.getByTestId('jk-log-not-released')).toHaveCount(0);
});

test('Review approval: run facts, production needs the workflow name typed, the exact request is sent', async ({ page }) => {
  const w = await standIn(page);
  await openPage(page, 'ci');
  await page.getByTestId('gha-review-btn').click({ timeout: 20_000 });
  const dlg = page.getByTestId('gha-review');
  await expect(dlg).toContainText('Ship the cart fix');
  await expect(dlg).toContainText('main @ abc1234d');
  await expect(dlg).toContainText('production');
  const approve = page.getByTestId('gha-review-approve');
  await expect(approve).toBeDisabled();
  await page.getByTestId('gha-review-typed').fill('Deploy');
  await expect(approve).toBeEnabled();
  await page.getByRole('textbox', { name: 'Comment' }).fill('ok to ship');
  await shot(page, 'mock-gha-approve');
  await approve.click();
  // The app's confirmation says what, where and as whom; nothing is sent before it.
  expect(w.posts).toEqual([]);
  await expect(page.getByRole('dialog').last()).toContainText('dev-otto');
  await page.getByRole('button', { name: 'Approve and deploy' }).click();
  await expect.poll(() => w.posts.length).toBe(1);
  expect(w.posts[0]).toEqual({
    path: '/gha/connections/g1/action',
    body: { action: 'review', repo: 'acme/shop', run_id: 901, state: 'approved', environment_ids: [77], comment: 'ok to ship', confirm_name: 'Deploy' },
  });
});

test('kept state: the run, the job, the tab and the open graph nodes survive a page switch and a reload', async ({ page }) => {
  await standIn(page);
  await openPage(page, 'ci');
  await expect(page.getByTestId('gha-run')).toBeVisible({ timeout: 20_000 });
  // Pick the build job (its log), open the test node, then the History tab.
  await page.locator('[data-testid="gha-node"][data-node="build"] .head').click();
  await expect(page.getByTestId('jk-loglist')).toContainText('Run make build');
  await page.locator('[data-testid="gha-node"][data-node="test"] .head').click();
  await page.getByRole('tab', { name: 'History' }).click();
  const stored = () => page.evaluate(() => localStorage.getItem('otto.ci.gha.view.v1') ?? '');
  await expect.poll(stored).toContain('"tab":"history"');
  const kept = async (): Promise<void> => {
    await expect(page.getByRole('tab', { name: 'History' })).toHaveAttribute('aria-selected', 'true', { timeout: 20_000 });
    await expect(page.locator('[data-testid="gha-node"][data-node="test"] .head')).toHaveAttribute('aria-expanded', 'true');
    await page.getByRole('tab', { name: 'Log' }).click();
    // The build job's log, not the landing (failed) one.
    await expect(page.getByTestId('jk-loglist')).toContainText('Run make build');
    await page.getByRole('tab', { name: 'History' }).click();
  };
  await openPage(page, 'home');
  await openPage(page, 'ci');
  await kept();
  await page.reload();
  await kept();
});

test('phone: the run page fits 390 px with one reachable approval action', async ({ page }) => {
  const w = await standIn(page);
  await page.setViewportSize({ width: 390, height: 844 });
  await openPage(page, 'ci');
  // A phone opens on the list (the waiting run leads it); one tap opens the run.
  await page.getByTestId('gha-waiting-row').click();
  await expect(page.getByTestId('gha-run')).toBeVisible({ timeout: 20_000 });
  const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
  expect(overflow).toBeLessThanOrEqual(0);
  const review = page.getByTestId('jk-input-banner').getByRole('button', { name: 'Review approval…' });
  const box = await review.boundingBox();
  expect(box?.height ?? 0).toBeGreaterThanOrEqual(44);
  // The log toolbar loads separately and used to add a second approval button.
  await expect(page.getByTestId('jk-loglist')).toContainText('Error: Process completed with exit code 1.');
  await expect(page.getByRole('button', { name: 'Review approval…', exact: true })).toHaveCount(1);
  await expectFullyInViewport(page, review);
  await shot(page, 'mock-gha-phone');
  await review.click();
  await expect(page.getByTestId('gha-review')).toContainText('production');
  await expect(page.getByTestId('gha-review-approve')).toBeDisabled();
  await page.getByRole('button', { name: 'Later' }).click();
  await expect(page.getByTestId('gha-review')).toHaveCount(0);
  expect(w.posts).toEqual([]);
});

test('phone recovery of a higher-ranked CI provider keeps the open GitHub run', async ({ page }) => {
  const w = await standIn(page);
  await page.setViewportSize({ width: 375, height: 812 });
  let offline = true;
  await page.route('**/api/v1/jenkins/controllers', route => offline
    ? route.fulfill({ status: 503, json: { message: 'Controller list offline' } })
    : route.fulfill({ json: [{ id: 'c1', name: 'Recovered', environment: 'dev' }] }));
  await page.route('**/api/v1/argocd/connections', route => route.fulfill({ json: [] }));
  await openPage(page, 'ci');
  const issue = page.getByTestId('load-error');
  await expect(issue).toContainText('Jenkins');
  await page.getByTestId('gha-waiting-row').click();
  const run = page.getByTestId('gha-run');
  await expect(run).toHaveAttribute('data-status', 'waiting');
  await expectFullyInViewport(page, issue);
  await expectNoHorizontalOverflow(page);
  await shot(page, 'ci-partial-phone');
  offline = false;
  await issue.getByRole('button', { name: 'Retry' }).click();
  await expect(issue).toHaveCount(0);
  await expect(run).toHaveAttribute('data-status', 'waiting');
  await expect(page.getByTestId('jenkins-console')).toHaveCount(0);
  expect(w.posts).toEqual([]);
});
