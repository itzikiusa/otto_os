import { test, expect } from '@playwright/test';
import { expectFingerSized, expectNoHorizontalOverflow } from './helpers';

// Home on a phone: one column above the bottom nav — the headline, the "Ask
// anything" composer (no in-app floating bar on a phone: it opens the command
// sheet), the three views, working / next / limits under them, then Pinned.

test('phone: Home is one column; the composer opens the command sheet; rows are finger-sized', async ({ page }) => {
  await page.addInitScript(() => localStorage.removeItem('otto_home_views'));
  await page.goto('/#/home');
  await expect(page.locator('.shell')).toBeVisible({ timeout: 30_000 });
  test.skip(!(await page.evaluate(() => window.innerWidth <= 640)), 'phone only');
  const today = page.getByRole('region', { name: 'Today' });
  await expect(today.locator('.hello')).toHaveText(/^(Nothing needs you|\d+ things? needs? you)$/);
  const views = today.getByRole('tablist', { name: 'Home view' }).getByRole('tab');
  await expect(views).toHaveText(['Now', 'Catch up', 'Timeline']);
  await expectFingerSized(...await views.all());
  for (const row of await today.locator('[data-testid^="home-row-"]:visible').all()) {
    expect((await row.boundingBox())!.height).toBeGreaterThanOrEqual(44);
  }
  await expectNoHorizontalOverflow(page);
  // Pinned: the space tab, + and ⋯ take a finger (design review 2, H8).
  const space = page.getByRole('tab', { name: 'Overview' });
  await space.scrollIntoViewIfNeeded();
  await expectFingerSized(space, page.getByRole('button', { name: 'Add space' }), page.getByRole('button', { name: 'Space options' }));
  const ask = page.getByTestId('home-ask');
  expect((await ask.boundingBox())!.height).toBeGreaterThanOrEqual(44);
  await ask.tap();
  await expect(page.getByRole('dialog').first()).toBeVisible();
});
