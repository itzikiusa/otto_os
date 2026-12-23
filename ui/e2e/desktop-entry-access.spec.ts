import { expect, test, type Page } from '@playwright/test';
import { audit } from './accessibility';

test.use({ hasTouch: true, viewport: { width: 1280, height: 820 }, serviceWorkers: 'block', reducedMotion: 'reduce' });

test.beforeEach(async ({ page }) => {
  // Keep the workspace and collection cases isolated even in a shared daemon run.
  await page.route('**/api/v1/workspaces', route => route.fulfill({ json: [] }));
});

test.afterEach(async ({ page }) => {
  expect(await page.pageErrors()).toEqual([]);
});

async function open(page: Page, route: string, scheme: 'light' | 'dark') {
  await page.addInitScript(s => {
    localStorage.setItem('otto_theme', 'native');
    localStorage.setItem('otto_scheme', s);
  }, scheme);
  await page.goto('/#/' + route);
  await expect(page.locator('html')).toHaveAttribute('data-scheme', scheme);
}

for (const scheme of ['light', 'dark'] as const) {
  test('Home announces the visible space number in ' + scheme, async ({ page }, info) => {
    await open(page, 'home', scheme);
    const current = page.getByRole('tablist', { name: 'Spaces' }).getByRole('tab', { selected: true });
    await expect(current).toHaveAccessibleName('01 Overview');
    await audit(page, info, 'home');
  });

  test('workspace setup returns focus after keyboard and touch in ' + scheme, async ({ page }, info) => {
    await open(page, 'connections', scheme);
    const add = page.locator('#app-content').getByRole('button', { name: 'Add workspace', exact: true });
    const dialog = page.getByRole('dialog', { name: 'Add workspace' });
    for (const input of ['keyboard', 'touch']) {
      if (input === 'keyboard') await add.press('Enter');
      else await add.tap();
      await expect(dialog).toBeVisible();
      if (input === 'keyboard') await audit(page, info, 'setup-dialog');
      await page.keyboard.press('Escape');
      await expect(dialog).toBeHidden();
      await expect(add).toBeFocused();
    }
  });

  test('API announces request methods and keeps the draft after delayed recovery in ' + scheme, async ({ page }, info) => {
    let recovering = false;
    let resume!: () => void;
    const paused = new Promise<void>(resolve => { resume = resolve; });
    const writes: string[] = [];
    await page.route('**/api/v1/workspaces/scratch/api-client/**', async route => {
      if (route.request().method() !== 'GET') {
        writes.push(route.request().method());
        return route.abort();
      }
      if (route.request().url().endsWith('/collections')) {
        if (!recovering) return route.fulfill({ status: 503, json: { code: 'unavailable', message: 'Temporarily unavailable' } });
        await paused;
      }
      await route.fulfill({ json: [] });
    });
    await open(page, 'api', scheme);
    const retry = page.locator('#app-content').getByRole('button', { name: 'Retry', exact: true });
    await expect(retry).toBeVisible();
    const tab = page.locator('.req-tab-main').first();
    await expect(tab).toHaveAccessibleName(/^GET New Request/);
    await audit(page, info, 'api-retry');
    const url = page.getByLabel('Request URL', { exact: true });
    const draft = 'https://example.invalid/unsent';
    await url.fill(draft);
    recovering = true;
    try {
      await Promise.all([
        page.waitForRequest('**/api/v1/workspaces/scratch/api-client/collections'),
        retry.press('Enter'),
      ]);
      await url.focus();
    } finally {
      resume();
    }
    await expect(page.locator('#app-content').getByText('No saved requests yet')).toBeVisible();
    await expect(url).toBeFocused();
    await expect(url).toHaveValue(draft);
    await expect(tab).toHaveAccessibleName(/GET \/unsent.*unsaved changes/);
    await audit(page, info, 'api-recovered');
    for (const [method, word] of [['DELETE', 'DEL'], ['OPTIONS', 'OPT']]) {
      await page.getByLabel('HTTP method', { exact: true }).selectOption(method);
      await expect(tab).toHaveAccessibleName(`${word} /unsent · ${method}, unsaved changes`);
      await audit(page, info, 'api-' + word);
    }
    expect(writes).toEqual([]);
  });
}

test('an empty search temporarily replaces the API tree and announces its count', async ({ page }, info) => {
  await page.route('**/api/v1/workspaces/scratch/api-client/**', route => {
    const path = new URL(route.request().url()).pathname;
    const json = path.endsWith('/collections')
      ? [
          { id: 'inventory', workspace_id: 'scratch', parent_id: null, name: 'Inventory', position: 0 },
          { id: 'empty', workspace_id: 'scratch', parent_id: null, name: 'Reports', position: 1 },
        ]
      : path.endsWith('/requests/summaries')
        ? [
            { id: 'product', name: 'Product', method: 'GET', url: 'https://example.invalid/item', collection_id: 'inventory' },
            { id: 'orders', name: 'Orders', method: 'GET', url: 'https://example.invalid/orders', collection_id: null },
          ]
        : path.endsWith('/requests/product')
          ? {
              id: 'product', workspace_id: 'scratch', collection_id: 'inventory', name: 'Product', method: 'GET',
              url: 'https://example.invalid/item', headers: [], query: [], body_mode: 'none', body: '', auth: { type: 'none' },
            }
          : [];
    return route.fulfill({ json });
  });
  await page.goto('/#/api');
  const tree = page.getByRole('tree', { name: 'Collections' });
  const items = tree.getByRole('treeitem');
  await expect(items).toHaveCount(5);
  await audit(page, info, 'api-loaded');
  const folder = items.getByRole('button', { name: /^Inventory/ });
  const product = items.getByRole('button', { name: /^GET Product/ });
  await folder.press('ArrowRight');
  await expect(product).toBeFocused();
  await page.keyboard.press('ArrowLeft');
  await expect(folder).toBeFocused();
  await page.keyboard.press('ArrowLeft');
  await expect(items).toHaveCount(4);
  await page.keyboard.press('ArrowRight');
  await expect(items).toHaveCount(5);
  await product.press('Shift+F10');
  await expect(page.getByRole('menu')).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(product).toBeFocused();
  const filter = page.getByLabel('Search collections and requests');
  await filter.fill('Product');
  const status = page.getByRole('status').filter({ hasText: /matching request/ });
  await expect(status).toHaveText('1 matching request');
  await filter.fill('Absent');
  await expect(status).toHaveText('0 matching requests');
  await expect(tree).toHaveCount(0);
  await audit(page, info, 'api-filter-empty');
  await page.getByRole('button', { name: 'Clear filters' }).press('Enter');
  await expect(items).toHaveCount(5);
  await expect(status).toHaveCount(0);
});
