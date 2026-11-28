import { test, expect, type Page, type APIRequestContext } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { apiCtx, seedWorkspace } from './seed';
import { editorSelectAll, expectFullyInViewport, openPage } from './helpers';

// ─────────────────────────────────────────────────────────────────────────────
// Jenkins "Try on controller (Replay)…" and "Diagnose with an agent" — REAL
// end-to-end against the Jenkins sandbox (dev/jenkins-sandbox, design
// jenkins-devops.md §4 layers 3 + 4), desktop-browser only. Skips (never
// fails) when the sandbox env file is missing or the controller is down.
//   1. IDE: a clone of team/app's repository; edit the Jenkinsfile WITHOUT
//      saving, add a harmless deploy marker on purpose; editor ⋯ → Try on
//      controller → default job team/app (its last build checked out the
//      remote) → the diff and the marker → Replay → the Jenkins page opens
//      on the replayed build, whose log has the edit.
//   2. Jenkins page ⋯ Replay… on a PROD controller: edit, review, the typed
//      job name (a wrong one sends nothing); the Rebuild-only user sees the
//      entry disabled with the reason.
//   3. Diagnose a failed build: the exact first message (secret redacted),
//      started with the e2e harness's stand-in agent (otto-fake-claude echoes
//      it back — no real agent CLI runs), then docked in the IDE.
// Run: cd ui && OTTO_E2E_BIN=<ottod> npx playwright test desktop-jenkins-replay --project=desktop-browser
// Screenshots go to OTTO_E2E_SHOTS when set.
// ─────────────────────────────────────────────────────────────────────────────

test.describe.configure({ mode: 'serial', timeout: 300_000 });

const ENV_FILE = process.env.OTTO_JENKINS_SANDBOX_ENV ?? join(process.env.TMPDIR ?? tmpdir(), 'otto-jenkins-sandbox.env');
const SHOTS = process.env.OTTO_E2E_SHOTS ?? '';
const MARK = `otto-replay-${Date.now().toString(36)}`;
/** A fake GitHub token passed as a parameter: it must not reach the agent. */
const FAKE_SECRET = 'ghp_0123456789abcdefghijABCDEFGHIJ012345';
const REMOTE = 'git://otto-jenkins-sandbox-git/app.git';

let env: Record<string, string> | null = null;
let api: { ctx: APIRequestContext; base: string } | null = null;
const ids: Record<string, string> = {};
let clone = '';

function readEnv(): Record<string, string> | null {
  if (!existsSync(ENV_FILE)) return null;
  const e = Object.fromEntries(
    readFileSync(ENV_FILE, 'utf8')
      .split('\n')
      .filter((l) => l.includes('='))
      .map((l) => [l.slice(0, l.indexOf('=')), l.slice(l.indexOf('=') + 1)]),
  );
  return e.JENKINS_SANDBOX_URL && e.OTTO_JS_BUILDER_TOKEN ? e : null;
}

async function shot(page: Page, name: string): Promise<void> {
  if (!SHOTS) return;
  mkdirSync(SHOTS, { recursive: true });
  await page.screenshot({ path: join(SHOTS, `${name}.png`), animations: 'disabled' });
}

async function addController(key: string, user: string, token: string, environment = 'dev'): Promise<void> {
  const { ctx, base } = api!;
  const r = await ctx.post(`${base}/api/v1/jenkins/controllers`, {
    data: { name: `sandbox ${user}`, url: env!.JENKINS_SANDBOX_URL, username: user, token, allow_private: true, environment },
  });
  expect(r.ok(), await r.text()).toBeTruthy();
  ids[key] = ((await r.json()) as { id: string }).id;
}

async function setEnvironment(key: string, environment: string): Promise<void> {
  const r = await api!.ctx.patch(`${api!.base}/api/v1/jenkins/controllers/${ids[key]}`, { data: { environment } });
  expect(r.ok(), await r.text()).toBeTruthy();
}

/** Start team/app through Otto's API and wait until it finishes. */
async function runApp(parameters: Record<string, string>): Promise<number> {
  const { ctx, base } = api!;
  const c = `${base}/api/v1/jenkins/controllers/${ids.builder}`;
  const r = await ctx.post(`${c}/build`, { data: { job: 'team/app', parameters, confirm_name: 'team/app' } });
  expect(r.ok(), await r.text()).toBeTruthy();
  const { queue_id } = (await r.json()) as { queue_id: number };
  let n = 0;
  await expect.poll(async () => ((n = ((await (await ctx.get(`${c}/queue/${queue_id}`)).json()) as { build_number?: number }).build_number ?? 0)), { timeout: 90_000 }).toBeGreaterThan(0);
  await expect.poll(async () => ((await (await ctx.get(`${c}/build?job=team/app&number=${n}`)).json()) as { detail: { building: boolean } }).detail.building, { timeout: 120_000 }).toBe(false);
  return n;
}

/** The script + a deploy marker added on purpose (harmless: it only echoes). */
function edited(script: string): string {
  return script.replace(
    'sayHello(params.GREETING)',
    `sayHello(params.GREETING)\n                echo '${MARK}'\n                sh 'echo would deploy with: kubectl apply -f k8s/'`,
  );
}

test.beforeAll(async () => {
  env = readEnv();
  if (!env) return;
  const up = await fetch(`${env.JENKINS_SANDBOX_URL}/login`).then((r) => r.ok).catch(() => false);
  if (!up) {
    env = null;
    return;
  }
  const { ctx, base } = await apiCtx();
  api = { ctx, base };
  await addController('builder', 'otto-builder', env.OTTO_JS_BUILDER_TOKEN);
  // A clone of team/app's repository exactly as the sandbox serves it (its
  // commit is the one Jenkins built), with the remote Jenkins knows.
  // OTTO_E2E_JK_BARE: a copy of the sandbox's bare repo made beforehand
  // (docker cp needs the real HOME's docker context; the run may not have it).
  const dir = mkdtempSync(join(tmpdir(), 'otto-e2e-jk-'));
  const bare = process.env.OTTO_E2E_JK_BARE ?? join(dir, 'app.git');
  if (!process.env.OTTO_E2E_JK_BARE) execFileSync('docker', ['cp', 'otto-jenkins-sandbox-git:/srv/git/app.git', bare]);
  clone = join(dir, 'app');
  execFileSync('git', ['clone', '-q', bare, clone]);
  execFileSync('git', ['-C', clone, 'remote', 'set-url', 'origin', REMOTE]);
  const ws = await seedWorkspace(ctx, base, 'Jenkins E2E');
  const r = await ctx.post(`${base}/api/v1/workspaces/${ws}/repos`, { data: { path: clone, name: 'app' } });
  expect(r.ok(), await r.text()).toBeTruthy();
});

test.beforeEach(async ({}, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
  test.skip(!env, `no Jenkins sandbox (env file ${ENV_FILE} or the controller is down)`);
});

test.afterAll(async () => {
  if (!api) return;
  for (const id of Object.values(ids)) await api.ctx.delete(`${api.base}/api/v1/jenkins/controllers/${id}`).catch(() => {});
});

test('IDE: Try on controller replays the unsaved Jenkinsfile on its job, after the diff and the deploy markers', async ({ page }) => {
  const base = await runApp({});
  const file = join(clone, 'Jenkinsfile');
  await page.goto(`/#/ide?root=${encodeURIComponent(clone)}&file=${encodeURIComponent(file)}`);
  await expect(page.locator('.cm-content').first()).toContainText('sayHello(params.GREETING)', { timeout: 30_000 });
  await page.locator('.cm-content').first().click();
  await page.keyboard.press(await editorSelectAll(page));
  await page.keyboard.insertText(edited(readFileSync(file, 'utf8')));
  await expect(page.locator('.cm-content').first()).toContainText(MARK);
  // The editor ⋯ (the tab's menu) of the unsaved Jenkinsfile.
  await page.locator('.ide-tab.active .ide-tab-btn').click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Try on controller (Replay)…' }).click();
  const dlg = page.getByRole('dialog', { name: 'Try on controller (Replay)' });
  await expect(dlg.getByTestId('jk-replay-target')).toHaveText(`team/app #${base}`, { timeout: 30_000 });
  await expect(dlg).toContainText('Jenkinsfile (with unsaved edits)');
  const markers = dlg.getByTestId('jk-replay-markers');
  await expect(markers).toContainText('Deploys · stage Build');
  await expect(markers).toContainText('kubectl apply -f k8s/');
  const diff = dlg.getByTestId('jk-replay-diff');
  await expect(diff.locator('.drow.add')).toHaveCount(2);
  await expect(diff).toContainText(MARK);
  await expect(dlg).toContainText('as “otto-builder”');
  await expectFullyInViewport(page, dlg);
  await shot(page, 'desktop-light-ide-replay-confirm');
  await page.emulateMedia({ colorScheme: 'dark' });
  await shot(page, 'desktop-dark-ide-replay-confirm');
  await page.emulateMedia({ colorScheme: 'light' });
  await dlg.getByTestId('jk-replay-go').click();
  // The Jenkins page opens on the replayed build and streams its log.
  const build = page.getByTestId('jk-build');
  await expect.poll(async () => Number(await build.getAttribute('data-number')), { timeout: 60_000 }).toBeGreaterThan(base);
  await expect(build).toContainText(`Replayed #${base}`);
  await expect(build).toHaveAttribute('data-result', 'succeeded', { timeout: 90_000 });
  // The edit ran: the Build stage's own log (the whole log is virtualized).
  await page.locator('[data-testid="jk-stage"][data-stage="Build"]').click();
  await expect(page.getByTestId('jk-log')).toContainText(MARK, { timeout: 30_000 });
  await expect(page.getByTestId('jk-log')).toContainText('would deploy with: kubectl apply');
  await shot(page, 'desktop-light-replayed-build');
});

test('Jenkins page ⋯ Replay… on a prod controller asks for the typed job name; a wrong one sends nothing', async ({ page }) => {
  await setEnvironment('builder', 'prod');
  await page.addInitScript((id) => localStorage.setItem('otto.lastSelection.jenkins.controller', id), ids.builder);
  await openPage(page, 'jenkins');
  await page.getByTestId('jk-job-team/app').click();
  const build = page.getByTestId('jk-build');
  await expect(build).toHaveAttribute('data-result', /succeeded|failed/, { timeout: 30_000 });
  const n = Number(await build.getAttribute('data-number'));
  await page.getByRole('button', { name: 'More actions' }).click();
  const item = page.getByRole('menuitem', { name: `Replay #${n}…` });
  await expect(item).toBeEnabled({ timeout: 15_000 });
  await item.click();
  const dlg = page.getByRole('dialog', { name: `Replay team/app #${n}` });
  const script = dlg.getByTestId('jk-replay-script');
  await expect(script).toHaveValue(/sayHello\(params\.GREETING\)/, { timeout: 30_000 });
  await script.fill(edited(await script.inputValue()));
  await dlg.getByTestId('jk-replay-review').click();
  const review = page.getByRole('dialog', { name: 'Try on controller (Replay)' });
  await expect(review.getByTestId('jk-replay-markers')).toContainText('kubectl apply');
  await expect(review.locator('.facts')).toContainText('prod');
  await shot(page, 'desktop-light-prod-replay-review');
  await review.getByTestId('jk-replay-go').click();
  const typed = page.getByRole('dialog', { name: 'Replay on production?' });
  await expect(typed).toContainText('Type “team/app” to confirm.');
  await shot(page, 'desktop-light-prod-replay-typed');
  await typed.getByRole('textbox').fill('team');
  await typed.getByRole('button', { name: 'Replay', exact: true }).click();
  await expect(page.getByText('Nothing was changed')).toBeVisible();
  await expect(build).toHaveAttribute('data-number', String(n));
  // The right name replays.
  await review.getByTestId('jk-replay-go').click();
  await typed.getByRole('textbox').fill('team/app');
  await typed.getByRole('button', { name: 'Replay', exact: true }).click();
  await expect.poll(async () => Number(await build.getAttribute('data-number')), { timeout: 60_000 }).toBeGreaterThan(n);
  await expect(build).toContainText(`Replayed #${n}`);
  await setEnvironment('builder', 'dev');
});

test('the Rebuild-only user sees Replay disabled with the reason', async ({ page }) => {
  await setEnvironment('builder', 'dev');
  await addController('noreplay', 'otto-builder-noreplay', env!.OTTO_JS_NOREPLAY_TOKEN);
  await page.addInitScript((id) => localStorage.setItem('otto.lastSelection.jenkins.controller', id), ids.noreplay);
  await openPage(page, 'jenkins');
  await page.getByTestId('jk-job-team/app').click();
  const build = page.getByTestId('jk-build');
  await expect(build).toHaveAttribute('data-result', /succeeded|failed/, { timeout: 30_000 });
  const n = Number(await build.getAttribute('data-number'));
  // The open build's Replay page has been read (the menu is drawn once).
  await expect.poll(async () => {
    await page.getByRole('button', { name: 'More actions' }).click();
    const disabled = await page.getByRole('menuitem', { name: `Replay #${n}…` }).isDisabled();
    if (!disabled) await page.keyboard.press('Escape');
    return disabled;
  }, { timeout: 15_000 }).toBe(true);
  const item = page.getByRole('menuitem', { name: `Replay #${n}…` });
  await item.hover();
  await expect(item).toHaveAttribute('title', /“?otto-builder-noreplay"? may rebuild team\/app but not replay it \(Run\/Replay permission\)/);
  await shot(page, 'desktop-light-noreplay-disabled');
  await page.keyboard.press('Escape');
  await api!.ctx.delete(`${api!.base}/api/v1/jenkins/controllers/${ids.noreplay}`);
  delete ids.noreplay;
});

test('Diagnose with an agent: the stand-in agent gets the bounded, redacted context and its thread docks in the IDE', async ({ page }) => {
  const failed = await runApp({ FAIL_TESTS: 'true', GREETING: FAKE_SECRET });
  await page.addInitScript((id) => localStorage.setItem('otto.lastSelection.jenkins.controller', id), ids.builder);
  await openPage(page, 'jenkins');
  const build = page.getByTestId('jk-build');
  await expect(build).toHaveAttribute('data-number', String(failed), { timeout: 30_000 });
  await page.getByTestId('jk-diagnose-btn').click();
  const aside = page.getByTestId('jk-diagnose');
  const consent = aside.getByTestId('jk-diagnose-consent');
  await expect(consent).toContainText('1 secret redacted', { timeout: 30_000 });
  await expect(consent).toContainText('Jenkinsfile at the build’s commit from app');
  await consent.getByText('Show what the agent receives').click();
  const prompt = consent.getByTestId('jk-diagnose-prompt');
  await expect(prompt).toContainText(`team/app #${failed} on Jenkins controller sandbox otto-builder failed in stage “Unit”`);
  await expect(prompt).toContainText('GREETING=[redacted]');
  await expect(prompt).toContainText('npm test failed');
  await expect(prompt).toContainText('Jenkinsfile at ');
  const sent = (await prompt.textContent()) ?? '';
  expect(sent).not.toContain(FAKE_SECRET);
  if (SHOTS) writeFileSync(join(SHOTS, 'diagnose-prompt.txt'), sent);
  await shot(page, 'desktop-light-diagnose-consent');
  await aside.getByRole('button', { name: 'Start the diagnosis' }).click();
  // otto-fake-claude answers with the exact text it received.
  await expect(aside.getByText('npm test failed').last()).toBeVisible({ timeout: 60_000 });
  await expect(aside).toContainText('GREETING=[redacted]');
  await expect(aside).not.toContainText(FAKE_SECRET);
  await expect(aside.getByText('Finished')).toBeVisible({ timeout: 60_000 });
  await shot(page, 'desktop-light-diagnose-thread');
  await page.emulateMedia({ colorScheme: 'dark' });
  await shot(page, 'desktop-dark-diagnose-thread');
  await page.emulateMedia({ colorScheme: 'light' });
  await aside.getByTestId('jk-diagnose-ide').click();
  await expect(page).toHaveURL(/#\/ide/);
  await expect(page.getByTestId('jenkins-console')).toBeHidden({ timeout: 30_000 });
  // The IDE on the clone, its agent dock showing this thread.
  await expect(page.getByText('Diagnose why the Jenkins build').first()).toBeVisible({ timeout: 30_000 });
  await shot(page, 'desktop-light-diagnose-in-ide');
});

test('phone: the Replay confirmation fits the screen', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.addInitScript((id) => localStorage.setItem('otto.lastSelection.jenkins.controller', id), ids.builder);
  await openPage(page, 'jenkins');
  await page.getByTestId('jk-job-team/app').click();
  const build = page.getByTestId('jk-build');
  await expect(build).toBeVisible({ timeout: 30_000 });
  const n = Number(await build.getAttribute('data-number'));
  await page.getByRole('button', { name: 'More actions' }).last().click();
  await page.getByRole('menuitem', { name: `Replay #${n}…` }).click();
  const dlg = page.getByRole('dialog', { name: `Replay team/app #${n}` });
  const script = dlg.getByTestId('jk-replay-script');
  await expect(script).toHaveValue(/pipeline/, { timeout: 30_000 });
  await script.fill(edited(await script.inputValue()));
  await dlg.getByTestId('jk-replay-review').click();
  const review = page.getByRole('dialog', { name: 'Try on controller (Replay)' });
  await expect(review.getByTestId('jk-replay-markers')).toBeVisible();
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(390);
  await shot(page, 'phone-light-replay-review');
  await page.emulateMedia({ colorScheme: 'dark' });
  await shot(page, 'phone-dark-replay-review');
});
