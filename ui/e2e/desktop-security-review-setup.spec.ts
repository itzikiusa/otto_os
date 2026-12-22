import { test, expect } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import type { AddressInfo } from 'node:net';
import { basename, join } from 'node:path';
import { apiCtx, tempDir } from './seed';

// Security Review › Set up review, driven through the form the way a person
// does it, on a REAL isolated daemon: a Production target (https, the rate
// field disabled, the repository picked with Browse…, no excludes) is added;
// a repository outside the workspace is refused INLINE; an account is added;
// the half-filled wizard survives closing; a set-up that is not confirmed
// cannot be used, so the form still says there are no live targets. The production host is never resolved or
// contacted. A second, local target on an in-test 127.0.0.1 server, whose
// repository lives in ANOTHER workspace, is then confirmed; the review starts
// on the fake Claude with that repository as its source and runs to the end:
// Otto maps its routes, and the pentest lanes get its path.

test('Security Review set-up: Production target from the form, inline errors, account, kept state, Confirm and start', async ({ page }) => {
  test.setTimeout(300_000);
  const mock = createServer((_req, res) => {
    res.writeHead(200, { 'content-type': 'application/json', connection: 'close' });
    res.end('{"ok":true}');
  });
  await new Promise<void>((resolve) => mock.listen(0, '127.0.0.1', resolve));
  const mockUrl = `http://127.0.0.1:${(mock.address() as AddressInfo).port}`;
  const { ctx, base } = await apiCtx();
  let runId = '';
  let watch: ReturnType<typeof setInterval> | undefined;
  try {
    const root = tempDir('otto-e2e-secsetup-');
    mkdirSync(join(root, 'shop'));
    writeFileSync(join(root, 'shop', 'server.js'), "router.get('/api/orders', list);\n");
    const git = (...args: string[]) => execFileSync('git', ['-C', root, '-c', 'user.name=e2e', '-c', 'user.email=e2e@example.test', ...args]);
    git('init', '-q');
    git('add', '-A');
    git('commit', '-qm', 'shop');
    const outside = tempDir('otto-e2e-outside-');
    // A second workspace: the local target's repository lives in it.
    const billing = tempDir('otto-e2e-secsetup-billing-');
    mkdirSync(join(billing, 'api'));
    writeFileSync(join(billing, 'api', 'server.js'), "const router = express.Router();\nrouter.get('/api/invoices', list);\n");
    const other = await ctx.post(`${base}/api/v1/workspaces`, { data: { name: 'Billing', root_path: billing } });
    expect(other.ok(), await other.text()).toBe(true);
    const r = await ctx.post(`${base}/api/v1/workspaces`, { data: { name: 'Security set-up', root_path: root } });
    expect(r.ok(), await r.text()).toBe(true);
    const workspaceId = (await r.json()).id as string;
    const repo = await ctx.post(`${base}/api/v1/workspaces/${workspaceId}/repos`, { data: { path: root, name: 'shop-services' } });
    expect(repo.ok(), await repo.text()).toBe(true);

    const errors: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    const starts: string[] = [];
    page.on('request', (req) => {
      if (req.method() === 'POST' && /\/(thread-flows\/start|factory\/items)$/.test(req.url())) starts.push(req.url());
    });
    await page.addInitScript((id) => {
      localStorage.setItem('otto_workspace', id);
      localStorage.setItem('otto_firstrun_dismissed', '1');
    }, workspaceId);
    await page.goto('/#/factory/new');
    await page.getByLabel('What should change?').fill('Review the shop service\nOTTO_FAKE: reply {"declined":{"reason":"not in this test"}}');
    await page.getByTestId('factory-flow').click({ timeout: 45_000 });
    await page.getByTestId('pick-security-audit').click();
    const summary = page.getByTestId('factory-security');
    const open = summary.getByRole('button', { name: 'Set up…' });
    await expect(summary).toContainText('Static source review: no live targets');
    await open.click();
    const wizard = page.getByTestId('security-review-setup');
    await expect(wizard).toBeVisible({ timeout: 20_000 });
    await page.getByTestId('srs-next').click();

    // 2. Targets: the report's inputs.
    await wizard.getByRole('button', { name: 'Add target' }).click();
    const form = wizard.getByTestId('srs-target-form');
    await form.getByLabel('Name').fill('shop');
    await form.getByLabel('Base URL').fill('https://staging.example.com');
    await form.getByLabel('Environment').selectOption('production');
    await expect(form.getByLabel('Requests per second')).toBeDisabled();
    await expect(form.getByLabel('Requests per second')).toHaveValue('1');
    await expect(form.getByTestId('srs-production-rule')).toContainText('1 req/s');
    // Browse… opens in the workspace folder; pick the service's folder.
    await form.getByRole('button', { name: 'Browse…' }).click();
    const picker = page.getByRole('dialog', { name: 'Choose folder' });
    await picker.getByRole('button', { name: 'shop' }).first().click();
    await expect(picker.locator('nav[aria-label="Folder path"]')).toHaveAttribute('data-path', /shop$/);
    await picker.getByRole('button', { name: 'Use this folder' }).click();
    await expect(picker).toHaveCount(0);
    await expect(form.getByLabel('Repository folder')).toHaveValue(/shop$/);
    await form.getByLabel('Never request (one glob per line)').fill('');
    await form.getByTestId('srs-target-save').click();
    const shopRow = wizard.locator('[data-testid^="srs-target-"]').filter({ hasText: 'shop' }).first();
    await expect(shopRow).toContainText('Not confirmed');
    await expect(shopRow.getByLabel('Include shop')).toBeChecked();

    // A refused save says why, in the form, and the form stays.
    await wizard.getByTestId('srs-add-target').click();
    await form.getByLabel('Name').fill('elsewhere');
    await form.getByLabel('Base URL').fill('https://staging.example.com/api');
    await form.getByLabel('Repository folder').fill(outside);
    await form.getByTestId('srs-target-save').click();
    await expect(form.getByTestId('srs-error')).toContainText('must be a folder inside one of your workspaces');
    // The field offers every workspace's folder, this one first.
    const offered = await wizard.locator('#srs-repo-folders option').evaluateAll((os) => os.map((o) => (o as HTMLOptionElement).value));
    expect(offered[0], offered.join(', ')).toMatch(new RegExp(`${basename(root)}$`));
    expect(offered.some((f) => f.endsWith(basename(billing))), offered.join(', ')).toBe(true);
    await form.getByRole('button', { name: 'Cancel' }).click();
    await expect(wizard.getByTestId('srs-error')).toHaveCount(0);

    // 3. Accounts: a static token for the production target.
    await page.getByTestId('srs-next').click();
    await wizard.getByRole('button', { name: 'Add account' }).click();
    const account = wizard.getByTestId('srs-profile-form');
    await account.getByRole('textbox', { name: 'Name', exact: true }).fill('alice');
    await account.getByLabel('Kind').selectOption('static');
    await account.getByTestId('srs-secret-value').fill('e2e-static-token-7c1d');
    await account.getByTestId('srs-profile-save').click();
    await expect(wizard.locator('[data-testid^="srs-profile-state-"]')).toHaveText('Not tested');
    // Half-fill a second account, then close: it all comes back.
    await wizard.getByRole('button', { name: 'Add account' }).click();
    await account.getByRole('textbox', { name: 'Name', exact: true }).fill('bob');
    await page.getByRole('dialog', { name: 'Set up security review' }).getByRole('button', { name: 'Close' }).click();
    await expect(wizard).toHaveCount(0);
    await expect(summary, 'closing is not using it').toContainText('no live targets');
    await open.click();
    await expect(wizard.getByTestId('srs-profile-form').getByRole('textbox', { name: 'Name', exact: true })).toHaveValue('bob');
    await wizard.getByTestId('srs-profile-form').getByRole('button', { name: 'Cancel' }).click();

    // 4. Confirm: what goes where, and why it cannot start yet.
    await page.getByTestId('srs-next').click();
    await expect(wizard.getByTestId('srs-summary')).toContainText('shop: https://staging.example.com · GET/HEAD/OPTIONS · 1 req/s, ≤ 2000 requests · as alice');
    await expect(wizard.getByTestId('srs-block')).toHaveText('shop is not confirmed: review and confirm its addresses.');
    await expect(page.getByTestId('srs-start')).toBeDisabled();
    await page.getByRole('dialog', { name: 'Set up security review' }).getByRole('button', { name: 'Close' }).click();
    // An unconfirmed set-up never reaches the form; it is still there to finish.
    await expect(summary).toContainText('no live targets');
    await open.click();
    await expect(wizard.getByTestId('srs-block')).toBeVisible();
    expect(starts, 'nothing started').toEqual([]);

    // A local target on the in-test server: confirmed, picked alone, started.
    await page.getByTestId('srs-step-1').click();
    await shopRow.getByLabel('Include shop').uncheck();
    await wizard.getByTestId('srs-add-target').click();
    await form.getByLabel('Name').fill('shop-local');
    await form.getByLabel('Base URL').fill(mockUrl);
    await form.getByLabel('Environment').selectOption('local');
    await form.getByLabel('Repository folder').fill(join(billing, 'api'));
    await form.getByTestId('srs-target-save').click();
    const localRow = wizard.locator('[data-testid^="srs-target-"]').filter({ hasText: 'shop-local' }).first();
    await localRow.getByRole('button', { name: 'Review and confirm' }).click();
    const panel = wizard.getByTestId('srs-confirm-panel');
    await expect(panel).toContainText('127.0.0.1');
    await panel.getByLabel(/private/).check();
    await panel.getByTestId('srs-confirm').click();
    await expect(localRow).toContainText('Confirmed');
    // Scope: the targets' repositories, live checks only (no scanners to download).
    await page.getByTestId('srs-step-0').click();
    for (const key of ['sast', 'deps', 'secrets', 'iac']) await wizard.getByTestId(`srs-check-${key}`).uncheck();
    await wizard.getByLabel('The targets’ repositories').check();
    await page.getByTestId('srs-step-3').click();
    await expect(wizard.getByTestId('srs-block')).toHaveCount(0);
    await page.getByTestId('srs-start').click();
    await expect(wizard).toHaveCount(0);
    await expect(summary).toContainText('1 target');
    expect(starts, 'using a set-up starts nothing').toEqual([]);
    const created = page.waitForResponse((resp) => /\/factory\/items$/.test(resp.url()) && resp.request().method() === 'POST');
    await page.getByTestId('factory-create').click();
    const made = await created;
    expect(made.status(), await made.text()).toBeLessThan(300);
    const itemId = (await made.json()).id as string;
    await expect.poll(async () => (runId = (await (await ctx.get(`${base}/api/v1/factory/items/${itemId}`)).json()).flow_run_id ?? ''), { timeout: 45_000 }).not.toBe('');
    const run = (await (await ctx.get(`${base}/api/v1/thread-flows/${runId}`)).json()).run;
    expect(run.workspace_id).toBe(workspaceId);
    expect(run.config.security.targets).toHaveLength(1);
    expect(run.config.security.authorization).toContain('shop-local');
    expect(run.config.security.authorization).not.toContain('staging.example.com');
    expect(run.config.security.repos, 'admitted with the other workspace\'s repository').toEqual([join(billing, 'api')]);
    // The agents' targets file sits in the run's folder only while it runs.
    let agentTargets: { repo_path?: string }[] = [];
    const targetsFile = join(run.cwd, '.otto', 'context', runId, 'security-targets.json');
    watch = setInterval(() => {
      try {
        agentTargets = JSON.parse(readFileSync(targetsFile, 'utf8'));
      } catch {
        // not written yet, or mid-write
      }
    }, 25);

    // The run goes to the end on the fake Claude, which declines every turn.
    await page.goto(`/#/factory/run/${runId}`);
    const monitor = page.getByTestId('thread-flow-monitor');
    await expect(monitor.getByTestId('thread-flow-status')).toHaveText('Completed', { timeout: 150_000 });
    const report = await (await ctx.get(`${base}/api/v1/thread-flows/runs/${runId}/security/report?format=json`)).json();
    expect(report.coverage.checks.join('\n'), 'Otto read the routes from the other workspace').toMatch(/^D2 shop-local: [1-9]\d* routes$/m);
    expect(report.coverage.lanes.length, 'the pentest lanes ran').toBeGreaterThan(0);
    expect(agentTargets[0]?.repo_path, 'the agents are told where the repository is').toBe(join(billing, 'api'));
    expect(errors, 'no page errors').toEqual([]);
  } finally {
    clearInterval(watch);
    if (runId) await ctx.post(`${base}/api/v1/thread-flows/${runId}/control`, { data: { action: 'cancel' } }).catch(() => undefined);
    mock.close();
    await ctx.dispose();
  }
});
