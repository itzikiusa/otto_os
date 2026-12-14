import { expect, test, type Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { readFileSync, unlinkSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { apiCtx, seedWorkspace, tempDir } from './seed';
import { showTasks, taskEvidence, taskTheme } from './task-evidence';
import { expectNoHorizontalOverflow } from './helpers';

test.setTimeout(120_000);
test.beforeEach(async ({ page }) => taskTheme(page));

async function reloadHome(page: Page) {
  const dashboard = page.getByRole('region', { name: 'Home dashboard' });
  await page.goto('/#/home');
  await expect(dashboard).toBeVisible({ timeout: 30_000 });
  await page.reload();
  await expect(dashboard).toBeVisible({ timeout: 30_000 });
}

test('B1: two tasks share one repository, two workspaces share one ticket label without mixing, and task-free opening works', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const wsAlpha = await seedWorkspace(ctx, base, 'B1 Alpha');
  const wsBeta = await seedWorkspace(ctx, base, 'B1 Beta');
  const rootAlpha = tempDir('otto-b1-alpha-');
  const rootBeta = tempDir('otto-b1-beta-');
  const git = (cwd: string, ...args: string[]) =>
    execFileSync('git', ['-C', cwd, ...args], { encoding: 'utf8' }).trim();
  for (const dir of [rootAlpha, rootBeta]) {
    git(dir, 'init', '-q', '-b', 'main');
    writeFileSync(join(dir, 'README.md'), `# fixture ${dir}\n`);
    git(dir, 'add', 'README.md');
    git(dir, '-c', 'user.name=Test', '-c', 'user.email=test@otto.local', '-c', 'commit.gpgsign=false', 'commit', '-qm', 'Initial');
  }
  const regAlpha = await (await ctx.post(`${base}/api/v1/workspaces/${wsAlpha}/repos`, { data: { path: rootAlpha, name: 'SharedApp' } })).json();
  const regBeta = await (await ctx.post(`${base}/api/v1/workspaces/${wsBeta}/repos`, { data: { path: rootBeta, name: 'BetaApp' } })).json();
  await ctx.dispose();

  const forgeAlpha = { ...regAlpha, remote_url: 'https://example.invalid/alpha/shared.git', forge: 'github' };
  const forgeBeta = { ...regBeta, remote_url: 'https://example.invalid/beta/app.git', forge: 'github' };
  const pr42 = {
    number: 42, title: 'Shared repo PR', state: 'open', author: 'Test',
    source_branch: 'feat/shared', target_branch: 'main', url: '', updated_at: new Date().toISOString(),
    draft: false, head_sha: 'abc', description_md: '', approved_by: [], reviewers: [], mergeable: true, comments: [],
  };

  await page.route('**/git/repos', (r) => r.fulfill({ json: [forgeAlpha, forgeBeta] }));
  await page.route(`**/workspaces/${wsAlpha}/repos`, (r) => r.fulfill({ json: [forgeAlpha] }));
  await page.route(`**/workspaces/${wsBeta}/repos`, (r) => r.fulfill({ json: [forgeBeta] }));
  await page.route('**/repos/*/fetch', (r) => r.fulfill({ json: {} }));
  await page.route(`**/repos/${regAlpha.id}/prs**`, (r) => {
    const p = new URL(r.request().url()).pathname;
    if (p.endsWith('/prs')) return r.fulfill({ json: { items: [pr42], has_more: false, page: 1, per_page: 50 } });
    if (p.endsWith('/42')) return r.fulfill({ json: pr42 });
    if (p.endsWith('/checks')) return r.fulfill({ json: { checks: [], ci: { total: 0, failed: 0, state: 'none' } } });
    if (p.endsWith('/diff')) return r.fulfill({ json: { files: [] } });
    return r.fulfill({ json: [] });
  });

  await page.addInitScript((w) => {
    if (!localStorage.getItem('otto_workspace')) localStorage.setItem('otto_workspace', w);
    localStorage.setItem('otto_git_auto_fetch', JSON.stringify({ enabled: false }));
    localStorage.setItem('otto_bar_pref', 'hidden');
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_orch_fallback', '0');
    localStorage.setItem('otto.ide.agentOpen', '0');
  }, wsAlpha);

  // Task-free path: open an existing file directly with zero tasks created
  await page.goto('/#/ide?' + new URLSearchParams({ root: rootAlpha, file: join(rootAlpha, 'README.md') }));
  await expect(page.getByTestId('ide-tabs-strip').locator('.ide-tab.active')).toContainText('README.md', { timeout: 25_000 });
  const beforeCount = await page.evaluate(() => Object.keys(localStorage).filter((k) => k.startsWith('otto.tasks.v1.')).length);
  expect(beforeCount).toBe(0);

  // Create Task 1 (PROJ-101) on SharedApp graph
  await page.goto(`/#/git/${regAlpha.id}/graph`);
  await expect(page).toHaveURL(/#\/git/);
  let picker = await showTasks(page);
  await picker.getByRole('button', { name: 'New task…' }).click();
  let input = page.getByPlaceholder('Task name', { exact: true });
  await input.fill('PROJ-101');
  await input.press('Enter');
  await picker.getByRole('button', { name: 'Add to task' }).click();
  await expect(picker.getByRole('listitem')).toHaveCount(1);

  // Whitespace-padded duplicate name is rejected in the same workspace
  await picker.getByRole('button', { name: 'New task…' }).click();
  input = page.getByPlaceholder('Task name', { exact: true });
  await input.fill('  PROJ-101  ');
  await page.getByRole('button', { name: 'Create', exact: true }).click();
  await expect(page.locator('#cf-input-error')).toHaveText('Choose another name in this workspace.');
  await input.fill('PROJ-101-pr');
  await input.press('Enter');
  await picker.getByRole('button', { name: 'Done' }).click();

  // Save PR #42 on the SAME repository into Task 2 (PROJ-101-pr)
  await page.goto(`/#/git/${regAlpha.id}/pr/42`);
  await expect(page.getByRole('heading', { name: 'Shared repo PR', exact: true })).toBeVisible({ timeout: 20_000 });
  picker = await showTasks(page);
  await picker.getByLabel('Saved task').selectOption({ label: 'PROJ-101-pr' });
  await picker.getByRole('button', { name: 'Add to task' }).click();
  await expect(picker.getByRole('listitem')).toHaveCount(1);
  await taskEvidence(page, 'b1-shared-repo', true);

  // Unlink in Task 2 does not affect Task 1
  await picker.getByRole('button', { name: /Unlink/ }).click();
  await expect(picker.getByText('This task has no links yet.')).toBeVisible();
  await picker.getByLabel('Saved task').selectOption({ label: 'PROJ-101' });
  await expect(picker.getByRole('listitem')).toHaveCount(1);
  await picker.getByRole('button', { name: 'Done' }).click();

  // Switch to Workspace Beta via reload so ws.currentId switches cleanly, then create a task with the SAME ticket label PROJ-101
  await page.evaluate((w) => localStorage.setItem('otto_workspace', w), wsBeta);
  await reloadHome(page);
  await page.goto(`/#/git/${regBeta.id}/graph`);
  await expect(page).toHaveURL(/#\/git/);
  picker = await showTasks(page);
  await expect(picker).toContainText('B1 Beta');
  await expect(picker.getByLabel('Saved task')).toHaveCount(0);
  await picker.getByRole('button', { name: 'New task…' }).click();
  input = page.getByPlaceholder('Task name', { exact: true });
  await input.fill('PROJ-101');
  await input.press('Enter');
  await picker.getByRole('button', { name: 'Add to task' }).click();
  await expect(picker).toContainText('BetaApp');
  await expect(picker).not.toContainText('SharedApp');
  await taskEvidence(page, 'b1-workspace-isolation', true);
  await picker.getByRole('button', { name: 'Done' }).click();

  // Switch back to Workspace Alpha: PROJ-101 retains ONLY SharedApp
  await page.evaluate((w) => localStorage.setItem('otto_workspace', w), wsAlpha);
  await reloadHome(page);
  picker = await showTasks(page);
  await expect(picker).toContainText('B1 Alpha');
  await picker.getByLabel('Saved task').selectOption({ label: 'PROJ-101' });
  await expect(picker).toContainText('SharedApp');
  await expect(picker).not.toContainText('BetaApp');
  await expectNoHorizontalOverflow(page);
});

test('B2: Task A -> Task B -> reload -> return to Task A restores 3 files, unsaved draft, 2 fixture providers, and recovers individually from a deleted file', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const wsId = await seedWorkspace(ctx, base, 'B2 Restore');
  await ctx.dispose();

  const root = tempDir('otto-b2-');
  const files = ['alpha.ts', 'beta.ts', 'gamma.ts'];
  writeFileSync(join(root, 'alpha.ts'), Array.from({ length: 12 }, (_, i) => `export const line${i + 1} = ${i + 1};`).join('\n') + '\n');
  writeFileSync(join(root, 'beta.ts'), 'export const beta = 2;\n');
  writeFileSync(join(root, 'gamma.ts'), 'export const gamma = 3;\n');
  writeFileSync(join(root, 'other.ts'), 'export const other = 99;\n');

  // Two isolated fixture agent sessions with distinct providers (zero real PTY sessions spawned)
  const nowIso = new Date().toISOString();
  const claudeSess = {
    id: 'sess-claude-b2', workspace_id: wsId, kind: 'agent', provider: 'claude',
    title: 'Claude Planner', cwd: root, status: 'idle', archived: false,
    created_at: nowIso, updated_at: nowIso, last_active_at: nowIso, meta: {},
  };
  const codexSess = {
    id: 'sess-codex-b2', workspace_id: wsId, kind: 'agent', provider: 'codex',
    title: 'Codex Verifier', cwd: root, status: 'idle', archived: false,
    created_at: nowIso, updated_at: nowIso, last_active_at: nowIso, meta: {},
  };
  await page.route(`**/api/v1/workspaces/${wsId}/sessions*`, (r) => r.fulfill({ json: [claudeSess, codexSess] }));
  await page.route('**/api/v1/sessions/sess-claude-b2', (r) => r.fulfill({ json: claudeSess }));
  await page.route('**/api/v1/sessions/sess-codex-b2', (r) => r.fulfill({ json: codexSess }));
  await page.route('**/api/v1/sessions/sess-*-b2/scrollback*', (r) => r.fulfill({ json: { data: '', truncated: false } }));

  await page.addInitScript((w) => {
    localStorage.setItem('otto_workspace', w);
    localStorage.setItem('otto_bar_pref', 'hidden');
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_orch_fallback', '0');
    localStorage.setItem('otto.ide.agentOpen', '0');
    localStorage.setItem('otto.ide.preferences.v1', JSON.stringify({ autoSave: false }));
  }, wsId);

  const tabs = page.getByTestId('ide-tabs-strip');
  const editor = page.locator('.ide-editor-area .cm-content:visible').first();

  // Open 3 files in Task A, move cursor into alpha.ts and create an unsaved draft
  for (const name of ['beta.ts', 'gamma.ts', 'alpha.ts']) {
    await page.goto('/#/ide?' + new URLSearchParams({ root, file: join(root, name) }));
    await expect(tabs.locator('.ide-tab.active')).toContainText(name, { timeout: 25_000 });
  }
  await editor.click();
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('ArrowDown');
  await page.keyboard.type('// unsaved task A draft ');
  await expect(tabs.locator('.ide-tab.active .ide-dirty-dot')).toBeVisible();

  let picker = await showTasks(page);
  await picker.getByRole('button', { name: 'New task…' }).click();
  let input = page.getByPlaceholder('Task name', { exact: true });
  await input.fill('Task A');
  await input.press('Enter');
  await picker.getByRole('checkbox', { name: /Include other open files/ }).check();
  await picker.getByRole('button', { name: 'Add to task' }).click();
  await expect(picker.getByRole('listitem')).toHaveCount(3);
  await picker.getByRole('button', { name: 'Done' }).click();

  // Open both fixture provider sessions and attach them to Task A
  await page.goto('/#/agents/sess-codex-b2');
  await expect(page.getByText('Codex Verifier').first()).toBeVisible({ timeout: 20_000 });
  await page.goto('/#/agents/sess-claude-b2');
  await expect(page.getByText('Claude Planner').first()).toBeVisible({ timeout: 20_000 });
  picker = await showTasks(page);
  await picker.getByLabel('Saved task').selectOption({ label: 'Task A' });
  const includeSessions = picker.getByRole('checkbox', { name: /Include other open sessions/ });
  if (await includeSessions.count()) await includeSessions.check();
  await picker.getByRole('button', { name: 'Add to task' }).click();
  await expect(picker).toContainText('Claude Planner');
  await expect(picker).toContainText('Codex Verifier');
  await picker.getByRole('button', { name: 'Done' }).click();

  // Create Task B with other.ts and switch away, close all IDE tabs, and reload
  await page.goto('/#/ide?' + new URLSearchParams({ root, file: join(root, 'other.ts') }));
  await expect(tabs.locator('.ide-tab.active')).toContainText('other.ts', { timeout: 25_000 });
  picker = await showTasks(page);
  await picker.getByRole('button', { name: 'New task…' }).click();
  input = page.getByPlaceholder('Task name', { exact: true });
  await input.fill('Task B');
  await input.press('Enter');
  await picker.getByRole('button', { name: 'Add to task' }).click();
  await picker.getByRole('button', { name: 'Done' }).click();

  // Switch away and simulate relaunch via full Home reload (without discarding the unsaved draft)
  await reloadHome(page);

  // Return to Task A: verify 3 files + unsaved draft survive reload without writing to disk
  picker = await showTasks(page);
  await picker.getByLabel('Saved task').selectOption({ label: 'Task A' });
  await picker.getByRole('button', { name: /File · alpha\.ts/ }).click();
  await expect(tabs.locator('.ide-tab.active')).toContainText('alpha.ts', { timeout: 25_000 });
  for (const name of files) await expect(tabs.locator('.ide-tab').filter({ hasText: name })).toHaveCount(1);
  await expect(editor).toContainText('// unsaved task A draft');
  await expect(tabs.locator('.ide-tab.active .ide-dirty-dot')).toBeVisible();
  expect(readFileSync(join(root, 'alpha.ts'), 'utf8')).not.toContain('unsaved task A draft');
  await taskEvidence(page, 'b2-task-a-files', true);

  // Restore Claude Planner from Task A -> primary opens first and Codex Verifier tab reopens alongside
  picker = await showTasks(page);
  await picker.getByLabel('Saved task').selectOption({ label: 'Task A' });
  await picker.getByRole('button', { name: 'Agent · Claude Planner' }).click();
  await expect(page).toHaveURL(/#\/agents\/sess-claude-b2$/);
  await expect(page.getByText('Claude Planner').first()).toBeVisible({ timeout: 20_000 });
  await expect(page.getByText('Codex Verifier').first()).toBeVisible({ timeout: 20_000 });
  await taskEvidence(page, 'b2-two-providers', true);

  // Individual missing-file recovery: delete beta.ts on disk; alpha.ts & gamma.ts still restore cleanly
  unlinkSync(join(root, 'beta.ts'));
  await reloadHome(page);

  picker = await showTasks(page);
  await picker.getByLabel('Saved task').selectOption({ label: 'Task A' });
  await picker.getByRole('button', { name: /File · alpha\.ts/ }).click();
  await expect(tabs.locator('.ide-tab.active')).toContainText('alpha.ts', { timeout: 25_000 });
  await expect(editor).toContainText('// unsaved task A draft');
  await tabs.locator('.ide-tab', { hasText: 'gamma.ts' }).click();
  await expect(editor).toContainText('export const gamma = 3;');
  await expectNoHorizontalOverflow(page);
});
