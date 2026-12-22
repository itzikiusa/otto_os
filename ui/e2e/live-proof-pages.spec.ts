import { expect, test, type Browser } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { mkdirSync, realpathSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { closeWindows, liveApi, openWindow, prove, text, type Api, type Win } from './live-proof';
import { daemonDataDir } from './insightsSeed';
import { apiCtx, seedVaultDir, tempDir } from './seed';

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
      row: `B/I1, ${tracked ? 'tracked (the path the audit calls live)' : 'git-ignored'}`, what: 'a line appended to the file on disk', a,
      change: async () => { writeFileSync(path, 'first line\nwritten outside Otto\n'); },
      shows: async () => (await code.innerText()).includes('written outside Otto'),
      reads: () => text(code),
      reopen: () => expect(code).toContainText('first line', { timeout: 40_000 }),
      gap: tracked ? undefined : 'B/I1: a clean tab reloads only through git status, which leaves ignored files out',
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
    gap: 'B/M1: no event carries an audit row, so the log is the one from when it opened',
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
    row: 'B/V1', what: 'the HTML file rewritten on disk', a, watchMs: 25_000,
    change: async () => { writeFileSync(file, '<h1>Second version</h1><p>longer than before</p>'); },
    shows: async () => ((await frame.getAttribute('srcdoc', { timeout: 1_000 })) ?? '').includes('Second version'),
    reads: async () => (await frame.getAttribute('srcdoc', { timeout: 1_000 }).catch(() => null)) ?? '(not on screen)',
    // The file is served with max-age=60, so a reload of A within the minute
    // reads the old bytes again. A window with its own cache is the proof.
    proof: async () => {
      const b = await openWindow(browser, 'vault', ws, { [`otto_vault_last:${ws}`]: String(vaultId) });
      await open(b);
      await expect(b.page.locator('iframe.html-frame')).toHaveAttribute('srcdoc', /Second version/);
      await a.page.reload();
      await open(a);
      await expect(frame).toHaveAttribute('srcdoc', /version/);
    },
    gap: 'B/V1: the disk refresh reloads an open note only, not another kind of file',
  });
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
    gap: 'C/4: story writes send no event',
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
    gap: 'C/4, C/5: a stage write sends no event, so the badge keeps the old stage',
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
    gap: 'C/59: closing a tab sends no event',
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
    gap: 'C/17: project writes send no event',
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
    gap: 'C/98: the page reads the list once and follows no session event',
  });
  for (const id of [first.id, second]) await api.del(`/sessions/${id}`).catch(() => undefined);
  await a.close();
});

test('11: Skills Eval: the run list', async ({ browser }) => {
  // Starting a run needs a real agent, so the rows are written to the throwaway
  // database and the daemon's event is handed to the window.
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
      await api.post(`/skill-evaluations/older-${ws}/cancel`);
      seed(`newest-${ws}`, 'done', '2026-09-26T08:00:00Z');
      await a.deliver({ type: 'skill_eval_updated', run_id: `older-${ws}`, workspace_id: ws, status: 'cancelled' });
    },
    shows: async () => (await rows.count()) === 3 && (await older.getAttribute('aria-label')) !== dot,
    reads: async () => `${await rows.count()} runs; older run: ${await older.getAttribute('aria-label')}`,
    gap: 'C/79: only the open run reads skill_eval_updated',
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
      gap: 'C/68: a helper that exits sends no event',
    });
    await a.close();
  } finally {
    await api.del('/plugin-admin/live-helper');
  }
});
