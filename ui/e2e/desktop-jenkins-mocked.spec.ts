import { standIn, CONTROLLERS } from './jenkins-console-fixture';
import { test, expect, type Page } from '@playwright/test';
import { mkdirSync } from 'node:fs';
import { join } from 'node:path';
import { openPage } from './helpers';
import { apiCtx, seedWorkspace } from './seed';
import { showTasks, taskEvidence, taskTheme } from './task-evidence';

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

let errors: string[] = [];
test.beforeEach(async ({ page }, info) => {
  test.skip(!['desktop-browser', 'desktop-webkit'].includes(info.project.name), 'desktop browsers only');
  errors = [];
  page.on('pageerror', (e) => errors.push(e.message));
  await page.addInitScript(() => localStorage.setItem('otto.lastSelection.jenkins.controller', 'c1'));
});
test.afterEach(() => {
  expect(errors, errors.join('\n')).toEqual([]);
});

test('a task returns to the selected Jenkins build on its own controller without rebuilding', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base);
  await ctx.dispose();
  await taskTheme(page);
  await page.addInitScript(w => {
    localStorage.setItem('otto_workspace', w);
    localStorage.setItem('otto_bar_pref', 'hidden');
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_orch_fallback', '0');
  }, workspace);
  const w = await standIn(page);
  await page.goto('/#/ci');
  const build = page.getByTestId('jk-build');
  await expect(build).toHaveAttribute('data-number', '7', { timeout: 20_000 });
  await page.getByTestId('jk-build-pick').click();
  await page.getByRole('menuitemcheckbox', { name: /^#6\b/ }).click();
  await expect(build).toHaveAttribute('data-number', '6');
  let picker = await showTasks(page);
  await picker.getByRole('button', { name: 'New task…' }).click();
  const name = page.getByPlaceholder('Task name', { exact: true });
  await name.fill('Investigate deployment');
  await name.press('Enter');
  await picker.getByRole('button', { name: 'Add to task' }).click();
  await taskEvidence(page, 'jenkins', true);
  await picker.getByRole('button', { name: 'Done' }).click();
  await page.getByTestId('jk-controller').click();
  await page.getByRole('menuitemcheckbox', { name: /ci-prod/ }).click();
  await expect(build).toHaveAttribute('data-number', '7');
  await page.goto('/#/home');
  await expect(page.locator('h1').first()).toBeVisible();
  picker = await showTasks(page);
  await picker.getByRole('button', { name: 'Build · ci-dev · team/app #6' }).click();
  await expect(page.getByTestId('jk-controller')).toContainText('ci-dev');
  await expect(build).toHaveAttribute('data-number', '6');
  // A successful stage and its shell block both start folded.
  await page.locator('[data-testid="jk-log-stage-row"][data-stage="2"]').click();
  await page.locator('[data-testid="jk-log-block-row"][data-block="1"] button.hit-area').click();
  await expect(page.getByTestId('jk-loglist')).toContainText('Build step output on ci-dev');
  await expect(page.getByTestId('jk-loglist')).not.toContainText('ERROR: script returned exit code 2');
  await taskEvidence(page, 'jenkins-restored', true);
  expect(w.posts).toEqual([]);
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
  // Two levels down: Matrix › OS=linux › Build has its own box, and it is picked.
  await expect(page.locator('[data-testid="jk-stage"][data-stage="Build"]')).toHaveCount(2);
  await expect(page.locator('[data-testid="jk-stage"][data-stage="Build"][aria-pressed="true"]')).toHaveAttribute('data-status', 'failed');
  // The log landed on the first error: its failed block is open.
  await expect(page.getByTestId('jk-loglist')).toContainText('ERROR: script returned exit code 2');
  await expect(page.getByTestId('jk-loglist')).toContainText('Build step output on ci-dev');
  await shot(page, 'mock-matrix-stage');
  await page.getByRole('tab', { name: /Tests/ }).click();
  await expect(page.getByTestId('jk-tests').locator('.fail')).toHaveCount(2);
  await expect(page.getByTestId('jk-tests')).toContainText('(linux)');
  await expect(page.getByTestId('jk-tests')).toContainText('(mac)');
  await expect(page.getByTestId('jk-tests')).toContainText('All stages');
  await expect(page.getByTestId('jk-tests').getByRole('button', { name: /OS=mac.*View log/ })).toBeVisible();
  await shot(page, 'mock-matrix-tests');
  const tests = page.getByTestId('jk-tests');
  await tests.getByRole('button', { name: /OS=mac.*View log/ }).click();
  await expect(tests).toContainText('macOS test output');
  await tests.getByRole('button', { name: /OS=linux.*View log/ }).click();
  await expect(tests).toContainText('Linux test output');
  await expect(tests).not.toContainText('macOS test output');
  await page.getByRole('tab', { name: /Changes/ }).click();
  const changes = page.getByTestId('jk-changes');
  await expect(changes.locator('li')).toHaveCount(2);
  await changes.getByText('2 checkouts').click();
  await expect(changes.getByText(/Checkout 2 · Dana/)).toBeVisible();
  await expect(changes.getByText(/Repository 2/)).toBeVisible();
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(page.getByRole('heading', { level: 1, name: 'Jobs' })).toBeVisible();
  await page.getByTestId('jk-job-team/app').click();
  await page.getByRole('tab', { name: /Changes/ }).click();
  if (await changes.locator('details').getAttribute('open') === null) await changes.getByText('2 checkouts').click();
  const toggle = page.locator('.graph-toggle');
  await expect(toggle).toContainText(/Matrix.*OS=linux.*Build.*Failed/);
  await expect(toggle).toHaveAttribute('aria-expanded', 'false');
  await toggle.click();
  await expect(page.locator('[data-testid="jk-stage"][aria-pressed="true"]')).toHaveAttribute('data-status', 'failed');
  await page.locator('.graph-toggle').click();
  await expect(changes.getByText(/Checkout 2 · Dana/)).toBeVisible();
  await page.getByRole('tab', { name: 'Log', exact: true }).click();
  const log = page.getByTestId('jk-loglist');
  await expect(log).toContainText('ERROR: script returned exit code 2');
  const position = await log.evaluate(el => el.scrollTop);
  await toggle.click();
  await expect(log).toContainText('ERROR: script returned exit code 2');
  await toggle.click();
  await expect.poll(() => log.evaluate(el => el.scrollTop)).toBe(position);
  // Opening a build never asks Jenkins' Replay page (the dialog does).
  expect(w.calls.filter((c) => c.includes('replay/preview'))).toEqual([]);
});

test('the build log lands on the error, folds and finds; mode, folds, find and place survive a page switch and a reload', async ({ page }) => {
  const w = await standIn(page);
  // The job's repository is registered and open as an IDE project.
  await page.route('**/api/v1/git/repos', (route) => route.fulfill({ json: [{ id: 'r-app', name: 'app', path: '/work/acme-app', remote_url: 'git@example.com:acme/app.git' }] }));
  await page.route('**/api/v1/ide/projects', (route) => route.fulfill({ json: { projects: [{ id: 'p-app', name: 'app', primaryRoot: '/work/acme-app', folders: [], pinned: false, updatedAt: 1 }] } }));
  await page.route('**/api/v1/fs/resolve', async (route) => {
    const { candidates } = route.request().postDataJSON() as { candidates: string[] };
    const ours = (c: string) => c.endsWith('src/cart.go');
    return route.fulfill({ json: { results: candidates.map((c) => ({ candidate: c, exists: ours(c), is_dir: false, ...(ours(c) ? { path: '/work/acme-app/src/cart.go' } : {}) })) } });
  });
  await openPage(page, 'ci');
  const list = page.getByTestId('jk-loglist');
  // Scrolled as a person does (a script's scrollTop is not the person's place).
  const wheel = async (dy: number): Promise<void> => {
    await list.hover();
    await page.mouse.wheel(0, dy);
  };
  // A failed build opens on its first error: the failed stage and block are open.
  await expect(list).toContainText('ERROR: script returned exit code 2', { timeout: 20_000 });
  // A file:line of the job's repo opens in the IDE; one that is not there stays text.
  const fileLink = list.getByTestId('jk-log-file-link');
  await expect(fileLink).toHaveCount(1);
  await expect(fileLink).toHaveText('./src/cart.go:12:3');
  expect(decodeURIComponent((await fileLink.getAttribute('href'))!)).toBe('#/ide?root=/work/acme-app&file=/work/acme-app/src/cart.go&line=12');
  await expect(list).toContainText('vendor/other.go:3:1: not in the repo');
  const checkout = page.locator('[data-testid="jk-log-stage-row"][data-stage="1"]');
  const build = page.locator('[data-testid="jk-log-stage-row"][data-stage="2"]');
  const checkoutBlock = page.locator('[data-testid="jk-log-block-row"][data-block="0"] button.hit-area');
  await expect(build).toHaveAttribute('aria-expanded', 'true');
  // A stage that succeeded is closed; open it and its block.
  await expect(checkout).toHaveAttribute('aria-expanded', 'false');
  await checkout.click();
  await expect(checkoutBlock).toHaveAttribute('aria-expanded', 'false');
  await checkoutBlock.click();
  await wheel(-100_000);
  await expect(list).toContainText('Checkout step output on ci-dev');
  // Fold the failed stage: its lines go.
  await build.click();
  await expect(build).toHaveAttribute('aria-expanded', 'false');
  await expect(list).not.toContainText('ERROR: script returned');
  // Find runs in the daemon; its hit opens the folded stage and block again.
  const find = page.getByTestId('jk-log-find');
  await find.fill('build detail 39');
  await expect(page.getByTestId('jk-log')).toContainText('1/1');
  await expect(list).toContainText('Build detail 39');
  await expect(build).toHaveAttribute('aria-expanded', 'true');
  expect(w.logReads.filter((r) => r === 'log/search')).toHaveLength(1);
  await shot(page, 'mock-log-find');
  const expectKept = async (): Promise<void> => {
    await expect(find).toHaveValue('build detail 39', { timeout: 20_000 });
    await expect(page.getByTestId('jk-log')).toContainText('1/1');
    // The place: the hit's line is still in view.
    await expect(list).toContainText('Build detail 39');
    await wheel(-100_000);
    await expect(checkout).toHaveAttribute('aria-expanded', 'true');
    await expect(checkoutBlock).toHaveAttribute('aria-expanded', 'true');
    await expect(list).toContainText('Checkout step output on ci-dev');
  };
  // The kept state is written debounced: wait for it.
  const stored = () => page.evaluate(() => localStorage.getItem('otto_ci_logview_v1') ?? '');
  const written = async (was: string): Promise<void> => {
    await expect.poll(stored).not.toBe(was);
  };
  await expect.poll(stored).toContain('"text":"build detail 39"');
  // Another page and back, then a reload.
  await openPage(page, 'home');
  await openPage(page, 'ci');
  await expectKept();
  const was = await stored();
  await wheel(100_000);
  await expect(list).toContainText('Build detail 39');
  await written(was);
  await page.reload();
  await expectKept();
  // Raw is kept too.
  await page.getByTestId('jk-log-raw').click();
  await expect(page.getByTestId('jk-log-raw')).toHaveAttribute('aria-pressed', 'true');
  await expect.poll(stored).toContain('"mode":"raw"');
  await page.reload();
  await expect(page.getByTestId('jk-log-raw')).toHaveAttribute('aria-pressed', 'true', { timeout: 20_000 });
  await expect(list).toContainText('[Pipeline] { (Checkout)');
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
  // The log needs no stage log from Jenkins: its own stages fold.
  await expect(page.locator('[data-testid="jk-log-stage-row"]')).toHaveCount(2);
  await shot(page, 'mock-stage-view-only');
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(page.locator('[data-testid="jk-log-stage-row"]').first()).toBeVisible();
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
  await expect.poll(() => w.calls.filter((c) => c.startsWith('GET /jenkins/controllers/c1/jobs?')).length, { timeout: 10_000 }).toBeGreaterThan(1);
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
  expect(w.calls.filter((c) => c.startsWith('GET /jenkins/controllers/c1/jobs?'))).toHaveLength(1);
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
  // Trigger the same jenkinsOpen.open hand-off from a cross-controller
  // result. This also exercises the real command in compiled previews where
  // Vite's development-only /src/ import is unavailable.
  await page.route('**/api/v1/jenkins/search?**', route => {
    const params = new URL(route.request().url()).searchParams;
    const rows = !params.has('controller') && params.get('q') === 'legacy' ? [{
      controller_id: 'c1', controller_name: 'ci-dev', job: 'team/legacy', number: 1,
      result: 'SUCCESS', building: false, timestamp: Date.now(), duration_ms: 4000,
      display_name: '#1', parameters: [], matched: ['name'],
    }] : [];
    return route.fulfill({ json: { rows, total: rows.length, jobs_searched: 2 } });
  });
  await page.getByTestId('jk-jobs-more').press('Enter');
  await page.getByRole('menuitem', { name: 'Find builds…' }).press('Enter');
  const search = page.getByTestId('jk-find-input');
  await search.fill('legacy');
  await search.press('Tab');
  await expect(page.getByTestId('jk-find-builds').getByRole('option', { selected: true })).toContainText(/team\/legacy #1\s*· ci-dev/);
  await search.press('Enter');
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
  // Which provider first (Jenkins or Argo CD), then its form names it.
  await expect(page.getByRole('button', { name: 'Argo CD' })).toBeVisible();
  await page.getByRole('button', { name: 'Jenkins', exact: true }).click();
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
  await page.getByRole('button', { name: 'Jenkins', exact: true }).click();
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

test('one unavailable CI provider leaves the current controller and build usable through retry', async ({ page }) => {
  const w = await standIn(page);
  let offline = true;
  await page.route('**/api/v1/argocd/connections', route => offline
    ? route.fulfill({ status: 503, json: { code: 'upstream', message: 'Argo service offline' } })
    : route.fulfill({ json: [{ id: 'argo-1', name: 'Recovered cluster', environment: 'dev' }] }));
  await page.route('**/api/v1/gha/connections', route => route.fulfill({ json: [] }));
  await openPage(page, 'ci');
  const issue = page.getByTestId('load-error');
  await expect(issue).toContainText('Argo CD');
  await expect(issue).toContainText('Argo service offline');
  await expect(page.getByTestId('jk-build')).toHaveAttribute('data-number', '7');
  await page.getByTestId('jk-controller').click();
  await page.getByRole('menuitemcheckbox', { name: /ci-prod/ }).click();
  await expect(page.getByTestId('jk-controller')).toContainText('ci-prod');
  await page.getByTestId('jk-job-team/legacy').click();
  await expect(page.getByTestId('jk-build')).toHaveAttribute('data-number', '2');
  await shot(page, 'ci-partial');
  offline = false;
  await issue.getByRole('button', { name: 'Retry' }).click();
  await expect(issue).toHaveCount(0);
  await expect(page.getByTestId('jk-controller')).toContainText('ci-prod');
  await expect(page.getByTestId('jk-build')).toHaveAttribute('data-number', '2');
  await page.getByTestId('jk-controller').click();
  await expect(page.getByRole('menuitemcheckbox', { name: /Recovered cluster/ })).toBeVisible();
  expect(w.posts).toEqual([]);
});

test('unavailable CI lists never look empty and retry restores the remembered connection', async ({ page }) => {
  await standIn(page);
  await page.addInitScript(() => localStorage.setItem('otto.lastSelection.ci.connection', 'c2'));
  let failed = true;
  await page.route(/\/api\/v1\/(jenkins\/controllers|argocd\/connections|gha\/connections)$/, route => {
    if (failed) return route.fulfill({ status: 503, json: { message: 'Connection list unavailable' } });
    return route.fulfill({ json: route.request().url().endsWith('/controllers') ? CONTROLLERS : [] });
  });
  await openPage(page, 'ci');
  const issue = page.getByTestId('load-error');
  for (const provider of ['Jenkins', 'Argo CD', 'GitHub Actions']) await expect(issue).toContainText(provider);
  await expect(page.getByText('No CI connection yet')).toHaveCount(0);
  failed = false;
  await issue.getByRole('button', { name: 'Retry' }).click();
  await expect(page.getByTestId('jk-controller')).toContainText('ci-prod');
  await expect(page.getByTestId('jk-build')).toHaveAttribute('data-number', '7');
  await expect(issue).toHaveCount(0);
});

test('receipt records only the Jenkins destination and queue id after confirmation', async ({ page }) => {
  const w = await standIn(page);
  await taskTheme(page);
  await openPage(page, 'ci');
  await expect(page.getByTestId('jk-build')).toBeVisible();
  await page.getByTestId('jk-job-team/legacy').click();
  await page.getByTestId('jk-build-btn').click();
  await page.getByTestId('jk-params').locator('[data-param="GREETING"]').fill('private parameter');
  await page.getByTestId('jk-params-build').click();
  await page.getByRole('dialog', { name: 'Build?' }).getByRole('button', { name: 'Build', exact: true }).click();
  await expect(page.getByTestId('jk-params')).toBeHidden();
  await page.goto('/#/home');
  const card = page.locator('.receipts');
  await card.locator('summary').click();
  await expect(card).toContainText('team/legacy · Queue #9');
  await expect(card).not.toContainText('private parameter');
  await card.getByRole('button', { name: 'Open destination' }).click();
  await expect(page.getByTestId('jk-build')).toBeVisible();
  expect(w.posts.filter(p => p.path.endsWith('/build'))).toHaveLength(1);
});
