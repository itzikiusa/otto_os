import { test, expect } from '@playwright/test';
import { mkdirSync, writeFileSync } from 'node:fs';
import { expectContentHasHeight, expectNoHorizontalOverflow, PAGES } from './helpers';

// PAGES is checked against the live sidebar by unit/pagesCoverage.test.ts.
// Keep the two specific Settings deep links in addition to the root route.
const routes = [...PAGES, 'settings/appearance', 'settings/users'];
const variants = [
  { name: 'native-light', theme: 'native', scheme: 'light', direction: 'ltr', width: 1440, height: 900 },
  { name: 'native-dark', theme: 'native', scheme: 'dark', direction: 'ltr', width: 1440, height: 900 },
  { name: 'warm-dark', theme: 'warm', scheme: 'dark', direction: 'ltr', width: 1440, height: 900 },
  { name: 'pro-dark', theme: 'pro-dark', scheme: 'dark', direction: 'ltr', width: 1440, height: 900 },
  { name: 'warm-light-phone', theme: 'warm', scheme: 'light', direction: 'ltr', width: 375, height: 812 },
  { name: 'phone-light', theme: 'native', scheme: 'light', direction: 'ltr', width: 375, height: 812 },
  { name: 'tablet-rtl', theme: 'native', scheme: 'dark', direction: 'rtl', width: 1024, height: 768 },
];
for (const variant of variants) {
  test(`UX page inventory — ${variant.name}`, async ({ page }, testInfo) => {
    test.setTimeout(240_000);
    await page.setViewportSize({ width: variant.width, height: variant.height });
    await page.addInitScript(({ theme, scheme, direction }) => {
      if (window !== window.top || location.href === 'about:blank') return;
      localStorage.setItem('otto.builtin.product', '1');
      localStorage.setItem('otto_theme', theme);
      localStorage.setItem('otto_scheme', scheme);
      localStorage.setItem('otto_direction', direction);
    }, variant);
    const evidence = process.env.OTTO_UX_SCREENSHOTS;
    const inventory: { route: string; destination: string; headings: string[]; actions: (string | null)[] }[] = [];
    const errors: string[] = [];
    page.on('pageerror', (error) => errors.push(error.message));
    if (evidence) mkdirSync(evidence, { recursive: true });
    for (const route of routes) {
      await test.step(route, async () => {
        // A hash-only navigation keeps the preceding page mounted while
        // its successor imports. The preceding document may already be idle.
        await page.goto('about:blank');
        await page.goto(`/#/${route}`);
        await expect(page.locator('.shell')).toBeVisible();
        await expect(page.locator('.center').first()).toBeVisible();
        await expect(page.locator('#app-content > :visible').first()).toBeVisible();
        await expect(page.getByText('Otto may have been updated in the background.', { exact: false })).toHaveCount(0);
        await page.waitForLoadState('networkidle', { timeout: 3_000 }).catch(() => {});
        await expectContentHasHeight(page);
        await expectNoHorizontalOverflow(page);
        await expect(page.locator('html')).toHaveAttribute('dir', variant.direction);
        await expect(page.locator('html')).toHaveAttribute('data-scheme', variant.scheme);
        await expect(page.locator('html')).toHaveAttribute('data-theme', variant.theme);
        if (evidence) {
          // Capture after fonts settle; these snapshots support visual review,
          // while interaction/state behavior has focused regression specs.
          await page.evaluate(() => document.fonts.ready);
          // Capture what actually rendered. A route may redirect to its new
          // home and retained pages may still have a hidden toolbar in the DOM.
          const headers = page.locator('.center [data-testid="page-header"]:visible');
          const actions = await headers.locator('button:visible').evaluateAll((buttons) =>
            buttons.map((button) => button.getAttribute('aria-label') || button.textContent?.trim() || button.getAttribute('title'))
          );
          inventory.push({
            route,
            destination: new URL(page.url()).hash,
            headings: await headers.getByRole('heading').allTextContents(),
            actions,
          });
          await page.screenshot({ animations: 'disabled', path: `${evidence}/${variant.name}-${route.replaceAll('/', '-')}.png` });
        }
      });
    }
    if (evidence) writeFileSync(`${evidence}/${variant.name}.json`, JSON.stringify({ variant, inventory, errors }, null, 2));
    expect(errors).toEqual([]);
    await testInfo.attach('reviewed-variants', { body: JSON.stringify({ variant, routes }), contentType: 'application/json' });
  });
}
