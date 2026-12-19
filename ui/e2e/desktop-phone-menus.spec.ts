import { expect, test, type Locator } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { audit } from './accessibility';
import { expectFullyInViewport } from './helpers';

test.use({ deviceScaleFactor: 1.25, hasTouch: true, reducedMotion: 'reduce', serviceWorkers: 'block' });
test.setTimeout(60_000);

async function focusedWithin(menu: Locator) {
  await expect.poll(() => menu.evaluate(element => {
    const row = document.activeElement;
    if (!row || !element.contains(row) || !row.matches('.ctx-item')) return false;
    const box = row.getBoundingClientRect();
    const outer = element.getBoundingClientRect();
    const sticky = element.querySelector('.ctx-search')?.getBoundingClientRect();
    return box.top >= (sticky?.bottom ?? outer.top) - 1 && box.bottom <= outer.bottom + 1
      && box.left >= outer.left - 1 && box.right <= outer.right + 1;
  })).toBe(true);
}

for (const [width, height, direction, scheme] of [
  [320, 568, 'ltr', 'light'], [568, 320, 'rtl', 'dark'],
  [390, 844, 'rtl', 'light'], [820, 644, 'ltr', 'dark'],
  [1440, 900, 'rtl', 'dark'],
] as const) {
  test('workspace picker fits ' + [width, height, direction, scheme].join(' '), async ({ page }, info) => {
    const { ctx, base } = await apiCtx();
    const id = await seedWorkspace(ctx, base, 'Local fixture');
    await ctx.dispose();
    const long = 'Überprüfung_日本語_עברית_' + 'Subdirectory'.repeat(22);
    await page.setViewportSize({ width, height });
    await page.addInitScript(({ id, direction, scheme }) => {
      localStorage.setItem('otto_workspace', id);
      localStorage.setItem('otto_theme', 'native');
      localStorage.setItem('otto_scheme', scheme);
      localStorage.setItem('otto_direction', direction);
      localStorage.setItem('otto_bar_pref', 'hidden');
      localStorage.setItem('otto_rail_expanded', '1');
      localStorage.setItem('otto_firstrun_dismissed', '1');
    }, { id, direction, scheme });
    const workspaces = Array.from({ length: 44 }, (_, index) => ({
      id: index ? 'example-' + index : id, name: (index === 43 ? 'עברית ' : '') + 'Office ' + index + ' ' + long, root_path: '/Example/' + long + '/' + index,
    }));
    await page.route('**/api/v1/workspaces', route => route.fulfill({ json: workspaces }));
    await page.goto('/#/connections');
    await expect(page.getByTestId('page-header').first()).toBeVisible();
    await page.addStyleTag({ content: ':root { --fs-xs:14px !important; --fs-s:15px !important; --fs-m:16px !important; --fs-l:19px !important; }' });
    const trigger = page.getByTestId('nav-ws-switcher').filter({ visible: true }).first();
    if (width <= 640) await page.getByRole('button', { name: 'Open navigator', exact: true }).tap();
    await expect(trigger).toHaveAttribute('title', /Subdirectory/);
    await trigger.tap();
    const menu = page.locator('.ctx-menu:not(.ctx-submenu)');
    await expectFullyInViewport(page, menu);
    const search = menu.locator('.ctx-search-input');
    const more = menu.locator('.ctx-more');
    await expect(more).toContainText('Show all 44');
    await more.tap();
    await expect(menu.getByRole('menuitemcheckbox')).toHaveCount(44);
    await focusedWithin(menu);
    // The filter stays above the scrolling options so it remains reachable.
    const list = menu.locator('.ctx-options');
    expect(await list.evaluate(m => m.scrollHeight > m.clientHeight)).toBe(true);
    await page.keyboard.press('End');
    await expect(menu.getByRole('menuitem', { name: 'Removed workspaces…' })).toBeFocused();
    await expect.poll(() => list.evaluate(m => m.scrollTop)).toBeGreaterThan(0);
    await expectFullyInViewport(page, search);
    await focusedWithin(menu);
    await expect(menu.getByRole('menuitemcheckbox', { name: /^עברית/ }).locator('.ctx-label')).toHaveCSS('direction', 'rtl');
    await audit(page, info, 'expanded');
    await expect(menu.getByRole('menuitem', { name: 'Removed workspaces…' })).toBeFocused();
    await page.keyboard.press('ArrowUp');
    await page.keyboard.press('ArrowUp');
    const manage = menu.locator('[aria-haspopup="menu"]');
    await expect(manage).toBeFocused();
    await expect(manage.locator('.ctx-label')).toHaveCSS('direction', 'ltr');
    // Exercise both WebKit focus failure paths. First drop a newly
    // visible row's focus, then simulate the user choosing a different row.
    const handoff = width === 820 ? 'drop' : width === 390 ? 'redirect' : null;
    if (handoff) await page.evaluate(mode => {
      const original = HTMLButtonElement.prototype.focus;
      HTMLButtonElement.prototype.focus = function (options) {
        const child = this.closest('.ctx-submenu');
        if (!child) return original.call(this, options);
        HTMLButtonElement.prototype.focus = original;
        (document.activeElement as HTMLElement)?.blur();
        if (mode === 'redirect') child.querySelectorAll<HTMLButtonElement>('.ctx-item')[1]?.focus();
      };
    }, handoff);
    await page.keyboard.press(direction === 'rtl' ? 'ArrowLeft' : 'ArrowRight');
    const child = page.locator('.ctx-submenu');
    await expectFullyInViewport(page, child);
    expect(await manage.evaluate(row => {
      const r = row.getBoundingClientRect();
      return row.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2));
    })).toBe(true);
    const options = child.getByRole('menuitem');
    await expect(options.nth(handoff === 'redirect' ? 1 : 0)).toBeFocused();
    await page.keyboard.press('End');
    await expect(options.last()).toBeFocused();
    await focusedWithin(child);
    await audit(page, info, 'nested');
    await page.keyboard.press('Escape');
    await expect(manage).toBeFocused();
    await page.keyboard.press('Home');
    await focusedWithin(menu);
    await search.fill('Office 31');
    await expect(menu.getByRole('menuitemcheckbox')).toHaveCount(1);
    await expectFullyInViewport(page, menu);
    await page.keyboard.press('ArrowDown');
    await focusedWithin(menu);
    await page.keyboard.press('Escape');
    await expect(trigger).toBeFocused();
    if (width === 1440) {
      // A real mouse movement should still move focus and open the flyout.
      await trigger.click();
      await menu.getByRole('menuitemcheckbox').first().press('ArrowDown');
      await manage.hover();
      await expectFullyInViewport(page, child);
      await expect(manage).toBeFocused();
      await page.keyboard.press('Escape');
      await page.keyboard.press('Escape');
      await expect(trigger).toBeFocused();
    }
    expect(await page.evaluate(() => localStorage.getItem('otto_workspace'))).toBe(id);
    expect(await page.pageErrors()).toEqual([]);
  });
}
