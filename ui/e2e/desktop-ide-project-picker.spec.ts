import { test, expect } from '@playwright/test';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { expectNoHorizontalOverflow } from './helpers';

test.use({ serviceWorkers: 'block', viewport: { width: 1280, height: 800 } });

for (const [mode, scenario] of [
  ['scan', 'search all pages of a directory with over 1,024 folders'],
  ['direct', 'create a project directly from an empty folder'],
  ['fallback', 'use All folders after a scan error and detect languages in the project'],
]) {
  test(scenario, async ({ page }, info) => {
    const direct = mode === 'direct';
    const fallback = mode === 'fallback';
    test.skip(info.project.name !== 'desktop-browser', 'desktop project picker');
    test.setTimeout(90_000);
    const parent = realpathSync(mkdtempSync(join(tmpdir(), 'otto-picker-')));
    const name = direct ? 'Plain folder' : fallback ? '.utilities' : 'go_utilities';
    const root = join(parent, name);
    const extra = fallback ? ['worker', 'frontend', 'library'] : [];
    const manifests = ['pyproject.toml', 'package.json', 'Cargo.toml'];
    try {
      mkdirSync(root);
      for (const [i, dir] of extra.entries()) {
        mkdirSync(join(parent, dir));
        writeFileSync(join(parent, dir, manifests[i]), '');
      }
      if (!direct) {
        if (!fallback) for (let i = 0; i < 1030; i++) mkdirSync(join(parent, 'dir-' + i));
        writeFileSync(join(root, 'go.mod'), 'module example.com/utilities\n');
      }
      await page.addInitScript((scheme) => localStorage.setItem('otto_scheme', scheme), direct ? 'light' : 'dark');
      if (fallback) await page.route('**/ide/projects/scan-repos', route =>
        route.fulfill({ status: 500, json: { message: 'Project discovery unavailable' } }));
      await page.goto('/#/ide');
      await expect(page.getByTestId('ide-project-tree')).toBeVisible({ timeout: 30_000 });
      const switcher = page.getByTestId('ide-target-switcher');
      await expect(switcher).toContainText('Scratches', { timeout: 30_000 });
      await switcher.click();
      await page.getByTestId('ide-popover-top-new-project').click();
      const path = page.getByTestId('ide-bulk-parent-input');
      await path.fill(direct ? root : parent);
      await path.press('Enter');
      const confirm = page.getByTestId('ide-bulk-confirm-btn');
      await expect(confirm).toBeDisabled();
      if (direct) {
        const current = page.getByTestId('ide-bulk-current-folder');
        await current.focus();
        await current.press('Space');
        await expect(current).toBeChecked();
      } else if (fallback) {
        await expect(page.getByTestId('ide-bulk-repo-list').getByRole('button', { name: 'Retry' })).toBeVisible();
        await page.getByRole('checkbox', { name: /All folders/ }).check();
        const row = page.getByTestId('ide-bulk-repo-row').filter({ hasText: name });
        await row.getByRole('checkbox').check();
        await expect(row).not.toContainText('Go');
        for (const dir of extra) {
          await page.getByTestId('ide-bulk-repo-row').filter({ hasText: dir }).getByRole('checkbox').check();
        }
      } else {
        await expect(page.getByTestId('ide-bulk-select-visible')).toContainText('1031');
        await expect(page.getByTestId('ide-bulk-repo-row')).toHaveCount(200);
        await page.getByTestId('ide-bulk-repo-filter').fill('utilities');
        const row = page.getByTestId('ide-bulk-repo-row').filter({ hasText: name });
        await expect(row).toContainText('Go');
        await row.getByRole('checkbox').check();
      }
      await expect(confirm).toBeEnabled();
      await expectNoHorizontalOverflow(page);
      await info.attach('picker', { body: await page.screenshot(), contentType: 'image/png' });
      await page.setViewportSize({ width: 390, height: 844 });
      await expectNoHorizontalOverflow(page);
      await expect(confirm).toBeInViewport();
      await info.attach('phone', { body: await page.screenshot(), contentType: 'image/png' });
      await page.setViewportSize({ width: 1280, height: 800 });
      if (fallback) await page.getByTestId('ide-bulk-project-name').fill(name);
      const saved = page.waitForRequest(r => r.method() === 'POST' && r.url().endsWith('/ide/projects'));
      await confirm.click();
      expect((await saved).postDataJSON()).toMatchObject({ name, primary_root: root, folders: [root, ...extra.map(dir => join(parent, dir))] });
      await expect(page.getByTestId('ide-bulk-repo-modal')).toBeHidden();
      await expect(switcher).toContainText(name);
      await expect(page.getByRole('button', { name: 'Security', exact: true })).toBeVisible();
      if (fallback) {
        await page.keyboard.press('Meta+,');
        await page.getByTestId('ide-settings-nav-project.modules').click({ timeout: 10_000 });
        const modules = page.getByTestId('ide-settings-modules-list');
        for (const lang of ['Go', 'Python', 'TS / Node', 'Rust']) {
          await expect(modules.getByText(lang, { exact: true })).toBeVisible();
        }
      }
    } finally {
      rmSync(parent, { recursive: true, force: true });
    }
  });
}
