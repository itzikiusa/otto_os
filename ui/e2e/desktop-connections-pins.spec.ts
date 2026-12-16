import { test, expect } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { expectNoHorizontalOverflow, expectFullyInViewport } from './helpers';
import type { Connection } from '../src/lib/api/types';

test.use({ serviceWorkers: 'block', viewport: { width: 1440, height: 900 } });

test('preview without connecting, pin and unpin profiles and clusters, and remember density', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base);
  const url = `${base}/api/v1/workspaces/${workspace}`;
  const profiles = new Set<string>();
  for (const [name, kind, environment, host] of [
    ['Orders', 'mysql', 'dev', 'orders.internal'],
    ['Warehouse', 'clickhouse', 'staging', 'warehouse.internal'],
    ['Catalog', 'postgres', 'prod', 'catalog.internal'],
    ['Reporting replica', 'mysql', 'staging', 'reporting.internal'],
    ['Customer archive', 'mongodb', 'dev', 'archive.internal'],
    ['Development shell', 'ssh', 'dev', 'dev.internal'],
    ['Queue', 'redis', 'staging', 'queue.internal'],
  ]) {
    const result = await ctx.post(url + '/connections', { data: { name, kind, params: { host }, environment, read_only: environment === 'prod' } });
    expect(result.ok(), await result.text()).toBeTruthy();
    profiles.add((await result.json()).id);
  }
  await ctx.dispose();
  // Profiles can be global. Show only this test's data, even on a shared test daemon.
  await page.route(`**/workspaces/${workspace}/connections`, async route => {
    const response = await route.fetch();
    await route.fulfill({ response, json: (await response.json() as Connection[]).filter(c => profiles.has(c.id)) });
  });
  await page.route(`**/workspaces/${workspace}/connection-sections`, route => route.fulfill({ json: [] }));
  await page.route(`**/workspaces/${workspace}/brokers/clusters`, route => route.fulfill({ json: [
    { id: 'test-events', name: 'Checkout events', bootstrap_servers: 'kafka.internal:9092', environment: 'dev', read_only: false },
  ] }));
  await page.addInitScript(id => localStorage.setItem('otto_workspace', id), workspace);
  const activity: string[] = [];
  page.on('request', request => {
    const path = new URL(request.url()).pathname;
    if (/\/connections\/[^/]+\/(?:db\/|test|open)/.test(path)) activity.push(path);
  });
  await page.goto('/#/connections');
  const row = page.locator('.conn-row', { hasText: 'Warehouse' });
  const details = page.getByRole('region', { name: 'Connection details' });
  const pinned = page.getByRole('tab', { name: 'Pinned', exact: true });
  const library = page.getByRole('tab', { name: 'Library', exact: true });
  const rows = page.locator('.conn-row');
  const more = page.getByRole('button', { name: 'More actions', exact: true });
  const density = page.getByRole('menuitemcheckbox', { name: 'Compact view' });
  await row.locator('.details').click();
  await expect(details.getByRole('heading', { name: 'Warehouse' })).toBeVisible();
  await expect(row.locator('.tr-main')).toHaveAttribute('aria-current', 'true');
  const defaultHeight = (await row.boundingBox())!.height;
  expect(defaultHeight).toBe(44);
  await expect(row.locator('.engine-mark')).toBeVisible();
  await details.getByRole('button', { name: 'Pin Warehouse' }).click();
  await page.keyboard.press('Escape');
  await expect(row.locator('.pin')).toBeVisible();
  await pinned.click();
  await expect(rows).toHaveCount(1);
  await expect(rows).toContainText('Warehouse');
  await library.click();
  await expect(row).toHaveCount(1);
  const cluster = page.locator('.conn-row', { hasText: 'Checkout events' });
  await cluster.click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Pin connection' }).click();
  await pinned.click();
  await expect(rows).toHaveCount(2);
  await library.click();
  await expect(rows).toHaveCount(8);
  await page.mouse.move(0, 0);
  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme });
    await expect(page.locator('html')).toHaveAttribute('data-scheme', colorScheme);
    if (process.env.OTTO_E2E_SHOTS) await page.screenshot({ animations: 'disabled', path: `${process.env.OTTO_E2E_SHOTS}/connections-${colorScheme}.png` });
  }
  await more.click();
  await expect(density).toHaveAttribute('aria-checked', 'false');
  await density.click();
  await expect.poll(async () => (await row.boundingBox())!.height).toBe(34);
  await page.reload();
  await pinned.click();
  await expect(rows).toHaveCount(2);
  await library.click();
  await expect(rows).toHaveCount(8);
  await expect(row).toHaveCount(1);
  const compactHeight = (await row.boundingBox())!.height;

  expect(compactHeight).toBe(34);
  await more.click();
  await expect(density).toHaveAttribute('aria-checked', 'true');
  await density.click();
  await expect.poll(async () => (await row.boundingBox())!.height).toBeGreaterThan(compactHeight);
  await page.setViewportSize({ width: 1025, height: 640 });
  await page.evaluate(() => document.documentElement.dir = 'rtl');
  await row.locator('.details').click();
  await expectFullyInViewport(page, details.getByRole('button', { name: 'Open Warehouse in workbench' }), 'Open target');
  await details.getByRole('button', { name: 'Unpin Warehouse' }).click();
  await page.keyboard.press('Escape');
  await expect(row.locator('.pin')).toHaveCount(0);
  await expect(row).toHaveCount(1);
  await cluster.click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Unpin', exact: true }).click();
  await pinned.click();
  await expect(rows).toHaveCount(0);
  await expect(page.getByText('No pinned connections')).toBeVisible();
  await expectNoHorizontalOverflow(page);
  await expect(page).toHaveURL(/#\/connections$/);
  expect(activity).toEqual([]);
});
