// Usage on a phone: the first screen reads top to bottom (what is left, the
// month, the chart, Where it went, then the details card); the By-model rows
// are two lines that never scroll sideways, and the switch is finger-sized.
import { test, expect, type Page } from '@playwright/test';
import { routeUsage } from './usage-page-fixture';
import { expectFingerSized, expectNoHorizontalOverflow } from './helpers';

test.use({ serviceWorkers: 'block' });
const phone = (page: Page) => page.evaluate(() => window.innerWidth <= 640);

test('model rows stay inside their card and the switch takes a finger', async ({ page }) => {
  await routeUsage(page);
  await page.goto('/#/usage');
  await expect(page.locator('.shell')).toBeVisible({ timeout: 30_000 });
  test.skip(!(await phone(page)), 'phone layouts only');
  await expect(page.getByTestId('usage-spend')).toContainText('on track for');
  const tab = page.getByTestId('usage-where-model');
  expect((await tab.boundingBox())!.height).toBeGreaterThanOrEqual(44);
  // The header's Refresh, Export and ⋯ and the limits' refresh take a finger (design review 2, H8).
  const head = page.getByTestId('page-header');
  await expectFingerSized(...(await head.getByRole('group', { name: 'Time window' }).getByRole('button').all()));
  await expectFingerSized(...(await head.locator('.ph-actions :is(.btn, .icon-btn):visible').all()), head.locator('.ph-more'), page.getByRole('button', { name: 'Refresh remaining limits' }));
  await tab.tap();
  const models = page.getByTestId('usage-models');
  await expect(models.locator('.cost-row')).toHaveCount(4);
  const vw = page.viewportSize()!.width;
  for (const row of await models.locator('.cost-row').all()) {
    await row.scrollIntoViewIfNeeded();
    const cost = (await row.locator('.bar-cost').boundingBox())!;
    expect(cost.x + cost.width, 'cost inside the screen').toBeLessThanOrEqual(vw);
    expect(await row.evaluate((el) => el.scrollWidth <= el.clientWidth + 1), 'row does not scroll sideways').toBe(true);
  }
  await expect(page.getByTestId('usage-details')).toContainText('Budgets');
  await expectNoHorizontalOverflow(page);
});

test('Usage keeps current allowances before the chart at compact widths', async ({ page }, info) => {
  await routeUsage(page);
  await page.goto('/#/usage');
  await expect(page.getByTestId('usage-refreshed')).toContainText('Updated');
  const remaining = page.getByTestId('usage-remaining');
  await expect(remaining).toBeVisible();
  if (page.viewportSize()!.width <= 640) {
    const chart = page.getByRole('heading', { name: 'Cost per day' });
    expect((await remaining.boundingBox())!.y).toBeLessThan((await chart.boundingBox())!.y);
  }
  await expectNoHorizontalOverflow(page);
  await page.screenshot({ animations: 'disabled', path: info.outputPath('usage-compact.png') });
  await page.locator('html').evaluate((el) => el.setAttribute('dir', 'rtl'));
  await expectNoHorizontalOverflow(page);
});

test('all four time windows fit their touch control and remain tappable at its bottom edge', async ({ page }) => {
  await routeUsage(page);
  await page.goto('/#/usage');
  const group = page.getByRole('group', { name: 'Time window' });
  const buttons = group.getByRole('button');
  await expect(buttons).toHaveCount(4);
  const controls = await buttons.all();
  await expectFingerSized(...controls);
  for (const control of controls) {
    const parent = (await group.boundingBox())!;
    const box = (await control.boundingBox())!;
    expect(box.y).toBeGreaterThanOrEqual(parent.y);
    expect(box.y + box.height).toBeLessThanOrEqual(parent.y + parent.height + 1);
    await control.tap({ position: { x: box.width / 2, y: box.height - 3 } });
    await expect(control).toHaveAttribute('aria-pressed', 'true');
    const days = (await control.innerText()).replace('d', '');
    await expect(page.getByTestId('usage-spend').locator('.headline')).toContainText('Last ' + days + ' days');
  }
  await expectNoHorizontalOverflow(page);
});
