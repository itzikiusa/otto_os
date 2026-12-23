import { expect, test, type Browser } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { mkdirSync, realpathSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { closeWindows, liveApi, openWindow, prove, text, type Api, type Win } from './live-proof';
import { daemonDataDir } from './insightsSeed';
import { apiCtx, seedVaultDir, tempDir } from './seed';
import { routeUsage, USAGE_STATUS } from './usage-page-fixture';
import { cannedLimits, isLimitsUrl } from './usage-remaining-fixture';

// IDE, MCP, Vault, Product, Browser, Design Hall, Settings, Skills Eval and
// plugins, watched in a second window.
test.beforeEach(({}, info) => { test.skip(info.project.name !== 'live-proof', 'npx playwright test -c playwright.live-proof.config.ts'); });

let api: Api;
let ws = '';
let root = '';
test.beforeEach(async () => {
  api = await liveApi();
  root = realpathSync(tempDir('otto-e2e-live-'));
  ws = (await api.post('/workspaces', { name: 'Live pages', root_path: root })).id;
});
test.afterEach(async () => { await closeWindows(); await api?.dispose(); });
const sql = (statement: string): void => { execFileSync('sqlite3', ['-bail', '-cmd', '.timeout 5000', join(daemonDataDir(), 'otto.db'), statement]); };

for (const tracked of [true, false]) {
  test(`9: IDE: an open, unedited ${tracked ? 'tracked' : 'git-ignored'} file changed on disk`, async ({ browser }) => {
    const git = (...args: string[]) => { execFileSync('git', ['-C', root, '-c', 'commit.gpgsign=false', '-c', 'user.name=E2E', '-c', 'user.email=e2e@otto.local', ...args], { stdio: 'ignore' }); };
    writeFileSync(join(root, '.gitignore'), 'ignored.txt\n');
    writeFileSync(join(root, 'tracked.txt'), 'first line\n');
    writeFileSync(join(root, 'ignored.txt'), 'first line\n');
    git('init', '-q', '-b', 'main');
    git('add', '.');
    git('commit', '-q', '-m', 'init');
    await api.post(`/workspaces/${ws}/repos`, { path: root, name: 'live-ide' });
    const path = join(root, tracked ? 'tracked.txt' : 'ignored.txt');
    const a = await openWindow(browser, `ide?root=${encodeURIComponent(root)}&file=${encodeURIComponent(path)}`, ws, { otto_rail_expanded: '0', 'otto.ide.agentOpen': '0' });
    const code = a.page.locator('.ide-editor-area .cm-content').first();
    await expect(code).toContainText('first line', { timeout: 40_000 });
    await prove({
      row: `B/I1, ${tracked ? 'tracked' : 'git-ignored'}`, what: 'a line appended to the file on disk', a,
      change: async () => { writeFileSync(path, 'first line\nwritten outside Otto\n'); },
      shows: async () => (await code.innerText()).includes('written outside Otto'),
      reads: () => text(code),
      reopen: () => expect(code).toContainText('first line', { timeout: 40_000 }),
    });
    await a.close();
  });
}

test('10: MCP audit log: a governed call made while it is open', async ({ browser }) => {
  const call = () => api.post('/mcp/otto-tools/invoke', { tool: 'otto.list_workspaces', arguments: {} });
  await call();
  const a = await openWindow(browser, 'mcp/activity', ws);
  const rows = a.page.getByTestId('mcp-audit').locator('.arow');
  await expect(rows.first()).toBeVisible({ timeout: 30_000 });
  const count = await rows.count();
  await prove({
    row: 'B/M1', what: 'otto.list_workspaces called over REST', a,
    change: call,
    shows: async () => (await rows.count()) > count,
    reads: async () => `${await rows.count()} rows; first: ${await text(rows)}`,
  });
  await a.close();
});

test('10: Vault: an open HTML file changed on disk', async ({ browser }) => {
  const { ctx, base } = await apiCtx();
  const { vaultId, dir } = await seedVaultDir(ctx, base, ws);
  await ctx.dispose();
  const file = join(dir, 'services', 'page.html');
  writeFileSync(file, '<h1>First version</h1>');
  const a = await openWindow(browser, 'vault', ws, { [`otto_vault_last:${ws}`]: String(vaultId) });
  const frame = a.page.locator('iframe.html-frame');
  const open = async (w: Win): Promise<void> => {
    const tree = w.page.locator('.tree');
    await expect(tree.getByText('services', { exact: true })).toBeVisible({ timeout: 30_000 });
    const leaf = tree.getByText('page.html', { exact: true });
    if (!(await leaf.isVisible())) await tree.getByText('services', { exact: true }).click();
    await leaf.click({ timeout: 30_000 });
    await expect(w.page.locator('iframe.html-frame')).toBeVisible({ timeout: 30_000 });
  };
  await open(a);
  await expect(frame).toHaveAttribute('srcdoc', /First version/);
  await prove({
    // The frame is not reloaded under the reader: a line offers the new version.
    row: 'B/V1', what: 'the HTML file rewritten on disk', a, watchMs: 25_000,
    change: async () => { writeFileSync(file, '<h1>Second version</h1><p>longer than before</p>'); },
    shows: () => a.page.getByTestId('vault-file-changed').isVisible(),
    reads: async () => (await frame.getAttribute('srcdoc', { timeout: 1_000 }).catch(() => null)) ?? '(not on screen)',
  });
  await expect(frame).toHaveAttribute('srcdoc', /First version/);
  await a.page.getByTestId('vault-file-reload').click();
  await expect(frame).toHaveAttribute('srcdoc', /Second version/);
  await expect(a.page.getByTestId('vault-file-changed')).toHaveCount(0);
  await a.close();
});

/** The Product page is optional and off by default. */
const product = async (browser: Browser): Promise<Win> => {
  const a = await openWindow(browser, 'product', ws, { 'otto.builtin.product': '1' });
  await expect(a.page.locator('.story-row').first()).toBeVisible({ timeout: 30_000 });
  return a;
};
const draft = async (title: string): Promise<string> => (await api.post(`/workspaces/${ws}/product/drafts`, { title })).story.id;

test('11: Product: a story added elsewhere', async ({ browser }) => {
  await draft('Story one');
  const a = await product(browser);
  const list = a.page.locator('.story-list');
  await prove({
    row: 'C/4, list', what: 'a draft story created over REST', a,
    change: () => draft('Story two'),
    shows: async () => (await list.innerText()).includes('Story two'),
    reads: () => text(list),
  });
  await a.close();
});

test('11: Product: the stage badge', async ({ browser }) => {
  const id = await draft('Staged story');
  const a = await product(browser);
  const row = a.page.locator('.story-row').filter({ hasText: 'Staged story' });
  await expect(row).toContainText(/draft/i);
  await prove({
    row: 'C/4 and C/5, stage', what: 'PATCH /product/stories/{id} {stage: "analyzed"}', a,
    change: () => api.patch(`/product/stories/${id}`, { stage: 'analyzed' }),
    shows: async () => /analy[sz]ed/i.test(await row.innerText()),
    reads: () => text(row),
  });
  await a.close();
});

test('11: Browser: a tab closed in B', async ({ browser }) => {
  // .invalid never resolves: no page is fetched from the network.
  const make = (n: number) => api.post(`/workspaces/${ws}/browser/tabs`, { url: `https://live-${n}.example.invalid/` });
  await make(1);
  await make(2);
  const a = await openWindow(browser, 'browser', ws);
  const tabs = a.page.getByRole('tablist', { name: 'Browser tabs' });
  const second = tabs.getByRole('tab', { name: /live-2/ });
  await expect(second).toBeVisible({ timeout: 30_000 });
  const b = await openWindow(browser, 'browser', ws);
  await prove({
    row: 'C/59', what: 'the tab closed in window B', a,
    change: async () => {
      await b.page.getByRole('button', { name: /^Close tab .*live-2/ }).click({ timeout: 30_000 });
      await expect.poll(async () => JSON.stringify(await api.get(`/workspaces/${ws}/browser/tabs`)).includes('live-2')).toBe(false);
    },
    shows: async () => (await second.count()) === 0,
    reads: () => text(tabs),
  });
  await b.close();
  await a.close();
});

test('11: Design Hall: a project added elsewhere', async ({ browser }) => {
  await api.post('/design/projects', { workspace_id: ws, name: 'Project one' });
  // With no design at all the lobby shows its start page instead of the grid.
  await api.post('/design/artifacts', { workspace_id: ws, title: 'Any design', format: 'html', studio: 'frames', content: '<!doctype html><h1>Any design</h1>' });
  const a = await openWindow(browser, 'design', ws);
  const projects = a.page.getByRole('group', { name: 'Projects', exact: true });
  const group = async (): Promise<void> => {
    await a.page.getByTestId('design-group-project').click({ timeout: 30_000 });
    await expect(projects).toBeVisible({ timeout: 30_000 });
  };
  await group();
  await expect(projects).toContainText('Project one', { timeout: 30_000 });
  await prove({
    row: 'C/17', what: 'POST /design/projects', a, reopen: group,
    change: () => api.post('/design/projects', { workspace_id: ws, name: 'Project two' }),
    shows: async () => (await projects.innerText()).includes('Project two'),
    reads: () => text(projects),
  });
  await a.close();
});

test('11: Settings > Sessions: a session started elsewhere', async ({ browser }) => {
  const make = (title: string) => api.post(`/workspaces/${ws}/sessions`, { kind: 'agent', provider: 'shell', title, cwd: root, meta: { origin: 'e2e' } });
  const first = await make('Session one');
  const a = await openWindow(browser, 'settings/sessions', ws);
  const rows = a.page.locator('.session-row');
  const status = a.page.getByText(/\d+ loaded/);
  await expect(rows.filter({ hasText: 'Session one' })).toBeVisible({ timeout: 30_000 });
  let second = '';
  await prove({
    row: 'C/98', what: 'a shell session started over REST', a,
    change: async () => { second = (await make('Session two')).id; },
    shows: async () => (await rows.filter({ hasText: 'Session two' }).count()) > 0,
    reads: () => text(status),
  });
  for (const id of [first.id, second]) await api.del(`/sessions/${id}`).catch(() => undefined);
  await a.close();
});

test('11: Skills Eval: the run list', async ({ browser }) => {
  // Starting a run needs a real agent, so the rows are written to the throwaway
  // database; the cancel is the daemon's own, and so is its event.
  const seed = (id: string, status: string, at: string) => sql(`INSERT INTO skill_evals (id, workspace_id, source_skill, task, impl_cli, status, created_at) VALUES ('${id}', '${ws}', '${id}', 'A task', 'claude', '${status}', '${at}');`);
  seed(`older-${ws}`, 'running', '2026-09-24T08:00:00Z');
  seed(`newer-${ws}`, 'done', '2026-09-25T08:00:00Z');
  const a = await openWindow(browser, 'skills-eval/evaluator', ws);
  const rows = a.page.locator('.se-item');
  const older = rows.filter({ hasText: `older-${ws}` }).locator('.se-dot');
  await expect(rows).toHaveCount(2, { timeout: 30_000 });
  const dot = await older.getAttribute('aria-label');
  await prove({
    row: 'C/79', what: 'the older run canceled over REST and a new run added', a,
    change: async () => {
      seed(`newest-${ws}`, 'done', '2026-09-26T08:00:00Z');
      await api.post(`/skill-evaluations/older-${ws}/cancel`);
    },
    shows: async () => (await rows.count()) === 3 && (await older.getAttribute('aria-label')) !== dot,
    reads: async () => `${await rows.count()} runs; older run: ${await older.getAttribute('aria-label')}`,
  });
  await a.close();
});

test('Usage > Diagnostics: retention saved elsewhere, with and without typed text', async ({ browser }) => {
  const saved = await api.get('/telemetry/config');
  const put = (over: Record<string, unknown>): Promise<unknown> => api.put('/telemetry/config', { ...saved, ...over });
  const a = await openWindow(browser, 'usage/otto', ws);
  const traces = a.page.getByLabel('Trace retention (days)');
  const open = async (): Promise<void> => {
    await a.page.getByText('Retention, analysis and profiling', { exact: true }).click({ timeout: 30_000 });
    await expect(traces).toBeVisible();
  };
  await open();
  await prove({
    row: 'final, telemetry', what: 'PUT /telemetry/config while collection is off', a,
    change: () => put({ traces_days: 3 }),
    shows: async () => (await traces.inputValue()) === '3',
    reads: () => traces.inputValue(),
    reopen: open,
  });
  await expect(traces, 'the section stays open').toBeVisible();
  await traces.fill('9');
  const notice = a.page.getByTestId('saved-elsewhere');
  await prove({
    row: 'final, telemetry, typed text', what: 'the log retention changed over REST', a,
    change: () => put({ traces_days: 3, logs_days: 5 }),
    shows: async () => (await notice.count()) > 0,
    reads: async () => `traces: "${await traces.inputValue()}"; notice: ${await text(notice)}`,
    reopen: open,
  });
  await expect(traces).toHaveValue('9');
  await expect(traces).toBeFocused();
  await notice.getByRole('button', { name: 'Show saved version' }).click();
  await expect(a.page.getByLabel('Log retention (days)')).toHaveValue('5');
  await api.put('/telemetry/config', saved);
  await a.close();
});

/** The Usage page with canned numbers (no engine runs here): the budgets are the
 *  daemon's own, the rest answers what the test set. */
async function openUsage(browser: Browser): Promise<{ a: Win; saved: { retention_days: number }; limits: { body: any } }> {
  const saved = { retention_days: 180 };
  const limits = { body: cannedLimits() as any };
  const a = await openWindow(browser, 'settings/plugins', ws);
  await routeUsage(a.page);
  await a.page.route('**/api/v1/usage/budgets', (r) => r.continue());
  await a.page.route('**/api/v1/usage/status', (r) => r.fulfill({ json: { ...USAGE_STATUS, ...saved } }));
  await a.page.route(isLimitsUrl, (r) => r.fulfill({ json: { ...limits.body, generated_at: new Date().toISOString() } }));
  await a.page.evaluate(() => { location.hash = '#/usage'; });
  await expect(a.page.getByTestId('usage-details')).toBeVisible({ timeout: 30_000 });
  return { a, saved, limits };
}

test('Usage: budgets and storage settings saved elsewhere, with and without typed text', async ({ browser }) => {
  const original = (await api.get('/usage/budgets')).config;
  const cap = (usd: number): Promise<unknown> => api.put('/usage/budgets', { ...original, window_days: 30, workspaces: [{ workspace_id: ws, monthly_usd: usd }], providers: [] });
  try {
    const { a, saved } = await openUsage(browser);
    const details = a.page.getByTestId('usage-details');
    const row = details.locator('.budget').filter({ hasText: 'Live pages' });
    await expect(details.getByText('Edit budgets')).toBeVisible({ timeout: 30_000 });
    await prove({
      row: 'final, budgets', what: 'PUT /usage/budgets', a,
      change: () => cap(40),
      shows: async () => (await text(row)).includes('of $40'),
      reads: () => text(row),
    });
    const sheet = a.page.getByRole('dialog', { name: 'Budgets' });
    const usd = sheet.getByLabel('Cap in US dollars');
    const open = async (): Promise<void> => {
      await details.getByText('Edit budgets').click({ timeout: 30_000 });
      await expect(usd).toBeVisible();
    };
    await open();
    await prove({
      row: 'final, budgets, the open sheet', what: 'PUT /usage/budgets', a,
      change: () => cap(55),
      shows: async () => (await usd.inputValue()) === '55',
      reads: () => usd.inputValue(),
      reopen: open,
    });
    await usd.fill('99');
    const notice = a.page.getByTestId('saved-elsewhere');
    await prove({
      row: 'final, budgets, typed text', what: 'PUT /usage/budgets', a,
      change: () => cap(70),
      shows: async () => (await notice.count()) > 0,
      reads: async () => `cap: "${await usd.inputValue()}"; notice: ${await text(notice)}`,
      reopen: open,
    });
    await expect(usd).toHaveValue('99');
    await expect(usd).toBeFocused();
    await notice.getByRole('button', { name: 'Show saved version' }).click();
    await expect(usd).toHaveValue('70');
    await a.page.keyboard.press('Escape');
    await expect(sheet).toHaveCount(0);

    const days = a.page.getByLabel('Keep history for (days)');
    const openStorage = async (): Promise<void> => {
      await a.page.getByTitle('Storage and retention settings').click({ timeout: 30_000 });
      await expect(days).toBeVisible();
    };
    await openStorage();
    await prove({
      row: 'final, storage settings', what: 'retention changed (a budget save sends the same cue; the engine stays off)', a,
      change: async () => { saved.retention_days = 90; await cap(71); },
      shows: async () => (await days.inputValue()) === '90',
      reads: () => days.inputValue(),
      reopen: openStorage,
    });
    await a.close();
  } finally {
    await api.put('/usage/budgets', original);
  }
});

test('Usage: a plan-limit check switched on elsewhere', async ({ browser }) => {
  const { a, limits } = await openUsage(browser);
  const row = a.page.getByTestId('limits-row-claude:account:acc-max');
  await expect(row).toBeVisible({ timeout: 30_000 });
  await prove({
    row: 'final, plan limits', what: 'the check switched on (cue delivered: no real login here)', a,
    change: async () => {
      const max = limits.body.accounts.find((x: any) => x.key === 'claude:account:acc-max');
      // Checked a moment ago, so this window has no reason to run one itself.
      max.check = { enabled: true, checking: false, checked_at: new Date().toISOString(), error: null };
      await a.deliver({ type: 'resource_changed', kind: 'usage_limits', op: 'updated' });
    },
    shows: async () => (await row.getByRole('button', { name: 'Check now' }).count()) > 0,
    reads: () => text(row),
  });
  await a.close();
});

test('11: Plugins: a helper that crashed', async ({ browser }) => {
  // A plugin of the test's own: a helper that answers its health check.
  const dir = join(root, 'live-helper');
  mkdirSync(join(dir, 'ui'), { recursive: true });
  writeFileSync(join(dir, 'otto-plugin.json'), JSON.stringify({ slug: 'live-helper', name: 'Live helper', icon: 'gauge', version: '0.0.1', description: 'Answers and dies.', exec: ['node', 'server.js'], ui: 'ui', health: '/health' }));
  writeFileSync(join(dir, 'ui', 'index.html'), '<!doctype html><title>Live helper</title>');
  writeFileSync(join(dir, 'server.js'), "require('http').createServer((q, r) => r.end('ok')).listen(Number(process.env.OTTO_PLUGIN_PORT), '127.0.0.1');\n");
  await api.post('/plugin-admin/install', { source: dir });
  await api.post('/plugin-admin/live-helper/enable');
  const helper = async () => (await api.get<{ slug: string; pid: number | null; running: boolean }[]>('/plugin-admin')).find((p) => p.slug === 'live-helper')!;
  try {
    await expect.poll(async () => (await helper()).running, { timeout: 30_000 }).toBe(true);
    const a = await openWindow(browser, 'settings/plugins', ws);
    const row = a.page.locator('.prow').filter({ hasText: 'Live helper' });
    await expect(row).toContainText('Running', { timeout: 30_000 });
    await prove({
      row: 'C/68', what: 'the helper process killed', a,
      change: async () => {
        const { pid } = await helper();
        // This daemon's own child, by the PID it reports for it.
        expect(execFileSync('ps', ['-o', 'command=', '-p', String(pid)], { encoding: 'utf8' })).toContain('server.js');
        process.kill(pid!, 'SIGKILL');
        await expect.poll(async () => (await helper()).running, { timeout: 20_000 }).toBe(false);
      },
      shows: async () => /Error|isn.t running/.test(await row.innerText()),
      reads: () => text(row.locator('.pname')),
    });
    await a.close();
  } finally {
    await api.del('/plugin-admin/live-helper');
  }
});
