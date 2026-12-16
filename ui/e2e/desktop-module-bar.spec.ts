import { expect, test } from '@playwright/test';
import { expectFullyInViewport } from './helpers';

// Exercise hit testing on actual pages. A clipped dock can still have the
// right bounding box while every click lands on the footer behind it.
for (const route of ['git/rep_otto', 'workflows', 'usage', 'api']) {
  test(`Ask Otto opens from the status bar on ${route}`, async ({ page }) => {
    await page.setViewportSize({ width: 1120, height: 768 });
    await page.addInitScript(() => {
      localStorage.setItem('otto_mock', '1');
      localStorage.setItem('otto_rail_expanded', '0');
    });
    await page.goto('/#/' + route);
    const dock = page.locator('.statusbar').getByRole('button', { name: 'Ask Otto', exact: true });
    await expect(dock).toBeVisible();
    await expectFullyInViewport(page, dock);
    await dock.click();
    await expect(page.getByRole('combobox', { name: 'Ask Otto or search commands' })).toBeFocused();
  });
}
