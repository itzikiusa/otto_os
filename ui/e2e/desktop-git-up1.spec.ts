import { test, expect, type Page, type TestInfo } from '@playwright/test';

// Batch UP1 (PR UI) in MOCK mode (ui/src/lib/api/mock.ts): the PR ⋯ menu
// (G-375) and the account form hints (G-351, G-353), captured light + dark.

test.beforeEach(async ({ page }, testInfo) => {
  test.skip(testInfo.project.name !== 'desktop-browser', 'desktop-browser only');
  await page.addInitScript(() => {
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_rail_expanded', '0');
    localStorage.removeItem('otto_pr_tab_rep_otto_42');
  });
});

async function capture(page: Page, info: TestInfo, name: string): Promise<void> {
  for (const scheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: scheme });
    const path = info.outputPath(`${name}-${scheme}.png`);
    await page.screenshot({ path });
    await info.attach(`${name}-${scheme}`, { path, contentType: 'image/png' });
  }
}

test('G-375: the PR ⋯ menu has one Merge and a Copy flyout', async ({ page }, info) => {
  await page.goto('/#/git/rep_otto/pr/42');
  await expect(page.locator('.shell')).toBeVisible({ timeout: 15_000 });
  await page.getByRole('button', { name: 'More pull request actions' }).click();
  const menu = page.locator('.ctx-menu').first();
  await expect(menu.getByText('Merge', { exact: true })).toBeVisible();
  await expect(menu.getByText('Squash and merge', { exact: true })).toHaveCount(0);
  await expect(menu.getByText('Edit title and description', { exact: true })).toHaveCount(0);
  await menu.getByText('Copy', { exact: true }).hover();
  await expect(page.locator('.ctx-menu').getByText('Checkout command', { exact: true })).toBeVisible();
  await capture(page, info, 'pr-more-menu');
});

test('G-353 / G-351: the account form asks for an Atlassian API token and a bare GitLab host', async ({ page }, info) => {
  await page.goto('/#/settings/git-accounts');
  await page.getByRole('button', { name: 'Add account' }).first().click();
  const dlg = page.getByRole('dialog', { name: 'Add Git account' });
  await dlg.getByRole('button', { name: 'Bitbucket' }).click();
  await expect(dlg.getByText(/API token with pull request read\/write scopes/)).toBeVisible();
  await capture(page, info, 'git-account-bitbucket');
  await dlg.getByRole('button', { name: 'GitLab' }).click();
  await expect(dlg.locator('#ga-base')).toHaveAttribute('placeholder', 'https://gitlab.example.com');
});
