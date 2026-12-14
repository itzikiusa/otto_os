import { expect, test, type Locator, type Page } from '@playwright/test';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';

test.use({ serviceWorkers: 'block' });

async function capture(page: Page, name: string) {
  await expectNoHorizontalOverflow(page);
  if (process.env.OTTO_SETTINGS_SCAN_SHOTS) {
    await page.screenshot({ path: test.info().outputPath(name + '.png'), animations: 'disabled' });
  }
}

async function visibleRow(row: Locator) {
  await expect(row).toBeInViewport({ ratio: 0.99 });
  // A row can be fully inside the scroller and still obscured by its sticky heading.
  expect(await row.evaluate(el => {
    const { x, y, width } = el.getBoundingClientRect();
    return el.contains(document.elementFromPoint(x + width / 2, y + 3));
  })).toBe(true);
}

for (const { width, height, scheme, direction } of [
  { width: 1280, height: 650, scheme: 'light', direction: 'ltr' },
  { width: 1280, height: 650, scheme: 'dark', direction: 'rtl' },
  { width: 340, height: 550, scheme: 'light', direction: 'rtl' },
  { width: 340, height: 550, scheme: 'dark', direction: 'ltr' },
]) {
  const mode = [width, scheme, direction].join('-');
  test(`Settings search walks a tall list, counts results and clears by keyboard at ${mode}`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await page.addInitScript(({ scheme, direction }) => {
      localStorage.setItem('otto_scheme', scheme);
      localStorage.setItem('otto_direction', direction);
      localStorage.setItem('otto_firstrun_dismissed', '1');
    }, { scheme, direction });
    await page.goto('/#/settings');
    const nav = page.getByTestId('settings-nav');
    const search = nav.getByRole('searchbox', { name: 'Filter settings' });
    const clear = nav.getByRole('button', { name: 'Clear settings filter' });
    const rows = nav.locator('[data-side-row]');
    const scroller = nav.locator('.side-pane-body');
    await expect(search).toBeVisible();
    await expect(page.locator('html')).toHaveAttribute('dir', direction);
    await expect(page.locator('html')).toHaveAttribute('data-scheme', scheme);
    // The empty field and the shortcut hint must use the same direction.
    // Otherwise both start at the left edge in a right-to-left shell.
    await expect(search).toHaveCSS('direction', direction);
    expect(await search.evaluate(el => parseFloat(getComputedStyle(el).paddingInlineEnd))).toBeGreaterThanOrEqual(24);
    for (const section of await nav.getByRole('group').all()) {
      const n = await section.locator('[data-side-row]').count();
      await expect(section.locator('.ssh-count')).toHaveText(String(n));
    }
    await search.press('ArrowDown');
    await expect(rows.first()).toBeFocused();
    await page.keyboard.press('End');
    await expect(rows.last()).toBeFocused();
    expect(await scroller.evaluate(el => el.scrollTop)).toBeGreaterThan(0);
    await visibleRow(rows.last());
    await capture(page, mode + '-end');
    await page.keyboard.press('a');
    await expect(search).toBeFocused();
    await expect(search).toHaveValue('a');
    await visibleRow(rows.first());
    await search.press('ArrowDown');
    await page.keyboard.press('End');
    await expect(rows.last()).toBeFocused();
    await page.keyboard.press('Home');
    await expect(rows.first()).toBeFocused();
    await visibleRow(rows.first());
    await capture(page, mode + '-first');
    await page.keyboard.press('ArrowUp');
    await expect(search).toBeFocused();
    await search.fill('integrations');
    const group = nav.getByRole('group', { name: 'Integrations' });
    await expect(group.locator('[data-target="jira"]')).toBeVisible();
    const count = await group.locator('[data-side-row]').count();
    await expect(group.locator('.ssh-count')).toHaveText(String(count));
    const elsewhere = nav.getByRole('group', { name: 'Elsewhere in Otto' });
    const moved = await elsewhere.locator('[data-side-row]').count();
    await expect(elsewhere.locator('.ssh-count')).toHaveText(String(moved));
    await expect(nav.getByRole('status')).toHaveText(count + moved + ' results');
    await capture(page, mode + '-group');
    const q = 'אבג'.repeat(240) + ' x'.repeat(250);
    await search.fill(q);
    await expect(search).toHaveValue(q);
    await expect(nav.getByRole('status')).toHaveText('No results');
    await expectFullyInViewport(page, clear);
    if (width < 640) expect((await clear.boundingBox())!.height).toBeGreaterThanOrEqual(44);
    await search.press('Tab');
    await expect(clear).toBeFocused();
    await capture(page, mode + '-query');
    await clear.press('Escape');
    await expect(search).toBeFocused({ timeout: 2000 });
    await expect(search).toHaveValue('');
    await expect(nav.getByRole('status')).toBeEmpty();
    await search.fill('workspace context');
    const context = nav.locator('[data-target="context-soul"]');
    await expect(context).toHaveAttribute('title', /Workspace/);
    await expect(context.locator('.settings-nav-scope')).toHaveText('Workspace');
    await capture(page, mode + '-scope');
    await search.press('ArrowDown');
    await expect(context).toBeFocused();
    await page.keyboard.press('Escape');
    await expect(search).toBeFocused();
    await expect(search).toHaveValue('');
    await search.press('ArrowDown');
    await page.keyboard.press('Shift+F10');
    const shortcut = page.getByRole('menuitem', { name: 'Terminal font', exact: true });
    await expectFullyInViewport(page, shortcut);
    await capture(page, mode + '-menu');
    await shortcut.press('Enter');
    const font = page.getByRole('group', { name: 'Terminal font', exact: true }).getByRole('button', { pressed: true });
    await expect(font).toBeFocused();
    await expect(font).toBeInViewport({ ratio: 0.99 });
  });
}

test('a member searches visible sections without indexing administrator-only results', async ({ page }) => {
  const user = { id: 'member', username: 'member', display_name: 'Member', is_root: false, disabled: false };
  await page.route('**/api/v1/auth/me', route => route.fulfill({ json: { user, real_user: user } }));
  await page.route('**/api/v1/auth/capabilities', route => route.fulfill({ json: { capabilities: { git: 'view' } } }));
  await page.goto('/#/settings');
  const nav = page.getByTestId('settings-nav');
  const search = nav.getByRole('searchbox', { name: 'Filter settings' });
  await expect(nav.locator('[data-target="appearance"]')).toBeVisible();
  for (const id of ['storage', 'plugins', 'users', 'access-groups']) {
    await expect(nav.locator('[data-target="' + id + '"]')).toHaveCount(0);
  }
  await search.fill('disk space');
  await expect(nav.locator('[data-target="storage"]')).toHaveCount(0);
  await expect(nav.getByRole('status')).toHaveText('No results');
  await capture(page, 'member-search');
});
