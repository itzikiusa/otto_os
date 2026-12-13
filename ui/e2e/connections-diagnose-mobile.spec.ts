import { test, expect } from '@playwright/test';
import { expectFullyInViewport, openPage } from './helpers';
import { seedDiagnose } from './connections-diagnose-mocks';

// Phone / tablet: the diagnosis thread opens as a full-height sheet over the
// Connections page (no side split to squeeze into), and closes back to it.

// The PWA service worker would take WebKit's daemon fetches past page.route
// (the mocks in connections-diagnose-mocks.ts), so a REAL thread was created
// and the mocked id never appeared.
test.use({ serviceWorkers: 'block' });
test('the diagnosis thread is a full-height sheet on small screens', async ({ page }) => {
  const f = await seedDiagnose(page);
  await openPage(page, 'connections');
  await page.locator('.conn-row', { hasText: f.name }).first().tap();
  // A landscape tablet with a visible details pane previews on the first tap.
  if ((page.viewportSize()?.width ?? 0) > 1024) {
    const preview = page.getByRole('region', { name: 'Connection details' });
    await preview.getByRole('button', { name: `Open ${f.name} in workbench` }).tap();
  }

  const panel = page.getByTestId('ssh-exit-panel');
  await expect(panel.getByTestId('ssh-exit-message')).toContainText('Could not resolve', { timeout: 20_000 });
  await panel.getByTestId('conn-diagnose').click();
  await expect(page.getByTestId('diagnose-consent')).toBeVisible();
  const aside = page.getByTestId('diagnose-aside');
  const draft = aside.getByTestId('embedded-runtime-draft');
  for (const id of ['picker-agent', 'runtime-access', 'new-thread-send-btn']) await expectFullyInViewport(page, draft.getByTestId(id), id);
  await draft.getByRole('button', { name: 'Start the diagnosis' }).click();

  await expect(aside.locator('[data-testid="runtime-thread-rt-diag-1"]')).toBeVisible({ timeout: 15_000 });
  const vw = page.viewportSize();
  const box = await aside.boundingBox();
  // A phone: a full-screen sheet. A tablet: a right sheet (the Detail pane
  // has no room beside the workbench), full height, at the window's end edge.
  if (vw && box && vw.width <= 640) {
    expect(Math.round(box.height)).toBeGreaterThanOrEqual(vw.height - 2);
    expect(Math.round(box.width)).toBeGreaterThanOrEqual(vw.width - 2);
  } else if (vw && box && vw.width <= 1024) {
    expect(Math.round(box.height)).toBeGreaterThanOrEqual(vw.height * 0.9);
    expect(Math.round(box.x + box.width)).toBeGreaterThanOrEqual(vw.width - 2);
  }
  await expectFullyInViewport(page, page.getByTestId('diagnose-aside-close'), 'the sheet’s Close');
  await page.getByTestId('diagnose-aside-close').click();
  await expect(aside).toHaveCount(0);
  await f.dispose();
});
