import { expect, test } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { taskEvidence, taskTheme } from './task-evidence';

test('Home holds fractional Today growth while a pinned widget has focus', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base, 'Home layout');
  await ctx.dispose();
  const errors: string[] = [];
  page.on('pageerror', error => errors.push(error.message));
  await taskTheme(page);
  await page.addInitScript(w => {
    localStorage.setItem('otto_workspace', w);
    localStorage.setItem('otto_bar_pref', 'hidden');
    localStorage.setItem('otto_firstrun_dismissed', '1');
  }, workspace);
  await page.setViewportSize({ width: 1440, height: 940 });
  await page.goto('/#/home');
  const today = page.locator('.desk > .today');
  const widget = page.locator('.views .view:not([hidden]) button:visible').first();
  await expect(widget).toBeVisible();
  // Emulate a late action receipt adding fractional line heights independently
  // of which fonts and live widgets are available on the test machine.
  const size = async (height: number) => {
    await today.evaluate((el, h) => { el.style.blockSize = h + 'px'; }, height);
    await page.evaluate(() => new Promise<void>(resolve =>
      requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
    return today.evaluate(el => el.getBoundingClientRect().height);
  };
  expect(await size(400)).toBe(400);
  await widget.focus();
  await expect(widget).toBeFocused();
  expect(await size(450.875)).toBe(450.875);
  expect(await size(400)).toBe(450.875);
  await expect(widget).toBeFocused();
  await taskEvidence(page, 'pinned-height-held');
  await page.getByRole('tablist', { name: 'Spaces' }).getByRole('tab', { selected: true }).focus();
  await expect.poll(() => today.evaluate(el => el.getBoundingClientRect().height)).toBe(400);
  expect(errors).toEqual([]);
});
