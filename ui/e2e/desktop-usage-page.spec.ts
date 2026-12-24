// Usage, first screen in words (spec E): what is left, one chart (tokens
// first; in cost "This month ≈ $X · on track for $Y"), one "Where it went"
// table with a switch and its Export; the forecast, attribution and system metrics are
// fetched only when their view opens. Canned data (usage-page-fixture.ts).
import { test, expect } from '@playwright/test';
import { readFile } from 'node:fs/promises';
import { routeUsage, usageMore } from './usage-page-fixture';
import { expectNoHorizontalOverflow, expectFullyInViewport } from './helpers';

test.use({ serviceWorkers: 'block' });

const opened = (calls: string[]) => calls.filter((c) => !c.includes('/usage/limits')).map((c) => c.split(' ')[1]).sort();

test('opening Usage asks for four things and says the month in words', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const r = await routeUsage(page, { budgetRows: [{ scope: 'provider', key: 'claude', label: 'Claude', limit_usd: 500, spent_usd: 460, used_fraction: 0.92, warning: true, exceeded: false }] });
  await page.goto('/#/usage');
  const spend = page.getByTestId('usage-spend');
  await expect(spend.getByRole('heading', { name: /tokens in 30 days/ })).toBeVisible();
  await expect(spend.locator('.totals')).not.toContainText('$');
  await expect(page.getByTestId('usage-where')).not.toContainText('$');
  await page.getByRole('button', { name: 'Est. cost' }).click();
  await expect(spend).toContainText(/This month ≈ \$[\d,.]+ · on track for \$[\d,.]+/);
  await expect(spend).toContainText('≈ $854.23');
  await expect(page.getByTestId('usage-remaining').getByText('Claude budget 92 % used')).toHaveCount(1);
  await expect(spend.getByRole('heading', { name: /estimated in 30 days/ })).toBeVisible();
  // Where it went: provider first, biggest cost on top, cost on the row.
  const where = page.getByTestId('usage-where');
  await expect(where.locator('.cost-row').first()).toContainText('Claude Code');
  await expect(where.locator('.cost-row').first()).toContainText('$529.62');
  const budget = page.getByTestId('usage-budget-provider:claude');
  await expect(budget).toContainText('$460 of $500 used');
  // Worst first: 8% left of a login comes before 92% used of a budget, and
  // the names of both start at the same place, after their provider's icon.
  const login = page.getByTestId('limits-row-codex:account:acc-work');
  await expect(login).toContainText('8% left');
  await expect(budget.locator('.who svg')).toBeVisible();
  const [loginName, budgetName] = [(await login.locator('.acct-name').boundingBox())!, (await budget.locator('.budget-name').boundingBox())!];
  expect(loginName.y).toBeLessThan(budgetName.y);
  expect(Math.abs(loginName.x - budgetName.x)).toBeLessThan(1);
  await page.screenshot({ animations: 'disabled', path: test.info().outputPath('usage-first-view.png') });
  // Nothing below the fold was fetched: no metrics, forecast or attribution.
  await expect.poll(() => opened(r.calls)).toEqual(['/usage/budgets', '/usage/status', '/usage/summary']);
  expect(r.calls.some((c) => c.includes('/usage/limits'))).toBe(true);
  await expectNoHorizontalOverflow(page);
});

test('each view fetches its own data only when it opens, and Export saves what is shown', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const r = await routeUsage(page);
  await page.goto('/#/usage');
  await expect(page.getByTestId('usage-where')).toBeVisible();

  let download = page.waitForEvent('download');
  await page.getByTestId('usage-export').click();
  expect((await download).suggestedFilename()).toMatch(/^otto-usage-providers-30d-otto-\d{4}-\d{2}-\d{2}\.csv$/);

  await page.getByTestId('usage-where-feature').click();
  await expect(page.getByTestId('usage-where')).toContainText('Goal loop');
  await expect(page.getByTestId('usage-where')).not.toContainText('Next agent run');
  await page.getByRole('button', { name: 'Est. cost' }).click();
  await expect(page.getByTestId('usage-where')).toContainText('Next agent run on Claude Code ≈ $0.42');
  expect(r.calls).toContain('POST /usage/forecast');

  await page.getByTestId('usage-where-session').click();
  await expect(page.getByRole('button', { name: 'Open session Fix flaky clipboard tests 1', exact: true })).toBeVisible();
  for (const [i, text] of [[1, 'Codex · Work'], [2, 'Claude Code · Team'], [3, 'Codex · Personal']] as const) {
    await expect(page.locator('.sess-row').filter({ hasText: `clipboard tests ${i}` }).first()).toContainText(text);
  }
  download = page.waitForEvent('download');
  await page.getByTestId('usage-export').click();
  expect((await download).suggestedFilename()).toMatch(/^otto-usage-sessions-30d-otto-\d{4}-\d{2}-\d{2}\.csv$/);

  expect(r.calls.some((c) => c.includes('/usage/attribution'))).toBe(false);
  await page.getByTestId('usage-where-work').click();
  await expect(page.locator('.attribution-panel .attr-row')).toHaveCount(2);
  download = page.waitForEvent('download');
  await page.getByTestId('usage-export').click();
  expect((await download).suggestedFilename()).toMatch(/^otto-attribution-origin-30d-otto-\d{4}-\d{2}-\d{2}\.csv$/);

  expect(r.calls.some((c) => c.includes('/usage/metrics'))).toBe(false);
  await usageMore(page, 'System load…');
  await expect(page.getByTestId('usage-system-load')).toContainText('CPU');
  expect(r.calls).toContain('GET /usage/metrics');
});

test('Report and Diagnostics stay in the ⋯ menu', async ({ page }) => {
  await routeUsage(page);
  await page.goto('/#/usage');
  await usageMore(page, 'Diagnostics');
  await expect(page).toHaveURL(/#\/usage\/otto/);
  await page.locator('[data-testid="page-header"]').getByRole('button', { name: 'Usage', exact: true }).click();
  await expect(page.getByTestId('usage-spend')).toBeVisible();
  await usageMore(page, 'Report…');
  await expect(page.getByTestId('usage-report')).toBeVisible();
});

// The window's total is said once (design review 2, N9): the heading is that
// figure, and the line under it does not repeat it.
test('the window cost is said once', async ({ page }) => {
  await routeUsage(page);
  await page.goto('/#/usage');
  const spend = page.getByTestId('usage-spend');
  await expect(spend).toBeVisible();
  await page.getByText('7d', { exact: true }).click();
  await expect(spend.getByText(/in 7 days/)).toHaveCount(1);
});

// The headline counts every session of the window (the daemon lists only
// 50), and a range seen once shows again without a request.
test('the session count is the window’s and a seen range is not fetched again', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const r = await routeUsage(page);
  await page.goto('/#/usage');
  const spend = page.getByTestId('usage-spend');
  await expect(spend).toContainText('137 sessions');
  const summaries = () => r.calls.filter((c) => c.endsWith('/usage/summary')).length;
  await expect.poll(summaries).toBe(1);
  await page.getByText('7d', { exact: true }).click();
  await expect(spend.getByText(/in 7 days/)).toHaveCount(1);
  await expect.poll(summaries).toBe(2);
  await page.getByText('30d', { exact: true }).click();
  await expect(spend).toContainText('in 30 days');
  await page.getByText('7d', { exact: true }).click();
  await expect(spend.getByText(/in 7 days/)).toHaveCount(1);
  expect(summaries()).toBe(2);
});

test('a provider that records thousands of model names renders the biggest 50 rows', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const extraModels = Array.from({ length: 3000 }, (_, i) => ({ provider: 'agy', model: `req_${i}`, events: 1, input_tokens: 10, output_tokens: 5, cache_read_tokens: 0, cache_write_tokens: 0, total_tokens: 3000 - i, cost_usd: 0.01 }));
  await routeUsage(page, { extraModels });
  await page.goto('/#/usage');
  await page.getByTestId('usage-where-model').click();
  await expect(page.getByTestId('usage-models-more')).toContainText('3k smaller models');
  const rows = page.getByTestId('usage-models').locator('.cost-row');
  await expect(rows).toHaveCount(50);
  const query = page.getByRole('searchbox', { name: 'Search models' });
  await query.fill('REQ_2999');
  await expect(rows).toHaveCount(1);
  await expect(rows.first()).toContainText('req_2999');
  const exportButton = page.getByTestId('usage-export');
  const download = page.waitForEvent('download');
  await exportButton.click();
  const file = await download;
  expect(file.suggestedFilename()).toMatch(/^otto-usage-models-all-filtered-30d-otto-/);
  const csv = await readFile(await file.path(), 'utf8');
  expect(csv).toContain('req_2999');
  expect(csv).not.toContain('req_2998');
  await query.fill('missing');
  await expect(page.getByText(/No matching models/)).toBeVisible();
  await expect(exportButton).toBeDisabled();
  await query.clear();
  await expect(rows).toHaveCount(50);
});

test('the visible allowance matches the label, refresh and exact account', async ({ page }, info) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await routeUsage(page);
  let refreshed = false;
  await page.route('**/api/v1/usage/limits**', async (route) => {
    const now = Date.now();
    if (new URL(route.request().url()).searchParams.get('refresh') === '1') refreshed = true;
    const account = (provider: string, id: string, label: string, left: number) => ({
      provider, key: provider + ':account:' + id, account_id: id, label, source: 'account',
      plan: 'pro', status: 'ok', taken_at: new Date(now - 50_000).toISOString(),
      windows: [{ id: 'primary', name: '5-hour', used_percent: 100 - left, left_percent: left,
        window_minutes: 300, resets_at: new Date(now + 7_000_000).toISOString(), reset_since_snapshot: false }],
    });
    await route.fulfill({ json: {
      generated_at: new Date(now).toISOString(), stale_after_secs: 1800, accounts: [
        account('codex', 'work', 'Work', refreshed ? 21 : 87),
        account('codex', 'home', 'Personal', 67),
        account('claude', 'team', 'Team', 44),
      ],
    } });
  });
  await page.goto('/#/usage');
  const work = page.getByTestId('limits-row-codex:account:work').getByRole('meter');
  const fill = () => work.evaluate((el) => Math.round(100 * el.firstElementChild!.getBoundingClientRect().width / el.getBoundingClientRect().width));
  await expect(work).toHaveAttribute('aria-valuenow', '87');
  expect(await fill()).toBe(87);
  await expect(page.getByTestId('usage-refreshed')).toContainText('Updated');
  await usageMore(page, 'Refresh limits only');
  await expect(work).toHaveAttribute('aria-valuenow', '21');
  expect(await fill()).toBe(21);
  await expect(page.getByTestId('limits-row-codex:account:home')).toContainText('67% left');
  await expect(page.getByTestId('limits-row-claude:account:team')).toContainText('44% left');
  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme });
    await expect(page.locator('html')).toHaveAttribute('data-scheme', colorScheme);
    await expectNoHorizontalOverflow(page);
    await page.screenshot({ animations: 'disabled', path: info.outputPath(`usage-${colorScheme}.png`) });
  }
  await page.getByText('Token breakdown', { exact: true }).click();
  await expect(page.getByTestId('usage-spend')).toContainText('Cache read');
});

test('budget says how far over the limit, with the full fraction in the accessible meter', async ({ page }) => {
  await routeUsage(page, { budgetRows: [
    { scope: 'provider', key: 'codex', label: 'Codex', spent_usd: 120, limit_usd: 100, used_fraction: 1.2, exceeded: true, warning: true },
  ] });
  await page.goto('/#/usage');
  const details = page.getByTestId('usage-remaining');
  await expect(details).toContainText('$120 of $100 used');
  await expect(details.getByRole('meter', { name: 'Codex spend' })).toHaveAttribute('aria-valuetext', /120% of budget/);
});

test('opening Report fetches its tables once and keeps the summary warm', async ({ page }) => {
  const { calls } = await routeUsage(page);
  await page.goto('/#/usage');
  await expect(page.getByTestId('usage-spend')).toBeVisible();
  await usageMore(page, 'Report…');
  await expect(page.getByTestId('usage-report')).toContainText('No usage in this window');
  expect(calls.filter((c) => c.endsWith('/usage/summary'))).toHaveLength(1);
  expect(calls.filter((c) => c.endsWith('/usage/report'))).toHaveLength(1);
});

test('the selected period drives the cost headline and a failed switch identifies the retained figures', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 700 });
  await routeUsage(page);
  let fail = false;
  await page.route('**/usage/summary?**', route => fail
    ? route.fulfill({ status: 503, json: { code: 'unavailable', message: 'Weekly totals offline' } })
    : route.fallback());
  await page.goto('/#/usage');
  const spend = page.getByTestId('usage-spend');
  const heading = spend.getByRole('heading');
  await page.getByRole('button', { name: 'Est. cost' }).click();
  await expect(heading).toContainText('in 30 days');
  await expect(heading).toContainText('≈ $854.23');
  await expect(page.getByRole('combobox', { name: 'Session scope' })).toHaveValue('otto');
  await page.getByRole('button', { name: '90d', exact: true }).click();
  await expect(heading).toContainText('in 90 days');
  fail = true;
  await page.getByRole('button', { name: '7d', exact: true }).click();
  const scope = page.getByTestId('usage-scope-status');
  await expect(scope).toContainText(/90d.*7d.*failed/);
  await expectFullyInViewport(page, scope);
  expect(await scope.evaluate(el => el.scrollWidth <= el.clientWidth + 1 && el.clientHeight >= 12)).toBe(true);
  await expect(heading).toContainText('in 90 days');
  await expect(page.getByTestId('usage-refreshed')).toContainText('Last updated');
  await expectNoHorizontalOverflow(page);
  fail = false;
  await page.getByRole('button', { name: 'Retry', exact: true }).click();
  await expect(heading).toContainText('in 7 days');
  await expect(scope).toHaveCount(0);
  await expect(page.getByTestId('usage-refreshed')).toContainText('Updated');
});
