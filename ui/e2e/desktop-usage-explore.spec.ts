import { test, expect } from '@playwright/test';
import { routeUsage, usageMore, usageSummary } from './usage-page-fixture';
import { expectNoHorizontalOverflow, expectFullyInViewport } from './helpers';

test.use({ serviceWorkers: 'block' });

test('inspect the busiest day by keyboard, including models below the first 50', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  const { calls } = await routeUsage(page);
  const summary = usageSummary();
  const peak = summary.daily_models[6];
  summary.daily_models.push(...Array.from({ length: 80 }, (_, i) => ({
    ...peak, model: 'custom-model-' + i, total_tokens: 1000 - i, cost_usd: 0.01,
  })));
  await page.route('**/usage/summary?**', r => r.fulfill({ json: summary }));
  await page.goto('/#/usage');
  await page.getByRole('button', { name: /^Peak/ }).press('Enter');
  await expect(page.getByRole('combobox', { name: 'Chart day' })).toHaveValue(peak.day);
  // The table shows that day: its models, the biggest 50 of them first.
  await page.getByTestId('usage-where-model').press('Enter');
  const detail = page.getByTestId('usage-models');
  await expect(detail.locator('.cost-row')).toHaveCount(50);
  const filter = detail.getByRole('searchbox');
  await filter.fill('MODEL-79');
  await expect(detail.locator('.cost-row')).toHaveCount(1);
  await expect(detail.locator('.cost-row .amount')).toHaveText('921');
  await page.getByRole('button', { name: 'Est. cost' }).click();
  await expect(detail).toContainText('$0.01');
  await filter.clear();
  await page.locator('[data-daily-bar][aria-pressed="true"]').press('ArrowLeft');
  await expect(page.getByRole('combobox', { name: 'Chart day' })).toHaveValue(summary.daily[5].day);
  await expect(detail.locator('.cost-row')).toHaveCount(1);
  await expect(detail).toContainText('claude-opus');
  expect(calls.some(c => c.endsWith('/usage/report'))).toBe(false);
  await expectNoHorizontalOverflow(page);
});

test('session sort follows the selected metric and multi-term search can be reset by keyboard', async ({ page }) => {
  await routeUsage(page);
  const summary = usageSummary();
  summary.session_count = summary.sessions.length;
  summary.sessions[3].cost_usd = 130;
  summary.sessions[7].total_tokens = 45_000_000;
  await page.route('**/usage/summary?**', r => r.fulfill({ json: summary }));
  await page.goto('/#/usage');
  const sessions = page.getByRole('button', { name: '40 sessions' });
  await expect(sessions).toBeEnabled();
  await sessions.press('Enter');
  await expect(page.getByTestId('usage-where-session')).toBeFocused();
  const first = page.locator('.sess-row').first();
  await page.getByLabel('Sort sessions').selectOption('metric');
  await expect(first).toContainText('clipboard tests 7');
  await page.getByRole('button', { name: 'Est. cost' }).click();
  await expect(first).toContainText('clipboard tests 3');
  await expect(first).toContainText('Fallback rate');
  const query = page.getByRole('searchbox', { name: 'Search sessions or dates' });
  await query.fill('Harbor WORK clipboard');
  await expect(page.locator('.sess-row')).toHaveCount(1);
  await expect(first).toContainText('clipboard tests 1');
  await page.getByRole('button', { name: 'Clear filters' }).press('Enter');
  await expect(query).toBeFocused();
  await expect(first).toContainText('clipboard tests 3');
});

test('report jumps focus into the requested section and keeps wide tables contained', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await routeUsage(page);
  const summary = usageSummary(180);
  await page.route('**/usage/report?**', r => r.fulfill({ json: {
    ...summary, totals: summary.providers[0], monthly: [], generated_at: new Date().toISOString(),
    priced_as_of: '2026-11-01', otto_only: true,
  } }));
  await page.goto('/#/usage');
  await usageMore(page, 'Report…');
  await page.setViewportSize({ width: 390, height: 844 });
  const nav = page.getByRole('navigation', { name: 'Report sections' });
  await nav.getByRole('button', { name: 'By session' }).press('Enter');
  const title = page.getByRole('heading', { name: 'By session' });
  await expect(title).toBeFocused();
  await expectFullyInViewport(page, title);
  const table = page.getByRole('region', { name: 'By session usage table' });
  await table.focus();
  await table.evaluate(node => node.scrollTo(500, 300));
  await expectFullyInViewport(page, table.getByRole('columnheader', { name: 'Session' }));
  await expectNoHorizontalOverflow(page);
});
