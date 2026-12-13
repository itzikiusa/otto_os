import { test, expect } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { mkdirSync, realpathSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { apiCtx, tempDir } from './seed';

test('IDE keeps the primary folder first and sorts attached repositories by name', async ({ page }, info) => {
  const baseDir = realpathSync(tempDir('otto-ide-roots-'));
  const names = ['go_utilities', 'promotions', 'go_tests_utils', 'Repo10', 'cbo_player', 'repo2', 'go_admission'];
  const [root, ...attachments] = names.map((name) => {
    const folder = join(baseDir, name);
    mkdirSync(folder);
    execFileSync('git', ['init', '-q', folder]);
    writeFileSync(join(folder, 'README.md'), name);
    return folder;
  });
  const { ctx, base } = await apiCtx();
  let ws: string;
  try {
    const created = await ctx.post(`${base}/api/v1/workspaces`, { data: { name: 'Root order', root_path: root } });
    expect(created.ok(), await created.text()).toBeTruthy();
    ws = (await created.json()).id;
    const saved = await ctx.put(`${base}/api/v1/ide/environments`, {
      data: { target: { kind: 'local', workspace_id: ws, root, connection_id: null }, additional_roots: attachments, env_vars: [] },
    });
    expect(saved.ok(), await saved.text()).toBeTruthy();
  } finally {
    await ctx.dispose();
  }
  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_rail_expanded', '0');
    localStorage.setItem('otto.ide.agentOpen', '0');
  }, ws);
  await page.goto('/#/ide');
  const tree = page.getByTestId('ide-project-tree');
  const roots = tree.locator('.is-root-name');
  const expected = ['go_utilities', 'cbo_player', 'go_admission', 'go_tests_utils', 'promotions', 'repo2', 'Repo10'];
  await expect(roots).toHaveText(expected, { timeout: 15_000 });
  const promotions = tree.getByRole('treeitem').filter({ has: page.getByText('promotions', { exact: true }) });
  await promotions.click();
  await expect(tree.locator(`[data-tree-key="${join(baseDir, 'promotions', 'README.md')}"]`)).toBeVisible();
  await expect(roots).toHaveText(expected);
  await tree.screenshot({ path: info.outputPath('sorted-light.png') });
  await page.getByTestId('ide-target-switcher').click();
  const attached = page.getByTestId('ide-workspace-popover').locator('.ws-attached-row > .ws-item-copy .ws-item-sub');
  await expect(attached).toHaveText(expected.map(name => join(baseDir, name)));
  await page.keyboard.press('Escape');
  await page.getByTestId('ide-run-config-select').click();
  const suites = page.getByTestId('ide-repo-test-suite-row').locator('.run-item-name');
  await expect(suites).toHaveText(expected);
  await page.getByRole('searchbox', { name: 'Filter launch targets' }).fill('repo');
  await expect(suites).toHaveText(['repo2', 'Repo10']);
  await page.keyboard.press('Escape');
  await page.getByTestId('ide-dock-tab-git').click();
  const options = page.getByTestId('ide-git-repo-select').locator('option');
  // Expand in attachment order. Git replaces its folder fallback with repo IDs as it discovers them.
  for (const name of names.slice(2)) {
    await tree.getByText(name, { exact: true }).click();
  }
  await expect(options.first()).not.toHaveAttribute('value', root);
  await expect(options).toHaveText(expected);
  await page.emulateMedia({ colorScheme: 'dark' });
  await page.reload();
  await expect(roots).toHaveText(expected, { timeout: 15_000 });
  await tree.screenshot({ path: info.outputPath('sorted-dark.png') });
});
