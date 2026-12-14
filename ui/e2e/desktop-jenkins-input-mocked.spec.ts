import { test, expect, type Page, type Route } from '@playwright/test';
import { createServer, type Server } from 'node:http';
import { mkdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { apiCtx } from './seed';
import { openPage } from './helpers';

// ─────────────────────────────────────────────────────────────────────────────
// Answering an input step with Extended Choice fields, the real Otto path:
// the UI's input calls go to the isolated daemon, which reads a stand-in
// Jenkins (a local HTTP server serving replies captured from the sandbox:
// crates/otto-jenkins/tests/fixtures/inputs) and posts the answer there. The
// rest of the page (job list, build view) is page.route'd as in
// desktop-jenkins-mocked.spec.ts. Asserts the exact body Jenkins receives.
// Screenshots go to OTTO_E2E_SHOTS when set.
// ─────────────────────────────────────────────────────────────────────────────

test.describe.configure({ mode: 'serial', timeout: 90_000 });
const SHOTS = process.env.OTTO_E2E_SHOTS ?? '';
const FX = new URL('../../crates/otto-jenkins/tests/fixtures/inputs/', import.meta.url);
const fx = (name: string) => readFileSync(new URL(name, FX), 'utf8');
// The answered build's replies, keyed by what follows its job's path.
const ANSWERED: Record<string, string> = Object.fromEntries(
  Object.entries(JSON.parse(fx('answered.json')) as Record<string, string>)
    .filter(([k]) => k.includes('/svc-gateway-release/'))
    .map(([k, v]) => [k.replace(/^.*\/svc-gateway-release\//, ''), v]),
);

let server: Server;
let jenkinsUrl = '';
const posts: { path: string; body: string }[] = [];
let ctlId = '';

/** A one-level job name and what follows it: `/job/farm-approval/1/input/` → [farm-approval, 1/input/]. */
function standInReply(job: string, rest: string): string | null {
  if (rest === '1/wfapi/pendingInputActions') return job === 'farm-approval' ? fx('farm-pending.json') : job === 'lanes' ? fx('lanes-pending.json') : '[]';
  if (rest === '1/input/') return job === 'farm-approval' ? fx('farm-input-page.html') : fx('lanes-input-page.html');
  if (job === 'release') return ANSWERED[rest] ?? null;
  if (rest.startsWith('1/api/json')) return '{"actions":[]}';
  return null;
}

test.beforeAll(async () => {
  server = createServer((req, res) => {
    let body = '';
    req.on('data', (c) => (body += c));
    req.on('end', () => {
      const url = req.url ?? '';
      if (req.method === 'POST') {
        posts.push({ path: url, body });
        res.writeHead(200).end();
        return;
      }
      if (url.startsWith('/me/api/json')) {
        res.writeHead(200, { 'content-type': 'application/json' }).end('{"fullName":"Otto Builder"}');
        return;
      }
      const m = /^\/job\/([^/]+)\/(.*)$/.exec(url);
      const reply = m ? standInReply(m[1], m[2]) : null;
      if (reply === null) res.writeHead(404).end('not here');
      else res.writeHead(200, { 'content-type': reply.startsWith('<') || reply.startsWith('\n') ? 'text/html' : 'application/json' }).end(reply);
    });
  });
  await new Promise<void>((ok) => server.listen(0, '127.0.0.1', ok));
  const addr = server.address();
  jenkinsUrl = `http://127.0.0.1:${typeof addr === 'object' && addr ? addr.port : 0}/`;
  const { ctx, base } = await apiCtx();
  const r = await ctx.post(`${base}/api/v1/jenkins/controllers`, {
    data: { name: 'stand-in', url: jenkinsUrl, username: 'otto-builder', token: 'x', allow_private: true, environment: 'dev' },
  });
  expect(r.ok(), await r.text()).toBeTruthy();
  ctlId = ((await r.json()) as { id: string }).id;
});

test.afterAll(async () => {
  const { ctx, base } = await apiCtx();
  if (ctlId) await ctx.delete(`${base}/api/v1/jenkins/controllers/${ctlId}`).catch(() => {});
  server?.close();
});

const NOW = Date.now();
const sum = (number: number, result: string | null, building: boolean) => ({ number, result, building, timestamp: NOW - 60_000, duration_ms: 60_000 });
const job = (name: string, b: ReturnType<typeof sum>) => ({ name, full_name: name, kind: 'pipeline', class: 'pipeline', last_build: b });
const BUILDS: Record<string, ReturnType<typeof sum>> = {
  'farm-approval': sum(1, null, true),
  lanes: sum(1, null, true),
  release: sum(1, 'SUCCESS', false),
};

/** The page's own reads, mocked; the input routes go to the daemon. */
async function page_(page: Page): Promise<void> {
  await page.route('**/api/v1/jenkins/**', async (route: Route) => {
    const url = new URL(route.request().url());
    const p = url.pathname.replace(/^.*\/api\/v1/, '');
    const qp = (k: string) => url.searchParams.get(k);
    if (p.startsWith(`/jenkins/controllers/${ctlId}/input`)) return route.continue();
    if (p === '/jenkins/controllers') {
      return route.fulfill({ json: [{ id: ctlId, name: 'stand-in', url: jenkinsUrl, username: 'otto-builder', has_token: true, environment: 'dev', allow_private: true, prod_pattern: 'prod', created_at: '2026-12-10T00:00:00Z', updated_at: '2026-12-10T00:00:00Z' }] });
    }
    const rest = p.replace(`/jenkins/controllers/${ctlId}/`, '');
    if (rest === 'jobs') return route.fulfill({ json: qp('folder') ? [] : Object.entries(BUILDS).map(([n, b]) => job(n, b)) });
    if (rest === 'status') return route.fulfill({ json: { queue: [], agents: { busy_executors: 0, total_executors: 1, agents: [] }, waiting_input: [{ job: 'farm-approval', number: 1 }, { job: 'lanes', number: 1 }] } });
    if (rest === 'job') return route.fulfill({ json: { builds: [BUILDS[qp('job')!]], parameters: [], can_build: true } });
    if (rest === 'build') {
      const b = BUILDS[qp('job')!];
      const stageStatus = b.building ? 'paused' : 'success';
      return route.fulfill({
        json: {
          detail: { ...b, display_name: '#1', estimated_duration_ms: 60_000, causes: ['Started by user Ada Admin'], parameters: [], changes: [], artifacts: [] },
          stages: { source: 'graph_view', stages: [{ id: '4', name: qp('job') === 'release' ? 'Deploy to production' : 'Approve', status: stageStatus, start_ms: 0, duration_ms: 1200, children: [] }] },
          tests: null,
        },
      });
    }
    return route.fulfill({ status: 404, json: { message: 'not in the stand-in: ' + rest } });
  });
  await page.addInitScript((id) => {
    localStorage.setItem('otto.lastSelection.jenkins.controller', id);
    localStorage.setItem('otto.lastSelection.ci.connection', id);
  }, ctlId);
}

async function shot(page: Page, name: string): Promise<void> {
  if (!SHOTS) return;
  mkdirSync(SHOTS, { recursive: true });
  await page.screenshot({ path: join(SHOTS, name + '.png'), animations: 'disabled' });
}

async function openJob(page: Page, name: string): Promise<void> {
  await openPage(page, 'ci');
  await page.getByTestId(`jk-job-${name}`).locator('[data-side-row]').click();
  await expect(page.getByTestId('jk-build')).toHaveAttribute('data-number', '1', { timeout: 20_000 });
}

/** The `parameter` list of the one answer posted to Jenkins. */
function sentParameters(): unknown {
  expect(posts).toHaveLength(1);
  const json = new URLSearchParams(posts[0].body).get('json')!;
  return (JSON.parse(json) as { parameter: unknown }).parameter;
}

test.beforeEach(async ({}, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
  posts.length = 0;
});

test('Extended Choice checkboxes and a choice: the form Jenkins shows, and the body Jenkins receives', async ({ page }) => {
  await page_(page);
  await openJob(page, 'farm-approval');
  const banner = page.getByTestId('jk-input-banner');
  await expect(banner).toContainText('Ready to production deployment?', { timeout: 20_000 });
  await expect(page.getByTestId('jk-review-input')).toHaveClass(/primary/);
  await expect(banner.getByRole('button')).not.toHaveClass(/primary/);
  await banner.getByRole('button', { name: 'Review approval…' }).click();
  const dlg = page.getByTestId('jk-input');
  await expect(dlg.getByRole('checkbox', { name: 'prod-eu' })).not.toBeChecked();
  await expect(dlg.getByRole('checkbox', { name: 'prod-us' })).not.toBeChecked();
  await expect(dlg).toContainText('Target farm for deployment');
  await expect(dlg.getByRole('combobox', { name: /sure/ })).toHaveValue('No');
  await expect(dlg).toContainText('Your answer is sent to Jenkins as Otto Builder');
  await expect(page.getByTestId('jk-input-proceed')).toHaveText('Start deployment');
  await dlg.getByRole('checkbox', { name: 'prod-us' }).check();
  await dlg.getByRole('combobox', { name: /sure/ }).selectOption('Yes');
  await dlg.getByPlaceholder('farm-approval').fill('farm-approval');
  await shot(page, 'desktop-light-farm-dialog');
  await page.emulateMedia({ colorScheme: 'dark' });
  await shot(page, 'desktop-dark-farm-dialog');
  await page.emulateMedia({ colorScheme: 'light' });
  await page.getByTestId('jk-input-proceed').click();
  const confirm = page.getByRole('dialog', { name: 'Start deployment?' });
  await confirm.getByRole('button', { name: 'Start deployment', exact: true }).click();
  await expect.poll(() => posts.length, { timeout: 20_000 }).toBe(1);
  expect(posts[0].path).toBe('/job/acme/job/platform/job/deploy/job/farm-approval/1/wfapi/inputSubmit?inputId=Farm');
  expect(sentParameters()).toEqual([{ name: 'farm', value: ['prod-us'] }, { name: 'sure', value: 'Yes' }]);
});

test('Extended Choice multi-select, radio and single select keep their defaults and send in page order', async ({ page }) => {
  await page_(page);
  await openJob(page, 'lanes');
  const banner = page.getByTestId('jk-input-banner');
  await expect(banner).toContainText('Which pods, lane and tier?', { timeout: 20_000 });
  await banner.getByRole('button', { name: 'Answer…' }).click();
  const dlg = page.getByTestId('jk-input');
  await expect(dlg.getByRole('checkbox', { name: 'web' })).toBeChecked();
  await expect(dlg.getByRole('radio', { name: 'green' })).toBeChecked();
  await expect(dlg.getByRole('combobox', { name: /TIER/ })).toHaveValue('medium');
  await expect(page.getByTestId('jk-input-proceed')).toHaveText('Roll out');
  await dlg.getByRole('checkbox', { name: 'api' }).check();
  await dlg.getByRole('radio', { name: 'blue' }).check();
  await shot(page, 'desktop-light-lanes-dialog');
  await page.getByTestId('jk-input-proceed').click();
  await page.getByRole('dialog', { name: 'Roll out?' }).getByRole('button', { name: 'Roll out', exact: true }).click();
  await expect.poll(() => posts.length, { timeout: 20_000 }).toBe(1);
  // api ticked after web: sent in the page's order.
  expect(sentParameters()).toEqual([
    { name: 'PODS', value: ['api', 'web'] },
    { name: 'LANE', value: 'blue' },
    { name: 'TIER', value: 'medium' },
  ]);
});

test('phone: the approval sheet', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page_(page);
  await openPage(page, 'ci');
  await page.getByTestId('jk-job-farm-approval').locator('[data-side-row]').click();
  const banner = page.getByTestId('jk-input-banner');
  await expect(banner).toContainText('Ready to production deployment?', { timeout: 20_000 });
  await expect(banner.getByRole('button')).toHaveClass(/primary/);
  await expect(page.getByTestId('jenkins-page').locator('.btn.primary:visible')).toHaveCount(1);
  await banner.getByRole('button', { name: 'Review approval…' }).click();
  const row = page.getByTestId('jk-input').locator('.jk-irow').first();
  await expect(row).toBeVisible();
  expect((await row.boundingBox())!.height).toBeGreaterThanOrEqual(44);
  await shot(page, 'phone-light-farm-dialog');
});

test('a finished build lists who answered each step and when', async ({ page }) => {
  await page_(page);
  await openJob(page, 'release');
  const done = page.getByTestId('jk-input-answered');
  await expect(done).toContainText('Approved by Otto Builder', { timeout: 20_000 });
  await expect(done).toContainText('Approved by Ada Admin');
  await expect(done).toContainText('Deploy to production');
  await shot(page, 'desktop-light-answered');
  await page.emulateMedia({ colorScheme: 'dark' });
  await shot(page, 'desktop-dark-answered');
});
