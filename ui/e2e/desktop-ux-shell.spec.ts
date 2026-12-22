import { test, expect, type Page } from '@playwright/test';
import { apiCtx, seedGitRepo, seedWorkspace } from './seed';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';

test.use({ serviceWorkers: 'block' });

let workspaceId = '';
test.beforeAll(async () => {
  const { ctx, base } = await apiCtx();
  workspaceId = await seedWorkspace(ctx, base);
});
async function boot(page: Page, mobile = false): Promise<void> {
  if (mobile) await page.setViewportSize({ width: 390, height: 844 });
  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_home_rotate', '0');
    localStorage.setItem('otto_home_views', JSON.stringify([
      { id: 'one', name: 'First', boxes: [] }, { id: 'two', name: 'Second', boxes: [] },
    ]));
    localStorage.removeItem('otto_bar_spaces');
  }, workspaceId);
  await page.goto('/#/home');
  await expect(page.getByRole('tab', { name: '01 First', exact: true })).toBeVisible();
}
test('phone navigator owns focus and restores its trigger', async ({ page }) => {
  await boot(page, true);
  const trigger = page.getByRole('button', { name: 'Open navigator', exact: true });
  await trigger.focus();
  await trigger.press('Enter');
  const drawer = page.getByRole('dialog', { name: 'Navigator', exact: true });
  await expect(drawer).toBeVisible();
  await expect.poll(() => drawer.evaluate((el) => el.contains(document.activeElement))).toBe(true);
  const close = drawer.getByRole('button', { name: 'Close Navigator' });
  await close.focus();
  await close.press('Shift+Tab');
  await expect.poll(() => drawer.evaluate((el) => el.contains(document.activeElement))).toBe(true);
  await page.keyboard.press('Escape');
  await expect(drawer).toBeHidden();
  await expect(trigger).toBeFocused();
  await expectNoHorizontalOverflow(page);
});
test('shared prompt has an accessible field name', async ({ page }) => {
  await boot(page);
  await page.getByRole('button', { name: 'Add space', exact: true }).click();
  await expect(page.locator('.cf-input')).toHaveAccessibleName('Space name');
});
test('Home space shortcuts do not act through a dialog', async ({ page }) => {
  await boot(page);
  await page.getByRole('button', { name: 'Add widget', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Add widget' });
  await expect(dialog).toBeVisible();
  await dialog.getByRole('button', { name: 'Close', exact: true }).focus();
  await page.keyboard.press('ArrowRight');
  await expect(page.getByRole('tab', { name: '01 First', exact: true })).toHaveAttribute('aria-selected', 'true');
});
test('⌘K search hits open their page (they used to do nothing)', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const { repoId } = await seedGitRepo(ctx, base, workspaceId);
  await boot(page, true); // phone: ⌘K is the palette sheet, not the floating bar
  await page.keyboard.press('ControlOrMeta+k');
  const palette = page.getByRole('dialog', { name: 'Command palette' });
  await expect(palette).toBeVisible();
  await palette.getByPlaceholder('Type a command…').fill('e2e-repo');
  // The repository's own command carries the search hit's actions, so it is
  // listed once (no second "e2e-repo" row under Results).
  await expect(palette.getByRole('option', { name: /^Open repository e2e-repo/ }).first()).toBeVisible({ timeout: 10_000 });
  await expect(palette.locator('.pal-hit', { hasText: 'e2e-repo' })).toHaveCount(0);
  const hit = palette.locator('.pal-hit-actions').first();
  // Only actions with a handler are offered: a repository's Review opens its
  // review page (searchHitOpen.ts runHitPowerAction); no dead "Rerun".
  await expect(hit.locator('.pal-hit-btn', { hasText: 'Review' })).toHaveCount(1);
  await expect(hit.locator('.pal-hit-btn', { hasText: 'Rerun' })).toHaveCount(0);
  // The pills are a mouse shortcut, hidden from AT (an option holds no
  // interactive children); keyboard users press ⏎ on the selected hit.
  await hit.locator('.pal-hit-btn', { hasText: 'Open' }).click();
  await expect(palette).toBeHidden();
  await expect(page).toHaveURL(new RegExp(`#/git/${repoId}`));
});
test('the current page is announced with aria-current on the nav', async ({ page }) => {
  await boot(page);
  const current = page.locator('[data-nav-id="home"][aria-current="page"]');
  await expect(current.first()).toBeVisible();
  await expect(page.locator('[data-nav-id="git"][aria-current="page"]')).toHaveCount(0);
  await expect(page).toHaveTitle(/^Home — Otto$/);
});
test('Plain English palette traps focus and Escape works from its buttons', async ({ page }) => {
  await boot(page);
  await page.keyboard.press('ControlOrMeta+i');
  const palette = page.getByRole('dialog', { name: 'Command palette' });
  await expect(palette).toBeVisible();
  await palette.locator('textarea').fill('Review my work');
  await palette.getByRole('button', { name: /Plan it/ }).focus();
  await page.keyboard.press('Tab');
  await expect.poll(() => palette.evaluate((el) => el.contains(document.activeElement))).toBe(true);
  await palette.getByRole('button', { name: 'Optimize prompt' }).focus();
  await page.keyboard.press('Escape');
  await expect(palette).toBeHidden();
});
test('Needs you expands every source in place', async ({ page }) => {
  // 7 approvals: more than the 5 rows a section shows, whatever else needs
  // this workspace (notices no longer count as needs-you).
  await page.route('**/mcp/approvals?status=pending', (route) => route.fulfill({ json: Array.from({ length: 7 }, (_, i) => ({
    id: `approval-${i}`, title: `Approval ${i + 1}`, status: 'pending', created_at: new Date().toISOString(), workspace_id: workspaceId,
  })) }));
  await boot(page);
  const needs = page.locator('[data-card="needs"]');
  // The 7 approvals plus whatever else on the shared e2e daemon needs this
  // workspace (sessions other specs left waiting): 5 rows shown, the rest
  // behind one "N more" that matches the section's own count.
  await expect(needs.getByRole('button', { name: /^MCP Approval Approval 3/ })).toBeVisible();
  const more = needs.getByRole('button', { name: /^\d+ more$/ });
  await expect(more).toBeVisible();
  const count = async (l: import('@playwright/test').Locator) => Number(((await l.textContent()) ?? '').match(/\d+/)?.[0]);
  await expect.poll(async () => (await count(more)) + 5 - (await count(needs.locator('.sec-count')))).toBe(0);
  expect(await count(needs.locator('.sec-count'))).toBeGreaterThanOrEqual(7);
  await more.click();
  await expect(needs.getByRole('button', { name: /^MCP Approval Approval 7/ })).toBeVisible();
  await expect(page).toHaveURL(/#\/home$/);
});

for (const variant of [
  { scheme: 'light', theme: 'native', direction: 'ltr', mobile: false },
  { scheme: 'dark', theme: 'native', direction: 'ltr', mobile: false },
  { scheme: 'dark', theme: 'warm', direction: 'rtl', mobile: true },
]) {
  test(`Home and prompt fit ${variant.theme} ${variant.scheme} ${variant.direction} ${variant.mobile ? 'phone' : 'desktop'}`, async ({ page }, info) => {
    await page.addInitScript((v) => {
      localStorage.setItem('otto_scheme', v.scheme);
      localStorage.setItem('otto_theme', v.theme);
      localStorage.setItem('otto_direction', v.direction);
    }, variant);
    if (!variant.mobile) await page.setViewportSize({ width: 1440, height: 900 });
    await boot(page, variant.mobile);
    await page.getByRole('button', { name: 'Add space', exact: true }).click();
    const dialog = page.getByRole('dialog', { name: 'New space 03' });
    await expectFullyInViewport(page, dialog);
    await expectNoHorizontalOverflow(page);
    await page.getByRole('textbox', { name: 'Space name', exact: true }).fill('A long space name '.repeat(8));
    await expectFullyInViewport(page, dialog);
    await page.screenshot({ path: info.outputPath('home-prompt.png'), fullPage: true });
  });
}
