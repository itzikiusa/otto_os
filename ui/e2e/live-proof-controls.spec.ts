import { expect, test } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { appendFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { closeWindows, liveApi, openWindow, prove, text, type Api } from './live-proof';
import { seedVaultDir, seedWorkspace, tempDir, apiCtx } from './seed';
import { chain, node } from './workflowsFixture';

// Controls: rows the audits call live. If one of these fails, the harness is
// what is broken, not the app.
test.beforeEach(({}, info) => { test.skip(info.project.name !== 'live-proof', 'npx playwright test -c playwright.live-proof.config.ts'); });

let api: Api;
let ws = '';
test.beforeAll(async () => {
  api = await liveApi();
  const { ctx, base } = await apiCtx();
  ws = await seedWorkspace(ctx, base, 'Live proof');
  await ctx.dispose();
});
test.afterEach(closeWindows);
test.afterAll(async () => { await api?.dispose(); });

test('control: a session renamed over REST shows on the Agents list', async ({ browser }) => {
  const s = await api.post(`/workspaces/${ws}/sessions`, { kind: 'agent', provider: 'shell', title: 'Old name', cwd: '/tmp', meta: { origin: 'e2e' } });
  const a = await openWindow(browser, 'agents', ws, { otto_nav_all_ws: '0' });
  const row = a.page.getByTestId(`agents-row-${s.id}`);
  await expect(row).toContainText('Old name', { timeout: 30_000 });
  await prove({
    row: 'A/Agents: session list (control)', what: 'session renamed over REST', a,
    change: () => api.patch(`/sessions/${s.id}`, { title: 'New name' }),
    shows: async () => (await row.innerText()).includes('New name'),
    reads: () => text(row),
  });
  await a.close();
});

test('control: a connection added in window B shows on the Connections list', async ({ browser }) => {
  await api.post(`/workspaces/${ws}/connections`, { name: 'anchor', kind: 'mysql', params: { host: '127.0.0.1', port: 9 } });
  const a = await openWindow(browser, 'connections', ws);
  const b = await openWindow(browser, 'connections', ws);
  await expect(a.page.locator('.conn-row', { hasText: 'anchor' })).toBeVisible({ timeout: 30_000 });
  const row = a.page.locator('.conn-row', { hasText: 'added-in-b' });
  await b.page.getByRole('button', { name: /New connection/ }).first().click();
  await b.page.getByRole('menuitem', { name: /^Database…/ }).click();
  const form = b.page.getByRole('dialog');
  await form.getByRole('button', { name: 'MySQL', exact: true }).click();
  await form.getByLabel('Name', { exact: true }).fill('added-in-b');
  await form.getByLabel('Host', { exact: true }).fill('127.0.0.1');
  await prove({
    row: 'B/Connections: list (control)', what: 'connection created in window B', a,
    change: () => b.page.getByRole('button', { name: 'Create connection' }).click(),
    shows: () => row.isVisible(),
    reads: () => text(a.page.locator('.conn-row').last()),
  });
  await b.close();
  await a.close();
});

test('control: an open vault note edited on disk shows its new text', async ({ browser }) => {
  const { ctx, base } = await apiCtx();
  const { vaultId, dir } = await seedVaultDir(ctx, base, ws);
  await ctx.dispose();
  const a = await openWindow(browser, 'vault', ws, { [`otto_vault_last:${ws}`]: String(vaultId) });
  const tree = a.page.locator('.tree');
  await tree.getByText('runbooks', { exact: true }).click({ timeout: 30_000 });
  await tree.getByText('deploy', { exact: true }).click();
  const read = a.page.locator('.read');
  await expect(read).toContainText('carefully');
  await prove({
    row: 'B/Vault: open note (control)', what: 'note edited on disk', a, watchMs: 25_000,
    change: async () => appendFileSync(join(dir, 'runbooks/deploy.md'), '\nLine written on disk.\n'),
    shows: async () => (await read.innerText()).includes('Line written on disk.'),
    reads: async () => (await text(read)).slice(-120),
  });
  await a.close();
});

test('control: a tracked file changed on disk shows in the open repository', async ({ browser }) => {
  const dir = tempDir('otto-e2e-live-');
  const git = (...args: string[]) => execFileSync('git', ['-C', dir, ...args], { stdio: 'ignore' });
  git('init', '-q');
  git('config', 'user.email', 'e2e@otto.local');
  git('config', 'user.name', 'E2E');
  writeFileSync(join(dir, 'a.txt'), 'one\n');
  writeFileSync(join(dir, 'b.txt'), 'one\n');
  git('add', '.');
  git('commit', '-q', '-m', 'init');
  writeFileSync(join(dir, 'a.txt'), 'two\n');
  await api.post(`/workspaces/${ws}/repos`, { path: dir, name: 'live-control-repo' });
  const a = await openWindow(browser, 'git', ws);
  await a.page.locator('.git-tab-new').click({ timeout: 30_000 });
  const menu = a.page.locator('.ctx-menu');
  await menu.locator('.ctx-search-input').fill('live-control-repo');
  await menu.getByRole('menuitem', { name: 'live-control-repo' }).first().click();
  const wip = a.page.locator('.wip-row');
  await expect(wip).toContainText('1 uncommitted file', { timeout: 30_000 });
  await prove({
    row: 'B/Git: status of the active repo (control)', what: 'tracked file changed on disk', a,
    change: async () => writeFileSync(join(dir, 'b.txt'), 'two\n'),
    shows: async () => (await wip.innerText()).includes('2 uncommitted files'),
    reads: () => text(wip),
  });
  await a.close();
});

test('control: a workflow created over REST shows on the All tab', async ({ browser }) => {
  await api.post(`/workspaces/${ws}/workflows`, { name: 'Anchor workflow', description: '', graph: chain(node('n', 'delay', 'Wait', { seconds: 1 })) });
  const a = await openWindow(browser, 'workflows/all', ws);
  await expect(a.page.getByTestId('wf-workflow-row').filter({ hasText: 'Anchor workflow' })).toBeVisible({ timeout: 30_000 });
  const row = a.page.getByTestId('wf-workflow-row').filter({ hasText: 'Made elsewhere' });
  await prove({
    row: 'A/Workflows: definitions (control)', what: 'workflow created over REST', a,
    change: () => api.post(`/workspaces/${ws}/workflows`, { name: 'Made elsewhere', description: '', graph: chain(node('n', 'delay', 'Wait', { seconds: 1 })) }),
    shows: () => row.isVisible(),
    reads: () => text(row),
  });
  await a.close();
});
