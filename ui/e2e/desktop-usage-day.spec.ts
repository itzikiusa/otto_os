// Usage, redesigned: what is left comes first and worst first, the chart and
// the table use one colour per provider, and a day picked in the chart narrows
// the table (and its export) to that day. Canned data (usage-page-fixture.ts).
import { expect, test } from '@playwright/test';
import { expectNoHorizontalOverflow } from './helpers';
import { routeUsage, usageMore, usageSummary } from './usage-page-fixture';

test.use({ serviceWorkers: 'block', viewport: { width: 1440, height: 900 } });

test('limits and budgets lead the page, the one closest to running out first', async ({ page }) => {
  await routeUsage(page, { budgetRows: [
    { scope: 'provider', key: 'codex', label: 'Codex', limit_usd: 100, spent_usd: 10, used_fraction: 0.1, warning: false, exceeded: false },
    { scope: 'provider', key: 'claude', label: 'Claude', limit_usd: 500, spent_usd: 460, used_fraction: 0.95, warning: true, exceeded: false },
  ] });
  await page.goto('/#/usage');
  const left = page.getByTestId('usage-remaining');
  await expect(left.getByRole('heading', { name: 'What’s left' })).toBeVisible();
  // Claude's budget has 5 % left, the Codex login 8 %, Codex's budget 90 %; no reading comes last.
  await expect(left.locator('li')).toHaveCount(4);
  const rows = left.locator('li');
  await expect(rows.nth(0)).toContainText('Claude budget');
  await expect(rows.nth(1)).toContainText('Codex, Work');
  await expect(rows.nth(2)).toContainText('Codex budget');
  await expect(rows.nth(3)).toContainText('No reading yet');
  expect((await left.boundingBox())!.y).toBeLessThan((await page.getByTestId('usage-spend').boundingBox())!.y);
  await rows.nth(0).getByRole('button', { name: 'Edit budgets' }).click();
  await expect(page.getByRole('dialog', { name: 'Budgets' })).toBeVisible();
});

test('a clicked day shows in the table, the export and the views the daemon answers', async ({ page }) => {
  const summary = usageSummary();
  await routeUsage(page);
  await page.goto('/#/usage');
  const where = page.getByTestId('usage-where');
  await expect(where.locator('.cost-row')).toHaveCount(4);

  // One colour per provider in both places.
  const claude = await page.locator('.daily-svg path[data-provider="claude"]').first().evaluate((el) => getComputedStyle(el).fill);
  const swatch = await where.locator('.cost-row').first().locator('.swatch').evaluate((el) => getComputedStyle(el).backgroundColor);
  expect(claude).toBe(swatch);

  const day = summary.daily[20].day;
  const bar = page.locator(`[data-daily-bar="${day}"]`);
  await bar.hover();
  await expect(page.getByTestId('usage-day-tip')).toContainText('Cache read');
  await bar.click();
  await expect(page.getByRole('combobox', { name: 'Chart day' })).toHaveValue(day);
  await expect(where.getByRole('heading')).toContainText('Where it went on');
  await expect(where.locator('.cost-row')).toHaveCount(1);
  const download = page.waitForEvent('download');
  await page.getByTestId('usage-export').click();
  expect((await download).suggestedFilename()).toContain('usage-providers-' + day);

  // Features of a day are only known to the daemon.
  await page.getByTestId('usage-where-feature').click();
  await expect(where.locator('.cost-row')).toHaveCount(1);
  await expect(where).toContainText('review', { ignoreCase: true });
  const attribution = page.waitForRequest((r) => r.url().includes('/usage/attribution') && r.url().includes('day=' + day));
  await page.getByTestId('usage-where-work').click();
  await attribution;

  await page.getByRole('button', { name: 'Show all 30 days' }).click();
  await expect(where.getByRole('heading')).toHaveText('Where it went');
  await page.getByTestId('usage-where-provider').click();
  await expect(where.locator('.cost-row')).toHaveCount(4);
  await expectNoHorizontalOverflow(page);
});

test('cache reads leave the total, the bars and the table together', async ({ page }) => {
  await routeUsage(page);
  await page.goto('/#/usage');
  const total = page.getByTestId('usage-spend').getByRole('heading');
  const amount = page.getByTestId('usage-where').locator('.cost-row .amount').first();
  const [before, row] = [await total.innerText(), await amount.innerText()];
  const cache = page.getByRole('switch', { name: 'Include cache reads' });
  await expect(cache).toHaveAttribute('aria-checked', 'true');
  await cache.click();
  await expect(total).not.toHaveText(before);
  await expect(amount).not.toHaveText(row);
  // An estimate always covers every token, so there is nothing to switch.
  await page.getByRole('button', { name: 'Est. cost' }).click();
  await expect(cache).toHaveCount(0);
  await expect(total).toContainText('estimated');
});

test('everything that left the page is in the ⋯ menu', async ({ page }) => {
  await routeUsage(page);
  await page.goto('/#/usage');
  await expect(page.getByTestId('usage-spend')).toBeVisible();
  await page.getByTestId('page-header').getByRole('button', { name: 'More actions', exact: true }).click();
  const menu = page.locator('.ctx-menu');
  for (const name of ['Report…', 'Diagnostics', 'System load…', 'Export this table (Provider)', 'Export daily totals (CSV)',
    'Export summary and top 50 sessions (JSON)', 'Budgets…', 'Unattended work…', 'Storage and retention…', 'Refresh limits only', 'Customize view']) {
    await expect(menu.getByRole('menuitem', { name, exact: true })).toBeVisible();
  }
  await expect(menu.getByRole('menuitemcheckbox', { name: 'Refresh every minute' })).toBeVisible();
  await page.keyboard.press('Escape');
  await usageMore(page, 'Storage and retention…');
  await expect(page.getByRole('dialog')).toBeVisible();
});
