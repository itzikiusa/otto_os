import { expect, test } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';

test.use({ serviceWorkers: 'block' });

test('an unsent request stays editable after a module switch even when Collections is unavailable', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base);
  await ctx.dispose();
  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_firstrun_dismissed', '1');
  }, workspace);
  await page.route('**/api-client/collections', (route) => route.fulfill({ status: 503, json: { message: 'Collections unavailable' } }));
  await page.goto('/#/api');
  await expect(page.locator('.api-root').getByRole('button', { name: 'Retry' })).toBeVisible({ timeout: 20_000 });
  const url = page.getByLabel('Request URL', { exact: true });
  const phone = await page.evaluate(() => matchMedia('(max-width: 640px), (max-height: 500px) and (pointer: coarse)').matches);
  if (phone) {
    await expect(url).toBeHidden();
    await expect(page.getByRole('button', { name: 'Resume draft' })).toHaveCount(0);
    await page.getByRole('button', { name: 'More actions', exact: true }).tap();
    await page.getByRole('menuitem', { name: /New request/ }).tap();
  }
  const draft = '/billing/invoices?customer=' + 'long-reference-'.repeat(12);
  await url.fill(draft);
  await expect(page.locator('.api-root .response-empty')).toContainText('Tap Send');
  await page.evaluate(() => { location.hash = '#/home'; });
  // API can remain mounted in an inert shell slot while Home is visible.
  await expect(page.getByRole('region', { name: 'Home dashboard' })).toBeVisible();
  await expect(page.locator('.api-root')).toBeHidden();
  await page.evaluate(() => { location.hash = '#/api'; });
  await expect(url).toBeVisible();
  await expect(url).toHaveValue(draft);
  await expect(page.locator('.req-tab')).toHaveCount(1);
  await expectNoHorizontalOverflow(page);
  if (phone) {
    await page.getByRole('button', { name: 'Back to Collections' }).tap();
    await expect(url).toBeHidden();
    const resume = page.getByRole('button', { name: 'Resume draft' });
    await expectFullyInViewport(page, resume, 'Resume draft');
    await resume.tap();
    await expect(url).toBeVisible();
    await expect(url).toHaveValue(draft);
    await expect(page.locator('.req-tab')).toHaveCount(1);
    // A clean tab must not hide a different edited request after Back.
    await page.getByRole('button', { name: 'New request tab', exact: true }).tap();
    await expect(url).toHaveValue('');
    await page.getByRole('button', { name: 'Back to Collections' }).tap();
    await resume.tap();
    await expect(url).toHaveValue(draft);
    await expect(page.locator('.req-tab')).toHaveCount(2);
  }
  await page.reload();
  await expect(url).toBeVisible({ timeout: 20_000 });
  await expect(url).toHaveValue(draft);
});
