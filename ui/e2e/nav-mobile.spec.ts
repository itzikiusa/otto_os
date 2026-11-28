import { test, expect, type Page } from '@playwright/test';

// ─────────────────────────────────────────────────────────────────────────────
// Phone shell navigation (≤640px live width):
//   • the Navigator drawer has its OWN open-state — closed on every load, even
//     when the desktop "sidebar expanded" preference (otto_rail_expanded=1) is
//     set on the device (it used to reuse that flag and open over every page);
//   • the phone's one header row (the page's PageHeader, or the shell bar on
//     a page without one) titles the page with the registry label, not the raw route id
//     ("Mission Control", not "Mission-Control"; "Skills Lab", not "Skills-Eval");
//   • tapping a module in the drawer navigates AND closes the drawer.
// ─────────────────────────────────────────────────────────────────────────────

async function isPhone(page: Page): Promise<boolean> {
  return page.evaluate(() => window.innerWidth <= 640);
}

async function boot(page: Page, route: string): Promise<void> {
  await page.addInitScript(() => localStorage.setItem('otto_rail_expanded', '1'));
  await page.goto(`/#/${route}`);
  await expect(page.locator('.shell')).toBeVisible({ timeout: 30_000 });
}

const drawer = (page: Page) => page.locator('.drawer[aria-label="Navigator"]');

test('phone: drawer closed on load; top-bar title uses registry labels', async ({ page }) => {
  await boot(page, 'scheduled-tasks');
  test.skip(!(await isPhone(page)), 'phone-mode only (≤640px live viewport)');
  await expect(drawer(page)).toHaveCount(0);

  // A reload doesn't bring it back either.
  await page.reload();
  await expect(page.locator('.shell')).toBeVisible();
  await expect(drawer(page)).toHaveCount(0);

  // A page that draws its own PageHeader: that header IS the one row (no shell bar).
  await expect(page.getByTestId('page-header').first()).toBeVisible();
  await expect(page.locator('.mtopbar')).toHaveCount(0);
  await expect(page.getByTestId('page-header').first().getByRole('button', { name: 'Open navigator' })).toBeVisible();
  // Agents' phone list page draws its own PageHeader too (8d5334ab8): that
  // header is its one row, titled with the registry label.
  await page.goto('/#/agents');
  await expect(page.getByTestId('page-header').first()).toBeVisible();
  await expect(page.getByTestId('page-header').first()).toContainText('Agents');
  await expect(page.locator('.mtopbar')).toHaveCount(0);
});

test('phone: tapping a module in the drawer navigates and closes it', async ({ page }) => {
  await boot(page, 'home');
  test.skip(!(await isPhone(page)), 'phone-mode only (≤640px live viewport)');
  await page.getByRole('button', { name: 'Open navigator' }).click();
  await expect(drawer(page)).toBeVisible();
  // Sections render in the drawer too.
  await expect(drawer(page).getByTestId('sidebar-group-build')).toBeVisible();
  await drawer(page).getByRole('button', { name: 'Vault', exact: true }).click();
  await expect.poll(() => page.evaluate(() => window.location.hash)).toBe('#/vault');
  await expect(drawer(page)).toHaveCount(0);
  await expect(page).toHaveTitle(/^Vault/);
});

test('phone: desktop side-panel preference never opens a drawer on load or navigation', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.addInitScript(() => localStorage.setItem('otto_right_open', '1'));
  await page.goto('/#/home');
  await expect(page.locator('.shell')).toBeVisible();
  const right = page.locator('.drawer.right:not(.inline)');
  await expect(right).toBeHidden();
  await page.getByRole('button', { name: 'Side panel', exact: true }).click();
  await expect(right).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(right).toBeHidden();
  await page.getByRole('button', { name: 'Open navigator', exact: true }).click();
  await drawer(page).getByRole('button', { name: 'Vault', exact: true }).click();
  await expect(right).toBeHidden();
  await page.reload();
  await expect(page.locator('.shell')).toBeVisible();
  await expect(right).toBeHidden();
  expect(await page.evaluate(() => localStorage.getItem('otto_right_open'))).toBe('1');
  // Going back to a wide layout restores the saved desktop panel; returning
  // to phone starts with the overlay closed again.
  await page.setViewportSize({ width: 1440, height: 900 });
  await expect(page.locator('.drawer.right.inline')).toBeVisible();
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(right).toBeHidden();
});
