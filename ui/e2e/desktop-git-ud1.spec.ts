import { test, expect, type Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { apiCtx, seedWorkspace, tempDir } from './seed';
import { pickDiffOption } from './git-commit-card-fixture';

// Batch UD1 on a real isolated repository: File history shows each entry's
// change (G-321); hiding whitespace in a WIP diff reaches the server (G-114).
let repoId = '';
let workspaceId = '';
let dir = '';
test.beforeAll(async () => {
  const { ctx, base } = await apiCtx();
  workspaceId = await seedWorkspace(ctx, base);
  dir = tempDir('otto-ud1-');
  const git = (...args: string[]) => execFileSync('git', ['-C', dir, ...args], { encoding: 'utf8' }).trim();
  git('init', '-q', '-b', 'main');
  git('config', 'user.email', 'ud1@otto.local');
  git('config', 'user.name', 'UD1');
  git('config', 'commit.gpgsign', 'false');
  for (const [n, body] of [['one', 'alpha\n'], ['two', 'alpha\nbeta\n'], ['three', 'alpha\nbeta\ngamma\n']]) {
    writeFileSync(join(dir, 'a.txt'), body);
    git('add', '.');
    git('commit', '-qm', `step ${n}`);
  }
  writeFileSync(join(dir, 'a.txt'), '  alpha\nbeta\ngamma\n'); // indentation-only WIP change
  const response = await ctx.post(`${base}/api/v1/workspaces/${workspaceId}/repos`, { data: { path: dir, name: 'UD1 repository' } });
  expect(response.ok()).toBeTruthy();
  repoId = (await response.json()).id;
  await ctx.dispose();
});
test.beforeEach(async ({ page }) => {
  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_rail_expanded', '0');
    localStorage.setItem('otto_git_auto_fetch', JSON.stringify({ enabled: false }));
    localStorage.removeItem('otto_local_ignore_ws');
  }, workspaceId);
});
async function openRepo(page: Page, tab = 'graph') {
  await page.goto(`/#/git/${repoId}/${tab}`);
  await expect(page.locator('.rv-tabs').first()).toBeVisible();
}

test('File history: arrow keys step through each commit and show its change to the file (G-321)', async ({ page }, info) => {
  test.skip(page.viewportSize()!.width <= 1024, 'desktop History');
  await openRepo(page);
  const head = page.locator('.graph-row').filter({ hasText: 'step three' }).first();
  await expect(head.locator('.graph-select')).toHaveAttribute('aria-pressed', 'true');
  await page.locator('.detail-diff .cf-row[data-path="a.txt"]').first().click();
  await page.locator('.detail-diff .df-tools').first().click();
  await page.getByRole('menuitem', { name: 'History' }).click();
  const panel = page.locator('section.fh');
  await expect(panel.locator('.fh-row')).toHaveCount(3);
  await panel.locator('.fh-row').first().click();
  const diff = panel.locator('.fh-diff');
  await expect(diff).toContainText('gamma');
  await page.keyboard.press('ArrowDown');
  await expect(diff).toContainText('beta');
  await expect(diff).not.toContainText('gamma');
  await page.keyboard.press('ArrowDown');
  await expect(diff).toContainText('alpha');
  await expect(diff).not.toContainText('beta');
  await page.screenshot({ path: info.outputPath('file-history.png') });
});

test('Hide whitespace changes in a WIP diff empties an indent-only change and offers to show it (G-114)', async ({ page }) => {
  test.skip(page.viewportSize()!.width <= 1024, 'desktop Changes');
  await openRepo(page);
  await page.locator('.wip-row').click();
  const panel = page.locator('.wip-panel');
  const pane = panel.locator('.wp-diff');
  await expect(pane).toContainText('Lines 1 to 3');
  await pickDiffOption(page, /^Hide whitespace changes/);
  await expect(pane).toContainText('Only whitespace changed.');
  await expect(pane).not.toContainText('Lines 1 to 3');
  await pane.getByRole('button', { name: 'Show whitespace changes' }).click();
  await expect(pane).toContainText('Lines 1 to 3');
});
