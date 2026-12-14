import { expect, test, type Locator, type Page } from '@playwright/test';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';

test.use({ serviceWorkers: 'block' });

const theme = process.env.OTTO_SETTING_THEME === 'dark' ? 'dark' : 'light';
const search = (page: Page) => page.getByRole('searchbox', { name: 'Filter settings' });
const currentFont = (page: Page) => page.getByRole('group', { name: 'Terminal font', exact: true }).getByRole('button', { pressed: true });

test.beforeEach(async ({ page }) => {
  await page.addInitScript(scheme => {
    localStorage.setItem('otto_scheme', scheme);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_term_font_family', 'menlo');
    localStorage.setItem('otto_term_font', '8');
  }, theme);
});

async function verify(page: Page, control: Locator, name: string) {
  await expect(control).toBeFocused();
  await expectFullyInViewport(page, control);
  await expect(control).toBeInViewport({ ratio: 0.99 });
  await expectNoHorizontalOverflow(page);
  expect(await page.evaluate(() => [localStorage.otto_term_font_family, localStorage.otto_term_font])).toEqual(['menlo', '8']);
  if (process.env.OTTO_SETTINGS_SHOTS) {
    await expect(page.locator('html')).toHaveAttribute('data-scheme', theme);
    await page.screenshot({ path: test.info().outputPath(name + '.png'), animations: 'disabled' });
  }
}

test('the Settings filter focuses the current font, refocuses it, and skips disabled size buttons', async ({ page }) => {
  await page.goto('/#/settings/appearance');
  const filter = search(page);
  await filter.fill('Terminal font');
  await filter.press('Enter');
  await expect(page).toHaveURL(/#\/settings\/appearance\/terminal-font$/);
  await expect(currentFont(page)).toHaveText('Menlo');
  await verify(page, currentFont(page), 'family');
  await filter.press('Enter');
  await expect(currentFont(page)).toBeFocused();
  await filter.fill('Terminal zoom');
  await filter.press('ArrowDown');
  await page.keyboard.press('Enter');
  await expect(page).toHaveURL(/#\/settings\/appearance\/terminal-font-size$/);
  await expect(page.getByRole('button', { name: 'Terminal font smaller' })).toBeDisabled();
  await verify(page, page.getByRole('button', { name: 'Terminal font larger' }), 'size');
  await page.goBack();
  await expect(filter).toHaveValue('Terminal zoom');
  await expect(currentFont(page)).toBeFocused();
});

test('Back from font settings preserves the current form and filter without saving or discarding', async ({ page }) => {
  await page.goto('/#/settings/session-names');
  const mutations: string[] = [];
  page.on('request', r => { if (r.url().includes('/name-themes') && r.method() !== 'GET') mutations.push(r.method()); });
  await page.locator('#nt-label').fill('Unfinished list');
  await page.locator('#nt-names').fill('Aster\nJuno');
  await search(page).fill('Console font');
  await search(page).press('Enter');
  const dialog = page.getByRole('dialog', { name: 'Terminal font' });
  await expect(dialog).toBeVisible();
  await verify(page, currentFont(page), 'pending');
  await dialog.getByRole('button', { name: 'Back to Settings' }).press('Enter');
  await expect(dialog).toBeHidden();
  await expect(search(page)).toHaveValue('Console font');
  await expect(page.locator('#nt-label')).toHaveValue('Unfinished list');
  await expect(page.locator('#nt-names')).toHaveValue('Aster\nJuno');
  await expect(page).toHaveURL(/#\/settings\/session-names$/);
  await verify(page, search(page), 'returned');
  await page.keyboard.press('Meta+k');
  const input = page.getByRole('combobox', { name: 'Ask Otto or search commands' });
  await input.fill('Terminal font');
  await input.press('Enter');
  await expect(dialog).toBeVisible();
  await expect(currentFont(page)).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(dialog).toBeHidden();
  await expect(page.locator('#nt-label')).toHaveValue('Unfinished list');
  await expect(search(page)).toHaveValue('Console font');
  expect(mutations).toEqual([]);
});

test('phone Back preserves the filter and a short alias opens the exact control', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto('/#/settings');
  await search(page).fill('Shell font');
  await search(page).press('Enter');
  await verify(page, currentFont(page), 'phone');
  expect((await currentFont(page).boundingBox())!.height).toBeGreaterThanOrEqual(44);
  await page.getByRole('button', { name: 'Back to Settings' }).click();
  await expect(search(page)).toHaveValue('Shell font');
  await verify(page, search(page), 'phone-returned');
  await page.goto('/#/settings/terminal-font-size');
  const larger = page.getByRole('button', { name: 'Terminal font larger' });
  await verify(page, larger, 'phone-size');
  expect((await larger.boundingBox())!.width).toBeGreaterThanOrEqual(44);
});

test('the command bar opens the font control and Back returns to the calling page', async ({ page }) => {
  await page.goto('/#/home');
  await expect(page.getByTestId('floating-bar')).toBeAttached();
  await page.keyboard.press('Meta+k');
  const input = page.getByRole('combobox', { name: 'Ask Otto or search commands' });
  await input.fill('Terminal font');
  const selected = page.locator('#fb-listbox').getByRole('option', { selected: true });
  await expect(selected).toHaveAttribute('data-cmd', 'settings.appearance.terminal-font');
  await verify(page, input, 'command');
  await input.press('Enter');
  await verify(page, currentFont(page), 'command-target');
  await page.goBack();
  await expect(page).toHaveURL(/#\/home$/);
});

test('Threads settings can focus a font in its sheet without changing the underlying route', async ({ page }) => {
  await page.goto('/#/threads');
  await page.getByTestId('threads-sidebar-more').click();
  await page.getByRole('menuitem', { name: /Threads settings/ }).click();
  const sheet = page.getByTestId('threads-settings-sheet');
  await expect(sheet).toBeVisible();
  const before = page.url();
  await search(page).fill('Terminal typeface');
  await search(page).press('Enter');
  await verify(page, currentFont(page), 'sheet');
  await expect(sheet).toBeVisible();
  await expect(search(page)).toHaveValue('Terminal typeface');
  await page.keyboard.press('Escape');
  await expect(sheet).toBeHidden();
  await expect(page).toHaveURL(before);
});

test('Appearance aliases focus the current choice and a radio link preserves the pending form', async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('otto.density.inbox', 'comfortable');
    localStorage.setItem('otto_direction', 'rtl');
  });
  await page.goto('/#/settings/session-names');
  await page.locator('#nt-label').fill('Pending names');
  await search(page).fill('Inbox spacing');
  await search(page).press('Enter');
  const dialog = page.getByRole('dialog', { name: 'List density' });
  await verify(page, dialog.getByRole('radio', { name: 'Comfortable', checked: true }), 'density');
  await dialog.getByRole('button', { name: 'Back to Settings' }).click();
  await expect(search(page)).toHaveValue('Inbox spacing');
  await expect(page.locator('#nt-label')).toHaveValue('Pending names');
  expect(await page.evaluate(() => localStorage.getItem('otto.density.inbox'))).toBe('comfortable');
});

test('short RTL and scheme links keep the phone in the selected mode', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.addInitScript(() => localStorage.setItem('otto_direction', 'rtl'));
  await page.goto('/#/settings/layout-direction');
  const direction = page.getByRole('group', { name: 'Direction', exact: true });
  await verify(page, direction.getByRole('button', { pressed: true }), 'direction');
  await page.goto('/#/settings/appearance/color-scheme');
  await verify(page, page.getByRole('group', { name: 'Scheme', exact: true }).getByRole('button', { pressed: true }), 'scheme');
  expect(await page.evaluate(() => [localStorage.otto_direction, localStorage.otto_scheme])).toEqual(['rtl', theme]);
});

test('when every scheme is disabled, the link focuses the reason without changing themes', async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem('otto_theme', 'pro-dark'));
  await page.goto('/#/settings/appearance/scheme');
  const group = page.getByRole('group', { name: 'Scheme', exact: true });
  await expect(group.getByRole('button', { disabled: true })).toHaveCount(3);
  const reason = page.getByText('Pro Dark is always dark. Pick Native or Warm to use a light scheme.');
  await expect(reason).toBeFocused();
  await expectFullyInViewport(page, reason);
  await expectNoHorizontalOverflow(page);
  if (process.env.OTTO_SETTINGS_SHOTS) {
    await page.screenshot({ path: test.info().outputPath('disabled.png'), animations: 'disabled' });
  }
  expect(await page.evaluate(() => [localStorage.otto_theme, localStorage.otto_scheme])).toEqual(['pro-dark', theme]);
});

test('the control waits for its lazy section to become the scroller', async ({ page }) => {
  await page.goto('/#/settings/appearance');
  await expect(currentFont(page)).toBeAttached();
  // Hold the same intrinsic height seen before the section CSS is ready.
  const pending = await page.addStyleTag({ content: '.settings-body .settings-section { height: auto !important; flex: none !important; }' });
  await search(page).fill('Terminal font');
  await search(page).press('Enter');
  await expect(page).toHaveURL(/#\/settings\/appearance\/terminal-font$/);
  const body = page.locator('.settings-body .page-body').first();
  await expect.poll(() => body.evaluate(el => el.clientHeight > el.closest('.settings-body')!.clientHeight)).toBe(true);
  await expect(search(page)).toBeFocused();
  await pending.evaluate(style => { style.parentNode?.removeChild(style); });
  await verify(page, currentFont(page), 'late-layout');
});

test('adding a control to a hidden section link preserves the access message', async ({ page }) => {
  const user = { id: 'member', username: 'member', display_name: 'Member', is_root: false, disabled: false };
  await page.route('**/api/v1/auth/me', route => route.fulfill({ json: { user, real_user: user } }));
  await page.route('**/api/v1/auth/capabilities', route => route.fulfill({ json: { capabilities: { git: 'view' } } }));
  await page.goto('/#/settings/users/terminal-font');
  await expect(page.getByTestId('page-empty')).toContainText('You don’t have access');
  await expect(currentFont(page)).toHaveCount(0);
  await expect(page.getByTestId('settings-nav').locator('[data-target="users"]')).toHaveCount(0);
  await page.goto('/#/settings/terminal-font-family');
  await verify(page, currentFont(page), 'permitted');
});
