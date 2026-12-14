import { expect, test, type Locator } from '@playwright/test';
import { expectNoHorizontalOverflow } from './helpers';

test.use({ serviceWorkers: 'block' });

async function expectReadable(nav: Locator) {
  const clipped = await nav.locator('.settings-nav-label, .settings-nav-match, .settings-nav-empty')
    .evaluateAll(nodes => nodes.filter(n => n.scrollWidth > n.clientWidth + 1).map(n => n.textContent));
  expect(clipped).toEqual([]);
  const body = nav.locator('.side-pane-body');
  expect(await body.evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1);
}

test('a fresh query shows the first ranked result and ignores IME confirmation', async ({ page }) => {
  await page.goto('/#/settings/appearance');
  const nav = page.getByTestId('settings-nav');
  const filter = nav.getByRole('searchbox', { name: 'Filter settings' });
  const body = nav.locator('.side-pane-body');
  await nav.locator('[data-side-row]').last().focus();
  expect(await body.evaluate(el => el.scrollTop)).toBeGreaterThan(0);
  await page.keyboard.press('a');
  await expect(filter).toBeFocused();
  await expect(filter).toHaveValue('a');
  await expect(nav.locator('[data-side-row]').first()).toBeInViewport();
  await filter.fill('jira');
  await expectReadable(nav);
  // IME confirmation must reach the input without being consumed by the menu.
  const accepted = await filter.evaluate(el => el.dispatchEvent(
    new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'Enter', isComposing: true }),
  ));
  expect(accepted).toBe(true);
  await expect(page).toHaveURL(/#\/settings\/appearance$/);
  await filter.press('ArrowDown');
  const jira = nav.locator('[data-target="jira"]');
  await expect(jira).toBeFocused();
  await jira.press('Escape');
  await expect(filter).toBeFocused();
  await expect(filter).toHaveValue('');
  await expectReadable(nav);
});

for (const size of [
  { name: 'desktop-light', width: 1440, height: 900, dir: 'ltr', scheme: 'light' },
  { name: 'desktop-dark', width: 1440, height: 900, dir: 'ltr', scheme: 'dark' },
  { name: 'phone', width: 375, height: 812, dir: 'rtl', scheme: 'dark' },
]) {
  test(`Settings search on ${size.name} keeps long queries contained and returns focus after clearing`, async ({ page }) => {
    await page.setViewportSize(size);
    await page.addInitScript(({ dir, scheme }) => {
      localStorage.setItem('otto_direction', dir);
      localStorage.setItem('otto_scheme', scheme);
    }, size);
    await page.goto('/#/settings');
    const nav = page.getByTestId('settings-nav');
    const filter = nav.getByRole('searchbox', { name: 'Filter settings' });
    const status = nav.getByRole('status');
    await filter.fill('x'.repeat(320));
    await expect(nav.getByText(/No sections match/)).toBeVisible();
    await expectReadable(nav);
    await expect(status).toHaveText('No results');
    await filter.fill('integrations');
    const group = nav.getByRole('group', { name: 'Integrations' });
    await expect(group.locator('[data-target="jira"]')).toBeVisible();
    await expect(group.getByText('Integrations', { exact: true })).toHaveCount(1);
    await expectReadable(nav);
    if (process.env.OTTO_E2E_SHOTS) {
      await page.screenshot({ path: `${process.env.OTTO_E2E_SHOTS}/settings-search-${size.name}.png`, animations: 'disabled' });
    }
    await filter.fill('usage');
    await expect(nav.locator('[data-target="usage"]')).toBeVisible();
    const count = await nav.locator('[data-side-row]').count();
    await expect(status).toHaveText(`${count} ${count === 1 ? 'result' : 'results'}`);
    const clear = nav.getByRole('button', { name: 'Clear settings filter' });
    if (size.width <= 640) expect((await clear.boundingBox())!.height).toBeGreaterThanOrEqual(36);
    await clear.click();
    await expect(filter).toBeFocused();
    await expect(filter).toHaveValue('');
    await expect(status).toBeEmpty();
    await expect(nav.locator('.settings-nav-heading').first()).toBeVisible();
    await expectReadable(nav);
    await expectNoHorizontalOverflow(page);
  });
}
