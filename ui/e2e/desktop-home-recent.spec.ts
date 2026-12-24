import { expect, test, type Page } from '@playwright/test';
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { mockDbRoutes, seedMockDbConnection } from './db-mock';
import { apiCtx, seedWorkspace, tempDir } from './seed';
import { showTasks, taskEvidence, taskTheme } from './task-evidence';
import { expectFullyInViewport } from './helpers';

const recent = (page: Page) => page.locator('[data-card="recent"]');
const row = (page: Page, text: string) => recent(page).locator('[data-state="recent"]').filter({ hasText: text }).getByRole('button');
/** Recent is one folded line below the list; it stays open until a reload. */
async function unfold(page: Page) {
  const fold = recent(page).locator('details');
  await expect(fold).toHaveCount(1);
  if (!(await fold.evaluate(el => (el as HTMLDetailsElement).open))) await fold.locator('summary').click();
  await expect(fold).toHaveAttribute('open', '');
}
const stored = (page: Page, kind = 'recent') => page.evaluate(kind => Object.keys(localStorage)
  .filter(k => k.startsWith('otto.' + kind + '.v1.')).map(k => localStorage.getItem(k)).join(''), kind);

async function prepare(page: Page, workspace: string) {
  await taskTheme(page);
  await page.addInitScript(w => {
    localStorage.setItem('otto_workspace', w);
    localStorage.setItem('otto_bar_pref', 'hidden');
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_orch_fallback', '0');
    localStorage.setItem('otto.ide.agentOpen', '0');
  }, workspace);
}

async function clear(page: Page, all = false) {
  await recent(page).getByRole('button', { name: 'Manage recent history' }).press('Enter');
  const item = page.getByRole('menuitem', { name: all ? /Clear all my workspaces/ : /Clear this workspace/ });
  await expectFullyInViewport(page, item);
  await item.press('Enter');
  await page.getByRole('button', { name: 'Clear history', exact: true }).press('Enter');
  await expect(recent(page)).toHaveCount(0);
}

test('Continue deduplicates a local file with its task, preserves designs and lets the user forget history alone', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base, 'Recent workspace');
  await ctx.dispose();
  await prepare(page, workspace);
  const root = tempDir('otto-recent-');
  const file = 'Invoices & records Ω.txt';
  const body = 'Never persist this file content in history';
  writeFileSync(join(root, file), body);
  const design = { id: 'mock1', workspace_id: workspace, title: 'Invoice layout', studio: 'canvas', head_seq: 2,
    updated_at: new Date(Date.now() - 60_000).toISOString() };
  await page.route('**/design/artifacts?*', route => route.fulfill({ json: [design] }));
  await page.goto('/#/ide?' + new URLSearchParams({ root, file: join(root, file) }));
  const editor = page.locator('.ide-editor-area .cm-content:visible').first();
  await expect(editor).toContainText(body, { timeout: 25_000 });
  await expect(page).toHaveURL(/#\/ide$/);
  await expect.poll(() => stored(page)).toContain(file);
  await page.goto('/#/home');
  await unfold(page);
  await row(page, file).press('Enter');
  await expect(editor).toContainText(body);
  await expect(page).toHaveURL(/#\/ide\/task\/[\w-]+$/);
  const picker = await showTasks(page);
  await picker.getByRole('button', { name: 'New task…' }).click();
  const name = page.getByPlaceholder('Task name', { exact: true });
  const task = 'Reconcile invoices with the international payments team';
  await name.fill(task);
  await name.press('Enter');
  await picker.getByRole('button', { name: 'Add to task' }).click();
  await picker.getByRole('button', { name: 'Done' }).click();
  const original = await stored(page, 'tasks');
  expect(original).toContain(task);
  await page.goto('/#/home');
  await page.reload();
  await unfold(page);
  await expect(row(page, design.title)).toBeVisible();
  await expect(row(page, file)).toHaveCount(1);
  expect(await stored(page)).not.toContain(body);
  const resume = recent(page).getByRole('button', { name: 'Continue ' + task });
  await resume.focus();
  await taskEvidence(page, 'recent', true);
  await resume.press('Enter');
  await expect(editor).toContainText(body);
  await page.goto('/#/home');
  await unfold(page);
  await recent(page).getByRole('button', { name: 'Remove ' + file + ' from Recent' }).press('Enter');
  await expect(row(page, file)).toHaveCount(0);
  await expect(row(page, design.title)).toBeVisible();
  await clear(page);
  await page.reload();
  await expect(page.locator('.today .hello')).toHaveText(/^(Nothing needs you|\d+ things? needs? you)$/);
  await expect(recent(page)).toHaveCount(0);
  expect(await stored(page, 'tasks')).toEqual(original);
  expect(readFileSync(join(root, file), 'utf8')).toBe(body);
});

test('Recent opens a saved query without execution and a connection as details only, and explains the offline query', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base, 'Reports');
  const name = 'Reports database';
  const connection = await seedMockDbConnection(ctx, base, workspace, name);
  const url = base + '/api/v1/workspaces/' + workspace + '/db/saved-queries';
  for (const label of ['Orders', 'Customers']) {
    const response = await ctx.post(url, { data: { connection_id: connection, name: label, statement: 'SELECT 1 AS ' + label } });
    expect(response.ok(), await response.text()).toBeTruthy();
  }
  await prepare(page, workspace);
  const seen: string[] = [];
  await mockDbRoutes(page, connection, { seen });
  await page.goto('/#/database/' + connection);
  await page.getByRole('tablist', { name: 'Sidebar view' }).getByRole('tab', { name: 'Saved', exact: true }).click();
  const editor = page.locator('.qe-edit .cm-content');
  for (const title of ['Orders', 'Customers', 'Orders']) {
    await page.locator('.saved-row', { hasText: title }).locator('.saved-open').click();
    await expect(editor).toContainText('SELECT 1 AS ' + title);
  }
  await page.goto('/#/home');
  await unfold(page);
  await expect(row(page, name)).toBeVisible();
  await expect(row(page, 'Orders')).toHaveCount(1);
  expect(await stored(page)).not.toContain('SELECT');
  await taskEvidence(page, 'queries', true);
  await row(page, 'Customers').click();
  await expect(editor).toContainText('SELECT 1 AS Customers');
  await page.goto('/#/home');
  await expect(recent(page).getByRole('button', { name: 'Continue Customers' })).toBeVisible();
  await page.reload();
  await unfold(page);
  await expect(recent(page).getByText(/Select the original database connection/)).toHaveCount(2);
  await taskEvidence(page, 'inactive', true);
  const attempts: string[] = [];
  page.on('request', req => { if (/\/(test|connect|query|execute)$/.test(req.url())) attempts.push(req.url()); });
  await recent(page).getByRole('button', { name: 'Continue ' + name }).click();
  const details = page.getByRole('dialog', { name: 'Connection details' });
  await expect(details).toContainText(name);
  await taskEvidence(page, 'details', true);
  await page.keyboard.press('Escape');
  await page.goto('/#/home');
  await clear(page, true);
  expect(seen).toEqual([]);
  expect(attempts).toEqual([]);
  const saved = await ctx.get(url);
  expect((await saved.json()).map((q: { name: string }) => q.name).sort()).toEqual(['Customers', 'Orders']);
  await ctx.dispose();
});

test('Recent skips hidden and stale work, surfaces paused and completed sessions and leaves a custom layout unchanged', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base, 'Recent activity');
  const user = (await (await ctx.get(base + '/api/v1/auth/me')).json()).user.id;
  await ctx.dispose();
  await prepare(page, workspace);
  const now = Date.now();
  const sessions = ['Paused review', 'Final checks', 'Archived'].map((title, i) => ({
    workspace_id: workspace, created_by: user, title, id: 'local' + i, provider: 'shell', kind: 'agent', cwd: '/tmp',
    created_at: new Date(now - 180_000).toISOString(), last_active_at: new Date(now - i * 30_000).toISOString(),
    status: i ? 'exited' : 'reconnectable', archived: i === 2, meta: {},
  }));
  await page.route('**/workspaces/' + workspace + '/sessions*', route => route.fulfill({ json: sessions }));
  await page.route('**/sessions/stale', route => route.fulfill({ status: 404, json: { message: 'Unavailable' } }));
  await page.addInitScript(({ workspace, user }) => {
    localStorage.setItem('otto.tasks.v1.' + JSON.stringify([user, workspace]), JSON.stringify([
      { id: 'task', name: 'Retired project', links: [{ kind: 'agents', label: 'Retired agent', id: 'stale', uid: 'past' }] }]));
    localStorage.setItem('otto_home_views', JSON.stringify([{ id: 'project', name: 'Project focus', boxes: [] }]));
  }, { user, workspace });
  await page.goto('/#/home');
  await expect(page.getByRole('tab', { name: 'Project focus' })).toBeVisible();
  const layout = () => page.evaluate(() => localStorage.getItem('otto_home_views'));
  const original = await layout();
  await unfold(page);
  await expect(row(page, 'Final checks')).toContainText('Finished');
  await expect(row(page, 'Paused review')).toContainText('Paused');
  await expect(row(page, 'Archived')).toHaveCount(0);
  await recent(page).getByRole('button', { name: 'Continue Retired project' }).click();
  await expect(recent(page)).toContainText('This item is missing or access changed');
  await expect(page).toHaveURL(/#\/home$/);
  await expect(recent(page).getByRole('button', { name: 'Continue Paused review' })).toBeVisible();
  await taskEvidence(page, 'session-retry', true);
  await clear(page);
  expect(await layout()).toEqual(original);
});
