import { test, expect } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { pickMenuItem } from './helpers';

// Import from another tool: a row that reads as production arrives as
// Production (badge, red rail, typed-name confirm), not as an unguarded Dev.
test.use({ serviceWorkers: 'block' });

let workspaceId = '';
test.beforeAll(async () => {
  const { ctx, base } = await apiCtx();
  workspaceId = await seedWorkspace(ctx, base);
  await ctx.dispose();
});
test.beforeEach(async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
  await page.addInitScript((w) => localStorage.setItem('otto_workspace', w as string), workspaceId);
});

test('imported rows default their environment from the name, and the create body carries it (C-455)', async ({ page }) => {
  const row = (name: string, host: string) => ({ source: 'dbeaver', name, kind: 'mysql', params: { host }, supported: true, needs_password: true });
  await page.route('**/connections/import/sources', (r) => r.fulfill({ json: [{ source: 'dbeaver', label: 'DBeaver', present: true, path: '/x', count: 2 }] }));
  await page.route('**/connections/import/scan', (r) => r.fulfill({ json: { source: 'dbeaver', path: '/x', connections: [row('orders-prod', 'db1.internal'), row('orders-dev', 'db2.internal')], warnings: [] } }));
  let body: { connections: { name: string; environment?: string }[] } | null = null;
  await page.route('**/connections/import/create', async (r) => {
    body = r.request().postDataJSON();
    await r.fulfill({ json: { created: [], updated: [], skipped: [], failed: [] } });
  });
  await page.goto('/#/connections');
  await pickMenuItem(page, () => page.getByTestId('page-header').getByRole('button', { name: /More/ }).click(), 'Import connections…');
  const dialog = page.getByRole('dialog', { name: 'Import connections' });
  await dialog.getByRole('button', { name: /DBeaver/ }).click();
  await expect(dialog.getByLabel('Environment for orders-prod')).toHaveValue('prod');
  await expect(dialog.getByLabel('Environment for orders-dev')).toHaveValue('dev');
  await dialog.getByLabel('Environment for orders-dev').selectOption('staging');
  await dialog.getByRole('button', { name: /Import 2 selected/ }).click();
  await expect.poll(() => body?.connections.map((c) => [c.name, c.environment])).toEqual([['orders-prod', 'prod'], ['orders-dev', 'staging']]);
});
