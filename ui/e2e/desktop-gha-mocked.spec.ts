import { standIn } from './gha-console-fixture';
import { test, expect, type Page } from '@playwright/test';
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

test('runs that never loaded: the pinned workflow stays, the failure is said as a failed load, and Retry reads them', async ({ page }) => {
  await standIn(page);
  let down = true;
  await page.route('**/api/v1/gha/connections/g1/pins', (route) => route.fulfill({ json: [{ repo: 'acme/shop', workflow_id: 11 }] }));
  await page.route('**/api/v1/gha/connections/g1/status**', (route) => down
    ? route.fulfill({ status: 503, json: { code: 'upstream', message: 'GitHub is unavailable' } }) : route.fallback());
  await openPage(page, 'ci');
  const pane = page.getByTestId('gha-pane');
  await expect(pane.getByRole('alert')).toContainText('Couldn’t load the runs', { timeout: 30_000 });
  await expect(pane).not.toContainText('last good load');
  await expect(pane.getByTestId('gha-group').first()).toBeVisible();
  down = false;
  await pane.getByRole('button', { name: 'Retry' }).click();
  await expect(page.getByTestId('gha-waiting-row')).toHaveCount(1);
  await expect(pane.getByRole('alert')).toHaveCount(0);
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
