import { test, expect, type Page, type APIRequestContext } from '@playwright/test';
import { existsSync, mkdirSync, readFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { apiCtx } from './seed';
import { expectFullyInViewport, expectInBuildLog, openPage, openJenkinsJob } from './helpers';

// ─────────────────────────────────────────────────────────────────────────────
// Jenkins console — REAL end-to-end against the Jenkins sandbox
// (dev/jenkins-sandbox, design jenkins-devops.md §5), desktop-browser only.
// Skips (never fails) when the sandbox env file is missing or the controller
// does not answer. Flow: two controllers (otto-builder, otto-reader); the page
// opens on the newest failed build at its failing stage; browse team/app and
// the multibranch team/svc; a parameterized build streams stages and log and
// archives an artefact; a long build is aborted; the reader sees no Build.
//
// Run (sandbox up through heavy.sh dev/jenkins-sandbox/up.sh):
//   cd ui && OTTO_E2E_BIN=<repo>/target/debug/ottod \
//     npx playwright test desktop-jenkins-console --project=desktop-browser --workers=1
// The sandbox specs share one Jenkins (the landing build, the controller list),
// so they run one at a time: --workers=1. Screenshots go to OTTO_E2E_SHOTS when set.
// ─────────────────────────────────────────────────────────────────────────────

test.describe.configure({ mode: 'serial', timeout: 240_000 });

const ENV_FILE = process.env.OTTO_JENKINS_SANDBOX_ENV ?? join(process.env.TMPDIR ?? tmpdir(), 'otto-jenkins-sandbox.env');
const SHOTS = process.env.OTTO_E2E_SHOTS ?? '';
const MARK = `otto-e2e-${Date.now().toString(36)}`;

interface Sandbox {
  url: string;
  env: Record<string, string>;
}
let sb: Sandbox | null = null;
let api: { ctx: APIRequestContext; base: string } | null = null;
const ids: Record<string, string> = {};
let succeeded = 0;

function readSandbox(): Sandbox | null {
  if (!existsSync(ENV_FILE)) return null;
  const env = Object.fromEntries(
    readFileSync(ENV_FILE, 'utf8')
      .split('\n')
      .filter((l) => l.includes('='))
      .map((l) => [l.slice(0, l.indexOf('=')), l.slice(l.indexOf('=') + 1)]),
  );
  return env.JENKINS_SANDBOX_URL && env.OTTO_JS_BUILDER_TOKEN ? { url: env.JENKINS_SANDBOX_URL, env } : null;
}

async function shot(page: Page, name: string): Promise<void> {
  if (!SHOTS) return;
  mkdirSync(SHOTS, { recursive: true });
  await page.screenshot({ path: join(SHOTS, `${name}.png`), animations: 'disabled' });
}

/** Start team/app through Otto's API (a person's credential) and wait until it finishes. */
async function runApp(parameters: Record<string, string>): Promise<number> {
  const { ctx, base } = api!;
  const c = `${base}/api/v1/jenkins/controllers/${ids.builder}`;
  const r = await ctx.post(`${c}/build`, { data: { job: 'team/app', parameters, confirm_name: 'team/app' } });
  expect(r.ok(), await r.text()).toBeTruthy();
  const { queue_id } = (await r.json()) as { queue_id: number };
  let n = 0;
  await expect
    .poll(async () => ((n = ((await (await ctx.get(`${c}/queue/${queue_id}`)).json()) as { build_number?: number }).build_number ?? 0)), { timeout: 90_000 })
    .toBeGreaterThan(0);
  await expect
    .poll(async () => ((await (await ctx.get(`${c}/build?job=team/app&number=${n}`)).json()) as { detail: { building: boolean } }).detail.building, { timeout: 120_000 })
    .toBe(false);
  return n;
}

async function confirmDialog(page: Page, title: string, button: string): Promise<string> {
  const dlg = page.getByRole('dialog', { name: title });
  await expect(dlg).toBeVisible();
  const text = (await dlg.textContent()) ?? '';
  await dlg.getByRole('button', { name: button, exact: true }).click();
  await expect(dlg).toBeHidden();
  return text;
}

test.beforeAll(async () => {
  sb = readSandbox();
  if (!sb) return;
  const up = await fetch(`${sb.url}/login`).then((r) => r.ok).catch(() => false);
  if (!up) {
    sb = null;
    return;
  }
  const { ctx, base } = await apiCtx();
  api = { ctx, base };
  for (const [key, user, token] of [
    ['builder', 'otto-builder', sb.env.OTTO_JS_BUILDER_TOKEN],
    ['reader', 'otto-reader', sb.env.OTTO_JS_READER_TOKEN],
  ] as const) {
    const r = await ctx.post(`${base}/api/v1/jenkins/controllers`, {
      data: { name: `sandbox ${user}`, url: sb.url, username: user, token, allow_private: true, environment: key === 'reader' ? 'prod' : 'dev' },
    });
    expect(r.ok(), await r.text()).toBeTruthy();
    ids[key] = ((await r.json()) as { id: string }).id;
  }
});

test.beforeEach(async ({}, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
  test.skip(!sb, `no Jenkins sandbox (env file ${ENV_FILE} or the controller is down)`);
});

test.afterAll(async () => {
  if (!api) return;
  for (const id of Object.values(ids)) await api.ctx.delete(`${api.base}/api/v1/jenkins/controllers/${id}`).catch(() => {});
});

test('opens on the newest failed build, at its failing stage, with tests', async ({ page }) => {
  const failed = await runApp({ FAIL_TESTS: 'true', GREETING: MARK });
  await page.addInitScript((id) => localStorage.setItem('otto.lastSelection.jenkins.controller', id), ids.builder);
  await openPage(page, 'ci');
  const build = page.getByTestId('jk-build');
  await expect(build).toHaveAttribute('data-number', String(failed), { timeout: 20_000 });
  await expect(build).toHaveAttribute('data-result', 'failed');
  await expect(page.getByTestId('jk-job-team/app')).toHaveClass(/selected/);
  // The failing parallel branch is picked, and the log opens on its first error.
  await expect(page.locator('[data-testid="jk-stage"][data-stage="Unit"]')).toHaveAttribute('aria-pressed', 'true');
  await expect(page.locator('[data-testid="jk-log-stage-row"][aria-expanded="true"]').first()).toBeVisible({ timeout: 20_000 });
  await expectInBuildLog(page, 'npm test failed');
  await shot(page, 'desktop-light-failed-build');
  await page.getByRole('tab', { name: /Tests/ }).click();
  await expect(page.getByTestId('jk-tests')).toContainText('1 failed');
  await expect(page.getByTestId('jk-tests')).toContainText('divides');
  await shot(page, 'desktop-light-failed-tests');
  // The queue / agents strip and its popover.
  await expect(page.getByTestId('jk-strip')).toContainText(/Queue \d+ · Agents \d+\/\d+ online/);
  await page.getByTestId('jk-strip').click();
  const pop = page.getByTestId('jk-queue-popover');
  await expect(pop).toContainText('agent-linux');
  await expectFullyInViewport(page, pop);
  await shot(page, 'desktop-light-queue-popover');
  await page.keyboard.press('Escape');
  await expect(pop).toBeHidden();
});

test('browses the folder and the multibranch project', async ({ page }) => {
  await page.addInitScript((id) => localStorage.setItem('otto.lastSelection.jenkins.controller', id), ids.builder);
  await openPage(page, 'ci');
  await expect(page.getByTestId('jk-build')).toBeVisible({ timeout: 20_000 });
  await expect(page.getByTestId('jk-job-team/svc')).toBeVisible();
  await page.getByTestId('jk-job-team/svc').click();
  await expect(page.getByTestId('jk-job-team/svc/main')).toBeVisible();
  await expect(page.getByTestId('jk-job-team/svc/feature-x')).toBeVisible();
  await page.getByTestId('jk-job-team/svc/main').click();
  await expect(page.getByTestId('jk-job-team/svc/main')).toHaveClass(/selected/);
  await expect(page.getByTestId('jk-build').or(page.getByText('No builds of team/svc/main yet'))).toBeVisible({ timeout: 20_000 });
  // The filter keeps a match with its ancestors.
  await page.getByLabel('Filter jobs').fill('feature');
  await expect(page.getByTestId('jk-job-team/svc/feature-x')).toBeVisible();
  await expect(page.getByTestId('jk-job-team/app')).toBeHidden();
  await shot(page, 'desktop-light-multibranch');
});

test('a parameterized build streams its stages and log, then its artefact', async ({ page }) => {
  await page.addInitScript((id) => {
    localStorage.setItem('otto.lastSelection.jenkins.controller', id);
    localStorage.setItem(`otto.lastSelection.jenkins.job.${id}`, 'team/app');
  }, ids.builder);
  await page.emulateMedia({ colorScheme: 'dark' });
  await openPage(page, 'ci');
  await openJenkinsJob(page, 'team/app');
  await page.getByTestId('jk-build-btn').click();
  const form = page.getByTestId('jk-params');
  await expect(form).toBeVisible();
  await form.locator('[data-param="GREETING"]').fill(MARK);
  await form.locator('[data-param="SLEEP_SECONDS"]').fill('12');
  await form.locator('[data-param="TARGET"]').selectOption('staging');
  await page.getByTestId('jk-params-build').click();
  const asked = await confirmDialog(page, 'Build?', 'Build');
  expect(asked).toContain(`GREETING = ${MARK}`);
  expect(asked).toContain('TARGET = staging');
  // The build opens while it runs: a running stage, the log growing.
  const build = page.getByTestId('jk-build');
  await expect(build).toHaveAttribute('data-result', 'running', { timeout: 60_000 });
  await expect(page.locator('[data-testid="jk-stage"][data-status="running"]').first()).toBeVisible({ timeout: 30_000 });
  await expectInBuildLog(page, `${MARK} from demo-lib`);
  await shot(page, 'desktop-dark-running-build');
  await expect(build).toHaveAttribute('data-result', 'succeeded', { timeout: 90_000 });
  succeeded = Number(await build.getAttribute('data-number'));
  await expectInBuildLog(page, 'Finished: SUCCESS');
  await expect(page.locator('[data-testid="jk-stage"][data-stage="Archive"]')).toHaveAttribute('data-status', 'succeeded');
  await shot(page, 'desktop-dark-finished-build');
  await page.getByRole('tab', { name: /Artefacts/ }).click();
  await expect(page.getByTestId('jk-artefacts')).toContainText('out/app.txt');
  const dl = page.waitForEvent('download');
  await page.getByTestId('jk-artefacts').getByRole('button', { name: 'Download' }).click();
  const file = await dl;
  expect(file.suggestedFilename()).toBe('app.txt');
  expect(readFileSync((await file.path())!, 'utf8')).toBe('artefact\n');
  await page.emulateMedia({ colorScheme: 'light' });
});

test('aborts a running build after the confirmation', async ({ page }) => {
  await page.addInitScript((id) => {
    localStorage.setItem('otto.lastSelection.jenkins.controller', id);
  }, ids.builder);
  await openPage(page, 'ci');
  await openJenkinsJob(page, 'team/app');
  await page.getByTestId('jk-build-btn').click();
  await page.getByTestId('jk-params').locator('[data-param="SLEEP_SECONDS"]').fill('300');
  await page.getByTestId('jk-params-build').click();
  await confirmDialog(page, 'Build?', 'Build');
  const build = page.getByTestId('jk-build');
  await expect(build).toHaveAttribute('data-result', 'running', { timeout: 60_000 });
  await expectInBuildLog(page, 'sleep');
  const n = await build.getAttribute('data-number');
  await page.getByRole('button', { name: 'More actions' }).click();
  await page.getByRole('menuitem', { name: `Abort #${n}…` }).click();
  await confirmDialog(page, 'Abort?', 'Abort');
  await expect(build).toHaveAttribute('data-result', 'aborted', { timeout: 15_000 });
  await shot(page, 'desktop-light-aborted');
});

test('rebuilds a build with the same parameters', async ({ page }) => {
  await page.addInitScript((id) => localStorage.setItem('otto.lastSelection.jenkins.controller', id), ids.builder);
  await openPage(page, 'ci');
  await openJenkinsJob(page, 'team/app');
  await page.getByTestId('jk-build-pick').click();
  await page.getByRole('menuitemcheckbox', { name: new RegExp(`^#${succeeded} ·`) }).click();
  const build = page.getByTestId('jk-build');
  await expect(build).toHaveAttribute('data-number', String(succeeded));
  await page.getByRole('button', { name: 'More actions' }).click();
  await page.getByRole('menuitem', { name: `Rebuild #${succeeded}…` }).click();
  await confirmDialog(page, 'Rebuild?', 'Rebuild');
  await expect.poll(async () => Number(await build.getAttribute('data-number')), { timeout: 30_000 }).toBeGreaterThan(succeeded);
  await expect(build).toContainText(`Rebuilt #${succeeded}`);
  await page.getByTestId('jk-build-params').click();
  await expect(page.locator('.ctx-menu')).toContainText(`GREETING=${MARK}`);
  await page.keyboard.press('Escape');
  await expect(build).toHaveAttribute('data-result', 'succeeded', { timeout: 90_000 });
});

test('on a prod controller Build asks for the job name; a wrong name sends nothing', async ({ page }) => {
  const { ctx, base } = api!;
  const c = `${base}/api/v1/jenkins/controllers/${ids.builder}`;
  expect((await ctx.patch(c, { data: { environment: 'prod' } })).ok()).toBeTruthy();
  try {
    await page.addInitScript((id) => localStorage.setItem('otto.lastSelection.jenkins.controller', id), ids.builder);
    await openPage(page, 'ci');
    await openJenkinsJob(page, 'team/app');
    const before = await page.getByTestId('jk-build').getAttribute('data-number');
    await page.getByTestId('jk-build-btn').click();
    await page.getByTestId('jk-params-build').click();
    const dlg = page.getByRole('dialog', { name: 'Build on production?' });
    await expect(dlg).toContainText('Type “team/app” to confirm.');
    await shot(page, 'desktop-light-prod-typed-confirm');
    await dlg.getByRole('textbox').fill('team');
    await dlg.getByRole('button', { name: 'Build', exact: true }).click();
    await expect(page.getByText('Nothing was changed')).toBeVisible();
    const builds = (await (await ctx.get(`${c}/job?job=team/app`)).json()) as { builds: { number: number }[] };
    expect(String(builds.builds[0].number)).toBe(before);
  } finally {
    await ctx.patch(c, { data: { environment: 'dev' } });
  }
});

test('a reader sees no Build, on a prod controller', async ({ page }) => {
  await page.addInitScript((id) => localStorage.setItem('otto.lastSelection.jenkins.controller', id), ids.reader);
  await openPage(page, 'ci');
  await expect(page.getByTestId('jk-build')).toBeVisible({ timeout: 20_000 });
  await openJenkinsJob(page, 'team/app');
  await expect(page.getByTestId('jk-build')).toBeVisible();
  await expect(page.getByTestId('jk-build-btn')).toHaveCount(0);
  await page.getByRole('button', { name: 'More actions' }).click();
  await expect(page.getByRole('menuitem', { name: /Abort|Rebuild|Scan/ })).toHaveCount(0);
  await expect(page.getByRole('menuitem', { name: 'Open in Jenkins' })).toBeVisible();
  await page.keyboard.press('Escape');
  await shot(page, 'desktop-light-reader-prod');
  await page.emulateMedia({ colorScheme: 'dark' });
  await page.reload();
  await expect(page.getByTestId('jk-build')).toBeVisible({ timeout: 20_000 });
  await shot(page, 'desktop-dark-reader-prod');
});

test('an input step: a half-filled answer survives a reload, and Proceed reaches Jenkins', async ({ page }) => {
  const job = 'acme/platform/deploy/web-declarative';
  const { ctx, base } = api!;
  const c = `${base}/api/v1/jenkins/controllers/${ids.builder}`;
  const r = await ctx.post(`${c}/build`, { data: { job, confirm_name: job } });
  test.skip(r.status() === 404, `the sandbox has no ${job} (an older casc)`);
  expect(r.ok(), await r.text()).toBeTruthy();
  const { queue_id } = (await r.json()) as { queue_id: number };
  let n = 0;
  await expect
    .poll(async () => ((n = ((await (await ctx.get(`${c}/queue/${queue_id}`)).json()) as { build_number?: number }).build_number ?? 0)), { timeout: 90_000 })
    .toBeGreaterThan(0);
  await page.addInitScript((id) => localStorage.setItem('otto.lastSelection.ci.connection', id), ids.builder);
  await openPage(page, 'ci');
  await page.getByTestId('jk-filter').fill('web-declarative');
  await page.getByTestId(`jk-job-${job}`).locator('[data-side-row]').click();
  await page.getByTestId('jk-filter').fill('');
  await expect(page.getByTestId('jk-build')).toHaveAttribute('data-number', String(n), { timeout: 20_000 });
  const banner = page.getByTestId('jk-input-banner');
  await expect(banner).toContainText('Deploy web to staging?', { timeout: 60_000 });
  const dlg = page.getByTestId('jk-input');
  await banner.getByRole('button', { name: 'Answer…' }).click();
  await dlg.getByRole('textbox', { name: /TAG/ }).fill(MARK);
  await dlg.getByRole('combobox', { name: /SIZE/ }).selectOption('large');
  // Leave and come back (a reload): the half-filled answer is kept.
  await page.keyboard.press('Escape');
  await page.reload();
  await banner.getByRole('button', { name: 'Answer…' }).click();
  await expect(dlg.getByRole('textbox', { name: /TAG/ })).toHaveValue(MARK);
  await expect(dlg.getByRole('combobox', { name: /SIZE/ })).toHaveValue('large');
  await expect(dlg).toContainText('input step. Your answer is sent to Jenkins as Otto Builder');
  await shot(page, 'desktop-light-input-step');
  await page.getByTestId('jk-input-proceed').click();
  await confirmDialog(page, 'Deploy?', 'Deploy');
  await expect(banner).toBeHidden({ timeout: 30_000 });
  // What Jenkins received, from the build's own log.
  const auth = 'Basic ' + Buffer.from(`otto-builder:${sb!.env.OTTO_JS_BUILDER_TOKEN}`).toString('base64');
  await expect
    .poll(async () => (await fetch(`${sb!.url}/job/${job.split('/').join('/job/')}/${n}/consoleText`, { headers: { authorization: auth } })).text(), { timeout: 60_000 })
    .toContain(`DEPLOYED TAG=${MARK} SIZE=large DRY=false`);
});

test('phone: the job list is the page, a job pushes its build', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.addInitScript((id) => localStorage.setItem('otto.lastSelection.jenkins.controller', id), ids.builder);
  await openPage(page, 'ci');
  await expect(page.getByTestId('jk-filter')).toBeVisible({ timeout: 20_000 });
  await shot(page, 'phone-light-jobs');
  await openJenkinsJob(page, 'team/app');
  await expect(page.getByTestId('jk-build')).toBeVisible({ timeout: 20_000 });
  await expect(page.getByTestId('jk-build')).toBeInViewport();
  await shot(page, 'phone-light-build');
  await page.emulateMedia({ colorScheme: 'dark' });
  await page.reload();
  // The job stays open across the reload (kept view state).
  await expect(page.getByTestId('jk-build')).toBeVisible({ timeout: 20_000 });
  await expect(page.getByTestId('jk-build-pick')).toBeVisible();
  await shot(page, 'phone-dark-build');
  const scrollW = await page.evaluate(() => document.documentElement.scrollWidth);
  expect(scrollW).toBeLessThanOrEqual(390);
});
