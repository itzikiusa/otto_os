import { expect, test } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { expectNoHorizontalOverflow } from './helpers';
import { workflowsTab } from './workflowsUi';

test.use({ serviceWorkers: 'block', viewport: { width: 1280, height: 800 } });

test('list density is reversible across open windows without remounting or scrolling past the chosen row', async ({ page, context }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop inboxes');
  test.setTimeout(60_000);
  const { ctx, base } = await apiCtx();
  const settings = await context.newPage();
  try {
    const workspace = await seedWorkspace(ctx, base, 'Inbox density');
    const workflows = Array.from({ length: 60 }, (_, i) => ({
      id: 'wf-' + i, workspace_id: workspace, name: 'Check build ' + i,
      description: 'Read the status of this build', graph: { nodes: [], edges: [] },
    }));
    await page.addInitScript(id => {
      localStorage.setItem('otto_workspace', id);
      localStorage.setItem('otto.density.connections', 'comfortable');
      localStorage.setItem('otto.density.git', 'compact');
      localStorage.setItem('otto_scheme', 'dark');
    }, workspace);
    await page.route('**/api/v1/workspaces/*/workflows', route => route.fulfill({ json: workflows }));
    await workflowsTab(page);
    const rows = page.getByTestId('wf-workflow-row');
    await expect(rows).toHaveCount(workflows.length, { timeout: 20_000 });
    const row = rows.nth(25).locator('.tr-main');
    await row.evaluate(el => {
      el.scrollIntoView({ block: 'center', behavior: 'instant' });
      el.focus({ preventScroll: true });
    });
    const first = await row.elementHandle();
    const text = await row.innerText();
    const height = () => row.evaluate(el => el.getBoundingClientRect().height);
    const initialHeight = await height();
    const initialTop = await row.evaluate(el => el.getBoundingClientRect().top);
    await expect(row).toBeInViewport();

    await settings.addInitScript(() => localStorage.setItem('otto_scheme', 'light'));
    await settings.goto('/#/settings/appearance');
    const group = settings.getByRole('radiogroup', { name: 'List density' });
    const choice = (name: string) => group.getByRole('radio', { name });
    await expect(choice('Default')).toBeChecked({ timeout: 15_000 });
    await choice('Default').press('ArrowRight');
    await expect(choice('Compact')).toBeFocused();
    await expect(choice('Compact')).toBeChecked();
    await expect(settings.locator('html')).toHaveAttribute('data-scheme', 'light');
    await info.attach('density-light', { body: await settings.screenshot(), contentType: 'image/png' });
    await expect.poll(height).toBeLessThan(initialHeight);
    await expect(row).toBeInViewport();
    await expect(row).toBeFocused();
    await info.attach('compact', { body: await page.screenshot(), contentType: 'image/png' });
    await settings.getByRole('group', { name: 'Scheme', exact: true }).getByRole('button', { name: 'Dark' }).click();
    await expect(page.locator('html')).toHaveAttribute('data-scheme', 'dark');
    await choice('Comfortable').click();
    await expect.poll(height).toBeGreaterThan(initialHeight);
    await info.attach('density-dark', { body: await settings.screenshot(), contentType: 'image/png' });
    await info.attach('comfortable', { body: await page.screenshot(), contentType: 'image/png' });
    await expect(row).toBeInViewport();
    await expect(row).toBeFocused();
    await settings.reload();
    await expect(choice('Comfortable')).toBeChecked();
    await choice('Default').click();
    await expect.poll(height).toBe(initialHeight);
    expect(await row.evaluate((el, old) => el === old, first)).toBe(true);
    expect(await row.innerText()).toEqual(text);
    await expect.poll(async () => Math.abs(await row.evaluate(el => el.getBoundingClientRect().top) - initialTop)).toBeLessThanOrEqual(1);
    expect(await settings.evaluate(() => ['inbox', 'connections', 'git'].map(id => localStorage.getItem('otto.density.' + id))))
      .toEqual([null, 'comfortable', 'compact']);

    await page.setViewportSize({ width: 390, height: 844 });
    const phoneHeight = await height();
    await choice('Compact').click();
    await expect(rows.nth(25).locator('[data-inbox-density]')).toHaveAttribute('data-inbox-density', 'compact');
    expect(await height()).toBe(phoneHeight);
    await expectNoHorizontalOverflow(page);
    await settings.setViewportSize({ width: 390, height: 844 });
    await settings.getByRole('button', { name: 'Right-to-left', exact: true }).click();
    await expect(settings.locator('html')).toHaveAttribute('dir', 'rtl');
    await choice('Compact').press('ArrowLeft');
    await expect(choice('Comfortable')).toBeChecked();
    await expectNoHorizontalOverflow(settings);
    await info.attach('density-rtl', { body: await settings.screenshot(), contentType: 'image/png' });
  } finally {
    await settings.close();
    await ctx.dispose();
  }
});
