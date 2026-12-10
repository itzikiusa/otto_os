import { test, expect, type Page, type APIRequestContext } from '@playwright/test';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { apiCtx } from './seed';
import { expectInBuildLog, openPage, openJenkinsJob } from './helpers';

// ─────────────────────────────────────────────────────────────────────────────
// Jenkins review fixes — REAL end-to-end against the Jenkins sandbox
// (dev/jenkins-sandbox), desktop-browser only; skips without it. A probe job
// (created here as the sandbox admin, deleted after) writes a ~64 MiB console
// and archives a 40 MiB artefact, both over the client's 32 MiB body cap:
// the log opens at its tail and the artefact streams whole. A secret-looking
// build parameter is redacted on the page, in the build view an agent's
// otto.jenkins_get_build reads, and in the audit row. Moving a controller to
// another address asks for the token again; the Add form says who can use it.
//
// Run (sandbox up through heavy.sh dev/jenkins-sandbox/up.sh):
//   cd ui && OTTO_E2E_BIN=<repo>/target/debug/ottod \
//     npx playwright test desktop-jenkins-review-fixes --project=desktop-browser --workers=1
// ─────────────────────────────────────────────────────────────────────────────

test.describe.configure({ mode: 'serial', timeout: 240_000 });

const ENV_FILE = process.env.OTTO_JENKINS_SANDBOX_ENV ?? join(process.env.TMPDIR ?? tmpdir(), 'otto-jenkins-sandbox.env');
const SHOTS = process.env.OTTO_E2E_SHOTS ?? '';
const PROBE = `otto-e2e-big-${Date.now().toString(36)}`;
const CAP = 32 * 1024 * 1024;
const ART = 40 * 1024 * 1024;
// A GitHub-token-shaped value (not a real token): what redaction must catch.
const SECRET = 'ghp_1234567890abcdef1234567890abcdef1234';

let sb: { url: string; env: Record<string, string> } | null = null;
let api: { ctx: APIRequestContext; base: string } | null = null;
let ctl = '';

function readSandbox(): typeof sb {
  if (!existsSync(ENV_FILE)) return null;
  const env = Object.fromEntries(
    readFileSync(ENV_FILE, 'utf8')
      .split('\n')
      .filter((l) => l.includes('='))
      .map((l) => [l.slice(0, l.indexOf('=')), l.slice(l.indexOf('=') + 1)]),
  );
  return env.JENKINS_SANDBOX_URL && env.OTTO_JS_BUILDER_TOKEN && env.OTTO_JS_ADMIN_TOKEN ? { url: env.JENKINS_SANDBOX_URL, env } : null;
}

/** A request to the sandbox controller itself as its admin. */
function jenkins(path: string, init: RequestInit = {}): Promise<Response> {
  const auth = Buffer.from(`admin:${sb!.env.OTTO_JS_ADMIN_TOKEN}`).toString('base64');
  return fetch(`${sb!.url}/${path}`, { ...init, redirect: 'manual', headers: { Authorization: `Basic ${auth}`, ...(init.headers ?? {}) } });
}

async function shot(page: Page, name: string): Promise<void> {
  if (!SHOTS) return;
  mkdirSync(SHOTS, { recursive: true });
  await page.screenshot({ path: join(SHOTS, `${name}.png`), animations: 'disabled' });
}

const c = (): string => `${api!.base}/api/v1/jenkins/controllers/${ctl}`;

/** Wait until build `n` of `job` has finished (through Otto). */
async function finished(job: string, n: number): Promise<void> {
  await expect
    .poll(async () => {
      const r = await api!.ctx.get(`${c()}/build?job=${encodeURIComponent(job)}&number=${n}`);
      return r.ok() ? ((await r.json()) as { detail: { building: boolean } }).detail.building : true;
    }, { timeout: 180_000 })
    .toBe(false);
}

test.beforeAll(async () => {
  test.setTimeout(240_000);
  sb = readSandbox();
  if (!sb) return;
  if (!(await fetch(`${sb.url}/login`).then((r) => r.ok).catch(() => false))) {
    sb = null;
    return;
  }
  const { ctx, base } = await apiCtx();
  api = { ctx, base };
  const r = await ctx.post(`${base}/api/v1/jenkins/controllers`, {
    data: { name: 'sandbox review fixes', url: sb.url, username: 'otto-builder', token: sb.env.OTTO_JS_BUILDER_TOKEN, allow_private: true },
  });
  expect(r.ok(), await r.text()).toBeTruthy();
  ctl = ((await r.json()) as { id: string }).id;
  const script = [
    "node('linux') {",
    "  sh 'for i in $(seq 1 420000); do echo \"big log line $i padding padding padding padding padding padding padding\"; done'",
    `  sh 'head -c ${ART} /dev/urandom > big.bin'`,
    "  archiveArtifacts artifacts: 'big.bin'",
    '}',
  ].join('\n');
  const esc = (s: string): string => s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
  const xml = `<?xml version='1.1' encoding='UTF-8'?><flow-definition plugin="workflow-job"><description>Otto e2e probe (deleted after the run)</description><properties/><definition class="org.jenkinsci.plugins.workflow.cps.CpsFlowDefinition" plugin="workflow-cps"><script>${esc(script)}</script><sandbox>true</sandbox></definition><triggers/><disabled>false</disabled></flow-definition>`;
  const made = await jenkins(`createItem?name=${PROBE}`, { method: 'POST', body: xml, headers: { 'Content-Type': 'application/xml' } });
  expect(made.status, await made.text()).toBe(200);
  expect((await jenkins(`job/${PROBE}/build?delay=0`, { method: 'POST' })).status).toBe(201);
  await expect.poll(async () => (await api!.ctx.get(`${c()}/build?job=${PROBE}&number=1`)).status(), { timeout: 60_000 }).toBe(200);
  await finished(PROBE, 1);
});

test.beforeEach(async ({}, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
  test.skip(!sb, `no Jenkins sandbox (env file ${ENV_FILE} or the controller is down)`);
});

test.afterAll(async () => {
  if (sb) await jenkins(`job/${PROBE}/doDelete`, { method: 'POST' }).catch(() => {});
  if (api && ctl) await api.ctx.delete(c()).catch(() => {});
});

test('a console over 32 MiB opens, whole, through the log engine', async ({ page }) => {
  const head = await jenkins(`job/${PROBE}/1/logText/progressiveText?start=0`, { method: 'HEAD' });
  const size = Number(head.headers.get('x-text-size'));
  expect(size).toBeGreaterThan(CAP);
  // A read of the whole log still hits the cap (what the first read did before).
  expect((await api!.ctx.get(`${c()}/log?job=${PROBE}&number=1&start=1`)).status()).toBe(413);
  const r = await api!.ctx.get(`${c()}/log?job=${PROBE}&number=1&start=0`);
  expect(r.status(), await r.text()).toBe(200);
  const log = (await r.json()) as { text: string; next_offset: number; truncated: boolean; more: boolean };
  expect(log.truncated).toBe(true);
  expect(log.next_offset).toBe(size);
  expect(log.more).toBe(false);
  expect(log.text).toContain('big log line 420000 ');
  // It starts at a whole line (the partial first one is dropped).
  expect(log.text.split('\n')[0]).toMatch(/^(\+ echo )?big log line \d+ padding( padding){6}$/);

  await page.addInitScript(([id, job]) => {
    localStorage.setItem('otto.lastSelection.jenkins.controller', id);
    localStorage.setItem(`otto.lastSelection.jenkins.job.${id}`, job);
  }, [ctl, PROBE]);
  await openPage(page, 'ci');
  await page.getByTestId(`jk-job-${PROBE}`).click();
  await expect(page.getByTestId('jk-build')).toHaveAttribute('data-number', '1', { timeout: 30_000 });
  // The page reads it through the log engine: the whole console, never whole in the page.
  await expect(page.getByTestId('jk-log')).toContainText(/[\d,]+ lines/, { timeout: 60_000 });
  await expectInBuildLog(page, 'big log line 420000 ', 60_000);
  await expectInBuildLog(page, 'Finished: SUCCESS', 60_000);
  await shot(page, 'desktop-light-big-log-tail');
});

test('an artefact over 32 MiB downloads whole', async () => {
  const direct = Buffer.from(await (await jenkins(`job/${PROBE}/1/artifact/big.bin`)).arrayBuffer());
  expect(direct.length).toBe(ART);
  const r = await api!.ctx.get(`${c()}/artifact?job=${PROBE}&number=1&path=big.bin`, { timeout: 120_000 });
  expect(r.status()).toBe(200);
  expect(r.headers()['content-disposition']).toBe('attachment; filename="big.bin"');
  const body = await r.body();
  expect(body.length).toBe(ART);
  const sha = (b: Buffer): string => createHash('sha256').update(b).digest('hex');
  expect(sha(body)).toBe(sha(direct));
});

test('a secret-looking parameter is redacted on the page, for agents and in the audit', async ({ page }) => {
  const r = await api!.ctx.post(`${c()}/build`, { data: { job: 'team/app', parameters: { GREETING: SECRET, FAIL_TESTS: 'false', SLEEP_SECONDS: '0' }, confirm_name: 'team/app' } });
  expect(r.ok(), await r.text()).toBeTruthy();
  const { queue_id } = (await r.json()) as { queue_id: number };
  let n = 0;
  await expect
    .poll(async () => (n = ((await (await api!.ctx.get(`${c()}/queue/${queue_id}`)).json()) as { build_number?: number }).build_number ?? 0), { timeout: 90_000 })
    .toBeGreaterThan(0);
  await finished('team/app', n);
  // What the page and otto.jenkins_get_build read.
  const view = await (await api!.ctx.get(`${c()}/build?job=team/app&number=${n}`)).text();
  expect(view).toContain('"GREETING"');
  expect(view).not.toContain(SECRET);
  // In Jenkins it is there as typed.
  const raw = await (await jenkins(`job/team/job/app/${n}/api/json?tree=actions[parameters[name,value]]`)).text();
  expect(raw).toContain(SECRET);
  // The audit row keeps the name, not the value.
  const audit = await (await api!.ctx.get(`${api!.base}/api/v1/audit-log?action=jenkins.build&limit=20`)).json() as { entries: { target?: string; detail?: unknown }[] };
  const row = audit.entries.find((e) => e.target === ctl && JSON.stringify(e.detail).includes(String(queue_id)));
  expect(row, JSON.stringify(audit.entries.slice(0, 3))).toBeTruthy();
  expect(JSON.stringify(row!.detail)).toContain('GREETING');
  expect(JSON.stringify(row!.detail)).not.toContain(SECRET);

  await page.addInitScript((id) => {
    localStorage.setItem('otto.lastSelection.jenkins.controller', id);
    localStorage.setItem(`otto.lastSelection.jenkins.job.${id}`, 'team/app');
  }, ctl);
  await openPage(page, 'ci');
  await openJenkinsJob(page, 'team/app');
  await page.getByTestId('jk-build-pick').click();
  await page.getByRole('menuitemcheckbox', { name: new RegExp(`^#${n} ·`) }).click();
  await expect(page.getByTestId('jk-build')).toHaveAttribute('data-number', String(n), { timeout: 30_000 });
  await expect(page.getByTestId('jk-build')).not.toContainText(SECRET);
  // The parameters sit behind one chip.
  await page.getByTestId('jk-build-params').click();
  await expect(page.locator('.ctx-menu')).toContainText('GREETING=');
  await expect(page.locator('.ctx-menu')).not.toContainText(SECRET);
  await shot(page, 'desktop-light-redacted-parameter');
});

test('moving a controller to another address asks for the token again', async ({ page }) => {
  const moved = sb!.url.replace('127.0.0.1', 'localhost');
  const r = await api!.ctx.patch(c(), { data: { url: moved } });
  expect(r.status()).toBe(400);
  expect(await r.text()).toContain('paste the API token again');
  expect(((await (await api!.ctx.get(c())).json()) as { url: string }).url).toBe(`${sb!.url}/`);

  await page.emulateMedia({ colorScheme: 'dark' });
  await page.addInitScript((id) => localStorage.setItem('otto.lastSelection.jenkins.controller', id), ctl);
  await openPage(page, 'ci');
  await expect(page.getByTestId('jk-build').or(page.getByText(/No builds/)).first()).toBeVisible({ timeout: 30_000 });
  await page.getByRole('button', { name: 'More actions' }).first().click();
  await page.getByRole('menuitem', { name: /Connections/ }).click();
  const dlg = page.getByTestId('jenkins-controllers');
  await dlg.getByRole('button', { name: 'Edit sandbox review fixes' }).click();
  await expect(page.getByTestId('jenkins-shared-note')).toHaveText(
    'Everyone with CI access in this Otto can use this controller with this token: View can read, Edit can build.',
  );
  await page.locator('#jc-url').fill(moved);
  await expect(page.getByTestId('jenkins-token-again')).toBeVisible();
  await expect(page.getByTestId('jenkins-save')).toBeDisabled();
  await shot(page, 'desktop-dark-token-again');
  await page.locator('#jc-token').fill(sb!.env.OTTO_JS_BUILDER_TOKEN);
  await expect(page.getByTestId('jenkins-token-again')).toBeHidden();
  await expect(page.getByTestId('jenkins-save')).toBeEnabled();
  // Back to the address it was saved for: no token needed.
  await page.locator('#jc-token').fill('');
  await page.locator('#jc-url').fill(sb!.url);
  await expect(page.getByTestId('jenkins-token-again')).toBeHidden();
  await expect(page.getByTestId('jenkins-save')).toBeEnabled();
});
