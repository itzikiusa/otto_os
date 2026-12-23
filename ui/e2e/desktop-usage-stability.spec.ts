import { test, expect } from '@playwright/test';
import { holdResponse } from './controlled-transport';
import { routeUsage } from './usage-page-fixture';
import { cannedLimits } from './usage-remaining-fixture';
import type { LimitsResp } from '../src/lib/api/types/usage-limits';

test.use({ serviceWorkers: 'block' });

for (const width of [390, 1440]) {
  test('slow plan readings leave the selected model breakdown in place at ' + width, async ({ page }) => {
    await page.setViewportSize({ width, height: 844 });
    await routeUsage(page);
    const held = await holdResponse(page, { path: /\/usage\/limits(?:\?|$)/, scope: 'Plan limits' });
    await page.goto('/#/usage');
    await held.pending;
    const tab = page.getByTestId('usage-where-model');
    await tab.click();
    await expect(page.getByTestId('usage-models')).toBeVisible();
    // Where the tab is painted. The page corrects its scroll in the frame that
    // changes the list above, after that frame's animation callbacks; only an
    // intersection entry is measured after the correction.
    const position = () => tab.evaluate(node => new Promise<number>(resolve => {
      const seen = new IntersectionObserver(([entry]) => { seen.disconnect(); resolve(entry.boundingClientRect.top); });
      seen.observe(node);
    }));
    const before = await position();
    const limits = cannedLimits() as LimitsResp;
    const [first] = limits.accounts;
    for (let i = 0; i < 6; i++) {
      limits.accounts.push({ ...first, key: 'extra-' + i, label: 'Extra ' + i });
    }
    await held.release(limits);
    await expect(page.getByTestId('usage-remaining').locator('.acct')).toHaveCount(limits.accounts.length);
    await expect.poll(async () => Math.abs(await position() - before)).toBeLessThan(2);
  });
}

test('the visible scope switch requests unmatched CLI sessions as well', async ({ page }) => {
  await routeUsage(page);
  await page.goto('/#/usage');
  const scope = page.getByRole('combobox', { name: 'Session scope' });
  await expect(scope).toHaveValue('otto');
  const all = page.waitForRequest(r => r.url().includes('/usage/summary?') && r.url().includes('otto_only=false'));
  await scope.selectOption('all');
  await all;
  await expect(scope).toHaveValue('all');
});

test('a failed scope change keeps the old session label with its totals', async ({ page }) => {
  await routeUsage(page);
  await page.goto('/#/usage');
  const scope = page.getByRole('combobox', { name: 'Session scope' });
  await expect(scope).toHaveValue('otto');
  const all = await holdResponse(page, { path: /usage\/summary\?.*otto_only=false/, scope: 'All sessions' });
  await scope.selectOption('all');
  await all.pending;
  await expect(scope).toHaveValue('otto');
  await all.failUntil(503, 'Unavailable', async () => {
    await expect(page.getByTestId('usage-scope-status')).toContainText('failed');
    await expect(scope).toHaveValue('otto');
  });
});

test('even an empty Otto window can show unmatched provider sessions', async ({ page }) => {
  await routeUsage(page, { empty: true });
  await page.goto('/#/usage');
  const all = page.waitForRequest(r => r.url().includes('/usage/summary?') && r.url().includes('otto_only=false'));
  await page.getByRole('button', { name: 'Show all sessions on this Mac' }).click();
  await all;
  await expect(page.getByRole('button', { name: 'Show all sessions on this Mac' })).toHaveCount(0);
});
