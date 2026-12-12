import { test, expect } from '@playwright/test';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';

test.use({ serviceWorkers: 'block', reducedMotion: 'reduce' });

test('the first menu and its trigger stay inside the visible header and screen', async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_workspace', 'wsp_otto');
    localStorage.setItem('otto_firstrun_dismissed', '1');
  });
  for (const [route, action] of [['connections', 'New connection'], ['workflows/all', 'More actions'], ['settings/git-accounts', 'Add account']]) {
    await page.goto('/#/' + route);
    const header = page.getByTestId('page-header').filter({ visible: true }).first();
    const trigger = header.getByRole('button', { name: action, exact: true });
    await expect(trigger).toBeVisible();
    await expect.poll(() => trigger.evaluate((el) => {
      const box = el.getBoundingClientRect();
      const wrap = el.closest('.ph-actions-wrap')!.getBoundingClientRect();
      const top = document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2);
      return el.contains(top) && box.left >= wrap.left - 1 && box.right <= wrap.right + 1;
    }), { message: route + ' action reachable without scrolling' }).toBe(true);
    await expectNoHorizontalOverflow(page);
    if (route === 'connections') {
      await expect.poll(() => header.locator('.ph-title-text').evaluate((el) => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1);
      await trigger.click();
      const menu = page.locator('.ctx-menu.ctx-ready');
      await expect(menu).toBeVisible();
      await expectFullyInViewport(page, menu, 'first connection menu');
      await page.keyboard.press('Escape');
      await expect(menu).toHaveCount(0);
    }
  }
});
