import { test, expect, type APIRequestContext } from '@playwright/test';
import { execFileSync, spawn } from 'node:child_process';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { apiCtx, tempDir } from './seed';

// Security Review on a REAL isolated daemon (no route mocks): two loopback
// fixture targets (ui/e2e/fixtures/security-targets.mjs, the Node twin of
// otto-security's review fixture), the set-up wizard on Factory's New
// work item (pick, confirm the addresses, test a login), Create, and the run on the fake Claude
// that declines every turn. Otto's own checks still confirm the IDOR, the
// Findings tab shows it with its requests, and the SARIF export downloads
// without a password or token in it.

const FIXTURE = fileURLToPath(new URL('./fixtures/security-targets.mjs', import.meta.url));
const ALICE = ['alice', 'alice-Pa55-7f3c9e'];
const BOB = ['bob', 'bob-Pa55-2a81d4'];
const PARTNER_TOKEN = 'partner-static-4b1e2f90aa';

async function post(ctx: APIRequestContext, url: string, data: unknown): Promise<any> {
  const r = await ctx.post(url, { data });
  expect(r.ok(), `POST ${url} → ${r.status()} ${await r.text()}`).toBe(true);
  return r.json();
}

const login = (name: string, role: string, [username, password]: string[]) => ({
  name, role, kind: 'login',
  login: { method: 'POST', path: '/api/login', content_type: 'application/json', body_template: '{"username":"{{username}}","password":"{{password}}"}', vars: {}, extract: { from: 'json', name: '$.data.token' } },
  inject: { as: 'bearer', name: '' },
  secret: { username, password },
});

test('Security Review: two confirmed targets, every agent declines, Otto confirms the IDOR and the SARIF downloads', async ({ page }) => {
  test.setTimeout(240_000);
  // The two origins, and every token the api hands out.
  const fixture = spawn(process.execPath, [FIXTURE], { stdio: ['pipe', 'pipe', 'inherit'] });
  const tokens: string[] = [];
  const urls = new Promise<{ apiUrl: string; partnerUrl: string }>((resolve) => {
    let buf = '';
    fixture.stdout.on('data', (d: Buffer) => {
      buf += d.toString();
      const lines = buf.split('\n');
      buf = lines.pop() ?? '';
      for (const line of lines) {
        const msg = JSON.parse(line);
        if (msg.token) tokens.push(msg.token);
        else resolve(msg);
      }
    });
  });
  let dispose = async () => {};
  try {
    const { apiUrl, partnerUrl } = await urls;
    const { ctx, base } = await apiCtx();
    dispose = () => ctx.dispose();
    // A git repository with the two services' sources (the route discovery reads them).
    const root = tempDir('otto-e2e-security-');
    const sources: Record<string, string> = {
      api: "const router = express.Router();\nrouter.get('/api/public/orders', listOrders);\nrouter.get('/api/my/orders', requireAuth, myOrders);\nrouter.get('/api/orders/:id', requireAuth, getOrder);\nrouter.get('/api/legacy/me', requireAuth, legacyMe);\n",
      partner: "const router = express.Router();\nrouter.get('/v1/me', requireAuth, me);\n",
    };
    for (const [repo, code] of Object.entries(sources)) {
      mkdirSync(join(root, repo));
      writeFileSync(join(root, repo, 'server.js'), code);
    }
    const git = (...args: string[]) => execFileSync('git', ['-C', root, '-c', 'user.name=e2e', '-c', 'user.email=e2e@example.test', ...args]);
    git('init', '-q');
    git('add', '-A');
    git('commit', '-qm', 'services');
    const workspaceId = (await post(ctx, `${base}/api/v1/workspaces`, { name: 'Security review', root_path: root })).id as string;
    await post(ctx, `${base}/api/v1/workspaces/${workspaceId}/repos`, { path: root, name: 'services' });
    // The targets and accounts, through the person-only routes the wizard uses.
    const target = (name: string, base_url: string) =>
      post(ctx, `${base}/api/v1/workspaces/${workspaceId}/security-targets`, {
        name, base_url, repo_path: join(root, name), environment: 'local', unsafe_methods_ok: false, path_excludes: [], expected: [], rate_rps: 20,
      });
    const api = await target('api', apiUrl);
    const partner = await target('partner', partnerUrl);
    const alice = await post(ctx, `${base}/api/v1/security-targets/${api.id}/profiles`, login('alice', 'primary', ALICE));
    await post(ctx, `${base}/api/v1/security-targets/${api.id}/profiles`, login('bob', 'secondary', BOB));
    await post(ctx, `${base}/api/v1/security-targets/${partner.id}/profiles`, {
      name: 'operator', role: 'primary', kind: 'static', login: null, inject: { as: 'header', name: 'x-partner-key' }, secret: { value: PARTNER_TOKEN },
    });

    const errors: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    await page.addInitScript((id) => {
      localStorage.setItem('otto_workspace', id);
      localStorage.setItem('otto_firstrun_dismissed', '1');
    }, workspaceId);
    await page.goto('/#/factory/new');
    await page.getByLabel('What should change?').fill('Review the api and the partner\nOTTO_FAKE: reply {"declined":{"reason":"not in this test"}}');
    await page.getByTestId('factory-flow').click({ timeout: 45_000 });
    await page.getByTestId('pick-security-audit').click();
    const card = page.getByTestId('factory-security');
    await card.getByRole('button', { name: 'Set up…' }).click();

    // 1. Scope: the live checks only (no source scanners to download).
    const wizard = page.getByTestId('security-review-setup');
    await expect(wizard).toBeVisible({ timeout: 20_000 });
    for (const key of ['sast', 'deps', 'secrets', 'iac']) await wizard.getByTestId(`srs-check-${key}`).uncheck();
    await expect(wizard.getByTestId('srs-check-dast')).toBeChecked();
    await page.getByTestId('srs-next').click();

    // 2. Targets: pick both, review and confirm each one's loopback address.
    for (const t of [api, partner]) {
      const row = wizard.getByTestId(`srs-target-${t.id}`);
      await row.getByLabel(`Include ${t.name}`).check();
      await expect(row.getByTestId(`srs-target-state-${t.id}`)).toHaveText('Not confirmed');
      await row.getByTestId(`srs-review-${t.id}`).click();
      const panel = wizard.getByTestId('srs-confirm-panel');
      await expect(panel).toContainText('127.0.0.1');
      await expect(panel.getByTestId('srs-confirm')).toBeDisabled();
      await panel.getByLabel(/private/).check();
      await panel.getByTestId('srs-confirm').click();
      await expect(row.getByTestId(`srs-target-state-${t.id}`)).toHaveText('Confirmed');
    }
    await page.getByTestId('srs-next').click();

    // 3. Accounts: the main and second accounts are picked; a login test shows no value.
    await expect(wizard.getByTestId(`srs-primary-${api.id}`)).toHaveValue(alice.id);
    await wizard.getByTestId(`srs-profile-${alice.id}`).getByRole('button', { name: 'Test login' }).click();
    const tested = wizard.getByTestId(`srs-test-${alice.id}`);
    await expect(tested).toContainText('Logged in');
    expect(tokens.length, 'the login test logged in').toBeGreaterThan(0);
    for (const secret of [ALICE[1], ...tokens]) await expect(tested).not.toContainText(secret);
    await page.getByTestId('srs-next').click();

    // 4. Confirm what goes where, then create the item.
    const summary = wizard.getByTestId('srs-summary');
    await expect(summary).toContainText(`api: ${apiUrl}`);
    await expect(summary).toContainText('as alice, bob');
    await expect(summary).toContainText(`partner: ${partnerUrl}`);
    await expect(wizard.getByTestId('srs-block')).toHaveCount(0);
    await page.getByTestId('srs-start').click();
    await expect(wizard).toHaveCount(0);
    await expect(card).toContainText('2 targets');
    const created = page.waitForResponse((r) => /\/factory\/items$/.test(r.url()) && r.request().method() === 'POST');
    await page.getByTestId('factory-create').click();
    const made = await created;
    expect(made.status(), await made.text()).toBeLessThan(300);
    const itemId = (await made.json()).id as string;
    let runId = '';
    await expect.poll(async () => (runId = (await (await ctx.get(`${base}/api/v1/factory/items/${itemId}`)).json()).flow_run_id ?? ''), { timeout: 45_000 }).not.toBe('');

    // The run completes on Otto's checks though every agent declines.
    await page.goto(`/#/factory/run/${runId}`);
    const monitor = page.getByTestId('thread-flow-monitor');
    await expect(monitor.getByTestId('thread-flow-status')).toHaveText('Completed', { timeout: 150_000 });
    const snap = await (await ctx.get(`${base}/api/v1/thread-flows/${runId}`)).json();
    const idor = snap.findings.find((f: any) => f.lens === 'security:d6' && f.meta?.target === 'api');
    expect(idor, JSON.stringify(snap.findings.map((f: any) => [f.lens, f.meta?.target, f.verdict]))).toBeTruthy();
    expect(idor.verdict).toBe('confirmed');
    expect(idor.meta.request_ids).toHaveLength(2);
    expect(snap.findings.some((f: any) => f.meta?.target === 'partner'), 'Otto reported on the second target too').toBe(true);

    // Findings: the confirmed IDOR, with the two requests that show it.
    await monitor.getByTestId('flow-tab-review').click();
    await monitor.getByTestId('flow-findings-verdict').selectOption('confirmed');
    const row = monitor.getByTestId(`flow-finding-${idor.id}`);
    await expect(row).toBeVisible();
    await expect(monitor.getByTestId(`flow-finding-verdict-${idor.id}`)).toHaveText('Confirmed');
    await row.locator('summary').first().click();
    const requests = monitor.getByTestId(`flow-finding-requests-${idor.id}`);
    for (const rid of idor.meta.request_ids) {
      await requests.getByText(rid, { exact: true }).click();
      const record = requests.locator('details', { hasText: rid });
      await expect(record).toContainText(/GET \/api\/orders\/\d+ on api → 200/);
      for (const secret of tokens) await expect(record).not.toContainText(secret);
    }

    // Summary › ⋯ › Export SARIF downloads a SARIF 2.1.0 log without a credential.
    await monitor.getByTestId('flow-tab-summary').click();
    await monitor.getByTestId('flow-security-export').click();
    const download = page.waitForEvent('download');
    await page.getByRole('menuitem', { name: 'Export SARIF' }).click();
    const sarifText = readFileSync((await (await download).path())!, 'utf8');
    const sarif = JSON.parse(sarifText);
    expect(sarif.version).toBe('2.1.0');
    expect(JSON.stringify(sarif.runs[0].results)).toContain('otto:d6');
    for (const secret of [ALICE[1], BOB[1], PARTNER_TOKEN, ...tokens]) expect(sarifText.includes(secret), 'a credential in the SARIF export').toBe(false);
    expect(errors, 'no page errors').toEqual([]);
  } finally {
    fixture.kill();
    await dispose();
  }
});
