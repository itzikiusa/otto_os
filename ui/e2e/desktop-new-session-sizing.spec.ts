import { test, expect } from '@playwright/test';
import { apiCtx, seedWorkspace, seedShellSession } from './seed';
import { openNewSessionSheet, openPage, expectFullyInViewport } from './helpers';
import { taskEvidence, taskTheme } from './task-evidence';

let workspaceId = '';
test.beforeAll(async () => {
  const { ctx, base } = await apiCtx();
  workspaceId = await seedWorkspace(ctx, base);
  await seedShellSession(ctx, base, workspaceId);
  await ctx.dispose();
});

test.describe('Touch directory controls', () => {
  test.use({ hasTouch: true });
  for (const width of [320, 390]) test(`add and remove a folder at ${width}px`, async ({ page }) => {
    await taskTheme(page);
    await page.setViewportSize({ width, height: 760 });
    await page.addInitScript(id => {
      localStorage.setItem('otto_workspace', id);
      localStorage.setItem('otto_firstrun_dismissed', '1');
    }, workspaceId);
    await openPage(page, 'agents');
    const dialog = await openNewSessionSheet(page);
    await dialog.getByTestId('ns-options').tap();
    const input = dialog.getByRole('textbox', { name: 'Add a folder' });
    const row = input.locator('..');
    const add = row.getByRole('button', { name: 'Add', exact: true });
    await input.scrollIntoViewIfNeeded();
    await expect(add).toBeDisabled();
    await input.tap();
    await input.fill('/work/repo');
    const browse = row.getByRole('button', { name: 'Browse…' });
    for (const control of [input, browse, add]) {
      await expectFullyInViewport(page, control);
      expect((await control.boundingBox())?.height).toBeGreaterThanOrEqual(44);
    }
    expect(await row.evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1);
    await add.tap();
    await expect(input).toHaveValue('');
    const remove = dialog.getByRole('button', { name: 'Remove /work/repo' });
    await remove.scrollIntoViewIfNeeded();
    const box = await remove.boundingBox();
    expect(Math.min(box!.height, box!.width)).toBeGreaterThanOrEqual(44);
    await taskEvidence(page, 'folder-added');
    await remove.tap();
    await expect(remove).toHaveCount(0);
    await expect(add).toBeDisabled();
  });
});

for (const viewport of [{ width: 1440, height: 1200 }, { width: 390, height: 844 }]) {
  for (const scheme of ['light', 'dark']) {
    test(`provider switches keep the sheet stable at ${viewport.width}px in ${scheme}`, async ({ page }, testInfo) => {
      await page.setViewportSize(viewport);
      await page.addInitScript(({ id, scheme }) => {
        localStorage.setItem('otto_workspace', id);
        localStorage.setItem('otto_firstrun_dismissed', '1');
        localStorage.setItem('otto_scheme', scheme);
      }, { id: workspaceId, scheme });
      await openPage(page, 'agents');
      const dialog = await openNewSessionSheet(page);
      const cards = dialog.locator('.card-main:not([disabled])');
      expect(await cards.count()).toBeGreaterThan(1);
      // Shell has fewer fields; starting there catches growth as well as shrink.
      await dialog.locator('.provider-card', { hasText: 'shell' }).locator('.card-main').click();
      await expect(dialog.locator('#ns-prompt')).toBeDisabled();
      const initial = await dialog.boundingBox();
      expect(initial).not.toBeNull();
      for (let i = 0; i < await cards.count(); i++) {
        await cards.nth(i).click();
        await expect.poll(async () => {
          const box = await dialog.boundingBox();
          return box && Math.max(...(['x', 'y', 'width', 'height'] as const).map(key => Math.abs(box[key] - initial![key])));
        }).toBeLessThan(1);
        await expectFullyInViewport(page, dialog);
        await expectFullyInViewport(page, dialog.locator('footer'));
        if (viewport.width <= 640) {
          const counters = dialog.locator('.cbtn:visible');
          expect(await counters.count()).toBeGreaterThan(0);
          for (const counter of await counters.all()) {
            const box = await counter.boundingBox();
            expect(box?.width).toBeGreaterThanOrEqual(36);
            expect(box?.height).toBeGreaterThanOrEqual(36);
          }
        }
      }
      await dialog.getByTestId('ns-options').click();
      await dialog.locator('#ns-extra-dir').scrollIntoViewIfNeeded();
      await expect(dialog.locator('#ns-extra-dir')).toBeInViewport();
      await testInfo.attach(`new-session-${viewport.width}-${scheme}`, { body: await page.screenshot(), contentType: 'image/png' });
    });
  }
}
